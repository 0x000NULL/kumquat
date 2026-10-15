//! ISO 9660 as UMD images use it (ECMA-119): the primary volume descriptor at sector 16, then
//! directory records. Names compare without case and without a ";1" version.

use super::{SECTOR, SectorSource, le32};

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Entry {
    pub name: String,
    pub lba: u32,
    pub size: u32,
    pub dir: bool,
}

pub struct Iso {
    src: Box<dyn SectorSource>,
    pub root: Entry,
    buf: Box<[u8; SECTOR]>,
    /// The sector in `buf` (u32::MAX = none).
    cached: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct NotIso;

impl Iso {
    pub fn open(mut src: Box<dyn SectorSource>) -> Result<Iso, NotIso> {
        let mut buf = Box::new([0u8; SECTOR]);
        if !src.read_sector(16, &mut buf) || buf[0] != 1 || &buf[1..6] != b"CD001" {
            return Err(NotIso);
        }
        let root = record(&buf[156..190]).ok_or(NotIso)?;
        Ok(Iso { src, root: Entry { name: String::new(), ..root }, buf, cached: u32::MAX })
    }

    pub fn sectors(&self) -> u32 {
        self.src.sectors()
    }

    /// Reads sector `lba` into `out`.
    pub fn read_sector(&mut self, lba: u32, out: &mut [u8; SECTOR]) -> bool {
        if self.cached == lba {
            out.copy_from_slice(&self.buf[..]);
            return true;
        }
        if !self.src.read_sector(lba, &mut self.buf) {
            self.cached = u32::MAX;
            return false;
        }
        self.cached = lba;
        out.copy_from_slice(&self.buf[..]);
        true
    }

    /// The entries of directory `dir` (without "." and "..").
    pub fn list(&mut self, dir: &Entry) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut sec = [0u8; SECTOR];
        let n = dir.size.div_ceil(SECTOR as u32);
        for i in 0..n {
            if !self.read_sector(dir.lba + i, &mut sec) {
                break;
            }
            let mut o = 0;
            while o < SECTOR {
                let len = sec[o] as usize;
                if len == 0 || o + len > SECTOR {
                    break; // the rest of this sector is padding
                }
                if let Some(e) = record(&sec[o..o + len])
                    && e.name != "\0"
                    && e.name != "\u{1}"
                {
                    out.push(e);
                }
                o += len;
            }
        }
        out
    }

    /// Finds `path` ("/PSP_GAME/SYSDIR/BOOT.BIN"; separators `/` or `\`).
    pub fn find(&mut self, path: &str) -> Option<Entry> {
        let mut cur = self.root.clone();
        for part in path.split(['/', '\\']).filter(|p| !p.is_empty()) {
            if !cur.dir {
                return None;
            }
            cur = self.list(&cur).into_iter().find(|e| e.name.eq_ignore_ascii_case(part))?;
        }
        Some(cur)
    }

    /// Reads up to `out.len()` bytes of `e` from `offset`; returns the count.
    pub fn read(&mut self, e: &Entry, offset: u64, out: &mut [u8]) -> usize {
        self.read_at(e.lba, e.size as u64, offset, out)
    }

    /// Reads from the extent at `lba` of `size` bytes.
    pub fn read_at(&mut self, lba: u32, size: u64, offset: u64, out: &mut [u8]) -> usize {
        if offset >= size {
            return 0;
        }
        let want = (out.len() as u64).min(size - offset) as usize;
        if want > 0 {
            let first = (offset / SECTOR as u64) as u32;
            let last = ((offset + want as u64 - 1) / SECTOR as u64) as u32;
            self.src.prefetch(lba + first, last - first + 1);
        }
        let mut done = 0;
        let mut sec = [0u8; SECTOR];
        while done < want {
            let pos = offset + done as u64;
            let l = lba + (pos / SECTOR as u64) as u32;
            let in_sec = (pos % SECTOR as u64) as usize;
            if !self.read_sector(l, &mut sec) {
                break;
            }
            let n = (SECTOR - in_sec).min(want - done);
            out[done..done + n].copy_from_slice(&sec[in_sec..in_sec + n]);
            done += n;
        }
        done
    }

    /// The whole of `path`, if it is a file.
    pub fn read_file(&mut self, path: &str) -> Option<Vec<u8>> {
        let e = self.find(path)?;
        if e.dir {
            return None;
        }
        let mut v = vec![0; e.size as usize];
        let n = self.read(&e, 0, &mut v);
        v.truncate(n);
        Some(v)
    }
}

/// A directory record.
fn record(r: &[u8]) -> Option<Entry> {
    if r.len() < 34 {
        return None;
    }
    let name_len = r[32] as usize;
    let raw = r.get(33..33 + name_len)?;
    let mut name = String::from_utf8_lossy(raw).into_owned();
    if let Some(i) = name.find(';') {
        name.truncate(i);
    }
    Some(Entry { name, lba: le32(r, 2), size: le32(r, 10), dir: r[25] & 2 != 0 })
}

