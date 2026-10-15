//! The cached interpreter: runs of instructions decoded once into [`Op`]s and kept by address,
//! so the hot path skips the fetch, the memory map lookup and the field extraction. Each op
//! carries a small handler function, so the block loop keeps almost nothing live across ops.
//! The plain interpreter ([`Cpu::step`]) stays the reference: the lockstep tests run both and
//! compare, and `KUMQUAT_CPU=plain` selects it.
//!
//! A block is a run of up to [`MAX`] instructions in RAM. It goes on past conditional branches
//! (a taken one leaves the block after its delay slot, an untaken one falls through inside it),
//! and ends with a jump and its delay slot, or just before an instruction that stops the run
//! (syscall, break) or branches through a coprocessor (BC1x, bvf/bvt). Instructions without a
//! decoded form run through `execute` inside the block. A block runs only from a branch-free
//! state (`next_pc == pc + 4`) and only when all of it fits in the budget, so the instructions
//! retired, the budget spent and every stop match the plain interpreter's exactly.
//!
//! Coherence: a block keeps its words and is compared against memory when it is entered, unless
//! nothing can have written code since it was last compared. The cache watches the 4 KB pages
//! that hold blocks ([`Memory::watch`]); every write to RAM, by the CPU, the HLE kernel, file
//! reads, module loads or the GE, goes through `Memory`, which counts the writes that land on
//! a watched page, and an epoch moves on whenever that count does. So writes from anywhere are
//! seen without hooks (sceKernelIcacheInvalidate* and DcacheWriteback* need nothing). A store
//! inside a block that reaches the block's own words ends the block after the store, and the
//! rest runs from memory as written.

use super::{Cpu, Exc, Fault, Flow, Stop, reg, sext16};
use crate::mem::{Memory, RAM_BASE, RAM_SIZE};

/// Slots in the cache (direct-mapped by address).
const SLOTS: usize = 1 << 14;
/// The longest block.
const MAX: usize = 32;

/// An op's handler. Returns [`NEXT`], or a code in the low byte: [`TAKEN`], [`SKIP`], [`CHECK`],
/// [`STORE`] (the address in the high half) or a fault ([`fault`]).
type H = fn(&mut Cpu, &mut Memory, &Op) -> u64;

const NEXT: u64 = 0;
/// A branch-likely not taken: its delay slot is nullified.
const SKIP: u64 = 1;
/// An `execute` instruction that may have stored: check the rest of the block against memory.
const CHECK: u64 = 2;
/// A store, to the address in the high half.
const STORE: u64 = 3;
const FAULT: u64 = 4;
/// A branch taken, to the target it left in `next_pc`: the delay slot runs, then the block ends.
const TAKEN: u64 = 5;

/// One decoded instruction: its handler, its fields, `imm` ready to use (sign- or zero-extended,
/// shifted for LUI, a branch's target), its word and its address.
#[derive(Clone, Copy)]
struct Op {
    h: H,
    rs: u8,
    rt: u8,
    rd: u8,
    sa: u8,
    imm: u32,
    raw: u32,
    a: u32,
}

impl Default for Op {
    fn default() -> Op {
        Op { h: plain, rs: 0, rt: 0, rd: 0, sa: 0, imm: 0, raw: 0, a: 0 }
    }
}

/// A fault as a handler's result.
#[cold]
fn fault(exc: Exc, addr: u32) -> u64 {
    let k = match exc {
        Exc::AdEL => 0,
        Exc::AdES => 1,
        Exc::Ri => 2,
        Exc::Ov => 3,
        Exc::Trap => 4,
        Exc::CpU(n) => 5 | (n << 8),
    };
    FAULT | (k as u64) << 8 | (addr as u64) << 32
}

/// The exception in a [`fault`] result.
fn exc_of(v: u64) -> Exc {
    match (v >> 8) & 0xFF {
        0 => Exc::AdEL,
        1 => Exc::AdES,
        2 => Exc::Ri,
        3 => Exc::Ov,
        4 => Exc::Trap,
        _ => Exc::CpU(((v >> 16) & 0xFFFF) as u32),
    }
}

#[inline(always)]
fn rs(c: &Cpu, o: &Op) -> u32 {
    c.r[(o.rs & 31) as usize]
}

#[inline(always)]
fn rt(c: &Cpu, o: &Op) -> u32 {
    c.r[(o.rt & 31) as usize]
}

/// ALU handlers: `name: value => destination field;`, with `s` and `t` the source registers.
/// The decoder never gives them r0 as the destination (those are `nop`).
macro_rules! alu {
    ($($name:ident: |$c:ident, $o:ident, $s:ident, $t:ident| $v:expr => $d:ident;)*) => {$(
        #[allow(unused_variables)]
        fn $name($c: &mut Cpu, _: &mut Memory, $o: &Op) -> u64 {
            let ($s, $t) = (rs($c, $o), rt($c, $o));
            $c.r[($o.$d & 31) as usize] = $v;
            NEXT
        }
    )*};
}

