//! sceRtc (psprtc.h): the real-time clock. A tick is a microsecond since 0001-01-01 00:00:00;
//! the clock starts at Kumquat's fixed epoch (misc::EPOCH, 2008-01-01 UTC) at boot and runs with
//! emulated time, so runs are deterministic. Local time is UTC (the system parameters say so).
#![allow(non_snake_case)]

use super::misc::EPOCH;
use super::{Ctx, Library, errors::*};
use crate::func;

/// Seconds from 0001-01-01 to 1970-01-01.
const UNIX_TO_TICK_SECS: u64 = 62_135_596_800;

pub static RTC: Library = Library {
    name: "sceRtc",
    funcs: &[
        func!(sceRtcGetTickResolution, 0),
        func!(sceRtcGetCurrentTick, 1),
        func!(sceRtcGetAccumulativeTime, 0),
        func!(sceRtcGetAccumlativeTime, 0),
        func!(sceRtcGetCurrentClock, 2),
        func!(sceRtcGetCurrentClockLocalTime, 1),
        func!(sceRtcGetTick, 2),
        func!(sceRtcSetTick, 2),
        func!(sceRtcConvertUtcToLocalTime, 2),
        func!(sceRtcConvertLocalTimeToUTC, 2),
        func!(sceRtcIsLeapYear, 1),
        func!(sceRtcGetDaysInMonth, 2),
        func!(sceRtcGetDayOfWeek, 3),
        func!(sceRtcCheckValid, 1),
        func!(sceRtcTickAddMicroseconds, 4),
        func!(sceRtcTickAddSeconds, 4),
        func!(sceRtcTickAddDays, 4),
        func!(sceRtcCompareTick, 2),
    ],
};

