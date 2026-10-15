//! sceMpeg (pspmpeg.h): the PSMF movie player's library. AVC decodes through rusty_h264-decoder
//! with the cargo feature `avc` (black frames without it, or when a decode fails); Atrac3+
//! through Kumquat's clean-room decoder (codec/atrac3plus.rs). Around the decoders:
//!
//! - the ring buffer fills through the game's own read callback (sceMpegRingbufferPut runs it
//!   with thread::call_guest), 2048-byte packets, each an MPEG-2 program-stream pack;
//! - the packs' PES packets (ISO/IEC 13818-1) give each stream's payload and PTSs: video (0xE0)
//!   splits into access units at H.264 access unit delimiters (ITU-T H.264 Annex B, NAL type 9;
//!   parsed, never decoded), Atrac (private stream 0xBD) into 2048-sample AUs on a clock that
//!   starts at its first PTS;
//! - the Atrac payloads (docs/spec/psmf-audio.md, settled on Ridge Racer's movies) are a
//!   sub-stream id, a byte, a 2-byte count of bytes finishing the unit cut at the end of the
//!   previous pack (always there, 0 when none), then the elementary stream: sound units of an
//!   8-byte header (0F D0, the config word, 4 bytes) and one ATRAC3plus frame. Each AU takes the
//!   next whole unit of the registered stream (a movie may carry several: Ratchet & Clank's
//!   have seven, sub-ids 0-6, its languages);
//! - AVC decoding converts the decoder's 4:2:0 picture (ITU-R BT.601, limited range) into the
//!   game's pixel format; Atrac3+ decoding writes the unit's 2048 samples as stereo s16 (mono on
//!   both sides; silence when no unit was there or it failed). Both succeed.
//!
//! Sizes Kumquat reports for its own work areas (MEM_SIZE, the ES sizes) are its own choice:
//! the game only allocates them. Error numbers are from uofw's `include/video/lib_mpeg.h`
//! (documentation only, CLEAN-ROOM).
#![allow(non_snake_case)]

use std::collections::BTreeMap;

use super::thread::{Then, call_guest};
use super::{Ctx, Library};
use crate::codec::atrac3plus;
use crate::func;

const NOT_COMPLETED: u32 = 0x8061_8001;
const INVALID_VALUE: u32 = 0x8061_01FE;
const OUT_OF_MEMORY: u32 = 0x8061_0022;

const PACKET: u32 = 2048;
/// The work area sceMpegCreate takes (sceMpegQueryMemSize).
const MEM_SIZE: u32 = 0x10000;
/// An Atrac3+ access unit's ES buffer, and its decoded output (2048 stereo 16-bit samples).
const ATRAC_ES_SIZE: u32 = 2048;
const ATRAC_OUT_SIZE: u32 = 8192;

const VIDEO_ID: u8 = 0xE0;
const ATRAC_ID: u8 = 0xBD;

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Ring {
    pub packets: u32,
    pub data: u32,
    pub callback: u32,
    pub param: u32,
    /// Packets put since construction; packet n lives at slot n % packets.
    pub written: u64,
    /// Each stream's next packet to read.
    pub video_read: u64,
    pub atrac_read: u64,
    /// The video cursor's byte within its pack's video payload.
    pub v_off: u32,
    /// The last video AU's PTS, and the pack whose PTS an AU last took.
    pub v_last_pts: Option<u64>,
    pub v_pts_pack: Option<u64>,
    /// The audio clock: the first Atrac PTS and the samples handed out since.
    pub a_base: Option<u64>,
    pub a_samples: u64,
    /// The Atrac elementary stream: the next pack to take its bytes from, and the bytes taken
    /// and not yet handed out as units.
    pub a_parse: Option<u64>,
    pub a_es: Vec<u8>,
    /// Times the units fell behind the clock and resynchronised (expected to stay 0).
    pub a_resyncs: u32,
    /// The read callback came up short: the stream has ended.
    pub eof: bool,
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Handle {
    pub ring: u32,
    pub video: bool,
    pub atrac: bool,
    pub pixel_format: u32,
    /// The last AVC access unit sceMpegGetAvcAu handed out (Annex B bytes), for the decoder.
    pub au: Vec<u8>,
    pub avc: Avc,
    /// The Atrac stream sceMpegRegistStream chose (the payloads' sub-stream id).
    pub atrac_stream: u8,
    /// The last Atrac3+ sound unit sceMpegGetAtracAu handed out (header and frame), its
    /// decoder (made for the unit's channels), and the units that failed to decode.
    pub atrac_au: Vec<u8>,
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub atrac_dec: Option<atrac3plus::Decoder>,
    pub atrac_errors: u32,
}

/// A decoded 4:2:0 picture: width, height, Y, U, V.
type Picture = (usize, usize, Vec<u8>, Vec<u8>, Vec<u8>);

/// The AVC decoder's state for a handle. Cloning (a save state, a test) starts a fresh decoder:
/// the next IDR picture resynchronises it.
#[derive(Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Avc {
    #[cfg(feature = "avc")]
    #[cfg_attr(feature = "savestate", serde(skip))]
    dec: Option<Box<rusty_h264_decoder::Decoder>>,
    /// Decodes that failed (the frame stayed black).
    pub errors: u32,
}

