//! Kumquat's C ABI for the Fruit Basket mobile apps: `fb_kumquat_*`, as specified by
//! fruit-basket-ios `docs/CORE-ABI.md` and this repo's `docs/ffi-v1.6.md` (frozen 2026-10-14):
//! all of v1.0 and v1.1, of v1.3 the `FbFile` type and `set_axes` (the analog nub), and all of
//! v1.6 (UMD images through `FbFile`, the memory stick folder, the game's key and title, probe).
//! Nothing of v1.2, v1.4 or v1.5. This crate is an rlib; each app's one native library links
//! it. Never add frontend dependencies here, or any crate that compiles C: it must build for
//! aarch64-apple-ios(-sim) and aarch64-linux-android, into the apps' one libfbcore.a.
//!
//! Every function accepts a NULL core and returns an error or zero. No panic crosses the
//! boundary: each body runs under `catch_unwind`, and a panic poisons the core, so every later
//! call returns `FB_ERR_PANIC` or zero until `fb_kumquat_destroy`.
//!
//! The frame is the display buffer the game set, 480 x 272, converted here once per frame into
//! an RGBA buffer whose pointer never moves. Buttons, the nub and the memory stick folder are
//! host settings: the core keeps the last values the app set and re-applies them after a reset
//! and a state load.
//!
//! Sound: the PSP's 44.1 kHz mix (the kernel's sceAudio timeline, paced by emulated time),
//! resampled to 48 kHz (Catmull-Rom, two input samples of latency): exactly 48000 stereo frames
//! per emulated second.
//!
//! # Safety
//!
//! The functions are `unsafe` because they take raw pointers. Every pointer must be NULL or valid
//! for the documented length for the duration of the call; a core must come from
//! `fb_kumquat_create` or `fb_kumquat_create_disc`, not yet destroyed, and be used from one
//! thread at a time. A state buffer goes back through `fb_kumquat_buffer_free` with the length it
//! was returned with. A disc's `FbFile` `ctx` and `read` must stay valid until `destroy`.

#![allow(clippy::missing_safety_doc)] // the shared contract above covers every function

use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_void};
use std::io::{Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

use kumquat_core::image::iso9660::Iso;
use kumquat_core::image::{Kind, ReaderSource, SectorSource, chd, cso::Cso, pbp, sfo::Sfo, sniff};
use kumquat_core::{HEIGHT, Psp, WIDTH, umd_executable};

pub const ABI_VERSION: u32 = 1;
/// The minor CORE-ABI version: the newest revision whose calls the core carries.
pub const ABI_MINOR: u32 = 6;
/// The core's version string, for the apps' about screens.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// What `fb_kumquat_audio_read` produces.
pub const SAMPLE_RATE: u32 = 48_000;
/// The PSP's mix rate.
const PSP_RATE: u64 = 44_100;
/// The audio ring keeps at most this many stereo frames (200 ms); older ones are dropped.
pub const AUDIO_CAP: usize = SAMPLE_RATE as usize / 5;
pub const FRAME_BYTES: usize = WIDTH * HEIGHT * 4;
/// The vblank Kumquat's kernel keeps: 59.94 Hz.
pub const FPS: (u32, u32) = (2997, 50);
/// Kumquat's FFI state: this magic, its version, the game's identity, then the core's KQST state.
pub const STATE_MAGIC: [u8; 4] = *b"KMQF";
pub const STATE_VERSION: u32 = 1;
/// pspsdk's default PARAM.SFO DISC_ID: every homebrew built on the default SFO carries it, so it
/// identifies nothing.
pub const PSPSDK_DISC_ID: &str = "UCJS10041";
/// Where a booted executable sits, as module_start is told: on a memory stick.
const BOOT_PATH: &str = "ms0:/PSP/GAME/KUMQUAT/EBOOT.PBP";

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FbStatus {
    Ok = 0,
    ErrArg = 1,
    ErrRom = 2,
    ErrBios = 3,
    ErrState = 4,
    ErrSave = 5,
    ErrPanic = 6,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FbInfo {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub sample_rate: u32,
    pub ports: u32,
}

/// CORE-ABI v1.1 `FbDisplayFlags`, unchanged (fbcore's `assert_v1_1_types!`). Kumquat sets none.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FbDisplayFlags {
    DisplayVariableSize = 1 << 0,
}

/// CORE-ABI v1.1 `FbDisplay`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FbDisplay {
    pub base_width: u32,
    pub base_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub tv_par_num: u32,
    pub tv_par_den: u32,
    pub flags: u32,
}

