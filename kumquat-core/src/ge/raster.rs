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

use super::fast::Px;
use super::texture::Texture;
use super::vertex::{ClipV, Layout};
use super::{Ge, cmd};
use crate::mem::{Memory, VRAM_BASE, VRAM_SIZE};

/// A vertex in screen space: x, y pixels; z 0-65535; q = 1/w for perspective correction (u, v
/// and colour are stored pre-multiplied by q).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Sv {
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
#[derive(Clone)]
pub(super) struct Pipe {
    pub fb: u32,
    pub fb_stride: u32,
    pub fb_fmt: u32,
    pub zb: u32,
    pub zb_stride: u32,
    pub clip: [i32; 4],
    pub min_z: f32,
    pub max_z: f32,
    pub through: bool,
    pub clear: Option<u32>,
    pub tex: Option<Texture>,
    pub tex_func: u32,
    pub env: [u32; 3],
    pub alpha_test: Option<(u32, u32, u32)>,
    pub color_test: Option<(u32, u32, u32)>,
    pub stencil: Option<(u32, u32, u32, u32)>,
    pub depth: Option<u32>,
    pub depth_write: bool,
    pub blend: Option<(u32, u32, u32, u32, u32)>,
    pub mask: u32,
    flat: bool,
    pub fog: Option<[u32; 3]>,
    pub logic: Option<u32>,
    pub dither: Option<[i32; 16]>,
    /// Face culling: keep triangles whose screen-space signed area (y down) has this sign.
    pub cull: Option<bool>,
    /// The viewport (x scale, x centre, y scale, y centre, z scale, z centre) and the screen
    /// offset (OFFSET_X, OFFSET_Y in pixels), read once for the primitive's vertices.
    vp: [f32; 6],
    off: [f32; 2],
}

/// A triangle set up to draw: its vertices (counter-clockwise), edges, attributes and LOD
/// gradients, and its bounding box. Its rows and pixels come out of it with the same arithmetic
/// whether it is drawn at once or later from a batch (`batch.rs`).
#[derive(Clone)]
pub(super) struct Tri {
    v: [Sv; 3],
    area: f32,
    /// The top-left rule, per edge (edge i is opposite vertex i).
    pub bias: [bool; 3],
    /// The attributes as rows of eight lanes, one per vertex (uq, vq, the colour, fog, z), and q
    /// apart: the per-pixel interpolation and divisions run lane-wise.
    attr: [[f32; 8]; 3],
    qs: [f32; 3],
    flat: Option<[f32; 4]>,
    /// Whether the LOD is per pixel (from the plane gradients of uq, vq and q), else `lod`.
    pub per_pixel: bool,
    grads: [(f32, f32); 3],
    lod: f32,
    pub min_x: i32,
    pub max_x: i32,
    pub min_y: i32,
    pub max_y: i32,
}

impl Tri {
    /// Row y's covered run [l, r) within the bounding box, and the row's centre y.
    #[inline]
    pub(super) fn row(&self, y: i32) -> (i32, i32, f32) {
        let fy = y as f32 + 0.5;
        let v = &self.v;
        let edges = [(&v[1], &v[2]), (&v[2], &v[0]), (&v[0], &v[1])];
        let pass = |i: usize, x: i32, fy: f32| {
            let w = edge(edges[i].0, edges[i].1, x as f32 + 0.5, fy);
            !(w < 0.0 || (w == 0.0 && !self.bias[i]))
        };
        let (l, r) = row_span(&edges, &pass, self.min_x, self.max_x, fy);
        (l, r, fy)
    }

    /// A pixel's edge values, then its depth, colour, u, v, fog and q.
    #[inline(always)]
    #[allow(clippy::type_complexity)]
    pub(super) fn at(&self, x: i32, fy: f32) -> ([f32; 3], f32, [f32; 4], f32, f32, f32, f32) {
        let (v, attr, qs) = (&self.v, &self.attr, &self.qs);
        let fx = x as f32 + 0.5;
        let w = [edge(&v[1], &v[2], fx, fy), edge(&v[2], &v[0], fx, fy), edge(&v[0], &v[1], fx, fy)];
        let b = [w[0], w[1], w[2], 0.0].map(|e| e / self.area);
        let n: [f32; 8] = std::array::from_fn(|k| b[0] * attr[0][k] + b[1] * attr[1][k] + b[2] * attr[2][k]);
        let q = b[0] * qs[0] + b[1] * qs[1] + b[2] * qs[2];
        let d: [f32; 8] = std::array::from_fn(|k| n[k] / q);
        (w, n[7], self.flat.unwrap_or([d[2], d[3], d[4], d[5]]), d[0], d[1], d[6], q)
    }

