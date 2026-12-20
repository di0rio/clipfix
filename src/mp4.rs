//! Native MP4/MOV parser: reads the first video track's sample tables (no ffprobe).
//!
//! Only the `moov` box is loaded into memory; sample data is never touched here. Every length
//! read from the file is checked against the data that is really there, so a corrupted or
//! truncated file gives an `Error`, not a panic.
use crate::error::{err, Error, Result};
use std::io::{Read, Seek, SeekFrom};

const MAX_MOOV: u64 = 512 << 20;
const MAX_SAMPLES: u32 = 10_000_000;

#[derive(Debug, PartialEq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    Other(String), // the sample entry fourcc
}

impl Codec {
    pub fn name(&self) -> &str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
            Codec::Other(fourcc) => fourcc,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Sample {
    pub pos: u64,
    pub size: u32,
    pub dts: f64, // seconds
    pub pts: f64, // seconds
    pub key: bool,
    pub bad: bool, // set by the scanner
}

#[derive(Debug)]
pub struct Track {
    pub codec: Codec,
    pub config: Vec<u8>,      // avcC / hvcC / av1C payload
    pub samples: Vec<Sample>, // decode order; empty for an unsupported codec
    pub duration: f64,        // seconds: the longer of the movie and the video track
    pub media_secs: f64,      // seconds of video samples (sum of stts)
}

/// Find the first video track of an MP4/MOV file. Fragmented MP4 and other containers are errors.
pub fn read_track<R: Read + Seek>(r: &mut R) -> Result<Track> {
    let len = r.seek(SeekFrom::End(0))?;
    let (mut pos, mut moov) = (0u64, None);
    while pos.saturating_add(8) <= len {
        r.seek(SeekFrom::Start(pos))?;
        let mut head = [0u8; 16];
        r.read_exact(&mut head[..8])?;
        let mut size = u32::from_be_bytes(head[..4].try_into().unwrap()) as u64;
        let mut header = 8;
        if size == 1 {
            // 64-bit largesize
            r.read_exact(&mut head[8..])
                .or_else(|_| err("truncated box header"))?;
            size = u64::from_be_bytes(head[8..].try_into().unwrap());
            header = 16;
        } else if size == 0 {
            size = len - pos; // extends to the end of the file
        }
        if size < header {
            return err("unsupported container: invalid box size (not an MP4/MOV file?)");
        }
        match &head[4..8] {
            b"moof" => return err("unsupported container: fragmented MP4"),
            b"moov" => {
                if size > len - pos || size > MAX_MOOV {
                    return err("truncated or oversized moov box");
                }
                let mut buf = vec![0u8; (size - header) as usize];
                r.seek(SeekFrom::Start(pos + header))?;
                r.read_exact(&mut buf)?;
                moov = Some(buf);
            }
            _ => {}
        }
        pos = pos.saturating_add(size);
    }
    match moov {
        Some(buf) => parse_moov(&buf),
        None => err("unsupported container: no moov box (not an MP4/MOV file, or truncated)"),
    }
}

/// Parse the payload of a `moov` box.
pub fn parse_moov(moov: &[u8]) -> Result<Track> {
    let (mut movie_secs, mut video) = (0.0, None);
    for (kind, body) in children(moov)? {
        match &kind {
            b"mvex" => return err("unsupported container: fragmented MP4"),
            b"mvhd" => {
                let (timescale, duration) = parse_mvhd(body)?;
                movie_secs = duration as f64 / timescale as f64;
            }
            b"trak" if video.is_none() => video = parse_trak(body)?,
            _ => {}
        }
    }
    let mut track = video.ok_or_else(|| Error("no video track".into()))?;
    track.duration = movie_secs.max(track.media_secs);
    Ok(track)
}

// ---------------------------------------------------------------- boxes

/// Split a box payload into its child boxes (type, payload).
fn children(data: &[u8]) -> Result<Vec<([u8; 4], &[u8])>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    // fewer than 8 bytes left is padding (QuickTime ends moov with a 4-byte zero)
    while data.len() - pos >= 8 {
        let rest = &data[pos..];
        let mut size = u32::from_be_bytes(rest[..4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = rest[4..8].try_into().unwrap();
        let mut header = 8;
        if size == 1 {
            let large = rest
                .get(8..16)
                .ok_or_else(|| Error("truncated box header".into()))?;
            size = u64::from_be_bytes(large.try_into().unwrap());
            header = 16;
        } else if size == 0 {
            size = rest.len() as u64;
        }
        if size < header || size > rest.len() as u64 {
            return err(format!(
                "invalid size for box {}",
                String::from_utf8_lossy(&kind)
            ));
        }
        out.push((kind, &rest[header as usize..size as usize]));
        pos += size as usize;
    }
    Ok(out)
}

fn find<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<Option<&'a [u8]>> {
    Ok(children(data)?
        .into_iter()
        .find(|(k, _)| k == kind)
        .map(|(_, body)| body))
}

fn need<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<&'a [u8]> {
    find(data, kind)?.ok_or_else(|| Error(format!("missing {} box", String::from_utf8_lossy(kind))))
}