/// CORE-ABI v1.3 `FbFile`: one file of a disc image, read through the app's callback.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FbFile {
    /// UTF-8 file name without directories (Kumquat goes by content, never by name).
    pub name: *const c_char,
    /// Bytes.
    pub size: u64,
    /// The app's handle.
    pub ctx: *mut c_void,
    /// Reads `len` bytes at `offset` into `buf`; returns the bytes read (fewer only at the end
    /// of the file), or a negative value on an I/O error.
    pub read: Option<ReadFn>,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<FbFile>() == 32);

pub type ReadFn = unsafe extern "C" fn(*mut c_void, u64, *mut u8, usize) -> i64;

/// An `FbFile` as a seekable reader. A failed read is an I/O error to the image reader (a disc
/// error to the game); it never panics.
#[derive(Clone, Copy)]
struct CallbackReader {
    ctx: *mut c_void,
    read: ReadFn,
    size: u64,
    pos: u64,
}

// SAFETY: the core is driven from one thread at a time (CORE-ABI), and the callback is only
// called from inside an fb_kumquat_ call, on the thread that made it; the app keeps ctx valid
// while the core holds the disc. `Send` is only needed because `SectorSource` requires it.
unsafe impl Send for CallbackReader {}

impl Read for CallbackReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let len = buf.len().min(self.size.saturating_sub(self.pos) as usize);
        if len == 0 {
            return Ok(0);
        }
        let n = unsafe { (self.read)(self.ctx, self.pos, buf.as_mut_ptr(), len) };
        if n < 0 || n as usize > len {
            return Err(std::io::Error::other(format!("read of {len} at {} gave {n}", self.pos)));
        }
        self.pos += n as u64;
        Ok(n as usize)
    }
}

impl Seek for CallbackReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.size.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = p.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}

/// Opens an image (ISO, CSO or CHD, by content) as a file system.
fn open_iso(r: CallbackReader) -> Option<Iso> {
    let mut head = [0u8; 8];
    let mut h = r;
    h.read_exact(&mut head).ok()?;
    let src: Box<dyn SectorSource> = if head.starts_with(b"MComprHD") {
        Box::new(chd::open_chd_reader(r).ok()?)
    } else if sniff(&head) == Kind::Cso {
        Box::new(Cso::open(r).ok()?)
    } else {
        Box::new(ReaderSource::new(r).ok()?)
    };
    Iso::open(src).ok()
}

/// A CORE-ABI mask bit (by position: A = Circle east, B = Cross south, X = Triangle north,
/// Y = Square west) and the sceCtrl button it drives (pspctrl.h).
const MASK_TO_CTRL: [(u32, u32); 12] = [
    (0, 0x2000),  // A: CIRCLE
    (1, 0x4000),  // B: CROSS
    (2, 0x0001),  // Select
    (3, 0x0008),  // Start
    (4, 0x0020),  // Right
    (5, 0x0080),  // Left
    (6, 0x0010),  // Up
    (7, 0x0040),  // Down
    (8, 0x0200),  // R: RTRIGGER
    (9, 0x0100),  // L: LTRIGGER
    (10, 0x1000), // X: TRIANGLE
    (11, 0x8000), // Y: SQUARE
];

/// sceCtrl's buttons for a CORE-ABI mask (bits 12 and up are ignored).
pub fn ctrl_buttons(mask: u32) -> u32 {
    MASK_TO_CTRL.iter().filter(|(b, _)| mask & (1 << b) != 0).fold(0, |p, &(_, c)| p | c)
}

/// An axis (-32768..32767, 0 = centre, Y positive down) as sceCtrl's nub byte (128 at rest).
pub fn axis_byte(v: i16) -> u8 {
    ((v >> 8) + 128) as u8
}

pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// The key apps keep states on (docs/ffi-v1.6.md part 2, item 3): the SFO's DISC_ID in lower
/// case when it is 4 letters and 5 digits and not pspsdk's default, else `psp-<FNV-1a 64 of the
/// boot executable>`.
pub fn game_id(sfo: Option<&Sfo>, exe: &[u8]) -> String {
    if let Some(id) = sfo.and_then(|s| s.str("DISC_ID")) {
        let b = id.as_bytes();
        if b.len() == 9
            && b[..4].iter().all(u8::is_ascii_alphabetic)
            && b[4..].iter().all(u8::is_ascii_digit)
            && !id.eq_ignore_ascii_case(PSPSDK_DISC_ID)
        {
            return id.to_ascii_lowercase();
        }
    }
    format!("psp-{:016x}", fnv1a(exe))
}

