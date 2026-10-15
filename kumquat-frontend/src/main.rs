//! Kumquat: Fruit Basket No. 14, a PlayStation Portable emulator. The desktop player for
//! kumquat-core: minifb window, cpal audio, gilrs gamepads, and the GUI of the Fruit Basket
//! emulators (library, the game window with its pause panel, save states, settings) on the
//! shared `fruit-basket` crates (Fig's frontend, adapted: see `docs/CLEAN-ROOM.md`).
//!
//! Layout: `app` (screens and the game session), `ui` (basket-ui: window-resolution rendering),
//! `window` (minifb, input snapshot, full screen), `input` (the PSP's button mask and the nub),
//! `glue` (kumquat-core behind the generic traits: the picture, the memory stick, slot files),
//! `pixels` (BGR555 and the brand marks), `debug_ui` (hotkeys, register dump, screenshots, title
//! bar), `config` (CLI + constants), `rewind` (the rewind ring).
//!
//! `--headless --frames N [--dump out.png] <image>` runs without a window, prints the game's TTY
//! (and why it stopped, on stderr) and writes the 480x272 picture; exit code 0, or 2 on an
//! error. `--bench N [--input s.toml] [--ms dir] <image>` measures the core's speed in one line:
//! `bench <title> frames=N fps=F speed=Sx worst=Wms worst60=Wms p50=.. p90=.. p99=.. p999=..
//! misses_q1=.. misses_q2=.. misses_q3=.. slack_q2=..ms hash=H` (the percentiles and the frame
//! queue over frames 61..N; see `frame_queue`).
//!
//! Default keys: X=CROSS Z=CIRCLE S=TRIANGLE A=SQUARE Q=L W=R RShift=SELECT Enter=START
//! arrows=D-pad. Esc pause; F5 save state; F7 load state; Tab fast forward; F11 full screen; F2
//! save states; F4 reset; N frame step (paused); Backspace (held) rewind; F10 dump registers;
//! F12 screenshot. Gamepad by position: South=CROSS East=CIRCLE North=TRIANGLE West=SQUARE,
//! bumpers L/R, Start, Select (Back), D-pad; the left stick is the analog nub. Keys and pad
//! buttons are rebindable in Settings.
//!
//! The memory stick is `<data dir>/kumquat/ms0` (one for every game; `%APPDATA%\kumquat\ms0` on
//! Windows). Nothing is written beside the games but the save states the launcher contract
//! names there (`<stem>.sN.state`/`.png`).

mod app;
mod brand;
mod config;
mod debug_ui;
mod glue;
mod input;
mod overlay;
mod pixels;
mod render_tests;
mod rewind;
mod screens;
mod settings;
mod window;

// the generic half of the frontend (fruit-basket), under the module names Crabapple uses
use basket_app::{audio, icon, library, pacing, prefs, slots};
use basket_ui as ui;

use anyhow::Result;
use clap::Parser;
use config::Cli;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

/// macOS: ask the scheduler for the performance cores. The emulation runs on this thread, and
/// at the default QoS it can be parked on an efficiency core or preempted for tens of
/// milliseconds. The iOS app's emulation thread does the same.
#[cfg(target_os = "macos")]
fn performance_cores() {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    // SAFETY: plain FFI call on the current thread with constant arguments.
    let r = unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) };
    if r != 0 {
        eprintln!("warning: could not raise the thread's QoS ({r})");
    }
}

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    performance_cores();
    let cli = Cli::parse();
    if let Some(frames) = cli.bench {
        let Some(image) = &cli.rom else {
            eprintln!("kumquat: --bench needs an image");
            return ExitCode::from(2);
        };
        return report(bench(image, frames, cli.input.as_deref(), cli.ms.clone()));
    }
    if cli.headless {
        return headless(&cli);
    }
    report(run(&cli))
}

fn report(r: Result<()>) -> ExitCode {
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kumquat: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// `--headless`: run the image for `--frames` (stopping early if it exits), dump the picture,
/// print the TTY and, on stderr, why it stopped.
fn headless(cli: &Cli) -> ExitCode {
    let Some(image) = &cli.rom else {
        eprintln!("kumquat: --headless needs an image");
        return ExitCode::from(2);
    };
    let psp = match kumquat_test::run(image, cli.frames) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("kumquat: {e:#}");
            return ExitCode::from(2);
        }
    };
    if let Some(p) = &cli.dump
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