    /// A pixel's level of detail: per pixel from u, v and q, or the triangle's.
    #[inline(always)]
    pub(super) fn lod_at(&self, u: f32, tv: f32, q: f32) -> f32 {
        if !self.per_pixel {
            return self.lod;
        }
        let [uqd, vqd, qd] = self.grads;
        // d(A/Q) = (dA - (A/Q) dQ) / Q.
        let (ux, uy) = ((uqd.0 - u * qd.0) / q, (uqd.1 - u * qd.1) / q);
        let (vx, vy) = ((vqd.0 - tv * qd.0) / q, (vqd.1 - tv * qd.1) / q);
        let rho2 = (ux * ux + vx * vx).max(uy * uy + vy * vy);
        if rho2 > 0.0 { 0.5 * rho2.log2() } else { 0.0 }
    }

    /// A covered pixel's attributes for the fast path.
    #[inline(always)]
    pub(super) fn px(&self, x: i32, fy: f32) -> Px {
        let (_, z, c, u, v, fog, q) = self.at(x, fy);
        Px { z, c, u, v, lod: self.lod_at(u, v, q), fog }
    }
}

/// What `setup` makes of a triangle: the triangle, and the LOD and eye distance (`Ge::lod`,
/// `Ge::lod_w`) it sets when textured.
pub(super) struct Setup {
    pub tri: Tri,
    pub lod: f32,
    pub lod_w: f32,
}

/// Sets up the screen-space triangle `v` drawn with `pipe` (the flat colour `flat_color`), or
/// `None` when none of it is drawn (no area, culled, outside the scissor). `lod` is the LOD an
/// untextured triangle keeps. A pure function of its inputs, so a batch runs it on any thread.
pub(super) fn setup(pipe: &Pipe, v: [Sv; 3], flat_color: [f32; 4], lod: f32) -> Option<Setup> {
    let area = (v[1].x - v[0].x) * (v[2].y - v[0].y) - (v[2].x - v[0].x) * (v[1].y - v[0].y);
    if area == 0.0 || !area.is_finite() {
        return None;
    }
    if let Some(positive) = pipe.cull
        && (area > 0.0) != positive
    {
        return None;
    }
    // Orient counter-clockwise (positive area) so one edge test fits both windings.
    let v = if area < 0.0 { [v[0], v[2], v[1]] } else { v };
    let area = area.abs();
    let min_x = (v.iter().map(|p| p.x).fold(f32::INFINITY, f32::min) - 0.5).ceil().max(pipe.clip[0] as f32) as i32;
    let max_x = (v.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max) - 0.5).ceil().min(pipe.clip[2] as f32 + 1.0) as i32;
    let min_y = (v.iter().map(|p| p.y).fold(f32::INFINITY, f32::min) - 0.5).ceil().max(pipe.clip[1] as f32) as i32;
    let max_y = (v.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max) - 0.5).ceil().min(pipe.clip[3] as f32 + 1.0) as i32;
    if min_x >= max_x || min_y >= max_y {
        return None;
    }
    // Edge i is opposite vertex i: e_i(p) > 0 inside. Top-left rule: a pixel on an edge
    // counts only for top or left edges.
    // With positive area (clockwise on a y-down screen) a left edge runs upward and the
    // top edge runs left to right.
    let top_left = |a: &Sv, b: &Sv| {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        (dy == 0.0 && dx > 0.0) || dy < 0.0
    };
    let bias = [top_left(&v[1], &v[2]), top_left(&v[2], &v[0]), top_left(&v[0], &v[1])];
    let (mut lod, mut lod_w) = (lod, 0.0);
    if pipe.tex.is_some() {
        // Level of detail, once per triangle: texel area over pixel area.
        let uv = v.map(|p| (p.uq / p.q, p.vq / p.q));
        let ta = ((uv[1].0 - uv[0].0) * (uv[2].1 - uv[0].1) - (uv[2].0 - uv[0].0) * (uv[1].1 - uv[0].1)).abs();
        lod = if ta > 0.0 { 0.5 * (ta / area).log2() } else { 0.0 };
        lod_w = 3.0 / (v[0].q + v[1].q + v[2].q);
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
    let grads = if per_pixel { [grad(&|p| p.uq), grad(&|p| p.vq), grad(&|p| p.q)] } else { Default::default() };
    let tri = Tri {
        v,
        area,
        bias,
        attr: v.map(|p| [p.uq, p.vq, p.cq[0], p.cq[1], p.cq[2], p.cq[3], p.fq, p.z]),
        qs: v.map(|p| p.q),
        flat: pipe.flat.then_some(flat_color),
        per_pixel,
        grads,
        lod,
        min_x,
        max_x,
        min_y,
        max_y,
    };
    Some(Setup { tri, lod, lod_w })
}