/// What a game is, for the apps and for its states.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ident {
    pub id: String,
    pub title: String,
    /// A state's identity: `<game_id> <FNV-1a 64 of the executable> <DISC_VERSION>`.
    pub key: String,
}

impl Ident {
    fn new(sfo: Option<&Sfo>, exe: &[u8], elf_name: Option<String>) -> Ident {
        let id = game_id(sfo, exe);
        let title = sfo.and_then(|s| s.str("TITLE")).map(str::to_string).or(elf_name).unwrap_or_default();
        let version = sfo.and_then(|s| s.str("DISC_VERSION")).unwrap_or("");
        let key = format!("{id} {:016x} {version}", fnv1a(exe));
        Ident { id, title, key }
    }
}

/// A bare ELF's name: its module's, as the loader reads it.
fn elf_name(exe: &[u8]) -> Option<String> {
    let mut psp = Psp::new();
    psp.boot_elf(exe, BOOT_PATH).ok()?;
    psp.kernel.modules.last().map(|m| m.name.clone())
}

/// What a core was created from, for `reset`.
enum Boot {
    Pbp(Vec<u8>),
    Elf(Vec<u8>),
    Disc(CallbackReader),
}

/// Identifies an executable in memory: `None` if it is not a PBP or an ELF. An encrypted PBP is
/// identified (it has a title) and flagged.
fn identify_exe(rom: &[u8]) -> Option<(Ident, bool)> {
    match sniff(rom) {
        Kind::Pbp => {
            let p = pbp::Pbp::parse(rom.to_vec()).ok()?;
            let sfo = Sfo::parse(p.part(pbp::PARAM_SFO)).ok();
            let exe = p.part(pbp::DATA_PSP);
            Some((Ident::new(sfo.as_ref(), exe, None), exe.starts_with(b"~PSP")))
        }
        Kind::Elf => Some((Ident::new(None, rom, elf_name(rom)), false)),
        _ => None,
    }
}

/// Identifies a UMD image: its PARAM.SFO and boot executable. `encrypted` when the only
/// executable is; None for anything else that cannot boot.
fn identify_disc(iso: &mut Iso) -> Option<(Ident, bool)> {
    let sfo = iso.read_file("/PSP_GAME/PARAM.SFO").and_then(|b| Sfo::parse(&b).ok());
    match umd_executable(iso) {
        Ok((exe, _)) => Some((Ident::new(sfo.as_ref(), &exe, None), false)),
        Err(kumquat_core::BootError::Encrypted { .. }) => {
            let exe = iso.read_file("/PSP_GAME/SYSDIR/EBOOT.BIN").unwrap_or_default();
            Some((Ident::new(sfo.as_ref(), &exe, None), true))
        }
        Err(_) => None,
    }
}

fn boot(b: &Boot) -> Option<Psp> {
    let mut psp = Psp::new();
    let ok = match b {
        Boot::Pbp(d) => psp.boot_pbp(d.clone(), BOOT_PATH).is_ok(),
        Boot::Elf(d) => psp.boot_elf(d, BOOT_PATH).is_ok(),
        Boot::Disc(r) => psp.boot_umd(open_iso(CallbackReader { pos: 0, ..*r })?).is_ok(),
    };
    ok.then_some(psp)
}

/// One emulated PSP behind an opaque `FbCore*`.
pub struct FbCore {
    psp: Psp,
    poisoned: Cell<bool>,
    boot: Boot,
    ident: Ident,
    /// RGBA8888, 480 x 272; the pointer never moves.
    rgba: Vec<u8>,
    audio: VecDeque<[i16; 2]>,
    /// 48 kHz frames made since power-on (or the state load).
    made: u64,
    /// 44.1 kHz input since power-on; `in_base` is the index of its first frame.
    input: VecDeque<[i16; 2]>,
    in_base: u64,
    /// 44.1 kHz frames taken from the core since power-on.
    taken: u64,
    // Host settings, re-applied after reset and state load.
    mask: u32,
    axes: [i16; 2],
    /// The memory stick folder the app set (a power-on setting), and whether a frame has run
    /// (after which a new folder waits for the next reset).
    stick: Option<PathBuf>,
    ran: bool,
    /// Stick writes of the machines before this one (resets), so the count never goes back.
    writes_before: u64,
}

impl FbCore {
    fn new(psp: Psp, boot: Boot, ident: Ident) -> FbCore {
        let mut core = FbCore {
            psp,
            poisoned: Cell::new(false),
            boot,
            ident,
            rgba: vec![0; FRAME_BYTES],
            audio: VecDeque::with_capacity(AUDIO_CAP),
            made: 0,
            input: VecDeque::with_capacity(4096),
            in_base: 0,
            taken: 0,
            mask: 0,
            axes: [0; 2],
            stick: None,
            ran: false,
            writes_before: 0,
        };
        core.apply_host_inputs();
        core.convert_frame();
        core
    }

