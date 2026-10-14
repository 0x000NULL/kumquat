//! CORE-ABI v1.0, v1.1, v1.3's pieces and v1.6 through the C entry points (docs/ffi-v1.6.md),
//! with Kumquat's own test programs only: no commercial images.

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use kumquat_core::image::iso9660;
use kumquat_core::image::pbp::{self, Pbp};
use kumquat_core::image::sfo::{Sfo, Value};
use kumquat_ffi::*;

/// hello.pbp after 60 frames, no input: FNV-1a 64 of the RGBA frame (docs/ffi-v1.6.md).
const HELLO_GOLDEN: u64 = 0x4ffb_41d1_7f97_02b5;
const HELLO_ID: &str = "psp-06494e2a2f2d5d8a";

fn own(name: &str) -> Vec<u8> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/roms/bin").join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn create(rom: &[u8]) -> (*mut FbCore, FbStatus) {
    let mut st = FbStatus::ErrPanic;
    let c = unsafe { fb_kumquat_create(rom.as_ptr(), rom.len(), null(), 0, &mut st) };
    (c, st)
}

fn frame(c: *mut FbCore) -> &'static [u8] {
    unsafe { std::slice::from_raw_parts(fb_kumquat_framebuffer(c), FRAME_BYTES) }
}

fn run(c: *mut FbCore, n: u32) {
    for _ in 0..n {
        assert_eq!(unsafe { fb_kumquat_run_frame(c) }, FbStatus::Ok);
    }
}

fn string(f: impl Fn(*mut c_char, usize) -> usize) -> String {
    let n = f(null_mut(), 0);
    let mut buf = vec![0 as c_char; n + 1];
    assert_eq!(f(buf.as_mut_ptr(), buf.len()), n);
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap().to_string()
}

/// A fresh, empty stick folder, removed afterwards.
struct Stick(PathBuf);

impl Stick {
    fn new(name: &str) -> Stick {
        let d = std::env::temp_dir().join(format!("kumquat-ffi-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Stick(d)
    }

    fn c(&self) -> CString {
        CString::new(self.0.to_str().unwrap()).unwrap()
    }
}

impl Drop for Stick {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An image in memory behind an `FbFile`; reads past `fail_from` fail.
struct Mem {
    data: Vec<u8>,
    fail_from: u64,
}

unsafe extern "C" fn mem_read(ctx: *mut c_void, off: u64, buf: *mut u8, len: usize) -> i64 {
    let m = unsafe { &*(ctx as *const Mem) };
    if off >= m.fail_from {
        return -1;
    }
    let s = m.data.get(off as usize..).unwrap_or(&[]);
    let n = s.len().min(len);
    unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), buf, n) };
    n as i64
}

fn file(m: &Mem) -> FbFile {
    FbFile { name: c"game.iso".as_ptr(), size: m.data.len() as u64, ctx: m as *const Mem as *mut c_void, read: Some(mem_read) }
}

/// A UMD image holding hello's executable as its BOOT.BIN, with a PARAM.SFO.
fn hello_umd(disc_id: &str) -> Vec<u8> {
    let exe = Pbp::parse(own("hello.pbp")).unwrap().part(pbp::DATA_PSP).to_vec();
    let sfo = Sfo {
        entries: vec![
            ("DISC_ID".into(), Value::Str(disc_id.into())),
            ("DISC_VERSION".into(), Value::Str("1.00".into())),
            ("TITLE".into(), Value::Str("Kumquat UMD".into())),
        ],
    }
    .build();
    iso9660::build(&[("PSP_GAME/PARAM.SFO", &sfo), ("PSP_GAME/SYSDIR/BOOT.BIN", &exe)])
}

