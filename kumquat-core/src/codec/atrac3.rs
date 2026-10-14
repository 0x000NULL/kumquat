//! ATRAC3, written from `docs/spec/atrac3.md` and `docs/spec/atrac3-tables.md` alone (the clean
//! room: docs/CLEAN-ROOM.md "Codecs"). Section numbers below are the spec's.
//!
//! A frame of `block_align` bytes decodes to 1024 samples a channel: each channel's sound unit
//! (gain control, tonal components, the subband spectrum) is inverse-quantised into a 1024-line
//! spectrum, transformed as four 256-line bands (IMDCT, window, gain compensation, overlap),
//! combined across the pair in joint stereo (matrixing, weighting), and joined by a three-stage
//! QMF tree into 1024 samples.
//!
//! Where the spec flags its reference as possibly wrong, [`Options`] selects; the defaults
//! follow the spec's recommendation (the reference's behaviour), to be settled by ear.

use std::f64::consts::PI;
use std::sync::OnceLock;

/// The spec's three flagged spots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// §3.10: transform only the bands up to the reference's band count B (true), or all four.
    pub band_count_rule: bool,
    /// §3.12: selector 2's transition coefficients (0, 0) as the reference has them (true), or
    /// the steady-state rule's (1, 1).
    pub selector2_zero: bool,
    /// §3.13: the weighting ramp between one generation's two members (the reference, true), or
    /// from the older to the old value of each channel.
    pub weight_ramp_reference: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options { band_count_rule: true, selector2_zero: true, weight_ramp_reference: true }
    }
}

/// Why a frame failed to decode (§3.16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    Sync,
    TonalMode,
    TonalSelector,
    TooManyTonals,
    GainOrder,
    FillRun,
    Size,
}

// ---- the bit reader --------------------------------------------------------------------------

/// MSB-first bits of a byte slice; reads past the end give zeros.
struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bit(&self, p: usize) -> u32 {
        self.d.get(p >> 3).map_or(0, |b| ((b >> (7 - (p & 7))) & 1) as u32)
    }

    fn peek(&self, n: u32) -> u32 {
        (0..n as usize).fold(0, |v, i| v << 1 | self.bit(self.pos + i))
    }

    fn u(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.pos += n as usize;
        v
    }

    fn s(&mut self, n: u32) -> i32 {
        ((self.u(n) << (32 - n)) as i32) >> (32 - n)
    }
}

// ---- tables (atrac3-tables.md) ---------------------------------------------------------------

/// T1: each book's (length, value) in canonical code order. Book 1's values are its symbols
/// 0..8 (pairs in T10).
const BOOK1: [(u8, i8); 9] = [(1, 0), (3, 1), (3, 2), (4, 3), (4, 4), (5, 5), (5, 6), (5, 7), (5, 8)];
const BOOK2: [(u8, i8); 5] = [(1, 0), (3, 1), (3, -1), (3, 2), (3, -2)];
const BOOK3: [(u8, i8); 7] = [(1, 0), (3, 1), (3, -1), (4, 2), (4, -2), (4, 3), (4, -3)];
const BOOK4: [(u8, i8); 9] = [(1, 0), (3, 1), (3, -1), (4, 2), (4, -2), (5, 3), (5, -3), (5, 4), (5, -4)];

/// Books 5-7 by T1's lengths and value orders (generated: see `book_entries`).
fn book_entries(book: usize) -> Vec<(u8, i8)> {
    let pm = |v: i8| [v, -v];
    let mut out = Vec::new();
    match book {
        1 => out.extend_from_slice(&BOOK1),
        2 => out.extend_from_slice(&BOOK2),
        3 => out.extend_from_slice(&BOOK3),
        4 => out.extend_from_slice(&BOOK4),
        5 => {
            out.push((2, 0));
            for (len, v) in [(3, 1), (4, 2), (4, 3), (4, 7), (5, 4), (6, 5), (6, 6)] {
                out.extend(pm(v).map(|x| (len, x)));
            }
        }
        6 => {
            out.push((3, 0));
            for (len, v) in [(4, 1), (4, 2), (4, 3), (4, 15), (5, 4), (5, 5), (5, 6), (6, 7), (6, 8), (6, 9), (6, 10)] {
                out.extend(pm(v).map(|x| (len, x)));
            }
            for v in 11..=14 {
                out.extend(pm(v).map(|x| (7, x)));
            }
        }
        _ => {
            out.push((3, 0));
            out.extend(pm(31).map(|x| (4, x)));
            for v in 1..=30i8 {
                let len = match v {
                    1..=5 => 5,
                    6..=13 => 6,
                    14..=20 => 7,
                    _ => 8,
                };
                out.extend(pm(v).map(|x| (len, x)));
            }
        }
    }
    out
}