alu! {
    sll: |c, o, s, t| t << o.sa => rd;
    srl: |c, o, s, t| t >> o.sa => rd;
    rotr: |c, o, s, t| t.rotate_right(o.sa as u32) => rd;
    sra: |c, o, s, t| ((t as i32) >> o.sa) as u32 => rd;
    sllv: |c, o, s, t| t << (s & 31) => rd;
    srlv: |c, o, s, t| t >> (s & 31) => rd;
    rotrv: |c, o, s, t| t.rotate_right(s & 31) => rd;
    srav: |c, o, s, t| ((t as i32) >> (s & 31)) as u32 => rd;
    mfhi: |c, o, s, t| c.hi => rd;
    mflo: |c, o, s, t| c.lo => rd;
    clz: |c, o, s, t| s.leading_zeros() => rd;
    clo: |c, o, s, t| s.leading_ones() => rd;
    addu: |c, o, s, t| s.wrapping_add(t) => rd;
    subu: |c, o, s, t| s.wrapping_sub(t) => rd;
    and: |c, o, s, t| s & t => rd;
    or: |c, o, s, t| s | t => rd;
    xor: |c, o, s, t| s ^ t => rd;
    nor: |c, o, s, t| !(s | t) => rd;
    slt: |c, o, s, t| ((s as i32) < (t as i32)) as u32 => rd;
    sltu: |c, o, s, t| (s < t) as u32 => rd;
    max: |c, o, s, t| (s as i32).max(t as i32) as u32 => rd;
    min: |c, o, s, t| (s as i32).min(t as i32) as u32 => rd;
    addiu: |c, o, s, t| s.wrapping_add(o.imm) => rt;
    slti: |c, o, s, t| ((s as i32) < (o.imm as i32)) as u32 => rt;
    sltiu: |c, o, s, t| (s < o.imm) as u32 => rt;
    andi: |c, o, s, t| s & o.imm => rt;
    ori: |c, o, s, t| s | o.imm => rt;
    xori: |c, o, s, t| s ^ o.imm => rt;
    lui: |c, o, s, t| o.imm => rt;
}

fn nop(_: &mut Cpu, _: &mut Memory, _: &Op) -> u64 {
    NEXT
}

fn movz(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    if rt(c, o) == 0 {
        c.r[(o.rd & 31) as usize] = rs(c, o);
    }
    NEXT
}

fn movn(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    if rt(c, o) != 0 {
        c.r[(o.rd & 31) as usize] = rs(c, o);
    }
    NEXT
}

fn mthi(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    c.hi = rs(c, o);
    NEXT
}

fn mtlo(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    c.lo = rs(c, o);
    NEXT
}

/// HI/LO handlers: `name: |hilo, s, t| new hilo;`.
macro_rules! hilo {
    ($($name:ident: |$h:ident, $s:ident, $t:ident| $v:expr;)*) => {$(
        #[allow(unused_variables)]
        fn $name(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
            let ($h, $s, $t) = (c.hilo(), rs(c, o), rt(c, o));
            c.set_hilo($v);
            NEXT
        }
    )*};
}

hilo! {
    mult: |h, s, t| (s as i32 as i64 * t as i32 as i64) as u64;
    multu: |h, s, t| s as u64 * t as u64;
    madd: |h, s, t| h.wrapping_add((s as i32 as i64 * t as i32 as i64) as u64);
    maddu: |h, s, t| h.wrapping_add(s as u64 * t as u64);
    msub: |h, s, t| h.wrapping_sub((s as i32 as i64 * t as i32 as i64) as u64);
    msubu: |h, s, t| h.wrapping_sub(s as u64 * t as u64);
}

// Loads may target r0: `set` keeps it zero.
fn lb(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let v = m.read8(rs(c, o).wrapping_add(o.imm)) as i8 as i32 as u32;
    c.set((o.rt & 31) as usize, v);
    NEXT
}

fn lbu(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let v = m.read8(rs(c, o).wrapping_add(o.imm)) as u32;
    c.set((o.rt & 31) as usize, v);
    NEXT
}

fn lh(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let x = rs(c, o).wrapping_add(o.imm);
    if x & 1 != 0 {
        return fault(Exc::AdEL, x);
    }
    let v = m.read16(x) as i16 as i32 as u32;
    c.set((o.rt & 31) as usize, v);
    NEXT
}

fn lhu(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let x = rs(c, o).wrapping_add(o.imm);
    if x & 1 != 0 {
        return fault(Exc::AdEL, x);
    }
    let v = m.read16(x) as u32;
    c.set((o.rt & 31) as usize, v);
    NEXT
}

fn lw(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let x = rs(c, o).wrapping_add(o.imm);
    if x & 3 != 0 {
        return fault(Exc::AdEL, x);
    }
    let v = m.read32(x);
    c.set((o.rt & 31) as usize, v);
    NEXT
}

fn sb(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let x = rs(c, o).wrapping_add(o.imm);
    m.write8(x, rt(c, o) as u8);
    STORE | (x as u64) << 32
}

fn sh(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let x = rs(c, o).wrapping_add(o.imm);
    if x & 1 != 0 {
        return fault(Exc::AdES, x);
    }
    m.write16(x, rt(c, o) as u16);
    STORE | (x as u64) << 32
}

fn sw(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let x = rs(c, o).wrapping_add(o.imm);
    if x & 3 != 0 {
        return fault(Exc::AdES, x);
    }
    m.write32(x, rt(c, o));
    STORE | (x as u64) << 32
}

/// Branches: `name: |s, t| taken;`. A taken branch leaves its target in `next_pc`; an untaken
/// one goes on to its delay slot and past it.
macro_rules! branch {
    ($($name:ident: |$s:ident, $t:ident| $taken:expr;)*) => {$(
        #[allow(unused_variables)]
        fn $name(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
            let ($s, $t) = (rs(c, o), rt(c, o));
            if $taken {
                c.next_pc = o.imm;
                TAKEN
            } else {
                NEXT
            }
        }
    )*};
}

branch! {
    beq: |s, t| s == t;
    bne: |s, t| s != t;
    blez: |s, t| (s as i32) <= 0;
    bgtz: |s, t| (s as i32) > 0;
    bltz: |s, t| (s as i32) < 0;
    bgez: |s, t| (s as i32) >= 0;
    j: |s, t| true;
}

