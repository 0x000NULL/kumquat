//! ThreadManForUser's kernel mutexes and message boxes (pspthreadman.h). Registered as a fourth
//! "ThreadManForUser" table.
//!
//! A mutex is owned by one thread at a time, with a lock count (attr 0x200 lets the owner lock
//! it again). When its count drops to 0 the first waiter (in order, or by priority with attr
//! 0x100) takes it with the count it asked for.
//!
//! A message box queues messages the game owns: each is a SceKernelMsgPacket whose first word
//! links to the next one and whose byte at +4 is its priority. The queue is kept here and
//! mirrored into those links. With attr 0x400 messages queue by priority (lower first, in order
//! among equals), else in order. A message sent while a thread waits goes straight to it.
#![allow(non_snake_case)]

use super::thread::{Object, Status, Wait, wait_maybe_cb};
use super::{Ctx, Library, errors::*};
use crate::func;

/// PSP_MUTEX_ATTR_ALLOW_RECURSIVE.
const RECURSIVE: u32 = 0x200;
/// Waiters are served by thread priority (else in order).
const ATTR_PRIORITY: u32 = 0x100;
/// PSP_MBX_ATTR_MSG_PRI: messages queue by their priority.
const MSG_PRIORITY: u32 = 0x400;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Mutex {
    pub name: String,
    pub attr: u32,
    pub init: i32,
    pub count: i32,
    pub owner: u32,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Mbx {
    pub name: String,
    pub attr: u32,
    /// The queued messages (guest addresses), first to be received first.
    pub queue: Vec<u32>,
}

pub static THREADMAN_MUTEX: Library = Library {
    name: "ThreadManForUser",
    funcs: &[
        func!(sceKernelCreateMutex, 4),
        func!(sceKernelDeleteMutex, 1),
        func!(sceKernelLockMutex, 3),
        func!(sceKernelLockMutexCB, 3),
        func!(sceKernelTryLockMutex, 2),
        func!(sceKernelUnlockMutex, 2),
        func!(sceKernelCancelMutex, 3),
        func!(sceKernelReferMutexStatus, 2),
        func!(sceKernelCreateMbx, 3),
        func!(sceKernelDeleteMbx, 1),
        func!(sceKernelSendMbx, 2),
        func!(sceKernelReceiveMbx, 3),
        func!(sceKernelReceiveMbxCB, 3),
        func!(sceKernelPollMbx, 2),
        func!(sceKernelCancelReceiveMbx, 2),
        func!(sceKernelReferMbxStatus, 2),
    ],
};

fn mutex<'a>(c: &'a mut Ctx, uid: u32) -> Option<&'a mut Mutex> {
    match c.k.objects.get_mut(&uid) {
        Some(Object::Mutex(m)) => Some(m),
        _ => None,
    }
}

fn mbx<'a>(c: &'a mut Ctx, uid: u32) -> Option<&'a mut Mbx> {
    match c.k.objects.get_mut(&uid) {
        Some(Object::Mbx(m)) => Some(m),
        _ => None,
    }
}

/// Threads waiting on `matches`, in service order: by priority (then order) if `by_prio`.
fn queue(c: &Ctx, by_prio: bool, matches: impl Fn(&Wait) -> bool) -> Vec<u32> {
    let mut ws: Vec<(u32, u32, u64)> =
        c.k.threads.list.iter().filter(|t| t.status == Status::Waiting && matches(&t.wait)).map(|t| (t.uid, t.priority, t.seq)).collect();
    if by_prio {
        ws.sort_by_key(|&(_, p, s)| (p, s));
    } else {
        ws.sort_by_key(|&(_, _, s)| s);
    }
    ws.into_iter().map(|w| w.0).collect()
}

