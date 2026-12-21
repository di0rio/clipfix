//! Repair clips with ffmpeg: lossless trim, lossless clean segments, or a padded (black) re-encode.
use crate::error::{err, Error, Result};
use crate::scan::{scan_file, Report};
use clap::{Args, ValueEnum};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Clone, Copy, PartialEq, Debug, ValueEnum)]
pub enum Mode {
    Trim,
    Segments,
    Pad,
}

#[derive(Args, Clone, Debug)]
pub struct Options {
    /// Output folder
    #[arg(long)]
    pub out: PathBuf,
    #[arg(long, value_enum, default_value_t = Mode::Trim)]
    pub mode: Mode,
    /// Overwrite existing outputs
    #[arg(long)]
    pub force: bool,
    /// segments mode: shortest segment to export
    #[arg(long, default_value_t = 1.0)]
    pub min_seconds: f64,
    /// pad mode: ffmpeg video encoder
    #[arg(long, default_value = "libx264")]
    pub encoder: String,
    /// pad mode: quality (-crf, or -cq for NVENC encoders)
    #[arg(long, default_value_t = 18)]
    pub crf: u32,
}

fn run_ffmpeg(cmd: &mut Command) -> Result<()> {
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
            err(if msg.is_empty() {
                "ffmpeg failed".to_string()
            } else {
                msg
            })
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            err("ffmpeg not found on PATH (it is needed for fix)")
        }
        Err(e) => Err(e.into()),
    }
}

