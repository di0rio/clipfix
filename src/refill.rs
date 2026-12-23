//! Fill the corrupted span with a second recording of the same moment, such as the game's own
//! replay played back and recorded again. The original audio and every clean frame stay.
//!
//! The recording is lined up by picture: the part of the clip that survived is compared with it at
//! every possible offset. Audio is not used, because a replay has no voice chat and may mix the
//! game sounds differently.
use crate::error::{err, Result};
use crate::fix::{ffmpeg, name, pad, protect_input, run_ffmpeg, write_output};
use crate::scan::scan_file;
use clap::Args;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Args, Clone, Debug)]
pub struct Options {
    /// Recording of the same moment (same player's view, normal speed)
    #[arg(long)]
    pub from: PathBuf,
    /// Output folder
    #[arg(long)]
    pub out: PathBuf,
    /// Overwrite an existing output
    #[arg(long)]
    pub force: bool,
    /// ffmpeg video encoder
    #[arg(long, default_value = "libx264")]
    pub encoder: String,
    /// Quality (-crf, or -cq for NVENC encoders)
    #[arg(long, default_value_t = 18)]
    pub crf: u32,
}

const W: usize = 64;
const H: usize = 36;
/// Seconds of surviving video compared with the recording.
const COMPARE: f64 = 20.0;
/// Least overlap, in seconds, that can prove the two show the same moment.
const MIN_OVERLAP: f64 = 3.0;
/// Mean correlation of the thumbnails: 1 is the same picture, about 0 is unrelated.
const MIN_SCORE: f64 = 0.7;
/// The best offset must beat every offset more than a second away by this much.
const MIN_MARGIN: f64 = 0.1;

/// A small gray picture with zero mean and unit length, so a dot product is a correlation.
type Thumb = Vec<f32>;

fn normalize(px: &[u8]) -> Thumb {
    let mean = px.iter().map(|&p| p as f32).sum::<f32>() / px.len() as f32;
    let mut v: Thumb = px.iter().map(|&p| p as f32 - mean).collect();
    let len = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    // A flat picture (black, loading screen) says nothing about the moment: it stays all zero.
    if len > px.len() as f32 * 0.02 {
        v.iter_mut().for_each(|x| *x /= len);
    } else {
        v.fill(0.0);
    }
    v
}

fn thumbs(path: &Path, fps: &str, start: f64, length: Option<f64>) -> Result<Vec<Thumb>> {
    let mut cmd = ffmpeg();
    cmd.arg("-ss").arg(format!("{start:.6}"));
    if let Some(length) = length {
        cmd.arg("-t").arg(format!("{length:.6}"));
    }
    // The middle of the screen: the HUD around it differs between a game and its replay.
    let vf = format!(
        "fps={fps}:start_time=0,crop=iw*0.7:ih*0.6:iw*0.15:ih*0.15,scale={W}:{H}:flags=area,format=gray"
    );
    cmd.arg("-i")
        .arg(path)
        .args(["-map", "0:v:0", "-vf", &vf, "-f", "rawvideo", "-"]);
    let raw = run_ffmpeg(&mut cmd)?;
    Ok(raw
        .as_chunks::<{ W * H }>()
        .0
        .iter()
        .map(|px| normalize(px))
        .collect())
}

/// Mean correlation when clip frame `i` is recording frame `i + offset`, or None without
/// enough overlap. `step` skips frames to save time.
fn score(clip: &[Thumb], rec: &[Thumb], offset: i64, min: usize, step: usize) -> Option<f64> {
    let first = (-offset).max(0) as usize;
    let last = (rec.len() as i64 - offset).clamp(0, clip.len() as i64) as usize;
    if last < first + min {
        return None;
    }
    let (mut sum, mut n) = (0.0, 0);
    for i in (first..last).step_by(step) {
        let other = &rec[(i as i64 + offset) as usize];
        sum += clip[i].iter().zip(other).map(|(a, b)| a * b).sum::<f32>() as f64;
        n += 1;
    }
    Some(sum / n as f64)
}

/// The offset (in frames) at which the recording shows what the clip shows, and its score.
fn align(clip: &[Thumb], rec: &[Thumb], fps: f64) -> Result<(i64, f64)> {
    let min = (MIN_OVERLAP * fps) as usize;
    let step = (fps / 10.0).max(1.0) as usize;
    let all: Vec<(i64, f64)> = (-(clip.len() as i64)..rec.len() as i64)
        .filter_map(|o| Some((o, score(clip, rec, o, min, step)?)))
        .collect();
    let Some(&(best, top)) = all.iter().max_by(|a, b| a.1.total_cmp(&b.1)) else {
        return err(format!(
            "the recording must also show at least {MIN_OVERLAP} s of the clean part of the clip"
        ));
    };
    let rival = all
        .iter()
        .filter(|(o, _)| (o - best).abs() as f64 > fps)
        .map(|x| x.1)
        .fold(0.0, f64::max);
    if top < MIN_SCORE || top - rival < MIN_MARGIN {
        return err(format!(
            "the recording does not show the same moment (best match {top:.2}, next {rival:.2})"
        ));
    }

    // Played back at another speed, the two halves of the overlap line up at different offsets.
    let first = (-best).max(0) as usize;
    let last = (rec.len() as i64 - best).min(clip.len() as i64) as usize;
    let mid = (first + last) / 2;
    let near = |part: std::ops::Range<usize>| {
        let at = |o: i64| score(&clip[part.clone()], rec, o + part.start as i64, 1, 1);
        // While the player stands still every offset fits, so only a clearly better one counts.
        let here = at(best).unwrap_or(0.0);
        (best - 30..=best + 30)
            .filter_map(|o| Some((o, at(o)?)))
            .filter(|x| x.1 > here + 0.02)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(best, |x| x.0)
    };
    let drift = (near(first..mid) - near(mid..last)).abs();
    if drift > (fps / 10.0) as i64 {
        return err(format!(
            "the recording drifts by {drift} frames: play the replay at normal speed, without pausing"
        ));
    }
    Ok((best, top))
}