/// Big-endian reader over a box payload; reading past the end is an error.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len());
        let Some(end) = end else {
            return err("truncated box");
        };
        let bytes = &self.data[self.pos..end];
        self.pos = end;
        Ok(bytes)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    /// Version byte and 24-bit flags of a "full box".
    fn version(&mut self) -> Result<u8> {
        Ok(self.take(4)?[0])
    }

    /// An entry count followed by that many fixed-size entries: check they fit before reading.
    fn count(&mut self, entry_size: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        if n.saturating_mul(entry_size) > self.data.len() - self.pos {
            return err("table larger than its box");
        }
        Ok(n)
    }
}

/// (timescale, duration) of an mvhd or mdhd box.
fn parse_mvhd(body: &[u8]) -> Result<(u32, u64)> {
    let mut r = Reader::new(body);
    let version = r.version()?;
    if version == 1 {
        r.take(16)?; // creation and modification time
        let timescale = r.u32()?;
        Ok((nonzero(timescale)?, r.u64()?))
    } else {
        r.take(8)?;
        let timescale = r.u32()?;
        Ok((nonzero(timescale)?, r.u32()? as u64))
    }
}

fn nonzero(timescale: u32) -> Result<u32> {
    if timescale == 0 {
        return err("timescale is zero");
    }
    Ok(timescale)
}

// ---------------------------------------------------------------- track

/// The first media time of the first non-empty edit (0 when there is no edit list).
fn parse_elst(trak: &[u8]) -> Result<i64> {
    let Some(edts) = find(trak, b"edts")? else {
        return Ok(0);
    };
    let Some(elst) = find(edts, b"elst")? else {
        return Ok(0);
    };
    let mut r = Reader::new(elst);
    let version = r.version()?;
    let entry_size = if version == 1 { 20 } else { 12 };
    for _ in 0..r.count(entry_size)? {
        let media_time = if version == 1 {
            r.u64()?; // segment duration
            r.u64()? as i64
        } else {
            r.u32()?;
            r.u32()? as i32 as i64
        };
        r.u32()?; // media rate
        if media_time != -1 {
            return Ok(media_time);
        }
    }
    Ok(0)
}

