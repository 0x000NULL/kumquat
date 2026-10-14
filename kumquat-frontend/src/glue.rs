//! How `kumquat_core` plugs into the generic frontend traits: [`Console`] (the machine plus the
//! host's buttons and nub, the picture and the sound), the slot trait through [`Machine`], and
//! the library's [`PspPlatform`].
//!
//! The PSP's frame is always 480x272; the game window shows it as it is. Everything else (slot
//! pictures, thumbnails, the library, the launcher's `.png`) works on a half-size copy, 240x136
//! BGR555, [`Console::picture`]: each of its dots is the average of the 2x2 dots under it.
//!
//! The memory stick: one `ms0:` for every game, `<data dir>/kumquat/ms0` (`App::ms_dir`), never
//! beside the image. A state does not hold it (`Psp::load_state` keeps the stick in use), so
//! loading a slot never rolls a save back.
//!
//! Slot files (basket-app's format, `docs/CLEAN-ROOM.md`): magic `KMQT`, the header's
//! `core_ver` is [`STATE_VERSION`], the picture is the 240x136 BGR555 copy, and the body is the
//! core's state (`KQST`, ~36 MB, mostly RAM) deflated with zlib framing ([`pack_state`]).

use crate::library::{Art, Platform, RomInfo};
use crate::slots::{SlotFormat, Snapshot};
use anyhow::{Context, Result, anyhow};
use kumquat_core::image::{Kind, sniff};
use kumquat_core::{HEIGHT, Psp, WIDTH};
use std::path::{Path, PathBuf};

/// The fixed picture of the frontend (slots, library art, thumbnails): the frame at half size.
pub const PIC_W: usize = WIDTH / 2;
pub const PIC_H: usize = HEIGHT / 2;

/// The state format of slot bodies: kumquat-core's own (`Psp::save_state` writes it into the
/// state as well). Raise it with the core's, so older slots are listed as an older version, not
/// loaded.
pub const STATE_VERSION: u32 = kumquat_core::STATE_VERSION;

/// Kumquat's slot files: `KMQT`, [`STATE_VERSION`], a 240x136 BGR555 picture, the deflated state.
pub const PSP_SLOTS: SlotFormat =
    SlotFormat { magic: *b"KMQT", core_version: STATE_VERSION, emulator: env!("CARGO_PKG_VERSION"), frame_w: PIC_W, frame_h: PIC_H };

/// Where a session that quits mid-game keeps its place (`<image>.s9.state`): past the eight
/// slots, so the slot lists never show it.
pub const RESUME_SLOT: u8 = 9;

/// The library's only system tag.
pub const SYSTEM_PSP: &str = "psp";

/// The deflate level of slot bodies: 1, the fastest. A state is mostly RAM and VRAM, much of
/// it zeros or repeats, so even level 1 keeps a slot at a few MB.
const PACK_LEVEL: u8 = 1;

/// A state as a slot body: zlib (deflate) of the core's state.
pub fn pack_state(state: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(state, PACK_LEVEL)
}

/// A slot body back to the core's state.
pub fn unpack_state(body: &[u8]) -> Result<Vec<u8>, String> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(body, 256 << 20)
        .map_err(|e| format!("the state does not inflate ({:?})", e.status))
}

/// 0RGB -> BGR555 (the top 5 of each 8 bits).
pub fn bgr555(p: u32) -> u16 {
    (((p >> 19) & 31) | ((p >> 11) & 31) << 5 | ((p >> 3) & 31) << 10) as u16
}

/// A game in the frontend: the machine, the image it plays, the host's inputs for it (the
/// buttons and the nub, re-applied after every reset and state load) and its last picture.
pub struct Console {
    pub psp: Psp,
    /// The image the game booted from.
    pub image: PathBuf,
    /// The memory stick's host folder (None: no stick inserted).
    ms: Option<PathBuf>,
    buttons: u16,
    nub: (u8, u8),
    /// The last frame, 0RGB, 480x272.
    frame: Vec<u32>,
}

