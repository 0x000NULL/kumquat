//! ATRAC3plus, written from `docs/spec/atrac3plus.md` and `docs/spec/atrac3plus-tables.md` alone
//! (the clean room: docs/CLEAN-ROOM.md "Codecs"). Section numbers below are the spec's; the
//! tables are generated from the spec's tables file (`atrac3plus_tables.rs`).
//!
//! A frame of `block_align` bytes decodes to 2048 samples a channel. Each channel unit (MONO or
//! STEREO) codes, per quant unit, word lengths, scale factors and code tables, then the spectral
//! lines, power-compensation levels, stereo flags, window shapes, gain control and tones. The
//! spectrum is dequantised (with noise substitution), transformed as 16 subbands of 128 lines
//! (IMDCT, window, gain compensation, overlap), tones are added, and a 16-band PQF joins the
//! subbands into 2048 samples.

use super::atrac3plus_tables::*;
use std::f64::consts::PI;
use std::sync::OnceLock;

/// Why a frame failed to decode (§19).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    StartBit,
    UnitType,
    QuCount,
    Count,
    WordLength,
    ScaleFactor,
    Gain,
    Tones,
    AmplitudeMode,
}

use FrameError as E;

// ---- the bit reader (§1) ---------------------------------------------------------------------

/// MSB-first bits of a byte slice; reads past the end give zeros.
struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bit(&self, p: usize) -> u32 {
        self.d.get(p >> 3).map_or(0, |b| ((b >> (7 - (p & 7))) & 1) as u32)
    }

    fn u(&mut self, n: u32) -> u32 {
        let v = (0..n as usize).fold(0, |v, i| v << 1 | self.bit(self.pos + i));
        self.pos += n as usize;
        v
    }

    fn flag(&mut self) -> bool {
        self.u(1) != 0
    }

    fn left(&self) -> usize {
        (self.d.len() * 8).saturating_sub(self.pos)
    }

    /// The next symbol of a canonical codebook (C.0).
    fn sym(&mut self, book: &Book) -> u32 {
        let (mut code, mut first, mut idx) = (0u32, 0u32, 0usize);
        for &n in &book.counts {
            code = code << 1 | self.u(1);
            let n = n as u32;
            if code.wrapping_sub(first) < n {
                return book.syms[idx + (code - first) as usize] as u32;
            }
            idx += n as usize;
            first = (first + n) << 1;
        }
        0
    }

    /// A subband flag set of n flags (§4.1): at least one bit, even for n = 0.
    fn flags(&mut self, n: usize) -> [bool; 16] {
        let mut f = [false; 16];
        if self.flag() {
            if !self.flag() {
                f[..n].fill(true);
            } else {
                for x in &mut f[..n] {
                    *x = self.flag();
                }
            }
        }
        f
    }
}

/// sx_n(v): v as an n-bit two's-complement number.
fn sx(v: u32, n: u32) -> i32 {
    ((v << (32 - n)) as i32) >> (32 - n)
}

/// The number of binary digits, with bitlen(0) = 1 (§1).
fn bitlen(x: i32) -> u32 {
    if x <= 0 { 1 } else { 32 - (x as u32).leading_zeros() }
}

// ---- the decoded parameters of one unit -----------------------------------------------------

/// A subband's gain-control points (§11): levels 0..15, locations in units of 4 samples.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct GainSb {
    n: usize,
    lev: [i32; 7],
    loc: [i32; 7],
}

/// A tone envelope (§12, §15.2): start flag and position, stop flag and position.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Env {
    start: bool,
    a: i32,
    stop: bool,
    z: i32,
}