impl Ge {
    pub(super) fn pipe(&mut self, through: bool) -> Pipe {
        if self.enabled(cmd::TEXTURE_ENABLE) && (4..=7).contains(&(self.reg(cmd::TEX_FORMAT) & 0xF)) {
            self.refresh_clut();
        }
        // A new state: the batch's next triangle needs a new entry, and `prim_fast` a new value.
        self.batch.new_state();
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
            vp: [cmd::VP_XSCALE, cmd::VP_XCENTER, cmd::VP_YSCALE, cmd::VP_YCENTER, cmd::VP_ZSCALE, cmd::VP_ZCENTER].map(|c| self.regf(c)),
            off: [cmd::OFFSET_X, cmd::OFFSET_Y].map(|c| (r(c) & 0xFFFF) as f32 / 16.0),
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
            let ([xs, xc, ys, yc, zs, zc], [ox, oy]) = (pipe.vp, pipe.off);
            (v.pos[0] * q * xs + xc - ox, v.pos[1] * q * ys + yc - oy, v.pos[2] * q * zs + zc, q)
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
        // Each edge test is monotonic in x (the same float operations on a growing x; far out
        // the steps are coarse but never go back), so a row's covered pixels are one run. The
        // spans below find its ends exactly. Near-plane triangles project vertices to ~1e9
        // (Burnout's road); only vertices far enough out to overflow the edge products (about
        // 1e19) take the plain scan, so the bound below leaves a wide margin.
        let spans = !self.plain && v.iter().all(|p| p.x.abs() < 1e15 && p.y.abs() < 1e15);
        // Batched, it is set up (`setup`) and drawn on the pool.
        if spans && self.queue(mem, pipe, v, flat_color) {
            return;
        }
        let Some(s) = setup(pipe, v, flat_color, self.lod) else { return };
        if pipe.tex.is_some() {
            self.lod = s.lod;
            self.lod_w = s.lod_w;
        }
        let tri = s.tri;
        let (min_x, max_x, min_y, max_y) = (tri.min_x, tri.max_x, tri.min_y, tri.max_y);
        let (bias, per_pixel) = (tri.bias, tri.per_pixel);
        let fast = if spans { self.prim_fast(pipe) } else { None };
        // Drawn now: what the batch holds goes first.
        self.flush(mem);
        if let Some(f) = &fast
            && self.fast_rows(mem, pipe, f, (min_y, max_y), (min_x, max_x), |y| tri.row(y), |&fy, x| tri.px(x, fy))
        {
            return;
        }
        for y in min_y..max_y {
            let fy = y as f32 + 0.5;
            let (l, r) = if spans {
                let (l, r, _) = tri.row(y);
                (l, r)
            } else {
                (min_x, max_x)
            };
            if let Some(f) = &fast
                && self.fast_span(mem, pipe, f, y, l, r, |x| tri.px(x, fy))
            {
                continue;
            }
            let mut entered = false;
            for x in l..r {
                let (w, z, color, u, tv, fog, q) = tri.at(x, fy);
                if !spans && (0..3).any(|i| w[i] < 0.0 || (w[i] == 0.0 && !bias[i])) {
                    // Past the run nothing more on this row is inside.
                    if entered {
                        break;
                    }
                    continue;
                }
                entered = true;
                if per_pixel {
                    self.lod = tri.lod_at(u, tv, q);
                }
                self.fragment(mem, pipe, x, y, z, color, u, tv, fog);
            }
        }
    }

    /// A sprite: the rectangle between two corners, with the second vertex's colour and depth
    /// and the texture coordinates spread linearly across it.
    fn sprite(&mut self, mem: &mut Memory, pipe: &Pipe, a: &ClipV, b: &ClipV) {
        self.flush(mem);
        let (pa, pb) = (self.project(pipe, a, pipe.tex.as_ref()), self.project(pipe, b, pipe.tex.as_ref()));
        if let Some(flags) = pipe.clear
            && !self.plain
            && self.clear_fill(mem, pipe, &pa, &pb, b.color, flags)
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
        // u depends only on the column: work it out once per column, not once per pixel.
        let mut us = std::mem::take(&mut self.span_u);
        us.clear();
        us.extend((sx..ex).map(|x| if dx != 0.0 { ua + (ub - ua) * (x as f32 + 0.5 - pa.x) / dx } else { ua }));
        let fast = self.fast(pipe);
        let (lod, fog) = (self.lod, b.fog);
        let tv_at = |y: i32| if dy != 0.0 { va + (vb - va) * (y as f32 + 0.5 - pa.y) / dy } else { va };
        if let Some(f) = &fast
            && self.fast_rows(
                mem,
                pipe,
                f,
                (sy, ey),
                (sx, ex),
                |y| (sx, ex, tv_at(y)),
                |&tv, x| Px { z: pb.z, c: color, u: us[(x - sx) as usize], v: tv, lod, fog },
            )
        {
            self.span_u = us;
            return;
        }
        for y in sy..ey {
            let tv = tv_at(y);
            if let Some(f) = &fast
                && self.fast_span(mem, pipe, f, y, sx, ex, |x| Px { z: pb.z, c: color, u: us[(x - sx) as usize], v: tv, lod, fog })
            {
                continue;
            }
            for (x, &u) in (sx..ex).zip(&us) {
                self.fragment(mem, pipe, x, y, pb.z, color, u, tv, b.fog);
            }
        }
        self.span_u = us;
    }

