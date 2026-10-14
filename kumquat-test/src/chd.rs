//! CHD images: kumquat-core's reader (feature `chd`), opened from a path.

pub use kumquat_core::image::chd::{ChdSource, open_chd_reader};
use std::path::Path;

/// Opens a `.chd` as a UMD sector source.
pub fn open_chd(path: &Path) -> anyhow::Result<ChdSource<std::io::BufReader<std::fs::File>>> {
    let f = std::io::BufReader::new(std::fs::File::open(path)?);
    open_chd_reader(f).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}
