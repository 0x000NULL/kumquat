//! sceGe_user (pspge.h): the display-list queue in front of the GE (crate::ge). Lists run in
//! the order they were queued; a list that reaches its stall address holds back the ones behind
//! it until sceGeListUpdateStallAddr moves the stall. FINISH and SIGNAL raise the callbacks set
//! with sceGeSetCallback as interrupts. Drawing takes no emulated time, so a list has finished
//! by the time the call that ran it returns (COMPAT).
#![allow(non_snake_case)]

use super::{Ctx, Library, errors::*, intr};
use crate::func;
use crate::ge::Stop;
use crate::mem::{VRAM_BASE, VRAM_SIZE};

/// PspGeListState.
const STATE_DONE: u32 = 0;
const STATE_QUEUED: u32 = 1;
const STATE_STALLING: u32 = 3;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct GeList {
    pub id: u32,
    pub pc: u32,
    pub stall: u32,
    pub cbid: Option<u32>,
    pub done: bool,
}

#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct GeCallback {
    pub signal_func: u32,
    pub signal_arg: u32,
    pub finish_func: u32,
    pub finish_arg: u32,
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct GeQueue {
    pub lists: Vec<GeList>,
    pub callbacks: Vec<Option<GeCallback>>,
    next_id: u32,
}

pub static GE: Library = Library {
    name: "sceGe_user",
    funcs: &[
        func!(sceGeEdramGetAddr, 0),
        func!(sceGeEdramGetSize, 0),
        func!(sceGeListEnQueue, 4),
        func!(sceGeListEnQueueHead, 4),
        func!(sceGeListDeQueue, 1),
        func!(sceGeListUpdateStallAddr, 2),
        func!(sceGeListSync, 2),
        func!(sceGeDrawSync, 1),
        func!(sceGeSetCallback, 1),
        func!(sceGeUnsetCallback, 1),
        func!(sceGeGetCmd, 1),
        func!(sceGeGetMtx, 2),
        func!(sceGeSaveContext, 1),
        func!(sceGeRestoreContext, 1),
        func!(sceGeBreak, 2),
        func!(sceGeContinue, 0),
        func!(sceGeEdramSetAddrTranslation, 1),
    ],
};

fn sceGeEdramGetAddr(c: &mut Ctx) {
    c.ret(VRAM_BASE);
}

fn sceGeEdramGetSize(c: &mut Ctx) {
    c.ret(VRAM_SIZE);
}

/// Runs the queue: each list in order until one stalls. Finished lists raise their callbacks.
fn pump(c: &mut Ctx) {
    let mut handlers = Vec::new();
    for i in 0..c.k.gq.lists.len() {
        if c.k.gq.lists[i].done {
            continue;
        }
        loop {
            let GeList { pc, stall, cbid, .. } = c.k.gq.lists[i];
            let (pc, stop) = c.k.ge.run(c.mem, pc, stall);
            c.k.gq.lists[i].pc = pc;
            let cb = cbid.and_then(|id| c.k.gq.callbacks.get(id as usize).copied().flatten());
            match stop {
                Stop::Stall => break,
                Stop::Signal(id) => {
                    if let Some(cb) = cb.filter(|cb| cb.signal_func != 0) {
                        handlers.push((cb.signal_func, id, cb.signal_arg));
                    }
                }
                Stop::Finish(id) => {
                    if let Some(cb) = cb.filter(|cb| cb.finish_func != 0) {
                        handlers.push((cb.finish_func, id, cb.finish_arg));
                    }
                    c.k.gq.lists[i].done = true;
                    break;
                }
                Stop::End => {
                    c.k.gq.lists[i].done = true;
                    break;
                }
            }
        }
        if !c.k.gq.lists[i].done {
            break;
        }
    }
    c.k.gq.lists.retain(|l| !l.done);
    intr::raise(c, &handlers);
}

fn enqueue(c: &mut Ctx, head: bool) {
    let (list, stall, cbid) = (c.arg(0), c.arg(1), c.arg(2) as i32);
    c.k.gq.next_id += 1;
    let id = c.k.gq.next_id;
    let l = GeList { id, pc: list, stall, cbid: (cbid >= 0).then_some(cbid as u32), done: false };
    if head {
        c.k.gq.lists.insert(0, l);
    } else {
        c.k.gq.lists.push(l);
    }
    c.ret(id);
    pump(c);
}

fn sceGeListEnQueue(c: &mut Ctx) {
    enqueue(c, false)
}

