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
    /// Write the sound of the whole run as a WAV (44.1 kHz stereo s16).
    #[arg(long)]
    wav: Option<PathBuf>,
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
    /// After the run, write the 32 MB of user RAM (0x08000000-0x09FFFFFF) raw to this file.
    #[arg(long)]
    dump_ram: Option<PathBuf>,
    /// After the run, print each thread: uid, name, priority, status, what it waits on, pc, ra.
    #[arg(long)]
    threads: bool,
    /// Debugging: record every load and store to ADDR:LEN (hex address, byte count) from frame
    /// --watch-from on, with the plain interpreter, and print each pc with its counts.
    #[arg(long)]
    watch: Option<String>,
    #[arg(long, default_value_t = 0)]
    watch_from: u32,
    /// Debugging: from frame --watch-from on (plain interpreter), print each time pc reaches one
    /// of these hex addresses (comma-separated): the frame, ra, sp, a0-a3, v0 and the call sites
    /// found on the stack (a heuristic walk). At most --break-max hits per address.
    #[arg(long, value_delimiter = ',')]
    break_at: Vec<String>,
    #[arg(long, default_value_t = 20)]
    break_max: u32,
    /// Treat the image as a self-checking test program: pass only on "<suite>: N/N passed".
    #[arg(long)]
    program: bool,
    /// Only report a UMD's boot executables (BOOT.BIN / EBOOT.BIN: plain, empty or encrypted).
    #[arg(long)]
    boot_info: bool,
    /// Print speed: instructions retired, host time, emulated MIPS, frames per host second.
    #[arg(long)]
    stats: bool,
    /// Back ms0: with this host directory (a scratch copy: games write saves into it).
    #[arg(long)]
    ms: Option<PathBuf>,
    /// Print every GE command run during this frame (1-based).
    #[arg(long)]
    ge_trace: Option<u32>,
    /// After the run, print memory as words: --peek 09eb2340:64 (hex address, byte count).
    #[arg(long)]
    peek: Vec<String>,
    /// After the run, disassemble memory: --disasm 088779c4:32 (hex address, instruction count).
    #[arg(long)]
    disasm: Vec<String>,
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
    // Every module on the disc, so encrypted ones show up before a title trips on them.
    let mut stack = vec![("/PSP_GAME".to_string(), iso.root.clone())];
    if let Some(e) = iso.find("/PSP_GAME") {
        stack[0].1 = e;
    }
    while let Some((dir, e)) = stack.pop() {
        for c in iso.list(&e) {
            let path = format!("{dir}/{}", c.name);
            if c.dir {
                stack.push((path, c));
            } else if c.name.to_ascii_lowercase().ends_with(".prx") {
                println!("  {path}: {}", describe(iso.read_file(&path)));
            }
        }
    }
    Ok(bootable)
}

