//! sceSasCore: the PSP's software synthesizer. Up to 32 voices per core, each playing VAG ADPCM
//! (the PS1/PS2 SPU's 16-byte blocks, psx-spx "SPU ADPCM Samples", as Fig's SPU decodes them) or
//! 16-bit PCM from guest memory, at a pitch (0x1000 = 44.1 kHz) with linear interpolation,
//! through an ADSR envelope and a stereo volume. `__sceSasCore` mixes one grain into the
//! caller's buffer as stereo s16; `__sceSasCoreWithMix` adds it to what the buffer holds. The
//! game then plays the buffer through sceAudio (audio.rs), which does the timing.
//!
//! Sources (docs/CLEAN-ROOM.md): uofw's `include/sound/lib_sas.h` for the error numbers; the
//! argument roles as the titles' own calls show them (`--trace-hle`); psx-spx for the ADPCM
//! filters and for the ADSR1/ADSR2 register layout that `__sceSasSetSimpleADSR` takes. Where
//! that leaves choices (the curve modes' exact shapes, loop handling, no reverb yet), they are
//! Kumquat's and listed in COMPAT "Audio".
#![allow(non_snake_case)]

use super::{Ctx, Library};
use crate::func;
use std::collections::BTreeMap;

pub const VOICES: usize = 32;

// uofw include/sound/lib_sas.h.
pub const ERROR_VOICE_INDEX: u32 = 0x8042_0010;
pub const ERROR_PITCH_VAL: u32 = 0x8042_0012;
pub const ERROR_ADSR_MODE: u32 = 0x8042_0013;
pub const ERROR_ADPCM_SIZE: u32 = 0x8042_0014;
pub const ERROR_VOLUME_VAL: u32 = 0x8042_0018;
pub const ERROR_PCM_SIZE: u32 = 0x8042_001A;

/// The envelope's full height, in SAS units.
pub const ENV_MAX: i64 = 0x4000_0000;
/// Internal fraction bits below SAS units (slow SPU rates step by less than one unit).
const FRAC: u32 = 16;

/// psx-spx's ADPCM filter coefficients (/64).
const POS: [i32; 5] = [0, 60, 115, 98, 122];
const NEG: [i32; 5] = [0, 0, -52, -55, -60];

/// An envelope curve (the numbers `__sceSasSetADSRmode` takes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Curve {
    #[default]
    LinearIncrease,
    LinearDecrease,
    /// Linear, a quarter of the rate above three quarters of the height (the SPU's
    /// "exponential" attack).
    LinearBent,
    /// Down by `rate` times the height over the full height.
    ExponentialDecrease,
    /// As `LinearBent`.
    ExponentialIncrease,
    /// The height jumps to the rate.
    Direct,
}