/// A wave group (§12): its pending envelope, wave count and first wave, and the combined
/// envelope synthesis computes for it (§15.2 a).
#[derive(Clone, Copy, Debug, Default)]
struct Group {
    pend: Env,
    n: usize,
    o: usize,
    comb: Option<Env>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Wave {
    f: i32,
    a: i32,
    ph: i32,
}

/// A unit's tone data for one frame.
#[derive(Clone, Debug)]
struct Tones {
    present: bool,
    groups: [[Group; 16]; 2],
    waves: [Wave; 48],
    /// I[b], phase invert (applied to channel 1).
    inv: [bool; 16],
}

impl Default for Tones {
    fn default() -> Tones {
        Tones { present: false, groups: [[Group::default(); 16]; 2], waves: [Wave::default(); 48], inv: [false; 16] }
    }
}

#[derive(Clone)]
struct Chan {
    wl: [i32; 32],
    sf: [i32; 32],
    ct: [i32; 32],
    /// The code-table set T (§8).
    set: usize,
    coef: [i32; 2048],
    /// Power-compensation levels λ (15 = off).
    pl: [i32; 5],
    win: [bool; 16],
    gain: [GainSb; 16],
}

impl Default for Chan {
    fn default() -> Chan {
        Chan {
            wl: [0; 32],
            sf: [0; 32],
            ct: [0; 32],
            set: 0,
            coef: [0; 2048],
            pl: [15; 5],
            win: [false; 16],
            gain: [GainSb::default(); 16],
        }
    }
}

/// One unit's frame (§4).
#[derive(Clone, Default)]
struct Unit {
    nq: usize,
    used: usize,
    nsb: usize,
    ncsb: usize,
    mute: bool,
    full: bool,
    ch: [Chan; 2],
    swap: [bool; 16],
    negate: [bool; 16],
    tones: Tones,
}

// ---- unit syntax (§4-§13) ----------------------------------------------------------------------

/// The coded count of §4.2: (N, tail mode M, split S).
fn coded_count(b: &mut Bits, ch: usize, nq: usize) -> Result<(usize, u32, usize), FrameError> {
    let m = b.u(2);
    if m == 0 {
        return Ok((nq, 0, 0));
    }
    let n = b.u(5) as usize;
    if n > nq {
        return Err(E::Count);
    }
    let s = if m == 3 { b.u(2) as usize + 2 * ch + 1 } else { 0 };
    Ok((n, m, s))
}

/// §6: channel ch's word lengths; `r` is channel 0's.
fn word_lengths(b: &mut Bits, ch: usize, nq: usize, r: &[i32; 32]) -> Result<[i32; 32], FrameError> {
    let m8 = |x: i32| x.rem_euclid(8);
    let mut w = [0i32; 32];
    let (mut n, mut tail, mut split, mut wsel) = (nq, 0, 0, 0);
    match b.u(2) {
        0 => {
            for x in &mut w[..nq] {
                *x = b.u(3) as i32;
            }
        }
        1 if ch == 1 => {
            (n, tail, split) = coded_count(b, ch, nq)?;
            if n > 0 {
                let bk = &WL_BOOK[b.u(2) as usize];
                for q in 0..n {
                    w[q] = m8(r[q] + b.sym(bk) as i32);
                }
            }
        }
        1 => {
            wsel = b.u(2) as usize;
            (n, tail, split) = coded_count(b, ch, nq)?;
            if n > 0 {
                let p = b.u(5) as usize;
                if p > n {
                    return Err(E::Count);
                }
                let (d, m) = (b.u(2), b.u(3) as i32);
                for x in &mut w[..p] {
                    *x = b.u(3) as i32;
                }
                for x in &mut w[p..n] {
                    *x = m8(m + b.u(d) as i32);
                }
            }
        }
        2 => {
            (n, tail, split) = coded_count(b, ch, nq)?;
            if n > 0 && ch == 1 {
                let bk = &WL_BOOK[b.u(2) as usize];
                w[0] = m8(r[0] + b.sym(bk) as i32);
                for q in 1..n {
                    w[q] = m8(w[q - 1] + r[q] - r[q - 1] + b.sym(bk) as i32);
                }
            } else if n > 0 {
                let pair = b.flag();
                let bk = &WL_BOOK[b.u(1) as usize];
                let (v, k) = (b.u(3) as usize, b.u(4) as usize);
                for (q, x) in w[..n].iter_mut().enumerate() {
                    *x = if q < 3 { v as i32 } else { v as i32 - WL_SHAPE[(v * 16 + k) * 9 + SEG[q] as usize - 1] as i32 };
                }
                if !pair {
                    for x in &mut w[..n] {
                        *x = m8(*x + b.sym(bk) as i32);
                    }
                } else {
                    for q in (0..n & !1).step_by(2) {
                        if !b.flag() {
                            w[q] = m8(w[q] + b.sym(bk) as i32);
                            w[q + 1] = m8(w[q + 1] + b.sym(bk) as i32);
                        }
                    }
                    if n & 1 == 1 {
                        w[n - 1] = m8(w[n - 1] + b.sym(bk) as i32);
                    }
                }
            }
        }
        _ => {
            wsel = b.u(2) as usize;
            (n, tail, split) = coded_count(b, ch, nq)?;
            if n > 0 {
                let bk = &WL_BOOK[b.u(2) as usize];
                w[0] = b.u(3) as i32;
                for q in 1..n {
                    w[q] = m8(w[q - 1] + b.sym(bk) as i32);
                }
            }
        }
    }
    match tail {
        2 => {
            for x in &mut w[n..nq] {
                *x = if ch == 1 { b.u(1) as i32 } else { 1 };
            }
        }
        3 => {
            let e = if ch == 1 { n + split } else { nq.saturating_sub(split) }.min(32);
            for x in w.iter_mut().take(e).skip(n) {
                *x = 1;
            }
        }
        _ => {}
    }
    if wsel != 0 {
        for (q, x) in w[..nq].iter_mut().enumerate() {
            *x += WL_WEIGHT[(3 * ch + wsel - 1) * 32 + q] as i32;
        }
    }
    if w[..nq].iter().any(|&x| !(0..8).contains(&x)) {
        return Err(E::WordLength);
    }
    w[nq..].fill(0);
    Ok(w)
}

/// §7's shape expansion: s[q] = v for q < 3, v - Shape_SF[k][seg(q) - 1] above, for q < U.
fn sf_shape(b: &mut Bits, s: &mut [i32; 32], used: usize) {
    let (v, k) = (b.u(6) as i32, b.u(6) as usize);
    for (q, x) in s[..used].iter_mut().enumerate() {
        *x = if q < 3 { v } else { v - SF_SHAPE[k * 9 + SEG[q] as usize - 1] as i32 };
    }
}

/// §7: channel ch's scale-factor indices for q < U; `r` is channel 0's.
fn scale_factors(b: &mut Bits, ch: usize, used: usize, r: &[i32; 32]) -> Result<[i32; 32], FrameError> {
    let m64 = |x: i32| x.rem_euclid(64);
    let mut s = [0i32; 32];
    let mut wsel = 0;
    let u = used;
    match (b.u(2), ch) {
        (0, _) => {
            for x in &mut s[..u] {
                *x = b.u(6) as i32;
            }
        }
        (1, 1) => {
            let bk = &SF_BOOK[b.u(2) as usize];
            for q in 0..u {
                s[q] = m64(r[q] + b.sym(bk) as i32);
            }
        }
        (1, _) => {
            wsel = b.u(2);
            if wsel == 3 {
                sf_shape(b, &mut s, u);
                let (l, d, m) = (b.u(5) as usize, b.u(2), b.u(4) as i32 - 7);
                for x in s.iter_mut().take(l) {
                    *x = m64(*x + b.u(4) as i32 - 7);
                }
                for x in s.iter_mut().take(u).skip(l) {
                    *x = m64(*x + m + b.u(d) as i32);
                }
            } else {
                let (l, d, m) = (b.u(5) as usize, b.u(3), b.u(6) as i32);
                if l > u || d == 7 {
                    return Err(E::ScaleFactor);
                }
                for x in &mut s[..l] {
                    *x = b.u(6) as i32;
                }
                for x in &mut s[l..u] {
                    *x = m64(m + b.u(d) as i32);
                }
            }
        }
        (2, 1) => {
            let bk = &SF_BOOK[b.u(2) as usize];
            if u > 0 {
                s[0] = m64(r[0] + b.sym(bk) as i32);
            }
            for q in 1..u {
                s[q] = m64(s[q - 1] + r[q] - r[q - 1] + b.sym(bk) as i32);
            }
        }
        (2, _) => {
            let bk = &SF_BOOK[4 + b.u(2) as usize];
            sf_shape(b, &mut s, u);
            for x in &mut s[..u] {
                *x = m64(*x + sx(b.sym(bk), 4));
            }
        }
        (_, 1) => s = *r,
        _ => {
            wsel = b.u(2);
            let e = b.u(2) as usize;
            if wsel == 3 {
                let bk = &SF_BOOK[4 + e];
                sf_shape(b, &mut s, u);
                let mut delta = m64(b.u(4) as i32 - 8);
                if u > 0 {
                    s[0] = m64(s[0] + delta);
                }
                for x in s.iter_mut().take(u).skip(1) {
                    delta = m64(delta + sx(b.sym(bk), 4));
                    *x = m64(*x + delta);
                }
            } else {
                let bk = &SF_BOOK[e];
                if u > 0 {
                    s[0] = b.u(6) as i32;
                }
                for q in 1..u {
                    s[q] = m64(s[q - 1] + b.sym(bk) as i32);
                }
            }
        }
    }
    if wsel == 1 || wsel == 2 {
        for (q, x) in s[..u].iter_mut().enumerate() {
            *x -= SF_WEIGHT[(wsel as usize - 1) * 32 + q] as i32;
        }
    }
    if s[..u].iter().any(|&x| !(0..64).contains(&x)) {
        return Err(E::ScaleFactor);
    }
    Ok(s)
}

/// §8: channel ch's code-table indices (and its table set); `w0`/`t0` are channel 0's.
fn code_tables(
    b: &mut Bits,
    ch: usize,
    full: bool,
    used: usize,
    wl: &[i32; 32],
    w0: &[i32; 32],
    t0: &[i32; 32],
) -> Result<([i32; 32], usize), FrameError> {
    let mut t = [0i32; 32];
    let set = b.u(1) as usize;
    let mode = b.u(2);
    if ch == 0 && mode == 3 {
        return Ok((t, set));
    }
    let count = if b.flag() { b.u(5) as usize } else { used };
    if count > used {
        return Err(E::Count);
    }
    let mask = if full { 7 } else { 3 };
    let direct = if full { &CT_BOOK[1] } else { &CT_BOOK[0] };
    let mut pred = 0;
    for q in 0..count {
        if wl[q] != 0 {
            t[q] = match mode {
                0 => b.u(full as u32 + 2) as i32,
                1 => b.sym(direct) as i32,
                2 if q == 0 => b.sym(direct) as i32,
                2 => (pred + b.sym(if full { &CT_BOOK[2] } else { &CT_BOOK[0] }) as i32) & mask,
                _ => (t0[q] + b.sym(if full { &CT_BOOK[3] } else { &CT_BOOK[0] }) as i32) & mask,
            };
            pred = t[q];
        } else if ch == 1 && w0[q] != 0 {
            t[q] = b.u(1) as i32;
        }
    }
    Ok((t, set))
}

/// §9's line rule: one quant unit's coefficients from spectral codebook n.
fn lines(b: &mut Bits, n: usize, out: &mut [i32]) {
    let (g, c, wb, signed, bk) = SPEC[n];
    let (g, c, wb) = (g as usize, c as usize, wb as u32);
    let book = &SP_BOOK[bk as usize];
    let mask = (1u32 << wb) - 1;
    let mut i = 0;
    while i < out.len() {
        if g > 1 && !b.flag() {
            i += g * c;
            continue;
        }
        for _ in 0..g {
            let v = b.sym(book);
            for j in 0..c {
                let e = (v >> (j as u32 * wb)) & mask;
                let x = if signed {
                    sx(e, wb)
                } else if e != 0 && b.flag() {
                    -(e as i32)
                } else {
                    e as i32
                };
                if let Some(o) = out.get_mut(i) {
                    *o = x;
                }
                i += 1;
            }
        }
    }
}

/// §11.3's direct location for point i after location `prev`.
fn direct_loc(b: &mut Bits, i: usize, prev: i32) -> i32 {
    if i == 0 || prev < 15 {
        b.u(5) as i32
    } else if prev >= 30 {
        31
    } else {
        prev + 1 + b.u(bitlen(30 - prev)) as i32
    }
}

/// §11.3's location chain for one subband.
fn loc_chain(b: &mut Bits, g: &mut GainSb) {
    if g.n == 0 {
        return;
    }
    g.loc[0] = b.u(5) as i32;
    for i in 1..g.n {
        let bk = if g.lev[i] <= g.lev[i - 1] { &GC_BOOK[7] } else { &GC_BOOK[9] };
        g.loc[i] = g.loc[i - 1] + b.sym(bk) as i32;
    }
}

/// §11.2's level chain for one subband.
fn level_chain(b: &mut Bits, g: &mut GainSb) {
    if g.n == 0 {
        return;
    }
    g.lev[0] = b.sym(&GC_BOOK[2]) as i32;
    for i in 1..g.n {
        g.lev[i] = (g.lev[i - 1] + b.sym(&GC_BOOK[3]) as i32) & 15;
    }
}

/// §11: channel ch's gain-control data; `rf` is channel 0's.
fn gain(b: &mut Bits, ch: usize, rf: &[GainSb; 16]) -> Result<[GainSb; 16], FrameError> {
    let mut g = [GainSb::default(); 16];
    if !b.flag() {
        return Ok(g);
    }
    let coded = b.u(4) as usize + 1;
    let repl = if b.flag() { b.u(4) as usize + 1 } else { coded };
    // Point counts (§11.1).
    match (b.u(2), ch) {
        (0, _) => {
            for x in &mut g[..coded] {
                x.n = b.u(3) as usize;
            }
        }
        (1, _) => {
            for x in &mut g[..coded] {
                x.n = b.sym(&GC_BOOK[0]) as usize;
            }
        }
        (2, 1) => {
            for (x, r) in g[..coded].iter_mut().zip(rf) {
                x.n = (r.n + b.sym(&GC_BOOK[1]) as usize) & 7;
            }
        }
        (2, _) => {
            g[0].n = b.sym(&GC_BOOK[0]) as usize;
            for k in 1..coded {
                g[k].n = (g[k - 1].n + b.sym(&GC_BOOK[1]) as usize) & 7;
            }
        }
        (_, 1) => {
            for (x, r) in g[..coded].iter_mut().zip(rf) {
                x.n = r.n;
            }
        }
        _ => {
            let (d, m) = (b.u(2), b.u(3) as usize);
            for x in &mut g[..coded] {
                x.n = m + b.u(d) as usize;
                if x.n > 7 {
                    return Err(E::Gain);
                }
            }
        }
    }
    // Levels (§11.2).
    let clone = |x: &mut GainSb, r: &GainSb| {
        for i in 0..x.n {
            x.lev[i] = if i < r.n { r.lev[i] } else { 7 };
        }
    };
    match (b.u(2), ch) {
        (0, _) => {
            for x in &mut g[..coded] {
                for i in 0..x.n {
                    x.lev[i] = b.u(4) as i32;
                }
            }
        }
        (1, 1) => {
            for (x, r) in g[..coded].iter_mut().zip(rf) {
                for i in 0..x.n {
                    let p = if i < r.n { r.lev[i] } else { 7 };
                    x.lev[i] = (p + b.sym(&GC_BOOK[5]) as i32) & 15;
                }
            }
        }
        (1, _) => {
            for x in &mut g[..coded] {
                level_chain(b, x);
            }
        }
        (2, 1) => {
            for (x, r) in g[..coded].iter_mut().zip(rf) {
                if x.n > 0 {
                    if b.flag() {
                        level_chain(b, x);
                    } else {
                        clone(x, r);
                    }
                }
            }
        }
        (2, _) => {
            level_chain(b, &mut g[0]);
            for k in 1..coded {
                let p = g[k - 1];
                for i in 0..g[k].n {
                    let pi = if i < p.n { p.lev[i] } else { 7 };
                    g[k].lev[i] = (pi + b.sym(&GC_BOOK[4]) as i32) & 15;
                }
            }
        }
        (_, 1) => {
            for (x, r) in g[..coded].iter_mut().zip(rf) {
                clone(x, r);
            }
        }
        _ => {
            let (d, m) = (b.u(2), b.u(4) as i32);
            for x in &mut g[..coded] {
                for i in 0..x.n {
                    x.lev[i] = m + b.u(d) as i32;
                    if x.lev[i] > 15 {
                        return Err(E::Gain);
                    }
                }
            }
        }
    }
    // Locations (§11.3).
    match (b.u(2), ch) {
        (0, _) => {
            for x in &mut g[..coded] {
                for i in 0..x.n {
                    let p = if i > 0 { x.loc[i - 1] } else { 0 };
                    x.loc[i] = direct_loc(b, i, p);
                }
            }
        }
        (1, 1) => {
            for (x, r) in g[..coded].iter_mut().zip(rf) {
                if x.n == 0 {
                    continue;
                }
                let p = if r.n > 0 { r.loc[0] } else { 0 };
                x.loc[0] = (p + b.sym(&GC_BOOK[10]) as i32) & 31;
                for i in 1..x.n {
                    let beyond = i >= r.n;
                    x.loc[i] = if x.lev[i] > x.lev[i - 1] {
                        if beyond {
                            x.loc[i - 1] + b.sym(&GC_BOOK[9]) as i32
                        } else if b.flag() {
                            direct_loc(b, i, x.loc[i - 1])
                        } else {
                            r.loc[i]
                        }
                    } else if beyond {
                        x.loc[i - 1] + b.sym(&GC_BOOK[7]) as i32
                    } else {
                        (r.loc[i] + b.sym(&GC_BOOK[10]) as i32) & 31
                    };
                }
            }
        }
        (1, _) => {
            for x in &mut g[..coded] {
                loc_chain(b, x);
            }
        }
        (2, 1) => {
            for (x, r) in g[..coded].iter_mut().zip(rf) {
                if x.n == 0 {
                    continue;
                }
                if x.n > r.n || b.flag() {
                    loc_chain(b, x);
                } else {
                    x.loc[..x.n].copy_from_slice(&r.loc[..x.n]);
                }
            }
        }
        (2, _) => {
            for i in 0..g[0].n {
                let p = if i > 0 { g[0].loc[i - 1] } else { 0 };
                g[0].loc[i] = direct_loc(b, i, p);
            }
            for k in 1..coded {
                let p = g[k - 1];
                let x = &mut g[k];
                if x.n == 0 {
                    continue;
                }
                let pi = if p.n > 0 { p.loc[0] } else { 0 };
                x.loc[0] = (pi + b.sym(&GC_BOOK[6]) as i32) & 31;
                for i in 1..x.n {
                    let beyond = i >= p.n;
                    let rising = x.lev[i] > x.lev[i - 1];
                    let bk = match (rising, beyond) {
                        (false, false) => 6,
                        (false, true) => 7,
                        (true, false) => 8,
                        (true, true) => 9,
                    };
                    let d = b.sym(&GC_BOOK[bk]) as i32;
                    x.loc[i] = if beyond { x.loc[i - 1] + d } else { (p.loc[i] + d) & 31 };
                }
            }
        }
        (_, 1) => {
            for (x, r) in g[..coded].iter_mut().zip(rf) {
                for i in 0..x.n {
                    x.loc[i] = if i >= r.n {
                        let p = if i > 0 { x.loc[i - 1] } else { 0 };
                        direct_loc(b, i, p)
                    } else {
                        r.loc[i]
                    };
                }
            }
        }
        _ => {
            let (d, m) = (b.u(2) + 1, b.u(5) as i32);
            for x in &mut g[..coded] {
                for i in 0..x.n {
                    x.loc[i] = m + i as i32 + b.u(d) as i32;
                }
            }
        }
    }
    for x in &g[..coded] {
        for i in 0..x.n {
            if !(0..32).contains(&x.loc[i]) || (i > 0 && x.loc[i] <= x.loc[i - 1]) {
                return Err(E::Gain);
            }
        }
    }
    for k in coded..repl.min(16) {
        g[k] = g[k - 1];
    }
    Ok(g)
}

/// §12: the unit's tone data.
fn tones(b: &mut Bits, chans: usize) -> Result<Tones, FrameError> {
    let mut t = Tones::default();
    if !b.flag() {
        return Ok(t);
    }
    t.present = true;
    if !b.flag() {
        return Err(E::AmplitudeMode);
    }
    let bands = b.sym(&TN_BOOK[0]) as usize + 1;
    let (share, mswap) = if chans == 2 {
        let (h, ms, i) = (b.flags(bands), b.flags(bands), b.flags(bands));
        t.inv = i;
        (h, ms)
    } else {
        ([false; 16], [false; 16])
    };
    let mut total = 0;
    for ch in 0..chans {
        let has: Vec<usize> = (0..bands).filter(|&k| ch == 0 || !share[k]).collect();
        let [g0, g1] = &mut t.groups;
        let (g, r) = if ch == 0 { (g0, &*g1) } else { (g1, &*g0) };
        // a. Envelopes.
        if ch == 0 || !b.flag() {
            for &k in &has {
                let e = &mut g[k].pend;
                e.start = b.flag();
                e.a = if e.start { b.u(5) as i32 } else { -1 };
                e.stop = b.flag();
                e.z = if e.stop { b.u(5) as i32 } else { 32 };
            }
        } else {
            for &k in &has {
                g[k].pend = r[k].pend;
            }
        }
        // b. Wave counts.
        let mode = b.u(ch as u32 + 1);
        for &k in &has {
            g[k].n = match mode {
                0 => b.u(4) as usize,
                1 => b.sym(&TN_BOOK[1]) as usize,
                2 => (r[k].n as i32 + sx(b.sym(&TN_BOOK[2]), 3)).rem_euclid(16) as usize,
                _ => r[k].n,
            };
        }
        for &k in &has {
            g[k].o = total;
            total += g[k].n;
            if total > 48 {
                return Err(E::Tones);
            }
        }
        let w = &mut t.waves;
        // c. Frequencies.
        if ch == 0 || !b.flag() {
            for &k in &has {
                let (o, n) = (g[k].o, g[k].n);
                if n == 0 {
                    continue;
                }
                if n > 1 && b.flag() {
                    w[o + n - 1].f = b.u(10) as i32;
                    for i in (0..n - 1).rev() {
                        w[o + i].f = b.u(bitlen(w[o + i + 1].f)) as i32;
                    }
                } else {
                    for i in 0..n {
                        w[o + i].f = if i == 0 || w[o + i - 1].f < 512 {
                            b.u(10) as i32
                        } else {
                            let k = bitlen(1023 - w[o + i - 1].f);
                            b.u(k) as i32 + 1024 - (1 << k)
                        };
                    }
                }
            }
        } else {
            for &k in &has {
                let (o, n, ro, rn) = (g[k].o, g[k].n, r[k].o, r[k].n);
                for i in 0..n {
                    let p = if i < rn {
                        w[ro + i].f
                    } else if rn > 0 {
                        w[ro + rn - 1].f
                    } else {
                        0
                    };
                    w[o + i].f = (p + sx(b.sym(&TN_BOOK[6]), 8)).rem_euclid(1024);
                }
            }
        }
        // d. The amplitude reference map (channel 1).
        let mut refs = [None; 48];
        if ch == 1 {
            for &k in &has {
                let (o, n, ro, rn) = (g[k].o, g[k].n, r[k].o, r[k].n);
                for j in 0..n {
                    let mut best = (1024, None);
                    for i in 0..rn {
                        let d = (w[o + j].f - w[ro + i].f).abs();
                        if d < best.0 {
                            best = (d, Some(ro + i));
                        }
                    }
                    refs[o + j] = if best.0 < 8 {
                        best.1
                    } else if j < rn {
                        Some(ro + j)
                    } else {
                        None
                    };
                }
            }
        }
        // e. Amplitudes.
        let mode = b.u(ch as u32 + 1);
        for &k in &has {
            for j in g[k].o..g[k].o + g[k].n {
                w[j].a = match mode {
                    0 => b.u(6) as i32,
                    1 => b.sym(&TN_BOOK[3]) as i32 + 20,
                    2 => (refs[j].map_or(34, |i| w[i].a) + sx(b.sym(&TN_BOOK[5]), 5)).rem_euclid(64),
                    _ => refs[j].map_or(32, |i| w[i].a),
                };
            }
        }
        // f. Phases.
        for &k in &has {
            for x in &mut w[g[k].o..g[k].o + g[k].n] {
                x.ph = b.u(5) as i32;
            }
        }
    }
    if chans == 2 {
        for k in 0..bands {
            if share[k] {
                t.groups[1][k] = t.groups[0][k];
            }
            if mswap[k] {
                let g0 = t.groups[0][k];
                t.groups[0][k] = t.groups[1][k];
                t.groups[1][k] = g0;
            }
        }
    }
    Ok(t)
}

/// §4: one MONO (chans 1) or STEREO (chans 2) unit's syntax.
fn unit(b: &mut Bits, chans: usize) -> Result<Unit, FrameError> {
    let mut u = Unit::default();
    let nq = b.u(5) as usize + 1;
    if (29..=31).contains(&nq) {
        return Err(E::QuCount);
    }
    u.nq = nq;
    u.mute = b.flag();
    let w0 = word_lengths(b, 0, nq, &[0; 32])?;
    u.ch[0].wl = w0;
    if chans == 2 {
        u.ch[1].wl = word_lengths(b, 1, nq, &w0)?;
    }
    u.used = (0..nq).rev().find(|&q| u.ch[0].wl[q] != 0 || u.ch[1].wl[q] != 0).map_or(0, |q| q + 1);
    u.nsb = QU_SB[nq - 1] as usize + 1;
    u.ncsb = if u.used > 0 { QU_SB[u.used - 1] as usize + 1 } else { 0 };
    if u.used > 0 {
        let s0 = scale_factors(b, 0, u.used, &[0; 32])?;
        u.ch[0].sf = s0;
        if chans == 2 {
            u.ch[1].sf = scale_factors(b, 1, u.used, &s0)?;
        }
        u.full = b.flag();
        let (t0, set0) = code_tables(b, 0, u.full, u.used, &w0, &w0, &[0; 32])?;
        (u.ch[0].ct, u.ch[0].set) = (t0, set0);
        if chans == 2 {
            let w1 = u.ch[1].wl;
            (u.ch[1].ct, u.ch[1].set) = code_tables(b, 1, u.full, u.used, &w1, &w0, &t0)?;
        }
    }
    // §9: spectra and power levels.
    for ch in 0..chans {
        let [c0, c1] = &mut u.ch;
        let (c, r) = if ch == 0 { (c0, &*c1) } else { (c1, &*c0) };
        for q in 0..u.used {
            let (lo, hi) = (QU_BOUND[q] as usize, QU_BOUND[q + 1] as usize);
            let (w, t) = (c.wl[q] as usize, c.ct[q] as usize);
            if w > 0 {
                let t = if u.full { t } else { CT_MAP[(c.set * 7 + w - 1) * 4 + t] as usize };
                lines(b, (c.set * 8 + t) * 7 + w - 1, &mut c.coef[lo..hi]);
            } else if ch == 1 && r.wl[q] > 0 && t == 0 {
                c.coef[lo..hi].copy_from_slice(&r.coef[lo..hi]);
                c.wl[q] = r.wl[q];
            }
        }
        if u.used > 2 {
            for x in &mut c.pl[..PC_GROUPS[u.ncsb - 1] as usize] {
                *x = b.u(4) as i32;
            }
        }
    }
    if chans == 2 {
        u.swap = b.flags(u.ncsb);
        u.negate = b.flags(u.ncsb);
    }
    for c in &mut u.ch[..chans] {
        c.win = b.flags(u.nsb);
    }
    let g0 = gain(b, 0, &[GainSb::default(); 16])?;
    u.ch[0].gain = g0;
    if chans == 2 {
        u.ch[1].gain = gain(b, 1, &g0)?;
    }
    u.tones = tones(b, chans)?;
    // §13: the noise fields are parsed and unused.
    if b.flag() {
        b.u(8);
    }
    Ok(u)
}

// ---- synthesis (§14-§16) -----------------------------------------------------------------------

struct Tables {
    /// cos((π/128)(n + 1/2 + 64)(k + 1/2)), [n][k].
    imdct: Vec<[f32; 128]>,
    s128: [f32; 128],
    s64: [f32; 64],
    /// sin(2π m / 2048).
    sin: Vec<f32>,
    /// Hn(i) = (1 - cos(2πi/256)) / 2.
    hann: [f32; 256],
    /// -(1/1024) cos((π/16)(m + 16.5)(b + 0.5)), [m][b].
    pqf: [[f32; 16]; 16],
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| Tables {
        imdct: (0..256)
            .map(|n| std::array::from_fn(|k| ((PI / 128.0) * (n as f64 + 0.5 + 64.0) * (k as f64 + 0.5)).cos() as f32))
            .collect(),
        s128: std::array::from_fn(|n| ((n as f64 + 0.5) * PI / 256.0).sin() as f32),
        s64: std::array::from_fn(|n| ((n as f64 + 0.5) * PI / 128.0).sin() as f32),
        sin: (0..2048).map(|m| (2.0 * PI * m as f64 / 2048.0).sin() as f32).collect(),
        hann: std::array::from_fn(|i| ((1.0 - (2.0 * PI * i as f64 / 256.0).cos()) / 2.0) as f32),
        pqf: std::array::from_fn(|m| {
            std::array::from_fn(|b| (-(1.0 / 1024.0) * ((PI / 16.0) * (m as f64 + 16.5) * (b as f64 + 0.5)).cos()) as f32)
        }),
    })
}

