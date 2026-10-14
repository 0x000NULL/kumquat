//! ThreadManForUser's memory pools (pspthreadman.h): variable-size (VPL) and fixed-size (FPL).
//! Each pool takes its memory from a sysmem partition when it is created; allocations inside it
//! are Kumquat's own (VPL: first fit, 8-byte aligned; FPL: the lowest free block). A thread that
//! cannot allocate waits until a free makes room. Registered as a third "ThreadManForUser" table.
#![allow(non_snake_case)]

use super::sysmem::Place;
use super::thread::{Object, Wait, wait_maybe_cb};
use super::{Ctx, Library, errors::*};
use crate::func;

/// PSP_VPL_ATTR_HIGHMEM / PSP_FPL_ATTR_HIGHMEM: take the pool from the top of the partition.
const ATTR_HIGHMEM: u32 = 0x4000;
/// PSP_*_ATTR_PRIORITY: waiters are served by priority (else in order).
const ATTR_PRIORITY: u32 = 0x100;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Vpl {
    pub name: String,
    pub attr: u32,
    pub base: u32,
    pub size: u32,
    /// Allocated (address, size), sorted by address.
    pub used: Vec<(u32, u32)>,
}

impl Vpl {
    fn free_bytes(&self) -> u32 {
        self.size - self.used.iter().map(|u| u.1).sum::<u32>()
    }

    fn alloc(&mut self, size: u32) -> Option<u32> {
        let size = size.checked_add(7)? & !7;
        let mut at = self.base;
        let mut slot = self.used.len();
        for (i, &(a, s)) in self.used.iter().enumerate() {
            if a - at >= size {
                slot = i;
                break;
            }
            at = a + s;
        }
        if slot == self.used.len() && self.base + self.size - at < size {
            return None;
        }
        self.used.insert(slot, (at, size));
        Some(at)
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Fpl {
    pub name: String,
    pub attr: u32,
    pub base: u32,
    pub block: u32,
    pub used: Vec<bool>,
}

pub static THREADMAN_POOL: Library = Library {
    name: "ThreadManForUser",
    funcs: &[
        func!(sceKernelCreateVpl, 5),
        func!(sceKernelDeleteVpl, 1),
        func!(sceKernelAllocateVpl, 4),
        func!(sceKernelAllocateVplCB, 4),
        func!(sceKernelTryAllocateVpl, 3),
        func!(sceKernelFreeVpl, 2),
        func!(sceKernelCancelVpl, 2),
        func!(sceKernelReferVplStatus, 2),
        func!(sceKernelCreateFpl, 6),
        func!(sceKernelDeleteFpl, 1),
        func!(sceKernelAllocateFpl, 3),
        func!(sceKernelAllocateFplCB, 3),
        func!(sceKernelTryAllocateFpl, 2),
        func!(sceKernelFreeFpl, 2),
        func!(sceKernelCancelFpl, 2),
        func!(sceKernelReferFplStatus, 2),
    ],
};

fn vpl<'a>(c: &'a mut Ctx, uid: u32) -> Option<&'a mut Vpl> {
    match c.k.objects.get_mut(&uid) {
        Some(Object::Vpl(v)) => Some(v),
        _ => None,
    }
}

fn fpl<'a>(c: &'a mut Ctx, uid: u32) -> Option<&'a mut Fpl> {
    match c.k.objects.get_mut(&uid) {
        Some(Object::Fpl(f)) => Some(f),
        _ => None,
    }
}

/// The pool's memory from partition `part`.
fn pool_memory(c: &mut Ctx, uid: u32, name: &str, part: u32, attr: u32, size: u32) -> Result<u32, u32> {
    let place = if attr & ATTR_HIGHMEM != 0 { Place::High } else { Place::Low };
    let p = c.k.sysmem.partition(part).ok_or(ILLEGAL_PARTITION)?;
    p.alloc(uid, name, place, size, 8).ok_or(NO_MEMORY)
}

