//! The VFPU (COP2): 128 single-precision registers seen as eight 4x4 matrices, with vector and
//! matrix operations, operand prefixes and a 6-bit condition register. Sources: the public
//! Allegrex/VFPU documentation (docs/CLEAN-ROOM.md); encodings were confirmed against the pinned
//! toolchain's assembler (psp-as/psp-objdump, binutils) by assembling and dumping each form, and
//! the matrix-product orientation against the pspsdk's (BSD) libgum, whose `vmmul.q M100, M300,
//! M000` is the column-major product current x new.
//!
//! Register naming. A register number `v` (7 bits) has the matrix in bits 4:2, a column in bits
//! 1:0 and row/transpose bits in 6:5. Storage is `m[matrix][col * 4 + row]`. A vector of size n
//! starts at a row (single: bits 6:5; pair: bit 6 (x2); triple: bit 6; quad: 0) and runs down
//! the column, or along the row when bit 5 is set (a transposed, "R" vector). A matrix of size n
//! is n such vectors, vector i at column (offset + i).
//!
//! Precision: the VFPU's own transcendental approximations are not documented, so vsin, vexp2
//! and the rest compute in f64 with Kumquat's own series (deterministic on every host) and round
//! to f32. Sums (vdot, vmmul) are f32, left to right. Both are COMPAT exclusions.

use super::{Cpu, Exc};
use crate::mem::Memory;

/// Control registers (as numbered by mfvc/mtvc minus 128).
const C_PFXS: u32 = 0;
const C_PFXT: u32 = 1;
const C_PFXD: u32 = 2;
const C_CC: u32 = 3;
const C_RCX0: u32 = 8;

/// The identity source prefix (x, y, z, w; no abs, constant or negation).
const PFX_IDENTITY: u32 = 0xE4;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Vfpu {
    /// The registers as bits: `m[matrix][col * 4 + row]`.
    pub m: [[u32; 16]; 8],
    pub pfxs: u32,
    pub pfxt: u32,
    pub pfxd: u32,
    /// True while a prefix other than the identity is pending (saves the prefix work).
    pub pfx: bool,
    /// The condition register: bits 0-3 per lane, 4 = any, 5 = all.
    pub cc: u32,
    /// The random number generator's control registers and state.
    pub rcx: [u32; 8],
    pub rng: u32,
}

impl Default for Vfpu {
    fn default() -> Vfpu {
        Vfpu { m: [[0; 16]; 8], pfxs: PFX_IDENTITY, pfxt: PFX_IDENTITY, pfxd: 0, pfx: false, cc: 0, rcx: [0; 8], rng: 0x1234_5678 }
    }
}

/// The cells of a vector register's four lanes (lanes past its size wrap round the column or
/// row, which is where a prefix's swizzle reads them).
#[inline(always)]
fn lanes(v: u32, n: usize) -> [(usize, usize); 4] {
    let mtx = ((v >> 2) & 7) as usize;
    let col = (v & 3) as usize;
    let (row, tr) = match n {
        1 => ((v >> 5) & 3, false),
        2 => ((v >> 5) & 2, v & 0x20 != 0),
        3 => ((v >> 6) & 1, v & 0x20 != 0),
        _ => (0, v & 0x20 != 0),
    };
    let row = row as usize;
    let mut out = [(0, 0); 4];
    for (i, o) in out.iter_mut().enumerate() {
        let r = (row + i) & 3;
        *o = (mtx, if tr { r * 4 + col } else { col * 4 + r });
    }
    out
}

/// The cell of element j of vector i of a matrix register of size n.
#[inline(always)]
fn mcell(v: u32, n: usize, i: usize, j: usize) -> (usize, usize) {
    let mtx = ((v >> 2) & 7) as usize;
    let (coff, roff) = match n {
        2 => ((v & 2) as usize, ((v >> 5) & 2) as usize),
        3 => ((v & 1) as usize, ((v >> 6) & 1) as usize),
        _ => (0, 0),
    };
    let (c, r) = ((coff + i) & 3, (roff + j) & 3);
    (mtx, if v & 0x20 != 0 { r * 4 + c } else { c * 4 + r })
}

/// The vector size encoded in bits 7 and 15.
#[inline(always)]
fn size(op: u32) -> usize {
    (((op >> 7) & 1) | ((op >> 14) & 2)) as usize + 1
}

#[inline(always)]
fn sext16(v: u32) -> u32 {
    v as u16 as i16 as i32 as u32
}

/// The prefix constants: swizzle + 4 * abs.
const PFX_CONST: [f32; 8] = [0.0, 1.0, 2.0, 0.5, 3.0, 1.0 / 3.0, 0.25, 1.0 / 6.0];

