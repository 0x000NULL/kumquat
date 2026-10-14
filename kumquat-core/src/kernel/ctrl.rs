//! sceCtrl (pspctrl.h): the pad, sampled once per vblank into a 64-entry ring. Peek reads the
//! newest samples; Read takes the samples since the last Read and waits for the next one when
//! there are none. The latch records presses and releases between ReadLatch calls.
#![allow(non_snake_case)]

use super::thread::{Wait, wait_until};
use super::{Ctx, Library};
use crate::func;

const RING: usize = 64;

#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Sample {
    pub time: u32,
    pub buttons: u32,
    pub lx: u8,
    pub ly: u8,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Ctrl {
    #[cfg_attr(feature = "savestate", serde(with = "crate::state::big"))]
    pub ring: [Sample; RING],
    /// Samples written so far (the newest is at (count - 1) % RING).
    pub count: u64,
    /// The sample count at the last Read.
    pub read: u64,
    pub cycle: u32,
    pub mode: u32,
    /// Latch: made (pressed), broken (released) since the last ReadLatch; the buttons then.
    pub make: u32,
    pub brk: u32,
    pub last: u32,
}

impl Default for Ctrl {
    fn default() -> Self {
        Ctrl {
            ring: [Sample { lx: 128, ly: 128, ..Default::default() }; RING],
            count: 0,
            read: 0,
            cycle: 0,
            mode: 0,
            make: 0,
            brk: 0,
            last: 0,
        }
    }
}

/// Takes a sample of the pad (at vblank) and wakes threads waiting in Read.
pub fn sample(c: &mut Ctx) {
    let (buttons, (lx, ly)) = (c.k.buttons, c.k.analog);
    let time = c.k.now_us() as u32;
    let k = &mut c.k.ctrl;
    let (lx, ly) = if k.mode == 1 { (lx, ly) } else { (128, 128) };
    k.ring[(k.count % RING as u64) as usize] = Sample { time, buttons, lx, ly };
    k.count += 1;
    k.make |= buttons & !k.last;
    k.brk |= !buttons & k.last;
    k.last = buttons;
    for w in c.k.threads.waiters(|w| matches!(w, Wait::Ctrl { .. })) {
        // The waiter's Read completes with the new sample: its v0 is the count.
        let Some(t) = c.k.threads.get(w) else { continue };
        let Wait::Ctrl { buf, n, negative } = t.wait else { continue };
        let got = finish_read(c, buf, n, negative);
        c.k.threads.wake(w, got);
        c.k.resched = true;
    }
}

/// Writes up to `n` samples (the oldest unread first) at `buf`; returns how many.
fn finish_read(c: &mut Ctx, buf: u32, n: u32, negative: bool) -> u32 {
    let k = &mut c.k.ctrl;
    let avail = (k.count - k.read).min(RING as u64).min(n as u64);
    let first = k.count - avail;
    let samples: Vec<Sample> = (first..k.count).map(|i| k.ring[(i % RING as u64) as usize]).collect();
    k.read = k.count;
    for (i, s) in samples.iter().enumerate() {
        write_sample(c, buf + 16 * i as u32, s, negative);
    }
    samples.len() as u32
}

/// SceCtrlData: TimeStamp, Buttons, Lx, Ly, Rsrv[6] (16 bytes).
fn write_sample(c: &mut Ctx, p: u32, s: &Sample, negative: bool) {
    c.mem.write32(p, s.time);
    c.mem.write32(p + 4, if negative { !s.buttons } else { s.buttons });
    c.mem.write8(p + 8, s.lx);
    c.mem.write8(p + 9, s.ly);
    c.mem.fill(p + 10, 0, 6);
}

