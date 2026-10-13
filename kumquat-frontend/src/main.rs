//! `kumquat`, the desktop player. M0 ships the headless runner (`--headless --frames N --dump
//! out.png <image>`); the window, library, pads and save slots arrive at M6 on the fruit-basket
//! crates. The LAUNCHER-CONTRACT flags are accepted now so the launcher's command line parses.

use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "kumquat", about = "Kumquat, a PlayStation Portable emulator")]
struct Args {
    /// The game: .iso, .cso or .pbp.
    image: Option<PathBuf>,
    /// Run without a window: --frames frames, then --dump the picture.
    #[arg(long)]
    headless: bool,
    #[arg(long, default_value_t = 60)]
    frames: u32,
    /// Write the last picture as a PNG (with --headless).
    #[arg(long)]
    dump: Option<PathBuf>,
    /// LAUNCHER-CONTRACT: load this save slot on start.
    #[arg(long)]
    slot: Option<u32>,
    /// LAUNCHER-CONTRACT: do not resume from slot 9.
    #[arg(long)]
    no_resume: bool,
    /// LAUNCHER-CONTRACT: start fullscreen.
    #[arg(long)]
    fullscreen: bool,
    /// LAUNCHER-CONTRACT: quit the app when the game is closed.
    #[arg(long)]
    exit_on_quit: bool,
}

fn main() -> ExitCode {
    let a = Args::parse();
    let Some(image) = a.image else {
        eprintln!("kumquat: the library window arrives at M6; give an image with --headless");
        return ExitCode::from(2);
    };
    if !a.headless {
        eprintln!("kumquat: the game window arrives at M6; use --headless");
        return ExitCode::from(2);
    }
    let psp = match kumquat_test::run(&image, a.frames) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("kumquat: {e:#}");
            return ExitCode::from(2);
        }
    };
    if let Some(p) = &a.dump
        && let Err(e) = kumquat_test::write_png(&psp, p)
    {
        eprintln!("kumquat: {}: {e:#}", p.display());
        return ExitCode::from(2);
    }
    print!("{}", psp.tty());
    if let Some(e) = psp.exit() {
        eprintln!("kumquat: stopped: {e:?}");
    }
    ExitCode::SUCCESS
}
