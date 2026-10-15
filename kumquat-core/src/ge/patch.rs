//! Curved surfaces (pspgu.h sceGuDrawBezier / sceGuDrawSpline): a grid of control points from
//! the vertex array, tessellated into a grid of vertices that then draw as triangles, lines or
//! points (PATCH_PRIMITIVE). BEZIER's argument is (vcount << 8) | ucount: cubic Bezier patches
//! sharing their edge points, so each count is 3n + 1. SPLINE's adds the edge modes at bits
//! 16-17 (u) and 18-19 (v): a uniform cubic B-spline whose start (bit 0) and end (bit 1) are
//! open (the curve stops short of the end point) or, when clear, clamped to it.
//! PATCH_DIVISION (vlevel << 8) | ulevel splits each Bezier patch, or each spline segment,
//! into that many steps.
//!
//! Every vertex component (position, normal, colour, texture coordinates) is evaluated with the
//! same basis; without texture coordinates the vertices get the surface parameter, 0-1 across
//! each patch (Bezier) or across the whole surface (spline). Then each vertex is transformed
//! and lit like any other.

use super::vertex::{ClipV, Layout, Raw};
use super::{Ge, cmd};
use crate::mem::Memory;

/// Per sample along one direction: up to four (control point, weight) pairs and the surface
/// parameter for generated texture coordinates.
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
struct Axis {
    taps: Vec<([u32; 4], [f32; 4])>,
    param: Vec<f32>,
}

fn bernstein(t: f32) -> [f32; 4] {
    let s = 1.0 - t;
    [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t]
}

/// Bezier along one direction: `count` = 3 * patches + 1 points, `level` steps a patch.
fn bezier_axis(count: u32, level: u32) -> Axis {
    let patches = (count.saturating_sub(1) / 3).max(1);
    let level = level.max(1);
    let mut a = Axis { taps: Vec::new(), param: Vec::new() };
    for i in 0..=patches * level {
        let p = (i / level).min(patches - 1);
        let t = (i - p * level) as f32 / level as f32;
        a.taps.push(([0, 1, 2, 3].map(|k| (3 * p + k).min(count - 1)), bernstein(t)));
        a.param.push(t);
    }
    a
}

/// One cubic B-spline basis function's value at `t` over the knots `k[i..i + 5]`
/// (Cox-de Boor, 0/0 = 0).
fn basis(k: &[f32], i: usize, t: f32) -> f32 {
    let mut n = [0.0f32; 4];
    for (j, nj) in n.iter_mut().enumerate() {
        let (a, b) = (k[i + j], k[i + j + 1]);
        *nj = if a <= t && t < b { 1.0 } else { 0.0 };
    }
    for d in 1..=3 {
        for j in 0..4 - d {
            let (a0, a1) = (k[i + j], k[i + j + d]);
            let (b0, b1) = (k[i + j + 1], k[i + j + d + 1]);
            let l = if a1 > a0 { (t - a0) / (a1 - a0) * n[j] } else { 0.0 };
            let r = if b1 > b0 { (b1 - t) / (b1 - b0) * n[j + 1] } else { 0.0 };
            n[j] = l + r;
        }
    }
    n[0]
}

/// A uniform cubic B-spline along one direction: `count` >= 4 points make count - 3 segments
/// of `level` steps; `edge` bit 0 opens the start, bit 1 the end.
fn spline_axis(count: u32, level: u32, edge: u32) -> Axis {
    let count = count.max(4);
    let segs = count - 3;
    let level = level.max(1);
    // count + 4 knots: the segments span [0, segs]; a clamped end repeats its knot four times,
    // an open end keeps stepping.
    let mut k = Vec::with_capacity(count as usize + 4);
    for j in 0..3 {
        k.push(if edge & 1 != 0 { j as f32 - 3.0 } else { 0.0 });
    }
    for j in 0..=segs {
        k.push(j as f32);
    }
    for j in 1..=3 {
        k.push(if edge & 2 != 0 { (segs + j) as f32 } else { segs as f32 });
    }
    let steps = segs * level;
    let mut a = Axis { taps: Vec::new(), param: Vec::new() };
    for i in 0..=steps {
        let t = i as f32 / level as f32;
        // The segment holding t (the last step closes the last segment).
        let s = (i / level).min(segs - 1);
        // The basis evaluated just inside the end so the half-open intervals still cover it.
        let te = if i == steps { segs as f32 - 1e-4 } else { t };
        let mut w = [0.0f32; 4];
        let mut idx = [0u32; 4];
        for j in 0..4 {
            idx[j] = s + j as u32;
            w[j] = basis(&k, idx[j] as usize, te);
        }
        a.taps.push((idx, w));
        a.param.push(i as f32 / steps as f32);
    }
    a
}

