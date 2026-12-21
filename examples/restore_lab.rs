//! Research tool: what are the corrupted bytes, and can the real ones be found again?
//!
//!   cargo run --release --example restore_lab -- <clips or folder> [--out <folder>]
//!
//! For each corrupted clip it (1) tests what the bad payload is and (2) looks for a donor: another
//! clip that recorded the same moment and still has those samples intact. With --out, it writes a
//! copy with the donor's bytes put back. Inputs are only read. Nothing here invents a picture.
use clipfix::mp4::Sample;
use clipfix::scan::{find_clips, scan_file, Report};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Samples in a row whose sizes must agree. NVENC sizes vary by thousands of bytes, so a run this
/// long does not happen by chance.
const RUN: usize = 12;
/// One in this many byte windows is indexed. A copied stretch of 40 KB still hits about 10 times.
const SPARSE: u64 = 4096;

struct Clip {
    name: String,
    path: PathBuf,
    report: Report,
}

fn read_sample(f: &mut File, clip: &Clip, i: usize) -> Res<Vec<u8>> {
    let s = &clip.report.samples[i];
    let mut buf = vec![0; s.size as usize];
    f.seek(SeekFrom::Start(s.pos))?;
    f.read_exact(&mut buf)?;
    Ok(buf)
}

/// Content-chosen windows of 16 bytes, so a copy is found at any alignment.
fn windows(data: &[u8]) -> impl Iterator<Item = u64> + '_ {
    data.windows(16).filter_map(|w| {
        let a = u64::from_le_bytes(w[..8].try_into().unwrap());
        let b = u64::from_le_bytes(w[8..].try_into().unwrap());
        let h = (a ^ b.rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        // Padding repeats everywhere and proves nothing.
        let flat = a == b;
        ((h >> 32) % SPARSE == 0 && !flat).then_some(h ^ b)
    })
}

/// How far a byte histogram is from uniform, in standard deviations.
fn chi_z(hist: &[u64; 256]) -> f64 {
    let n: u64 = hist.iter().sum();
    let e = n as f64 / 256.0;
    let chi: f64 = hist.iter().map(|&c| (c as f64 - e).powi(2) / e).sum();
    (chi - 255.0) / 510f64.sqrt()
}

#[derive(Default)]
struct Stats {
    bytes: u64,
    hist: Vec<u64>,
    forbidden: u64, // 00 00 00..02, which H.264 and HEVC never contain
    ecb: u64,       // repeated 16-byte blocks
    copies: HashMap<String, u64>,
    windows: u64,
    lost_frames: u64, // [length][slice header] pairs found inside bad payloads
}

fn measure(clip: &Clip, bad: bool, index: &HashMap<u64, (u32, u32)>, clips: &[Clip]) -> Res<Stats> {
    let mut st = Stats {
        hist: vec![0; 256],
        ..Default::default()
    };
    let mut f = File::open(&clip.path)?;
    let lengths: HashSet<u32> = clip
        .report
        .samples
        .iter()
        .map(|s| s.size.saturating_sub(4))
        .collect();
    let mut blocks = HashSet::new();
    for (i, s) in clip.report.samples.iter().enumerate() {
        // 64 MB is plenty for the statistics.
        if s.bad != bad || s.size < 64 || st.bytes > 64 << 20 {
            continue;
        }
        let data = read_sample(&mut f, clip, i)?;
        let data = &data[4..];
        st.bytes += data.len() as u64;
        data.iter().for_each(|&b| st.hist[b as usize] += 1);
        st.forbidden += data
            .windows(3)
            .filter(|w| w[0] == 0 && w[1] == 0 && w[2] < 3)
            .count() as u64;
        for b in data.as_chunks::<16>().0 {
            let v = u128::from_le_bytes(*b);
            if b.iter().any(|&x| x != b[0]) && !blocks.insert(v) {
                st.ecb += 1;
            }
        }
        if bad {
            for w in windows(data) {
                st.windows += 1;
                if let Some(&(c, _)) = index.get(&w) {
                    *st.copies.entry(clips[c as usize].name.clone()).or_default() += 1;
                }
            }
            for w in data.windows(6) {
                let len = u32::from_be_bytes([w[0], w[1], w[2], w[3]]);
                let slice = (w[4] == 0x61 && w[5] & 0xfc == 0xe0) || (w[4], w[5]) == (0x65, 0xb8);
                if slice && lengths.contains(&len) {
                    st.lost_frames += 1;
                }
            }
        }
    }
    Ok(st)
}

