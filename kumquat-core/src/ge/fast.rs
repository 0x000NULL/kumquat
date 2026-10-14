//! The fixed-function fast path: a row of pixels at a time, with the primitive's state hoisted
//! and the texel fetch specialised by format and filter. It covers what the titles draw most
//! with (a texture without mipmaps, the texture function, the alpha test, depth,
//! blending, dithering, the write mask, stencil) and leaves the rest to `fragment`: clear mode,
//! fog, logic ops, the colour test, mipmaps, and rows whose framebuffer, depth and (in VRAM)
//! texture bytes are not disjoint runs of memory.
//!
//! Each pixel makes the same reads and writes, in the same order and with the same arithmetic,
//! as `fragment` (sharing its helpers). `Ge::plain` turns the fast path off;
//! `fast_paths_match_the_plain_rasteriser` draws scenes both ways and compares VRAM.
//!
//! A large primitive is drawn in row bands on the worker pool (`Ge::threads`, 1 = none): more
//! bands than threads, taken from a shared queue as threads come free, so slow cores take fewer.
//! Bands are disjoint slices of VRAM (rows cannot overlap: every pixel's x is below both
//! strides), each row is drawn exactly as on one thread, and the draw is over before the GE
//! goes on, so the result is the same whatever the thread count.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::Ge;
use super::raster::{Pipe, blend, fb_mask, pack, stencil_op, test, tex_func, unpack};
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

/// The VRAM offset of `len` bytes from `addr` when they are one run inside one mirror.
fn vram_run(addr: u32, len: usize) -> Option<usize> {
    let last = addr.checked_add(len as u32)?.checked_sub(1)?;
    let vram = |a: u32| a & 0xFF80_0000 == VRAM_BASE;
    (vram(addr) && vram(last) && addr / VRAM_SIZE == last / VRAM_SIZE).then_some((addr & (VRAM_SIZE - 1)) as usize)
}

/// The texture's bytes (empty when untextured) and the colour and depth ranges of VRAM (offset,
/// length) to draw into, all disjoint; `None` when they are not.
fn buffers<'m>(
    mem: &'m mut Memory,
    t: Option<&Texture>,
    fb: (usize, usize),
    zb: (usize, usize),
) -> Option<(&'m [u8], &'m mut [u8], &'m mut [u8])> {
    match t {
        None => {
            let [f, z] = crate::mem::split_many(&mut mem.vram, [fb, zb])?;
            Some((&[], f, z))
        }
        Some(t) => {
            let (src, [f, z]) = mem.ge_texture(t.addr, t.source_len(), [fb, zb])?;
            Some((src, f, z))
        }
    }
}