/// lev(ℓ) = 2^(6 - ℓ) (§15.1 c).
fn lev(l: i32) -> f32 {
    2f32.powi(6 - l)
}

/// §15.1 a-b: one subband's IMDCT and window.
fn imdct_window(x: &[f32], odd: bool, prev_steep: bool, steep: bool, y: &mut [f32; 256]) {
    let t = tables();
    let mut xs = [0f32; 128];
    for (k, v) in xs.iter_mut().enumerate() {
        *v = if odd { x[127 - k] } else { x[k] };
    }
    for (n, o) in y.iter_mut().enumerate() {
        *o = t.imdct[n].iter().zip(&xs).map(|(c, v)| c * v).sum();
    }
    if !prev_steep {
        for (v, w) in y.iter_mut().zip(&t.s128) {
            *v *= w;
        }
    } else {
        y[..32].fill(0.0);
        for i in 0..64 {
            y[32 + i] *= t.s64[i];
        }
    }
    if !steep {
        for i in 0..128 {
            y[128 + i] *= t.s128[127 - i];
        }
    } else {
        for i in 0..64 {
            y[160 + i] *= t.s64[63 - i];
        }
        y[224..].fill(0.0);
    }
}

/// §15.1 c: gain compensation and overlap-add into t.
fn gain_overlap(y: &[f32; 256], over: &mut [f32; 128], gp: &GainSb, gc: &GainSb, t: &mut [f32; 128]) {
    let mu = if gc.n > 0 { lev(gc.lev[0]) } else { 1.0 };
    for n in 0..128 {
        t[n] = y[n] * mu + over[n];
    }
    let mut p = 0usize;
    for i in 0..gp.n {
        let e = 4 * gp.loc[i] as usize;
        let mut l = lev(gp.lev[i]);
        let next = if i + 1 < gp.n { gp.lev[i + 1] } else { 6 };
        let r = 2f32.powf(-((next - gp.lev[i]) as f32) / 4.0);
        while p < e.min(128) {
            t[p] *= l;
            p += 1;
        }
        for _ in 0..4 {
            if p < 128 {
                t[p] *= l;
            }
            l *= r;
            p += 1;
        }
    }
    over.copy_from_slice(&y[128..]);
}