/// A book as an 8-bit lookup: for every 8-bit window, the value and the code's length.
struct Book {
    lut: [(i8, u8); 256],
}

impl Book {
    /// Canonical codes (§3.7): the first entry all zeros, each next one the previous plus one,
    /// shifted left by the growth in length.
    fn new(book: usize) -> Book {
        let mut lut = [(0i8, 0u8); 256];
        let (mut code, mut len) = (0u32, 0u8);
        for (i, &(l, v)) in book_entries(book).iter().enumerate() {
            if i > 0 {
                code = (code + 1) << (l - len);
            }
            len = l;
            let base = (code << (8 - l)) as usize;
            for k in 0..1usize << (8 - l) {
                lut[base + k] = (v, l);
            }
        }
        Book { lut }
    }

    fn read(&self, b: &mut Bits) -> i32 {
        let (v, l) = self.lut[b.peek(8) as usize];
        b.pos += l as usize;
        v as i32
    }
}

/// T10: book 1's symbol to its coefficient pair.
const PAIRS: [(i32, i32); 9] = [(0, 0), (0, 1), (0, -1), (1, 0), (-1, 0), (1, 1), (1, -1), (-1, 1), (-1, -1)];
/// T10: selector 1's 2-bit CLC field.
const CLC2: [i32; 4] = [0, 1, -2, -1];
/// T3: CLC bits per value for selectors 2..7 (index by selector).
const CLC_BITS: [u32; 8] = [0, 4, 3, 3, 4, 4, 5, 6];
/// T3: the reciprocal quantiser steps.
const RECIP: [f64; 8] = [0.0, 1.0 / 1.5, 1.0 / 2.5, 1.0 / 3.5, 1.0 / 4.5, 1.0 / 7.5, 1.0 / 15.5, 1.0 / 31.5];
/// T4: the subband edges.
const EDGES: [usize; 33] = [
    0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 288, 320, 352, 384, 416, 448, 480, 512, 576, 640,
    704, 768, 896, 1024,
];
/// T5: the QMF prototype's 24 published half-values.
const QMF_HALF: [f64; 24] = [
    -1.461907e-05,
    -9.205479e-05,
    -5.6157569e-05,
    0.00030117269,
    0.0002422519,
    -0.00085293897,
    -0.0005205574,
    0.0020340169,
    0.00078333891,
    -0.0042153862,
    -0.00075614988,
    0.0078402944,
    -6.1169922e-05,
    -0.01344162,
    0.0024626821,
    0.021736089,
    -0.007801671,
    -0.034090221,
    0.01880949,
    0.054326009,
    -0.043596379,
    -0.099384367,
    0.13207909,
    0.46424159,
];
/// T8: the matrix coefficient pairs (on A, on B).
const MATRIX: [(f32, f32); 4] = [(0.0, 2.0), (2.0, 2.0), (0.0, 0.0), (1.0, 1.0)];

