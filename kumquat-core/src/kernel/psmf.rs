//! scePsmf: reads a PSMF movie's header for the game (the stream list, the video size). The
//! layout comes from docs/spec/psmf-audio.md §1 (magic, version, data offset at 0x08) and from hex
//! dumps of Patapon's movie header (2026-10-14): a big-endian u16 stream count at 0x80, then a
//! 16-byte entry per stream from 0x82, starting with the stream id and the private sub-stream id;
//! a video entry's bytes 12 and 13 are its width and height in 16-pixel units. The calls' results
//! follow how Patapon's movie code uses them (SetPsmf 0, a version >= 0, stream counts, the type
//! and channel, width/height at +0/+4). The game's psmf object is opaque here: Kumquat keeps the
//! parsed header by the object's address and writes nothing into it.
#![allow(non_snake_case)]

use std::collections::BTreeMap;

use super::{Ctx, Library};
use crate::func;

/// sceMpeg's INVALID_VALUE (docs/CLEAN-ROOM.md, uofw lib_mpeg.h), for a bad header or stream.
const INVALID_VALUE: u32 = 0x8061_01FE;
const STREAM_COUNT: u32 = 0x80;
const STREAMS: u32 = 0x82;
const ENTRY: u32 = 16;

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Psmf {
    pub version: u32,
    /// (stream id, sub-stream id, width, height) per stream.
    pub streams: Vec<(u8, u8, u32, u32)>,
    pub current: Option<usize>,
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Psmfs {
    pub by_addr: BTreeMap<u32, Psmf>,
}

pub static PSMF: Library = Library {
    name: "scePsmf",
    funcs: &[
        func!(scePsmfSetPsmf, 2),
        func!(scePsmfGetPsmfVersion, 1),
        func!(scePsmfGetNumberOfStreams, 1),
        func!(scePsmfGetNumberOfSpecificStreams, 2),
        func!(scePsmfSpecifyStream, 2),
        func!(scePsmfGetCurrentStreamType, 3),
        func!(scePsmfGetVideoInfo, 2),
    ],
};

/// The stream type sceMpegRegistStream takes: 0 AVC (0xE0-0xEF), 1 Atrac3+ (private stream 1,
/// sub-ids 0x00-0x0F), 2 PCM (private stream 1, 0x10-0x1F), 3 anything else.
fn stream_type(id: u8, sub: u8) -> u32 {
    match (id, sub) {
        (0xE0..=0xEF, _) => 0,
        (0xBD, 0x00..=0x0F) => 1,
        (0xBD, 0x10..=0x1F) => 2,
        _ => 3,
    }
}

/// The stream's channel: the low nibble of its id (video) or sub-id (private stream 1).
fn channel(id: u8, sub: u8) -> u32 {
    if id == 0xBD { (sub & 0x0F) as u32 } else { (id & 0x0F) as u32 }
}

fn psmf<'a>(c: &'a mut Ctx, p: u32) -> Option<&'a mut Psmf> {
    c.k.psmf.by_addr.get_mut(&p)
}

fn scePsmfSetPsmf(c: &mut Ctx) {
    let (p, buf) = (c.arg(0), c.arg(1));
    if c.mem.read32(buf) != u32::from_le_bytes(*b"PSMF") {
        return c.ret(INVALID_VALUE);
    }
    let head = c.mem.read_bytes(buf, STREAMS as usize);
    let version = std::str::from_utf8(&head[4..8]).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let n = u16::from_be_bytes([head[STREAM_COUNT as usize], head[STREAM_COUNT as usize + 1]]) as u32;
    let table = c.mem.read_bytes(buf + STREAMS, (n * ENTRY) as usize);
    let streams = table.chunks_exact(ENTRY as usize).map(|e| (e[0], e[1], e[12] as u32 * 16, e[13] as u32 * 16)).collect();
    c.k.psmf.by_addr.insert(p, Psmf { version, streams, current: None });
    c.ret(0);
}

fn scePsmfGetPsmfVersion(c: &mut Ctx) {
    let p = c.arg(0);
    match psmf(c, p) {
        Some(m) => {
            let v = m.version;
            c.ret(v)
        }
        None => c.ret(INVALID_VALUE),
    }
}

fn scePsmfGetNumberOfStreams(c: &mut Ctx) {
    let p = c.arg(0);
    match psmf(c, p) {
        Some(m) => {
            let n = m.streams.len() as u32;
            c.ret(n)
        }
        None => c.ret(INVALID_VALUE),
    }
}

