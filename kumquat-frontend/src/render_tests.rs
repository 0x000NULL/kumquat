//! Review renders: `cargo test -p kumquat-frontend -- render` writes PNGs of every screen under
//! `target/ui-renders/` (never committed: a real game's picture is game art) to compare with the
//! mocks by eye, and checks that none is blank.
//!
//! The game window uses a real game when one is at hand: `KUMQUAT_ROM`, else Lumines from
//! `KUMQUAT_ROMS` (read only, nothing is written beside it); otherwise Kumquat's own GE test
//! program stands in.

#![cfg(test)]

use crate::config::{SCREEN_H, SCREEN_W};
use crate::glue::Console;
use crate::screens::game::{GameScreen, Mode, View};
use crate::settings::ScreenFit;
use crate::slots::SlotSet;
use crate::ui::{Canvas, Fonts};
use std::path::PathBuf;

pub fn out_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("target").join("ui-renders");
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A 240x136 BGR555 test picture: diagonal colour bands that differ by `seed`.
pub fn test_frame(seed: u16) -> Vec<u16> {
    (0..SCREEN_W * SCREEN_H)
        .map(|i| {
            let (x, y) = ((i % SCREEN_W) as u16, (i / SCREEN_W) as u16);
            let r = (x / 8 + seed * 7) & 0x1F;
            let g = (y / 5 + seed * 3) & 0x1F;
            let b = ((x + y) / 12 + seed * 11) & 0x1F;
            r | g << 5 | b << 10
        })
        .collect()
}

/// Write `cv` as `target/ui-renders/<name>.png` and check it is not blank (many colours, and
/// no colour covering nearly everything).
pub fn save_and_check(name: &str, cv: &Canvas) {
    let path = out_dir().join(format!("{name}.png"));
    cv.save_png(&path).unwrap();
    let (w, h) = (cv.width() as u32, cv.height() as u32);
    let mut counts = std::collections::HashMap::new();
    for y in (0..h).step_by(3) {
        for x in (0..w).step_by(3) {
            *counts.entry(cv.pixel(x, y)).or_insert(0usize) += 1;
        }
    }
    let total: usize = counts.values().sum();
    let top = counts.values().copied().max().unwrap_or(0);
    assert!(counts.len() > 8, "{name}: only {} colours", counts.len());
    assert!(top * 100 < total * 98, "{name}: one colour covers {top} of {total} samples");
    println!("wrote {}", path.display());
}

/// Lumines in KUMQUAT_ROMS, when it is there (the first image whose name starts with it).
pub fn lumines() -> Option<PathBuf> {
    let dir = kumquat_test::roms_dir()?;
    let mut hits: Vec<PathBuf> = std::fs::read_dir(&dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("Lumines")))
        .filter(|p| p.extension().is_some_and(|e| ["iso", "cso", "chd"].iter().any(|x| e.eq_ignore_ascii_case(x))))
        .collect();
    hits.sort();
    hits.into_iter().next()
}

/// The game to show: a real one when available, else the GE test program, run for `frames`.
pub fn sample_game(frames: u32) -> (Console, String) {
    let candidates: Vec<PathBuf> = std::env::var_os("KUMQUAT_ROM").map(PathBuf::from).into_iter().chain(lumines()).collect();
    for p in candidates {
        if let Ok(mut c) = Console::open(&p, None) {
            for _ in 0..frames {
                c.run_frame();
            }
            let title = c.title().unwrap_or_else(|| crate::app::game_title(&p));
            return (c, title);
        }
    }
    let dir = crate::glue::tests::temp_dir("sample-gu");
    let rom = dir.join("gu.pbp");
    std::fs::write(&rom, crate::glue::tests::GU).unwrap();
    let mut c = Console::open(&rom, None).unwrap();
    for _ in 0..frames.min(120) {
        c.run_frame();
    }
    (c, "GE test".to_string())
}

fn slots_with_two() -> SlotSet {
    let mut set = SlotSet { slots: vec![None; 8] };
    let now = std::time::SystemTime::now();
    for (n, seed, ago) in [(1u8, 0u16, 600u64), (2, 3, 3 * 86_400)] {
        set.set(crate::slots::SlotMeta {
            slot: n,
            path: PathBuf::from(format!("game.s{n}.state")),
            frame: 1000 * n as u64,
            saved_at: now - std::time::Duration::from_secs(ago),
            play_secs: 60,
            core_ver: crate::glue::STATE_VERSION,
            emulator: "test".into(),
            size: 1,
            frame_full: test_frame(seed),
            broken: None,
        });
    }
    set
}

/// The game window's faces, at the 1280x800 design size and the 960x640 minimum.
#[test]
fn render_game_window() {
    let (c, title) = sample_game(1200);
    let slots = slots_with_two();
    let mut s = GameScreen::new();
    let mut cv = Canvas::new(1280, 800, Fonts::new());
    let shots: [(&str, Mode, ScreenFit); 4] = [
        ("02-playing", Mode::Playing, ScreenFit::Integer),
        ("02-playing-fill", Mode::Playing, ScreenFit::Fill),
        ("02-paused", Mode::Paused, ScreenFit::Integer),
        ("02-resume", Mode::Resume, ScreenFit::Integer),
    ];
    let resume: Vec<u32> = crate::pixels::bgr555_frame_0rgb(&test_frame(9));
    for (name, mode, fit) in shots {
        s.mode = mode.clone();
        let (f, fw, fh) = c.frame();
        let (p, w, h) = if mode == Mode::Resume { (&resume[..], SCREEN_W, SCREEN_H) } else { (f, fw, fh) };
        let view = View {
            pic: p,
            pic_w: w,
            pic_h: h,
            game: &title,
            code: c.code(),
            fps: 59.94,
            slots: &slots,
            slot: 1,
            fast: false,
            ff_label: "2×",
            fit,
            fixed_scale: None,
            toast: None,
            fullscreen: false,
        };
        s.render(&mut cv, &view);
        save_and_check(name, &cv);
        if name == "02-paused" || name == "02-playing" {
            let mut small = Canvas::new(960, 640, Fonts::new());
            s.render(&mut small, &view);
            save_and_check(&format!("{name}-960"), &small);
        }
    }
}
