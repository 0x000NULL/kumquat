//! Primitive assembly, clipping and the software rasteriser with its per-pixel pipeline:
//! scissor, depth range, texture and texture function, alpha and colour tests, stencil, depth
//! test, blending, the write mask, and the framebuffer formats. Clear mode (CLEAR_MODE bit 0)
//! writes colour, stencil (the alpha bits) and depth straight from the vertices.
//!
//! Pixels are sampled at their centres (x + 0.5, y + 0.5), for coverage (with a top-left fill
//! rule) and for every interpolated value, so a quad with integer corners covers exactly
//! [x0, x1) x [y0, y1), the same as a sprite, and a 1:1 textured blit samples each texel at its
//! centre. (Ridge Racer's title background is two mirrored halves that meet at x = 240: sampled
//! at the pixel's corner, the right half reads one texel past its art.) A logic op (LOGIC_OP, the
//! GU_CLEAR .. GU_SET order) replaces blending on the colour; the stencil keeps its own ops.
//! Dithering adds DITH0-3's signed 4-bit entry for (x & 3, y & 3) to each colour component
//! before a 16-bit framebuffer drops the low bits; a 32-bit framebuffer is not dithered.

use super::texture::Texture;
use super::vertex::{ClipV, Layout};
use super::{Ge, cmd};
use crate::mem::{Memory, VRAM_BASE};

/// A vertex in screen space: x, y pixels; z 0-65535; q = 1/w for perspective correction (u, v
/// and colour are stored pre-multiplied by q).
#[derive(Clone, Copy, Debug, Default)]
struct Sv {
    x: f32,
    y: f32,
    z: f32,
    q: f32,
    uq: f32,
    vq: f32,
    cq: [f32; 4],
    fq: f32,
}

/// The state a primitive draws with, read once from the registers.
pub(super) struct Pipe {
    fb: u32,
    fb_stride: u32,
    fb_fmt: u32,
    zb: u32,
    zb_stride: u32,
    clip: [i32; 4],
    min_z: f32,
    max_z: f32,
    through: bool,
    clear: Option<u32>,
    tex: Option<Texture>,
    tex_func: u32,
    env: [u32; 3],
    alpha_test: Option<(u32, u32, u32)>,
    color_test: Option<(u32, u32, u32)>,
    stencil: Option<(u32, u32, u32, u32)>,
    depth: Option<u32>,
    depth_write: bool,
    blend: Option<(u32, u32, u32, u32, u32)>,
    mask: u32,
    flat: bool,
    fog: Option<[u32; 3]>,
    logic: Option<u32>,
    dither: Option<[i32; 16]>,
    /// Face culling: keep triangles whose screen-space signed area (y down) has this sign.
    pub cull: Option<bool>,
}

