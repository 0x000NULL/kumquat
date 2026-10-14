//! Kumquat's core: a PlayStation Portable emulator with an HLE kernel. No firmware, ever: the
//! kernel and every system module a game imports are Kumquat's own code, found by NID.
//!
//! [`Psp`] is the machine: an Allegrex ([`cpu`]), memory ([`mem`]) and the kernel
//! ([`kernel`]). Boot it from a UMD image, a PBP or an ELF/PRX, then call [`Psp::run_frame`]
//! once per vblank and read [`Psp::picture`].

pub mod codec;
pub mod cpu;
pub mod elf;
pub mod ge;
pub mod image;
pub mod kernel;
pub mod mem;
#[cfg(feature = "savestate")]
pub mod state;

use cpu::{Cpu, Stop};
use image::iso9660::Iso;
use image::pbp::{self, Pbp};
use image::sfo::Sfo;
use kernel::loader::{LoadError, start_module};
use kernel::{Ctx, Exit, Kernel};
use mem::Memory;

pub use kernel::display::{HEIGHT, WIDTH};

#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Psp {
    pub cpu: Cpu,
    pub mem: Memory,
    pub kernel: Kernel,
    /// The game's PARAM.SFO, when it has one.
    pub sfo: Option<Sfo>,
}

#[derive(Debug)]
pub enum BootError {
    /// The only executable is encrypted (`~PSP`). Kumquat never decrypts; the title and the
    /// header are reported in COMPAT.
    Encrypted {
        path: String,
        header: Vec<u8>,
    },
    /// No executable where the PSP looks for one.
    NoExecutable,
    Load(LoadError),
    BadImage(&'static str),
    /// module_start could not be started (a kernel error code).
    Start(u32),
}

impl std::fmt::Display for BootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BootError::Encrypted { path, header } => {
                let h: String = header.iter().take(16).map(|b| format!("{b:02x}")).collect();
                write!(f, "{path} is encrypted (~PSP header {h}); only a plain BOOT.BIN can boot")
            }
            BootError::NoExecutable => write!(f, "no executable (PSP_GAME/SYSDIR/BOOT.BIN or EBOOT.BIN)"),
            BootError::Load(e) => write!(f, "load failed: {e}"),
            BootError::BadImage(w) => write!(f, "bad image: {w}"),
            BootError::Start(e) => write!(f, "module_start failed: {e:#010x}"),
        }
    }
}

impl From<LoadError> for BootError {
    fn from(e: LoadError) -> Self {
        BootError::Load(e)
    }
}

impl Default for Psp {
    fn default() -> Self {
        Self::new()
    }
}

/// The UMD's boot executable: a non-empty plain BOOT.BIN, else a plain EBOOT.BIN. Returns the
/// bytes and the path module_start is given (always EBOOT.BIN, as on hardware).
pub fn umd_executable(iso: &mut Iso) -> Result<(Vec<u8>, String), BootError> {
    const BOOT: &str = "/PSP_GAME/SYSDIR/BOOT.BIN";
    const EBOOT: &str = "/PSP_GAME/SYSDIR/EBOOT.BIN";
    let path = format!("disc0:{EBOOT}");
    if let Some(b) = iso.read_file(BOOT)
        && !b.is_empty()
        && b.iter().any(|&x| x != 0)
        && !b.starts_with(b"~PSP")
    {
        return Ok((b, path));
    }
    match iso.read_file(EBOOT) {
        Some(e) if e.starts_with(b"~PSP") => Err(BootError::Encrypted { path, header: e[..e.len().min(0x150)].to_vec() }),
        Some(e) if !e.is_empty() => Ok((e, path)),
        _ => Err(BootError::NoExecutable),
    }
}

/// A save state: this magic, the format version (little-endian), then the machine (bincode).
#[cfg(feature = "savestate")]
pub const STATE_MAGIC: [u8; 4] = *b"KQST";
/// Bumped whenever the state's layout changes; a state of another version does not load.
#[cfg(feature = "savestate")]
pub const STATE_VERSION: u32 = 1;

#[cfg(feature = "savestate")]
impl Psp {
    /// The machine's state. The UMD image and the memory stick are not part of it:
    /// [`Psp::load_state`] keeps the ones in use (the same game; saves on the stick are never
    /// rolled back). Decoders and the CPU's block cache are rebuilt.
    pub fn save_state(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(40 << 20);
        out.extend_from_slice(&STATE_MAGIC);
        out.extend_from_slice(&STATE_VERSION.to_le_bytes());
        bincode::serialize_into(&mut out, self).expect("a Psp always serializes");
        out
    }

