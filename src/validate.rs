//! Per-sample validators for H.264, HEVC and AV1 as stored in MP4 (length-prefixed NAL / OBU units).
//!
//! A validator takes the raw bytes of one video sample and says whether the sample is
//! structurally plausible. It never decodes: it only checks things random bytes almost never
//! satisfy (NAL/OBU chaining, header bits, slice header fields, known parameter set ids).
use crate::bits::{unescape, BitReader};
use crate::error::{err, Result};
use crate::mp4::Codec;
use std::collections::{HashMap, HashSet};

pub enum Validator {
    H264 {
        length_size: usize,
        sps: HashMap<u64, Sps>,
        pps: HashMap<u64, Pps>,
    },
    Hevc {
        length_size: usize,
        pps_ids: HashSet<u64>,
    },
    Av1,
}

impl Validator {
    /// Build the validator from the codec and its configuration record (avcC / hvcC / av1C).
    pub fn new(codec: &Codec, config: &[u8]) -> Result<Validator> {
        let bad = || err("cannot parse the codec configuration record");
        match codec {
            Codec::H264 => parse_avcc(config).map_or_else(bad, Ok),
            Codec::Hevc => parse_hvcc(config).map_or_else(bad, Ok),
            Codec::Av1 => Ok(Validator::Av1),
            Codec::Other(name) => err(format!("unsupported codec {name:?}")),
        }
    }

    /// True when the sample looks like valid video data.
    pub fn check(&self, sample: &[u8]) -> bool {
        match self {
            Validator::H264 {
                length_size,
                sps,
                pps,
            } => check_units(sample, *length_size, |nal, first| {
                h264_nal(nal, first, sps, pps)
            }),
            Validator::Hevc {
                length_size,
                pps_ids,
            } => check_units(sample, *length_size, |nal, first| {
                hevc_nal(nal, first, pps_ids)
            }),
            Validator::Av1 => av1_ok(sample),
        }
    }
}

/// Verdict for one NAL unit.
#[derive(PartialEq)]
enum Nal {
    Bad,
    Ok,
    Slice, // valid, and carries picture data
}

fn verdict(ok: bool) -> Nal {
    if ok {
        Nal::Ok
    } else {
        Nal::Bad
    }
}

/// Split a length-prefixed sample into NAL units; the lengths must chain exactly to its end.
fn split_units(sample: &[u8], length_size: usize) -> Option<Vec<&[u8]>> {
    let mut units = Vec::new();
    let mut pos = 0;
    while pos < sample.len() {
        let prefix = sample.get(pos..pos + length_size)?;
        let n = prefix
            .iter()
            .fold(0usize, |acc, &b| (acc << 8) | b as usize);
        pos += length_size;
        if n == 0 || pos + n > sample.len() {
            return None;
        }
        units.push(&sample[pos..pos + n]);
        pos += n;
    }
    Some(units)
}

/// Every NAL must be valid and at least one must carry a slice.
fn check_units(sample: &[u8], length_size: usize, nal_ok: impl Fn(&[u8], bool) -> Nal) -> bool {
    let Some(units) = split_units(sample, length_size) else {
        return false;
    };
    let mut has_slice = false;
    for nal in units {
        match nal_ok(nal, !has_slice) {
            Nal::Bad => return false,
            Nal::Slice => has_slice = true,
            Nal::Ok => {}
        }
    }
    has_slice
}

/// SEI messages: (type, size) pairs must chain exactly up to the trailing 0x80 byte.
fn sei_ok(rbsp: &[u8]) -> bool {
    let d = unescape(rbsp);
    let Some(last) = d.len().checked_sub(1) else {
        return false;
    };
    let mut pos = 0;
    let walk = |pos: &mut usize| -> Option<()> {
        while *pos < last {
            while *d.get(*pos)? == 0xFF {
                *pos += 1; // payload type
            }
            *pos += 1;
            let mut size = 0;
            while *d.get(*pos)? == 0xFF {
                size += 255; // payload size
                *pos += 1;
            }
            size += *d.get(*pos)? as usize;
            *pos += 1 + size;
        }
        Some(())
    };
    walk(&mut pos).is_some() && pos == last && d[last] == 0x80
}

fn filler_ok(rbsp: &[u8]) -> bool {
    match rbsp.split_last() {
        Some((&0x80, rest)) => rest.iter().all(|&b| b == 0xFF),
        _ => false,
    }
}