/// §15.2 c: one region of a wave group.
fn render(waves: &[Wave], o: i32, env: Env, invert: bool) -> [f32; 128] {
    let t = tables();
    let mut buf = [0f32; 128];
    for w in waves {
        let amp = 2f32.powf((w.a - 3) as f32 / 4.0);
        let mut m = (64 * w.ph - (o ^ 128) * w.f).rem_euclid(2048);
        for x in buf.iter_mut() {
            *x += amp * t.sin[m as usize];
            m = (m + w.f) & 2047;
        }
    }
    if invert {
        buf.iter_mut().for_each(|x| *x = -*x);
    }
    if env.start {
        let p = 4 * env.a - o;
        if p > 0 && p <= 128 {
            buf[..p as usize].fill(0.0);
        }
        if !(env.stop && env.z == env.a) {
            for (k, h) in [0, 32, 64, 96].into_iter().enumerate() {
                let i = p + k as i32;
                if (0..128).contains(&i) {
                    buf[i as usize] *= t.hann[h];
                }
            }
        }
    }
    if env.stop {
        let p = 4 * (env.z + 1) - o;
        if p > 0 && p <= 128 {
            for (k, h) in [96, 64, 32, 0].into_iter().enumerate() {
                let i = p - 4 + k as i32;
                if i >= 0 {
                    buf[i as usize] *= t.hann[h];
                }
            }
        }
        for x in buf.iter_mut().skip(p.max(0) as usize) {
            *x = 0.0;
        }
    }
    buf
}

