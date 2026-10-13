//! CHD images (MAME's "Compressed Hunks of Data"), read through the `chd` crate (pure Rust,
//! BSD-3-Clause; CLEAN-ROOM) behind kumquat-core's [`SectorSource`], so the core stays
//! dependency-free. Fig's `fig-test/src/chd.rs` is the pattern.
//!
//! PSP UMDs are often kept as CHDs. Two layouts are read:
//! - a DVD CHD (`chdman createdvd`): units of 2048 bytes, each one sector, in order;
//! - a CD CHD (`chdman createcd`) whose first track is data: frames of 2352 sector bytes plus 96
//!   subcode bytes; the 2048 user bytes sit at offset 0 of a MODE1 (cooked) frame or offset 16
//!   of a MODE1_RAW frame.

use kumquat_core::image::{SECTOR, SectorSource};
use std::io::{Read, Seek};
use std::path::Path;

/// A CD frame: 2352 sector bytes, then 96 bytes of subcode.
const CD_FRAME: usize = 2352 + 96;
const CHT2: u32 = u32::from_be_bytes(*b"CHT2");
const CHTR: u32 = u32::from_be_bytes(*b"CHTR");

pub struct ChdSource<F: Read + Seek> {
    chd: chd::Chd<F>,
    /// Bytes per unit (2048 for a DVD, CD_FRAME for a CD), and where a sector's data starts in it.
    unit: usize,
    data_at: usize,
    units_per_hunk: usize,
    sectors: u32,
    hunk: Vec<u8>,
    cmp: Vec<u8>,
    cur: Option<u32>,
}

/// Opens a `.chd` as a UMD sector source.
pub fn open_chd(path: &Path) -> anyhow::Result<ChdSource<std::io::BufReader<std::fs::File>>> {
    let f = std::io::BufReader::new(std::fs::File::open(path)?);
    open_chd_reader(f).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

pub fn open_chd_reader<F: Read + Seek>(f: F) -> anyhow::Result<ChdSource<F>> {
    let mut chd = chd::Chd::open(f, None).map_err(|e| anyhow::anyhow!("CHD: {e}"))?;
    let unit = chd.header().unit_bytes() as usize;
    let hunk_bytes = chd.header().hunk_size() as usize;
    let logical = chd.header().logical_bytes();
    anyhow::ensure!(unit > 0 && hunk_bytes.is_multiple_of(unit), "CHD: unit {unit} bytes does not divide the hunk ({hunk_bytes})");
    let (data_at, sectors) = if unit == SECTOR {
        (0, (logical / SECTOR as u64) as u32)
    } else if unit == CD_FRAME {
        // The first track must be data; its frame count and type come from the metadata.
        let refs: Vec<_> = chd.metadata_refs().collect();
        let mut first: Option<String> = None;
        for r in refs {
            let m = r.read(chd.inner()).map_err(|e| anyhow::anyhow!("CHD: {e}"))?;
            if m.metatag == CHT2 || m.metatag == CHTR {
                let end = m.value.iter().position(|&b| b == 0).unwrap_or(m.value.len());
                let t = String::from_utf8_lossy(&m.value[..end]).into_owned();
                if t.split_whitespace().any(|w| w == "TRACK:1") {
                    first = Some(t);
                }
            }
        }
        let t = first.ok_or_else(|| anyhow::anyhow!("CHD: no track 1 metadata"))?;
        let field = |k: &str| t.split_whitespace().find_map(|w| w.strip_prefix(k).and_then(|r| r.strip_prefix(':')).map(str::to_string));
        let frames: u32 = field("FRAMES").and_then(|v| v.parse().ok()).ok_or_else(|| anyhow::anyhow!("CHD: {t}"))?;
        let at = match field("TYPE").as_deref() {
            Some("MODE1") | Some("MODE2_FORM1") => 0,
            Some("MODE1_RAW") => 16,
            Some("MODE2_RAW") => 24,
            other => anyhow::bail!("CHD: track 1 is {other:?}, not a data track"),
        };
        (at, frames)
    } else {
        anyhow::bail!("CHD: unit of {unit} bytes is neither a DVD sector nor a CD frame");
    };
    Ok(ChdSource { chd, unit, data_at, units_per_hunk: hunk_bytes / unit, sectors, hunk: vec![0; hunk_bytes], cmp: Vec::new(), cur: None })
}

impl<F: Read + Seek + Send> SectorSource for ChdSource<F> {
    fn sectors(&self) -> u32 {
        self.sectors
    }

    fn read_sector(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> bool {
        if lba >= self.sectors {
            return false;
        }
        let hunk = (lba as usize / self.units_per_hunk) as u32;
        if self.cur != Some(hunk) {
            self.cur = None;
            let Ok(mut h) = self.chd.hunk(hunk) else { return false };
            if h.read_hunk_in(&mut self.cmp, &mut self.hunk).is_err() {
                return false;
            }
            self.cur = Some(hunk);
        }
        let at = (lba as usize % self.units_per_hunk) * self.unit + self.data_at;
        buf.copy_from_slice(&self.hunk[at..at + SECTOR]);
        true
    }
}
