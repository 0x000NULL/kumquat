//! sceAtrac3plus (pspatrac3.h): ATRAC3 decodes (codec/atrac3.rs, from the clean-room spec);
//! ATRAC3plus is silent until its decoder lands. Every call behaves as for a real RIFF file: its
//! length, channels, frame size, encoder delay and loop points come from the header (docs/spec/
//! atrac3.md §1), streaming data is asked for and consumed at the encoded rate, loops wrap.
//!
//! Kumquat's model where the spec leaves the library's behaviour UNKNOWN (COMPAT "Audio"):
//! - Positions are absolute samples, counted from the first frame and including the `fact`
//!   encoder delay ("skip"), as the `smpl` loop points are. Playback starts at the skip and ends
//!   at the `fact` total plus the skip (Patapon's file: total + skip = its inclusive loop end + 1).
//! - The buffer is a ring over file offsets: file byte f lives at `buf + f % buf_size` (a buffer
//!   that holds the whole file is the same rule). GetStreamDataInfo offers the contiguous free
//!   span after the last byte read, never over bytes not yet decoded.
//! - DecodeData returns one frame's samples from the position to the frame's end (shorter at the
//!   skip, the loop end and the end), interleaved s16 per the file's channels. A loop goes back to
//!   its start once past its inclusive end; the decoder keeps its state across the jump.
#![allow(non_snake_case)]

use super::{Ctx, Library};
use crate::codec::atrac3;
use crate::func;

const ERR_PARAM: u32 = 0x8063_0001;
const ERR_NO_ID: u32 = 0x8063_0003;
const ERR_BAD_CODEC: u32 = 0x8063_0004;
const ERR_BAD_ID: u32 = 0x8063_0005;
const ERR_UNKNOWN_FORMAT: u32 = 0x8063_0006;
const ERR_ALL_ON_MEMORY: u32 = 0x8063_0009;
const ERR_UNSET_DATA: u32 = 0x8063_0010;
const ERR_ADD_TOO_BIG: u32 = 0x8063_0018;
const ERR_NO_SECOND_BUFFER: u32 = 0x8063_0022;
const ERR_ALL_DECODED: u32 = 0x8063_0024;

const AT3PLUS: u32 = 0x1000;
const AT3: u32 = 0x1001;
const IDS: usize = 6;

#[derive(Clone, Debug, Default)]
pub struct Atrac {
    pub codec: u32,
    /// Set once data has been given.
    pub loaded: bool,
    pub buf: u32,
    pub buf_size: u32,
    /// The file: where the audio data starts, the whole size.
    pub data_off: u32,
    pub file_size: u32,
    pub channels: u32,
    pub block_align: u32,
    pub frame_samples: u32,
    pub total_samples: u32,
    /// Loop points in samples (None: no loop in the file).
    pub loop_points: Option<(u32, u32)>,
    pub loop_num: i32,
    /// The encoder delay (`fact`'s last value): playback starts there.
    pub skip: u32,
    /// The next sample to decode (absolute: the skip included).
    pub pos: u32,
    /// Bytes of the file read into the buffer so far (streaming), and consumed by decoding.
    pub file_read: u32,
    pub consumed: u32,
    /// ATRAC3's joint-stereo flag.
    pub joint: bool,
    /// The decoder (ATRAC3), and the last frame it decoded with that frame's index.
    pub dec: Option<Box<atrac3::Decoder>>,
    pub frame: Option<(u32, Vec<i16>)>,
    /// Frames that failed to decode (played as silence).
    pub errors: u32,
}

impl Atrac {
    fn all_on_memory(&self) -> bool {
        self.file_read >= self.file_size
    }

    fn byte_of(&self, sample: u32) -> u32 {
        self.data_off + (sample / self.frame_samples.max(1)) * self.block_align
    }

    /// One past the last sample (absolute).
    fn end(&self) -> u32 {
        self.total_samples + self.skip
    }

    fn remain_frames(&self) -> i32 {
        if self.all_on_memory() {
            return -1;
        }
        (self.file_read.saturating_sub(self.consumed) / self.block_align.max(1)) as i32
    }
}