impl Ge {
    /// BEZIER (`spline` false) or SPLINE.
    pub(super) fn patch(&mut self, mem: &mut Memory, arg: u32, spline: bool) {
        let l = Layout::new(self.reg(cmd::VTYPE));
        let (uc, vc) = (arg & 0xFF, (arg >> 8) & 0xFF);
        if uc == 0 || vc == 0 || l.through {
            return;
        }
        let div = self.reg(cmd::PATCH_DIVISION);
        let (ul, vl) = (div & 0xFF, (div >> 8) & 0xFF);
        let (ua, va) = if spline {
            (spline_axis(uc, ul, (arg >> 16) & 3), spline_axis(vc, vl, (arg >> 18) & 3))
        } else {
            (bezier_axis(uc, ul), bezier_axis(vc, vl))
        };
        let pts: Vec<Raw> = (0..uc * vc).map(|n| self.fetch(mem, &l, n)).collect();
        if l.index == 0 {
            self.vaddr += uc * vc * l.size * l.morphs;
        } else {
            self.iaddr += uc * vc * [0, 1, 2, 4][l.index as usize];
        }
        let (nu, nv) = (ua.taps.len(), va.taps.len());
        let mut grid: Vec<ClipV> = Vec::with_capacity(nu * nv);
        for (vi, (vidx, vw)) in va.taps.iter().enumerate() {
            for (ui, (uidx, uw)) in ua.taps.iter().enumerate() {
                let mut r = Raw::default();
                for (b, &wv) in vidx.iter().zip(vw) {
                    for (a, &wu) in uidx.iter().zip(uw) {
                        let w = wu * wv;
                        if w == 0.0 {
                            continue;
                        }
                        let p = &pts[((*b).min(vc - 1) * uc + (*a).min(uc - 1)) as usize];
                        for i in 0..3 {
                            r.pos[i] += p.pos[i] * w;
                            r.normal[i] += p.normal[i] * w;
                        }
                        for i in 0..2 {
                            r.uv[i] += p.uv[i] * w;
                        }
                        for i in 0..4 {
                            r.color[i] += p.color[i] * w;
                        }
                        // Skinning weights follow the nearest-weighted point: use the blend.
                        for i in 0..8 {
                            r.weights[i] += p.weights[i] * w;
                        }
                    }
                }
                if l.tc == 0 {
                    r.uv = [ua.param[ui], va.param[vi]];
                }
                grid.push(self.transform(&l, &r));
            }
        }
        self.prims += 1;
        if self.clut_stale() {
            self.flush(mem);
        }
        let mut pipe = self.pipe(false);
        self.batch.new_state();
        // Patches ignore the triangle cull state.
        pipe.cull = None;
        let at = |u: usize, v: usize| grid[v * nu + u];
        match self.reg(cmd::PATCH_PRIMITIVE) & 3 {
            1 => {
                for v in 0..nv {
                    for u in 1..nu {
                        self.line(mem, &pipe, &at(u - 1, v), &at(u, v));
                    }
                }
                for u in 0..nu {
                    for v in 1..nv {
                        self.line(mem, &pipe, &at(u, v - 1), &at(u, v));
                    }
                }
            }
            2 => grid.iter().for_each(|p| self.point(mem, &pipe, p)),
            _ => {
                for v in 1..nv {
                    for u in 1..nu {
                        let (a, b, c, d) = (at(u - 1, v - 1), at(u, v - 1), at(u - 1, v), at(u, v));
                        self.triangle(mem, &pipe, [a, c, b]);
                        self.triangle(mem, &pipe, [b, c, d]);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bases_sum_to_one() {
        for edge in 0..4 {
            let a = spline_axis(7, 4, edge);
            assert_eq!(a.taps.len(), 4 * 4 + 1);
            for (_, w) in &a.taps {
                let s: f32 = w.iter().sum();
                assert!((s - 1.0).abs() < 1e-3, "edge {edge}: {w:?}");
            }
        }
        // A clamped end passes through the end point.
        let a = spline_axis(5, 2, 0);
        assert!((a.taps[0].1[0] - 1.0).abs() < 1e-3);
        assert!((a.taps.last().unwrap().1[3] - 1.0).abs() < 1e-2);
        // An open (uniform) start weighs 1/6, 4/6, 1/6.
        let a = spline_axis(5, 2, 3);
        assert!((a.taps[0].1[1] - 4.0 / 6.0).abs() < 1e-3);
        let b = bezier_axis(7, 3);
        assert_eq!(b.taps.len(), 7);
        assert_eq!(b.taps[3].0, [3, 4, 5, 6]);
    }
}