/// The 16-band PQF's history (§15.3).
#[derive(Clone, Debug)]
struct Pqf {
    ha: [[f32; 8]; 24],
    hb: [[f32; 8]; 24],
    p: usize,
}

impl Default for Pqf {
    fn default() -> Pqf {
        Pqf { ha: [[0.0; 8]; 24], hb: [[0.0; 8]; 24], p: 0 }
    }
}

impl Pqf {
    fn run(&mut self, sb: &[[f32; 128]; 16], out: &mut [f32]) {
        let t = tables();
        for s in 0..128 {
            let mut v = [0f32; 16];
            for (m, vm) in v.iter_mut().enumerate() {
                *vm = (0..16).map(|b| sb[b][s] * t.pqf[m][b]).sum();
            }
            let p = self.p;
            for i in 0..8 {
                self.ha[p][i] = v[8 + i];
                self.hb[p][i] = v[7 - i];
            }
            for i in 0..8 {
                let (mut lo, mut hi) = (0f32, 0f32);
                for tau in 0..12 {
                    let (a, bb) = (&self.ha[(p + 2 * tau) % 24], &self.hb[(p + 2 * tau + 1) % 24]);
                    lo += a[i] * H1[tau * 16 + i] + bb[i] * H2[tau * 16 + i];
                    hi += a[7 - i] * H1[tau * 16 + 8 + i] + bb[7 - i] * H2[tau * 16 + 8 + i];
                }
                out[16 * s + i] = lo;
                out[16 * s + 8 + i] = hi;
            }
            self.p = (self.p + 23) % 24;
        }
    }
}

