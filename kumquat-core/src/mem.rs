//! The PSP's memory as user code sees it (psdevwiki "Memory map"): the scratchpad, 2 MB of VRAM
//! and 32 MB of main RAM (a PSP-1000), the low 8 MB of which is the kernel's. Every segment
//! (0x0..., 0x4... uncached, 0x8... kernel cached, 0xA... kernel uncached) folds onto the same
//! physical map with `addr & 0x1FFF_FFFF`. Hardware registers are not emulated: the HLE kernel
//! owns the hardware, so a game that pokes them reads 0 and its writes are dropped (and counted).

pub const SCRATCH_BASE: u32 = 0x0001_0000;
pub const SCRATCH_SIZE: u32 = 0x4000;
pub const VRAM_BASE: u32 = 0x0400_0000;
pub const VRAM_SIZE: u32 = 0x20_0000;
pub const RAM_BASE: u32 = 0x0800_0000;
pub const RAM_SIZE: u32 = 0x200_0000;
/// The user partition (partition 2): RAM above the kernel's 8 MB.
pub const USER_BASE: u32 = 0x0880_0000;
pub const USER_END: u32 = RAM_BASE + RAM_SIZE;

/// An access that hit nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Unmapped(pub u32);

/// Every write to RAM goes through these methods (`ram` is not public): the CPU's block cache
/// watches the pages that hold code, and [`Memory::watched_writes`] counts the writes that land
/// on them. Code that must write RAM some other way calls [`Memory::touch_all`].
#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Memory {
    pub(crate) ram: Vec<u8>,
    pub vram: Vec<u8>,
    pub scratch: Vec<u8>,
    /// Loads and stores that reached a hardware register (or nothing): counted, not emulated.
    pub io_reads: u64,
    pub io_writes: u64,
    /// RAM's 4 KB pages being watched (empty until something watches).
    watch: Vec<bool>,
    /// Writes that reached a watched page.
    watched: u64,
}

impl Default for Memory {
    fn default() -> Memory {
        Memory::new()
    }
}

/// Where a physical address lands: the region's buffer index and the offset in it.
#[derive(Clone, Copy)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
enum Region {
    Ram(usize),
    Vram(usize),
    Scratch(usize),
    None,
}

#[inline(always)]
fn region(addr: u32) -> Region {
    let p = addr & 0x1FFF_FFFF;
    if p.wrapping_sub(RAM_BASE) < RAM_SIZE {
        Region::Ram((p - RAM_BASE) as usize)
    } else if p & 0xFF80_0000 == VRAM_BASE {
        // VRAM is mirrored four times through 0x04000000-0x047FFFFF (the upper mirrors are the
        // swizzled views on hardware; flat here until a title needs them).
        Region::Vram((p & (VRAM_SIZE - 1)) as usize)
    } else if p.wrapping_sub(SCRATCH_BASE) < SCRATCH_SIZE {
        Region::Scratch((p - SCRATCH_BASE) as usize)
    } else {
        Region::None
    }
}

/// Disjoint mutable views of `ranges` (offset, length) of `buf`, in the order given; `None` if
/// two overlap or one runs past the end. Empty ranges overlap nothing.
pub fn split_many<const N: usize>(buf: &mut [u8], ranges: [(usize, usize); N]) -> Option<[&mut [u8]; N]> {
    let mut order: [usize; N] = std::array::from_fn(|i| i);
    order.sort_by_key(|&i| ranges[i].0);
    let mut out: [Option<&mut [u8]>; N] = std::array::from_fn(|_| None);
    let (mut rest, mut at) = (buf, 0);
    for i in order {
        let (start, len) = ranges[i];
        if len == 0 {
            out[i] = Some(&mut []);
            continue;
        }
        if start < at || start - at > rest.len() || len > rest.len() - (start - at) {
            return None;
        }
        let (piece, tail) = std::mem::take(&mut rest)[start - at..].split_at_mut(len);
        out[i] = Some(piece);
        (rest, at) = (tail, start + len);
    }
    Some(out.map(|s| s.unwrap_or_default()))
}

impl Memory {
    pub fn new() -> Memory {
        Memory {
            ram: vec![0; RAM_SIZE as usize],
            vram: vec![0; VRAM_SIZE as usize],
            scratch: vec![0; SCRATCH_SIZE as usize],
            io_reads: 0,
            io_writes: 0,
            watch: Vec::new(),
            watched: 0,
        }
    }

    /// RAM, to read.
    pub fn ram(&self) -> &[u8] {
        &self.ram
    }

    /// Watches the RAM pages under `len` bytes at `addr` (physical, any segment).
    pub fn watch(&mut self, addr: u32, len: u32) {
        let p = (addr & 0x1FFF_FFFF).wrapping_sub(RAM_BASE);
        if p >= RAM_SIZE || len == 0 {
            return;
        }
        if self.watch.is_empty() {
            self.watch = vec![false; (RAM_SIZE >> 12) as usize];
        }
        let end = (p + (len - 1)).min(RAM_SIZE - 1);
        self.watch[(p >> 12) as usize..=(end >> 12) as usize].fill(true);
    }