fn first_ue(rbsp: &[u8]) -> Option<u64> {
    BitReader::unescaped(&rbsp[..rbsp.len().min(16)]).ue()
}

// ---------------------------------------------------------------- H.264

const H264_PROFILES: [u8; 16] = [
    44, 66, 77, 83, 86, 88, 100, 110, 118, 122, 128, 134, 135, 138, 139, 244,
];
const H264_HIGH_PROFILES: [u32; 13] =
    [44, 83, 86, 100, 110, 118, 122, 128, 134, 135, 138, 139, 244];

/// The few SPS fields needed to walk a slice header.
pub struct Sps {
    id: u64,
    separate_planes: bool,
    frame_num_bits: u32,
    poc_type: u64,
    poc_bits: u32,
    poc_zero: bool,
    frame_mbs_only: bool,
}

fn parse_sps(nal: &[u8]) -> Option<Sps> {
    let mut r = BitReader::unescaped(nal.get(1..)?);
    let profile = r.bits(8)? as u32;
    r.bits(16)?;
    let id = r.ue()?;
    let mut separate_planes = false;
    if H264_HIGH_PROFILES.contains(&profile) {
        let chroma = r.ue()?;
        if chroma == 3 {
            separate_planes = r.flag()?;
        }
        r.ue()?;
        r.ue()?;
        r.bit()?;
        if r.flag()? {
            // scaling matrices
            for i in 0..(if chroma != 3 { 8 } else { 12 }) {
                if r.flag()? {
                    let (mut last, mut next) = (8i64, 8i64);
                    for _ in 0..(if i < 6 { 16 } else { 64 }) {
                        if next != 0 {
                            next = (last + r.se()?).rem_euclid(256);
                        }
                        last = if next != 0 { next } else { last };
                    }
                }
            }
        }
    }
    let frame_num_bits = (r.ue()? + 4).min(1000) as u32;
    let poc_type = r.ue()?;
    let (mut poc_bits, mut poc_zero) = (0, false);
    if poc_type == 0 {
        poc_bits = (r.ue()? + 4).min(1000) as u32;
    } else if poc_type == 1 {
        poc_zero = r.flag()?;
        r.se()?;
        r.se()?;
        for _ in 0..r.ue()?.min(255) {
            r.se()?;
        }
    }
    r.ue()?;
    r.bit()?;
    r.ue()?;
    r.ue()?;
    let frame_mbs_only = r.flag()?;
    Some(Sps {
        id,
        separate_planes,
        frame_num_bits,
        poc_type,
        poc_bits,
        poc_zero,
        frame_mbs_only,
    })
}

/// The few PPS fields needed to walk a slice header (`full` is false when not all were read).
pub struct Pps {
    id: u64,
    sps_id: u64,
    cabac: bool,
    bottom_poc: bool,
    full: bool,
    wp: bool,
    wbp: u64,
    qp: i64,
    deblock_ctl: bool,
    redundant: bool,
}

fn parse_pps(nal: &[u8]) -> Option<Pps> {
    let mut r = BitReader::unescaped(nal.get(1..)?);
    let mut pps = Pps {
        id: r.ue()?,
        sps_id: r.ue()?,
        cabac: r.flag()?,
        bottom_poc: r.flag()?,
        full: false,
        wp: false,
        wbp: 0,
        qp: 0,
        deblock_ctl: false,
        redundant: false,
    };
    if r.ue()? == 0 {
        // no slice groups
        r.ue()?;
        r.ue()?;
        pps.wp = r.flag()?;
        pps.wbp = r.bits(2)?;
        pps.qp = 26 + r.se()?;
        r.se()?;
        r.se()?;
        pps.deblock_ctl = r.flag()?;
        r.bit()?;
        pps.redundant = r.flag()?;
        pps.full = true;
    }
    Some(pps)
}

/// Read a 16-bit length-prefixed list of byte strings from a configuration record.
fn read_nals<'a>(cfg: &'a [u8], pos: &mut usize, count: usize) -> Option<Vec<&'a [u8]>> {
    let mut out = Vec::new();
    for _ in 0..count {
        let n = u16::from_be_bytes(cfg.get(*pos..*pos + 2)?.try_into().ok()?) as usize;
        out.push(cfg.get(*pos + 2..*pos + 2 + n)?);
        *pos += 2 + n;
    }
    Some(out)
}