/// Branch-likelies: not taken, they nullify the delay slot.
macro_rules! likely {
    ($($name:ident: |$s:ident, $t:ident| $taken:expr;)*) => {$(
        #[allow(unused_variables)]
        fn $name(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
            let ($s, $t) = (rs(c, o), rt(c, o));
            if $taken {
                c.next_pc = o.imm;
                TAKEN
            } else {
                SKIP
            }
        }
    )*};
}

likely! {
    beql: |s, t| s == t;
    bnel: |s, t| s != t;
    blezl: |s, t| (s as i32) <= 0;
    bgtzl: |s, t| (s as i32) > 0;
    bltzl: |s, t| (s as i32) < 0;
    bgezl: |s, t| (s as i32) >= 0;
}

// The links are written whether or not the branch is taken, after the test reads rs.
fn bltzal(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let v = bltz(c, m, o);
    c.r[reg::RA] = o.a.wrapping_add(8);
    v
}

fn bgezal(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let v = bgez(c, m, o);
    c.r[reg::RA] = o.a.wrapping_add(8);
    v
}

fn bltzall(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let v = bltzl(c, m, o);
    c.r[reg::RA] = o.a.wrapping_add(8);
    v
}

fn bgezall(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let v = bgezl(c, m, o);
    c.r[reg::RA] = o.a.wrapping_add(8);
    v
}

fn jal(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    c.r[reg::RA] = o.a.wrapping_add(8);
    c.next_pc = o.imm;
    TAKEN
}

fn jr(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    c.next_pc = rs(c, o);
    TAKEN
}

fn jalr(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    let s = rs(c, o);
    c.set((o.rd & 31) as usize, o.a.wrapping_add(8));
    c.next_pc = s;
    TAKEN
}

/// An instruction without a decoded form, through `execute`, which sees the state `step` would
/// give it (only branches read it, and none runs here); `next_pc` is kept for the block.
#[inline(never)]
fn plain(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let keep = c.next_pc;
    c.pc = o.a.wrapping_add(4);
    c.next_pc = o.a.wrapping_add(8);
    let r = c.execute(m, o.raw, o.a);
    c.next_pc = keep;
    match r {
        Ok(Flow::Next) => NEXT,
        Ok(Flow::Stop(_)) => unreachable!("syscall and break end blocks"),
        Err((exc, addr)) => fault(exc, addr),
    }
}

/// A coprocessor operation's result as a handler's.
#[inline(always)]
fn done(r: Result<(), (Exc, u32)>) -> u64 {
    match r {
        Ok(()) => NEXT,
        Err((exc, addr)) => fault(exc, addr),
    }
}

// The FPU and VFPU straight to `execute`'s own functions (they read no pc but to report a
// fault, at the instruction): Burnout's race is ~38% of these. Their branches end blocks.
fn cop1(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    done(c.cop1_op(o.raw, (o.rs & 31) as usize, (o.rt & 31) as usize, o.a))
}

fn cop2(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    // No branch reaches here (BVF/BVT end blocks), so there is no target.
    done(c.cop2(o.raw, (o.rt & 31) as usize, o.a, 0))
}

fn vfpu(c: &mut Cpu, _: &mut Memory, o: &Op) -> u64 {
    done(c.vfpu_op(o.raw, o.a))
}

fn vfpu_load(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let base = rs(c, o);
    done(c.vfpu_mem(m, o.raw, base))
}

/// A VFPU store writes up to 16 bytes: the rest of the block is checked against memory.
fn vfpu_store(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    match vfpu_load(c, m, o) {
        NEXT => CHECK,
        v => v,
    }
}

fn lwc1(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let x = rs(c, o).wrapping_add(o.imm);
    if x & 3 != 0 {
        return fault(Exc::AdEL, x);
    }
    c.fpu.f[(o.rt & 31) as usize] = m.read32(x);
    NEXT
}

fn swc1(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    let x = rs(c, o).wrapping_add(o.imm);
    if x & 3 != 0 {
        return fault(Exc::AdES, x);
    }
    m.write32(x, c.fpu.f[(o.rt & 31) as usize]);
    STORE | (x as u64) << 32
}

/// `plain` for the instructions that may store.
fn plain_store(c: &mut Cpu, m: &mut Memory, o: &Op) -> u64 {
    match plain(c, m, o) {
        NEXT => CHECK,
        v => v,
    }
}

/// What an instruction does to a block.
#[derive(PartialEq, Eq)]
enum Class {
    Simple,
    /// A conditional branch: has a delay slot, and the block goes on past it.
    Branch,
    /// An unconditional branch: has a delay slot, and the block ends after it.
    Jump,
    /// Ends the block before itself.
    End,
}

