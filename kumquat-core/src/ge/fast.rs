//! The fixed-function fast path: a row of pixels at a time, with the primitive's state hoisted
//! and the texel fetch specialised by format and filter. It covers what the titles draw most
//! with (a texture without mipmaps, the texture function, the alpha test, depth,
//! blending, dithering, the write mask) and leaves the rest to `fragment`: clear mode, fog, logic
//! ops, the colour test, stencil, mipmaps, and rows whose framebuffer or depth bytes are not one
//! run of VRAM or overlap a texture in VRAM.
//!
//! Each pixel makes the same reads and writes, in the same order and with the same arithmetic,
//! as `fragment` (sharing its helpers). `Ge::plain` turns the fast path off;
//! `fast_paths_match_the_plain_rasteriser` draws scenes both ways and compares VRAM.

use super::Ge;
use super::raster::{Pipe, blend, fb_mask, pack, test, tex_func, unpack};
use super::texture::{ANY_FORMAT, Texture};
use crate::mem::{Memory, VRAM_BASE, VRAM_SIZE};

/// The fast path's state for one primitive: the texture, if any, and whether it filters
/// linearly (fixed for the primitive, since without mipmaps only its LOD's sign matters).
pub(super) struct Fast {
    tex: Option<(Texture, bool)>,
}

/// One pixel's interpolated attributes: depth, colour, texture coordinates.
pub(super) struct Px {
    pub z: f32,
    pub c: [f32; 4],
    pub u: f32,
    pub v: f32,
}

/// `span`'s format when the primitive is untextured.
const UNTEXTURED: u32 = 0xFE;

impl Ge {
    /// The fast path for a primitive drawn with `p`, if its state is one the fast path covers.
    /// Call it after the primitive has set its LOD.
    pub(super) fn fast(&self, p: &Pipe) -> Option<Fast> {
        if self.plain || p.clear.is_some() || p.fog.is_some() || p.logic.is_some() || p.color_test.is_some() || p.stencil.is_some() {
            return None;
        }
        let tex = match &p.tex {
            None => None,
            Some(t) => {
                if t.format > 7 || (t.min_filter & 4 != 0 && t.max_level > 0) {
                    return None;
                }
                // Texture::sample_lod's choice without mipmaps.
                let lod = t.lod(self.lod, self.lod_w);
                Some((*t, if lod <= 0.0 { t.linear_mag } else { t.min_filter & 1 != 0 }))
            }
        };
        Some(Fast { tex })
    }

    /// Draws pixels x0..x1 of row y, `px(x)` giving each one's attributes. Returns false, having
    /// drawn nothing, when the row's framebuffer or depth bytes are not one run of VRAM, or the
    /// texture is not one run of memory clear of them: the caller draws that row through
    /// `fragment`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fast_span(&mut self, mem: &mut Memory, p: &Pipe, f: &Fast, y: i32, x0: i32, x1: i32, px: impl Fn(i32) -> Px) -> bool {
        if x0 >= x1 {
            return true;
        }
        // A row's bytes from `base`, as a VRAM offset, when they are one run inside one mirror.
        let run = |base: u32, stride: u32, bpp: u32| {
            let first = base + (y as u32 * stride + x0 as u32) * bpp;
            let last = base + (y as u32 * stride + x1 as u32) * bpp - 1;
            let vram = |a: u32| a & 0xFF80_0000 == VRAM_BASE;
            (vram(first) && vram(last) && first / VRAM_SIZE == last / VRAM_SIZE).then_some((first & (VRAM_SIZE - 1)) as usize)
        };
        let bpp = if p.fb_fmt == 3 { 4 } else { 2 };
        let Some(fb) = run(p.fb, p.fb_stride, bpp as u32) else {
            return false;
        };
        let zb_used = p.depth.is_some() || p.depth_write;
        let zb = if zb_used {
            let Some(zb) = run(p.zb, p.zb_stride, 2) else {
                return false;
            };
            zb
        } else {
            0
        };
        let n = match &f.tex {
            None => {
                let row = Row { p, fb, zb, y, x0, x1 };
                span::<UNTEXTURED, false>(&row, None, &[], &self.clut_rgba, &mut mem.vram, &px)
            }
            Some((t, linear)) => {
                // The row's bytes in VRAM: [lo, hi), colour and (if used) depth.
                let n = (x1 - x0) as usize;
                let (lo, hi) = if zb_used { (fb.min(zb), (fb + n * bpp).max(zb + n * 2)) } else { (fb, fb + n * bpp) };
                let Some((src, vram, base)) = mem.ge_split(t.addr, t.source_len(), lo, hi) else {
                    return false;
                };
                let row = Row { p, fb: fb - base, zb: if zb_used { zb - base } else { 0 }, y, x0, x1 };
                let (t, clut) = (Some(t), &*self.clut_rgba);
                match (t.unwrap().format, linear) {
                    (3, false) => span::<3, false>(&row, t, src, clut, vram, &px),
                    (3, true) => span::<3, true>(&row, t, src, clut, vram, &px),
                    (4, false) => span::<4, false>(&row, t, src, clut, vram, &px),
                    (4, true) => span::<4, true>(&row, t, src, clut, vram, &px),
                    (5, false) => span::<5, false>(&row, t, src, clut, vram, &px),
                    (5, true) => span::<5, true>(&row, t, src, clut, vram, &px),
                    (_, false) => span::<ANY_FORMAT, false>(&row, t, src, clut, vram, &px),
                    (_, true) => span::<ANY_FORMAT, true>(&row, t, src, clut, vram, &px),
                }
            }
        };
        self.pixels += n;
        true
    }
}

