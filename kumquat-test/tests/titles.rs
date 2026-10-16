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

/// M5: Lumines' menu music (SAS voices) is audible. Behaviour only: with tests/inputs/lumines.toml
/// the log-in screens and main menu have music by frames 1700-1900, not clipped flat.
#[test]
fn lumines_menu_music_plays() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Lumines - Puzzle Fusion (USA) (En,Ja).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/lumines.toml")).unwrap();
    let mut psp = kumquat_test::open(&path).unwrap();
    let mut sound = Vec::new();
    for f in 1..=1900 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
        let now = psp.kernel.now;
        let s = psp.kernel.audio.drain(now);
        if f > 1700 {
            sound.extend(s);
        }
    }
    let rms = (sound.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / sound.len().max(1) as f64).sqrt();
    let clipped = sound.iter().filter(|&&s| s == i16::MAX || s == i16::MIN).count();
    assert!(rms > 1000.0, "menus nearly silent: rms {rms:.0} over {} samples", sound.len());
    assert!(clipped * 1000 < sound.len(), "{clipped} of {} samples clipped", sound.len());
}

/// M5: Ridge Racer's intro movie decodes (AVC, feature `avc`): with tests/inputs/ridgeracer.toml
/// the "NAMCO presents" card is on screen at frame 1600, and no access unit failed to decode.
#[test]
fn ridge_racer_intro_movie_decodes() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Ridge Racer (USA) (En,Fr,De,Es,It).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/ridgeracer.toml")).unwrap();
    let mut psp = kumquat_test::open(&path).unwrap();
    for f in 1..=1600 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
    }
    let decoders: Vec<_> = psp.kernel.mpeg.handles.values().map(|h| h.avc.errors).collect();
    assert!(!decoders.is_empty(), "no movie open at frame 1600");
    assert!(decoders.iter().all(|&e| e == 0), "decode errors: {decoders:?}");
    let pic = psp.picture();
    let lit = pic.as_chunks::<4>().0.iter().filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 96).count();
    assert!(lit * 100 > pic.len() / 4 * 5, "frame 1600 is nearly black: {lit} pixels lit");
}

/// Crisis Core's movies turn the loop filter off and end many slices in skipped macroblocks; the
/// decoder left the last such span unreconstructed (vendor/README.md), a green bar (YCbCr all
/// zero) along the bottom macroblock row. No frame of the first 1000 shows it.
#[test]
fn crisis_core_movie_has_no_green_bar() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Crisis Core - Final Fantasy VII (USA).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let mut psp = kumquat_test::open(&path).unwrap();
    let mut green = Vec::new();
    for f in 1..=1000 {
        psp.run_frame();
        let pic = psp.picture();
        let px = pic.as_chunks::<4>().0;
        let w = px.len() / 272;
        // The middle of the bottom row: the green of Y = Cb = Cr = 0 is (0, 135, 0).
        let p = px[271 * w + w / 2];
        if p[1] > 100 && p[0] < 40 && p[2] < 40 {
            green.push(f);
        }
    }
    assert!(green.is_empty(), "a green bottom row on {} frames, from frame {:?}", green.len(), green.first());
}