    fn apply_host_inputs(&mut self) {
        self.psp.kernel.buttons = ctrl_buttons(self.mask);
        self.psp.kernel.analog = (axis_byte(self.axes[0]), axis_byte(self.axes[1]));
    }

    fn restart_audio(&mut self) {
        self.audio.clear();
        self.input.clear();
        // The kernel's timeline counts from boot: start the resampler where it stands now.
        let now = self.psp.kernel.now;
        let _ = self.psp.kernel.audio.drain(now);
        self.taken = 0;
        self.in_base = 0;
        self.made = 0;
    }

    /// Power cycle: a fresh machine booting the same game, with the host settings.
    fn reset(&mut self) {
        if let Some(psp) = boot(&self.boot) {
            self.writes_before += self.psp.kernel.io.ms_writes;
            self.psp = psp;
        }
        self.psp.kernel.io.ms_root = self.stick.clone();
        self.ran = false;
        self.restart_audio();
        self.apply_host_inputs();
        self.convert_frame();
    }

    fn writes(&self) -> u64 {
        self.writes_before + self.psp.kernel.io.ms_writes
    }

    fn convert_frame(&mut self) {
        self.rgba.copy_from_slice(&self.psp.picture());
    }

    fn run_frame(&mut self) {
        self.ran = true;
        if self.psp.exit().is_none() {
            self.psp.run_frame();
        }
        let now = self.psp.kernel.now;
        let s = self.psp.kernel.audio.drain(now);
        self.input.extend(s.as_chunks::<2>().0.iter().copied());
        self.taken += (s.len() / 2) as u64;
        // Every 48 kHz frame whose taps are in (two input frames past the output point).
        while ((self.made * PSP_RATE) / SAMPLE_RATE as u64) + 2 < self.taken {
            let f = self.resample(self.made);
            self.audio.push_back(f);
            self.made += 1;
        }
        let keep_from = ((self.made * PSP_RATE) / SAMPLE_RATE as u64).saturating_sub(2);
        while self.in_base < keep_from && !self.input.is_empty() {
            self.input.pop_front();
            self.in_base += 1;
        }
        let excess = self.audio.len().saturating_sub(AUDIO_CAP);
        self.audio.drain(..excess);
        self.convert_frame();
    }

    /// 48 kHz frame `k` at input time k * 44100/48000 (Catmull-Rom over four input frames).
    fn resample(&self, k: u64) -> [i16; 2] {
        const T: i64 = SAMPLE_RATE as i64;
        let pos = k * PSP_RATE;
        let p = (pos / SAMPLE_RATE as u64) as i64;
        let t = (pos % SAMPLE_RATE as u64) as i64;
        let at = |i: i64| -> [i16; 2] {
            let j = i - self.in_base as i64;
            if j < 0 { [0, 0] } else { self.input.get(j as usize).copied().unwrap_or([0, 0]) }
        };
        let (x0, x1, x2, x3) = (at(p - 1), at(p), at(p + 1), at(p + 2));
        let mut out = [0i16; 2];
        for c in 0..2 {
            let (a, b, d, e) = (x0[c] as i64, x1[c] as i64, x2[c] as i64, x3[c] as i64);
            let poly = (d - a) * T * T + t * ((2 * a - 5 * b + 4 * d - e) * T + t * (3 * (b - d) + e - a));
            out[c] = (b + t * poly / (2 * T * T * T)).clamp(-0x8000, 0x7FFF) as i16;
        }
        out
    }

    fn state_save(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(40 << 20);
        out.extend_from_slice(&STATE_MAGIC);
        out.extend_from_slice(&STATE_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.ident.key.len() as u32).to_le_bytes());
        out.extend_from_slice(self.ident.key.as_bytes());
        out.extend_from_slice(&self.psp.save_state());
        out
    }

    fn load_state(&mut self, data: &[u8]) -> FbStatus {
        let Some(machine) = parse_state(data, &self.ident.key) else { return FbStatus::ErrState };
        if self.psp.load_state(machine).is_err() {
            return FbStatus::ErrState;
        }
        self.restart_audio();
        self.apply_host_inputs();
        self.convert_frame();
        FbStatus::Ok
    }
}