pub static CTRL: Library = Library {
    name: "sceCtrl",
    funcs: &[
        func!(sceCtrlSetSamplingCycle, 1),
        func!(sceCtrlGetSamplingCycle, 1),
        func!(sceCtrlSetSamplingMode, 1),
        func!(sceCtrlGetSamplingMode, 1),
        func!(sceCtrlPeekBufferPositive, 2),
        func!(sceCtrlPeekBufferNegative, 2),
        func!(sceCtrlReadBufferPositive, 2),
        func!(sceCtrlReadBufferNegative, 2),
        func!(sceCtrlPeekLatch, 1),
        func!(sceCtrlReadLatch, 1),
        func!(sceCtrlSetIdleCancelThreshold, 2),
        func!(sceCtrlGetIdleCancelThreshold, 2),
    ],
};

fn sceCtrlSetSamplingCycle(c: &mut Ctx) {
    let old = c.k.ctrl.cycle;
    c.k.ctrl.cycle = c.arg(0);
    c.ret(old);
}

fn sceCtrlGetSamplingCycle(c: &mut Ctx) {
    let (p, v) = (c.arg(0), c.k.ctrl.cycle);
    c.mem.write32(p, v);
    c.ret(0);
}

fn sceCtrlSetSamplingMode(c: &mut Ctx) {
    let old = c.k.ctrl.mode;
    c.k.ctrl.mode = c.arg(0) & 1;
    c.ret(old);
}

fn sceCtrlGetSamplingMode(c: &mut Ctx) {
    let (p, v) = (c.arg(0), c.k.ctrl.mode);
    c.mem.write32(p, v);
    c.ret(0);
}

/// Peek: the newest `n` samples, oldest first, without consuming them.
fn peek(c: &mut Ctx, negative: bool) {
    let (buf, n) = (c.arg(0), c.arg(1).min(RING as u32));
    let k = &c.k.ctrl;
    let have = k.count.min(RING as u64).min(n as u64).max(1);
    let first = k.count.saturating_sub(have);
    let samples: Vec<Sample> = if k.count == 0 {
        vec![Sample { lx: 128, ly: 128, ..Default::default() }]
    } else {
        (first..k.count).map(|i| k.ring[(i % RING as u64) as usize]).collect()
    };
    for (i, s) in samples.iter().enumerate() {
        write_sample(c, buf + 16 * i as u32, s, negative);
    }
    c.ret(samples.len() as u32);
}

fn sceCtrlPeekBufferPositive(c: &mut Ctx) {
    peek(c, false)
}

fn sceCtrlPeekBufferNegative(c: &mut Ctx) {
    peek(c, true)
}

fn read(c: &mut Ctx, negative: bool) {
    let (buf, n) = (c.arg(0), c.arg(1).min(RING as u32));
    if c.k.ctrl.count > c.k.ctrl.read {
        let got = finish_read(c, buf, n, negative);
        return c.ret(got);
    }
    c.ret(0);
    wait_until(c, Wait::Ctrl { buf, n, negative }, None, 0);
}

fn sceCtrlReadBufferPositive(c: &mut Ctx) {
    read(c, false)
}

fn sceCtrlReadBufferNegative(c: &mut Ctx) {
    read(c, true)
}

/// SceCtrlLatch: uiMake, uiBreak, uiPress, uiRelease. Returns the samples since the last read.
fn latch(c: &mut Ctx, reset: bool) {
    let p = c.arg(0);
    let k = &mut c.k.ctrl;
    let (make, brk, press) = (k.make, k.brk, k.last);
    let n = (k.count - k.read).min(u32::MAX as u64) as u32;
    if reset {
        k.make = 0;
        k.brk = 0;
        k.read = k.count;
    }
    c.mem.write32(p, make);
    c.mem.write32(p + 4, brk);
    c.mem.write32(p + 8, press);
    c.mem.write32(p + 12, !press);
    c.ret(n);
}

fn sceCtrlPeekLatch(c: &mut Ctx) {
    latch(c, false)
}

fn sceCtrlReadLatch(c: &mut Ctx) {
    latch(c, true)
}

fn sceCtrlSetIdleCancelThreshold(c: &mut Ctx) {
    c.ret(0);
}

fn sceCtrlGetIdleCancelThreshold(c: &mut Ctx) {
    for i in 0..2 {
        let p = c.arg(i);
        if p != 0 {
            c.mem.write32(p, 0xFFFF_FFFF);
        }
    }
    c.ret(0);
}