/// M5: Patapon's music (an ATRAC3 stream, codec/atrac3.rs) decodes and is heard. Behaviour only:
/// with tests/inputs/patapon.toml the stream plays by frames 1800-2400 with no frame failing to
/// decode, and the mix is loud (no SAS voice plays in that window: it is the music alone).
#[test]
fn patapon_atrac3_music_plays() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Patapon (USA).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/patapon.toml")).unwrap();
    let mut psp = kumquat_test::open(&path).unwrap();
    let mut sound = Vec::new();
    for f in 1..=2400 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
        let now = psp.kernel.now;
        let s = psp.kernel.audio.drain(now);
        if f > 1800 {
            sound.extend(s);
        }
    }
    let streams: Vec<_> = psp.kernel.atrac.iter().flatten().filter(|a| a.dec.is_some()).collect();
    assert!(!streams.is_empty(), "no ATRAC3 stream open at frame 2400");
    assert!(
        streams.iter().all(|a| a.errors == 0 && a.frame.is_some()),
        "decode failed or never ran: {:?}",
        streams.iter().map(|a| (a.errors, a.frame.as_ref().map(|f| f.0))).collect::<Vec<_>>()
    );
    let rms = (sound.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / sound.len().max(1) as f64).sqrt();
    eprintln!("patapon rms {rms:.0}");
    let clipped = sound.iter().filter(|&&s| s == i16::MAX || s == i16::MIN).count();
    assert!(rms > 1000.0, "music nearly silent: rms {rms:.0} over {} samples", sound.len());
    assert!(clipped * 1000 < sound.len(), "{clipped} of {} samples clipped", sound.len());
}

/// M5: Ridge Racer's menu music (an ATRAC3plus stream, codec/atrac3plus.rs, mono, played as
/// stereo) decodes and is heard. Behaviour only: with tests/inputs/ridgeracer.toml the stream
/// plays by frames 600-1000 with no frame failing to decode, and the mix is well above the SAS
/// voices alone there (RMS about 800).
#[test]
fn ridge_racer_atrac3plus_music_plays() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Ridge Racer (USA) (En,Fr,De,Es,It).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/ridgeracer.toml")).unwrap();
    let mut psp = kumquat_test::open(&path).unwrap();
    let mut sound = Vec::new();
    for f in 1..=1000 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
        let now = psp.kernel.now;
        let s = psp.kernel.audio.drain(now);
        if f > 600 {
            sound.extend(s);
        }
    }
    let streams: Vec<_> = psp.kernel.atrac.iter().flatten().filter(|a| a.dec.is_some()).collect();
    assert!(!streams.is_empty(), "no ATRAC3plus stream open at frame 1000");
    assert!(
        streams.iter().all(|a| a.errors == 0 && a.frame.is_some()),
        "decode failed or never ran: {:?}",
        streams.iter().map(|a| (a.errors, a.frame.as_ref().map(|f| f.0))).collect::<Vec<_>>()
    );
    let rms = (sound.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / sound.len().max(1) as f64).sqrt();
    eprintln!("ridge rms {rms:.0}");
    let clipped = sound.iter().filter(|&&s| s == i16::MAX || s == i16::MIN).count();
    assert!(rms > 1500.0, "music missing: rms {rms:.0} over {} samples", sound.len());
    assert!(clipped * 1000 < sound.len(), "{clipped} of {} samples clipped", sound.len());
}

/// M5: Ridge Racer's intro movie has its sound (PSMF ATRAC3plus, sceMpegAtracDecode). Behaviour
/// only: with tests/inputs/ridgeracer.toml frames 1330-1600 (the movie) are loud, where the
/// SAS voices alone are near silent, and no sound unit failed to decode.
#[test]
fn ridge_racer_movie_audio_plays() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Ridge Racer (USA) (En,Fr,De,Es,It).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/ridgeracer.toml")).unwrap();
    let mut psp = kumquat_test::open(&path).unwrap();
    let mut sound = Vec::new();
    for f in 1..=1600 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
        let now = psp.kernel.now;
        let s = psp.kernel.audio.drain(now);
        if f > 1330 {
            sound.extend(s);
        }
    }
    let errors: Vec<_> = psp.kernel.mpeg.handles.values().map(|h| h.atrac_errors).collect();
    assert!(!errors.is_empty(), "no movie open at frame 1600");
    assert!(errors.iter().all(|&e| e == 0), "sound units failed: {errors:?}");
    let rms = (sound.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / sound.len().max(1) as f64).sqrt();
    eprintln!("movie rms {rms:.0}");
    let clipped = sound.iter().filter(|&&s| s == i16::MAX || s == i16::MIN).count();
    assert!(rms > 1000.0, "movie nearly silent: rms {rms:.0} over {} samples", sound.len());
    assert!(clipped * 1000 < sound.len(), "{clipped} of {} samples clipped", sound.len());
}