impl Console {
    pub fn new(psp: Psp, image: &Path, ms: Option<&Path>) -> Console {
        let mut c =
            Console { psp, image: image.to_path_buf(), ms: ms.map(Path::to_path_buf), buttons: 0, nub: (128, 128), frame: Vec::new() };
        c.psp.kernel.io.ms_root = c.ms.clone();
        c.refresh_frame();
        c
    }

    /// Opens and boots an image (`kumquat_test::open`: .iso, .cso, .chd, .pbp, ELF) with `ms`
    /// as its memory stick.
    pub fn open(image: &Path, ms: Option<&Path>) -> Result<Console> {
        let psp = kumquat_test::open(image)?;
        Ok(Console::new(psp, image, ms))
    }

    pub fn run_frame(&mut self) {
        self.apply_pad();
        self.psp.run_frame();
        self.refresh_frame();
    }

    /// Hands the host's inputs to sceCtrl.
    fn apply_pad(&mut self) {
        self.psp.kernel.buttons = self.buttons as u32;
        self.psp.kernel.analog = self.nub;
    }

    /// The buttons held (sceCtrl's bits, `input::PSP_BUTTONS`).
    pub fn set_buttons(&mut self, mask: u16) {
        self.buttons = mask & crate::input::ALL;
        self.apply_pad();
    }

    /// The analog nub (128 = centre).
    pub fn set_nub(&mut self, nub: (u8, u8)) {
        self.nub = nub;
        self.apply_pad();
    }

    /// Take the displayed picture.
    fn refresh_frame(&mut self) {
        let rgba = self.psp.picture();
        self.frame.clear();
        self.frame.extend(rgba.as_chunks::<4>().0.iter().map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32));
    }

    /// Audio made since the last call, stereo frames at `config::AUDIO_RATE` (sceAudio's 44.1 kHz
    /// timeline up to the machine's time), appended to `out`.
    pub fn drain_audio(&mut self, out: &mut Vec<[i16; 2]>) {
        let s = self.psp.kernel.audio.drain(self.psp.kernel.now);
        out.extend(s.as_chunks::<2>().0.iter().copied());
    }

    /// Power cycle: the same image booted afresh; the memory stick and the host's inputs stay.
    pub fn reset(&mut self) -> Result<()> {
        self.psp = kumquat_test::open(&self.image)?;
        self.psp.kernel.io.ms_root = self.ms.clone();
        self.apply_pad();
        self.refresh_frame();
        Ok(())
    }

    /// Frames (vblanks) since boot.
    pub fn frame_count(&self) -> u64 {
        self.psp.kernel.vblanks
    }

    pub fn save_state(&self) -> Vec<u8> {
        self.psp.save_state()
    }

    /// Load a state (the machine is untouched on failure); the memory stick stays (kumquat-core
    /// keeps it), the host's inputs are re-applied and the picture is the state's.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), String> {
        self.psp.load_state(data)?;
        self.apply_pad();
        self.refresh_frame();
        Ok(())
    }

    /// The last frame as the console shows it: 0RGB, 480x272.
    pub fn frame(&self) -> (&[u32], usize, usize) {
        (&self.frame, WIDTH, HEIGHT)
    }

    /// The frontend's picture: the frame at half size (each dot the average of 2x2), 0RGB.
    pub fn picture_0rgb(&self) -> Vec<u32> {
        half(&self.frame)
    }

    /// The frontend's picture as BGR555 (slot files).
    pub fn picture(&self) -> Vec<u16> {
        self.picture_0rgb().into_iter().map(bgr555).collect()
    }

    /// The frontend's picture as packed RGB8 (the launcher's slot `.png`, title captures).
    pub fn picture_rgb(&self) -> Vec<u8> {
        self.picture_0rgb().into_iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, p as u8]).collect()
    }

    /// The game's serial (`ULUS-10001`) from PARAM.SFO, else what kind of image it is.
    pub fn code(&self) -> String {
        code_of(self.psp.sfo.as_ref().and_then(|s| s.str("DISC_ID")), kind_of(&self.image))
    }

    /// The game's title from PARAM.SFO.
    pub fn title(&self) -> Option<String> {
        self.psp.title().map(str::to_string).filter(|t| !t.trim().is_empty())
    }

    /// Why the game stopped, if it did (it exited, or the kernel gave up).
    pub fn stopped(&self) -> Option<String> {
        self.psp.exit().map(|e| format!("{e:?}"))
    }
}