/// Reads the RIFF header: fmt (channels, block size), fact (samples), smpl (loop), data.
fn parse(c: &mut Ctx, a: &mut Atrac, buf: u32, size: u32) -> Result<(), u32> {
    let rd32 = |c: &mut Ctx, o: u32| c.mem.read32(buf + o);
    if size < 12 || rd32(c, 0) != u32::from_le_bytes(*b"RIFF") || rd32(c, 8) != u32::from_le_bytes(*b"WAVE") {
        return Err(ERR_UNKNOWN_FORMAT);
    }
    a.file_size = rd32(c, 4) + 8;
    let mut o = 12;
    let mut data = None;
    while o + 8 <= size {
        let (id, len) = (rd32(c, o), rd32(c, o + 4));
        let body = o + 8;
        match &id.to_le_bytes() {
            b"fmt " => {
                let tag = c.mem.read16(buf + body) as u32;
                a.codec = if tag == 0x270 { AT3 } else { AT3PLUS };
                a.channels = c.mem.read16(buf + body + 2) as u32;
                a.block_align = c.mem.read16(buf + body + 12) as u32;
                // ATRAC3's coding mode, extra +6 (docs/spec/atrac3.md §1.2).
                a.joint = tag == 0x270 && len >= 26 && c.mem.read16(buf + body + 24) != 0;
            }
            b"fact" => {
                a.total_samples = rd32(c, body);
                // The encoder delay is the chunk's last value (docs/spec/atrac3.md §1.3).
                if len >= 8 {
                    a.skip = rd32(c, body + len - 4);
                }
            }
            b"smpl" if len >= 0x2C => {
                if rd32(c, body + 0x1C) > 0 {
                    a.loop_points = Some((rd32(c, body + 0x24 + 8), rd32(c, body + 0x24 + 12)));
                }
            }
            b"data" => {
                data = Some(body);
                break;
            }
            _ => {}
        }
        o = body + ((len + 1) & !1);
    }
    let Some(off) = data else { return Err(ERR_UNKNOWN_FORMAT) };
    if a.channels == 0 || a.block_align == 0 {
        return Err(ERR_UNKNOWN_FORMAT);
    }
    a.data_off = off;
    a.frame_samples = if a.codec == AT3 { 1024 } else { 2048 };
    if a.total_samples == 0 {
        let frames = (a.file_size.saturating_sub(off)) / a.block_align;
        a.total_samples = frames * a.frame_samples;
    }
    Ok(())
}

pub static ATRAC: Library = Library {
    name: "sceAtrac3plus",
    funcs: &[
        func!(sceAtracGetAtracID, 1),
        func!(sceAtracReleaseAtracID, 1),
        func!(sceAtracSetData, 3),
        func!(sceAtracSetDataAndGetID, 2),
        func!(sceAtracSetHalfwayBuffer, 4),
        func!(sceAtracSetHalfwayBufferAndGetID, 3),
        func!(sceAtracDecodeData, 5),
        func!(sceAtracGetRemainFrame, 2),
        func!(sceAtracGetStreamDataInfo, 4),
        func!(sceAtracAddStreamData, 2),
        func!(sceAtracGetBitrate, 2),
        func!(sceAtracGetChannel, 2),
        func!(sceAtracSetLoopNum, 2),
        func!(sceAtracGetLoopStatus, 3),
        func!(sceAtracGetNextSample, 2),
        func!(sceAtracGetMaxSample, 2),
        func!(sceAtracGetNextDecodePosition, 2),
        func!(sceAtracGetSoundSample, 4),
        func!(sceAtracGetBufferInfoForReseting, 3),
        func!(sceAtracResetPlayPosition, 4),
        func!(sceAtracGetSecondBufferInfo, 3),
        func!(sceAtracSetSecondBuffer, 3),
        func!(sceAtracGetInternalErrorInfo, 2),
    ],
};

fn out32(c: &mut Ctx, p: u32, v: u32) {
    if p != 0 {
        c.mem.write32(p, v);
    }
}

/// The context for argument 0, if it has data.
fn ctx(c: &mut Ctx) -> Result<usize, u32> {
    let id = c.arg(0) as usize;
    match c.k.atrac.get(id) {
        Some(Some(a)) if a.loaded => Ok(id),
        Some(Some(_)) => Err(ERR_UNSET_DATA),
        _ => Err(ERR_BAD_ID),
    }
}

fn alloc(c: &mut Ctx, codec: u32) -> Result<usize, u32> {
    if codec != AT3PLUS && codec != AT3 {
        return Err(ERR_BAD_CODEC);
    }
    if c.k.atrac.len() < IDS {
        c.k.atrac.resize(IDS, None);
    }
    let id = c.k.atrac.iter().position(Option::is_none).ok_or(ERR_NO_ID)?;
    c.k.atrac[id] = Some(Atrac { codec, ..Default::default() });
    Ok(id)
}