/// Validator from an avcC record: NAL length size, SPS list, PPS list.
fn parse_avcc(cfg: &[u8]) -> Option<Validator> {
    if cfg.len() < 7 || cfg[0] != 1 {
        return None;
    }
    let length_size = (cfg[4] & 3) as usize + 1;
    let mut pos = 5;
    let sps_count = (*cfg.get(pos)? & 0x1F) as usize;
    pos += 1;
    let sps_nals = read_nals(cfg, &mut pos, sps_count)?;
    let pps_count = *cfg.get(pos)? as usize;
    pos += 1;
    let pps_nals = read_nals(cfg, &mut pos, pps_count)?;
    // a parameter set that does not parse is skipped, like the others it never matches
    let sps = sps_nals
        .iter()
        .filter_map(|n| parse_sps(n))
        .map(|s| (s.id, s))
        .collect();
    let pps = pps_nals
        .iter()
        .filter_map(|n| parse_pps(n))
        .map(|p| (p.id, p))
        .collect();
    Some(Validator::H264 {
        length_size,
        sps,
        pps,
    })
}

/// Walk the slice header and range-check its fields. Accepts at what it does not parse.
/// `None` means the header ran out of bits or a code was malformed.
fn h264_slice_ok(
    nal: &[u8],
    first_in_sample: bool,
    sps_by_id: &HashMap<u64, Sps>,
    pps_by_id: &HashMap<u64, Pps>,
) -> Option<bool> {
    let (refc, kind) = ((nal[0] >> 5) & 3, nal[0] & 31);
    let mut r = BitReader::unescaped(&nal[1..nal.len().min(64)]);
    let first_mb = r.ue()?;
    if first_in_sample && first_mb != 0 {
        return Some(false);
    }
    let slice_type = r.ue()?;
    let pps = pps_by_id.get(&r.ue()?);
    let Some(pps) = pps.filter(|_| slice_type <= 9) else {
        return Some(false);
    };
    let t = slice_type % 5; // 0 P, 1 B, 2 I, 3 SP, 4 SI
    if kind == 5 && (!(t == 2 || t == 4) || refc == 0) {
        return Some(false); // IDR slices are intra and referenced
    }
    let sps = match sps_by_id.get(&pps.sps_id) {
        Some(s) if pps.full => s,
        _ => return Some(true),
    };
    if sps.separate_planes {
        r.bits(2)?;
    }
    let frame_num = r.bits(sps.frame_num_bits)?;
    let mut field = false;
    if !sps.frame_mbs_only {
        field = r.flag()?;
        if field {
            r.bit()?;
        }
    }
    if kind == 5 {
        if frame_num != 0 {
            return Some(false);
        }
        r.ue()?; // idr_pic_id
    }
    if sps.poc_type == 0 {
        r.bits(sps.poc_bits)?;
        if pps.bottom_poc && !field {
            r.se()?;
        }
    } else if sps.poc_type == 1 && !sps.poc_zero {
        r.se()?;
        if pps.bottom_poc && !field {
            r.se()?;
        }
    }
    if pps.redundant {
        r.ue()?;
    }
    if t == 3 || t == 4 {
        return Some(true); // SP/SI: rest not parsed
    }
    if t == 1 {
        r.bit()?; // direct_spatial_mv_pred_flag
    }
    if t == 0 || t == 1 {
        if r.flag()? && (r.ue()? > 31 || (t == 1 && r.ue()? > 31)) {
            return Some(false); // num_ref_idx_active_override
        }
        for _ in 0..(if t == 1 { 2 } else { 1 }) {
            // ref_pic_list_modification
            if r.flag()? {
                let mut ended = false;
                for _ in 0..66 {
                    let idc = r.ue()?;
                    if idc == 3 {
                        ended = true;
                        break;
                    }
                    if idc > 2 {
                        return Some(false);
                    }
                    r.ue()?;
                }
                if !ended {
                    return Some(false);
                }
            }
        }
        if (pps.wp && t == 0) || (pps.wbp == 1 && t == 1) {
            return Some(true); // pred_weight_table: not parsed
        }
    }
    if refc != 0 {
        // dec_ref_pic_marking
        if kind == 5 {
            r.bits(2)?;
        } else if r.flag()? {
            let mut ended = false;
            for _ in 0..66 {
                let op = r.ue()?;
                if op == 0 {
                    ended = true;
                    break;
                }
                if op > 6 {
                    return Some(false);
                }
                for _ in 0..(match op {
                    3 => 2,
                    5 => 0,
                    _ => 1,
                }) {
                    r.ue()?;
                }
            }
            if !ended {
                return Some(false);
            }
        }
    }
    if pps.cabac && t != 2 && r.ue()? > 2 {
        return Some(false); // cabac_init_idc
    }
    if !(-48..=51).contains(&(pps.qp + r.se()?)) {
        return Some(false); // slice_qp_delta
    }
    if pps.deblock_ctl {
        let idc = r.ue()?;
        if idc > 2 {
            return Some(false);
        }
        if idc != 1 && (r.se()?.abs() > 6 || r.se()?.abs() > 6) {
            return Some(false);
        }
    }
    Some(true)
}

