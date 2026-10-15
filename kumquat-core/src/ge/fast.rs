//! The fixed-function fast path: a row of pixels at a time, with the primitive's state hoisted
//! and the texel fetch specialised by format and filter. It covers what the titles draw most
//! with (a texture, mipmapped or not, the texture function, the alpha test, depth, blending,
//! dithering, the write mask, stencil, fog) and leaves the rest to `fragment`: clear mode, logic
//! ops, the colour test, DXT, and rows whose framebuffer, depth and (in VRAM) texture bytes are
//! not disjoint runs of memory. A mipmapped texture's levels are read from one slice that holds
//! them all, and each pixel picks its level as `Texture::sample_lod` does, from its own LOD.
//!
//! Each pixel makes the same reads and writes, in the same order and with the same arithmetic,
//! as `fragment` (sharing its helpers). `Ge::plain` turns the fast path off;
//! `fast_paths_match_the_plain_rasteriser` draws scenes both ways and compares VRAM.
//!
//! A large primitive is drawn in row bands on the worker pool (`Ge::threads`, 1 = none): more
//! bands than threads, taken from a shared queue as threads come free, so slow cores take fewer.
//! Bands are disjoint slices of VRAM (rows cannot overlap: every pixel's x is below both
//! strides), each row is drawn exactly as on one thread, and the draw is over before the GE
//! goes on, so the result is the same whatever the thread count. Triangles are batched first
//! when they can be (`batch.rs`), and the batch is drawn in bands the same way.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::Ge;
use super::raster::{Pipe, blend, fb_mask, fog, pack, stencil_op, test, tex_func, unpack};
use super::texture::{ANY_FORMAT, Texture};
use crate::mem::{Memory, VRAM_BASE, VRAM_SIZE};

/// The fast path's state for one primitive: the texture, if any, whether it filters linearly
/// (fixed for the primitive, since without mipmaps only its LOD's sign matters), and the
/// primitive's eye distance for slope-mode LOD (`Ge::lod_w`). The last two are a triangle's own;
/// a batch keeps them per triangle and the rest per PRIM.
#[derive(Clone)]
pub(super) struct Fast {
    tex: Option<Texture>,
    pub(super) linear: bool,
    /// A mipmapped texture's levels, chosen per pixel (shared: a batch keeps one per PRIM).
    mip: Option<Arc<Mip>>,
    pub(super) lod_w: f32,
    /// The texture's bytes: the address and length of the slice the texels are read from.
    src: (u32, usize),
}

/// A mipmapped texture: each level (0..=max_level) with the offset of its first texel in the
/// source slice.
#[derive(Clone)]
pub(super) struct Mip {
    levels: [(Texture, usize); 8],
}

impl Fast {
    /// The texture's bytes (address, length), if the primitive is textured.
    pub(super) fn src(&self) -> Option<(u32, usize)> {
        self.tex.is_some().then_some(self.src)
    }
}

/// One pixel's interpolated attributes: depth, colour, texture coordinates, the level of detail
/// `fragment` would sample at (`Ge::lod` as it stands for the pixel), and the fog factor.
pub(super) struct Px {
    pub z: f32,
    pub c: [f32; 4],
    pub u: f32,
    pub v: f32,
    pub lod: f32,
    pub fog: f32,
}

/// `span`'s format when the primitive is untextured.
const UNTEXTURED: u32 = 0xFE;

/// The VRAM offset of `len` bytes from `addr` when they are one run inside one mirror.
fn vram_run(addr: u32, len: usize) -> Option<usize> {
    let last = addr.checked_add(len as u32)?.checked_sub(1)?;
    let vram = |a: u32| a & 0xFF80_0000 == VRAM_BASE;
    (vram(addr) && vram(last) && addr / VRAM_SIZE == last / VRAM_SIZE).then_some((addr & (VRAM_SIZE - 1)) as usize)
}

/// The texture's bytes (`src`, address and length; empty when untextured) and the colour and
/// depth ranges of VRAM (offset, length) to draw into, all disjoint; `None` when they are not.
fn buffers(mem: &mut Memory, src: Option<(u32, usize)>, fb: (usize, usize), zb: (usize, usize)) -> Option<(&[u8], &mut [u8], &mut [u8])> {
    match src {
        None => {
            let [f, z] = crate::mem::split_many(&mut mem.vram, [fb, zb])?;
            Some((&[], f, z))
        }
        Some((addr, len)) => {
            let (src, [f, z]) = mem.ge_texture(addr, len, [fb, zb])?;
            Some((src, f, z))
        }
    }
}

