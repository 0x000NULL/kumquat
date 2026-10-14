//! ThreadManForUser's message pipes (pspthreadman.h): a byte FIFO of a fixed size between
//! threads. A send goes to waiting receivers first, then into the buffer; a receive takes from the
//! buffer, then straight from waiting senders (so a pipe of size 0 hands data over directly).
//! Wait mode 0 moves the whole size, 1 returns once any bytes moved; `*result` gets the count.
//! Try calls are all-or-nothing in mode 0 and fail with MPP_FULL / MPP_EMPTY. Waiters are served
//! in the order they started waiting; the buffer is host memory, not taken from a partition.
#![allow(non_snake_case)]

use std::collections::VecDeque;

use super::thread::{Object, Wait, wait_maybe_cb};
use super::{Ctx, Library, errors::*};
use crate::func;

/// Wait mode: return once any bytes moved (else the whole size must).
const MODE_ASAP: u32 = 1;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct MsgPipe {
    pub name: String,
    pub attr: u32,
    pub size: u32,
    pub buf: VecDeque<u8>,
}

pub static THREADMAN_MSGPIPE: Library = Library {
    name: "ThreadManForUser",
    funcs: &[
        func!(sceKernelCreateMsgPipe, 5),
        func!(sceKernelDeleteMsgPipe, 1),
        func!(sceKernelSendMsgPipe, 6),
        func!(sceKernelSendMsgPipeCB, 6),
        func!(sceKernelTrySendMsgPipe, 5),
        func!(sceKernelReceiveMsgPipe, 6),
        func!(sceKernelReceiveMsgPipeCB, 6),
        func!(sceKernelTryReceiveMsgPipe, 5),
        func!(sceKernelCancelMsgPipe, 3),
        func!(sceKernelReferMsgPipeStatus, 2),
    ],
};

fn mpp<'a>(c: &'a mut Ctx, uid: u32) -> Option<&'a mut MsgPipe> {
    match c.k.objects.get_mut(&uid) {
        Some(Object::MsgPipe(m)) => Some(m),
        _ => None,
    }
}

fn senders(c: &Ctx, uid: u32) -> Vec<u32> {
    c.k.threads.waiters(|w| matches!(w, Wait::MsgPipeSend { uid: u, .. } if *u == uid))
}

fn receivers(c: &Ctx, uid: u32) -> Vec<u32> {
    c.k.threads.waiters(|w| matches!(w, Wait::MsgPipeReceive { uid: u, .. } if *u == uid))
}

/// A waiting thread's transfer: (addr, size, done, mode, out).
fn transfer(c: &Ctx, t: u32) -> Option<(u32, u32, u32, u32, u32)> {
    match c.k.threads.get(t)?.wait {
        Wait::MsgPipeSend { addr, size, done, mode, out, .. } | Wait::MsgPipeReceive { addr, size, done, mode, out, .. } => {
            Some((addr, size, done, mode, out))
        }
        _ => None,
    }
}

fn set_done(c: &mut Ctx, t: u32, n: u32) {
    if let Some(th) = c.k.threads.get_mut(t)
        && let Wait::MsgPipeSend { done, .. } | Wait::MsgPipeReceive { done, .. } = &mut th.wait
    {
        *done = n;
    }
}

/// Ends a waiter's transfer: `*out` gets the count and the thread wakes with 0.
fn finish(c: &mut Ctx, t: u32, out: u32, n: u32) {
    if out != 0 {
        c.mem.write32(out, n);
    }
    c.k.threads.wake(t, 0);
    c.k.resched = true;
}

/// Bytes waiting senders still hold.
fn held(c: &Ctx, uid: u32) -> u32 {
    senders(c, uid).iter().filter_map(|&t| transfer(c, t)).map(|(_, size, done, ..)| size - done).sum()
}

/// Room for a sender: the free buffer, plus what waiting receivers still want when the buffer is
/// empty (they are served first).
fn room(c: &mut Ctx, uid: u32) -> u32 {
    let Some(m) = mpp(c, uid) else { return 0 };
    let (free, empty) = (m.size - m.buf.len() as u32, m.buf.is_empty());
    if !empty {
        return free;
    }
    let want: u32 = receivers(c, uid).iter().filter_map(|&t| transfer(c, t)).map(|(_, size, done, ..)| size - done).sum();
    free + want
}

