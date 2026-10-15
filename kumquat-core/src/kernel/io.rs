//! IoFileMgrForUser: files and directories. Devices:
//! - `disc0:`, `umd0:`, `umd1:`, `umd:`: the UMD, read-only, over its ISO 9660 file system;
//! - `ms0:`, `fatms0:`: the memory stick, a directory on the host (the fruit's data dir);
//! - stdin, stdout and stderr (fds 0-2): stdout and stderr go to the TTY.
//!
//! `flash0:` (firmware) does not exist: there is no firmware, ever. Relative paths resolve
//! against the current directory (sceIoChdir; at boot, the main module's directory).
#![allow(non_snake_case)]

use super::errors::*;
use super::{Ctx, Library};
use crate::func;
use crate::image::iso9660::{Entry, Iso};
use crate::mem::Memory;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

pub const STDIN: u32 = 0;
pub const STDOUT: u32 = 1;
pub const STDERR: u32 = 2;
const MAX_FDS: usize = 64;

// sceIoOpen flags (pspiofilemgr_fcntl.h).
const O_RDONLY: u32 = 0x0001;
const O_WRONLY: u32 = 0x0002;
const O_APPEND: u32 = 0x0100;
const O_CREAT: u32 = 0x0200;
const O_TRUNC: u32 = 0x0400;
const O_EXCL: u32 = 0x0800;

pub enum Open {
    Umd {
        entry: Entry,
        pos: u64,
        path: String,
    },
    /// A memory stick file: its path on the stick ("/PSP/SAVEDATA/..."), never the host's, and
    /// whether it was opened for writing.
    Ms {
        file: fs::File,
        path: String,
        write: bool,
    },
    /// A memory stick file from a save state, until [`Io::reopen`] opens it under the stick the
    /// running machine has.
    #[cfg(feature = "savestate")]
    MsSaved {
        path: String,
        pos: u64,
        write: bool,
    },
    UmdDir {
        entries: Vec<Entry>,
        next: usize,
    },
    /// A memory stick directory's entries when it was opened: name, is a directory, size.
    MsDir {
        entries: Vec<(String, bool, u64)>,
        next: usize,
    },
}

/// An open file in a save state: a memory stick file is its path on the stick (relative to
/// ms0:/, never a host path), position and mode, reopened (never created) when the state loads.
#[cfg(feature = "savestate")]
#[derive(serde::Serialize, serde::Deserialize)]
enum OpenState {
    Umd { entry: Entry, pos: u64, path: String },
    Ms { path: String, pos: u64, write: bool },
    UmdDir { entries: Vec<Entry>, next: usize },
    MsDir { entries: Vec<(String, bool, u64)>, next: usize },
}

#[cfg(feature = "savestate")]
impl serde::Serialize for Open {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let st = match self {
            Open::Umd { entry, pos, path } => OpenState::Umd { entry: entry.clone(), pos: *pos, path: path.clone() },
            Open::Ms { file, path, write } => {
                let pos = (&*file).stream_position().map_err(serde::ser::Error::custom)?;
                OpenState::Ms { path: path.clone(), pos, write: *write }
            }
            Open::MsSaved { path, pos, write } => OpenState::Ms { path: path.clone(), pos: *pos, write: *write },
            Open::UmdDir { entries, next } => OpenState::UmdDir { entries: entries.clone(), next: *next },
            Open::MsDir { entries, next } => OpenState::MsDir { entries: entries.clone(), next: *next },
        };
        st.serialize(s)
    }
}

#[cfg(feature = "savestate")]
impl<'de> serde::Deserialize<'de> for Open {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Open, D::Error> {
        Ok(match OpenState::deserialize(d)? {
            OpenState::Umd { entry, pos, path } => Open::Umd { entry, pos, path },
            OpenState::Ms { path, pos, write } => Open::MsSaved { path, pos, write },
            OpenState::UmdDir { entries, next } => Open::UmdDir { entries, next },
            OpenState::MsDir { entries, next } => Open::MsDir { entries, next },
        })
    }
}

#[derive(Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Io {
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub umd: Option<Iso>,
    /// The memory stick's root on the host (None: no memory stick inserted). A host setting:
    /// never in a state.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub ms_root: Option<PathBuf>,
    /// Successful writes to the stick (files written, created, truncated, renamed or removed,
    /// directories made or removed, savedata requests that changed it). Host side: never in a
    /// state, carried across a state load.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub ms_writes: u64,
    pub cwd: String,
    pub fds: BTreeMap<u32, Open>,
    /// Finished asynchronous operations' results, by fd, until WaitAsync/PollAsync takes them.
    pub async_results: BTreeMap<u32, u64>,
    /// sceIoSetAsyncCallback: (callback uid, argument) by fd.
    pub async_callbacks: BTreeMap<u32, (u32, u32)>,
    /// fds closed by sceIoCloseAsync: still open (a callback can be set on them) until the
    /// close's result is taken.
    pub closing: std::collections::BTreeSet<u32>,
}

/// A path split into its device and the path on it ("/PSP_GAME/SYSDIR").
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
enum Dev {
    Umd(String),
    Ms(String),
}

impl Io {
    fn resolve(&self, path: &str) -> Option<Dev> {
        let full = if path.contains(':') {
            path.to_string()
        } else if path.starts_with('/') {
            let dev = self.cwd.split_once(':').map_or("", |d| d.0);
            format!("{dev}:{path}")
        } else {
            format!("{}/{}", self.cwd.trim_end_matches('/'), path)
        };
        let (dev, rest) = full.split_once(':')?;
        let rest = normalize(rest);
        let dev = dev.to_ascii_lowercase();
        let dev = dev.trim_end_matches(|c: char| c.is_ascii_digit());
        match dev {
            "disc" | "umd" => Some(Dev::Umd(rest)),
            "ms" | "fatms" => Some(Dev::Ms(rest)),
            _ => None,
        }
    }

    /// The host path of a memory stick path ("/PSP/SAVEDATA/X"), or None (no stick, or a path
    /// that would leave it). See [`Io::ms_host`].
    pub(crate) fn ms_path(&self, rest: &str) -> Option<PathBuf> {
        self.ms_host(rest).ok()
    }

    /// Resolves a memory stick path to its host path, as the PSP's FAT would: `..` collapses
    /// against the stick's root; each component matches an existing entry ignoring ASCII case
    /// (of entries that differ only in case, the first in byte order wins), and a component that
    /// matches none is taken as spelled, as is everything after it. The real location of the
    /// part that exists (symlinks, junctions) must lie inside the stick's real location.
    /// Errors: ERRNO_DEVICE_NOT_FOUND with no stick, ERRNO_PERMISSION for a path that leaves it,
    /// ERRNO_INVALID_ARGUMENT for a name no FAT allows that a host would read specially,
    /// ERRNO_NAME_TOO_LONG for a component over 255 bytes.
    pub(crate) fn ms_host(&self, rest: &str) -> Result<PathBuf, u32> {
        let root = self.ms_root.as_ref().ok_or(ERRNO_DEVICE_NOT_FOUND)?;
        let root = fs::canonicalize(root).map_err(|_| ERRNO_DEVICE_NOT_FOUND)?;
        let mut p = root.clone();
        let mut exists = true;
        for part in normalize(rest).split('/').filter(|s| !s.is_empty()) {
            if part.contains([':', '\0']) {
                return Err(ERRNO_INVALID_ARGUMENT);
            }
            // FAT's limit, the same on every host.
            if part.len() > 255 {
                return Err(ERRNO_NAME_TOO_LONG);
            }
            if exists {
                match find_ci(&p, part) {
                    Some(name) => {
                        p.push(name);
                        continue;
                    }
                    None => {
                        // Every component so far exists: check where it really is.
                        p = contained(&root, &p)?;
                        exists = false;
                    }
                }
            }
            p.push(part);
        }
        if exists { contained(&root, &p) } else { Ok(p) }
    }

