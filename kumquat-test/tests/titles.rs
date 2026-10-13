//! Commercial titles from `KUMQUAT_ROMS` (read only; skipped when unset). These check behaviour
//! (the title runs, calls nothing Kumquat lacks, and puts a picture up) rather than pinning frame
//! hashes: a hash is pinned only after a contact sheet is reviewed.

/// The M2 gate: Lumines boots through the HLE kernel to its first screen, the Ubisoft logo,
/// which is up by frame 300.
#[test]
fn lumines_reaches_its_first_screen() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Lumines - Puzzle Fusion (USA) (En,Ja).chd");
    // Only an unset KUMQUAT_ROMS skips: a missing (renamed) image must not pass the gate.
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let mut psp = kumquat_test::open(&path).unwrap();
    for _ in 0..300 {
        psp.run_frame();
        assert!(psp.exit().is_none(), "Lumines stopped: {:?}\n{}", psp.exit(), psp.tty());
    }
    assert!(psp.kernel.missing.is_empty(), "Lumines called functions Kumquat lacks: {:?}", psp.kernel.missing);
    assert!(psp.tty().contains("----Lumines Task Start----"), "{}", psp.tty());
    // The logo: a light emblem and lettering on black, a few percent of the screen.
    let pic = psp.picture();
    let lit = pic.as_chunks::<4>().0.iter().filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 192).count();
    let total = pic.len() / 4;
    assert!(lit * 100 > total * 3, "frame 300 is nearly black: {lit} of {total} pixels lit");
    assert!(lit * 100 < total * 60, "frame 300 is mostly lit, not the logo: {lit} of {total}");
}
