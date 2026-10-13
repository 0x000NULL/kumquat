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
    /// Only report a UMD's boot executables (BOOT.BIN / EBOOT.BIN: plain, empty or encrypted).
    #[arg(long)]
    boot_info: bool,
    /// Print speed: instructions retired, host time, emulated MIPS, frames per host second.
    #[arg(long)]
    stats: bool,
    /// After the run, print memory as words: --peek 09eb2340:64 (hex address, byte count).
    #[arg(long)]
    peek: Vec<String>,
}

/// What a boot executable is: missing, empty, encrypted (~PSP), an ELF/PRX, or other.
fn describe(b: Option<Vec<u8>>) -> String {
    match b {
        None => "missing".into(),
        Some(b) if b.iter().all(|&x| x == 0) => format!("empty ({} bytes)", b.len()),
        Some(b) if b.starts_with(b"~PSP") => {
            let h: String = b.iter().take(16).map(|x| format!("{x:02x}")).collect();
            format!("ENCRYPTED ({} bytes, header {h})", b.len())
        }
        Some(b) if b.starts_with(b"ELF") => {
            let ty = u16::from_le_bytes([b[16], b[17]]);
            format!("plain {} ({} bytes)", if ty == 0xFFA0 { "PRX" } else { "ELF" }, b.len())
        }
        Some(b) => format!("unknown ({} bytes, starts {:02x?})", b.len(), &b[..b.len().min(4)]),
    }
}

fn boot_info(path: &std::path::Path) -> anyhow::Result<bool> {
    let mut iso = kumquat_test::open_umd(path)?;
    let sfo = iso.read_file("/PSP_GAME/PARAM.SFO").and_then(|b| kumquat_core::image::sfo::Sfo::parse(&b).ok());
    let title = sfo.as_ref().and_then(|s| s.str("TITLE")).unwrap_or("?").to_string();
    let id = sfo.as_ref().and_then(|s| s.str("DISC_ID")).unwrap_or("?").to_string();
    let boot = describe(iso.read_file("/PSP_GAME/SYSDIR/BOOT.BIN"));
    let eboot = describe(iso.read_file("/PSP_GAME/SYSDIR/EBOOT.BIN"));
    let bootable = kumquat_core::umd_executable(&mut iso).is_ok();
    println!("{id}	{title}	BOOT.BIN: {boot}	EBOOT.BIN: {eboot}	{}", if bootable { "bootable" } else { "ENCRYPTED-ONLY" });
    Ok(bootable)
}

fn run(a: &Args) -> anyhow::Result<bool> {
    if a.boot_info {
        return boot_info(&a.image);
    }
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
    for p in &a.peek {
        let (addr, len) = p.split_once(':').unwrap_or((p, "64"));
        let addr = u32::from_str_radix(addr.trim_start_matches("0x"), 16)?;
        let len: u32 = len.parse()?;
        for row in (0..len).step_by(16) {
            let words: Vec<String> = (row..(row + 16).min(len)).step_by(4).map(|o| format!("{:08x}", psp.mem.read32(addr + o))).collect();
            println!("{:08x}: {}", addr + row, words.join(" "));
        }
    }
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