fn sceGeListEnQueueHead(c: &mut Ctx) {
    enqueue(c, true)
}

fn sceGeListDeQueue(c: &mut Ctx) {
    let id = c.arg(0);
    c.k.gq.lists.retain(|l| l.id != id);
    c.ret(0);
}

fn sceGeListUpdateStallAddr(c: &mut Ctx) {
    let (id, stall) = (c.arg(0), c.arg(1));
    match c.k.gq.lists.iter_mut().find(|l| l.id == id) {
        Some(l) => l.stall = stall,
        // Already finished: nothing to move.
        None => return c.ret(0),
    }
    c.ret(0);
    pump(c);
}

fn state(c: &Ctx, l: Option<&GeList>) -> u32 {
    match l {
        None => STATE_DONE,
        Some(l) if c.k.gq.lists.first().is_some_and(|f| f.id == l.id) => STATE_STALLING,
        Some(_) => STATE_QUEUED,
    }
}

/// Mode 0 waits for the list (it has already run as far as its stall allows), mode 1 asks.
fn sceGeListSync(c: &mut Ctx) {
    let (id, mode) = (c.arg(0), c.arg(1));
    let l = c.k.gq.lists.iter().find(|l| l.id == id);
    let v = if mode == 1 { state(c, l) } else { 0 };
    c.ret(v);
}

fn sceGeDrawSync(c: &mut Ctx) {
    let mode = c.arg(0);
    let v = if mode == 1 { state(c, c.k.gq.lists.first()) } else { 0 };
    c.ret(v);
}

fn sceGeSetCallback(c: &mut Ctx) {
    let p = c.arg(0);
    let cb = GeCallback {
        signal_func: c.mem.read32(p),
        signal_arg: c.mem.read32(p + 4),
        finish_func: c.mem.read32(p + 8),
        finish_arg: c.mem.read32(p + 12),
    };
    let slot = match c.k.gq.callbacks.iter().position(Option::is_none) {
        Some(i) => i,
        None => {
            c.k.gq.callbacks.push(None);
            c.k.gq.callbacks.len() - 1
        }
    };
    c.k.gq.callbacks[slot] = Some(cb);
    c.ret(slot as u32);
}

fn sceGeUnsetCallback(c: &mut Ctx) {
    let id = c.arg(0) as usize;
    match c.k.gq.callbacks.get_mut(id) {
        Some(cb @ Some(_)) => {
            *cb = None;
            c.ret(0)
        }
        _ => c.ret(INVALID_ID),
    }
}

fn sceGeGetCmd(c: &mut Ctx) {
    let cmd = c.arg(0);
    if cmd > 0xFF {
        return c.ret(INVALID_INDEX);
    }
    let v = (cmd << 24) | c.k.ge.reg(cmd);
    c.ret(v);
}

/// Matrices by PspGeMatrixTypes: bones 0-7, world, view, projection, texture.
fn sceGeGetMtx(c: &mut Ctx) {
    let (ty, p) = (c.arg(0), c.arg(1));
    let m: Vec<f32> = match ty {
        0..=7 => c.k.ge.bones[ty as usize].to_vec(),
        8 => c.k.ge.world.to_vec(),
        9 => c.k.ge.view.to_vec(),
        10 => c.k.ge.proj.to_vec(),
        11 => c.k.ge.tgen.to_vec(),
        _ => return c.ret(INVALID_INDEX),
    };
    for (i, v) in m.iter().enumerate() {
        c.mem.write32(p + 4 * i as u32, v.to_bits());
    }
    c.ret(0);
}

/// PspGeContext is 512 words: Kumquat keeps the 256 command registers there.
fn sceGeSaveContext(c: &mut Ctx) {
    let p = c.arg(0);
    for i in 0..256u32 {
        let v = c.k.ge.reg(i);
        c.mem.write32(p + 4 * i, v);
    }
    c.ret(0);
}

fn sceGeRestoreContext(c: &mut Ctx) {
    let p = c.arg(0);
    for i in 0..256u32 {
        c.k.ge.regs[i as usize] = c.mem.read32(p + 4 * i) & 0xFF_FFFF;
    }
    c.ret(0);
}

fn sceGeBreak(c: &mut Ctx) {
    c.ret(0);
}

fn sceGeContinue(c: &mut Ctx) {
    c.ret(0);
}

fn sceGeEdramSetAddrTranslation(c: &mut Ctx) {
    c.ret(0);
}