/// None when the track is not a video track.
fn parse_trak(trak: &[u8]) -> Result<Option<Track>> {
    let mdia = need(trak, b"mdia")?;
    let hdlr = need(mdia, b"hdlr")?;
    if hdlr.get(8..12) != Some(b"vide") {
        return Ok(None);
    }
    let (timescale, _) = parse_mvhd(need(mdia, b"mdhd")?)?;
    let stbl = need(need(mdia, b"minf")?, b"stbl")?;

    // sample description: codec and its configuration record
    let mut r = Reader::new(need(stbl, b"stsd")?);
    r.version()?;
    if r.u32()? == 0 {
        return err("no sample entry");
    }
    let entry_size = r.u32()? as usize;
    let fourcc: [u8; 4] = r.take(4)?.try_into().unwrap();
    let entry = r.take(
        entry_size
            .checked_sub(8)
            .ok_or_else(|| Error("bad sample entry".into()))?,
    )?;
    let (codec, cfg_box) = match &fourcc {
        b"avc1" | b"avc3" => (Codec::H264, b"avcC"),
        b"hvc1" | b"hev1" => (Codec::Hevc, b"hvcC"),
        b"av01" => (Codec::Av1, b"av1C"),
        _ => {
            let name = String::from_utf8_lossy(&fourcc).trim().to_string();
            return Ok(Some(Track {
                codec: Codec::Other(name),
                config: vec![],
                samples: vec![],
                duration: 0.0,
                media_secs: 0.0,
            }));
        }
    };
    let config = need(
        entry
            .get(78..)
            .ok_or_else(|| Error("bad sample entry".into()))?,
        cfg_box,
    )?
    .to_vec();

    // sample sizes
    let mut r = Reader::new(need(stbl, b"stsz")?);
    r.version()?;
    let constant = r.u32()?;
    let count = r.u32()?;
    if count > MAX_SAMPLES {
        return err("too many samples");
    }
    let sizes: Vec<u32> = if constant == 0 {
        (0..count).map(|_| r.u32()).collect::<Result<_>>()?
    } else {
        vec![constant; count as usize]
    };
    let count = count as usize;

    // decode times
    let mut r = Reader::new(need(stbl, b"stts")?);
    r.version()?;
    let (mut dts, mut media_ticks) = (Vec::with_capacity(count.min(1 << 20)), 0u64);
    let mut now = 0i64;
    for _ in 0..r.count(8)? {
        let (n, delta) = (r.u32()?, r.u32()?);
        media_ticks += n as u64 * delta as u64;
        for _ in 0..(n as usize).min(count - dts.len()) {
            dts.push(now);
            now += delta as i64;
        }
    }
    if dts.len() < count {
        return err("stts covers fewer samples than stsz");
    }

    // composition offsets: pts = dts + offset (0 when there is no ctts)
    let mut offsets = vec![0i64; count];
    if let Some(ctts) = find(stbl, b"ctts")? {
        let mut r = Reader::new(ctts);
        r.version()?;
        let mut i = 0;
        for _ in 0..r.count(8)? {
            let (n, offset) = (r.u32()?, r.u32()? as i32 as i64);
            for _ in 0..(n as usize).min(count - i) {
                offsets[i] = offset;
                i += 1;
            }
        }
    }

    // sync samples (absent: all are)
    let mut keys = vec![true; count];
    if let Some(stss) = find(stbl, b"stss")? {
        let mut r = Reader::new(stss);
        r.version()?;
        keys.fill(false);
        for _ in 0..r.count(4)? {
            if let Some(k) = (r.u32()? as usize)
                .checked_sub(1)
                .and_then(|i| keys.get_mut(i))
            {
                *k = true;
            }
        }
    }

    // where each sample lives: chunk offsets plus samples per chunk
    let mut r = Reader::new(need(stbl, b"stsc")?);
    r.version()?;
    let stsc = (0..r.count(12)?)
        .map(|_| Ok((r.u32()?, r.u32()?, r.u32()?)))
        .collect::<Result<Vec<_>>>()?;
    let chunks = chunk_offsets(stbl)?;
    let mut positions = Vec::with_capacity(count.min(1 << 20));
    let mut entry = 0; // current stsc entry
    for (i, &chunk_start) in chunks.iter().enumerate() {
        if positions.len() == count {
            break;
        }
        let chunk_no = i as u32 + 1;
        while entry + 1 < stsc.len() && stsc[entry + 1].0 <= chunk_no {
            entry += 1;
        }
        match stsc.get(entry) {
            Some(&(first, per_chunk, _)) if first <= chunk_no => {
                let mut at = chunk_start;
                for _ in 0..per_chunk {
                    if positions.len() == count {
                        break;
                    }
                    positions.push(at);
                    at = at.saturating_add(sizes[positions.len() - 1] as u64);
                }
            }
            _ => return err("stsc does not cover the first chunk"),
        }
    }
    if positions.len() < count {
        return err("sample tables are inconsistent (not enough chunks)");
    }

    // the edit list's start time makes pts start where ffprobe's does
    let start = parse_elst(trak)?;
    let secs = |ticks: i64| (ticks - start) as f64 / timescale as f64;
    let samples = (0..count)
        .map(|i| Sample {
            pos: positions[i],
            size: sizes[i],
            dts: secs(dts[i]),
            pts: secs(dts[i] + offsets[i]),
            key: keys[i],
            bad: false,
        })
        .collect();
    Ok(Some(Track {
        codec,
        config,
        samples,
        duration: 0.0,
        media_secs: media_ticks as f64 / timescale as f64,
    }))
}

