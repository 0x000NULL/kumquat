//! Kumquat's test harness library: opening images, running, hashing and dumping the picture,
//! and reading test programs' results, for the headless runner, the `kumquat-test` CLI and the
//! integration tests.

pub mod chd;

use kumquat_core::image::cso::Cso;
use kumquat_core::image::iso9660::Iso;
use kumquat_core::image::{Kind, ReaderSource, sniff};
use kumquat_core::{HEIGHT, Psp, WIDTH};
use std::path::{Path, PathBuf};

/// A directory from env var `var`, relative paths taken from the workspace root. `None` when
/// unset (tests skip), unless `KUMQUAT_TESTS_REQUIRED=1`, which makes a missing test directory
/// a failure (CI sets it). `KUMQUAT_ROMS` (commercial images) is never required.
fn env_dir(var: &str, required: bool) -> Option<PathBuf> {
    match std::env::var_os(var) {
        Some(d) => {
            let p = PathBuf::from(d);
            Some(if p.is_relative() { Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(p) } else { p })
        }
        None => {
            if required && std::env::var("KUMQUAT_TESTS_REQUIRED").as_deref() == Ok("1") {
                panic!("{var} is unset and KUMQUAT_TESTS_REQUIRED=1");
            }
            None
        }
    }
}

/// The downloaded test-program directory (`KUMQUAT_TESTS_DIR`, `scripts/fetch-tests.ps1`).
pub fn tests_dir() -> Option<PathBuf> {
    env_dir("KUMQUAT_TESTS_DIR", true)
}

/// The commercial image directory (`KUMQUAT_ROMS`). Read only: never write files beside them.
pub fn roms_dir() -> Option<PathBuf> {
    env_dir("KUMQUAT_ROMS", false)
}

/// Kumquat's own test programs, built and committed (tests/roms/bin).
pub fn own_roms() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/roms/bin")
}

/// True for a MAME CHD (by its "MComprHD" tag).
fn is_chd(head: &[u8]) -> bool {
    head.starts_with(b"MComprHD")
}

/// Opens a UMD image (`.iso`, `.cso`, `.chd`) as a file system.
pub fn open_umd(path: &Path) -> anyhow::Result<Iso> {
    let f = std::fs::File::open(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    let mut head = [0u8; 8];
    std::io::Read::read_exact(&mut &f, &mut head).ok();
    std::io::Seek::rewind(&mut &f)?;
    let src: Box<dyn kumquat_core::image::SectorSource> = match sniff(&head) {
        _ if is_chd(&head) => Box::new(chd::open_chd(path)?),
        Kind::Cso => Box::new(Cso::open(std::io::BufReader::new(f)).map_err(|e| anyhow::anyhow!("{}: {e:?}", path.display()))?),
        _ => Box::new(ReaderSource::new(std::io::BufReader::new(f))?),
    };
    Iso::open(src).map_err(|_| anyhow::anyhow!("{}: not an ISO 9660 image", path.display()))
}

/// The path a booted PBP or ELF is given: where it would sit on a memory stick.
pub fn ms_path(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_uppercase()).unwrap_or_else(|| "GAME".into());
    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    format!("ms0:/PSP/GAME/{stem}/{name}")
}

