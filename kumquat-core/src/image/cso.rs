//! CSO (CISO v1): a 24-byte header ("CISO", header size, total bytes as u64, block size, version,
//! index alignment), then an index of (blocks + 1) u32s. Entry bit 31 = the block is stored
//! plain; the rest, shifted left by the alignment, is the block's file offset. Compressed blocks
//! are raw deflate (no zlib header). Needs the `cso` feature (miniz_oxide).

use super::{SECTOR, SectorSource, le32};
use std::io::{Read, Seek, SeekFrom};

pub struct Cso<R> {
    r: R,
    index: Vec<u32>,
    block_size: usize,
    align: u32,
    total: u64,
    /// The last block decoded, and its number.
    block: Vec<u8>,
    block_no: u32,
    raw: Vec<u8>,
}

#[derive(Debug)]
pub enum CsoError {
    Io(std::io::Error),
    Bad(&'static str),
}

impl From<std::io::Error> for CsoError {
    fn from(e: std::io::Error) -> Self {
        CsoError::Io(e)
    }
}

impl<R: Read + Seek + Send> Cso<R> {
    pub fn open(mut r: R) -> Result<Self, CsoError> {
        let mut h = [0u8; 24];
        r.seek(SeekFrom::Start(0))?;
        r.read_exact(&mut h)?;
        if &h[..4] != b"CISO" {
            return Err(CsoError::Bad("not a CSO"));
        }
        let total = u64::from_le_bytes(h[8..16].try_into().unwrap());
        let block_size = le32(&h, 16) as usize;
        let version = h[20];
        let align = h[21] as u32;
        if version > 1 || block_size < SECTOR || !block_size.is_multiple_of(SECTOR) || block_size > 1 << 20 {
            return Err(CsoError::Bad("unsupported CSO header"));
        }
        let blocks = total.div_ceil(block_size as u64) as usize;
        let mut raw = vec![0u8; (blocks + 1) * 4];
        r.read_exact(&mut raw)?;
        let index = raw.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
        Ok(Cso { r, index, block_size, align, total, block: vec![0; block_size], block_no: u32::MAX, raw: Vec::new() })
    }

    fn load_block(&mut self, n: u32) -> bool {
        if self.block_no == n {
            return true;
        }
        let (Some(&a), Some(&b)) = (self.index.get(n as usize), self.index.get(n as usize + 1)) else {
            return false;
        };
        let plain = a & 0x8000_0000 != 0;
        let start = ((a & 0x7FFF_FFFF) as u64) << self.align;
        let end = ((b & 0x7FFF_FFFF) as u64) << self.align;
        if end < start || self.r.seek(SeekFrom::Start(start)).is_err() {
            return false;
        }
        if plain {
            if self.r.read_exact(&mut self.block).is_err() {
                return false;
            }
        } else {
            // The stored length may include alignment padding; inflate stops at the end of the
            // deflate stream.
            self.raw.resize((end - start) as usize, 0);
            if self.r.read_exact(&mut self.raw).is_err() {
                return false;
            }
            if !inflate(&self.raw, &mut self.block) {
                return false;
            }
        }
        self.block_no = n;
        true
    }
}

#[cfg(feature = "cso")]
fn inflate(src: &[u8], out: &mut [u8]) -> bool {
    use miniz_oxide::inflate::TINFLStatus;
    use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
    let mut d = DecompressorOxide::new();
    let (status, _, n) = decompress(&mut d, src, out, 0, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF);
    matches!(status, TINFLStatus::Done | TINFLStatus::HasMoreOutput) && n == out.len()
}

#[cfg(not(feature = "cso"))]
fn inflate(_: &[u8], _: &mut [u8]) -> bool {
    false
}

impl<R: Read + Seek + Send> SectorSource for Cso<R> {
    fn sectors(&self) -> u32 {
        (self.total / SECTOR as u64) as u32
    }

    fn read_sector(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> bool {
        let pos = lba as u64 * SECTOR as u64;
        if pos + SECTOR as u64 > self.total {
            return false;
        }
        let n = (pos / self.block_size as u64) as u32;
        if !self.load_block(n) {
            return false;
        }
        let o = (pos % self.block_size as u64) as usize;
        buf.copy_from_slice(&self.block[o..o + SECTOR]);
        true
    }
}

/// Builds a CSO from a plain image (tests): every block compressed, unless that does not save
/// space, in which case it is stored plain.
#[cfg(feature = "cso")]
pub fn build(img: &[u8], align: u8) -> Vec<u8> {
    let block = SECTOR;
    let blocks = img.len().div_ceil(block);
    let header = 24 + (blocks + 1) * 4;
    let mut out = vec![0u8; header];
    out[..4].copy_from_slice(b"CISO");
    out[4..8].copy_from_slice(&24u32.to_le_bytes());
    out[8..16].copy_from_slice(&(img.len() as u64).to_le_bytes());
    out[16..20].copy_from_slice(&(block as u32).to_le_bytes());
    out[20] = 1;
    out[21] = align;
    let mut index = Vec::new();
    for i in 0..blocks {
        while !out.len().is_multiple_of(1 << align) {
            out.push(0);
        }
        let mut data = img[i * block..((i + 1) * block).min(img.len())].to_vec();
        data.resize(block, 0);
        let packed = miniz_oxide::deflate::compress_to_vec(&data, 6);
        let off = (out.len() >> align) as u32;
        if packed.len() < block {
            index.push(off);
            out.extend(packed);
        } else {
            index.push(off | 0x8000_0000);
            out.extend(data);
        }
    }
    while !out.len().is_multiple_of(1 << align) {
        out.push(0);
    }
    index.push((out.len() >> align) as u32);
    for (i, v) in index.iter().enumerate() {
        out[24 + 4 * i..28 + 4 * i].copy_from_slice(&v.to_le_bytes());
    }
    out
}

#[cfg(all(test, feature = "cso"))]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut img = vec![0u8; SECTOR * 5];
        for (i, b) in img.iter_mut().enumerate() {
            *b = if i < SECTOR * 2 { (i / 7) as u8 } else { (i as u32).wrapping_mul(2654435761).to_le_bytes()[3] };
        }
        for align in [0, 2] {
            let c = build(&img, align);
            let mut cso = Cso::open(std::io::Cursor::new(c)).unwrap();
            assert_eq!(cso.sectors(), 5);
            let mut buf = [0u8; SECTOR];
            for s in [4, 0, 2, 1, 3] {
                assert!(cso.read_sector(s, &mut buf));
                assert_eq!(&buf[..], &img[s as usize * SECTOR..(s as usize + 1) * SECTOR]);
            }
            assert!(!cso.read_sector(5, &mut buf));
        }
    }
}
