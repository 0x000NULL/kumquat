//! CHD images (MAME's "Compressed Hunks of Data"), read through the `chd` crate (pure Rust,
//! BSD-3-Clause; CLEAN-ROOM) behind [`SectorSource`], with the cargo feature `chd` (off by
//! default, so the core stays dependency-free). Used by kumquat-test (files) and kumquat-ffi (the
//! apps' read callbacks). Fig's `fig-test/src/chd.rs` is the pattern.
//!
//! PSP UMDs are often kept as CHDs. Two layouts are read:
//! - a DVD CHD (`chdman createdvd`): units of 2048 bytes, each one sector, in order;
//! - a CD CHD (`chdman createcd`) whose first track is data: frames of 2352 sector bytes plus 96
//!   subcode bytes; the 2048 user bytes sit at offset 0 of a MODE1 (cooked) frame or offset 16
//!   of a MODE1_RAW frame.

use super::{SECTOR, SectorSource};
use crate::ge::pool::Pool;
use chd::codecs::{
    AVHuffCodec, CdFlacCodec, CdLzmaCodec, CdZlibCodec, CdZstdCodec, CodecImplementation, CompressionCodec, HuffmanCodec, LzmaCodec,
    RawFlacCodec, ZlibCodec, ZstdCodec,
};
use chd::header::Header;
use chd::map::{CompressionTypeV5, MapEntry};
use std::cell::RefCell;
use std::io::{Read, Seek};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// A CD frame: 2352 sector bytes, then 96 bytes of subcode.
const CD_FRAME: usize = 2352 + 96;
const CHT2: u32 = u32::from_be_bytes(*b"CHT2");
const CHTR: u32 = u32::from_be_bytes(*b"CHTR");

/// A multi-hunk read decodes its hunks in windows of up to this many, in parallel (memory: a
/// window of hunks, 256 KB for a 2048-byte hunk).
const WINDOW: u32 = 128;
/// Reads of fewer hunks than this decode one hunk at a time.
const PARALLEL_MIN: u32 = 4;

pub struct ChdSource<F: Read + Seek> {
    chd: chd::Chd<F>,
    /// Bytes per unit (2048 for a DVD, CD_FRAME for a CD), and where a sector's data starts in it.
    unit: usize,
    data_at: usize,
    units_per_hunk: usize,
    sectors: u32,
    hunk: Vec<u8>,
    cmp: Vec<u8>,
    cur: Option<u32>,
    /// A V5 CHD's four codec tags, which the workers build their own codecs from; None for older
    /// versions (or with `set_parallel(false)`), which decode one hunk at a time.
    tags: Option<[u32; 4]>,
    /// The hunks of the read `prefetch` announced, first and last.
    span: Option<(u32, u32)>,
    /// Hunks `win_first ..` decoded together, `win_n` of them, back to back in `win`.
    win: Vec<u8>,
    win_first: u32,
    win_n: u32,
    /// Each window hunk's compressed bytes, read in order on the calling thread.
    raw: Vec<Vec<u8>>,
    /// Threads created at the first parallel window (none when the machine has one core).
    pool: Option<Pool>,
}

/// How one hunk of a window is decoded.
#[derive(Clone, Copy)]
enum Job {
    /// The header's codec at this index, on a worker.
    Codec(usize),
    /// Stored uncompressed: the raw bytes are the hunk.
    Stored,
    /// A copy of another hunk, the parent's, or a legacy entry: the crate's own path, serially.
    Serial,
}