#[test]
fn constants_and_null_cores() {
    assert_eq!((fb_kumquat_abi_version(), fb_kumquat_abi_minor()), (1, 6));
    let v = unsafe { CStr::from_ptr(fb_kumquat_version()) }.to_str().unwrap();
    assert_eq!(v, env!("CARGO_PKG_VERSION"));
    unsafe {
        assert_eq!(fb_kumquat_info(null()), FbInfo::default());
        assert_eq!(fb_kumquat_display(null()), FbDisplay::default());
        assert_eq!(fb_kumquat_run_frame(null_mut()), FbStatus::ErrArg);
        assert_eq!(fb_kumquat_reset(null_mut()), FbStatus::ErrArg);
        assert!(fb_kumquat_framebuffer(null()).is_null());
        assert_eq!(fb_kumquat_set_memstick(null_mut(), null()), FbStatus::ErrArg);
        assert_eq!(fb_kumquat_memstick_writes(null()), 0);
        assert_eq!(fb_kumquat_game_id(null(), null_mut(), 0), 0);
        assert_eq!(fb_kumquat_sram_write(null_mut(), null(), 0), FbStatus::ErrArg);
        let mut st = FbStatus::Ok;
        assert!(fb_kumquat_create(null(), 0, null(), 0, &mut st).is_null());
        assert_eq!(st, FbStatus::ErrArg);
        assert!(fb_kumquat_create_disc(null(), 0, &mut st).is_null());
        assert_eq!(st, FbStatus::ErrArg);
        fb_kumquat_destroy(null_mut());
    }
}

