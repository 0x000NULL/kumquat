//! Vertex decoding and transform. VTYPE (pspgu.h GU_*_BITS) gives each component's format; a
//! vertex holds, in this order, the skinning weights, the texture coordinates, the colour, the
//! normal and the position, each aligned to its own element size, and the whole vertex is padded
//! to its largest element. With VTYPE bit 23 (through mode) positions are screen coordinates and
//! texture coordinates are texels; otherwise the vertex goes through the world, view and
//! projection matrices and the viewport.

use super::{Ge, cmd, f24_to_f32};
use crate::mem::Memory;

/// A vertex in clip space (screen space with w = 1 in through mode), ready for clipping.
#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct ClipV {
    pub pos: [f32; 4],
    /// Texture coordinates: texels in through mode, else normalised (scaled and offset).
    pub uv: [f32; 2],
    /// RGBA, 0-255.
    pub color: [f32; 4],
    /// The fog factor: 1 = no fog, 0 = all fog colour.
    pub fog: f32,
}

/// Where each component sits in a vertex, and its format (0 = absent).
#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Layout {
    pub size: u32,
    pub weights: u32,
    pub nweights: u32,
    pub w_off: u32,
    pub tc: u32,
    pub tc_off: u32,
    pub col: u32,
    pub col_off: u32,
    pub nrm: u32,
    pub nrm_off: u32,
    pub pos: u32,
    pub pos_off: u32,
    pub morphs: u32,
    pub through: bool,
    pub index: u32,
}

fn elem_size(fmt: u32) -> u32 {
    [0, 1, 2, 4][fmt as usize & 3]
}

fn align(v: u32, a: u32) -> u32 {
    (v + a - 1) & !(a - 1)
}

impl Layout {
    pub fn new(vtype: u32) -> Layout {
        let mut l = Layout {
            weights: (vtype >> 9) & 3,
            nweights: ((vtype >> 14) & 7) + 1,
            tc: vtype & 3,
            col: (vtype >> 2) & 7,
            nrm: (vtype >> 5) & 3,
            pos: (vtype >> 7) & 3,
            morphs: ((vtype >> 18) & 7) + 1,
            through: vtype & (1 << 23) != 0,
            index: (vtype >> 11) & 3,
            ..Default::default()
        };
        let (mut off, mut max) = (0u32, 1u32);
        let mut place = |fmt_size: u32, count: u32, at: &mut u32| {
            if fmt_size == 0 {
                return;
            }
            off = align(off, fmt_size);
            *at = off;
            off += fmt_size * count;
            max = max.max(fmt_size);
        };
        place(elem_size(l.weights), l.nweights, &mut l.w_off);
        place(elem_size(l.tc), 2, &mut l.tc_off);
        let col_size = match l.col {
            4..=6 => 2,
            7 => 4,
            _ => 0,
        };
        if col_size == 0 {
            l.col = 0;
        }
        place(col_size, 1, &mut l.col_off);
        place(elem_size(l.nrm), 3, &mut l.nrm_off);
        place(elem_size(l.pos), 3, &mut l.pos_off);
        l.size = align(off, max);
        l
    }
}

/// Reads element `i` of a component of format `fmt` at `a`: signed fixed point (positions,
/// normals), or unsigned (texture coordinates, weights) when `unsigned`; raw integers when
/// `raw` (through-mode positions and texture coordinates).
#[inline]
fn read(mem: &Memory, a: u32, fmt: u32, i: u32, unsigned: bool, raw: bool) -> f32 {
    match fmt {
        1 => {
            let b = mem.peek8(a + i);
            match (raw, unsigned) {
                (true, true) => b as f32,
                (true, false) => b as i8 as f32,
                (false, true) => b as f32 / 128.0,
                (false, false) => b as i8 as f32 / 128.0,
            }
        }
        2 => {
            let h = mem.peek16(a + 2 * i);
            match (raw, unsigned) {
                (true, true) => h as f32,
                (true, false) => h as i16 as f32,
                (false, true) => h as f32 / 32768.0,
                (false, false) => h as i16 as f32 / 32768.0,
            }
        }
        3 => f32::from_bits(mem.peek32(a + 4 * i)),
        _ => 0.0,
    }
}

