//! Command line and fixed tuning constants.

use clap::Parser;
use std::path::PathBuf;
use std::time::Duration;

/// The product name: window title, settings header, docs.
pub const APP_NAME: &str = "Kumquat";

/// The frontend's picture for slots, thumbnails and the library: the PSP's 480x272 frame at half
/// size, 240x136 (`glue::Console::picture`). The game window shows the frame itself
/// (`screens::game`).
pub const SCREEN_W: usize = crate::glue::PIC_W;
pub const SCREEN_H: usize = crate::glue::PIC_H;
pub const SCREEN: crate::ui::Screen = crate::ui::Screen { w: SCREEN_W as u32, h: SCREEN_H as u32 };

/// Emulated frame rate: a vblank every `kumquat_core::kernel::VBLANK_PS` (59.94 Hz).
pub fn fps() -> f64 {
    1e12 / kumquat_core::kernel::VBLANK_PS as f64
}

/// One emulated frame of wall time.
pub fn frame_period() -> Duration {
    Duration::from_secs_f64(1.0 / fps())
}

/// The audio rate: sceAudio's timeline, 44.1 kHz stereo.
pub const AUDIO_RATE: u32 = 44_100;

/// Audio ring buffer capacity (0.25 s); audio-clocked pacing keeps it near 0.05 s.
pub const AUDIO_BUFFERING: crate::audio::Buffering = crate::audio::Buffering { ring_secs: 0.25, target_secs: 0.05 };
/// Maximum relative speed adjustment applied by audio-clocked pacing (+-2%).
pub const AUDIO_PACE_MAX_ADJUST: f64 = 0.02;

/// Title bar refresh interval.
pub const TITLE_REFRESH: Duration = Duration::from_millis(500);
/// Minimum interval between window presents while fast-forwarding.
pub const FAST_FORWARD_PRESENT: Duration = Duration::from_millis(16);

#[derive(Parser, Debug, Clone)]
#[command(name = "kumquat", about = "Kumquat, a PlayStation Portable emulator (Fruit Basket No. 14)", version)]
pub struct Cli {
    /// The game: .iso, .cso, .chd (a UMD), .pbp, or a bare .elf/.prx. Without it the library
    /// opens.
    #[arg(value_name = "IMAGE")]
    pub rom: Option<PathBuf>,
    /// Fixed picture scale (272 lines * N) and a window that fits it exactly; default: the
    /// 1280x800 design size with the largest whole-number picture that fits.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=10))]
    pub scale: Option<u32>,
    /// Start the game from save-state slot N (1-8); an empty or unreadable slot boots normally.
    #[arg(long, value_name = "N", requires = "rom", value_parser = clap::value_parser!(u8).range(1..=8))]
    pub slot: Option<u8>,
    /// Start the game from power-on, without the resume point. The resume point is kept;
    /// quitting this run replaces it as usual.
    #[arg(long, requires = "rom")]
    pub no_resume: bool,
    /// Borderless window covering the display, for this run only (nothing is saved).
    #[arg(long, conflicts_with = "scale")]
    pub fullscreen: bool,
    /// The pause menu's Quit exits the program (code 0) instead of returning to the library.
    #[arg(long)]
    pub exit_on_quit: bool,
    /// Extra library folder (repeatable). The folder of a game given on the command line is
    /// always included.
    #[arg(long, value_name = "DIR")]
    pub library: Vec<PathBuf>,
    /// Do not open an audio device; pacing uses the wall clock only.
    #[arg(long)]
    pub no_audio: bool,
    /// Open the audio device but output silence (pacing still follows the audio clock).
    #[arg(long)]
    pub mute: bool,
    /// Run N frames as fast as possible (the picture taken each frame), print the speed and the
    /// frame hash, then exit.
    #[arg(long, value_name = "N")]
    pub bench: Option<u32>,
    /// Disable frame pacing: run as fast as the host allows.
    #[arg(long)]
    pub fullspeed: bool,
    /// Quit after N emulated frames (automated smoke tests).
    #[arg(long, hide = true, value_name = "N")]
    pub exit_after: Option<u64>,
    /// Run without a window: `--frames` frames, then `--dump` the picture; prints the TTY.
    #[arg(long)]
    pub headless: bool,
    /// Frames to run headless.
    #[arg(long, default_value_t = 60)]
    pub frames: u32,
    /// Headless: write the picture of the last frame as a 480x272 PNG.
    #[arg(long, value_name = "PNG")]
    pub dump: Option<PathBuf>,
    /// Bench: an input script (tests/inputs/*.toml, kumquat-test's format).
    #[arg(long, value_name = "TOML")]
    pub input: Option<PathBuf>,
    /// Bench: back ms0: with this host directory (an empty scratch directory: games may write
    /// into it). The window always uses the memory stick in Kumquat's data folder.
    #[arg(long, value_name = "DIR")]
    pub ms: Option<PathBuf>,
}