/// The vcst constants by index (0 is undefined; it reads 0).
const VCST: [f32; 20] = [
    0.0,
    f32::MAX,
    std::f32::consts::SQRT_2,
    std::f32::consts::FRAC_1_SQRT_2,
    std::f32::consts::FRAC_2_SQRT_PI,
    std::f32::consts::FRAC_2_PI,
    std::f32::consts::FRAC_1_PI,
    std::f32::consts::FRAC_PI_4,
    std::f32::consts::FRAC_PI_2,
    std::f32::consts::PI,
    std::f32::consts::E,
    std::f32::consts::LOG2_E,
    std::f32::consts::LOG10_E,
    std::f32::consts::LN_2,
    std::f32::consts::LN_10,
    std::f32::consts::TAU,
    std::f32::consts::FRAC_PI_6,
    std::f32::consts::LOG10_2,
    std::f32::consts::LOG2_10,
    0.866_025_4, // sqrt(3)/2
];

impl Vfpu {
    #[inline(always)]
    fn cell(&self, c: (usize, usize)) -> u32 {
        self.m[c.0][c.1]
    }

    /// A single register's bits.
    pub fn get(&self, v: u32) -> u32 {
        self.cell(lanes(v, 1)[0])
    }

    pub fn put(&mut self, v: u32, bits: u32) {
        let c = lanes(v, 1)[0];
        self.m[c.0][c.1] = bits;
    }

    pub fn ctrl(&self, r: u32) -> u32 {
        match r {
            C_PFXS => self.pfxs,
            C_PFXT => self.pfxt,
            C_PFXD => self.pfxd,
            C_CC => self.cc,
            8..=15 => self.rcx[(r - C_RCX0) as usize],
            _ => 0,
        }
    }

    pub fn set_ctrl(&mut self, r: u32, v: u32) {
        match r {
            C_PFXS => self.pfxs = v & 0xF_FFFF,
            C_PFXT => self.pfxt = v & 0xF_FFFF,
            C_PFXD => self.pfxd = v & 0xFFF,
            C_CC => self.cc = v & 0x3F,
            8..=15 => self.rcx[(r - C_RCX0) as usize] = v,
            _ => {}
        }
        if r <= C_PFXD {
            self.pfx = true;
        }
    }

    fn reset_pfx(&mut self) {
        if self.pfx {
            self.pfxs = PFX_IDENTITY;
            self.pfxt = PFX_IDENTITY;
            self.pfxd = 0;
            self.pfx = false;
        }
    }

    /// Reads a vector's raw lane bits.
    #[inline(always)]
    fn raw(&self, v: u32, n: usize) -> [u32; 4] {
        let l = lanes(v, n);
        [self.cell(l[0]), self.cell(l[1]), self.cell(l[2]), self.cell(l[3])]
    }

    /// Reads a source vector as floats, through a source prefix.
    fn read(&self, v: u32, n: usize, pfx: u32) -> [f32; 4] {
        let raw = self.raw(v, n);
        let mut out = raw.map(f32::from_bits);
        if !self.pfx || pfx == PFX_IDENTITY {
            return out;
        }
        for (i, o) in out.iter_mut().enumerate().take(n) {
            let swz = ((pfx >> (i * 2)) & 3) as usize;
            let abs = (pfx >> (8 + i)) & 1 != 0;
            let cst = (pfx >> (12 + i)) & 1 != 0;
            let neg = (pfx >> (16 + i)) & 1 != 0;
            let mut x = if cst {
                PFX_CONST[swz + 4 * abs as usize]
            } else {
                let x = f32::from_bits(raw[swz]);
                if abs { x.abs() } else { x }
            };
            if neg {
                x = -x;
            }
            *o = x;
        }
        out
    }

    fn rs(&self, v: u32, n: usize) -> [f32; 4] {
        self.read(v, n, self.pfxs)
    }

    fn rt(&self, v: u32, n: usize) -> [f32; 4] {
        self.read(v, n, self.pfxt)
    }

    /// Writes a float result through the destination prefix (saturation and write mask).
    fn write(&mut self, v: u32, n: usize, x: [f32; 4]) {
        let l = lanes(v, n);
        let d = if self.pfx { self.pfxd } else { 0 };
        for i in 0..n {
            if (d >> (8 + i)) & 1 != 0 {
                continue;
            }
            let y = match (d >> (i * 2)) & 3 {
                1 => x[i].clamp(0.0, 1.0),
                3 => x[i].clamp(-1.0, 1.0),
                _ => x[i],
            };
            self.m[l[i].0][l[i].1] = y.to_bits();
        }
    }

    /// Writes integer or packed results (the write mask applies, saturation does not).
    fn write_bits(&mut self, v: u32, n: usize, x: [u32; 4]) {
        let l = lanes(v, n);
        let d = if self.pfx { self.pfxd } else { 0 };
        for i in 0..n {
            if (d >> (8 + i)) & 1 == 0 {
                self.m[l[i].0][l[i].1] = x[i];
            }
        }
    }

    fn read_m(&self, v: u32, n: usize) -> [[f32; 4]; 4] {
        let mut out = [[0.0; 4]; 4];
        for (i, vec) in out.iter_mut().enumerate().take(n) {
            for (j, e) in vec.iter_mut().enumerate().take(n) {
                *e = f32::from_bits(self.cell(mcell(v, n, i, j)));
            }
        }
        out
    }