/// M5: Ratchet & Clank's movies carry seven audio streams (sub-ids 0-6, its languages); the one
/// sceMpegRegistStream chose (0) decodes without a failed unit, and the second movie (frames
/// 1050-1500 with tests/inputs/ratchet.toml) is heard.
#[test]
fn ratchet_movie_plays_its_registered_audio_stream() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Ratchet & Clank - Size Matters (USA) (En,Fr,De,Es,It).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/ratchet.toml")).unwrap();
    let mut psp = kumquat_test::open(&path).unwrap();
    let ms = std::env::temp_dir().join(format!("kumquat-ratchet-movie-{}", std::process::id()));
    std::fs::create_dir_all(&ms).unwrap();
    psp.kernel.io.ms_root = Some(ms.clone());
    let mut sound = Vec::new();
    let (mut errors, mut resyncs) = (0, 0);
    for f in 1..=1500 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
        let now = psp.kernel.now;
        let s = psp.kernel.audio.drain(now);
        if f > 1050 {
            sound.extend(s);
        }
        errors = errors.max(psp.kernel.mpeg.handles.values().map(|h| h.atrac_errors).max().unwrap_or(0));
        resyncs = resyncs.max(psp.kernel.mpeg.rings.values().map(|r| r.a_resyncs).max().unwrap_or(0));
    }
    std::fs::remove_dir_all(&ms).ok();
    assert_eq!(errors, 0, "sound units failed to decode");
    assert_eq!(resyncs, 0, "the sound units fell behind the audio clock (another stream's bytes?)");
    let rms = (sound.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / sound.len().max(1) as f64).sqrt();
    eprintln!("ratchet movie rms {rms:.0}");
    assert!(rms > 1000.0, "movie nearly silent: rms {rms:.0} over {} samples", sound.len());
}

/// M6: Ridge Racer's driver profile. With a fresh memory stick, NEW GAME opens the OSK; the
/// game's second (refused) OSK setup clears the fields, so the name and result are written when
/// the game shuts the keyboard down. Then the game saves the profile to the stick and goes on to
/// World Tours (before, it faded back to the title with no save).
#[test]
fn ridge_racer_driver_profile_saves() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Ridge Racer (USA) (En,Fr,De,Es,It).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/ridgeracer-profile.toml"))
            .unwrap();
    let mut psp = kumquat_test::open(&path).unwrap();
    let ms = std::env::temp_dir().join(format!("kumquat-ridge-profile-{}", std::process::id()));
    std::fs::create_dir_all(&ms).unwrap();
    psp.kernel.io.ms_root = Some(ms.clone());
    for f in 1..=3000 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
    }
    let save = ms.join("PSP/SAVEDATA/ULUS10001000");
    let saved = ["PARAM.SFO", "DATA.BIN"].map(|n| save.join(n).is_file());
    std::fs::remove_dir_all(&ms).ok();
    assert!(psp.exit().is_none(), "Ridge Racer stopped: {:?}", psp.exit());
    assert!(psp.kernel.missing.is_empty(), "missing NIDs: {:?}", psp.kernel.missing);
    assert_eq!(saved, [true, true], "no driver profile saved (PARAM.SFO, DATA.BIN) in {}", save.display());
}

