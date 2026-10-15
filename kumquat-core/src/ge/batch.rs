//! Triangles batched for the worker pool. A frame of small triangles (Burnout's race: ~10k of
//! ~70 pixels) is too fine to band one triangle at a time, so the fast path's triangles are
//! queued and drawn together, in two phases on the pool. First each queued triangle is set up
//! (`raster::setup`: area, culling, bounding box, LOD; a pure function, chunks of triangles on
//! any thread). Then each worker takes a band of rows and draws every set-up triangle's rows in
//! that band, in the order they were queued. Every pixel therefore sees the same fragments in
//! the same order as on one thread, and the result is the same whatever the thread count
//! (`fast_paths_match_the_plain_rasteriser` draws its scenes batched).
//!
//! A batch draws into one target: one colour buffer, and one depth buffer once a triangle uses
//! depth, both regions of VRAM covering the rows from 0 to the lowest scissor bottom, and
//! disjoint. A triangle joins only if its scissor fits that target and its texture's bytes lie
//! outside both regions (a texture drawn into earlier in the batch would read too early). Anything that
//! draws at once, or reads or writes memory the batch may touch, flushes it first: sprites,
//! lines, points and triangles off the fast path, block transfers, and the end of every
//! `Ge::run`, so nothing is pending when the CPU or the display looks. The decoded CLUT is not
//! memory: the batch keeps a copy each time it changes (Burnout's race decodes it ~180 times a
//! frame), and each entry draws with the one it was queued with.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::Ge;
use super::fast::{Fast, Row, draw};
use super::raster::{Pipe, Sv, Tri, setup};
use crate::mem::{Memory, RAM_BASE, RAM_SIZE, SCRATCH_BASE, SCRATCH_SIZE, VRAM_BASE, VRAM_SIZE};

/// Triangles queued at most before a flush (the batch's memory stays bounded).
const MAX_JOBS: usize = 1 << 15;

/// One PRIM's state: its pipe, fast-path state (texture, mip levels, source bytes) and decoded
/// CLUT (an index into `Batch::cluts`).
struct Entry {
    pipe: Pipe,
    fast: Fast,
    clut: u32,
    /// The `Batch::state` it was made for.
    state: u64,
}

/// One queued triangle: its screen-space vertices, flat colour and entry, and the LOD an
/// untextured triangle keeps (`Ge::lod` when it was queued).
struct Raw {
    v: [Sv; 3],
    flat: [f32; 4],
    entry: u32,
    lod: f32,
}

/// A queued triangle set up, with its entry and its own filter and eye distance.
struct Job {
    tri: Tri,
    entry: u32,
    linear: bool,
    lod_w: f32,
}

/// Where a batch draws: VRAM offsets and strides (in pixels) of colour and, once used, depth.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    fb: usize,
    fs: usize,
    bpp: usize,
    zb: Option<(usize, usize)>,
}

#[derive(Default)]
pub(super) struct Batch {
    entries: Vec<Entry>,
    jobs: Vec<Raw>,
    /// The jobs set up (`None`: nothing drawn), kept for its room.
    set: Vec<Option<Job>>,
    target: Option<Target>,
    /// The rows the target's regions cover, from 0.
    rows: usize,
    /// Moves on with each PRIM's new state; an entry is reused while it holds.
    state: u64,
    /// The decoded CLUTs the entries draw with, and whether `Ge::clut_rgba` has changed since
    /// the last was copied.
    cluts: Vec<[[u8; 4]; 512]>,
    clut_new: bool,
}

/// A clone is empty: batches are flushed at the end of every run, before a state is taken.
impl Clone for Batch {
    fn clone(&self) -> Batch {
        Batch::default()
    }
}

impl Batch {
    /// A new primitive state follows (its triangles need a new entry).
    pub(super) fn new_state(&mut self) {
        self.state += 1;
    }

    /// `Ge::clut_rgba` has been decoded again.
    pub(super) fn clut_changed(&mut self) {
        self.clut_new = true;
    }

    /// The current primitive state's number.
    pub(super) fn state(&self) -> u64 {
        self.state
    }
}

/// Byte ranges (offset, length) overlap.
fn overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.0 + b.1 && b.0 < a.0 + a.1
}

impl Target {
    /// The colour and depth regions of VRAM for `rows` rows.
    fn regions(&self, rows: usize) -> ((usize, usize), Option<(usize, usize)>) {
        ((self.fb, rows * self.fs * self.bpp), self.zb.map(|(zb, zs)| (zb, rows * zs * 2)))
    }

    /// The regions fit VRAM and do not overlap each other.
    fn fits(&self, rows: usize) -> bool {
        let (f, z) = self.regions(rows);
        let inside = |r: (usize, usize)| r.0 + r.1 <= VRAM_SIZE as usize;
        inside(f) && z.is_none_or(|z| inside(z) && !overlap(f, z))
    }

