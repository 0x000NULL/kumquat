//! PBP packages (psdevwiki "EBOOT.PBP"): a 40-byte header with eight offsets, to PARAM.SFO,
//! ICON0.PNG, ICON1.PMF, PIC0.PNG, PIC1.PNG, SND0.AT3, DATA.PSP (the executable) and DATA.PSAR.
//! Each part runs to the next offset.

use super::le32;

pub const NAMES: [&str; 8] = ["PARAM.SFO", "ICON0.PNG", "ICON1.PMF", "PIC0.PNG", "PIC1.PNG", "SND0.AT3", "DATA.PSP", "DATA.PSAR"];

pub const PARAM_SFO: usize = 0;
pub const ICON0: usize = 1;
pub const DATA_PSP: usize = 6;

#[derive(Clone, Debug)]
pub struct Pbp {
    pub data: Vec<u8>,
    /// Each part's byte range.
    pub parts: [(usize, usize); 8],
}

#[derive(Debug, PartialEq, Eq)]
pub struct BadPbp;

impl Pbp {
    pub fn parse(data: Vec<u8>) -> Result<Pbp, BadPbp> {
        if data.len() < 40 || &data[..4] != b"\0PBP" {
            return Err(BadPbp);
        }
        let mut offs = [0usize; 9];
        for (i, o) in offs.iter_mut().take(8).enumerate() {
            *o = le32(&data, 8 + 4 * i) as usize;
        }
        offs[8] = data.len();
        let mut parts = [(0, 0); 8];
        for i in 0..8 {
            let (a, b) = (offs[i], offs[i + 1]);
            if a > b || b > data.len() {
                return Err(BadPbp);
            }
            parts[i] = (a, b);
        }
        Ok(Pbp { data, parts })
    }

    pub fn part(&self, i: usize) -> &[u8] {
        let (a, b) = self.parts[i];
        &self.data[a..b]
    }

    /// Builds a PBP from its parts (tests).
    pub fn build(parts: [&[u8]; 8]) -> Vec<u8> {
        let mut out = b"\0PBP".to_vec();
        out.extend_from_slice(&0x0001_0000u32.to_le_bytes());
        let mut off = 40u32;
        for p in parts {
            out.extend_from_slice(&off.to_le_bytes());
            off += p.len() as u32;
        }
        for p in parts {
            out.extend_from_slice(p);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts() {
        let raw = Pbp::build([b"sfo", b"", b"", b"", b"", b"", b"\x7FELF..", b""]);
        let p = Pbp::parse(raw).unwrap();
        assert_eq!(p.part(PARAM_SFO), b"sfo");
        assert_eq!(p.part(ICON0), b"");
        assert_eq!(p.part(DATA_PSP), b"\x7FELF..");
        assert!(Pbp::parse(b"\0PBP".to_vec()).is_err());
    }
}