/// Opens a CHD from any seekable reader as a UMD sector source.
pub fn open_chd_reader<F: Read + Seek>(f: F) -> Result<ChdSource<F>, String> {
    let mut chd = chd::Chd::open(f, None).map_err(|e| format!("CHD: {e}"))?;
    let unit = chd.header().unit_bytes() as usize;
    let hunk_bytes = chd.header().hunk_size() as usize;
    let logical = chd.header().logical_bytes();
    if unit == 0 || !hunk_bytes.is_multiple_of(unit) {
        return Err(format!("CHD: unit {unit} bytes does not divide the hunk ({hunk_bytes})"));
    }
    let (data_at, sectors) = if unit == SECTOR {
        (0, (logical / SECTOR as u64) as u32)
    } else if unit == CD_FRAME {
        // The first track must be data; its frame count and type come from the metadata.
        let refs: Vec<_> = chd.metadata_refs().collect();
        let mut first: Option<String> = None;
        for r in refs {
            let m = r.read(chd.inner()).map_err(|e| format!("CHD: {e}"))?;
            if m.metatag == CHT2 || m.metatag == CHTR {
                let end = m.value.iter().position(|&b| b == 0).unwrap_or(m.value.len());
                let t = String::from_utf8_lossy(&m.value[..end]).into_owned();
                if t.split_whitespace().any(|w| w == "TRACK:1") {
                    first = Some(t);
                }
            }
        }
        let t = first.ok_or_else(|| "CHD: no track 1 metadata".to_string())?;
        let field = |k: &str| t.split_whitespace().find_map(|w| w.strip_prefix(k).and_then(|r| r.strip_prefix(':')).map(str::to_string));
        let frames: u32 = field("FRAMES").and_then(|v| v.parse().ok()).ok_or_else(|| format!("CHD: {t}"))?;
        let at = match field("TYPE").as_deref() {
            Some("MODE1") | Some("MODE2_FORM1") => 0,
            Some("MODE1_RAW") => 16,
            Some("MODE2_RAW") => 24,
            other => return Err(format!("CHD: track 1 is {other:?}, not a data track")),
        };
        (at, frames)
    } else {
        return Err(format!("CHD: unit of {unit} bytes is neither a DVD sector nor a CD frame"));
    };
    let tags = match chd.header() {
        Header::V5Header(h) => Some(h.compression),
        _ => None,
    };
    Ok(ChdSource {
        chd,
        unit,
        data_at,
        units_per_hunk: hunk_bytes / unit,
        sectors,
        hunk: vec![0; hunk_bytes],
        cmp: Vec::new(),
        cur: None,
        tags,
        span: None,
        win: Vec::new(),
        win_first: 0,
        win_n: 0,
        raw: Vec::new(),
        pool: None,
    })
}

/// A codec for a V5 tag, or None for an unknown one.
fn codec(tag: u32, hunk_bytes: u32) -> Option<Box<dyn CompressionCodec>> {
    fn boxed<C: CompressionCodec + 'static>(c: chd::Result<C>) -> Option<Box<dyn CompressionCodec>> {
        c.ok().map(|c| Box::new(c) as Box<dyn CompressionCodec>)
    }
    match &tag.to_be_bytes() {
        b"zlib" => boxed(ZlibCodec::new(hunk_bytes)),
        b"cdzl" => boxed(CdZlibCodec::new(hunk_bytes)),
        b"cdlz" => boxed(CdLzmaCodec::new(hunk_bytes)),
        b"cdfl" => boxed(CdFlacCodec::new(hunk_bytes)),
        b"flac" => boxed(RawFlacCodec::new(hunk_bytes)),
        b"lzma" => boxed(LzmaCodec::new(hunk_bytes)),
        b"avhu" => boxed(AVHuffCodec::new(hunk_bytes)),
        b"huff" => boxed(HuffmanCodec::new(hunk_bytes)),
        b"zstd" => boxed(ZstdCodec::new(hunk_bytes)),
        b"cdzs" => boxed(CdZstdCodec::new(hunk_bytes)),
        _ => None,
    }
}

thread_local! {
    /// This thread's codecs, by (tag, hunk size): each worker decodes with its own state.
    static CODECS: RefCell<Vec<(u32, u32, Box<dyn CompressionCodec>)>> = const { RefCell::new(Vec::new()) };
}

/// Decodes one compressed hunk with this thread's codec for `tag`.
fn decompress(tag: u32, input: &[u8], out: &mut [u8]) -> bool {
    let size = out.len() as u32;
    CODECS.with_borrow_mut(|codecs| {
        let i = match codecs.iter().position(|(t, s, _)| *t == tag && *s == size) {
            Some(i) => i,
            None => {
                let Some(c) = codec(tag, size) else { return false };
                codecs.push((tag, size, c));
                codecs.len() - 1
            }
        };
        codecs[i].2.decompress(input, out).is_ok()
    })
}

impl<F: Read + Seek> ChdSource<F> {
    /// Off, every read decodes one hunk at a time on the calling thread (the reference the
    /// parallel path is tested against).
    pub fn set_parallel(&mut self, on: bool) {
        self.tags = if on {
            match self.chd.header() {
                Header::V5Header(h) => Some(h.compression),
                _ => None,
            }
        } else {
            None
        };
        self.span = None;
        self.win_n = 0;
    }

