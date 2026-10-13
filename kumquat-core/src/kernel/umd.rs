//! sceUmdUser: the UMD drive (pspumd.h). The disc is in the drive from boot (present and
//! initialised); sceUmdActivate makes it ready (readable as disc0:). Waits on the drive state
//! end as soon as it has a wanted bit; the registered callback is notified with the new state.
#![allow(non_snake_case)]

use super::thread::{self, Wait};
use super::{Ctx, Library, errors::*};
use crate::func;

pub const STAT_NOT_PRESENT: u32 = 0x01;
pub const STAT_PRESENT: u32 = 0x02;
pub const STAT_CHANGED: u32 = 0x04;
pub const STAT_INITING: u32 = 0x08;
pub const STAT_INITED: u32 = 0x10;
pub const STAT_READY: u32 = 0x20;

pub static UMD: Library = Library {
    name: "sceUmdUser",
    funcs: &[
        func!(sceUmdCheckMedium, 0),
        func!(sceUmdActivate, 2),
        func!(sceUmdDeactivate, 2),
        func!(sceUmdGetDriveStat, 0),
        func!(sceUmdWaitDriveStat, 1),
        func!(sceUmdWaitDriveStatWithTimer, 2),
        func!(sceUmdWaitDriveStatCB, 2),
        func!(sceUmdCancelWaitDriveStat, 0),
        func!(sceUmdGetErrorStat, 0),
        func!(sceUmdGetDiscInfo, 1),
        func!(sceUmdRegisterUMDCallBack, 1),
        func!(sceUmdUnRegisterUMDCallBack, 1),
        func!(sceUmdReplacePermit, 0),
        func!(sceUmdReplaceProhibit, 0),
    ],
};

fn set_stat(c: &mut Ctx, stat: u32) {
    if c.k.umd_stat == stat {
        return;
    }
    c.k.umd_stat = stat;
    thread::umd_changed(c);
    if let Some(cb) = c.k.umd_callback {
        thread::notify(c, cb, stat);
    }
}

fn sceUmdCheckMedium(c: &mut Ctx) {
    let v = (c.k.io.umd.is_some() && c.k.umd_stat & STAT_PRESENT != 0) as u32;
    c.ret(v);
}

fn sceUmdActivate(c: &mut Ctx) {
    if c.k.io.umd.is_none() {
        return c.ret(ERRNO_DEVICE_NOT_FOUND);
    }
    let s = c.k.umd_stat | STAT_READY;
    set_stat(c, s);
    c.ret(0);
}

fn sceUmdDeactivate(c: &mut Ctx) {
    let s = c.k.umd_stat & !STAT_READY;
    set_stat(c, s);
    c.ret(0);
}

fn sceUmdGetDriveStat(c: &mut Ctx) {
    let v = c.k.umd_stat;
    c.ret(v);
}

/// Waits for any of `bits`; `timeout` in microseconds (0 = forever).
fn wait_stat(c: &mut Ctx, bits: u32, timeout_us: u32, cb: bool) {
    c.ret(0);
    if c.k.umd_stat & bits != 0 {
        if cb {
            // The CB form still runs pending callbacks.
            if let Some(cur) = c.k.threads.current {
                thread::dispatch(c, cur);
            }
        }
        return;
    }
    let deadline = (timeout_us != 0).then(|| c.k.now + timeout_us as u64 * 1_000_000);
    if cb {
        thread::wait_until_cb(c, Wait::UmdStat(bits), deadline, 0);
    } else {
        thread::wait_until(c, Wait::UmdStat(bits), deadline, 0);
    }
}

fn sceUmdWaitDriveStat(c: &mut Ctx) {
    wait_stat(c, c.arg(0), 0, false)
}

fn sceUmdWaitDriveStatWithTimer(c: &mut Ctx) {
    wait_stat(c, c.arg(0), c.arg(1), false)
}

fn sceUmdWaitDriveStatCB(c: &mut Ctx) {
    wait_stat(c, c.arg(0), c.arg(1), true)
}

fn sceUmdCancelWaitDriveStat(c: &mut Ctx) {
    for w in c.k.threads.waiters(|w| matches!(w, Wait::UmdStat(_))) {
        c.k.threads.wake(w, WAIT_CANCEL);
        c.k.resched = true;
    }
    c.ret(0);
}

fn sceUmdGetErrorStat(c: &mut Ctx) {
    c.ret(0);
}

/// pspUmdInfo: size, type (PSP_UMD_TYPE_GAME).
fn sceUmdGetDiscInfo(c: &mut Ctx) {
    let p = c.arg(0);
    if c.mem.read32(p) != 8 {
        return c.ret(ERRNO_INVALID_ARGUMENT);
    }
    c.mem.write32(p + 4, 0x10);
    c.ret(0);
}

fn sceUmdRegisterUMDCallBack(c: &mut Ctx) {
    let cb = c.arg(0);
    if !matches!(c.k.objects.get(&cb), Some(thread::Object::Callback(_))) {
        return c.ret(ERRNO_INVALID_ARGUMENT);
    }
    c.k.umd_callback = Some(cb);
    c.ret(0);
}

fn sceUmdUnRegisterUMDCallBack(c: &mut Ctx) {
    if c.k.umd_callback == Some(c.arg(0)) {
        c.k.umd_callback = None;
        c.ret(0);
    } else {
        c.ret(ERRNO_INVALID_ARGUMENT);
    }
}

fn sceUmdReplacePermit(c: &mut Ctx) {
    c.ret(0);
}

fn sceUmdReplaceProhibit(c: &mut Ctx) {
    c.ret(0);
}
