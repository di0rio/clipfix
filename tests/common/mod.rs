//! Shared helpers: synthetic clips made with ffmpeg, in-place corruption, ffprobe cross-checks.
#![allow(dead_code)]
use clipfix::mp4::{self, Track};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

pub struct Encoder {
    pub name: &'static str,  // ffmpeg encoder name
    pub codec: &'static str, // codec name clipfix reports
    pub args: &'static [&'static str],
}

pub const H264: Encoder = Encoder {
    name: "libx264",
    codec: "h264",
    args: &["-c:v", "libx264", "-g", "15", "-sc_threshold", "0"],
};
pub const HEVC: Encoder = Encoder {
    name: "libx265",
    codec: "hevc",
    args: &[
        "-c:v",
        "libx265",
        "-x265-params",
        "keyint=15:min-keyint=15:scenecut=0:open-gop=0:log-level=error",
    ],
};
pub const AV1_SVT: Encoder = Encoder {
    name: "libsvtav1",
    codec: "av1",
    args: &["-c:v", "libsvtav1", "-g", "15"],
};
pub const AV1_AOM: Encoder = Encoder {
    name: "libaom-av1",
    codec: "av1",
    args: &[
        "-c:v",
        "libaom-av1",
        "-g",
        "15",
        "-cpu-used",
        "8",
        "-row-mt",
        "1",
    ],
};

/// xorshift64: tiny and deterministic, so tests need no rand crate.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn fill(&mut self, bytes: &mut [u8]) {
        bytes
            .iter_mut()
            .for_each(|b| *b = (self.next() >> 24) as u8);
    }
}

/// A temporary folder removed on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("clipfix-test-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// True when ffmpeg, ffprobe and the encoder are all available.
pub fn has_encoder(name: &str) -> bool {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output();
    let has_probe = Command::new("ffprobe").arg("-version").output().is_ok();
    has_probe
        && out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&format!(" {name} ")))
}

/// 4 s of testsrc + sine, 30 fps, a keyframe every 0.5 s.
pub fn make_clip(path: &Path, enc: &Encoder) {
    let status = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x240:rate=30:duration=4",
        ])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"])
        .args(enc.args)
        .args([
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
        ])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg could not make the clip");
}

pub struct Packet {
    pub pos: u64,
    pub size: u32,
    pub pts: f64,
    pub key: bool,
}

/// The video packets as ffprobe sees them.
pub fn ffprobe_packets(path: &Path) -> Vec<Packet> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts_time,pos,size,flags",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success(), "ffprobe failed");
    let text = String::from_utf8_lossy(&out.stdout);
    let mut packets = Vec::new();
    let mut current: Option<Packet> = None;
    for line in text.lines() {
        match line.split_once('=') {
            _ if line == "[PACKET]" => {
                current = Some(Packet {
                    pos: 0,
                    size: 0,
                    pts: 0.0,
                    key: false,
                })
            }
            _ if line == "[/PACKET]" => packets.extend(current.take()),
            Some((key, value)) => {
                if let Some(p) = current.as_mut() {
                    match key {
                        "pts_time" => p.pts = value.parse().unwrap_or(f64::NAN),
                        "pos" => p.pos = value.parse().unwrap(),
                        "size" => p.size = value.parse().unwrap(),
                        "flags" => p.key = value.starts_with('K'),
                        _ => {}
                    }
                }
            }
            None => {}
        }
    }
    packets
}

pub fn track(path: &Path) -> Track {
    mp4::read_track(&mut File::open(path).unwrap()).unwrap()
}

/// Differences between the native sample table and ffprobe's packet list (empty when they agree;
/// pts must be within 1 ms). Key flags are compared only when `keys` is set.
pub fn ffprobe_mismatches(path: &Path, keys: bool) -> Vec<String> {
    let native = track(path).samples;
    let probe = ffprobe_packets(path);
    if native.len() != probe.len() {
        return vec![format!("sample count {} vs {}", native.len(), probe.len())];
    }
    let mut diffs = Vec::new();
    for (i, (n, p)) in native.iter().zip(&probe).enumerate() {
        if (n.pos, n.size) != (p.pos, p.size)
            || (n.pts - p.pts).abs() >= 0.001
            || (keys && n.key != p.key)
        {
            diffs.push(format!(
                "sample {i}: native pos {} size {} pts {:.6} key {}, ffprobe pos {} size {} pts {:.6} key {}",
                n.pos, n.size, n.pts, n.key, p.pos, p.size, p.pts, p.key
            ));
        }
    }
    diffs
}

pub fn assert_matches_ffprobe(path: &Path) {
    let diffs = ffprobe_mismatches(path, true);
    assert!(
        diffs.is_empty(),
        "{}: {} differences, first: {:?}",
        path.display(),
        diffs.len(),
        diffs.first()
    );
}

/// Copy `src` to `dst`, replacing the payload of the given video samples with random bytes.
/// `keep_prefix` keeps the 4-byte NAL length (H.264/HEVC, like the real corruption); AV1 has no
/// length prefix, so the whole sample is overwritten.
pub fn corrupt(src: &Path, dst: &Path, samples: std::ops::Range<usize>, keep_prefix: bool) {
    let table = track(src).samples;
    let mut data = fs::read(src).unwrap();
    let mut rng = Rng(1234);
    let skip = if keep_prefix { 4 } else { 0 };
    for s in &table[samples] {
        let (start, end) = (s.pos as usize + skip, (s.pos + s.size as u64) as usize);
        rng.fill(&mut data[start..end]);
    }
    fs::write(dst, data).unwrap();
}

/// Lines printed by a full decode with `ffmpeg -v error` (empty for a good file).
pub fn decode_errors(path: &Path) -> String {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

pub fn duration(path: &Path) -> f64 {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

/// Mean luma (0..255) of the frame at time `t`.
pub fn frame_mean(path: &Path, t: f64) -> f64 {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-ss", &t.to_string(), "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-pix_fmt", "gray", "-f", "rawvideo", "-"])
        .stderr(Stdio::null())
        .output()
        .unwrap();
    out.stdout.iter().map(|&b| b as f64).sum::<f64>() / out.stdout.len() as f64
}