impl Clone for Avc {
    fn clone(&self) -> Avc {
        Avc {
            #[cfg(feature = "avc")]
            dec: None,
            errors: self.errors,
        }
    }
}

impl std::fmt::Debug for Avc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Avc").field("errors", &self.errors).finish_non_exhaustive()
    }
}

impl Avc {
    /// Decodes one access unit: the picture it completes, if any (4:2:0: width, height, Y, U, V).
    #[cfg(feature = "avc")]
    fn decode(&mut self, au: &[u8]) -> Option<Picture> {
        let dec = self.dec.get_or_insert_with(|| Box::new(rusty_h264_decoder::Decoder::new()));
        match dec.decode(au) {
            Ok(Some(f)) => Some((f.width, f.height, f.y, f.u, f.v)),
            Ok(None) => None,
            Err(_) => {
                self.errors += 1;
                None
            }
        }
    }

    #[cfg(not(feature = "avc"))]
    fn decode(&mut self, _au: &[u8]) -> Option<Picture> {
        None
    }
}

/// One BT.601 limited-range Y'CbCr pixel as 8-bit R, G, B.
fn rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let (c, d, e) = (298 * (y as i32 - 16), u as i32 - 128, v as i32 - 128);
    let f = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u8;
    [f(c + 409 * e), f(c - 100 * d - 208 * e), f(c + 516 * d)]
}

/// A pixel in the PSP's pixel format `fmt` (0 5650, 1 5551, 2 4444, 3 8888), opaque.
fn pack(fmt: u32, [r, g, b]: [u8; 3]) -> u32 {
    let (r, g, b) = (r as u32, g as u32, b as u32);
    match fmt {
        0 => (r >> 3) | (g >> 2) << 5 | (b >> 3) << 11,
        1 => (r >> 3) | (g >> 3) << 5 | (b >> 3) << 10 | 1 << 15,
        2 => (r >> 4) | (g >> 4) << 4 | (b >> 4) << 8 | 0xF << 12,
        _ => r | g << 8 | b << 16 | 0xFF << 24,
    }
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Mpeg {
    pub rings: BTreeMap<u32, Ring>,
    pub handles: BTreeMap<u32, Handle>,
    pub next_token: u32,
}

impl Ring {
    /// The oldest packet a registered stream still needs.
    fn consumed(&self, h: Option<&Handle>) -> u64 {
        match h {
            Some(h) if h.video && h.atrac => self.video_read.min(self.atrac_read),
            Some(h) if h.atrac => self.atrac_read,
            _ => self.video_read,
        }
    }
}

pub static MPEG: Library = Library {
    name: "sceMpeg",
    funcs: &[
        func!(sceMpegInit, 0),
        func!(sceMpegFinish, 0),
        func!(sceMpegQueryMemSize, 1),
        func!(sceMpegRingbufferQueryMemSize, 1),
        func!(sceMpegRingbufferConstruct, 6),
        func!(sceMpegRingbufferDestruct, 1),
        func!(sceMpegRingbufferAvailableSize, 1),
        func!(sceMpegRingbufferPut, 3),
        func!(sceMpegCreate, 7),
        func!(sceMpegDelete, 1),
        func!(sceMpegQueryStreamOffset, 3),
        func!(sceMpegQueryStreamSize, 2),
        func!(sceMpegRegistStream, 3),
        func!(sceMpegUnRegistStream, 2),
        func!(sceMpegFlushAllStream, 1),
        func!(sceMpegFlushStream, 2),
        func!(sceMpegMallocAvcEsBuf, 1),
        func!(sceMpegFreeAvcEsBuf, 2),
        func!(sceMpegQueryAtracEsSize, 3),
        func!(sceMpegInitAu, 3),
        func!(sceMpegGetAvcAu, 4),
        func!(sceMpegGetAtracAu, 4),
        func!(sceMpegAvcDecodeMode, 2),
        func!(sceMpegAvcDecode, 5),
        func!(sceMpegAvcDecodeStop, 4),
        func!(sceMpegAvcDecodeFlush, 1),
        func!(sceMpegAtracDecode, 4),
        func!(sceMpegChangeGetAuMode, 3),
        func!(sceMpegChangeGetAvcAuMode, 3),
        func!(sceMpegAvcQueryYCbCrSize, 5),
        func!(sceMpegAvcInitYCbCr, 5),
        func!(sceMpegAvcDecodeYCbCr, 4),
        func!(sceMpegAvcDecodeStopYCbCr, 3),
        func!(sceMpegAvcCsc, 5),
    ],
};

fn be32(c: &mut Ctx, a: u32) -> u32 {
    c.mem.read32(a).swap_bytes()
}

/// The handle a call's SceMpeg* argument points at.
fn handle(c: &mut Ctx, p: u32) -> u32 {
    c.mem.read32(p)
}

fn ring_of(c: &mut Ctx, mpeg: u32) -> Option<u32> {
    c.k.mpeg.handles.get(&mpeg).map(|h| h.ring)
}

fn sceMpegInit(c: &mut Ctx) {
    c.ret(0);
}

fn sceMpegFinish(c: &mut Ctx) {
    c.ret(0);
}

fn sceMpegQueryMemSize(c: &mut Ctx) {
    c.ret(MEM_SIZE);
}

fn sceMpegRingbufferQueryMemSize(c: &mut Ctx) {
    let n = c.arg(0);
    c.ret(n.saturating_mul(PACKET));
}

/// SceMpegRingbuffer (pspmpeg.h): iPackets, four unknown words, pData, Callback, pCBparam,
/// two unknown words, pSceMpeg.
fn sceMpegRingbufferConstruct(c: &mut Ctx) {
    let (rb, packets, data, size, callback, param) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4), c.arg(5));
    if packets == 0 || size < packets.saturating_mul(PACKET) {
        return c.ret(INVALID_VALUE);
    }
    c.mem.fill(rb, 0, 44);
    c.mem.write32(rb, packets);
    c.mem.write32(rb + 20, data);
    c.mem.write32(rb + 24, callback);
    c.mem.write32(rb + 28, param);
    c.k.mpeg.rings.insert(rb, Ring { packets, data, callback, param, ..Default::default() });
    c.ret(0);
}

