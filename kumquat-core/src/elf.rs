//! ELF and PRX executables (the ELF32 spec; psdevwiki "PRX" for the PSP's additions). A PRX is
//! an ELF of type 0xFFA0 linked at 0 and relocated at load through "type A" relocation tables
//! (section or program header type 0x700000A0). The module info block (name, gp, the export and
//! import tables) is found through the first program header's p_paddr in a PRX, or the
//! `.rodata.sceModuleInfo` section in a static ELF.

use crate::image::{le16, le32};
use crate::mem::Memory;

pub const ET_EXEC: u16 = 2;
pub const ET_PRX: u16 = 0xFFA0;
const PT_LOAD: u32 = 1;
const PT_PRXRELOC: u32 = 0x7000_00A0;
const PT_PRXRELOC_B: u32 = 0x7000_00A1;
const SHT_PRXRELOC: u32 = 0x7000_00A0;

#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Phdr {
    pub ty: u32,
    pub offset: u32,
    pub vaddr: u32,
    pub paddr: u32,
    pub filesz: u32,
    pub memsz: u32,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Shdr {
    pub name: String,
    pub ty: u32,
    pub addr: u32,
    pub offset: u32,
    pub size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElfError {
    /// `~PSP`: an encrypted executable. Kumquat never decrypts.
    Encrypted,
    NotElf,
    Truncated,
    /// A feature not handled yet (named).
    Unsupported(&'static str),
    /// The image does not fit in memory at its address.
    DoesNotFit(u32),
}

impl std::fmt::Display for ElfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ElfError::Encrypted => write!(f, "encrypted executable (~PSP header)"),
            ElfError::NotElf => write!(f, "not an ELF"),
            ElfError::Truncated => write!(f, "truncated ELF"),
            ElfError::Unsupported(w) => write!(f, "unsupported ELF feature: {w}"),
            ElfError::DoesNotFit(a) => write!(f, "image does not fit in memory at {a:08x}"),
        }
    }
}

#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Elf<'a> {
    pub data: &'a [u8],
    pub ty: u16,
    pub entry: u32,
    pub phdrs: Vec<Phdr>,
    pub shdrs: Vec<Shdr>,
}

/// The module info block (psdevwiki "PRX": SceModuleInfo, 52 bytes).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct ModuleInfo {
    pub attr: u16,
    pub version: u16,
    pub name: String,
    pub gp: u32,
    pub ent_top: u32,
    pub ent_end: u32,
    pub stub_top: u32,
    pub stub_end: u32,
}

/// An executable after loading: where it went and what it says about itself.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Loaded {
    /// The address segment 0 was loaded at (0 for a static ELF, which sits at its own vaddrs).
    pub base: u32,
    /// The lowest and highest addresses the image occupies.
    pub start: u32,
    pub end: u32,
    pub entry: u32,
    pub info: ModuleInfo,
    pub info_addr: u32,
    pub relocations: usize,
}

