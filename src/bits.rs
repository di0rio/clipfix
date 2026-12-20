//! Bit reader with exp-Golomb codes and emulation-prevention removal.
//! Every read returns `None` when the data runs out or a code is malformed.

pub struct BitReader {
    data: Vec<u8>,
    pos: usize,
}

impl BitReader {
    pub fn new(data: Vec<u8>) -> Self {
        BitReader { data, pos: 0 }
    }

    /// A reader over `rbsp` with its emulation prevention bytes removed.
    pub fn unescaped(rbsp: &[u8]) -> Self {
        Self::new(unescape(rbsp))
    }

    pub fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let bit = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(bit as u32)
    }

    pub fn flag(&mut self) -> Option<bool> {
        Some(self.bit()? == 1)
    }

    pub fn bits(&mut self, n: u32) -> Option<u64> {
        let mut value = 0u64;
        for _ in 0..n {
            value = (value << 1) | self.bit()? as u64;
        }
        Some(value)
    }

    /// Unsigned exp-Golomb.
    pub fn ue(&mut self) -> Option<u64> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u64 << zeros) - 1 + self.bits(zeros)?)
    }

    /// Signed exp-Golomb.
    pub fn se(&mut self) -> Option<i64> {
        let k = self.ue()? as i64;
        Some(if k & 1 == 1 { (k + 1) / 2 } else { -(k / 2) })
    }
}

/// Remove emulation prevention bytes (00 00 03 -> 00 00).
pub fn unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &b in data {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "1 010 011" -> bytes, zero padded.
    fn bits(text: &str) -> BitReader {
        let text: String = text.chars().filter(|c| *c != ' ').collect();
        let mut bytes = vec![0u8; text.len().div_ceil(8)];
        for (i, c) in text.chars().enumerate() {
            if c == '1' {
                bytes[i / 8] |= 0x80 >> (i % 8);
            }
        }
        BitReader::new(bytes)
    }

    #[test]
    fn ue_codes() {
        for (code, value) in [
            ("1", 0),
            ("010", 1),
            ("011", 2),
            ("00100", 3),
            ("00111", 6),
            ("0001000", 7),
        ] {
            assert_eq!(bits(code).ue(), Some(value), "{code}");
        }
    }

    #[test]
    fn se_codes() {
        for (code, value) in [
            ("1", 0),
            ("010", 1),
            ("011", -1),
            ("00100", 2),
            ("00101", -2),
        ] {
            assert_eq!(bits(code).se(), Some(value), "{code}");
        }
    }

    #[test]
    fn sequence_and_bits() {
        let mut r = bits("1 010 011 101");
        assert_eq!([r.ue(), r.ue(), r.ue()], [Some(0), Some(1), Some(2)]);
        assert_eq!(r.bits(3), Some(0b101));
    }

    #[test]
    fn errors() {
        assert_eq!(BitReader::new(vec![0; 5]).ue(), None); // no terminating 1 bit
        assert_eq!(BitReader::new(vec![]).bit(), None);
    }

    #[test]
    fn unescape_removes_emulation_prevention() {
        assert_eq!(
            unescape(&[0, 0, 3, 1, 0, 0, 3, 0, 0, 3]),
            [0, 0, 1, 0, 0, 0, 0]
        );
        assert_eq!(unescape(&[0, 3, 0, 0, 0, 3]), [0, 3, 0, 0, 0]);
    }
}
