//! More of ThreadManForUser's synchronisation objects (pspthreadman.h): event flags. Registered
//! as a second "ThreadManForUser" table, which `link` finds by NID.
#![allow(non_snake_case)]

use super::thread::{Object, Status, Wait, wait_maybe_cb};
use super::{Ctx, Library, errors::*};
use crate::func;

/// PSP_EVENT_WAITMULTIPLE: more than one thread may wait at once.
const EVF_ATTR_MULTI: u32 = 0x200;
/// Wait modes: OR (else AND), clear all bits on success, clear the matched bits on success.
const EVF_OR: u32 = 0x01;
const EVF_CLEAR_ALL: u32 = 0x10;
const EVF_CLEAR: u32 = 0x20;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct EventFlag {
    pub name: String,
    pub attr: u32,
    pub init: u32,
    pub bits: u32,
}

pub static THREADMAN_SYNC: Library = Library {
    name: "ThreadManForUser",
    funcs: &[
        func!(sceKernelCreateEventFlag, 4),
        func!(sceKernelDeleteEventFlag, 1),
        func!(sceKernelSetEventFlag, 2),
        func!(sceKernelClearEventFlag, 2),
        func!(sceKernelWaitEventFlag, 5),
        func!(sceKernelWaitEventFlagCB, 5),
        func!(sceKernelPollEventFlag, 4),
        func!(sceKernelCancelEventFlag, 3),
        func!(sceKernelReferEventFlagStatus, 2),
    ],
};

fn evf<'a>(c: &'a mut Ctx, uid: u32) -> Option<&'a mut EventFlag> {
    match c.k.objects.get_mut(&uid) {
        Some(Object::EventFlag(e)) => Some(e),
        _ => None,
    }
}

fn matches(bits: u32, want: u32, mode: u32) -> bool {
    if mode & EVF_OR != 0 { bits & want != 0 } else { bits & want == want }
}

/// A successful wait: `*out` gets the pattern as it was, then the mode's clearing applies.
fn take(c: &mut Ctx, uid: u32, want: u32, mode: u32, out: u32) {
    let Some(e) = evf(c, uid) else { return };
    let was = e.bits;
    if mode & EVF_CLEAR_ALL != 0 {
        e.bits = 0;
    } else if mode & EVF_CLEAR != 0 {
        e.bits &= !want;
    }
    if out != 0 {
        c.mem.write32(out, was);
    }
}

fn sceKernelCreateEventFlag(c: &mut Ctx) {
    let name = c.str_arg(0);
    let (attr, bits) = (c.arg(1), c.arg(2));
    if attr & !(EVF_ATTR_MULTI | 0xFF) != 0 {
        return c.ret(ILLEGAL_ATTR);
    }
    let uid = c.k.new_uid();
    c.k.objects.insert(uid, Object::EventFlag(EventFlag { name, attr, init: bits, bits }));
    c.ret(uid);
}

fn sceKernelDeleteEventFlag(c: &mut Ctx) {
    let uid = c.arg(0);
    if evf(c, uid).is_none() {
        return c.ret(UNKNOWN_EVFID);
    }
    c.k.objects.remove(&uid);
    for w in c.k.threads.waiters(|w| matches!(w, Wait::EventFlag { uid: u, .. } if *u == uid)) {
        c.k.threads.wake(w, WAIT_DELETE);
    }
    c.k.resched = true;
    c.ret(0);
}

/// Wakes the waiters whose condition now holds, in the order they started waiting.
fn evf_wake(c: &mut Ctx, uid: u32) {
    for w in c.k.threads.waiters(|w| matches!(w, Wait::EventFlag { uid: u, .. } if *u == uid)) {
        let Some(Wait::EventFlag { want, mode, out, .. }) = c.k.threads.get(w).map(|t| t.wait.clone()) else { continue };
        let Some(bits) = evf(c, uid).map(|e| e.bits) else { return };
        if matches(bits, want, mode) {
            take(c, uid, want, mode, out);
            c.k.threads.wake(w, 0);
            c.k.resched = true;
        }
    }
}

