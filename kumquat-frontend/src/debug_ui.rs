//! Hotkeys and the debug actions behind them (register dump, screenshot, title bar text).

use crate::glue::Console;
use anyhow::Result;
use minifb::Key;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hotkey {
    /// Esc (or Pause): open/close the pause panel (pauses the game)
    Pause,
    /// N (while paused)
    FrameStep,
    /// F10
    DumpIo,
    /// F12
    Screenshot,
    /// F5: save the current slot
    SaveState,
    /// F7: load the current slot
    LoadState,
    /// F2: the save states screen
    SaveStates,
    /// F4: power-cycle (the memory stick stays)
    Reset,
    /// Backspace, held: play backwards through the last seconds (Settings › Rewind)
    Rewind,
    /// F11: full screen on and off
    FullScreen,
}

/// Default hotkeys; `HotkeyMap` carries the live (rebindable) copy.
pub const HOTKEYS: &[(Key, Hotkey)] = &[
    (Key::Escape, Hotkey::Pause),
    (Key::Pause, Hotkey::Pause),
    (Key::N, Hotkey::FrameStep),
    (Key::F10, Hotkey::DumpIo),
    (Key::F12, Hotkey::Screenshot),
    (Key::F5, Hotkey::SaveState),
    (Key::F7, Hotkey::LoadState),
    (Key::F2, Hotkey::SaveStates),
    (Key::F4, Hotkey::Reset),
    (Key::Backspace, Hotkey::Rewind),
    (Key::F11, Hotkey::FullScreen),
];

/// Live hotkey bindings (Settings can change them).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeyMap {
    pub keys: Vec<(Key, Hotkey)>,
    /// Fast-forward on and off (a toggle).
    pub fast_forward: Key,
}

impl Default for HotkeyMap {
    fn default() -> Self {
        HotkeyMap { keys: HOTKEYS.to_vec(), fast_forward: Key::Tab }
    }
}

impl HotkeyMap {
    /// Hotkeys among this frame's edge-triggered key presses.
    pub fn pressed(&self, input: &crate::ui::input::UiInput) -> Vec<Hotkey> {
        let mut out: Vec<Hotkey> = Vec::new();
        for (k, h) in &self.keys {
            if input.pressed(*k) && !out.contains(h) {
                out.push(*h);
            }
        }
        out
    }

    /// The first key bound to `h` (for keycaps).
    pub fn key_for(&self, h: Hotkey) -> Option<Key> {
        self.keys.iter().find(|(_, x)| *x == h).map(|(k, _)| *k)
    }
}

/// F10: print the CPU's place, the kernel's clock and threads, and what the GE has drawn.
pub fn dump_io(c: &Console) {
    let p = &c.psp;
    let k = &p.kernel;
    println!("--- frame {} ({} us) ---", k.vblanks, k.now / 1_000_000);
    println!("pc {:08X} ra {:08X} sp {:08X} | instructions {}", p.cpu.pc, p.cpu.r[31], p.cpu.r[29], p.cpu.retired);
    println!("thread {:?} | cpu {} MHz | GE pixels {} prims {}", k.threads.current, k.cpu_mhz, k.ge.pixels, k.ge.prims);
    if !k.missing.is_empty() {
        println!("missing NIDs: {:?}", k.missing);
    }
    if let Some(e) = p.exit() {
        println!("stopped: {e:?}");
    }
}

/// `<dir>/<image stem>-<frame>.png`: screenshots go to the frontend's own folder, never beside
/// the image (a dump folder may be read only).
pub fn screenshot_path(dir: &Path, rom: &Path, frame: u64) -> PathBuf {
    let stem = rom.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "psp".into());
    dir.join(format!("{stem}-{frame}.png"))
}

/// F12: write the frame as the console shows it, 480x272, as PNG into `dir`. Returns the path
/// written.
pub fn screenshot(c: &Console, dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = screenshot_path(dir, &c.image, c.frame_count());
    let (f, w, h) = c.frame();
    let rgb: Vec<u8> = f.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    std::fs::write(&path, crate::slots::encode_png(w, h, &rgb)?)?;
    Ok(path)
}

/// Everything the title bar shows.
pub struct TitleInfo<'a> {
    pub game: &'a str,
    pub fps: f64,
    pub paused: bool,
    pub fast_forward: bool,
}

/// `Kumquat · <game>` with the state while it is not plain play.
pub fn format_title(t: &TitleInfo) -> String {
    let mut s = format!("{} · {}", crate::config::APP_NAME, t.game);
    if t.paused {
        s.push_str(" · paused");
    } else if t.fast_forward {
        s.push_str(&format!(" · fast forward {:.0} fps", t.fps));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshots_go_to_their_own_folder() {
        let p = screenshot_path(Path::new("D:/shots"), Path::new("C:/Games/Lumines (USA).iso"), 1234);
        assert_eq!(p, PathBuf::from("D:/shots/Lumines (USA)-1234.png"));
    }

    #[test]
    fn a_screenshot_is_the_whole_frame() {
        let mut c = crate::glue::tests::console();
        c.run_frame();
        let dir = crate::glue::tests::temp_dir("shot");
        let p = screenshot(&c, &dir).unwrap();
        let pic = crate::library::capture::read_png(&p).unwrap();
        assert_eq!((pic.w, pic.h), (480, 272));
        dump_io(&c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn title_text() {
        let t = TitleInfo { game: "Hello", fps: 59.9, paused: false, fast_forward: false };
        assert_eq!(format_title(&t), "Kumquat · Hello");
        let t = TitleInfo { game: "X", fps: 119.9, paused: false, fast_forward: true };
        assert_eq!(format_title(&t), "Kumquat · X · fast forward 120 fps");
        let t = TitleInfo { game: "X", fps: 0.0, paused: true, fast_forward: true };
        assert_eq!(format_title(&t), "Kumquat · X · paused");
    }

    #[test]
    fn every_hotkey_has_a_default_key() {
        let hk = HotkeyMap::default();
        for h in crate::settings::ALL_HOTKEYS {
            assert!(hk.key_for(h).is_some(), "{h:?}");
        }
        assert_eq!(hk.key_for(Hotkey::Pause), Some(Key::Escape));
        assert_eq!(hk.key_for(Hotkey::SaveState), Some(Key::F5));
        assert_eq!(hk.key_for(Hotkey::LoadState), Some(Key::F7));
        assert_eq!(hk.key_for(Hotkey::FullScreen), Some(Key::F11));
        assert_eq!(hk.fast_forward, Key::Tab);
    }
}