    fn write_m(&mut self, v: u32, n: usize, x: &[[f32; 4]; 4]) {
        for (i, vec) in x.iter().enumerate().take(n) {
            for (j, e) in vec.iter().enumerate().take(n) {
                let c = mcell(v, n, i, j);
                self.m[c.0][c.1] = e.to_bits();
            }
        }
    }

    fn next_rand(&mut self) -> u32 {
        // xorshift32: deterministic; the hardware generator is not documented (COMPAT).
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }
}

impl Cpu {
    /// COP2 (opcode 12h): mfv/mfvc, mtv/mtvc and the bvf/bvt branches.
    #[inline(never)]
    pub(super) fn cop2(&mut self, op: u32, rt: usize, pc: u32, btarget: u32) -> Result<(), (Exc, u32)> {
        match (op >> 21) & 31 {
            0x03 => {
                let r = op & 0xFF;
                let v = if r & 0x80 != 0 { self.vfpu.ctrl(r & 0x7F) } else { self.vfpu.get(r) };
                self.set(rt, v);
            }
            0x07 => {
                let (r, t) = (op & 0xFF, self.r[rt]);
                if r & 0x80 != 0 { self.vfpu.set_ctrl(r & 0x7F, t) } else { self.vfpu.put(r, t) }
            }
            0x08 => {
                let cc = (op >> 18) & 7;
                let taken = ((self.vfpu.cc >> cc) & 1 != 0) == (op & (1 << 16) != 0);
                if op & (1 << 17) != 0 { self.branch_likely(taken, btarget) } else { self.branch(taken, btarget) }
            }
            _ => return Err((Exc::Ri, pc)),
        }
        Ok(())
    }

    /// The VFPU loads and stores: lv.s/sv.s, lv.q/sv.q, lvl.q/lvr.q, svl.q/svr.q.
    #[inline(never)]
    pub(super) fn vfpu_mem(&mut self, mem: &mut Memory, op: u32, base: u32) -> Result<(), (Exc, u32)> {
        let a = base.wrapping_add(sext16(op & 0xFFFC));
        let store = matches!(op >> 26, 0x3A | 0x3D | 0x3E);
        if a & 3 != 0 {
            return Err((if store { Exc::AdES } else { Exc::AdEL }, a));
        }
        match op >> 26 {
            0x32 | 0x3A => {
                let vt = ((op >> 16) & 0x1F) | ((op & 3) << 5);
                if store { mem.write32(a, self.vfpu.get(vt)) } else { self.vfpu.put(vt, mem.read32(a)) }
            }
            _ => {
                let vt = ((op >> 16) & 0x1F) | ((op & 1) << 5);
                let l = lanes(vt, 4);
                // (first lane, first address, count) for the whole, left and right forms.
                let k = ((a >> 2) & 3) as usize;
                let (lane0, addr0, count) = match (op >> 26, op & 2 != 0) {
                    (0x36 | 0x3E, _) => (0, a, 4),
                    (_, false) => (3 - k, a & !15, k + 1),
                    (_, true) => (0, a, 4 - k),
                };
                for j in 0..count {
                    let c = l[lane0 + j];
                    let addr = addr0.wrapping_add(4 * j as u32);
                    if store { mem.write32(addr, self.vfpu.m[c.0][c.1]) } else { self.vfpu.m[c.0][c.1] = mem.read32(addr) }
                }
            }
        }
        Ok(())
    }