/// The frame queue (Starfruit's rule, 2026-10-13): emulation may run up to `q` frames
/// ahead of display. From the measured frame costs c_i (i from 0), frame i is shown at
/// P_i = (i + q) T with T = 1001/60 ms, starts at max(finish_(i-1), i T) and finishes at
/// start_i + c_i; a miss is finish_i > P_i. Returns the misses and the smallest slack P_i -
/// finish_i, in seconds.
fn frame_queue(costs: &[f64], q: u32) -> (usize, f64) {
    let t = 1.001 / 60.0;
    let (mut finish, mut misses, mut slack) = (0f64, 0, f64::INFINITY);
    for (i, c) in costs.iter().enumerate() {
        finish = finish.max(i as f64 * t) + c;
        let shown = (i as f64 + q as f64) * t;
        if finish > shown {
            misses += 1;
        }
        slack = slack.min(shown - finish);
    }
    (misses, if costs.is_empty() { 0.0 } else { slack })
}

/// `--bench N`: N frames unpaced, the picture taken every frame, then one line: title, frames,
/// frames per second, speed against 60 Hz, the worst frame time (overall and after frame 60), the
/// 50th, 90th, 99th and 99.9th percentile frame times after frame 60, the frame queue's misses
/// at 1, 2 and 3 frames ahead and its smallest slack at 2 (`frame_queue`, frames 61..N), and the
/// frame hash.
fn bench(image: &Path, frames: u32, input: Option<&Path>, ms: Option<PathBuf>) -> Result<()> {
    let script = match input {
        Some(p) => kumquat_test::InputScript::load(p)?,
        None => kumquat_test::InputScript::default(),
    };
    let mut psp = kumquat_test::open(image)?;
    psp.kernel.io.ms_root = ms;
    let (mut worst, mut worst60) = (0f64, 0f64);
    let mut steady = Vec::with_capacity(frames as usize);
    // KUMQUAT_BENCH_WORST=n: the n slowest frames with what they did (instructions, GE pixels,
    // primitives), on stderr.
    let show_worst: usize = std::env::var("KUMQUAT_BENCH_WORST").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut per_frame: Vec<(f64, u32, u64, u64, u64)> = Vec::new();
    // KUMQUAT_BENCH_MIPS=a-b: instructions per second of wall time over frames a..=b (the
    // CPU-bound stretches), on stderr.
    let mips: Option<(u32, u32)> = std::env::var("KUMQUAT_BENCH_MIPS").ok().and_then(|v| {
        let (a, b) = v.split_once('-')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    });
    let (mut mips_i, mut mips_t) = (0u64, 0f64);
    let t0 = Instant::now();
    let mut last = t0;
    for f in 1..=frames {
        psp.kernel.buttons = script.buttons(f - 1)?;
        let (i0, px0, pr0) = (psp.cpu.retired, psp.kernel.ge.pixels, psp.kernel.ge.prims);
        psp.run_frame();
        std::hint::black_box(psp.picture());
        let now = Instant::now();
        let dt = (now - last).as_secs_f64();
        worst = worst.max(dt);
        if mips.is_some_and(|(a, b)| (a..=b).contains(&f)) {
            mips_i += psp.cpu.retired - i0;
            mips_t += dt;
        }
        if show_worst > 0 {
            let k = &psp.kernel.ge;
            per_frame.push((dt, f, psp.cpu.retired - i0, k.pixels - px0, k.prims - pr0));
        }
        if f > 60 {
            worst60 = worst60.max(dt);
            steady.push(dt);
        }
        last = now;
    }
    let dt = t0.elapsed().as_secs_f64();
    let queue = [1, 2, 3].map(|q| frame_queue(&steady, q));
    if let Some((a, b)) = mips {
        eprintln!("frames {a}-{b}: {:.1} MIPS ({mips_i} instructions in {:.1}ms)", mips_i as f64 / mips_t / 1e6, mips_t * 1000.0);
        if let Some(c) = &psp.cpu.blocks {
            let pct = c.ran as f64 * 100.0 / psp.cpu.retired.max(1) as f64;
            eprintln!("cached interpreter: {} blocks built, {pct:.1}% of all instructions in blocks", c.built);
        }
    }
    per_frame.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (t, f, i, px, pr) in per_frame.iter().take(show_worst) {
        eprintln!("frame {f}: {:.2}ms instructions={i} pixels={px} prims={pr}", t * 1000.0);
    }
    steady.sort_by(f64::total_cmp);
    let pct = |p: f64| -> f64 {
        if steady.is_empty() {
            return 0.0;
        }
        let i = ((steady.len() as f64 * p).ceil() as usize).clamp(1, steady.len()) - 1;
        steady[i] * 1000.0
    };
    let title = image.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    println!(
        "bench {title:?} frames={frames} fps={:.1} speed={:.2}x worst={:.2}ms worst60={:.2}ms p50={:.2}ms p90={:.2}ms p99={:.2}ms p999={:.2}ms misses_q1={} misses_q2={} misses_q3={} slack_q2={:.2}ms hash={:016x}",
        frames as f64 / dt,
        frames as f64 / dt / 60.0,
        worst * 1000.0,
        worst60 * 1000.0,
        pct(0.5),
        pct(0.9),
        pct(0.99),
        pct(0.999),
        queue[0].0,
        queue[1].0,
        queue[2].0,
        queue[1].1 * 1000.0,
        kumquat_test::frame_hash(&psp)
    );
    Ok(())
}