fn sceAtracGetAtracID(c: &mut Ctx) {
    let codec = c.arg(0);
    match alloc(c, codec) {
        Ok(id) => c.ret(id as u32),
        Err(e) => c.ret(e),
    }
}

fn sceAtracReleaseAtracID(c: &mut Ctx) {
    let id = c.arg(0) as usize;
    match c.k.atrac.get_mut(id) {
        Some(slot @ Some(_)) => {
            *slot = None;
            c.ret(0)
        }
        _ => c.ret(ERR_BAD_ID),
    }
}

/// Gives context `id` its buffer: `read` bytes of the file are in it.
fn set_data(c: &mut Ctx, id: usize, buf: u32, read: u32, size: u32) -> Result<(), u32> {
    let mut a = Atrac { codec: c.k.atrac[id].as_ref().map_or(AT3PLUS, |a| a.codec), ..Default::default() };
    parse(c, &mut a, buf, read)?;
    a.buf = buf;
    a.buf_size = size.max(1);
    a.file_read = read.min(a.file_size);
    a.pos = a.skip;
    a.consumed = a.byte_of(a.pos);
    a.loaded = true;
    if a.codec == AT3 {
        a.dec = Some(Box::new(atrac3::Decoder::new(a.channels as usize, a.block_align as usize, a.joint)));
    }
    c.k.atrac[id] = Some(a);
    Ok(())
}

fn sceAtracSetData(c: &mut Ctx) {
    let (id, buf, size) = (c.arg(0) as usize, c.arg(1), c.arg(2));
    if !matches!(c.k.atrac.get(id), Some(Some(_))) {
        return c.ret(ERR_BAD_ID);
    }
    match set_data(c, id, buf, size, size) {
        Ok(()) => c.ret(0),
        Err(e) => c.ret(e),
    }
}

fn sceAtracSetDataAndGetID(c: &mut Ctx) {
    let (buf, size) = (c.arg(0), c.arg(1));
    let r = alloc(c, AT3PLUS).and_then(|id| set_data(c, id, buf, size, size).map(|_| id).inspect_err(|_| c.k.atrac[id] = None));
    match r {
        Ok(id) => c.ret(id as u32),
        Err(e) => c.ret(e),
    }
}

fn sceAtracSetHalfwayBuffer(c: &mut Ctx) {
    let (id, buf, read, size) = (c.arg(0) as usize, c.arg(1), c.arg(2), c.arg(3));
    if !matches!(c.k.atrac.get(id), Some(Some(_))) {
        return c.ret(ERR_BAD_ID);
    }
    if read > size {
        return c.ret(ERR_PARAM);
    }
    match set_data(c, id, buf, read, size) {
        Ok(()) => c.ret(0),
        Err(e) => c.ret(e),
    }
}

fn sceAtracSetHalfwayBufferAndGetID(c: &mut Ctx) {
    let (buf, read, size) = (c.arg(0), c.arg(1), c.arg(2));
    if read > size {
        return c.ret(ERR_PARAM);
    }
    let r = alloc(c, AT3PLUS).and_then(|id| set_data(c, id, buf, read, size).map(|_| id).inspect_err(|_| c.k.atrac[id] = None));
    match r {
        Ok(id) => c.ret(id as u32),
        Err(e) => c.ret(e),
    }
}

/// Frame `f`'s samples (1024 a channel for ATRAC3, interleaved), decoded once: from the ring
/// when its bytes have arrived, else silence. ATRAC3plus: silence for now.
fn frame_pcm(c: &mut Ctx, id: usize, f: u32) -> Vec<i16> {
    let a = c.k.atrac[id].as_mut().unwrap();
    if let Some((k, pcm)) = &a.frame
        && *k == f
    {
        return pcm.clone();
    }
    let n = (a.frame_samples * a.channels) as usize;
    let mut pcm = vec![0i16; n];
    let start = a.data_off + f * a.block_align;
    let ready = start + a.block_align <= a.file_read || a.all_on_memory();
    if let Some(dec) = a.dec.as_mut()
        && ready
    {
        let (buf, size) = (a.buf, a.buf_size);
        let bytes: Vec<u8> = (0..a.block_align).map(|i| c.mem.peek8(buf + (start + i) % size)).collect();
        if dec.decode(&bytes, &mut pcm).is_err() {
            a.errors += 1;
        }
    }
    a.frame = Some((f, pcm.clone()));
    pcm
}