fn sceMpegRingbufferDestruct(c: &mut Ctx) {
    let rb = c.arg(0);
    c.k.mpeg.rings.remove(&rb);
    c.ret(0);
}

/// Free packets: the ring's size less what is written and not yet consumed.
fn free_packets(c: &Ctx, rb: u32) -> Option<u32> {
    let r = c.k.mpeg.rings.get(&rb)?;
    let h = c.k.mpeg.handles.values().find(|h| h.ring == rb);
    Some(r.packets - (r.written - r.consumed(h)) as u32)
}

fn sceMpegRingbufferAvailableSize(c: &mut Ctx) {
    let rb = c.arg(0);
    match free_packets(c, rb) {
        Some(n) => c.ret(n),
        None => c.ret(INVALID_VALUE),
    }
}

/// Up to `num` packets (no more than are free) from the game's read callback.
fn sceMpegRingbufferPut(c: &mut Ctx) {
    let (rb, num) = (c.arg(0), c.arg(1) as i32);
    let Some(free) = free_packets(c, rb) else { return c.ret(INVALID_VALUE) };
    let want = (num.max(0) as u32).min(free);
    put_next(c, rb, want, 0);
}

/// Reads the next contiguous run (the ring wraps) of the `want - done` packets still wanted.
fn put_next(c: &mut Ctx, rb: u32, want: u32, done: u32) {
    let Some(r) = c.k.mpeg.rings.get(&rb).cloned() else { return c.ret(done) };
    if done >= want {
        return c.ret(done);
    }
    let slot = (r.written % r.packets as u64) as u32;
    let n = (want - done).min(r.packets - slot);
    call_guest(c, r.callback, &[r.data + slot * PACKET, n, r.param], Then::MpegPut { rb, want, done });
}

/// The read callback returned `result` packets read (negative: an error, passed on).
pub fn put_continue(c: &mut Ctx, rb: u32, want: u32, done: u32, result: u32) {
    let got = result as i32;
    if got < 0 {
        return c.ret(if done > 0 { done } else { result });
    }
    let Some(r) = c.k.mpeg.rings.get_mut(&rb) else { return c.ret(done) };
    let slot = (r.written % r.packets as u64) as u32;
    let asked = (want - done).min(r.packets - slot);
    let got = (got as u32).min(asked);
    r.written += got as u64;
    if got < asked {
        // The file ran short: the stream has ended.
        r.eof = true;
        return c.ret(done + got);
    }
    put_next(c, rb, want, done + got);
}

/// sceMpegCreate(&mpeg, data, size, ring, frameWidth, ...): the handle is the work area.
fn sceMpegCreate(c: &mut Ctx) {
    let (p, data, size, rb) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    if size < MEM_SIZE {
        return c.ret(OUT_OF_MEMORY);
    }
    if !c.k.mpeg.rings.contains_key(&rb) {
        return c.ret(INVALID_VALUE);
    }
    c.mem.write32(p, data);
    c.mem.write32(rb + 40, data);
    c.k.mpeg.handles.insert(data, Handle { ring: rb, pixel_format: 3, ..Default::default() });
    c.ret(0);
}

fn sceMpegDelete(c: &mut Ctx) {
    let h = handle(c, c.arg(0));
    c.k.mpeg.handles.remove(&h);
    c.ret(0);
}

/// The PSMF header: "PSMF", a version, then big-endian the stream's offset (+8) and size (+12).
fn psmf_header(c: &mut Ctx, buf: u32) -> Option<(u32, u32)> {
    if c.mem.read32(buf) != u32::from_le_bytes(*b"PSMF") {
        return None;
    }
    Some((be32(c, buf + 8), be32(c, buf + 12)))
}

fn sceMpegQueryStreamOffset(c: &mut Ctx) {
    let (buf, out) = (c.arg(1), c.arg(2));
    if let Some(t) = c.k.trace.as_mut() {
        let b: Vec<String> = (0..16).map(|i| format!("{:02x}", c.mem.peek8(buf + i))).collect();
        t.push(format!("  psmf header {}", b.join(" ")));
    }
    match psmf_header(c, buf) {
        Some((off, _)) => {
            c.mem.write32(out, off);
            c.ret(0)
        }
        None => {
            c.mem.write32(out, 0);
            c.ret(INVALID_VALUE)
        }
    }
}

