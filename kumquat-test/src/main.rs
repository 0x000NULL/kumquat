//! `kumquat-test`: boot an image headless, run it, and check or dump what it did.
//! Exit status: 0 pass, 1 a check failed, 2 an error.

use clap::Parser;
use kumquat_core::kernel::Exit;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(about = "Kumquat's headless test runner")]
struct Args {
    /// The image: .iso, .cso, .pbp, or an ELF/PRX.
    image: PathBuf,
    /// Frames to run (at most; a test program stops at its summary line).
    #[arg(long, default_value_t = 60)]
    frames: u32,
    /// An input script (TOML, see InputScript).
    #[arg(long)]
    input: Option<PathBuf>,
    /// Write the picture after the last frame as a PNG.
    #[arg(long)]
    png: Option<PathBuf>,
    /// Write the picture at these frames: --shots 30,60 writes <png stem>-30.png, ...
    #[arg(long, value_delimiter = ',')]
    shots: Vec<u32>,
    /// Pass only if the TTY contains this text.
    #[arg(long)]
    expect: Vec<String>,
    /// Print the TTY (stdout and stderr of the game) as it comes.
    #[arg(long)]
    tty: bool,
    /// Print every HLE call with its arguments and result.
    #[arg(long)]
    trace_hle: bool,
    /// Treat the image as a self-checking test program: pass only on "<suite>: N/N passed".
    #[arg(long)]
    program: bool,
    /// Print speed: instructions retired, host time, emulated MIPS, frames per host second.
    #[arg(long)]
    stats: bool,
}

fn run(a: &Args) -> anyhow::Result<bool> {
    let mut psp = kumquat_test::open(&a.image)?;
    psp.kernel.echo_tty = a.tty;
    if a.trace_hle {
        psp.kernel.trace = Some(Vec::new());
    }
    let script = match &a.input {
        Some(p) => kumquat_test::InputScript::load(p)?,
        None => Default::default(),
    };
    let shot_path = |f: u32| -> Option<PathBuf> {
        let base = a.png.clone().unwrap_or_else(|| PathBuf::from("shot.png"));
        let stem = base.file_stem()?.to_string_lossy().into_owned();
        Some(base.with_file_name(format!("{stem}-{f}.png")))
    };
    let mut trace_printed = 0;
    let t0 = std::time::Instant::now();
    for f in 0..a.frames {
        psp.kernel.buttons = script.buttons(f)?;
        psp.run_frame();
        if let Some(t) = &psp.kernel.trace {
            for l in &t[trace_printed..] {
                eprintln!("{l}");
            }
            trace_printed = t.len();
        }
        if a.shots.contains(&(f + 1))
            && let Some(p) = shot_path(f + 1)
        {
            kumquat_test::write_png(&psp, &p)?;
        }
        if psp.exit().is_some() || (a.program && kumquat_test::summary(psp.tty()).is_some()) {
            break;
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    if a.stats {
        let n = psp.cpu.retired;
        println!(
            "retired={n} host={secs:.3}s mips={:.1} emulated={:.3}s fps={:.1}",
            n as f64 / secs / 1e6,
            psp.kernel.now as f64 / 1e12,
            psp.kernel.vblanks as f64 / secs
        );
    }
    if let Some(p) = &a.png {
        kumquat_test::write_png(&psp, p)?;
    }
    println!("frames={} hash={:016x}", psp.kernel.vblanks, kumquat_test::frame_hash(&psp));
    for (name, n) in &psp.kernel.missing {
        println!("missing {name} x{n}");
    }
    let mut ok = true;
    match psp.exit() {
        Some(Exit::Fault(f)) => {
            println!(
                "FAULT {:?} at {:08x} (addr {:08x}, op {:08x}: {})",
                f.exc,
                f.pc,
                f.addr,
                f.op,
                kumquat_core::cpu::disasm::disasm(f.op, f.pc)
            );
            ok = false;
        }
        Some(Exit::Kernel(why)) => {
            println!("KERNEL {why}");
            ok = false;
        }
        Some(Exit::Game) => println!("exited"),
        None => {}
    }
    for e in &a.expect {
        if !psp.tty().contains(e.as_str()) {
            println!("expected {e:?} not in the TTY");
            ok = false;
        }
    }
    if a.program {
        match kumquat_test::summary(psp.tty()) {
            Some(s) if s.all_passed() => println!("{}: {}/{} passed", s.suite, s.passed, s.total),
            Some(s) => {
                for l in &s.fails {
                    println!("{l}");
                }
                println!("{}: {}/{} passed", s.suite, s.passed, s.total);
                ok = false;
            }
            None => {
                println!("no summary line");
                ok = false;
            }
        }
    }
    Ok(ok)
}

fn main() -> ExitCode {
    let a = Args::parse();
    match run(&a) {
        Ok(true) => ExitCode::from(0),
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}
