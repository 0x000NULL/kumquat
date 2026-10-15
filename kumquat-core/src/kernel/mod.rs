//! The HLE kernel. No firmware runs: every function a game imports is Kumquat's own Rust,
//! found by NID (the SHA-1 of its name, [`nid`]). Each library is a table of [`Func`]s in its
//! own file; docs/HLE.md lists them with their status.
//!
//! How a call works: the loader patches each import stub to `jr ra; syscall CODE`, CODE being
//! the import's index in [`Kernel::imports`] plus [`IMPORT_BASE`]. The CPU stops on the
//! `syscall` with `pc` already at the caller's return address; [`Kernel::syscall`] runs the
//! function against a [`Ctx`] (arguments in a0-a3, t0-t3; results in v0, v1) and then switches
//! threads if the call asked for it. Codes from [`INTERNAL_BASE`] up are the kernel's own
//! trampolines (a thread's return address, a callback's return).
//!
//! Time is in picoseconds ([`Kernel::now`]); the CPU retires one instruction per cycle at the
//! clock the game set (222 MHz at boot). Idle detection is structural: when no thread is ready
//! the run loop jumps straight to the next event, so a thread waiting on vblank or a semaphore
//! costs no emulated instructions.

pub mod atrac;
pub mod audio;
pub mod ctrl;
pub mod display;
pub mod errors;
pub mod ge;
pub mod intr;
pub mod io;
pub mod loader;
pub mod misc;
pub mod modmgr;
pub mod mpeg;
pub mod msgpipe;
pub mod mutex;
pub mod nid;
pub mod pool;
pub mod psmf;
pub mod rtc;
pub mod sas;
pub mod savedata;
pub mod sync;
pub mod sysmem;
pub mod thread;
pub mod umd;

use crate::cpu::{Cpu, Fault, reg};
use crate::mem::Memory;
use std::collections::{BTreeMap, HashMap};

/// The `syscall` code of the first import.
pub const IMPORT_BASE: u32 = 0x1000;
/// Codes from here up are kernel trampolines.
pub const INTERNAL_BASE: u32 = 0xF_0000;
/// A thread's entry returned (its return address points here).
pub const SYS_THREAD_RETURN: u32 = INTERNAL_BASE;
/// A callback returned.
pub const SYS_CALLBACK_RETURN: u32 = INTERNAL_BASE + 1;
/// An interrupt handler returned.
pub const SYS_INTR_RETURN: u32 = INTERNAL_BASE + 2;
/// A guest function called from HLE code returned (thread::call_guest).
pub const SYS_GUEST_RETURN: u32 = INTERNAL_BASE + 3;

/// The kernel's own code page in kernel RAM: trampolines user code returns into (8 bytes each).
pub const TRAMPOLINES: u32 = 0x0800_0000;
pub const THREAD_RETURN_ADDR: u32 = TRAMPOLINES;
pub const CALLBACK_RETURN_ADDR: u32 = TRAMPOLINES + 8;
pub const INTR_RETURN_ADDR: u32 = TRAMPOLINES + 16;
pub const GUEST_RETURN_ADDR: u32 = TRAMPOLINES + 24;
/// The interrupt handlers' stack, 64 KB of kernel RAM below this.
pub const INTR_STACK_TOP: u32 = 0x0802_0000;

/// One HLE function: its SDK name (its NID is computed from it), how many arguments a trace
/// prints, and the Rust that runs it.
pub struct Func {
    pub name: &'static str,
    pub args: u8,
    pub f: fn(&mut Ctx),
}

/// A library: the name games import it by, and its functions.
pub struct Library {
    pub name: &'static str,
    pub funcs: &'static [Func],
}

/// `func!(sceIoWrite, 3)`: a [`Func`] for the Rust function of the same name.
#[macro_export]
macro_rules! func {
    ($name:ident, $args:expr) => {
        $crate::kernel::Func { name: stringify!($name), args: $args, f: $name }
    };
}