fn sceMpegQueryStreamSize(c: &mut Ctx) {
    let (buf, out) = (c.arg(0), c.arg(1));
    match psmf_header(c, buf) {
        Some((_, size)) => {
            c.mem.write32(out, size);
            c.ret(0)
        }
        None => {
            c.mem.write32(out, 0);
            c.ret(INVALID_VALUE)
        }
    }
}

/// Stream types: 0 AVC, 1 Atrac3+, 2 PCM; the result is an opaque non-zero handle.
fn sceMpegRegistStream(c: &mut Ctx) {
    let (h, ty, num) = (handle(c, c.arg(0)), c.arg(1), c.arg(2));
    let Some(m) = c.k.mpeg.handles.get_mut(&h) else { return c.ret(0) };
    match ty {
        0 => m.video = true,
        1 => {
            m.atrac = true;
            m.atrac_stream = num as u8;
        }
        _ => {}
    }
    // A stream registered anew is a new movie's (GTA: Liberty City Stories plays its second
    // movie through the ring buffer of its first): its clock starts again, and it has not
    // ended. The read cursors stay, for a game that puts before it registers.
    if let Some(rb) = ring_of(c, h)
        && let Some(r) = c.k.mpeg.rings.get_mut(&rb)
    {
        r.eof = false;
        match ty {
            0 => {
                r.v_last_pts = None;
                r.v_pts_pack = None;
            }
            1 => {
                r.a_base = None;
                r.a_samples = 0;
                r.a_parse = None;
                r.a_es.clear();
            }
            _ => {}
        }
    }
    c.k.mpeg.next_token += 1;
    let token = 0x0001_0000 | (ty << 8) | (c.k.mpeg.next_token & 0xFF);
    c.ret(token);
}

fn sceMpegUnRegistStream(c: &mut Ctx) {
    c.ret(0);
}

/// Drops everything buffered.
fn flush(c: &mut Ctx) {
    let h = handle(c, c.arg(0));
    if let Some(rb) = ring_of(c, h)
        && let Some(r) = c.k.mpeg.rings.get_mut(&rb)
    {
        r.video_read = r.written;
        r.atrac_read = r.written;
        r.v_off = 0;
        r.a_parse = None;
        r.a_es.clear();
    }
    // A fresh decoder: the stream resumes at an IDR picture.
    if let Some(m) = c.k.mpeg.handles.get_mut(&h) {
        m.au.clear();
        m.avc = m.avc.clone();
        m.atrac_au.clear();
        m.atrac_dec = None;
    }
    c.ret(0);
}

fn sceMpegFlushAllStream(c: &mut Ctx) {
    flush(c)
}

fn sceMpegFlushStream(c: &mut Ctx) {
    flush(c)
}

fn sceMpegMallocAvcEsBuf(c: &mut Ctx) {
    c.k.mpeg.next_token += 1;
    let t = 0x0002_0000 | (c.k.mpeg.next_token & 0xFFFF);
    c.ret(t);
}

fn sceMpegFreeAvcEsBuf(c: &mut Ctx) {
    c.ret(0);
}

fn sceMpegQueryAtracEsSize(c: &mut Ctx) {
    let (es, out) = (c.arg(1), c.arg(2));
    c.mem.write32(es, ATRAC_ES_SIZE);
    c.mem.write32(out, ATRAC_OUT_SIZE);
    c.ret(0);
}

/// SceMpegAu: PTS (MSB, LSB), DTS (MSB, LSB), ES buffer, AU size.
fn write_au(c: &mut Ctx, au: u32, pts: Option<u64>, es: u32, size: u32) {
    let t = pts.unwrap_or(u64::MAX);
    let (msb, lsb) = if pts.is_some() { ((t >> 32) as u32, t as u32) } else { (u32::MAX, u32::MAX) };
    for (i, v) in [msb, lsb, msb, lsb, es, size].into_iter().enumerate() {
        c.mem.write32(au + 4 * i as u32, v);
    }
}

fn sceMpegInitAu(c: &mut Ctx) {
    let (es, au) = (c.arg(1), c.arg(2));
    write_au(c, au, None, es, 0);
    c.ret(0);
}

/// A pack's payload bytes for stream `id` (its PES packets' data, in order) and the first PTS
/// one of them carries; with `sub`, only the PES packets whose payload starts with that
/// sub-stream id.
fn pack_payload(c: &Ctx, p: u32, id: u8, sub: Option<u8>) -> (Vec<u8>, Option<u64>) {
    let m = &c.mem;
    let b = |o: u32| m.peek8(p + o);
    let mut out = Vec::new();
    let mut pts = None;
    if (b(0), b(1), b(2), b(3)) != (0, 0, 1, 0xBA) {
        return (out, pts);
    }
    // The MPEG-2 pack header: 14 bytes and the stuffing its last byte counts.
    let mut o = 14 + (b(13) & 7) as u32;
    while o + 9 <= PACKET {
        if (b(o), b(o + 1), b(o + 2)) != (0, 0, 1) {
            break;
        }
        let sid = b(o + 3);
        let end = (o + 6 + (((b(o + 4) as u32) << 8) | b(o + 5) as u32)).min(PACKET);
        let data = o + 9 + b(o + 8) as u32;
        if sid == id && sub.is_none_or(|s| data < end && b(data) == s) {
            if pts.is_none() && b(o + 7) & 0x80 != 0 {
                let q = |k: u32| b(o + 9 + k) as u64;
                pts = Some(((q(0) >> 1) & 7) << 30 | q(1) << 22 | (q(2) >> 1) << 15 | q(3) << 7 | q(4) >> 1);
            }
            out.extend((data..end).map(b));
        }
        o = end;
    }
    (out, pts)
}