/// Decodes from the position to the end of its frame (or the loop end, or the end), writes the
/// samples, advances, wraps at the loop end.
fn sceAtracDecodeData(c: &mut Ctx) {
    let (out, n_p, end_p, remain_p) = (c.arg(1), c.arg(2), c.arg(3), c.arg(4));
    let id = match ctx(c) {
        Ok(id) => id,
        Err(e) => return c.ret(e),
    };
    let a = c.k.atrac[id].as_mut().unwrap();
    let limit = match a.loop_points {
        Some((_, e)) if a.loop_num != 0 => e + 1,
        _ => a.end(),
    };
    if a.pos >= limit {
        out32(c, n_p, 0);
        out32(c, end_p, 1);
        return c.ret(ERR_ALL_DECODED);
    }
    let fs = a.frame_samples.max(1);
    let (f, from) = (a.pos / fs, a.pos % fs);
    let n = (fs - from).min(limit - a.pos);
    let ch = a.channels.max(1);
    let pcm = frame_pcm(c, id, f);
    let a = c.k.atrac[id].as_mut().unwrap();
    a.pos += n;
    a.consumed = a.byte_of(a.pos).min(a.file_read.max(a.data_off));
    if let Some((start, e)) = a.loop_points
        && a.loop_num != 0
        && a.pos > e
    {
        a.pos = start;
        if a.loop_num > 0 {
            a.loop_num -= 1;
        }
        if !a.all_on_memory() {
            // Streaming restarts from the loop start: the game reads from there again.
            a.consumed = a.byte_of(start);
            a.file_read = a.consumed;
        }
    }
    let ended = match a.loop_points {
        Some(_) if a.loop_num != 0 => false,
        _ => a.pos >= a.end(),
    };
    let remain = a.remain_frames();
    if out != 0 {
        let span = &pcm[(from * ch) as usize..((from + n) * ch) as usize];
        let bytes: Vec<u8> = span.iter().flat_map(|s| s.to_le_bytes()).collect();
        c.mem.write_bytes(out, &bytes);
    }
    out32(c, n_p, n);
    out32(c, end_p, ended as u32);
    out32(c, remain_p, remain as u32);
    c.ret(0);
}

fn sceAtracGetRemainFrame(c: &mut Ctx) {
    let p = c.arg(1);
    match ctx(c) {
        Ok(id) => {
            let v = c.k.atrac[id].as_ref().unwrap().remain_frames();
            out32(c, p, v as u32);
            c.ret(0)
        }
        Err(e) => c.ret(e),
    }
}

/// Where the next streamed bytes go, how many fit, and their offset in the file.
fn sceAtracGetStreamDataInfo(c: &mut Ctx) {
    let (wp, avail_p, off_p) = (c.arg(1), c.arg(2), c.arg(3));
    let id = match ctx(c) {
        Ok(id) => id,
        Err(e) => return c.ret(e),
    };
    let a = c.k.atrac[id].as_ref().unwrap();
    let (ptr, avail, off) = if a.all_on_memory() {
        (a.buf, 0, a.file_size)
    } else {
        // The ring: from the last byte read, up to the ring's end, without overwriting bytes
        // not yet decoded, and no further than the file.
        let buffered = a.file_read.saturating_sub(a.consumed);
        let at = a.file_read % a.buf_size;
        let room = a.buf_size.saturating_sub(buffered).min(a.buf_size - at).min(a.file_size - a.file_read);
        (a.buf + at, room, a.file_read)
    };
    out32(c, wp, ptr);
    out32(c, avail_p, avail);
    out32(c, off_p, off);
    c.ret(0);
}

fn sceAtracAddStreamData(c: &mut Ctx) {
    let n = c.arg(1);
    let id = match ctx(c) {
        Ok(id) => id,
        Err(e) => return c.ret(e),
    };
    let a = c.k.atrac[id].as_mut().unwrap();
    if a.all_on_memory() {
        return c.ret(ERR_ALL_ON_MEMORY);
    }
    if a.file_read + n > a.file_size {
        return c.ret(ERR_ADD_TOO_BIG);
    }
    a.file_read += n;
    c.ret(0);
}

fn with<T>(c: &mut Ctx, f: impl FnOnce(&Atrac) -> T, put: impl FnOnce(&mut Ctx, T)) {
    match ctx(c) {
        Ok(id) => {
            let v = f(c.k.atrac[id].as_ref().unwrap());
            put(c, v);
            c.ret(0);
        }
        Err(e) => c.ret(e),
    }
}