impl Ge {
    pub(super) fn pipe(&mut self, through: bool) -> Pipe {
        if self.enabled(cmd::TEXTURE_ENABLE) && (4..=7).contains(&(self.reg(cmd::TEX_FORMAT) & 0xF)) {
            self.refresh_clut();
        }
        let r = |c| self.reg(c);
        let en = |c| self.enabled(c);
        let clear = (r(cmd::CLEAR_MODE) & 1 != 0).then(|| (r(cmd::CLEAR_MODE) >> 8) & 7);
        let s1 = r(cmd::SCISSOR1);
        let s2 = r(cmd::SCISSOR2);
        Pipe {
            fb: VRAM_BASE | (r(cmd::FBP) & 0x1F_FFF0),
            fb_stride: (r(cmd::FBW) & 0x7FF).max(1),
            fb_fmt: r(cmd::FB_FORMAT) & 3,
            zb: VRAM_BASE | (r(cmd::ZBP) & 0x1F_FFF0),
            zb_stride: (r(cmd::ZBW) & 0x7FF).max(1),
            clip: [(s1 & 0x3FF) as i32, ((s1 >> 10) & 0x3FF) as i32, (s2 & 0x3FF) as i32, ((s2 >> 10) & 0x3FF) as i32],
            min_z: (r(cmd::MIN_Z) & 0xFFFF) as f32,
            max_z: (r(cmd::MAX_Z) & 0xFFFF) as f32,
            through,
            clear,
            tex: (en(cmd::TEXTURE_ENABLE) && clear.is_none()).then(|| Texture::from_ge(self)),
            tex_func: r(cmd::TEX_FUNC),
            env: {
                let e = r(cmd::TEX_ENV_COLOR);
                [e & 0xFF, (e >> 8) & 0xFF, (e >> 16) & 0xFF]
            },
            alpha_test: en(cmd::ALPHA_TEST_ENABLE).then(|| {
                let a = r(cmd::ALPHA_TEST);
                (a & 7, (a >> 8) & 0xFF, (a >> 16) & 0xFF)
            }),
            color_test: en(cmd::COLOR_TEST_ENABLE).then(|| (r(cmd::COLOR_TEST) & 3, r(cmd::COLOR_REF), r(cmd::COLOR_TESTMASK))),
            stencil: en(cmd::STENCIL_ENABLE).then(|| {
                let s = r(cmd::STENCIL_TEST);
                (s & 7, (s >> 8) & 0xFF, (s >> 16) & 0xFF, r(cmd::STENCIL_OP))
            }),
            depth: en(cmd::Z_TEST_ENABLE).then(|| r(cmd::Z_TEST) & 7),
            depth_write: en(cmd::Z_TEST_ENABLE) && r(cmd::Z_MASK) & 1 == 0,
            blend: en(cmd::BLEND_ENABLE).then(|| {
                let b = r(cmd::BLEND_MODE);
                (b & 0xF, (b >> 4) & 0xF, (b >> 8) & 7, r(cmd::BLEND_FIXA), r(cmd::BLEND_FIXB))
            }),
            mask: (r(cmd::MASK_COLOR) & 0xFF_FFFF) | ((r(cmd::MASK_ALPHA) & 0xFF) << 24),
            flat: r(cmd::SHADE_MODE) & 1 == 0,
            // CULL = 1 (sceGuFrontFace(GU_CW)) keeps faces clockwise in y-up space: after the
            // viewport's y flip their area in y-down screen space is positive.
            cull: (en(cmd::CULL_ENABLE) && !through).then(|| r(cmd::CULL) & 1 != 0),
            logic: en(cmd::LOGIC_OP_ENABLE).then(|| r(cmd::LOGIC_OP) & 0xF),
            dither: (en(cmd::DITHER_ENABLE) && r(cmd::FB_FORMAT) & 3 != 3).then(|| {
                let mut m = [0i32; 16];
                for (i, e) in m.iter_mut().enumerate() {
                    let row = r(cmd::DITH0 + (i as u32 >> 2));
                    // Sign-extend the 4-bit entry.
                    *e = ((row >> (4 * (i & 3))) as i32) << 28 >> 28;
                }
                m
            }),
            fog: (en(cmd::FOG_ENABLE) && !through).then(|| {
                let f = r(cmd::FOG_COLOR);
                [f & 0xFF, (f >> 8) & 0xFF, (f >> 16) & 0xFF]
            }),
        }
    }

    /// PRIM: `count` vertices of primitive type `prim` from VADDR (through IADDR if indexed).
    pub(super) fn draw(&mut self, mem: &mut Memory, prim: u32, count: u32) {
        let l = Layout::new(self.reg(cmd::VTYPE));
        let mut verts = std::mem::take(&mut self.verts);
        verts.clear();
        for n in 0..count {
            verts.push(self.vertex(mem, &l, n));
        }
        // The address registers advance past what was read (the next PRIM continues there).
        if l.index == 0 {
            self.vaddr += count * l.size * l.morphs;
        } else {
            self.iaddr += count * [0, 1, 2, 4][l.index as usize];
        }
        let pipe = self.pipe(l.through);
        match prim {
            0 => verts.iter().for_each(|v| self.point(mem, &pipe, v)),
            1 => verts.as_chunks::<2>().0.iter().for_each(|[a, b]| self.line(mem, &pipe, a, b)),
            2 => verts.windows(2).for_each(|p| self.line(mem, &pipe, &p[0], &p[1])),
            3 => verts.as_chunks::<3>().0.iter().for_each(|t| self.triangle(mem, &pipe, *t)),
            4 => {
                for i in 2..verts.len() {
                    // Keep the winding: odd triangles swap their first two vertices.
                    let t = if i % 2 == 0 { [verts[i - 2], verts[i - 1], verts[i]] } else { [verts[i - 1], verts[i - 2], verts[i]] };
                    self.triangle(mem, &pipe, t);
                }
            }
            5 => {
                for i in 2..verts.len() {
                    self.triangle(mem, &pipe, [verts[0], verts[i - 1], verts[i]]);
                }
            }
            6 => verts.as_chunks::<2>().0.iter().for_each(|[a, b]| self.sprite(mem, &pipe, a, b)),
            _ => {}
        }
        self.verts = verts;
    }

