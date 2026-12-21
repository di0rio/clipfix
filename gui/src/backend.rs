//! Everything the app does outside the window: scan, cut, undo, watch, settings. No UI types except
//! the decoded thumbnail. Blocking work (scan, ffmpeg) runs on worker threads so the UI never waits.
use clipfix::fix::{self, Mode, Options};
use clipfix::scan::{is_clip, scan_file};
use eframe::egui::ColorImage;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

const APP_ID: &str = "dev.clipfix.app";
const OUT_DIR: &str = "cortado";
const SCAN_WORKERS: usize = 4;
const POLL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct ClipInfo {
    pub path: PathBuf,
    pub size: u64,
    /// Milliseconds since the Unix epoch.
    pub modified: u64,
    pub duration: f64,
    /// Playback rate for the preview, capped at 60.
    pub fps: f64,
    pub codec: String,
    pub unsupported: bool,
    pub bad_count: usize,
    pub total: usize,
    pub trim_start: Option<f64>,
    pub lost: f64,
    pub thumb: Option<ColorImage>,
    pub error: Option<String>,
}

pub struct FixResult {
    pub output: PathBuf,
    /// False when the output was already there (not made by this call, so not ours to undo).
    pub created: bool,
}

#[derive(Default)]
pub struct Settings {
    pub folder: Option<PathBuf>,
    pub autofix: bool,
}

pub fn out_dir_of(src: &Path) -> PathBuf {
    src.parent().unwrap_or(Path::new(".")).join(OUT_DIR)
}

/// The output folder of a library folder.
pub fn out_dir_in(folder: &Path) -> PathBuf {
    folder.join(OUT_DIR)
}

pub fn output_of(src: &Path) -> PathBuf {
    out_dir_of(src).join(src.file_name().unwrap_or_default())
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub fn ffmpeg_command() -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut cmd = Command::new("ffmpeg");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Top-level clips of a folder (the output folder is a subfolder, so it is never listed) or the file itself.
pub fn clips_in(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut clips = Vec::new();
    for path in paths {
        if path.is_dir() {
            let mut found: Vec<PathBuf> = fs::read_dir(path)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| is_clip(p))
                .collect();
            found.sort();
            clips.extend(found);
        } else if is_clip(path) {
            clips.push(path.clone());
        }
    }
    clips
}

/// One frame from the clean part, cached by path + mtime + size. Any failure just means no thumbnail.
fn thumbnail(cache: &Path, src: &Path, at: f64, size: u64, modified: u64) -> Option<ColorImage> {
    let mut h = DefaultHasher::new();
    (src, size, modified).hash(&mut h);
    let jpg = cache.join(format!("{:016x}.jpg", h.finish()));
    if !jpg.exists() {
        fs::create_dir_all(cache).ok()?;
        let tmp = jpg.with_extension(format!("{:?}.tmp.jpg", thread::current().id()));
        let ok = ffmpeg_command()
            .args(["-v", "error", "-nostdin", "-y"])
            .args(["-ss", &format!("{at:.3}"), "-i"])
            .arg(src)
            .args(["-frames:v", "1", "-vf", "scale=320:-2", "-q:v", "5"])
            .arg(&tmp)
            .output()
            .ok()?
            .status
            .success();
        if !ok || fs::rename(&tmp, &jpg).is_err() {
            let _ = fs::remove_file(&tmp);
            return None;
        }
    }
    let rgb = image::load_from_memory(&fs::read(&jpg).ok()?)
        .ok()?
        .into_rgb8();
    let size = [rgb.width() as usize, rgb.height() as usize];
    Some(ColorImage::from_rgb(size, rgb.as_raw()))
}

/// "60" or "60000/1001" to a rate the preview can keep up with.
fn preview_fps(fps: &str) -> f64 {
    let rate: f64 = match fps.split_once('/') {
        Some((n, d)) => n.parse().unwrap_or(0.0) / d.parse().unwrap_or(1.0),
        None => fps.parse().unwrap_or(0.0),
    };
    if rate.is_finite() && rate >= 1.0 {
        rate.min(60.0)
    } else {
        30.0
    }
}