fn sceAtracGetBitrate(c: &mut Ctx) {
    let p = c.arg(1);
    // kbps from the frame size: bytes per frame * 8 * frames per second.
    with(c, |a| a.block_align * 8 * 44_100 / a.frame_samples.max(1) / 1000, |c, v| out32(c, p, v));
}

fn sceAtracGetChannel(c: &mut Ctx) {
    let p = c.arg(1);
    with(c, |a| a.channels, |c, v| out32(c, p, v));
}

fn sceAtracSetLoopNum(c: &mut Ctx) {
    let n = c.arg(1) as i32;
    match ctx(c) {
        Ok(id) => {
            c.k.atrac[id].as_mut().unwrap().loop_num = n;
            c.ret(0)
        }
        Err(e) => c.ret(e),
    }
}

fn sceAtracGetLoopStatus(c: &mut Ctx) {
    let (np, sp) = (c.arg(1), c.arg(2));
    with(
        c,
        |a| (a.loop_num, a.loop_points.is_some() as u32),
        |c, (n, s)| {
            out32(c, np, n as u32);
            out32(c, sp, s);
        },
    );
}

/// The samples the next DecodeData returns: to the end of the frame, or of the data.
fn sceAtracGetNextSample(c: &mut Ctx) {
    let p = c.arg(1);
    with(c, |a| (a.frame_samples - a.pos % a.frame_samples.max(1)).min(a.end().saturating_sub(a.pos)), |c, v| out32(c, p, v));
}

fn sceAtracGetMaxSample(c: &mut Ctx) {
    let p = c.arg(1);
    with(c, |a| a.frame_samples, |c, v| out32(c, p, v));
}

fn sceAtracGetNextDecodePosition(c: &mut Ctx) {
    let p = c.arg(1);
    match ctx(c) {
        Ok(id) => {
            let a = c.k.atrac[id].as_ref().unwrap();
            if a.pos >= a.end() {
                return c.ret(ERR_ALL_DECODED);
            }
            let v = a.pos;
            out32(c, p, v);
            c.ret(0)
        }
        Err(e) => c.ret(e),
    }
}

fn sceAtracGetSoundSample(c: &mut Ctx) {
    let (ep, sp, lp) = (c.arg(1), c.arg(2), c.arg(3));
    with(
        c,
        |a| (a.end().saturating_sub(1), a.loop_points),
        |c, (end, lp_)| {
            out32(c, ep, end);
            let (s, e) = lp_.unwrap_or((-1i32 as u32, -1i32 as u32));
            out32(c, sp, s);
            out32(c, lp, e);
        },
    );
}

/// PspBufferInfo for restarting at a sample: where to write (the frame's slot in the ring), how
/// much (to the ring's end), the least to write, and the file offset to read from (the second
/// buffer is unused).
fn sceAtracGetBufferInfoForReseting(c: &mut Ctx) {
    let (sample, p) = (c.arg(1), c.arg(2));
    with(
        c,
        |a| {
            let off = a.byte_of(sample);
            let at = off % a.buf_size.max(1);
            (a.buf + at, (a.buf_size - at).min(a.file_size.saturating_sub(off)), a.block_align, off)
        },
        |c, (b, size, min, off)| {
            for (i, v) in [b, size, min, off, 0, 0, 0, 0].iter().enumerate() {
                out32(c, p + 4 * i as u32, *v);
            }
        },
    );
}

fn sceAtracResetPlayPosition(c: &mut Ctx) {
    let (sample, written) = (c.arg(1), c.arg(2));
    match ctx(c) {
        Ok(id) => {
            let a = c.k.atrac[id].as_mut().unwrap();
            a.pos = sample;
            a.frame = None;
            if !a.all_on_memory() {
                a.consumed = a.byte_of(sample);
                a.file_read = (a.consumed + written).min(a.file_size);
            }
            c.ret(0)
        }
        Err(e) => c.ret(e),
    }
}

fn sceAtracGetSecondBufferInfo(c: &mut Ctx) {
    let (pp, bp) = (c.arg(1), c.arg(2));
    out32(c, pp, 0);
    out32(c, bp, 0);
    match ctx(c) {
        Ok(_) => c.ret(ERR_NO_SECOND_BUFFER),
        Err(e) => c.ret(e),
    }
}

fn sceAtracSetSecondBuffer(c: &mut Ctx) {
    match ctx(c) {
        Ok(_) => c.ret(0),
        Err(e) => c.ret(e),
    }
}

fn sceAtracGetInternalErrorInfo(c: &mut Ctx) {
    let p = c.arg(1);
    out32(c, p, 0);
    c.ret(0);
}