/// Decodes `raw`, which sits at `a`.
fn decode(raw: u32, a: u32) -> (Op, Class) {
    let rs = ((raw >> 21) & 31) as u8;
    let rt = ((raw >> 16) & 31) as u8;
    let rd = ((raw >> 11) & 31) as u8;
    let sa = ((raw >> 6) & 31) as u8;
    let simm = sext16(raw & 0xFFFF);
    // Relative to the delay slot.
    let btarget = a.wrapping_add(4).wrapping_add(simm << 2);
    let mut imm = simm;
    let mut class = Class::Simple;
    // The register a pure ALU operation (no fault, no memory) writes: r0 makes it a nop.
    let mut dest = None;
    let h: H = match raw >> 26 {
        0x00 => match raw & 0x3F {
            0x0C | 0x0D => return (Op { raw, a, ..Op::default() }, Class::End),
            0x08 => {
                class = Class::Jump;
                jr
            }
            0x09 => {
                class = Class::Jump;
                jalr
            }
            f => {
                let (h, d): (H, u8) = match f {
                    0x00 => (sll, rd),
                    0x02 if rs == 1 => (rotr, rd),
                    0x02 => (srl, rd),
                    0x03 => (sra, rd),
                    0x04 => (sllv, rd),
                    0x06 if sa == 1 => (rotrv, rd),
                    0x06 => (srlv, rd),
                    0x07 => (srav, rd),
                    0x0A => (movz, rd),
                    0x0B => (movn, rd),
                    0x0F => (nop, 32),
                    0x10 => (mfhi, rd),
                    0x11 => (mthi, 32),
                    0x12 => (mflo, rd),
                    0x13 => (mtlo, 32),
                    0x16 => (clz, rd),
                    0x17 => (clo, rd),
                    0x18 => (mult, 32),
                    0x19 => (multu, 32),
                    0x1C => (madd, 32),
                    0x1D => (maddu, 32),
                    0x21 => (addu, rd),
                    0x23 => (subu, rd),
                    0x24 => (and, rd),
                    0x25 => (or, rd),
                    0x26 => (xor, rd),
                    0x27 => (nor, rd),
                    0x2A => (slt, rd),
                    0x2B => (sltu, rd),
                    0x2C => (max, rd),
                    0x2D => (min, rd),
                    0x2E => (msub, 32),
                    0x2F => (msubu, 32),
                    _ => (plain, 32),
                };
                dest = Some(d);
                h
            }
        },
        0x01 => {
            imm = btarget;
            // BGEZ & co on r0 always branch.
            class = if rs == 0 && rt & 1 != 0 { Class::Jump } else { Class::Branch };
            match rt {
                0x00 => bltz,
                0x01 => bgez,
                0x02 => bltzl,
                0x03 => bgezl,
                0x10 => bltzal,
                0x11 => bgezal,
                0x12 => bltzall,
                0x13 => bgezall,
                _ => {
                    class = Class::Simple;
                    plain
                }
            }
        }
        0x02 | 0x03 => {
            imm = (a.wrapping_add(4) & 0xF000_0000) | ((raw & 0x03FF_FFFF) << 2);
            class = Class::Jump;
            if raw >> 26 == 2 { j } else { jal }
        }
        op @ (0x04..=0x07 | 0x14..=0x17) => {
            imm = btarget;
            // BEQ and BEQL on one register always branch.
            class = if op & 0xF == 4 && rs == rt { Class::Jump } else { Class::Branch };
            [beq, bne, blez, bgtz, beql, bnel, blezl, bgtzl][(op as usize & 3) | ((op as usize >> 2) & 4)]
        }
        0x09 => {
            dest = Some(rt);
            addiu
        }
        0x0A => {
            dest = Some(rt);
            slti
        }
        0x0B => {
            dest = Some(rt);
            sltiu
        }
        op @ 0x0C..=0x0E => {
            imm = raw & 0xFFFF;
            dest = Some(rt);
            [andi, ori, xori][op as usize - 0x0C]
        }
        0x0F => {
            imm = raw << 16;
            dest = Some(rt);
            lui
        }
        0x11 | 0x12 if rs == 8 => return (Op { raw, a, ..Op::default() }, Class::End),
        0x20 => lb,
        0x21 => lh,
        0x23 => lw,
        0x24 => lbu,
        0x25 => lhu,
        0x28 => sb,
        0x29 => sh,
        0x2B => sw,
        0x2F => nop,
        0x11 => cop1,
        0x12 => cop2,
        0x31 => lwc1,
        0x39 => swc1,
        0x32 | 0x35 | 0x36 => vfpu_load,
        0x3A | 0x3D | 0x3E => vfpu_store,
        0x18 | 0x19 | 0x1B | 0x34 | 0x37 | 0x3C | 0x3F => vfpu,
        0x2A | 0x2E | 0x38 => plain_store,
        _ => plain,
    };
    let h = if dest == Some(0) { nop } else { h };
    (Op { h, rs, rt, rd, sa, imm, raw, a }, class)
}

#[derive(Clone)]
struct Slot {
    /// The address of the first instruction (unaligned when empty: matches no pc).
    pc: u32,
    /// Instructions in the block; 0 when the first cannot start one (`ops[0]` still holds its
    /// word, so the slot is rebuilt only when memory changes).
    n: u8,
    /// The epoch at which the words were last found current.
    epoch: u64,
    ops: [Op; MAX],
    /// The words decoded, as they sit in memory (little-endian): the block is current while
    /// memory holds the same bytes.
    words: [u8; 4 * MAX],
}

impl Default for Slot {
    fn default() -> Slot {
        Slot { pc: 1, n: 0, epoch: 0, ops: [Op::default(); MAX], words: [0; 4 * MAX] }
    }
}

#[inline(always)]
fn word(ram: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(ram[o..o + 4].try_into().unwrap())
}