/// Everything computed once: the books, the scale factors, the window, the QMF taps and the
/// IMDCT's cosines.
struct Tables {
    books: Vec<Book>,
    sf: [f32; 64],
    window: [f32; 512],
    qmf: [f32; 48],
    /// cos(π/256 (n + ½ + 128)(k + ½)) for the 256 outputs computed (n in 0..128, 256..384),
    /// row by output, 256 a row.
    cos: Vec<f32>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let books = (0..8).map(|b| Book::new(b.max(1))).collect();
        let sf = std::array::from_fn(|i| 2f64.powf((i as f64 - 15.0) / 3.0) as f32);
        // §3.9: a(n) = 1 + sin(π((n + ½)/256 − ½)); W[n] = a(n) / (½(a(n)² + a(255−n)²)).
        let a = |n: usize| 1.0 + (PI * ((n as f64 + 0.5) / 256.0 - 0.5)).sin();
        let mut window = [0f32; 512];
        for n in 0..256 {
            let w = a(n) / (0.5 * (a(n) * a(n) + a(255 - n) * a(255 - n)));
            window[n] = w as f32;
            window[511 - n] = w as f32;
        }
        let mut qmf = [0f32; 48];
        for i in 0..24 {
            qmf[i] = (2.0 * QMF_HALF[i]) as f32;
            qmf[47 - i] = qmf[i];
        }
        let mut cos = Vec::with_capacity(256 * 256);
        for n in (0..128).chain(256..384) {
            for k in 0..256 {
                cos.push((PI / 256.0 * (n as f64 + 0.5 + 128.0) * (k as f64 + 0.5)).cos() as f32);
            }
        }
        Tables { books, sf, window, qmf, cos }
    })
}

/// §3.9's IMDCT of 256 lines into 512 samples (the leading minus and unit scale included),
/// computing the 256 independent outputs: y[255 − n] = −y[n] and y[767 − n] = y[n].
fn imdct(x: &[f32; 256], y: &mut [f32; 512]) {
    let t = tables();
    for (r, n) in (0..128).chain(256..384).enumerate() {
        let row = &t.cos[r * 256..r * 256 + 256];
        let v = -row.iter().zip(x).map(|(c, x)| c * x).sum::<f32>();
        y[n] = v;
        if n < 256 {
            y[255 - n] = -v;
        } else {
            y[767 - n] = v;
        }
    }
}

// ---- the sound unit ---------------------------------------------------------------------------

/// One band's gain points (§3.4): (level code, location code).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Gain {
    n: usize,
    points: [(u8, u8); 7],
}

/// A unit decoded: its spectrum, its gain data and the band count of §3.10.
struct Unit {
    spectrum: [f32; 1024],
    gain: [Gain; 4],
    /// The highest band to transform (−1: none) under the reference's rule.
    bands: i32,
}

/// Reads `count` mantissas with `sel` in `clc` or VLC mode (§3.7) into `out`.
fn mantissas(b: &mut Bits, sel: usize, clc: bool, out: &mut [i32]) {
    let t = tables();
    if sel == 1 {
        for pair in out.chunks_mut(2) {
            let (a, c) = if clc {
                let v = b.u(4);
                (CLC2[(v >> 2) as usize], CLC2[(v & 3) as usize])
            } else {
                PAIRS[t.books[1].read(b) as usize]
            };
            pair[0] = a;
            if pair.len() > 1 {
                pair[1] = c;
            }
        }
    } else {
        for v in out.iter_mut() {
            *v = if clc { b.s(CLC_BITS[sel]) } else { t.books[sel].read(b) };
        }
    }
}

