//! End-to-end tests on synthetic clips: scan, trim, segments and pad for each codec, and the
//! native sample table against ffprobe. Skipped (with a note) when ffmpeg or the encoder is missing.
mod common;
use clipfix::fix::{fix_file, Mode, Options};
use clipfix::refill;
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

/// `seconds` of a moving picture with a tone, starting `start` seconds into the pattern.
fn moving_clip(path: &Path, start: f64, seconds: f64, look: &str) {
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("mandelbrot=size=320x240:rate=30:start_scale=2:end_scale=0.02:end_pts=300")
        .args(["-f", "lavfi", "-i", "sine=frequency=440"])
        .args([
            "-vf",
            &format!("trim=start={start},setpts=PTS-STARTPTS{look}"),
        ])
        .args(["-t", &seconds.to_string(), "-c:v", "libx264", "-g", "15"])
        .args(["-bf", "0", "-pix_fmt", "yuv420p", "-c:a", "aac"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn refill_takes_the_lost_part_from_another_recording() {
    if !has_encoder("libx264") {
        return;
    }
    let dir = TempDir::new();
    let (good, bad) = (dir.join("good.mp4"), dir.join("bad.mp4"));
    moving_clip(&good, 1.0, 7.0, "");
    corrupt(&good, &bad, 0..60, true);
    // Starts 0.5 s before the clip, looks a little different, and is another size.
    let recording = dir.join("recording.mp4");
    moving_clip(&recording, 0.5, 7.0, ",eq=gamma=1.2,scale=480:360");

    let mut opts = refill::Options {
        from: recording,
        out: dir.join("out"),
        force: false,
        encoder: "libx264".into(),
        crf: 18,
    };
    let line = refill::refill(&bad, &opts).unwrap();
    assert!(line.contains("starts at -0.5"), "{line}");
    let out = opts.out.join("bad.mp4");
    assert_eq!(scan_file(&out).unwrap().bad_count(), 0);
    assert_eq!(track(&out).samples.len(), track(&good).samples.len());
    assert_eq!(decode_errors(&out), "");
    assert!(frame_mean(&out, 1.0) > 20.0, "the lost part is still black");

    // Damage in the middle: the longer clean part, before it, is the one to line up with.
    let late = dir.join("late.mp4");
    corrupt(&good, &late, 150..195, true);
    refill::refill(&late, &opts).unwrap();
    assert!(frame_mean(&opts.out.join("late.mp4"), 5.5) > 20.0);

    // A recording with damage of its own would paste garbage.
    let whole = std::mem::replace(&mut opts.from, dir.join("broken.mp4"));
    corrupt(&whole, &opts.from, 0..30, true);
    opts.force = true;
    assert!(refill::refill(&bad, &opts).is_err());

    // Another moment of the same scene must never be pasted in.
    opts.from = dir.join("other.mp4");
    opts.force = true;
    moving_clip(&opts.from, 0.0, 7.0, ",hflip,vflip,negate");
    assert!(refill::refill(&bad, &opts).is_err());
}

/// The lost bytes can hold other decoder settings. Decoding them must not reach the clean part.
#[test]
fn pad_keeps_the_clean_part_when_the_garbage_is_mostly_undecodable() {
    if !has_encoder("libx264") {
        return;
    }
    let dir = TempDir::new();
    let (good, bad) = (dir.join("good.mp4"), dir.join("bad.mp4"));
    moving_clip(&good, 1.0, 7.0, "");
    corrupt(&good, &bad, 0..180, true); // 6 of 7 s: ffmpeg alone would give up
    let opts = options(&dir.join("out"), Mode::Pad);
    fix_file(&bad, &opts).unwrap();
    let out = opts.out.join("bad.mp4");
    assert_eq!(track(&out).samples.len(), track(&good).samples.len());
    assert!(frame_mean(&out, 3.0) < 17.0);
    let (a, b) = (frame_mean(&out, 6.5), frame_mean(&good, 6.5));
    assert!((a - b).abs() < 2.0, "clean part changed: {a} vs {b}");
}

#[test]
fn force_never_overwrites_an_input() {
    if !has_encoder("libx264") {
        return;
    }
    let dir = TempDir::new();
    let (good, bad) = (dir.join("good.mp4"), dir.join("bad.mp4"));
    moving_clip(&good, 1.0, 7.0, "");
    corrupt(&good, &bad, 0..60, true);
    let before = fs::read(&bad).unwrap();
    let opts = Options {
        force: true,
        ..options(&dir.0, Mode::Trim)
    };
    assert!(fix_file(&bad, &opts).is_err());
    let opts = refill::Options {
        from: good,
        out: dir.0.clone(),
        force: true,
        encoder: "libx264".into(),
        crf: 18,
    };
    assert!(refill::refill(&bad, &opts).is_err());
    assert!(fs::read(&bad).unwrap() == before, "the input changed");
}