/// The next AVC access unit: from the cursor to the next access unit delimiter (H.264 NAL
/// type 9, after an Annex B start code) in the video payload. At the end of the stream the
/// last AU runs to the end of the data.
fn sceMpegGetAvcAu(c: &mut Ctx) {
    let (h, au) = (handle(c, c.arg(0)), c.arg(2));
    let Some(rb) = ring_of(c, h) else { return c.ret(INVALID_VALUE) };
    let Some(r) = c.k.mpeg.rings.get(&rb).cloned() else { return c.ret(INVALID_VALUE) };
    let addr = |n: u64| r.data + (n % r.packets as u64) as u32 * PACKET;
    let cursor = (r.video_read, r.v_off);
    // The last three bytes seen, with where each sits.
    let mut win: [(u8, u64, u32); 3] = [(0xFF, 0, 0); 3];
    let mut boundary = None;
    let mut any = false;
    // The AU's bytes, for the decoder.
    let mut bytes_out = Vec::new();
    'scan: for n in r.video_read..r.written {
        let (bytes, _) = pack_payload(c, addr(n), VIDEO_ID, None);
        let from = if n == r.video_read { r.v_off as usize } else { 0 };
        for (i, &v) in bytes.iter().enumerate().skip(from) {
            any = true;
            // A start code at the cursor (3 bytes, or 4 with a leading zero) is this AU's own.
            let own = win[0].1 == cursor.0 && win[0].2 <= cursor.1 + 1;
            if v & 0x1F == 9 && (win[0].0, win[1].0, win[2].0) == (0, 0, 1) && !own {
                boundary = Some((win[0].1, win[0].2));
                // The next AU's start code is not this one's.
                bytes_out.truncate(bytes_out.len().saturating_sub(3));
                break 'scan;
            }
            bytes_out.push(v);
            win = [win[1], win[2], (v, n, i as u32)];
        }
    }
    let next = match boundary {
        Some(b) => b,
        None if r.eof && any => (r.written, 0),
        None => return c.ret(NOT_COMPLETED),
    };
    // The PTS: the one in the pack where this AU starts, if no AU took it yet; else one frame
    // (29.97 Hz) on.
    let (_, pack_pts) = pack_payload(c, addr(r.video_read), VIDEO_ID, None);
    let pts = match pack_pts {
        Some(p) if r.v_pts_pack != Some(r.video_read) => p,
        _ => r.v_last_pts.map_or(0, |p| p + 3003),
    };
    let es = c.mem.read32(au + 16);
    write_au(c, au, Some(pts), es, 0);
    if let Some(t) = c.k.trace.as_mut() {
        t.push(format!("  avc au {}:{} .. {}:{} pts {pts}", cursor.0, cursor.1, next.0, next.1));
    }
    let r = c.k.mpeg.rings.get_mut(&rb).unwrap();
    if pack_pts.is_some() && r.v_pts_pack != Some(r.video_read) {
        r.v_pts_pack = Some(r.video_read);
    }
    r.v_last_pts = Some(pts);
    (r.video_read, r.v_off) = (next.0, next.1);
    if let Some(m) = c.k.mpeg.handles.get_mut(&h) {
        m.au = bytes_out;
    }
    c.ret(0);
}

