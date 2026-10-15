//! ModuleMgrForUser: loading and starting the game's own modules (pspmodulemgr.h).
//!
//! Games load two kinds of module from their UMD: their own code, which is loaded and linked
//! like the main module, and Sony's system modules shipped on the disc (sc_sascore.prx,
//! libatrac3plus.prx, pspnet*.prx, ...). The system modules are never loaded: their libraries are
//! HLE'd by NID like the kernel's, so loading one returns a module that exists only as a record.
//! Nothing from `flash0:` is ever loaded (there is no firmware).
#![allow(non_snake_case)]

use super::loader::{Module, start_module};
use super::thread::{self, Wait};
use super::{Ctx, Library, errors::*};
use crate::func;

/// File names of Sony's system modules that games ship on the UMD; their functions are HLE'd.
const SYSTEM_MODULES: &[&str] = &[
    "sc_sascore.prx",
    "libatrac3plus.prx",
    "libmp3.prx",
    "libaac.prx",
    "mpeg.prx",
    "mpeg_vsh.prx",
    "mpegbase.prx",
    "videocodec.prx",
    "audiocodec.prx",
    "libpsmfplayer.prx",
    "psmf.prx",
    "libfont.prx",
    "libccc.prx",
    "usbpspcm.prx",
    "libfont_hv.prx",
    "pspnet.prx",
    "pspnet_inet.prx",
    "pspnet_apctl.prx",
    "pspnet_resolver.prx",
    "pspnet_adhoc.prx",
    "pspnet_adhocctl.prx",
    "pspnet_adhoc_matching.prx",
    "pspnet_adhoc_download.prx",
    "pspnet_adhoc_auth.prx",
    "ifhandle.prx",
    "memab.prx",
    "libhttp.prx",
    "libparse_uri.prx",
    "libparse_http.prx",
    "libssl.prx",
    "cert_loader.prx",
    "libwlan.prx",
    "libdnas.prx",
    "libdnas_core.prx",
    "np_core.prx",
    "np_auth.prx",
    "np_service.prx",
    "np_commerce2.prx",
    "np_commerce2_store.prx",
    "np_commerce2_regcam.prx",
    "np_matching2.prx",
    "libmpeg.prx",
    "libvlf.prx",
    "kermit_wlan.prx",
    "usbacc.prx",
    "usbcam.prx",
    "usbgps.prx",
    "usbmic.prx",
    "openpsid.prx",
];

/// True if `path` names one of Sony's modules (HLE'd, never loaded).
/// Sony system modules by the name in their ~PSP header, for modules loaded from a path that
/// names no file ("disc0:/sce_lbn0x.._size0x.."). Only names a title has shown are listed (each
/// in docs/COMPAT.md); their libraries are HLE'd like the file names above.
const SYSTEM_MODULE_NAMES: &[&str] = &[
    "sceAudiocodec_Driver",  // GTA: Liberty City Stories (audiocodec.prx)
    "sceMpeg_library",       // GTA: Liberty City Stories
    "sceMpegbase_Driver",    // GTA: Liberty City Stories
    "sceVideocodec_Driver",  // GTA: Liberty City Stories
    "sceSAScore",            // GTA: Liberty City Stories
    "sceATRAC3plus_Library", // GTA: Liberty City Stories
];

/// The module name in a ~PSP header (0x0A, 28 bytes, psdevwiki "~PSP"), if `data` is one.
pub fn encrypted_name(data: &[u8]) -> Option<String> {
    if !data.starts_with(b"~PSP") {
        return None;
    }
    let raw = data.get(0x0A..0x26)?;
    Some(String::from_utf8_lossy(raw.split(|&x| x == 0).next().unwrap_or(&[])).into_owned())
}

pub fn is_system_module(path: &str) -> bool {
    if path.to_ascii_lowercase().starts_with("flash0:") {
        return true;
    }
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    SYSTEM_MODULES.contains(&name.as_str())
}

pub static MODMGR: Library = Library {
    name: "ModuleMgrForUser",
    funcs: &[
        func!(sceKernelLoadModule, 3),
        func!(sceKernelLoadModuleByID, 3),
        func!(sceKernelStartModule, 5),
        func!(sceKernelStopModule, 5),
        func!(sceKernelUnloadModule, 1),
        func!(sceKernelSelfStopUnloadModule, 3),
        func!(sceKernelStopUnloadSelfModule, 4),
        func!(sceKernelGetModuleIdByAddress, 1),
        func!(sceKernelGetModuleId, 0),
        func!(sceKernelGetModuleIdList, 3),
        func!(sceKernelQueryModuleInfo, 2),
    ],
};

/// A module that exists only as a record (a system module whose libraries are HLE'd).
fn hle_module(c: &mut Ctx, path: &str) -> u32 {
    let uid = c.k.new_uid();
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
    c.k.modules.push(Module {
        uid,
        name,
        path: path.to_string(),
        info: Default::default(),
        base: 0,
        start: 0,
        end: 0,
        entry: 0,
        start_params: None,
        imports: 0,
        missing: Vec::new(),
        block: 0,
    });
    uid
}

/// Loads a module's bytes; returns its uid or an error code.
fn load_bytes(c: &mut Ctx, data: &[u8], path: &str) -> u32 {
    match c.k.load_module(c.mem, data, path) {
        Ok(m) => {
            let uid = m.uid;
            c.k.modules.push(m);
            uid
        }
        Err(super::loader::LoadError::Elf(crate::elf::ElfError::Encrypted)) => {
            let name = encrypted_name(data).unwrap_or_default();
            c.k.write_tty(&format!("[kumquat] {path}: encrypted module (~PSP) {name:?}: not loaded\n"));
            UNSUPPORTED_PRX_TYPE
        }
        Err(super::loader::LoadError::NoMemory) => NO_MEMORY,
        Err(e) => {
            c.k.write_tty(&format!("[kumquat] {path}: {e}\n"));
            ILLEGAL_OBJECT
        }
    }
}

