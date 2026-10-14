//! Rewind: the last few seconds of play as a ring of save states (`Psp::save_state`), one every
//! `app::REWIND_EVERY` frames, at most 10 s (Settings › Rewind; off by default).
//!
//! Only the newest state is kept whole. Every older one is stored as the XOR of itself and its
//! successor, run-length coded on the zero bytes: consecutive states differ in some RAM, VRAM
//! and the registers, so a ~36 MB PSP state costs about 1-2 MB in the ring (measured on Lumines
//! and Ridge Racer, a quarter second apart: 35-70 MB for 10 s). Walking back is
//! `older = newer ^ delta`, so the oldest entry can be dropped without touching the rest.
//!
//! The cost is the state itself: taking one is ~17 ms and coding its delta ~16 ms (release
//! build), so with rewind on, one frame in fifteen runs long; a rewind step (load ~40 ms, then a
//! frame) goes back a quarter second.

use std::collections::VecDeque;

pub struct Rewind {
    /// The newest state, whole.
    newest: Option<Vec<u8>>,
    /// `deltas[i]` turns state `i + 1` into state `i` (oldest first).
    deltas: VecDeque<Vec<u8>>,
    /// Most states kept (0 = rewind off).
    cap: usize,
}

impl Rewind {
    /// A ring of at most `cap` states.
    pub fn new(cap: usize) -> Self {
        Rewind { newest: None, deltas: VecDeque::new(), cap }
    }

    pub fn set_capacity(&mut self, cap: usize) {
        self.cap = cap;
        if cap == 0 {
            self.clear();
        }
        while self.len() > cap.max(1) {
            self.deltas.pop_front();
        }
    }

    pub fn enabled(&self) -> bool {
        self.cap > 0
    }

    pub fn clear(&mut self) {
        self.newest = None;
        self.deltas.clear();
    }

    /// States held.
    pub fn len(&self) -> usize {
        self.newest.is_some() as usize + self.deltas.len()
    }

    /// Bytes held.
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.newest.as_ref().map_or(0, Vec::len) + self.deltas.iter().map(Vec::len).sum::<usize>()
    }

    /// Remember `state` as the newest.
    pub fn push(&mut self, state: Vec<u8>) {
        if self.cap == 0 {
            return;
        }
        if let Some(prev) = self.newest.take() {
            self.deltas.push_back(encode(&state, &prev));
            if self.deltas.len() >= self.cap {
                self.deltas.pop_front();
            }
        }
        self.newest = Some(state);
    }

    /// Take the newest state; the one before it becomes the newest.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        let out = self.newest.take()?;
        if let Some(d) = self.deltas.pop_back() {
            self.newest = Some(decode(&out, &d));
        }
        Some(out)
    }
}

fn put_len(out: &mut Vec<u8>, mut n: usize) {
    loop {
        let b = (n & 0x7F) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn get_len(d: &[u8], i: &mut usize) -> usize {
    let mut n = 0;
    let mut shift = 0;
    while let Some(&b) = d.get(*i) {
        *i += 1;
        n |= ((b & 0x7F) as usize) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    n
}

/// The delta that turns `base` into `target`: target's length, then (zero run, literal run,
/// literal bytes) pairs of `base ^ target` (both read as zero past their end).
fn encode(base: &[u8], target: &[u8]) -> Vec<u8> {
    let n = base.len().max(target.len());
    let x = |i: usize| base.get(i).copied().unwrap_or(0) ^ target.get(i).copied().unwrap_or(0);
    let mut out = Vec::new();
    put_len(&mut out, target.len());
    let mut i = 0;
    while i < n {
        let z = i;
        while i < n && x(i) == 0 {
            i += 1;
        }
        let l = i;
        // a literal run ends at the first 4 zero bytes in a row
        while i < n && (x(i) != 0 || (i + 1..(i + 4).min(n)).any(|j| x(j) != 0)) {
            i += 1;
        }
        put_len(&mut out, l - z);
        put_len(&mut out, i - l);
        out.extend((l..i).map(x));
    }
    out
}

fn decode(base: &[u8], d: &[u8]) -> Vec<u8> {
    let mut i = 0;
    let len = get_len(d, &mut i);
    let mut out = base.to_vec();
    out.resize(len.max(base.len()), 0);
    let mut p = 0;
    while i < d.len() {
        p += get_len(d, &mut i);
        let lit = get_len(d, &mut i);
        for _ in 0..lit {
            if let (Some(o), Some(&b)) = (out.get_mut(p), d.get(i)) {
                *o ^= b;
            }
            p += 1;
            i += 1;
        }
    }
    out.truncate(len);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_round_trips_including_length_changes() {
        let a: Vec<u8> = (0..5000u32).map(|i| (i * 7) as u8).collect();
        let mut b = a.clone();
        b[10] ^= 1;
        b[11] ^= 0xFF;
        b[4000] = 0;
        let mut c = b.clone();
        c.truncate(4500);
        let mut e = a.clone();
        e.extend([1, 2, 3]);
        for (x, y) in [(&a, &b), (&b, &a), (&b, &c), (&c, &b), (&a, &e), (&e, &a), (&a, &a)] {
            assert_eq!(&decode(x, &encode(x, y)), y);
        }
        assert!(encode(&a, &b).len() < 32, "a few changed bytes stay small");
    }

    #[test]
    fn pops_newest_first_and_drops_the_oldest() {
        let mut r = Rewind::new(3);
        for n in 0..5u8 {
            r.push(vec![n; 100]);
        }
        assert_eq!(r.len(), 3);
        assert_eq!(r.pop(), Some(vec![4; 100]));
        assert_eq!(r.pop(), Some(vec![3; 100]));
        assert_eq!(r.pop(), Some(vec![2; 100]));
        assert_eq!(r.pop(), None);
        r.set_capacity(0);
        r.push(vec![1]);
        assert_eq!(r.len(), 0, "off");
    }

    #[test]
    fn rewinding_a_machine_restores_its_frames() {
        let fresh = crate::glue::tests::console;
        let mut c = fresh();
        let mut r = Rewind::new(60);
        let mut want = Vec::new();
        for _ in 0..20 {
            r.push(c.save_state());
            want.push(c.frame_count());
            c.run_frame();
        }
        let next = c.frame().0.to_vec();
        let whole = c.save_state().len();
        assert!(r.bytes() < whole + 19 * whole / 50, "deltas are small: {} for {whole}-byte states", r.bytes());
        let mut last = None;
        while let Some(frame) = want.pop() {
            let mut m = fresh();
            m.load_state(&r.pop().unwrap()).unwrap();
            assert_eq!(m.frame_count(), frame);
            last.get_or_insert_with(|| {
                m.run_frame();
                m.frame().0.to_vec()
            });
        }
        assert_eq!(last, Some(next), "the newest state replays the same frame");
    }
}
