//! sceDisplay (the framebuffer the LCD shows, vblank waits) and the sceGe_user calls that need
//! no GE (the eDRAM's address and size). The picture is 480x272; the framebuffer is in VRAM (or
//! RAM) with a stride of `bufwidth` pixels in one of four formats: 0 = RGB565, 1 = RGBA5551,
//! 2 = RGBA4444, 3 = RGBA8888, red in the low bits.
#![allow(non_snake_case)]

use super::errors::*;
use super::thread::{Wait, wait_until};
use super::{Ctx, Library};
use crate::func;
use crate::mem::Memory;

pub const WIDTH: usize = 480;
pub const HEIGHT: usize = 272;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct FrameBuf {
    pub addr: u32,
    pub stride: u32,
    pub format: u32,
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Display {
    pub mode: u32,
    pub width: u32,
    pub height: u32,
    pub fb: FrameBuf,
    /// A framebuffer set for the next vblank (PSP_DISPLAY_SETBUF_NEXTFRAME).
    pub pending: Option<FrameBuf>,
}

impl Display {
    pub fn vblank(&mut self, _mem: &mut Memory) {
        if let Some(fb) = self.pending.take() {
            self.fb = fb;
        }
    }

    /// The picture as RGBA8, 480x272 (black when no framebuffer is set).
    pub fn picture(&self, mem: &Memory) -> Vec<u8> {
        let mut out = vec![0u8; WIDTH * HEIGHT * 4];
        for px in out.as_chunks_mut::<4>().0 {
            px[3] = 0xFF;
        }
        let fb = self.fb;
        if fb.addr == 0 || fb.stride == 0 {
            return out;
        }
        let bpp = if fb.format == 3 { 4 } else { 2 };
        let Some(src) = mem.slice(fb.addr) else { return out };
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let o = (y * fb.stride as usize + x) * bpp;
                if o + bpp > src.len() {
                    return out;
                }
                let (r, g, b) = match fb.format {
                    3 => (src[o], src[o + 1], src[o + 2]),
                    f => {
                        let v = u16::from_le_bytes([src[o], src[o + 1]]) as u32;
                        let c5 = |v: u32| ((v << 3) | (v >> 2)) as u8;
                        match f {
                            0 => (c5(v & 31), (((v >> 5) & 63) << 2 | ((v >> 5) & 63) >> 4) as u8, c5((v >> 11) & 31)),
                            1 => (c5(v & 31), c5((v >> 5) & 31), c5((v >> 10) & 31)),
                            _ => (((v & 15) * 17) as u8, (((v >> 4) & 15) * 17) as u8, (((v >> 8) & 15) * 17) as u8),
                        }
                    }
                };
                let d = (y * WIDTH + x) * 4;
                out[d] = r;
                out[d + 1] = g;
                out[d + 2] = b;
            }
        }
        out
    }
}

pub static DISPLAY: Library = Library {
    name: "sceDisplay",
    funcs: &[
        func!(sceDisplaySetMode, 3),
        func!(sceDisplayGetMode, 3),
        func!(sceDisplaySetFrameBuf, 4),
        func!(sceDisplayGetFrameBuf, 4),
        func!(sceDisplayWaitVblankStart, 0),
        func!(sceDisplayWaitVblankStartCB, 0),
        func!(sceDisplayWaitVblank, 0),
        func!(sceDisplayWaitVblankCB, 0),
        func!(sceDisplayGetVcount, 0),
        func!(sceDisplayGetCurrentHcount, 0),
        func!(sceDisplayGetAccumulatedHcount, 0),
        func!(sceDisplayIsVblank, 0),
        func!(sceDisplayGetFramePerSec, 0),
    ],
};

/// The refresh rate, as a float in $f0: the NTSC rate, 60 / 1.001 Hz.
fn sceDisplayGetFramePerSec(c: &mut Ctx) {
    c.cpu.fpu.f[0] = (60.0f32 / 1.001).to_bits();
    c.ret(0);
}

fn sceDisplaySetMode(c: &mut Ctx) {
    let (mode, w, h) = (c.arg(0), c.arg(1), c.arg(2));
    if mode != 0 || w == 0 || h == 0 || w > 480 || h > 272 {
        return c.ret(INVALID_MODE);
    }
    let d = &mut c.k.display;
    (d.mode, d.width, d.height) = (mode, w, h);
    c.ret(0);
}

fn sceDisplayGetMode(c: &mut Ctx) {
    let d = c.k.display.clone();
    for (i, v) in [d.mode, d.width, d.height].into_iter().enumerate() {
        let p = c.arg(i);
        if p != 0 {
            c.mem.write32(p, v);
        }
    }
    c.ret(0);
}

fn sceDisplaySetFrameBuf(c: &mut Ctx) {
    let (addr, stride, format, sync) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    if format > 3 {
        return c.ret(INVALID_FORMAT);
    }
    if addr != 0 && (stride < 512 || stride % 64 != 0) {
        return c.ret(INVALID_SIZE);
    }
    let fb = FrameBuf { addr, stride, format };
    if sync == 1 {
        c.k.display.pending = Some(fb);
    } else {
        c.k.display.fb = fb;
        c.k.display.pending = None;
    }
    c.ret(0);
}

fn sceDisplayGetFrameBuf(c: &mut Ctx) {
    let d = &c.k.display;
    let fb = if c.arg(3) == 1 { d.pending.unwrap_or(d.fb) } else { d.fb };
    for (i, v) in [fb.addr, fb.stride, fb.format].into_iter().enumerate() {
        let p = c.arg(i);
        if p != 0 {
            c.mem.write32(p, v);
        }
    }
    c.ret(0);
}

fn wait_vblank(c: &mut Ctx) {
    c.ret(0);
    wait_until(c, Wait::Vblank, None, 0);
}

fn sceDisplayWaitVblankStart(c: &mut Ctx) {
    wait_vblank(c)
}

fn sceDisplayWaitVblankStartCB(c: &mut Ctx) {
    wait_vblank(c)
}

fn sceDisplayWaitVblank(c: &mut Ctx) {
    wait_vblank(c)
}

fn sceDisplayWaitVblankCB(c: &mut Ctx) {
    wait_vblank(c)
}

fn sceDisplayGetVcount(c: &mut Ctx) {
    let v = c.k.vblanks as u32;
    c.ret(v);
}

/// Lines in a frame: 272 shown and 14 of blanking, one VBLANK_PS apart.
const LINES: u64 = 286;

/// Lines since boot.
fn hcount(c: &Ctx) -> u64 {
    c.k.now / (super::VBLANK_PS / LINES)
}

fn sceDisplayGetCurrentHcount(c: &mut Ctx) {
    let v = (hcount(c) % LINES) as u32;
    c.ret(v);
}

fn sceDisplayGetAccumulatedHcount(c: &mut Ctx) {
    let v = hcount(c) as u32;
    c.ret(v);
}

fn sceDisplayIsVblank(c: &mut Ctx) {
    c.ret(0);
}