    /// The VFPU's operate spaces (opcodes 18h, 19h, 1Bh, 34h, 37h, 3Ch, 3Fh).
    #[inline(never)]
    pub(super) fn vfpu_op(&mut self, op: u32, pc: u32) -> Result<(), (Exc, u32)> {
        let n = size(op);
        let (vd, vs, vt) = (op & 0x7F, (op >> 8) & 0x7F, (op >> 16) & 0x7F);
        let v = &mut self.vfpu;
        match op >> 26 {
            0x18 | 0x19 => {
                let s = v.rs(vs, n);
                let sub = (op >> 23) & 7;
                let group = op >> 26 == 0x19;
                let t = v.rt(vt, if group && sub == 2 { 1 } else { n });
                let mut d = [0.0f32; 4];
                let mut dn = n;
                match (group, sub) {
                    (false, 0) => (0..n).for_each(|i| d[i] = s[i] + t[i]),
                    (false, 1) => (0..n).for_each(|i| d[i] = s[i] - t[i]),
                    (false, 2) => {
                        // vsbn: scale by a power of two given as an integer.
                        let e = t[0].to_bits() as i32;
                        d[0] = scalbn(s[0], e);
                    }
                    (false, 7) => (0..n).for_each(|i| d[i] = s[i] / t[i]),
                    (true, 0) => (0..n).for_each(|i| d[i] = s[i] * t[i]),
                    (true, 1) => {
                        d[0] = (0..n).fold(0.0, |acc, i| acc + s[i] * t[i]);
                        dn = 1;
                    }
                    (true, 2) => (0..n).for_each(|i| d[i] = s[i] * t[0]),
                    (true, 4) => {
                        d[0] = (0..n - 1).fold(0.0, |acc, i| acc + s[i] * t[i]) + t[n - 1];
                        dn = 1;
                    }
                    (true, 5) => d = [s[1] * t[2], s[2] * t[0], s[0] * t[1], 0.0],
                    (true, 6) => {
                        d[0] = s[0] * t[1] - s[1] * t[0];
                        dn = 1;
                    }
                    _ => return Err((Exc::Ri, pc)),
                }
                v.write(vd, dn, d);
            }
            0x1B => {
                let s = v.rs(vs, n);
                let t = v.rt(vt, n);
                let mut d = [0.0f32; 4];
                match (op >> 23) & 7 {
                    0 => {
                        let cond = op & 0xF;
                        let (mut bits, mut any, mut all) = (0, false, true);
                        for i in 0..n {
                            let (a, b) = (s[i], t[i]);
                            let r = match cond {
                                0 => false,
                                1 => a == b,
                                2 => a < b,
                                3 => a <= b,
                                4 => true,
                                5 => a != b,
                                6 => a >= b,
                                7 => a > b,
                                8 => a == 0.0,
                                9 => a.is_nan(),
                                10 => a.is_infinite(),
                                11 => !a.is_finite(),
                                12 => a != 0.0,
                                13 => !a.is_nan(),
                                14 => !a.is_infinite(),
                                _ => a.is_finite(),
                            };
                            bits |= (r as u32) << i;
                            any |= r;
                            all &= r;
                        }
                        v.cc = bits | ((any as u32) << 4) | ((all as u32) << 5);
                        v.reset_pfx();
                        return Ok(());
                    }
                    2 => (0..n).for_each(|i| d[i] = s[i].min(t[i])),
                    3 => (0..n).for_each(|i| d[i] = s[i].max(t[i])),
                    5 => (0..n).for_each(|i| d[i] = sign(s[i] - t[i])),
                    6 => (0..n).for_each(|i| d[i] = (s[i] >= t[i]) as u32 as f32),
                    7 => (0..n).for_each(|i| d[i] = (s[i] < t[i]) as u32 as f32),
                    _ => return Err((Exc::Ri, pc)),
                }
                v.write(vd, n, d);
            }
            0x34 => return self.vfpu_34(op, n, vd, vs, pc),
            0x37 => match (op >> 24) & 3 {
                0 => {
                    v.pfxs = op & 0xF_FFFF;
                    v.pfx = true;
                    return Ok(());
                }
                1 => {
                    v.pfxt = op & 0xF_FFFF;
                    v.pfx = true;
                    return Ok(());
                }
                2 => {
                    v.pfxd = op & 0xFFF;
                    v.pfx = true;
                    return Ok(());
                }
                _ => {
                    let imm = op & 0xFFFF;
                    let x = if op & (1 << 23) != 0 { half_to_f32(imm as u16) } else { imm as u16 as i16 as f32 };
                    v.write(vt, 1, [x, 0.0, 0.0, 0.0]);
                }
            },
            0x3C => return self.vfpu_3c(op, n, vd, vs, vt, pc),
            // vnop, vsync, vflush.
            0x3F => return Ok(()),
            _ => return Err((Exc::Ri, pc)),
        }
        self.vfpu.reset_pfx();
        Ok(())
    }