/// A unit's state across frames (§17.1).
#[derive(Clone)]
struct State {
    win: [[bool; 16]; 2],
    gain: [[GainSb; 16]; 2],
    tones: Tones,
    over: [[[f32; 128]; 16]; 2],
    pqf: [Pqf; 2],
}

impl Default for State {
    fn default() -> State {
        State {
            win: [[false; 16]; 2],
            gain: [[GainSb::default(); 16]; 2],
            tones: Tones::default(),
            over: [[[0.0; 128]; 16]; 2],
            pqf: [Pqf::default(), Pqf::default()],
        }
    }
}

/// An ATRAC3plus decoder for one stream: mono (configuration 1) or stereo (2).
#[derive(Clone)]
pub struct Decoder {
    chans: usize,
    st: Box<State>,
    spec: Box<[[f32; 2048]; 2]>,
    pcm: Box<[[f32; 2048]; 2]>,
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("atrac3plus::Decoder").field("chans", &self.chans).finish_non_exhaustive()
    }
}

impl Decoder {
    /// Channels 1 or 2 (the configurations in scope, §20).
    pub fn new(channels: usize) -> Decoder {
        Decoder { chans: channels.clamp(1, 2), st: Box::default(), spec: Box::new([[0.0; 2048]; 2]), pcm: Box::new([[0.0; 2048]; 2]) }
    }

    pub fn reset(&mut self) {
        *self.st = State::default();
    }

    pub fn channels(&self) -> usize {
        self.chans
    }

    /// Decodes one frame into `out` (2048 samples a channel, interleaved s16). A bad frame gives
    /// silence and leaves the state as it was (§19).
    pub fn decode(&mut self, frame: &[u8], out: &mut [i16]) -> Result<(), FrameError> {
        let r = self.frame(frame);
        let n = 2048 * self.chans;
        match r {
            Ok(()) => {
                for (i, o) in out[..n].iter_mut().enumerate() {
                    let x = self.pcm[i % self.chans][i / self.chans];
                    *o = (32768.0 * x).round().clamp(-32768.0, 32767.0) as i16;
                }
            }
            Err(_) => out[..n].fill(0),
        }
        r
    }

    fn frame(&mut self, frame: &[u8]) -> Result<(), FrameError> {
        let mut b = Bits { d: frame, pos: 0 };
        if b.flag() {
            return Err(E::StartBit);
        }
        let mut decoded = None;
        while b.left() >= 2 {
            match b.u(2) {
                3 => break,
                ty if ty as usize + 1 == self.chans && decoded.is_none() => decoded = Some(unit(&mut b, self.chans)?),
                _ => return Err(E::UnitType),
            }
        }
        let u = decoded.ok_or(E::UnitType)?;
        self.synthesize(u);
        Ok(())
    }