fn sceKernelSetEventFlag(c: &mut Ctx) {
    let (uid, bits) = (c.arg(0), c.arg(1));
    let Some(e) = evf(c, uid) else { return c.ret(UNKNOWN_EVFID) };
    e.bits |= bits;
    evf_wake(c, uid);
    c.ret(0);
}

fn sceKernelClearEventFlag(c: &mut Ctx) {
    let (uid, bits) = (c.arg(0), c.arg(1));
    let Some(e) = evf(c, uid) else { return c.ret(UNKNOWN_EVFID) };
    e.bits &= bits;
    c.ret(0);
}

fn wait_evf(c: &mut Ctx, cb: bool) {
    let (uid, want, mode, out, timeout) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4));
    if mode & !(EVF_OR | EVF_CLEAR | EVF_CLEAR_ALL) != 0 {
        return c.ret(ILLEGAL_MODE);
    }
    if want == 0 {
        return c.ret(EVF_ILPAT);
    }
    let Some(e) = evf(c, uid).cloned() else { return c.ret(UNKNOWN_EVFID) };
    if matches(e.bits, want, mode) {
        take(c, uid, want, mode, out);
        return c.ret(0);
    }
    let busy = c.k.threads.list.iter().any(|t| t.status == Status::Waiting && matches!(t.wait, Wait::EventFlag { uid: u, .. } if u == uid));
    if busy && e.attr & EVF_ATTR_MULTI == 0 {
        return c.ret(EVF_MULTI);
    }
    c.ret(0);
    wait_maybe_cb(c, cb, Wait::EventFlag { uid, want, mode, out }, timeout);
}

fn sceKernelWaitEventFlag(c: &mut Ctx) {
    wait_evf(c, false)
}

fn sceKernelWaitEventFlagCB(c: &mut Ctx) {
    wait_evf(c, true)
}

fn sceKernelPollEventFlag(c: &mut Ctx) {
    let (uid, want, mode, out) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    if mode & !(EVF_OR | EVF_CLEAR | EVF_CLEAR_ALL) != 0 {
        return c.ret(ILLEGAL_MODE);
    }
    if want == 0 {
        return c.ret(EVF_ILPAT);
    }
    let Some(e) = evf(c, uid).cloned() else { return c.ret(UNKNOWN_EVFID) };
    if matches(e.bits, want, mode) {
        take(c, uid, want, mode, out);
        c.ret(0);
    } else {
        if out != 0 {
            c.mem.write32(out, e.bits);
        }
        c.ret(EVF_COND);
    }
}

fn sceKernelCancelEventFlag(c: &mut Ctx) {
    let (uid, bits, p) = (c.arg(0), c.arg(1), c.arg(2));
    let Some(e) = evf(c, uid) else { return c.ret(UNKNOWN_EVFID) };
    e.bits = bits;
    let ws = c.k.threads.waiters(|w| matches!(w, Wait::EventFlag { uid: u, .. } if *u == uid));
    if p != 0 {
        c.mem.write32(p, ws.len() as u32);
    }
    for w in ws {
        c.k.threads.wake(w, WAIT_CANCEL);
    }
    c.k.resched = true;
    c.ret(0);
}

fn sceKernelReferEventFlagStatus(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    let Some(e) = evf(c, uid).cloned() else { return c.ret(UNKNOWN_EVFID) };
    let waiting = c.k.threads.waiters(|w| matches!(w, Wait::EventFlag { uid: u, .. } if *u == uid)).len() as u32;
    // SceKernelEventFlagInfo: size, name[32], attr, initPattern, currentPattern, numWaitThreads.
    let size = c.mem.read32(p).min(52) as usize;
    let mut b = [0u8; 52];
    b[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    let n = e.name.as_bytes();
    b[4..4 + n.len().min(31)].copy_from_slice(&n[..n.len().min(31)]);
    for (o, v) in [(36, e.attr), (40, e.init), (44, e.bits), (48, waiting)] {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    c.mem.write_bytes(p, &b[..size]);
    c.ret(0);
}