/// The first byte of every good NVENC H.264 sample is known (65 for a keyframe, 61 otherwise), so a
/// XOR mask leaks one key byte per sample. If the key repeats with some period, samples at the same
/// place in the period show the same key byte. Returns the best period and how unlikely it is.
fn repeating_key(clip: &Clip) -> Res<(usize, f64)> {
    let mut f = File::open(&clip.path)?;
    let mut leaks = Vec::new();
    let mut offset = 0u64;
    for (i, s) in clip
        .report
        .samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.bad && s.size > 4)
    {
        let mut b = [0u8; 5];
        f.seek(SeekFrom::Start(clip.report.samples[i].pos))?;
        f.read_exact(&mut b)?;
        leaks.push((s.pos, offset, b[4] ^ if s.key { 0x65 } else { 0x61 }));
        offset += s.size as u64 - 4;
    }
    let mut best = (0, 0.0);
    for period in (1..=4096).chain((13..=22).map(|p| 1 << p)) {
        for by_file in [true, false] {
            let mut groups: HashMap<u64, HashMap<u8, u64>> = HashMap::new();
            for &(pos, off, k) in &leaks {
                let at = if by_file { pos } else { off } % period as u64;
                *groups.entry(at).or_default().entry(k).or_default() += 1;
            }
            let (mut pairs, mut same) = (0f64, 0f64);
            for g in groups.values() {
                let n: u64 = g.values().sum();
                pairs += (n * (n - 1) / 2) as f64;
                same += g.values().map(|c| c * (c - 1) / 2).sum::<u64>() as f64;
            }
            if pairs >= 20.0 {
                let e = pairs / 256.0;
                let z = (same - e) / (e * 255.0 / 256.0).sqrt().max(1.0);
                if z > best.1 {
                    best = (period, z);
                }
            }
        }
    }
    Ok(best)
}

/// Where the recording of `donor` lies in `target`: sample i of the target is sample i - shift of
/// the donor. A wrong answer would put another moment's picture in the clip, and the result would
/// still scan clean, so anything ambiguous is refused.
fn find_shift(target: &[u32], donor: &[u32]) -> Option<i64> {
    let unique = |sizes: &[u32]| {
        let mut at: HashMap<Vec<u32>, Option<usize>> = HashMap::new();
        for (i, run) in sizes.windows(RUN).enumerate() {
            at.entry(run.to_vec())
                .and_modify(|p| *p = None)
                .or_insert(Some(i));
        }
        at
    };
    let (t, d) = (unique(target), unique(donor));
    let mut votes: HashMap<i64, usize> = HashMap::new();
    for (run, i) in &t {
        // A still picture gives equal sizes, which prove nothing.
        let varied = run.iter().collect::<HashSet<_>>().len() >= RUN / 2;
        if let (true, Some(i), Some(Some(j))) = (varied, i, d.get(run)) {
            *votes.entry(*i as i64 - *j as i64).or_default() += 1;
        }
    }
    let shift = *votes.iter().max_by_key(|(_, n)| **n)?.0;
    let same = |(i, j): (usize, usize)| target[i] == donor[j];
    overlap(target.len(), donor.len(), shift)
        .all(same)
        .then_some(shift)
}

/// Pairs (target sample, donor sample) that hold the same frame.
fn overlap(target: usize, donor: usize, shift: i64) -> impl Iterator<Item = (usize, usize)> {
    let start = shift.max(0);
    let end = (donor as i64 + shift).min(target as i64);
    (start..end).map(move |i| (i as usize, (i - shift) as usize))
}

/// For each bad sample of `target`, the intact sample of `donor` that holds the same frame.
fn match_donor(target: &Clip, donor: &Clip) -> Res<Vec<(usize, usize)>> {
    let (t, d) = (&target.report.samples, &donor.report.samples);
    let sizes = |s: &[Sample]| s.iter().map(|s| s.size).collect::<Vec<_>>();
    let Some(shift) = find_shift(&sizes(t), &sizes(d)) else {
        return Ok(Vec::new());
    };
    // Frames intact in both clips must be the same bytes.
    let (mut tf, mut df) = (File::open(&target.path)?, File::open(&donor.path)?);
    let intact = overlap(t.len(), d.len(), shift).filter(|&(i, j)| !t[i].bad && !d[j].bad);
    for (i, j) in intact.take(300) {
        if read_sample(&mut tf, target, i)? != read_sample(&mut df, donor, j)? {
            println!("  donor {} refused: same sizes, other bytes", donor.name);
            return Ok(Vec::new());
        }
    }
    Ok(overlap(t.len(), d.len(), shift)
        .filter(|&(i, j)| t[i].bad && !d[j].bad)
        .collect())
}