/// Takes up to `n` bytes for a receiver: the buffer first, then waiting senders (each woken once
/// its whole message is out, or at once in ASAP mode).
fn take(c: &mut Ctx, uid: u32, n: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(n as usize);
    if let Some(m) = mpp(c, uid) {
        let k = (n as usize).min(m.buf.len());
        v.extend(m.buf.drain(..k));
    }
    for s in senders(c, uid) {
        if v.len() as u32 >= n {
            break;
        }
        let Some((addr, size, done, mode, out)) = transfer(c, s) else { continue };
        let k = (n - v.len() as u32).min(size - done);
        v.extend(c.mem.read_bytes(addr + done, k as usize));
        let done = done + k;
        if done == size || mode & MODE_ASAP != 0 {
            finish(c, s, out, done);
        } else {
            set_done(c, s, done);
        }
    }
    v
}

/// Gives `data` from a sender: waiting receivers first (when the buffer is empty), then the
/// buffer. Returns the bytes accepted.
fn give(c: &mut Ctx, uid: u32, data: &[u8]) -> u32 {
    let mut i = 0usize;
    if mpp(c, uid).is_some_and(|m| m.buf.is_empty()) {
        for r in receivers(c, uid) {
            if i == data.len() {
                break;
            }
            let Some((addr, size, done, mode, out)) = transfer(c, r) else { continue };
            let k = (data.len() - i).min((size - done) as usize);
            c.mem.write_bytes(addr + done, &data[i..i + k]);
            i += k;
            let done = done + k as u32;
            if done == size || mode & MODE_ASAP != 0 {
                finish(c, r, out, done);
            } else {
                set_done(c, r, done);
            }
        }
    }
    if let Some(m) = mpp(c, uid) {
        let k = (data.len() - i).min((m.size as usize).saturating_sub(m.buf.len()));
        m.buf.extend(&data[i..i + k]);
        i += k;
    }
    i as u32
}

/// Serves waiters after the pipe changed, until nothing moves: receivers from the buffer and
/// senders, then senders into the buffer.
fn settle(c: &mut Ctx, uid: u32) {
    loop {
        let mut moved = false;
        for r in receivers(c, uid) {
            let Some((addr, size, done, mode, out)) = transfer(c, r) else { continue };
            let avail = mpp(c, uid).map_or(0, |m| m.buf.len() as u32) + held(c, uid);
            let need = size - done;
            if avail == 0 || (mode & MODE_ASAP == 0 && avail < need) {
                break;
            }
            let data = take(c, uid, need.min(avail));
            c.mem.write_bytes(addr + done, &data);
            finish(c, r, out, done + data.len() as u32);
            moved = true;
        }
        for s in senders(c, uid) {
            let Some((addr, size, done, mode, out)) = transfer(c, s) else { continue };
            let free = mpp(c, uid).map_or(0, |m| m.size - m.buf.len() as u32);
            if free == 0 {
                break;
            }
            let k = free.min(size - done);
            let data = c.mem.read_bytes(addr + done, k as usize);
            if let Some(m) = mpp(c, uid) {
                m.buf.extend(&data);
            }
            let done = done + k;
            if done == size || mode & MODE_ASAP != 0 {
                finish(c, s, out, done);
            } else {
                set_done(c, s, done);
            }
            moved = true;
        }
        if !moved {
            break;
        }
    }
}

fn sceKernelCreateMsgPipe(c: &mut Ctx) {
    let name = c.str_arg(0);
    let (attr, size) = (c.arg(2), c.arg(3));
    let uid = c.k.new_uid();
    c.k.objects.insert(uid, Object::MsgPipe(MsgPipe { name, attr, size, buf: VecDeque::new() }));
    c.ret(uid);
}

fn sceKernelDeleteMsgPipe(c: &mut Ctx) {
    let uid = c.arg(0);
    if mpp(c, uid).is_none() {
        return c.ret(UNKNOWN_MPPID);
    }
    let ws: Vec<u32> = senders(c, uid).into_iter().chain(receivers(c, uid)).collect();
    c.k.objects.remove(&uid);
    for w in ws {
        c.k.threads.wake(w, WAIT_DELETE);
    }
    c.k.resched = true;
    c.ret(0);
}