    /// After a state is read: opens its memory stick files under `root`, the stick the running
    /// machine has (never created; one that has gone, or no stick, is an error).
    #[cfg(feature = "savestate")]
    pub fn reopen(&mut self, root: Option<&std::path::Path>) -> Result<(), String> {
        let io = Io { ms_root: root.map(|r| r.to_path_buf()), ..Default::default() };
        for o in self.fds.values_mut() {
            if let Open::MsSaved { path, pos, write } = o {
                let hp = io.ms_host(path).map_err(|e| format!("ms0:{path}: {e:#x}"))?;
                let mut file = fs::OpenOptions::new().read(true).write(*write).open(&hp).map_err(|e| format!("ms0:{path}: {e}"))?;
                file.seek(SeekFrom::Start(*pos)).map_err(|e| e.to_string())?;
                *o = Open::Ms { file, path: std::mem::take(path), write: *write };
            }
        }
        Ok(())
    }

    fn alloc_fd(&self) -> Option<u32> {
        (3..MAX_FDS as u32).find(|fd| !self.fds.contains_key(fd))
    }
}

const SECTOR_BYTES: u32 = 2048;

/// The name marking the bare UMD device's entry ("umd0:", "umd1:"): a block device that reads
/// and seeks in 2048-byte sectors (Crisis Core reads it so: seeks to sector numbers, reads of
/// 1 to 0x26 sectors). A name no ISO 9660 file can have, so states keep their format.
const BLOCK_DEVICE: &str = "\0umd-block";

fn is_block(o: &Open) -> bool {
    matches!(o, Open::Umd { entry, .. } if entry.name == BLOCK_DEVICE)
}

/// A raw span of the UMD named by "/sce_lbn0x<lbn>_size0x<bytes>" (hex; uofw isofs as
/// documentation of the format only).
fn lbn_path(p: &str) -> Option<Entry> {
    let rest = p.strip_prefix("/sce_lbn")?;
    let (lbn, size) = rest.split_once("_size")?;
    let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16).ok();
    Some(Entry { name: String::new(), lba: hex(lbn)?, size: hex(size)?, dir: false })
}

/// The entry of host directory `dir` whose name equals `name` ignoring ASCII case; of several,
/// the first in byte order. None if there is none (or `dir` cannot be listed).
fn find_ci(dir: &std::path::Path, name: &str) -> Option<std::ffi::OsString> {
    fs::read_dir(dir).ok()?.flatten().map(|e| e.file_name()).filter(|n| n.to_str().is_some_and(|s| s.eq_ignore_ascii_case(name))).min()
}

/// The real location of existing host path `p`, if it lies inside `root` (itself canonical).
fn contained(root: &std::path::Path, p: &std::path::Path) -> Result<PathBuf, u32> {
    let real = fs::canonicalize(p).map_err(|_| ERRNO_PERMISSION)?;
    if real.starts_with(root) { Ok(real) } else { Err(ERRNO_PERMISSION) }
}

/// A host I/O error as the PSP's, through a fixed list (the host's own number never reaches the
/// game: errno values differ between Linux, Darwin and the PSP's newlib, and Windows has Win32
/// codes): ENOENT, EEXIST, ENOTDIR, EISDIR, ENOSPC, EACCES, ENOTEMPTY, ENAMETOOLONG, else EIO.
pub(crate) fn host_error(e: &std::io::Error) -> u32 {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::NotFound => return ERRNO_FILE_NOT_FOUND,
        K::AlreadyExists => return ERRNO_FILE_ALREADY_EXISTS,
        K::PermissionDenied | K::ReadOnlyFilesystem => return ERRNO_PERMISSION,
        K::StorageFull | K::QuotaExceeded | K::FileTooLarge => return ERRNO_NO_SPACE,
        K::NotADirectory => return ERRNO_NOT_DIRECTORY,
        K::IsADirectory => return ERRNO_IS_DIRECTORY,
        K::DirectoryNotEmpty => return ERRNO_DIRECTORY_IS_NOT_EMPTY,
        K::InvalidFilename => return ERRNO_NAME_TOO_LONG,
        _ => {}
    }
    match e.raw_os_error() {
        // ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL / ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION.
        #[cfg(windows)]
        Some(112 | 39) => ERRNO_NO_SPACE,
        #[cfg(windows)]
        Some(5 | 32) => ERRNO_PERMISSION,
        #[cfg(unix)]
        Some(28) => ERRNO_NO_SPACE,
        #[cfg(unix)]
        Some(13 | 1) => ERRNO_PERMISSION,
        _ => ERRNO_IO,
    }
}

/// The stick's free space as games are told it: the host's, at most [`MS_FREE_CAP`] (1 GiB, so
/// no game's 32-bit count of KB or clusters overflows); 1 GiB if the host cannot say.
pub(crate) fn ms_free_bytes(root: &std::path::Path) -> u64 {
    host_free(root).unwrap_or(MS_FREE_CAP).min(MS_FREE_CAP)
}

/// The most free space a stick reports, and its size: 1 GiB.
pub const MS_FREE_CAP: u64 = 1 << 30;

#[cfg(windows)]
fn host_free(root: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut avail = 0u64;
    // SAFETY: a NUL-terminated path and valid out-pointers (NULL ones are allowed).
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(avail)
}