/// stco or co64.
fn chunk_offsets(stbl: &[u8]) -> Result<Vec<u64>> {
    if let Some(stco) = find(stbl, b"stco")? {
        let mut r = Reader::new(stco);
        r.version()?;
        (0..r.count(4)?).map(|_| Ok(r.u32()? as u64)).collect()
    } else {
        let mut r = Reader::new(need(stbl, b"co64")?);
        r.version()?;
        (0..r.count(8)?).map(|_| r.u64()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    pub fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend(kind);
        out.extend(body);
        out
    }

    fn full(kind: &[u8; 4], version: u8, words: &[u32]) -> Vec<u8> {
        let mut body = vec![version, 0, 0, 0];
        body.extend(words.iter().flat_map(|w| w.to_be_bytes()));
        boxed(kind, &body)
    }

    /// A video track with 6 samples in 2 chunks: sizes 10..60, 30 fps (timescale 3000), a
    /// composition offsets [200, 400, 0, 0, -100, -100], keyframes at samples 1 and 4, and an edit list.
    fn video_trak(co64: bool) -> Vec<u8> {
        let mdhd = full(b"mdhd", 0, &[0, 0, 3000, 600]);
        let mut hdlr = vec![0u8; 8];
        hdlr.extend(b"vide");
        hdlr.extend([0u8; 13]);
        let mut avc1 = vec![0u8; 78];
        avc1.extend(boxed(b"avcC", &[1, 2, 3]));
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend(boxed(b"avc1", &avc1));
        let chunks = if co64 {
            let mut body = vec![0, 0, 0, 0, 0, 0, 0, 2];
            body.extend(1000u64.to_be_bytes());
            body.extend((1u64 << 33).to_be_bytes());
            boxed(b"co64", &body)
        } else {
            full(b"stco", 0, &[2, 1000, 5000])
        };
        let stbl = [
            boxed(b"stsd", &stsd),
            full(b"stts", 0, &[1, 6, 100]),
            full(b"ctts", 1, &[4, 1, 200, 1, 400, 2, 0, 2, 0xFFFF_FF9C]),
            full(b"stss", 0, &[2, 1, 4]),
            full(b"stsc", 0, &[1, 1, 4, 1]),
            full(b"stsz", 0, &[0, 6, 10, 20, 30, 40, 50, 60]),
            chunks,
        ]
        .concat();
        let minf = boxed(b"minf", &boxed(b"stbl", &stbl));
        let mdia = boxed(b"mdia", &[mdhd, boxed(b"hdlr", &hdlr), minf].concat());
        let edts = boxed(b"edts", &full(b"elst", 0, &[1, 600, 200, 0x0001_0000]));
        boxed(b"trak", &[edts, mdia].concat())
    }

    fn moov(trak: Vec<u8>) -> Vec<u8> {
        let mut mvhd = vec![0u8; 12];
        mvhd.extend(1000u32.to_be_bytes());
        mvhd.extend(2000u32.to_be_bytes()); // 2 s
        boxed(b"moov", &[boxed(b"mvhd", &mvhd), trak].concat())
    }

    #[test]
    fn parses_sample_tables() {
        for co64 in [false, true] {
            let mut file = boxed(b"ftyp", b"isom\0\0\0\0");
            file.extend(moov(video_trak(co64)));
            let t = read_track(&mut Cursor::new(file)).unwrap();
            assert_eq!(t.codec, Codec::H264);
            assert_eq!(t.config, [1, 2, 3]);
            let second_chunk = if co64 { 1u64 << 33 } else { 5000 };
            let pos: Vec<u64> = t.samples.iter().map(|s| s.pos).collect();
            assert_eq!(
                pos,
                [1000, 1010, 1030, 1060, second_chunk, second_chunk + 50]
            );
            let size: Vec<u32> = t.samples.iter().map(|s| s.size).collect();
            assert_eq!(size, [10, 20, 30, 40, 50, 60]);
            let key: Vec<bool> = t.samples.iter().map(|s| s.key).collect();
            assert_eq!(key, [true, false, false, true, false, false]);
            // pts = (dts + ctts - media_time) / timescale, media_time = 200 ticks
            let ticks: Vec<i64> = t
                .samples
                .iter()
                .map(|s| (s.pts * 3000.0).round() as i64)
                .collect();
            assert_eq!(ticks, [0, 300, 0, 100, 100, 200]);
            assert_eq!(t.samples[0].dts, -200.0 / 3000.0);
            assert_eq!(t.duration, 2.0);
            assert!((t.media_secs - 0.2).abs() < 1e-9);
        }
    }

    #[test]
    fn handles_large_and_to_end_sizes() {
        let inner = moov(video_trak(false));
        let mut big = 1u32.to_be_bytes().to_vec(); // largesize header
        big.extend(b"moov");
        big.extend(((inner.len() + 8) as u64).to_be_bytes());
        big.extend(&inner[8..]);
        assert!(read_track(&mut Cursor::new(big)).is_ok());
        let mut to_end = vec![0, 0, 0, 0];
        to_end.extend(b"moov");
        to_end.extend(&inner[8..]);
        assert!(read_track(&mut Cursor::new(to_end)).is_ok());
    }

    #[test]
    fn rejects_other_containers_and_damage() {
        let mut fragmented = moov(video_trak(false));
        fragmented.extend(boxed(b"moof", &[]));
        assert!(read_track(&mut Cursor::new(fragmented))
            .unwrap_err()
            .0
            .contains("fragmented"));
        let mkv = [0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81, 0x01];
        assert!(read_track(&mut Cursor::new(mkv))
            .unwrap_err()
            .0
            .contains("unsupported container"));
        assert!(read_track(&mut Cursor::new(Vec::<u8>::new())).is_err());
        // every truncation and every single-byte smash of a valid file: an error or a track, never a panic
        let good = moov(video_trak(false));
        for cut in 0..good.len() {
            let _ = read_track(&mut Cursor::new(good[..cut].to_vec()));
        }
        for i in 0..good.len() {
            for v in [0x00, 0x7F, 0xFF] {
                let mut bad = good.clone();
                bad[i] = v;
                let _ = read_track(&mut Cursor::new(bad));
            }
        }
    }
}