    /// Writes that reached a watched page so far.
    #[inline(always)]
    pub fn watched_writes(&self) -> u64 {
        self.watched
    }

    /// Counts a write of `len` bytes at `addr` if it reaches a watched page.
    #[inline(always)]
    fn touch(&mut self, addr: u32, len: usize) {
        if self.watch.is_empty() || len == 0 {
            return;
        }
        let p = (addr & 0x1FFF_FFFF).wrapping_sub(RAM_BASE);
        if p >= RAM_SIZE {
            return;
        }
        let end = (p as usize + (len - 1)).min(RAM_SIZE as usize - 1);
        if self.watch[p as usize >> 12..=end >> 12].contains(&true) {
            self.watched += 1;
        }
    }

    /// For a writer that bypasses these methods (a savestate load): counts as a write to every
    /// watched page.
    pub fn touch_all(&mut self) {
        self.watched += 1;
    }

    /// The bytes behind `addr` to the end of its region, or `None` if nothing is there.
    #[inline]
    pub fn slice(&self, addr: u32) -> Option<&[u8]> {
        match region(addr) {
            Region::Ram(o) => Some(&self.ram[o..]),
            Region::Vram(o) => Some(&self.vram[o..]),
            Region::Scratch(o) => Some(&self.scratch[o..]),
            Region::None => None,
        }
    }

    /// The bytes behind `addr` to the end of its region, to write: callers count the write
    /// with `touch` first.
    #[inline]
    fn slice_mut(&mut self, addr: u32) -> Option<&mut [u8]> {
        match region(addr) {
            Region::Ram(o) => Some(&mut self.ram[o..]),
            Region::Vram(o) => Some(&mut self.vram[o..]),
            Region::Scratch(o) => Some(&mut self.scratch[o..]),
            Region::None => None,
        }
    }

    /// Up to `len` bytes at `addr` to write (fewer where the region ends), or `None` if nothing
    /// is there.
    #[inline]
    pub fn slice_mut_n(&mut self, addr: u32, len: usize) -> Option<&mut [u8]> {
        self.touch(addr, len);
        let s = self.slice_mut(addr)?;
        let n = len.min(s.len());
        Some(&mut s[..n])
    }

    /// For the GE's fast path: the `len` bytes at `addr` (a texture) to read, beside the VRAM
    /// ranges `draw` (offset, length) to write. `None` when the texture is not one run of
    /// memory, or any of them overlap.
    pub fn ge_texture(&mut self, addr: u32, len: usize, draw: [(usize, usize); 2]) -> Option<(&[u8], [&mut [u8]; 2])> {
        match region(addr) {
            Region::Ram(o) => Some((self.ram.get(o..o + len)?, split_many(&mut self.vram, draw)?)),
            Region::Scratch(o) => Some((self.scratch.get(o..o + len)?, split_many(&mut self.vram, draw)?)),
            Region::Vram(t) => {
                let [a, b, tex] = split_many(&mut self.vram, [draw[0], draw[1], (t, len)])?;
                Some((tex, [a, b]))
            }
            Region::None => None,
        }
    }

    /// `true` if `len` bytes at `addr` are all memory.
    pub fn valid(&self, addr: u32, len: u32) -> bool {
        self.slice(addr).is_some_and(|s| s.len() >= len as usize)
    }

    /// Reads without side effects (unmapped addresses read 0, uncounted): for the GE, which
    /// only ever reads memory.
    #[inline(always)]
    pub fn peek32(&self, addr: u32) -> u32 {
        match region(addr) {
            Region::Ram(o) if o + 4 <= self.ram.len() => u32::from_le_bytes(self.ram[o..o + 4].try_into().unwrap()),
            Region::Vram(o) if o + 4 <= self.vram.len() => u32::from_le_bytes(self.vram[o..o + 4].try_into().unwrap()),
            Region::Scratch(o) if o + 4 <= self.scratch.len() => u32::from_le_bytes(self.scratch[o..o + 4].try_into().unwrap()),
            _ => 0,
        }
    }

    #[inline(always)]
    pub fn peek16(&self, addr: u32) -> u16 {
        match self.slice(addr) {
            Some(s) if s.len() >= 2 => u16::from_le_bytes([s[0], s[1]]),
            _ => 0,
        }
    }

    #[inline(always)]
    pub fn peek8(&self, addr: u32) -> u8 {
        self.slice(addr).map_or(0, |s| s[0])
    }