fn h264_nal(
    nal: &[u8],
    first_in_sample: bool,
    sps: &HashMap<u64, Sps>,
    pps: &HashMap<u64, Pps>,
) -> Nal {
    let (refc, kind) = ((nal[0] >> 5) & 3, nal[0] & 31);
    if nal[0] & 0x80 != 0 {
        return Nal::Bad;
    }
    let body = &nal[1..];
    match kind {
        1 | 5 => match h264_slice_ok(nal, first_in_sample, sps, pps) {
            Some(true) => Nal::Slice,
            _ => Nal::Bad,
        },
        6 => verdict(refc == 0 && sei_ok(body)),
        7 => verdict(refc != 0 && nal.len() > 4 && H264_PROFILES.contains(&nal[1])),
        8 => verdict(refc != 0 && first_ue(body).is_some_and(|v| v < 256)),
        9 => verdict(refc == 0 && nal.len() == 2),
        10 | 11 => verdict(refc == 0 && nal.len() == 1),
        12 => verdict(refc == 0 && filler_ok(body)),
        _ => Nal::Bad,
    }
}

// ---------------------------------------------------------------- HEVC

/// Validator from an hvcC record: NAL length size and the PPS ids it declares.
fn parse_hvcc(cfg: &[u8]) -> Option<Validator> {
    if cfg.len() < 23 || cfg[0] != 1 {
        return None;
    }
    let length_size = (cfg[21] & 3) as usize + 1;
    let mut pos = 23;
    let mut pps_ids = HashSet::new();
    for _ in 0..cfg[22] {
        let kind = cfg.get(pos)? & 0x3F;
        let count = u16::from_be_bytes(cfg.get(pos + 1..pos + 3)?.try_into().ok()?) as usize;
        pos += 3;
        for nal in read_nals(cfg, &mut pos, count)? {
            if kind == 34 {
                pps_ids.insert(first_ue(nal.get(2..)?)?);
            }
        }
    }
    Some(Validator::Hevc {
        length_size,
        pps_ids,
    })
}

fn hevc_nal(nal: &[u8], first_slice: bool, pps_ids: &HashSet<u64>) -> Nal {
    if nal.len() < 3 || nal[0] & 0x80 != 0 {
        return Nal::Bad;
    }
    let kind = (nal[0] >> 1) & 0x3F;
    let layer = ((nal[0] & 1) << 5) | (nal[1] >> 3);
    if layer != 0 || nal[1] & 7 == 0 {
        return Nal::Bad; // nuh_layer_id, nuh_temporal_id_plus1
    }
    let body = &nal[2..];
    match kind {
        0..=9 | 16..=21 => {
            let mut r = BitReader::unescaped(&body[..body.len().min(16)]);
            let slice = (|| {
                let first_in_pic = r.flag()?; // first_slice_segment_in_pic_flag
                if first_slice && !first_in_pic {
                    return Some(false);
                }
                if kind >= 16 {
                    r.bit()?; // no_output_of_prior_pics_flag
                }
                Some(pps_ids.contains(&r.ue()?)) // slice_pic_parameter_set_id
            })();
            if slice == Some(true) {
                Nal::Slice
            } else {
                Nal::Bad
            }
        }
        32 | 33 => Nal::Ok,
        34 => verdict(first_ue(body).is_some_and(|v| v < 64)),
        35 => verdict(nal.len() == 3),
        36 | 37 => verdict(nal.len() == 2),
        38 => verdict(filler_ok(body)),
        39 | 40 => verdict(sei_ok(body)),
        _ => Nal::Bad,
    }
}

// ---------------------------------------------------------------- AV1

const AV1_OBU_TYPES: [u8; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 15];

