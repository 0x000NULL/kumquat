//! Unit checks of the pipeline model and the Allegrex extras. The instruction-by-instruction
//! gate is the own CPU test programs (tests/roms, M1).

use super::*;

const BASE: u32 = 0x0880_0000;

/// Loads `code` at BASE and runs it until it hits `break`.
fn run(code: &[u32], setup: impl FnOnce(&mut Cpu)) -> Cpu {
    let mut mem = Memory::new();
    for (i, w) in code.iter().enumerate() {
        mem.write32(BASE + 4 * i as u32, *w);
    }
    mem.write32(BASE + 4 * code.len() as u32, 0x0000_000D);
    let mut cpu = Cpu::default();
    setup(&mut cpu);
    cpu.jump(BASE);
    match cpu.run(&mut mem, 1000) {
        Stop::Break(_) => cpu,
        s => panic!("stopped with {s:?} at {:08x}", cpu.pc),
    }
}

fn addiu(rt: u32, rs: u32, imm: i16) -> u32 {
    0x2400_0000 | rs << 21 | rt << 16 | imm as u16 as u32
}

#[test]
fn branch_delay_slot_runs() {
    // beq zero, zero, +2 ; addiu v0, zero, 1 (slot) ; addiu v0, v0, 10 (skipped) ; addiu v1, zero, 2
    let cpu = run(&[0x1000_0002, addiu(2, 0, 1), addiu(2, 2, 10), addiu(3, 0, 2)], |_| {});
    assert_eq!(cpu.r[2], 1);
    assert_eq!(cpu.r[3], 2);
}

#[test]
fn branch_likely_not_taken_nullifies_its_slot() {
    // beql zero, a0 (a0 = 1: not taken), +2 ; addiu v0, zero, 1 (nullified) ; addiu v1, zero, 2
    let cpu = run(&[0x5004_0002, addiu(2, 0, 1), addiu(3, 0, 2)], |c| c.r[4] = 1);
    assert_eq!(cpu.r[2], 0);
    assert_eq!(cpu.r[3], 2);
}

#[test]
fn branch_likely_taken_runs_its_slot() {
    // bnel zero, a0, +2 ; addiu v0, zero, 1 (slot) ; addiu v0, v0, 10 (skipped) ; nop
    let cpu = run(&[0x5404_0002, addiu(2, 0, 1), addiu(2, 2, 10), 0], |c| c.r[4] = 1);
    assert_eq!(cpu.r[2], 1);
}

#[test]
fn no_load_delay() {
    // lw v0, 0(a0) ; addu v1, v0, zero
    let mut mem = Memory::new();
    mem.write32(BASE, 0x8C82_0000);
    mem.write32(BASE + 4, 0x0040_1821);
    mem.write32(BASE + 8, 0x0000_000D);
    mem.write32(BASE + 0x100, 0xCAFE);
    let mut cpu = Cpu::default();
    cpu.r[4] = BASE + 0x100;
    cpu.jump(BASE);
    assert_eq!(cpu.run(&mut mem, 10), Stop::Break(0));
    assert_eq!(cpu.r[3], 0xCAFE);
}

#[test]
fn allegrex_extras() {
    let cpu = run(
        &[
            0x7C04_1420,           // seb v0, a0
            0x7C04_1E20,           // seh v1, a0
            0x7C04_4520,           // bitrev t0, a0
            0x7C04_48A0,           // wsbh t1, a0
            0x7C04_50E0,           // wsbw t2, a0
            0x0080_5816,           // clz t3, a0
            0x0080_6017,           // clo t4, a0
            0x7C8D_3A00,           // ext t5, a0, 8, 8
            0x0085_702C,           // max t6, a0, a1
            0x0085_782D,           // min t7, a0, a1
            0x0020_8202 | 4 << 16, // rotr s0, a0, 8
        ],
        |c| {
            c.r[4] = 0x1234_8681;
            c.r[5] = 5;
        },
    );
    assert_eq!(cpu.r[2], 0xFFFF_FF81);
    assert_eq!(cpu.r[3], 0xFFFF_8681);
    assert_eq!(cpu.r[8], 0x8161_2C48);
    assert_eq!(cpu.r[9], 0x3412_8186);
    assert_eq!(cpu.r[10], 0x8186_3412);
    assert_eq!(cpu.r[11], 3);
    assert_eq!(cpu.r[12], 0);
    assert_eq!(cpu.r[13], 0x86);
    assert_eq!(cpu.r[14], 0x1234_8681);
    assert_eq!(cpu.r[15], 5);
    assert_eq!(cpu.r[16], 0x8112_3486);
}