fn inspect(cache: &Path, src: &Path) -> ClipInfo {
    let mut info = ClipInfo {
        path: src.to_path_buf(),
        ..Default::default()
    };
    let Ok(meta) = fs::metadata(src) else {
        info.error = Some("Não consegui abrir o arquivo.".into());
        return info;
    };
    info.size = meta.len();
    info.modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    match scan_file(src) {
        Ok(r) => {
            info.duration = r.duration;
            info.fps = preview_fps(&r.fps);
            info.codec = r.codec.clone();
            info.unsupported = r.unsupported;
            info.bad_count = r.bad_count();
            info.total = r.samples.len();
            info.trim_start = r.trim_start();
            info.lost = if info.bad_count > 0 {
                info.trim_start.unwrap_or(0.0)
            } else {
                0.0
            };
            let at = match info.trim_start {
                Some(t) => t + 1.0,
                None => (r.duration / 2.0).min(1.0),
            };
            info.thumb = thumbnail(
                cache,
                src,
                at.min(r.duration * 0.9),
                info.size,
                info.modified,
            );
        }
        Err(e) => info.error = Some(format!("Não consegui ler o clip: {e}")),
    }
    info
}

/// Scan `clips` on worker threads and report each one. The scan stops once `current` is no longer `id`.
pub fn start_scan(
    clips: Vec<PathBuf>,
    id: u64,
    current: &Arc<AtomicU64>,
    report: impl Fn(ClipInfo) + Clone + Send + 'static,
) {
    let cache = dirs::cache_dir()
        .map(|d| d.join(APP_ID).join("thumbs"))
        .unwrap_or_else(|| std::env::temp_dir().join("clipfix-thumbs"));
    let clips = Arc::new(clips);
    let next = Arc::new(AtomicUsize::new(0));
    for _ in 0..SCAN_WORKERS.min(clips.len()) {
        let (clips, next, cache) = (clips.clone(), next.clone(), cache.clone());
        let (current, report) = (current.clone(), report.clone());
        thread::spawn(move || loop {
            let i = next.fetch_add(1, Ordering::SeqCst);
            if i >= clips.len() || current.load(Ordering::SeqCst) != id {
                return;
            }
            report(inspect(&cache, &clips[i]));
        });
    }
}

fn fix_error(msg: &str) -> String {
    let m = msg.to_lowercase();
    if m.contains("ffmpeg not found") {
        "ffmpeg não encontrado. Instale o ffmpeg para poder cortar.".into()
    } else if m.contains("os error 32") || m.contains("being used by another process") {
        "O arquivo está em uso (talvez pelo NVIDIA App). Tente de novo daqui a pouco.".into()
    } else if m.contains("os error 112") || m.contains("no space left") {
        "Sem espaço em disco na pasta de saída.".into()
    } else if m.contains("os error 5)")
        || m.contains("access is denied")
        || m.contains("permission denied")
    {
        "Sem permissão para gravar na pasta de saída.".into()
    } else if m.contains("verification") {
        "O corte saiu com defeito e foi descartado. O original está intacto.".into()
    } else {
        format!("Não deu pra cortar: {msg}")
    }
}

fn trim_options(out: PathBuf) -> Options {
    Options {
        out,
        mode: Mode::Trim,
        force: false,
        min_seconds: 1.0,
        encoder: "libx264".into(),
        crf: 18,
    }
}

/// Blocking: call it from a worker thread.
pub fn fix_clip(src: &Path) -> Result<FixResult, String> {
    let output = output_of(src);
    let existed = output.exists();
    let lines = fix::fix_file(src, &trim_options(out_dir_of(src))).map_err(|e| fix_error(&e.0))?;
    if output.exists() {
        return Ok(FixResult {
            output,
            created: !existed,
        });
    }
    let line = lines.join(" ");
    Err(if line.contains("clean, skipped") {
        "Nada pra cortar: o clip está limpo.".into()
    } else if line.contains("no clean keyframe") {
        "Não há quadro limpo depois do dano, então não dá pra cortar sem perda.".into()
    } else if line.contains("unsupported codec") {
        "Codec não suportado.".into()
    } else {
        fix_error(&line)
    })
}