/// Writes a pool's info: size, name[32], then `fields` (each u32).
fn write_info(c: &mut Ctx, p: u32, name: &str, fields: &[u32]) {
    let full = 36 + 4 * fields.len();
    let size = (c.mem.read32(p) as usize).min(full);
    let mut b = vec![0u8; full];
    b[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    let n = name.as_bytes();
    b[4..4 + n.len().min(31)].copy_from_slice(&n[..n.len().min(31)]);
    for (i, v) in fields.iter().enumerate() {
        b[36 + 4 * i..40 + 4 * i].copy_from_slice(&v.to_le_bytes());
    }
    c.mem.write_bytes(p, &b[..size]);
}

/// The threads waiting on pool `uid`, in the order they are served.
fn waiters(c: &Ctx, uid: u32, by_prio: bool) -> Vec<u32> {
    let mut ws: Vec<(u32, u32, u64)> =
        c.k.threads
            .list
            .iter()
            .filter(|t| matches!(t.wait, Wait::Vpl { uid: u, .. } | Wait::Fpl { uid: u, .. } if u == uid))
            .filter(|t| t.status == super::thread::Status::Waiting)
            .map(|t| (t.uid, t.priority, t.seq))
            .collect();
    if by_prio {
        ws.sort_by_key(|&(_, p, s)| (p, s));
    } else {
        ws.sort_by_key(|&(_, _, s)| s);
    }
    ws.into_iter().map(|w| w.0).collect()
}

// ---- VPL ----

fn sceKernelCreateVpl(c: &mut Ctx) {
    let name = c.str_arg(0);
    let (part, attr, size) = (c.arg(1), c.arg(2), c.arg(3));
    if size == 0 {
        return c.ret(ILLEGAL_MEMSIZE);
    }
    let uid = c.k.new_uid();
    match pool_memory(c, uid, &name, part, attr, size) {
        Ok(base) => {
            c.k.objects.insert(uid, Object::Vpl(Vpl { name, attr, base, size, used: Vec::new() }));
            c.ret(uid)
        }
        Err(e) => c.ret(e),
    }
}

fn sceKernelDeleteVpl(c: &mut Ctx) {
    let uid = c.arg(0);
    if vpl(c, uid).is_none() {
        return c.ret(UNKNOWN_VPLID);
    }
    c.k.objects.remove(&uid);
    c.k.sysmem.user.free(uid);
    for w in waiters(c, uid, false) {
        c.k.threads.wake(w, WAIT_DELETE);
    }
    c.k.resched = true;
    c.ret(0);
}

fn allocate_vpl(c: &mut Ctx, cb: bool) {
    let (uid, size, out, timeout) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    let Some(v) = vpl(c, uid) else { return c.ret(UNKNOWN_VPLID) };
    if size == 0 || size > v.size {
        return c.ret(ILLEGAL_MEMSIZE);
    }
    if let Some(a) = v.alloc(size) {
        c.mem.write32(out, a);
        return c.ret(0);
    }
    c.ret(0);
    wait_maybe_cb(c, cb, Wait::Vpl { uid, size, out }, timeout);
}

fn sceKernelAllocateVpl(c: &mut Ctx) {
    allocate_vpl(c, false)
}

fn sceKernelAllocateVplCB(c: &mut Ctx) {
    allocate_vpl(c, true)
}

fn sceKernelTryAllocateVpl(c: &mut Ctx) {
    let (uid, size, out) = (c.arg(0), c.arg(1), c.arg(2));
    let Some(v) = vpl(c, uid) else { return c.ret(UNKNOWN_VPLID) };
    if size == 0 || size > v.size {
        return c.ret(ILLEGAL_MEMSIZE);
    }
    match v.alloc(size) {
        Some(a) => {
            c.mem.write32(out, a);
            c.ret(0)
        }
        None => c.ret(NO_MEMORY),
    }
}

fn sceKernelFreeVpl(c: &mut Ctx) {
    let (uid, addr) = (c.arg(0), c.arg(1));
    let Some(v) = vpl(c, uid) else { return c.ret(UNKNOWN_VPLID) };
    let Some(i) = v.used.iter().position(|u| u.0 == addr) else { return c.ret(ILLEGAL_MEMBLOCK) };
    v.used.remove(i);
    let by_prio = v.attr & ATTR_PRIORITY != 0;
    // Serve the waiters that now fit, in order; the first that does not fit stops the rest.
    for w in waiters(c, uid, by_prio) {
        let Some(Wait::Vpl { size, out, .. }) = c.k.threads.get(w).map(|t| t.wait.clone()) else { continue };
        let Some(a) = vpl(c, uid).and_then(|v| v.alloc(size)) else { break };
        c.mem.write32(out, a);
        c.k.threads.wake(w, 0);
        c.k.resched = true;
    }
    c.ret(0);
}

fn sceKernelCancelVpl(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    if vpl(c, uid).is_none() {
        return c.ret(UNKNOWN_VPLID);
    }
    let ws = waiters(c, uid, false);
    if p != 0 {
        c.mem.write32(p, ws.len() as u32);
    }
    for w in ws {
        c.k.threads.wake(w, WAIT_CANCEL);
    }
    c.k.resched = true;
    c.ret(0);
}

/// SceKernelVplInfo: size, name, attr, poolSize, freeSize, numWaitThreads.
fn sceKernelReferVplStatus(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    let Some(v) = vpl(c, uid).cloned() else { return c.ret(UNKNOWN_VPLID) };
    let n = waiters(c, uid, false).len() as u32;
    write_info(c, p, &v.name, &[v.attr, v.size, v.free_bytes(), n]);
    c.ret(0);
}

// ---- FPL ----

fn sceKernelCreateFpl(c: &mut Ctx) {
    let name = c.str_arg(0);
    let (part, attr, block, count) = (c.arg(1), c.arg(2), c.arg(3), c.arg(4));
    if block == 0 || count == 0 {
        return c.ret(ILLEGAL_MEMSIZE);
    }
    let block = (block + 3) & !3;
    let Some(total) = block.checked_mul(count) else { return c.ret(ILLEGAL_MEMSIZE) };
    let uid = c.k.new_uid();
    match pool_memory(c, uid, &name, part, attr, total) {
        Ok(base) => {
            c.k.objects.insert(uid, Object::Fpl(Fpl { name, attr, base, block, used: vec![false; count as usize] }));
            c.ret(uid)
        }
        Err(e) => c.ret(e),
    }
}

fn sceKernelDeleteFpl(c: &mut Ctx) {
    let uid = c.arg(0);
    if fpl(c, uid).is_none() {
        return c.ret(UNKNOWN_FPLID);
    }
    c.k.objects.remove(&uid);
    c.k.sysmem.user.free(uid);
    for w in waiters(c, uid, false) {
        c.k.threads.wake(w, WAIT_DELETE);
    }
    c.k.resched = true;
    c.ret(0);
}

fn take_block(f: &mut Fpl) -> Option<u32> {
    let i = f.used.iter().position(|u| !u)?;
    f.used[i] = true;
    Some(f.base + f.block * i as u32)
}

fn allocate_fpl(c: &mut Ctx, cb: bool) {
    let (uid, out, timeout) = (c.arg(0), c.arg(1), c.arg(2));
    let Some(f) = fpl(c, uid) else { return c.ret(UNKNOWN_FPLID) };
    if let Some(a) = take_block(f) {
        c.mem.write32(out, a);
        return c.ret(0);
    }
    c.ret(0);
    wait_maybe_cb(c, cb, Wait::Fpl { uid, out }, timeout);
}

fn sceKernelAllocateFpl(c: &mut Ctx) {
    allocate_fpl(c, false)
}

fn sceKernelAllocateFplCB(c: &mut Ctx) {
    allocate_fpl(c, true)
}

fn sceKernelTryAllocateFpl(c: &mut Ctx) {
    let (uid, out) = (c.arg(0), c.arg(1));
    let Some(f) = fpl(c, uid) else { return c.ret(UNKNOWN_FPLID) };
    match take_block(f) {
        Some(a) => {
            c.mem.write32(out, a);
            c.ret(0)
        }
        None => c.ret(NO_MEMORY),
    }
}

fn sceKernelFreeFpl(c: &mut Ctx) {
    let (uid, addr) = (c.arg(0), c.arg(1));
    let Some(f) = fpl(c, uid) else { return c.ret(UNKNOWN_FPLID) };
    let off = addr.wrapping_sub(f.base);
    let i = (off / f.block) as usize;
    if off % f.block != 0 || i >= f.used.len() || !f.used[i] {
        return c.ret(ILLEGAL_MEMBLOCK);
    }
    // A waiter takes the freed block directly.
    let by_prio = f.attr & ATTR_PRIORITY != 0;
    if let Some(w) = waiters(c, uid, by_prio).first().copied()
        && let Some(Wait::Fpl { out, .. }) = c.k.threads.get(w).map(|t| t.wait.clone())
    {
        c.mem.write32(out, addr);
        c.k.threads.wake(w, 0);
        c.k.resched = true;
    } else if let Some(f) = fpl(c, uid) {
        f.used[i] = false;
    }
    c.ret(0);
}

fn sceKernelCancelFpl(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    if fpl(c, uid).is_none() {
        return c.ret(UNKNOWN_FPLID);
    }
    let ws = waiters(c, uid, false);
    if p != 0 {
        c.mem.write32(p, ws.len() as u32);
    }
    for w in ws {
        c.k.threads.wake(w, WAIT_CANCEL);
    }
    c.k.resched = true;
    c.ret(0);
}

/// SceKernelFplInfo: size, name, attr, blockSize, numBlocks, freeBlocks, numWaitThreads.
fn sceKernelReferFplStatus(c: &mut Ctx) {
    let (uid, p) = (c.arg(0), c.arg(1));
    let Some(f) = fpl(c, uid).cloned() else { return c.ret(UNKNOWN_FPLID) };
    let n = waiters(c, uid, false).len() as u32;
    let free = f.used.iter().filter(|u| !**u).count() as u32;
    write_info(c, p, &f.name, &[f.attr, f.block, f.used.len() as u32, free, n]);
    c.ret(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpl_first_fit() {
        let mut v = Vpl { name: "t".into(), attr: 0, base: 0x1000, size: 64, used: Vec::new() };
        assert_eq!(v.alloc(10), Some(0x1000)); // rounded to 16
        assert_eq!(v.alloc(16), Some(0x1010));
        assert_eq!(v.alloc(40), None);
        v.used.remove(0);
        assert_eq!(v.alloc(8), Some(0x1000)); // the hole at the start
        assert_eq!(v.alloc(32), Some(0x1020));
        assert_eq!(v.free_bytes(), 64 - 8 - 16 - 32);
    }
}