/// The next Atrac3+ access unit, 2048 samples at 44.1 kHz on the audio clock (which starts at
/// the first Atrac PTS). Packets go once the clock passes the next Atrac PTS after them.
fn sceMpegGetAtracAu(c: &mut Ctx) {
    let (h, au) = (handle(c, c.arg(0)), c.arg(2));
    let Some(rb) = ring_of(c, h) else { return c.ret(INVALID_VALUE) };
    let Some(r) = c.k.mpeg.rings.get(&rb).cloned() else { return c.ret(INVALID_VALUE) };
    let addr = |n: u64| r.data + (n % r.packets as u64) as u32 * PACKET;
    // The registered Atrac stream's PTS packs buffered from the cursor on.
    let sub = c.k.mpeg.handles.get(&h).map_or(0, |m| m.atrac_stream);
    let marks: Vec<(u64, u64)> =
        (r.atrac_read..r.written).filter_map(|n| pack_payload(c, addr(n), ATRAC_ID, Some(sub)).1.map(|p| (n, p))).collect();
    let Some(&(_, first)) = marks.first() else {
        return c.ret(NOT_COMPLETED);
    };
    let base = r.a_base.unwrap_or(first);
    let clock = base + r.a_samples * 90_000 / 44_100;
    // This AU is complete once a later PTS is buffered (or the stream has ended).
    let last = marks.last().unwrap().1;
    if last <= clock && !r.eof {
        return c.ret(NOT_COMPLETED);
    }
    if r.eof && clock > last + 4 * 2048 * 90_000 / 44_100 {
        if let Some(r) = c.k.mpeg.rings.get_mut(&rb) {
            r.atrac_read = r.written;
        }
        return c.ret(NOT_COMPLETED);
    }
    let es = c.mem.read32(au + 16);
    write_au(c, au, Some(clock), es, 0);
    // The next sound unit, from the packs' bytes taken so far and any buffered since.
    let mut parse = r.a_parse.unwrap_or(r.atrac_read);
    let mut es_bytes = r.a_es.clone();
    let unit = loop {
        if let Some(u) = take_unit(&mut es_bytes) {
            break u;
        }
        if parse >= r.written {
            break Vec::new();
        }
        let (bytes, _) = pack_payload(c, addr(parse), ATRAC_ID, Some(sub));
        if bytes.len() >= 4 {
            // With nothing buffered, the bytes finishing a cut unit belong to one never seen.
            let cut = if es_bytes.is_empty() { u16::from_be_bytes([bytes[2], bytes[3]]) as usize } else { 0 };
            es_bytes.extend_from_slice(&bytes[(4 + cut).min(bytes.len())..]);
        }
        parse += 1;
    };
    if let Some(t) = c.k.trace.as_mut() {
        t.push(format!("  atrac au pts {clock}: unit of {} bytes", unit.len()));
    }
    // Free the packs before the last one at or before the clock. Units lagging behind the clock
    // (never expected) resynchronise there rather than hold the ring.
    let keep = marks.iter().rev().find(|m| m.1 <= clock).map_or(r.atrac_read, |m| m.0);
    let lagged = parse < keep;
    if lagged {
        parse = keep;
        es_bytes.clear();
    }
    let r = c.k.mpeg.rings.get_mut(&rb).unwrap();
    r.a_base = Some(base);
    r.a_samples += 2048;
    r.atrac_read = keep;
    r.a_parse = Some(parse);
    r.a_es = es_bytes;
    r.a_resyncs += lagged as u32;
    if let Some(m) = c.k.mpeg.handles.get_mut(&h) {
        m.atrac_au = unit;
    }
    c.ret(0);
}

/// The size of the sound unit at the start of `es` (header and frame) from its config word,
/// if it starts with the sync word.
fn unit_size(es: &[u8]) -> Option<usize> {
    if es.len() < 4 || es[0..2] != [0x0F, 0xD0] {
        return None;
    }
    let k = (u16::from_be_bytes([es[2], es[3]]) & 0x3FF) as usize;
    Some(8 + 8 * k + 8)
}

/// Removes and returns the first whole sound unit of `es`, skipping bytes before a sync word.
fn take_unit(es: &mut Vec<u8>) -> Option<Vec<u8>> {
    let start = es.windows(2).position(|w| w == [0x0F, 0xD0])?;
    es.drain(..start);
    let n = unit_size(es)?;
    (es.len() >= n).then(|| es.drain(..n).collect())
}

/// SceMpegAvcMode: -1, the pixel format (0 5650, 1 5551, 2 4444, 3 8888).
fn sceMpegAvcDecodeMode(c: &mut Ctx) {
    let (h, mode) = (handle(c, c.arg(0)), c.arg(1));
    let fmt = c.mem.read32(mode + 4);
    if fmt > 3 {
        return c.ret(INVALID_VALUE);
    }
    if let Some(m) = c.k.mpeg.handles.get_mut(&h) {
        m.pixel_format = fmt;
    }
    c.ret(0);
}

/// Decodes the last AU into a 272-line frame at `*buf`, `width` pixels a line, in the handle's
/// pixel format (black when there is no picture); `*init` = 1, a frame was output.
fn sceMpegAvcDecode(c: &mut Ctx) {
    let (h, width, buf, init) = (handle(c, c.arg(0)), c.arg(2), c.arg(3), c.arg(4));
    let fmt = c.k.mpeg.handles.get(&h).map_or(3, |m| m.pixel_format);
    let bpp = if fmt == 3 { 4 } else { 2 };
    let dst = c.mem.read32(buf);
    let stride = width.min(1024) as usize;
    let pic = c.k.mpeg.handles.get_mut(&h).and_then(|m| {
        let au = std::mem::take(&mut m.au);
        m.avc.decode(&au)
    });
    match pic {
        Some((w, ht, y, u, v)) => {
            let mut out = vec![0u8; stride * 272 * bpp as usize];
            for row in 0..ht.min(272) {
                for col in 0..w.min(stride) {
                    let (ci, yi) = ((row / 2) * (w / 2) + col / 2, row * w + col);
                    let p = pack(fmt, rgb(y[yi], u[ci], v[ci]));
                    let o = (row * stride + col) * bpp as usize;
                    out[o..o + bpp as usize].copy_from_slice(&p.to_le_bytes()[..bpp as usize]);
                }
            }
            c.mem.write_bytes(dst, &out);
        }
        None => {
            c.mem.fill(dst, 0, stride * 272 * bpp as usize);
        }
    }
    if init != 0 {
        c.mem.write32(init, 1);
    }
    c.ret(0);
}