    /// Restores a [`Psp::save_state`] state. On an error the running machine is untouched.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), String> {
        if data.len() < 8 || data[..4] != STATE_MAGIC {
            return Err("not a Kumquat save state".into());
        }
        let version = u32::from_le_bytes(data[4..8].try_into().unwrap());
        if version != STATE_VERSION {
            return Err(format!("save state version {version}, this build reads {STATE_VERSION}"));
        }
        let mut new: Psp = bincode::deserialize(&data[8..]).map_err(|e| e.to_string())?;
        new.kernel.io.reopen(self.kernel.io.ms_root.as_deref())?;
        new.cpu.set_cached(self.cpu.blocks.is_some());
        new.kernel.adopt_host(&mut self.kernel);
        new.mem.touch_all();
        *self = new;
        Ok(())
    }
}

impl Psp {
    pub fn new() -> Psp {
        let mut psp = Psp { cpu: Cpu::default(), mem: Memory::new(), kernel: Kernel::new(), sfo: None };
        // The cached interpreter, unless KUMQUAT_CPU=plain asks for the reference.
        psp.cpu.set_cached(std::env::var("KUMQUAT_CPU").map_or(true, |v| v != "plain"));
        psp.kernel.install(&mut psp.mem);
        psp.kernel.reserve_low();
        psp
    }

    /// Boots an ELF or PRX. `path` is what module_start receives (and sets the current
    /// directory), e.g. "ms0:/PSP/GAME/HELLO/EBOOT.PBP".
    pub fn boot_elf(&mut self, data: &[u8], path: &str) -> Result<(), BootError> {
        let m = self.kernel.load_module(&mut self.mem, data, path)?;
        self.kernel.io.cwd = path.rsplit_once('/').map_or(path.to_string(), |(d, _)| d.to_string());
        let mut args = path.as_bytes().to_vec();
        args.push(0);
        let mut c = Ctx { cpu: &mut self.cpu, mem: &mut self.mem, k: &mut self.kernel };
        start_module(&mut c, &m, &args).map_err(BootError::Start)?;
        self.kernel.modules.push(m);
        self.kernel.reschedule(&mut self.cpu);
        Ok(())
    }

    /// Boots a PBP (homebrew and PSN titles; DRM-free only).
    pub fn boot_pbp(&mut self, data: Vec<u8>, path: &str) -> Result<(), BootError> {
        let p = Pbp::parse(data).map_err(|_| BootError::BadImage("not a PBP"))?;
        self.sfo = Sfo::parse(p.part(pbp::PARAM_SFO)).ok();
        let exe = p.part(pbp::DATA_PSP);
        if exe.starts_with(b"~PSP") {
            return Err(BootError::Encrypted { path: path.to_string(), header: exe[..exe.len().min(0x150)].to_vec() });
        }
        if exe.is_empty() {
            return Err(BootError::NoExecutable);
        }
        self.boot_elf(exe, path)
    }

    /// Boots a UMD image: its file system becomes disc0: / umd0:.
    pub fn boot_umd(&mut self, mut iso: Iso) -> Result<(), BootError> {
        self.sfo = iso.read_file("/PSP_GAME/PARAM.SFO").and_then(|b| Sfo::parse(&b).ok());
        let (exe, path) = umd_executable(&mut iso)?;
        self.kernel.io.umd = Some(iso);
        self.boot_elf(&exe, &path)
    }

    /// Runs until the next vblank (or until the game exits).
    pub fn run_frame(&mut self) {
        self.kernel.ge.budget = ge::FRAME_COMMANDS;
        let start = self.kernel.vblanks;
        while self.kernel.vblanks == start && self.kernel.exit.is_none() {
            let next = self.kernel.next_event();
            if self.kernel.now >= next {
                self.kernel.events(&mut self.cpu, &mut self.mem);
                continue;
            }
            if self.kernel.threads.current.is_none() && !self.kernel.intr.active {
                // Every thread waits: idle until the next event.
                self.kernel.now = next;
                continue;
            }
            let ps = self.kernel.ps_per_cycle;
            let budget = ((next - self.kernel.now) / ps).clamp(1, 1 << 20) as u32;
            let before = self.cpu.retired;
            let stop = self.cpu.run(&mut self.mem, budget);
            let ran = (self.cpu.retired - before).max(1);
            self.kernel.now += ran * ps;
            match stop {
                Stop::Budget => {}
                Stop::Syscall(code) => self.kernel.syscall(&mut self.cpu, &mut self.mem, code),
                Stop::Break(code) => {
                    self.kernel.exit = Some(Exit::Kernel(format!("break {code:#x} at {:08x}", self.cpu.pc.wrapping_sub(4))));
                }
                Stop::Fault(f) => self.kernel.exit = Some(Exit::Fault(f)),
            }
        }
    }

    /// The picture on the screen now, RGBA8, 480x272.
    pub fn picture(&self) -> Vec<u8> {
        self.kernel.display.picture(&self.mem)
    }

    /// Everything the game printed to stdout and stderr.
    pub fn tty(&self) -> &str {
        &self.kernel.tty
    }

    pub fn exit(&self) -> Option<&Exit> {
        self.kernel.exit.as_ref()
    }

    /// The game's title, from PARAM.SFO.
    pub fn title(&self) -> Option<&str> {
        self.sfo.as_ref().and_then(|s| s.str("TITLE"))
    }
}