    /// Clip space to screen space (through mode is already there).
    fn project(&self, pipe: &Pipe, v: &ClipV, tex: Option<&Texture>) -> Sv {
        let (x, y, z, q) = if pipe.through {
            (v.pos[0], v.pos[1], v.pos[2], 1.0)
        } else {
            let q = 1.0 / v.pos[3];
            let ox = (self.reg(cmd::OFFSET_X) & 0xFFFF) as f32 / 16.0;
            let oy = (self.reg(cmd::OFFSET_Y) & 0xFFFF) as f32 / 16.0;
            (
                v.pos[0] * q * self.regf(cmd::VP_XSCALE) + self.regf(cmd::VP_XCENTER) - ox,
                v.pos[1] * q * self.regf(cmd::VP_YSCALE) + self.regf(cmd::VP_YCENTER) - oy,
                v.pos[2] * q * self.regf(cmd::VP_ZSCALE) + self.regf(cmd::VP_ZCENTER),
                q,
            )
        };
        // Texture coordinates to texels (3D mode's are normalised).
        let (u, vv) = match (pipe.through, tex) {
            (false, Some(t)) => (v.uv[0] * t.w as f32, v.uv[1] * t.h as f32),
            _ => (v.uv[0], v.uv[1]),
        };
        Sv { x, y, z, q, uq: u * q, vq: vv * q, cq: v.color.map(|c| c * q), fq: v.fog * q }
    }

    pub(super) fn triangle(&mut self, mem: &mut Memory, pipe: &Pipe, t: [ClipV; 3]) {
        if pipe.through {
            let s = t.map(|v| self.project(pipe, &v, pipe.tex.as_ref()));
            return self.raster_tri(mem, pipe, s, t[2].color);
        }
        // Clip against w > epsilon (behind the eye); the rest is left to the scissor.
        const EPS: f32 = 1e-5;
        let inside = |v: &ClipV| v.pos[3] > EPS;
        if t.iter().all(inside) {
            let s = t.map(|v| self.project(pipe, &v, pipe.tex.as_ref()));
            return self.raster_tri(mem, pipe, s, t[2].color);
        }
        let mut poly: [ClipV; 4] = [ClipV::default(); 4];
        let mut n = 0;
        for i in 0..3 {
            let (a, b) = (&t[i], &t[(i + 1) % 3]);
            if inside(a) {
                poly[n] = *a;
                n += 1;
            }
            if inside(a) != inside(b) {
                let k = (EPS - a.pos[3]) / (b.pos[3] - a.pos[3]);
                let lerp = |p: f32, q: f32| p + (q - p) * k;
                poly[n] = ClipV {
                    pos: [0, 1, 2, 3].map(|j| lerp(a.pos[j], b.pos[j])),
                    uv: [0, 1].map(|j| lerp(a.uv[j], b.uv[j])),
                    color: [0, 1, 2, 3].map(|j| lerp(a.color[j], b.color[j])),
                    fog: lerp(a.fog, b.fog),
                };
                n += 1;
            }
        }
        for i in 2..n {
            let s = [poly[0], poly[i - 1], poly[i]].map(|v| self.project(pipe, &v, pipe.tex.as_ref()));
            self.raster_tri(mem, pipe, s, t[2].color);
        }
    }