/// One row's place: the state, the offsets of pixel x0's colour and depth in the slice drawn
/// into, and the run.
struct Row<'a> {
    p: &'a Pipe,
    fb: usize,
    zb: usize,
    y: i32,
    x0: i32,
    x1: i32,
}

/// `fragment` for each pixel of a row (see the module comment), with the texture's format `FMT`
/// (UNTEXTURED, 3, 4, 5 or ANY_FORMAT) and filter `LIN` fixed. Returns the pixels written.
#[inline(always)]
fn span<const FMT: u32, const LIN: bool>(
    r: &Row,
    t: Option<&Texture>,
    src: &[u8],
    clut: &[[u8; 4]; 512],
    vram: &mut [u8],
    px: &impl Fn(i32) -> Px,
) -> u64 {
    let p = r.p;
    let fb32 = p.fb_fmt == 3;
    let bpp = if fb32 { 4 } else { 2 };
    let m = fb_mask(p.fb_fmt, p.mask);
    let mut n = 0;
    for x in r.x0..r.x1 {
        let i = (x - r.x0) as usize;
        let a = px(x);
        let z = a.z.clamp(0.0, 65535.0);
        if !p.through && (z < p.min_z || z > p.max_z) {
            continue;
        }
        let zi = z as u32;
        let mut col = a.c.map(|v| v.clamp(0.0, 255.0) as u32);
        if FMT != UNTEXTURED
            && let Some(t) = t
        {
            let s = t.filter(a.u, a.v, LIN, |x, y| t.texel_in::<FMT>(clut, src, x, y));
            col = tex_func(p.tex_func, col, s.map(|x| x as u32), p.env);
        }
        if let Some((func, r, mask)) = p.alpha_test
            && !test(func, col[3] & mask, r & mask)
        {
            continue;
        }
        let fo = r.fb + i * bpp;
        let dst = unpack(p.fb_fmt, read(vram, fo, fb32));
        let stencil = dst[3];
        let zo = r.zb + i * 2;
        if let Some(func) = p.depth {
            let dz = u16::from_le_bytes([vram[zo], vram[zo + 1]]) as u32;
            if !test(func, zi, dz) {
                continue;
            }
        }
        if p.depth_write {
            vram[zo..zo + 2].copy_from_slice(&(zi as u16).to_le_bytes());
        }
        if let Some((sa, da, op, fa, fb)) = p.blend {
            col = blend(col, dst, sa, da, op, fa, fb);
        }
        if let Some(d) = &p.dither {
            let d = d[((r.y & 3) * 4 + (x & 3)) as usize];
            for c in &mut col[..3] {
                *c = (*c as i32 + d).clamp(0, 255) as u32;
            }
        }
        // The masked bits come from memory as it is now (the depth write may share it).
        let v = pack(p.fb_fmt, [col[0], col[1], col[2], stencil]);
        let v = if m != 0 { (v & !m) | (read(vram, fo, fb32) & m) } else { v };
        if fb32 {
            vram[fo..fo + 4].copy_from_slice(&v.to_le_bytes());
        } else {
            vram[fo..fo + 2].copy_from_slice(&(v as u16).to_le_bytes());
        }
        n += 1;
    }
    n
}

/// The framebuffer value at VRAM offset `o`.
#[inline(always)]
fn read(vram: &[u8], o: usize, fb32: bool) -> u32 {
    if fb32 {
        u32::from_le_bytes([vram[o], vram[o + 1], vram[o + 2], vram[o + 3]])
    } else {
        u16::from_le_bytes([vram[o], vram[o + 1]]) as u32
    }
}