impl<'a> Elf<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Elf<'a>, ElfError> {
        if data.starts_with(b"~PSP") {
            return Err(ElfError::Encrypted);
        }
        if data.len() < 52 || &data[..4] != b"\x7FELF" || data[4] != 1 || data[5] != 1 {
            return Err(ElfError::NotElf);
        }
        let ty = le16(data, 16);
        let entry = le32(data, 24);
        let phoff = le32(data, 28) as usize;
        let shoff = le32(data, 32) as usize;
        let phentsize = le16(data, 42) as usize;
        let phnum = le16(data, 44) as usize;
        let shentsize = le16(data, 46) as usize;
        let shnum = le16(data, 48) as usize;
        let shstrndx = le16(data, 50) as usize;
        let mut phdrs = Vec::with_capacity(phnum);
        for i in 0..phnum {
            let o = phoff + i * phentsize;
            if o + 32 > data.len() {
                return Err(ElfError::Truncated);
            }
            phdrs.push(Phdr {
                ty: le32(data, o),
                offset: le32(data, o + 4),
                vaddr: le32(data, o + 8),
                paddr: le32(data, o + 12),
                filesz: le32(data, o + 16),
                memsz: le32(data, o + 20),
            });
        }
        let mut shdrs = Vec::new();
        if shoff != 0 && shnum != 0 && shoff + shnum * shentsize <= data.len() {
            let raw: Vec<(u32, u32, u32, u32, u32)> = (0..shnum)
                .map(|i| {
                    let o = shoff + i * shentsize;
                    (le32(data, o), le32(data, o + 4), le32(data, o + 12), le32(data, o + 16), le32(data, o + 20))
                })
                .collect();
            let strtab = raw.get(shstrndx).map(|s| s.3 as usize).unwrap_or(0);
            for (name, ty, addr, offset, size) in raw {
                let n = strtab + name as usize;
                let name = data.get(n..).map(|s| String::from_utf8_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(0)]).into_owned());
                shdrs.push(Shdr { name: name.unwrap_or_default(), ty, addr, offset, size });
            }
        }
        Ok(Elf { data, ty, entry, phdrs, shdrs })
    }

    pub fn is_prx(&self) -> bool {
        self.ty == ET_PRX
    }

    /// The span of the PT_LOAD segments relative to their link addresses: (lowest, highest).
    pub fn extent(&self) -> (u32, u32) {
        let loads = self.phdrs.iter().filter(|p| p.ty == PT_LOAD);
        let lo = loads.clone().map(|p| p.vaddr).min().unwrap_or(0);
        let hi = loads.map(|p| p.vaddr + p.memsz).max().unwrap_or(0);
        (lo, hi)
    }

    /// Copies the segments into memory (a PRX at `base`, a static ELF at its own addresses),
    /// applies the relocations, and reads the module info.
    pub fn load(&self, mem: &mut Memory, base: u32) -> Result<Loaded, ElfError> {
        let base = if self.is_prx() { base } else { 0 };
        for p in self.phdrs.iter().filter(|p| p.ty == PT_LOAD) {
            let at = base.wrapping_add(p.vaddr);
            let src = self.data.get(p.offset as usize..(p.offset + p.filesz) as usize).ok_or(ElfError::Truncated)?;
            if !mem.valid(at, p.memsz.max(1)) {
                return Err(ElfError::DoesNotFit(at));
            }
            mem.write_bytes(at, src);
            mem.fill(at + p.filesz, 0, (p.memsz - p.filesz) as usize);
        }
        let mut relocations = 0;
        if self.is_prx() {
            if self.phdrs.iter().any(|p| p.ty == PT_PRXRELOC_B) {
                return Err(ElfError::Unsupported("type B relocations (PT 0x700000A1)"));
            }
            let tables: Vec<&[u8]> = if self.phdrs.iter().any(|p| p.ty == PT_PRXRELOC) {
                self.phdrs
                    .iter()
                    .filter(|p| p.ty == PT_PRXRELOC)
                    .map(|p| self.data.get(p.offset as usize..(p.offset + p.filesz) as usize).ok_or(ElfError::Truncated))
                    .collect::<Result<_, _>>()?
            } else {
                self.shdrs
                    .iter()
                    .filter(|s| s.ty == SHT_PRXRELOC)
                    .map(|s| self.data.get(s.offset as usize..(s.offset + s.size) as usize).ok_or(ElfError::Truncated))
                    .collect::<Result<_, _>>()?
            };
            for t in tables {
                relocations += self.relocate(mem, base, t)?;
            }
        }
        let (lo, hi) = self.extent();
        let info_addr = self.module_info_addr(base).ok_or(ElfError::Unsupported("no module info"))?;
        let info = read_module_info(mem, info_addr);
        Ok(Loaded {
            base,
            start: base.wrapping_add(lo),
            end: base.wrapping_add(hi),
            entry: base.wrapping_add(self.entry),
            info,
            info_addr,
            relocations,
        })
    }

    fn module_info_addr(&self, base: u32) -> Option<u32> {
        if self.is_prx() {
            let p0 = self.phdrs.first()?;
            let off = p0.paddr & 0x7FFF_FFFF;
            return Some(base.wrapping_add(p0.vaddr).wrapping_add(off.wrapping_sub(p0.offset)));
        }
        if let Some(s) = self.shdrs.iter().find(|s| s.name == ".rodata.sceModuleInfo") {
            return Some(s.addr);
        }
        // Stripped static ELF: p_paddr of segment 0 is the info's file offset there too.
        let p0 = self.phdrs.first()?;
        Some(p0.vaddr.wrapping_add((p0.paddr & 0x7FFF_FFFF).wrapping_sub(p0.offset)))
    }

    /// Applies one type A relocation table. Each Elf32_Rel's r_info holds the type (bits 0-7),
    /// the segment its offset is relative to (8-15) and the segment its value points into
    /// (16-23). HI16s wait for the LO16 that follows them, which carries the low half of the
    /// addend.
    fn relocate(&self, mem: &mut Memory, base: u32, table: &[u8]) -> Result<usize, ElfError> {
        let seg = |i: u32| self.phdrs.get(i as usize).map(|p| p.vaddr).ok_or(ElfError::Unsupported("relocation segment index"));
        let mut pending_hi: Vec<u32> = Vec::new();
        let mut n = 0;
        for e in table.as_chunks::<8>().0 {
            let offset = le32(e, 0);
            let info = le32(e, 4);
            let ty = info & 0xFF;
            let at = base.wrapping_add(seg((info >> 8) & 0xFF)?).wrapping_add(offset);
            let rel = base.wrapping_add(seg((info >> 16) & 0xFF)?);
            let word = mem.read32(at);
            match ty {
                0 => {}
                // R_MIPS_32
                2 => mem.write32(at, word.wrapping_add(rel)),
                // R_MIPS_26
                4 => {
                    let target = ((word & 0x03FF_FFFF) << 2).wrapping_add(rel);
                    mem.write32(at, (word & !0x03FF_FFFF) | ((target >> 2) & 0x03FF_FFFF));
                }
                // R_MIPS_HI16
                5 => pending_hi.push(at),
                // R_MIPS_LO16
                6 => {
                    let lo = word as u16 as i16 as i32 as u32;
                    for hi_at in pending_hi.drain(..) {
                        let hw = mem.read32(hi_at);
                        let ahl = (hw << 16).wrapping_add(lo).wrapping_add(rel);
                        let hi = (ahl.wrapping_add(0x8000)) >> 16;
                        mem.write32(hi_at, (hw & 0xFFFF_0000) | hi);
                    }
                    mem.write32(at, (word & 0xFFFF_0000) | (lo.wrapping_add(rel) & 0xFFFF));
                }
                // R_MIPS_GPREL16: gp moves with the module, so the offset stands.
                7 => {}
                _ => return Err(ElfError::Unsupported("relocation type")),
            }
            n += 1;
        }
        if !pending_hi.is_empty() {
            return Err(ElfError::Unsupported("HI16 without a LO16"));
        }
        Ok(n)
    }
}

