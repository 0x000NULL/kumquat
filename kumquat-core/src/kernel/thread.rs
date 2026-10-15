//! ThreadManForUser: threads and the scheduler, semaphores, lightweight mutexes, delays, sleep,
//! system time. Behaviour follows the pspsdk headers' descriptions and test programs.
//!
//! Scheduling: the ready thread with the lowest priority number runs; among equals, the one
//! that became ready first. A running thread keeps the CPU until it waits or a thread with a
//! strictly better priority becomes ready (then it goes back to the head of its queue).
#![allow(non_snake_case)]

use super::errors::*;
use super::{Ctx, Library, THREAD_RETURN_ADDR};
use crate::cpu::{Cpu, fpu::Fpu, reg, vfpu::Vfpu};
use crate::func;
use crate::kernel::sysmem::Place;
use crate::mem::Memory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Status {
    Running,
    Ready,
    Waiting,
    Suspended,
    Dormant,
    Dead,
}

impl Status {
    /// The PSP's status bits (pspthreadman.h PspThreadStatus).
    pub fn bits(self) -> u32 {
        match self {
            Status::Running => 1,
            Status::Ready => 2,
            Status::Waiting => 4,
            Status::Suspended => 8,
            Status::Dormant => 16,
            Status::Dead => 32,
        }
    }
}

/// What a waiting thread waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Wait {
    None,
    Delay,
    Sleep,
    Vblank,
    ThreadEnd(u32),
    Sema {
        uid: u32,
        count: i32,
    },
    LwMutex {
        workarea: u32,
        count: i32,
    },
    /// sceKernelLockMutex: until the mutex is handed over with `count`.
    Mutex {
        uid: u32,
        count: i32,
    },
    /// sceKernelReceiveMbx: until a message arrives; `*out` then gets its address.
    Mbx {
        uid: u32,
        out: u32,
    },
    /// sceKernelSendMsgPipe: `done` of `size` bytes at `addr` have gone; `*out` gets the count.
    MsgPipeSend {
        uid: u32,
        addr: u32,
        size: u32,
        done: u32,
        mode: u32,
        out: u32,
    },
    /// sceKernelReceiveMsgPipe: `done` of `size` bytes have arrived at `addr`.
    MsgPipeReceive {
        uid: u32,
        addr: u32,
        size: u32,
        done: u32,
        mode: u32,
        out: u32,
    },
    /// sceUmdWaitDriveStat: until the drive state has any of these bits.
    UmdStat(u32),
    /// An audio channel's previous buffer is still playing.
    Audio,
    /// A synchronous UMD read: the drive is still transferring (v0 already holds the result).
    Io,
    /// sceCtrlReadBuffer: the next sample, then up to `n` samples go to `buf` (inverted for
    /// ReadBufferNegative).
    Ctrl {
        buf: u32,
        n: u32,
        negative: bool,
    },
    /// sceKernelWaitEventFlag: until the pattern matches `want` under `mode`; `*out` then gets
    /// the pattern.
    EventFlag {
        uid: u32,
        want: u32,
        mode: u32,
        out: u32,
    },
    /// sceKernelAllocateVpl: until `size` bytes fit; `*out` then gets the address.
    Vpl {
        uid: u32,
        size: u32,
        out: u32,
    },
    /// sceKernelAllocateFpl: until a block is free; `*out` then gets its address.
    Fpl {
        uid: u32,
        out: u32,
    },
    /// sceKernelStartModule: until the module_start thread ends; then `*status` gets its result
    /// and the caller gets the module's uid.
    ModuleStart {
        thread: u32,
        module: u32,
        status: u32,
    },
}

impl Wait {
    /// pspthreadman.h PspEventWaitType-ish wait types for ReferThreadStatus.
    fn ty(&self) -> u32 {
        match self {
            Wait::None => 0,
            Wait::Sleep => 1,
            Wait::Delay => 2,
            Wait::Sema { .. } => 3,
            Wait::EventFlag { .. } => 4,
            Wait::Mbx { .. } => 5,
            Wait::Mutex { .. } => 12,
            Wait::Vpl { .. } => 6,
            Wait::Fpl { .. } => 7,
            Wait::MsgPipeSend { .. } | Wait::MsgPipeReceive { .. } => 8,
            Wait::ThreadEnd(_) => 9,
            Wait::LwMutex { .. } => 13,
            Wait::Vblank | Wait::Ctrl { .. } => 20,
            Wait::UmdStat(_) => 21,
            Wait::Audio => 22,
            Wait::Io => 23,
            Wait::ModuleStart { .. } => 9,
        }
    }
}

/// A thread's saved registers.
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct ThreadCtx {
    pub r: [u32; 32],
    pub hi: u32,
    pub lo: u32,
    pub pc: u32,
    pub next_pc: u32,
    pub fpu: Fpu,
    pub vfpu: Vfpu,
}

impl ThreadCtx {
    pub fn save(&mut self, cpu: &Cpu) {
        self.r = cpu.r;
        self.hi = cpu.hi;
        self.lo = cpu.lo;
        self.pc = cpu.pc;
        self.next_pc = cpu.next_pc;
        self.fpu = cpu.fpu.clone();
        self.vfpu = cpu.vfpu.clone();
    }

    pub fn load(&self, cpu: &mut Cpu) {
        cpu.r = self.r;
        cpu.hi = self.hi;
        cpu.lo = self.lo;
        cpu.pc = self.pc;
        cpu.next_pc = self.next_pc;
        cpu.fpu = self.fpu.clone();
        cpu.vfpu = self.vfpu.clone();
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Thread {
    pub uid: u32,
    pub name: String,
    pub entry: u32,
    pub init_priority: u32,
    pub priority: u32,
    pub attr: u32,
    pub stack: u32,
    pub stack_size: u32,
    pub stack_block: u32,
    pub gp: u32,
    pub status: Status,
    pub wait: Wait,
    /// When a timed wait ends (ps), and where to write the remaining time (0 = nowhere).
    pub deadline: Option<u64>,
    pub timeout_ptr: u32,
    /// Order among threads of equal priority (smaller = earlier).
    pub seq: u64,
    pub ctx: ThreadCtx,
    pub exit_status: u32,
    pub wakeups: u32,
    /// The thread waits in a *CB call: notified callbacks run on it.
    pub cb_wait: bool,
    /// sceKernelSuspendThread: not scheduled until resumed (Status::Suspended when it would be
    /// ready; a waiting thread keeps waiting and is reported as waiting and suspended).
    #[cfg_attr(feature = "savestate", serde(default))]
    pub suspended: bool,
    /// What a running callback interrupted, innermost last.
    pub saved: Vec<Saved>,
    /// HLE calls waiting for a guest function they called (call_guest), innermost last.
    pub guest: Vec<GuestFrame>,
}

/// How an HLE call carries on when the guest function it called returns (with that function's
/// v0). An enum, not a closure, so a thread's state stays plain data.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Then {
    /// sceMpegRingbufferPut: the ring's read callback returned.
    MpegPut { rb: u32, want: u32, done: u32 },
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct GuestFrame {
    /// The thread inside the HLE call, as it returns to its caller.
    pub ctx: ThreadCtx,
    pub then: Then,
}

/// A thread's state while one of its callbacks runs.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Saved {
    pub ctx: ThreadCtx,
    pub status: Status,
    pub wait: Wait,
    pub deadline: Option<u64>,
    pub timeout_ptr: u32,
    pub cb_wait: bool,
    pub cbid: u32,
}

#[derive(Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Threads {
    pub list: Vec<Thread>,
    pub current: Option<u32>,
    seq: u64,
}