fn run(a: &Args) -> anyhow::Result<bool> {
    if a.boot_info {
        return boot_info(&a.image);
    }
    let mut psp = kumquat_test::open(&a.image)?;
    psp.kernel.echo_tty = a.tty;
    if let Some(ms) = &a.ms {
        std::fs::create_dir_all(ms)?;
        psp.kernel.io.ms_root = Some(ms.clone());
    }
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
    let mut sound = Vec::new();
    let t0 = std::time::Instant::now();
    let watch = match &a.watch {
        Some(w) => {
            let (addr, len) = w.split_once(':').ok_or_else(|| anyhow::anyhow!("--watch ADDR:LEN"))?;
            let addr = u32::from_str_radix(addr.trim_start_matches("0x"), 16)?;
            Some((addr, addr + len.parse::<u32>()?))
        }
        None => None,
    };
    let breaks: Vec<u32> = a
        .break_at
        .iter()
        .map(|b| u32::from_str_radix(b.trim().trim_start_matches("0x"), 16))
        .collect::<Result<_, _>>()
        .map_err(|e| anyhow::anyhow!("--break-at: {e}"))?;
    let mut break_counts: std::collections::BTreeMap<u32, u32> = Default::default();
    for f in 0..a.frames {
        psp.kernel.buttons = script.buttons(f)?;
        if watch.is_some() && f == a.watch_from {
            psp.cpu.set_cached(false);
            psp.cpu.watch = watch;
        }
        if !breaks.is_empty() && f == a.watch_from {
            psp.cpu.set_cached(false);
            psp.cpu.breaks = breaks.clone();
        }
        if a.ge_trace == Some(f + 1) {
            psp.kernel.ge.trace = Some(Vec::new());
        }
        psp.run_frame();
        for h in std::mem::take(&mut psp.cpu.break_hits) {
            let n = break_counts.entry(h.pc).or_insert(0u32);
            *n += 1;
            if *n <= a.break_max {
                let chain: Vec<String> = h.chain.iter().map(|c| format!("{c:08x}")).collect();
                let [a0, a1, a2, a3] = h.args;
                println!(
                    "break {:08x} frame {f} ra {:08x} sp {:08x} a0 {a0:08x} a1 {a1:08x} a2 {a2:08x} a3 {a3:08x} v0 {:08x} chain {}",
                    h.pc,
                    h.ra,
                    h.sp,
                    h.v0,
                    chain.join(" ")
                );
            }
        }
        if a.wav.is_some() {
            let now = psp.kernel.now;
            sound.extend(psp.kernel.audio.drain(now));
        }
        if let Some(t) = psp.kernel.ge.trace.take() {
            for l in t {
                println!("ge {l}");
            }
        }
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
        let ge = &psp.kernel.ge;
        println!(
            "ge: commands={} prims={} pixels={} capped={} unmapped_returns={} fb={:08x?}",
            ge.commands, ge.prims, ge.pixels, ge.capped, ge.unmapped_returns, psp.kernel.display.fb
        );
        for t in &psp.kernel.threads.list {
            println!("thread {:#x} {:?} prio={:#x} {:?} {:?} pc={:08x}", t.uid, t.name, t.priority, t.status, t.wait, t.ctx.pc);
        }
    }
    if psp.kernel.ge.capped > 0 {
        eprintln!("kumquat-test: {} display list(s) hit the per-frame GE command cap (runaway lists)", psp.kernel.ge.capped);
    }
    if let Some(p) = &a.png {
        kumquat_test::write_png(&psp, p)?;
    }
    if let Some(p) = &a.wav {
        kumquat_test::write_wav(&sound, p)?;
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
    for p in &a.disasm {
        let (addr, n) = p.split_once(':').unwrap_or((p, "16"));
        let addr = u32::from_str_radix(addr.trim_start_matches("0x"), 16)?;
        let n: u32 = n.parse()?;
        for i in 0..n {
            let pc = addr + 4 * i;
            let op = psp.mem.read32(pc);
            let text = kumquat_core::cpu::disasm::disasm(op, pc);
            // An import stub's syscall: name the HLE function behind it.
            if op & 0xFC00_003F == 0x0000_000C && (op >> 6) >= kumquat_core::kernel::IMPORT_BASE {
                println!("{pc:08x}: {op:08x}  {text}  ; {}", psp.kernel.import_name(op >> 6));
            } else {
                println!("{pc:08x}: {op:08x}  {text}");
            }
        }
    }
    for (name, n) in &psp.kernel.missing {
        println!("missing {name} x{n}");
    }
    if let Some(p) = &a.dump_ram {
        std::fs::write(p, psp.mem.read_bytes(0x0800_0000, 32 << 20))?;
    }
    if watch.is_some() {
        let mut by_pc: std::collections::BTreeMap<(u32, bool, u32), (u64, u32, u32)> = Default::default();
        for &(pc, addr, store, ra) in &psp.cpu.watch_hits {
            let e = by_pc.entry((pc, store, ra)).or_insert((0, addr, addr));
            e.0 += 1;
            e.1 = e.1.min(addr);
            e.2 = e.2.max(addr);
        }
        for ((pc, store, ra), (n, lo, hi)) in by_pc {
            println!("watch {pc:08x} {} x{n} addr {lo:08x}..{hi:08x} ra {ra:08x}", if store { "store" } else { "load" });
        }
    }
    if a.threads {
        for t in &psp.kernel.threads.list {
            println!(
                "thread {:#x} {:?} pri {:#x} {:?} {:?} pc {:08x} ra {:08x}{}",
                t.uid,
                t.name,
                t.priority,
                t.status,
                t.wait,
                t.ctx.pc,
                t.ctx.r[31],
                if psp.kernel.threads.current == Some(t.uid) { " (current)" } else { "" }
            );
        }
    }
    // Imports with no HLE function, called or not, by module (with --trace-hle).
    if a.trace_hle {
        for m in &psp.kernel.modules {
            for name in &m.missing {
                eprintln!("unlinked {} {name}", m.path);
            }
        }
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
            // The registers at the fault, four to a line.
            for (i, r) in psp.cpu.r.chunks(4).enumerate() {
                let regs: Vec<String> = r.iter().enumerate().map(|(j, v)| format!("r{:<2} {v:08x}", i * 4 + j)).collect();
                println!("  {}", regs.join("  "));
            }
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