/// Parses a unit after its header (§3.3 to §3.8): coded bands, gain, tonal, spectrum.
fn unit(b: &mut Bits) -> Result<Unit, FrameError> {
    let t = tables();
    let coded = b.u(2) as usize;
    let mut gain = [Gain::default(); 4];
    for g in gain.iter_mut().take(coded + 1) {
        g.n = b.u(3) as usize;
        for i in 0..g.n {
            g.points[i] = (b.u(4) as u8, b.u(5) as u8);
            if i > 0 && g.points[i].1 <= g.points[i - 1].1 {
                return Err(FrameError::GainOrder);
            }
        }
    }
    // §3.5: tonal components, kept as (start line, coefficients) and added after the spectrum.
    let mut tonal: Vec<(usize, Vec<f32>)> = Vec::new();
    let groups = b.u(5);
    if groups > 0 {
        let m = b.u(2);
        if m == 2 {
            return Err(FrameError::TonalMode);
        }
        for _ in 0..groups {
            let flags: Vec<bool> = (0..=coded).map(|_| b.u(1) != 0).collect();
            let len = b.u(3) as usize + 1;
            let q = b.u(3) as usize;
            if q <= 1 {
                return Err(FrameError::TonalSelector);
            }
            let clc = if m == 3 { b.u(1) != 0 } else { m & 1 != 0 };
            for block in 0..4 * (coded + 1) {
                if !flags[block / 4] {
                    continue;
                }
                for _ in 0..b.u(3) {
                    if tonal.len() == 64 {
                        return Err(FrameError::TooManyTonals);
                    }
                    let sf = t.sf[b.u(6) as usize];
                    let p = 64 * block + b.u(6) as usize;
                    let l = len.min(1024 - p);
                    let mut m = vec![0i32; l];
                    mantissas(b, q, clc, &mut m);
                    let scale = sf * RECIP[q] as f32;
                    tonal.push((p, m.iter().map(|&v| v as f32 * scale).collect()));
                }
            }
        }
    }
    // §3.6: the subband spectrum.
    let mut spectrum = [0f32; 1024];
    let last = b.u(5) as usize;
    let clc = b.u(1) != 0;
    let sel: Vec<usize> = (0..=last).map(|_| b.u(3) as usize).collect();
    let sfs: Vec<u32> = sel.iter().map(|&s| if s != 0 { b.u(6) } else { 0 }).collect();
    for j in 0..=last {
        if sel[j] == 0 {
            continue;
        }
        let (lo, hi) = (EDGES[j], EDGES[j + 1]);
        let mut m = vec![0i32; hi - lo];
        mantissas(b, sel[j], clc, &mut m);
        let scale = t.sf[sfs[j] as usize] * RECIP[sel[j]] as f32;
        for (line, v) in spectrum[lo..hi].iter_mut().zip(&m) {
            *line = *v as f32 * scale;
        }
    }
    let mut end = None;
    for (p, c) in &tonal {
        for (i, v) in c.iter().enumerate() {
            spectrum[p + i] += v;
        }
        end = end.max(Some(p + c.len()));
    }
    // §3.10: B = ⌊(E[N] − 1)/256⌋, raised by the tonal end.
    let mut bands = (EDGES[last] as i32 - 1).div_euclid(256);
    if let Some(e) = end {
        bands = bands.max(((e + 256) / 256) as i32);
    }
    Ok(Unit { spectrum, gain, bands })
}

// ---- the decoder ------------------------------------------------------------------------------

/// One channel's state between frames (§3.2).
#[derive(Clone)]
struct Channel {
    overlap: [[f32; 256]; 4],
    prev: [Gain; 4],
    qmf: [[f32; 46]; 3],
}

impl Default for Channel {
    fn default() -> Channel {
        Channel { overlap: [[0.0; 256]; 4], prev: [Gain::default(); 4], qmf: [[0.0; 46]; 3] }
    }
}

/// 2^(4 − c).
fn level(c: u8) -> f32 {
    2f32.powi(4 - c as i32)
}

impl Channel {
    /// §3.9: the unit's spectrum to its four 256-sample band signals.
    fn synthesize(&mut self, u: &Unit, opts: Options, out: &mut [[f32; 256]; 4]) {
        let t = tables();
        let mut z = [0f32; 512];
        for (k, band) in out.iter_mut().enumerate() {
            if !opts.band_count_rule || k as i32 <= u.bands {
                let mut x = [0f32; 256];
                x.copy_from_slice(&u.spectrum[256 * k..256 * k + 256]);
                if k & 1 == 1 {
                    x.reverse();
                }
                imdct(&x, &mut z);
                for (v, w) in z.iter_mut().zip(&t.window) {
                    *v *= w;
                }
            } else {
                z = [0.0; 512];
            }
            let gn = u.gain[k];
            let s = if gn.n > 0 { level(gn.points[0].0) } else { 1.0 };
            let g = envelope(&self.prev[k]);
            for n in 0..256 {
                band[n] = (s * z[n] + self.overlap[k][n]) * g[n];
            }
            self.overlap[k].copy_from_slice(&z[256..]);
        }
        self.prev = u.gain;
    }

    /// §3.14: the three-stage QMF tree, α(S0, S1), β(S3, S2), γ(X, Y).
    fn qmf(&mut self, s: &[[f32; 256]; 4], out: &mut [f32; 1024]) {
        let (mut x, mut y) = ([0f32; 512], [0f32; 512]);
        let [z0, z1, z2] = &mut self.qmf;
        qmf_stage(&s[0], &s[1], z0, &mut x);
        qmf_stage(&s[3], &s[2], z1, &mut y);
        qmf_stage(&x, &y, z2, out);
    }
}