static LIBRARIES: &[&Library] = &[
    &thread::THREADMAN,
    &sync::THREADMAN_SYNC,
    &pool::THREADMAN_POOL,
    &mutex::THREADMAN_MUTEX,
    &msgpipe::THREADMAN_MSGPIPE,
    &mpeg::MPEG,
    &psmf::PSMF,
    &intr::INTR,
    &misc::SUSPEND,
    &misc::IMPOSE,
    &rtc::RTC,
    &atrac::ATRAC,
    &sysmem::SYSMEM,
    &io::IOFILEMGR,
    &io::STDIO,
    &display::DISPLAY,
    &ge::GE,
    &misc::LOADEXEC,
    &misc::UTILS,
    &misc::UTILITY,
    &misc::POWER,
    &misc::DMAC,
    &misc::KERNEL_LIBRARY,
    &umd::UMD,
    &modmgr::MODMGR,
    &audio::AUDIO,
    &sas::SAS,
    &ctrl::CTRL,
];

/// Every library Kumquat implements.
pub fn libraries() -> &'static [&'static Library] {
    LIBRARIES
}

/// One import as the loader linked it.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Import {
    pub lib: String,
    pub nid: u32,
    /// The function, as (library index, function index), or None if Kumquat lacks it.
    pub func: Option<(usize, usize)>,
}

/// What HLE functions see: the CPU (arguments and results), memory and the kernel.
pub struct Ctx<'a> {
    pub cpu: &'a mut Cpu,
    pub mem: &'a mut Memory,
    pub k: &'a mut Kernel,
}

const ARG_REGS: [usize; 8] = [reg::A0, reg::A1, reg::A2, reg::A3, reg::T0, reg::T1, reg::T2, reg::T3];

impl Ctx<'_> {
    /// Argument `i` (0-7).
    #[inline]
    pub fn arg(&self, i: usize) -> u32 {
        self.cpu.r[ARG_REGS[i]]
    }

    /// A 64-bit argument in an even/odd register pair starting at argument `i` (even).
    pub fn arg64(&self, i: usize) -> u64 {
        self.arg(i) as u64 | (self.arg(i + 1) as u64) << 32
    }

    #[inline]
    pub fn ret(&mut self, v: u32) {
        self.cpu.r[reg::V0] = v;
    }

    pub fn ret64(&mut self, v: u64) {
        self.cpu.r[reg::V0] = v as u32;
        self.cpu.r[reg::V1] = (v >> 32) as u32;
    }

    /// A string argument.
    pub fn str_arg(&self, i: usize) -> String {
        self.mem.cstr(self.arg(i), 1024)
    }
}

/// Why the game stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Exit {
    /// sceKernelExitGame (or the last thread ended).
    Game,
    /// The CPU faulted.
    Fault(Fault),
    /// An unrecoverable kernel condition (named).
    Kernel(String),
}