fn restore(
    target: &Clip,
    clips: &[Clip],
    from: &HashMap<usize, (usize, usize)>,
    out: &Path,
) -> Res<()> {
    fs::create_dir_all(out)?;
    let dst = out.join(&target.name);
    if dst.exists() {
        println!("  {} already exists, not overwritten", dst.display());
        return Ok(());
    }
    // Named last, so an interrupted run leaves nothing that looks finished.
    let tmp = out.join(format!(".partial-{}", target.name));
    let done = put_back(target, clips, from, &tmp).and_then(|after| {
        fs::rename(&tmp, &dst)?;
        Ok(after)
    });
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    let after = done?;
    println!(
        "  wrote {}: bad samples {} -> {}",
        dst.display(),
        target.report.bad_count(),
        after
    );
    if after > 0 {
        println!("  still damaged: keep the good parts with `clipfix fix --mode segments`");
        println!("  (the default trim would cut off what was just restored)");
    }
    Ok(())
}

/// Copies the clip to `tmp` with the donors' samples in place. Returns how many are still bad.
fn put_back(
    target: &Clip,
    clips: &[Clip],
    from: &HashMap<usize, (usize, usize)>,
    tmp: &Path,
) -> Res<usize> {
    fs::copy(&target.path, tmp)?;
    let mut w = fs::OpenOptions::new().write(true).open(tmp)?;
    let mut files: HashMap<usize, File> = HashMap::new();
    for (&i, &(c, j)) in from {
        if let std::collections::hash_map::Entry::Vacant(e) = files.entry(c) {
            e.insert(File::open(&clips[c].path)?);
        }
        let data = read_sample(files.get_mut(&c).unwrap(), &clips[c], j)?;
        w.seek(SeekFrom::Start(target.report.samples[i].pos))?;
        w.write_all(&data)?;
    }
    drop(w);
    Ok(scan_file(tmp)?.bad_count())
}

fn cut_short(path: &Path, report: &Report) -> Res<bool> {
    let len = fs::metadata(path)?.len();
    Ok(report.samples.iter().any(|s| s.pos + s.size as u64 > len))
}

