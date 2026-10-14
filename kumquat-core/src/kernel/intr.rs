//! InterruptManager (pspintrman.h): sub-interrupt handlers. The HLE kernel owns the hardware, so
//! a registered handler is recorded with its enable state; the kernel runs the ones it raises
//! itself (the vblank handlers, PSP_VBLANK_INT 30) when that interrupt happens.
#![allow(non_snake_case)]

use super::thread::ThreadCtx;
use super::{Ctx, INTR_RETURN_ADDR, INTR_STACK_TOP, Library, errors::*};
use crate::cpu::reg;
use crate::func;
use std::collections::VecDeque;

/// PSP_VBLANK_INT.
pub const VBLANK_INT: u32 = 30;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct SubIntr {
    pub handler: u32,
    pub arg: u32,
    pub enabled: bool,
}

pub static INTR: Library = Library {
    name: "InterruptManager",
    funcs: &[
        func!(sceKernelRegisterSubIntrHandler, 4),
        func!(sceKernelReleaseSubIntrHandler, 2),
        func!(sceKernelEnableSubIntr, 2),
        func!(sceKernelDisableSubIntr, 2),
    ],
};

/// The interrupt numbers that exist (PspInterrupts runs to 67).
fn valid(intno: u32, subno: u32) -> bool {
    intno < 68 && subno < 32
}

fn sceKernelRegisterSubIntrHandler(c: &mut Ctx) {
    let (intno, subno, handler, arg) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    if !valid(intno, subno) {
        return c.ret(ILLEGAL_INTRCODE);
    }
    if c.k.subintr.contains_key(&(intno, subno)) {
        return c.ret(FOUND_HANDLER);
    }
    c.k.subintr.insert((intno, subno), SubIntr { handler, arg, enabled: false });
    c.ret(0);
}

fn sceKernelReleaseSubIntrHandler(c: &mut Ctx) {
    let (intno, subno) = (c.arg(0), c.arg(1));
    if !valid(intno, subno) {
        return c.ret(ILLEGAL_INTRCODE);
    }
    match c.k.subintr.remove(&(intno, subno)) {
        Some(_) => c.ret(0),
        None => c.ret(NOTFOUND_HANDLER),
    }
}

fn set_enabled(c: &mut Ctx, on: bool) {
    let (intno, subno) = (c.arg(0), c.arg(1));
    if !valid(intno, subno) {
        return c.ret(ILLEGAL_INTRCODE);
    }
    match c.k.subintr.get_mut(&(intno, subno)) {
        Some(h) => {
            h.enabled = on;
            c.ret(0)
        }
        None => c.ret(NOTFOUND_HANDLER),
    }
}

fn sceKernelEnableSubIntr(c: &mut Ctx) {
    set_enabled(c, true)
}

fn sceKernelDisableSubIntr(c: &mut Ctx) {
    set_enabled(c, false)
}

/// Interrupt context: the handlers still to run for the interrupt being serviced, and the CPU
/// state they interrupted (restored when the last one returns). Handlers run on the kernel's
/// interrupt stack; no thread switch happens until they are done.
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct IntrState {
    pub active: bool,
    pub saved: ThreadCtx,
    /// (handler, a0, a1) still to run after the current one.
    pub queue: VecDeque<(u32, u32, u32)>,
}

/// Raises an interrupt: queues the handlers and, if no interrupt is being serviced, starts the
/// first one.
pub fn raise(c: &mut Ctx, handlers: &[(u32, u32, u32)]) {
    if handlers.is_empty() {
        return;
    }
    c.k.intr.queue.extend(handlers.iter().copied());
    if !c.k.intr.active {
        c.k.intr.saved.save(c.cpu);
        c.k.intr.active = true;
        start_next(c);
    }
}

/// The vblank interrupt: the enabled PSP_VBLANK_INT sub-interrupt handlers, called as
/// handler(sub, arg).
pub fn vblank(c: &mut Ctx) {
    let hs: Vec<(u32, u32, u32)> =
        c.k.subintr
            .range((VBLANK_INT, 0)..(VBLANK_INT + 1, 0))
            .filter(|(_, h)| h.enabled)
            .map(|(&(_, sub), h)| (h.handler, sub, h.arg))
            .collect();
    raise(c, &hs);
}

fn start_next(c: &mut Ctx) {
    let Some((func, a0, a1)) = c.k.intr.queue.pop_front() else { return };
    let cpu = &mut *c.cpu;
    cpu.r[reg::A0] = a0;
    cpu.r[reg::A1] = a1;
    cpu.r[reg::SP] = INTR_STACK_TOP;
    cpu.r[reg::RA] = INTR_RETURN_ADDR;
    // gp stays the interrupted code's: the game's handlers use the game's gp.
    cpu.ll = false;
    cpu.jump(func);
}

/// A handler returned (the trampoline): run the next one, or resume the interrupted code and
/// let the scheduler act on whatever the handlers woke.
pub fn intr_return(c: &mut Ctx) {
    if !c.k.intr.queue.is_empty() {
        return start_next(c);
    }
    let saved = std::mem::take(&mut c.k.intr.saved);
    saved.load(c.cpu);
    c.k.intr.active = false;
    c.k.resched = true;
}