    /// Opcode 34h: the one-source operations, conversions and vcst (D0h), vf2i/vi2f/vcmov (D2h)
    /// and vwbn (D3h).
    fn vfpu_34(&mut self, op: u32, n: usize, vd: u32, vs: u32, pc: u32) -> Result<(), (Exc, u32)> {
        let v = &mut self.vfpu;
        match (op >> 24) & 3 {
            0 => {}
            2 => {
                let imm = (op >> 16) & 0x1F;
                match (op >> 21) & 7 {
                    sub @ 0..=3 => {
                        let s = v.rs(vs, n);
                        let mut d = [0u32; 4];
                        for i in 0..n {
                            d[i] = f2i(scalbn(s[i], imm as i32), sub);
                        }
                        v.write_bits(vd, n, d);
                    }
                    4 => {
                        let raw = v.raw(vs, n);
                        let mut d = [0.0f32; 4];
                        for i in 0..n {
                            d[i] = scalbn(raw[i] as i32 as f32, -(imm as i32));
                        }
                        v.write(vd, n, d);
                    }
                    5 => {
                        // vcmovt (bit 19 clear) / vcmovf: CC bit imm (0-5) for the whole vector,
                        // or 6 for each lane's own bit.
                        let want = op & (1 << 19) == 0;
                        let k = imm & 7;
                        let s = v.rs(vs, n);
                        let old = v.raw(vd, n).map(f32::from_bits);
                        let mut d = old;
                        for i in 0..n {
                            let bit = match k {
                                0..=5 => (v.cc >> k) & 1 != 0,
                                6 => (v.cc >> i) & 1 != 0,
                                _ => !want,
                            };
                            if bit == want {
                                d[i] = s[i];
                            }
                        }
                        v.write(vd, n, d);
                    }
                    _ => return Err((Exc::Ri, pc)),
                }
                v.reset_pfx();
                return Ok(());
            }
            _ => return Err((Exc::Ri, pc)),
        }
        let func = (op >> 16) & 0xFF;
        let s = v.rs(vs, n);
        let mut d = [0.0f32; 4];
        let mut dn = n;
        let each = |f: &dyn Fn(f32) -> f32, d: &mut [f32; 4]| (0..n).for_each(|i| d[i] = f(s[i]));
        match func {
            0x00 => d = s,
            0x01 => each(&|x| x.abs(), &mut d),
            0x02 => each(&|x| -x, &mut d),
            0x03 => {
                let lane = (vd & 3) as usize;
                let row = match n {
                    1 => (vd >> 5) & 3,
                    2 => (vd >> 5) & 2,
                    3 => (vd >> 6) & 1,
                    _ => 0,
                } as usize;
                (0..n).for_each(|i| d[i] = (row + i == lane) as u32 as f32);
            }
            0x04 => each(&|x| if x.is_nan() { x } else { x.clamp(0.0, 1.0) }, &mut d),
            0x05 => each(&|x| if x.is_nan() { x } else { x.clamp(-1.0, 1.0) }, &mut d),
            0x06 => {}
            0x07 => d = [1.0; 4],
            0x10 => each(&|x| 1.0 / x, &mut d),
            0x11 => each(&|x| 1.0 / x.sqrt(), &mut d),
            0x12 => each(&vsin, &mut d),
            0x13 => each(&vcos, &mut d),
            0x14 => each(&exp2, &mut d),
            0x15 => each(&log2, &mut d),
            0x16 => each(&|x| x.sqrt(), &mut d),
            0x17 => each(&vasin, &mut d),
            0x18 => each(&|x| -1.0 / x, &mut d),
            0x1A => each(&|x| -vsin(x), &mut d),
            0x1C => each(&|x| 1.0 / exp2(x), &mut d),
            0x20 => {
                v.rng = v.raw(vd, 1)[0] | 1;
                v.reset_pfx();
                return Ok(());
            }
            0x21..=0x23 => {
                let mut bits = [0u32; 4];
                for b in bits.iter_mut().take(n) {
                    let r = v.next_rand();
                    *b = match func {
                        0x21 => r,
                        0x22 => 0x3F80_0000 | (r >> 9),
                        _ => 0x4000_0000 | (r >> 9),
                    };
                }
                v.write_bits(vd, n, bits);
                v.reset_pfx();
                return Ok(());
            }
            0x32 | 0x33 | 0x38..=0x3F | 0x59..=0x5B => {
                let (bits, dn) = convert(func, &v.raw(vs, n), &s, n).ok_or((Exc::Ri, pc))?;
                v.write_bits(vd, dn, bits);
                v.reset_pfx();
                return Ok(());
            }
            0x40 => d = [s[0].min(s[1]), s[0].max(s[1]), s[2].min(s[3]), s[2].max(s[3])],
            0x41 => d = [s[0].min(s[3]), s[1].min(s[2]), s[1].max(s[2]), s[0].max(s[3])],
            0x42 => d = [s[0] + s[1], s[0] - s[1], s[2] + s[3], s[2] - s[3]],
            0x43 => d = [s[0] + s[2], s[1] + s[3], s[0] - s[2], s[1] - s[3]],
            0x44 => each(&|x| 1.0 - x, &mut d),
            0x45 => {
                // vsocp: each lane x gives (1 - x, x), both clamped to [0, 1].
                for i in 0..n.min(2) {
                    d[2 * i] = (1.0 - s[i]).clamp(0.0, 1.0);
                    d[2 * i + 1] = s[i].clamp(0.0, 1.0);
                }
                dn = (2 * n).min(4);
            }
            0x46 | 0x47 => {
                let sum = (0..n).fold(0.0, |acc, i| acc + s[i]);
                d[0] = if func == 0x46 { sum } else { sum / n as f32 };
                dn = 1;
            }
            0x48 => d = [s[0].max(s[1]), s[0].min(s[1]), s[2].max(s[3]), s[2].min(s[3])],
            0x49 => d = [s[0].max(s[3]), s[1].max(s[2]), s[1].min(s[2]), s[0].min(s[3])],
            0x4A => each(&sign, &mut d),
            0x50 => {
                let x = v.ctrl((op >> 8) & 0x7F);
                v.write_bits(vd, 1, [x, 0, 0, 0]);
                v.reset_pfx();
                return Ok(());
            }
            0x51 => {
                let x = v.raw(vs, 1)[0];
                v.set_ctrl(op & 0x7F, x);
                return Ok(());
            }
            0x60..=0x7F => {
                let c = VCST.get((func - 0x60) as usize).copied().unwrap_or(0.0);
                d = [c; 4];
            }
            _ => return Err((Exc::Ri, pc)),
        }
        v.write(vd, dn, d);
        v.reset_pfx();
        Ok(())
    }