/// §3.9 step 2: the envelope from the previous frame's gain points.
fn envelope(g: &Gain) -> [f32; 256] {
    let mut e = [1f32; 256];
    if g.n == 0 {
        return e;
    }
    let mut pos = 0;
    for i in 0..g.n {
        let (c, loc) = g.points[i];
        let next = if i + 1 < g.n { g.points[i + 1].0 } else { 4 };
        let start = 8 * loc as usize;
        let lv = level(c);
        while pos < start {
            e[pos] = lv;
            pos += 1;
        }
        let r = 2f32.powf(-(next as f32 - c as f32) / 8.0);
        let mut v = lv;
        for _ in 0..8 {
            if pos < 256 {
                e[pos] = v;
            }
            v *= r;
            pos += 1;
        }
    }
    e
}

/// §3.14's two-band synthesis stage: `l` and `h` (m samples each) into 2m, with the history `z`.
fn qmf_stage(l: &[f32], h: &[f32], z: &mut [f32; 46], out: &mut [f32]) {
    let t = tables();
    let m = l.len();
    let mut u = Vec::with_capacity(46 + 2 * m);
    u.extend_from_slice(z);
    for j in 0..m {
        u.push(l[j] + h[j]);
        u.push(l[j] - h[j]);
    }
    for j in 0..m {
        let w = &u[2 * j..2 * j + 48];
        let (mut odd, mut even) = (0f32, 0f32);
        for i in (0..48).step_by(2) {
            even += w[i] * t.qmf[i];
            odd += w[i + 1] * t.qmf[i + 1];
        }
        out[2 * j] = odd;
        out[2 * j + 1] = even;
    }
    z.copy_from_slice(&u[2 * m..2 * m + 46]);
}

/// The joint-stereo pair's state (§3.2): three generations of matrix selectors and weights.
#[derive(Clone)]
struct Joint {
    /// [older, old, newest] per sub-band.
    matrix: [[usize; 4]; 3],
    /// [older, old, newest] (flag, index).
    weight: [(bool, u32); 3],
}

impl Default for Joint {
    fn default() -> Joint {
        Joint { matrix: [[3; 4]; 3], weight: [(false, 7); 3] }
    }
}

/// T9: the weight pair for (flag, index).
fn weights((flag, idx): (bool, u32)) -> (f32, f32) {
    if idx == 7 {
        return (1.0, 1.0);
    }
    let u = idx as f32 / 7.0;
    let v = (2.0 - u * u).sqrt();
    if flag { (v, u) } else { (u, v) }
}

/// I(u, v, n) = u + (n/8)(v − u).
fn lerp(u: f32, v: f32, n: usize) -> f32 {
    u + (n as f32 / 8.0) * (v - u)
}

#[derive(Clone)]
pub struct Decoder {
    pub channels: usize,
    pub block_align: usize,
    pub joint: bool,
    pub opts: Options,
    ch: [Channel; 2],
    js: Joint,
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("atrac3::Decoder")
            .field("channels", &self.channels)
            .field("block_align", &self.block_align)
            .field("joint", &self.joint)
            .finish_non_exhaustive()
    }
}

impl Decoder {
    pub fn new(channels: usize, block_align: usize, joint: bool) -> Decoder {
        Decoder {
            channels: channels.clamp(1, 2),
            block_align,
            joint,
            opts: Options::default(),
            ch: Default::default(),
            js: Joint::default(),
        }
    }

    /// Forgets all history (a seek).
    pub fn reset(&mut self) {
        self.ch = Default::default();
        self.js = Joint::default();
    }

    /// Decodes one frame into `out`: 1024 samples a channel, interleaved s16. On an error the
    /// output is silence and the state is kept (§3.16's suggestion).
    pub fn decode(&mut self, frame: &[u8], out: &mut [i16]) -> Result<(), FrameError> {
        let r = self.frame(frame, out);
        if r.is_err() {
            out.iter_mut().for_each(|s| *s = 0);
        }
        r
    }