    /// A clear-mode sprite (CLEAR_MODE `flags`) as row fills. With colour and alpha both on it is
    /// the same value in every pixel (what `fragment` writes in clear mode, without reading
    /// anything); with both off `fragment` writes each pixel's own value back, which changes
    /// nothing, so only depth is filled. Returns false, having drawn nothing, for the mixed cases,
    /// when colour and depth share memory (row fills would write in another order), or when the
    /// colour rectangle leaves VRAM (the pixel path would count those writes).
    fn clear_fill(&mut self, mem: &mut Memory, pipe: &Pipe, pa: &Sv, pb: &Sv, color: [f32; 4], flags: u32) -> bool {
        let (colour, depth) = (flags & 3, flags & 4 != 0);
        if colour != 0 && colour != 3 {
            return false;
        }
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
        if colour == 3 && depth && f0 < z1 && z0 < f1 {
            return false;
        }
        if colour == 0 && (f0 < VRAM_BASE || f1 > VRAM_BASE + 4 * VRAM_SIZE) {
            return false;
        }
        let z = pb.z.clamp(0.0, 65535.0) as u32;
        for y in sy..ey {
            if colour == 3 {
                fill(mem, pipe.fb + (y as u32 * pipe.fb_stride + sx as u32) * bpp, bpp, n, v);
            }
            if depth {
                fill(mem, pipe.zb + (y as u32 * pipe.zb_stride + sx as u32) * 2, 2, n, z);
            }
            self.pixels += n as u64;
        }
        true
    }