/// The current tick.
fn now_tick(c: &Ctx) -> u64 {
    (UNIX_TO_TICK_SECS + EPOCH) * 1_000_000 + c.k.now_us()
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian; the public-domain "days from
/// civil" method).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day count since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// pspTime: year, month, day, hour, minutes, seconds (u16 each), microseconds (u32).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
struct Time {
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    us: u32,
}

fn time_from_tick(tick: u64) -> Time {
    let secs = (tick / 1_000_000) as i64 - UNIX_TO_TICK_SECS as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    Time {
        year: y as u16,
        month: m as u16,
        day: d as u16,
        hour: (rem / 3600) as u16,
        minute: (rem / 60 % 60) as u16,
        second: (rem % 60) as u16,
        us: (tick % 1_000_000) as u32,
    }
}

fn tick_from_time(t: &Time) -> u64 {
    let days = days_from_civil(t.year as i64, t.month as u32, t.day as u32);
    let secs = days * 86_400 + t.hour as i64 * 3600 + t.minute as i64 * 60 + t.second as i64 + UNIX_TO_TICK_SECS as i64;
    secs as u64 * 1_000_000 + t.us as u64
}

fn read_time(c: &mut Ctx, p: u32) -> Time {
    Time {
        year: c.mem.read16(p),
        month: c.mem.read16(p + 2),
        day: c.mem.read16(p + 4),
        hour: c.mem.read16(p + 6),
        minute: c.mem.read16(p + 8),
        second: c.mem.read16(p + 10),
        us: c.mem.read32(p + 12),
    }
}

fn write_time(c: &mut Ctx, p: u32, t: &Time) {
    for (i, v) in [t.year, t.month, t.day, t.hour, t.minute, t.second].iter().enumerate() {
        c.mem.write16(p + 2 * i as u32, *v);
    }
    c.mem.write32(p + 12, t.us);
}

fn read64(c: &mut Ctx, p: u32) -> u64 {
    c.mem.read32(p) as u64 | ((c.mem.read32(p + 4) as u64) << 32)
}

fn write64(c: &mut Ctx, p: u32, v: u64) {
    c.mem.write32(p, v as u32);
    c.mem.write32(p + 4, (v >> 32) as u32);
}

fn is_leap(y: u32) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

fn days_in_month(y: u32, m: u32) -> u32 {
    match m {
        2 if is_leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn sceRtcGetTickResolution(c: &mut Ctx) {
    c.ret(1_000_000);
}

fn sceRtcGetCurrentTick(c: &mut Ctx) {
    let (p, t) = (c.arg(0), now_tick(c));
    write64(c, p, t);
    c.ret(0);
}

/// Microseconds since boot, as a 64-bit result.
fn sceRtcGetAccumulativeTime(c: &mut Ctx) {
    let v = c.k.now_us();
    c.ret64(v);
}

fn sceRtcGetAccumlativeTime(c: &mut Ctx) {
    sceRtcGetAccumulativeTime(c)
}

fn sceRtcGetCurrentClock(c: &mut Ctx) {
    let (p, tz_minutes) = (c.arg(0), c.arg(1) as i32);
    let tick = (now_tick(c) as i64 + tz_minutes as i64 * 60_000_000) as u64;
    write_time(c, p, &time_from_tick(tick));
    c.ret(0);
}

fn sceRtcGetCurrentClockLocalTime(c: &mut Ctx) {
    let (p, tick) = (c.arg(0), now_tick(c));
    write_time(c, p, &time_from_tick(tick));
    c.ret(0);
}

/// pspTime to tick.
fn sceRtcGetTick(c: &mut Ctx) {
    let (pt, ptick) = (c.arg(0), c.arg(1));
    let t = read_time(c, pt);
    if t.month == 0 || t.month > 12 || t.day == 0 {
        return c.ret(INVALID_VALUE);
    }
    write64(c, ptick, tick_from_time(&t));
    c.ret(0);
}

/// Tick to pspTime.
fn sceRtcSetTick(c: &mut Ctx) {
    let (pt, ptick) = (c.arg(0), c.arg(1));
    let tick = read64(c, ptick);
    write_time(c, pt, &time_from_tick(tick));
    c.ret(0);
}

/// Local time is UTC: both conversions copy.
fn sceRtcConvertUtcToLocalTime(c: &mut Ctx) {
    let (src, dst) = (c.arg(0), c.arg(1));
    let v = read64(c, src);
    write64(c, dst, v);
    c.ret(0);
}

fn sceRtcConvertLocalTimeToUTC(c: &mut Ctx) {
    sceRtcConvertUtcToLocalTime(c)
}

fn sceRtcIsLeapYear(c: &mut Ctx) {
    let y = c.arg(0);
    c.ret(is_leap(y) as u32);
}

fn sceRtcGetDaysInMonth(c: &mut Ctx) {
    let (y, m) = (c.arg(0), c.arg(1));
    if !(1..=12).contains(&m) {
        return c.ret(INVALID_VALUE);
    }
    c.ret(days_in_month(y, m));
}

/// 0 = Sunday.
fn sceRtcGetDayOfWeek(c: &mut Ctx) {
    let (y, m, d) = (c.arg(0) as i64, c.arg(1), c.arg(2));
    let days = days_from_civil(y, m, d);
    // 1970-01-01 was a Thursday.
    c.ret((days + 4).rem_euclid(7) as u32);
}

/// 0 when valid, else a negative number naming the first bad field (-1 year .. -7 microsecond).
fn sceRtcCheckValid(c: &mut Ctx) {
    let p = c.arg(0);
    let t = read_time(c, p);
    let v: i32 = if t.year == 0 || t.year > 9999 {
        -1
    } else if t.month == 0 || t.month > 12 {
        -2
    } else if t.day == 0 || t.day as u32 > days_in_month(t.year as u32, t.month as u32) {
        -3
    } else if t.hour > 23 {
        -4
    } else if t.minute > 59 {
        -5
    } else if t.second > 59 {
        -6
    } else if t.us > 999_999 {
        -7
    } else {
        0
    };
    c.ret(v as u32);
}

/// dst = src + n units (n is a 64-bit argument in a2:a3).
fn tick_add(c: &mut Ctx, unit: i64) {
    let (dst, src, n) = (c.arg(0), c.arg(1), c.arg64(2) as i64);
    let v = read64(c, src) as i64 + n * unit;
    write64(c, dst, v as u64);
    c.ret(0);
}

fn sceRtcTickAddMicroseconds(c: &mut Ctx) {
    tick_add(c, 1)
}

fn sceRtcTickAddSeconds(c: &mut Ctx) {
    tick_add(c, 1_000_000)
}

fn sceRtcTickAddDays(c: &mut Ctx) {
    tick_add(c, 86_400_000_000)
}

fn sceRtcCompareTick(c: &mut Ctx) {
    let (a, b) = (c.arg(0), c.arg(1));
    let (x, y) = (read64(c, a), read64(c, b));
    c.ret(match x.cmp(&y) {
        std::cmp::Ordering::Less => -1i32 as u32,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(days_from_civil(2008, 2, 29)), (2008, 2, 29));
        // 0001-01-01 is tick 0.
        let t = time_from_tick(0);
        assert_eq!((t.year, t.month, t.day, t.hour), (1, 1, 1, 0));
        let t = time_from_tick((UNIX_TO_TICK_SECS + EPOCH) * 1_000_000 + 1);
        assert_eq!((t.year, t.month, t.day, t.us), (2008, 1, 1, 1));
        assert_eq!(tick_from_time(&t), (UNIX_TO_TICK_SECS + EPOCH) * 1_000_000 + 1);
    }
}