/// 480x272 0RGB -> 240x136 0RGB, each dot the rounded average of the 2x2 under it.
pub fn half(src: &[u32]) -> Vec<u32> {
    let mut out = vec![0u32; PIC_W * PIC_H];
    if src.len() < WIDTH * HEIGHT {
        return out;
    }
    for y in 0..PIC_H {
        for x in 0..PIC_W {
            let at = |dx: usize, dy: usize| src[(2 * y + dy) * WIDTH + 2 * x + dx];
            let (a, b, c, d) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
            let ch = |s: u32| ((a >> s & 0xFF) + (b >> s & 0xFF) + (c >> s & 0xFF) + (d >> s & 0xFF) + 2) / 4;
            out[y * PIC_W + x] = ch(16) << 16 | ch(8) << 8 | ch(0);
        }
    }
    out
}

/// A running machine as the generic slot code sees it (the trait is foreign, so a local
/// wrapper carries the impl).
pub struct Machine<'a> {
    pub c: &'a mut Console,
    /// The picture as BGR555, made when `Snapshot::picture` first asks for it.
    picture: std::cell::OnceCell<Vec<u16>>,
}

impl<'a> Machine<'a> {
    pub fn new(c: &'a mut Console) -> Self {
        Machine { c, picture: std::cell::OnceCell::new() }
    }
}

impl Snapshot for Machine<'_> {
    /// The slot body: the core's state, deflated.
    fn save_state(&self) -> Vec<u8> {
        pack_state(&self.c.save_state())
    }
    fn load_state(&mut self, body: &[u8]) -> Result<(), String> {
        self.c.load_state(&unpack_state(body)?)
    }
    fn frame_count(&self) -> u64 {
        self.c.frame_count()
    }
    fn picture(&self) -> &[u16] {
        self.picture.get_or_init(|| self.c.picture())
    }
    /// The slot's `.png` for the Fruit Basket launcher: the half-size picture.
    fn picture_rgb(&self) -> Option<Vec<u8>> {
        Some(self.c.picture_rgb())
    }
}

/// The slots of `rom`.
pub fn scan_slots(rom: &Path) -> crate::slots::SlotSet {
    PSP_SLOTS.scan(rom)
}

/// What kind of image a file is, by its first bytes: `UMD`, `PBP` or `ELF` (the code a game
/// without a PARAM.SFO serial shows).
pub fn kind_of(path: &Path) -> &'static str {
    let mut head = [0u8; 8];
    if let Ok(mut f) = std::fs::File::open(path) {
        let _ = std::io::Read::read(&mut f, &mut head);
    }
    match sniff(&head) {
        Kind::Pbp => "PBP",
        Kind::Elf => "ELF",
        Kind::Iso | Kind::Cso => "UMD",
    }
}

/// The serial PARAM.SFO's DISC_ID names (`ULUS10001` -> `ULUS-10001`), else `fallback`.
pub fn code_of(disc_id: Option<&str>, fallback: &str) -> String {
    match disc_id.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) if d.len() == 9 && d[..4].chars().all(|c| c.is_ascii_alphabetic()) && d[4..].chars().all(|c| c.is_ascii_digit()) => {
            format!("{}-{}", d[..4].to_ascii_uppercase(), &d[4..])
        }
        Some(d) => d.to_string(),
        None => fallback.to_string(),
    }
}

/// The library's save id: every PSP game saves to the memory stick.
pub fn save_kind() -> String {
    "stick".to_string()
}