    pub(super) fn line(&mut self, mem: &mut Memory, pipe: &Pipe, a: &ClipV, b: &ClipV) {
        self.flush(mem);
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
        self.flush(mem);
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
            col = self::fog(col, fc, fog);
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

/// Fog: the colour moved toward the fog colour `fc` by 1 - `f` (`f` below 1; at or below 0, all
/// fog); alpha is kept.
#[inline(always)]
pub(super) fn fog(mut col: [u32; 4], fc: [u32; 3], f: f32) -> [u32; 4] {
    let f = f.max(0.0);
    for i in 0..3 {
        col[i] = (col[i] as f32 * f + fc[i] as f32 * (1.0 - f) + 0.5) as u32;
    }
    col
}

/// The edge function of a -> b at (x, y): positive on the inside of a positive-area triangle.
#[inline(always)]
fn edge(a: &Sv, b: &Sv, x: f32, y: f32) -> f32 {
    (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x)
}

/// The run [l, r) of pixels on the row at `fy` that pass all three edge tests (`pass`), within
/// [min_x, max_x). An edge whose test rises with x (dy < 0) bounds the run on the left, one that
/// falls (dy > 0) on the right, and a horizontal edge passes or fails the whole row. Each bound
/// starts from the edge's crossing and walks to the exact pixel with `pass` itself.
#[inline]
fn row_span(edges: &[(&Sv, &Sv); 3], pass: &impl Fn(usize, i32, f32) -> bool, min_x: i32, max_x: i32, fy: f32) -> (i32, i32) {
    let (mut l, mut r) = (min_x, max_x);
    for (i, (a, b)) in edges.iter().enumerate() {
        let dy = b.y - a.y;
        if dy == 0.0 {
            if !pass(i, min_x, fy) {
                return (min_x, min_x);
            }
            continue;
        }
        let cross = a.x + (b.x - a.x) * (fy - a.y) / dy;
        let guess = (cross - 0.5).ceil();
        let mut x = if guess.is_nan() { min_x } else { guess.clamp(min_x as f32, max_x as f32) as i32 };
        // The guess comes from the exact line, but far-out vertices quantise the edge test into
        // coarse steps (Burnout's near-plane triangles: ~1e10 a pixel), so the boundary may be
        // anywhere: from max_x the walk goes left, else in whichever direction it lies.
        if dy < 0.0 {
            // The first pixel that passes (max_x if none).
            if x == max_x || pass(i, x, fy) {
                while x > min_x && pass(i, x - 1, fy) {
                    x -= 1;
                }
            } else {
                while x < max_x && !pass(i, x, fy) {
                    x += 1;
                }
            }
            l = l.max(x);
        } else {
            // The first pixel that fails (max_x if none).
            if x == max_x || !pass(i, x, fy) {
                while x > min_x && !pass(i, x - 1, fy) {
                    x -= 1;
                }
            } else {
                while x < max_x && pass(i, x, fy) {
                    x += 1;
                }
            }
            r = r.min(x);
        }
    }
    (l, r.max(l))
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
#[inline(always)]
pub(super) fn test(func: u32, a: u32, b: u32) -> bool {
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

#[inline(always)]
pub(super) fn stencil_op(op: u32, s: u32, r: u32) -> u32 {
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
#[inline(always)]
pub(super) fn tex_func(f: u32, c: [u32; 4], t: [u32; 4], env: [u32; 3]) -> [u32; 4] {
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

#[inline(always)]
pub(super) fn blend(s: [u32; 4], d: [u32; 4], sa: u32, da: u32, op: u32, fixa: u32, fixb: u32) -> [u32; 4] {
    if (sa, da, op) == (2, 3, 0) {
        // The common case (source alpha, one minus source alpha, add), computed directly.
        let (a, b) = (s[3], 255 - s[3]);
        return [(s[0] * a + d[0] * b) / 255, (s[1] * a + d[1] * b) / 255, (s[2] * a + d[2] * b) / 255, s[3]];
    }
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
    unpack(fmt, if fmt == 3 { mem.peek32(a) } else { mem.peek16(a) as u32 })
}

/// A framebuffer value in format `fmt` as RGBA 0-255.
#[inline(always)]
pub(super) fn unpack(fmt: u32, v: u32) -> [u32; 4] {
    let c5 = |x: u32| (x << 3) | (x >> 2);
    match fmt {
        0 => [c5(v & 31), ((v >> 5) & 63) << 2 | ((v >> 5) & 63) >> 4, c5((v >> 11) & 31), 0],
        1 => [c5(v & 31), c5((v >> 5) & 31), c5((v >> 10) & 31), if v & 0x8000 != 0 { 255 } else { 0 }],
        2 => [(v & 15) * 17, ((v >> 4) & 15) * 17, ((v >> 8) & 15) * 17, ((v >> 12) & 15) * 17],
        _ => v.to_le_bytes().map(|b| b as u32),
    }
}

/// The write mask (ABGR8888, set bits kept) in the bits of framebuffer format `fmt`.
#[inline(always)]
pub(super) fn fb_mask(fmt: u32, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    match fmt {
        0 => ((mask & 0xF8) >> 3) | ((mask & 0xFC00) >> 5) | ((mask & 0xF8_0000) >> 8),
        1 => ((mask & 0xF8) >> 3) | ((mask & 0xF800) >> 6) | ((mask & 0xF8_0000) >> 9) | ((mask >> 16) & 0x8000),
        2 => ((mask & 0xF0) >> 4) | ((mask & 0xF000) >> 8) | ((mask & 0xF0_0000) >> 12) | ((mask >> 16) & 0xF000),
        _ => mask,
    }
}

/// RGBA 0-255 packed in a framebuffer format.
#[inline(always)]
pub(super) fn pack(fmt: u32, c: [u32; 4]) -> u32 {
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
    if let Some(s) = mem.slice_mut_n(a, len)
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
    let m = fb_mask(fmt, mask);
    if fmt == 3 {
        let v = if m != 0 { (v & !m) | (mem.peek32(a) & m) } else { v };
        return mem.write32(a, v);
    }
    let v = if m != 0 { (v & !m) | (mem.peek16(a) as u32 & m) } else { v };
    mem.write16(a, v as u16);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::{RAM_BASE, VRAM_BASE};

    /// A small LCG: the same stream on every run.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }
        fn f(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * (self.next() as f32 / (1u32 << 31) as f32)
        }
        /// Now and then snapped to a whole or half pixel, for exact edge and centre hits.
        fn coord(&mut self, lo: f32, hi: f32) -> f32 {
            let c = self.f(lo, hi);
            match self.next() % 4 {
                0 => c.round(),
                1 => c.floor() + 0.5,
                _ => c,
            }
        }
    }

    /// Draws the same random scene into a fresh memory and returns VRAM and the pixel count.
    /// Mode 0 is the plain rasteriser, 1 the fast paths on one thread, 2 on four threads with
    /// every primitive drawn in bands.
    fn scene(mode: u32, setup: u32) -> (Vec<u8>, u64) {
        let mut ge = Ge::default();
        let mut mem = Memory::new();
        ge.plain = mode == 0;
        ge.threads = if mode == 2 { 4 } else { 1 };
        ge.thread_min = 0;
        let mut rng = Rng(0x6b75_6d71 + setup as u64);
        // 64 KB of random texels in RAM and in VRAM (past the buffers), a random CLUT.
        for i in 0..0x1_0000 {
            mem.write8(RAM_BASE + 0x80_0000 + i, rng.next() as u8);
            mem.write8(VRAM_BASE + 0x18_0000 + i, rng.next() as u8);
        }
        for b in ge.clut.iter_mut() {
            *b = rng.next() as u8;
        }
        let r = &mut ge.regs;
        // Per setup: framebuffer format, texture format (None: untextured), swizzled, filter
        // (min | mag << 8), wrap, texture function, blend, depth (test, write), dither, mask,
        // texture in VRAM, flat shading.
        let (fb_fmt, tex, swz, filter, wrap, tfx, blend, depth, dither, mask, in_vram, flat) = match setup {
            0 => (3, None, false, 0, 0, 0, Some(2 | (3 << 4)), None, false, 0, false, false),
            1 => (3, Some(5), true, 0x101, 0, 0x100, Some(2 | (3 << 4)), None, false, 0, false, false),
            2 => (1, Some(5), true, 0x101, 0, 0x100, Some(2 | (3 << 4)), Some((7, true)), true, 0, false, false),
            3 => (0, Some(4), false, 0x100, 0, 0x100, None, Some((4, false)), false, 0x00FF_00F0, false, false),
            4 => (2, Some(3), true, 0x001, 0x101, 0x101, Some(0xA | (0xA << 4) | (1 << 8)), None, true, 0xFF00_0000, false, false),
            5 => (3, Some(1), false, 0x101, 0x101, 0x10002, Some(2 | (3 << 4)), Some((6, true)), false, 0, false, true),
            6 => (3, Some(5), false, 0x101, 0, 0x100, Some(2 | (3 << 4)), None, false, 0, true, false),
            // The depth buffer inside the colour buffer: rows alias, the fast paths step aside.
            7 => (3, Some(5), true, 0x101, 0, 0x100, Some(2 | (3 << 4)), Some((7, true)), false, 0, false, false),
            // Stencil (below): Ratchet's state, and a masked EQUAL test on 4444.
            8 => (3, Some(4), true, 0x101, 0, 0x10100, Some(2 | (3 << 4)), Some((6, false)), false, 0, false, false),
            // Mipmaps (`mip` below): Burnout's state (swizzled CLUT8, linear within and between
            // levels, auto LOD per pixel); CLUT4 in VRAM, nearest level, constant LOD; 8888,
            // nearest within levels and linear between them, slope LOD.
            10 => (3, Some(5), true, 0x107, 0, 0x100, Some(2 | (3 << 4)), Some((7, true)), false, 0, false, false),
            11 => (1, Some(4), false, 0x005, 0x101, 0x100, None, Some((4, true)), true, 0, true, false),
            12 => (3, Some(3), false, 0x106, 0, 0x101, Some(2 | (3 << 4)), None, false, 0, false, false),
            _ => (2, Some(5), false, 0x001, 0, 0x100, Some(2 | (3 << 4)), Some((4, true)), false, 0, false, false),
        };
        r[cmd::FBP as usize] = 0;
        r[cmd::FBW as usize] = 512;
        r[cmd::FB_FORMAT as usize] = fb_fmt;
        r[cmd::ZBP as usize] = if setup == 7 { 0x04_0000 } else { 0x08_8000 };
        r[cmd::ZBW as usize] = 512;
        r[cmd::SCISSOR2 as usize] = 479 | (271 << 10);
        r[cmd::MAX_Z as usize] = 0xFFFF;
        r[cmd::SHADE_MODE as usize] = if flat { 0 } else { 1 };
        r[cmd::MASK_COLOR as usize] = mask & 0xFF_FFFF;
        r[cmd::MASK_ALPHA as usize] = mask >> 24;
        if let Some(b) = blend {
            r[cmd::BLEND_ENABLE as usize] = 1;
            r[cmd::BLEND_MODE as usize] = b;
            r[cmd::BLEND_FIXA as usize] = 0x40_80C0;
            r[cmd::BLEND_FIXB as usize] = 0x20_1008;
        }
        if let Some(fmt) = tex {
            r[cmd::TEXTURE_ENABLE as usize] = 1;
            r[cmd::TEX_FORMAT as usize] = fmt;
            r[cmd::TEX_MODE as usize] = swz as u32;
            r[cmd::TEX_ADDR0 as usize] = if in_vram { 0x18_0000 } else { 0x80_0000 };
            r[cmd::TEX_BUFW0 as usize] = 64 | (if in_vram { 0x04 } else { 0x08 } << 16);
            r[cmd::TEX_SIZE0 as usize] = 6 | (6 << 8);
            r[cmd::TEX_FILTER as usize] = filter;
            r[cmd::TEX_WRAP as usize] = wrap;
            r[cmd::TEX_FUNC as usize] = tfx;
            r[cmd::TEX_ENV_COLOR as usize] = 0x30_6090;
            r[cmd::CLUT_FORMAT as usize] = (if fmt == 4 { 1 } else { 3 }) | (0xFF << 8) | (if fmt == 4 { 2 << 2 } else { 0 });
            r[cmd::ALPHA_TEST_ENABLE as usize] = 1;
            r[cmd::ALPHA_TEST as usize] = 6 | (0x10 << 8) | (0xFF << 16);
        }
        // Mipmaps: TEX_LEVEL mode and bias (in sixteenths); four levels, 64 down to 8 texels.
        let mip = match setup {
            10 => Some((0, 0i8)),
            11 => Some((1, 24)),
            12 => Some((2, -8)),
            _ => None,
        };
        if let Some((mode, bias)) = mip {
            let base = if in_vram { 0x18_0000 } else { 0x80_0000 };
            r[cmd::TEX_MODE as usize] |= 3 << 16;
            r[cmd::TEX_LEVEL as usize] = mode | ((bias as u8 as u32) << 16);
            r[cmd::TEX_LOD_SLOPE as usize] = 0.02f32.to_bits() >> 8;
            for n in 1..4usize {
                r[cmd::TEX_ADDR0 as usize + n] = base + [0, 0x4000, 0x6000, 0x7000][n];
                r[cmd::TEX_BUFW0 as usize + n] = (64 >> n) | (r[cmd::TEX_BUFW0 as usize] & 0xF_0000);
                r[cmd::TEX_SIZE0 as usize + n] = (6 - n as u32) | ((6 - n as u32) << 8);
            }
        }
        // Texture coordinates spread wide enough to minify, for the mipmapped scenes.
        let uv = if mip.is_some() { 1500.0 } else { 80.0 };
        // Fog (setups 10 and 12): factors from beyond the fog to beyond none.
        let fogged = matches!(setup, 10 | 12);
        if fogged {
            r[cmd::FOG_ENABLE as usize] = 1;
            r[cmd::FOG_COLOR as usize] = 0x70_A0C8;
        }
        match setup {
            // ALWAYS, ref 0x40; ops: sfail KEEP, zfail INCR, zpass REPLACE.
            8 => {
                r[cmd::STENCIL_ENABLE as usize] = 1;
                r[cmd::STENCIL_TEST as usize] = 1 | (0x40 << 8) | (0xFF << 16);
                r[cmd::STENCIL_OP as usize] = (4 << 8) | (2 << 16);
            }
            // EQUAL to 0x30 under mask 0xF0; ops: sfail DECR, zfail ZERO, zpass INVERT.
            9 => {
                r[cmd::STENCIL_ENABLE as usize] = 1;
                r[cmd::STENCIL_TEST as usize] = 2 | (0x30 << 8) | (0xF0 << 16);
                r[cmd::STENCIL_OP as usize] = 5 | (1 << 8) | (3 << 16);
            }
            _ => {}
        }
        if let Some((func, write)) = depth {
            r[cmd::Z_TEST_ENABLE as usize] = 1;
            r[cmd::Z_TEST as usize] = func;
            r[cmd::Z_MASK as usize] = !write as u32;
        }
        if dither {
            r[cmd::DITHER_ENABLE as usize] = 1;
            r[cmd::DITH0 as usize] = 0x1234;
            r[cmd::DITH0 as usize + 2] = 0xF0E1;
        }
        let mut pipe = ge.pipe(false);
        for i in 0..800 {
            if i == 400 && tex.is_some() {
                // Another CLUT halfway: a batch must draw each triangle with its own.
                for b in ge.clut.iter_mut() {
                    *b = b.wrapping_mul(7).wrapping_add(77);
                }
                ge.clut_rgba_fmt = u32::MAX;
                pipe = ge.pipe(false);
            }
            let mut v = [0; 3].map(|_| {
                let q = rng.f(0.05, 2.0);
                let c = [0; 4].map(|_| rng.f(0.0, 255.0));
                Sv {
                    x: rng.coord(-40.0, 520.0),
                    y: rng.coord(-40.0, 310.0),
                    z: rng.f(0.0, 65535.0),
                    q,
                    uq: rng.f(-uv, uv) * q,
                    vq: rng.f(-uv, uv) * q,
                    cq: c.map(|c| c * q),
                    fq: if fogged { rng.f(-0.3, 1.3) * q } else { q },
                }
            });
            if i % 25 == 0 {
                // A vertex far out, as a near-plane triangle projects it.
                v[0].x = rng.f(-3e9, 3e9);
                v[0].y = rng.f(-3e8, 3e8);
            }
            ge.raster_tri(&mut mem, &pipe, v, [255.0, 128.0, 64.0, 200.0]);
        }
        // Sprites (through mode) and clears.
        let mut through = ge.pipe(true);
        let corner = |rng: &mut Rng| ClipV {
            pos: [rng.coord(-20.0, 500.0), rng.coord(-20.0, 290.0), rng.f(0.0, 65535.0), 1.0],
            uv: [rng.f(-64.0, 128.0), rng.f(-64.0, 128.0)],
            color: [0; 4].map(|_| rng.f(0.0, 255.0)),
            fog: 1.0,
        };
        for i in 0..400 {
            through.clear = (i % 5 == 0).then_some([7, 3, 4, 0, 5][(i / 5) % 5]);
            let (a, b) = (corner(&mut rng), corner(&mut rng));
            ge.sprite(&mut mem, &through, &a, &b);
        }
        ge.flush(&mut mem);
        (mem.vram.clone(), ge.pixels)
    }

    /// Lumines' title layers: full-screen through-mode quads (two triangles each) of a
    /// 512x512 swizzled CLUT8 texture, bilinear, modulated, alpha-tested and blended into
    /// 8888. `cargo test --release -p kumquat-core raster_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn raster_speed() {
        for (name, plain, linear, sprite) in [
            ("fast", false, true, false),
            ("plain", true, true, false),
            ("fast nearest", false, false, false),
            ("fast sprite", false, true, true),
        ] {
            let mut ge = Ge::default();
            let mut mem = Memory::new();
            ge.plain = plain;
            let mut rng = Rng(7);
            for i in 0..512 * 512 {
                mem.write8(RAM_BASE + 0x80_0000 + i, rng.next() as u8);
            }
            for b in ge.clut.iter_mut() {
                *b = rng.next() as u8 | 0x80;
            }
            let r = &mut ge.regs;
            r[cmd::FBW as usize] = 512;
            r[cmd::FB_FORMAT as usize] = 3;
            r[cmd::SCISSOR2 as usize] = 479 | (271 << 10);
            r[cmd::MAX_Z as usize] = 0xFFFF;
            r[cmd::SHADE_MODE as usize] = 1;
            r[cmd::BLEND_ENABLE as usize] = 1;
            r[cmd::BLEND_MODE as usize] = 2 | (3 << 4);
            r[cmd::TEXTURE_ENABLE as usize] = 1;
            r[cmd::TEX_FORMAT as usize] = 5;
            r[cmd::TEX_MODE as usize] = 1;
            r[cmd::TEX_ADDR0 as usize] = 0x80_0000;
            r[cmd::TEX_BUFW0 as usize] = 512 | (0x08 << 16);
            r[cmd::TEX_SIZE0 as usize] = 9 | (9 << 8);
            r[cmd::TEX_FILTER as usize] = if linear { 0x101 } else { 0 };
            r[cmd::TEX_FUNC as usize] = 0x100;
            r[cmd::CLUT_FORMAT as usize] = 3 | (0xFF << 8);
            r[cmd::ALPHA_TEST_ENABLE as usize] = 1;
            r[cmd::ALPHA_TEST as usize] = 6 | (0xFF << 16);
            let pipe = ge.pipe(true);
            let v = |x: f32, y: f32| ClipV { pos: [x, y, 0.0, 1.0], uv: [x, y], color: [255.0, 255.0, 255.0, 160.0], fog: 1.0 };
            let quad = [v(0.0, 0.0), v(480.0, 0.0), v(0.0, 272.0), v(480.0, 272.0)];
            let start = std::time::Instant::now();
            for _ in 0..40 {
                if sprite {
                    ge.sprite(&mut mem, &pipe, &quad[0], &quad[3]);
                } else {
                    ge.triangle(&mut mem, &pipe, [quad[0], quad[1], quad[2]]);
                    ge.triangle(&mut mem, &pipe, [quad[2], quad[1], quad[3]]);
                }
            }
            let t = start.elapsed().as_secs_f64();
            eprintln!("{name}: {:.2} ns/pixel ({} pixels)", t * 1e9 / ge.pixels as f64, ge.pixels);
        }
    }

    #[test]
    fn bilerp_on_a_texel_centre_is_the_texel() {
        // Texture::filter skips the blend when both fractions are 0: check it would give t0.
        // Channels are independent: every first texel against extreme and middle neighbours.
        let edge = [0u8, 1, 127, 128, 254, 255];
        for a in 0..=255u8 {
            for b in edge {
                for c in edge {
                    for d in edge {
                        let t = [[a; 4], [b; 4], [c; 4], [d; 4]];
                        assert_eq!(super::super::texture::bilerp(t, 0.0, 0.0), t[0]);
                    }
                }
            }
        }
    }

    #[test]
    fn floor_i32_is_floor() {
        let special = [
            0.0,
            -0.0,
            0.5,
            -0.5,
            1.0,
            -1.0,
            -1e-30,
            8388607.5,
            -8388607.5,
            2147483520.0,
            -2147483648.0,
            2147483648.0,
            -2147483904.0,
            1e30,
            -1e30,
        ];
        let all = special.into_iter().chain([f32::INFINITY, f32::NEG_INFINITY, f32::NAN, f32::MIN_POSITIVE, -f32::MIN_POSITIVE]);
        for x in all.chain((0..2_000_000).map(|i| (i as f32 - 1_000_000.0) / 977.0)) {
            assert_eq!(super::super::texture::floor_i32(x), x.floor() as i32, "{x}");
        }
    }

    #[test]
    fn fast_paths_match_the_plain_rasteriser() {
        for setup in 0..13 {
            let (plain, n) = scene(0, setup);
            assert!(n > 100_000, "setup {setup}: the scene draws ({n} pixels)");
            for mode in [1, 2] {
                let (fast, m) = scene(mode, setup);
                assert_eq!(n, m, "setup {setup}, mode {mode}: pixel counts");
                let diff = plain.iter().zip(&fast).position(|(a, b)| a != b);
                assert_eq!(diff, None, "setup {setup}, mode {mode}: first differing VRAM byte");
            }
        }
    }
}
