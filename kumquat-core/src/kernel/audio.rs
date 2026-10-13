//! sceAudio (pspaudio.h): eight PCM channels and the SRC channel, mixed onto one 44.1 kHz stereo
//! timeline; and a silent sceSasCore until M5.
//!
//! Timing is what matters before M5: a channel's buffer starts when its previous one ends, and
//! a blocking output returns when the previous buffer has finished playing (so a game's audio
//! thread runs at real time). Each buffer is mixed into the timeline at its start sample; the
//! frontend drains the timeline up to "now" ([`Audio::drain`]).
#![allow(non_snake_case)]

use super::thread::{Wait, wait_until};
use super::{Ctx, Library};
use crate::func;
use std::collections::VecDeque;

pub const RATE: u64 = 44_100;

// Error numbers from uofw's include/audio.h (documentation, CLEAN-ROOM).
pub const ERROR_OUTPUT_BUSY: u32 = 0x8026_0002;
pub const ERROR_INVALID_CH: u32 = 0x8026_0003;
pub const ERROR_NOT_FOUND: u32 = 0x8026_0005;
pub const ERROR_INVALID_SIZE: u32 = 0x8026_0006;
pub const ERROR_INVALID_FORMAT: u32 = 0x8026_0007;
pub const ERROR_NOT_RESERVED: u32 = 0x8026_0008;
pub const ERROR_INVALID_FREQUENCY: u32 = 0x8026_000A;
pub const ERROR_INVALID_VOLUME: u32 = 0x8026_000B;

/// PSP_AUDIO_FORMAT_MONO.
const MONO: u32 = 0x10;

#[derive(Clone, Debug, Default)]
pub struct Channel {
    pub reserved: bool,
    pub samples: u32,
    pub mono: bool,
    pub lvol: u32,
    pub rvol: u32,
    /// The sample (on the timeline) where this channel's queued audio ends.
    pub end: u64,
    /// The SRC channel's input rate (0 for the PCM channels: 44.1 kHz).
    pub freq: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Audio {
    pub channels: [Channel; 8],
    pub src: Channel,
    /// The mix: stereo pairs from sample `base` on.
    mix: VecDeque<[i32; 2]>,
    base: u64,
    /// sceSasCore's grain (samples per __sceSasCore call) and output mode.
    pub sas_grain: u32,
    pub sas_mode: u32,
}

/// The timeline sample at `now_ps`.
pub fn sample_at(now_ps: u64) -> u64 {
    (now_ps as u128 * RATE as u128 / 1_000_000_000_000) as u64
}

/// The time (ps) of timeline sample `s`.
pub fn time_of(s: u64) -> u64 {
    (s as u128 * 1_000_000_000_000 / RATE as u128) as u64 + 1
}

impl Audio {
    /// Mixes `pcm` (stereo pairs, already scaled) into the timeline from sample `at`.
    fn mix_in(&mut self, at: u64, pcm: &[[i32; 2]], now: u64) {
        // Nobody drained for more than two seconds (headless): forget the oldest audio.
        let floor = now.saturating_sub(2 * RATE);
        if self.base < floor {
            let drop = ((floor - self.base) as usize).min(self.mix.len());
            self.mix.drain(..drop);
            self.base = floor;
        }
        if at < self.base {
            return;
        }
        let off = (at - self.base) as usize;
        if self.mix.len() < off + pcm.len() {
            self.mix.resize(off + pcm.len(), [0, 0]);
        }
        for (i, p) in pcm.iter().enumerate() {
            self.mix[off + i][0] += p[0];
            self.mix[off + i][1] += p[1];
        }
    }

