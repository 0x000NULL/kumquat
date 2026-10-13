//! Kumquat's own test programs (tests/roms, MIT, committed in tests/roms/bin): each is
//! self-checking and must print "<suite>: N/N passed" with no FAIL line, and the committed
//! builds must match their sources.

use std::path::Path;

fn check(name: &str, max_frames: u32) {
    let path = kumquat_test::own_roms().join(format!("{name}.pbp"));
    let (psp, s) = kumquat_test::run_test_program(&path, max_frames).unwrap();
    // A program may end with sceKernelExitGame; any other stop is a failure.
    let clean = matches!(psp.exit(), None | Some(kumquat_core::kernel::Exit::Game));
    assert!(clean, "{name}: stopped: {:?}\n{}", psp.exit(), psp.tty());
    let s = s.unwrap_or_else(|| panic!("{name}: no summary line\n{}", psp.tty()));
    assert!(s.all_passed(), "{name}: {}/{}\n{}", s.passed, s.total, psp.tty());
    assert!(psp.kernel.missing.is_empty(), "{name}: called functions Kumquat lacks: {:?}", psp.kernel.missing);
}

#[test]
fn hello() {
    check("hello", 10);
}

#[test]
fn cpu() {
    check("cpu", 10);
}

#[test]
fn fpu() {
    check("fpu", 10);
}

/// The M0 exit: hello.pbp's first TTY line arrives through an HLE sceIoWrite on stdout.
#[test]
fn hello_prints_through_sceiowrite() {
    let path = kumquat_test::own_roms().join("hello.pbp");
    let mut psp = kumquat_test::open(&path).unwrap();
    psp.kernel.trace = Some(Vec::new());
    for _ in 0..5 {
        psp.run_frame();
    }
    assert_eq!(psp.tty().lines().next(), Some("hello from kumquat"));
    let first_write = psp.kernel.trace.as_ref().unwrap().iter().find(|l| l.contains("sceIoWrite(")).cloned().unwrap();
    assert!(first_write.contains("sceIoWrite(0x1, "), "{first_write}");
    assert!(first_write.ends_with(&format!("= {:#x}", "hello from kumquat\n".len())), "{first_write}");
}

/// tests/roms/bin/MANIFEST lists the SHA-1 of every source and of every built program
/// (scripts/build-test-roms.sh). A stale build fails here: rebuild and commit bin/.
#[test]
fn own_roms_are_current() {
    let roms = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/roms");
    let manifest = std::fs::read_to_string(roms.join("bin/MANIFEST")).unwrap();
    let mut listed = Vec::new();
    for line in manifest.lines() {
        let (sha, file) = line.split_once("  ").unwrap();
        let bytes = std::fs::read(roms.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(
            sha1_smol::Sha1::from(&bytes).digest().to_string(),
            sha,
            "{file} changed: rebuild tests/roms (scripts/build-test-roms.sh)"
        );
        listed.push(file.to_string());
    }
    // Every source is listed.
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                if p.file_name().unwrap() != "bin" {
                    walk(&p, base, out);
                }
            } else if p.file_name().unwrap() != "expected.txt" {
                out.push(p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut sources = Vec::new();
    walk(&roms, &roms, &mut sources);
    for s in sources {
        assert!(listed.contains(&s), "{s} is not in tests/roms/bin/MANIFEST: rebuild tests/roms");
    }
}

/// bench's checksum, computed here the same way (it guards the speed workload's correctness).
#[test]
fn bench_checksum() {
    const N: usize = 16384;
    let mut buf: Vec<u32> = (0..N as u32).map(|i| i.wrapping_mul(2654435761)).collect();
    let mut h: u32 = 0x811C9DC5;
    for _ in 0..64 {
        for v in buf.iter_mut() {
            let mut x = v.wrapping_mul(1664525).wrapping_add(1013904223);
            x ^= h >> 7;
            *v = x;
            h = (h ^ x).wrapping_mul(16777619);
        }
        let n = buf.iter().flat_map(|w| w.to_le_bytes()).filter(|&b| b > 0x80).count() as u32;
        h = h.wrapping_add(n);
    }
    let mut f = 0.0f32;
    for i in 1..200000 {
        f += 1.0 / i as f32;
    }
    let want = format!("bench: checksum {h:08x} {:08x}", f.to_bits());
    let psp = kumquat_test::run(&kumquat_test::own_roms().join("bench.pbp"), 600).unwrap();
    assert!(psp.tty().contains(&want), "want {want}\ngot {}", psp.tty());
}

/// The M2 gate's own program: threads, semaphores, event flags, LwMutex, delays, callbacks,
/// vblank and its sub-interrupt handler, and a GE list with its finish callback.
#[test]
fn kernel() {
    check("kernel", 30);
}

/// The M3 gate's own program: five pages of GE features (tests/roms/gu), self-checked by pixel
/// readback where the answer is exact.
#[test]
fn gu() {
    check("gu", 120);
}

/// Each page of gu.pbp against its golden in tests/roms/gu/expected.txt ("page N <xxh3>"),
/// pinned only after the contact sheet is reviewed. KUMQUAT_PAGES_OUT=<dir> writes
/// the pages as gu-N.png for that review.
#[test]
fn gu_pages() {
    let path = kumquat_test::own_roms().join("gu.pbp");
    let (psp, pages) = kumquat_test::capture_pages(&path, "gu", 2, 120).unwrap();
    assert_eq!(
        pages.len(),
        5,
        "gu showed {} pages
{}",
        pages.len(),
        psp.tty()
    );
    if let Some(dir) = std::env::var_os("KUMQUAT_PAGES_OUT") {
        for p in &pages {
            kumquat_test::write_rgba_png(&p.rgba, &Path::new(&dir).join(format!("gu-{}.png", p.number))).unwrap();
        }
    }
    let got: Vec<String> = pages.iter().map(|p| format!("page {} {:016x}", p.number, p.hash)).collect();
    let expected = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/roms/gu/expected.txt");
    match std::fs::read_to_string(&expected) {
        Ok(want) => assert_eq!(got, want.lines().map(str::to_string).collect::<Vec<_>>(), "gu pages differ from the goldens"),
        // Not pinned yet: every page must at least differ from the others.
        Err(_) => {
            let mut hashes: Vec<u64> = pages.iter().map(|p| p.hash).collect();
            hashes.dedup();
            assert_eq!(hashes.len(), 5, "{got:?}");
            eprintln!(
                "gu goldens not pinned yet:
{}",
                got.join(
                    "
"
                )
            );
        }
    }
}