    /// A texture's bytes at `src` stay clear of the regions.
    fn clear_of(&self, rows: usize, src: Option<(u32, usize)>) -> bool {
        let Some((addr, len)) = src else { return true };
        let p = addr & 0x1FFF_FFFF;
        if p & 0xFF80_0000 != VRAM_BASE {
            return true;
        }
        // The texture through any VRAM mirror, possibly running past the end of one.
        let o = (p & (VRAM_SIZE - 1)) as usize;
        if o + len > VRAM_SIZE as usize {
            return false;
        }
        let (f, z) = self.regions(rows);
        !overlap((o, len), f) && z.is_none_or(|z| !overlap((o, len), z))
    }
}

impl Ge {
    /// Queues the screen-space triangle `v` (flat colour `flat`), drawn with `pipe`, if a batch
    /// can take it (flushing a batch with another target first). Returns false when the caller
    /// must draw it now. Whatever of it is drawn lies inside the scissor, so the scissor stands
    /// for it here.
    pub(super) fn queue(&mut self, mem: &mut Memory, pipe: &Pipe, v: [Sv; 3], flat: [f32; 4]) -> bool {
        if self.threads <= 1 || self.plain {
            return false;
        }
        let Some(f) = self.prim_fast(pipe) else { return false };
        let zb_used = pipe.depth.is_some() || pipe.depth_write;
        let (fs, zs) = (pipe.fb_stride as usize, pipe.zb_stride as usize);
        let right = (pipe.clip[2] + 1) as usize;
        if right > fs || (zb_used && right > zs) {
            return false;
        }
        let bpp = if pipe.fb_fmt == 3 { 4 } else { 2 };
        let vram = |a: u32| (a & (VRAM_SIZE - 1)) as usize;
        let mine = Target { fb: vram(pipe.fb), fs, bpp, zb: zb_used.then(|| (vram(pipe.zb), zs)) };
        // The batch's target with this triangle in it: depth joins once used.
        let joined = |t: &Target| -> Option<Target> {
            if (t.fb, t.fs, t.bpp) != (mine.fb, mine.fs, mine.bpp) {
                return None;
            }
            match (t.zb, mine.zb) {
                (Some(a), Some(b)) if a != b => None,
                (None, z) => Some(Target { zb: z, ..*t }),
                _ => Some(*t),
            }
        };
        let (rows, src) = ((pipe.clip[3] + 1) as usize, f.src());
        let raw = Raw { v, flat, entry: 0, lod: self.lod };
        // Into the batch as it is, its target and rows grown to take the triangle.
        if let Some(t) = self.batch.target
            && let Some(target) = joined(&t)
            && self.batch.jobs.len() < MAX_JOBS
        {
            let rows = self.batch.rows.max(rows);
            let grown = target != t || rows != self.batch.rows;
            if target.fits(rows)
                && target.clear_of(rows, src)
                && (!grown || self.batch.entries.iter().all(|e| target.clear_of(rows, e.fast.src())))
            {
                self.batch.target = Some(target);
                self.batch.rows = rows;
                self.push(pipe, f, raw);
                return true;
            }
        }
        // Else a new batch, after the old one.
        self.flush(mem);
        if !(mine.fits(rows) && mine.clear_of(rows, src)) {
            return false;
        }
        self.batch.target = Some(mine);
        self.batch.rows = rows;
        self.push(pipe, f, raw);
        true
    }

    /// Adds `raw` to the batch, with an entry for its state if it needs one.
    fn push(&mut self, pipe: &Pipe, f: Fast, mut raw: Raw) {
        let b = &mut self.batch;
        if b.entries.last().is_none_or(|e| e.state != b.state) {
            if b.clut_new || b.cluts.is_empty() {
                b.cluts.push(*self.clut_rgba);
                b.clut_new = false;
            }
            let clut = (b.cluts.len() - 1) as u32;
            b.entries.push(Entry { pipe: pipe.clone(), fast: f, clut, state: b.state });
        }
        raw.entry = (b.entries.len() - 1) as u32;
        b.jobs.push(raw);
    }