// The YCbCr path (Patapon's movies): the game sizes and initialises its own picture buffers,
// decodes into them, then converts a rectangle into its frame buffer with sceMpegAvcCsc. Only
// these calls read the buffers, so their layout is Kumquat's own: a 16-byte header (width,
// height) and the 4:2:0 planes Y, Cb, Cr. Arguments as Patapon's movie code passes them.

const YCBCR_HEADER: u32 = 16;

fn ycbcr_size(w: u32, h: u32) -> u32 {
    YCBCR_HEADER + w * h + 2 * (w / 2) * (h / 2)
}

/// (mpeg, mode, width, height, *size).
fn sceMpegAvcQueryYCbCrSize(c: &mut Ctx) {
    let (w, h, out) = (c.arg(2), c.arg(3), c.arg(4));
    if w == 0 || h == 0 || w > 1024 || h > 1024 || out == 0 {
        return c.ret(INVALID_VALUE);
    }
    c.mem.write32(out, ycbcr_size(w, h));
    c.ret(0);
}

/// (mpeg, mode, width, height, buffer): a black picture of that size.
fn sceMpegAvcInitYCbCr(c: &mut Ctx) {
    let (w, h, buf) = (c.arg(2), c.arg(3), c.arg(4));
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return c.ret(INVALID_VALUE);
    }
    c.mem.write32(buf, w);
    c.mem.write32(buf + 4, h);
    let luma = w * h;
    c.mem.fill(buf + YCBCR_HEADER, 16, luma as usize);
    c.mem.fill(buf + YCBCR_HEADER + luma, 128, (ycbcr_size(w, h) - YCBCR_HEADER - luma) as usize);
    c.ret(0);
}

/// (mpeg, au, *buffer, *got): decodes the last AU into the picture buffer `*buffer`; `*got` is
/// 1 when a picture came out (0 while the decoder holds it, or without the `avc` feature).
fn sceMpegAvcDecodeYCbCr(c: &mut Ctx) {
    let (h, bufp, got) = (handle(c, c.arg(0)), c.arg(2), c.arg(3));
    let buf = c.mem.read32(bufp);
    let pic = c.k.mpeg.handles.get_mut(&h).and_then(|m| {
        let au = std::mem::take(&mut m.au);
        m.avc.decode(&au)
    });
    let out = match pic {
        Some((w, ht, y, u, v)) if buf != 0 => {
            let (bw, bh) = (c.mem.read32(buf) as usize, c.mem.read32(buf + 4) as usize);
            let (w, ht) = (w.min(bw), ht.min(bh));
            let mut planes = vec![16u8; bw * bh];
            planes.extend(std::iter::repeat_n(128u8, 2 * (bw / 2) * (bh / 2)));
            let (cy, cb) = (bw * bh, bw * bh + (bw / 2) * (bh / 2));
            for row in 0..ht {
                planes[row * bw..row * bw + w].copy_from_slice(&y[row * w..row * w + w]);
            }
            for row in 0..ht / 2 {
                for col in 0..w / 2 {
                    let s = row * (w / 2) + col;
                    planes[cy + row * (bw / 2) + col] = u[s];
                    planes[cb + row * (bw / 2) + col] = v[s];
                }
            }
            c.mem.write_bytes(buf + YCBCR_HEADER, &planes);
            1
        }
        _ => 0,
    };
    if got != 0 {
        c.mem.write32(got, out);
    }
    c.ret(0);
}

/// (mpeg, *buffer, *status): nothing is held back, so no last picture comes out.
fn sceMpegAvcDecodeStopYCbCr(c: &mut Ctx) {
    let status = c.arg(2);
    if status != 0 {
        c.mem.write32(status, 0);
    }
    c.ret(0);
}

/// (mpeg, buffer, range {x, y, w, h}, frame width, dest): converts that rectangle of the picture
/// into the frame at `dest` (`frame width` pixels a line) in the handle's pixel format.
fn sceMpegAvcCsc(c: &mut Ctx) {
    let (h, buf, range, stride, dst) = (handle(c, c.arg(0)), c.arg(1), c.arg(2), c.arg(3), c.arg(4));
    let fmt = c.k.mpeg.handles.get(&h).map_or(3, |m| m.pixel_format);
    let bpp = if fmt == 3 { 4 } else { 2 };
    let (bw, bh) = (c.mem.read32(buf) as usize, c.mem.read32(buf + 4) as usize);
    let [x, y, w, ht] = [0, 4, 8, 12].map(|o| c.mem.read32(range + o) as usize);
    let stride = stride.min(1024) as usize;
    if bw == 0 || bh == 0 || bw > 1024 || bh > 1024 || stride == 0 {
        return c.ret(INVALID_VALUE);
    }
    let (w, ht) = (w.min(bw.saturating_sub(x)).min(stride), ht.min(bh.saturating_sub(y)));
    let planes = c.mem.read_bytes(buf + YCBCR_HEADER, bw * bh + 2 * (bw / 2) * (bh / 2));
    let (cy, cb) = (bw * bh, bw * bh + (bw / 2) * (bh / 2));
    let mut out = vec![0u8; w * bpp];
    for row in 0..ht {
        let (sy, ry) = (y + row, (y + row) / 2);
        for col in 0..w {
            let sx = x + col;
            let ci = ry * (bw / 2) + sx / 2;
            let p = pack(fmt, rgb(planes[sy * bw + sx], planes[cy + ci], planes[cb + ci]));
            out[col * bpp..col * bpp + bpp].copy_from_slice(&p.to_le_bytes()[..bpp]);
        }
        c.mem.write_bytes(dst + (row * stride * bpp) as u32, &out);
    }
    c.ret(0);
}

