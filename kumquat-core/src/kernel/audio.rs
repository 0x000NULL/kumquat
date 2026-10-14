//! sceAudio (pspaudio.h): eight PCM channels and the SRC channel, mixed onto one 44.1 kHz stereo
//! timeline. The synthesizer, sceSasCore, is sas.rs.
//!
//! A channel's buffer starts when its previous one ends, and a blocking output returns when the
//! previous buffer has finished playing (so a game's audio thread runs at real time). Each
//! buffer is mixed into the timeline at its start sample; the frontend drains the timeline up to
//! "now" ([`Audio::drain`]). The SRC channel's input at another rate is resampled to 44.1 kHz
//! ([`Resampler`]): linear interpolation with its position carried from buffer to buffer, so the
//! long-run length is exact and buffers join without a step.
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
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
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
    pub resampler: Resampler,
}

/// Rate conversion to 44.1 kHz across a stream of buffers. Output sample k sits at input
/// position `acc / RATE` from the start of the current buffer, interpolated between the input
/// sample before that position and the one at it (the previous buffer's last sample before
/// sample 0).
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Resampler {
    /// The next output's input position, in 1/RATE input samples, from the next buffer's start.
    acc: u64,
    last: [i32; 2],
}

impl Resampler {
    /// How many output samples a buffer of `n` input samples at `freq` gives.
    pub fn out_count(&self, n: u64, freq: u64) -> u64 {
        (n * RATE).saturating_sub(self.acc).div_ceil(freq)
    }

    /// Converts one buffer at `freq` to 44.1 kHz.
    pub fn run(&mut self, pcm: &[[i32; 2]], freq: u64) -> Vec<[i32; 2]> {
        let n = pcm.len() as u64;
        let mut out = Vec::with_capacity(self.out_count(n, freq) as usize);
        while self.acc < n * RATE {
            let (i, f) = ((self.acc / RATE) as usize, (self.acc % RATE) as i64);
            let (a, b) = (if i == 0 { self.last } else { pcm[i - 1] }, pcm[i]);
            let lerp = |x: i32, y: i32| (x as i64 + (y as i64 - x as i64) * f / RATE as i64) as i32;
            out.push([lerp(a[0], b[0]), lerp(a[1], b[1])]);
            self.acc += freq;
        }
        self.acc -= n * RATE;
        if let Some(&l) = pcm.last() {
            self.last = l;
        }
        out
    }
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Audio {
    pub channels: [Channel; 8],
    pub src: Channel,
    /// The mix: stereo pairs from sample `base` on.
    mix: VecDeque<[i32; 2]>,
    base: u64,
    /// sceSasCore's cores (sas.rs), by address.
    pub sas: super::sas::Cores,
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
    a.channels[idx] = Channel { reserved: true, samples: n, mono: fmt == MONO, lvol: 0x8000, rvol: 0x8000, ..Channel::default() };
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
    let freq = chan.freq as u64;
    let convert = freq != 0 && freq != RATE;
    let pcm = if buf != 0 { read_pcm(c, buf, chan.samples, chan.mono, lvol, rvol) } else { vec![[0, 0]; chan.samples as usize] };
    let pcm = if convert { c.k.audio.src.resampler.run(&pcm, freq) } else { pcm };
    if buf != 0 {
        c.k.audio.mix_in(start, &pcm, now);
    }
    let end = start + pcm.len() as u64;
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
    c.k.audio.src = Channel { reserved: true, samples: n, mono: channels == 1, lvol: 0x8000, rvol: 0x8000, freq, ..Channel::default() };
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1 kHz sine at `freq` in buffers of `n`, through the resampler: the output, and each
    /// buffer's output count.
    fn convert(freq: u64, n: usize, buffers: usize) -> (Vec<i32>, Vec<u64>) {
        let mut r = Resampler::default();
        let (mut out, mut counts) = (Vec::new(), Vec::new());
        for b in 0..buffers {
            let pcm: Vec<[i32; 2]> = (0..n)
                .map(|i| {
                    let t = (b * n + i) as f64 / freq as f64;
                    let v = (10000.0 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin()) as i32;
                    [v, -v]
                })
                .collect();
            let want = r.out_count(n as u64, freq);
            let o = r.run(&pcm, freq);
            assert_eq!(o.len() as u64, want, "out_count agrees with run");
            assert!(o.iter().all(|p| p[1] == -p[0]), "channels stay apart");
            counts.push(want);
            out.extend(o.iter().map(|p| p[0]));
        }
        (out, counts)
    }

    #[test]
    fn src_lengths_are_exact_over_time() {
        for (freq, n) in [(22050, 256), (48000, 1024), (8000, 64), (11025, 4096), (32000, 512)] {
            let buffers = 200;
            let (out, counts) = convert(freq, n, buffers);
            let exact = (buffers * n) as u64 * RATE / freq;
            assert!(out.len() as u64 >= exact && out.len() as u64 <= exact + 1, "{freq}: {} vs {exact}", out.len());
            // Per buffer the count only rounds: within one of the ideal.
            let ideal = n as f64 * RATE as f64 / freq as f64;
            assert!(counts.iter().all(|&c| (c as f64 - ideal).abs() < 1.0), "{freq}: {counts:?}");
        }
    }

    #[test]
    fn src_keeps_the_pitch_and_joins_buffers_smoothly() {
        for (freq, n) in [(22050, 256), (48000, 1024), (32000, 512)] {
            let (out, _) = convert(freq, n, 100);
            let crossings = out.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
            let hz = crossings as f64 * RATE as f64 / out.len() as f64;
            assert!((hz - 1000.0).abs() < 5.0, "{freq}: {hz} Hz");
            // A 1 kHz sine of 10000 moves at most 2π·1000·10000/44100 ≈ 1425 a sample.
            let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).max().unwrap();
            assert!(step < 1500, "{freq}: a step of {step}");
        }
    }
}