#[cfg(unix)]
fn host_free(root: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(root.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs is plain data; a NUL-terminated path and a valid out-pointer.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(not(any(windows, unix)))]
fn host_free(_: &std::path::Path) -> Option<u64> {
    None
}

/// Collapses "." and ".." and repeated separators; always starts with "/".
fn normalize(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in p.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    format!("/{}", out.join("/"))
}

pub static IOFILEMGR: Library = Library {
    name: "IoFileMgrForUser",
    funcs: &[
        func!(sceIoOpen, 3),
        func!(sceIoClose, 1),
        func!(sceIoRead, 3),
        func!(sceIoWrite, 3),
        func!(sceIoLseek, 6),
        func!(sceIoLseek32, 3),
        func!(sceIoDopen, 1),
        func!(sceIoDread, 2),
        func!(sceIoDclose, 1),
        func!(sceIoGetstat, 2),
        func!(sceIoChdir, 1),
        func!(sceIoAssign, 6),
        func!(sceIoMkdir, 2),
        func!(sceIoRmdir, 1),
        func!(sceIoRemove, 1),
        func!(sceIoRename, 2),
        func!(sceIoDevctl, 6),
        func!(sceIoOpenAsync, 3),
        func!(sceIoCloseAsync, 1),
        func!(sceIoReadAsync, 3),
        func!(sceIoWriteAsync, 3),
        func!(sceIoLseekAsync, 6),
        func!(sceIoLseek32Async, 3),
        func!(sceIoWaitAsync, 2),
        func!(sceIoWaitAsyncCB, 2),
        func!(sceIoPollAsync, 2),
        func!(sceIoGetAsyncStat, 3),
        func!(sceIoChangeAsyncPriority, 2),
        func!(sceIoSetAsyncCallback, 3),
        func!(sceIoIoctlAsync, 6),
        func!(sceIoIoctl, 6),
    ],
};

/// StdioForUser: the standard streams' descriptors.
pub static STDIO: Library =
    Library { name: "StdioForUser", funcs: &[func!(sceKernelStdin, 0), func!(sceKernelStdout, 0), func!(sceKernelStderr, 0)] };

fn sceKernelStdin(c: &mut Ctx) {
    c.ret(STDIN);
}

fn sceKernelStdout(c: &mut Ctx) {
    c.ret(STDOUT);
}

fn sceKernelStderr(c: &mut Ctx) {
    c.ret(STDERR);
}

impl super::Kernel {
    /// Appends to the TTY (and echoes it, when asked).
    pub fn write_tty(&mut self, s: &str) {
        self.tty.push_str(s);
        if self.echo_tty {
            print!("{s}");
            let _ = std::io::stdout().flush();
        }
    }
}

fn sceIoOpen(c: &mut Ctx) {
    let path = c.str_arg(0);
    let flags = c.arg(1);
    if let Some(t) = c.k.trace.as_mut() {
        t.push(format!("  open {path} flags {flags:#x}"));
    }
    let io = &mut c.k.io;
    let Some(fd) = io.alloc_fd() else { return c.ret(ERRNO_TOO_MANY_OPEN_SYSTEM_FILES) };
    let r = match io.resolve(&path) {
        None => Err(ERRNO_DEVICE_NOT_FOUND),
        Some(Dev::Umd(p)) => {
            if flags & (O_WRONLY | O_CREAT | O_TRUNC | O_APPEND) != 0 {
                Err(ERRNO_READ_ONLY)
            } else {
                let raw = path.split_once(':').is_some_and(|(_, rest)| rest.trim_matches('/').is_empty())
                    && path.to_ascii_lowercase().starts_with("umd");
                let found = match io.umd.as_mut() {
                    // The bare UMD device ("umd0:", "umd1:"): the whole disc as one file.
                    Some(u) if raw => {
                        Some(Entry { name: BLOCK_DEVICE.into(), lba: 0, size: u.sectors().saturating_mul(SECTOR_BYTES), dir: false })
                    }
                    // "/sce_lbn0x<lbn>_size0x<bytes>": a span of the disc by sector (uofw isofs,
                    // behaviour only: both numbers hex, the size in bytes).
                    Some(u) => lbn_path(&p).or_else(|| u.find(&p)),
                    None => None,
                };
                match found {
                    Some(e) if !e.dir => Ok(Open::Umd { entry: e, pos: 0, path: path.clone() }),
                    Some(_) => Err(ERRNO_IS_DIRECTORY),
                    None => Err(ERRNO_FILE_NOT_FOUND),
                }
            }
        }
        Some(Dev::Ms(p)) => match io.ms_host(&p) {
            Err(e) => Err(e),
            Ok(hp) => {
                let mut o = fs::OpenOptions::new();
                o.read(flags & O_RDONLY != 0 || flags & O_WRONLY == 0)
                    .write(flags & O_WRONLY != 0)
                    .append(flags & O_APPEND != 0)
                    .truncate(flags & O_TRUNC != 0 && flags & O_WRONLY != 0);
                if flags & O_CREAT != 0 {
                    if flags & O_EXCL != 0 {
                        o.create_new(true);
                    } else {
                        o.create(true);
                    }
                }
                if hp.is_dir() {
                    Err(ERRNO_IS_DIRECTORY)
                } else {
                    // Creating or truncating changes the stick.
                    let changes = flags & O_WRONLY != 0 && (flags & O_TRUNC != 0 || flags & O_CREAT != 0 && !hp.exists());
                    match o.open(&hp) {
                        Ok(file) => {
                            io.ms_writes += changes as u64;
                            Ok(Open::Ms { file, path: normalize(&p), write: flags & O_WRONLY != 0 })
                        }
                        Err(e) => Err(host_error(&e)),
                    }
                }
            }
        },
    };
    match r {
        Ok(o) => {
            c.k.io.fds.insert(fd, o);
            c.ret(fd);
        }
        Err(e) => c.ret(e),
    }
}

fn sceIoClose(c: &mut Ctx) {
    let fd = c.arg(0);
    close_fd(c, fd);
}

/// Closes `fd` and drops its async state, so a reused fd number starts clean.
fn close_fd(c: &mut Ctx, fd: u32) {
    let io = &mut c.k.io;
    io.async_results.remove(&fd);
    io.async_callbacks.remove(&fd);
    io.closing.remove(&fd);
    match io.fds.remove(&fd) {
        Some(_) => c.ret(0),
        None if fd <= STDERR => c.ret(0),
        None => c.ret(ERRNO_INVALID_FILE_DESCRIPTOR),
    }
}

/// How long a synchronous UMD read blocks its thread, in microseconds: a fixed cost, not the
/// drive's transfer rate (psdevwiki's 11 Mbps spec would put a 64 KB read at ~48 ms and moves
/// every title's load timing). 1 ms already moves Ratchet & Clank's movie checkpoints.
const UMD_READ_US: u64 = 100;

/// A synchronous read from the UMD blocks its thread while the drive works, so other threads
/// run meanwhile (GTA: Liberty City Stories' stream thread completes a request before the main
/// thread has stored its handle when the read is instant). The async forms complete at once.
fn sceIoRead(c: &mut Ctx) {
    let umd = matches!(c.k.io.fds.get(&c.arg(0)), Some(Open::Umd { .. }));
    read(c);
    if umd && c.k.threads.current.is_some() {
        let deadline = c.k.now + UMD_READ_US * 1_000_000;
        super::thread::wait_until(c, super::thread::Wait::Io, Some(deadline), 0);
    }
}

fn read(c: &mut Ctx) {
    let (fd, buf, size) = (c.arg(0), c.arg(1), c.arg(2) as usize);
    let Some(o) = c.k.io.fds.get_mut(&fd) else {
        return c.ret(if fd == STDIN { 0 } else { ERRNO_INVALID_FILE_DESCRIPTOR });
    };
    // The UMD block device counts in sectors: the size asked for and the result.
    let block = is_block(o);
    let size = if block { size.saturating_mul(SECTOR_BYTES as usize) } else { size };
    let Some(dst) = c.mem.slice_mut_n(buf, size) else { return c.ret(ERRNO_INVALID_ARGUMENT) };
    let size = size.min(dst.len());
    let n = match o {
        Open::Umd { entry, pos, .. } => {
            let n = c.k.io.umd.as_mut().map_or(0, |u| u.read(entry, *pos, &mut dst[..size]));
            *pos += n as u64;
            if block { n / SECTOR_BYTES as usize } else { n }
        }
        Open::Ms { file, .. } => {
            let mut done = 0;
            while done < size {
                match file.read(&mut dst[done..size]) {
                    Ok(0) => break,
                    Ok(k) => done += k,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) if done == 0 => return c.ret(host_error(&e)),
                    Err(_) => break,
                }
            }
            done
        }
        _ => return c.ret(ERRNO_INVALID_FILE_DESCRIPTOR),
    };
    c.ret(n as u32);
}