    fn raster_tri(&mut self, mem: &mut Memory, pipe: &Pipe, v: [Sv; 3], flat_color: [f32; 4]) {
        let area = (v[1].x - v[0].x) * (v[2].y - v[0].y) - (v[2].x - v[0].x) * (v[1].y - v[0].y);
        if area == 0.0 || !area.is_finite() {
            return;
        }
        if let Some(positive) = pipe.cull
            && (area > 0.0) != positive
        {
            return;
        }
        // Orient counter-clockwise (positive area) so one edge test fits both windings.
        let v = if area < 0.0 { [v[0], v[2], v[1]] } else { v };
        let area = area.abs();
        let min_x = (v.iter().map(|p| p.x).fold(f32::INFINITY, f32::min) - 0.5).ceil().max(pipe.clip[0] as f32) as i32;
        let max_x = (v.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max) - 0.5).ceil().min(pipe.clip[2] as f32 + 1.0) as i32;
        let min_y = (v.iter().map(|p| p.y).fold(f32::INFINITY, f32::min) - 0.5).ceil().max(pipe.clip[1] as f32) as i32;
        let max_y = (v.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max) - 0.5).ceil().min(pipe.clip[3] as f32 + 1.0) as i32;
        if min_x >= max_x || min_y >= max_y {
            return;
        }
        // Edge i is opposite vertex i: e_i(p) > 0 inside. Top-left rule: a pixel on an edge
        // counts only for top or left edges.
        let edge = |a: &Sv, b: &Sv, x: f32, y: f32| (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
        // With positive area (clockwise on a y-down screen) a left edge runs upward and the
        // top edge runs left to right.
        let top_left = |a: &Sv, b: &Sv| {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            (dy == 0.0 && dx > 0.0) || dy < 0.0
        };
        let bias = [top_left(&v[1], &v[2]), top_left(&v[2], &v[0]), top_left(&v[0], &v[1])];
        if pipe.tex.is_some() {
            // Level of detail, once per triangle: texel area over pixel area.
            let uv = v.map(|p| (p.uq / p.q, p.vq / p.q));
            let ta = ((uv[1].0 - uv[0].0) * (uv[2].1 - uv[0].1) - (uv[2].0 - uv[0].0) * (uv[1].1 - uv[0].1)).abs();
            self.lod = if ta > 0.0 { 0.5 * (ta / area).log2() } else { 0.0 };
            self.lod_w = 3.0 / (v[0].q + v[1].q + v[2].q);
        }
        // Mipmapped textures in auto mode choose their level per pixel, from the screen-space
        // derivatives of the perspective-correct u and v: the plane gradients of uq, vq and q.
        let per_pixel = pipe.tex.as_ref().is_some_and(|t| t.min_filter & 4 != 0 && t.max_level > 0 && t.level_mode == 0);
        let grad = |f: &dyn Fn(&Sv) -> f32| {
            // d(edge_i)/dx and /dy of the edge opposite vertex i, over the area.
            let e = [(&v[1], &v[2]), (&v[2], &v[0]), (&v[0], &v[1])];
            let (mut gx, mut gy) = (0.0, 0.0);
            for (i, (a, b)) in e.iter().enumerate() {
                gx += -(b.y - a.y) / area * f(&v[i]);
                gy += (b.x - a.x) / area * f(&v[i]);
            }
            (gx, gy)
        };
        let (uqd, vqd, qd) = if per_pixel { (grad(&|p| p.uq), grad(&|p| p.vq), grad(&|p| p.q)) } else { Default::default() };
        let flat = pipe.flat.then_some(flat_color);
        // The attributes as columns, one per vertex: q, z, uq, vq, the colour, fog.
        let attr = v.map(|p| [p.q, p.z, p.uq, p.vq, p.cq[0], p.cq[1], p.cq[2], p.cq[3], p.fq]);
        for y in min_y..max_y {
            let fy = y as f32 + 0.5;
            let mut entered = false;
            for x in min_x..max_x {
                let fx = x as f32 + 0.5;
                let w = [edge(&v[1], &v[2], fx, fy), edge(&v[2], &v[0], fx, fy), edge(&v[0], &v[1], fx, fy)];
                if (0..3).any(|i| w[i] < 0.0 || (w[i] == 0.0 && !bias[i])) {
                    // Each edge test is monotonic in x, so a row's pixels are one run: past
                    // it, nothing more on this row is inside.
                    if entered {
                        break;
                    }
                    continue;
                }
                entered = true;
                let b = w.map(|e| e / area);
                let interp = |k: usize| b[0] * attr[0][k] + b[1] * attr[1][k] + b[2] * attr[2][k];
                let q = interp(0);
                let z = interp(1);
                let (u, tv) = (interp(2) / q, interp(3) / q);
                let color = flat.unwrap_or_else(|| [interp(4) / q, interp(5) / q, interp(6) / q, interp(7) / q]);
                let fog = interp(8) / q;
                if per_pixel {
                    // d(A/Q) = (dA - (A/Q) dQ) / Q.
                    let (ux, uy) = ((uqd.0 - u * qd.0) / q, (uqd.1 - u * qd.1) / q);
                    let (vx, vy) = ((vqd.0 - tv * qd.0) / q, (vqd.1 - tv * qd.1) / q);
                    let rho2 = (ux * ux + vx * vx).max(uy * uy + vy * vy);
                    self.lod = if rho2 > 0.0 { 0.5 * rho2.log2() } else { 0.0 };
                }
                self.fragment(mem, pipe, x, y, z, color, u, tv, fog);
            }
        }
    }

    /// A sprite: the rectangle between two corners, with the second vertex's colour and depth
    /// and the texture coordinates spread linearly across it.
    fn sprite(&mut self, mem: &mut Memory, pipe: &Pipe, a: &ClipV, b: &ClipV) {
        let (pa, pb) = (self.project(pipe, a, pipe.tex.as_ref()), self.project(pipe, b, pipe.tex.as_ref()));
        if let Some(flags) = pipe.clear
            && flags & 3 == 3
            && self.clear_fill(mem, pipe, &pa, &pb, b.color, flags & 4 != 0)
        {
            return;
        }
        let (ua, va) = (pa.uq / pa.q, pa.vq / pa.q);
        let (ub, vb) = (pb.uq / pb.q, pb.vq / pb.q);
        let (x0, x1) = (pa.x.min(pb.x), pa.x.max(pb.x));
        let (y0, y1) = (pa.y.min(pb.y), pa.y.max(pb.y));
        let (dx, dy) = (pb.x - pa.x, pb.y - pa.y);
        let sx = (x0 - 0.5).ceil().max(pipe.clip[0] as f32) as i32;
        let ex = (x1 - 0.5).ceil().min(pipe.clip[2] as f32 + 1.0) as i32;
        let sy = (y0 - 0.5).ceil().max(pipe.clip[1] as f32) as i32;
        let ey = (y1 - 0.5).ceil().min(pipe.clip[3] as f32 + 1.0) as i32;
        let color = b.color;
        let du = if dx != 0.0 { ((ub - ua) / dx).abs() } else { 0.0 };
        let dv = if dy != 0.0 { ((vb - va) / dy).abs() } else { 0.0 };
        self.lod = if du.max(dv) > 0.0 { du.max(dv).log2() } else { 0.0 };
        self.lod_w = 1.0;
        for y in sy..ey {
            let tv = if dy != 0.0 { va + (vb - va) * (y as f32 + 0.5 - pa.y) / dy } else { va };
            for x in sx..ex {
                let u = if dx != 0.0 { ua + (ub - ua) * (x as f32 + 0.5 - pa.x) / dx } else { ua };
                self.fragment(mem, pipe, x, y, pb.z, color, u, tv, b.fog);
            }
        }
    }

    /// A clear-mode sprite that writes all of colour and alpha: the same value in every pixel
    /// (what `fragment` writes in clear mode, without reading anything), and its depth. Returns
    /// false, having drawn nothing, when the colour and depth rectangles share memory (row
    /// fills would then write in a different order from the pixel path).
    fn clear_fill(&mut self, mem: &mut Memory, pipe: &Pipe, pa: &Sv, pb: &Sv, color: [f32; 4], depth: bool) -> bool {
        let sx = (pa.x.min(pb.x) - 0.5).ceil().max(pipe.clip[0] as f32) as i32;
        let ex = (pa.x.max(pb.x) - 0.5).ceil().min(pipe.clip[2] as f32 + 1.0).min(1024.0) as i32;
        let sy = (pa.y.min(pb.y) - 0.5).ceil().max(pipe.clip[1] as f32) as i32;
        let ey = (pa.y.max(pb.y) - 0.5).ceil().min(pipe.clip[3] as f32 + 1.0).min(1024.0) as i32;
        if sx >= ex || sy >= ey {
            return true;
        }
        let n = (ex - sx) as u32;
        let v = pack(pipe.fb_fmt, color.map(|c| c.clamp(0.0, 255.0) as u32));
        let bpp = if pipe.fb_fmt == 3 { 4 } else { 2 };
        let span = |base: u32, stride: u32, bpp: u32| {
            (base + (sy as u32 * stride + sx as u32) * bpp, base + ((ey - 1) as u32 * stride + ex as u32) * bpp)
        };
        let (f0, f1) = span(pipe.fb, pipe.fb_stride, bpp);
        let (z0, z1) = span(pipe.zb, pipe.zb_stride, 2);
        if depth && f0 < z1 && z0 < f1 {
            return false;
        }
        let z = pb.z.clamp(0.0, 65535.0) as u32;
        for y in sy..ey {
            fill(mem, pipe.fb + (y as u32 * pipe.fb_stride + sx as u32) * bpp, bpp, n, v);
            if depth {
                fill(mem, pipe.zb + (y as u32 * pipe.zb_stride + sx as u32) * 2, 2, n, z);
            }
            self.pixels += n as u64;
        }
        true
    }

    pub(super) fn line(&mut self, mem: &mut Memory, pipe: &Pipe, a: &ClipV, b: &ClipV) {
        let (pa, pb) = (self.project(pipe, a, pipe.tex.as_ref()), self.project(pipe, b, pipe.tex.as_ref()));
        self.lod = 0.0;
        let steps = (pb.x - pa.x).abs().max((pb.y - pa.y).abs()).ceil().max(1.0) as i32;
        for i in 0..steps {
            let t = i as f32 / steps as f32;
            let l = |p: f32, q: f32| p + (q - p) * t;
            let q = l(pa.q, pb.q);
            let color = [0, 1, 2, 3].map(|k| l(pa.cq[k], pb.cq[k]) / q);
            let (x, y) = (l(pa.x, pb.x).floor() as i32, l(pa.y, pb.y).floor() as i32);
            if self.in_clip(pipe, x, y) {
                self.fragment(mem, pipe, x, y, l(pa.z, pb.z), color, l(pa.uq, pb.uq) / q, l(pa.vq, pb.vq) / q, l(pa.fq, pb.fq) / q);
            }
        }
    }

    pub(super) fn point(&mut self, mem: &mut Memory, pipe: &Pipe, a: &ClipV) {
        let p = self.project(pipe, a, pipe.tex.as_ref());
        self.lod = 0.0;
        let (x, y) = (p.x.floor() as i32, p.y.floor() as i32);
        if self.in_clip(pipe, x, y) {
            self.fragment(mem, pipe, x, y, p.z, a.color, p.uq / p.q, p.vq / p.q, a.fog);
        }
    }

    fn in_clip(&self, pipe: &Pipe, x: i32, y: i32) -> bool {
        x >= pipe.clip[0] && x <= pipe.clip[2] && y >= pipe.clip[1] && y <= pipe.clip[3]
    }

    /// One pixel through the pipeline; `fog` is the interpolated fog factor (1 = none).
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn fragment(&mut self, mem: &mut Memory, p: &Pipe, x: i32, y: i32, z: f32, c: [f32; 4], u: f32, v: f32, fog: f32) {
        if !(0..1024).contains(&x) || !(0..1024).contains(&y) {
            return;
        }
        let z = z.clamp(0.0, 65535.0);
        if !p.through && p.clear.is_none() && (z < p.min_z || z > p.max_z) {
            return;
        }
        let zi = z as u32;
        let px = p.fb + (y as u32 * p.fb_stride + x as u32) * if p.fb_fmt == 3 { 4 } else { 2 };
        let za = p.zb + (y as u32 * p.zb_stride + x as u32) * 2;
        let mut col = c.map(|v| v.clamp(0.0, 255.0) as u32);
        if let Some(flags) = p.clear {
            let old = read_fb(mem, px, p.fb_fmt);
            let mut out = old;
            if flags & 1 != 0 {
                out[..3].copy_from_slice(&col[..3]);
            }
            if flags & 2 != 0 {
                out[3] = col[3];
            }
            write_fb(mem, px, p.fb_fmt, out, 0);
            if flags & 4 != 0 {
                mem.write16(za, zi as u16);
            }
            self.pixels += 1;
            return;
        }
        if let Some(tex) = &p.tex {
            let lod = tex.lod(self.lod, self.lod_w);
            let t = tex.sample_lod(self, mem, u, v, lod).map(|x| x as u32);
            col = tex_func(p.tex_func, col, t, p.env);
        }
        if let Some(fc) = p.fog
            && fog < 1.0
        {
            let f = fog.max(0.0);
            for i in 0..3 {
                col[i] = (col[i] as f32 * f + fc[i] as f32 * (1.0 - f) + 0.5) as u32;
            }
        }
        if let Some((func, r, mask)) = p.alpha_test
            && !test(func, col[3] & mask, r & mask)
        {
            return;
        }
        if let Some((func, r, mask)) = p.color_test {
            let rgb = col[0] | (col[1] << 8) | (col[2] << 16);
            let pass = match func {
                0 => false,
                1 => true,
                2 => rgb & mask == r & mask,
                _ => rgb & mask != r & mask,
            };
            if !pass {
                return;
            }
        }
        let dst = read_fb(mem, px, p.fb_fmt);
        let mut stencil = dst[3];
        if let Some((func, r, mask, ops)) = p.stencil
            && !test(func, r & mask, stencil & mask)
        {
            stencil = stencil_op(ops & 7, stencil, r);
            write_fb(mem, px, p.fb_fmt, [dst[0], dst[1], dst[2], stencil], p.mask);
            return;
        }
        if let Some(func) = p.depth {
            let dz = mem.peek16(za) as u32;
            if !test(func, zi, dz) {
                if let Some((_, r, _, ops)) = p.stencil {
                    stencil = stencil_op((ops >> 8) & 7, stencil, r);
                    write_fb(mem, px, p.fb_fmt, [dst[0], dst[1], dst[2], stencil], p.mask);
                }
                return;
            }
        }
        if p.depth_write {
            mem.write16(za, zi as u16);
        }
        if let Some((_, r, _, ops)) = p.stencil {
            stencil = stencil_op((ops >> 16) & 7, stencil, r);
        }
        if let Some(op) = p.logic {
            for i in 0..3 {
                col[i] = logic(op, col[i], dst[i]);
            }
        } else if let Some((sa, da, op, fa, fb)) = p.blend {
            col = blend(col, dst, sa, da, op, fa, fb);
        }
        if let Some(m) = &p.dither {
            let d = m[((y & 3) * 4 + (x & 3)) as usize];
            for c in &mut col[..3] {
                *c = (*c as i32 + d).clamp(0, 255) as u32;
            }
        }
        write_fb(mem, px, p.fb_fmt, [col[0], col[1], col[2], stencil], p.mask);
        self.pixels += 1;
    }
}