/// Send, SendCB and TrySend: (uid, data, size, mode, *result[, timeout]).
fn send(c: &mut Ctx, block: bool, cb: bool) {
    let (uid, addr, size, mode, out, timeout) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4), c.arg(5));
    let Some(cap) = mpp(c, uid).map(|m| m.size) else { return c.ret(UNKNOWN_MPPID) };
    if mode > MODE_ASAP {
        return c.ret(ILLEGAL_MODE);
    }
    if cap != 0 && size > cap && !block {
        return c.ret(ILLEGAL_SIZE);
    }
    let room = room(c, uid);
    // Earlier senders go first; a try fails rather than move part of a whole-size message.
    let queued = !senders(c, uid).is_empty();
    let fits = if mode & MODE_ASAP != 0 { room > 0 } else { room >= size };
    if queued || (!block && !fits) {
        if !block {
            return c.ret(MPP_FULL);
        }
        c.ret(0);
        return wait_maybe_cb(c, cb, Wait::MsgPipeSend { uid, addr, size, done: 0, mode, out }, timeout);
    }
    let n = if size == 0 { 0 } else { give(c, uid, &c.mem.read_bytes(addr, size.min(room) as usize)) };
    settle(c, uid);
    if n == size || (mode & MODE_ASAP != 0 && n > 0) {
        if out != 0 {
            c.mem.write32(out, n);
        }
        return c.ret(0);
    }
    c.ret(0);
    wait_maybe_cb(c, cb, Wait::MsgPipeSend { uid, addr, size, done: n, mode, out }, timeout);
}

/// Receive, ReceiveCB and TryReceive: (uid, buffer, size, mode, *result[, timeout]).
fn receive(c: &mut Ctx, block: bool, cb: bool) {
    let (uid, addr, size, mode, out, timeout) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4), c.arg(5));
    let Some(cap) = mpp(c, uid).map(|m| m.size) else { return c.ret(UNKNOWN_MPPID) };
    if mode > MODE_ASAP {
        return c.ret(ILLEGAL_MODE);
    }
    if cap != 0 && size > cap && !block {
        return c.ret(ILLEGAL_SIZE);
    }
    let avail = mpp(c, uid).map_or(0, |m| m.buf.len() as u32) + held(c, uid);
    let queued = !receivers(c, uid).is_empty();
    let fits = if mode & MODE_ASAP != 0 { avail > 0 } else { avail >= size };
    if queued || !fits {
        if !block {
            return c.ret(MPP_EMPTY);
        }
        c.ret(0);
        return wait_maybe_cb(c, cb, Wait::MsgPipeReceive { uid, addr, size, done: 0, mode, out }, timeout);
    }
    let data = take(c, uid, size.min(avail));
    c.mem.write_bytes(addr, &data);
    settle(c, uid);
    if out != 0 {
        c.mem.write32(out, data.len() as u32);
    }
    c.ret(0);
}

fn sceKernelSendMsgPipe(c: &mut Ctx) {
    send(c, true, false)
}

fn sceKernelSendMsgPipeCB(c: &mut Ctx) {
    send(c, true, true)
}

fn sceKernelTrySendMsgPipe(c: &mut Ctx) {
    send(c, false, false)
}

fn sceKernelReceiveMsgPipe(c: &mut Ctx) {
    receive(c, true, false)
}

fn sceKernelReceiveMsgPipeCB(c: &mut Ctx) {
    receive(c, true, true)
}

fn sceKernelTryReceiveMsgPipe(c: &mut Ctx) {
    receive(c, false, false)
}

