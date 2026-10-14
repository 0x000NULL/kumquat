//! The RIFF/WAVE container of PSP Atrac files (docs/spec/atrac3.md §1): the `fmt `, `fact`,
//! `smpl` and `data` chunks.

/// What the header says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wave {
    /// The format tag: 0x0270 ATRAC3, 0xFFFE extensible (ATRAC3plus by its GUID).
    pub tag: u16,
    pub channels: u16,
    pub rate: u32,
    /// Bytes per frame, all channels together.
    pub block_align: u16,
    /// The bytes after the 16-byte PCM part of `fmt `.
    pub extra: Vec<u8>,
    /// `fact`: every u32 it holds (the total samples first; the skip samples last).
    pub fact: Vec<u32>,
    /// `smpl` loops: (start, end inclusive), in samples.
    pub loops: Vec<(u32, u32)>,
    /// The `data` payload: its offset in the file and its size.
    pub data: u32,
    pub data_size: u32,
}

impl Wave {
    /// ATRAC3's joint-stereo flag (§1.2: extra +6 non-zero).
    pub fn joint_stereo(&self) -> bool {
        self.extra.get(6..8).is_some_and(|b| u16::from_le_bytes([b[0], b[1]]) != 0)
    }

    /// The encoder delay `fact` gives (its last value), when it has more than the total.
    pub fn skip(&self) -> u32 {
        if self.fact.len() >= 2 { *self.fact.last().unwrap() } else { 0 }
    }
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// Parses the header in `b` (the start of the file: at least up to the `data` chunk's header).
/// None when it is not RIFF/WAVE or has no `fmt ` and `data`.
pub fn parse(b: &[u8]) -> Option<Wave> {
    if b.get(0..4)? != b"RIFF" || b.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut w = Wave::default();
    let mut fmt = false;
    let mut o = 12;
    while o + 8 <= b.len() {
        let tag = &b[o..o + 4];
        let size = u32_at(b, o + 4)? as usize;
        let p = o + 8;
        match tag {
            b"fmt " => {
                w.tag = u16_at(b, p)?;
                w.channels = u16_at(b, p + 2)?;
                w.rate = u32_at(b, p + 4)?;
                w.block_align = u16_at(b, p + 12)?;
                if size > 18 {
                    let end = (p + size).min(b.len());
                    w.extra = b.get(p + 18..end)?.to_vec();
                }
                fmt = true;
            }
            b"fact" => {
                w.fact = (0..size / 4).filter_map(|i| u32_at(b, p + 4 * i)).collect();
            }
            b"smpl" => {
                let n = u32_at(b, p + 28)? as usize;
                w.loops = (0..n).filter_map(|k| Some((u32_at(b, p + 36 + 24 * k + 8)?, u32_at(b, p + 36 + 24 * k + 12)?))).collect();
            }
            b"data" => {
                w.data = p as u32;
                w.data_size = size as u32;
                return fmt.then_some(w);
            }
            _ => {}
        }
        // Odd payloads are padded to even.
        o = p + size + (size & 1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wave_header_parses() {
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
        b.extend_from_slice(&32u32.to_le_bytes());
        for v in [0x0270u16, 2] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&44100u32.to_le_bytes());
        b.extend_from_slice(&16537u32.to_le_bytes());
        for v in [192u16, 0, 14, 1, 0, 0, 1, 1, 1, 0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(b"fact");
        b.extend_from_slice(&8u32.to_le_bytes());
        b.extend_from_slice(&5000u32.to_le_bytes());
        b.extend_from_slice(&0x400u32.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(192u32 * 3).to_le_bytes());
        let w = parse(&b).unwrap();
        assert_eq!((w.tag, w.channels, w.rate, w.block_align), (0x0270, 2, 44100, 192));
        assert!(w.joint_stereo());
        assert_eq!((w.fact.clone(), w.skip()), (vec![5000, 0x400], 0x400));
        assert_eq!((w.data as usize, w.data_size), (b.len(), 576));
    }
}