#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Kernel {
    /// Picoseconds since boot.
    pub now: u64,
    /// The CPU clock, as picoseconds per cycle.
    pub ps_per_cycle: u64,
    pub cpu_mhz: u32,
    pub bus_mhz: u32,
    pub threads: thread::Threads,
    pub objects: BTreeMap<u32, thread::Object>,
    next_uid: u32,
    pub sysmem: sysmem::SysMem,
    pub io: io::Io,
    pub display: display::Display,
    /// Everything written to stdout and stderr.
    pub tty: String,
    /// Also print the TTY to the host's stdout as it comes.
    pub echo_tty: bool,
    /// `--trace-hle`: every call with its arguments and result.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub trace: Option<Vec<String>>,
    pub imports: Vec<Import>,
    #[cfg_attr(feature = "savestate", serde(skip))]
    nid_index: HashMap<u32, (usize, usize)>,
    /// Calls to functions Kumquat lacks: "Library::0xNID" -> count.
    pub missing: BTreeMap<String, u64>,
    pub exit: Option<Exit>,
    /// The running call asked for a thread switch.
    pub resched: bool,
    pub modules: Vec<loader::Module>,
    /// Vblanks so far, and when the next one is.
    pub vblanks: u64,
    /// The savedata utility's status (sceUtilitySavedataGetStatus).
    pub savedata_status: u32,
    /// The on-screen keyboard's status (sceUtilityOskGetStatus).
    pub osk_status: u32,
    /// The vblank count when it entered that status.
    pub osk_since: u64,
    /// The params of the keyboard running now (its results are written when it finishes).
    pub osk_params: u32,
    /// The message dialog's status (sceUtilityMsgDialogGetStatus).
    pub msg_status: u32,
    /// sceMpeg's rings and handles.
    pub mpeg: mpeg::Mpeg,
    pub psmf: psmf::Psmfs,
    pub next_vblank: u64,
    /// The pad as the frontend or an input script holds it now (sceCtrl's bits), and the nub.
    pub buttons: u32,
    pub analog: (u8, u8),
    pub ctrl: ctrl::Ctrl,
    /// The UMD drive's state (sceUmdGetDriveStat bits) and its registered callback.
    pub umd_stat: u32,
    pub umd_callback: Option<u32>,
    /// sceKernelCpuSuspendIntr's flag (no guest interrupts run, so it is only bookkeeping).
    pub intr_enabled: bool,
    pub audio: audio::Audio,
    /// Sub-interrupt handlers the game registered, by (interrupt, sub-interrupt).
    pub subintr: BTreeMap<(u32, u32), intr::SubIntr>,
    pub intr: intr::IntrState,
    /// The graphics engine and its display-list queue.
    pub ge: crate::ge::Ge,
    pub gq: ge::GeQueue,
    /// sceAtrac contexts by id (silent until M5).
    pub atrac: Vec<Option<atrac::Atrac>>,
}

/// A vblank every 1/59.94 s.
pub const VBLANK_PS: u64 = 16_683_350_016;

impl Default for Kernel {
    fn default() -> Kernel {
        Kernel::new()
    }
}

impl Kernel {
    /// After a state load into `self`: takes the host's side from `old`, the kernel that was
    /// running (the UMD image, the memory stick folder, the NID table, tracing, the GE's
    /// threads), relinks the imports by NID (so a state does not depend on the order of
    /// Kumquat's tables), and makes the decoders a state does not carry.
    #[cfg(feature = "savestate")]
    pub fn adopt_host(&mut self, old: &mut Kernel) {
        self.io.umd = old.io.umd.take();
        self.io.ms_root = old.io.ms_root.clone();
        self.io.ms_writes = old.io.ms_writes;
        self.nid_index = std::mem::take(&mut old.nid_index);
        self.trace = old.trace.take();
        self.echo_tty = old.echo_tty;
        self.ge.adopt_host(&mut old.ge);
        for imp in &mut self.imports {
            imp.func = self.nid_index.get(&imp.nid).copied();
        }
        for a in self.atrac.iter_mut().flatten() {
            if a.loaded {
                a.dec = Some(a.new_decoder());
            }
        }
    }

    pub fn new() -> Kernel {
        let mut nid_index = HashMap::new();
        for (li, lib) in libraries().iter().enumerate() {
            for (fi, f) in lib.funcs.iter().enumerate() {
                let prev = nid_index.insert(nid::nid(f.name), (li, fi));
                debug_assert!(prev.is_none(), "NID collision at {}", f.name);
            }
        }
        let mut k = Kernel {
            now: 0,
            ps_per_cycle: 0,
            cpu_mhz: 0,
            bus_mhz: 111,
            threads: thread::Threads::default(),
            objects: BTreeMap::new(),
            next_uid: 0x0010_0001,
            sysmem: sysmem::SysMem::new(),
            io: io::Io::default(),
            display: display::Display::default(),
            tty: String::new(),
            echo_tty: false,
            trace: None,
            imports: Vec::new(),
            nid_index,
            missing: BTreeMap::new(),
            exit: None,
            resched: false,
            modules: Vec::new(),
            vblanks: 0,
            savedata_status: 0,
            osk_status: 0,
            osk_since: 0,
            osk_params: 0,
            msg_status: 0,
            mpeg: mpeg::Mpeg::default(),
            psmf: psmf::Psmfs::default(),
            next_vblank: VBLANK_PS,
            buttons: 0,
            analog: (128, 128),
            ctrl: ctrl::Ctrl::default(),
            umd_stat: umd::STAT_PRESENT | umd::STAT_INITED,
            umd_callback: None,
            intr_enabled: true,
            subintr: BTreeMap::new(),
            intr: Default::default(),
            ge: Default::default(),
            gq: Default::default(),
            atrac: Vec::new(),
            audio: audio::Audio::default(),
        };
        k.set_cpu_clock(222);
        k
    }