fn main() -> Res<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = None;
    if let Some(i) = args.iter().position(|a| a == "--out") {
        if i + 1 >= args.len() {
            return Err("--out needs a folder".into());
        }
        out = Some(PathBuf::from(args.remove(i + 1)));
        args.remove(i);
    }
    let paths: Vec<PathBuf> = args.into_iter().map(PathBuf::from).collect();
    let mut clips = Vec::new();
    for path in find_clips(&paths)? {
        match scan_file(&path) {
            // Its missing end has no bytes to test, and reading it would stop the whole run.
            Ok(report) if cut_short(&path, &report)? => {
                println!("skipped {}: the file is cut short", path.display())
            }
            Ok(report) => clips.push(Clip {
                name: path.file_name().unwrap().to_string_lossy().into_owned(),
                path,
                report,
            }),
            Err(e) => println!("skipped {}: {e}", path.display()),
        }
    }

    let mut index = HashMap::new();
    for (c, clip) in clips.iter().enumerate() {
        let mut f = File::open(&clip.path)?;
        for i in (0..clip.report.samples.len()).filter(|&i| !clip.report.samples[i].bad) {
            for w in windows(&read_sample(&mut f, clip, i)?) {
                index.insert(w, (c as u32, i as u32));
            }
        }
    }

    for (c, clip) in clips
        .iter()
        .enumerate()
        .filter(|(_, c)| c.report.bad_count() > 0)
    {
        let samples = &clip.report.samples;
        println!(
            "\n== {} ({} of {} samples bad)",
            clip.name,
            clip.report.bad_count(),
            samples.len()
        );
        let bad = measure(clip, true, &index, &clips)?;
        let good = measure(clip, false, &index, &clips)?;
        let hist = |s: &Stats| <[u64; 256]>::try_from(s.hist.as_slice()).unwrap();
        let expected = bad.bytes as f64 * 3.0 / (1u64 << 24) as f64;
        let (period, key_z) = repeating_key(clip)?;
        println!(
            "  bytes far from uniform (sigma): bad {:.1}, good {:.1}",
            chi_z(&hist(&bad)),
            chi_z(&hist(&good))
        );
        println!(
            "  sequences H.264 forbids: bad {} (pure noise: {expected:.1}), good {}",
            bad.forbidden, good.forbidden
        );
        println!(
            "  repeated 16-byte blocks: bad {}, good {}",
            bad.ecb, good.ecb
        );
        println!("  repeating XOR key: best period {period}, {key_z:.1} sigma");
        println!(
            "  pieces found in good samples: {} of {} {:?}",
            bad.copies.values().sum::<u64>(),
            bad.windows,
            bad.copies
        );
        println!("  whole frames hidden inside bad ones: {}", bad.lost_frames);
        let copied = bad.copies.values().sum::<u64>() as f64 / bad.windows.max(1) as f64;
        println!(
            "  => {}",
            if copied > 0.05 {
                "OVERWRITTEN: other frames sit on top of the lost ones"
            } else if key_z > 8.0 {
                "MASKED with a repeating key: the picture may be recoverable"
            } else if bad.ecb > 10 + 10 * good.ecb {
                "ENCRYPTED in blocks (ECB)"
            } else if bad.bytes < 8 << 20 {
                "too little data to tell"
            } else if bad.lost_frames > 2 || chi_z(&hist(&bad)) > 10.0 {
                // Compressed video is not quite uniform; noise and strong encryption are.
                "VIDEO DATA: real video bytes, but not these frames (moved, or overwritten by frames not in this folder)"
            } else {
                "NOISE: random, encrypted, or masked with a key too long to detect here"
            }
        );

        let mut from = HashMap::new();
        for (d, donor) in clips.iter().enumerate().filter(|(d, _)| *d != c) {
            let found = match_donor(clip, donor)?;
            if !found.is_empty() {
                println!(
                    "  donor {}: has {} of the lost samples",
                    donor.name,
                    found.len()
                );
            }
            for (i, j) in found {
                from.entry(i).or_insert((d, j));
            }
        }
        println!(
            "  recoverable from donors: {} of {}",
            from.len(),
            clip.report.bad_count()
        );
        if let (Some(out), false) = (&out, from.is_empty()) {
            restore(clip, &clips, &from, out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::common::*;
    use super::*;

    fn load(path: PathBuf) -> Clip {
        Clip {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            report: scan_file(&path).unwrap(),
            path,
        }
    }

    #[test]
    fn shift_is_found_or_refused() {
        let mut rng = Rng(7);
        let sizes: Vec<u32> = (0..200)
            .map(|_| 1000 + (rng.next() % 9000) as u32)
            .collect();
        assert_eq!(find_shift(&sizes[50..], &sizes[..120]), Some(-50));
        assert_eq!(find_shift(&sizes[..80], &sizes[30..]), Some(30));
        assert_eq!(find_shift(&sizes[..80], &sizes[100..]), None);
        // A looping picture fits in many places.
        let looped: Vec<u32> = sizes[..30].iter().cycle().take(300).copied().collect();
        assert_eq!(find_shift(&looped, &looped[90..]), None);
        // One different size in the overlap: not the same recording.
        let mut other = sizes[..120].to_vec();
        other[100] += 1;
        assert_eq!(find_shift(&sizes[50..], &other), None);
        assert_eq!(find_shift(&sizes, &[]), None);
    }

    #[test]
    fn a_tiny_bad_sample_does_not_stop_the_analysis() {
        if !has_encoder(H264.name) {
            return;
        }
        let dir = TempDir::new();
        let (clean, bad) = (dir.join("clean.mp4"), dir.join("bad.mp4"));
        make_clip(&clean, &H264);
        corrupt(&clean, &bad, 0..20, true);
        let mut clip = load(bad);
        clip.report.samples[3].size = 2;
        repeating_key(&clip).unwrap();
    }

    #[test]
    fn a_donor_gives_the_original_bytes_back() {
        if !has_encoder(H264.name) {
            return;
        }
        let dir = TempDir::new();
        let (clean, bad) = (dir.join("clean.mp4"), dir.join("bad.mp4"));
        make_clip(&clean, &H264);
        corrupt(&clean, &bad, 0..20, true);
        let clips = [load(bad), load(clean.clone())];
        let found = match_donor(&clips[0], &clips[1]).unwrap();
        assert_eq!(found.len(), 20);
        let from = found.into_iter().map(|(i, j)| (i, (1, j))).collect();
        let out = dir.join("out");
        restore(&clips[0], &clips, &from, &out).unwrap();
        assert_eq!(
            fs::read(out.join("bad.mp4")).unwrap(),
            fs::read(clean).unwrap()
        );
        assert_eq!(fs::read_dir(out).unwrap().count(), 1);
    }
}
