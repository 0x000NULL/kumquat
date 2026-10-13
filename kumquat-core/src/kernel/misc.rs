//! The small libraries: LoadExecForUser (exit), UtilsForUser (caches, libc time),
//! sceUtility's system parameters, and scePower (clocks; the battery is always full).
#![allow(non_snake_case)]

use super::{Ctx, Exit, Library};
use crate::func;

pub static LOADEXEC: Library = Library {
    name: "LoadExecForUser",
    funcs: &[func!(sceKernelExitGame, 0), func!(sceKernelExitGameWithStatus, 1), func!(sceKernelRegisterExitCallback, 1)],
};

fn sceKernelExitGame(c: &mut Ctx) {
    c.k.exit = Some(Exit::Game);
    c.ret(0);
}

fn sceKernelExitGameWithStatus(c: &mut Ctx) {
    sceKernelExitGame(c)
}

fn sceKernelRegisterExitCallback(c: &mut Ctx) {
    c.ret(0);
}

pub static UTILS: Library = Library {
    name: "UtilsForUser",
    funcs: &[
        func!(sceKernelDcacheWritebackAll, 0),
        func!(sceKernelDcacheWritebackInvalidateAll, 0),
        func!(sceKernelDcacheWritebackRange, 2),
        func!(sceKernelDcacheWritebackInvalidateRange, 2),
        func!(sceKernelDcacheInvalidateRange, 2),
        func!(sceKernelIcacheInvalidateAll, 0),
        func!(sceKernelIcacheInvalidateRange, 2),
        func!(sceKernelLibcTime, 1),
        func!(sceKernelLibcClock, 0),
        func!(sceKernelLibcGettimeofday, 2),
    ],
};

// The caches are not emulated: memory is always coherent, so these only return. (When the
// cached interpreter lands, the icache calls invalidate its blocks.)
fn sceKernelDcacheWritebackAll(c: &mut Ctx) {
    c.ret(0);
}
fn sceKernelDcacheWritebackInvalidateAll(c: &mut Ctx) {
    c.ret(0);
}
fn sceKernelDcacheWritebackRange(c: &mut Ctx) {
    c.ret(0);
}
fn sceKernelDcacheWritebackInvalidateRange(c: &mut Ctx) {
    c.ret(0);
}
fn sceKernelDcacheInvalidateRange(c: &mut Ctx) {
    c.ret(0);
}
fn sceKernelIcacheInvalidateAll(c: &mut Ctx) {
    c.ret(0);
}
fn sceKernelIcacheInvalidateRange(c: &mut Ctx) {
    c.ret(0);
}

/// The emulated wall clock: a fixed epoch (2008-01-01 00:00:00 UTC) plus the time since boot,
/// so runs are deterministic.
pub const EPOCH: u64 = 1_199_145_600;

fn sceKernelLibcTime(c: &mut Ctx) {
    let t = (EPOCH + c.k.now_us() / 1_000_000) as u32;
    let p = c.arg(0);
    if p != 0 {
        c.mem.write32(p, t);
    }
    c.ret(t);
}

fn sceKernelLibcClock(c: &mut Ctx) {
    let v = c.k.now_us() as u32;
    c.ret(v);
}

fn sceKernelLibcGettimeofday(c: &mut Ctx) {
    let p = c.arg(0);
    let us = c.k.now_us();
    if p != 0 {
        c.mem.write32(p, (EPOCH + us / 1_000_000) as u32);
        c.mem.write32(p + 4, (us % 1_000_000) as u32);
    }
    c.ret(0);
}

pub static UTILITY: Library = Library {
    name: "sceUtility",
    funcs: &[
        func!(sceUtilityGetSystemParamInt, 2),
        func!(sceUtilityGetSystemParamString, 3),
        func!(sceUtilityLoadModule, 1),
        func!(sceUtilityUnloadModule, 1),
        func!(sceUtilityLoadNetModule, 1),
        func!(sceUtilityUnloadNetModule, 1),
        func!(sceUtilityLoadAvModule, 1),
        func!(sceUtilityUnloadAvModule, 1),
        func!(sceUtilitySavedataInitStart, 1),
        func!(sceUtilitySavedataGetStatus, 0),
        func!(sceUtilitySavedataUpdate, 1),
        func!(sceUtilitySavedataShutdownStart, 0),
    ],
};

