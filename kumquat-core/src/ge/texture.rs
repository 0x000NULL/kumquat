//! Texture fetch and filtering. Formats (pspgu.h GU_PSM_*): 0-3 direct colour (5650, 5551, 4444,
//! 8888), 4-7 indexed (4, 8, 16, 32 bits) through the CLUT, 8-10 DXT1/3/5. A swizzled texture
//! (TEX_MODE bit 0) is stored as 16-byte x 8-row blocks, block after block along each band of 8
//! rows. Level 0 only for now: mipmaps are M3.

use super::vertex::color;
use super::{Ge, cmd};
use crate::mem::Memory;

#[derive(Clone, Copy, Debug)]
pub struct Texture {
    pub addr: u32,
    /// Buffer width in texels.
    pub bufw: u32,
    pub w: u32,
    pub h: u32,
    pub format: u32,
    pub swizzled: bool,
    pub clamp_u: bool,
    pub clamp_v: bool,
    pub linear_min: bool,
    pub linear_mag: bool,
    /// CLUT format (0-3), shift, mask and start (in 16-entry units).
    pub clut_fmt: u32,
    pub clut_shift: u32,
    pub clut_mask: u32,
    pub clut_start: u32,
}

impl Texture {
    pub fn from_ge(ge: &Ge) -> Texture {
        let size = ge.reg(cmd::TEX_SIZE0);
        let bufw_reg = ge.reg(cmd::TEX_BUFW0);
        let clut = ge.reg(cmd::CLUT_FORMAT);
        let filter = ge.reg(cmd::TEX_FILTER);
        let wrap = ge.reg(cmd::TEX_WRAP);
        Texture {
            addr: (ge.reg(cmd::TEX_ADDR0) & 0xFF_FFF0) | ((bufw_reg << 8) & 0x0F00_0000),
            bufw: (bufw_reg & 0x7FF).max(1),
            w: 1 << (size & 0xF).min(10),
            h: 1 << ((size >> 8) & 0xF).min(10),
            format: ge.reg(cmd::TEX_FORMAT) & 0xF,
            swizzled: ge.reg(cmd::TEX_MODE) & 1 != 0,
            clamp_u: wrap & 1 != 0,
            clamp_v: (wrap >> 8) & 1 != 0,
            // Mipmap filters use their base filter on level 0.
            linear_min: filter & 1 != 0,
            linear_mag: (filter >> 8) & 1 != 0,
            clut_fmt: clut & 3,
            clut_shift: (clut >> 2) & 0x1F,
            clut_mask: (clut >> 8) & 0xFF,
            clut_start: (clut >> 16) & 0x1F,
        }
    }

    fn bits(&self) -> u32 {
        match self.format {
            0..=2 | 6 => 16,
            3 | 7 => 32,
            4 => 4,
            5 => 8,
            _ => 4,
        }
    }

    /// The byte address of texel (x, y) for formats of at least 8 bits, or of its byte for T4.
    #[inline]
    fn texel_addr(&self, x: u32, y: u32) -> u32 {
        let bits = self.bits();
        let bx = x * bits / 8;
        if !self.swizzled {
            return self.addr + y * (self.bufw * bits / 8) + bx;
        }
        let row_bytes = (self.bufw * bits / 8).max(16);
        let blocks_per_row = row_bytes / 16;
        let block = (y / 8) * blocks_per_row + bx / 16;
        self.addr + block * 128 + (y % 8) * 16 + (bx % 16)
    }

    fn clut_color(&self, ge: &Ge, index: u32) -> [u8; 4] {
        let i = ((index >> self.clut_shift) & self.clut_mask) | (self.clut_start << 4);
        let c = if self.clut_fmt == 3 {
            let o = (i as usize * 4) & 0x3FF;
            u32::from_le_bytes([ge.clut[o], ge.clut[o + 1], ge.clut[o + 2], ge.clut[o + 3]])
        } else {
            let o = (i as usize * 2) & 0x3FF;
            u16::from_le_bytes([ge.clut[o], ge.clut[o + 1]]) as u32
        };
        to_u8(color(4 + self.clut_fmt, c))
    }

    /// The texel at integer (x, y), already wrapped or clamped.
    pub fn fetch(&self, ge: &Ge, mem: &Memory, x: u32, y: u32) -> [u8; 4] {
        match self.format {
            0..=2 => to_u8(color(4 + self.format, mem.peek16(self.texel_addr(x, y)) as u32)),
            3 => mem.peek32(self.texel_addr(x, y)).to_le_bytes(),
            4 => {
                let b = mem.peek8(self.texel_addr(x, y)) as u32;
                self.clut_color(ge, if x & 1 != 0 { b >> 4 } else { b & 0xF })
            }
            5 => self.clut_color(ge, mem.peek8(self.texel_addr(x, y)) as u32),
            6 => self.clut_color(ge, mem.peek16(self.texel_addr(x, y)) as u32),
            7 => self.clut_color(ge, mem.peek32(self.texel_addr(x, y))),
            8..=10 => self.dxt(mem, x, y),
            _ => [255, 0, 255, 255],
        }
    }