fn ffmpeg() -> Command {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-nostdin", "-y"]);
    // A GUI host must not flash a console window for every ffmpeg run.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Lossless cut starting exactly at the keyframe `start`, optionally `length` seconds long.
fn cut(src: &Path, dst: &Path, start: f64, length: Option<f64>) -> Result<()> {
    let mut cmd = ffmpeg();
    cmd.arg("-ss").arg(format!("{start:.6}")).arg("-i").arg(src);
    if let Some(length) = length {
        cmd.arg("-t").arg(format!("{length:.6}"));
    }
    cmd.args([
        "-map",
        "0:v:0",
        "-map",
        "0:a?",
        "-c",
        "copy",
        "-avoid_negative_ts",
        "make_zero",
        "-movflags",
        "+faststart",
    ]);
    run_ffmpeg(cmd.arg(dst))
}

/// The output must scan clean and begin on a keyframe.
fn verify_clean(dst: &Path) -> Result<()> {
    let out = scan_file(dst)?;
    if out.bad_count() > 0 || out.samples.first().is_none_or(|s| !s.key) {
        return err(format!("{}: output failed verification", name(dst)));
    }
    Ok(())
}

/// Runs `make` on a temporary file next to `dst` and gives it the final name only if it succeeds.
/// A failed or interrupted fix must never leave something that looks like a finished one.
fn write_output(dst: &Path, make: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    // Unique, so two fixes of the same clip do not write to one file. The real name goes last
    // because ffmpeg picks the container from the extension.
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dst.with_file_name(format!(".partial-{}-{n}-{}", std::process::id(), name(dst)));
    let done = make(&tmp).and_then(|()| Ok(fs::rename(&tmp, dst)?));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// Re-encode the video with the corrupted spans drawn black; audio is copied untouched.
///
/// The fps filter first turns the video into constant frame rate so that frames the decoder
/// dropped (it may refuse corrupted samples) are filled in and the span still lasts as long as before.
fn pad(src: &Path, dst: &Path, report: &Report, opts: &Options) -> Result<()> {
    let enable: Vec<String> = report
        .pad_spans()
        .iter()
        .map(|(a, b)| format!("gte(t,{a:.6})*lt(t,{:.6})", b.unwrap_or(1e9)))
        .collect();
    let vf = format!(
        "fps={}:start_time=0,drawbox=x=0:y=0:w=iw:h=ih:color=black:t=fill:enable='{}'",
        report.fps,
        enable.join("+")
    );
    let mut cmd = ffmpeg();
    cmd.arg("-i").arg(src).args([
        "-map",
        "0:v:0",
        "-map",
        "0:a?",
        "-vf",
        &vf,
        "-c:v",
        &opts.encoder,
    ]);
    if opts.encoder.ends_with("_nvenc") {
        cmd.args(["-rc", "vbr", "-cq", &opts.crf.to_string(), "-b:v", "0"]);
    } else {
        cmd.args(["-crf", &opts.crf.to_string()]);
    }
    cmd.args(["-c:a", "copy", "-movflags", "+faststart"]);
    run_ffmpeg(cmd.arg(dst))
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Fix one clip. Returns the lines to print; never touches the input.
pub fn fix_file(src: &Path, opts: &Options) -> Result<Vec<String>> {
    let report = scan_file(src)?;
    let n = name(src);
    if report.unsupported {
        return Ok(vec![format!(
            "{n}: unsupported codec {:?}, skipped",
            report.codec
        )]);
    }
    if report.bad_count() == 0 {
        return Ok(vec![format!("{n}: clean, skipped")]);
    }

    // (output, cut start, cut length)
    let mut jobs: Vec<(PathBuf, f64, Option<f64>)> = Vec::new();
    match opts.mode {
        Mode::Trim => match report.trim_start() {
            Some(start) => jobs.push((opts.out.join(&n), start, None)),
            None => {
                return Ok(vec![format!(
                    "{n}: no clean keyframe after the corruption, skipped"
                )])
            }
        },
        Mode::Segments => {
            let long_enough =
                |&(a, b): &(f64, Option<f64>)| b.unwrap_or(report.duration) - a >= opts.min_seconds;
            let stem = src.file_stem().unwrap_or_default().to_string_lossy();
            let ext = src
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();
            for (i, &(a, b)) in report
                .segments()
                .iter()
                .filter(|s| long_enough(s))
                .enumerate()
            {
                jobs.push((
                    opts.out.join(format!("{stem}.part{}{ext}", i + 1)),
                    a,
                    b.map(|b| b - a),
                ));
            }
            if jobs.is_empty() {
                return Ok(vec![format!(
                    "{n}: no clean segment of at least {}s, skipped",
                    opts.min_seconds
                )]);
            }
        }
        Mode::Pad => jobs.push((opts.out.join(&n), 0.0, None)),
    }

    if let Some((dst, _, _)) = jobs.iter().find(|(dst, _, _)| dst.exists()) {
        if !opts.force {
            return Ok(vec![format!(
                "{n}: output exists ({}), skipped (use --force)",
                name(dst)
            )]);
        }
    }
    fs::create_dir_all(&opts.out)?;

    let mut lines = Vec::new();
    for (dst, start, length) in jobs {
        if opts.mode == Mode::Pad {
            write_output(&dst, |tmp| pad(src, tmp, &report, opts))?;
            lines.push(format!(
                "{n}: padded {} span(s) -> {}",
                report.pad_spans().len(),
                dst.display()
            ));
        } else {
            write_output(&dst, |tmp| {
                cut(src, tmp, start, length)?;
                verify_clean(tmp)
            })?;
            lines.push(format!("{n}: cut at {start:.3}s -> {}", dst.display()));
        }
    }
    Ok(lines)
}

/// Fix one clip and print the outcome. Returns false on error.
pub fn run(src: &Path, opts: &Options) -> bool {
    match fix_file(src, opts) {
        Ok(lines) => {
            lines.iter().for_each(|l| println!("{l}"));
            true
        }
        Err(Error(e)) => {
            eprintln!("{}: error: {e}", name(src));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_output_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("clipfix-output-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dst = dir.join("clip.mp4");

        let failed = write_output(&dst, |tmp| {
            fs::write(tmp, "half")?;
            assert!(!dst.exists());
            err("disk full")
        });
        assert!(failed.is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // With --force, a failure also keeps the output that was already there.
        fs::write(&dst, "good").unwrap();
        assert!(write_output(&dst, |_| err("disk full")).is_err());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "good");

        write_output(&dst, |tmp| Ok(fs::write(tmp, "better")?)).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "better");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