    pub fn set_cpu_clock(&mut self, mhz: u32) {
        let mhz = mhz.clamp(1, 333);
        self.cpu_mhz = mhz;
        self.ps_per_cycle = 1_000_000 / mhz as u64;
    }

    /// Microseconds since boot (the system time games read).
    pub fn now_us(&self) -> u64 {
        self.now / 1_000_000
    }

    /// A fresh UID (odd, increasing: they look like handles, never like small integers).
    pub fn new_uid(&mut self) -> u32 {
        let u = self.next_uid;
        self.next_uid += 2;
        u
    }

    /// Writes the kernel's trampolines into kernel RAM.
    pub fn install(&mut self, mem: &mut Memory) {
        let syscall = |code: u32| (code << 6) | 0x0C;
        mem.write32(THREAD_RETURN_ADDR, syscall(SYS_THREAD_RETURN));
        mem.write32(THREAD_RETURN_ADDR + 4, 0);
        mem.write32(CALLBACK_RETURN_ADDR, syscall(SYS_CALLBACK_RETURN));
        mem.write32(CALLBACK_RETURN_ADDR + 4, 0);
        mem.write32(INTR_RETURN_ADDR, syscall(SYS_INTR_RETURN));
        mem.write32(INTR_RETURN_ADDR + 4, 0);
        mem.write32(GUEST_RETURN_ADDR, syscall(SYS_GUEST_RETURN));
        mem.write32(GUEST_RETURN_ADDR + 4, 0);
    }

    /// Links an import: returns its syscall code.
    pub fn link(&mut self, lib: &str, nid: u32) -> u32 {
        let func = self.nid_index.get(&nid).copied().filter(|&(li, _)| libraries()[li].name == lib).or_else(|| {
            // The same function can be exported under a second library name (ForUser and
            // ForKernel twins, renamed libraries); a NID match in another library counts.
            self.nid_index.get(&nid).copied()
        });
        if let Some(i) = self.imports.iter().position(|im| im.lib == lib && im.nid == nid) {
            return IMPORT_BASE + i as u32;
        }
        self.imports.push(Import { lib: lib.to_string(), nid, func });
        IMPORT_BASE + self.imports.len() as u32 - 1
    }

    /// The name of import `code`, for traces.
    pub fn import_name(&self, code: u32) -> String {
        match self.imports.get(code.wrapping_sub(IMPORT_BASE) as usize) {
            Some(Import { func: Some((li, fi)), .. }) => libraries()[*li].funcs[*fi].name.to_string(),
            Some(im) => format!("{}::{:#010x}", im.lib, im.nid),
            None => format!("syscall {code:#x}"),
        }
    }