/// The logic ops (GU_CLEAR .. GU_SET) on one 8-bit component: `s` incoming, `d` stored.
#[inline]
fn logic(op: u32, s: u32, d: u32) -> u32 {
    (match op {
        0 => 0,
        1 => s & d,
        2 => s & !d,
        3 => s,
        4 => !s & d,
        5 => d,
        6 => s ^ d,
        7 => s | d,
        8 => !(s | d),
        9 => !(s ^ d),
        10 => !d,
        11 => s | !d,
        12 => !s,
        13 => !s | d,
        14 => !(s & d),
        _ => 0xFF,
    }) & 0xFF
}

/// The comparison functions (GU_NEVER .. GU_GEQUAL): `a` is the incoming value.
#[inline]
fn test(func: u32, a: u32, b: u32) -> bool {
    match func {
        0 => false,
        1 => true,
        2 => a == b,
        3 => a != b,
        4 => a < b,
        5 => a <= b,
        6 => a > b,
        _ => a >= b,
    }
}

fn stencil_op(op: u32, s: u32, r: u32) -> u32 {
    match op {
        1 => 0,
        2 => r,
        3 => !s & 0xFF,
        4 => (s + 1).min(0xFF),
        5 => s.saturating_sub(1),
        _ => s,
    }
}

#[inline]
fn mul(a: u32, b: u32) -> u32 {
    (a * b + 127) / 255
}

