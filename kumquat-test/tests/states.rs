//! M6 save states: a state taken mid-game and loaded back (into the same machine, and into a
//! freshly booted one, as after a restart) runs on to exactly the frames the original run shows.

use kumquat_test::InputScript;
use std::path::Path;

/// Boots `rom`, runs `before` frames under `script`, saves a state, runs `after` more frames
/// recording each frame's hash; then loads the state into the same machine and into a new one
/// and checks both replay those frames. With `ms`, both machines share a fresh memory stick (a
/// temporary directory), as a frontend keeps its stick across a restart.
fn round_trip(rom: &str, script: Option<&str>, before: u32, after: u32, ms: bool) {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join(rom);
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script = script.map(|s| InputScript::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs").join(s)).unwrap());
    let buttons = |f: u32| script.as_ref().map_or(0, |s| s.buttons(f).unwrap());
    let run = |psp: &mut kumquat_core::Psp, from: u32, n: u32| -> Vec<u64> {
        (from..from + n)
            .map(|f| {
                psp.kernel.buttons = buttons(f);
                psp.run_frame();
                kumquat_test::frame_hash(psp)
            })
            .collect()
    };
    let stick = ms.then(|| std::env::temp_dir().join(format!("kumquat-state-{}-{}", std::process::id(), before)));
    let open = || {
        let mut psp = kumquat_test::open(&path).unwrap();
        if let Some(stick) = &stick {
            std::fs::create_dir_all(stick).unwrap();
            psp.kernel.io.ms_root = Some(stick.clone());
        }
        psp
    };
    let mut psp = open();
    run(&mut psp, 0, before);
    let state = psp.save_state();
    let want = run(&mut psp, before, after);
    assert!(want.windows(2).any(|w| w[0] != w[1]), "the picture never changes after the state: a weak check");

    psp.load_state(&state).unwrap();
    assert_eq!(run(&mut psp, before, after), want, "{rom}: the same machine diverged after loading");

    let mut fresh = open();
    fresh.load_state(&state).unwrap();
    let replay = run(&mut fresh, before, after);
    if let Some(stick) = &stick {
        std::fs::remove_dir_all(stick).ok();
    }
    assert_eq!(replay, want, "{rom}: a new machine diverged after loading");
    assert!(fresh.exit().is_none() && fresh.kernel.missing.is_empty());
}

#[test]
fn lumines_state_round_trips() {
    round_trip("Lumines - Puzzle Fusion (USA) (En,Ja).chd", Some("lumines.toml"), 1600, 400, false);
}

#[test]
fn patapon_state_round_trips() {
    round_trip("Patapon (USA).chd", Some("patapon.toml"), 900, 1200, false);
}

/// The state is taken in Burnout's first race, after the profile is saved to the stick.
#[test]
fn burnout_state_round_trips() {
    round_trip("Burnout Legends (USA) (En,Fr,De,Es,It,Nl) (v1.00).chd", Some("burnout.toml"), 4000, 400, true);
}

#[test]
fn a_bad_state_leaves_the_machine_alone() {
    let mut psp = kumquat_core::Psp::new();
    assert!(psp.load_state(b"nope").is_err());
    let mut s = psp.save_state();
    s[4] = 99;
    assert!(psp.load_state(&s).unwrap_err().contains("version 99"));
    s[4] = kumquat_core::STATE_VERSION as u8;
    s.truncate(s.len() / 2);
    assert!(psp.load_state(&s).is_err());
}

/// The size and cost of a state, for the record (printed with --nocapture).
#[test]
fn state_size() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let mut psp = kumquat_test::open(&dir.join("Lumines - Puzzle Fusion (USA) (En,Ja).chd")).unwrap();
    for _ in 0..600 {
        psp.run_frame();
    }
    let t = std::time::Instant::now();
    let s = psp.save_state();
    let save = t.elapsed();
    let t = std::time::Instant::now();
    psp.load_state(&s).unwrap();
    eprintln!("state {} bytes, save {save:?}, load {:?}", s.len(), t.elapsed());
    assert!(s.len() < 48 << 20);
}