fn fps_value(fps: &str) -> f64 {
    let (n, d) = fps.split_once('/').unwrap_or((fps, "1"));
    n.parse::<f64>().unwrap_or(60.0) / d.parse::<f64>().unwrap_or(1.0)
}

/// Refill one clip. Returns the line to print; never touches the inputs.
pub fn refill(src: &Path, opts: &Options) -> Result<String> {
    let report = scan_file(src)?;
    let n = name(src);
    if report.unsupported || report.bad_count() == 0 {
        return Ok(format!("{n}: nothing to refill, skipped"));
    }
    let dst = opts.out.join(&n);
    protect_input(src, &dst)?;
    protect_input(&opts.from, &dst)?;
    if dst.exists() && !opts.force {
        return Ok(format!("{n}: output exists, skipped (use --force)"));
    }
    // Other containers (mkv) cannot be scanned; they do not come from the recorder with the bug.
    if scan_file(&opts.from).is_ok_and(|r| r.bad_count() > 0) {
        return err("the recording is corrupted too: cut it first with `clipfix fix`");
    }
    // The longest clean part is the best evidence.
    let longest = report
        .segments()
        .into_iter()
        .map(|(a, b)| (a, b.unwrap_or(report.duration) - a))
        .max_by(|a, b| a.1.total_cmp(&b.1));
    let Some((clean, length)) = longest else {
        return err("no clean part left to line the recording up with");
    };

    let fps = fps_value(&report.fps);
    let clip = thumbs(src, &report.fps, clean, Some(length.min(COMPARE)))?;
    let rec = thumbs(&opts.from, &report.fps, 0.0, None)?;
    let (offset, score) = align(&clip, &rec, fps)?;
    let shift = clean - offset as f64 / fps;

    let end = shift + rec.len() as f64 / fps;
    let missing: f64 = report
        .pad_spans()
        .iter()
        .map(|&(a, b)| {
            let b = b.unwrap_or(report.duration);
            (b - a) - (b.min(end) - a.max(shift)).max(0.0)
        })
        .sum();

    fs::create_dir_all(&opts.out)?;
    write_output(&dst, |tmp| {
        let recording = Some((opts.from.as_path(), shift));
        pad(src, tmp, &report, recording, &opts.encoder, opts.crf)
    })?;
    let mut line = format!(
        "{n}: refilled, recording starts at {shift:.3}s of the clip (match {score:.2}) -> {}",
        dst.display()
    );
    if missing > 0.5 / fps {
        line += &format!("\n  {missing:.2}s are not in the recording and stay black");
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smoothly moving picture; `seed` picks the scene.
    fn scene(seed: usize, frames: std::ops::Range<usize>) -> Vec<Thumb> {
        frames
            .map(|t| {
                let px: Vec<u8> = (0..W * H)
                    .map(|i| {
                        let (x, y) = ((i % W) as f64, (i / W) as f64);
                        let (t, s) = (t as f64 / 15.0, seed as f64);
                        let v = (x / 5.0 + t * (1.0 + s) + (t * 0.7).sin() * 4.0).sin()
                            + (y / 4.0 + s * 2.0 + (t * 0.31).cos() * 6.0).cos();
                        (128.0 + v * 50.0) as u8
                    })
                    .collect();
                normalize(&px)
            })
            .collect()
    }

    #[test]
    fn finds_the_offset_on_both_sides() {
        let clip = scene(0, 300..600);
        assert_eq!(align(&clip, &scene(0, 100..700), 30.0).unwrap().0, 200);
        // The recording starts after the clean part does.
        assert_eq!(align(&clip, &scene(0, 400..900), 30.0).unwrap().0, -100);
    }

    #[test]
    fn refuses_another_moment_a_still_picture_and_another_speed() {
        let clip = scene(0, 300..600);
        assert!(align(&clip, &scene(3, 0..900), 30.0).is_err());
        assert!(align(&clip, &vec![clip[0].clone(); 900], 30.0).is_err());
        assert!(align(&clip, &vec![vec![0.0; W * H]; 900], 30.0).is_err());
        assert!(align(&clip, &scene(0, 590..700), 30.0).is_err()); // 10 frames of overlap
        let slower: Vec<Thumb> = scene(0, 250..650)
            .iter()
            .enumerate()
            .flat_map(|(i, t)| vec![t.clone(); if i % 12 == 0 { 2 } else { 1 }])
            .collect();
        assert!(align(&clip, &slower, 30.0).is_err());
    }

    #[test]
    fn standing_still_is_not_drift() {
        let mut clip = scene(0, 300..450);
        clip.extend(vec![clip[149].clone(); 150]);
        let mut rec = scene(0, 200..450);
        rec.extend(vec![clip[149].clone(); 250]);
        assert_eq!(align(&clip, &rec, 30.0).unwrap().0, 100);
    }
}