/// The texture function (GU_TFX_*), with TEX_FUNC bit 8 = use the texture's alpha and bit 16 =
/// double the colour.
fn tex_func(f: u32, c: [u32; 4], t: [u32; 4], env: [u32; 3]) -> [u32; 4] {
    let tcc = f & 0x100 != 0;
    let mut out = match f & 7 {
        0 => [mul(c[0], t[0]), mul(c[1], t[1]), mul(c[2], t[2]), if tcc { mul(c[3], t[3]) } else { c[3] }],
        1 => {
            if tcc {
                let a = t[3];
                let mix = |cv: u32, tv: u32| (cv * (255 - a) + tv * a + 127) / 255;
                [mix(c[0], t[0]), mix(c[1], t[1]), mix(c[2], t[2]), c[3]]
            } else {
                [t[0], t[1], t[2], c[3]]
            }
        }
        2 => {
            let mix = |i: usize| (c[i] * (255 - t[i]) + env[i] * t[i] + 127) / 255;
            [mix(0), mix(1), mix(2), if tcc { mul(c[3], t[3]) } else { c[3] }]
        }
        3 => [t[0], t[1], t[2], if tcc { t[3] } else { c[3] }],
        _ => [(c[0] + t[0]).min(255), (c[1] + t[1]).min(255), (c[2] + t[2]).min(255), if tcc { mul(c[3], t[3]) } else { c[3] }],
    };
    if f & 0x10000 != 0 {
        for v in out.iter_mut().take(3) {
            *v = (*v * 2).min(255);
        }
    }
    out
}