/// Deletes only a file directly inside `<source folder>/cortado`; never the source itself.
pub fn undo_fix(src: &Path, output: &Path) -> Result<(), String> {
    if output == src || output.parent() != Some(out_dir_of(src).as_path()) {
        return Err("Caminho fora da pasta de saída; nada foi apagado.".into());
    }
    match fs::remove_file(output) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Não consegui desfazer: {e}"))
        }
        _ => Ok(()),
    }
}

/// Opens a folder, the folder of a file (selected, where the system can), or a URL.
pub fn open_path(target: &Path) {
    let is_file = target.is_file();
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = Command::new("explorer");
        if is_file {
            cmd.arg("/select,");
        }
        cmd.arg(target);
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut cmd = Command::new("open");
        if is_file {
            cmd.arg("-R");
        }
        cmd.arg(target);
        cmd
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(match target.parent() {
            Some(folder) if is_file => folder,
            _ => target,
        });
        cmd
    };
    if let Ok(mut child) = cmd.spawn() {
        thread::spawn(move || child.wait()); // reap it, so no zombie stays behind on Unix
    }
}

pub fn check_ffmpeg() -> bool {
    ffmpeg_command()
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn names_in(dir: &Path) -> HashSet<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| file_name(&e.path()))
        .collect()
}

/// The names that were not there on the last look. Forgets deleted ones, so a file that comes back
/// counts as new again.
fn new_names(known: &mut HashSet<String>, now: HashSet<String>) -> Vec<String> {
    let new = now.difference(known).cloned().collect();
    *known = now;
    new
}

pub enum Watch {
    /// There is a new output for this source clip.
    Fixed(PathBuf),
    /// The folder can no longer be read, and the watch is over.
    Failed,
}

/// Background watch over the core `watch`, until the returned flag is set. New files in the output
/// folder are reported whether this watcher made them or another one did.
pub fn start_autofix(dir: PathBuf, report: impl Fn(Watch) + Send + 'static) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    thread::spawn(move || {
        let out = out_dir_in(&dir);
        let mut known = names_in(&out);
        let ended = clipfix::watch::watch(&dir, &trim_options(out.clone()), || {
            for _ in 0..(POLL.as_millis() / 100) {
                if stopped.load(Ordering::SeqCst) {
                    return false;
                }
                thread::sleep(Duration::from_millis(100));
            }
            for name in new_names(&mut known, names_in(&out)) {
                let source = dir.join(name);
                if is_clip(&source) {
                    report(Watch::Fixed(source));
                }
            }
            !stopped.load(Ordering::SeqCst)
        });
        if ended.is_err() && !stopped.load(Ordering::SeqCst) {
            report(Watch::Failed);
        }
    });
    stop
}

fn settings_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join(APP_ID).join("settings.json"))
}

fn parse_settings(text: &str) -> Settings {
    let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    Settings {
        folder: v["folder"].as_str().map(PathBuf::from),
        autofix: v["autofix"].as_bool().unwrap_or(false),
    }
}

pub fn load_settings() -> Settings {
    settings_path()
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|s| parse_settings(&s))
        .unwrap_or_default()
}