    /// Draws the batch, if any, on the worker pool, and empties it.
    pub(super) fn flush(&mut self, mem: &mut Memory) {
        if self.batch.jobs.is_empty() {
            self.batch.entries.clear();
            self.batch.target = None;
            return;
        }
        let mut b = std::mem::take(&mut self.batch);
        let pool = self.pool().expect("a batch is queued only with a worker pool");
        let t = b.target.expect("a batch with jobs has a target");
        let rows = b.rows;
        let (fr, zr) = t.regions(rows);
        let Memory { ram, vram, scratch, .. } = mem;
        let (fbuf, zbuf, rest) = carve(vram, fr, zr).expect("queue keeps the regions inside VRAM and apart");
        // Each entry's texture bytes: RAM, the scratchpad, or VRAM outside the target.
        let srcs: Vec<&[u8]> = b
            .entries
            .iter()
            .map(|e| {
                let Some((addr, len)) = e.fast.src() else { return &[][..] };
                let p = addr & 0x1FFF_FFFF;
                if p.wrapping_sub(RAM_BASE) < RAM_SIZE {
                    let o = (p - RAM_BASE) as usize;
                    &ram[o..(o + len).min(ram.len())]
                } else if p.wrapping_sub(SCRATCH_BASE) < SCRATCH_SIZE {
                    let o = (p - SCRATCH_BASE) as usize;
                    &scratch[o..(o + len).min(scratch.len())]
                } else {
                    let o = (p & (VRAM_SIZE - 1)) as usize;
                    let (start, piece) = rest
                        .iter()
                        .find(|(s, piece)| *s <= o && o + len <= s + piece.len())
                        .expect("queue keeps textures clear of the target");
                    &piece[o - start..o - start + len]
                }
            })
            .collect();
        // Phase 1: every triangle set up, in chunks on the pool.
        const CHUNK: usize = 256;
        let entries = &b.entries;
        b.set.clear();
        b.set.resize_with(b.jobs.len(), || None);
        {
            let work = Mutex::new(b.jobs.chunks(CHUNK).zip(b.set.chunks_mut(CHUNK)));
            pool.run(&|| {
                loop {
                    let Some((raws, out)) = work.lock().unwrap_or_else(|e| e.into_inner()).next() else {
                        break;
                    };
                    for (r, o) in raws.iter().zip(out) {
                        let e = &entries[r.entry as usize];
                        *o = setup(&e.pipe, r.v, r.flat, r.lod).map(|s| {
                            let (linear, lod_w) = e.fast.for_triangle(s.lod, s.lod_w);
                            Job { tri: s.tri, entry: r.entry, linear, lod_w }
                        });
                    }
                }
            });
        }
        // Phase 2: the rows, in bands.
        let (fs, bpp) = (t.fs, t.bpp);
        let zs = t.zb.map_or(0, |(_, zs)| zs);
        // More bands than threads, so a slow core holds up the draw by at most one band.
        let band = rows.div_ceil((pool.threads() * 4).min(rows).max(1));
        let mut zchunks = zbuf.chunks_mut((band * zs * 2).max(1));
        let queue = Mutex::new(fbuf.chunks_mut(band * fs * bpp).enumerate().map(move |(k, fc)| (k, fc, zchunks.next().unwrap_or(&mut []))));
        let total = AtomicU64::new(0);
        let cluts = &b.cluts;
        let jobs = &b.set;
        pool.run(&|| {
            loop {
                let Some((k, fc, zc)) = queue.lock().unwrap_or_else(|e| e.into_inner()).next() else {
                    break;
                };
                let (ya, yb) = ((k * band) as i32, ((k + 1) * band).min(rows) as i32);
                let mut n = 0;
                for j in jobs.iter().flatten() {
                    if j.tri.max_y <= ya || j.tri.min_y >= yb {
                        continue;
                    }
                    let e = &entries[j.entry as usize];
                    let p = &e.pipe;
                    let zb_used = p.depth.is_some() || p.depth_write;
                    for y in j.tri.min_y.max(ya)..j.tri.max_y.min(yb) {
                        let (l, r, fy) = j.tri.row(y);
                        if l >= r {
                            continue;
                        }
                        let o = (y - ya) as usize;
                        let fb = &mut fc[(o * fs + l as usize) * bpp..(o * fs + r as usize) * bpp];
                        let zb: &mut [u8] = if zb_used { &mut zc[(o * zs + l as usize) * 2..(o * zs + r as usize) * 2] } else { &mut [] };
                        let row = Row { p, y, x0: l, x1: r };
                        let clut = &cluts[e.clut as usize];
                        n += draw(&e.fast, j.linear, j.lod_w, clut, srcs[j.entry as usize], fb, zb, &row, &|x| j.tri.px(x, fy));
                    }
                }
                total.fetch_add(n, Ordering::Relaxed);
            }
        });
        self.pixels += total.load(Ordering::Relaxed);
        // Keep the vectors' room for the next batch.
        b.jobs.clear();
        b.set.clear();
        b.entries.clear();
        b.cluts.clear();
        // The next batch starts with a copy of the CLUT as it is now.
        b.clut_new = true;
        b.target = None;
        b.rows = 0;
        self.batch = b;
    }
}

/// VRAM split into the colour region and the depth region, if any (disjoint, to draw into), and
/// the read-only rest as (offset, bytes) pieces; `None` when the regions overlap or leave VRAM.
#[allow(clippy::type_complexity)]
fn carve(vram: &mut [u8], fb: (usize, usize), zb: Option<(usize, usize)>) -> Option<(&mut [u8], &mut [u8], Vec<(usize, &[u8])>)> {
    let mut cuts = vec![(fb, 0usize)];
    if let Some(z) = zb {
        cuts.push((z, 1));
    }
    cuts.sort_by_key(|c| c.0.0);
    let (mut rest, mut at) = (vram, 0usize);
    let mut out: [Option<&mut [u8]>; 2] = [None, None];
    let mut pieces = Vec::with_capacity(3);
    for ((start, len), which) in cuts {
        if start < at || start + len > at + rest.len() {
            return None;
        }
        let (gap, tail) = std::mem::take(&mut rest).split_at_mut(start - at);
        let (piece, tail) = tail.split_at_mut(len);
        pieces.push((at, &*gap));
        out[which] = Some(piece);
        rest = tail;
        at = start + len;
    }
    pieces.push((at, &*rest));
    let [f, z] = out;
    Some((f?, z.unwrap_or_default(), pieces))
}