/// M6 exit: Lumines' log-in character survives a restart. The game saves only once mscmhc0:'s
/// state devctl (0x02025801) says the stick is ready. On a fresh stick, creating the character
/// writes ULUS10002LUMINES. A second boot on that stick loads it, and one press at the title goes
/// straight to the main menu, while the same press on an empty stick asks for a name.
#[test]
fn lumines_save_survives_a_restart() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Lumines - Puzzle Fusion (USA) (En,Ja).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/lumines.toml")).unwrap();
    let tmp = std::env::temp_dir().join(format!("kumquat-lumines-save-{}", std::process::id()));
    let (ms, empty) = (tmp.join("saved"), tmp.join("empty"));
    std::fs::create_dir_all(&ms).unwrap();
    std::fs::create_dir_all(&empty).unwrap();

    let mut psp = kumquat_test::open(&path).unwrap();
    psp.kernel.io.ms_root = Some(ms.clone());
    for f in 1..=2400 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
    }
    let save = ms.join("PSP/SAVEDATA/ULUS10002LUMINES");
    let saved = ["PARAM.SFO", "DATA.BIN"].map(|n| save.join(n).is_file());

    // The second boot: CROSS at the title only.
    let cross = kumquat_test::button_bit("CROSS").unwrap();
    let boot = |stick: &std::path::Path| {
        let mut psp = kumquat_test::open(&path).unwrap();
        psp.kernel.io.ms_root = Some(stick.to_path_buf());
        psp.kernel.trace = Some(Vec::new());
        for f in 1..=1500 {
            psp.kernel.buttons = if (1150..1154).contains(&f) { cross } else { 0 };
            psp.run_frame();
        }
        let loaded = psp.kernel.trace.take().unwrap().iter().any(|l| l.contains("savedata mode 0 ULUS10002LUMINES: 0x0"));
        (psp, loaded)
    };
    let (again, loaded) = boot(&ms);
    let (fresh, fresh_loaded) = boot(&empty);
    std::fs::remove_dir_all(&tmp).ok();
    assert!(psp.exit().is_none() && again.exit().is_none(), "Lumines stopped");
    assert!(psp.kernel.missing.is_empty(), "missing NIDs: {:?}", psp.kernel.missing);
    assert_eq!(saved, [true, true], "no save (PARAM.SFO, DATA.BIN) in {}", save.display());
    assert!(loaded, "the second boot did not load the save");
    assert!(!fresh_loaded, "an empty stick loaded a save");
    assert_ne!(
        kumquat_test::frame_hash(&again),
        kumquat_test::frame_hash(&fresh),
        "the saved stick shows the same screen as an empty one (the log-in screen)"
    );
}

/// M6: Patapon's NEW GAME with a memory stick plays the intro movie. It needs message pipes,
/// scePsmf (the movie header's stream table) and sceMpeg's YCbCr decode and Csc. Before these,
/// the game sat on the title. Behaviour only: by frame 3000 the movie has drawn many frames
/// through sceMpegAvcCsc, and the picture is a movie frame, not the title's 32 colours.
#[test]
fn patapon_new_game_plays_the_intro_movie() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Patapon (USA).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/patapon-newgame.toml"))
            .unwrap();
    let ms = std::env::temp_dir().join(format!("kumquat-patapon-newgame-{}", std::process::id()));
    std::fs::create_dir_all(&ms).unwrap();
    let mut psp = kumquat_test::open(&path).unwrap();
    psp.kernel.io.ms_root = Some(ms.clone());
    psp.kernel.trace = Some(Vec::new());
    for f in 1..=3000 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
        if f % 100 == 0 {
            // Keep only the movie conversions; the full trace is large.
            psp.kernel.trace.as_mut().unwrap().retain(|l| l.contains("sceMpegAvcCsc("));
        }
    }
    std::fs::remove_dir_all(&ms).ok();
    let csc = psp.kernel.trace.take().unwrap().iter().filter(|l| l.contains("sceMpegAvcCsc(") && l.ends_with("= 0x0")).count();
    let pic = psp.picture();
    let colours: std::collections::HashSet<&[u8]> = pic.chunks_exact(4).collect();
    assert!(psp.exit().is_none(), "Patapon stopped: {:?}", psp.exit());
    assert!(psp.kernel.missing.is_empty(), "missing NIDs: {:?}", psp.kernel.missing);
    assert!(csc > 300, "only {csc} movie frames converted");
    assert!(colours.len() > 200, "frame 3000 has {} colours: not a movie frame", colours.len());
}