#[test]
fn ins_and_madd() {
    let cpu = run(
        &[
            0x7CA4_5A04, // ins a0, a1, 8, 4 (msb 11)
            0x0085_001C, // madd a0, a1  (after ins)
        ],
        |c| {
            c.r[4] = 0xFFFF_FFFF;
            c.r[5] = 0x5;
            c.hi = 0;
            c.lo = 1;
        },
    );
    assert_eq!(cpu.r[4], 0xFFFF_F5FF);
    // hi:lo = 1 + (-2561 * 5)
    assert_eq!((cpu.hi as u64) << 32 | cpu.lo as u64, (1i64 + (0xFFFF_F5FFu32 as i32 as i64) * 5) as u64);
}

#[test]
fn syscall_stops_past_itself() {
    let mut mem = Memory::new();
    // jr ra ; syscall 0x1234
    mem.write32(BASE, 0x03E0_0008);
    mem.write32(BASE + 4, 0x0000_000C | 0x1234 << 6);
    let mut cpu = Cpu::default();
    cpu.r[31] = BASE + 0x40;
    cpu.jump(BASE);
    assert_eq!(cpu.run(&mut mem, 10), Stop::Syscall(0x1234));
    assert_eq!(cpu.pc, BASE + 0x40);
    assert_eq!(cpu.next_pc, BASE + 0x44);
}

#[test]
fn misaligned_load_faults_at_the_instruction() {
    let mut mem = Memory::new();
    mem.write32(BASE, 0x8C82_0001); // lw v0, 1(a0)
    let mut cpu = Cpu::default();
    cpu.r[4] = BASE + 0x100;
    cpu.jump(BASE);
    match cpu.run(&mut mem, 10) {
        Stop::Fault(f) => {
            assert_eq!(f.exc, Exc::AdEL);
            assert_eq!(f.pc, BASE);
            assert_eq!(f.addr, BASE + 0x101);
        }
        s => panic!("{s:?}"),
    }
    assert_eq!(cpu.pc, BASE);
}

#[test]
fn fpu_basics() {
    let cpu = run(
        &[
            0x4600_1080, // add.s f2, f2, f0   (fd=2 fs=2 ft=0)
            0x4600_1103, // div.s f4, f2, f0
            0x4600_1124, // cvt.w.s f4, f2
            0x4600_103C, // c.lt.s f2, f0
            0x4404_2000, // mfc1 a0, f4
        ],
        |c| {
            c.fpu.f[0] = 2.0f32.to_bits();
            c.fpu.f[2] = 1.5f32.to_bits();
        },
    );
    assert_eq!(f32::from_bits(cpu.fpu.f[2]), 3.5);
    assert_eq!(cpu.r[4], 4, "3.5 rounds to even");
    assert!(!cpu.fpu.cond());
}