impl Slot {
    /// Decodes the block at `pc`, which is at offset `off` in RAM.
    fn build(&mut self, ram: &[u8], pc: u32, off: usize) {
        self.pc = pc;
        let mut i = 0;
        while i < MAX && off + 4 * i + 4 <= ram.len() {
            let a = pc.wrapping_add(4 * i as u32);
            let (op, class) = decode(word(ram, off + 4 * i), a);
            if i == 0 {
                self.ops[0] = op;
                self.words[..4].copy_from_slice(&ram[off..off + 4]);
            }
            match class {
                Class::End => break,
                Class::Simple => {
                    self.ops[i] = op;
                    self.words[4 * i..4 * i + 4].copy_from_slice(&ram[off + 4 * i..off + 4 * i + 4]);
                    i += 1;
                }
                Class::Branch | Class::Jump => {
                    if i + 1 < MAX && off + 4 * i + 8 <= ram.len() {
                        let (slot, c) = decode(word(ram, off + 4 * i + 4), a.wrapping_add(4));
                        if c == Class::Simple {
                            self.ops[i] = op;
                            self.ops[i + 1] = slot;
                            self.words[4 * i..4 * i + 8].copy_from_slice(&ram[off + 4 * i..off + 4 * i + 8]);
                            i += 2;
                            if class == Class::Branch {
                                continue;
                            }
                        }
                    }
                    break;
                }
            }
        }
        self.n = i as u8;
    }

    /// Whether the words from instruction `from` to the end still hold what was decoded.
    #[inline(always)]
    fn current(&self, ram: &[u8], off: usize, from: usize) -> bool {
        let n = (self.n as usize).max(1);
        let (Some(m), Some(w)) = (ram.get(off + 4 * from..off + 4 * n), self.words.get(4 * from..4 * n)) else {
            return false;
        };
        // Inline, eight bytes at a time: blocks are short, and a memcmp call costs more than
        // the comparison.
        let ((m8, mt), (w8, wt)) = (m.as_chunks::<8>(), w.as_chunks::<8>());
        // The odd word, if any, as a word (a slice compare would call memcmp).
        let tail = match (mt.as_chunks::<4>().0.first(), wt.as_chunks::<4>().0.first()) {
            (Some(a), Some(b)) => u32::from_le_bytes(*a) == u32::from_le_bytes(*b),
            _ => true,
        };
        tail && m8.iter().zip(w8).all(|(a, b)| u64::from_le_bytes(*a) == u64::from_le_bytes(*b))
    }
}

/// The block cache. Cloning gives an empty one: blocks are rebuilt from memory.
pub struct Blocks {
    slots: Box<[Slot]>,
    /// Blocks decoded (a first build or a rebuild after memory changed or a slot was reused).
    pub built: u64,
    /// Instructions retired inside blocks (the rest were stepped).
    pub ran: u64,
    /// Moves on whenever code may have been written (see the module comment).
    epoch: u64,
    /// The memory last run against (its RAM's address) and its watched-write count then.
    memory: (usize, u64),
}

impl Blocks {
    pub fn new() -> Blocks {
        Blocks { slots: vec![Slot::default(); SLOTS].into_boxed_slice(), built: 0, ran: 0, epoch: 1, memory: (0, 0) }
    }
}

impl Default for Blocks {
    fn default() -> Blocks {
        Blocks::new()
    }
}

impl Clone for Blocks {
    fn clone(&self) -> Blocks {
        Blocks::new()
    }
}

impl Cpu {
    /// [`Cpu::run`] with the cache: blocks where they fit, `step` elsewhere.
    #[inline(never)]
    pub(super) fn run_blocks(&mut self, b: &mut Blocks, mem: &mut Memory, budget: u32) -> Stop {
        let mut left = budget;
        while left > 0 {
            // Code may have been written (or this is other memory): compare blocks again.
            let seen = (mem.ram.as_ptr() as usize, mem.watched_writes());
            if seen != b.memory {
                b.memory = seen;
                b.epoch += 1;
            }
            let pc = self.pc;
            let off = (pc & 0x1FFF_FFFF).wrapping_sub(RAM_BASE);
            if off < RAM_SIZE && pc & 3 == 0 && self.next_pc == pc.wrapping_add(4) {
                let slot = &mut b.slots[(pc >> 2) as usize & (SLOTS - 1)];
                if slot.pc != pc || (slot.epoch != b.epoch && !slot.current(&mem.ram, off as usize, 0)) {
                    slot.build(&mem.ram, pc, off as usize);
                    mem.watch(pc, 4 * (slot.n as u32).max(1));
                    b.built += 1;
                }
                slot.epoch = b.epoch;
                let n = slot.n as u32;
                if n > 0 && n <= left {
                    let mut stop = None;
                    let ran = self.block(slot, mem, off, &mut stop);
                    left -= ran;
                    b.ran += ran as u64;
                    match stop {
                        Some(s) => return s,
                        None => continue,
                    }
                }
            }
            if let Flow::Stop(s) = self.step_one(mem) {
                return s;
            }
            left -= 1;
        }
        Stop::Budget
    }

    /// Runs the block in `slot` (at RAM offset `off`). Returns the instructions retired, and
    /// leaves the stop, if any, in `stop`.
    #[inline(never)]
    fn block(&mut self, slot: &Slot, mem: &mut Memory, off: u32, stop: &mut Option<Stop>) -> u32 {
        let ops = &slot.ops[..slot.n as usize];
        let n = ops.len();
        // `ops[i]` runs next; `skipped` delay slots were nullified (they do not retire).
        let (mut i, mut skipped) = (0, 0);
        while i < n {
            let o = &ops[i];
            let v = (o.h)(self, mem, o);
            i += 1;
            if v == NEXT {
                continue;
            }
            match v & 0xFF {
                TAKEN => {
                    // The delay slot (the builder always takes it with its branch), then the
                    // target in `next_pc`. A store in the slot needs nothing: the block ends.
                    let d = &ops[i];
                    let v = (d.h)(self, mem, d);
                    if v & 0xFF == FAULT {
                        // `next_pc` keeps the target: the branch has happened, as in `step`.
                        return self.fault(v, d, i - skipped, stop);
                    }
                    let ran = i + 1 - skipped;
                    self.retired += ran as u64;
                    self.pc = self.next_pc;
                    self.next_pc = self.pc.wrapping_add(4);
                    return ran as u32;
                }
                SKIP => {
                    i += 1;
                    skipped += 1;
                }
                // A store that reached this block's words (physically): leave after it, with no
                // branch pending (a taken branch's slot is handled above).
                STORE => {
                    let x = (v >> 32) as u32;
                    if i < n && (x & 0x1FFF_FFFF).wrapping_sub(off + RAM_BASE) < 4 * n as u32 {
                        return self.leave(i - skipped, o.a.wrapping_add(4));
                    }
                }
                CHECK => {
                    if i < n && !slot.current(&mem.ram, off as usize, i) {
                        return self.leave(i - skipped, o.a.wrapping_add(4));
                    }
                }
                _ => {
                    self.next_pc = o.a.wrapping_add(4);
                    return self.fault(v, o, i - 1 - skipped, stop);
                }
            }
        }
        // Past the last op: the fall-through.
        let end = slot.pc.wrapping_add(4 * n as u32);
        self.leave(n - skipped, end)
    }