// The utility modules (network, AV codecs, fonts, ...) are firmware: their libraries are HLE'd,
// so loading one only succeeds.
// The savedata utility (psputility_savedata.h), basic until M6: there is no memory stick, so
// every request finishes at once with its mode's NO_MEMSTICK result (numbers from uofw's
// utility_savedata.h). Status (pspsdk): 1 starting, 2 running, 3 finished, 4 shutting down,
// 0 idle; each GetStatus moves it on one step.

/// The result of a SceUtilitySavedataParam mode (PspUtilitySavedataMode) with no memory stick.
fn savedata_no_ms(mode: u32) -> u32 {
    match mode {
        0 | 2 | 4 => 0x8011_0301,      // AUTOLOAD, LOAD, LISTLOAD
        1 | 3 | 5 => 0x8011_0381,      // AUTOSAVE, SAVE, LISTSAVE
        6 | 7 | 9 | 10 => 0x8011_0341, // the deletes
        8 => 0x8011_03C1,              // SIZES
        _ => 0x8011_0321,              // the read/write modes
    }
}

fn sceUtilitySavedataInitStart(c: &mut Ctx) {
    let p = c.arg(0);
    if c.k.savedata_status != 0 {
        return c.ret(0x8011_0001); // SCE_UTILITY_ERROR_INVALID_STATUS (busy)
    }
    // pspUtilityDialogCommon is 48 bytes, result at 28; the mode follows it.
    let mode = c.mem.read32(p + 48);
    c.mem.write32(p + 28, savedata_no_ms(mode));
    c.k.savedata_status = 1;
    c.ret(0);
}

fn sceUtilitySavedataGetStatus(c: &mut Ctx) {
    let s = c.k.savedata_status;
    c.k.savedata_status = match s {
        1 => 2,
        2 => 3,
        4 => 0,
        s => s,
    };
    c.ret(s);
}

fn sceUtilitySavedataUpdate(c: &mut Ctx) {
    c.ret(0);
}

fn sceUtilitySavedataShutdownStart(c: &mut Ctx) {
    if c.k.savedata_status != 3 {
        return c.ret(0x8011_0001);
    }
    c.k.savedata_status = 4;
    c.ret(0);
}

fn sceUtilityLoadModule(c: &mut Ctx) {
    c.ret(0);
}
fn sceUtilityUnloadModule(c: &mut Ctx) {
    c.ret(0);
}
fn sceUtilityLoadNetModule(c: &mut Ctx) {
    c.ret(0);
}
fn sceUtilityUnloadNetModule(c: &mut Ctx) {
    c.ret(0);
}
fn sceUtilityLoadAvModule(c: &mut Ctx) {
    c.ret(0);
}
fn sceUtilityUnloadAvModule(c: &mut Ctx) {
    c.ret(0);
}

/// sceImpose: the system overlays (volume, UMD pop-up, battery icon). Nothing is drawn.
pub static IMPOSE: Library = Library {
    name: "sceImpose",
    funcs: &[
        func!(sceImposeSetUMDPopup, 1),
        func!(sceImposeGetUMDPopup, 0),
        func!(sceImposeSetHomePopup, 1),
        func!(sceImposeGetHomePopup, 0),
        func!(sceImposeSetLanguageMode, 2),
        func!(sceImposeGetLanguageMode, 2),
        func!(sceImposeGetBatteryIconStatus, 2),
    ],
};

fn sceImposeSetUMDPopup(c: &mut Ctx) {
    c.ret(0);
}
fn sceImposeGetUMDPopup(c: &mut Ctx) {
    c.ret(0);
}
fn sceImposeSetHomePopup(c: &mut Ctx) {
    c.ret(0);
}
fn sceImposeGetHomePopup(c: &mut Ctx) {
    c.ret(0);
}
fn sceImposeSetLanguageMode(c: &mut Ctx) {
    c.ret(0);
}
/// English, cross confirms (as sceUtilityGetSystemParamInt).
fn sceImposeGetLanguageMode(c: &mut Ctx) {
    let (lang, button) = (c.arg(0), c.arg(1));
    if lang != 0 {
        c.mem.write32(lang, 1);
    }
    if button != 0 {
        c.mem.write32(button, 1);
    }
    c.ret(0);
}
/// A full battery, not charging.
fn sceImposeGetBatteryIconStatus(c: &mut Ctx) {
    let (charging, icon) = (c.arg(0), c.arg(1));
    if charging != 0 {
        c.mem.write32(charging, 0);
    }
    if icon != 0 {
        c.mem.write32(icon, 3);
    }
    c.ret(0);
}