    #[inline(always)]
    pub fn read32(&mut self, addr: u32) -> u32 {
        match region(addr) {
            Region::Ram(o) if o + 4 <= self.ram.len() => u32::from_le_bytes(self.ram[o..o + 4].try_into().unwrap()),
            Region::Vram(o) if o + 4 <= self.vram.len() => u32::from_le_bytes(self.vram[o..o + 4].try_into().unwrap()),
            Region::Scratch(o) if o + 4 <= self.scratch.len() => u32::from_le_bytes(self.scratch[o..o + 4].try_into().unwrap()),
            _ => {
                self.io_reads += 1;
                0
            }
        }
    }

    #[inline(always)]
    pub fn read16(&mut self, addr: u32) -> u16 {
        match self.slice(addr) {
            Some(s) if s.len() >= 2 => u16::from_le_bytes([s[0], s[1]]),
            _ => {
                self.io_reads += 1;
                0
            }
        }
    }

    #[inline(always)]
    pub fn read8(&mut self, addr: u32) -> u8 {
        match self.slice(addr) {
            Some(s) => s[0],
            None => {
                self.io_reads += 1;
                0
            }
        }
    }

    #[inline(always)]
    pub fn write32(&mut self, addr: u32, v: u32) {
        self.touch(addr, 4);
        match self.slice_mut(addr) {
            Some(s) if s.len() >= 4 => s[..4].copy_from_slice(&v.to_le_bytes()),
            _ => self.io_writes += 1,
        }
    }

    #[inline(always)]
    pub fn write16(&mut self, addr: u32, v: u16) {
        self.touch(addr, 2);
        match self.slice_mut(addr) {
            Some(s) if s.len() >= 2 => s[..2].copy_from_slice(&v.to_le_bytes()),
            _ => self.io_writes += 1,
        }
    }

    #[inline(always)]
    pub fn write8(&mut self, addr: u32, v: u8) {
        self.touch(addr, 1);
        match self.slice_mut(addr) {
            Some(s) => s[0] = v,
            None => self.io_writes += 1,
        }
    }

    /// Copies `len` bytes out of guest memory (short if the range leaves its region).
    pub fn read_bytes(&self, addr: u32, len: usize) -> Vec<u8> {
        match self.slice(addr) {
            Some(s) => s[..len.min(s.len())].to_vec(),
            None => Vec::new(),
        }
    }

    /// Copies `data` into guest memory; returns false (and writes nothing) if it does not fit.
    pub fn write_bytes(&mut self, addr: u32, data: &[u8]) -> bool {
        self.touch(addr, data.len());
        match self.slice_mut(addr) {
            Some(s) if s.len() >= data.len() => {
                s[..data.len()].copy_from_slice(data);
                true
            }
            _ => false,
        }
    }

    /// Fills `len` bytes at `addr` with `v`; false if the range is not all memory.
    pub fn fill(&mut self, addr: u32, v: u8, len: usize) -> bool {
        self.touch(addr, len);
        match self.slice_mut(addr) {
            Some(s) if s.len() >= len => {
                s[..len].fill(v);
                true
            }
            _ => false,
        }
    }

    /// A NUL-terminated string at `addr` (at most `max` bytes, lossy UTF-8).
    pub fn cstr(&self, addr: u32, max: usize) -> String {
        match self.slice(addr) {
            Some(s) => {
                let s = &s[..max.min(s.len())];
                let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
                String::from_utf8_lossy(&s[..end]).into_owned()
            }
            None => String::new(),
        }
    }

    /// Writes `s` and a NUL at `addr`, truncated to `max` bytes including the NUL.
    pub fn write_cstr(&mut self, addr: u32, s: &str, max: usize) {
        if max == 0 {
            return;
        }
        let b = s.as_bytes();
        let n = b.len().min(max - 1);
        let mut v = b[..n].to_vec();
        v.push(0);
        self.write_bytes(addr, &v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_fold_onto_one_map() {
        let mut m = Memory::new();
        m.write32(0x0880_0000, 0x1234_5678);
        assert_eq!(m.read32(0x4880_0000), 0x1234_5678);
        assert_eq!(m.read32(0x8880_0000), 0x1234_5678);
        assert_eq!(m.read16(0x0880_0002), 0x1234);
        m.write8(0x0400_0001, 7);
        assert_eq!(m.read8(0x4420_0001), 7, "VRAM mirror");
        m.write32(0x0001_3FFC, 9);
        assert_eq!(m.read32(0x0001_3FFC), 9);
        assert_eq!(m.read32(0x1C00_0000), 0);
        assert_eq!(m.io_reads, 1);
    }

    #[test]
    fn strings() {
        let mut m = Memory::new();
        m.write_cstr(0x0880_0000, "ms0:/PSP", 64);
        assert_eq!(m.cstr(0x0880_0000, 64), "ms0:/PSP");
        m.write_cstr(0x0880_0000, "abcdef", 4);
        assert_eq!(m.cstr(0x0880_0000, 64), "abc");
    }
}