    /// Runs the call behind `syscall code`, then switches threads if it asked to.
    pub fn syscall(&mut self, cpu: &mut Cpu, mem: &mut Memory, code: u32) {
        if code >= INTERNAL_BASE {
            self.internal(cpu, mem, code);
        } else {
            let idx = code.wrapping_sub(IMPORT_BASE) as usize;
            match self.imports.get(idx).map(|i| i.func) {
                Some(Some((li, fi))) => {
                    let func = &libraries()[li].funcs[fi];
                    let args: Option<Vec<u32>> =
                        self.trace.as_ref().map(|_| ARG_REGS[..func.args as usize].iter().map(|&r| cpu.r[r]).collect());
                    let caller = cpu.r[reg::RA];
                    (func.f)(&mut Ctx { cpu, mem, k: self });
                    if let (Some(t), Some(args)) = (self.trace.as_mut(), args) {
                        let a: Vec<String> = args.iter().map(|v| format!("{v:#x}")).collect();
                        t.push(format!("[{:08x}] {}({}) = {:#x}", caller, func.name, a.join(", "), cpu.r[reg::V0]));
                    }
                }
                Some(None) => {
                    let im = &self.imports[idx];
                    let name = format!("{}::{:#010x}", im.lib, im.nid);
                    if let Some(t) = self.trace.as_mut() {
                        // The arguments are unknown: show a0-a3.
                        let (a0, a1, a2, a3) = (cpu.r[reg::A0], cpu.r[reg::A1], cpu.r[reg::A2], cpu.r[reg::A3]);
                        t.push(format!("[{:08x}] {name}(missing; a0-a3 {a0:#x}, {a1:#x}, {a2:#x}, {a3:#x}) = 0", cpu.r[reg::RA]));
                    }
                    *self.missing.entry(name).or_default() += 1;
                    cpu.r[reg::V0] = 0;
                }
                None => {
                    self.exit = Some(Exit::Kernel(format!("unknown syscall {code:#x} at {:08x}", cpu.pc)));
                }
            }
        }
        // No thread switch inside an interrupt handler: the flag waits for its return.
        if self.resched && !self.intr.active {
            self.resched = false;
            self.reschedule(cpu);
        }
    }

    fn internal(&mut self, cpu: &mut Cpu, mem: &mut Memory, code: u32) {
        match code {
            SYS_THREAD_RETURN => {
                let status = cpu.r[reg::V0];
                thread::exit_current(&mut Ctx { cpu, mem, k: self }, status, false);
            }
            SYS_CALLBACK_RETURN => thread::callback_return(&mut Ctx { cpu, mem, k: self }),
            SYS_INTR_RETURN => intr::intr_return(&mut Ctx { cpu, mem, k: self }),
            SYS_GUEST_RETURN => thread::guest_return(&mut Ctx { cpu, mem, k: self }),
            _ => self.exit = Some(Exit::Kernel(format!("unknown kernel trampoline {code:#x}"))),
        }
    }

    /// Calls a function by name with the given arguments, outside any thread's code: for
    /// tests that poke one module in isolation. Returns v0.
    pub fn call(&mut self, cpu: &mut Cpu, mem: &mut Memory, name: &str, args: &[u32]) -> u32 {
        let (li, fi) = self.nid_index[&nid::nid(name)];
        for (i, a) in args.iter().enumerate() {
            cpu.r[ARG_REGS[i]] = *a;
        }
        (libraries()[li].funcs[fi].f)(&mut Ctx { cpu, mem, k: self });
        cpu.r[reg::V0]
    }

    /// Switches to the thread that should run now (or to none, when all wait).
    pub fn reschedule(&mut self, cpu: &mut Cpu) {
        let next = self.threads.pick();
        if next == self.threads.current {
            return;
        }
        if let Some(cur) = self.threads.current
            && let Some(t) = self.threads.get_mut(cur)
        {
            t.ctx.save(cpu);
            if t.status == thread::Status::Running {
                t.status = thread::Status::Ready;
            }
        }
        cpu.ll = false;
        self.threads.current = next;
        if let Some(n) = next
            && let Some(t) = self.threads.get_mut(n)
        {
            t.ctx.load(cpu);
            t.status = thread::Status::Running;
        }
    }

    /// The time of the next event (vblank or a timed wakeup).
    pub fn next_event(&self) -> u64 {
        self.next_vblank.min(self.threads.next_timeout())
    }

    /// Handles everything due at `now`. Returns true if a vblank happened.
    pub fn events(&mut self, cpu: &mut Cpu, mem: &mut Memory) -> bool {
        let mut vblank = false;
        if self.now >= self.next_vblank {
            self.next_vblank += VBLANK_PS;
            self.vblanks += 1;
            self.display.vblank(mem);
            self.threads.wake_vblank();
            ctrl::sample(&mut Ctx { cpu, mem, k: self });
            intr::vblank(&mut Ctx { cpu, mem, k: self });
            vblank = true;
        }
        self.threads.wake_timeouts(self.now, mem);
        if !self.intr.active {
            self.reschedule(cpu);
        } else {
            self.resched = true;
        }
        vblank
    }
}