pub fn read_module_info(mem: &Memory, at: u32) -> ModuleInfo {
    let b = mem.read_bytes(at, 52);
    if b.len() < 52 {
        return ModuleInfo::default();
    }
    let end = b[4..32].iter().position(|&c| c == 0).unwrap_or(28);
    ModuleInfo {
        attr: le16(&b, 0),
        version: le16(&b, 2),
        name: String::from_utf8_lossy(&b[4..4 + end]).into_owned(),
        gp: le32(&b, 32),
        ent_top: le32(&b, 36),
        ent_end: le32(&b, 40),
        stub_top: le32(&b, 44),
        stub_end: le32(&b, 48),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal PRX: one segment holding the module info, a code word with a HI16/LO16 pair
    /// and a R_MIPS_32 word, and a type A relocation section.
    fn tiny_prx() -> Vec<u8> {
        let mut seg = vec![0u8; 0x100];
        // module info at segment offset 0x00
        seg[4..8].copy_from_slice(b"tiny");
        seg[32..36].copy_from_slice(&0x0000_8080u32.to_le_bytes()); // gp (relocated below)
        // lui v0, 0x0000 ; addiu v0, v0, 0x7FF0  -> address 0x7FF0 in the image
        seg[0x40..0x44].copy_from_slice(&0x3C02_0000u32.to_le_bytes());
        seg[0x44..0x48].copy_from_slice(&0x2442_7FF0u32.to_le_bytes());
        // .word 0x80
        seg[0x48..0x4C].copy_from_slice(&0x80u32.to_le_bytes());
        // jal 0x40
        seg[0x4C..0x50].copy_from_slice(&(0x0C00_0000u32 | 0x40 >> 2).to_le_bytes());
        let rel: Vec<u8> = [(0x20u32, 2u32), (0x40, 5), (0x44, 6), (0x48, 2), (0x4C, 4)]
            .iter()
            .flat_map(|(o, t)| [o.to_le_bytes(), t.to_le_bytes()].concat())
            .collect();
        let seg_off = 0x100u32;
        let rel_off = seg_off + seg.len() as u32;
        let sh_off = rel_off + rel.len() as u32;
        let mut f = vec![0u8; 52];
        f[..4].copy_from_slice(b"\x7FELF");
        f[4] = 1;
        f[5] = 1;
        f[16..18].copy_from_slice(&ET_PRX.to_le_bytes());
        f[18..20].copy_from_slice(&8u16.to_le_bytes());
        f[24..28].copy_from_slice(&0x40u32.to_le_bytes());
        f[28..32].copy_from_slice(&52u32.to_le_bytes());
        f[32..36].copy_from_slice(&sh_off.to_le_bytes());
        f[42..44].copy_from_slice(&32u16.to_le_bytes());
        f[44..46].copy_from_slice(&1u16.to_le_bytes());
        f[46..48].copy_from_slice(&40u16.to_le_bytes());
        f[48..50].copy_from_slice(&2u16.to_le_bytes());
        // phdr 0: PT_LOAD, p_paddr = the module info's file offset
        let ph = [PT_LOAD, seg_off, 0, seg_off, seg.len() as u32, 0x8000, 7, 16];
        for w in ph {
            f.extend_from_slice(&w.to_le_bytes());
        }
        f.resize(seg_off as usize, 0);
        f.extend(&seg);
        f.extend(&rel);
        f.extend([0u8; 40]); // null section
        let sh = [0u32, SHT_PRXRELOC, 0, 0, rel_off, rel.len() as u32, 0, 0, 4, 8];
        for w in sh {
            f.extend_from_slice(&w.to_le_bytes());
        }
        f
    }

    #[test]
    fn prx_relocates() {
        let data = tiny_prx();
        let elf = Elf::parse(&data).unwrap();
        assert!(elf.is_prx());
        let mut mem = Memory::new();
        let base = 0x0880_4000;
        let l = elf.load(&mut mem, base).unwrap();
        assert_eq!(l.relocations, 5);
        assert_eq!(l.entry, base + 0x40);
        assert_eq!(l.info.name, "tiny");
        assert_eq!(l.info.gp, base + 0x8080);
        // lui/addiu now build base + 0x7FF0: 0x0880 + carry from 0xBFF0 being negative.
        let target = base + 0x7FF0;
        assert_eq!(mem.read32(base + 0x40) & 0xFFFF, (target + 0x8000) >> 16);
        assert_eq!(mem.read32(base + 0x44) & 0xFFFF, target & 0xFFFF);
        assert_eq!(mem.read32(base + 0x48), base + 0x80);
        assert_eq!(mem.read32(base + 0x4C) & 0x03FF_FFFF, (base + 0x40) >> 2);
        assert_eq!(l.end, base + 0x8000);
    }

    #[test]
    fn encrypted_is_reported() {
        assert_eq!(Elf::parse(b"~PSP\0\0\0\0").err(), Some(ElfError::Encrypted));
    }
}