fn sceIoWrite(c: &mut Ctx) {
    let (fd, buf, size) = (c.arg(0), c.arg(1), c.arg(2) as usize);
    let data = c.mem.read_bytes(buf, size);
    if fd == STDOUT || fd == STDERR {
        let s = String::from_utf8_lossy(&data).into_owned();
        c.k.write_tty(&s);
        return c.ret(data.len() as u32);
    }
    match c.k.io.fds.get_mut(&fd) {
        // Unbuffered: the bytes reach the OS before the call returns.
        Some(Open::Ms { file, .. }) => match file.write_all(&data) {
            Ok(()) => {
                c.k.io.ms_writes += 1;
                c.ret(data.len() as u32)
            }
            Err(e) => c.ret(host_error(&e)),
        },
        Some(Open::Umd { .. }) => c.ret(ERRNO_READ_ONLY),
        _ => c.ret(ERRNO_INVALID_FILE_DESCRIPTOR),
    }
}

fn seek(c: &mut Ctx, fd: u32, off: i64, whence: u32) -> Result<u64, u32> {
    let o = c.k.io.fds.get_mut(&fd).ok_or(ERRNO_INVALID_FILE_DESCRIPTOR)?;
    if is_block(o) {
        // The block device seeks in sectors.
        let Open::Umd { entry, pos, .. } = o else { unreachable!() };
        let sectors = (entry.size / SECTOR_BYTES) as i64;
        let base = match whence {
            0 => 0,
            1 => (*pos / SECTOR_BYTES as u64) as i64,
            2 => sectors,
            _ => return Err(ERRNO_INVALID_ARGUMENT),
        };
        let n = base.checked_add(off).filter(|v| *v >= 0).ok_or(ERRNO_INVALID_ARGUMENT)?;
        *pos = n as u64 * SECTOR_BYTES as u64;
        return Ok(n as u64);
    }
    match o {
        Open::Umd { entry, pos, .. } => {
            let base = match whence {
                0 => 0,
                1 => *pos as i64,
                2 => entry.size as i64,
                _ => return Err(ERRNO_INVALID_ARGUMENT),
            };
            let n = base.checked_add(off).filter(|v| *v >= 0).ok_or(ERRNO_INVALID_ARGUMENT)?;
            *pos = n as u64;
            Ok(*pos)
        }
        Open::Ms { file, .. } => {
            let s = match whence {
                0 if off >= 0 => SeekFrom::Start(off as u64),
                1 => SeekFrom::Current(off),
                2 => SeekFrom::End(off),
                _ => return Err(ERRNO_INVALID_ARGUMENT),
            };
            file.seek(s).map_err(|e| if e.kind() == std::io::ErrorKind::InvalidInput { ERRNO_INVALID_ARGUMENT } else { host_error(&e) })
        }
        _ => Err(ERRNO_INVALID_FILE_DESCRIPTOR),
    }
}

/// sceIoLseek(fd, SceOff offset, whence): the 64-bit offset is in a2:a3, whence in t0.
fn sceIoLseek(c: &mut Ctx) {
    let (fd, off, whence) = (c.arg(0), c.arg64(2) as i64, c.arg(4));
    match seek(c, fd, off, whence) {
        Ok(v) => c.ret64(v),
        Err(e) => c.ret64(e as i32 as i64 as u64),
    }
}

fn sceIoLseek32(c: &mut Ctx) {
    let (fd, off, whence) = (c.arg(0), c.arg(1) as i32 as i64, c.arg(2));
    match seek(c, fd, off, whence) {
        Ok(v) => c.ret(v as u32),
        Err(e) => c.ret(e),
    }
}

fn sceIoDopen(c: &mut Ctx) {
    let path = c.str_arg(0);
    let io = &mut c.k.io;
    let Some(fd) = io.alloc_fd() else { return c.ret(ERRNO_TOO_MANY_OPEN_SYSTEM_FILES) };
    let r = match io.resolve(&path) {
        None => Err(ERRNO_DEVICE_NOT_FOUND),
        Some(Dev::Umd(p)) => match io.umd.as_mut() {
            Some(u) => match u.find(&p) {
                Some(e) if e.dir => Ok(Open::UmdDir { entries: u.list(&e), next: 0 }),
                Some(_) => Err(ERRNO_NOT_DIRECTORY),
                None => Err(ERRNO_FILE_NOT_FOUND),
            },
            None => Err(ERRNO_DEVICE_NOT_FOUND),
        },
        Some(Dev::Ms(p)) => match io.ms_host(&p).map(fs::read_dir) {
            Ok(Ok(rd)) => {
                let mut entries: Vec<(String, bool, u64)> = rd
                    .filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let m = e.metadata().ok()?;
                        Some((e.file_name().into_string().ok()?, m.is_dir(), m.len()))
                    })
                    .collect();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                Ok(Open::MsDir { entries, next: 0 })
            }
            Ok(Err(e)) => Err(host_error(&e)),
            Err(e) => Err(e),
        },
    };
    match r {
        Ok(o) => {
            c.k.io.fds.insert(fd, o);
            c.ret(fd);
        }
        Err(e) => c.ret(e),
    }
}

/// SceIoStat (pspiofilemgr_stat.h): mode, attr, size (s64), ctime, atime, mtime
/// (ScePspDateTime, 16 bytes each), private[6]. 88 bytes.
fn write_stat(mem: &mut Memory, p: u32, dir: bool, size: u64, lba: u32) {
    let mut b = [0u8; 88];
    // FIO_S_IFDIR 0x1000 / FIO_S_IFREG 0x2000, plus rwx for everyone (0777).
    let mode: u32 = if dir { 0x1000 } else { 0x2000 } | 0o777;
    // FIO_SO_IFDIR 0x10 / FIO_SO_IFREG 0x20, plus rwx (7).
    let attr: u32 = if dir { 0x10 } else { 0x20 } | 7;
    b[0..4].copy_from_slice(&mode.to_le_bytes());
    b[4..8].copy_from_slice(&attr.to_le_bytes());
    b[8..16].copy_from_slice(&size.to_le_bytes());
    // st_private[0]: a UMD file's first sector.
    b[64..68].copy_from_slice(&lba.to_le_bytes());
    mem.write_bytes(p, &b);
}

fn sceIoDread(c: &mut Ctx) {
    let (fd, p) = (c.arg(0), c.arg(1));
    let next = match c.k.io.fds.get_mut(&fd) {
        Some(Open::UmdDir { entries, next }) => entries.get(*next).map(|e| {
            *next += 1;
            (e.name.clone(), e.dir, e.size as u64, e.lba)
        }),
        Some(Open::MsDir { entries, next }) => entries.get(*next).map(|(n, dir, size)| {
            *next += 1;
            (n.clone(), *dir, *size, 0)
        }),
        _ => return c.ret(ERRNO_INVALID_FILE_DESCRIPTOR),
    };
    match next {
        Some((name, dir, size, lba)) => {
            // SceIoDirent: the stat, then d_name[256].
            write_stat(c.mem, p, dir, size, lba);
            c.mem.write_cstr(p + 88, &name, 256);
            c.ret(1);
        }
        None => c.ret(0),
    }
}

fn sceIoDclose(c: &mut Ctx) {
    let fd = c.arg(0);
    match c.k.io.fds.remove(&fd) {
        Some(Open::UmdDir { .. } | Open::MsDir { .. }) => c.ret(0),
        Some(o) => {
            c.k.io.fds.insert(fd, o);
            c.ret(ERRNO_INVALID_FILE_DESCRIPTOR)
        }
        None => c.ret(ERRNO_INVALID_FILE_DESCRIPTOR),
    }
}