fn blend(s: [u32; 4], d: [u32; 4], sa: u32, da: u32, op: u32, fixa: u32, fixb: u32) -> [u32; 4] {
    let fix = |f: u32| [f & 0xFF, (f >> 8) & 0xFF, (f >> 16) & 0xFF];
    // A factor per channel, 0-510 (the doubled alphas reach 510).
    let factor = |sel: u32, other: [u32; 4], fixed: [u32; 3]| -> [u32; 3] {
        match sel {
            0 => [other[0], other[1], other[2]],
            1 => [255 - other[0], 255 - other[1], 255 - other[2]],
            2 => [s[3]; 3],
            3 => [255 - s[3]; 3],
            4 => [d[3]; 3],
            5 => [255 - d[3]; 3],
            6 => [2 * s[3]; 3],
            7 => [255u32.saturating_sub(2 * s[3]); 3],
            8 => [2 * d[3]; 3],
            9 => [255u32.saturating_sub(2 * d[3]); 3],
            _ => fixed,
        }
    };
    let a = factor(sa, d, fix(fixa));
    let b = factor(da, s, fix(fixb));
    let mut out = s;
    for i in 0..3 {
        let (x, y) = ((s[i] * a[i]) as i32, (d[i] * b[i]) as i32);
        let v = match op {
            0 => (x + y) / 255,
            1 => (x - y) / 255,
            2 => (y - x) / 255,
            3 => s[i].min(d[i]) as i32,
            4 => s[i].max(d[i]) as i32,
            _ => (s[i] as i32 - d[i] as i32).abs(),
        };
        out[i] = v.clamp(0, 255) as u32;
    }
    out
}

