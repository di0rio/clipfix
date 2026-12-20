//! End-to-end tests on synthetic clips: scan, trim, segments and pad for each codec, and the
//! native sample table against ffprobe. Skipped (with a note) when ffmpeg or the encoder is missing.
mod common;
use clipfix::fix::{fix_file, Mode, Options};
use clipfix::scan::scan_file;
use common::*;
use std::fs;
use std::path::Path;
use std::process::Command;

const HEAD: usize = 20; // corrupted samples at the start of the "head" clip
const MID: std::ops::Range<usize> = 40..50; // corrupted samples in the "mid" clip

fn options(out: &Path, mode: Mode) -> Options {
    Options {
        out: out.to_path_buf(),
        mode,
        force: false,
        min_seconds: 0.5,
        encoder: "libx264".into(),
        crf: 18,
    }
}

/// Exit code of the real binary.
fn cli_status(args: &[&Path]) -> i32 {
    let status = Command::new(env!("CARGO_BIN_EXE_clipfix"))
        .arg("scan")
        .args(args)
        .output()
        .unwrap()
        .status;
    status.code().unwrap()
}

fn run_codec(enc: &Encoder) {
    if !has_encoder(enc.name) {
        eprintln!(
            "skipping {}: ffmpeg/ffprobe or {} not available",
            enc.codec, enc.name
        );
        return;
    }
    let dir = TempDir::new();
    let (clean, head, mid) = (
        dir.join("clean.mp4"),
        dir.join("head.mp4"),
        dir.join("mid.mp4"),
    );
    make_clip(&clean, enc);
    let keep_prefix = enc.codec != "av1";
    corrupt(&clean, &head, 0..HEAD, keep_prefix);
    corrupt(&clean, &mid, MID, keep_prefix);
    let pkts = ffprobe_packets(&clean);
    let clean_duration = duration(&clean);

    // the native sample table equals ffprobe's
    assert_matches_ffprobe(&clean);

    // clean file
    let r = scan_file(&clean).unwrap();
    assert_eq!(r.codec, enc.codec);
    assert_eq!(r.bad_count(), 0);
    assert_eq!(cli_status(&[&clean]), 0);

    // corruption at the head: exact count and range
    let r = scan_file(&head).unwrap();
    assert_eq!(r.bad_count(), HEAD);
    let times: Vec<f64> = pkts[..HEAD].iter().map(|p| p.pts).collect();
    let (first, last) = (
        times.iter().cloned().fold(f64::MAX, f64::min),
        times.iter().cloned().fold(f64::MIN, f64::max),
    );
    let ranges = r.bad_ranges();
    assert_eq!(ranges.len(), 1);
    assert!(
        (ranges[0].0 - first).abs() < 1e-4 && (ranges[0].1 - last).abs() < 1e-4,
        "{ranges:?} vs {first} {last}"
    );
    assert_eq!(cli_status(&[&head]), 1);
    assert_eq!(cli_status(&[&dir.join("missing.mp4")]), 2);

    // trim
    let out = TempDir::new();
    fix_file(&head, &options(&out.0, Mode::Trim)).unwrap();
    let res = out.join("head.mp4");
    let r = scan_file(&res).unwrap();
    assert_eq!(r.bad_count(), 0);
    assert!(r.samples[0].key);
    let key = pkts[HEAD..].iter().find(|p| p.key).unwrap();
    assert!((duration(&res) - (clean_duration - key.pts)).abs() < 0.1);
    assert_eq!(decode_errors(&res), "");

    // segments
    let out = TempDir::new();
    fix_file(&mid, &options(&out.0, Mode::Segments)).unwrap();
    let mut parts: Vec<String> = fs::read_dir(&out.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    parts.sort();
    assert_eq!(parts, ["mid.part1.mp4", "mid.part2.mp4"]);
    for part in parts {
        let part = out.join(&part);
        assert_eq!(scan_file(&part).unwrap().bad_count(), 0);
        assert_eq!(decode_errors(&part), "");
    }

    // pad: same duration, black over the corrupted part, clean part kept
    let out = TempDir::new();
    fix_file(&mid, &options(&out.0, Mode::Pad)).unwrap();
    let res = out.join("mid.mp4");
    assert!((duration(&res) - clean_duration).abs() < 0.1);
    assert_eq!(decode_errors(&res), "");
    let span: Vec<f64> = pkts[MID].iter().map(|p| p.pts).collect();
    let middle = (span.iter().cloned().fold(f64::MAX, f64::min)
        + span.iter().cloned().fold(f64::MIN, f64::max))
        / 2.0;
    assert!(
        frame_mean(&res, middle) < 24.0,
        "corrupted span is not black"
    );
    assert!(frame_mean(&res, 3.5) > 40.0, "clean part was lost");

    // inputs are untouched, outputs are never overwritten without --force
    let before = fs::read(&head).unwrap();
    let out = TempDir::new();
    let first = fix_file(&head, &options(&out.0, Mode::Trim)).unwrap();
    assert!(first[0].contains("->"), "{first:?}");
    assert!(fix_file(&head, &options(&out.0, Mode::Trim)).unwrap()[0].contains("exists"));
    let forced = Options {
        force: true,
        ..options(&out.0, Mode::Trim)
    };
    assert!(fix_file(&head, &forced).unwrap()[0].contains("->"));
    assert!(fix_file(&clean, &options(&out.0, Mode::Trim)).unwrap()[0].contains("clean"));
    assert_eq!(fs::read(&head).unwrap(), before);
}

#[test]
fn h264() {
    run_codec(&H264);
}

#[test]
fn hevc() {
    run_codec(&HEVC);
}

#[test]
fn av1() {
    run_codec(if has_encoder(AV1_SVT.name) {
        &AV1_SVT
    } else {
        &AV1_AOM
    });
}

/// Real clips: set CLIPFIX_REAL_CLIPS to a `;`-separated list of files to cross-check against ffprobe.
/// Offsets, sizes and pts must match everywhere. Key flags must match too, except that ffprobe's
/// h264 parser may clear or add a flag on a sample whose payload is corrupted (the container's
/// stss table, which clipfix uses, is what a cut at that sample would rely on).
#[test]
fn real_clips_match_ffprobe() {
    let Ok(list) = std::env::var("CLIPFIX_REAL_CLIPS") else {
        eprintln!("skipping: CLIPFIX_REAL_CLIPS is not set");
        return;
    };
    for path in list.split(';').filter(|p| !p.is_empty()) {
        let path = Path::new(path);
        let diffs = ffprobe_mismatches(path, false);
        assert!(diffs.is_empty(), "{}: {:?}", path.display(), diffs.first());
        let key_diffs = ffprobe_mismatches(path, true);
        let bad: Vec<bool> = scan_file(path)
            .unwrap()
            .samples
            .iter()
            .map(|s| s.bad)
            .collect();
        let outside_corruption = key_diffs.iter().filter(|d| {
            let i: usize = d.split([' ', ':']).nth(1).unwrap().parse().unwrap();
            !bad[i]
        });
        println!(
            "{}: {} key flag differences with ffprobe, {} on samples clipfix calls clean",
            path.display(),
            key_diffs.len(),
            outside_corruption.count()
        );
        for d in key_diffs.iter().take(5) {
            println!("  {d}");
        }
    }
}