    /// Takes the mixed audio up to `now_ps`, as interleaved stereo i16 at 44.1 kHz.
    pub fn drain(&mut self, now_ps: u64) -> Vec<i16> {
        let now = sample_at(now_ps);
        if now <= self.base {
            return Vec::new();
        }
        let n = (now - self.base) as usize;
        let mut out = Vec::with_capacity(n * 2);
        for _ in 0..n {
            let p = self.mix.pop_front().unwrap_or([0, 0]);
            out.push(p[0].clamp(-32768, 32767) as i16);
            out.push(p[1].clamp(-32768, 32767) as i16);
        }
        self.base = now;
        out
    }
}

pub static AUDIO: Library = Library {
    name: "sceAudio",
    funcs: &[
        func!(sceAudioChReserve, 3),
        func!(sceAudioChRelease, 1),
        func!(sceAudioOutput, 3),
        func!(sceAudioOutputBlocking, 3),
        func!(sceAudioOutputPanned, 4),
        func!(sceAudioOutputPannedBlocking, 4),
        func!(sceAudioGetChannelRestLen, 1),
        func!(sceAudioGetChannelRestLength, 1),
        func!(sceAudioSetChannelDataLen, 2),
        func!(sceAudioChangeChannelConfig, 2),
        func!(sceAudioChangeChannelVolume, 3),
        func!(sceAudioSRCChReserve, 3),
        func!(sceAudioSRCChRelease, 0),
        func!(sceAudioSRCOutputBlocking, 2),
        func!(sceAudioOutput2Reserve, 1),
        func!(sceAudioOutput2Release, 0),
        func!(sceAudioOutput2ChangeLength, 1),
        func!(sceAudioOutput2OutputBlocking, 2),
        func!(sceAudioOutput2GetRestSample, 0),
    ],
};

fn valid_samples(n: u32) -> bool {
    (64..=65472).contains(&n) && n.is_multiple_of(64)
}

fn sceAudioChReserve(c: &mut Ctx) {
    let (ch, n, fmt) = (c.arg(0) as i32, c.arg(1), c.arg(2));
    if !valid_samples(n) {
        return c.ret(ERROR_INVALID_SIZE);
    }
    if fmt != 0 && fmt != MONO {
        return c.ret(ERROR_INVALID_FORMAT);
    }
    let a = &mut c.k.audio;
    let idx = if ch < 0 {
        match a.channels.iter().position(|x| !x.reserved) {
            Some(i) => i,
            None => return c.ret(ERROR_NOT_FOUND),
        }
    } else if (ch as usize) < 8 {
        if a.channels[ch as usize].reserved {
            return c.ret(ERROR_INVALID_CH);
        }
        ch as usize
    } else {
        return c.ret(ERROR_INVALID_CH);
    };
    a.channels[idx] = Channel { reserved: true, samples: n, mono: fmt == MONO, lvol: 0x8000, rvol: 0x8000, end: 0, freq: 0 };
    c.ret(idx as u32);
}

fn sceAudioChRelease(c: &mut Ctx) {
    let ch = c.arg(0) as usize;
    match c.k.audio.channels.get_mut(ch) {
        Some(x) if x.reserved => {
            x.reserved = false;
            c.ret(0)
        }
        Some(_) => c.ret(ERROR_NOT_RESERVED),
        None => c.ret(ERROR_INVALID_CH),
    }
}

/// Reads `n` frames of 16-bit PCM at `buf` (mono or stereo) as stereo pairs scaled by the
/// volumes (0x8000 = unity).
fn read_pcm(c: &mut Ctx, buf: u32, n: u32, mono: bool, lvol: u32, rvol: u32) -> Vec<[i32; 2]> {
    let bytes = c.mem.read_bytes(buf, (n * if mono { 2 } else { 4 }) as usize);
    let s = |i: usize| bytes.get(2 * i..2 * i + 2).map_or(0, |b| i16::from_le_bytes([b[0], b[1]]) as i32);
    (0..n as usize)
        .map(|i| {
            let (l, r) = if mono { (s(i), s(i)) } else { (s(2 * i), s(2 * i + 1)) };
            [(l * lvol as i32) >> 15, (r * rvol as i32) >> 15]
        })
        .collect()
}

/// Queues a buffer on channel `ch` (8 = SRC). Blocking: waits until the previous buffer ends.
fn output(c: &mut Ctx, ch: usize, lvol: u32, rvol: u32, buf: u32, blocking: bool) {
    if lvol > 0xFFFF || rvol > 0xFFFF {
        return c.ret(ERROR_INVALID_VOLUME);
    }
    let now = sample_at(c.k.now);
    let chan = if ch == 8 { c.k.audio.src.clone() } else { c.k.audio.channels[ch].clone() };
    if !chan.reserved {
        return c.ret(ERROR_NOT_RESERVED);
    }
    if !blocking && chan.end > now {
        return c.ret(ERROR_OUTPUT_BUSY);
    }
    let start = chan.end.max(now);
    // SRC input at another rate becomes this many 44.1 kHz samples (resampled at M5).
    let out_len =
        if chan.freq != 0 && chan.freq as u64 != RATE { chan.samples as u64 * RATE / chan.freq as u64 } else { chan.samples as u64 };
    if buf != 0 {
        let mut pcm = read_pcm(c, buf, chan.samples, chan.mono, lvol, rvol);
        if out_len != chan.samples as u64 {
            let n = chan.samples as u64;
            pcm = (0..out_len).map(|i| pcm[(i * n / out_len) as usize]).collect();
        }
        c.k.audio.mix_in(start, &pcm, now);
    }
    let end = start + out_len;
    if ch == 8 {
        c.k.audio.src.end = end;
    } else {
        c.k.audio.channels[ch].end = end;
    }
    c.ret(chan.samples);
    if blocking && start > now {
        wait_until(c, Wait::Audio, Some(time_of(start)), 0);
    }
}

fn channel_arg(c: &mut Ctx) -> Option<usize> {
    let ch = c.arg(0) as usize;
    if ch < 8 {
        Some(ch)
    } else {
        c.ret(ERROR_INVALID_CH);
        None
    }
}

fn sceAudioOutput(c: &mut Ctx) {
    if let Some(ch) = channel_arg(c) {
        output(c, ch, c.arg(1), c.arg(1), c.arg(2), false)
    }
}

fn sceAudioOutputBlocking(c: &mut Ctx) {
    if let Some(ch) = channel_arg(c) {
        output(c, ch, c.arg(1), c.arg(1), c.arg(2), true)
    }
}

fn sceAudioOutputPanned(c: &mut Ctx) {
    if let Some(ch) = channel_arg(c) {
        output(c, ch, c.arg(1), c.arg(2), c.arg(3), false)
    }
}

fn sceAudioOutputPannedBlocking(c: &mut Ctx) {
    if let Some(ch) = channel_arg(c) {
        output(c, ch, c.arg(1), c.arg(2), c.arg(3), true)
    }
}

fn rest(c: &mut Ctx) {
    let Some(ch) = channel_arg(c) else { return };
    let now = sample_at(c.k.now);
    let x = &c.k.audio.channels[ch];
    if !x.reserved {
        return c.ret(ERROR_NOT_RESERVED);
    }
    let v = x.end.saturating_sub(now).min(x.samples as u64) as u32;
    c.ret(v);
}

fn sceAudioGetChannelRestLen(c: &mut Ctx) {
    rest(c)
}

fn sceAudioGetChannelRestLength(c: &mut Ctx) {
    rest(c)
}

fn sceAudioSetChannelDataLen(c: &mut Ctx) {
    let Some(ch) = channel_arg(c) else { return };
    let n = c.arg(1);
    if !valid_samples(n) {
        return c.ret(ERROR_INVALID_SIZE);
    }
    c.k.audio.channels[ch].samples = n;
    c.ret(0);
}

fn sceAudioChangeChannelConfig(c: &mut Ctx) {
    let Some(ch) = channel_arg(c) else { return };
    let fmt = c.arg(1);
    if fmt != 0 && fmt != MONO {
        return c.ret(ERROR_INVALID_FORMAT);
    }
    c.k.audio.channels[ch].mono = fmt == MONO;
    c.ret(0);
}

fn sceAudioChangeChannelVolume(c: &mut Ctx) {
    let Some(ch) = channel_arg(c) else { return };
    let (l, r) = (c.arg(1), c.arg(2));
    let x = &mut c.k.audio.channels[ch];
    x.lvol = l;
    x.rvol = r;
    c.ret(0);
}

fn src_reserve(c: &mut Ctx, n: u32, freq: u32, channels: u32) {
    const RATES: [u32; 10] = [0, 8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000];
    if !RATES.contains(&freq) {
        return c.ret(ERROR_INVALID_FREQUENCY);
    }
    if c.k.audio.src.reserved {
        return c.ret(ERROR_INVALID_CH);
    }
    let freq = if freq == 0 { 44100 } else { freq };
    c.k.audio.src = Channel { reserved: true, samples: n, mono: channels == 1, lvol: 0x8000, rvol: 0x8000, end: 0, freq };
    c.ret(0);
}

fn sceAudioSRCChReserve(c: &mut Ctx) {
    src_reserve(c, c.arg(0), c.arg(1), c.arg(2))
}

fn sceAudioSRCChRelease(c: &mut Ctx) {
    c.k.audio.src.reserved = false;
    c.ret(0);
}

fn sceAudioSRCOutputBlocking(c: &mut Ctx) {
    output(c, 8, c.arg(0), c.arg(0), c.arg(1), true)
}

fn sceAudioOutput2Reserve(c: &mut Ctx) {
    src_reserve(c, c.arg(0), 44100, 2)
}

fn sceAudioOutput2Release(c: &mut Ctx) {
    sceAudioSRCChRelease(c)
}

fn sceAudioOutput2ChangeLength(c: &mut Ctx) {
    c.k.audio.src.samples = c.arg(0);
    c.ret(0);
}

fn sceAudioOutput2OutputBlocking(c: &mut Ctx) {
    sceAudioSRCOutputBlocking(c)
}

fn sceAudioOutput2GetRestSample(c: &mut Ctx) {
    let now = sample_at(c.k.now);
    let v = c.k.audio.src.end.saturating_sub(now) as u32;
    c.ret(v);
}

/// sceSasCore, silent until M5: voices are accepted and ignored, the mixer writes silence of
/// the right length, and every voice reads as ended.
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

fn __sceSasInit(c: &mut Ctx) {
    c.k.audio.sas_grain = c.arg(1);
    c.k.audio.sas_mode = c.arg(3);
    c.ret(0);
}

fn __sceSasCore(c: &mut Ctx) {
    let out = c.arg(1);
    // Stereo 16-bit unless the output mode is 1 (multichannel: still 2 here).
    let len = c.k.audio.sas_grain as usize * 4;
    c.mem.fill(out, 0, len);
    c.ret(0);
}

/// Mixes into the caller's buffer: silence adds nothing.
fn __sceSasCoreWithMix(c: &mut Ctx) {
    c.ret(0);
}

fn __sceSasGetEndFlag(c: &mut Ctx) {
    c.ret(0xFFFF_FFFF);
}

fn __sceSasGetPauseFlag(c: &mut Ctx) {
    c.ret(0);
}

fn __sceSasGetEnvelopeHeight(c: &mut Ctx) {
    c.ret(0);
}

fn __sceSasGetGrain(c: &mut Ctx) {
    let v = c.k.audio.sas_grain;
    c.ret(v);
}

fn __sceSasGetOutputmode(c: &mut Ctx) {
    let v = c.k.audio.sas_mode;
    c.ret(v);
}

// The voice and reverb setters: accepted and ignored until the SAS mixer (M5).
fn __sceSasSetVoice(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetVoicePCM(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetPitch(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetVolume(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetADSR(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetADSRmode(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetSL(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetSimpleADSR(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetNoise(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetKeyOn(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetKeyOff(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetPause(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetGrain(c: &mut Ctx) {
    c.k.audio.sas_grain = c.arg(1);
    c.ret(0);
}
fn __sceSasSetOutputmode(c: &mut Ctx) {
    c.k.audio.sas_mode = c.arg(1);
    c.ret(0);
}
fn __sceSasSetTrianglarWave(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasSetSteepWave(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasRevType(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasRevParam(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasRevEVOL(c: &mut Ctx) {
    c.ret(0);
}
fn __sceSasRevVON(c: &mut Ctx) {
    c.ret(0);
}