    // Subband loops index several per-subband arrays at once, as the spec writes them.
    #[allow(clippy::needless_range_loop)]
    fn synthesize(&mut self, mut u: Unit) {
        let c = self.chans;
        // §14.1: dequantisation.
        for ch in 0..c {
            let y = &mut self.spec[ch];
            y.fill(0.0);
            if u.mute {
                continue;
            }
            let k = &u.ch[ch];
            for q in 0..u.used {
                let w = k.wl[q] as usize;
                if w == 0 {
                    continue;
                }
                let m = SF[k.sf[q] as usize] * MS[w];
                let r = QU_BOUND[q] as usize..QU_BOUND[q + 1] as usize;
                for (o, &v) in y[r.clone()].iter_mut().zip(&k.coef[r]) {
                    *o = v as f32 * m;
                }
            }
        }
        if !u.mute {
            // §14.2: power compensation.
            let r: i32 = (0..u.used).map(|q| u.ch[0].sf[q] + if c == 2 { u.ch[1].sf[q] } else { 0 }).sum();
            for ch in 0..c {
                for b in 0..u.ncsb {
                    let e = if c == 2 && u.swap[b] { 1 - ch } else { ch };
                    let g = u.ch[e].pl[PC_GROUP[b] as usize];
                    if g == 15 {
                        continue;
                    }
                    let (g1, g0) = (&u.ch[e].gain[b], &self.st.gain[e][b]);
                    let gamma = if g1.n > 0 { 6 - g1.lev[0] } else { 0 };
                    let mut v = 0;
                    for i in 0..g0.n {
                        v = v.max(gamma - (g0.lev[i] - 6));
                    }
                    for i in 0..g1.n {
                        v = v.max(6 - g1.lev[i]);
                    }
                    let lam = PL[g as usize] / 2f32.powi(v);
                    let start = ((r + 128 * b as i32) & 0x3FC) as usize;
                    let k = &u.ch[ch];
                    for q in SB_QU[b] as usize..SB_QU[b + 1] as usize {
                        let w = k.wl[q];
                        if (b == 0 && q < 2) || w <= 0 {
                            continue;
                        }
                        let kappa = SF[k.sf[q] as usize] * MS[w as usize] / 2f32.powi(w) * lam;
                        let lo = QU_BOUND[q] as usize;
                        for j in 0..QU_BOUND[q + 1] as usize - lo {
                            self.spec[ch][lo + j] += kappa * NOISE[(start + j) % 1024];
                        }
                    }
                }
            }
            // §14.3: stereo processing.
            if c == 2 {
                let [a, bb] = &mut *self.spec;
                for b in 0..u.ncsb {
                    let r = 128 * b..128 * b + 128;
                    if u.swap[b] {
                        a[r.clone()].swap_with_slice(&mut bb[r.clone()]);
                    }
                    if u.negate[b] {
                        bb[r].iter_mut().for_each(|x| *x = -*x);
                    }
                }
            }
        }
        // §15: per channel, the subbands, the tones, the PQF.
        let st = &mut *self.st;
        let mut y = [0f32; 256];
        for ch in 0..c {
            let mut t = [[0f32; 128]; 16];
            for b in 0..16 {
                if b >= u.nsb {
                    st.over[ch][b] = [0.0; 128];
                    continue;
                }
                imdct_window(&self.spec[ch][128 * b..128 * b + 128], b & 1 == 1, st.win[ch][b], u.ch[ch].win[b], &mut y);
                gain_overlap(&y, &mut st.over[ch][b], &st.gain[ch][b], &u.ch[ch].gain[b], &mut t[b]);
            }
            if u.tones.present || st.tones.present {
                tone_synthesis(ch, u.nsb, &st.tones, &mut u.tones, &mut t);
            }
            st.pqf[ch].run(&t, &mut self.pcm[ch]);
        }
        // §15.4: this frame becomes the previous one.
        for ch in 0..c {
            st.win[ch] = u.ch[ch].win;
            st.gain[ch] = u.ch[ch].gain;
        }
        st.tones = u.tones;
    }
}