/// A framebuffer pixel as RGBA 0-255 (5650 reads alpha 0).
#[inline]
fn read_fb(mem: &Memory, a: u32, fmt: u32) -> [u32; 4] {
    if fmt == 3 {
        return mem.peek32(a).to_le_bytes().map(|b| b as u32);
    }
    let v = mem.peek16(a) as u32;
    let c5 = |x: u32| (x << 3) | (x >> 2);
    match fmt {
        0 => [c5(v & 31), ((v >> 5) & 63) << 2 | ((v >> 5) & 63) >> 4, c5((v >> 11) & 31), 0],
        1 => [c5(v & 31), c5((v >> 5) & 31), c5((v >> 10) & 31), if v & 0x8000 != 0 { 255 } else { 0 }],
        _ => [(v & 15) * 17, ((v >> 4) & 15) * 17, ((v >> 8) & 15) * 17, ((v >> 12) & 15) * 17],
    }
}

/// RGBA 0-255 packed in a framebuffer format.
#[inline]
fn pack(fmt: u32, c: [u32; 4]) -> u32 {
    match fmt {
        0 => (c[0] >> 3) | ((c[1] >> 2) << 5) | ((c[2] >> 3) << 11),
        1 => (c[0] >> 3) | ((c[1] >> 3) << 5) | ((c[2] >> 3) << 10) | ((c[3] >> 7) << 15),
        2 => (c[0] >> 4) | ((c[1] >> 4) << 4) | ((c[2] >> 4) << 8) | ((c[3] >> 4) << 12),
        _ => c[0] | (c[1] << 8) | (c[2] << 16) | (c[3] << 24),
    }
}

/// Writes `n` copies of the `bpp`-byte value `v` from `a` on: straight into the buffer when the
/// run stays inside one region, else one write at a time (as the pixel path would).
fn fill(mem: &mut Memory, a: u32, bpp: u32, n: u32, v: u32) {
    let len = (n * bpp) as usize;
    if let Some(s) = mem.slice_mut(a)
        && s.len() >= len
    {
        if bpp == 4 {
            s[..len].as_chunks_mut::<4>().0.iter_mut().for_each(|p| *p = v.to_le_bytes());
        } else {
            s[..len].as_chunks_mut::<2>().0.iter_mut().for_each(|p| *p = (v as u16).to_le_bytes());
        }
        return;
    }
    for i in 0..n {
        if bpp == 4 {
            mem.write32(a + i * 4, v);
        } else {
            mem.write16(a + i * 2, v as u16);
        }
    }
}

/// Writes RGBA 0-255 in the framebuffer's format, keeping the bits set in `mask` (ABGR8888).
#[inline]
fn write_fb(mem: &mut Memory, a: u32, fmt: u32, c: [u32; 4], mask: u32) {
    let v = pack(fmt, c);
    if fmt == 3 {
        let v = if mask != 0 { (v & !mask) | (mem.peek32(a) & mask) } else { v };
        return mem.write32(a, v);
    }
    let m = if mask == 0 {
        0
    } else {
        match fmt {
            0 => ((mask & 0xF8) >> 3) | ((mask & 0xFC00) >> 5) | ((mask & 0xF8_0000) >> 8),
            1 => ((mask & 0xF8) >> 3) | ((mask & 0xF800) >> 6) | ((mask & 0xF8_0000) >> 9) | ((mask >> 16) & 0x8000),
            _ => ((mask & 0xF0) >> 4) | ((mask & 0xF000) >> 8) | ((mask & 0xF0_0000) >> 12) | ((mask >> 16) & 0xF000),
        }
    };
    let v = if m != 0 { (v & !m) | (mem.peek16(a) as u32 & m) } else { v };
    mem.write16(a, v as u16);
}