    /// DXT1/3/5: 4x4 blocks in rows of bufw / 4 blocks. The PSP's block layout puts the colour
    /// part first (two RGB565 colours after the 32 index bits), then the alpha part for DXT3/5.
    fn dxt(&self, mem: &Memory, x: u32, y: u32) -> [u8; 4] {
        let block_bytes = if self.format == 8 { 8 } else { 16 };
        let blocks_per_row = self.bufw.div_ceil(4);
        let b = self.addr + ((y / 4) * blocks_per_row + x / 4) * block_bytes;
        let (px, py) = (x % 4, y % 4);
        let indices = mem.peek32(b);
        let c0 = mem.peek16(b + 4) as u32;
        let c1 = mem.peek16(b + 6) as u32;
        let rgb = |c: u32| {
            let c = color(4, c);
            [c[0] as u32, c[1] as u32, c[2] as u32]
        };
        let (a0, a1) = (rgb(c0), rgb(c1));
        let sel = (indices >> (2 * (py * 4 + px))) & 3;
        let mix = |p: u32, q: u32, num: u32, den: u32| (p * (den - num) + q * num) / den;
        let mut transparent = false;
        let c = match sel {
            0 => a0,
            1 => a1,
            2 if self.format != 8 || c0 > c1 => [0, 1, 2].map(|i| mix(a0[i], a1[i], 1, 3)),
            3 if self.format != 8 || c0 > c1 => [0, 1, 2].map(|i| mix(a0[i], a1[i], 2, 3)),
            2 => [0, 1, 2].map(|i| (a0[i] + a1[i]) / 2),
            _ => {
                transparent = true;
                [0, 0, 0]
            }
        };
        let alpha = match self.format {
            8 => {
                if transparent {
                    0
                } else {
                    255
                }
            }
            9 => {
                let bits = mem.peek32(b + 8) as u64 | ((mem.peek32(b + 12) as u64) << 32);
                (((bits >> (4 * (py * 4 + px))) & 0xF) * 17) as u32
            }
            _ => {
                let bits = mem.peek32(b + 8) as u64 | ((mem.peek32(b + 12) as u64) << 32);
                let (al0, al1) = ((bits & 0xFF) as u32, ((bits >> 8) & 0xFF) as u32);
                let k = ((bits >> (16 + 3 * (py * 4 + px))) & 7) as u32;
                match k {
                    0 => al0,
                    1 => al1,
                    _ if al0 > al1 => (al0 * (8 - k) + al1 * (k - 1)) / 7,
                    6 => 0,
                    7 => 255,
                    _ => (al0 * (6 - k) + al1 * (k - 1)) / 5,
                }
            }
        };
        [c[0] as u8, c[1] as u8, c[2] as u8, alpha as u8]
    }

    #[inline]
    fn wrap(v: i32, size: u32, clamp: bool) -> u32 {
        if clamp { v.clamp(0, size as i32 - 1) as u32 } else { (v as u32) & (size - 1) }
    }

    /// Samples at texel coordinates (u, v): nearest, or bilinear between the four nearest
    /// texel centres.
    pub fn sample(&self, ge: &Ge, mem: &Memory, u: f32, v: f32, linear: bool) -> [u8; 4] {
        if !linear {
            let x = Self::wrap(u.floor() as i32, self.w, self.clamp_u);
            let y = Self::wrap(v.floor() as i32, self.h, self.clamp_v);
            return self.fetch(ge, mem, x, y);
        }
        let (fu, fv) = (u - 0.5, v - 0.5);
        let (x0, y0) = (fu.floor() as i32, fv.floor() as i32);
        let (ax, ay) = (fu - x0 as f32, fv - y0 as f32);
        let xs = [Self::wrap(x0, self.w, self.clamp_u), Self::wrap(x0 + 1, self.w, self.clamp_u)];
        let ys = [Self::wrap(y0, self.h, self.clamp_v), Self::wrap(y0 + 1, self.h, self.clamp_v)];
        let t = [
            self.fetch(ge, mem, xs[0], ys[0]),
            self.fetch(ge, mem, xs[1], ys[0]),
            self.fetch(ge, mem, xs[0], ys[1]),
            self.fetch(ge, mem, xs[1], ys[1]),
        ];
        let mut out = [0u8; 4];
        for (i, o) in out.iter_mut().enumerate() {
            let top = t[0][i] as f32 * (1.0 - ax) + t[1][i] as f32 * ax;
            let bot = t[2][i] as f32 * (1.0 - ax) + t[3][i] as f32 * ax;
            *o = (top * (1.0 - ay) + bot * ay + 0.5) as u8;
        }
        out
    }
}

#[inline]
fn to_u8(c: [f32; 4]) -> [u8; 4] {
    c.map(|x| x as u8)
}