/// A colour in one of the vertex formats, as RGBA 0-255.
pub fn color(fmt: u32, v: u32) -> [f32; 4] {
    let c5 = |x: u32| ((x << 3) | (x >> 2)) as f32;
    match fmt {
        4 => [c5(v & 31), (((v >> 5) & 63) << 2 | ((v >> 5) & 63) >> 4) as f32, c5((v >> 11) & 31), 255.0],
        5 => [c5(v & 31), c5((v >> 5) & 31), c5((v >> 10) & 31), if v & 0x8000 != 0 { 255.0 } else { 0.0 }],
        6 => [((v & 15) * 17) as f32, (((v >> 4) & 15) * 17) as f32, (((v >> 8) & 15) * 17) as f32, (((v >> 12) & 15) * 17) as f32],
        _ => [(v & 0xFF) as f32, ((v >> 8) & 0xFF) as f32, ((v >> 16) & 0xFF) as f32, (v >> 24) as f32],
    }
}

/// One decoded vertex before transform: model-space position, normal, uv, colour.
#[derive(Clone, Copy, Default)]
pub(super) struct Raw {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub weights: [f32; 8],
}

impl Ge {
    fn decode_raw(&self, mem: &Memory, l: &Layout, a: u32) -> Raw {
        let mut r = Raw::default();
        let raw = l.through;
        if l.weights != 0 {
            for i in 0..l.nweights.min(8) {
                r.weights[i as usize] = read(mem, a + l.w_off, l.weights, i, true, false);
            }
        }
        if l.tc != 0 {
            for i in 0..2 {
                r.uv[i] = read(mem, a + l.tc_off, l.tc, i as u32, true, raw);
            }
        }
        r.color = if l.col != 0 {
            let v = if l.col == 7 { mem.peek32(a + l.col_off) } else { mem.peek16(a + l.col_off) as u32 };
            color(l.col, v)
        } else {
            let c = self.reg(cmd::AMBIENT_COLOR);
            let mut col = color(7, c);
            col[3] = (self.reg(cmd::AMBIENT_ALPHA) & 0xFF) as f32;
            col
        };
        if l.nrm != 0 {
            for i in 0..3 {
                r.normal[i] = read(mem, a + l.nrm_off, l.nrm, i as u32, false, raw);
            }
        }
        for i in 0..3 {
            // Through mode: x and y are signed, z is unsigned.
            r.pos[i] = read(mem, a + l.pos_off, l.pos, i as u32, raw && i == 2, raw);
        }
        r
    }

    /// Decodes vertex `n` of the current vertex array (through the index buffer if any) and
    /// transforms it to clip space.
    pub(super) fn vertex(&self, mem: &Memory, l: &Layout, n: u32) -> ClipV {
        let r = self.fetch(mem, l, n);
        self.transform(l, &r)
    }

    /// Decodes vertex `n` of the current vertex array (through the index buffer if any), with
    /// the morph targets blended.
    pub(super) fn fetch(&self, mem: &Memory, l: &Layout, n: u32) -> Raw {
        let idx = match l.index {
            1 => mem.peek8(self.iaddr + n) as u32,
            2 => mem.peek16(self.iaddr + 2 * n) as u32,
            3 => mem.peek32(self.iaddr + 4 * n),
            _ => n,
        };
        let base = self.vaddr + idx * l.size * l.morphs;
        let mut r = self.decode_raw(mem, l, base);
        if l.morphs > 1 {
            // Morphing: the copies blended by the morph weights.
            let mut acc = Raw::default();
            for m in 0..l.morphs {
                let w = self.regf(0x2C + m);
                let x = if m == 0 { r } else { self.decode_raw(mem, l, base + m * l.size) };
                for i in 0..3 {
                    acc.pos[i] += x.pos[i] * w;
                    acc.normal[i] += x.normal[i] * w;
                }
                for i in 0..2 {
                    acc.uv[i] += x.uv[i] * w;
                }
                for i in 0..4 {
                    acc.color[i] += x.color[i] * w;
                }
            }
            acc.weights = r.weights;
            r = acc;
        }
        r
    }