fn sceIoGetstat(c: &mut Ctx) {
    let (path, p) = (c.str_arg(0), c.arg(1));
    let io = &mut c.k.io;
    let r = match io.resolve(&path) {
        None => None,
        Some(Dev::Umd(rest)) => io.umd.as_mut().and_then(|u| u.find(&rest)).map(|e| (e.dir, e.size as u64, e.lba)),
        Some(Dev::Ms(rest)) => io.ms_path(&rest).and_then(|hp| fs::metadata(hp).ok()).map(|m| (m.is_dir(), m.len(), 0)),
    };
    match r {
        Some((dir, size, lba)) => {
            write_stat(c.mem, p, dir, size, lba);
            c.ret(0);
        }
        None => c.ret(ERRNO_FILE_NOT_FOUND),
    }
}

/// Mounting a device: every device Kumquat has is mounted already.
fn sceIoAssign(c: &mut Ctx) {
    c.ret(0);
}

fn sceIoChdir(c: &mut Ctx) {
    let path = c.str_arg(0);
    match c.k.io.resolve(&path) {
        Some(Dev::Umd(rest)) => {
            let dev = if path.contains(':') {
                path.split_once(':').unwrap().0.to_string()
            } else {
                c.k.io.cwd.split_once(':').map_or("disc0".into(), |d| d.0.into())
            };
            c.k.io.cwd = format!("{dev}:{rest}");
            c.ret(0);
        }
        Some(Dev::Ms(rest)) => {
            let dev = if path.contains(':') {
                path.split_once(':').unwrap().0.to_string()
            } else {
                c.k.io.cwd.split_once(':').map_or("ms0".into(), |d| d.0.into())
            };
            c.k.io.cwd = format!("{dev}:{rest}");
            c.ret(0);
        }
        None => c.ret(ERRNO_DEVICE_NOT_FOUND),
    }
}

/// Runs `f`, a change, on the host path of a memory stick path, and counts it when it succeeds;
/// UMD paths are read-only.
fn ms_op(c: &mut Ctx, path: &str, f: impl FnOnce(PathBuf) -> std::io::Result<()>) {
    match c.k.io.resolve(path) {
        Some(Dev::Ms(rest)) => match c.k.io.ms_host(&rest) {
            Ok(hp) => match f(hp) {
                Ok(()) => {
                    c.k.io.ms_writes += 1;
                    c.ret(0)
                }
                Err(e) => c.ret(host_error(&e)),
            },
            Err(e) => c.ret(e),
        },
        Some(Dev::Umd(_)) => c.ret(ERRNO_READ_ONLY),
        None => c.ret(ERRNO_DEVICE_NOT_FOUND),
    }
}

fn sceIoMkdir(c: &mut Ctx) {
    let path = c.str_arg(0);
    ms_op(c, &path, fs::create_dir);
}

fn sceIoRmdir(c: &mut Ctx) {
    let path = c.str_arg(0);
    ms_op(c, &path, fs::remove_dir);
}

fn sceIoRemove(c: &mut Ctx) {
    let path = c.str_arg(0);
    ms_op(c, &path, fs::remove_file);
}

fn sceIoRename(c: &mut Ctx) {
    let (from, to) = (c.str_arg(0), c.str_arg(1));
    let target = match c.k.io.resolve(&to) {
        Some(Dev::Ms(rest)) => c.k.io.ms_host(&rest),
        _ => Err(ERRNO_INVALID_ARGUMENT),
    };
    match target {
        Ok(target) => ms_op(c, &from, move |p| fs::rename(p, target)),
        Err(e) => c.ret(e),
    }
}

/// Device controls. The memory-stick ones report the stick as present exactly when a host
/// directory backs ms0:, as 1 GiB with min(host free, 1 GiB) free; the rest return 0 until a
/// title needs them.
/// Command numbers as homebrew documents them for the pspsdk's sceIoDevctl.
fn sceIoDevctl(c: &mut Ctx) {
    let dev = c.str_arg(0).to_ascii_lowercase();
    let (cmd, indata, outdata) = (c.arg(1), c.arg(2), c.arg(4));
    let inserted = c.k.io.ms_root.is_some();
    let ms = dev.starts_with("mscmhc0") || dev.starts_with("ms0") || dev.starts_with("fatms0");
    if !ms {
        return c.ret(0);
    }
    match cmd {
        // Is a stick inserted (mscmhc0: / fatms0:)?
        0x0202_5806 | 0x0242_5823 => {
            if outdata != 0 {
                c.mem.write32(outdata, inserted as u32);
            }
        }
        // The stick's state (mscmhc0:): 4 when it is in and usable, 0 with none.
        0x0202_5801 => {
            if outdata != 0 {
                c.mem.write32(outdata, if inserted { 4 } else { 0 });
            }
        }
        // Register an insert/eject callback: told at once that a stick is in (arg 1).
        0x0241_5821 | 0x0241_5823 => {
            let cb = if indata != 0 { c.mem.read32(indata) } else { 0 };
            c.ret(0);
            if inserted {
                super::thread::notify(c, cb, 1);
            }
            return;
        }
        // Free space: *indata points at {max clusters, free clusters, max sectors, sector size,
        // sectors per cluster}.
        0x0242_5818 => {
            if !inserted {
                return c.ret(ERRNO_DEVICE_NOT_FOUND);
            }
            let free = c.k.io.ms_root.as_deref().map_or(MS_FREE_CAP, ms_free_bytes);
            let (cluster, sector) = (32_768u64, 512u64);
            let total = (MS_FREE_CAP / cluster) as u32;
            let free = (free / cluster) as u32;
            let p = if indata != 0 { c.mem.read32(indata) } else { 0 };
            if p != 0 {
                for (i, v) in [total, free, free, sector as u32, (cluster / sector) as u32].iter().enumerate() {
                    c.mem.write32(p + 4 * i as u32, *v);
                }
            }
        }
        _ => {}
    }
    c.ret(0);
}

/// File controls. For UMD files (behaviour per uofw's isofs, documentation only): 0x01020006
/// gives the file's first sector, 0x01020004 the position, 0x01020003 the sector size, 0x01020001
/// the primary volume descriptor, and 0x01010005 seeks ({s64 offset, ..., s32 whence at +12}).
/// Everything else returns 0.
fn sceIoIoctl(c: &mut Ctx) {
    let (fd, cmd, indata, inlen, outdata, outlen) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4), c.arg(5));
    let Some(Open::Umd { entry, pos, .. }) = c.k.io.fds.get(&fd) else { return c.ret(0) };
    let (lba, pos) = (entry.lba, *pos);
    match cmd {
        0x0102_0006 | 0x0102_0004 | 0x0102_0003 => {
            if outdata == 0 || outlen < 4 {
                return c.ret(ERRNO_INVALID_ARGUMENT);
            }
            let v = match cmd {
                0x0102_0006 => lba,
                0x0102_0004 => pos as u32,
                _ => 0x800,
            };
            c.mem.write32(outdata, v);
        }
        0x0102_0001 => {
            if outdata == 0 || outlen < 0x800 {
                return c.ret(ERRNO_INVALID_ARGUMENT);
            }
            let mut pvd = [0u8; 0x800];
            if let Some(u) = c.k.io.umd.as_mut() {
                u.read_sector(16, &mut pvd);
            }
            c.mem.write_bytes(outdata, &pvd);
        }
        0x0101_0005 => {
            if indata == 0 || inlen < 4 {
                return c.ret(ERRNO_INVALID_ARGUMENT);
            }
            let off = (c.mem.read32(indata) as u64 | ((c.mem.read32(indata + 4) as u64) << 32)) as i64;
            let whence = c.mem.read32(indata + 12);
            if let Err(e) = seek(c, fd, off, whence) {
                return c.ret(e);
            }
        }
        _ => {}
    }
    c.ret(0);
}