/// The shape of the titles' hottest CPU loops (Ratchet & Clank's inflate copy with its CRC-32,
/// Patapon's LZ copy): a byte copied and a table-driven CRC updated, 13 instructions a byte.
/// `cargo test --profile dist -p kumquat-core cpu_speed -- --ignored --nocapture`
#[test]
#[ignore]
fn cpu_speed() {
    let i = |op: u32, rs: u32, rt: u32, imm: u32| op << 26 | rs << 21 | rt << 16 | (imm & 0xFFFF);
    let r = |rs: u32, rt: u32, rd: u32, sa: u32, f: u32| rs << 21 | rt << 16 | rd << 11 | sa << 6 | f;
    let (v0, a0, a1, a2, t0, t1, s7) = (2, 4, 5, 6, 8, 9, 23);
    let code = [
        i(0x24, a0, t0, 0),      // lbu t0, 0(a0)
        i(0x28, a1, t0, 0),      // sb t0, 0(a1)
        i(0x0C, v0, t1, 0xFF),   // andi t1, v0, 0xff
        r(t1, t0, t1, 0, 0x26),  // xor t1, t1, t0
        r(0, t1, t1, 2, 0x00),   // sll t1, t1, 2
        r(t1, s7, t1, 0, 0x21),  // addu t1, t1, s7
        i(0x23, t1, t1, 0),      // lw t1, 0(t1)
        r(0, v0, v0, 8, 0x02),   // srl v0, v0, 8
        r(v0, t1, v0, 0, 0x26),  // xor v0, v0, t1
        i(0x09, a0, a0, 1),      // addiu a0, a0, 1
        i(0x09, a1, a1, 1),      // addiu a1, a1, 1
        i(0x05, a0, a2, 0xFFF4), // bne a0, a2, -12
        0,                       // nop
        0x0000_000D,             // break
    ];
    let mut mem = Memory::new();
    for (k, w) in code.iter().enumerate() {
        mem.write32(BASE + 4 * k as u32, *w);
    }
    let (table, src, dst, n) = (0x0890_0000u32, 0x08A0_0000u32, 0x0960_0000u32, 3u32 << 22);
    for k in 0..256u32 {
        let mut c = k;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        mem.write32(table + 4 * k, c);
    }
    for k in 0..n {
        mem.write8(src + k, (k * 7 + k / 13) as u8);
    }
    // The CRC-32 of the source, as the loop should compute it.
    let mut crc = !0u32;
    for k in 0..n {
        let b = mem.peek8(src + k) as u32;
        crc = mem.peek32(table + 4 * ((crc ^ b) & 0xFF)) ^ (crc >> 8);
    }
    for cached in [false, true] {
        let mut cpu = Cpu::default();
        cpu.set_cached(cached);
        (cpu.r[v0 as usize], cpu.r[a0 as usize], cpu.r[a1 as usize], cpu.r[a2 as usize], cpu.r[s7 as usize]) =
            (!0, src, dst, src + n, table);
        cpu.jump(BASE);
        let t = std::time::Instant::now();
        let mut stop = Stop::Budget;
        while stop == Stop::Budget {
            stop = cpu.run(&mut mem, 1 << 20);
        }
        let secs = t.elapsed().as_secs_f64();
        assert!(matches!(stop, Stop::Break(_)), "{stop:?}");
        assert_eq!(cpu.r[v0 as usize], crc);
        let mode = if cached { "cached" } else { "plain" };
        let built = cpu.blocks.as_ref().map_or(0, |b| b.built);
        eprintln!(
            "{mode}: {:.1} MIPS ({} instructions in {:.3}s, {built} blocks built)",
            cpu.retired as f64 / secs / 1e6,
            cpu.retired,
            secs
        );
    }
}

/// kumquat-test --break-at: a hit records ra and the call sites found on the stack.
#[test]
fn breakpoints_record_the_caller_chain() {
    let jal = |t: u32| 0x0C00_0000 | ((t >> 2) & 0x03FF_FFFF);
    let mut code = vec![0u32; 18];
    code[0] = jal(BASE + 0x20); // the outer call: its return address is saved on the stack
    code[2] = 0x0000_000D; // break
    code[8] = addiu(29, 29, -16);
    code[9] = 0xAFBF_000C; // sw ra, 12(sp)
    code[10] = jal(BASE + 0x40); // the inner call
    code[12] = 0x8FBF_000C; // lw ra, 12(sp)
    code[13] = addiu(29, 29, 16);
    code[14] = 0x03E0_0008; // jr ra
    code[16] = 0x03E0_0008; // the leaf: jr ra
    let cpu = run(&code, |c| {
        c.r[29] = 0x0900_0000;
        c.breaks = vec![BASE + 0x40];
    });
    assert_eq!(cpu.break_hits.len(), 1);
    let h = &cpu.break_hits[0];
    assert_eq!((h.pc, h.ra, h.sp), (BASE + 0x40, BASE + 0x30, 0x0900_0000 - 16));
    assert_eq!(h.chain, vec![BASE], "the outer jal, from its return address on the stack");
}