/// §15.2: adds channel ch's tones to its subband samples.
#[allow(clippy::needless_range_loop)]
fn tone_synthesis(ch: usize, nsb: usize, prev: &Tones, cur: &mut Tones, t: &mut [[f32; 128]; 16]) {
    let h = &tables().hann;
    for b in 0..nsb {
        let old = prev.groups[ch][b];
        let new = &mut cur.groups[ch][b];
        if old.n == 0 && new.n == 0 {
            continue;
        }
        let (np, op) = (new.pend, old.pend);
        let (start, a) = if np.start && np.a < np.z {
            (true, np.a + 32)
        } else if op.start {
            (true, op.a)
        } else {
            (false, 0)
        };
        let (stop, z) = if op.stop && op.z >= a {
            (true, op.z)
        } else if np.stop {
            (true, np.z + 32)
        } else {
            (false, 64)
        };
        let env = Env { start, a, stop, z };
        new.comb = Some(env);
        let new = *new;
        let oenv = old.comb.unwrap_or_default();
        let w1 = (old.n > 0 && oenv.z >= 32).then(|| render(&prev.waves[old.o..old.o + old.n], 128, oenv, ch == 1 && prev.inv[b]));
        let w2 = (new.n > 0 && env.a < 32).then(|| render(&cur.waves[new.o..new.o + new.n], 0, env, ch == 1 && cur.inv[b]));
        let both = w1.is_some() && w2.is_some();
        let fade1 = both || (old.n > 0 && !oenv.stop);
        let fade2 = both || (new.n > 0 && !env.start);
        for i in 0..128 {
            if let Some(w) = &w1 {
                t[b][i] += if fade1 { w[i] * h[128 + i] } else { w[i] };
            }
            if let Some(w) = &w2 {
                t[b][i] += if fade2 { w[i] * h[i] } else { w[i] };
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::excessive_precision, clippy::approx_constant)] // the spec's check values, as printed
mod tests {
    use super::*;

    fn bits(s: &str) -> Vec<u8> {
        let v: Vec<u8> = s.bytes().filter(|c| *c == b'0' || *c == b'1').map(|c| c - b'0').collect();
        v.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &x)| a | x << (7 - i))).collect()
    }

    /// §18.2's mono frame, padded to 376 bytes.
    fn mono_frame() -> Vec<u8> {
        let mut f = vec![0x07, 0x0c, 0x00, 0x00, 0x05, 0x10, 0x17, 0x00, 0x00, 0x00, 0x30];
        f.resize(376, 0);
        f
    }

    #[test]
    fn the_codebook_example_decodes() {
        // §18.3: 1101 0 11111 through WL2 gives 5, 0, 4 in 10 bits.
        let d = bits("1101011111");
        let mut b = Bits { d: &d, pos: 0 };
        let v: Vec<u32> = (0..3).map(|_| b.sym(&WL_BOOK[2])).collect();
        assert_eq!((v, b.pos), (vec![5, 0, 4], 10));
    }

    #[test]
    fn the_worked_mono_frame_parses_and_dequantises() {
        // §18.2.
        let f = mono_frame();
        let mut b = Bits { d: &f, pos: 0 };
        assert!(!b.flag());
        assert_eq!(b.u(2), 0);
        let u = unit(&mut b, 1).unwrap();
        assert_eq!((u.nq, u.used, u.nsb, u.ncsb), (8, 1, 1, 1));
        assert_eq!((u.ch[0].wl[0], u.ch[0].sf[0], u.full), (3, 40, true));
        assert_eq!(&u.ch[0].coef[..3], &[2, -1, 0]);
        assert_eq!(b.u(2), 3, "the terminator follows the unit");
        assert_eq!(b.pos, 84);
        let y0 = 2.0 * SF[40] * MS[3];
        assert!((y0 - 184.3176).abs() < 1e-3, "{y0}");
    }

    #[test]
    fn startup_matches_the_spec() {
        // §17.3 (corrected 2026-10-14): the §18.2 frame repeated from reset. Frame 0 starts
        // silent, frame 1 starts 193 193 194 ..., frame 2 starts 222 222 222 222 222 221 ...;
        // frame 1 differs from frame 2 only in samples 0-367 (the PQF history still holds frame
        // 0's subband vectors), and frames 2 and 3 are identical.
        let mut d = Decoder::new(1);
        let f = mono_frame();
        let mut out = [[0i16; 2048]; 4];
        for o in &mut out {
            d.decode(&f, o).unwrap();
        }
        assert_eq!(&out[0][..8], &[0; 8]);
        assert_eq!(&out[1][..8], &[193, 193, 194, 194, 194, 194, 194, 194]);
        assert_eq!(&out[2][..8], &[222, 222, 222, 222, 222, 221, 221, 221]);
        assert_eq!(&out[1][368..], &out[2][368..]);
        assert_ne!(&out[1][..368], &out[2][..368]);
        assert_eq!(out[2], out[3]);
    }

    #[test]
    fn imdct_and_window_check_values() {
        // §18.4.
        let mut x = [0f32; 128];
        x[0] = 1.0;
        let mut y = [0f32; 256];
        imdct_window(&x, false, false, false, &mut y);
        for (n, v) in [
            (0, 0.0043120),
            (1, 0.0127737),
            (63, 0.0043120),
            (64, -0.0043653),
            (127, -0.7027415),
            (128, -0.7114188),
            (191, -0.7114188),
            (255, -0.0043653),
        ] {
            assert!((y[n] - v).abs() < 1e-6, "sine y[{n}] = {}", y[n]);
        }
        imdct_window(&x, false, true, true, &mut y);
        for (n, v) in
            [(0, 0.0), (31, 0.0), (32, 0.0046265), (95, -0.3769790), (127, -0.7027547), (160, -0.9261405), (223, -0.0113660), (224, 0.0)]
        {
            assert!((y[n] - v).abs() < 1e-6, "steep y[{n}] = {}", y[n]);
        }
    }

    #[test]
    fn the_gain_example() {
        // §18.5.
        let y = [1f32; 256];
        let mut over = [0f32; 128];
        let gp = GainSb { n: 1, lev: [4, 0, 0, 0, 0, 0, 0], loc: [8, 0, 0, 0, 0, 0, 0] };
        let mut t = [0f32; 128];
        gain_overlap(&y, &mut over, &gp, &GainSb::default(), &mut t);
        assert!(t[..32].iter().all(|&v| v == 4.0));
        for (i, v) in [4.0, 2.828427, 2.0, 1.414214].into_iter().enumerate() {
            assert!((t[32 + i] - v).abs() < 1e-5, "t[{}] = {}", 32 + i, t[32 + i]);
        }
        assert!(t[36..].iter().all(|&v| v == 1.0));
        assert_eq!(lev(8), 0.25);
    }

    #[test]
    fn power_compensation_numbers() {
        // §18.6.
        let kappa = SF[30] * MS[2] / 4.0 * PL[4];
        assert!((kappa - 5.10025).abs() < 1e-4, "{kappa}");
        let starts: Vec<usize> = (0..4).map(|b| ((1000 + 128 * b) & 0x3FC) as usize).collect();
        assert_eq!(starts, [1000, 104, 232, 360]);
        assert_eq!(&NOISE[1000..1004], &[0.0, -0.24237061, 0.30899048, 0.29504395]);
    }

    #[test]
    fn pqf_impulse() {
        // §18.8.
        let mut p = Pqf::default();
        let mut sb = [[0f32; 128]; 16];
        sb[0][0] = 1024.0;
        let mut out = [0f32; 2048];
        p.run(&sb, &mut out);
        for (n, v) in [
            (0, -4.322428e-7),
            (1, -6.474192e-7),
            (7, 1.050412e-5),
            (8, -1.182436e-5),
            (184, -1.497492e-3),
            (191, -2.311928e-2),
            (192, -2.550819e-2),
            (200, -2.942218e-2),
            (383, -3.917620e-7),
        ] {
            assert!((out[n] - v).abs() < 1e-6f32.max(v.abs() * 1e-3), "out[{n}] = {}", out[n]);
        }
        assert!(out[384..].iter().all(|&v| v == 0.0));
        let sum: f32 = out.iter().sum();
        assert!((sum + 0.4999998).abs() < 1e-4, "{sum}");
    }

    #[test]
    fn an_empty_stereo_unit_is_silence() {
        // §18.9 (71 bits).
        let f = bits("0 01 00111 0 00 000000000000000000000000 00 000000000000000000000000 0 0 0 0 0 0 0 0 11");
        let mut d = Decoder::new(2);
        let mut out = vec![1i16; 4096];
        d.decode(&f, &mut out).unwrap();
        assert!(out.iter().all(|&s| s == 0));
    }

    #[test]
    fn a_tone_has_its_amplitude_and_frequency() {
        // §18.7: one wave, f = 100, A = 40, φ = 0 in band 0 over 4 frames: a peak near 607 (s16)
        // at about 134.6 Hz.
        let mut d = Decoder::new(1);
        let mut pcm = Vec::new();
        for _ in 0..4 {
            let mut u = Unit { nq: 8, nsb: 1, ..Unit::default() };
            u.tones.present = true;
            u.tones.groups[0][0] = Group { pend: Env { start: false, a: -1, stop: false, z: 32 }, n: 1, o: 0, comb: None };
            u.tones.waves[0] = Wave { f: 100, a: 40, ph: 0 };
            d.synthesize(u);
            pcm.extend(d.pcm[0].iter().map(|&x| x * 32768.0));
        }
        let tail = &pcm[4096..];
        let peak = tail.iter().fold(0f32, |m, &x| m.max(x.abs()));
        assert!((peak - 607.0).abs() < 12.0, "peak {peak}");
        let crossings = tail.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        let hz = crossings as f32 * 44100.0 / tail.len() as f32;
        assert!((hz - 134.6).abs() < 15.0, "{hz} Hz");
    }
}