/// A printf for the kernel's own printing functions: %d %i %u %x %X %p %c %s %%, with flags,
/// width and precision for the integers and strings. `args` are the words after the format.
pub fn format(fmt: &str, args: &[u32], mem: &Memory) -> String {
    let mut out = String::new();
    let mut it = fmt.chars().peekable();
    let mut ai = 0;
    let mut next = || {
        let v = args.get(ai).copied().unwrap_or(0);
        ai += 1;
        v
    };
    while let Some(ch) = it.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let mut flags = String::new();
        while let Some(&f) = it.peek() {
            if "-0 +#".contains(f) {
                flags.push(f);
                it.next();
            } else {
                break;
            }
        }
        let mut width = 0usize;
        while let Some(d) = it.peek().and_then(|c| c.to_digit(10)) {
            width = width * 10 + d as usize;
            it.next();
        }
        let mut prec = None;
        if it.peek() == Some(&'.') {
            it.next();
            let mut p = 0;
            while let Some(d) = it.peek().and_then(|c| c.to_digit(10)) {
                p = p * 10 + d as usize;
                it.next();
            }
            prec = Some(p);
        }
        while matches!(it.peek(), Some('l' | 'h')) {
            it.next();
        }
        let Some(conv) = it.next() else { break };
        let body = match conv {
            'd' | 'i' => (next() as i32).to_string(),
            'u' => next().to_string(),
            'x' => format!("{:x}", next()),
            'X' => format!("{:X}", next()),
            'p' => format!("0x{:08x}", next()),
            'c' => char::from(next() as u8).to_string(),
            's' => {
                let s = mem.cstr(next(), 4096);
                match prec {
                    Some(p) => s.chars().take(p).collect(),
                    None => s,
                }
            }
            '%' => "%".into(),
            other => format!("%{other}"),
        };
        let pad = width.saturating_sub(body.chars().count());
        if flags.contains('-') {
            out.push_str(&body);
            out.extend(std::iter::repeat_n(' ', pad));
        } else if flags.contains('0') && "diuxX".contains(conv) {
            let (sign, digits) = if let Some(d) = body.strip_prefix('-') { ("-", d) } else { ("", body.as_str()) };
            out.push_str(sign);
            out.extend(std::iter::repeat_n('0', pad));
            out.push_str(digits);
        } else {
            out.extend(std::iter::repeat_n(' ', pad));
            out.push_str(&body);
        }
    }
    out
}

/// The whole of the file at `path` (UMD or memory stick), for the module loader.
pub fn read_whole(c: &mut Ctx, path: &str) -> Option<Vec<u8>> {
    match c.k.io.resolve(path)? {
        Dev::Umd(rest) => c.k.io.umd.as_mut()?.read_file(&rest),
        Dev::Ms(rest) => fs::read(c.k.io.ms_path(&rest)?).ok(),
    }
}

/// The rest of open file `fd` from its position, and the path it was opened by.
pub fn read_fd_rest(c: &mut Ctx, fd: u32) -> Option<(String, Vec<u8>)> {
    let io = &mut c.k.io;
    match io.fds.get_mut(&fd)? {
        Open::Umd { entry, pos, path } => {
            let mut v = vec![0u8; (entry.size as u64).saturating_sub(*pos) as usize];
            let n = io.umd.as_mut()?.read(entry, *pos, &mut v);
            v.truncate(n);
            *pos += n as u64;
            Some((path.clone(), v))
        }
        Open::Ms { file, path, .. } => {
            let mut v = Vec::new();
            file.read_to_end(&mut v).ok()?;
            Some((format!("ms0:{path}"), v))
        }
        _ => None,
    }
}

// Asynchronous IO. Each operation runs at once (reads take no emulated time, as the synchronous
// ones); its result waits for sceIoWaitAsync or sceIoPollAsync, and the fd's callback, if set,
// is notified when it finishes.

/// Runs the synchronous call `f` for `fd`, keeps its result (v0, or v1:v0 when `wide`), and
/// returns `ret` (0, or the fd for OpenAsync).
fn async_op(c: &mut Ctx, fd: u32, wide: bool, f: fn(&mut Ctx)) {
    f(c);
    let (v0, v1) = (c.cpu.r[crate::cpu::reg::V0], c.cpu.r[crate::cpu::reg::V1]);
    let result = if wide { ((v1 as u64) << 32) | v0 as u64 } else { v0 as i32 as i64 as u64 };
    c.k.io.async_results.insert(fd, result);
    if let Some(&(cb, arg)) = c.k.io.async_callbacks.get(&fd) {
        super::thread::notify(c, cb, arg);
    }
    c.ret(0);
}

fn sceIoOpenAsync(c: &mut Ctx) {
    sceIoOpen(c);
    let fd = c.cpu.r[crate::cpu::reg::V0];
    if (fd as i32) < 0 {
        return;
    }
    c.k.io.async_results.insert(fd, fd as u64);
    c.ret(fd);
}

/// The fd stays open until the close's result is taken (WaitAsync/PollAsync), as on hardware:
/// games set the async callback after starting the close and wait for it to fire.
fn sceIoCloseAsync(c: &mut Ctx) {
    let fd = c.arg(0);
    if !c.k.io.fds.contains_key(&fd) {
        return c.ret(ERRNO_INVALID_FILE_DESCRIPTOR);
    }
    c.k.io.closing.insert(fd);
    c.ret(0);
    async_op(c, fd, false, |c| c.ret(0));
}

fn sceIoReadAsync(c: &mut Ctx) {
    let fd = c.arg(0);
    async_op(c, fd, false, read);
}

fn sceIoWriteAsync(c: &mut Ctx) {
    let fd = c.arg(0);
    async_op(c, fd, false, sceIoWrite);
}

fn sceIoLseekAsync(c: &mut Ctx) {
    let fd = c.arg(0);
    async_op(c, fd, true, sceIoLseek);
}

fn sceIoLseek32Async(c: &mut Ctx) {
    let fd = c.arg(0);
    async_op(c, fd, false, sceIoLseek32);
}

/// Takes a finished operation's result into `*res` (64-bit): 0, or 1 from poll while busy, or
/// NOASYNC when nothing was started.
fn take_async(c: &mut Ctx, fd: u32, res: u32) {
    match c.k.io.async_results.remove(&fd) {
        Some(v) => {
            if res != 0 {
                c.mem.write32(res, v as u32);
                c.mem.write32(res + 4, (v >> 32) as u32);
            }
            if c.k.io.closing.contains(&fd) {
                close_fd(c, fd);
            }
            c.ret(0);
        }
        None if c.k.io.fds.contains_key(&fd) => c.ret(NOASYNC),
        None => c.ret(ERRNO_INVALID_FILE_DESCRIPTOR),
    }
}

fn sceIoWaitAsync(c: &mut Ctx) {
    let (fd, res) = (c.arg(0), c.arg(1));
    take_async(c, fd, res);
}

fn sceIoWaitAsyncCB(c: &mut Ctx) {
    let (fd, res) = (c.arg(0), c.arg(1));
    take_async(c, fd, res);
}

fn sceIoPollAsync(c: &mut Ctx) {
    let (fd, res) = (c.arg(0), c.arg(1));
    take_async(c, fd, res);
}