fn sceMpegAvcDecodeStop(c: &mut Ctx) {
    let status = c.arg(3);
    if status != 0 {
        c.mem.write32(status, 0);
    }
    c.ret(0);
}

fn sceMpegAvcDecodeFlush(c: &mut Ctx) {
    c.ret(0);
}

/// Decodes the last Atrac AU into 2048 stereo s16 samples at `buf` (mono on both sides; silence
/// without a unit, or when it fails).
fn sceMpegAtracDecode(c: &mut Ctx) {
    let (h, buf) = (handle(c, c.arg(0)), c.arg(2));
    let mut out = vec![0i16; 4096];
    if let Some(m) = c.k.mpeg.handles.get_mut(&h)
        && let Some(n) = unit_size(&m.atrac_au)
        && m.atrac_au.len() == n
    {
        let ch = if (m.atrac_au[2] >> 2) & 7 == 1 { 1 } else { 2 };
        let dec = match &mut m.atrac_dec {
            Some(d) if d.channels() == ch => d,
            d => d.insert(atrac3plus::Decoder::new(ch)),
        };
        let mut pcm = vec![0i16; 2048 * ch];
        if dec.decode(&m.atrac_au[8..], &mut pcm).is_err() {
            m.atrac_errors += 1;
        }
        if ch == 1 {
            out = pcm.iter().flat_map(|&s| [s, s]).collect();
        } else {
            out = pcm;
        }
    }
    let bytes: Vec<u8> = out.iter().flat_map(|s| s.to_le_bytes()).collect();
    c.mem.write_bytes(buf, &bytes);
    c.ret(0);
}

fn sceMpegChangeGetAuMode(c: &mut Ctx) {
    c.ret(0);
}

fn sceMpegChangeGetAvcAuMode(c: &mut Ctx) {
    c.ret(0);
}

#[cfg(test)]
mod tests {
    #[test]
    fn pts_decoding() {
        // PTS 0x1_2345_6789 in the 5-byte marker layout ('0010' prefix, marker bits set).
        let pts: u64 = 0x1_2345_6789;
        let enc = [
            0x21 | (((pts >> 30) & 7) << 1) as u8,
            (pts >> 22) as u8,
            (((pts >> 15) & 0x7F) << 1) as u8 | 1,
            (pts >> 7) as u8,
            ((pts & 0x7F) << 1) as u8 | 1,
        ];
        let q = |k: usize| enc[k] as u64;
        let back = ((q(0) >> 1) & 7) << 30 | q(1) << 22 | (q(2) >> 1) << 15 | q(3) << 7 | q(4) >> 1;
        assert_eq!(back, pts);
    }
}

#[cfg(test)]
mod atrac_tests {
    use super::*;

    #[test]
    fn sound_units_split_from_the_stream() {
        // Two units of config 0x2845 (560-byte frames: 568 bytes each) after 3 stray bytes,
        // then half of a third.
        let unit = |b: u8| {
            let mut u = vec![0x0F, 0xD0, 0x28, 0x45, 0, 0, 0, 0];
            u.resize(568, b);
            u
        };
        let mut es = vec![1, 2, 3];
        es.extend(unit(0xA1));
        es.extend(unit(0xB2));
        es.extend(&unit(0xC3)[..300]);
        assert_eq!(take_unit(&mut es), Some(unit(0xA1)));
        assert_eq!(take_unit(&mut es), Some(unit(0xB2)));
        assert_eq!(take_unit(&mut es), None);
        assert_eq!(es.len(), 300, "the partial unit waits for the rest");
        assert_eq!(unit_size(&[0x0F, 0xD0, 0x24, 0x2E]), Some(384));
    }
}

#[cfg(test)]
mod pixel_tests {
    use super::*;

    #[test]
    fn bt601_limited_range_to_rgb() {
        assert_eq!(rgb(16, 128, 128), [0, 0, 0]);
        assert_eq!(rgb(235, 128, 128), [255, 255, 255]);
        // 75% red, green and blue bars (BT.601 limited-range codes).
        let close = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 2);
        assert!(close(rgb(65, 100, 212), [191, 0, 0]), "{:?}", rgb(65, 100, 212));
        assert!(close(rgb(112, 72, 58), [0, 191, 0]), "{:?}", rgb(112, 72, 58));
        assert!(close(rgb(35, 212, 114), [0, 0, 191]), "{:?}", rgb(35, 212, 114));
    }

    #[test]
    fn pixel_formats_pack_rgb() {
        let c = [0xF8, 0xFC, 0xF0];
        assert_eq!(pack(3, c), 0xFFF0_FCF8);
        assert_eq!(pack(0, c), 0x1F | 0x3F << 5 | 0x1E << 11);
        assert_eq!(pack(1, c), 0x1F | 0x1F << 5 | 0x1E << 10 | 1 << 15);
        assert_eq!(pack(2, c), 0xF | 0xF << 4 | 0xF << 8 | 0xF << 12);
    }
}