    /// Decodes hunks `first .. first + n` into the window: the compressed bytes are read here, in
    /// order (an app's read callback stays on its own thread), then decoded on every thread at
    /// once, each with its own codecs. Copies of other hunks and parent hunks go through the
    /// crate afterwards, in order. False on any error (the caller falls back to one hunk).
    fn fill_window(&mut self, first: u32, n: u32) -> bool {
        let Some(tags) = self.tags else { return false };
        let hunk_bytes = self.hunk.len();
        self.win_n = 0;
        self.raw.resize_with(n as usize, Vec::new);
        let mut jobs = Vec::with_capacity(n as usize);
        for i in 0..n {
            let h = first + i;
            let job = match self.chd.map().get_entry(h as usize) {
                Some(MapEntry::V5Compressed(e)) => match (e.hunk_type(), e.block_size()) {
                    (Ok(CompressionTypeV5::CompressionType0), Ok(len)) => (Job::Codec(0), len),
                    (Ok(CompressionTypeV5::CompressionType1), Ok(len)) => (Job::Codec(1), len),
                    (Ok(CompressionTypeV5::CompressionType2), Ok(len)) => (Job::Codec(2), len),
                    (Ok(CompressionTypeV5::CompressionType3), Ok(len)) => (Job::Codec(3), len),
                    (Ok(CompressionTypeV5::CompressionNone), Ok(len)) => (Job::Stored, len),
                    _ => (Job::Serial, 0),
                },
                Some(_) => (Job::Serial, 0),
                None => return false,
            };
            if let (Job::Codec(_) | Job::Stored, len) = job {
                let Ok(mut hk) = self.chd.hunk(h) else { return false };
                let raw = &mut self.raw[i as usize];
                if !hk.read_raw_in(raw).is_ok_and(|got| got == len as usize) {
                    return false;
                }
                if matches!(job.0, Job::Stored) && raw.len() != hunk_bytes {
                    return false;
                }
            }
            jobs.push(job.0);
        }
        self.win.resize(n as usize * hunk_bytes, 0);
        let failed = AtomicBool::new(false);
        {
            let raw = &self.raw;
            let jobs = &jobs;
            let slots = Mutex::new(self.win.chunks_mut(hunk_bytes).enumerate());
            let work = || {
                loop {
                    let Some((i, out)) = slots.lock().unwrap_or_else(|e| e.into_inner()).next() else { break };
                    let ok = match jobs[i] {
                        Job::Codec(c) => decompress(tags[c], &raw[i], out),
                        Job::Stored => {
                            out.copy_from_slice(&raw[i]);
                            true
                        }
                        Job::Serial => true,
                    };
                    if !ok {
                        failed.store(true, Ordering::Relaxed);
                    }
                }
            };
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(6);
            if threads > 1 && self.pool.is_none() {
                self.pool = Some(Pool::new(threads - 1));
            }
            match &self.pool {
                Some(p) => p.run(&work),
                None => work(),
            }
        }
        if failed.load(Ordering::Relaxed) {
            return false;
        }
        for (i, job) in jobs.iter().enumerate() {
            if matches!(job, Job::Serial) {
                let out = &mut self.win[i * hunk_bytes..(i + 1) * hunk_bytes];
                let Ok(mut hk) = self.chd.hunk(first + i as u32) else { return false };
                if hk.read_hunk_in(&mut self.cmp, out).is_err() {
                    return false;
                }
            }
        }
        (self.win_first, self.win_n) = (first, n);
        true
    }
}

impl<F: Read + Seek + Send> SectorSource for ChdSource<F> {
    fn sectors(&self) -> u32 {
        self.sectors
    }