    /// Opcode 3Ch: matrix operations, transforms, vcrsp/vqmul, vrot.
    fn vfpu_3c(&mut self, op: u32, n: usize, vd: u32, vs: u32, vt: u32, pc: u32) -> Result<(), (Exc, u32)> {
        let v = &mut self.vfpu;
        match (op >> 23) & 7 {
            0 => {
                let (s, t) = (v.read_m(vs, n), v.read_m(vt, n));
                let mut d = [[0.0f32; 4]; 4];
                for (i, dv) in d.iter_mut().enumerate().take(n) {
                    for (j, e) in dv.iter_mut().enumerate().take(n) {
                        *e = (0..n).fold(0.0, |acc, k| acc + s[j][k] * t[i][k]);
                    }
                }
                v.write_m(vd, n, &d);
            }
            sub @ 1..=3 => {
                // vtfmN (size N) or vhtfmN (size N-1: the vector's last element is 1).
                let big = sub as usize + 1;
                let homogeneous = n + 1 == big;
                if n != big && !homogeneous {
                    return Err((Exc::Ri, pc));
                }
                let s = v.read_m(vs, big);
                let t = v.rt(vt, n);
                let mut d = [0.0f32; 4];
                for (i, e) in d.iter_mut().enumerate().take(big) {
                    let mut acc = (0..n).fold(0.0, |acc, k| acc + s[i][k] * t[k]);
                    if homogeneous {
                        acc += s[i][big - 1];
                    }
                    *e = acc;
                }
                v.write(vd, big, d);
            }
            4 => {
                let s = v.read_m(vs, n);
                let t = v.rt(vt, 1)[0];
                let d = s.map(|vec| vec.map(|e| e * t));
                v.write_m(vd, n, &d);
            }
            5 => {
                let (s, t) = (v.rs(vs, n), v.rt(vt, n));
                let d = match n {
                    3 => [s[1] * t[2] - s[2] * t[1], s[2] * t[0] - s[0] * t[2], s[0] * t[1] - s[1] * t[0], 0.0],
                    4 => [
                        s[3] * t[0] + s[0] * t[3] + s[1] * t[2] - s[2] * t[1],
                        s[3] * t[1] - s[0] * t[2] + s[1] * t[3] + s[2] * t[0],
                        s[3] * t[2] + s[0] * t[1] - s[1] * t[0] + s[2] * t[3],
                        s[3] * t[3] - s[0] * t[0] - s[1] * t[1] - s[2] * t[2],
                    ],
                    _ => return Err((Exc::Ri, pc)),
                };
                v.write(vd, n, d);
            }
            7 if (op >> 21) & 3 == 0 => {
                let d = match (op >> 16) & 0x1F {
                    0 => v.read_m(vs, n),
                    3 => {
                        let mut d = [[0.0; 4]; 4];
                        (0..4).for_each(|i| d[i][i] = 1.0);
                        d
                    }
                    6 => [[0.0; 4]; 4],
                    7 => [[1.0; 4]; 4],
                    _ => return Err((Exc::Ri, pc)),
                };
                v.write_m(vd, n, &d);
            }
            7 if (op >> 21) & 3 == 1 => {
                let imm = (op >> 16) & 0x1F;
                let a = v.rs(vs, 1)[0];
                let (mut sin, cos) = (vsin(a), vcos(a));
                if imm & 0x10 != 0 {
                    sin = -sin;
                }
                let (si, ci) = (((imm >> 2) & 3) as usize, (imm & 3) as usize);
                let mut d = [0.0f32; 4];
                for (i, e) in d.iter_mut().enumerate().take(n) {
                    *e = if i == ci {
                        cos
                    } else if si == ci || i == si {
                        sin
                    } else {
                        0.0
                    };
                }
                v.write(vd, n, d);
            }
            _ => return Err((Exc::Ri, pc)),
        }
        self.vfpu.reset_pfx();
        Ok(())
    }
}