fn sceIoGetAsyncStat(c: &mut Ctx) {
    let (fd, res) = (c.arg(0), c.arg(2));
    take_async(c, fd, res);
}

fn sceIoIoctlAsync(c: &mut Ctx) {
    let fd = c.arg(0);
    async_op(c, fd, false, sceIoIoctl);
}

fn sceIoChangeAsyncPriority(c: &mut Ctx) {
    c.ret(0);
}

fn sceIoSetAsyncCallback(c: &mut Ctx) {
    let (fd, cb, arg) = (c.arg(0), c.arg(1), c.arg(2));
    if !c.k.io.fds.contains_key(&fd) {
        return c.ret(ERRNO_INVALID_FILE_DESCRIPTOR);
    }
    c.k.io.async_callbacks.insert(fd, (cb, arg));
    c.ret(0);
    // Operations finish at once here, so one may already be done (games commonly open, then set
    // the callback): on hardware it would finish later and notify, so notify now.
    if c.k.io.async_results.contains_key(&fd) {
        super::thread::notify(c, cb, arg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::Cpu;
    use crate::kernel::Kernel;

    /// A kernel with a fresh stick folder (removed by `Stick`'s drop).
    struct Stick {
        k: Kernel,
        cpu: Cpu,
        mem: Memory,
        dir: PathBuf,
    }

    impl Stick {
        fn new(name: &str) -> Stick {
            let dir = std::env::temp_dir().join(format!("kumquat-stick-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let mut k = Kernel::new();
            k.io.ms_root = Some(dir.clone());
            Stick { k, cpu: Cpu::default(), mem: Memory::new(), dir }
        }

        /// Calls `name` with string arguments (at 0x08900000, 0x08900400) then numbers.
        fn call(&mut self, name: &str, strs: &[&str], nums: &[u32]) -> u32 {
            let mut args = Vec::new();
            for (i, s) in strs.iter().enumerate() {
                let a = 0x0890_0000 + 0x400 * i as u32;
                self.mem.write_cstr(a, s, 0x400);
                args.push(a);
            }
            args.extend_from_slice(nums);
            self.k.call(&mut self.cpu, &mut self.mem, name, &args)
        }

        fn write(&mut self, path: &str, data: &[u8]) -> u32 {
            let fd = self.call("sceIoOpen", &[path], &[O_WRONLY | O_CREAT | O_TRUNC, 0o777]);
            if fd & 0x8000_0000 != 0 {
                return fd;
            }
            self.mem.write_bytes(0x0891_0000, data);
            let n = self.call("sceIoWrite", &[], &[fd, 0x0891_0000, data.len() as u32]);
            self.call("sceIoClose", &[], &[fd]);
            n
        }

        fn read(&mut self, path: &str) -> Result<Vec<u8>, u32> {
            let fd = self.call("sceIoOpen", &[path], &[O_RDONLY, 0]);
            if fd & 0x8000_0000 != 0 {
                return Err(fd);
            }
            let n = self.call("sceIoRead", &[], &[fd, 0x0892_0000, 0x1000]);
            self.call("sceIoClose", &[], &[fd]);
            Ok(self.mem.read_bytes(0x0892_0000, n as usize))
        }
    }

    impl Drop for Stick {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Is the host file system under `dir` case-sensitive?
    fn case_sensitive(dir: &std::path::Path) -> bool {
        let probe = dir.join("kq-case-probe");
        fs::write(&probe, b"").unwrap();
        let s = !dir.join("KQ-CASE-PROBE").exists();
        fs::remove_file(probe).unwrap();
        s
    }

    #[test]
    fn stick_paths_ignore_case() {
        let mut s = Stick::new("case");
        assert_eq!(s.call("sceIoMkdir", &["ms0:/PSP"], &[0o777]), 0);
        assert_eq!(s.call("sceIoMkdir", &["ms0:/psp/Game"], &[0o777]), 0);
        assert_eq!(s.write("ms0:/PSP/GAME/DATA.BIN", b"kumquat"), 7);
        // Created as spelled, under the existing directories' own names.
        assert!(s.dir.join("PSP").join("Game").join("DATA.BIN").is_file());
        assert_eq!(s.read("ms0:/psp/game/data.bin").unwrap(), b"kumquat");
        assert_eq!(s.read("fatms0:/Psp/GAME/Data.Bin").unwrap(), b"kumquat");
        // An existing directory is matched, not made again.
        assert_eq!(s.call("sceIoMkdir", &["ms0:/PSP/GAME"], &[0o777]), ERRNO_FILE_ALREADY_EXISTS);
        if case_sensitive(&s.dir) {
            // Two host entries that differ only in case: the first in byte order wins.
            fs::write(s.dir.join("PSP/Game/data.bin"), b"lower").unwrap();
            assert_eq!(s.read("ms0:/PSP/GAME/Data.bin").unwrap(), b"kumquat", "DATA.BIN < data.bin");
        }
    }

    #[test]
    fn host_errors_map_to_fixed_psp_codes() {
        let mut s = Stick::new("errors");
        assert_eq!(s.call("sceIoMkdir", &["ms0:/FULL"], &[0o777]), 0);
        assert_eq!(s.write("ms0:/FULL/A.BIN", b"a"), 1);
        // The same on every host: never Linux's 39, Darwin's 66 or a Win32 code.
        assert_eq!(s.call("sceIoRmdir", &["ms0:/full"], &[]), ERRNO_DIRECTORY_IS_NOT_EMPTY);
        assert_eq!(s.call("sceIoRmdir", &["ms0:/NONE"], &[]), ERRNO_FILE_NOT_FOUND);
        assert_eq!(s.read("ms0:/NONE/X.BIN"), Err(ERRNO_FILE_NOT_FOUND));
        assert_eq!(s.call("sceIoMkdir", &["ms0:/FULL"], &[0o777]), ERRNO_FILE_ALREADY_EXISTS);
        assert_eq!(s.call("sceIoOpen", &["ms0:/FULL"], &[O_RDONLY, 0]), ERRNO_IS_DIRECTORY);
        let long = format!("ms0:/{}", "N".repeat(300));
        assert_eq!(s.write(&long, b"x"), ERRNO_NAME_TOO_LONG);
        assert_eq!(host_error(&std::io::Error::other("?")), ERRNO_IO);
        assert_eq!(host_error(&std::io::ErrorKind::StorageFull.into()), ERRNO_NO_SPACE);
        assert_eq!(host_error(&std::io::ErrorKind::PermissionDenied.into()), ERRNO_PERMISSION);
    }

    #[test]
    fn stick_paths_stay_inside() {
        let mut s = Stick::new("inside");
        let outside = s.dir.with_file_name(format!("kumquat-stick-outside-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        // ".." collapses against the stick's root.
        assert_eq!(s.write("ms0:/../../ESCAPE.BIN", b"x"), 1);
        assert!(s.dir.join("ESCAPE.BIN").is_file());
        // A link out of the folder is refused (where the host lets a test make one).
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, s.dir.join("LINK")).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, s.dir.join("LINK")).is_ok();
        if linked {
            assert_eq!(s.write("ms0:/LINK/OUT.BIN", b"x"), ERRNO_PERMISSION);
            assert_eq!(s.call("sceIoMkdir", &["ms0:/link/SUB"], &[0o777]), ERRNO_PERMISSION);
            assert!(!outside.join("OUT.BIN").exists() && !outside.join("SUB").exists());
        }
        // A name a host would read as a stream or device part is refused.
        assert_eq!(s.write("ms0:/A.BIN:stream", b"x"), ERRNO_INVALID_ARGUMENT);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn stick_writes_count_successes() {
        let mut s = Stick::new("writes");
        assert_eq!(s.k.io.ms_writes, 0);
        s.read("ms0:/NONE.BIN").unwrap_err();
        assert_eq!(s.call("sceIoRmdir", &["ms0:/NONE"], &[]), ERRNO_FILE_NOT_FOUND);
        assert_eq!(s.k.io.ms_writes, 0, "failures and reads do not count");
        s.call("sceIoMkdir", &["ms0:/D"], &[0o777]); // 1
        s.write("ms0:/D/A.BIN", b"a"); // create + write: 3
        s.read("ms0:/D/A.BIN").unwrap();
        s.call("sceIoRename", &["ms0:/D/A.BIN", "ms0:/D/B.BIN"], &[]); // 4
        s.call("sceIoRemove", &["ms0:/D/B.BIN"], &[]); // 5
        assert_eq!(s.k.io.ms_writes, 5);
    }

    #[test]
    fn stick_free_space_is_capped() {
        let s = Stick::new("free");
        let free = ms_free_bytes(&s.dir);
        assert!(free <= MS_FREE_CAP && free > 0, "{free}");
        assert_eq!(ms_free_bytes(&s.dir.join("does-not-exist")), MS_FREE_CAP);
    }

    #[test]
    fn stick_changed_from_outside_never_breaks() {
        let mut s = Stick::new("live");
        s.write("ms0:/A.BIN", b"one");
        let fd = s.call("sceIoOpen", &["ms0:/A.BIN"], &[O_RDONLY, 0]);
        // The app (or a sync) changes, adds and deletes files while the game runs.
        fs::write(s.dir.join("A.BIN"), b"two").unwrap();
        fs::write(s.dir.join("NEW.BIN"), b"new").unwrap();
        fs::create_dir(s.dir.join("NEWDIR")).unwrap();
        let _ = fs::remove_file(s.dir.join("A.BIN"));
        let n = s.call("sceIoRead", &[], &[fd, 0x0892_0000, 16]);
        assert!(n == 0 || n == 3 || n & 0x8000_0000 != 0, "{n:#x}");
        s.call("sceIoClose", &[], &[fd]);
        assert_eq!(s.read("ms0:/new.bin").unwrap(), b"new");
        assert_eq!(s.read("ms0:/A.BIN"), Err(ERRNO_FILE_NOT_FOUND));
        let d = s.call("sceIoDopen", &["ms0:/"], &[]);
        assert!(d < 0x8000_0000);
        s.call("sceIoDclose", &[], &[d]);
    }

    /// The bare UMD device reads and seeks in sectors; "/sce_lbn0x.._size0x.." is a byte span.
    #[test]
    fn umd_block_device_and_lbn_paths() {
        let mut data = vec![0u8; 3 * 2048];
        data[2048..2048 + 4].copy_from_slice(b"KQ01");
        let img = crate::image::iso9660::build(&[("A.BIN", &data)]);
        let lba = img.windows(4).position(|w| w == b"KQ01").unwrap() as u32 / 2048;
        let mut s = Stick::new("umd");
        s.k.io.umd = Some(Iso::open(Box::new(crate::image::MemSource(img))).unwrap());
        let fd = s.call("sceIoOpen", &["umd0:"], &[O_RDONLY, 0]);
        assert!(fd < 0x8000_0000, "{fd:#x}");
        assert_eq!(s.call("sceIoLseek32", &[], &[fd, lba, 0]), lba, "a sector number");
        assert_eq!(s.call("sceIoRead", &[], &[fd, 0x0892_0000, 2]), 2, "two sectors");
        assert_eq!(s.mem.read_bytes(0x0892_0000, 4), b"KQ01");
        assert_eq!(s.call("sceIoLseek32", &[], &[fd, 0, 1]), lba + 2, "the position, in sectors");
        s.call("sceIoClose", &[], &[fd]);
        let path = format!("disc0:/sce_lbn0x{lba:x}_size0x10");
        let fd = s.call("sceIoOpen", &[&path], &[O_RDONLY, 0]);
        assert!(fd < 0x8000_0000, "{fd:#x}");
        assert_eq!(s.call("sceIoRead", &[], &[fd, 0x0893_0000, 0x100]), 0x10, "bytes, clipped to the span");
        assert_eq!(s.mem.read_bytes(0x0893_0000, 4), b"KQ01");
    }

    #[test]
    fn a_umd_read_blocks_its_thread() {
        use crate::kernel::thread::{Status, Wait};
        let img = crate::image::iso9660::build(&[("A.BIN", b"KQ01")]);
        let mut s = Stick::new("umdwait");
        s.k.io.umd = Some(Iso::open(Box::new(crate::image::MemSource(img))).unwrap());
        let t = s.call("sceKernelCreateThread", &["t"], &[0x0880_1000, 0x20, 0x1000, 0, 0]);
        s.k.threads.current = Some(t);
        let fd = s.call("sceIoOpen", &["disc0:/A.BIN"], &[O_RDONLY, 0]);
        assert_eq!(s.call("sceIoRead", &[], &[fd, 0x0892_0000, 0x100]), 4, "v0 holds the count at once");
        let th = s.k.threads.get(t).unwrap();
        assert_eq!((th.status, th.wait.clone()), (Status::Waiting, Wait::Io));
        let now = s.k.now;
        s.k.threads.wake_timeouts(now + UMD_READ_US * 1_000_000, &mut s.mem);
        assert_eq!(s.k.threads.get(t).unwrap().status, Status::Ready);
        // The async form completes at once.
        s.call("sceIoLseek32", &[], &[fd, 0, 0]);
        s.k.threads.current = Some(t);
        s.k.threads.get_mut(t).unwrap().status = Status::Running;
        assert_eq!(s.call("sceIoReadAsync", &[], &[fd, 0x0892_0000, 0x100]), 0);
        assert_ne!(s.k.threads.get(t).unwrap().status, Status::Waiting);
    }

    #[test]
    fn paths() {
        assert_eq!(normalize("/PSP_GAME//SYSDIR/./../USRDIR/"), "/PSP_GAME/USRDIR");
        let io = Io { cwd: "disc0:/PSP_GAME/USRDIR".into(), ..Default::default() };
        assert!(matches!(io.resolve("data/a.bin"), Some(Dev::Umd(p)) if p == "/PSP_GAME/USRDIR/data/a.bin"));
        assert!(matches!(io.resolve("/x"), Some(Dev::Umd(p)) if p == "/x"));
        assert!(matches!(io.resolve("ms0:/PSP/SAVEDATA"), Some(Dev::Ms(p)) if p == "/PSP/SAVEDATA"));
        assert!(matches!(io.resolve("umd0:"), Some(Dev::Umd(p)) if p == "/"));
        assert!(io.resolve("flash0:/kd/loadcore.prx").is_none());
    }

    #[test]
    fn printf() {
        let mut mem = Memory::new();
        mem.write_cstr(0x0880_0000, "kumquat", 16);
        assert_eq!(
            format("%d|%5d|%-4x|%04X|%s|%.3s|%c%%", &[(-5i32) as u32, 42, 0xab, 0xbe, 0x0880_0000, 0x0880_0000, b'!' as u32], &mem),
            "-5|   42|ab  |00BE|kumquat|kum|!%"
        );
    }
}