    fn frame(&mut self, frame: &[u8], out: &mut [i16]) -> Result<(), FrameError> {
        if frame.len() < self.block_align || out.len() < 1024 * self.channels {
            return Err(FrameError::Size);
        }
        let frame = &frame[..self.block_align];
        let mut bands = [[[0f32; 256]; 4]; 2];
        if self.joint && self.channels == 2 {
            // §3.11: unit 1 forwards; unit 2 from the reversed frame after its 0xF8 fill and
            // the side information.
            let mut b = Bits { d: frame, pos: 0 };
            if b.u(6) != 0x28 {
                return Err(FrameError::Sync);
            }
            let ua = unit(&mut b)?;
            let rev: Vec<u8> = frame.iter().rev().copied().collect();
            let fill = rev.iter().take_while(|&&v| v == 0xF8).count();
            if fill + 4 >= rev.len() {
                return Err(FrameError::FillRun);
            }
            let mut b = Bits { d: &rev[fill..], pos: 0 };
            let w = (b.u(1) != 0, b.u(3));
            let sel: [usize; 4] = std::array::from_fn(|_| b.u(2) as usize);
            self.js.weight = [self.js.weight[1], self.js.weight[2], w];
            for (k, s) in sel.iter().enumerate() {
                self.js.matrix[0][k] = self.js.matrix[1][k];
                self.js.matrix[1][k] = self.js.matrix[2][k];
                self.js.matrix[2][k] = *s;
            }
            if b.u(2) != 3 {
                return Err(FrameError::Sync);
            }
            let ub = unit(&mut b)?;
            let opts = self.opts;
            let [c0, c1] = &mut self.ch;
            let [b0, b1] = &mut bands;
            c0.synthesize(&ua, opts, b0);
            c1.synthesize(&ub, opts, b1);
            self.stereo(&mut bands);
        } else {
            let per = self.block_align / self.channels;
            for c in 0..self.channels {
                let mut b = Bits { d: &frame[c * per..(c + 1) * per], pos: 0 };
                if b.u(6) != 0x28 {
                    return Err(FrameError::Sync);
                }
                let u = unit(&mut b)?;
                let opts = self.opts;
                self.ch[c].synthesize(&u, opts, &mut bands[c]);
            }
        }
        // §3.14-3.15.
        let mut pcm = [0f32; 1024];
        for c in 0..self.channels {
            self.ch[c].qmf(&bands[c], &mut pcm);
            for (i, v) in pcm.iter().enumerate() {
                out[i * self.channels + c] = v.round().clamp(-32768.0, 32767.0) as i16;
            }
        }
        Ok(())
    }