    /// A decoded vertex to clip space: skinning, the world, view and projection matrices,
    /// lighting, fog and texture-coordinate generation.
    pub(super) fn transform(&self, l: &Layout, r: &Raw) -> ClipV {
        if l.through {
            return ClipV { pos: [r.pos[0], r.pos[1], r.pos[2], 1.0], uv: r.uv, color: r.color, fog: 1.0 };
        }
        let (mut p, mut n) = (r.pos, r.normal);
        if l.weights != 0 {
            let (mut s, mut sn) = ([0.0f32; 3], [0.0f32; 3]);
            for b in 0..l.nweights.min(8) as usize {
                let w = r.weights[b];
                if w != 0.0 {
                    let t = mul43(&self.bones[b], p);
                    let tn = mul33(&self.bones[b], n);
                    for i in 0..3 {
                        s[i] += t[i] * w;
                        sn[i] += tn[i] * w;
                    }
                }
            }
            p = s;
            n = sn;
        }
        let world = mul43(&self.world, p);
        let mut wn = mul33(&self.world, n);
        if self.reg(cmd::NORMAL_REVERSE) & 1 != 0 {
            wn = wn.map(|x| -x);
        }
        let view = mul43(&self.view, world);
        let color = if self.enabled(cmd::LIGHTING_ENABLE) { self.light(world, wn, r.color, l.col != 0) } else { r.color };
        let fog = if self.enabled(cmd::FOG_ENABLE) {
            // Linear fog on eye distance (-z in view space): FOG1 = far, FOG2 = 1 / (far - near).
            ((self.regf(cmd::FOG_FAR) + view[2]) * self.regf(cmd::FOG_RANGE)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let pr = &self.proj;
        let mut clip = [0.0f32; 4];
        for (j, c) in clip.iter_mut().enumerate() {
            *c = pr[j] * view[0] + pr[4 + j] * view[1] + pr[8 + j] * view[2] + pr[12 + j];
        }
        let uv = match self.reg(cmd::TEX_MAP_MODE) & 3 {
            2 => {
                // Environment mapping: u and v from the normal against two lights' directions.
                let sel = self.reg(cmd::TEX_SHADE_MAP);
                let nn = normalize(wn);
                let axis = |i: u32| {
                    let b = (cmd::LIGHT0_POS + 3 * (i & 3)) as usize;
                    normalize([f24_to_f32(self.regs[b]), f24_to_f32(self.regs[b + 1]), f24_to_f32(self.regs[b + 2])])
                };
                [(1.0 + dot(nn, axis(sel & 3))) * 0.5, (1.0 + dot(nn, axis((sel >> 8) & 3))) * 0.5]
            }
            1 => {
                // Projection mapping from the model position through the texture matrix.
                let t = mul43(&self.tgen, r.pos);
                let q = if t[2] != 0.0 { t[2] } else { 1.0 };
                [t[0] / q, t[1] / q]
            }
            _ => [
                r.uv[0] * self.regf(cmd::TEX_SCALE_U) + self.regf(cmd::TEX_OFFSET_U),
                r.uv[1] * self.regf(cmd::TEX_SCALE_V) + self.regf(cmd::TEX_OFFSET_V),
            ],
        };
        ClipV { pos: clip, uv, color, fog }
    }

    /// Lighting, per vertex in world space: emissive + global ambient x material ambient, plus
    /// for each enabled light its ambient, diffuse (N.L, or (N.L)^power for powered diffuse) and
    /// specular (Blinn: (N.H)^power, the eye taken from the view matrix) terms, attenuated by
    /// distance and the spot cone. Light type register: bits 0-1 the components (0 diffuse,
    /// 1 diffuse and specular, 2 powered diffuse), bits 8-9 the kind (0 directional, 1 point,
    /// 2 spot); MATERIAL_UPDATE says which material colours come from the vertex colour.
    fn light(&self, p: [f32; 3], n: [f32; 3], vcolor: [f32; 4], has_color: bool) -> [f32; 4] {
        let rgb = |c: u32| {
            let v = self.reg(c);
            [(v & 0xFF) as f32 / 255.0, ((v >> 8) & 0xFF) as f32 / 255.0, ((v >> 16) & 0xFF) as f32 / 255.0]
        };
        let from_vertex = if has_color { self.reg(cmd::MATERIAL_UPDATE) & 7 } else { 0 };
        let vc = [vcolor[0] / 255.0, vcolor[1] / 255.0, vcolor[2] / 255.0];
        let m_amb = if from_vertex & 1 != 0 { vc } else { rgb(cmd::AMBIENT_COLOR) };
        let m_dif = if from_vertex & 2 != 0 { vc } else { rgb(cmd::MATERIAL_DIFFUSE) };
        let m_spe = if from_vertex & 4 != 0 { vc } else { rgb(cmd::MATERIAL_SPECULAR) };
        let alpha = if from_vertex & 1 != 0 { vcolor[3] } else { (self.reg(cmd::AMBIENT_ALPHA) & 0xFF) as f32 };
        let power = self.regf(cmd::MATERIAL_SPECULAR_COEF);
        let emissive = rgb(cmd::MATERIAL_EMISSIVE);
        let global = rgb(cmd::AMBIENT_LIGHT_COLOR);
        let mut out = [0.0f32; 3];
        for i in 0..3 {
            out[i] = emissive[i] + global[i] * m_amb[i];
        }
        let n = normalize(n);
        let eye = self.eye();
        for li in 0..4u32 {
            if self.reg(cmd::LIGHT_ENABLE0 + li) & 1 == 0 {
                continue;
            }
            let ty = self.reg(cmd::LIGHT_TYPE0 + li);
            let (comp, kind) = (ty & 3, (ty >> 8) & 3);
            let v3 = |base: u32| {
                let b = (base + 3 * li) as usize;
                [f24_to_f32(self.regs[b]), f24_to_f32(self.regs[b + 1]), f24_to_f32(self.regs[b + 2])]
            };
            let lpos = v3(cmd::LIGHT0_POS);
            let (l, att) = if kind == 0 {
                (normalize(lpos), 1.0)
            } else {
                let d = [lpos[0] - p[0], lpos[1] - p[1], lpos[2] - p[2]];
                let dist = dot(d, d).sqrt();
                let k = v3(cmd::LIGHT0_ATTEN);
                let den = k[0] + k[1] * dist + k[2] * dist * dist;
                (normalize(d), if den > 0.0 { (1.0 / den).min(1.0e6) } else { 1.0 })
            };
            let mut factor = att;
            if kind == 2 {
                let dir = normalize(v3(cmd::LIGHT0_DIR));
                let cos = -dot(l, dir);
                let cutoff = self.regf(cmd::LIGHT0_CUTOFF + li);
                factor *= if cos < cutoff { 0.0 } else { cos.max(0.0).powf(self.regf(cmd::LIGHT0_EXPONENT + li)) };
            }
            let ndotl = dot(n, l).max(0.0);
            let diffuse = if comp == 2 { ndotl.powf(power) } else { ndotl };
            let (la, ld, ls) = (rgb(cmd::LIGHT0_AMBIENT + 3 * li), rgb(cmd::LIGHT0_DIFFUSE + 3 * li), rgb(cmd::LIGHT0_SPECULAR + 3 * li));
            let spec = if comp == 1 && ndotl > 0.0 {
                let v = normalize([eye[0] - p[0], eye[1] - p[1], eye[2] - p[2]]);
                let h = normalize([l[0] + v[0], l[1] + v[1], l[2] + v[2]]);
                dot(n, h).max(0.0).powf(power)
            } else {
                0.0
            };
            for i in 0..3 {
                out[i] += factor * (la[i] * m_amb[i] + ld[i] * m_dif[i] * diffuse + ls[i] * m_spe[i] * spec);
            }
        }
        [out[0].min(1.0) * 255.0, out[1].min(1.0) * 255.0, out[2].min(1.0) * 255.0, alpha]
    }

    /// The eye in world space: the view matrix's inverse applied to the origin (-R^T t).
    fn eye(&self) -> [f32; 3] {
        let v = &self.view;
        let t = [v[9], v[10], v[11]];
        [-(v[0] * t[0] + v[1] * t[1] + v[2] * t[2]), -(v[3] * t[0] + v[4] * t[1] + v[5] * t[2]), -(v[6] * t[0] + v[7] * t[1] + v[8] * t[2])]
    }
}

/// The 3x3 part of a 4x3 matrix times a direction.
#[inline]
fn mul33(m: &[f32; 12], p: [f32; 3]) -> [f32; 3] {
    let mut o = [0.0f32; 3];
    for (j, x) in o.iter_mut().enumerate() {
        *x = m[j] * p[0] + m[3 + j] * p[1] + m[6 + j] * p[2];
    }
    o
}

#[inline]
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn normalize(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt();
    if l > 0.0 { a.map(|x| x / l) } else { a }
}

/// A 4x3 matrix (four columns of three, as the GE loads them) times a point.
#[inline]
fn mul43(m: &[f32; 12], p: [f32; 3]) -> [f32; 3] {
    let mut o = [0.0f32; 3];
    for (j, x) in o.iter_mut().enumerate() {
        *x = m[j] * p[0] + m[3 + j] * p[1] + m[6 + j] * p[2] + m[9 + j];
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts() {
        // sceGuClear's vertex: GU_COLOR_8888 | GU_VERTEX_16BIT | GU_TRANSFORM_2D = 12 bytes.
        let l = Layout::new((7 << 2) | (2 << 7) | (1 << 23));
        assert_eq!((l.size, l.col_off, l.pos_off), (12, 0, 4));
        // GU_TEXTURE_32BITF | GU_VERTEX_32BITF: 20 bytes.
        let l = Layout::new(3 | (3 << 7));
        assert_eq!((l.size, l.tc_off, l.pos_off), (20, 0, 8));
        // u16 uv, 5650 colour, s16 position: 4 + 2 + (align 2) 6 = 12.
        let l = Layout::new(2 | (4 << 2) | (2 << 7));
        assert_eq!((l.size, l.col_off, l.pos_off), (12, 4, 6));
        // u8 uv then a float position: 2, aligned to 4, + 12 = 16.
        let l = Layout::new(1 | (3 << 7));
        assert_eq!((l.size, l.pos_off), (16, 4));
    }
}