    fn read_sector(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> bool {
        if lba >= self.sectors {
            return false;
        }
        let hunk = (lba as usize / self.units_per_hunk) as u32;
        let at = (lba as usize % self.units_per_hunk) * self.unit + self.data_at;
        // A hunk of the announced read, past the current window: decode the next window.
        if let Some((_, last)) = self.span
            && !(self.win_first..self.win_first + self.win_n).contains(&hunk)
            && hunk <= last
            && last - hunk + 1 >= PARALLEL_MIN
            && !self.fill_window(hunk, (last - hunk + 1).min(WINDOW))
        {
            self.win_n = 0;
        }
        if (self.win_first..self.win_first + self.win_n).contains(&hunk) {
            let at = (hunk - self.win_first) as usize * self.hunk.len() + at;
            buf.copy_from_slice(&self.win[at..at + SECTOR]);
            return true;
        }
        if self.cur != Some(hunk) {
            self.cur = None;
            let Ok(mut h) = self.chd.hunk(hunk) else { return false };
            if h.read_hunk_in(&mut self.cmp, &mut self.hunk).is_err() {
                return false;
            }
            self.cur = Some(hunk);
        }
        buf.copy_from_slice(&self.hunk[at..at + SECTOR]);
        true
    }

    fn prefetch(&mut self, lba: u32, count: u32) {
        self.span = None;
        if self.tags.is_none() || count == 0 || lba >= self.sectors {
            return;
        }
        let last = (lba + count - 1).min(self.sectors - 1);
        let (h0, h1) = ((lba as usize / self.units_per_hunk) as u32, (last as usize / self.units_per_hunk) as u32);
        if h1 - h0 + 1 >= PARALLEL_MIN {
            self.span = Some((h0, h1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// tests/chd: synthetic discs made into CHDs by chdman 0.264 (tests/chd/make.py).
    const FIXTURES: [(&str, &[u8]); 4] = [
        ("dvd-2k-zstd", include_bytes!("../../../tests/chd/dvd-2k-zstd.chd")),
        ("dvd-16k", include_bytes!("../../../tests/chd/dvd-16k.chd")),
        ("cd", include_bytes!("../../../tests/chd/cd.chd")),
        ("cd-zs", include_bytes!("../../../tests/chd/cd-zs.chd")),
    ];

    fn open(bytes: &[u8], parallel: bool) -> ChdSource<Cursor<Vec<u8>>> {
        let mut s = open_chd_reader(Cursor::new(bytes.to_vec())).unwrap();
        s.set_parallel(parallel);
        s
    }

    /// Sectors `lba .. lba + n` as one announced read.
    fn read(s: &mut ChdSource<Cursor<Vec<u8>>>, lba: u32, n: u32) -> Vec<u8> {
        s.prefetch(lba, n);
        let mut out = Vec::with_capacity(n as usize * SECTOR);
        let mut buf = [0u8; SECTOR];
        for l in lba..lba + n {
            assert!(s.read_sector(l, &mut buf), "sector {l}");
            out.extend_from_slice(&buf);
        }
        out
    }

    #[test]
    fn the_fixtures_hold_every_kind_of_hunk() {
        let (mut codecs, mut stored, mut copies) = (0, 0, 0);
        for (_, bytes) in FIXTURES {
            let s = open(bytes, true);
            for h in 0..s.chd.header().hunk_count() as usize {
                if let Some(MapEntry::V5Compressed(e)) = s.chd.map().get_entry(h) {
                    match e.hunk_type().unwrap() {
                        CompressionTypeV5::CompressionNone => stored += 1,
                        CompressionTypeV5::CompressionSelf => copies += 1,
                        _ => codecs += 1,
                    }
                }
            }
        }
        assert!(codecs > 0 && stored > 0 && copies > 0, "codec {codecs}, stored {stored}, self {copies}");
    }

    #[test]
    fn parallel_reads_equal_serial_reads() {
        for (name, bytes) in FIXTURES {
            let (mut par, mut ser) = (open(bytes, true), open(bytes, false));
            let n = par.sectors();
            assert!(par.units_per_hunk >= 1 && n > 300, "{name}");
            // The whole image as one read, and windows were used.
            assert!(read(&mut par, 0, n) == read(&mut ser, 0, n), "{name}: the whole image");
            assert!(par.win_n > 0, "{name}: no parallel window");
            // Reads that start and end inside a hunk (8 units a hunk in all but dvd-2k-zstd).
            for (lba, count) in [(3, 41), (13, 200), (1, 7), (n - 37, 30), (129, 1), (250, 129)] {
                assert!(read(&mut par, lba, count) == read(&mut ser, lba, count), "{name}: {lba} + {count}");
            }
            // A read interrupted by another, then finished without a new announcement.
            let a = read(&mut ser, 20, 150);
            par.prefetch(20, 150);
            let mut buf = [0u8; SECTOR];
            let mut got = Vec::new();
            for l in 20..90 {
                assert!(par.read_sector(l, &mut buf));
                got.extend_from_slice(&buf);
            }
            assert!(read(&mut par, 200, 60) == read(&mut ser, 200, 60), "{name}: the other read");
            for l in 90..170 {
                assert!(par.read_sector(l, &mut buf));
                got.extend_from_slice(&buf);
            }
            assert!(got == a, "{name}: the interrupted read");
            // Past the end: false, as before.
            assert!(!par.read_sector(n, &mut buf));
        }
    }
}