/// PSP_SYSTEMPARAM_RETVAL_FAIL (psputility_sysparam.h).
const SYSPARAM_FAIL: u32 = 0x8011_0103;

fn sceUtilityGetSystemParamInt(c: &mut Ctx) {
    let (id, p) = (c.arg(0), c.arg(1));
    // psputility_sysparam.h ids; values are an English, Western-layout console.
    let v = match id {
        2 => 0, // ad hoc channel: automatic
        3 => 0, // WLAN power save: off
        4 => 1, // date format: MM/DD/YYYY
        5 => 1, // time format: 12-hour
        6 => 0, // time zone: UTC (minutes)
        7 => 0, // daylight saving: standard
        8 => 1, // language: English
        9 => 1, // button swap: cross confirms
        _ => return c.ret(SYSPARAM_FAIL),
    };
    c.mem.write32(p, v);
    c.ret(0);
}

fn sceUtilityGetSystemParamString(c: &mut Ctx) {
    let (id, p, len) = (c.arg(0), c.arg(1), c.arg(2));
    if id != 1 {
        return c.ret(SYSPARAM_FAIL);
    }
    c.mem.write_cstr(p, "Kumquat", len as usize);
    c.ret(0);
}

pub static POWER: Library = Library {
    name: "scePower",
    funcs: &[
        func!(scePowerSetClockFrequency, 3),
        func!(scePower_EBD177D6, 3),
        func!(scePowerSetCpuClockFrequency, 1),
        func!(scePowerSetBusClockFrequency, 1),
        func!(scePowerGetCpuClockFrequency, 0),
        func!(scePowerGetCpuClockFrequencyInt, 0),
        func!(scePowerGetBusClockFrequency, 0),
        func!(scePowerGetBusClockFrequencyInt, 0),
        func!(scePowerRegisterCallback, 2),
        func!(scePowerUnregisterCallback, 1),
        func!(scePowerIsPowerOnline, 0),
        func!(scePowerIsBatteryExist, 0),
        func!(scePowerIsBatteryCharging, 0),
        func!(scePowerIsLowBattery, 0),
        func!(scePowerGetBatteryLifePercent, 0),
        func!(scePowerGetBatteryLifeTime, 0),
        func!(scePowerLock, 1),
        func!(scePowerUnlock, 1),
        func!(scePowerTick, 1),
    ],
};

fn scePowerSetClockFrequency(c: &mut Ctx) {
    let (cpu, bus) = (c.arg(1), c.arg(2));
    if !(1..=333).contains(&cpu) || !(1..=166).contains(&bus) {
        return c.ret(super::errors::INVALID_VALUE);
    }
    c.k.set_cpu_clock(cpu);
    c.k.bus_mhz = bus;
    c.ret(0);
}

/// Known only by its NID. Patapon calls it with (333, 333, 166) and (222, 222, 111), the
/// arguments of scePowerSetClockFrequency (pll, cpu, bus): it is handled as that call.
fn scePower_EBD177D6(c: &mut Ctx) {
    scePowerSetClockFrequency(c)
}

fn scePowerSetCpuClockFrequency(c: &mut Ctx) {
    let cpu = c.arg(0);
    if !(1..=333).contains(&cpu) {
        return c.ret(super::errors::INVALID_VALUE);
    }
    c.k.set_cpu_clock(cpu);
    c.ret(0);
}

fn scePowerSetBusClockFrequency(c: &mut Ctx) {
    let bus = c.arg(0);
    if !(1..=166).contains(&bus) {
        return c.ret(super::errors::INVALID_VALUE);
    }
    c.k.bus_mhz = bus;
    c.ret(0);
}