impl Ge {
    /// The fast path for a primitive drawn with `p`, if its state is one the fast path covers.
    /// Call it after the primitive has set its LOD.
    pub(super) fn fast(&self, p: &Pipe) -> Option<Fast> {
        if self.plain || p.clear.is_some() || p.logic.is_some() || p.color_test.is_some() {
            return None;
        }
        let lod_w = self.lod_w;
        let Some(t) = &p.tex else { return Some(Fast { tex: None, linear: false, mip: None, lod_w, src: (0, 0) }) };
        if t.format > 7 {
            return None;
        }
        if t.min_filter & 4 != 0 && t.max_level > 0 {
            // One slice from the lowest level's first texel to the end of the highest-reaching.
            let levels: [Texture; 8] = std::array::from_fn(|n| t.level((n as u32).min(t.max_level)));
            let spans = levels[..=t.max_level as usize].iter().map(|l| (l.addr as u64, l.addr as u64 + l.source_len() as u64));
            let (lo, hi) = spans.fold((u64::MAX, 0), |(lo, hi), (a, e)| (lo.min(a), hi.max(e)));
            if hi - lo > crate::mem::VRAM_SIZE as u64 * 16 {
                return None;
            }
            let levels = levels.map(|l| (l, (l.addr as u64 - lo) as usize));
            // `linear` is unused: each pixel chooses its own filter.
            let mip = Some(Arc::new(Mip { levels }));
            return Some(Fast { tex: Some(*t), linear: false, mip, lod_w, src: (lo as u32, (hi - lo) as usize) });
        }
        Some(Fast { tex: Some(*t), linear: self.tex_linear(t), mip: None, lod_w, src: (t.addr, t.source_len()) })
    }

    /// `fast` for a triangle of the current PRIM: the PRIM's part (texture, mip levels, source)
    /// is worked out once per state (`Batch::state`), the triangle's filter and eye distance
    /// each time. Call it after the triangle has set its LOD.
    pub(super) fn prim_fast(&mut self, p: &Pipe) -> Option<Fast> {
        let state = self.batch.state();
        if self.prim_fast.as_ref().is_none_or(|(s, _)| *s != state) {
            self.prim_fast = Some((state, self.fast(p)));
        }
        let mut f = self.prim_fast.as_ref().and_then(|(_, f)| f.clone())?;
        f.lod_w = self.lod_w;
        if f.mip.is_none()
            && let Some(t) = &f.tex
        {
            f.linear = self.tex_linear(t);
        }
        Some(f)
    }

    /// Texture::sample_lod's filter without mipmaps, at the primitive's LOD.
    pub(super) fn tex_linear(&self, t: &Texture) -> bool {
        linear_at(t, self.lod, self.lod_w)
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
        let Some((src, fbuf, zbuf)) = buffers(mem, f.src(), (fb, n * bpp), zb) else {
            return false;
        };
        self.pixels += draw(f, f.linear, f.lod_w, &self.clut_rgba, src, fbuf, zbuf, &Row { p, y, x0, x1 }, &px);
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
        let Some((src, fbuf, zbuf)) = buffers(mem, f.src(), (fb, n_rows * fs * bpp), zb) else {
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
                    n += draw(f, f.linear, f.lod_w, clut, src, fb, zb, &Row { p, y, x0: l, x1: r }, &|x| px(&ctx, x));
                }
                total.fetch_add(n, Ordering::Relaxed);
            }
        });
        self.pixels += total.load(Ordering::Relaxed);
        true
    }
}

/// Texture::sample_lod's filter without mipmaps, at LOD `lod` and eye distance `lod_w`.
pub(super) fn linear_at(t: &Texture, lod: f32, lod_w: f32) -> bool {
    let lod = t.lod(lod, lod_w);
    if lod <= 0.0 { t.linear_mag } else { t.min_filter & 1 != 0 }
}

impl Fast {
    /// The filter and eye distance for a triangle set up with LOD `lod` and `lod_w`.
    pub(super) fn for_triangle(&self, lod: f32, lod_w: f32) -> (bool, f32) {
        match (&self.tex, &self.mip) {
            (Some(t), None) => (linear_at(t, lod, lod_w), lod_w),
            _ => (false, lod_w),
        }
    }
}

/// One row: the state, its y and its run [x0, x1).
pub(super) struct Row<'a> {
    pub p: &'a Pipe,
    pub y: i32,
    pub x0: i32,
    pub x1: i32,
}