    /// §3.12 and §3.13 on the pair's band signals (A in `bands[0]`, B in `bands[1]`).
    fn stereo(&self, bands: &mut [[[f32; 256]; 4]; 2]) {
        let [a, b] = bands;
        for k in 0..4 {
            let (p, c) = (self.js.matrix[0][k], self.js.matrix[1][k]);
            let coef = |s: usize| if s == 2 && !self.opts.selector2_zero { (1.0, 1.0) } else { MATRIX[s] };
            let start = if p != c { 8 } else { 0 };
            for n in 0..start {
                let (lp, rp) = coef(p);
                let (lc, rc) = coef(c);
                let (x, y) = (a[k][n], b[k][n]);
                let first = x * lerp(lp, lc, n) + y * lerp(rp, rc, n);
                a[k][n] = first;
                b[k][n] = 2.0 * x - first;
            }
            for n in start..256 {
                let (x, y) = (a[k][n], b[k][n]);
                (a[k][n], b[k][n]) = match c {
                    0 => (2.0 * y, 2.0 * (x - y)),
                    1 => (2.0 * (x + y), -2.0 * y),
                    _ => (x + y, x - y),
                };
            }
        }
        let (g0, g1) = (self.js.weight[0], self.js.weight[1]);
        if g0.1 == 7 && g1.1 == 7 {
            return;
        }
        let (w0, w1) = (weights(g0), weights(g1));
        for k in 1..4 {
            for n in 0..256 {
                let (fa, fb) = if n >= 8 {
                    w1
                } else if self.opts.weight_ramp_reference {
                    (lerp(w0.0, w0.1, n), lerp(w1.0, w1.1, n))
                } else {
                    (lerp(w0.0, w1.0, n), lerp(w0.1, w1.1, n))
                };
                a[k][n] *= fa;
                b[k][n] *= fb;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bits from a string of '0'/'1' (spaces and '|' ignored), padded to whole bytes.
    fn bits(s: &str) -> Vec<u8> {
        let v: Vec<u8> = s.bytes().filter(|c| *c == b'0' || *c == b'1').map(|c| c - b'0').collect();
        v.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |b, (i, &x)| b | x << (7 - i))).collect()
    }

    #[test]
    fn books_match_the_spec_codes() {
        // Spot checks against T1's code bits.
        let code = |book: usize, idx: usize| {
            let e = book_entries(book);
            let (mut c, mut l) = (0u32, 0u8);
            for (i, &(len, _)) in e.iter().enumerate().take(idx + 1) {
                if i > 0 {
                    c = (c + 1) << (len - l);
                }
                l = len;
            }
            format!("{c:0w$b}", w = l as usize)
        };
        assert_eq!(book_entries(5).len(), 15);
        assert_eq!(book_entries(6).len(), 31);
        assert_eq!(book_entries(7).len(), 63);
        assert_eq!(code(1, 8), "11111");
        assert_eq!(code(5, 7), "1100");
        assert_eq!(code(5, 14), "111111");
        assert_eq!(code(6, 7), "1000");
        assert_eq!(code(6, 23), "1111000");
        assert_eq!(code(6, 30), "1111111");
        assert_eq!(code(7, 1), "0010");
        assert_eq!(code(7, 13), "100100");
        assert_eq!(code(7, 43), "11101100");
        assert_eq!(code(7, 62), "11111111");
        assert_eq!(book_entries(7)[43].1, 21);
    }

    #[test]
    fn mantissa_worked_examples() {
        // §3.7: book 1 VLC `0 100 11111` = (0,0) (0,+1) (−1,−1).
        let d = bits("0 100 11111");
        let mut m = [0; 6];
        mantissas(&mut Bits { d: &d, pos: 0 }, 1, false, &mut m);
        assert_eq!(m, [0, 0, 0, 1, -1, -1]);
        // Selector 1 CLC `0110` = (+1, −2).
        let d = bits("0110");
        let mut m = [0; 2];
        mantissas(&mut Bits { d: &d, pos: 0 }, 1, true, &mut m);
        assert_eq!(m, [1, -2]);
        // Book 7 VLC = 0, +31, −31, −30, +30.
        let d = bits("000 0010 0011 11111111 11111110");
        let mut m = [0; 5];
        mantissas(&mut Bits { d: &d, pos: 0 }, 7, false, &mut m);
        assert_eq!(m, [0, 31, -31, -30, 30]);
    }

    #[test]
    fn the_worked_sound_unit_decodes() {
        let d = bits("101000 00 | 001 0101 00011 | 00000 | 00001 1 | 010 000 | 001111 | 001 111 010 110 000 000 011 101");
        let mut b = Bits { d: &d, pos: 0 };
        assert_eq!(b.u(6), 0x28);
        let u = unit(&mut b).unwrap();
        assert_eq!(b.pos, 67);
        assert_eq!((u.gain[0].n, u.gain[0].points[0]), (1, (5, 3)));
        let want = [0.4, -0.4, 0.8, -0.8, 0.0, 0.0, 1.2, -1.2];
        for (i, w) in want.iter().enumerate() {
            assert!((u.spectrum[i] - w).abs() < 1e-6, "{i}: {}", u.spectrum[i]);
        }
        assert!(u.spectrum[8..].iter().all(|&v| v == 0.0));
        // §3.10: N = 1, E[1] = 8: B = 0.
        assert_eq!(u.bands, 0);
    }

    #[test]
    fn the_worked_tonal_group_decodes() {
        // b = 0, no gain points, the tonal example, then N = 0 with selector 0.
        let d = bits("00 000 | 00001 01 | 1 | 011 010 | 001 | 010010 000101 | 001 111 011 000 | 000 000 000 | 00000 0 000");
        let u = unit(&mut Bits { d: &d, pos: 0 }).unwrap();
        let want = [(5, 0.8), (6, -0.8), (7, 2.4), (8, 0.0)];
        for (i, w) in want {
            assert!((u.spectrum[i] - w).abs() < 1e-5, "{i}: {}", u.spectrum[i]);
        }
        // T = 9: B = max(⌊(0 − 1)/256⌋, ⌊(9 + 256)/256⌋) = 1.
        assert_eq!(u.bands, 1);
    }

    #[test]
    fn imdct_and_window_check_values() {
        let mut x = [0f32; 256];
        let mut y = [0f32; 512];
        x[0] = 1.0;
        imdct(&x, &mut y);
        let close = |a: f32, b: f64| (a as f64 - b).abs() < 2e-5;
        for (i, w) in [(0, -0.704934080), (3, -0.691759258), (255, 0.704934080), (257, 0.713584869), (508, 0.722128194), (511, 0.709272826)]
        {
            assert!(close(y[i], w), "y[{i}] = {}", y[i]);
        }
        x[0] = 0.0;
        x[5] = 1.0;
        imdct(&x, &mut y);
        for (i, w) in [(0, 0.730562769), (3, 0.852960605), (508, -0.521975293), (511, -0.682845546)] {
            assert!(close(y[i], w), "y[{i}] = {}", y[i]);
        }
        let t = tables();
        for (i, w) in [(0, 0.000009413), (3, 0.000461562), (124, 0.955300461), (131, 1.041018937), (255, 1.000009412), (259, 1.000461136)] {
            assert!(close(t.window[i], w), "W[{i}] = {}", t.window[i]);
        }
    }

    #[test]
    fn the_gain_envelope_example() {
        let g = Gain { n: 2, points: [(2, 3), (5, 10), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)] };
        let e = envelope(&g);
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        assert!(e[..24].iter().all(|&v| v == 4.0));
        for (i, w) in [
            (24, 4.0),
            (25, 3.084422),
            (31, 0.648420),
            (32, 0.5),
            (79, 0.5),
            (80, 0.5),
            (81, 0.545254),
            (87, 0.917004),
            (88, 1.0),
            (255, 1.0),
        ] {
            assert!(close(e[i], w), "g[{i}] = {}", e[i]);
        }
    }