/// The packing conversions; returns the result lanes and their count, or None for an
/// operation not implemented (vsbz, vlgb).
fn convert(func: u32, raw: &[u32; 4], s: &[f32; 4], n: usize) -> Option<([u32; 4], usize)> {
    let mut d = [0u32; 4];
    let dn;
    match func {
        // vf2h: pairs of floats into one word of halves.
        0x32 => {
            dn = n.div_ceil(2);
            for i in 0..dn {
                let lo = f32_to_half(s[2 * i]) as u32;
                let hi = if 2 * i + 1 < n { f32_to_half(s[2 * i + 1]) as u32 } else { 0 };
                d[i] = lo | (hi << 16);
            }
        }
        // vh2f: each word's halves into two floats.
        0x33 => {
            dn = (2 * n).min(4);
            for i in 0..n.min(2) {
                d[2 * i] = half_to_f32(raw[i] as u16).to_bits();
                d[2 * i + 1] = half_to_f32((raw[i] >> 16) as u16).to_bits();
            }
        }
        // vuc2i / vc2i: a word's four bytes into four words.
        0x38 | 0x39 => {
            dn = 4;
            for (i, e) in d.iter_mut().enumerate() {
                let b = (raw[0] >> (8 * i)) & 0xFF;
                *e = if func == 0x38 { (b * 0x0101_0101) >> 1 } else { b << 24 };
            }
        }
        // vus2i / vs2i: each word's halves into two words.
        0x3A | 0x3B => {
            dn = (2 * n).min(4);
            for i in 0..n.min(2) {
                for h in 0..2 {
                    let x = (raw[i] >> (16 * h)) & 0xFFFF;
                    d[2 * i + h] = if func == 0x3A { x << 15 } else { x << 16 };
                }
            }
        }
        // vi2uc / vi2c: four words into one word of bytes.
        0x3C | 0x3D => {
            dn = 1;
            for (i, &x) in raw.iter().enumerate().take(n) {
                let b = if func == 0x3C { if (x as i32) < 0 { 0 } else { (x >> 23) & 0xFF } } else { (x >> 24) & 0xFF };
                d[0] |= b << (8 * i);
            }
        }
        // vi2us / vi2s: pairs of words into one word of halves.
        0x3E | 0x3F => {
            dn = n / 2;
            for i in 0..dn {
                for h in 0..2 {
                    let x = raw[2 * i + h];
                    let v = if func == 0x3E { if (x as i32) < 0 { 0 } else { (x >> 15) & 0xFFFF } } else { (x >> 16) & 0xFFFF };
                    d[i] |= v << (16 * h);
                }
            }
        }
        // vt4444 / vt5551 / vt5650: pairs of ABGR8888 colours into one word of 16-bit colours.
        0x59..=0x5B => {
            dn = n / 2;
            for i in 0..dn {
                let pack = |c: u32| match func {
                    0x59 => ((c >> 4) & 0xF) | ((c >> 8) & 0xF0) | ((c >> 12) & 0xF00) | ((c >> 16) & 0xF000),
                    0x5A => ((c >> 3) & 0x1F) | ((c >> 6) & 0x3E0) | ((c >> 9) & 0x7C00) | ((c >> 16) & 0x8000),
                    _ => ((c >> 3) & 0x1F) | ((c >> 5) & 0x7E0) | ((c >> 8) & 0xF800),
                };
                d[i] = pack(raw[2 * i]) | (pack(raw[2 * i + 1]) << 16);
            }
        }
        _ => return None,
    }
    Some((d, dn))
}

fn sign(x: f32) -> f32 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// x * 2^e, exactly (through f64, which holds every f32 times any power of two in range).
fn scalbn(x: f32, e: i32) -> f32 {
    let e = e.clamp(-300, 300);
    (x as f64 * f64::from_bits(((1023 + e as i64) as u64) << 52)) as f32
}

/// Float to integer: 0 nearest even, 1 toward zero, 2 up, 3 down. Saturates; NaN gives
/// 0x7FFFFFFF (COMPAT).
fn f2i(x: f32, mode: u32) -> u32 {
    if x.is_nan() {
        return 0x7FFF_FFFF;
    }
    let r = match mode {
        0 => x.round_ties_even(),
        1 => x.trunc(),
        2 => x.ceil(),
        _ => x.floor(),
    };
    if r >= 2147483648.0 {
        0x7FFF_FFFF
    } else if r < -2147483648.0 {
        0x8000_0000
    } else {
        r as i32 as u32
    }
}

fn half_to_f32(h: u16) -> f32 {
    let (s, e, m) = ((h >> 15) as u32, ((h >> 10) & 0x1F) as i32, (h & 0x3FF) as u32);
    let mag = match e {
        0 => m as f32 / 16_777_216.0, // m * 2^-24
        31 if m == 0 => f32::INFINITY,
        31 => f32::NAN,
        _ => f32::from_bits((((e - 15 + 127) as u32) << 23) | (m << 13)),
    };
    if s != 0 { -mag } else { mag }
}

fn f32_to_half(x: f32) -> u16 {
    let b = x.to_bits();
    let s = ((b >> 16) & 0x8000) as u16;
    let e = ((b >> 23) & 0xFF) as i32;
    let m = b & 0x7F_FFFF;
    if e == 0xFF {
        return s | 0x7C00 | if m != 0 { 0x200 } else { 0 };
    }
    let e = e - 127 + 15;
    if e >= 31 {
        return s | 0x7C00;
    }
    if e <= 0 {
        if e < -10 {
            return s;
        }
        // Subnormal: shift the mantissa (with its implicit 1) down, rounding to nearest even.
        let m = m | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = m >> shift;
        let rem = m & ((1 << shift) - 1);
        let mid = 1 << (shift - 1);
        let r = if rem > mid || (rem == mid && half & 1 != 0) { half + 1 } else { half };
        return s | r as u16;
    }
    let half = ((e as u32) << 10) | (m >> 13);
    let rem = m & 0x1FFF;
    let r = if rem > 0x1000 || (rem == 0x1000 && half & 1 != 0) { half + 1 } else { half };
    s | r as u16
}