/// Splits a state into the core's bytes, if its magic, version and identity match.
fn parse_state<'a>(data: &'a [u8], want: &str) -> Option<&'a [u8]> {
    let take = |d: &'a [u8], n: usize| (d.len() >= n).then(|| d.split_at(n));
    let (magic, rest) = take(data, 4)?;
    let (version, rest) = take(rest, 4)?;
    let (len, rest) = take(rest, 4)?;
    if magic != STATE_MAGIC || u32::from_le_bytes(version.try_into().ok()?) != STATE_VERSION {
        return None;
    }
    let (key, machine) = take(rest, u32::from_le_bytes(len.try_into().ok()?) as usize)?;
    (key == want.as_bytes()).then_some(machine)
}

/// The machine behind a core, for this crate's tests (not part of the C ABI).
#[doc(hidden)]
pub fn machine(core: &FbCore) -> &Psp {
    &core.psp
}

/// The machine behind a core, mutable, for this crate's tests (not part of the C ABI).
#[doc(hidden)]
pub fn machine_mut(core: &mut FbCore) -> &mut Psp {
    &mut core.psp
}

/// Run `f` on a live core: `dead` for NULL or a poisoned core, and on a panic (which poisons it).
unsafe fn with_ref<T>(core: *const FbCore, dead: T, f: impl FnOnce(&FbCore) -> T) -> T {
    let Some(c) = (unsafe { core.as_ref() }) else { return dead };
    if c.poisoned.get() {
        return dead;
    }
    match catch_unwind(AssertUnwindSafe(|| f(c))) {
        Ok(v) => v,
        Err(_) => {
            c.poisoned.set(true);
            dead
        }
    }
}

unsafe fn with_mut<T>(core: *mut FbCore, dead: T, f: impl FnOnce(&mut FbCore) -> T) -> T {
    let Some(c) = (unsafe { core.as_mut() }) else { return dead };
    if c.poisoned.get() {
        return dead;
    }
    match catch_unwind(AssertUnwindSafe(|| f(&mut *c))) {
        Ok(v) => v,
        Err(_) => {
            c.poisoned.set(true);
            dead
        }
    }
}

/// The status for a call on `core` that cannot run: NULL is a bad argument, poisoned a panic.
unsafe fn dead_status(core: *const FbCore) -> FbStatus {
    if core.is_null() { FbStatus::ErrArg } else { FbStatus::ErrPanic }
}

/// The status for a bad argument: `FB_ERR_ARG`, or `FB_ERR_PANIC` if the core is poisoned.
unsafe fn bad_arg(core: *const FbCore) -> FbStatus {
    match unsafe { core.as_ref() } {
        Some(c) if c.poisoned.get() => FbStatus::ErrPanic,
        _ => FbStatus::ErrArg,
    }
}

unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if ptr.is_null() || len == 0 { None } else { Some(unsafe { std::slice::from_raw_parts(ptr, len) }) }
}

fn give(core: Option<FbCore>, status: FbStatus, out: *mut FbStatus) -> *mut FbCore {
    let (ptr, status) = match core {
        Some(c) => (Box::into_raw(Box::new(c)), FbStatus::Ok),
        None => (std::ptr::null_mut(), status),
    };
    if let Some(out) = unsafe { out.as_mut() } {
        *out = status;
    }
    ptr
}

/// Copies `s` snprintf style: the full length without the NUL is returned whatever `cap` is; at
/// most cap - 1 bytes are copied and the string is NUL-terminated when cap > 0 (`out` may be
/// NULL when cap is 0).
unsafe fn put_str(s: &str, out: *mut c_char, cap: usize) -> usize {
    if !out.is_null() && cap > 0 {
        let mut n = s.len().min(cap - 1);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        let dst = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
        dst[..n].copy_from_slice(&s.as_bytes()[..n]);
        dst[n] = 0;
    }
    s.len()
}

/// The callback reader of `files[0]` (v1.3's rules; the rest are ignored).
unsafe fn first_file(files: *const FbFile, count: usize) -> Option<CallbackReader> {
    if files.is_null() || count == 0 {
        return None;
    }
    let f = unsafe { &*files };
    Some(CallbackReader { ctx: f.ctx, read: f.read?, size: f.size, pos: 0 })
}

/// The core's version, as a NUL-terminated string with static lifetime.
#[unsafe(no_mangle)]
pub extern "C" fn fb_kumquat_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn fb_kumquat_abi_version() -> u32 {
    ABI_VERSION
}

/// v1.1+: 6.
#[unsafe(no_mangle)]
pub extern "C" fn fb_kumquat_abi_minor() -> u32 {
    ABI_MINOR
}