impl Cli {
    /// The command-line game picks up where the last session quit: not when it starts from a
    /// slot, nor with `--no-resume`.
    pub fn offers_resume(&self) -> bool {
        self.slot.is_none() && !self.no_resume
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_is_the_vblank_rate() {
        assert!((fps() - 59.94).abs() < 1e-3, "{}", fps());
        assert!((frame_period().as_secs_f64() - 1.0 / fps()).abs() < 1e-9);
        assert_eq!(SCREEN, crate::ui::Screen { w: 240, h: 136 });
    }

    #[test]
    fn slot_flag_needs_a_rom_and_a_slot_in_range() {
        let cli = Cli::try_parse_from(["kumquat", "--slot", "3", "game.iso"]).unwrap();
        assert_eq!(cli.slot, Some(3));
        assert_eq!(Cli::try_parse_from(["kumquat", "game.iso"]).unwrap().slot, None);
        // Slot 9 is the resume point: the launcher can never ask for it.
        for bad in ["0", "9", "x"] {
            assert!(Cli::try_parse_from(["kumquat", "--slot", bad, "game.iso"]).is_err(), "--slot {bad}");
        }
        assert!(Cli::try_parse_from(["kumquat", "--slot", "2"]).is_err());
    }

    #[test]
    fn no_resume_needs_a_rom_and_turns_the_resume_offer_off() {
        assert!(Cli::try_parse_from(["kumquat", "game.iso"]).unwrap().offers_resume());
        let cli = Cli::try_parse_from(["kumquat", "game.iso", "--no-resume"]).unwrap();
        assert!(cli.no_resume && !cli.offers_resume());
        assert!(!Cli::try_parse_from(["kumquat", "--slot", "2", "game.iso"]).unwrap().offers_resume());
        let cli = Cli::try_parse_from(["kumquat", "game.iso", "--no-resume", "--fullscreen", "--exit-on-quit"]).unwrap();
        assert!(cli.fullscreen && cli.exit_on_quit && !cli.offers_resume());
        assert!(Cli::try_parse_from(["kumquat", "--no-resume"]).is_err());
    }

    #[test]
    fn couch_flags_parse() {
        let cli = Cli::try_parse_from(["kumquat", "game.iso", "--fullscreen", "--exit-on-quit", "--slot", "1"]).unwrap();
        assert!(cli.fullscreen && cli.exit_on_quit);
        assert!(Cli::try_parse_from(["kumquat", "game.iso", "--fullscreen", "--scale", "3"]).is_err());
    }

    #[test]
    fn headless_and_bench_command_lines_parse() {
        let c = Cli::parse_from(["kumquat", "--headless", "--frames", "60", "--dump", "out.png", "game.pbp"]);
        assert!(c.headless);
        assert_eq!(c.frames, 60);
        assert_eq!(c.dump, Some(PathBuf::from("out.png")));
        assert_eq!(c.rom, Some(PathBuf::from("game.pbp")));
        let c = Cli::parse_from(["kumquat", "--bench", "1200", "--input", "s.toml", "--ms", "ms", "game.iso"]);
        assert_eq!((c.bench, c.headless), (Some(1200), false));
        assert_eq!((c.input, c.ms), (Some(PathBuf::from("s.toml")), Some(PathBuf::from("ms"))));
    }
}