fn scePowerGetCpuClockFrequency(c: &mut Ctx) {
    let v = c.k.cpu_mhz;
    c.ret(v);
}
fn scePowerGetCpuClockFrequencyInt(c: &mut Ctx) {
    let v = c.k.cpu_mhz;
    c.ret(v);
}
fn scePowerGetBusClockFrequency(c: &mut Ctx) {
    let v = c.k.bus_mhz;
    c.ret(v);
}
fn scePowerGetBusClockFrequencyInt(c: &mut Ctx) {
    let v = c.k.bus_mhz;
    c.ret(v);
}
fn scePowerRegisterCallback(c: &mut Ctx) {
    c.ret(0);
}
fn scePowerUnregisterCallback(c: &mut Ctx) {
    c.ret(0);
}
fn scePowerIsPowerOnline(c: &mut Ctx) {
    c.ret(1);
}
fn scePowerIsBatteryExist(c: &mut Ctx) {
    c.ret(1);
}
fn scePowerIsBatteryCharging(c: &mut Ctx) {
    c.ret(0);
}
fn scePowerIsLowBattery(c: &mut Ctx) {
    c.ret(0);
}
fn scePowerGetBatteryLifePercent(c: &mut Ctx) {
    c.ret(100);
}
fn scePowerGetBatteryLifeTime(c: &mut Ctx) {
    c.ret(300);
}
fn scePowerLock(c: &mut Ctx) {
    c.ret(0);
}
fn scePowerUnlock(c: &mut Ctx) {
    c.ret(0);
}
fn scePowerTick(c: &mut Ctx) {
    c.ret(0);
}

/// Kernel_Library: interrupt suspension. No guest interrupt handlers run (the HLE kernel owns
/// the hardware), so suspending only records the flag the matching resume restores.
pub static KERNEL_LIBRARY: Library = Library {
    name: "Kernel_Library",
    funcs: &[
        func!(sceKernelCpuSuspendIntr, 0),
        func!(sceKernelCpuResumeIntr, 1),
        func!(sceKernelCpuResumeIntrWithSync, 1),
        func!(sceKernelIsCpuIntrEnable, 0),
        func!(sceKernelIsCpuIntrSuspended, 1),
    ],
};

fn sceKernelCpuSuspendIntr(c: &mut Ctx) {
    let was = c.k.intr_enabled as u32;
    c.k.intr_enabled = false;
    c.ret(was);
}

fn sceKernelCpuResumeIntr(c: &mut Ctx) {
    c.k.intr_enabled = c.arg(0) != 0;
    c.ret(0);
}

fn sceKernelCpuResumeIntrWithSync(c: &mut Ctx) {
    sceKernelCpuResumeIntr(c)
}

fn sceKernelIsCpuIntrEnable(c: &mut Ctx) {
    let v = c.k.intr_enabled as u32;
    c.ret(v);
}

fn sceKernelIsCpuIntrSuspended(c: &mut Ctx) {
    c.ret((c.arg(0) == 0) as u32);
}

/// sceSuspendForUser: power locks (nothing suspends) and the volatile memory, the 4 MB at
/// 0x08400000 that the system lends to the game.
pub static SUSPEND: Library = Library {
    name: "sceSuspendForUser",
    funcs: &[
        func!(sceKernelPowerLock, 1),
        func!(sceKernelPowerUnlock, 1),
        func!(sceKernelPowerTick, 1),
        func!(sceKernelVolatileMemLock, 3),
        func!(sceKernelVolatileMemTryLock, 3),
        func!(sceKernelVolatileMemUnlock, 1),
    ],
};

const VOLATILE_BASE: u32 = 0x0840_0000;
const VOLATILE_SIZE: u32 = 0x0040_0000;

fn sceKernelPowerLock(c: &mut Ctx) {
    c.ret(0);
}

fn sceKernelPowerUnlock(c: &mut Ctx) {
    c.ret(0);
}

fn sceKernelPowerTick(c: &mut Ctx) {
    c.ret(0);
}

fn sceKernelVolatileMemLock(c: &mut Ctx) {
    let (ptr, size) = (c.arg(1), c.arg(2));
    if ptr != 0 {
        c.mem.write32(ptr, VOLATILE_BASE);
    }
    if size != 0 {
        c.mem.write32(size, VOLATILE_SIZE);
    }
    c.ret(0);
}

fn sceKernelVolatileMemTryLock(c: &mut Ctx) {
    sceKernelVolatileMemLock(c)
}

fn sceKernelVolatileMemUnlock(c: &mut Ctx) {
    c.ret(0);
}