/// Builds a small ISO 9660 image from `(path, data)` pairs, creating directories as needed
/// (tests and the M0 harness; every directory must fit in one sector).
pub fn build(files: &[(&str, &[u8])]) -> Vec<u8> {
    // The tree: directory path -> children (name, is_dir, directory or file index).
    type Dirs = Vec<(String, Vec<(String, bool, usize)>)>;
    let mut dirs: Dirs = vec![(String::new(), Vec::new())];
    fn dir_index(dirs: &mut Dirs, path: &str) -> usize {
        if let Some(i) = dirs.iter().position(|(p, _)| p == path) {
            return i;
        }
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let pi = dir_index(dirs, parent);
        dirs.push((path.to_string(), Vec::new()));
        let i = dirs.len() - 1;
        dirs[pi].1.push((name.to_string(), true, i));
        i
    }
    for (fi, (path, _)) in files.iter().enumerate() {
        let path = path.trim_start_matches('/');
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let pi = dir_index(&mut dirs, parent);
        dirs[pi].1.push((name.to_string(), false, fi));
    }
    // Layout: 16 system sectors, the PVD, the terminator, one sector per directory, then files.
    let dir_lba = |i: usize| 18 + i as u32;
    let mut file_lba = Vec::new();
    let mut next = 18 + dirs.len() as u32;
    for (_, data) in files {
        file_lba.push(next);
        next += (data.len() as u32).div_ceil(SECTOR as u32).max(1);
    }
    let mut img = vec![0u8; next as usize * SECTOR];
    let rec = |name: &[u8], lba: u32, size: u32, dir: bool| {
        let mut r = vec![0u8; 33];
        r[2..6].copy_from_slice(&lba.to_le_bytes());
        r[6..10].copy_from_slice(&lba.to_be_bytes());
        r[10..14].copy_from_slice(&size.to_le_bytes());
        r[14..18].copy_from_slice(&size.to_be_bytes());
        r[25] = if dir { 2 } else { 0 };
        r[28] = 1; // volume sequence number
        r[32] = name.len() as u8;
        r.extend_from_slice(name);
        if r.len() % 2 == 1 {
            r.push(0);
        }
        r[0] = r.len() as u8;
        r
    };
    for (i, (path, children)) in dirs.iter().enumerate() {
        let parent = if i == 0 { 0 } else { dirs.iter().position(|(p, _)| *p == path.rsplit_once('/').map_or("", |x| x.0)).unwrap() };
        let mut sec = Vec::new();
        sec.extend(rec(b"\0", dir_lba(i), SECTOR as u32, true));
        sec.extend(rec(b"\x01", dir_lba(parent), SECTOR as u32, true));
        for (name, is_dir, idx) in children {
            if *is_dir {
                sec.extend(rec(name.as_bytes(), dir_lba(*idx), SECTOR as u32, true));
            } else {
                let n = format!("{name};1");
                sec.extend(rec(n.as_bytes(), file_lba[*idx], files[*idx].1.len() as u32, false));
            }
        }
        assert!(sec.len() <= SECTOR, "iso9660::build: directory {path:?} is over one sector");
        let o = dir_lba(i) as usize * SECTOR;
        img[o..o + sec.len()].copy_from_slice(&sec);
    }
    for (i, (_, data)) in files.iter().enumerate() {
        let o = file_lba[i] as usize * SECTOR;
        img[o..o + data.len()].copy_from_slice(data);
    }
    let pvd = 16 * SECTOR;
    img[pvd] = 1;
    img[pvd + 1..pvd + 6].copy_from_slice(b"CD001");
    img[pvd + 6] = 1;
    img[pvd + 80..pvd + 84].copy_from_slice(&next.to_le_bytes());
    img[pvd + 84..pvd + 88].copy_from_slice(&next.to_be_bytes());
    let root = rec(b"\0", dir_lba(0), SECTOR as u32, true);
    img[pvd + 156..pvd + 156 + 34].copy_from_slice(&root[..34]);
    let term = 17 * SECTOR;
    img[term] = 255;
    img[term + 1..term + 6].copy_from_slice(b"CD001");
    img[term + 6] = 1;
    img
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::MemSource;

    #[test]
    fn build_and_read_back() {
        let big = vec![7u8; 5000];
        let img = build(&[("PSP_GAME/PARAM.SFO", b"sfo"), ("PSP_GAME/SYSDIR/BOOT.BIN", &big), ("UMD_DATA.BIN", b"ULUS-10000|")]);
        let mut iso = Iso::open(Box::new(MemSource(img))).unwrap();
        assert_eq!(iso.read_file("/PSP_GAME/PARAM.SFO").unwrap(), b"sfo");
        assert_eq!(iso.read_file("psp_game\\sysdir\\boot.bin").unwrap(), big);
        assert_eq!(iso.read_file("/UMD_DATA.BIN").unwrap(), b"ULUS-10000|");
        assert!(iso.find("/PSP_GAME/SYSDIR").unwrap().dir);
        assert_eq!(iso.find("/NOPE"), None);
        let names: Vec<_> = iso.list(&iso.root.clone()).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["PSP_GAME", "UMD_DATA.BIN"]);
        let e = iso.find("/PSP_GAME/SYSDIR/BOOT.BIN").unwrap();
        let mut part = [0u8; 100];
        assert_eq!(iso.read(&e, 4950, &mut part), 50);
    }
}