impl Curve {
    fn from(v: u32) -> Option<Curve> {
        Some(match v {
            0 => Curve::LinearIncrease,
            1 => Curve::LinearDecrease,
            2 => Curve::LinearBent,
            3 => Curve::ExponentialDecrease,
            4 => Curve::ExponentialIncrease,
            5 => Curve::Direct,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Phase {
    Attack,
    Decay,
    Sustain,
    Release,
    /// Silent: never keyed on, or released to zero, or out of data.
    #[default]
    Off,
}

/// One phase's rate (SAS units per sample, scaled by 2^FRAC) and curve.
#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Rate {
    pub rate: i64,
    pub curve: Curve,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Envelope {
    /// Attack, decay, sustain, release.
    pub rates: [Rate; 4],
    /// The sustain level (SAS units).
    pub sl: i64,
    pub phase: Phase,
    /// The height, scaled by 2^FRAC.
    pub height: i64,
}

impl Default for Envelope {
    fn default() -> Envelope {
        let full = Rate { rate: ENV_MAX << FRAC, curve: Curve::LinearIncrease };
        Envelope {
            rates: [
                full,
                Rate { rate: 0, curve: Curve::ExponentialDecrease },
                Rate { rate: 0, curve: Curve::LinearIncrease },
                Rate { rate: ENV_MAX << FRAC, curve: Curve::LinearDecrease },
            ],
            sl: ENV_MAX,
            phase: Phase::Off,
            height: 0,
        }
    }
}

/// The SPU rate for `shift` and a step magnitude `step` (psx-spx "Envelope Operation"): `step`
/// on the 0x8000 scale every 2^(shift-11) samples, or step << (11-shift) every sample; in SAS
/// units (2^15 times the SPU's) and 2^FRAC.
fn spu_rate(shift: u32, step: i64) -> i64 {
    // step * 2^(11 - shift) * 2^15 * 2^FRAC = step << (26 + FRAC - shift)
    let s = 26 + FRAC as i64 - shift as i64;
    if s >= 0 { step << s } else { step >> -s }
}

impl Envelope {
    /// One sample. Returns false when the voice has gone silent for good.
    fn tick(&mut self) {
        let top = ENV_MAX << FRAC;
        let i = match self.phase {
            Phase::Attack => 0,
            Phase::Decay => 1,
            Phase::Sustain => 2,
            Phase::Release => 3,
            Phase::Off => return,
        };
        let Rate { rate, curve } = self.rates[i];
        let h = self.height;
        self.height = match curve {
            Curve::LinearIncrease => h + rate,
            Curve::LinearDecrease => h - rate,
            Curve::LinearBent | Curve::ExponentialIncrease => h + if h < top / 4 * 3 { rate } else { rate / 4 },
            Curve::ExponentialDecrease => h - ((rate as i128 * h as i128) >> (30 + FRAC)) as i64 - (rate > 0 && h > 0) as i64,
            Curve::Direct => rate,
        }
        .clamp(0, top);
        match self.phase {
            Phase::Attack if self.height >= top => self.phase = Phase::Decay,
            Phase::Decay if self.height <= self.sl << FRAC => {
                self.height = self.height.max(0);
                self.phase = Phase::Sustain;
            }
            Phase::Release if self.height == 0 => self.phase = Phase::Off,
            _ => {}
        }
    }

    /// `__sceSasSetSimpleADSR`: the SPU's ADSR1 and ADSR2 registers (psx-spx "Voice 0..23
    /// Attack/Decay/Sustain/Release (ADSR)").
    fn simple(&mut self, a1: u32, a2: u32) {
        let frozen = |shift: u32, step: u32| (shift << 2 | step) == 0x7F;
        let (shift, step) = (a1 >> 10 & 0x1F, a1 >> 8 & 3);
        self.rates[0] = Rate {
            rate: if frozen(shift, step) { 0 } else { spu_rate(shift, 7 - step as i64) },
            curve: if a1 & 0x8000 != 0 { Curve::LinearBent } else { Curve::LinearIncrease },
        };
        self.rates[1] = Rate { rate: spu_rate(a1 >> 4 & 0xF, 8), curve: Curve::ExponentialDecrease };
        self.sl = ((a1 as i64 & 0xF) + 1) << 26;
        let (shift, step) = (a2 >> 8 & 0x1F, a2 >> 6 & 3);
        let dec = a2 & 0x4000 != 0;
        self.rates[2] = Rate {
            rate: if frozen(shift, step) { 0 } else { spu_rate(shift, if dec { 8 - step as i64 } else { 7 - step as i64 }) },
            curve: match (a2 & 0x8000 != 0, dec) {
                (false, false) => Curve::LinearIncrease,
                (false, true) => Curve::LinearDecrease,
                (true, false) => Curve::LinearBent,
                (true, true) => Curve::ExponentialDecrease,
            },
        };
        let shift = a2 & 0x1F;
        self.rates[3] = Rate {
            rate: if shift == 0x1F { 0 } else { spu_rate(shift, 8) },
            curve: if a2 & 0x20 != 0 { Curve::ExponentialDecrease } else { Curve::LinearDecrease },
        };
    }
}

/// What a voice plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Source {
    #[default]
    None,
    /// VAG ADPCM: address, size in bytes, loop.
    Vag { addr: u32, size: u32, looping: bool },
    /// 16-bit mono PCM: address, size in samples, loop position (negative: none).
    Pcm { addr: u32, size: u32, loop_at: i32 },
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Voice {
    pub source: Source,
    pub pitch: u32,
    /// Left, right (0..0x1000), and the effect send's left and right.
    pub vol: [i32; 4],
    pub env: Envelope,
    pub paused: bool,
    /// The read position: a byte offset in the VAG data, or a sample index for PCM.
    pos: u32,
    /// The ADPCM block's samples and the next one to play from it.
    block: [i16; 28],
    index: usize,
    hist: [i32; 2],
    /// Where a VAG loop goes back to (a byte offset), set by a block's loop-start flag.
    loop_start: u32,
    /// The last two samples read, for interpolation, and the pitch fraction (12 bits).
    prev: i32,
    cur: i32,
    frac: u32,
    /// Out of data: no more samples (the envelope still decides when the voice is off).
    done: bool,
    /// The block with the end flag has been read (no repeat).
    last: bool,
}

impl Voice {
    fn playing(&self) -> bool {
        self.env.phase != Phase::Off
    }

    fn key_on(&mut self) {
        self.pos = 0;
        self.index = 28;
        self.hist = [0; 2];
        self.loop_start = 0;
        self.prev = 0;
        self.cur = 0;
        self.frac = 0;
        self.done = self.source == Source::None;
        self.last = false;
        self.env.phase = Phase::Attack;
        self.env.height = 0;
    }

    fn key_off(&mut self) {
        if self.env.phase != Phase::Off {
            self.env.phase = Phase::Release;
        }
    }

    /// Decodes the ADPCM block at `pos` (Fig's SPU decoder: five filters, shift clamped).
    /// Returns false when the data has ended.
    fn next_block(&mut self, c: &Ctx, addr: u32, size: u32, looping: bool) -> bool {
        if self.pos + 16 > size {
            // Past the data: a looping voice without an end flag goes round; an ended one stops.
            if !looping || self.last {
                return false;
            }
            self.pos = self.loop_start;
        }
        let a = addr.wrapping_add(self.pos);
        let mut b = [0u8; 16];
        for (i, v) in b.iter_mut().enumerate() {
            *v = c.mem.peek8(a.wrapping_add(i as u32));
        }
        let mut shift = (b[0] & 15) as u32;
        if shift > 12 {
            shift = 9;
        }
        let filter = ((b[0] >> 4) & 7).min(4) as usize;
        let flags = b[1];
        if flags & 4 != 0 {
            self.loop_start = self.pos;
        }
        let [mut old, mut older] = self.hist;
        for i in 0..28 {
            let nib = (b[2 + i / 2] >> ((i & 1) * 4)) & 15;
            let t = (((nib as i32) << 28) >> 16) >> shift;
            let s = (t + ((old * POS[filter] + older * NEG[filter] + 32) >> 6)).clamp(-0x8000, 0x7FFF);
            self.block[i] = s as i16;
            older = old;
            old = s;
        }
        self.hist = [old, older];
        self.index = 0;
        self.pos += 16;
        // The block's end flag (bit 0): with the repeat bit (bit 1) on a looping voice, back to
        // the loop start; else this block is the last (a one-shot sample, as on the SPU).
        if flags & 1 != 0 {
            self.pos = if flags & 2 != 0 && looping { self.loop_start } else { size };
            self.last = self.pos == size;
        }
        true
    }

    /// The next source sample, or None at the end of the data.
    fn read(&mut self, c: &Ctx) -> Option<i32> {
        match self.source {
            Source::None => None,
            Source::Vag { addr, size, looping } => {
                if self.index >= 28 && !self.next_block(c, addr, size, looping) {
                    return None;
                }
                let s = self.block[self.index];
                self.index += 1;
                Some(s as i32)
            }
            Source::Pcm { addr, size, loop_at } => {
                if self.pos >= size {
                    if loop_at < 0 || loop_at as u32 >= size {
                        return None;
                    }
                    self.pos = loop_at as u32;
                }
                let s = c.mem.peek16(addr.wrapping_add(2 * self.pos)) as i16 as i32;
                self.pos += 1;
                Some(s)
            }
        }
    }

    /// One output sample at the voice's pitch, after the envelope (before the volumes).
    fn sample(&mut self, c: &Ctx) -> i32 {
        self.frac += self.pitch;
        while self.frac >= 0x1000 {
            self.frac -= 0x1000;
            self.prev = self.cur;
            if !self.done {
                match self.read(c) {
                    Some(s) => self.cur = s,
                    None => {
                        self.done = true;
                        self.cur = 0;
                    }
                }
            }
        }
        let s = self.prev + (((self.cur - self.prev) * self.frac as i32) >> 12);
        self.env.tick();
        // Out of data and drained: the voice is over.
        if self.done && self.prev == 0 && self.cur == 0 {
            self.env.phase = Phase::Off;
            self.env.height = 0;
        }
        ((s as i64 * (self.env.height >> FRAC)) >> 30) as i32
    }
}

/// psx-spx "SPU Reverb Examples": each preset's buffer size (bytes) and its 32 registers, in
/// the SPU's order (dAPF1, dAPF2, vIIR, vCOMB1-4, vWALL, vAPF1-2, mLSAME, mRSAME, mLCOMB1,
/// mRCOMB1, mLCOMB2, mRCOMB2, dLSAME, dRSAME, mLDIFF, mRDIFF, mLCOMB3, mRCOMB3, mLCOMB4, mRCOMB4,
/// dLDIFF, dRDIFF, mLAPF1, mRAPF1, mLAPF2, mRAPF2, vLIN, vRIN).
#[rustfmt::skip]
const PRESETS: [(u32, [u16; 32]); 9] = [
    // Room (size=26C0h bytes)
    (0x26C0, [0x007D, 0x005B, 0x6D80, 0x54B8, 0xBED0, 0x0000, 0x0000, 0xBA80, 0x5800, 0x5300, 0x04D6, 0x0333, 0x03F0, 0x0227, 0x0374, 0x01EF, 0x0334, 0x01B5, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x01B4, 0x0136, 0x00B8, 0x005C, 0x8000, 0x8000]),
    // Studio Small (size=1F40h bytes)
    (0x1F40, [0x0033, 0x0025, 0x70F0, 0x4FA8, 0xBCE0, 0x4410, 0xC0F0, 0x9C00, 0x5280, 0x4EC0, 0x03E4, 0x031B, 0x03A4, 0x02AF, 0x0372, 0x0266, 0x031C, 0x025D, 0x025C, 0x018E, 0x022F, 0x0135, 0x01D2, 0x00B7, 0x018F, 0x00B5, 0x00B4, 0x0080, 0x004C, 0x0026, 0x8000, 0x8000]),
    // Studio Medium (size=4840h bytes)
    (0x4840, [0x00B1, 0x007F, 0x70F0, 0x4FA8, 0xBCE0, 0x4510, 0xBEF0, 0xB4C0, 0x5280, 0x4EC0, 0x0904, 0x076B, 0x0824, 0x065F, 0x07A2, 0x0616, 0x076C, 0x05ED, 0x05EC, 0x042E, 0x050F, 0x0305, 0x0462, 0x02B7, 0x042F, 0x0265, 0x0264, 0x01B2, 0x0100, 0x0080, 0x8000, 0x8000]),
    // Studio Large (size=6FE0h bytes)
    (0x6FE0, [0x00E3, 0x00A9, 0x6F60, 0x4FA8, 0xBCE0, 0x4510, 0xBEF0, 0xA680, 0x5680, 0x52C0, 0x0DFB, 0x0B58, 0x0D09, 0x0A3C, 0x0BD9, 0x0973, 0x0B59, 0x08DA, 0x08D9, 0x05E9, 0x07EC, 0x04B0, 0x06EF, 0x03D2, 0x05EA, 0x031D, 0x031C, 0x0238, 0x0154, 0x00AA, 0x8000, 0x8000]),
    // Hall (size=ADE0h bytes)
    (0xADE0, [0x01A5, 0x0139, 0x6000, 0x5000, 0x4C00, 0xB800, 0xBC00, 0xC000, 0x6000, 0x5C00, 0x15BA, 0x11BB, 0x14C2, 0x10BD, 0x11BC, 0x0DC1, 0x11C0, 0x0DC3, 0x0DC0, 0x09C1, 0x0BC4, 0x07C1, 0x0A00, 0x06CD, 0x09C2, 0x05C1, 0x05C0, 0x041A, 0x0274, 0x013A, 0x8000, 0x8000]),
    // Half Echo (size=3C00h bytes)
    (0x3C00, [0x0017, 0x0013, 0x70F0, 0x4FA8, 0xBCE0, 0x4510, 0xBEF0, 0x8500, 0x5F80, 0x54C0, 0x0371, 0x02AF, 0x02E5, 0x01DF, 0x02B0, 0x01D7, 0x0358, 0x026A, 0x01D6, 0x011E, 0x012D, 0x00B1, 0x011F, 0x0059, 0x01A0, 0x00E3, 0x0058, 0x0040, 0x0028, 0x0014, 0x8000, 0x8000]),
    // Space Echo (size=F6C0h bytes)
    (0xF6C0, [0x033D, 0x0231, 0x7E00, 0x5000, 0xB400, 0xB000, 0x4C00, 0xB000, 0x6000, 0x5400, 0x1ED6, 0x1A31, 0x1D14, 0x183B, 0x1BC2, 0x16B2, 0x1A32, 0x15EF, 0x15EE, 0x1055, 0x1334, 0x0F2D, 0x11F6, 0x0C5D, 0x1056, 0x0AE1, 0x0AE0, 0x07A2, 0x0464, 0x0232, 0x8000, 0x8000]),
    // Chaos Echo (almost infinite) (size=18040h bytes)
    (0x18040, [0x0001, 0x0001, 0x7FFF, 0x7FFF, 0x0000, 0x0000, 0x0000, 0x8100, 0x0000, 0x0000, 0x1FFF, 0x0FFF, 0x1005, 0x0005, 0x0000, 0x0000, 0x1005, 0x0005, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x1004, 0x1002, 0x0004, 0x0002, 0x8000, 0x8000]),
    // Delay (one-shot echo) (size=18040h bytes)
    (0x18040, [0x0001, 0x0001, 0x7FFF, 0x7FFF, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x1FFF, 0x0FFF, 0x1005, 0x0005, 0x0000, 0x0000, 0x1005, 0x0005, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x1004, 0x1002, 0x0004, 0x0002, 0x8000, 0x8000]),
];

/// psx-spx "Reverb Buffer Resampling": the 39-tap FIR (gain 8000h), as Fig's SPU uses it.
#[rustfmt::skip]
const FIR: [i32; 39] = [
    -0x0001, 0, 0x0002, 0, -0x000A, 0, 0x0023, 0, -0x0067, 0, 0x010A, 0, -0x0268, 0, 0x0534, 0,
    -0x0B90, 0, 0x2806, 0x4000, 0x2806, 0, -0x0B90, 0, 0x0534, 0, -0x0268, 0, 0x010A, 0, -0x0067, 0,
    0x0023, 0, -0x000A, 0, 0x0002, 0, -0x0001,
];

#[inline]
fn sat(v: i32) -> i32 {
    v.clamp(-0x8000, 0x7FFF)
}

#[inline]
fn mul(a: i32, b: i32) -> i32 {
    (a * b) >> 15
}

/// A resampler's history: the filter over the 39 newest inputs (Fig's `Fir`).
#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
struct Fir {
    #[cfg_attr(feature = "savestate", serde(with = "crate::state::big"))]
    ring: [i16; 64],
    pos: usize,
}

impl Default for Fir {
    fn default() -> Fir {
        Fir { ring: [0; 64], pos: 0 }
    }
}

impl Fir {
    fn push(&mut self, v: i32) {
        self.ring[self.pos & 63] = v as i16;
        self.pos = self.pos.wrapping_add(1);
    }

    fn out(&self) -> i32 {
        let mut sum = 0;
        for (k, &h) in FIR.iter().enumerate() {
            if h != 0 {
                sum += self.ring[self.pos.wrapping_sub(1 + k) & 63] as i32 * h;
            }
        }
        sum >> 15
    }
}

/// The effect: the SPU's reverberator (psx-spx "SPU Reverb Formula", from Fig's SPU) on a buffer
/// of its own, at 22.05 kHz between its resamplers, running one of [`PRESETS`].
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Reverb {
    regs: [u16; 32],
    buf: Vec<i16>,
    /// The current position in `buf` (bytes), and which side runs next.
    addr: u32,
    right: bool,
    inp: [Fir; 2],
    out: [Fir; 2],
    last: [i32; 2],
}

impl Reverb {
    /// `__sceSasRevType`'s numbers, in the order of the PS2 SPU2's effect modes (ps2sdk's open
    /// `libsd.h`: off, room, studio 1-3, hall, space, echo, delay, pipe); off for anything else.
    /// psx-spx has no "pipe" preset: it plays the room.
    pub fn new(ty: u32) -> Option<Reverb> {
        let preset = match ty {
            1 | 9 => 0,
            2 => 1,
            3 => 2,
            4 => 3,
            5 => 4,
            6 => 6,
            7 => 5,
            8 => 8,
            _ => return None,
        };
        let (size, regs) = PRESETS[preset];
        Some(Reverb { regs, buf: vec![0; size as usize / 2], ..Reverb::default() })
    }

    fn rv(&self, i: usize) -> i32 {
        self.regs[i] as i16 as i32
    }

    fn ro(&self, i: usize) -> i64 {
        self.regs[i] as i64 * 8
    }

    fn at(&self, off: i64) -> usize {
        let size = (self.buf.len() * 2) as i64;
        ((self.addr as i64 + off).rem_euclid(size) / 2) as usize
    }

    fn read(&self, off: i64) -> i32 {
        self.buf[self.at(off)] as i32
    }

    fn write(&mut self, off: i64, v: i32) {
        let a = self.at(off);
        self.buf[a] = sat(v) as i16;
    }

    /// One 44.1 kHz sample: the effect send in, the wet output (before EVOL) out.
    fn run(&mut self, input: [i32; 2]) -> [i32; 2] {
        self.inp[0].push(sat(input[0]));
        self.inp[1].push(sat(input[1]));
        let ch = self.right as usize;
        let x = sat(mul(sat(self.inp[ch].out()), self.rv(30 + ch)));
        let (viir, vwall) = (self.rv(2), self.rv(7));
        let (m_same, d_same) = (self.ro(10 + ch), self.ro(16 + ch));
        let (m_diff, d_diff) = (self.ro(18 + ch), self.ro(25 - ch));
        let prev = self.read(m_same - 2);
        let same = sat(mul(sat(x + mul(self.read(d_same), vwall) - prev), viir) + prev);
        self.write(m_same, same);
        let prev = self.read(m_diff - 2);
        let diff = sat(mul(sat(x + mul(self.read(d_diff), vwall) - prev), viir) + prev);
        self.write(m_diff, diff);
        let mut out = sat(mul(self.rv(3), self.read(self.ro(12 + ch)))
            + mul(self.rv(4), self.read(self.ro(14 + ch)))
            + mul(self.rv(5), self.read(self.ro(20 + ch)))
            + mul(self.rv(6), self.read(self.ro(22 + ch))));
        for (m, d, vol) in [(26 + ch, 0, 8), (28 + ch, 1, 9)] {
            let at = self.ro(m);
            let t = self.read(at - self.ro(d));
            let vapf = self.rv(vol);
            out = sat(out - mul(vapf, t));
            self.write(at, out);
            out = sat(mul(out, vapf) + t);
        }
        self.last[ch] = out;
        if self.right {
            self.addr = (self.addr + 2) % (self.buf.len() as u32 * 2);
        }
        self.right = !self.right;
        for side in 0..2 {
            self.out[side].push(if side == ch { self.last[side] } else { 0 });
        }
        [sat(self.out[0].out() * 2), sat(self.out[1].out() * 2)]
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Core {
    pub grain: u32,
    pub mode: u32,
    pub voices: Vec<Voice>,
    /// sceSasRevVON's switches: the dry mix, and the effect's output.
    pub dry: bool,
    pub wet: bool,
    /// The effect (`__sceSasRevType`), and its output volumes (EVOL, 0x1000 = 1).
    pub reverb: Option<Reverb>,
    pub evol: [i32; 2],
}

impl Default for Core {
    fn default() -> Core {
        Core { grain: 256, mode: 0, voices: vec![Voice::default(); VOICES], dry: true, wet: false, reverb: None, evol: [0; 2] }
    }
}

/// Every core the game has, by its address.
pub type Cores = BTreeMap<u32, Core>;

pub static SAS: Library = Library {
    name: "sceSasCore",
    funcs: &[
        func!(__sceSasInit, 5),
        func!(__sceSasCore, 2),
        func!(__sceSasCoreWithMix, 4),
        func!(__sceSasGetEndFlag, 1),
        func!(__sceSasGetPauseFlag, 1),
        func!(__sceSasGetEnvelopeHeight, 2),
        func!(__sceSasGetGrain, 1),
        func!(__sceSasGetOutputmode, 1),
        func!(__sceSasSetVoice, 5),
        func!(__sceSasSetVoicePCM, 5),
        func!(__sceSasSetPitch, 3),
        func!(__sceSasSetVolume, 6),
        func!(__sceSasSetADSR, 7),
        func!(__sceSasSetADSRmode, 7),
        func!(__sceSasSetSL, 3),
        func!(__sceSasSetSimpleADSR, 4),
        func!(__sceSasSetNoise, 3),
        func!(__sceSasSetKeyOn, 2),
        func!(__sceSasSetKeyOff, 2),
        func!(__sceSasSetPause, 3),
        func!(__sceSasSetGrain, 2),
        func!(__sceSasSetOutputmode, 2),
        func!(__sceSasSetTrianglarWave, 3),
        func!(__sceSasSetSteepWave, 3),
        func!(__sceSasRevType, 2),
        func!(__sceSasRevParam, 3),
        func!(__sceSasRevEVOL, 3),
        func!(__sceSasRevVON, 3),
    ],
};

fn core<'a>(c: &'a mut Ctx) -> &'a mut Core {
    let a = c.arg(0);
    c.k.audio.sas.entry(a).or_default()
}

/// The voice in argument 1, or the voice-index error.
fn voice<'a>(c: &'a mut Ctx) -> Result<&'a mut Voice, u32> {
    let v = c.arg(1) as usize;
    if v >= VOICES {
        return Err(ERROR_VOICE_INDEX);
    }
    Ok(&mut core(c).voices[v])
}

fn __sceSasInit(c: &mut Ctx) {
    let (grain, mode) = (c.arg(1), c.arg(3));
    *core(c) = Core { grain, mode, ..Core::default() };
    c.ret(0);
}

/// Mixes one grain of every playing voice: the dry mix (voice volumes), and the effect send
/// (the voices' effect volumes) through the reverb, at EVOL: stereo pairs, not yet clamped.
fn mix(c: &mut Ctx) -> Vec<[i32; 2]> {
    let a = c.arg(0);
    // Taken out of the kernel while the voices read guest memory through `c`.
    let mut core = c.k.audio.sas.remove(&a).unwrap_or_default();
    let n = core.grain as usize;
    let mut dry = vec![[0i32; 2]; n];
    let mut send = vec![[0i32; 2]; n];
    for v in core.voices.iter_mut().filter(|v| v.playing() && !v.paused) {
        for (d, e) in dry.iter_mut().zip(send.iter_mut()) {
            let s = v.sample(c);
            d[0] += (s * v.vol[0]) >> 12;
            d[1] += (s * v.vol[1]) >> 12;
            e[0] += (s * v.vol[2]) >> 12;
            e[1] += (s * v.vol[3]) >> 12;
        }
    }
    let mut out = if core.dry { dry } else { vec![[0; 2]; n] };
    let (wet, evol) = (core.wet, core.evol);
    if let Some(r) = core.reverb.as_mut() {
        // The effect runs whether or not its output is heard (its tail carries on).
        for (o, e) in out.iter_mut().zip(&send) {
            let w = r.run(*e);
            if wet {
                o[0] += (w[0] * evol[0]) >> 12;
                o[1] += (w[1] * evol[1]) >> 12;
            }
        }
    }
    c.k.audio.sas.insert(a, core);
    out
}

fn __sceSasCore(c: &mut Ctx) {
    let out = c.arg(1);
    let pcm = mix(c);
    let bytes: Vec<u8> = pcm.iter().flat_map(|p| p.map(|v| v.clamp(-0x8000, 0x7FFF) as i16)).flat_map(i16::to_le_bytes).collect();
    c.mem.write_bytes(out, &bytes);
    c.ret(0);
}

/// Adds the grain, scaled by the left and right volumes (0x1000 = 1), to the buffer's samples.
fn __sceSasCoreWithMix(c: &mut Ctx) {
    let (buf, lvol, rvol) = (c.arg(1), c.arg(2) as i32, c.arg(3) as i32);
    let pcm = mix(c);
    let mut bytes = c.mem.read_bytes(buf, pcm.len() * 4);
    for (i, p) in pcm.iter().enumerate() {
        for (ch, vol) in [(0, lvol), (1, rvol)] {
            let o = i * 4 + ch * 2;
            if o + 2 > bytes.len() {
                break;
            }
            let old = i16::from_le_bytes([bytes[o], bytes[o + 1]]) as i32;
            let v = (old + ((p[ch] * vol) >> 12)).clamp(-0x8000, 0x7FFF) as i16;
            bytes[o..o + 2].copy_from_slice(&v.to_le_bytes());
        }
    }
    c.mem.write_bytes(buf, &bytes);
    c.ret(0);
}

fn __sceSasGetEndFlag(c: &mut Ctx) {
    let v = core(c).voices.iter().enumerate().fold(0u32, |m, (i, v)| m | ((!v.playing() as u32) << i));
    c.ret(v);
}

fn __sceSasGetPauseFlag(c: &mut Ctx) {
    let v = core(c).voices.iter().enumerate().fold(0u32, |m, (i, v)| m | ((v.paused as u32) << i));
    c.ret(v);
}

fn __sceSasGetEnvelopeHeight(c: &mut Ctx) {
    let r = voice(c).map(|v| (v.env.height >> FRAC) as u32);
    c.ret(r.unwrap_or_else(|e| e));
}

fn __sceSasGetGrain(c: &mut Ctx) {
    let v = core(c).grain;
    c.ret(v);
}

fn __sceSasGetOutputmode(c: &mut Ctx) {
    let v = core(c).mode;
    c.ret(v);
}

/// Runs `f` on the voice in argument 1 and returns 0, or the error.
fn set(c: &mut Ctx, f: impl FnOnce(&mut Voice, [u32; 6]) -> Result<(), u32>) {
    let a = [c.arg(2), c.arg(3), c.arg(4), c.arg(5), c.arg(6), c.arg(7)];
    let r = voice(c).and_then(|v| f(v, a));
    c.ret(r.err().unwrap_or(0));
}

fn __sceSasSetVoice(c: &mut Ctx) {
    set(c, |v, [addr, size, looping, ..]| {
        if size == 0 || size & 15 != 0 || size as i32 <= 0 {
            return Err(ERROR_ADPCM_SIZE);
        }
        v.source = Source::Vag { addr, size, looping: looping != 0 };
        Ok(())
    });
}

fn __sceSasSetVoicePCM(c: &mut Ctx) {
    set(c, |v, [addr, size, loop_at, ..]| {
        if size == 0 || size > 0x10000 {
            return Err(ERROR_PCM_SIZE);
        }
        v.source = Source::Pcm { addr, size, loop_at: loop_at as i32 };
        Ok(())
    });
}

fn __sceSasSetPitch(c: &mut Ctx) {
    set(c, |v, [pitch, ..]| {
        if pitch > 0x4000 {
            return Err(ERROR_PITCH_VAL);
        }
        v.pitch = pitch;
        Ok(())
    });
}

fn __sceSasSetVolume(c: &mut Ctx) {
    set(c, |v, [l, r, el, er, ..]| {
        let vols = [l, r, el, er].map(|x| x as i32);
        if vols.iter().any(|x| x.abs() > 0x1000) {
            return Err(ERROR_VOLUME_VAL);
        }
        v.vol = vols;
        Ok(())
    });
}

/// The phases a flags argument selects (bit 0 attack .. bit 3 release).
fn phases(flags: u32) -> impl Iterator<Item = usize> {
    (0..4).filter(move |i| flags & (1 << i) != 0)
}

fn __sceSasSetADSR(c: &mut Ctx) {
    set(c, |v, [flags, a, d, s, r, ..]| {
        let rates = [a, d, s, r];
        for i in phases(flags) {
            v.env.rates[i].rate = ((rates[i] as i32).max(0) as i64) << FRAC;
        }
        Ok(())
    });
}

fn __sceSasSetADSRmode(c: &mut Ctx) {
    set(c, |v, [flags, a, d, s, r, ..]| {
        let modes = [a, d, s, r];
        for i in phases(flags) {
            v.env.rates[i].curve = Curve::from(modes[i]).ok_or(ERROR_ADSR_MODE)?;
        }
        Ok(())
    });
}

fn __sceSasSetSL(c: &mut Ctx) {
    set(c, |v, [sl, ..]| {
        v.env.sl = (sl as i32).clamp(0, ENV_MAX as i32) as i64;
        Ok(())
    });
}

fn __sceSasSetSimpleADSR(c: &mut Ctx) {
    set(c, |v, [a1, a2, ..]| {
        v.env.simple(a1 & 0xFFFF, a2 & 0xFFFF);
        Ok(())
    });
}

/// Noise voices: not synthesized yet (COMPAT "Audio"); the voice plays nothing.
fn __sceSasSetNoise(c: &mut Ctx) {
    set(c, |v, _| {
        v.source = Source::None;
        Ok(())
    });
}

fn __sceSasSetKeyOn(c: &mut Ctx) {
    set(c, |v, _| {
        v.key_on();
        Ok(())
    });
}

fn __sceSasSetKeyOff(c: &mut Ctx) {
    set(c, |v, _| {
        v.key_off();
        Ok(())
    });
}

/// Pauses (or resumes) every voice in the mask.
fn __sceSasSetPause(c: &mut Ctx) {
    let (mask, on) = (c.arg(1), c.arg(2) != 0);
    for (i, v) in core(c).voices.iter_mut().enumerate() {
        if mask & (1 << i) != 0 {
            v.paused = on;
        }
    }
    c.ret(0);
}

fn __sceSasSetGrain(c: &mut Ctx) {
    let g = c.arg(1);
    core(c).grain = g;
    c.ret(0);
}

fn __sceSasSetOutputmode(c: &mut Ctx) {
    let m = c.arg(1);
    core(c).mode = m;
    c.ret(0);
}

// The waveform voices: accepted, not synthesized yet (COMPAT "Audio").
fn __sceSasSetTrianglarWave(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetSteepWave(c: &mut Ctx) {
    c.ret(0);
}

/// The effect's type: a new reverb (its buffer cleared), or none.
fn __sceSasRevType(c: &mut Ctx) {
    let ty = c.arg(1);
    core(c).reverb = Reverb::new(ty);
    c.ret(0);
}

/// The echo and delay types' delay and feedback: accepted; the presets keep their own.
fn __sceSasRevParam(c: &mut Ctx) {
    c.ret(0);
}

fn __sceSasRevEVOL(c: &mut Ctx) {
    let (l, r) = (c.arg(1) as i32, c.arg(2) as i32);
    if l.abs() > 0x1000 || r.abs() > 0x1000 {
        return c.ret(ERROR_VOLUME_VAL);
    }
    core(c).evol = [l, r];
    c.ret(0);
}

/// The dry and wet switches.
fn __sceSasRevVON(c: &mut Ctx) {
    let (dry, wet) = (c.arg(1) != 0, c.arg(2) != 0);
    let k = core(c);
    (k.dry, k.wet) = (dry, wet);
    c.ret(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two ADPCM blocks (filter 0, shift 0, every nibble 1: samples of 1 << 12) at 0x08800000,
    /// the second flagged `flags`; a voice at pitch 0x1000 with a full envelope, keyed on.
    fn vag_voice(flags: u8, looping: bool) -> (crate::cpu::Cpu, crate::mem::Memory, super::super::Kernel, Voice) {
        let mut mem = crate::mem::Memory::new();
        let mut block = [0x11u8; 16];
        block[0] = 0;
        block[1] = 0;
        mem.write_bytes(0x0880_0000, &block);
        block[1] = flags;
        mem.write_bytes(0x0880_0010, &block);
        let mut v = Voice { source: Source::Vag { addr: 0x0880_0000, size: 32, looping }, pitch: 0x1000, ..Voice::default() };
        v.env.rates[1].rate = 0;
        v.key_on();
        (crate::cpu::Cpu::default(), mem, super::super::Kernel::new(), v)
    }

    /// Samples a voice plays before it goes off (up to `max`).
    fn play(flags: u8, looping: bool, max: usize) -> usize {
        let (mut cpu, mut mem, mut k, mut v) = vag_voice(flags, looping);
        let c = Ctx { cpu: &mut cpu, mem: &mut mem, k: &mut k };
        let mut n = 0;
        while v.playing() && n < max {
            let s = v.sample(&c);
            assert!(s >= 0, "{s}");
            n += 1;
        }
        n
    }

    #[test]
    fn a_vag_end_flag_ends_the_voice_unless_it_repeats() {
        // One-shot: 56 samples (and the interpolation's one behind), then off.
        let n = play(1, true, 1000);
        assert!((56..60).contains(&n), "{n}");
        // End + repeat on a looping voice: plays on.
        assert_eq!(play(3, true, 1000), 1000);
        // End + repeat on a voice set not to loop: ends.
        assert!(play(3, false, 1000) < 60);
        // No end flag: a looping voice goes round at the end of the data; a one-shot stops.
        assert_eq!(play(0, true, 1000), 1000);
        assert!(play(0, false, 1000) < 60);
    }

    #[test]
    fn reverb_rings_and_decays() {
        assert!(Reverb::new(0).is_none() && Reverb::new(u32::MAX).is_none());
        let mut r = Reverb::new(1).unwrap();
        // An impulse on both sides, then silence: a tail that starts later and dies away.
        let mut energy = [0i64; 8];
        for t in 0..44_100 * 2 {
            let x = if t < 2 { 0x4000 } else { 0 };
            let w = r.run([x, x]);
            energy[t / (44_100 / 4)] += (w[0] as i64).pow(2) + (w[1] as i64).pow(2);
        }
        assert!(energy[0] > 0, "no tail: {energy:?}");
        assert!(energy[7] * 100 < energy[0], "the tail does not decay: {energy:?}");
    }

    #[test]
    fn spu_rates_scale_to_sas_units() {
        // Shift 11, step 7: one SPU unit a sample = 2^15 SAS units.
        assert_eq!(spu_rate(11, 1), 1 << (15 + FRAC));
        // Shift 12: every other sample.
        assert_eq!(spu_rate(12, 2), 1 << (15 + FRAC));
    }

    #[test]
    fn simple_adsr_runs_its_phases() {
        let mut e = Envelope::default();
        // Attack linear, shift 0 step 0 (7 << 11 an SPU sample: under 3 samples to the top);
        // decay shift 0; sustain level 0x8 -> 9 * 0x800; sustain held; release linear shift 0.
        e.simple(0x0008, 0x1FC0);
        e.phase = Phase::Attack;
        let mut n = 0;
        while e.phase == Phase::Attack {
            e.tick();
            n += 1;
        }
        assert!(n <= 3, "{n}");
        while e.phase == Phase::Decay {
            e.tick();
        }
        assert_eq!(e.phase, Phase::Sustain);
        // Decay shift 0 halves the height each sample, so it lands at or below the level.
        assert!(e.height <= 9 << (26 + FRAC) && e.height > 4 << (26 + FRAC), "{:x}", e.height >> FRAC);
        let held = e.height;
        e.tick();
        assert_eq!(e.height, held, "a frozen sustain holds");
        e.phase = Phase::Release;
        for _ in 0..100 {
            e.tick();
        }
        assert_eq!(e.phase, Phase::Off);
    }

    #[test]
    fn exponential_decrease_slows_as_it_falls() {
        let mut e = Envelope { phase: Phase::Release, height: ENV_MAX << FRAC, ..Envelope::default() };
        e.rates[3] = Rate { rate: spu_rate(8, 8), curve: Curve::ExponentialDecrease };
        e.tick();
        let first = (ENV_MAX << FRAC) - e.height;
        e.height = (ENV_MAX << FRAC) / 4;
        let before = e.height;
        e.tick();
        let later = before - e.height;
        assert!(later * 3 < first && later * 5 > first, "{first} {later}");
    }
}