#[test]
fn hello_golden_through_the_abi() {
    let (c, st) = create(&own("hello.pbp"));
    assert_eq!(st, FbStatus::Ok);
    unsafe {
        let info = fb_kumquat_info(c);
        assert_eq!((info.width, info.height, info.fps_num, info.fps_den, info.sample_rate, info.ports), (480, 272, 2997, 50, 48000, 1));
        let d = fb_kumquat_display(c);
        assert_eq!(
            (d.base_width, d.base_height, d.max_width, d.max_height, d.tv_par_num, d.tv_par_den, d.flags),
            (480, 272, 480, 272, 1, 1, 0)
        );
        let (mut w, mut h) = (0, 0);
        fb_kumquat_frame_size(c, &mut w, &mut h);
        assert_eq!((w, h), (480, 272));
        assert_eq!(fb_kumquat_sram_size(c), 0);
        assert_eq!(fb_kumquat_sram_write(c, null(), 0), FbStatus::ErrSave);
        assert!(!fb_kumquat_sram_dirty(c));
    }
    let fb = unsafe { fb_kumquat_framebuffer(c) };
    run(c, 60);
    assert_eq!(unsafe { fb_kumquat_framebuffer(c) }, fb, "the pointer never moves");
    let px = frame(c);
    assert!(px.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    if let Some(out) = std::env::var_os("KUMQUAT_FFI_DUMP") {
        std::fs::write(out, px).unwrap();
    }
    assert_eq!(fnv1a(px), HELLO_GOLDEN, "{:016x}", fnv1a(px));
    assert_eq!(string(|p, n| unsafe { fb_kumquat_game_id(c, p, n) }), HELLO_ID);
    assert_eq!(string(|p, n| unsafe { fb_kumquat_title(c, p, n) }), "Kumquat hello");
    unsafe { fb_kumquat_destroy(c) };
}

#[test]
fn not_an_executable_is_refused() {
    let (c, st) = create(b"not a psp executable at all");
    assert!(c.is_null());
    assert_eq!(st, FbStatus::ErrRom);
    // An encrypted PBP: hello's PBP with its executable replaced by a ~PSP header.
    let p = Pbp::parse(own("hello.pbp")).unwrap();
    let parts: Vec<&[u8]> =
        (0..8).map(|i| if i == pbp::DATA_PSP { b"~PSP\x00\x08\x01\x01encrypted".as_slice() } else { p.part(i) }).collect();
    let (c, st) = create(&build_pbp(&parts));
    assert!(c.is_null());
    assert_eq!(st, FbStatus::ErrRom);
}

/// A PBP from its eight parts.
fn build_pbp(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = b"\0PBP\x00\x00\x01\x00".to_vec();
    let mut off = 8 + 32;
    for p in parts {
        out.extend_from_slice(&(off as u32).to_le_bytes());
        off += p.len();
    }
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

#[test]
fn input_and_axes_survive_reset_and_state_load() {
    let (c, _) = create(&own("hello.pbp"));
    unsafe {
        fb_kumquat_set_input(c, 0, 0b10); // B: Cross
        fb_kumquat_set_input(c, 1, 0xFFF); // port 1 is ignored
        fb_kumquat_set_axes(c, 0, [-32768i16, 32767].as_ptr(), 2);
        let k = &machine(&*c).kernel;
        assert_eq!((k.buttons, k.analog), (0x4000, (0x00, 0xFF)));
        fb_kumquat_set_axes(c, 0, [0i16].as_ptr(), 1); // only LX
        assert_eq!(machine(&*c).kernel.analog, (0x80, 0xFF));
        let (mut buf, mut len) = (null_mut(), 0);
        assert_eq!(fb_kumquat_state_save(c, &mut buf, &mut len), FbStatus::Ok);
        assert_eq!(fb_kumquat_reset(c), FbStatus::Ok);
        assert_eq!((machine(&*c).kernel.buttons, machine(&*c).kernel.analog), (0x4000, (0x80, 0xFF)));
        assert_eq!(fb_kumquat_state_load(c, buf, len), FbStatus::Ok);
        assert_eq!((machine(&*c).kernel.buttons, machine(&*c).kernel.analog), (0x4000, (0x80, 0xFF)));
        fb_kumquat_buffer_free(buf, len);
        fb_kumquat_destroy(c);
    }
}

#[test]
fn states_round_trip_and_refuse_strangers() {
    let (c, _) = create(&own("hello.pbp"));
    run(c, 30);
    let (mut buf, mut len) = (null_mut(), 0);
    assert_eq!(unsafe { fb_kumquat_state_save(c, &mut buf, &mut len) }, FbStatus::Ok);
    let state = unsafe { std::slice::from_raw_parts(buf, len) }.to_vec();
    assert_eq!(&state[..4], b"KMQF");
    run(c, 30);
    let want = fnv1a(frame(c));
    assert_eq!(unsafe { fb_kumquat_state_load(c, state.as_ptr(), state.len()) }, FbStatus::Ok);
    run(c, 30);
    assert_eq!(fnv1a(frame(c)), want, "a state replays to the same frame");
    // Garbage, another version, another game's or build's identity: refused, nothing changes.
    let mut other = state.clone();
    other[4] ^= 1;
    let mut stranger = state.clone();
    stranger[12] ^= 1; // the identity's first byte
    for bad in [&b"garbage"[..], &state[..len / 2], &other, &stranger] {
        assert_eq!(unsafe { fb_kumquat_state_load(c, bad.as_ptr(), bad.len()) }, FbStatus::ErrState);
    }
    assert_eq!(fnv1a(frame(c)), want);
    unsafe {
        assert_eq!(fb_kumquat_state_load(c, null(), 0), FbStatus::ErrArg);
        assert_eq!(fb_kumquat_state_save(c, null_mut(), null_mut()), FbStatus::ErrArg);
        fb_kumquat_buffer_free(buf, len);
    }
    // The same game's state does not load into another (here: a disc built around the same
    // executable, so only the identity tells them apart).
    let m = Mem { data: hello_umd("ULUS99999"), fail_from: u64::MAX };
    let mut st = FbStatus::ErrPanic;
    let d = unsafe { fb_kumquat_create_disc(&file(&m), 1, &mut st) };
    assert_eq!(st, FbStatus::Ok);
    assert_eq!(unsafe { fb_kumquat_state_load(d, state.as_ptr(), state.len()) }, FbStatus::ErrState);
    unsafe {
        fb_kumquat_destroy(d);
        fb_kumquat_destroy(c);
    }
}

#[test]
fn audio_is_paced_at_48_khz() {
    let (c, _) = create(&own("hello.pbp"));
    let mut out = vec![0i16; 2 * 48_000];
    let mut got = 0;
    for _ in 0..120 {
        run(c, 1);
        got += unsafe { fb_kumquat_audio_read(c, out.as_mut_ptr(), 48_000) };
    }
    // 120 frames at 59.94 Hz = 2.002 s: 96096 frames, less the resampler's two-sample lag.
    let want = 120.0 * 48_000.0 * 50.0 / 2997.0;
    assert!((got as f64 - want).abs() < 8.0, "{got} vs {want}");
    unsafe { fb_kumquat_destroy(c) };
}

#[test]
fn discs_boot_from_iso_and_cso_through_callbacks() {
    let iso = hello_umd("ULUS99999");
    let cso = kumquat_core::image::cso::build(&iso, 0);
    for data in [iso, cso] {
        let m = Mem { data, fail_from: u64::MAX };
        let mut st = FbStatus::ErrPanic;
        let c = unsafe { fb_kumquat_create_disc(&file(&m), 1, &mut st) };
        assert_eq!(st, FbStatus::Ok);
        run(c, 60);
        assert_eq!(fnv1a(frame(c)), HELLO_GOLDEN, "the same picture as the PBP");
        assert_eq!(string(|p, n| unsafe { fb_kumquat_game_id(c, p, n) }), "ulus99999");
        assert_eq!(string(|p, n| unsafe { fb_kumquat_title(c, p, n) }), "Kumquat UMD");
        assert_eq!(unsafe { fb_kumquat_reset(c) }, FbStatus::Ok);
        run(c, 60);
        assert_eq!(fnv1a(frame(c)), HELLO_GOLDEN, "a reset reads the disc again");
        unsafe { fb_kumquat_destroy(c) };
    }
}

#[test]
fn bad_discs_are_refused_without_a_crash() {
    let mut st = FbStatus::Ok;
    // Not an image; an image whose reads fail; an encrypted-only one; a NULL read.
    let enc = iso9660::build(&[("PSP_GAME/SYSDIR/EBOOT.BIN", b"~PSP\x00\x08\x01\x01encrypted")]);
    for m in [
        Mem { data: vec![0; 64 << 10], fail_from: u64::MAX },
        Mem { data: hello_umd("ULUS99999"), fail_from: 0 },
        Mem { data: enc, fail_from: u64::MAX },
    ] {
        assert!(unsafe { fb_kumquat_create_disc(&file(&m), 1, &mut st) }.is_null());
        assert_eq!(st, FbStatus::ErrRom);
    }
    let m = Mem { data: hello_umd("ULUS99999"), fail_from: u64::MAX };
    let f = FbFile { read: None, ..file(&m) };
    assert!(unsafe { fb_kumquat_create_disc(&f, 1, &mut st) }.is_null());
    assert_eq!(st, FbStatus::ErrArg);
    // A disc that goes bad while the game runs: a disc error to the game, never a panic.
    let mut m = Mem { data: hello_umd("ULUS99999"), fail_from: u64::MAX };
    let c = unsafe { fb_kumquat_create_disc(&file(&m), 1, &mut st) };
    m.fail_from = 0;
    run(c, 10);
    assert_eq!(unsafe { fb_kumquat_reset(c) }, FbStatus::Ok);
    run(c, 10);
    unsafe { fb_kumquat_destroy(c) };
}

#[test]
fn probe_reads_without_booting() {
    let mut enc = true;
    let (mut id, mut title) = ([0 as c_char; 32], [0 as c_char; 64]);
    let m = Mem { data: hello_umd("ULUS99999"), fail_from: u64::MAX };
    assert_eq!(unsafe { fb_kumquat_probe(&file(&m), id.as_mut_ptr(), 32, title.as_mut_ptr(), 64, &mut enc) }, FbStatus::Ok);
    assert_eq!(unsafe { CStr::from_ptr(id.as_ptr()) }.to_str().unwrap(), "ulus99999");
    assert_eq!(unsafe { CStr::from_ptr(title.as_ptr()) }.to_str().unwrap(), "Kumquat UMD");
    assert!(!enc);
    let m = Mem { data: own("hello.pbp"), fail_from: u64::MAX };
    assert_eq!(unsafe { fb_kumquat_probe(&file(&m), id.as_mut_ptr(), 32, null_mut(), 0, null_mut()) }, FbStatus::Ok);
    assert_eq!(unsafe { CStr::from_ptr(id.as_ptr()) }.to_str().unwrap(), HELLO_ID);
    // An encrypted game still has a title; garbage does not.
    let sfo = Sfo { entries: vec![("TITLE".into(), Value::Str("Locked".into()))] }.build();
    let m = Mem {
        data: iso9660::build(&[("PSP_GAME/PARAM.SFO", &sfo), ("PSP_GAME/SYSDIR/EBOOT.BIN", b"~PSP\x00\x08\x01\x01encrypted")]),
        fail_from: u64::MAX,
    };
    assert_eq!(unsafe { fb_kumquat_probe(&file(&m), null_mut(), 0, title.as_mut_ptr(), 64, &mut enc) }, FbStatus::Ok);
    assert_eq!(unsafe { CStr::from_ptr(title.as_ptr()) }.to_str().unwrap(), "Locked");
    assert!(enc);
    let m = Mem { data: vec![1; 4096], fail_from: u64::MAX };
    assert_eq!(unsafe { fb_kumquat_probe(&file(&m), null_mut(), 0, null_mut(), 0, null_mut()) }, FbStatus::ErrRom);
    assert_eq!(unsafe { fb_kumquat_probe(null(), null_mut(), 0, null_mut(), 0, null_mut()) }, FbStatus::ErrArg);
}

/// Calls a kernel function on the core's machine with numeric arguments.
fn call(c: *mut FbCore, name: &str, args: &[u32]) -> u32 {
    let psp = unsafe { machine_mut(&mut *c) };
    psp.kernel.call(&mut psp.cpu, &mut psp.mem, name, args)
}

/// Calls a kernel function on the core's machine, a path first, as the game would.
fn poke(c: *mut FbCore, name: &str, path: &str, args: &[u32]) -> u32 {
    let psp = unsafe { machine_mut(&mut *c) };
    psp.mem.write_cstr(0x0890_0000, path, 0x400);
    let mut all = vec![0x0890_0000];
    all.extend_from_slice(args);
    psp.kernel.call(&mut psp.cpu, &mut psp.mem, name, &all)
}

#[test]
fn the_stick_is_a_power_on_setting_and_its_writes_never_go_back() {
    let (s1, s2) = (Stick::new("one"), Stick::new("two"));
    let (c, _) = create(&own("hello.pbp"));
    unsafe {
        let missing = CString::new(s1.0.join("missing").to_str().unwrap()).unwrap();
        assert_eq!(fb_kumquat_set_memstick(c, missing.as_ptr()), FbStatus::ErrArg);
        assert!(machine(&*c).kernel.io.ms_root.is_none(), "no stick by default; a bad folder changes nothing");
        assert_eq!(fb_kumquat_set_memstick(c, s1.c().as_ptr()), FbStatus::Ok);
        assert_eq!(machine(&*c).kernel.io.ms_root.as_deref(), Some(s1.0.as_path()), "before the first frame: at once");
    }
    run(c, 1);
    assert_eq!(poke(c, "sceIoMkdir", "ms0:/PSP", &[0o777]), 0);
    assert_eq!(unsafe { fb_kumquat_memstick_writes(c) }, 1);
    assert_eq!(poke(c, "sceIoMkdir", "ms0:/PSP", &[0o777]), 0x8001_0011, "a failure does not count");
    assert_eq!(unsafe { fb_kumquat_memstick_writes(c) }, 1);
    unsafe {
        assert_eq!(fb_kumquat_set_memstick(c, s2.c().as_ptr()), FbStatus::Ok);
        assert_eq!(machine(&*c).kernel.io.ms_root.as_deref(), Some(s1.0.as_path()), "after a frame: at the next reset");
        assert_eq!(fb_kumquat_memstick_writes(c), 1, "set_memstick never resets the count");
        assert_eq!(fb_kumquat_reset(c), FbStatus::Ok);
        assert_eq!(machine(&*c).kernel.io.ms_root.as_deref(), Some(s2.0.as_path()));
        assert_eq!(fb_kumquat_memstick_writes(c), 1, "nor does a reset");
    }
    assert_eq!(poke(c, "sceIoMkdir", "ms0:/psp", &[0o777]), 0);
    assert_eq!(unsafe { fb_kumquat_memstick_writes(c) }, 2);
    unsafe {
        assert_eq!(fb_kumquat_set_memstick(c, c"".as_ptr()), FbStatus::Ok);
        assert_eq!(fb_kumquat_reset(c), FbStatus::Ok);
        assert!(machine(&*c).kernel.io.ms_root.is_none(), "\"\" is no stick");
        assert_eq!(fb_kumquat_memstick_writes(c), 2);
        fb_kumquat_destroy(c);
    }
}

#[test]
fn open_stick_files_follow_the_folder_in_states() {
    let (s1, s2) = (Stick::new("state-a"), Stick::new("state-b"));
    let (c, _) = create(&own("hello.pbp"));
    unsafe { fb_kumquat_set_memstick(c, s1.c().as_ptr()) };
    run(c, 1);
    let fd = poke(c, "sceIoOpen", "ms0:/SAVE.BIN", &[0x0602, 0o777]); // write, create, truncate
    assert!(fd < 0x8000_0000, "{fd:#x}");
    let (mut buf, mut len) = (null_mut(), 0);
    assert_eq!(unsafe { fb_kumquat_state_save(c, &mut buf, &mut len) }, FbStatus::Ok);
    let state = unsafe { std::slice::from_raw_parts(buf, len) };
    let host = s1.0.to_str().unwrap().as_bytes();
    assert!(!state.windows(host.len()).any(|w| w == host), "no host path in a state");
    // The same file under another folder: the state follows the stick the core has now.
    std::fs::write(s2.0.join("save.bin"), b"").unwrap();
    unsafe {
        assert_eq!(fb_kumquat_set_memstick(c, s2.c().as_ptr()), FbStatus::Ok);
        assert_eq!(fb_kumquat_reset(c), FbStatus::Ok);
        assert_eq!(fb_kumquat_state_load(c, buf, len), FbStatus::Ok);
    }
    // A file that has gone: the load fails and changes nothing.
    std::fs::remove_file(s2.0.join("save.bin")).unwrap();
    run(c, 1);
    unsafe {
        assert_eq!(fb_kumquat_reset(c), FbStatus::Ok);
        let after_reset = fnv1a(frame(c));
        assert_eq!(fb_kumquat_state_load(c, buf, len), FbStatus::ErrState);
        assert_eq!(fnv1a(frame(c)), after_reset);
        fb_kumquat_buffer_free(buf, len);
        fb_kumquat_destroy(c);
    }
}

#[test]
fn a_live_stick_changed_from_outside() {
    let s = Stick::new("live");
    let (c, _) = create(&own("hello.pbp"));
    unsafe { fb_kumquat_set_memstick(c, s.c().as_ptr()) };
    run(c, 1);
    assert_eq!(poke(c, "sceIoMkdir", "ms0:/PSP", &[0o777]), 0);
    let fd = poke(c, "sceIoOpen", "ms0:/PSP/A.BIN", &[0x0602, 0o777]);
    for i in 0..10u8 {
        // Between frames, the app (or Files, or a sync) changes, adds and deletes files.
        std::fs::write(s.0.join("PSP").join("A.BIN"), [i; 16]).unwrap();
        std::fs::write(s.0.join("PSP").join(format!("NEW{i}.BIN")), [i]).unwrap();
        let _ = std::fs::remove_file(s.0.join("PSP").join(format!("NEW{}.BIN", i.wrapping_sub(1))));
        let _ = std::fs::remove_dir_all(s.0.join("GONE"));
        std::fs::create_dir_all(s.0.join("GONE")).unwrap();
        run(c, 1);
        // The game keeps writing through the handle it has.
        let w = call(c, "sceIoWrite", &[fd, 0x0891_0000, 16]);
        assert!(w == 16 || w & 0x8000_0000 != 0, "{w:#x}");
    }
    assert_eq!(unsafe { fb_kumquat_reset(c) }, FbStatus::Ok);
    // After the reset the game sees the folder as it is now.
    let fd = poke(c, "sceIoOpen", "ms0:/psp/new9.bin", &[0x0001, 0]);
    assert!(fd < 0x8000_0000, "{fd:#x}");
    assert_eq!(poke(c, "sceIoOpen", "ms0:/PSP/NEW0.BIN", &[0x0001, 0]), 0x8001_0002);
    // And nothing was written outside the folder.
    let parent = s.0.parent().unwrap();
    assert!(!parent.join("A.BIN").exists() && !parent.join("PSP").exists());
    unsafe { fb_kumquat_destroy(c) };
}

/// The own stick program (tests/roms/stick) through the ABI: a game's files and a save through
/// sceUtilitySavedata on the folder the app set, and the write count it makes.
#[test]
fn a_game_saves_to_the_stick_through_the_abi() {
    let s = Stick::new("game");
    let (c, st) = create(&own("stick.pbp"));
    assert_eq!(st, FbStatus::Ok);
    assert_eq!(unsafe { fb_kumquat_set_memstick(c, s.c().as_ptr()) }, FbStatus::Ok);
    for _ in 0..120 {
        run(c, 1);
        if machine(unsafe { &*c }).exit().is_some() {
            break;
        }
    }
    let tty = machine(unsafe { &*c }).tty();
    let line = tty.lines().find(|l| l.starts_with("stick: ")).unwrap_or_else(|| panic!("no summary\n{tty}"));
    let (n, m) = line["stick: ".len()..].trim_end_matches(" passed").split_once('/').unwrap();
    assert!(n == m && !tty.contains("FAIL"), "{tty}");
    // mkdir, create, write, remove, rmdir; the save's directory, DATA.BIN and PARAM.SFO.
    assert_eq!(unsafe { fb_kumquat_memstick_writes(c) }, 8);
    assert!(s.0.join("PSP/SAVEDATA/KQST00001SLOT0/PARAM.SFO").is_file());
    assert!(!s.0.join("KQTEST").exists());
    unsafe { fb_kumquat_destroy(c) };
}