    #[test]
    fn qmf_impulse_and_dc() {
        let mut ch = Channel::default();
        let mut s = [[0f32; 256]; 4];
        s[0][0] = 1.0;
        let mut out = [0f32; 1024];
        ch.qmf(&s, &mut out);
        let nz: Vec<usize> = (0..1024).filter(|&i| out[i] != 0.0).collect();
        assert_eq!((nz[0], *nz.last().unwrap()), (0, 141));
        // The peak (index 70, tied with 71 by symmetry).
        assert!((out[70] - 1.013_535_7).abs() < 1e-5, "{}", out[70]);
        assert!(out.iter().all(|&v| v <= out[70] + 1e-6));
        assert!((out[0] - 8.548_688_4e-10).abs() < 1e-12);
        // DC through S0 for three frames.
        let mut ch = Channel::default();
        let s = [[1f32; 256], [0.0; 256], [0.0; 256], [0.0; 256]];
        for _ in 0..3 {
            ch.qmf(&s, &mut out);
        }
        assert!((out[512] - 0.999_890_9).abs() < 1e-5, "{}", out[512]);
    }

    #[test]
    fn the_matrix_example() {
        let mut d = Decoder::new(2, 192, true);
        let mut bands = [[[1.0f32; 256]; 4], [[0.5f32; 256]; 4]];
        // Older 3, old 0: a transition, then the steady state for selector 0.
        d.js.matrix = [[3; 4], [0; 4], [0; 4]];
        d.stereo(&mut bands);
        assert_eq!((bands[0][0][4], bands[1][0][4]), (1.25, 0.75));
        assert_eq!((bands[0][0][8], bands[1][0][8]), (1.0, 1.0));
        let mut bands = [[[1.0f32; 256]; 4], [[0.5f32; 256]; 4]];
        d.js.matrix = [[1; 4], [1; 4], [1; 4]];
        d.stereo(&mut bands);
        assert_eq!((bands[0][1][0], bands[1][1][0]), (3.0, -1.0));
    }
}
