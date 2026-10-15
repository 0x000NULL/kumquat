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
        func!(sceKernelSetGPO, 1),
    ],
};

/// The debug LEDs (general-purpose outputs): nothing to light.
fn sceKernelSetGPO(c: &mut Ctx) {
    c.ret(0);
}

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
        func!(sceUtilityOskInitStart, 1),
        func!(sceUtilityOskGetStatus, 0),
        func!(sceUtilityOskUpdate, 1),
        func!(sceUtilityOskShutdownStart, 0),
        func!(sceUtilityMsgDialogInitStart, 1),
        func!(sceUtilityMsgDialogGetStatus, 0),
        func!(sceUtilityMsgDialogUpdate, 1),
        func!(sceUtilityMsgDialogShutdownStart, 0),
        func!(sceUtilityMsgDialogAbort, 0),
    ],
};

// The utility modules (network, AV codecs, fonts, ...) are firmware: their libraries are HLE'd,
// so loading one only succeeds.
// The savedata utility (psputility_savedata.h): requests run at once (kernel/savedata.rs), basic
// until M6 adds the dialog. Status (pspsdk): 1 starting, 2 running, 3 finished, 4 shutting down,
// 0 idle; each GetStatus moves it on one step.

fn sceUtilitySavedataInitStart(c: &mut Ctx) {
    let p = c.arg(0);
    if c.k.savedata_status != 0 {
        return c.ret(0x8011_0001); // SCE_UTILITY_ERROR_INVALID_STATUS (busy)
    }
    // pspUtilityDialogCommon is 48 bytes, its result at 28.
    let result = super::savedata::request(c, p);
    c.mem.write32(p + 28, result);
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

// The on-screen keyboard (psputility_osk.h), basic until M6 brings a keyboard: the player
// "enters" each field's initial text, or OSK_DEFAULT when it has none. Status (psputility.h
// PSP_UTILITY_DIALOG_*): 1 init, 2 visible, 3 quit (the game shuts it down), 4 finished, 0.
// The text and each field's result are written when the game shuts the keyboard down, not at
// init: Ridge Racer runs its OSK setup twice (the second InitStart is refused as busy) and the
// second setup clears the results, so results written at init were lost and its driver-profile
// name came back "unchanged".

const OSK_DEFAULT: &str = "KUMQUAT";

/// SceUtilityOskParams: the 48-byte dialog header, datacount, data; each SceUtilityOskData is
/// 52 bytes: ..., intext at 32, outtextlength 36 (the output buffer, in characters), outtext 40,
/// result 44, outtextlimit 48 (the most characters the player may enter).
fn sceUtilityOskInitStart(c: &mut Ctx) {
    let p = c.arg(0);
    if c.k.osk_status != 0 {
        return c.ret(0x8011_0001);
    }
    c.mem.write32(p + 28, 0);
    c.k.osk_params = p;
    c.k.osk_status = 1;
    c.k.osk_since = c.k.vblanks;
    c.ret(0);
}

/// Writes each field's entered text and its result (the player accepted it).
fn osk_finish(c: &mut Ctx) {
    let p = c.k.osk_params;
    let (count, data) = (c.mem.read32(p + 48), c.mem.read32(p + 52));
    for i in 0..count.min(16) {
        let d = data + 52 * i;
        let (intext, buf_len, out, limit) = (c.mem.read32(d + 32), c.mem.read32(d + 36), c.mem.read32(d + 40), c.mem.read32(d + 48));
        let mut text: Vec<u16> = Vec::new();
        if intext != 0 {
            while text.len() < 512 {
                let ch = c.mem.read16(intext + 2 * text.len() as u32);
                if ch == 0 {
                    break;
                }
                text.push(ch);
            }
        }
        if text.is_empty() {
            text = OSK_DEFAULT.encode_utf16().collect();
        }
        // At most `limit` characters, and the buffer (`buf_len` characters) keeps its NUL.
        text.truncate((limit as usize).min((buf_len as usize).saturating_sub(1)));
        if out != 0 {
            for (k, ch) in text.iter().chain([0u16].iter()).enumerate() {
                c.mem.write16(out + 2 * k as u32, *ch);
            }
        }
        if let Some(t) = c.k.trace.as_mut() {
            t.push(format!("  osk field {i}: {:?}", String::from_utf16_lossy(&text)));
        }
        // PSP_UTILITY_OSK_RESULT_CHANGED: the player accepted the text.
        c.mem.write32(d + 44, 2);
    }
}

/// Frames the keyboard spends opening, being typed in, and closing (as a player would, so a
/// game sees each state for a while).
const OSK_FRAMES: [u64; 3] = [10, 30, 10];

fn sceUtilityOskGetStatus(c: &mut Ctx) {
    let s = c.k.osk_status;
    let held = c.k.vblanks.saturating_sub(c.k.osk_since);
    let next = match s {
        1 if held >= OSK_FRAMES[0] => 2,
        2 if held >= OSK_FRAMES[1] => 3,
        4 if held >= OSK_FRAMES[2] => 0,
        s => s,
    };
    if next != s {
        c.k.osk_status = next;
        c.k.osk_since = c.k.vblanks;
    }
    c.ret(s);
}

fn sceUtilityOskUpdate(c: &mut Ctx) {
    c.ret(0);
}

fn sceUtilityOskShutdownStart(c: &mut Ctx) {
    if c.k.osk_status != 3 {
        return c.ret(0x8011_0001);
    }
    osk_finish(c);
    c.k.osk_status = 4;
    c.k.osk_since = c.k.vblanks;
    c.ret(0);
}

// The message dialog (psputility_msgdialog.h), basic until M6 draws it: the player takes the
// default button at once (Yes, or No with PSP_UTILITY_MSGDIALOG_OPTION_DEFAULT_NO). The
// message goes to --trace-hle. Status as the other dialogs: 1, 2, 3, then 4, 0.

/// pspUtilityMsgDialogParams: the dialog header (48 bytes), unknown, mode, errorValue,
/// message[512] at 60, options at 572, buttonPressed at 576.
fn sceUtilityMsgDialogInitStart(c: &mut Ctx) {
    let p = c.arg(0);
    if c.k.msg_status != 0 {
        return c.ret(0x8011_0001);
    }
    let (msg, err) = (c.mem.cstr(p + 60, 512), c.mem.read32(p + 56));
    if let Some(t) = c.k.trace.as_mut() {
        t.push(format!("  message dialog: {msg:?} (error value {err:#x})"));
    }
    let options = c.mem.read32(p + 572);
    // PSP_UTILITY_MSGDIALOG_RESULT_YES = 1, _NO = 2.
    c.mem.write32(p + 576, if options & 0x100 != 0 { 2 } else { 1 });
    c.mem.write32(p + 28, 0);
    c.k.msg_status = 1;
    c.ret(0);
}

fn sceUtilityMsgDialogGetStatus(c: &mut Ctx) {
    let s = c.k.msg_status;
    c.k.msg_status = match s {
        1 => 2,
        2 => 3,
        4 => 0,
        s => s,
    };
    c.ret(s);
}

fn sceUtilityMsgDialogUpdate(c: &mut Ctx) {
    c.ret(0);
}

fn sceUtilityMsgDialogShutdownStart(c: &mut Ctx) {
    if c.k.msg_status != 3 {
        return c.ret(0x8011_0001);
    }
    c.k.msg_status = 4;
    c.ret(0);
}

/// Closes the dialog as if dismissed.
fn sceUtilityMsgDialogAbort(c: &mut Ctx) {
    if c.k.msg_status == 0 {
        return c.ret(0x8011_0001);
    }
    c.k.msg_status = 3;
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

/// sceDmac: memory-to-memory DMA, done at once (no emulated time, like the IO).
pub static DMAC: Library = Library { name: "sceDmac", funcs: &[func!(sceDmacMemcpy, 3), func!(sceDmacTryMemcpy, 3)] };

/// sceDmacMemcpy(dst, src, size). A zero size or an address outside memory is an argument error.
fn sceDmacMemcpy(c: &mut Ctx) {
    let (dst, src, size) = (c.arg(0), c.arg(1), c.arg(2));
    if size == 0 || c.mem.slice(src).is_none_or(|s| s.len() < size as usize) || c.mem.slice(dst).is_none_or(|s| s.len() < size as usize) {
        return c.ret(super::errors::INVALID_POINTER);
    }
    let data = c.mem.read_bytes(src, size as usize);
    c.mem.write_bytes(dst, &data);
    c.ret(0);
}

fn sceDmacTryMemcpy(c: &mut Ctx) {
    sceDmacMemcpy(c);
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
        func!(scePowerGetPllClockFrequencyInt, 0),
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
/// The PLL feeds the CPU and (halved) the bus: the larger of the two.
fn scePowerGetPllClockFrequencyInt(c: &mut Ctx) {
    let v = c.k.cpu_mhz.max(c.k.bus_mhz * 2);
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