/// Opens and boots an image: `.iso`/`.cso`/`.chd` (a UMD), `.pbp`, or a bare ELF/PRX.
pub fn open(path: &Path) -> anyhow::Result<Psp> {
    let mut psp = Psp::new();
    let ctx = |e: kumquat_core::BootError| anyhow::anyhow!("{}: {e}", path.display());
    let mut head = [0u8; 4];
    {
        let mut f = std::fs::File::open(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        std::io::Read::read_exact(&mut f, &mut head).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    }
    match sniff(&head) {
        Kind::Pbp => psp.boot_pbp(std::fs::read(path)?, &ms_path(path)).map_err(ctx)?,
        Kind::Elf => psp.boot_elf(&std::fs::read(path)?, &ms_path(path)).map_err(ctx)?,
        Kind::Iso | Kind::Cso => psp.boot_umd(open_umd(path)?).map_err(ctx)?,
    }
    Ok(psp)
}

/// Opens an image and runs it for `frames` frames with no input (stopping early if it exits).
pub fn run(path: &Path, frames: u32) -> anyhow::Result<Psp> {
    let mut psp = open(path)?;
    for _ in 0..frames {
        if psp.exit().is_some() {
            break;
        }
        psp.run_frame();
    }
    Ok(psp)
}

/// xxh3-64 of the picture (width and height as u32 LE, then RGBA8 rows), the golden hash.
pub fn frame_hash(psp: &Psp) -> u64 {
    let px = psp.picture();
    let mut bytes = Vec::with_capacity(8 + px.len());
    bytes.extend_from_slice(&(WIDTH as u32).to_le_bytes());
    bytes.extend_from_slice(&(HEIGHT as u32).to_le_bytes());
    bytes.extend_from_slice(&px);
    xxhash_rust::xxh3::xxh3_64(&bytes)
}

/// Writes the picture as an RGB PNG, 480x272.
pub fn write_png(psp: &Psp, path: &Path) -> anyhow::Result<()> {
    let px = psp.picture();
    let rgb: Vec<u8> = px.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, WIDTH as u32, HEIGHT as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

/// A test program's result, from its TTY: the "ok - " / "FAIL - " lines and the summary line
/// "<suite>: N/M passed".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub suite: String,
    pub passed: u32,
    pub total: u32,
    pub fails: Vec<String>,
}

impl Summary {
    pub fn all_passed(&self) -> bool {
        self.passed == self.total && self.fails.is_empty()
    }
}

pub fn summary(tty: &str) -> Option<Summary> {
    let fails = tty.lines().filter(|l| l.starts_with("FAIL - ")).map(str::to_string).collect();
    let line = tty.lines().rev().find(|l| l.ends_with(" passed") && l.contains(": ") && l.contains('/'))?;
    let (suite, rest) = line.rsplit_once(": ")?;
    let (n, m) = rest.strip_suffix(" passed")?.split_once('/')?;
    Some(Summary { suite: suite.to_string(), passed: n.parse().ok()?, total: m.parse().ok()?, fails })
}

/// Runs a self-checking test program until it prints its summary (or `max_frames` pass).
pub fn run_test_program(path: &Path, max_frames: u32) -> anyhow::Result<(Psp, Option<Summary>)> {
    let mut psp = open(path)?;
    for _ in 0..max_frames {
        if psp.exit().is_some() || summary(psp.tty()).is_some() {
            break;
        }
        psp.run_frame();
    }
    let s = summary(psp.tty());
    Ok((psp, s))
}

/// A page a program announced and showed: its number, the golden hash and the picture.
pub struct Page {
    pub number: u32,
    pub hash: u64,
    pub rgba: Vec<u8>,
}

/// Runs a program that draws pages and prints "<suite>: page N shown" after showing each one,
/// and captures every page `settle` frames after its line appears (the program holds each page
/// for longer than that). Stops at the summary line, an exit, or `max_frames`.
pub fn capture_pages(path: &Path, suite: &str, settle: u32, max_frames: u32) -> anyhow::Result<(Psp, Vec<Page>)> {
    let mut psp = open(path)?;
    let mut pages = Vec::new();
    let mut frame = 0;
    while frame < max_frames && psp.exit().is_none() {
        let next = format!("{suite}: page {} shown", pages.len());
        if psp.tty().lines().any(|l| l == next) {
            for _ in 0..settle {
                psp.run_frame();
                frame += 1;
            }
            pages.push(Page { number: pages.len() as u32, hash: frame_hash(&psp), rgba: psp.picture() });
            continue;
        }
        if summary(psp.tty()).is_some() {
            break;
        }
        psp.run_frame();
        frame += 1;
    }
    Ok((psp, pages))
}

/// Writes RGBA pixels (480x272) as an RGB PNG.
pub fn write_rgba_png(rgba: &[u8], path: &Path) -> anyhow::Result<()> {
    let rgb: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, WIDTH as u32, HEIGHT as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

/// An input script: buttons held from frame `at` (0-based) for `frames` frames; with
/// `every = N` the step repeats every N frames until frame `until` (exclusive).
///
/// ```toml
/// [[step]]
/// at = 300
/// buttons = ["START"]
/// frames = 4
/// ```
#[derive(serde::Deserialize, Default, Clone)]
pub struct InputScript {
    #[serde(default)]
    pub step: Vec<Step>,
}

#[derive(serde::Deserialize, Clone)]
pub struct Step {
    pub at: u32,
    #[serde(default)]
    pub buttons: Vec<String>,
    #[serde(default = "one")]
    pub frames: u32,
    pub every: Option<u32>,
    pub until: Option<u32>,
}

impl Step {
    pub fn covers(&self, frame: u32) -> bool {
        match (self.every, self.until) {
            (Some(n), Some(end)) if n > 0 => frame >= self.at && frame < end && (frame - self.at) % n < self.frames,
            _ => frame >= self.at && frame < self.at + self.frames,
        }
    }
}

fn one() -> u32 {
    1
}

impl InputScript {
    pub fn load(path: &Path) -> anyhow::Result<InputScript> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        Ok(toml::from_str(&text)?)
    }

    /// The buttons held during `frame`, as sceCtrl's mask (see [`button_bit`]).
    pub fn buttons(&self, frame: u32) -> anyhow::Result<u32> {
        let mut held = 0;
        for s in &self.step {
            if s.covers(frame) {
                for b in &s.buttons {
                    held |= button_bit(b).ok_or_else(|| anyhow::anyhow!("unknown button {b}"))?;
                }
            }
        }
        Ok(held)
    }
}

/// The PSP's buttons in sceCtrl's bit order (pspctrl.h PspCtrlButtons).
pub fn button_bit(name: &str) -> Option<u32> {
    const NAMES: [(&str, u32); 13] = [
        ("SELECT", 0x1),
        ("START", 0x8),
        ("UP", 0x10),
        ("RIGHT", 0x20),
        ("DOWN", 0x40),
        ("LEFT", 0x80),
        ("L", 0x100),
        ("R", 0x200),
        ("TRIANGLE", 0x1000),
        ("CIRCLE", 0x2000),
        ("CROSS", 0x4000),
        ("SQUARE", 0x8000),
        ("HOME", 0x10000),
    ];
    NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, b)| *b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_line() {
        let s = summary("hello\nok - a\nFAIL - b: x = 1, want 2\nhello: 1/2 passed\n").unwrap();
        assert_eq!(s.suite, "hello");
        assert_eq!((s.passed, s.total), (1, 2));
        assert_eq!(s.fails.len(), 1);
        assert!(!s.all_passed());
        assert_eq!(summary("nothing yet"), None);
    }
}
