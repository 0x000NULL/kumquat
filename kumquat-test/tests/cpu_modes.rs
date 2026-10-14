//! The cached interpreter against the plain one, the reference (kumquat-core cpu/cache.rs), on
//! whole programs: two machines in lockstep, the frame compared every frame and the CPU state
//! every 60. The own programs always run; the titles from `KUMQUAT_ROMS` when it is set.

use kumquat_core::Psp;
use std::path::Path;

/// What must match between the two machines.
fn state(p: &Psp) -> impl PartialEq + std::fmt::Debug {
    let c = &p.cpu;
    (c.r, c.hi, c.lo, c.pc, c.next_pc, c.retired, c.fpu.f, c.fpu.fcr31, p.kernel.now)
}

/// Runs `path` for up to `frames` frames, plain and cached side by side, with the input script
/// `input` (tests/inputs) and an empty memory stick when `ms`.
fn lockstep(path: &Path, frames: u32, input: Option<&str>, ms: bool) {
    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
    let script = match input {
        Some(f) => kumquat_test::InputScript::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs").join(f)).unwrap(),
        None => kumquat_test::InputScript::default(),
    };
    let mut sticks = Vec::new();
    let mut m = [false, true].map(|cached| {
        let mut p = kumquat_test::open(path).unwrap();
        p.cpu.set_cached(cached);
        if ms {
            let dir = std::env::temp_dir().join(format!("kumquat-cpu-modes-{}-{name}-{cached}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            p.kernel.io.ms_root = Some(dir.clone());
            sticks.push(dir);
        }
        p
    });
    for f in 1..=frames {
        for p in &mut m {
            p.kernel.buttons = script.buttons(f - 1).unwrap();
            p.run_frame();
        }
        assert_eq!(kumquat_test::frame_hash(&m[0]), kumquat_test::frame_hash(&m[1]), "{name}: frame {f} differs");
        let end = m[0].exit().is_some() || m[1].exit().is_some();
        if f % 60 == 0 || end {
            assert_eq!(state(&m[0]), state(&m[1]), "{name}: CPU state at frame {f}");
        }
        if end {
            assert_eq!(format!("{:?}", m[0].exit()), format!("{:?}", m[1].exit()), "{name}: frame {f}");
            break;
        }
    }
    assert_eq!(m[0].tty(), m[1].tty(), "{name}: TTY");
    for dir in sticks {
        let _ = std::fs::remove_dir_all(dir);
    }
    // The cache did the work: most instructions ran inside blocks.
    let ran = m[1].cpu.blocks.as_ref().unwrap().ran;
    assert!(ran * 2 > m[1].cpu.retired, "{name}: {ran} of {} instructions in blocks", m[1].cpu.retired);
}

#[test]
fn own_programs_match_in_both_modes() {
    for name in ["hello", "cpu", "fpu", "vfpu", "kernel", "gu", "bench"] {
        lockstep(&kumquat_test::own_roms().join(format!("{name}.pbp")), 120, None, false);
    }
}

/// A title, when `KUMQUAT_ROMS` is set (the bench rows' runs: scripts/bench-m8.sh).
fn title(file: &str, frames: u32, input: &str, ms: bool) {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join(file);
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    lockstep(&path, frames, Some(input), ms);
}

#[test]
fn lumines_matches_in_both_modes() {
    title("Lumines - Puzzle Fusion (USA) (En,Ja).chd", 1100, "lumines.toml", false);
}

#[test]
fn patapon_matches_in_both_modes() {
    title("Patapon (USA).chd", 2400, "patapon.toml", false);
}

#[test]
fn ridge_racer_matches_in_both_modes() {
    title("Ridge Racer (USA) (En,Fr,De,Es,It).chd", 2000, "ridgeracer.toml", false);
}

#[test]
fn ratchet_matches_in_both_modes() {
    title("Ratchet & Clank - Size Matters (USA) (En,Fr,De,Es,It).chd", 2700, "ratchet.toml", true);
}