/// The windowed player.
fn run(cli: &Cli) -> Result<()> {
    let mut app = app::App::new(cli)?;
    let (w, h) = app.initial_window_size();
    let title = match &app.session {
        Some(s) => s.title(),
        None => config::APP_NAME.to_string(),
    };
    if app.session.is_none() {
        println!("library: {} folder(s)", app.library.folders().len());
    }
    let mut video = if cli.fullscreen { window::Video::new_fullscreen(&title, w, h)? } else { window::Video::new(&title, w, h)? };
    video.set_brand_icon(app::App::cache_dir().as_deref());
    let (vw, vh) = video.size();
    println!("window: {vw}x{vh}{}", if cli.fullscreen { " (fullscreen)" } else { "" });
    let mut pads = basket_app::pads::Gamepads::new(app.settings.ports());

    while video.is_open() && !app.quit {
        let polls = pads.poll_ports(&[&app.padmap]);
        app.pad_axes = pads.axes(0);
        let input = video.gather_input(&app.keymap, &polls, Instant::now());
        app.update(&input, &video)?;
        if app.quit {
            break;
        }
        if app.fullscreen_request {
            app.fullscreen_request = false;
            let on = !video.is_fullscreen();
            if let Err(e) = video.set_fullscreen(on) {
                eprintln!("full screen: {e:#}");
            }
        }
        if app.settings_dirty {
            app.apply_settings();
            pads.set_ports(app.settings.ports());
        }
        app.render(&mut video)?;
        app.pace();
    }
    let size = video.windowed_size();
    app.shutdown(size);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::frame_queue;

    #[test]
    fn frame_queue_follows_the_recurrence() {
        let t = 1.001 / 60.0;
        // A 30 fps game: a heavy frame of 1.6 T, then a light one of 0.2 T.
        let pairs: Vec<f64> = (0..100).flat_map(|_| [1.6 * t, 0.2 * t]).collect();
        let (q1, _) = frame_queue(&pairs, 1);
        let (q2, slack2) = frame_queue(&pairs, 2);
        assert!(q1 > 0, "one frame ahead cannot absorb a 1.6 T frame");
        assert_eq!(q2, 0);
        // Steady state: the heavy frame i starts at i T and ends 1.6 T later, 0.4 T before (i + 2) T.
        assert!((slack2 - 0.4 * t).abs() < 1e-9, "{slack2}");
        // Everything heavy falls behind at any depth.
        assert!(frame_queue(&[1.5 * t; 50], 3).0 > 0);
        assert_eq!(frame_queue(&[], 2), (0, 0.0));
    }
}