/// Create a core from an executable in memory: a DRM-free PBP or a bare ELF/PRX. `bios` is
/// ignored (HLE kernel only, never firmware). Anything else, an encrypted executable included, is
/// `FB_ERR_ROM`. No memory stick is inserted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_create(
    rom: *const u8,
    rom_len: usize,
    _bios: *const u8,
    _bios_len: usize,
    out: *mut FbStatus,
) -> *mut FbCore {
    let Some(rom) = (unsafe { bytes(rom, rom_len) }) else { return give(None, FbStatus::ErrArg, out) };
    let core = catch_unwind(|| {
        let (ident, encrypted) = identify_exe(rom)?;
        if encrypted {
            return None;
        }
        let b = if sniff(rom) == Kind::Pbp { Boot::Pbp(rom.to_vec()) } else { Boot::Elf(rom.to_vec()) };
        let psp = boot(&b)?;
        Some(FbCore::new(psp, b, ident))
    });
    give(core.ok().flatten(), FbStatus::ErrRom, out)
}

/// v1.6. Create a core from a UMD image read through `files[0]` (ISO, CSO or CHD, by content;
/// the rest are ignored). Its `ctx` and `read` stay valid until `destroy`. `FB_ERR_ROM` for
/// anything that is not a bootable image, an encrypted-only one included.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_create_disc(files: *const FbFile, count: usize, out: *mut FbStatus) -> *mut FbCore {
    let Some(r) = (unsafe { first_file(files, count) }) else { return give(None, FbStatus::ErrArg, out) };
    let core = catch_unwind(AssertUnwindSafe(|| {
        let (ident, encrypted) = identify_disc(&mut open_iso(r)?)?;
        if encrypted {
            return None;
        }
        let b = Boot::Disc(r);
        let psp = boot(&b)?;
        Some(FbCore::new(psp, b, ident))
    }));
    give(core.ok().flatten(), FbStatus::ErrRom, out)
}

/// v1.6. A game's key, title and whether it is encrypted, without booting it: `file` is a UMD
/// image or an executable (PBP, ELF), read only inside the call. `id`, `title` (snprintf style)
/// and `encrypted` may be NULL when not wanted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_probe(
    file: *const FbFile,
    id: *mut c_char,
    id_cap: usize,
    title: *mut c_char,
    title_cap: usize,
    encrypted: *mut bool,
) -> FbStatus {
    let Some(r) = (unsafe { first_file(file, 1) }) else { return FbStatus::ErrArg };
    let found = catch_unwind(AssertUnwindSafe(|| {
        let mut head = [0u8; 8];
        let mut h = r;
        h.read_exact(&mut head).ok()?;
        match sniff(&head) {
            // An executable: small enough to read whole (the image formats are never read so).
            Kind::Pbp | Kind::Elf if r.size <= 256 << 20 => {
                let mut all = vec![0u8; r.size as usize];
                let mut h = r;
                h.read_exact(&mut all).ok()?;
                identify_exe(&all)
            }
            _ => identify_disc(&mut open_iso(r)?),
        }
    }));
    match found {
        Ok(Some((ident, enc))) => {
            unsafe {
                put_str(&ident.id, id, id_cap);
                put_str(&ident.title, title, title_cap);
                if let Some(e) = encrypted.as_mut() {
                    *e = enc;
                }
            }
            FbStatus::Ok
        }
        _ => FbStatus::ErrRom,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_destroy(core: *mut FbCore) {
    if !core.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(core) })));
    }
}

/// 480 x 272, 2997/50 fps (59.94 Hz), 48 kHz, one port.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_info(core: *const FbCore) -> FbInfo {
    let info = FbInfo { width: WIDTH as u32, height: HEIGHT as u32, fps_num: FPS.0, fps_den: FPS.1, sample_rate: SAMPLE_RATE, ports: 1 };
    unsafe { with_ref(core, FbInfo::default(), |_| info) }
}

/// v1.1. Constant: base = max = 480 x 272, pixel aspect 1/1, no flags (fixed size).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_display(core: *const FbCore) -> FbDisplay {
    let d = FbDisplay {
        base_width: WIDTH as u32,
        base_height: HEIGHT as u32,
        max_width: WIDTH as u32,
        max_height: HEIGHT as u32,
        tv_par_num: 1,
        tv_par_den: 1,
        flags: 0,
    };
    unsafe { with_ref(core, FbDisplay::default(), |_| d) }
}

/// v1.1. Always 480 x 272; a NULL or poisoned core writes 0 x 0. NULL pointers are skipped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_frame_size(core: *const FbCore, width: *mut u32, height: *mut u32) {
    let (w, h) = unsafe { with_ref(core, (0, 0), |_| (WIDTH as u32, HEIGHT as u32)) };
    if let Some(p) = unsafe { width.as_mut() } {
        *p = w;
    }
    if let Some(p) = unsafe { height.as_mut() } {
        *p = h;
    }
}