impl Ge {
    /// The fast path for a primitive drawn with `p`, if its state is one the fast path covers.
    /// Call it after the primitive has set its LOD.
    pub(super) fn fast(&self, p: &Pipe) -> Option<Fast> {
        if self.plain || p.clear.is_some() || p.fog.is_some() || p.logic.is_some() || p.color_test.is_some() {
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
    /// drawn nothing, when the row's colour, depth and texture bytes are not disjoint runs of
    /// memory: the caller draws that row through `fragment`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fast_span(&mut self, mem: &mut Memory, p: &Pipe, f: &Fast, y: i32, x0: i32, x1: i32, px: impl Fn(i32) -> Px) -> bool {
        if x0 >= x1 {
            return true;
        }
        let n = (x1 - x0) as usize;
        let bpp = if p.fb_fmt == 3 { 4 } else { 2 };
        let Some(fb) = vram_run(p.fb + (y as u32 * p.fb_stride + x0 as u32) * bpp as u32, n * bpp) else {
            return false;
        };
        let zb = if p.depth.is_some() || p.depth_write {
            let Some(zb) = vram_run(p.zb + (y as u32 * p.zb_stride + x0 as u32) * 2, n * 2) else {
                return false;
            };
            (zb, n * 2)
        } else {
            (0, 0)
        };
        let Some((src, fbuf, zbuf)) = buffers(mem, f.tex.as_ref().map(|t| &t.0), (fb, n * bpp), zb) else {
            return false;
        };
        self.pixels += draw(f, &self.clut_rgba, src, fbuf, zbuf, &Row { p, y, x0, x1 }, &px);
        true
    }

    /// Draws rows y0..y1 of a primitive in bands on the worker pool, when there is one, the
    /// bounding box (x from x_min below x_max) holds at least `thread_min` pixels, and the bands
    /// can be disjoint. `rows(y)` gives a row's run [l, r) and a value `px` takes with each x.
    /// Returns false, having drawn nothing, otherwise: the caller then draws row by row.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fast_rows<R>(
        &mut self,
        mem: &mut Memory,
        p: &Pipe,
        f: &Fast,
        (y0, y1): (i32, i32),
        (x_min, x_max): (i32, i32),
        rows: impl Fn(i32) -> (i32, i32, R) + Sync,
        px: impl Fn(&R, i32) -> Px + Sync,
    ) -> bool {
        if y0 >= y1 || x_min >= x_max || ((y1 - y0) as u64) * ((x_max - x_min) as u64) < self.thread_min || x_min < 0 {
            return false;
        }
        let Some(pool) = self.pool() else {
            return false;
        };
        let zb_used = p.depth.is_some() || p.depth_write;
        let (fs, zs) = (p.fb_stride as usize, p.zb_stride as usize);
        if x_max as usize > fs || (zb_used && x_max as usize > zs) {
            return false;
        }
        let bpp = if p.fb_fmt == 3 { 4 } else { 2 };
        let n_rows = (y1 - y0) as usize;
        let Some(fb) = vram_run(p.fb + (y0 as u32 * fs as u32) * bpp as u32, n_rows * fs * bpp) else {
            return false;
        };
        let zb = if zb_used {
            let Some(zb) = vram_run(p.zb + (y0 as u32 * zs as u32) * 2, n_rows * zs * 2) else {
                return false;
            };
            (zb, n_rows * zs * 2)
        } else {
            (0, 0)
        };
        let Some((src, fbuf, zbuf)) = buffers(mem, f.tex.as_ref().map(|t| &t.0), (fb, n_rows * fs * bpp), zb) else {
            return false;
        };
        // More bands than threads, so a slow core holds up the draw by at most one band.
        let band = n_rows.div_ceil((pool.threads() * 4).min(n_rows));
        let mut zchunks = zbuf.chunks_mut((band * zs * 2).max(1));
        let queue = Mutex::new(fbuf.chunks_mut(band * fs * bpp).enumerate().map(move |(k, fc)| (k, fc, zchunks.next().unwrap_or(&mut []))));
        let total = AtomicU64::new(0);
        let clut = &*self.clut_rgba;
        pool.run(&|| {
            loop {
                let Some((k, fc, zc)) = queue.lock().unwrap_or_else(|e| e.into_inner()).next() else {
                    break;
                };
                let mut n = 0;
                for j in 0..band {
                    let y = y0 + (k * band + j) as i32;
                    if y >= y1 {
                        break;
                    }
                    let (l, r, ctx) = rows(y);
                    if l >= r {
                        continue;
                    }
                    let fb = &mut fc[(j * fs + l as usize) * bpp..(j * fs + r as usize) * bpp];
                    let zb: &mut [u8] = if zb_used { &mut zc[(j * zs + l as usize) * 2..(j * zs + r as usize) * 2] } else { &mut [] };
                    n += draw(f, clut, src, fb, zb, &Row { p, y, x0: l, x1: r }, &|x| px(&ctx, x));
                }
                total.fetch_add(n, Ordering::Relaxed);
            }
        });
        self.pixels += total.load(Ordering::Relaxed);
        true
    }
}

/// One row: the state, its y and its run [x0, x1).
struct Row<'a> {
    p: &'a Pipe,
    y: i32,
    x0: i32,
    x1: i32,
}