    /// Leaves a block after `ran` instructions, with no branch pending, at `pc`.
    #[inline(always)]
    fn leave(&mut self, ran: usize, pc: u32) -> u32 {
        self.retired += ran as u64;
        self.pc = pc;
        self.next_pc = pc.wrapping_add(4);
        ran as u32
    }

    /// The fault `v` in `o`, after `ran` instructions, as `step` reports it: `pc` at the
    /// instruction, `next_pc` (set by the caller) where it would have gone.
    #[cold]
    #[inline(never)]
    fn fault(&mut self, v: u64, o: &Op, ran: usize, stop: &mut Option<Stop>) -> u32 {
        self.retired += ran as u64;
        self.pc = o.a;
        *stop = Some(Stop::Fault(Fault { exc: exc_of(v), pc: o.a, addr: (v >> 32) as u32, op: o.raw }));
        ran as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: u32 = 0x0880_0000;
    const WORDS: u32 = 512;
    const DATA: u32 = 0x0890_0000;

    /// xorshift64*.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
        }

        fn below(&mut self, n: u32) -> u32 {
            self.next() % n
        }
    }

    /// A random instruction for the lockstep test. r29 points at DATA and r30 at CODE (never
    /// written: destinations are r0-r27 or r31); r25-r27 start as instruction words, for the
    /// stores into the code.
    fn random_op(g: &mut Rng) -> u32 {
        let dest = |g: &mut Rng| if g.below(16) == 0 { 31 } else { g.below(28) };
        let (s, t, d) = (g.below(32), g.below(32), dest(g));
        // Small immediates often, so comparisons meet equal operands.
        let imm = if g.below(3) == 0 { g.below(9).wrapping_sub(4) & 0xFFFF } else { g.next() & 0xFFFF };
        let i = |op: u32, rs: u32, rt: u32, imm: u32| op << 26 | rs << 21 | rt << 16 | (imm & 0xFFFF);
        match g.below(100) {
            0..30 => {
                const F: [u32; 35] = [
                    0x00, 0x02, 0x03, 0x04, 0x06, 0x07, 0x0A, 0x0B, 0x0F, 0x10, 0x11, 0x12, 0x13, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C,
                    0x1D, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F,
                ];
                let f = F[g.below(35) as usize];
                // ROTR and ROTRV are SRL and SRLV with rs or sa = 1.
                let s = if f == 0x02 && g.below(2) == 0 { 1 } else { s };
                let sa = if f == 0x06 && g.below(2) == 0 { 1 } else { g.below(32) };
                s << 21 | t << 16 | d << 11 | sa << 6 | f
            }
            30..50 => i(0x08 + g.below(8), s, dest(g), imm),
            50..70 => {
                const OPS: [u32; 16] = [0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x28, 0x29, 0x2A, 0x2B, 0x2E, 0x30, 0x31, 0x38, 0x39];
                let op = OPS[g.below(16) as usize];
                let rt = if op >= 0x28 { if g.below(3) == 0 { 25 + g.below(3) } else { t } } else { dest(g) };
                match g.below(10) {
                    // Mostly aligned, into DATA.
                    0..6 => i(op, 29, rt, g.below(0x400) & !3),
                    6 => i(op, 29, rt, g.below(0x400)),
                    // A store into the code.
                    7 | 8 => i(op, 30, rt, 4 * g.below(WORDS)),
                    _ => i(op, s, rt, imm),
                }
            }
            70..85 => {
                let off = (g.below(40) as i32 - 20) as u32;
                match g.below(6) {
                    0 | 1 => i([0x04, 0x05, 0x06, 0x07, 0x14, 0x15, 0x16, 0x17][g.below(8) as usize], s, t, off),
                    2 => i(0x01, s, [0x00, 0x01, 0x02, 0x03, 0x10, 0x11, 0x12, 0x13][g.below(8) as usize], off),
                    3 => (2 + g.below(2)) << 26 | (((CODE & 0x0FFF_FFFF) >> 2) + g.below(WORDS)),
                    4 => 31 << 21 | 0x08,           // jr ra
                    _ => 31 << 21 | d << 11 | 0x09, // jalr d, ra
                }
            }
            85..90 => {
                // EXT, INS, and the BSHFL group.
                let pos = g.below(32);
                match g.below(3) {
                    0 => 0x1F << 26 | s << 21 | d << 16 | g.below(32) << 11 | pos << 6,
                    1 => 0x1F << 26 | s << 21 | d << 16 | (pos + g.below(32 - pos)) << 11 | pos << 6 | 0x04,
                    _ => 0x1F << 26 | t << 16 | d << 11 | [0x02, 0x03, 0x10, 0x14, 0x18][g.below(5) as usize] << 6 | 0x20,
                }
            }
            90..95 => match g.below(16) {
                0 => 0x11 << 26 | 0x04 << 21 | t << 16 | g.below(32) << 11, // mtc1
                1 => 0x11 << 26 | d << 16 | g.below(32) << 11,              // mfc1
                2 => 0x11 << 26 | 0x10 << 21 | g.below(32) << 16 | g.below(32) << 11 | g.below(32) << 6, // add.s
                3 => 0x11 << 26 | 0x08 << 21 | g.below(4) << 16 | ((g.below(40) as i32 - 20) as u32 & 0xFFFF), // bc1*
                4 => 0x12 << 26 | 0x08 << 21 | g.below(8) << 18 | g.below(4) << 16 | 3, // bvf/bvt
                5 => 0x12 << 26 | 0x07 << 21 | t << 16 | g.below(0x100),    // mtv/mtvc
                6 => 0x12 << 26 | 0x03 << 21 | d << 16 | g.below(0x100),    // mfv/mfvc
                // lv.s, lv.q, sv.s, sv.q (and lvl/lvr, svl/svr) into DATA, now and then into the code.
                7..12 => {
                    let op = [0x32, 0x36, 0x35, 0x3A, 0x3E][g.below(5) as usize];
                    let base = if op >= 0x3A && g.below(4) == 0 { 30 } else { 29 };
                    let off = if base == 30 { 4 * g.below(WORDS) } else { g.below(0x400) } & 0xFFFC;
                    // Misaligned quads fault (the same in both).
                    let off = if op == 0x36 || op == 0x3E { if g.below(8) == 0 { off } else { off & !0xF } } else { off };
                    op << 26 | base << 21 | g.below(32) << 16 | off | g.below(4)
                }
                // The VFPU's operate spaces, any function and fields (undefined ones fault alike).
                _ => [0x18, 0x19, 0x1B, 0x34, 0x37, 0x3C, 0x3F][g.below(7) as usize] << 26 | (g.next() & 0x03FF_FFFF),
            },
            95..97 => g.below(0x10000) << 6 | (0x0C + g.below(2)), // syscall, break
            _ => 0,
        }
    }

    fn state(c: &Cpu) -> impl PartialEq + std::fmt::Debug {
        (
            c.r,
            c.hi,
            c.lo,
            c.pc,
            c.next_pc,
            c.retired,
            c.ll,
            c.fpu.f,
            c.fpu.fcr31,
            c.vfpu.cc,
            (c.vfpu.m, c.vfpu.pfxs, c.vfpu.pfxt, c.vfpu.pfxd, c.vfpu.rng),
        )
    }

    /// An sv.q that overwrites the next four instructions of its own block: they run as
    /// written (four `addiu r2`), not as decoded (`addiu r1`).
    #[test]
    fn a_vfpu_store_into_its_block_is_seen() {
        let mut mem = Memory::new();
        let addiu = |r: u32| 0x2400_0001 | r << 21 | r << 16;
        // sv.q C000, 16(r30), then seven addiu r1.
        mem.write32(CODE, 0x3E << 26 | 30 << 21 | 16);
        for k in 1..8 {
            mem.write32(CODE + 4 * k, addiu(1));
        }
        let mut plain = Cpu::default();
        plain.r[30] = CODE;
        plain.vfpu.m[0][..4].fill(addiu(2));
        plain.jump(CODE);
        let mut cached = plain.clone();
        cached.set_cached(true);
        let (mut pm, mut cm) = (mem.clone(), mem);
        // Twice: the second run finds the block built and current.
        for _ in 0..2 {
            for (c, m) in [(&mut plain, &mut pm), (&mut cached, &mut cm)] {
                c.r[1] = 0;
                c.r[2] = 0;
                c.jump(CODE);
                // The block runs on through the zero words (nops) to its 32 instructions,
                // and runs only when all of it fits the budget.
                c.run(m, 32);
            }
            assert_eq!((plain.r[1], plain.r[2]), (3, 4));
            assert_eq!(state(&plain), state(&cached));
        }
    }

    /// The cached interpreter against the plain one on random programs: every stop, the CPU
    /// state after every run, and memory.
    #[test]
    fn fast_matches_reference() {
        let (mut ran, mut retired) = (0, 0);
        for seed in 1..=40u64 {
            let mut g = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut mem = Memory::new();
            for k in 0..WORDS {
                let w = random_op(&mut g);
                mem.write32(CODE + 4 * k, w);
            }
            for k in 0..0x800 {
                mem.write8(DATA + k, g.next() as u8);
            }
            let mut plain = Cpu::default();
            for r in 1..32 {
                // Small values often (equal operands, short shifts), or anything.
                plain.r[r] = if g.below(2) == 0 { g.below(9).wrapping_sub(4) } else { g.next() };
            }
            for r in 25..28 {
                plain.r[r] = random_op(&mut g);
            }
            (plain.r[29], plain.r[30]) = (DATA, CODE);
            plain.jump(CODE);
            let mut cached = plain.clone();
            cached.set_cached(true);
            let (mut pm, mut cm) = (mem.clone(), mem);
            for step in 0..3000 {
                // Short runs, and long ones (one epoch for many blocks).
                let long = g.below(4) == 0;
                let budget = 1 + g.below(if long { 5000 } else { 300 });
                let (ps, cs) = (plain.run(&mut pm, budget), cached.run(&mut cm, budget));
                assert_eq!(ps, cs, "seed {seed} step {step}");
                assert_eq!(state(&plain), state(&cached), "seed {seed} step {step}");
                assert_eq!((pm.io_reads, pm.io_writes), (cm.io_reads, cm.io_writes), "seed {seed} step {step}");
                if step % 100 == 0 {
                    assert!(pm.ram() == cm.ram(), "seed {seed} step {step}: RAM differs");
                }
                // Back into the code after a fault, or when control has left it.
                let off = plain.pc.wrapping_sub(CODE);
                if matches!(ps, Stop::Fault(_)) || off >= 4 * WORDS {
                    let pc = CODE + 4 * g.below(WORDS);
                    plain.jump(pc);
                    cached.jump(pc);
                }
            }
            assert!(pm.ram() == cm.ram(), "seed {seed}: RAM differs");
            ran += cached.blocks.as_ref().unwrap().ran;
            retired += cached.retired;
        }
        // The cache was in use, not only stepped past.
        eprintln!("{ran} of {retired} instructions in blocks");
        assert!(ran * 2 > retired, "{ran} of {retired} instructions in blocks");
    }

    /// A store into another block, cached and current in the same run: it runs as written. By
    /// SW (decoded) and by SWL at offset 3, which writes the whole word (through `execute`).
    #[test]
    fn a_store_into_a_cached_block_is_seen() {
        let addiu = |rt: u32, rs: u32, imm: u32| 0x09 << 26 | rs << 21 | rt << 16 | (imm & 0xFFFF);
        let f = CODE + 0x40;
        for (store, on) in [(0x2B << 26, false), (0x2B << 26, true), (0x2A << 26 | 3, false), (0x2A << 26 | 3, true)] {
            let code = [
                addiu(10, 0, 3),                                 // t2 = 3
                0x03 << 26 | (f & 0x0FFF_FFFF) >> 2,             // loop: jal f
                0,                                               // nop
                store | 9 << 21 | 8 << 16,                       // sw t0, 0(t1): f's first instruction
                addiu(10, 10, 0xFFFF),                           // t2 -= 1
                0x05 << 26 | 10 << 21 | (-5i32 as u32 & 0xFFFF), // bne t2, zero, loop
                0,                                               // nop
                0x0D,                                            // break
            ];
            let mut mem = Memory::new();
            for (k, w) in code.iter().enumerate() {
                mem.write32(CODE + 4 * k as u32, *w);
            }
            // f: addiu v0, v0, 1 (becomes addiu v0, v0, 100); jr ra; nop.
            for (k, w) in [addiu(2, 2, 1), 31 << 21 | 0x08, 0].iter().enumerate() {
                mem.write32(f + 4 * k as u32, *w);
            }
            let mut cpu = Cpu::default();
            cpu.set_cached(on);
            (cpu.r[8], cpu.r[9]) = (addiu(2, 2, 100), f);
            cpu.jump(CODE);
            assert!(matches!(cpu.run(&mut mem, 1000), Stop::Break(_)));
            assert_eq!(cpu.r[2], 201, "store {store:08x}, cached {on}");
        }
    }

    /// Writes from outside the CPU (the kernel, file reads, the GE) into cached code, between
    /// runs: the next run sees them.
    #[test]
    fn a_write_from_outside_the_cpu_is_seen() {
        let addiu = |imm: u32| (0x09u32 << 26 | 2 << 16 | imm).to_le_bytes();
        let mut mem = Memory::new();
        mem.write32(CODE + 4, 0x0D);
        let mut cpu = Cpu::default();
        cpu.set_cached(true);
        for round in 0..2 {
            // Each write replaces the instruction before `break`; v0 says which one ran.
            for k in 0..4 {
                match k {
                    0 => assert!(mem.write_bytes(CODE, &addiu(1))),
                    // 24242424: addiu a0, at, 0x2424 (v0 untouched).
                    1 => assert!(mem.fill(CODE, 0x24, 4)),
                    2 => mem.slice_mut_n(CODE, 4).unwrap().copy_from_slice(&addiu(3)),
                    // A nop.
                    _ => assert!(mem.fill(CODE, 0, 4)),
                }
                cpu.r[2] = 0;
                cpu.jump(CODE);
                assert!(matches!(cpu.run(&mut mem, 10), Stop::Break(_)), "round {round}, write {k}");
                assert_eq!(cpu.r[2], [1, 0, 3, 0][k], "round {round}, write {k}");
            }
        }
    }

    /// A store into the block that is running: the instruction after it runs as written.
    #[test]
    fn a_store_into_the_running_block_is_seen() {
        let addiu = |rt: u32, imm: u32| 0x09 << 26 | rt << 16 | imm;
        for on in [false, true] {
            let mut mem = Memory::new();
            // sw t0, 12(t1); nop; nop; addiu v0, zero, 1 (becomes addiu v0, zero, 7); break.
            for (k, w) in [0x2B << 26 | 9 << 21 | 8 << 16 | 12, 0, 0, addiu(2, 1), 0x0D].iter().enumerate() {
                mem.write32(CODE + 4 * k as u32, *w);
            }
            let mut cpu = Cpu::default();
            cpu.set_cached(on);
            (cpu.r[8], cpu.r[9]) = (addiu(2, 7), CODE);
            for _ in 0..2 {
                // Twice: the second run enters a block built before the store.
                cpu.jump(CODE);
                mem.write32(CODE + 12, addiu(2, 1));
                assert!(matches!(cpu.run(&mut mem, 100), Stop::Break(_)));
                assert_eq!(cpu.r[2], 7, "cached {on}");
            }
        }
    }
}