/// Copies a status block: `size` (the game's, capped at the struct's), name[32], then words.
fn refer(c: &mut Ctx, p: u32, name: &str, words: &[u32]) {
    let mut b = vec![0u8; 36 + 4 * words.len()];
    let size = (c.mem.read32(p) as usize).min(b.len());
    b[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    let n = &name.as_bytes()[..name.len().min(31)];
    b[4..4 + n.len()].copy_from_slice(n);
    for (i, w) in words.iter().enumerate() {
        b[36 + 4 * i..40 + 4 * i].copy_from_slice(&w.to_le_bytes());
    }
    c.mem.write_bytes(p, &b[..size]);
}

fn sceKernelCreateMutex(c: &mut Ctx) {
    let name = c.str_arg(0);
    let (attr, count) = (c.arg(1), c.arg(2) as i32);
    if count < 0 || (count > 1 && attr & RECURSIVE == 0) {
        return c.ret(ILLEGAL_COUNT);
    }
    let owner = if count > 0 { c.k.threads.current.unwrap_or(0) } else { 0 };
    let uid = c.k.new_uid();
    c.k.objects.insert(uid, Object::Mutex(Mutex { name, attr, init: count, count, owner }));
    c.ret(uid);
}

/// Wakes every thread waiting on mutex `uid` with `result`; returns how many.
fn release_mutex_waiters(c: &mut Ctx, uid: u32, result: u32) -> u32 {
    let ws = c.k.threads.waiters(|w| matches!(w, Wait::Mutex { uid: u, .. } if *u == uid));
    for &w in &ws {
        c.k.threads.wake(w, result);
    }
    c.k.resched |= !ws.is_empty();
    ws.len() as u32
}

fn sceKernelDeleteMutex(c: &mut Ctx) {
    let uid = c.arg(0);
    if mutex(c, uid).is_none() {
        return c.ret(MUTEX_NOT_FOUND);
    }
    c.k.objects.remove(&uid);
    release_mutex_waiters(c, uid, WAIT_DELETE);
    c.ret(0);
}

/// Takes mutex `uid` `n` times for the current thread if it can. Err is the error to return,
/// or None to mean "must wait".
fn mutex_try(c: &mut Ctx, uid: u32, n: i32) -> Result<(), Option<u32>> {
    let cur = c.k.threads.current.unwrap_or(0);
    let Some(m) = mutex(c, uid) else { return Err(Some(MUTEX_NOT_FOUND)) };
    if n <= 0 || (n > 1 && m.attr & RECURSIVE == 0) {
        return Err(Some(ILLEGAL_COUNT));
    }
    if m.count == 0 {
        (m.count, m.owner) = (n, cur);
        return Ok(());
    }
    if m.owner == cur {
        if m.attr & RECURSIVE == 0 {
            return Err(Some(MUTEX_RECURSIVE_NOT_ALLOWED));
        }
        m.count = m.count.checked_add(n).ok_or(Some(MUTEX_LOCK_OVERFLOW))?;
        return Ok(());
    }
    Err(None)
}

fn lock_mutex(c: &mut Ctx, cb: bool) {
    let (uid, n, timeout) = (c.arg(0), c.arg(1) as i32, c.arg(2));
    match mutex_try(c, uid, n) {
        Ok(()) => c.ret(0),
        Err(Some(e)) => c.ret(e),
        Err(None) => {
            c.ret(0);
            wait_maybe_cb(c, cb, Wait::Mutex { uid, count: n }, timeout);
        }
    }
}

fn sceKernelLockMutex(c: &mut Ctx) {
    lock_mutex(c, false)
}

fn sceKernelLockMutexCB(c: &mut Ctx) {
    lock_mutex(c, true)
}

fn sceKernelTryLockMutex(c: &mut Ctx) {
    let (uid, n) = (c.arg(0), c.arg(1) as i32);
    match mutex_try(c, uid, n) {
        Ok(()) => c.ret(0),
        Err(Some(e)) => c.ret(e),
        Err(None) => c.ret(MUTEX_LOCKED),
    }
}

fn sceKernelUnlockMutex(c: &mut Ctx) {
    let (uid, n) = (c.arg(0), c.arg(1) as i32);
    let cur = c.k.threads.current.unwrap_or(0);
    let Some(m) = mutex(c, uid) else { return c.ret(MUTEX_NOT_FOUND) };
    if n <= 0 {
        return c.ret(ILLEGAL_COUNT);
    }
    if m.count == 0 || m.owner != cur {
        return c.ret(MUTEX_UNLOCKED);
    }
    if n > m.count {
        return c.ret(MUTEX_UNLOCK_UNDERFLOW);
    }
    m.count -= n;
    if m.count == 0 {
        m.owner = 0;
        let by_prio = m.attr & ATTR_PRIORITY != 0;
        // The first waiter takes it, with the count it asked for.
        if let Some(&next) = queue(c, by_prio, |w| matches!(w, Wait::Mutex { uid: u, .. } if *u == uid)).first() {
            let want = match c.k.threads.get(next).map(|t| t.wait.clone()) {
                Some(Wait::Mutex { count, .. }) => count,
                _ => 1,
            };
            if let Some(m) = mutex(c, uid) {
                (m.count, m.owner) = (want, next);
            }
            c.k.threads.wake(next, 0);
            c.k.resched = true;
        }
    }
    c.ret(0);
}

/// sceKernelCancelMutex(uid, count, *waiting): every waiter wakes with WAIT_CANCEL and the mutex
/// is left with `count` (held by the caller when above 0; -1 restores the initial count).
fn sceKernelCancelMutex(c: &mut Ctx) {
    let (uid, count, out) = (c.arg(0), c.arg(1) as i32, c.arg(2));
    let cur = c.k.threads.current.unwrap_or(0);
    let Some(m) = mutex(c, uid) else { return c.ret(MUTEX_NOT_FOUND) };
    let count = if count < 0 { m.init } else { count };
    if count > 1 && m.attr & RECURSIVE == 0 {
        return c.ret(ILLEGAL_COUNT);
    }
    (m.count, m.owner) = (count, if count > 0 { cur } else { 0 });
    let n = release_mutex_waiters(c, uid, WAIT_CANCEL);
    if out != 0 {
        c.mem.write32(out, n);
    }
    c.ret(0);
}

fn sceKernelReferMutexStatus(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    let Some(m) = mutex(c, uid).cloned() else { return c.ret(MUTEX_NOT_FOUND) };
    let waiting = c.k.threads.waiters(|w| matches!(w, Wait::Mutex { uid: u, .. } if *u == uid)).len() as u32;
    // SceKernelMutexInfo: size, name[32], attr, initCount, currentCount, lockThread, numWaitThreads.
    refer(c, p, &m.name, &[m.attr, m.init as u32, m.count as u32, if m.count > 0 { m.owner } else { u32::MAX }, waiting]);
    c.ret(0);
}

fn sceKernelCreateMbx(c: &mut Ctx) {
    let name = c.str_arg(0);
    let attr = c.arg(1);
    let uid = c.k.new_uid();
    c.k.objects.insert(uid, Object::Mbx(Mbx { name, attr, queue: Vec::new() }));
    c.ret(uid);
}

fn sceKernelDeleteMbx(c: &mut Ctx) {
    let uid = c.arg(0);
    if mbx(c, uid).is_none() {
        return c.ret(UNKNOWN_MBXID);
    }
    c.k.objects.remove(&uid);
    for w in c.k.threads.waiters(|w| matches!(w, Wait::Mbx { uid: u, .. } if *u == uid)) {
        c.k.threads.wake(w, WAIT_DELETE);
        c.k.resched = true;
    }
    c.ret(0);
}

/// Writes the queue's links into the messages: each one's first word points to the next, the
/// last one's is 0.
fn relink(c: &mut Ctx, q: &[u32]) {
    for (i, &m) in q.iter().enumerate() {
        c.mem.write32(m, q.get(i + 1).copied().unwrap_or(0));
    }
}

fn sceKernelSendMbx(c: &mut Ctx) {
    let (uid, msg) = (c.arg(0), c.arg(1));
    let Some(b) = mbx(c, uid) else { return c.ret(UNKNOWN_MBXID) };
    let by_prio = b.attr & ATTR_PRIORITY != 0;
    // A waiting receiver takes it straight away.
    if let Some(&t) = queue(c, by_prio, |w| matches!(w, Wait::Mbx { uid: u, .. } if *u == uid)).first() {
        if let Some(Wait::Mbx { out, .. }) = c.k.threads.get(t).map(|t| t.wait.clone())
            && out != 0
        {
            c.mem.write32(out, msg);
        }
        c.mem.write32(msg, 0);
        c.k.threads.wake(t, 0);
        c.k.resched = true;
        return c.ret(0);
    }
    let prio = c.mem.read8(msg + 4);
    let mut q = std::mem::take(&mut mbx(c, uid).unwrap().queue);
    let at = if mbx(c, uid).unwrap().attr & MSG_PRIORITY != 0 {
        // After every queued message of the same or a higher priority (a lower number).
        let prios: Vec<u8> = q.iter().map(|&m| c.mem.read8(m + 4)).collect();
        prios.iter().position(|&p| p > prio).unwrap_or(q.len())
    } else {
        q.len()
    };
    q.insert(at, msg);
    relink(c, &q);
    mbx(c, uid).unwrap().queue = q;
    c.ret(0);
}

/// Takes the first message of box `uid` into `*out`, if there is one.
fn take(c: &mut Ctx, uid: u32, out: u32) -> bool {
    let Some(b) = mbx(c, uid) else { return false };
    if b.queue.is_empty() {
        return false;
    }
    let m = b.queue.remove(0);
    c.mem.write32(m, 0);
    if out != 0 {
        c.mem.write32(out, m);
    }
    true
}

fn receive_mbx(c: &mut Ctx, cb: bool) {
    let (uid, out, timeout) = (c.arg(0), c.arg(1), c.arg(2));
    if mbx(c, uid).is_none() {
        return c.ret(UNKNOWN_MBXID);
    }
    if take(c, uid, out) {
        return c.ret(0);
    }
    c.ret(0);
    wait_maybe_cb(c, cb, Wait::Mbx { uid, out }, timeout);
}

fn sceKernelReceiveMbx(c: &mut Ctx) {
    receive_mbx(c, false)
}

fn sceKernelReceiveMbxCB(c: &mut Ctx) {
    receive_mbx(c, true)
}

fn sceKernelPollMbx(c: &mut Ctx) {
    let (uid, out) = (c.arg(0), c.arg(1));
    if mbx(c, uid).is_none() {
        return c.ret(UNKNOWN_MBXID);
    }
    let r = if take(c, uid, out) { 0 } else { MBOX_NOMSG };
    c.ret(r);
}

fn sceKernelCancelReceiveMbx(c: &mut Ctx) {
    let (uid, out) = (c.arg(0), c.arg(1));
    if mbx(c, uid).is_none() {
        return c.ret(UNKNOWN_MBXID);
    }
    let ws = c.k.threads.waiters(|w| matches!(w, Wait::Mbx { uid: u, .. } if *u == uid));
    for &w in &ws {
        c.k.threads.wake(w, WAIT_CANCEL);
        c.k.resched = true;
    }
    if out != 0 {
        c.mem.write32(out, ws.len() as u32);
    }
    c.ret(0);
}

fn sceKernelReferMbxStatus(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    let Some(b) = mbx(c, uid).cloned() else { return c.ret(UNKNOWN_MBXID) };
    let waiting = c.k.threads.waiters(|w| matches!(w, Wait::Mbx { uid: u, .. } if *u == uid)).len() as u32;
    // SceKernelMbxInfo: size, name[32], attr, numWaitThreads, numMessages, firstMessage.
    refer(c, p, &b.name, &[b.attr, waiting, b.queue.len() as u32, b.queue.first().copied().unwrap_or(0)]);
    c.ret(0);
}

#[cfg(test)]
mod tests {
    use crate::cpu::Cpu;
    use crate::kernel::Kernel;
    use crate::kernel::errors::*;
    use crate::kernel::thread::Status;
    use crate::mem::Memory;

    fn setup() -> (Kernel, Cpu, Memory, u32, u32) {
        let (mut k, mut cpu, mut mem) = (Kernel::new(), Cpu::default(), Memory::new());
        mem.write_cstr(0x0880_0000, "t", 8);
        let mut thread = |prio| k.call(&mut cpu, &mut mem, "sceKernelCreateThread", &[0x0880_0000, 0x0880_1000, prio, 0x1000, 0, 0]);
        let (a, b) = (thread(0x20), thread(0x20));
        assert!(a < 0x8000_0000 && b < 0x8000_0000);
        (k, cpu, mem, a, b)
    }

    #[test]
    fn mutex_lock_wait_and_handoff() {
        let (mut k, mut cpu, mut mem, a, b) = setup();
        let name = 0x0880_0000;
        k.threads.current = Some(a);
        let m = k.call(&mut cpu, &mut mem, "sceKernelCreateMutex", &[name, 0, 0, 0]);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelLockMutex", &[m, 1, 0]), 0);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelLockMutex", &[m, 1, 0]), MUTEX_RECURSIVE_NOT_ALLOWED);
        k.threads.current = Some(b);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelTryLockMutex", &[m, 1]), MUTEX_LOCKED);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelUnlockMutex", &[m, 1]), MUTEX_UNLOCKED);
        k.call(&mut cpu, &mut mem, "sceKernelLockMutex", &[m, 1, 0]);
        assert_eq!(k.threads.get(b).unwrap().status, Status::Waiting);
        k.threads.current = Some(a);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelUnlockMutex", &[m, 1]), 0);
        assert_ne!(k.threads.get(b).unwrap().status, Status::Waiting);
        // b owns it now: a cannot unlock it, b can.
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelUnlockMutex", &[m, 1]), MUTEX_UNLOCKED);
        k.threads.current = Some(b);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelUnlockMutex", &[m, 1]), 0);
        // Recursive: two locks, two unlocks.
        let r = k.call(&mut cpu, &mut mem, "sceKernelCreateMutex", &[name, super::RECURSIVE, 0, 0]);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelLockMutex", &[r, 1, 0]), 0);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelLockMutex", &[r, 1, 0]), 0);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelUnlockMutex", &[r, 2]), 0);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelUnlockMutex", &[r, 1]), MUTEX_UNLOCKED);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelDeleteMutex", &[m]), 0);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelLockMutex", &[m, 1, 0]), MUTEX_NOT_FOUND);
    }

    #[test]
    fn mbx_queue_priority_and_waiting_receiver() {
        let (mut k, mut cpu, mut mem, a, b) = setup();
        k.threads.current = Some(a);
        let (out, msgs) = (0x0880_2000, [0x0880_3000u32, 0x0880_3010, 0x0880_3020]);
        for (m, prio) in msgs.iter().zip([5u8, 1, 5]) {
            mem.write32(*m, 0xDEAD_BEEF);
            mem.write8(m + 4, prio);
        }
        let fifo = k.call(&mut cpu, &mut mem, "sceKernelCreateMbx", &[0x0880_0000, 0, 0]);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelPollMbx", &[fifo, out]), MBOX_NOMSG);
        for m in msgs {
            assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelSendMbx", &[fifo, m]), 0);
        }
        // Linked in order through their first words.
        assert_eq!((mem.read32(msgs[0]), mem.read32(msgs[1]), mem.read32(msgs[2])), (msgs[1], msgs[2], 0));
        for m in msgs {
            assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelPollMbx", &[fifo, out]), 0);
            assert_eq!(mem.read32(out), m);
        }
        let pri = k.call(&mut cpu, &mut mem, "sceKernelCreateMbx", &[0x0880_0000, super::MSG_PRIORITY, 0]);
        for m in msgs {
            k.call(&mut cpu, &mut mem, "sceKernelSendMbx", &[pri, m]);
        }
        for m in [msgs[1], msgs[0], msgs[2]] {
            assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelReceiveMbx", &[pri, out, 0]), 0);
            assert_eq!(mem.read32(out), m);
        }
        // An empty box: b waits, and a's send goes straight to it.
        k.threads.current = Some(b);
        k.call(&mut cpu, &mut mem, "sceKernelReceiveMbx", &[pri, out + 4, 0]);
        assert_eq!(k.threads.get(b).unwrap().status, Status::Waiting);
        k.threads.current = Some(a);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelSendMbx", &[pri, msgs[2]]), 0);
        assert_ne!(k.threads.get(b).unwrap().status, Status::Waiting);
        assert_eq!(mem.read32(out + 4), msgs[2]);
        assert_eq!(k.call(&mut cpu, &mut mem, "sceKernelPollMbx", &[pri, out]), MBOX_NOMSG);
    }
}