/// Longer save name for the library details row.
pub fn save_name(save: &str) -> &'static str {
    match save {
        "stick" => "memory stick",
        _ => "no save",
    }
}

/// The system on a case's label.
pub fn system_tag() -> &'static str {
    "PSP"
}

/// Frames a title capture runs (20 s of game time: past the logos and licence screens most
/// games open with, before most attract modes). The capture runs with no memory stick, so it
/// never writes a save.
pub const CAPTURE_FRAMES: u32 = 1200;

/// The library's view of the PSP: UMD images (`.iso`, `.cso`, `.chd`), `.pbp` and bare ELF
/// files; the title and serial from PARAM.SFO (read without booting), slot pictures, and title
/// captures run headless.
pub struct PspPlatform;

/// A 240x136 BGR555 picture as art.
pub fn art_from_frame(fb: &[u16]) -> Art {
    Art::new(PIC_W, PIC_H, crate::pixels::bgr555_frame_rgb(&fb[..PIC_W * PIC_H]))
}

/// What the library learns from an image without booting it: its PARAM.SFO, and whether it has
/// an executable Kumquat can boot (a plain BOOT.BIN or EBOOT; never an encrypted one).
pub fn probe_image(path: &Path) -> Result<(Option<kumquat_core::image::sfo::Sfo>, &'static str)> {
    use kumquat_core::image::pbp::{self, Pbp};
    use kumquat_core::image::sfo::Sfo;
    let kind = kind_of(path);
    let mut head = [0u8; 8];
    {
        let mut f = std::fs::File::open(path).map_err(|e| anyhow!("{}: {e}", path.display()))?;
        std::io::Read::read(&mut f, &mut head).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    }
    if head.starts_with(b"MComprHD") {
        return probe_umd(path);
    }
    match sniff(&head) {
        Kind::Pbp => {
            let p = Pbp::parse(std::fs::read(path)?).map_err(|_| anyhow!("not a PBP"))?;
            let sfo = Sfo::parse(p.part(pbp::PARAM_SFO)).ok();
            let exe = p.part(pbp::DATA_PSP);
            if exe.starts_with(b"~PSP") {
                return Err(anyhow!("the EBOOT is encrypted (~PSP); Kumquat boots only a plain one"));
            }
            if exe.is_empty() {
                return Err(anyhow!("no executable in the PBP"));
            }
            Ok((sfo, kind))
        }
        Kind::Elf => Ok((None, kind)),
        Kind::Iso | Kind::Cso => probe_umd(path),
    }
}

fn probe_umd(path: &Path) -> Result<(Option<kumquat_core::image::sfo::Sfo>, &'static str)> {
    let mut iso = kumquat_test::open_umd(path)?;
    let sfo = iso.read_file("/PSP_GAME/PARAM.SFO").and_then(|b| kumquat_core::image::sfo::Sfo::parse(&b).ok());
    kumquat_core::umd_executable(&mut iso).map_err(|e| anyhow!("{e}"))?;
    Ok((sfo, "UMD"))
}