fn sceKernelLoadModule(c: &mut Ctx) {
    let path = c.str_arg(0);
    if is_system_module(&path) {
        let uid = hle_module(c, &path);
        return c.ret(uid);
    }
    let Some(data) = super::io::read_whole(c, &path) else { return c.ret(ERRNO_FILE_NOT_FOUND) };
    let r = load_bytes(c, &data, &path);
    c.ret(r);
}

fn sceKernelLoadModuleByID(c: &mut Ctx) {
    let fd = c.arg(0);
    let Some((path, data)) = super::io::read_fd_rest(c, fd) else { return c.ret(ERRNO_INVALID_FILE_DESCRIPTOR) };
    if is_system_module(&path) {
        let uid = hle_module(c, &path);
        return c.ret(uid);
    }
    if let Some(name) = encrypted_name(&data).filter(|n| SYSTEM_MODULE_NAMES.contains(&n.as_str())) {
        let uid = hle_module(c, &name);
        return c.ret(uid);
    }
    let r = load_bytes(c, &data, &path);
    c.ret(r);
}

/// Starts a loaded module: module_start runs in its own thread and the caller waits for it to
/// return; `*status` gets its result. A record-only module starts at once with status 0.
fn sceKernelStartModule(c: &mut Ctx) {
    let (uid, argsize, argp, status) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    let Some(m) = c.k.modules.iter().find(|m| m.uid == uid).cloned() else { return c.ret(UNKNOWN_MODULE) };
    if m.entry == 0 {
        if status != 0 {
            c.mem.write32(status, 0);
        }
        return c.ret(uid);
    }
    let args = c.mem.read_bytes(argp, argsize as usize);
    match start_module(c, &m, &args) {
        Ok(thread) => {
            c.ret(uid);
            thread::wait_until(c, Wait::ModuleStart { thread, module: uid, status }, None, 0);
        }
        Err(e) => c.ret(e),
    }
}

fn sceKernelStopModule(c: &mut Ctx) {
    let status = c.arg(3);
    if status != 0 {
        c.mem.write32(status, 0);
    }
    c.ret(0);
}

/// Removes the module and frees its memory (Ratchet & Clank unloads its 2.8 MB front end
/// before each level and sizes the level's heap from what is then free).
fn sceKernelUnloadModule(c: &mut Ctx) {
    let uid = c.arg(0);
    let Some(i) = c.k.modules.iter().position(|m| m.uid == uid) else { return c.ret(UNKNOWN_MODULE) };
    let m = c.k.modules.remove(i);
    if m.block != 0 {
        c.k.sysmem.user.free(m.block);
    }
    c.ret(uid);
}

fn sceKernelSelfStopUnloadModule(c: &mut Ctx) {
    thread::exit_current(c, 0, true);
}

fn sceKernelStopUnloadSelfModule(c: &mut Ctx) {
    thread::exit_current(c, 0, true);
}

fn module_at(c: &Ctx, addr: u32) -> Option<u32> {
    c.k.modules.iter().find(|m| m.start <= addr && addr < m.end).map(|m| m.uid)
}

fn sceKernelGetModuleIdByAddress(c: &mut Ctx) {
    let v = module_at(c, c.arg(0)).unwrap_or(UNKNOWN_MODULE);
    c.ret(v);
}

fn sceKernelGetModuleId(c: &mut Ctx) {
    let v = module_at(c, c.cpu.r[crate::cpu::reg::RA]).unwrap_or(UNKNOWN_MODULE);
    c.ret(v);
}

fn sceKernelGetModuleIdList(c: &mut Ctx) {
    let (buf, size, count) = (c.arg(0), c.arg(1), c.arg(2));
    let ids: Vec<u32> = c.k.modules.iter().map(|m| m.uid).collect();
    for (i, id) in ids.iter().take((size / 4) as usize).enumerate() {
        c.mem.write32(buf + 4 * i as u32, *id);
    }
    if count != 0 {
        c.mem.write32(count, ids.len() as u32);
    }
    c.ret(0);
}

/// SceKernelModuleInfo (pspmodulemgr.h), the fields games read: name, text address and size.
fn sceKernelQueryModuleInfo(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    let Some(m) = c.k.modules.iter().find(|m| m.uid == uid).cloned() else { return c.ret(UNKNOWN_MODULE) };
    let size = c.mem.read32(p).min(96);
    let mut b = [0u8; 96];
    b[0..4].copy_from_slice(&size.to_le_bytes());
    // nsegment, segmentaddr[4], segmentsize[4], entry_addr, gp_value, text_addr, text_size,
    // data_size, bss_size, attribute, version[2], name[28].
    b[4] = 1;
    b[8..12].copy_from_slice(&m.start.to_le_bytes());
    b[24..28].copy_from_slice(&(m.end - m.start).to_le_bytes());
    b[40..44].copy_from_slice(&m.entry.to_le_bytes());
    b[44..48].copy_from_slice(&m.info.gp.to_le_bytes());
    b[48..52].copy_from_slice(&m.start.to_le_bytes());
    b[52..56].copy_from_slice(&(m.end - m.start).to_le_bytes());
    b[64..66].copy_from_slice(&m.info.attr.to_le_bytes());
    let n = m.info.name.as_bytes();
    b[68..68 + n.len().min(27)].copy_from_slice(&n[..n.len().min(27)]);
    c.mem.write_bytes(p, &b[..size as usize]);
    c.ret(0);
}