fn av1_ok(sample: &[u8]) -> bool {
    let (mut pos, mut has_frame) = (0usize, false);
    while pos < sample.len() {
        let head = sample[pos];
        let kind = (head >> 3) & 15;
        if head & 0x80 != 0 || head & 1 != 0 || head & 2 == 0 || !AV1_OBU_TYPES.contains(&kind) {
            return false; // forbidden bit, reserved bit, missing size field, bad type
        }
        pos += if head & 4 != 0 { 2 } else { 1 }; // optional extension byte
        let (mut size, mut shift) = (0u64, 0);
        loop {
            // leb128 obu_size
            let Some(&byte) = sample.get(pos).filter(|_| shift <= 49) else {
                return false;
            };
            pos += 1;
            size |= ((byte & 0x7F) as u64) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                break;
            }
        }
        pos = pos.saturating_add(size as usize);
        has_frame |= matches!(kind, 3 | 4 | 6);
    }
    pos == sample.len() && has_frame
}

#[cfg(test)]
mod tests {
    use super::*;

    // Configuration records taken from small ffmpeg-made clips (320x240, libx264 / libx265).
    const AVCC: &str = "0164000dffe100196764000dacd94141fb0110000003001000000303c0f142996001000668ebe3cb22c0fdf8f800";
    const HVCC: &str = "0101600000009000000000003cf000fcfdf8f800000f03200001001840010c01ffff01600000030090000003000003003c959809210001002a42010101600000030090000003000003003ca00a080f165959a4932bc05a020000030002000003003c1022000100074401c172b46240";

    const SAMPLES: usize = 10_000;
    const MIN_FLAGGED: f64 = 0.995;

    fn unhex(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    /// xorshift64: deterministic, no rand crate.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    /// Share of random payloads (valid 4-byte length prefix, random NAL) that the validator rejects.
    fn flagged_rate(validator: &Validator) -> f64 {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let mut flagged = 0;
        for _ in 0..SAMPLES {
            let n = 20 + (rng.next() % 2981) as usize; // 20..=3000 bytes
            let mut sample = ((n - 4) as u32).to_be_bytes().to_vec();
            sample.extend((0..n - 4).map(|_| (rng.next() >> 24) as u8));
            flagged += !validator.check(&sample) as usize;
        }
        flagged as f64 / SAMPLES as f64
    }

    #[test]
    fn h264_random_payload_is_flagged() {
        let v = Validator::new(&Codec::H264, &unhex(AVCC)).unwrap();
        let rate = flagged_rate(&v);
        println!(
            "h264: {:.4}% of {SAMPLES} random samples flagged",
            rate * 100.0
        );
        assert!(rate >= MIN_FLAGGED);
    }

    #[test]
    fn hevc_random_payload_is_flagged() {
        let v = Validator::new(&Codec::Hevc, &unhex(HVCC)).unwrap();
        let rate = flagged_rate(&v);
        println!(
            "hevc: {:.4}% of {SAMPLES} random samples flagged",
            rate * 100.0
        );
        assert!(rate >= MIN_FLAGGED);
    }

    #[test]
    fn broken_chains_are_flagged() {
        let h264 = Validator::new(&Codec::H264, &unhex(AVCC)).unwrap();
        // an access unit delimiter alone has no slice; a length that overruns the sample is no chain
        assert!(!h264.check(&[0, 0, 0, 2, 0x09, 0x10]));
        assert!(!h264.check(&[0, 0, 0, 9, 0x09, 0x10]));
        assert!(!h264.check(&[]));
    }

    #[test]
    fn av1_obu_chain() {
        let v = Validator::new(&Codec::Av1, &[]).unwrap();
        // temporal delimiter (type 2, has size, size 0) + frame OBU (type 6, size 3)
        let good = [0x12, 0x00, 0x32, 0x03, 0xAA, 0xBB, 0xCC];
        assert!(v.check(&good));
        assert!(!v.check(&good[..6])); // chain overruns
        assert!(!v.check(&[0x12, 0x00])); // no frame
        assert!(!v.check(&[0x92, 0x00])); // forbidden bit
    }

    #[test]
    fn bad_config_and_unsupported_codec() {
        assert!(Validator::new(&Codec::H264, &[1, 2, 3]).is_err());
        assert!(Validator::new(&Codec::Hevc, &[]).is_err());
        assert!(Validator::new(&Codec::Other("mp4v".into()), &[]).is_err());
    }
}