impl Platform for PspPlatform {
    fn extensions(&self) -> &'static [&'static str] {
        &["iso", "cso", "chd", "pbp", "elf"]
    }

    fn probe(&self, path: &Path) -> RomInfo {
        self.probe_system(path).0
    }

    /// PARAM.SFO's title and serial, tagged [`SYSTEM_PSP`]; an image that cannot boot has no tag.
    fn probe_system(&self, path: &Path) -> (RomInfo, String) {
        let rom_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        match probe_image(path) {
            Ok((sfo, kind)) => {
                let title = sfo.as_ref().and_then(|s| s.str("TITLE")).unwrap_or_default().to_string();
                let code = code_of(sfo.as_ref().and_then(|s| s.str("DISC_ID")), kind);
                let info = RomInfo { rom_len, code, version: 0, save: save_kind(), header_title: title, unreadable: None };
                (info, SYSTEM_PSP.to_string())
            }
            Err(e) => (RomInfo { rom_len, unreadable: Some(format!("{e:#}")), ..RomInfo::default() }, String::new()),
        }
    }

    fn slot_art(&self, rom: &Path) -> Option<Art> {
        PSP_SLOTS.scan(rom).latest().map(|m| art_from_frame(&m.frame_full[..]))
    }

    /// Run `rom` for [`CAPTURE_FRAMES`] (no memory stick) and write the picture to `out` (temp
    /// file + rename).
    fn capture_title(&self, rom: &Path, out: &Path) -> Result<Art> {
        let mut c = Console::open(rom, None)?;
        for _ in 0..CAPTURE_FRAMES {
            if c.psp.exit().is_some() {
                break;
            }
            c.psp.run_frame();
        }
        c.refresh_frame();
        let rgb = c.picture_rgb();
        if let Some(dir) = out.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let tmp = out.with_extension("png.tmp");
        std::fs::write(&tmp, crate::slots::encode_png(PIC_W, PIC_H, &rgb)?).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, out).with_context(|| format!("renaming {}", tmp.display()))?;
        Ok(Art::new(PIC_W, PIC_H, rgb))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::library::capture::read_png;
    use crate::library::scan::scan_collect;
    use crate::slots::slot_path;
    use kumquat_core::image::sfo::{Sfo, Value};
    use std::fs;

    /// Kumquat's own "hello world" (tests/roms, MIT): it paints the screen Paper with a line of
    /// text in Ink and waits on vblank.
    pub const HELLO: &[u8] = include_bytes!("../../tests/roms/bin/hello.pbp");
    /// The GE test program (tests/roms, MIT): five pages of GE features, one after another.
    pub const GU: &[u8] = include_bytes!("../../tests/roms/bin/gu.pbp");

    pub fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kumquat-frontend-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// `hello.pbp` written as `<dir>/<name>`.
    pub fn hello_in(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, HELLO).unwrap();
        p
    }

    /// A PARAM.SFO naming `title` and `disc_id`.
    pub fn sfo(title: &str, disc_id: &str) -> Vec<u8> {
        Sfo { entries: vec![("DISC_ID".into(), Value::Str(disc_id.into())), ("TITLE".into(), Value::Str(title.into()))] }.build()
    }

    /// A UMD image (ISO 9660, built by kumquat-core's `iso9660::build`) whose BOOT.BIN is hello's
    /// executable, written as `<dir>/<stem>.iso`.
    pub fn hello_umd(dir: &Path, stem: &str, title: &str, disc_id: &str) -> PathBuf {
        let pbp = kumquat_core::image::pbp::Pbp::parse(HELLO.to_vec()).unwrap();
        let exe = pbp.part(kumquat_core::image::pbp::DATA_PSP).to_vec();
        let sfo = sfo(title, disc_id);
        let img = kumquat_core::image::iso9660::build(&[("PSP_GAME/PARAM.SFO", &sfo), ("PSP_GAME/SYSDIR/BOOT.BIN", &exe)]);
        let p = dir.join(format!("{stem}.iso"));
        fs::write(&p, img).unwrap();
        p
    }

    pub fn console() -> Console {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = temp_dir(&format!("console-{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        Console::open(&hello_in(&dir, "hello.pbp"), None).unwrap()
    }

    #[test]
    fn hello_shows_paper_after_a_while() {
        let mut c = console();
        for _ in 0..30 {
            c.run_frame();
        }
        let (f, w, h) = c.frame();
        assert_eq!((w, h, f.len()), (480, 272, 480 * 272));
        let paper = f.iter().filter(|&&p| p == 0xF4EFE3).count();
        assert!(paper > f.len() / 2, "mostly Paper");
        let pic = c.picture_0rgb();
        assert_eq!(pic.len(), PIC_W * PIC_H);
        assert_eq!(pic[0], 0xF4EFE3, "a Paper corner stays Paper at half size");
        assert!(c.stopped().is_none());
    }

    #[test]
    fn half_averages_two_by_two() {
        let mut src = vec![0u32; WIDTH * HEIGHT];
        src[0] = 0xFF0000;
        src[1] = 0xFF0000;
        src[WIDTH] = 0x0000FF;
        src[WIDTH + 1] = 0x000003;
        let out = half(&src);
        assert_eq!(out.len(), 240 * 136);
        assert_eq!(out[0], 0x800041, "(255+255+0+0+2)/4, 0, (0+0+255+3+2)/4");
        assert!(half(&[]).iter().all(|&p| p == 0));
    }

    #[test]
    fn states_pack_small_and_unpack_whole() {
        let mut c = console();
        for _ in 0..10 {
            c.run_frame();
        }
        let raw = c.save_state();
        let packed = pack_state(&raw);
        assert!(packed.len() * 4 < raw.len(), "{} bytes packed from {}", packed.len(), raw.len());
        assert_eq!(unpack_state(&packed).unwrap(), raw);
        assert!(unpack_state(b"nonsense").is_err());
    }

    #[test]
    fn a_umd_is_listed_by_its_param_sfo_and_boots() {
        let dir = temp_dir("umd");
        let iso = hello_umd(&dir, "hello-umd", "Hello Quest", "ULUS99999");
        let (info, tag) = PspPlatform.probe_system(&iso);
        assert_eq!((info.code.as_str(), tag.as_str(), info.save.as_str()), ("ULUS-99999", "psp", "stick"));
        assert_eq!(info.header_title, "Hello Quest");
        let c = Console::open(&iso, None).expect("the UMD boots");
        assert_eq!((c.code(), c.title()), ("ULUS-99999".to_string(), Some("Hello Quest".to_string())));
        // a file name that says nothing takes the title from PARAM.SFO
        let lib = scan_collect(std::slice::from_ref(&dir), &[], &PspPlatform);
        assert_eq!(lib.len(), 1);
        assert_eq!(lib[0].code, "ULUS-99999");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cso_is_listed_and_boots() {
        let dir = temp_dir("cso");
        let iso = hello_umd(&dir, "x", "Hello CSO", "NPUH10000");
        let cso = kumquat_core::image::cso::build(&fs::read(&iso).unwrap(), 0);
        fs::remove_file(&iso).unwrap();
        let path = dir.join("Hello CSO (World).cso");
        fs::write(&path, cso).unwrap();
        let (info, tag) = PspPlatform.probe_system(&path);
        assert_eq!((info.code.as_str(), tag.as_str()), ("NPUH-10000", "psp"));
        assert_eq!(Console::open(&path, None).unwrap().code(), "NPUH-10000");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn serials_from_disc_ids() {
        assert_eq!(code_of(Some("ULUS10001"), "UMD"), "ULUS-10001");
        assert_eq!(code_of(Some("ucjs10041"), "UMD"), "UCJS-10041");
        assert_eq!(code_of(Some("HOMEBREW"), "PBP"), "HOMEBREW");
        assert_eq!(code_of(Some("  "), "PBP"), "PBP");
        assert_eq!(code_of(None, "ELF"), "ELF");
    }

    #[test]
    fn slot_format_is_kmqt_and_resume_is_slot_9() {
        assert_eq!(&PSP_SLOTS.magic, b"KMQT");
        assert_eq!((PSP_SLOTS.frame_w, PSP_SLOTS.frame_h), (240, 136));
        assert_eq!(PSP_SLOTS.core_version, kumquat_core::STATE_VERSION);
        assert!(RESUME_SLOT as usize > crate::slots::SLOTS, "outside the eight slots");
        let p = slot_path(Path::new("C:/Games/Lumines (USA).iso"), RESUME_SLOT);
        assert_eq!(p, PathBuf::from("C:/Games/Lumines (USA).s9.state"));
    }

    #[test]
    fn probes_good_and_broken_images() {
        let dir = temp_dir("probe");
        hello_in(&dir, "Hello Test (World).pbp");
        fs::write(dir.join("Tiny.iso"), [0u8; 16]).unwrap();
        // an encrypted EBOOT: listed, not playable, and says why
        let enc = kumquat_core::image::pbp::Pbp::build([&sfo("Locked", "ULUS00000"), &[], &[], &[], &[], &[], b"~PSP\0\0\0\0", &[]]);
        fs::write(dir.join("Locked (USA).pbp"), enc).unwrap();
        let got = scan_collect(std::slice::from_ref(&dir), &[], &PspPlatform);
        assert_eq!(got.len(), 3, "{got:?}");
        let good = got.iter().find(|e| e.title == "Hello Test").expect("the PBP");
        assert_eq!((good.subtitle.as_str(), good.save.as_str()), ("World", "stick"));
        for bad in ["Tiny.iso", "Locked (USA).pbp"] {
            assert!(got.iter().find(|e| e.path.ends_with(bad)).unwrap().unreadable.is_some(), "{bad}");
        }
        let why = got.iter().find(|e| e.path.ends_with("Locked (USA).pbp")).unwrap().unreadable.clone().unwrap();
        assert!(why.contains("encrypted"), "{why}");
        assert_eq!(PspPlatform.probe_system(&dir.join("Tiny.iso")).1, "", "an unreadable image has no tag");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn slots_round_trip_a_real_machine() {
        use crate::slots::SlotError;
        let rom = temp_dir("slots-rt").join("game.pbp");
        let mut c = console();
        for _ in 0..3 {
            c.run_frame();
        }
        let frame = c.frame_count();
        let meta = PSP_SLOTS.save(&Machine::new(&mut c), &rom, 2, 458).unwrap();
        assert_eq!((meta.slot, meta.frame, meta.play_secs), (2, frame, 458));
        assert!(meta.broken.is_none());
        assert_eq!(meta.frame_full, c.picture(), "the picture is the half-size copy in BGR555");
        assert!(meta.size < 16 << 20, "the body is deflated: {} bytes", meta.size);
        let bytes = fs::read(slot_path(&rom, 2)).unwrap();
        assert_eq!(&bytes[..4], b"KMQT");
        let pic = read_png(&rom.with_file_name("game.s2.png")).expect("slot picture");
        assert_eq!((pic.w, pic.h), (PIC_W, PIC_H));
        assert_eq!(pic.rgb, c.picture_rgb());
        for _ in 0..5 {
            c.run_frame();
        }
        let m2 = PSP_SLOTS.load(&mut Machine::new(&mut c), &rom, 2).unwrap();
        assert_eq!((c.frame_count(), m2.frame), (frame, frame));
        // a future state version is listed, not loaded
        let mut bytes = PSP_SLOTS.encode(10, 0, 1, &vec![0u16; PIC_W * PIC_H], &pack_state(&c.save_state()));
        bytes[32..36].copy_from_slice(&(STATE_VERSION + 1).to_le_bytes());
        fs::write(slot_path(&rom, 3), &bytes).unwrap();
        assert!(PSP_SLOTS.read_meta(&rom, 3).unwrap().broken.unwrap().contains("state format"));
        fs::write(slot_path(&rom, 4), b"nonsense").unwrap();
        assert!(matches!(PSP_SLOTS.load(&mut Machine::new(&mut c), &rom, 4), Err(SlotError::Corrupt(_))));
        // a body that is not deflate, and a raw (undeflated) state, are refused, the machine kept
        for body in [b"junk".to_vec(), c.save_state()] {
            fs::write(slot_path(&rom, 5), PSP_SLOTS.encode(1, 0, 1, &vec![0u16; PIC_W * PIC_H], &body)).unwrap();
            assert!(matches!(PSP_SLOTS.load(&mut Machine::new(&mut c), &rom, 5), Err(SlotError::CantLoad(_))));
        }
        assert_eq!(c.frame_count(), frame);
    }

    /// A real game through a slot file: Lumines (KUMQUAT_ROMS, read only; the slot is written
    /// under a scratch name, never beside the image) saved mid-game, then loaded into the same
    /// machine and into a freshly booted one, replays the same frames.
    #[test]
    fn lumines_round_trips_through_a_slot_file() {
        let Some(path) = crate::render_tests::lumines() else { return };
        let dir = temp_dir("lumines-slot");
        let rom = dir.join("Lumines.iso");
        let mut c = Console::open(&path, None).unwrap();
        for _ in 0..600 {
            c.run_frame();
        }
        let meta = PSP_SLOTS.save(&Machine::new(&mut c), &rom, 1, 10).unwrap();
        assert!(meta.size < 12 << 20, "{} bytes", meta.size);
        let run = |c: &mut Console| -> Vec<Vec<u32>> {
            (0..30)
                .map(|_| {
                    c.run_frame();
                    c.frame().0.to_vec()
                })
                .collect()
        };
        let want = run(&mut c);
        PSP_SLOTS.load(&mut Machine::new(&mut c), &rom, 1).unwrap();
        assert!(run(&mut c) == want, "the same machine diverged after loading the slot");
        let mut fresh = Console::open(&path, None).unwrap();
        PSP_SLOTS.load(&mut Machine::new(&mut fresh), &rom, 1).unwrap();
        assert!(run(&mut fresh) == want, "a new machine diverged after loading the slot");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inputs_and_the_stick_survive_reset_and_load() {
        let ms = temp_dir("stick");
        let dir = temp_dir("reset");
        let mut c = Console::open(&hello_in(&dir, "hello.pbp"), Some(&ms)).unwrap();
        c.set_buttons(crate::input::CROSS);
        c.set_nub((10, 250));
        c.run_frame();
        let s = c.save_state();
        c.psp.kernel.buttons = 0;
        c.psp.kernel.analog = (128, 128);
        c.load_state(&s).unwrap();
        assert_eq!(c.psp.kernel.buttons, crate::input::CROSS as u32, "the buttons as the host holds them");
        assert_eq!(c.psp.kernel.analog, (10, 250));
        assert_eq!(c.psp.kernel.io.ms_root.as_deref(), Some(ms.as_path()), "the stick stays in");
        c.reset().unwrap();
        assert_eq!(c.frame_count(), 0, "a fresh boot");
        assert_eq!((c.psp.kernel.buttons, c.psp.kernel.analog), (crate::input::CROSS as u32, (10, 250)));
        assert_eq!(c.psp.kernel.io.ms_root.as_deref(), Some(ms.as_path()), "and across a power cycle");
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&ms);
    }

    #[test]
    fn audio_has_the_emulated_length() {
        let mut c = console();
        let mut out = Vec::new();
        for _ in 0..60 {
            c.run_frame();
            c.drain_audio(&mut out);
        }
        let want = c.psp.kernel.now as f64 * crate::config::AUDIO_RATE as f64 / 1e12;
        assert!((out.len() as f64 - want).abs() <= 1.0, "{} vs {want}", out.len());
    }

    #[test]
    fn colours() {
        assert_eq!(bgr555(0xFF0000), 0x001F);
        assert_eq!(bgr555(0x0000FF), 0x7C00);
        assert_eq!((save_name("stick"), save_name("none")), ("memory stick", "no save"));
    }

    #[test]
    fn title_capture_and_cover_are_named_by_the_stem() {
        let dir = temp_dir("capture");
        let rom = hello_in(&dir, "Hello Test (World).pbp");
        let captures = dir.join("cache").join("captures");
        let capture = captures.join("title.png");
        let art = PspPlatform.capture_title(&rom, &capture).expect("title capture");
        assert_eq!((art.w, art.h), (PIC_W, PIC_H));
        crate::library::capture::write_cover(&captures, &rom, &capture);
        assert!(crate::library::capture::cover_path(&captures, &rom).is_file(), "the cover");
        let names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 2, "nothing beside the game but the cache this test asked for: {names:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
