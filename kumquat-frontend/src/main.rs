//! `kumquat`, the desktop player. M0 ships the headless runner (`--headless --frames N --dump
//! out.png <image>`) and `--bench N [--input script.toml] [--ms dir] <image>` measures speed; the window, library, pads and save slots arrive at M6 on the fruit-basket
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
    /// Measure speed: run N frames unpaced (the picture taken each frame) and print one line.
    #[arg(long)]
    bench: Option<u32>,
    /// An input script (tests/inputs/*.toml) for --bench.
    #[arg(long)]
    input: Option<PathBuf>,
    /// Back ms0: with this host directory for --bench (an empty scratch directory: games may
    /// write into it).
    #[arg(long)]
    ms: Option<PathBuf>,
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
    if let Some(frames) = a.bench {
        return match bench(&image, frames, a.input.as_deref(), a.ms) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("kumquat: {e:#}");
                ExitCode::from(2)
            }
        };
    }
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

/// `--bench N`: N frames unpaced, the picture taken every frame, then one line: title, frames,
/// frames per second, speed against 60 Hz, the worst frame time (overall and after frame 60), the
/// 50th, 90th, 99th and 99.9th percentile frame times after frame 60, and the frame hash.
fn bench(image: &std::path::Path, frames: u32, input: Option<&std::path::Path>, ms: Option<PathBuf>) -> anyhow::Result<()> {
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
    let t0 = std::time::Instant::now();
    let mut last = t0;
    for f in 1..=frames {
        psp.kernel.buttons = script.buttons(f - 1)?;
        let (i0, px0, pr0) = (psp.cpu.retired, psp.kernel.ge.pixels, psp.kernel.ge.prims);
        psp.run_frame();
        std::hint::black_box(psp.picture());
        let now = std::time::Instant::now();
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
        "bench {title:?} frames={frames} fps={:.1} speed={:.2}x worst={:.2}ms worst60={:.2}ms p50={:.2}ms p90={:.2}ms p99={:.2}ms p999={:.2}ms hash={:016x}",
        frames as f64 / dt,
        frames as f64 / dt / 60.0,
        worst * 1000.0,
        worst60 * 1000.0,
        pct(0.5),
        pct(0.9),
        pct(0.99),
        pct(0.999),
        kumquat_test::frame_hash(&psp)
    );
    Ok(())
}
