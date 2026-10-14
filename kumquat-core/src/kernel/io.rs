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
    /// A memory stick file, and whether it was opened for writing.
    Ms {
        file: fs::File,
        path: PathBuf,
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

/// An open file in a save state: a memory stick file is its host path, position and mode,
/// reopened (never created) when the state loads.
#[cfg(feature = "savestate")]
#[derive(serde::Serialize, serde::Deserialize)]
enum OpenState {
    Umd { entry: Entry, pos: u64, path: String },
    Ms { path: PathBuf, pos: u64, write: bool },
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
            Open::UmdDir { entries, next } => OpenState::UmdDir { entries: entries.clone(), next: *next },
            Open::MsDir { entries, next } => OpenState::MsDir { entries: entries.clone(), next: *next },
        };
        st.serialize(s)
    }
}

#[cfg(feature = "savestate")]
impl<'de> serde::Deserialize<'de> for Open {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Open, D::Error> {
        use serde::de::Error;
        Ok(match OpenState::deserialize(d)? {
            OpenState::Umd { entry, pos, path } => Open::Umd { entry, pos, path },
            OpenState::Ms { path, pos, write } => {
                let mut file = fs::OpenOptions::new()
                    .read(true)
                    .write(write)
                    .open(&path)
                    .map_err(|e| D::Error::custom(format!("{}: {e}", path.display())))?;
                file.seek(std::io::SeekFrom::Start(pos)).map_err(D::Error::custom)?;
                Open::Ms { file, path, write }
            }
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
    /// The memory stick's root on the host (None: no memory stick inserted).
    pub ms_root: Option<PathBuf>,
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

    pub(crate) fn ms_path(&self, rest: &str) -> Option<PathBuf> {
        let mut p = self.ms_root.clone()?;
        for part in rest.split('/').filter(|s| !s.is_empty()) {
            p.push(part);
        }
        Some(p)
    }

    fn alloc_fd(&self) -> Option<u32> {
        (3..MAX_FDS as u32).find(|fd| !self.fds.contains_key(fd))
    }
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
                match io.umd.as_mut().and_then(|u| u.find(&p)) {
                    Some(e) if !e.dir => Ok(Open::Umd { entry: e, pos: 0, path: path.clone() }),
                    Some(_) => Err(ERRNO_IS_DIRECTORY),
                    None => Err(ERRNO_FILE_NOT_FOUND),
                }
            }
        }
        Some(Dev::Ms(p)) => match io.ms_path(&p) {
            None => Err(ERRNO_DEVICE_NOT_FOUND),
            Some(hp) => {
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
                    match o.open(&hp) {
                        Ok(file) => Ok(Open::Ms { file, path: hp, write: flags & O_WRONLY != 0 }),
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(ERRNO_FILE_ALREADY_EXISTS),
                        Err(_) => Err(ERRNO_FILE_NOT_FOUND),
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

fn sceIoRead(c: &mut Ctx) {
    let (fd, buf, size) = (c.arg(0), c.arg(1), c.arg(2) as usize);
    let Some(o) = c.k.io.fds.get_mut(&fd) else {
        return c.ret(if fd == STDIN { 0 } else { ERRNO_INVALID_FILE_DESCRIPTOR });
    };
    let Some(dst) = c.mem.slice_mut_n(buf, size) else { return c.ret(ERRNO_INVALID_ARGUMENT) };
    let size = size.min(dst.len());
    let n = match o {
        Open::Umd { entry, pos, .. } => {
            let n = c.k.io.umd.as_mut().map_or(0, |u| u.read(entry, *pos, &mut dst[..size]));
            *pos += n as u64;
            n
        }
        Open::Ms { file, .. } => {
            let mut done = 0;
            while done < size {
                match file.read(&mut dst[done..size]) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => done += k,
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
        Some(Open::Ms { file, .. }) => match file.write_all(&data) {
            Ok(()) => c.ret(data.len() as u32),
            Err(_) => c.ret(ERRNO_INVALID_ARGUMENT),
        },
        Some(Open::Umd { .. }) => c.ret(ERRNO_READ_ONLY),
        _ => c.ret(ERRNO_INVALID_FILE_DESCRIPTOR),
    }
}

fn seek(c: &mut Ctx, fd: u32, off: i64, whence: u32) -> Result<u64, u32> {
    let o = c.k.io.fds.get_mut(&fd).ok_or(ERRNO_INVALID_FILE_DESCRIPTOR)?;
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
            file.seek(s).map_err(|_| ERRNO_INVALID_ARGUMENT)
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
        Some(Dev::Ms(p)) => match io.ms_path(&p).map(fs::read_dir) {
            Some(Ok(rd)) => {
                let mut entries: Vec<(String, bool, u64)> = rd
                    .filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let m = e.metadata().ok()?;
                        Some((e.file_name().to_string_lossy().into_owned(), m.is_dir(), m.len()))
                    })
                    .collect();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                Ok(Open::MsDir { entries, next: 0 })
            }
            Some(Err(_)) => Err(ERRNO_FILE_NOT_FOUND),
            None => Err(ERRNO_DEVICE_NOT_FOUND),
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

/// Runs `f` on the host path of a memory stick path; UMD paths are read-only.
fn ms_op(c: &mut Ctx, path: &str, f: impl FnOnce(PathBuf) -> std::io::Result<()>, not_found: u32) {
    match c.k.io.resolve(path) {
        Some(Dev::Ms(rest)) => match c.k.io.ms_path(&rest) {
            Some(hp) => match f(hp) {
                Ok(()) => c.ret(0),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => c.ret(ERRNO_FILE_ALREADY_EXISTS),
                Err(_) => c.ret(not_found),
            },
            None => c.ret(ERRNO_DEVICE_NOT_FOUND),
        },
        Some(Dev::Umd(_)) => c.ret(ERRNO_READ_ONLY),
        None => c.ret(ERRNO_DEVICE_NOT_FOUND),
    }
}

fn sceIoMkdir(c: &mut Ctx) {
    let path = c.str_arg(0);
    ms_op(c, &path, fs::create_dir, ERRNO_FILE_NOT_FOUND);
}

fn sceIoRmdir(c: &mut Ctx) {
    let path = c.str_arg(0);
    ms_op(c, &path, fs::remove_dir, ERRNO_FILE_NOT_FOUND);
}

fn sceIoRemove(c: &mut Ctx) {
    let path = c.str_arg(0);
    ms_op(c, &path, fs::remove_file, ERRNO_FILE_NOT_FOUND);
}

fn sceIoRename(c: &mut Ctx) {
    let (from, to) = (c.str_arg(0), c.str_arg(1));
    let target = match c.k.io.resolve(&to) {
        Some(Dev::Ms(rest)) => c.k.io.ms_path(&rest),
        _ => None,
    };
    let Some(target) = target else { return c.ret(ERRNO_INVALID_ARGUMENT) };
    ms_op(c, &from, move |p| fs::rename(p, target), ERRNO_FILE_NOT_FOUND);
}

/// Device controls: none are implemented yet (each title's needs are logged by --trace-hle).
/// Device controls. The memory-stick ones report the stick as present exactly when a host
/// directory backs ms0: (and 1 GB with half free); the rest return 0 until a title needs them.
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
            let p = if indata != 0 { c.mem.read32(indata) } else { 0 };
            if p != 0 {
                for (i, v) in [32_768u32, 16_384, 16_384, 512, 64].iter().enumerate() {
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
            Some((path.to_string_lossy().into_owned(), v))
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
    async_op(c, fd, false, sceIoRead);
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