/// `span` for the primitive's texture format and filter (`linear`, or chosen per pixel with
/// mipmaps; `lod_w` for slope-mode LOD). `fbuf` and `zbuf` start at pixel x0's colour and depth
/// (`zbuf` is empty without depth).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    f: &Fast,
    linear: bool,
    lod_w: f32,
    clut: &[[u8; 4]; 512],
    src: &[u8],
    fbuf: &mut [u8],
    zbuf: &mut [u8],
    row: &Row,
    px: &impl Fn(i32) -> Px,
) -> u64 {
    let m = f.mip.as_deref();
    match &f.tex {
        None => span::<UNTEXTURED, false>(row, None, None, 0.0, src, clut, fbuf, zbuf, px),
        Some(t) => {
            let format = t.format;
            let t = Some(t);
            match (format, linear, m.is_some()) {
                (5, _, true) => span::<5, false>(row, t, m, lod_w, src, clut, fbuf, zbuf, px),
                (_, _, true) => span::<ANY_FORMAT, false>(row, t, m, lod_w, src, clut, fbuf, zbuf, px),
                (3, false, _) => span::<3, false>(row, t, None, lod_w, src, clut, fbuf, zbuf, px),
                (3, true, _) => span::<3, true>(row, t, None, lod_w, src, clut, fbuf, zbuf, px),
                (4, false, _) => span::<4, false>(row, t, None, lod_w, src, clut, fbuf, zbuf, px),
                (4, true, _) => span::<4, true>(row, t, None, lod_w, src, clut, fbuf, zbuf, px),
                (5, false, _) => span::<5, false>(row, t, None, lod_w, src, clut, fbuf, zbuf, px),
                (5, true, _) => span::<5, true>(row, t, None, lod_w, src, clut, fbuf, zbuf, px),
                (_, false, _) => span::<ANY_FORMAT, false>(row, t, None, lod_w, src, clut, fbuf, zbuf, px),
                (_, true, _) => span::<ANY_FORMAT, true>(row, t, None, lod_w, src, clut, fbuf, zbuf, px),
            }
        }
    }
}

/// `Texture::sample_lod` on the levels in `src` (see `Mip`), with the same arithmetic: level 0
/// with the magnification filter at LOD <= 0, else the nearest level or a blend of the two
/// nearest, each sampled at its own texel coordinates.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn sample_mip<const FMT: u32>(t: &Texture, m: &Mip, lod_w: f32, clut: &[[u8; 4]; 512], src: &[u8], u: f32, v: f32, auto: f32) -> [u8; 4] {
    let lod = t.lod(auto, lod_w);
    if lod <= 0.0 {
        let s = &src[m.levels[0].1..];
        return t.filter(u, v, t.linear_mag, |x, y| t.texel_in::<FMT>(clut, s, x, y));
    }
    let linear = t.min_filter & 1 != 0;
    let at = |n: u32| {
        let (l, o) = &m.levels[n as usize];
        let s = &src[*o..];
        l.filter(u * l.w as f32 / t.w as f32, v * l.h as f32 / t.h as f32, linear, |x, y| l.texel_in::<FMT>(clut, s, x, y))
    };
    let lod = lod.min(t.max_level as f32);
    if t.min_filter & 2 == 0 {
        return at((lod + 0.5) as u32);
    }
    let n = lod as u32;
    let (a, b) = (at(n), at((n + 1).min(t.max_level)));
    let k = lod - n as f32;
    [0, 1, 2, 3].map(|i| (a[i] as f32 * (1.0 - k) + b[i] as f32 * k + 0.5) as u8)
}

/// `fragment` for each pixel of a row (see the module comment), with the texture's format `FMT`
/// (UNTEXTURED, 3, 4, 5 or ANY_FORMAT) and filter `LIN` fixed (with `mip`, the level and filter
/// are chosen per pixel instead). Returns the pixels written.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn span<const FMT: u32, const LIN: bool>(
    r: &Row,
    t: Option<&Texture>,
    mip: Option<&Mip>,
    lod_w: f32,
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
            let s = match mip {
                Some(m) => sample_mip::<FMT>(t, m, lod_w, clut, src, a.u, a.v, a.lod),
                None => t.filter(a.u, a.v, LIN, |x, y| t.texel_in::<FMT>(clut, src, x, y)),
            };
            col = tex_func(p.tex_func, col, s.map(|x| x as u32), p.env);
        }
        if let Some(fc) = p.fog
            && a.fog < 1.0
        {
            col = fog(col, fc, a.fog);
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
