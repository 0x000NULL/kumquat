//! The module loader: places an ELF or PRX in user memory, links its imports to HLE syscalls,
//! reads its exports, and starts it with module_start in a new thread (psdevwiki "PRX",
//! "SceLibStubTable", "SceLibEntTable"; the pspsdk's pspmoduleexport.h / pspimport.s).

use super::nid::nid;
use super::{Ctx, Kernel, thread};
use crate::cpu::reg;
use crate::elf::{Elf, ElfError, Loaded, ModuleInfo};
use crate::kernel::sysmem::Place;
use crate::mem::{Memory, USER_BASE};

/// The bottom 16 KB of the user partition stay the kernel's, so PRXs land at 0x08804000 where
/// static ELFs are linked.
pub const RESERVED_LOW: u32 = 0x4000;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Module {
    pub uid: u32,
    pub name: String,
    pub path: String,
    pub info: ModuleInfo,
    pub base: u32,
    pub start: u32,
    pub end: u32,
    /// module_start, or the ELF entry when there is none.
    pub entry: u32,
    /// From module_start_thread_parameter: (priority, stack size, attr).
    pub start_params: Option<(u32, u32, u32)>,
    pub imports: usize,
    pub missing: Vec<String>,
    /// The partition block holding the module (0: none, an HLE'd system module), freed when
    /// the module is unloaded.
    pub block: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    Elf(ElfError),
    NoMemory,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Elf(e) => write!(f, "{e}"),
            LoadError::NoMemory => write!(f, "no memory for the module"),
        }
    }
}

impl From<ElfError> for LoadError {
    fn from(e: ElfError) -> Self {
        LoadError::Elf(e)
    }
}

impl Kernel {
    /// Reserves the kernel's corner of user memory (once, at boot).
    pub fn reserve_low(&mut self) {
        let uid = self.new_uid();
        self.sysmem.user.alloc(uid, "kernel", Place::Addr(USER_BASE), RESERVED_LOW, 0);
    }

    /// Loads and links a module (it does not start it).
    pub fn load_module(&mut self, mem: &mut Memory, data: &[u8], path: &str) -> Result<Module, LoadError> {
        let elf = Elf::parse(data)?;
        let (lo, hi) = elf.extent();
        let block = self.new_uid();
        let base = if elf.is_prx() {
            self.sysmem.user.alloc(block, path, Place::Low, hi - lo, 0).ok_or(LoadError::NoMemory)?
        } else {
            self.sysmem.user.alloc(block, path, Place::Addr(lo), hi - lo, 0).ok_or(LoadError::NoMemory)?;
            0
        };
        let l: Loaded = elf.load(mem, base)?;
        let mut m = Module {
            uid: self.new_uid(),
            name: l.info.name.clone(),
            path: path.to_string(),
            info: l.info.clone(),
            base: l.base,
            start: l.start,
            end: l.end,
            entry: l.entry,
            start_params: None,
            imports: 0,
            missing: Vec::new(),
            block,
        };
        self.link_imports(mem, &mut m);
        self.read_exports(mem, &mut m);
        Ok(m)
    }

    fn link_imports(&mut self, mem: &mut Memory, m: &mut Module) {
        let mut e = m.info.stub_top;
        while e < m.info.stub_end {
            let lib_ptr = mem.read32(e);
            let lib = mem.cstr(lib_ptr, 64);
            let len = (mem.read8(e + 8) as u32).max(5);
            let nfunc = mem.read16(e + 10) as u32;
            let nids = mem.read32(e + 12);
            let stubs = mem.read32(e + 16);
            for i in 0..nfunc {
                let n = mem.read32(nids + 4 * i);
                let code = self.link(&lib, n);
                if self.imports[(code - super::IMPORT_BASE) as usize].func.is_none() {
                    m.missing.push(format!("{lib}::{n:#010x}"));
                }
                mem.write32(stubs + 8 * i, 0x03E0_0008); // jr ra
                mem.write32(stubs + 8 * i + 4, (code << 6) | 0x0C); // syscall code
                m.imports += 1;
            }
            e += len * 4;
        }
    }

    fn read_exports(&mut self, mem: &mut Memory, m: &mut Module) {
        let (start_nid, param_nid) = (nid("module_start"), nid("module_start_thread_parameter"));
        let mut e = m.info.ent_top;
        while e < m.info.ent_end {
            let name_ptr = mem.read32(e);
            let len = (mem.read8(e + 8) as u32).max(4);
            let nvar = mem.read8(e + 9) as u32;
            let nfunc = mem.read16(e + 10) as u32;
            let table = mem.read32(e + 12);
            if name_ptr == 0 {
                // The module's own entries: NIDs then values, functions first.
                let total = nfunc + nvar;
                for i in 0..total {
                    let n = mem.read32(table + 4 * i);
                    let v = mem.read32(table + 4 * (total + i));
                    if n == start_nid && i < nfunc {
                        m.entry = v;
                    } else if n == param_nid && i >= nfunc {
                        // SceModuleStartThreadParameter-ish: count, priority, stack size, attr.
                        m.start_params = Some((mem.read32(v + 4), mem.read32(v + 8), mem.read32(v + 12)));
                    }
                }
            }
            e += len * 4;
        }
    }
}

/// Starts a loaded module: module_start runs in a new thread with `args` (the module's path,
/// NUL-terminated, as the PSP passes it).
pub fn start_module(c: &mut Ctx, m: &Module, args: &[u8]) -> Result<u32, u32> {
    let (prio, stack, attr) =
        m.start_params.map_or((0x20, 0x40000, 0), |(p, s, a)| (if p == 0 { 0x20 } else { p }, if s == 0 { 0x40000 } else { s }, a));
    // The gp register as the module's code expects it.
    let gp = m.info.gp;
    let save_gp = c.cpu.r[reg::GP];
    let uid = thread::create(c, &m.name, m.entry, prio, stack, attr | 0x8000_0000, gp)?;
    c.cpu.r[reg::GP] = save_gp;
    // Copy the argument into the thread's stack via StartThread's copy.
    let tmp = {
        let t = c.k.threads.get(uid).unwrap();
        t.stack // the stack's bottom is free scratch until the thread starts
    };
    c.mem.write_bytes(tmp, args);
    thread::start(c, uid, args.len() as u32, tmp)?;
    Ok(uid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_parameter_nid() {
        assert_eq!(nid("module_start_thread_parameter"), 0x0F7C_276C);
    }
}