fn scePsmfGetNumberOfSpecificStreams(c: &mut Ctx) {
    let (p, ty) = (c.arg(0), c.arg(1));
    match psmf(c, p) {
        Some(m) => {
            let n = m.streams.iter().filter(|s| stream_type(s.0, s.1) == ty).count() as u32;
            c.ret(n)
        }
        None => c.ret(INVALID_VALUE),
    }
}

fn scePsmfSpecifyStream(c: &mut Ctx) {
    let (p, i) = (c.arg(0), c.arg(1) as usize);
    match psmf(c, p) {
        Some(m) if i < m.streams.len() => {
            m.current = Some(i);
            c.ret(0)
        }
        _ => c.ret(INVALID_VALUE),
    }
}

/// (psmf, *type, *channel) for the specified stream.
fn scePsmfGetCurrentStreamType(c: &mut Ctx) {
    let (p, ty, ch) = (c.arg(0), c.arg(1), c.arg(2));
    let Some(&(id, sub, ..)) = psmf(c, p).and_then(|m| m.current.map(|i| &m.streams[i])) else { return c.ret(INVALID_VALUE) };
    c.mem.write32(ty, stream_type(id, sub));
    c.mem.write32(ch, channel(id, sub));
    c.ret(0);
}

/// (psmf, *info): the specified video stream's width (+0) and height (+4).
fn scePsmfGetVideoInfo(c: &mut Ctx) {
    let (p, info) = (c.arg(0), c.arg(1));
    let Some(&(id, sub, w, h)) = psmf(c, p).and_then(|m| m.current.map(|i| &m.streams[i])) else { return c.ret(INVALID_VALUE) };
    if stream_type(id, sub) != 0 {
        return c.ret(INVALID_VALUE);
    }
    c.mem.write32(info, w);
    c.mem.write32(info + 4, h);
    c.ret(0);
}

#[cfg(test)]
mod tests {
    use super::super::Kernel;
    use crate::cpu::Cpu;
    use crate::mem::Memory;

    /// The stream table of Patapon's intro movie header (video 480x272, one Atrac3+ stream).
    #[test]
    fn patapon_header() {
        let (mut k, mut cpu, mut mem) = (Kernel::new(), Cpu::default(), Memory::new());
        let (p, buf, ty, info) = (0x0880_0000, 0x0880_0100, 0x0880_0040, 0x0880_0080);
        let mut head = vec![0u8; 0xA2];
        head[..8].copy_from_slice(b"PSMF0014");
        head[0x80..0xA2].copy_from_slice(&[
            0x00, 0x02, 0xE0, 0x00, 0x20, 0xFB, 0, 0, 0, 0, 0, 0, 0, 0, 0x1E, 0x11, 0, 0, //
            0xBD, 0x00, 0x20, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0x02,
        ]);
        mem.write_bytes(buf, &head);
        let (c, m) = (&mut cpu, &mut mem);
        let mut call = |f: &str, a: &[u32]| k.call(c, m, f, a);
        assert_eq!(call("scePsmfSetPsmf", &[p, buf]), 0);
        assert_eq!(call("scePsmfGetPsmfVersion", &[p]), 14);
        assert_eq!(call("scePsmfGetNumberOfStreams", &[p]), 2);
        assert_eq!([0, 1, 2, 3].map(|t| call("scePsmfGetNumberOfSpecificStreams", &[p, t])), [1, 1, 0, 0]);
        assert_eq!(call("scePsmfSpecifyStream", &[p, 0]), 0);
        assert_eq!(call("scePsmfGetVideoInfo", &[p, info]), 0);
        assert_eq!(call("scePsmfSpecifyStream", &[p, 1]), 0);
        assert_eq!(call("scePsmfGetCurrentStreamType", &[p, ty, ty + 4]), 0);
        assert_eq!(call("scePsmfGetVideoInfo", &[p, info + 8]), super::INVALID_VALUE);
        assert_eq!(call("scePsmfSpecifyStream", &[p, 2]), super::INVALID_VALUE);
        assert_eq!([mem.read32(info), mem.read32(info + 4)], [480, 272]);
        assert_eq!([mem.read32(ty), mem.read32(ty + 4)], [1, 0]);
    }
}
