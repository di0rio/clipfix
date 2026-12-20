//! Tauri backend for clipfix: thin commands over the core crate. Blocking work (scan, ffmpeg)
//! runs on worker threads so the UI never waits on it.
use base64::{engine::general_purpose::STANDARD, Engine};
use clipfix::fix::{self, Mode, Options};
use clipfix::scan::{is_clip, scan_file};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

const OUT_DIR: &str = "cortado";
const SCAN_WORKERS: usize = 4;
const POLL: Duration = Duration::from_secs(5);

#[derive(Default)]
struct AppState {
    scan_id: AtomicU64,
    autofix: Mutex<Option<Arc<AtomicBool>>>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct ClipInfo {
    scan_id: u64,
    path: String,
    name: String,
    out_dir: String,
    size: u64,
    modified: u64,
    duration: f64,
    codec: String,
    unsupported: bool,
    bad_count: usize,
    total: usize,
    trim_start: Option<f64>,
    lost: f64,
    already_fixed: bool,
    thumb: Option<String>,
    error: Option<String>,
}

#[derive(Serialize)]
struct ScanStart {
    id: u64,
    paths: Vec<String>,
}

#[derive(Serialize)]
struct FixResult {
    outputs: Vec<String>,
    /// False when the output was already there (not made by this call, so not ours to undo).
    created: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct Settings {
    folder: Option<String>,
    autofix: bool,
}

fn out_dir_of(src: &Path) -> PathBuf {
    src.parent().unwrap_or(Path::new(".")).join(OUT_DIR)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn ffmpeg_command() -> Command {
    let mut cmd = Command::new("ffmpeg");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Top-level clips of a folder (the output folder is a subfolder, so it is never listed) or the file itself.
fn clips_in(paths: &[PathBuf]) -> Vec<PathBuf> {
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
fn thumbnail(cache: &Path, src: &Path, at: f64, size: u64, modified: u64) -> Option<String> {
    let mut h = DefaultHasher::new();
    (src, size, modified).hash(&mut h);
    let jpg = cache.join(format!("{:016x}.jpg", h.finish()));
    if !jpg.exists() {
        fs::create_dir_all(cache).ok()?;
        let tmp = jpg.with_extension("tmp.jpg");
        let ok = ffmpeg_command()
            .args([
                "-v",
                "error",
                "-nostdin",
                "-y",
                "-ss",
                &format!("{at:.3}"),
                "-i",
            ])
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
    let bytes = fs::read(&jpg).ok()?;
    Some(format!("data:image/jpeg;base64,{}", STANDARD.encode(bytes)))
}

fn inspect(cache: &Path, src: &Path, scan_id: u64) -> ClipInfo {
    let mut info = ClipInfo {
        scan_id,
        path: src.to_string_lossy().into_owned(),
        name: file_name(src),
        out_dir: out_dir_of(src).to_string_lossy().into_owned(),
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
    info.already_fixed = out_dir_of(src).join(&info.name).exists();
    match scan_file(src) {
        Ok(r) => {
            info.duration = r.duration;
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

/// Scan `clips` on worker threads, one `clip-scanned` event each. A newer scan makes older ones stop.
fn start_scan(app: &AppHandle, clips: Vec<PathBuf>) -> ScanStart {
    let state = app.state::<AppState>();
    let id = state.scan_id.fetch_add(1, Ordering::SeqCst) + 1;
    let paths = clips
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let cache = app
        .path()
        .app_cache_dir()
        .map(|d| d.join("thumbs"))
        .unwrap_or_else(|_| std::env::temp_dir().join("clipfix-thumbs"));
    let clips = Arc::new(clips);
    let next = Arc::new(AtomicUsize::new(0));
    for _ in 0..SCAN_WORKERS.min(clips.len()) {
        let (app, clips, next, cache) = (app.clone(), clips.clone(), next.clone(), cache.clone());
        thread::spawn(move || loop {
            let i = next.fetch_add(1, Ordering::SeqCst);
            let state = app.state::<AppState>();
            if i >= clips.len() || state.scan_id.load(Ordering::SeqCst) != id {
                return;
            }
            let _ = app.emit("clip-scanned", inspect(&cache, &clips[i], id));
        });
    }
    ScanStart { id, paths }
}

#[tauri::command]
fn scan_folder(app: AppHandle, path: String) -> ScanStart {
    start_scan(&app, clips_in(&[PathBuf::from(path)]))
}

#[tauri::command]
fn scan_paths(app: AppHandle, paths: Vec<String>) -> ScanStart {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    start_scan(&app, clips_in(&paths))
}

fn fix_error(msg: &str) -> String {
    let m = msg.to_lowercase();
    if m.contains("ffmpeg not found") {
        "ffmpeg não encontrado. Instale o ffmpeg para poder cortar.".into()
    } else if m.contains("os error 32") || m.contains("being used by another process") {
        "O arquivo está em uso (talvez pelo NVIDIA App). Tente de novo daqui a pouco.".into()
    } else if m.contains("os error 112") || m.contains("no space left") {
        "Sem espaço em disco na pasta de saída.".into()
    } else if m.contains("os error 5") || m.contains("access is denied") {
        "Sem permissão para gravar na pasta de saída.".into()
    } else if m.contains("verification") {
        "O corte saiu com defeito e foi descartado. O original está intacto.".into()
    } else {
        format!("Não deu pra cortar: {msg}")
    }
}

#[tauri::command]
async fn fix_clip(path: String, out_dir: String) -> Result<FixResult, String> {
    spawn_blocking(move || {
        let src = PathBuf::from(&path);
        let out = PathBuf::from(&out_dir);
        let dst = out.join(file_name(&src));
        let existed = dst.exists();
        let opts = Options {
            out,
            mode: Mode::Trim,
            force: false,
            min_seconds: 1.0,
            encoder: "libx264".into(),
            crf: 18,
        };
        let lines = fix::fix_file(&src, &opts).map_err(|e| fix_error(&e.0))?;
        if dst.exists() {
            return Ok(FixResult {
                outputs: vec![dst.to_string_lossy().into_owned()],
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
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Deletes only files inside `<source folder>\cortado`; never the source itself.
#[tauri::command]
fn undo_fix(source: String, outputs: Vec<String>) -> Result<(), String> {
    let src = PathBuf::from(source);
    let out_dir = out_dir_of(&src);
    for o in outputs {
        let o = PathBuf::from(o);
        if o == src || o.parent() != Some(out_dir.as_path()) {
            return Err("Caminho fora da pasta de saída; nada foi apagado.".into());
        }
        match fs::remove_file(&o) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Não consegui desfazer: {e}")),
        }
    }
    Ok(())
}

/// Explorer opens a folder, or a folder with the file selected; also opens URLs.
#[tauri::command]
fn open_path(path: String) {
    let mut cmd = Command::new("explorer");
    if Path::new(&path).is_file() {
        cmd.arg("/select,");
    }
    let _ = cmd.arg(path).spawn();
}

#[tauri::command]
fn check_ffmpeg() -> bool {
    ffmpeg_command()
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Option<String> {
    spawn_blocking(move || app.dialog().file().blocking_pick_folder())
        .await
        .ok()?
        .map(|p| p.to_string())
}

#[tauri::command]
async fn pick_files(app: AppHandle) -> Vec<String> {
    spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("Clips", &["mp4", "mov", "m4v"])
            .blocking_pick_files()
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default()
    .into_iter()
    .map(|p| p.to_string())
    .collect()
}

fn names_in(dir: &Path) -> HashSet<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| file_name(&e.path()))
        .collect()
}

/// Background watch over the core `watch`. New files in the output folder (made by this app's
/// watcher or by another one) are reported as `autofix-done` so the UI can refresh that clip.
#[tauri::command]
fn set_autofix(app: AppHandle, state: State<AppState>, dir: String, enabled: bool) {
    let mut slot = state.autofix.lock().unwrap();
    if let Some(stop) = slot.take() {
        stop.store(true, Ordering::SeqCst);
    }
    if !enabled {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    *slot = Some(stop.clone());
    thread::spawn(move || {
        let dir = PathBuf::from(dir);
        let out = dir.join(OUT_DIR);
        let opts = Options {
            out: out.clone(),
            mode: Mode::Trim,
            force: false,
            min_seconds: 1.0,
            encoder: "libx264".into(),
            crf: 18,
        };
        let mut known = names_in(&out);
        let _ = clipfix::watch::watch(&dir, &opts, || {
            for _ in 0..(POLL.as_millis() / 100) {
                if stop.load(Ordering::SeqCst) {
                    return false;
                }
                thread::sleep(Duration::from_millis(100));
            }
            for name in names_in(&out) {
                if known.insert(name.clone()) {
                    let _ = app.emit(
                        "autofix-done",
                        dir.join(name).to_string_lossy().into_owned(),
                    );
                }
            }
            !stop.load(Ordering::SeqCst)
        });
    });
}

fn settings_path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("settings.json"))
}

#[tauri::command]
fn load_settings(app: AppHandle) -> Settings {
    settings_path(&app)
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

#[tauri::command]
fn save_settings(app: AppHandle, settings: Settings) {
    if let Some(p) = settings_path(&app) {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(p, serde_json::to_string(&settings).unwrap_or_default());
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            scan_folder,
            scan_paths,
            fix_clip,
            undo_fix,
            open_path,
            check_ffmpeg,
            pick_folder,
            pick_files,
            set_autofix,
            load_settings,
            save_settings,
        ])
        .run(tauri::generate_context!())
        .expect("error while running clipfix");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scan -> thumbnail -> fix -> undo on real clips. Set CLIPFIX_GUI_TEST_DIR to a folder of copies.
    #[test]
    fn scan_fix_undo() {
        let Some(dir) = std::env::var_os("CLIPFIX_GUI_TEST_DIR").map(PathBuf::from) else {
            return;
        };
        let cache = dir.join("thumbs-cache");
        let clips = clips_in(std::slice::from_ref(&dir));
        assert!(!clips.is_empty());
        let mut fixed = 0;
        for clip in &clips {
            let info = inspect(&cache, clip, 1);
            assert!(info.error.is_none(), "{:?}", info.error);
            assert!(info
                .thumb
                .as_deref()
                .is_some_and(|t| t.starts_with("data:image/jpeg;base64,")));
            println!(
                "{} bad={} lost={:.2} fixed={}",
                info.name, info.bad_count, info.lost, info.already_fixed
            );
            let res =
                tauri::async_runtime::block_on(fix_clip(info.path.clone(), info.out_dir.clone()));
            if info.bad_count == 0 {
                assert!(res.is_err());
                continue;
            }
            let res = res.unwrap();
            assert!(res.created);
            let out = scan_file(Path::new(&res.outputs[0])).unwrap();
            assert_eq!(out.bad_count(), 0);
            // second run: output exists, not an error, not ours to undo
            let again =
                tauri::async_runtime::block_on(fix_clip(info.path.clone(), info.out_dir.clone()))
                    .unwrap();
            assert!(!again.created);
            // guards: the source and foreign paths are refused
            assert!(undo_fix(info.path.clone(), vec![info.path.clone()]).is_err());
            undo_fix(info.path.clone(), res.outputs.clone()).unwrap();
            assert!(!Path::new(&res.outputs[0]).exists());
            assert!(clip.exists());
            fixed += 1;
        }
        assert!(fixed > 0);
    }
}