/// Wakes every waiter with WAIT_CANCEL, empties the buffer, and reports how many senders and
/// receivers were waiting.
fn sceKernelCancelMsgPipe(c: &mut Ctx) {
    let (uid, psend, precv) = (c.arg(0), c.arg(1), c.arg(2));
    let Some(m) = mpp(c, uid) else { return c.ret(UNKNOWN_MPPID) };
    m.buf.clear();
    let (s, r) = (senders(c, uid), receivers(c, uid));
    for (p, n) in [(psend, s.len()), (precv, r.len())] {
        if p != 0 {
            c.mem.write32(p, n as u32);
        }
    }
    for w in s.into_iter().chain(r) {
        c.k.threads.wake(w, WAIT_CANCEL);
    }
    c.k.resched = true;
    c.ret(0);
}

fn sceKernelReferMsgPipeStatus(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    let Some(m) = mpp(c, uid).cloned() else { return c.ret(UNKNOWN_MPPID) };
    let (ns, nr) = (senders(c, uid).len() as u32, receivers(c, uid).len() as u32);
    // SceKernelMppInfo: size, name[32], attr, bufSize, freeSize, numSendWaitThreads,
    // numReceiveWaitThreads.
    let size = c.mem.read32(p).min(56) as usize;
    let mut b = [0u8; 56];
    b[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    let n = m.name.as_bytes();
    b[4..4 + n.len().min(31)].copy_from_slice(&n[..n.len().min(31)]);
    for (o, v) in [(36, m.attr), (40, m.size), (44, m.size - m.buf.len() as u32), (48, ns), (52, nr)] {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    c.mem.write_bytes(p, &b[..size]);
    c.ret(0);
}

#[cfg(test)]
mod tests {
    use super::super::Kernel;
    use super::super::errors::{MPP_EMPTY, MPP_FULL, UNKNOWN_MPPID};
    use crate::cpu::Cpu;
    use crate::mem::Memory;

    /// The try calls on a 16-byte pipe: whole-size sends fail when they do not fit, ASAP sends
    /// move what fits, receives come out in order, and the status counts the free bytes.
    #[test]
    fn try_send_and_receive() {
        let (mut k, mut cpu, mut mem) = (Kernel::new(), Cpu::default(), Memory::new());
        let (name, src, dst, out, info) = (0x0880_0000, 0x0880_0100, 0x0880_0200, 0x0880_0300, 0x0880_0400);
        mem.write_cstr(name, "pipe", 8);
        mem.write_bytes(src, b"0123456789abcdefghij");
        mem.write32(info, 56);
        let (c, m) = (&mut cpu, &mut mem);
        let uid = k.call(c, m, "sceKernelCreateMsgPipe", &[name, 2, 0, 16, 0]);
        assert_eq!(k.call(c, m, "sceKernelTryReceiveMsgPipe", &[uid, dst, 4, 1, out]), MPP_EMPTY);
        assert_eq!(k.call(c, m, "sceKernelTrySendMsgPipe", &[uid, src, 10, 0, out]), 0);
        assert_eq!(k.call(c, m, "sceKernelTrySendMsgPipe", &[uid, src + 10, 10, 0, out]), MPP_FULL);
        assert_eq!(k.call(c, m, "sceKernelTrySendMsgPipe", &[uid, src + 10, 10, 1, out]), 0);
        assert_eq!(m.read32(out), 6);
        assert_eq!(k.call(c, m, "sceKernelReferMsgPipeStatus", &[uid, info]), 0);
        assert_eq!([m.read32(info + 40), m.read32(info + 44)], [16, 0]);
        assert_eq!(k.call(c, m, "sceKernelTryReceiveMsgPipe", &[uid, dst, 12, 0, out]), 0);
        assert_eq!(m.read_bytes(dst, 12), b"0123456789ab");
        assert_eq!(k.call(c, m, "sceKernelTryReceiveMsgPipe", &[uid, dst, 8, 0, out]), MPP_EMPTY);
        assert_eq!(k.call(c, m, "sceKernelTryReceiveMsgPipe", &[uid, dst, 8, 1, out]), 0);
        assert_eq!(m.read32(out), 4);
        assert_eq!(m.read_bytes(dst, 4), b"cdef");
        assert_eq!(k.call(c, m, "sceKernelDeleteMsgPipe", &[uid]), 0);
        assert_eq!(k.call(c, m, "sceKernelTrySendMsgPipe", &[uid, src, 1, 0, out]), UNKNOWN_MPPID);
    }
}
