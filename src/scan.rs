//! Scan a clip: parse its sample tables natively and flag corrupted video samples.
use crate::error::Result;
use crate::mp4::{self, Codec, Sample};
use crate::validate::Validator;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};

pub const EXTENSIONS: [&str; 3] = ["mp4", "mov", "m4v"];

/// Longest run of "clean" samples between corrupted ones that is still treated as corrupted.
const ISLAND: usize = 2;

pub struct Report {
    pub path: PathBuf,
    pub codec: String,
    pub duration: f64,
    pub fps: String, // as ffmpeg's fps filter takes it, e.g. "60" or "60000/1001"
    pub samples: Vec<Sample>,
    pub unsupported: bool,
}

impl Report {
    pub fn bad_count(&self) -> usize {
        self.samples.iter().filter(|s| s.bad).count()
    }

    /// Consecutive samples that are all corrupted or all clean: (corrupted, index range).
    pub fn runs(&self) -> Vec<(bool, Range<usize>)> {
        let mut runs: Vec<(bool, Range<usize>)> = Vec::new();
        for (i, s) in self.samples.iter().enumerate() {
            match runs.last_mut() {
                Some((bad, range)) if *bad == s.bad => range.end = i + 1,
                _ => runs.push((s.bad, i..i + 1)),
            }
        }
        runs
    }

    fn run(&self, range: &Range<usize>) -> &[Sample] {
        &self.samples[range.clone()]
    }

    /// (first pts, last pts) of each run of consecutive corrupted samples.
    pub fn bad_ranges(&self) -> Vec<(f64, f64)> {
        self.runs()
            .iter()
            .filter(|(bad, _)| *bad)
            .map(|(_, r)| {
                let pts = self.run(r).iter().map(|s| s.pts);
                (
                    pts.clone().fold(f64::INFINITY, f64::min),
                    pts.fold(f64::NEG_INFINITY, f64::max),
                )
            })
            .collect()
    }

    /// (start, end) of the clean runs, each starting at a keyframe. `end` (the dts of the next
    /// corrupted sample) is None at the end of the file.
    pub fn segments(&self) -> Vec<(f64, Option<f64>)> {
        let runs = self.runs();
        let mut out = Vec::new();
        for (i, (bad, range)) in runs.iter().enumerate() {
            let key = self.run(range).iter().find(|s| s.key);
            if let (false, Some(key)) = (bad, key) {
                out.push((
                    key.pts,
                    runs.get(i + 1)
                        .map(|(_, next)| self.samples[next.start].dts),
                ));
            }
        }
        out
    }

    /// pts of the first keyframe after the last corrupted sample, or None if there is none.
    pub fn trim_start(&self) -> Option<f64> {
        let last_bad = self.samples.iter().rposition(|s| s.bad)?;
        self.samples[last_bad + 1..]
            .iter()
            .find(|s| s.key)
            .map(|s| s.pts)
    }

    /// (start, end) to blank out: each corrupted run up to the next keyframe (None = to the end).
    pub fn pad_spans(&self) -> Vec<(f64, Option<f64>)> {
        let runs = self.runs();
        let mut out = Vec::new();
        for (i, (bad, range)) in runs.iter().enumerate() {
            if *bad {
                let start = self
                    .run(range)
                    .iter()
                    .map(|s| s.pts)
                    .fold(f64::INFINITY, f64::min);
                let next_key = runs[i + 1..]
                    .iter()
                    .find_map(|(_, r)| self.run(r).iter().find(|s| s.key));
                out.push((start, next_key.map(|s| s.pts)));
            }
        }
        out
    }

    pub fn to_json(&self) -> String {
        let num = |t: f64| format!("{t:.6}");
        let opt = |t: Option<f64>| t.map_or("null".to_string(), num);
        let ranges: Vec<String> = self
            .bad_ranges()
            .iter()
            .map(|(a, b)| format!("[{}, {}]", num(*a), num(*b)))
            .collect();
        let segments: Vec<String> = self
            .segments()
            .iter()
            .map(|(a, b)| format!("[{}, {}]", num(*a), opt(*b)))
            .collect();
        format!(
            "  {{\n    \"path\": {},\n    \"codec\": {},\n    \"packets\": {},\n    \"corrupted\": {},\n    \"corrupted_ranges\": [{}],\n    \"clean_segments\": [{}],\n    \"unsupported\": {}\n  }}",
            json_string(&self.path.to_string_lossy()),
            json_string(&self.codec),
            self.samples.len(),
            self.bad_count(),
            ranges.join(", "),
            segments.join(", "),
            self.unsupported
        )
    }
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

/// Scan one clip. Fails when it cannot be parsed (not an MP4/MOV, fragmented, damaged tables).
pub fn scan_file(path: &Path) -> Result<Report> {
    let mut file = File::open(path)?;
    let track = mp4::read_track(&mut file)?;
    let mut report = Report {
        path: path.to_path_buf(),
        codec: track.codec.name().to_string(),
        duration: track.duration,
        fps: fps(track.samples.len(), track.media_secs),
        samples: track.samples,
        unsupported: false,
    };
    if let Codec::Other(_) = track.codec {
        report.unsupported = true;
        return Ok(report);
    }
    let validator = Validator::new(&track.codec, &track.config)?;
    let file_len = file.seek(SeekFrom::End(0))?;
    let mut buf = Vec::new();
    for s in &mut report.samples {
        // a sample that is not fully inside the file is corrupted
        let inside = s.pos.saturating_add(s.size as u64) <= file_len;
        let read = inside && {
            buf.resize(s.size as usize, 0);
            file.seek(SeekFrom::Start(s.pos))
                .and_then(|_| file.read_exact(&mut buf))
                .is_ok()
        };
        s.bad = !read || !validator.check(&buf);
    }
    mark_islands(&mut report);
    Ok(report)
}

/// Frame rate for ffmpeg's fps filter: NTSC rates as N*1000/1001, otherwise the nearest integer
/// when close, otherwise the plain average.
fn fps(samples: usize, secs: f64) -> String {
    if samples == 0 || secs <= 0.0 {
        return "30".into();
    }
    let rate = samples as f64 / secs;
    let nearest = rate.round().max(1.0);
    if (rate - nearest * 1000.0 / 1001.0).abs() < nearest * 0.0004 && nearest > 1.0 {
        format!("{}/1001", nearest as u64 * 1000)
    } else if (rate - nearest).abs() < nearest * 0.01 {
        format!("{}", nearest as u64)
    } else {
        format!("{rate:.3}")
    }
}

/// Treat 1-2 "clean" samples sandwiched between corrupted ones as corrupted too.
///
/// Random bytes occasionally pass the structural checks (about 0.2-0.5 % of them); a valid
/// sample isolated inside a corrupted block is far more likely one of those than real data.
fn mark_islands(report: &mut Report) {
    let runs = report.runs();
    for (bad, range) in runs.iter().skip(1).take(runs.len().saturating_sub(2)) {
        if !bad && range.len() <= ISLAND {
            for s in &mut report.samples[range.clone()] {
                s.bad = true;
            }
        }
    }
}

/// Expand files and folders (folders recursively, by extension) into clip paths.
pub fn find_clips(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut clips = Vec::new();
    for path in paths {
        if path.is_dir() {
            let mut found = Vec::new();
            collect(path, &mut found)?;
            found.sort();
            clips.extend(found);
        } else {
            clips.push(path.clone());
        }
    }
    Ok(clips)
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, out)?;
        } else if is_clip(&path) {
            out.push(path);
        }
    }
    Ok(())
}

pub fn is_clip(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTENSIONS.contains(&e.to_lowercase().as_str()))
}