/// Post-1.0: Patapon's in-game save (deferred from M6 behind the pact screen). With
/// tests/inputs/patapon-ingame.toml on a fresh stick the game plays its first mission, takes the
/// name, and saves from the obelisk ("Save the adventure?" Yes) to UCUS98711_DATA01. A second
/// boot that picks CONTINUE loads it (savedata mode 4) into Patapolis; an empty stick loads
/// nothing and shows another screen.
#[test]
fn patapon_save_survives_a_restart() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Patapon (USA).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/patapon-ingame.toml"))
            .unwrap();
    let tmp = std::env::temp_dir().join(format!("kumquat-patapon-save-{}", std::process::id()));
    let (ms, empty) = (tmp.join("saved"), tmp.join("empty"));
    std::fs::create_dir_all(&ms).unwrap();
    std::fs::create_dir_all(&empty).unwrap();

    let mut psp = kumquat_test::open(&path).unwrap();
    psp.kernel.io.ms_root = Some(ms.clone());
    for f in 1..=25600 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
    }
    let save = ms.join("PSP/SAVEDATA/UCUS98711_DATA01");
    let saved = ["PARAM.SFO", "SECURE.BIN", "ICON0.PNG"].map(|n| save.join(n).is_file());

    // The second boot: CROSS at the title (CONTINUE is selected), then at PUSH ANY BUTTON.
    let cross = kumquat_test::button_bit("CROSS").unwrap();
    let boot = |stick: &std::path::Path| {
        let mut psp = kumquat_test::open(&path).unwrap();
        psp.kernel.io.ms_root = Some(stick.to_path_buf());
        psp.kernel.trace = Some(Vec::new());
        let mut loaded = false;
        for f in 1..=2400 {
            psp.kernel.buttons = if (1300..1304).contains(&f) || (1600..1604).contains(&f) { cross } else { 0 };
            psp.run_frame();
            if f % 100 == 0 {
                // The full trace is large; keep only whether the save was loaded.
                let t = psp.kernel.trace.as_mut().unwrap();
                loaded |= t.iter().any(|l| l.contains("savedata mode 4 UCUS98711_DATA01: 0x0"));
                t.clear();
            }
        }
        (psp, loaded)
    };
    let (again, loaded) = boot(&ms);
    let (fresh, fresh_loaded) = boot(&empty);
    std::fs::remove_dir_all(&tmp).ok();
    assert!(psp.exit().is_none() && again.exit().is_none(), "Patapon stopped");
    assert!(psp.kernel.missing.is_empty(), "missing NIDs: {:?}", psp.kernel.missing);
    assert_eq!(saved, [true, true, true], "no save (PARAM.SFO, SECURE.BIN, ICON0.PNG) in {}", save.display());
    assert!(loaded, "the second boot did not load the save");
    assert!(!fresh_loaded, "an empty stick loaded a save");
    assert_ne!(
        kumquat_test::frame_hash(&again),
        kumquat_test::frame_hash(&fresh),
        "the saved stick shows the same screen as an empty one"
    );
}

/// M6 side thread: Ratchet & Clank reaches the Pokitaru beach with Ratchet on it. The game
/// unloads its front-end module before the level and sizes the level's heap from what is then
/// free; sceKernelUnloadModule kept the module's 2.8 MB, the HUD's buffer came back NULL, and a
/// level display list was left with BASE 0, CALL 0 (and a fault at frame ~3140). Now no list
/// fetches from unmapped memory and the game runs on.
#[test]
fn ratchet_reaches_the_beach() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Ratchet & Clank - Size Matters (USA) (En,Fr,De,Es,It).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/ratchet-beach.toml"))
            .unwrap();
    let ms = std::env::temp_dir().join(format!("kumquat-ratchet-beach-{}", std::process::id()));
    std::fs::create_dir_all(&ms).unwrap();
    let mut psp = kumquat_test::open(&path).unwrap();
    psp.kernel.io.ms_root = Some(ms.clone());
    for f in 1..=3400 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
    }
    std::fs::remove_dir_all(&ms).ok();
    assert!(psp.exit().is_none(), "Ratchet stopped: {:?}", psp.exit());
    assert!(psp.kernel.missing.is_empty(), "missing NIDs: {:?}", psp.kernel.missing);
    assert_eq!(psp.kernel.ge.unmapped_returns, 0, "a display list called into unmapped memory");
}