pub fn save_settings(folder: Option<&Path>, autofix: bool) {
    if let Some(p) = settings_path() {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let folder = folder.map(|f| f.to_string_lossy());
        let json = serde_json::json!({ "folder": folder, "autofix": autofix });
        let _ = fs::write(p, json.to_string());
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A temporary folder with one H.264 clip of 6 s (keyframe each second, with sound), removed on drop.
    pub struct Sample {
        pub dir: PathBuf,
        pub clip: PathBuf,
    }

    impl Drop for Sample {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// `corrupt` fills the payload of the first 60 samples (2 s) with garbage, like the NVIDIA bug.
    /// None when ffmpeg or libx264 is missing.
    pub fn sample(name: &str, corrupt: bool) -> Option<Sample> {
        let dir = std::env::temp_dir().join(format!("clipfix-gui-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let s = Sample {
            clip: dir.join("clip.mp4"),
            dir,
        };
        let ok = ffmpeg_command()
            .args(["-v", "error", "-nostdin", "-y"])
            .args(["-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30"])
            .args(["-f", "lavfi", "-i", "sine=frequency=440"])
            .args(["-t", "6", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .args(["-g", "30", "-sc_threshold", "0", "-bf", "0", "-c:a", "aac"])
            .arg(&s.clip)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return None;
        }
        if corrupt {
            let report = scan_file(&s.clip).unwrap();
            let mut bytes = fs::read(&s.clip).unwrap();
            for smp in &report.samples[..60] {
                let (from, to) = (smp.pos as usize + 4, (smp.pos + smp.size as u64) as usize);
                for (i, b) in bytes[from..to].iter_mut().enumerate() {
                    *b = 0xD9 ^ (i as u8).wrapping_mul(31);
                }
            }
            fs::write(&s.clip, bytes).unwrap();
        }
        Some(s)
    }

    #[test]
    fn scan_fix_undo() {
        let Some(s) = sample("fix", true) else { return };
        let original = fs::read(&s.clip).unwrap();
        let cache = s.dir.join("thumbs");

        let info = inspect(&cache, &s.clip);
        assert!(info.error.is_none(), "{:?}", info.error);
        assert!(info.bad_count > 0);
        assert!((info.lost - 2.0).abs() < 0.1, "lost {}", info.lost);
        assert_eq!(info.thumb.unwrap().resolution(), [320, 180]);

        let res = fix_clip(&s.clip).unwrap();
        assert!(res.created);
        assert_eq!(scan_file(&res.output).unwrap().bad_count(), 0);
        // A second run finds the output: not an error, and not ours to undo.
        assert!(!fix_clip(&s.clip).unwrap().created);

        // The source and foreign paths are refused.
        assert!(undo_fix(&s.clip, &s.clip).is_err());
        assert!(undo_fix(&s.clip, &s.dir.join("other.mp4")).is_err());
        undo_fix(&s.clip, &res.output).unwrap();
        assert!(!res.output.exists());
        assert_eq!(fs::read(&s.clip).unwrap(), original);
    }

    #[test]
    fn clean_clip_is_refused() {
        let Some(s) = sample("clean", false) else {
            return;
        };
        assert!(fix_clip(&s.clip).is_err());
        assert!(!out_dir_of(&s.clip).exists());
    }

    #[test]
    fn settings_of_the_tauri_version_still_load() {
        let s = parse_settings(r#"{"folder":"D:\\Clips","autofix":true}"#);
        assert_eq!(s.folder, Some(PathBuf::from("D:\\Clips")));
        assert!(s.autofix);
        assert!(parse_settings("broken").folder.is_none());
        assert!(parse_settings(r#"{"folder":null}"#).folder.is_none());
    }

    #[test]
    fn an_output_that_comes_back_is_new_again() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
        let mut known = names(&["a"]);
        assert_eq!(new_names(&mut known, names(&["a", "b"])), ["b"]);
        assert!(new_names(&mut known, names(&["a"])).is_empty());
        assert_eq!(new_names(&mut known, names(&["a", "b"])), ["b"]);
    }

    #[test]
    fn preview_rate() {
        assert_eq!(preview_fps("30"), 30.0);
        assert!((preview_fps("60000/1001") - 59.94).abs() < 0.01);
        assert_eq!(preview_fps("240"), 60.0);
        assert_eq!(preview_fps("0/0"), 30.0);
    }
}
