//! Game images: UMD images (`.iso`, `.cso`) as 2048-byte sector sources with an ISO 9660 file
//! system, and `.pbp` packages (EBOOT.PBP: PARAM.SFO, icons and the executable).

#[cfg(feature = "chd")]
pub mod chd;
pub mod cso;
pub mod iso9660;
pub mod pbp;
pub mod sfo;

pub const SECTOR: usize = 2048;

/// Where a UMD image's sectors come from.
pub trait SectorSource: Send {
    /// The number of 2048-byte sectors.
    fn sectors(&self) -> u32;
    /// Reads sector `lba` into `buf`. Past the end, or on an I/O error, returns false.
    fn read_sector(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> bool;
    /// A hint before one read of `count` sectors from `lba`, in order: a source may decode them
    /// ahead (a CHD, in parallel). What `read_sector` returns never depends on it.
    fn prefetch(&mut self, _lba: u32, _count: u32) {}
}

/// An image held in memory.
pub struct MemSource(pub Vec<u8>);

impl SectorSource for MemSource {
    fn sectors(&self) -> u32 {
        (self.0.len() / SECTOR) as u32
    }

    fn read_sector(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> bool {
        let o = lba as usize * SECTOR;
        match self.0.get(o..o + SECTOR) {
            Some(s) => {
                buf.copy_from_slice(s);
                true
            }
            None => false,
        }
    }
}

/// A plain `.iso` read from any seekable reader (a file on desktop, the apps' FbFile callbacks).
pub struct ReaderSource<R> {
    r: R,
    sectors: u32,
}

impl<R: std::io::Read + std::io::Seek + Send> ReaderSource<R> {
    pub fn new(mut r: R) -> std::io::Result<Self> {
        let len = r.seek(std::io::SeekFrom::End(0))?;
        Ok(ReaderSource { r, sectors: (len / SECTOR as u64) as u32 })
    }
}

impl<R: std::io::Read + std::io::Seek + Send> SectorSource for ReaderSource<R> {
    fn sectors(&self) -> u32 {
        self.sectors
    }

    fn read_sector(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> bool {
        if lba >= self.sectors {
            return false;
        }
        self.r.seek(std::io::SeekFrom::Start(lba as u64 * SECTOR as u64)).is_ok() && self.r.read_exact(buf).is_ok()
    }
}

/// What an image file is, from its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pbp,
    Cso,
    /// An ELF or PRX executable on its own (test programs, homebrew).
    Elf,
    /// Anything else: tried as an ISO 9660 image.
    Iso,
}

pub fn sniff(head: &[u8]) -> Kind {
    match head.get(..4) {
        Some(b"\0PBP") => Kind::Pbp,
        Some(b"CISO") => Kind::Cso,
        Some(b"\x7FELF") => Kind::Elf,
        _ => Kind::Iso,
    }
}

#[inline]
pub(crate) fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

#[inline]
pub(crate) fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