/// Power cycle: the same game boots again; the buttons, the nub and the stick folder stay (a
/// folder set since the first frame takes effect now).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_reset(core: *mut FbCore) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    unsafe {
        with_mut(core, dead, |c| {
            c.reset();
            FbStatus::Ok
        })
    }
}

/// Runs to the next vblank. A game that exited keeps its last picture (still `FB_OK`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_run_frame(core: *mut FbCore) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    unsafe {
        with_mut(core, dead, |c| {
            c.run_frame();
            FbStatus::Ok
        })
    }
}

/// The frame, RGBA8888, 480 x 272, row stride 1920, A = 255. The pointer is the same for the
/// core's lifetime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_framebuffer(core: *const FbCore) -> *const u8 {
    unsafe { with_ref(core, std::ptr::null(), |c| c.rgba.as_ptr()) }
}

/// Stereo frames at 48 kHz, interleaved L, R.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_audio_read(core: *mut FbCore, out: *mut i16, max_frames: usize) -> usize {
    if out.is_null() || max_frames == 0 {
        return 0;
    }
    unsafe {
        with_mut(core, 0, |c| {
            let n = max_frames.min(c.audio.len());
            let dst = std::slice::from_raw_parts_mut(out.cast::<[i16; 2]>(), n);
            for (d, s) in dst.iter_mut().zip(c.audio.drain(..n)) {
                *d = s;
            }
            n
        })
    }
}

/// Port 0, by position: A Circle, B Cross, Select, Start, Right, Left, Up, Down, R, L,
/// X Triangle, Y Square; bits 12 and up are ignored. A host input: kept across reset and state
/// load.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_set_input(core: *mut FbCore, port: u32, mask: u32) {
    if port != 0 {
        return;
    }
    unsafe {
        with_mut(core, (), |c| {
            c.mask = mask;
            c.apply_host_inputs();
        })
    }
}

/// v1.3. Port 0's axes: left X, left Y (the nub; -32768..32767, 0 = centre, Y positive down);
/// right X and Y are ignored. Values past `count` are left as they were. A host input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_set_axes(core: *mut FbCore, port: u32, axes: *const i16, count: u32) {
    if port != 0 || axes.is_null() || count == 0 {
        return;
    }
    let values = unsafe { std::slice::from_raw_parts(axes, count.min(2) as usize) };
    unsafe {
        with_mut(core, (), |c| {
            c.axes[..values.len()].copy_from_slice(values);
            c.apply_host_inputs();
        })
    }
}

/// v1.6. The host folder that is ms0:/ (UTF-8 path; it must exist), or NULL / "" for no stick.
/// A power-on setting: before the first frame it applies at once, after that at the next reset.
/// It survives reset and state load. A folder that does not exist is `FB_ERR_ARG` and changes
/// nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_set_memstick(core: *mut FbCore, dir_utf8: *const c_char) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    let dir = if dir_utf8.is_null() {
        None
    } else {
        match unsafe { CStr::from_ptr(dir_utf8) }.to_str() {
            Ok("") => None,
            Ok(s) => Some(PathBuf::from(s)),
            Err(_) => return unsafe { bad_arg(core) },
        }
    };
    if dir.as_ref().is_some_and(|d| !d.is_dir()) {
        return unsafe { bad_arg(core) };
    }
    unsafe {
        with_mut(core, dead, |c| {
            c.stick = dir;
            if !c.ran {
                c.psp.kernel.io.ms_root = c.stick.clone();
            }
            FbStatus::Ok
        })
    }
}

/// v1.6. Successful writes the game made to the stick since `create`: monotonic, never reset.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_memstick_writes(core: *const FbCore) -> u64 {
    unsafe { with_ref(core, 0, |c| c.writes()) }
}

/// v1.6. The game's key (docs/ffi-v1.6.md part 2, item 3), snprintf style.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_game_id(core: *const FbCore, out: *mut c_char, cap: usize) -> usize {
    let id = unsafe { with_ref(core, String::new(), |c| c.ident.id.clone()) };
    unsafe { put_str(&id, out, cap) }
}

/// v1.6. The game's title (PARAM.SFO's TITLE; a bare ELF's module name), UTF-8, snprintf style.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_title(core: *const FbCore, out: *mut c_char, cap: usize) -> usize {
    let t = unsafe { with_ref(core, String::new(), |c| c.ident.title.clone()) };
    unsafe { put_str(&t, out, cap) }
}