/// `span` for the primitive's texture format and filter. `fbuf` and `zbuf` start at pixel x0's
/// colour and depth (`zbuf` is empty without depth).
fn draw(f: &Fast, clut: &[[u8; 4]; 512], src: &[u8], fbuf: &mut [u8], zbuf: &mut [u8], row: &Row, px: &impl Fn(i32) -> Px) -> u64 {
    match &f.tex {
        None => span::<UNTEXTURED, false>(row, None, src, clut, fbuf, zbuf, px),
        Some((t, linear)) => {
            let format = t.format;
            let t = Some(t);
            match (format, linear) {
                (3, false) => span::<3, false>(row, t, src, clut, fbuf, zbuf, px),
                (3, true) => span::<3, true>(row, t, src, clut, fbuf, zbuf, px),
                (4, false) => span::<4, false>(row, t, src, clut, fbuf, zbuf, px),
                (4, true) => span::<4, true>(row, t, src, clut, fbuf, zbuf, px),
                (5, false) => span::<5, false>(row, t, src, clut, fbuf, zbuf, px),
                (5, true) => span::<5, true>(row, t, src, clut, fbuf, zbuf, px),
                (_, false) => span::<ANY_FORMAT, false>(row, t, src, clut, fbuf, zbuf, px),
                (_, true) => span::<ANY_FORMAT, true>(row, t, src, clut, fbuf, zbuf, px),
            }
        }
    }
}

/// `fragment` for each pixel of a row (see the module comment), with the texture's format `FMT`
/// (UNTEXTURED, 3, 4, 5 or ANY_FORMAT) and filter `LIN` fixed. Returns the pixels written.
#[inline(always)]
fn span<const FMT: u32, const LIN: bool>(
    r: &Row,
    t: Option<&Texture>,
    src: &[u8],
    clut: &[[u8; 4]; 512],
    fbuf: &mut [u8],
    zbuf: &mut [u8],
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
        let fo = i * bpp;
        let dst = unpack(p.fb_fmt, read(fbuf, fo, fb32));
        let mut stencil = dst[3];
        // The stencil test, and the stencil ops on its failure and on the depth test's, as in
        // `fragment`: the destination's colour written back with the new stencil.
        if let Some((func, r, mask, ops)) = p.stencil
            && !test(func, r & mask, stencil & mask)
        {
            write(fbuf, fo, fb32, p.fb_fmt, [dst[0], dst[1], dst[2], stencil_op(ops & 7, stencil, r)], m);
            continue;
        }
        let zo = i * 2;
        if let Some(func) = p.depth {
            let dz = u16::from_le_bytes([zbuf[zo], zbuf[zo + 1]]) as u32;
            if !test(func, zi, dz) {
                if let Some((_, r, _, ops)) = p.stencil {
                    write(fbuf, fo, fb32, p.fb_fmt, [dst[0], dst[1], dst[2], stencil_op((ops >> 8) & 7, stencil, r)], m);
                }
                continue;
            }
        }
        if p.depth_write {
            zbuf[zo..zo + 2].copy_from_slice(&(zi as u16).to_le_bytes());
        }
        if let Some((_, r, _, ops)) = p.stencil {
            stencil = stencil_op((ops >> 16) & 7, stencil, r);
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
        write(fbuf, fo, fb32, p.fb_fmt, [col[0], col[1], col[2], stencil], m);
        n += 1;
    }
    n
}

/// `write_fb` on the slice: RGBA packed in format `fmt`, the bits in `m` (the write mask in the
/// format's bits) kept from memory as it is now.
#[inline(always)]
fn write(fbuf: &mut [u8], o: usize, fb32: bool, fmt: u32, c: [u32; 4], m: u32) {
    let v = pack(fmt, c);
    let v = if m != 0 { (v & !m) | (read(fbuf, o, fb32) & m) } else { v };
    if fb32 {
        fbuf[o..o + 4].copy_from_slice(&v.to_le_bytes());
    } else {
        fbuf[o..o + 2].copy_from_slice(&(v as u16).to_le_bytes());
    }
}

/// The framebuffer value at offset `o`.
#[inline(always)]
fn read(buf: &[u8], o: usize, fb32: bool) -> u32 {
    if fb32 { u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]) } else { u16::from_le_bytes([buf[o], buf[o + 1]]) as u32 }
}