impl Threads {
    pub fn get(&self, uid: u32) -> Option<&Thread> {
        self.list.iter().find(|t| t.uid == uid)
    }

    pub fn get_mut(&mut self, uid: u32) -> Option<&mut Thread> {
        self.list.iter_mut().find(|t| t.uid == uid)
    }

    pub fn current(&self) -> Option<&Thread> {
        self.current.and_then(|u| self.get(u))
    }

    pub fn current_mut(&mut self) -> Option<&mut Thread> {
        self.current.and_then(|u| self.get_mut(u))
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Makes `uid` ready, at the back of its priority's queue.
    pub fn ready(&mut self, uid: u32) {
        let s = self.next_seq();
        if let Some(t) = self.get_mut(uid) {
            t.status = if t.suspended { Status::Suspended } else { Status::Ready };
            t.wait = Wait::None;
            t.deadline = None;
            t.cb_wait = false;
            t.seq = s;
        }
    }

    /// Wakes `uid` from its wait with `result` in v0.
    pub fn wake(&mut self, uid: u32, result: u32) {
        if let Some(t) = self.get_mut(uid) {
            t.ctx.r[reg::V0] = result;
        }
        self.ready(uid);
    }

    /// The thread that should run.
    pub fn pick(&self) -> Option<u32> {
        let best = self.list.iter().filter(|t| matches!(t.status, Status::Ready | Status::Running)).min_by_key(|t| (t.priority, t.seq))?;
        if let Some(cur) = self.current()
            && cur.status == Status::Running
            && cur.priority <= best.priority
        {
            return Some(cur.uid);
        }
        Some(best.uid)
    }

    pub fn next_timeout(&self) -> u64 {
        self.list.iter().filter(|t| t.status == Status::Waiting).filter_map(|t| t.deadline).min().unwrap_or(u64::MAX)
    }

    pub fn wake_vblank(&mut self) {
        let ids: Vec<u32> = self.waiters(|w| *w == Wait::Vblank);
        for u in ids {
            self.wake(u, 0);
        }
    }

    /// Ends timed waits that are due.
    pub fn wake_timeouts(&mut self, now: u64, mem: &mut Memory) {
        let due: Vec<(u32, bool, u32)> = self
            .list
            .iter()
            .filter(|t| t.status == Status::Waiting && t.deadline.is_some_and(|d| d <= now))
            .map(|t| (t.uid, matches!(t.wait, Wait::Delay | Wait::Audio | Wait::Io), t.timeout_ptr))
            .collect();
        for (uid, delay, ptr) in due {
            if delay {
                // A delay (or an audio buffer's wait) ending is success: v0 was set when the
                // wait began.
                self.ready(uid);
            } else {
                if ptr != 0 {
                    mem.write32(ptr, 0);
                }
                self.wake(uid, WAIT_TIMEOUT);
            }
        }
    }

    /// Waiting threads whose wait matches, in the order they started waiting.
    pub fn waiters(&self, f: impl Fn(&Wait) -> bool) -> Vec<u32> {
        let mut v: Vec<&Thread> = self.list.iter().filter(|t| t.status == Status::Waiting && f(&t.wait)).collect();
        v.sort_by_key(|t| t.seq);
        v.into_iter().map(|t| t.uid).collect()
    }
}

/// Kernel objects other than threads (and memory blocks, which sysmem keeps).
#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Object {
    Sema(Sema),
    LwMutex(LwMutex),
    Callback(Callback),
    EventFlag(super::sync::EventFlag),
    Vpl(super::pool::Vpl),
    Fpl(super::pool::Fpl),
    Mutex(super::mutex::Mutex),
    Mbx(super::mutex::Mbx),
    MsgPipe(super::msgpipe::MsgPipe),
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Callback {
    pub name: String,
    pub thread: u32,
    pub func: u32,
    pub common: u32,
    pub gp: u32,
    pub count: u32,
    pub arg: u32,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Sema {
    pub name: String,
    pub attr: u32,
    pub init: i32,
    pub count: i32,
    pub max: i32,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct LwMutex {
    pub name: String,
    pub workarea: u32,
    pub attr: u32,
}

/// The current thread starts waiting (`timeout_ptr` = a pointer to microseconds, or 0).
pub fn wait(c: &mut Ctx, w: Wait, timeout_ptr: u32) {
    let deadline = if timeout_ptr != 0 {
        let us = c.mem.read32(timeout_ptr) as u64;
        Some(c.k.now + us * 1_000_000)
    } else {
        None
    };
    wait_until(c, w, deadline, timeout_ptr);
}

pub fn wait_until(c: &mut Ctx, w: Wait, deadline: Option<u64>, timeout_ptr: u32) {
    let Some(cur) = c.k.threads.current else { return };
    let s = c.k.threads.next_seq();
    if let Some(t) = c.k.threads.get_mut(cur) {
        t.status = Status::Waiting;
        t.wait = w;
        t.deadline = deadline;
        t.timeout_ptr = timeout_ptr;
        t.cb_wait = false;
        t.seq = s;
    }
    c.k.resched = true;
}

/// A wait in a *CB call: like [`wait`], but notified callbacks run on the thread meanwhile
/// (and any already pending run first).
pub fn wait_cb(c: &mut Ctx, w: Wait, timeout_ptr: u32) {
    let deadline = if timeout_ptr != 0 { Some(c.k.now + c.mem.read32(timeout_ptr) as u64 * 1_000_000) } else { None };
    wait_until_cb(c, w, deadline, timeout_ptr);
}

pub fn wait_until_cb(c: &mut Ctx, w: Wait, deadline: Option<u64>, timeout_ptr: u32) {
    wait_until(c, w, deadline, timeout_ptr);
    let Some(cur) = c.k.threads.current else { return };
    if let Some(t) = c.k.threads.get_mut(cur) {
        t.cb_wait = true;
    }
    dispatch(c, cur);
}

/// The first callback of `thread` with notifications pending.
fn pending(c: &Ctx, thread: u32) -> Option<u32> {
    c.k.objects.iter().find_map(|(&uid, o)| match o {
        Object::Callback(cb) if cb.thread == thread && cb.count > 0 => Some(uid),
        _ => None,
    })
}

/// Runs `thread`'s first pending callback on it. The caller makes sure the thread may take one
/// now: it waits in a *CB call, or it is current in sceKernelCheckCallback. Returns false if
/// none was pending.
pub fn dispatch(c: &mut Ctx, thread: u32) -> bool {
    let Some(cbid) = pending(c, thread) else { return false };
    let Some(Object::Callback(cb)) = c.k.objects.get_mut(&cbid) else { return false };
    let (func, gp, args) = (cb.func, cb.gp, [cb.count, cb.arg, cb.common]);
    cb.count = 0;
    cb.arg = 0;
    let current = c.k.threads.current == Some(thread);
    let s = c.k.threads.next_seq();
    let Some(t) = c.k.threads.get_mut(thread) else { return false };
    if current {
        t.ctx.save(c.cpu);
    }
    t.saved.push(Saved {
        ctx: t.ctx.clone(),
        status: t.status,
        wait: t.wait.clone(),
        deadline: t.deadline,
        timeout_ptr: t.timeout_ptr,
        cb_wait: t.cb_wait,
        cbid,
    });
    let mut ctx = t.ctx.clone();
    ctx.r[reg::A0] = args[0];
    ctx.r[reg::A1] = args[1];
    ctx.r[reg::A2] = args[2];
    ctx.r[reg::GP] = gp;
    // Room below the interrupted frame, as an interrupt handler would leave.
    ctx.r[reg::SP] = (ctx.r[reg::SP] - 0x100) & !0xF;
    ctx.r[reg::RA] = super::CALLBACK_RETURN_ADDR;
    ctx.pc = func;
    ctx.next_pc = func.wrapping_add(4);
    t.ctx = ctx;
    t.wait = Wait::None;
    t.deadline = None;
    t.cb_wait = false;
    if current {
        t.status = Status::Running;
        t.ctx.load(c.cpu);
    } else {
        t.status = Status::Ready;
        t.seq = s;
    }
    c.k.resched = true;
    true
}

/// From inside an HLE call on the current thread: runs guest function `func` with `args` in
/// a0.. (on the same thread, below its stack), then `then` finishes the HLE call with the
/// function's result. The HLE call itself returns without setting v0.
pub fn call_guest(c: &mut Ctx, func: u32, args: &[u32], then: Then) {
    let Some(cur) = c.k.threads.current else { return };
    let mut ctx = ThreadCtx::default();
    ctx.save(c.cpu);
    let Some(t) = c.k.threads.get_mut(cur) else { return };
    t.guest.push(GuestFrame { ctx, then });
    for (i, &a) in args.iter().enumerate() {
        c.cpu.r[reg::A0 + i] = a;
    }
    c.cpu.r[reg::SP] = (c.cpu.r[reg::SP] - 0x100) & !0xF;
    c.cpu.r[reg::RA] = super::GUEST_RETURN_ADDR;
    c.cpu.pc = func;
    c.cpu.next_pc = func.wrapping_add(4);
}

/// The guest function call_guest ran returned (the trampoline): back into the HLE call.
pub fn guest_return(c: &mut Ctx) {
    let result = c.cpu.r[reg::V0];
    let Some(frame) = c.k.threads.current.and_then(|cur| c.k.threads.get_mut(cur)).and_then(|t| t.guest.pop()) else {
        c.k.exit = Some(super::Exit::Kernel("guest return with no HLE call waiting".into()));
        return;
    };
    frame.ctx.load(c.cpu);
    match frame.then {
        Then::MpegPut { rb, want, done } => super::mpeg::put_continue(c, rb, want, done, result),
    }
}

/// A callback returned (the trampoline, on its thread): a non-zero result deletes it. Then the
/// next pending callback runs, or the thread goes back to what the callback interrupted.
pub fn callback_return(c: &mut Ctx) {
    let Some(cur) = c.k.threads.current else { return };
    let result = c.cpu.r[reg::V0];
    let Some(s) = c.k.threads.get_mut(cur).and_then(|t| t.saved.pop()) else {
        c.k.exit = Some(super::Exit::Kernel("callback return with nothing saved".into()));
        return;
    };
    if result != 0 {
        c.k.objects.remove(&s.cbid);
    }
    let t = c.k.threads.get_mut(cur).unwrap();
    t.ctx = s.ctx.clone();
    t.ctx.load(c.cpu);
    t.status = if s.status == Status::Waiting { Status::Waiting } else { Status::Running };
    t.wait = s.wait.clone();
    t.deadline = s.deadline;
    t.timeout_ptr = s.timeout_ptr;
    t.cb_wait = s.cb_wait;
    if dispatch(c, cur) || s.status != Status::Waiting {
        return;
    }
    // Back in the wait: it may have been satisfied while the callback ran.
    c.k.resched = true;
    let resume = |c: &mut Ctx, r: u32| {
        c.k.threads.wake(cur, r);
        c.cpu.r[reg::V0] = r;
        if let Some(t) = c.k.threads.get_mut(cur) {
            t.status = Status::Running;
        }
    };
    if s.deadline.is_some_and(|d| d <= c.k.now) {
        if s.wait == Wait::Delay {
            return resume(c, 0);
        }
        if s.timeout_ptr != 0 {
            c.mem.write32(s.timeout_ptr, 0);
        }
        return resume(c, WAIT_TIMEOUT);
    }
    match s.wait {
        Wait::Sema { uid, .. } => sema_wake(c, uid),
        Wait::UmdStat(bits) if c.k.umd_stat & bits != 0 => resume(c, 0),
        _ => {}
    }
}

/// Wakes threads waiting on the UMD drive state after it changes.
pub fn umd_changed(c: &mut Ctx) {
    let stat = c.k.umd_stat;
    for w in c.k.threads.waiters(|w| matches!(w, Wait::UmdStat(b) if stat & b != 0)) {
        c.k.threads.wake(w, 0);
        c.k.resched = true;
    }
}

/// Notifies callback `cbid` with `arg` (the count goes up; the argument is the latest). False if
/// there is no such callback.
pub fn notify(c: &mut Ctx, cbid: u32, arg: u32) -> bool {
    let thread = match c.k.objects.get_mut(&cbid) {
        Some(Object::Callback(cb)) => {
            cb.count += 1;
            cb.arg = arg;
            cb.thread
        }
        _ => return false,
    };
    if c.k.threads.get(thread).is_some_and(|t| t.status == Status::Waiting && t.cb_wait) {
        dispatch(c, thread);
    }
    true
}

/// Creates a thread (shared by sceKernelCreateThread and the module loader).
pub fn create(c: &mut Ctx, name: &str, entry: u32, priority: u32, stack_size: u32, attr: u32, gp: u32) -> Result<u32, u32> {
    if !(0x08..=0x77).contains(&priority) {
        return Err(ILLEGAL_PRIORITY);
    }
    if stack_size < 0x200 {
        return Err(ILLEGAL_STACK_SIZE);
    }
    if entry == 0 || entry & 3 != 0 {
        return Err(ILLEGAL_ENTRY);
    }
    let uid = c.k.new_uid();
    let stack_block = c.k.new_uid();
    let size = (stack_size + 0xFF) & !0xFF;
    let stack = c.k.sysmem.user.alloc(stack_block, &format!("stack:{name}"), Place::High, size, 0).ok_or(NO_MEMORY)?;
    // PSP_THREAD_ATTR_NO_FILLSTACK (0x00100000) leaves the stack as it is; otherwise it is
    // filled with 0xFF.
    if attr & 0x0010_0000 == 0 {
        c.mem.fill(stack, 0xFF, size as usize);
    }
    c.k.threads.list.push(Thread {
        uid,
        name: name.to_string(),
        entry,
        init_priority: priority,
        priority,
        attr,
        stack,
        stack_size: size,
        stack_block,
        gp,
        status: Status::Dormant,
        wait: Wait::None,
        deadline: None,
        timeout_ptr: 0,
        seq: 0,
        ctx: ThreadCtx::default(),
        exit_status: 0,
        wakeups: 0,
        cb_wait: false,
        suspended: false,
        saved: Vec::new(),
        guest: Vec::new(),
    });
    Ok(uid)
}

/// Starts a dormant thread with `argsize` bytes at `argp` copied to the top of its stack.
pub fn start(c: &mut Ctx, uid: u32, argsize: u32, argp: u32) -> Result<(), u32> {
    let args = if argp != 0 && argsize != 0 { c.mem.read_bytes(argp, argsize as usize) } else { Vec::new() };
    let Some(t) = c.k.threads.get_mut(uid) else { return Err(UNKNOWN_THID) };
    if t.status != Status::Dormant {
        return Err(NOT_DORMANT);
    }
    let top = t.stack + t.stack_size;
    let mut ctx = ThreadCtx::default();
    let mut sp = top;
    if !args.is_empty() {
        sp = (top - args.len() as u32) & !0xF;
        c.mem.write_bytes(sp, &args);
        ctx.r[reg::A0] = argsize;
        ctx.r[reg::A1] = sp;
    }
    // A 64-byte frame below the arguments for the callee's register save area.
    ctx.r[reg::SP] = sp - 0x40;
    ctx.r[reg::GP] = t.gp;
    ctx.r[reg::RA] = THREAD_RETURN_ADDR;
    ctx.r[reg::K0] = 0;
    ctx.pc = t.entry;
    ctx.next_pc = t.entry + 4;
    t.ctx = ctx;
    t.priority = t.init_priority;
    t.wakeups = 0;
    c.k.threads.ready(uid);
    c.k.resched = true;
    Ok(())
}

/// The current thread ends with `status` (and is deleted, for ExitDeleteThread).
pub fn exit_current(c: &mut Ctx, status: u32, delete: bool) {
    let Some(cur) = c.k.threads.current else { return };
    end_thread(c, cur, status, delete);
}

fn end_thread(c: &mut Ctx, uid: u32, status: u32, delete: bool) {
    if let Some(t) = c.k.threads.get_mut(uid) {
        t.status = Status::Dormant;
        t.wait = Wait::None;
        t.deadline = None;
        t.exit_status = status;
    }
    for w in c.k.threads.waiters(|w| *w == Wait::ThreadEnd(uid)) {
        c.k.threads.wake(w, status);
    }
    for w in c.k.threads.waiters(|w| matches!(w, Wait::ModuleStart { thread, .. } if *thread == uid)) {
        if let Some(Wait::ModuleStart { module, status: p, .. }) = c.k.threads.get(w).map(|t| t.wait.clone()) {
            if p != 0 {
                c.mem.write32(p, status);
            }
            c.k.threads.wake(w, module);
        }
    }
    if delete {
        delete_thread(c, uid);
    }
    c.k.resched = true;
}

fn delete_thread(c: &mut Ctx, uid: u32) {
    if let Some(i) = c.k.threads.list.iter().position(|t| t.uid == uid) {
        let t = c.k.threads.list.remove(i);
        c.k.sysmem.user.free(t.stack_block);
    }
}

pub static THREADMAN: Library = Library {
    name: "ThreadManForUser",
    funcs: &[
        func!(sceKernelCreateThread, 6),
        func!(sceKernelStartThread, 3),
        func!(sceKernelExitThread, 1),
        func!(sceKernelExitDeleteThread, 1),
        func!(sceKernelDeleteThread, 1),
        func!(sceKernelTerminateThread, 1),
        func!(sceKernelTerminateDeleteThread, 1),
        func!(sceKernelGetThreadId, 0),
        func!(sceKernelGetThreadCurrentPriority, 0),
        func!(sceKernelChangeThreadPriority, 2),
        func!(sceKernelChangeCurrentThreadAttr, 2),
        func!(sceKernelRotateThreadReadyQueue, 1),
        func!(sceKernelReferThreadStatus, 2),
        func!(sceKernelGetThreadExitStatus, 1),
        func!(sceKernelWaitThreadEnd, 2),
        func!(sceKernelWaitThreadEndCB, 2),
        func!(sceKernelDelayThread, 1),
        func!(sceKernelDelayThreadCB, 1),
        func!(sceKernelSleepThread, 0),
        func!(sceKernelSleepThreadCB, 0),
        func!(sceKernelWakeupThread, 1),
        func!(sceKernelSuspendThread, 1),
        func!(sceKernelResumeThread, 1),
        func!(sceKernelReferThreadProfiler, 0),
        func!(sceKernelReferGlobalProfiler, 0),
        func!(sceKernelCreateSema, 5),
        func!(sceKernelDeleteSema, 1),
        func!(sceKernelCancelSema, 3),
        func!(sceKernelSignalSema, 2),
        func!(sceKernelWaitSema, 3),
        func!(sceKernelWaitSemaCB, 3),
        func!(sceKernelPollSema, 2),
        func!(sceKernelReferSemaStatus, 2),
        func!(sceKernelCreateLwMutex, 5),
        func!(sceKernelDeleteLwMutex, 1),
        func!(sceKernelLockLwMutex, 3),
        func!(sceKernelLockLwMutexCB, 3),
        func!(sceKernelTryLockLwMutex, 2),
        func!(sceKernelUnlockLwMutex, 2),
        func!(sceKernelGetSystemTimeLow, 0),
        func!(sceKernelGetSystemTimeWide, 0),
        func!(sceKernelSysClock2USec, 3),
        func!(sceKernelSysClock2USecWide, 4),
        func!(sceKernelUSec2SysClock, 2),
        func!(sceKernelUSec2SysClockWide, 1),
        func!(sceKernelGetSystemTime, 1),
        func!(sceKernelCreateCallback, 3),
        func!(sceKernelDeleteCallback, 1),
        func!(sceKernelNotifyCallback, 2),
        func!(sceKernelCancelCallback, 1),
        func!(sceKernelGetCallbackCount, 1),
        func!(sceKernelCheckCallback, 0),
        func!(sceKernelReferCallbackStatus, 2),
    ],
};

fn ret_result(c: &mut Ctx, r: Result<u32, u32>) {
    match r {
        Ok(v) | Err(v) => c.ret(v),
    }
}

fn sceKernelCreateThread(c: &mut Ctx) {
    let name = c.str_arg(0);
    let (entry, prio, stack, attr) = (c.arg(1), c.arg(2), c.arg(3), c.arg(4));
    let gp = c.cpu.r[reg::GP];
    let r = create(c, &name, entry, prio, stack, attr, gp);
    ret_result(c, r);
}

fn sceKernelStartThread(c: &mut Ctx) {
    let r = start(c, c.arg(0), c.arg(1), c.arg(2)).map(|_| 0);
    ret_result(c, r);
}

fn sceKernelExitThread(c: &mut Ctx) {
    exit_current(c, c.arg(0), false);
}

fn sceKernelExitDeleteThread(c: &mut Ctx) {
    exit_current(c, c.arg(0), true);
}

fn sceKernelDeleteThread(c: &mut Ctx) {
    let uid = c.arg(0);
    match c.k.threads.get(uid).map(|t| t.status) {
        None => c.ret(UNKNOWN_THID),
        Some(Status::Dormant | Status::Dead) => {
            delete_thread(c, uid);
            c.ret(0);
        }
        Some(_) => c.ret(NOT_DORMANT),
    }
}

fn terminate(c: &mut Ctx, delete: bool) {
    let uid = c.arg(0);
    if Some(uid) == c.k.threads.current || uid == 0 {
        return c.ret(ILLEGAL_THID);
    }
    if c.k.threads.get(uid).is_none() {
        return c.ret(UNKNOWN_THID);
    }
    end_thread(c, uid, 0x800201ac, delete);
    c.ret(0);
}

fn sceKernelTerminateThread(c: &mut Ctx) {
    terminate(c, false)
}

fn sceKernelTerminateDeleteThread(c: &mut Ctx) {
    terminate(c, true)
}

fn sceKernelGetThreadId(c: &mut Ctx) {
    let v = c.k.threads.current.unwrap_or(0);
    c.ret(v);
}

fn sceKernelGetThreadCurrentPriority(c: &mut Ctx) {
    let v = c.k.threads.current().map_or(0, |t| t.priority);
    c.ret(v);
}

/// Clears then sets attribute bits of the current thread (pspthreadman.h: only the VFPU and
/// user-mode bits may change).
fn sceKernelChangeCurrentThreadAttr(c: &mut Ctx) {
    let (clear, set) = (c.arg(0), c.arg(1));
    if let Some(t) = c.k.threads.current_mut() {
        t.attr = (t.attr & !clear) | set;
    }
    c.ret(0);
}

fn sceKernelChangeThreadPriority(c: &mut Ctx) {
    let uid = if c.arg(0) == 0 { c.k.threads.current.unwrap_or(0) } else { c.arg(0) };
    let prio = if c.arg(1) == 0 { c.k.threads.current().map_or(0x20, |t| t.priority) } else { c.arg(1) };
    if !(0x08..=0x77).contains(&prio) {
        return c.ret(ILLEGAL_PRIORITY);
    }
    let s = c.k.threads.next_seq();
    match c.k.threads.get_mut(uid) {
        Some(t) => {
            t.priority = prio;
            if t.status == Status::Ready {
                t.seq = s;
            }
            c.k.resched = true;
            c.ret(0)
        }
        None => c.ret(UNKNOWN_THID),
    }
}

fn sceKernelRotateThreadReadyQueue(c: &mut Ctx) {
    // The current thread goes to the back of its priority's queue (prio 0 = its own).
    let Some(cur) = c.k.threads.current else { return c.ret(0) };
    let prio = c.arg(0);
    let s = c.k.threads.next_seq();
    if let Some(t) = c.k.threads.get_mut(cur)
        && (prio == 0 || prio == t.priority)
    {
        t.status = Status::Ready;
        t.seq = s;
    }
    c.k.resched = true;
    c.ret(0);
}

fn sceKernelReferThreadStatus(c: &mut Ctx) {
    let uid = if c.arg(0) == 0 { c.k.threads.current.unwrap_or(0) } else { c.arg(0) };
    let p = c.arg(1);
    let Some(t) = c.k.threads.get(uid).cloned() else { return c.ret(UNKNOWN_THID) };
    // SceKernelThreadInfo (pspthreadman.h): size first; write no more than the caller's size.
    let size = c.mem.read32(p).min(0x68) as usize;
    let mut b = [0u8; 0x68];
    b[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    let n = t.name.as_bytes();
    b[4..4 + n.len().min(31)].copy_from_slice(&n[..n.len().min(31)]);
    let words = [
        (36, t.attr),
        // A waiting thread that is also suspended: WAITSUSPEND (wait | suspend).
        (40, t.status.bits() | if t.suspended && t.status == Status::Waiting { Status::Suspended.bits() } else { 0 }),
        (44, t.entry),
        (48, t.stack),
        (52, t.stack_size),
        (56, t.gp),
        (60, t.init_priority),
        (64, t.priority),
        (68, t.wait.ty()),
        (72, 0),
        (76, t.wakeups),
        (80, t.exit_status),
    ];
    for (o, v) in words {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    c.mem.write_bytes(p, &b[..size]);
    c.ret(0);
}

fn sceKernelGetThreadExitStatus(c: &mut Ctx) {
    let v = match c.k.threads.get(c.arg(0)) {
        Some(t) if t.status == Status::Dormant => t.exit_status,
        Some(_) => NOT_DORMANT,
        None => UNKNOWN_THID,
    };
    c.ret(v);
}

/// [`wait`] or [`wait_cb`].
pub fn wait_maybe_cb(c: &mut Ctx, cb: bool, w: Wait, timeout_ptr: u32) {
    if cb { wait_cb(c, w, timeout_ptr) } else { wait(c, w, timeout_ptr) }
}

fn wait_thread_end(c: &mut Ctx, cb: bool) {
    let (uid, timeout) = (c.arg(0), c.arg(1));
    match c.k.threads.get(uid).map(|t| (t.status, t.exit_status)) {
        None => c.ret(UNKNOWN_THID),
        Some((Status::Dormant, st)) => c.ret(st),
        Some(_) => wait_maybe_cb(c, cb, Wait::ThreadEnd(uid), timeout),
    }
}

fn sceKernelWaitThreadEnd(c: &mut Ctx) {
    wait_thread_end(c, false)
}

fn sceKernelWaitThreadEndCB(c: &mut Ctx) {
    wait_thread_end(c, true)
}

fn delay(c: &mut Ctx, cb: bool) {
    // Hardware rounds very short delays up; take at least the scheduler's tick, 200 us.
    let us = (c.arg(0) as u64).max(200);
    let deadline = c.k.now + us * 1_000_000;
    c.ret(0);
    if cb {
        wait_until_cb(c, Wait::Delay, Some(deadline), 0);
    } else {
        wait_until(c, Wait::Delay, Some(deadline), 0);
    }
}

fn sceKernelDelayThread(c: &mut Ctx) {
    delay(c, false)
}

fn sceKernelDelayThreadCB(c: &mut Ctx) {
    delay(c, true)
}

fn sleep(c: &mut Ctx, cb: bool) {
    let Some(cur) = c.k.threads.current else { return c.ret(0) };
    c.ret(0);
    if let Some(t) = c.k.threads.get_mut(cur)
        && t.wakeups > 0
    {
        t.wakeups -= 1;
        return;
    }
    wait_maybe_cb(c, cb, Wait::Sleep, 0);
}

fn sceKernelSleepThread(c: &mut Ctx) {
    sleep(c, false)
}

fn sceKernelSleepThreadCB(c: &mut Ctx) {
    sleep(c, true)
}

fn sceKernelCreateCallback(c: &mut Ctx) {
    let name = c.str_arg(0);
    let (func, common) = (c.arg(1), c.arg(2));
    let Some(thread) = c.k.threads.current else { return c.ret(ILLEGAL_CONTEXT) };
    let gp = c.cpu.r[reg::GP];
    let uid = c.k.new_uid();
    c.k.objects.insert(uid, Object::Callback(Callback { name, thread, func, common, gp, count: 0, arg: 0 }));
    c.ret(uid);
}

fn sceKernelDeleteCallback(c: &mut Ctx) {
    let uid = c.arg(0);
    match c.k.objects.get(&uid) {
        Some(Object::Callback(_)) => {
            c.k.objects.remove(&uid);
            c.ret(0)
        }
        _ => c.ret(UNKNOWN_CBID),
    }
}

fn sceKernelNotifyCallback(c: &mut Ctx) {
    let (uid, arg) = (c.arg(0), c.arg(1));
    let ok = notify(c, uid, arg);
    c.ret(if ok { 0 } else { UNKNOWN_CBID });
}

fn sceKernelCancelCallback(c: &mut Ctx) {
    let uid = c.arg(0);
    match c.k.objects.get_mut(&uid) {
        Some(Object::Callback(cb)) => {
            cb.count = 0;
            cb.arg = 0;
            c.ret(0)
        }
        _ => c.ret(UNKNOWN_CBID),
    }
}

fn sceKernelGetCallbackCount(c: &mut Ctx) {
    let v = match c.k.objects.get(&c.arg(0)) {
        Some(Object::Callback(cb)) => cb.count,
        _ => UNKNOWN_CBID,
    };
    c.ret(v);
}

/// Runs the current thread's pending callbacks now; returns 1 if any ran, else 0.
fn sceKernelCheckCallback(c: &mut Ctx) {
    let Some(cur) = c.k.threads.current else { return c.ret(0) };
    // The value the thread sees when every callback has run (set before dispatch saves it).
    let any = pending(c, cur).is_some();
    c.ret(any as u32);
    dispatch(c, cur);
}

fn sceKernelReferCallbackStatus(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    let Some(Object::Callback(cb)) = c.k.objects.get(&uid).cloned() else { return c.ret(UNKNOWN_CBID) };
    // SceKernelCallbackInfo: size, name[32], threadId, callback, common, notifyCount, notifyArg.
    let size = c.mem.read32(p).min(56) as usize;
    let mut b = [0u8; 56];
    b[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    let n = cb.name.as_bytes();
    b[4..4 + n.len().min(31)].copy_from_slice(&n[..n.len().min(31)]);
    for (o, v) in [(36, cb.thread), (40, cb.func), (44, cb.common), (48, cb.count), (52, cb.arg)] {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    c.mem.write_bytes(p, &b[..size]);
    c.ret(0);
}

fn sceKernelWakeupThread(c: &mut Ctx) {
    let uid = c.arg(0);
    match c.k.threads.get_mut(uid) {
        None => c.ret(UNKNOWN_THID),
        Some(t) if t.status == Status::Waiting && t.wait == Wait::Sleep => {
            c.k.threads.wake(uid, 0);
            c.k.resched = true;
            c.ret(0);
        }
        Some(t) => {
            t.wakeups += 1;
            c.ret(0);
        }
    }
}

/// Suspends a thread (pspthreadman.h): a ready one stops being scheduled; a waiting one keeps
/// waiting and, when its wait ends, stays suspended until resumed. Not the calling thread (an
/// illegal id, as uofw documents), not a dormant one, not one already suspended.
fn sceKernelSuspendThread(c: &mut Ctx) {
    let uid = c.arg(0);
    if uid == 0 || Some(uid) == c.k.threads.current {
        return c.ret(ILLEGAL_THID);
    }
    match c.k.threads.get_mut(uid) {
        None => c.ret(UNKNOWN_THID),
        Some(t) if matches!(t.status, Status::Dormant | Status::Dead) => c.ret(DORMANT),
        Some(t) if t.suspended => c.ret(SUSPEND),
        Some(t) => {
            t.suspended = true;
            if t.status == Status::Ready {
                t.status = Status::Suspended;
            }
            c.ret(0);
        }
    }
}

/// Resumes a suspended thread: ready again (at the back of its priority), or, if it still
/// waits, back to a plain wait.
fn sceKernelResumeThread(c: &mut Ctx) {
    let uid = c.arg(0);
    match c.k.threads.get_mut(uid) {
        None => c.ret(UNKNOWN_THID),
        Some(t) if !t.suspended => c.ret(NOT_SUSPEND),
        Some(t) => {
            t.suspended = false;
            if t.status == Status::Suspended {
                c.k.threads.ready(uid);
                c.k.resched = true;
            }
            c.ret(0);
        }
    }
}

/// The thread and global profiler registers (pspthreadman.h): there is no profiler, so NULL.
fn sceKernelReferThreadProfiler(c: &mut Ctx) {
    c.ret(0);
}

fn sceKernelReferGlobalProfiler(c: &mut Ctx) {
    c.ret(0);
}

fn sema<'a>(c: &'a mut Ctx, uid: u32) -> Option<&'a mut Sema> {
    match c.k.objects.get_mut(&uid) {
        Some(Object::Sema(s)) => Some(s),
        _ => None,
    }
}

fn sceKernelCreateSema(c: &mut Ctx) {
    let name = c.str_arg(0);
    let (attr, init, max) = (c.arg(1), c.arg(2) as i32, c.arg(3) as i32);
    if max <= 0 || init < 0 || init > max {
        return c.ret(ILLEGAL_COUNT);
    }
    let uid = c.k.new_uid();
    c.k.objects.insert(uid, Object::Sema(Sema { name, attr, init, count: init, max }));
    c.ret(uid);
}

fn sceKernelDeleteSema(c: &mut Ctx) {
    let uid = c.arg(0);
    if sema(c, uid).is_none() {
        return c.ret(UNKNOWN_SEMID);
    }
    c.k.objects.remove(&uid);
    for w in c.k.threads.waiters(|w| matches!(w, Wait::Sema { uid: u, .. } if *u == uid)) {
        c.k.threads.wake(w, WAIT_DELETE);
    }
    c.k.resched = true;
    c.ret(0);
}

/// sceKernelCancelSema(uid, new count, *waiting): every waiter wakes with WAIT_CANCEL and is
/// counted into `*waiting`; the count becomes `new count` (negative: the initial count).
fn sceKernelCancelSema(c: &mut Ctx) {
    let (uid, count, out) = (c.arg(0), c.arg(1) as i32, c.arg(2));
    let Some(s) = sema(c, uid) else { return c.ret(UNKNOWN_SEMID) };
    if count > s.max {
        return c.ret(ILLEGAL_COUNT);
    }
    s.count = if count < 0 { s.init } else { count };
    let ws = c.k.threads.waiters(|w| matches!(w, Wait::Sema { uid: u, .. } if *u == uid));
    if out != 0 {
        c.mem.write32(out, ws.len() as u32);
    }
    for w in ws {
        c.k.threads.wake(w, WAIT_CANCEL);
    }
    c.k.resched = true;
    c.ret(0);
}

/// Hands out a semaphore's count to its waiters, in order (FIFO, or by priority with attr
/// 0x100), while each one's request fits.
fn sema_wake(c: &mut Ctx, uid: u32) {
    let by_prio = sema(c, uid).is_some_and(|s| s.attr & 0x100 != 0);
    let mut ws: Vec<(u32, i32, u32)> =
        c.k.threads
            .list
            .iter()
            .filter_map(|t| match t.wait {
                Wait::Sema { uid: u, count } if t.status == Status::Waiting && u == uid => Some((t.uid, count, t.priority)),
                _ => None,
            })
            .collect();
    let seq = |c: &Ctx, u: u32| c.k.threads.get(u).map_or(0, |t| t.seq);
    if by_prio {
        ws.sort_by_key(|&(u, _, p)| (p, seq(c, u)));
    } else {
        ws.sort_by_key(|&(u, _, _)| seq(c, u));
    }
    for (t, want, _) in ws {
        let Some(s) = sema(c, uid) else { return };
        if s.count < want {
            break;
        }
        s.count -= want;
        c.k.threads.wake(t, 0);
        c.k.resched = true;
    }
}

fn sceKernelSignalSema(c: &mut Ctx) {
    let (uid, n) = (c.arg(0), c.arg(1) as i32);
    let Some(s) = sema(c, uid) else { return c.ret(UNKNOWN_SEMID) };
    if s.count.saturating_add(n) > s.max {
        return c.ret(SEMA_OVF);
    }
    s.count += n;
    sema_wake(c, uid);
    c.ret(0);
}

fn wait_sema(c: &mut Ctx, cb: bool) {
    let (uid, n, timeout) = (c.arg(0), c.arg(1) as i32, c.arg(2));
    let Some(s) = sema(c, uid) else { return c.ret(UNKNOWN_SEMID) };
    if n <= 0 || n > s.max {
        return c.ret(ILLEGAL_COUNT);
    }
    let queued = c.k.threads.list.iter().any(|t| t.status == Status::Waiting && matches!(t.wait, Wait::Sema { uid: u, .. } if u == uid));
    let s = sema(c, uid).unwrap();
    if s.count >= n && !queued {
        s.count -= n;
        return c.ret(0);
    }
    c.ret(0);
    wait_maybe_cb(c, cb, Wait::Sema { uid, count: n }, timeout);
}

fn sceKernelWaitSema(c: &mut Ctx) {
    wait_sema(c, false)
}

fn sceKernelWaitSemaCB(c: &mut Ctx) {
    wait_sema(c, true)
}

fn sceKernelPollSema(c: &mut Ctx) {
    let (uid, n) = (c.arg(0), c.arg(1) as i32);
    let Some(s) = sema(c, uid) else { return c.ret(UNKNOWN_SEMID) };
    if n <= 0 {
        return c.ret(ILLEGAL_COUNT);
    }
    if s.count >= n {
        s.count -= n;
        c.ret(0);
    } else {
        c.ret(SEMA_ZERO);
    }
}

fn sceKernelReferSemaStatus(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    let Some(s) = sema(c, uid).cloned() else { return c.ret(UNKNOWN_SEMID) };
    let waiting = c.k.threads.waiters(|w| matches!(w, Wait::Sema { uid: u, .. } if *u == uid)).len() as u32;
    // SceKernelSemaInfo: size, name[32], attr, initCount, currentCount, maxCount, numWaitThreads.
    let size = c.mem.read32(p).min(56) as usize;
    let mut b = [0u8; 56];
    b[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    let n = s.name.as_bytes();
    b[4..4 + n.len().min(31)].copy_from_slice(&n[..n.len().min(31)]);
    for (o, v) in [(36, s.attr), (40, s.init as u32), (44, s.count as u32), (48, s.max as u32), (52, waiting)] {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    c.mem.write_bytes(p, &b[..size]);
    c.ret(0);
}

// The lightweight mutex keeps its state in the caller's workarea (SceLwMutexWorkarea):
// +0 count, +4 owner thread, +8 attr, +12 waiting threads, +16 uid.
const LW_COUNT: u32 = 0;
const LW_OWNER: u32 = 4;
const LW_ATTR: u32 = 8;
const LW_WAITERS: u32 = 12;
const LW_UID: u32 = 16;
/// PSP_LWMUTEX_ATTR_ALLOW_RECURSIVE.
const LW_RECURSIVE: u32 = 0x200;

fn lw_check(c: &mut Ctx, work: u32) -> Option<u32> {
    let uid = c.mem.read32(work + LW_UID);
    match c.k.objects.get(&uid) {
        Some(Object::LwMutex(m)) if m.workarea == work => Some(uid),
        _ => None,
    }
}

fn sceKernelCreateLwMutex(c: &mut Ctx) {
    let (work, attr, count) = (c.arg(0), c.arg(2), c.arg(3) as i32);
    let name = c.str_arg(1);
    if count < 0 || (count > 1 && attr & LW_RECURSIVE == 0) {
        return c.ret(ILLEGAL_COUNT);
    }
    let uid = c.k.new_uid();
    let owner = if count > 0 { c.k.threads.current.unwrap_or(0) } else { 0 };
    c.mem.write32(work + LW_COUNT, count as u32);
    c.mem.write32(work + LW_OWNER, owner);
    c.mem.write32(work + LW_ATTR, attr);
    c.mem.write32(work + LW_WAITERS, 0);
    c.mem.write32(work + LW_UID, uid);
    c.k.objects.insert(uid, Object::LwMutex(LwMutex { name, workarea: work, attr }));
    c.ret(0);
}

fn sceKernelDeleteLwMutex(c: &mut Ctx) {
    let work = c.arg(0);
    let Some(uid) = lw_check(c, work) else { return c.ret(LWMUTEX_NOT_FOUND) };
    c.k.objects.remove(&uid);
    for w in c.k.threads.waiters(|w| matches!(w, Wait::LwMutex { workarea, .. } if *workarea == work)) {
        c.k.threads.wake(w, WAIT_DELETE);
    }
    c.mem.write32(work + LW_UID, 0);
    c.k.resched = true;
    c.ret(0);
}

/// Takes the mutex for the current thread if it can. Err is the error to return, or None to
/// mean "must wait".
fn lw_try(c: &mut Ctx, work: u32, n: i32) -> Result<(), Option<u32>> {
    let cur = c.k.threads.current.unwrap_or(0);
    let count = c.mem.read32(work + LW_COUNT) as i32;
    let owner = c.mem.read32(work + LW_OWNER);
    let attr = c.mem.read32(work + LW_ATTR);
    if n <= 0 || (n > 1 && attr & LW_RECURSIVE == 0) {
        return Err(Some(ILLEGAL_COUNT));
    }
    if count == 0 {
        c.mem.write32(work + LW_COUNT, n as u32);
        c.mem.write32(work + LW_OWNER, cur);
        return Ok(());
    }
    if owner == cur {
        if attr & LW_RECURSIVE == 0 {
            return Err(Some(LWMUTEX_RECURSIVE_NOT_ALLOWED));
        }
        let Some(v) = count.checked_add(n) else { return Err(Some(LWMUTEX_LOCK_OVERFLOW)) };
        c.mem.write32(work + LW_COUNT, v as u32);
        return Ok(());
    }
    Err(None)
}

fn lock_lw(c: &mut Ctx, cb: bool) {
    let (work, n, timeout) = (c.arg(0), c.arg(1) as i32, c.arg(2));
    if lw_check(c, work).is_none() {
        return c.ret(LWMUTEX_NOT_FOUND);
    }
    match lw_try(c, work, n) {
        Ok(()) => c.ret(0),
        Err(Some(e)) => c.ret(e),
        Err(None) => {
            let w = c.mem.read32(work + LW_WAITERS);
            c.mem.write32(work + LW_WAITERS, w + 1);
            c.ret(0);
            wait_maybe_cb(c, cb, Wait::LwMutex { workarea: work, count: n }, timeout);
        }
    }
}

fn sceKernelLockLwMutex(c: &mut Ctx) {
    lock_lw(c, false)
}

fn sceKernelLockLwMutexCB(c: &mut Ctx) {
    lock_lw(c, true)
}

fn sceKernelTryLockLwMutex(c: &mut Ctx) {
    let (work, n) = (c.arg(0), c.arg(1) as i32);
    if lw_check(c, work).is_none() {
        return c.ret(LWMUTEX_NOT_FOUND);
    }
    match lw_try(c, work, n) {
        Ok(()) => c.ret(0),
        Err(Some(e)) => c.ret(e),
        Err(None) => c.ret(LWMUTEX_LOCKED),
    }
}

fn sceKernelUnlockLwMutex(c: &mut Ctx) {
    let (work, n) = (c.arg(0), c.arg(1) as i32);
    if lw_check(c, work).is_none() {
        return c.ret(LWMUTEX_NOT_FOUND);
    }
    let cur = c.k.threads.current.unwrap_or(0);
    let count = c.mem.read32(work + LW_COUNT) as i32;
    let owner = c.mem.read32(work + LW_OWNER);
    if count == 0 || owner != cur {
        return c.ret(LWMUTEX_UNLOCKED);
    }
    if n <= 0 || n > count {
        return c.ret(LWMUTEX_UNLOCK_UNDERFLOW);
    }
    let left = count - n;
    c.mem.write32(work + LW_COUNT, left as u32);
    if left == 0 {
        c.mem.write32(work + LW_OWNER, 0);
        // The first waiter takes it.
        if let Some(&next) = c.k.threads.waiters(|w| matches!(w, Wait::LwMutex { workarea, .. } if *workarea == work)).first() {
            let want = match c.k.threads.get(next).map(|t| t.wait.clone()) {
                Some(Wait::LwMutex { count, .. }) => count,
                _ => 1,
            };
            c.mem.write32(work + LW_COUNT, want as u32);
            c.mem.write32(work + LW_OWNER, next);
            let w = c.mem.read32(work + LW_WAITERS);
            c.mem.write32(work + LW_WAITERS, w.saturating_sub(1));
            c.k.threads.wake(next, 0);
            c.k.resched = true;
        }
    }
    c.ret(0);
}

fn sceKernelGetSystemTimeLow(c: &mut Ctx) {
    let v = c.k.now_us() as u32;
    c.ret(v);
}

/// Writes a microsecond count as seconds and microseconds (either pointer may be NULL).
fn split_usec(c: &mut Ctx, v: u64, sec: u32, usec: u32) {
    if sec != 0 {
        c.mem.write32(sec, (v / 1_000_000) as u32);
    }
    if usec != 0 {
        c.mem.write32(usec, (v % 1_000_000) as u32);
    }
}

/// sceKernelSysClock2USec(SceKernelSysClock *clock, *sec, *usec): the system clock counts
/// microseconds.
fn sceKernelSysClock2USec(c: &mut Ctx) {
    let (clock, sec, usec) = (c.arg(0), c.arg(1), c.arg(2));
    let v = c.mem.read32(clock) as u64 | (c.mem.read32(clock + 4) as u64) << 32;
    split_usec(c, v, sec, usec);
    c.ret(0);
}

/// sceKernelSysClock2USecWide(SceInt64 clock (a0:a1), *sec, *usec).
fn sceKernelSysClock2USecWide(c: &mut Ctx) {
    let (v, sec, usec) = (c.arg64(0), c.arg(2), c.arg(3));
    split_usec(c, v, sec, usec);
    c.ret(0);
}

/// sceKernelUSec2SysClock(usec, SceKernelSysClock *clock).
fn sceKernelUSec2SysClock(c: &mut Ctx) {
    let (us, clock) = (c.arg(0), c.arg(1));
    c.mem.write32(clock, us);
    c.mem.write32(clock + 4, 0);
    c.ret(0);
}

/// sceKernelUSec2SysClockWide(usec): the clock value, 64-bit.
fn sceKernelUSec2SysClockWide(c: &mut Ctx) {
    let us = c.arg(0) as u64;
    c.ret64(us);
}

fn sceKernelGetSystemTimeWide(c: &mut Ctx) {
    let v = c.k.now_us();
    c.ret64(v);
}

fn sceKernelGetSystemTime(c: &mut Ctx) {
    let p = c.arg(0);
    let v = c.k.now_us();
    c.mem.write32(p, v as u32);
    c.mem.write32(p + 4, (v >> 32) as u32);
    c.ret(0);
}

#[cfg(test)]
mod tests {
    use super::Status;
    use crate::cpu::Cpu;
    use crate::kernel::Kernel;
    use crate::kernel::errors::*;
    use crate::mem::Memory;

    #[test]
    fn suspend_and_resume() {
        let (mut k, mut cpu, mut mem) = (Kernel::new(), Cpu::default(), Memory::new());
        mem.write_cstr(0x0880_0000, "t", 8);
        let mut thread = |prio| k.call(&mut cpu, &mut mem, "sceKernelCreateThread", &[0x0880_0000, 0x0880_1000, prio, 0x1000, 0, 0]);
        let (a, b) = (thread(0x20), thread(0x20));
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelSuspendThread", &[b]), DORMANT);
        k.call(&mut cpu, &mut mem, "sceKernelStartThread", &[b, 0, 0]);
        k.threads.current = Some(a);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelSuspendThread", &[a]), ILLEGAL_THID);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelSuspendThread", &[0]), ILLEGAL_THID);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelResumeThread", &[b]), NOT_SUSPEND);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelSuspendThread", &[b]), 0);
        assert_eq!(k.threads.get(b).unwrap().status, Status::Suspended);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelSuspendThread", &[b]), SUSPEND);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelResumeThread", &[b]), 0);
        assert_eq!(k.threads.get(b).unwrap().status, Status::Ready);
        // A waiting thread keeps waiting when suspended, and stays suspended when its wait ends.
        let sema = k.call(&mut cpu, &mut mem, "sceKernelCreateSema", &[0x0880_0000, 0, 0, 1, 0]);
        k.threads.current = Some(b);
        k.call(&mut cpu, &mut mem, "sceKernelWaitSema", &[sema, 1, 0]);
        assert_eq!(k.threads.get(b).unwrap().status, Status::Waiting);
        k.threads.current = Some(a);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelSuspendThread", &[b]), 0);
        assert_eq!(k.threads.get(b).unwrap().status, Status::Waiting);
        k.call(&mut cpu, &mut mem, "sceKernelSignalSema", &[sema, 1]);
        assert_eq!(k.threads.get(b).unwrap().status, Status::Suspended);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelResumeThread", &[b]), 0);
        assert_eq!(k.threads.get(b).unwrap().status, Status::Ready);
    }
}