/// No battery save: a PSP game saves to the memory stick (docs/ffi-v1.6.md). Always 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_sram_size(core: *const FbCore) -> usize {
    unsafe { with_ref(core, 0, |_| 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_sram_read(_core: *const FbCore, _out: *mut u8, _cap: usize) -> usize {
    0
}

/// `FB_ERR_SAVE`: there is no save blob (NULL core: `FB_ERR_ARG`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_sram_write(core: *mut FbCore, _data: *const u8, _len: usize) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    unsafe { with_ref(core, dead, |_| FbStatus::ErrSave) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_sram_dirty(_core: *const FbCore) -> bool {
    false
}

/// Kumquat's own versioned state (magic `KMQF`, version, the game's identity, then the core's
/// KQST state): the machine only, about 36 MB. Free it with `fb_kumquat_buffer_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_state_save(core: *mut FbCore, out: *mut *mut u8, out_len: *mut usize) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    if out.is_null() || out_len.is_null() {
        return unsafe { bad_arg(core) };
    }
    unsafe {
        with_mut(core, dead, |c| {
            let buf = c.state_save().into_boxed_slice();
            *out_len = buf.len();
            *out = Box::into_raw(buf).cast::<u8>();
            FbStatus::Ok
        })
    }
}

/// See `fb_kumquat_state_save`. A state of another game, version or build, or garbage, or one
/// whose open stick files have gone, is `FB_ERR_STATE` and changes nothing. The host settings
/// are re-applied.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_state_load(core: *mut FbCore, data: *const u8, len: usize) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    let Some(data) = (unsafe { bytes(data, len) }) else {
        return unsafe { bad_arg(core) };
    };
    unsafe { with_mut(core, dead, |c| c.load_state(data)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_kumquat_buffer_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_match_core_abi() {
        use std::mem::{align_of, size_of};
        assert_eq!((size_of::<FbInfo>(), align_of::<FbInfo>()), (24, 4));
        assert_eq!((size_of::<FbDisplay>(), align_of::<FbDisplay>()), (28, 4));
        assert_eq!(size_of::<FbStatus>(), 4);
        assert_eq!(FbDisplayFlags::DisplayVariableSize as u32, 1);
    }

    #[test]
    fn masks_map_by_position() {
        assert_eq!(ctrl_buttons(1), 0x2000, "A is Circle");
        assert_eq!(ctrl_buttons(2), 0x4000, "B is Cross");
        assert_eq!(ctrl_buttons(1 << 10), 0x1000, "X is Triangle");
        assert_eq!(ctrl_buttons(1 << 11), 0x8000, "Y is Square");
        assert_eq!(ctrl_buttons(0xFFF).count_ones(), 12);
        assert_eq!(ctrl_buttons(0xFFFF_F000), 0, "bits 12 and up are ignored");
    }

    #[test]
    fn axes_map_to_nub_bytes() {
        assert_eq!((axis_byte(-32768), axis_byte(0), axis_byte(32767)), (0x00, 0x80, 0xFF));
    }

    #[test]
    fn fps_is_the_kernels_vblank() {
        // VBLANK_PS ps per frame: 1e12 / VBLANK_PS = 59.94 Hz = 2997 / 50.
        let hz = 1e12 / kumquat_core::kernel::VBLANK_PS as f64;
        assert!((hz - FPS.0 as f64 / FPS.1 as f64).abs() < 1e-6, "{hz}");
    }

    #[test]
    fn game_ids() {
        assert_eq!(game_id(None, b"x"), format!("psp-{:016x}", fnv1a(b"x")));
        use kumquat_core::image::sfo::Value;
        let sfo = |id: &str| Sfo { entries: vec![("DISC_ID".into(), Value::Str(id.into()))] };
        assert_eq!(game_id(Some(&sfo("ULUS10002")), b"x"), "ulus10002");
        assert!(game_id(Some(&sfo("HOMEBREW1")), b"x").starts_with("psp-"));
        assert!(game_id(Some(&sfo("UCJS10041")), b"x").starts_with("psp-"), "pspsdk's default");
    }

    #[test]
    fn put_str_is_snprintf() {
        let mut buf = [0x55 as c_char; 4];
        assert_eq!(unsafe { put_str("kumquat", buf.as_mut_ptr(), 4) }, 7);
        assert_eq!(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_bytes(), b"kum");
        assert_eq!(unsafe { put_str("kumquat", std::ptr::null_mut(), 0) }, 7);
        // Never splits a UTF-8 character.
        assert_eq!(unsafe { put_str("aé", buf.as_mut_ptr(), 3) }, 3);
        assert_eq!(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_bytes(), b"a");
    }
}