/// sin(pi/2 * q) in f64, from a Taylor series on [0, pi/2] after reducing q mod 4.
fn sin_quarter(q: f64) -> f64 {
    if !q.is_finite() {
        return f64::NAN;
    }
    let mut r = q - 4.0 * (q / 4.0).floor();
    let mut neg = false;
    if r >= 2.0 {
        r -= 2.0;
        neg = true;
    }
    if r > 1.0 {
        r = 2.0 - r;
    }
    let t = r * std::f64::consts::FRAC_PI_2;
    let t2 = t * t;
    let (mut term, mut sum) = (t, t);
    for k in 1..12 {
        term *= -t2 / ((2 * k) as f64 * (2 * k + 1) as f64);
        sum += term;
    }
    if neg { -sum } else { sum }
}

/// vsin: sin(pi/2 * x).
fn vsin(x: f32) -> f32 {
    sin_quarter(x as f64) as f32
}

/// vcos: cos(pi/2 * x).
fn vcos(x: f32) -> f32 {
    sin_quarter(x as f64 + 1.0) as f32
}

fn exp2(x: f32) -> f32 {
    if x.is_nan() {
        return x;
    }
    let x = x as f64;
    if x > 129.0 {
        return f32::INFINITY;
    }
    if x < -160.0 {
        return 0.0;
    }
    let i = x.floor();
    let f = (x - i) * std::f64::consts::LN_2;
    let (mut term, mut sum) = (1.0f64, 1.0f64);
    for k in 1..20 {
        term *= f / k as f64;
        sum += term;
    }
    (sum * f64::from_bits(((1023 + i as i64) as u64) << 52)) as f32
}

fn log2(x: f32) -> f32 {
    if x.is_nan() || x < 0.0 {
        return f32::NAN;
    }
    if x == 0.0 {
        return f32::NEG_INFINITY;
    }
    if x.is_infinite() {
        return x;
    }
    let b = (x as f64).to_bits();
    let e = ((b >> 52) & 0x7FF) as i64 - 1023;
    let m = f64::from_bits((b & 0x000F_FFFF_FFFF_FFFF) | (1023u64 << 52));
    // ln(m) = 2 atanh(z), z = (m - 1) / (m + 1) in [0, 1/3).
    let z = (m - 1.0) / (m + 1.0);
    let z2 = z * z;
    let (mut p, mut sum) = (z, 0.0);
    for k in 0..30 {
        sum += p / (2 * k + 1) as f64;
        p *= z2;
    }
    (e as f64 + 2.0 * sum / std::f64::consts::LN_2) as f32
}

/// asin(x) as a series, with asin(x) = pi/2 - 2 asin(sqrt((1 - x) / 2)) above 0.5.
fn asin64(x: f64) -> f64 {
    if x > 0.5 {
        return std::f64::consts::FRAC_PI_2 - 2.0 * asin64(((1.0 - x) / 2.0).sqrt());
    }
    let x2 = x * x;
    let (mut coef, mut p, mut sum) = (1.0f64, x, x);
    for k in 1..40 {
        coef *= (2 * k - 1) as f64 / (2 * k) as f64;
        p *= x2;
        sum += coef * p / (2 * k + 1) as f64;
    }
    sum
}

/// vasin: asin(x) in quarter turns (2/pi * asin(x)).
fn vasin(x: f32) -> f32 {
    if x.is_nan() || x.abs() > 1.0 {
        return f32::NAN;
    }
    let x = x as f64;
    let a = if x < 0.0 { -asin64(-x) } else { asin64(x) };
    (a * std::f64::consts::FRAC_2_PI) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcendentals() {
        assert_eq!(vsin(1.0), 1.0);
        assert_eq!(vsin(0.0), 0.0);
        assert_eq!(vcos(0.0), 1.0);
        assert!((vsin(0.5) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-7);
        assert_eq!(exp2(10.0), 1024.0);
        assert_eq!(exp2(-1.0), 0.5);
        assert_eq!(log2(1024.0), 10.0);
        assert!((log2(3.0) - 1.584_962_5).abs() < 1e-6);
        assert_eq!(vasin(1.0), 1.0);
        assert!((vasin(0.5) - 1.0 / 3.0).abs() < 1e-7);
    }

    #[test]
    fn halves() {
        for h in [0u16, 0x3C00, 0xC000, 0x7BFF, 0x0001, 0x03FF, 0x7C00] {
            assert_eq!(f32_to_half(half_to_f32(h)), h, "{h:04x}");
        }
        assert_eq!(half_to_f32(0x3E00), 1.5);
    }

    #[test]
    fn lanes_and_matrices() {
        // C730 (quad column 3 of M7), R000 (row 0 of M0), C002 (pair at row 2).
        assert_eq!(lanes(0x1F, 4).map(|c| c.1), [12, 13, 14, 15]);
        assert_eq!(lanes(0x20, 4).map(|c| c.1), [0, 4, 8, 12]);
        assert_eq!(lanes(0x40, 2)[..2].iter().map(|c| c.1).collect::<Vec<_>>(), [2, 3]);
        // E300 vector 1 is row 1 of M3.
        assert_eq!(mcell(0x2C, 4, 1, 2), (3, 2 * 4 + 1));
    }
}