/// M8 exit (Burnout Legends, replacing Patapon): the profile survives a restart. On a fresh stick,
/// tests/inputs/burnout.toml makes a new profile and saves it to ULUS10025SAVE000. A second boot
/// on that stick, START then X at the title, loads it (savedata mode 4) and goes on to the menus,
/// while the same presses on an empty stick find no save and show another screen.
#[test]
fn burnout_profile_survives_a_restart() {
    let Some(dir) = kumquat_test::roms_dir() else { return };
    let path = dir.join("Burnout Legends (USA) (En,Fr,De,Es,It,Nl) (v1.00).chd");
    assert!(path.exists(), "KUMQUAT_ROMS is set but {} is missing", path.display());
    let script =
        kumquat_test::InputScript::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/inputs/burnout.toml")).unwrap();
    let tmp = std::env::temp_dir().join(format!("kumquat-burnout-save-{}", std::process::id()));
    let (ms, empty) = (tmp.join("saved"), tmp.join("empty"));
    std::fs::create_dir_all(&ms).unwrap();
    std::fs::create_dir_all(&empty).unwrap();

    let mut psp = kumquat_test::open(&path).unwrap();
    psp.kernel.io.ms_root = Some(ms.clone());
    for f in 1..=2600 {
        psp.kernel.buttons = script.buttons(f - 1).unwrap();
        psp.run_frame();
    }
    let save = ms.join("PSP/SAVEDATA/ULUS10025SAVE000");
    let saved = ["PARAM.SFO", "DATA.BIN"].map(|n| save.join(n).is_file());

    // The second boot: START at the title, then X.
    let (start, cross) = (kumquat_test::button_bit("START").unwrap(), kumquat_test::button_bit("CROSS").unwrap());
    let boot = |stick: &std::path::Path| {
        let mut psp = kumquat_test::open(&path).unwrap();
        psp.kernel.io.ms_root = Some(stick.to_path_buf());
        psp.kernel.trace = Some(Vec::new());
        for f in 1..=2300 {
            psp.kernel.buttons = match f {
                1851..=1854 => start,
                2001..=2004 => cross,
                _ => 0,
            };
            psp.run_frame();
            if f % 100 == 0 {
                psp.kernel.trace.as_mut().unwrap().retain(|l| l.contains("savedata mode"));
            }
        }
        let loaded = psp.kernel.trace.take().unwrap().iter().any(|l| l.contains("savedata mode 4 ULUS10025SAVE000: 0x0"));
        (psp, loaded)
    };
    let (again, loaded) = boot(&ms);
    let (fresh, fresh_loaded) = boot(&empty);
    std::fs::remove_dir_all(&tmp).ok();
    assert!(psp.exit().is_none() && again.exit().is_none(), "Burnout stopped");
    assert!(psp.kernel.missing.is_empty(), "missing NIDs: {:?}", psp.kernel.missing);
    assert_eq!(saved, [true, true], "no profile saved (PARAM.SFO, DATA.BIN) in {}", save.display());
    assert!(loaded, "the second boot did not load the profile");
    assert!(!fresh_loaded, "an empty stick loaded a profile");
    assert_ne!(kumquat_test::frame_hash(&again), kumquat_test::frame_hash(&fresh), "the saved stick shows the same screen as an empty one");
}
