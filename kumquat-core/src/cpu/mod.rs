//! The Allegrex interpreter: MIPS32 plus the Allegrex extras, with the FPU (COP1) and the VFPU
//! (COP2) in their own files. Sources: the MIPS32 manuals and the public Allegrex documentation
//! (docs/CLEAN-ROOM.md). Started from a copy of Fig's R3000A (fig-core/src/cpu, Fig 98daaca),
//! which supplied the pipeline model and the instruction skeleton.
//!
//! Pipeline model: `pc` is the instruction about to run and `next_pc` the one after it, so a
//! branch only rewrites `next_pc` and its delay slot runs next. A branch-likely that is not
//! taken nullifies its delay slot: `pc` skips over it. The Allegrex has no load delay slot.
//!
//! The kernel is HLE: user code runs here and every `syscall` returns to the caller of
//! [`Cpu::run`] with its code, with `pc` already past it (in an import stub, at the caller's
//! return address). Exceptions do not vector anywhere: a fault stops the run and the kernel
//! reports it.

pub mod cache;
pub mod cop0;
pub mod disasm;
pub mod fpu;
#[cfg(test)]
mod tests;
pub mod vfpu;

use crate::mem::Memory;
use cop0::Cop0;

/// Register numbers by their MIPS ABI names.
pub mod reg {
    pub const V0: usize = 2;
    pub const V1: usize = 3;
    pub const A0: usize = 4;
    pub const A1: usize = 5;
    pub const A2: usize = 6;
    pub const A3: usize = 7;
    pub const T0: usize = 8;
    pub const T1: usize = 9;
    pub const T2: usize = 10;
    pub const T3: usize = 11;
    pub const K0: usize = 26;
    pub const K1: usize = 27;
    pub const GP: usize = 28;
    pub const SP: usize = 29;
    pub const FP: usize = 30;
    pub const RA: usize = 31;
}

/// Why the CPU stopped a fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Exc {
    /// A misaligned load or a fetch outside memory.
    AdEL,
    /// A misaligned store.
    AdES,
    /// A reserved or unimplemented instruction.
    Ri,
    /// Integer overflow (ADD, ADDI, SUB).
    Ov,
    /// A coprocessor instruction that is not implemented yet.
    CpU(u32),
    /// A trap instruction (the Allegrex has none of TEQ & co; kept for completeness).
    Trap,
}

/// A fault: the exception, the instruction's address and the bad address (for AdEL/AdES).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Fault {
    pub exc: Exc,
    pub pc: u32,
    pub addr: u32,
    pub op: u32,
}

/// Why [`Cpu::run`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Stop {
    /// The instruction budget ran out.
    Budget,
    /// A `syscall`, with its 20-bit code. `pc` is past it.
    Syscall(u32),
    /// A `break`, with its code. `pc` is past it.
    Break(u32),
    /// A fault; `pc` is left at the faulting instruction.
    Fault(Fault),
}

#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Cpu {
    /// r0-r31; r0 reads as zero.
    pub r: [u32; 32],
    pub hi: u32,
    pub lo: u32,
    /// The instruction about to execute, and the one after it.
    pub pc: u32,
    pub next_pc: u32,
    /// The FPU: 32 single-precision registers (as bits) and FCR31.
    pub fpu: fpu::Fpu,
    /// The VFPU (COP2).
    pub vfpu: vfpu::Vfpu,
    /// The LL/SC link bit.
    pub ll: bool,
    pub cop0: Cop0,
    /// Instructions retired.
    pub retired: u64,
    /// The block cache when the cached interpreter is on (cache.rs); `None` runs the plain
    /// interpreter, the reference. Not saved: blocks are rebuilt from memory.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub blocks: Option<cache::Blocks>,
    /// A debugging aid (kumquat-test --watch): loads and stores to [start, end) are recorded
    /// as (pc, address, is a store, ra) in `watch_hits`. Plain interpreter only; host-side.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub watch: Option<(u32, u32)>,
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub watch_hits: Vec<(u32, u32, bool, u32)>,
    /// A debugging aid (kumquat-test --break-at): each time pc reaches one of these, a
    /// [`BreakHit`] is recorded in `break_hits`. Plain interpreter only; host-side.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub breaks: Vec<u32>,
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub break_hits: Vec<BreakHit>,
}

/// A breakpoint reached (kumquat-test --break-at): the registers a caller chain needs, and the
/// call sites found on the stack.
#[derive(Clone, Debug)]
pub struct BreakHit {
    pub pc: u32,
    pub ra: u32,
    pub sp: u32,
    pub args: [u32; 4],
    pub v0: u32,
    /// Call sites (the jal/jalr) whose return addresses sit in the stack above sp, nearest
    /// first: a heuristic walk (a stale return address can show up), at most 12.
    pub chain: Vec<u32>,
}

impl Default for Cpu {
    fn default() -> Cpu {
        Cpu {
            r: [0; 32],
            hi: 0,
            lo: 0,
            pc: 0,
            next_pc: 4,
            fpu: fpu::Fpu::default(),
            vfpu: vfpu::Vfpu::default(),
            ll: false,
            cop0: Cop0::default(),
            retired: 0,
            blocks: None,
            watch: None,
            watch_hits: Vec::new(),
            breaks: Vec::new(),
            break_hits: Vec::new(),
        }
    }
}

impl std::fmt::Debug for Cpu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cpu").field("pc", &format_args!("{:08x}", self.pc)).field("r", &self.r).finish_non_exhaustive()
    }
}

#[inline(always)]
fn sext16(v: u32) -> u32 {
    v as u16 as i16 as i32 as u32
}

/// What one instruction asks of the run loop.
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
enum Flow {
    Next,
    Stop(Stop),
}

impl Cpu {
    /// Sets the PC to `pc`, with no branch pending.
    pub fn jump(&mut self, pc: u32) {
        self.pc = pc;
        self.next_pc = pc.wrapping_add(4);
    }

    #[inline(always)]
    fn set(&mut self, r: usize, v: u32) {
        self.r[r] = v;
        self.r[0] = 0;
    }

    #[inline(always)]
    fn branch(&mut self, taken: bool, target: u32) {
        if taken {
            self.next_pc = target;
        }
    }

    /// A branch-likely: not taken, it nullifies its delay slot.
    #[inline(always)]
    fn branch_likely(&mut self, taken: bool, target: u32) {
        if taken {
            self.next_pc = target;
        } else {
            self.pc = self.next_pc;
            self.next_pc = self.pc.wrapping_add(4);
        }
    }

    /// Turns the cached interpreter on or off (it starts off).
    pub fn set_cached(&mut self, on: bool) {
        self.blocks = on.then(cache::Blocks::new);
    }

    /// Runs up to `budget` instructions. Stops early on a syscall, a break or a fault.
    pub fn run(&mut self, mem: &mut Memory, budget: u32) -> Stop {
        if let Some(mut b) = self.blocks.take() {
            let stop = self.run_blocks(&mut b, mem, budget);
            self.blocks = Some(b);
            return stop;
        }
        self.run_plain(mem, budget)
    }

    #[inline(never)]
    fn run_plain(&mut self, mem: &mut Memory, budget: u32) -> Stop {
        if self.watch.is_some() || !self.breaks.is_empty() {
            return self.run_watched(mem, budget);
        }
        for _ in 0..budget {
            if let Flow::Stop(s) = self.step(mem) {
                return s;
            }
        }
        Stop::Budget
    }

    /// The call sites whose return addresses sit in the 1 KB of stack above `sp`.
    fn stack_chain(&self, mem: &Memory) -> Vec<u32> {
        let sp = self.r[29];
        let mut chain = Vec::new();
        for k in 0..256u32 {
            let w = mem.peek32(sp.wrapping_add(4 * k));
            if w & 3 != 0 || !(0x0880_0000..0x0A00_0000).contains(&(w & 0x1FFF_FFFF)) {
                continue;
            }
            let call = mem.peek32(w.wrapping_sub(8));
            let jal = call >> 26 == 3;
            let jalr = call >> 26 == 0 && call & 0x3F == 9;
            if jal || jalr {
                chain.push(w.wrapping_sub(8));
                if chain.len() == 12 {
                    break;
                }
            }
        }
        chain
    }

    /// The plain interpreter, noting each load and store that reaches the watched range and
    /// each breakpoint reached.
    #[inline(never)]
    fn run_watched(&mut self, mem: &mut Memory, budget: u32) -> Stop {
        let (lo, hi) = self.watch.unwrap_or((1, 0));
        for _ in 0..budget {
            let pc = self.pc;
            if self.breaks.contains(&pc) {
                let r = &self.r;
                let hit = BreakHit { pc, ra: r[31], sp: r[29], args: [r[4], r[5], r[6], r[7]], v0: r[2], chain: self.stack_chain(mem) };
                self.break_hits.push(hit);
            }
            let op = mem.read_bytes(pc, 4);
            let op = u32::from_le_bytes([op[0], op[1], op[2], op[3]]);
            let opc = op >> 26;
            // Loads 0x20-0x27 (and LL 0x30, LWC1 0x31, LV.S 0x32, LV.Q 0x36); stores 0x28-0x2E
            // (and SC 0x38, SWC1 0x39, SV.S 0x3A, SV.Q 0x3E).
            let store = match opc {
                0x20..=0x27 | 0x30 | 0x31 | 0x32 | 0x36 => Some(false),
                0x28..=0x2E | 0x38 | 0x39 | 0x3A | 0x3E => Some(true),
                _ => None,
            };
            if let Some(store) = store {
                let base = self.r[((op >> 21) & 31) as usize];
                let off = if matches!(opc, 0x32 | 0x36 | 0x3A | 0x3E) { (op & 0xFFFC) as i16 as i32 } else { op as i16 as i32 };
                let phys = base.wrapping_add(off as u32) & 0x1FFF_FFFF;
                if phys >= lo & 0x1FFF_FFFF && phys < hi & 0x1FFF_FFFF {
                    self.watch_hits.push((pc, phys, store, self.r[31]));
                }
            }
            if let Flow::Stop(s) = self.step(mem) {
                return s;
            }
        }
        Stop::Budget
    }

    /// One instruction, out of line (the cached interpreter's way between blocks).
    #[inline(never)]
    fn step_one(&mut self, mem: &mut Memory) -> Flow {
        self.step(mem)
    }

    /// Executes one instruction.
    #[inline(always)]
    fn step(&mut self, mem: &mut Memory) -> Flow {
        let pc = self.pc;
        let op = match mem.slice(pc) {
            Some(s) if pc & 3 == 0 && s.len() >= 4 => u32::from_le_bytes([s[0], s[1], s[2], s[3]]),
            _ => return Flow::Stop(Stop::Fault(Fault { exc: Exc::AdEL, pc, addr: pc, op: 0 })),
        };
        self.pc = self.next_pc;
        self.next_pc = self.pc.wrapping_add(4);
        self.retired += 1;
        match self.execute(mem, op, pc) {
            Ok(f) => f,
            Err((exc, addr)) => {
                // Undo the fetch: the fault is reported at the instruction. (A fault in a delay
                // slot reports the slot; the branch has already happened, as on hardware.)
                self.retired -= 1;
                self.next_pc = self.pc;
                self.pc = pc;
                Flow::Stop(Stop::Fault(Fault { exc, pc, addr, op }))
            }
        }
    }

    /// Executes `op` at `pc`; `Err` is a fault with its bad address.
    #[inline(always)]
    fn execute(&mut self, mem: &mut Memory, op: u32, pc: u32) -> Result<Flow, (Exc, u32)> {
        let rs = ((op >> 21) & 31) as usize;
        let rt = ((op >> 16) & 31) as usize;
        let imm = op & 0xFFFF;
        let simm = sext16(imm);
        let s = self.r[rs];
        let t = self.r[rt];
        // A branch's target is relative to its delay slot, which `self.pc` now holds.
        let btarget = self.pc.wrapping_add(simm << 2);
        match op >> 26 {
            0x00 => return self.special(op, rs, rt, pc),
            0x01 => {
                // REGIMM: bit 16 = GEZ/LTZ, bit 17 = likely, bit 20 = link (r31 always written).
                let ge = rt & 1 != 0;
                let taken = ((s as i32) >= 0) == ge;
                match rt {
                    0x00 | 0x01 => self.branch(taken, btarget),
                    0x02 | 0x03 => self.branch_likely(taken, btarget),
                    0x10 | 0x11 => {
                        self.set(reg::RA, pc.wrapping_add(8));
                        self.branch(taken, btarget);
                    }
                    0x12 | 0x13 => {
                        self.set(reg::RA, pc.wrapping_add(8));
                        self.branch_likely(taken, btarget);
                    }
                    _ => return Err((Exc::Ri, pc)),
                }
            }
            0x02 => self.branch(true, (self.pc & 0xF000_0000) | ((op & 0x03FF_FFFF) << 2)),
            0x03 => {
                self.set(reg::RA, pc.wrapping_add(8));
                self.branch(true, (self.pc & 0xF000_0000) | ((op & 0x03FF_FFFF) << 2));
            }
            0x04 => self.branch(s == t, btarget),
            0x05 => self.branch(s != t, btarget),
            0x06 => self.branch((s as i32) <= 0, btarget),
            0x07 => self.branch((s as i32) > 0, btarget),
            0x08 => match (s as i32).checked_add(simm as i32) {
                Some(v) => self.set(rt, v as u32),
                None => return Err((Exc::Ov, pc)),
            },
            0x09 => self.set(rt, s.wrapping_add(simm)),
            0x0A => self.set(rt, ((s as i32) < (simm as i32)) as u32),
            0x0B => self.set(rt, (s < simm) as u32),
            0x0C => self.set(rt, s & imm),
            0x0D => self.set(rt, s | imm),
            0x0E => self.set(rt, s ^ imm),
            0x0F => self.set(rt, imm << 16),
            0x10 => self.cop0_op(op, rs, rt, pc)?,
            0x11 => self.cop1_op(op, rs, rt, pc)?,
            0x14 => self.branch_likely(s == t, btarget),
            0x15 => self.branch_likely(s != t, btarget),
            0x16 => self.branch_likely((s as i32) <= 0, btarget),
            0x17 => self.branch_likely((s as i32) > 0, btarget),
            0x1C => self.special2(op, pc)?,
            0x1F => self.special3(op, rs, rt, pc)?,
            0x20 => {
                let a = s.wrapping_add(simm);
                self.set(rt, mem.read8(a) as i8 as i32 as u32);
            }
            0x21 => {
                let a = s.wrapping_add(simm);
                if a & 1 != 0 {
                    return Err((Exc::AdEL, a));
                }
                self.set(rt, mem.read16(a) as i16 as i32 as u32);
            }
            0x22 => {
                let a = s.wrapping_add(simm);
                let word = mem.read32(a & !3);
                let sh = (a & 3) * 8;
                // [N*4+k]: the upper (k+1) bytes of rt from memory bytes 0..k.
                let keep = 0x00FF_FFFFu32.checked_shr(sh).unwrap_or(0);
                self.set(rt, (t & keep) | (word << (24 - sh)));
            }
            0x23 => {
                let a = s.wrapping_add(simm);
                if a & 3 != 0 {
                    return Err((Exc::AdEL, a));
                }
                self.set(rt, mem.read32(a));
            }
            0x24 => {
                let a = s.wrapping_add(simm);
                self.set(rt, mem.read8(a) as u32);
            }
            0x25 => {
                let a = s.wrapping_add(simm);
                if a & 1 != 0 {
                    return Err((Exc::AdEL, a));
                }
                self.set(rt, mem.read16(a) as u32);
            }
            0x26 => {
                let a = s.wrapping_add(simm);
                let word = mem.read32(a & !3);
                let sh = (a & 3) * 8;
                // [N*4+k]: the lower (4-k) bytes of rt from memory bytes k..3.
                let keep = 0xFFFF_FF00u32.checked_shl(24 - sh).unwrap_or(0);
                self.set(rt, (t & keep) | (word >> sh));
            }
            0x28 => mem.write8(s.wrapping_add(simm), t as u8),
            0x29 => {
                let a = s.wrapping_add(simm);
                if a & 1 != 0 {
                    return Err((Exc::AdES, a));
                }
                mem.write16(a, t as u16);
            }
            0x2A => {
                let a = s.wrapping_add(simm);
                let k = a & 3;
                // [N*4+k]: rt's upper (k+1) bytes go to memory bytes 0..k.
                let mask = 0xFFFF_FFFFu32 >> (24 - k * 8);
                let old = mem.read32(a & !3);
                mem.write32(a & !3, (old & !mask) | ((t >> (24 - k * 8)) & mask));
            }
            0x2B => {
                let a = s.wrapping_add(simm);
                if a & 3 != 0 {
                    return Err((Exc::AdES, a));
                }
                mem.write32(a, t);
            }
            0x2E => {
                let a = s.wrapping_add(simm);
                let k = a & 3;
                // [N*4+k]: rt's lower (4-k) bytes go to memory bytes k..3.
                let mask = 0xFFFF_FFFFu32 << (k * 8);
                let old = mem.read32(a & !3);
                mem.write32(a & !3, (old & !mask) | ((t << (k * 8)) & mask));
            }
            // CACHE: the caches are not emulated (the HLE kernel keeps memory coherent).
            0x2F => {}
            0x30 => {
                // LL: a load that sets the link bit.
                let a = s.wrapping_add(simm);
                if a & 3 != 0 {
                    return Err((Exc::AdEL, a));
                }
                self.set(rt, mem.read32(a));
                self.ll = true;
            }
            0x31 => {
                let a = s.wrapping_add(simm);
                if a & 3 != 0 {
                    return Err((Exc::AdEL, a));
                }
                self.fpu.f[rt] = mem.read32(a);
            }
            0x38 => {
                // SC: stores only while the link holds, and reports whether it did. One CPU and
                // no interrupts between, so the link breaks only on a thread switch (the kernel
                // clears `ll`).
                let a = s.wrapping_add(simm);
                if a & 3 != 0 {
                    return Err((Exc::AdES, a));
                }
                if self.ll {
                    mem.write32(a, t);
                }
                self.set(rt, self.ll as u32);
                self.ll = false;
            }
            0x39 => {
                let a = s.wrapping_add(simm);
                if a & 3 != 0 {
                    return Err((Exc::AdES, a));
                }
                mem.write32(a, self.fpu.f[rt]);
            }
            // The VFPU (vfpu.rs): COP2, its loads and stores, and its operate spaces.
            0x12 => self.cop2(op, rt, pc, btarget)?,
            0x32 | 0x35 | 0x36 | 0x3A | 0x3D | 0x3E => self.vfpu_mem(mem, op, s)?,
            0x18 | 0x19 | 0x1B | 0x34 | 0x37 | 0x3C | 0x3F => self.vfpu_op(op, pc)?,
            _ => return Err((Exc::Ri, pc)),
        }
        Ok(Flow::Next)
    }

    #[inline(always)]
    fn special(&mut self, op: u32, rs: usize, rt: usize, pc: u32) -> Result<Flow, (Exc, u32)> {
        let rd = ((op >> 11) & 31) as usize;
        let s = self.r[rs];
        let t = self.r[rt];
        let sa = (op >> 6) & 31;
        match op & 0x3F {
            0x00 => self.set(rd, t << sa),
            // SRL, or ROTR when rs = 1.
            0x02 if rs == 1 => self.set(rd, t.rotate_right(sa)),
            0x02 => self.set(rd, t >> sa),
            0x03 => self.set(rd, ((t as i32) >> sa) as u32),
            0x04 => self.set(rd, t << (s & 31)),
            // SRLV, or ROTRV when sa = 1.
            0x06 if sa == 1 => self.set(rd, t.rotate_right(s & 31)),
            0x06 => self.set(rd, t >> (s & 31)),
            0x07 => self.set(rd, ((t as i32) >> (s & 31)) as u32),
            0x08 => self.branch(true, s),
            0x09 => {
                self.set(rd, pc.wrapping_add(8));
                self.branch(true, s);
            }
            0x0A => {
                if t == 0 {
                    self.set(rd, s);
                }
            }
            0x0B => {
                if t != 0 {
                    self.set(rd, s);
                }
            }
            0x0C => return Ok(Flow::Stop(Stop::Syscall((op >> 6) & 0xF_FFFF))),
            0x0D => return Ok(Flow::Stop(Stop::Break((op >> 6) & 0xF_FFFF))),
            0x0F => {} // SYNC
            0x10 => self.set(rd, self.hi),
            0x11 => self.hi = s,
            0x12 => self.set(rd, self.lo),
            0x13 => self.lo = s,
            0x16 => self.set(rd, s.leading_zeros()),
            0x17 => self.set(rd, s.leading_ones()),
            0x18 => self.set_hilo((s as i32 as i64 * t as i32 as i64) as u64),
            0x19 => self.set_hilo(s as u64 * t as u64),
            0x1A => {
                let (n, d) = (s as i32, t as i32);
                // Division by zero leaves the R3000's results (documented exclusion: not
                // observed on hardware yet, COMPAT "CPU").
                (self.hi, self.lo) = if d == 0 {
                    (s, if n >= 0 { 0xFFFF_FFFF } else { 1 })
                } else if n == i32::MIN && d == -1 {
                    (0, 0x8000_0000)
                } else {
                    ((n % d) as u32, (n / d) as u32)
                };
            }
            0x1B => (self.hi, self.lo) = if t == 0 { (s, 0xFFFF_FFFF) } else { (s % t, s / t) },
            0x1C => self.set_hilo(self.hilo().wrapping_add((s as i32 as i64 * t as i32 as i64) as u64)),
            0x1D => self.set_hilo(self.hilo().wrapping_add(s as u64 * t as u64)),
            0x20 => match (s as i32).checked_add(t as i32) {
                Some(v) => self.set(rd, v as u32),
                None => return Err((Exc::Ov, pc)),
            },
            0x21 => self.set(rd, s.wrapping_add(t)),
            0x22 => match (s as i32).checked_sub(t as i32) {
                Some(v) => self.set(rd, v as u32),
                None => return Err((Exc::Ov, pc)),
            },
            0x23 => self.set(rd, s.wrapping_sub(t)),
            0x24 => self.set(rd, s & t),
            0x25 => self.set(rd, s | t),
            0x26 => self.set(rd, s ^ t),
            0x27 => self.set(rd, !(s | t)),
            0x2A => self.set(rd, ((s as i32) < (t as i32)) as u32),
            0x2B => self.set(rd, (s < t) as u32),
            0x2C => self.set(rd, (s as i32).max(t as i32) as u32),
            0x2D => self.set(rd, (s as i32).min(t as i32) as u32),
            0x2E => self.set_hilo(self.hilo().wrapping_sub((s as i32 as i64 * t as i32 as i64) as u64)),
            0x2F => self.set_hilo(self.hilo().wrapping_sub(s as u64 * t as u64)),
            _ => return Err((Exc::Ri, pc)),
        }
        Ok(Flow::Next)
    }

    #[inline(always)]
    fn hilo(&self) -> u64 {
        (self.hi as u64) << 32 | self.lo as u64
    }

    #[inline(always)]
    fn set_hilo(&mut self, v: u64) {
        self.hi = (v >> 32) as u32;
        self.lo = v as u32;
    }

    /// SPECIAL2 (opcode 1Ch): HALT, MFIC, MTIC. Kernel-only: user code never gets here.
    #[cold]
    #[inline(never)]
    fn special2(&mut self, op: u32, pc: u32) -> Result<(), (Exc, u32)> {
        let _ = op;
        Err((Exc::Ri, pc))
    }

    /// SPECIAL3 (opcode 1Fh): EXT, INS and the BSHFL group.
    #[inline(never)]
    fn special3(&mut self, op: u32, rs: usize, rt: usize, pc: u32) -> Result<(), (Exc, u32)> {
        let rd = ((op >> 11) & 31) as usize;
        let sa = (op >> 6) & 31;
        let s = self.r[rs];
        let t = self.r[rt];
        match op & 0x3F {
            0x00 => {
                // EXT rt, rs, pos, size: size-1 in rd, pos in sa.
                let size = rd as u32 + 1;
                let mask = if size >= 32 { u32::MAX } else { (1 << size) - 1 };
                self.set(rt, (s >> sa) & mask);
            }
            0x04 => {
                // INS rt, rs, pos, size: msb (pos+size-1) in rd, pos in sa.
                let msb = rd as u32;
                if msb < sa {
                    return Ok(()); // UNPREDICTABLE in MIPS32: leave rt.
                }
                let size = msb - sa + 1;
                let mask = if size >= 32 { u32::MAX } else { ((1u32 << size) - 1) << sa };
                self.set(rt, (t & !mask) | ((s << sa) & mask));
            }
            0x20 => match sa {
                0x02 => self.set(rd, ((t & 0x00FF_00FF) << 8) | ((t >> 8) & 0x00FF_00FF)), // WSBH
                0x03 => self.set(rd, t.swap_bytes()),                                      // WSBW
                0x10 => self.set(rd, t as u8 as i8 as i32 as u32),                         // SEB
                0x14 => self.set(rd, t.reverse_bits()),                                    // BITREV
                0x18 => self.set(rd, t as u16 as i16 as i32 as u32),                       // SEH
                _ => return Err((Exc::Ri, pc)),
            },
            _ => return Err((Exc::Ri, pc)),
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn cop0_op(&mut self, op: u32, rs: usize, rt: usize, pc: u32) -> Result<(), (Exc, u32)> {
        let rd = ((op >> 11) & 31) as usize;
        match rs {
            0x00 => self.set(rt, self.cop0.read(rd)),
            0x04 => self.cop0.write(rd, self.r[rt]),
            _ => return Err((Exc::Ri, pc)),
        }
        Ok(())
    }

    #[inline(never)]
    fn cop1_op(&mut self, op: u32, rs: usize, rt: usize, pc: u32) -> Result<(), (Exc, u32)> {
        match rs {
            0x00 => self.set(rt, self.fpu.f[((op >> 11) & 31) as usize]),
            0x02 => self.set(rt, self.fpu.cfc1(((op >> 11) & 31) as usize)),
            0x04 => self.fpu.f[((op >> 11) & 31) as usize] = self.r[rt],
            0x06 => self.fpu.ctc1(((op >> 11) & 31) as usize, self.r[rt]),
            0x08 => {
                // BC1F / BC1T / BC1FL / BC1TL.
                let taken = self.fpu.cond() == (rt & 1 != 0);
                let target = self.pc.wrapping_add(sext16(op & 0xFFFF) << 2);
                if rt & 2 != 0 {
                    self.branch_likely(taken, target);
                } else {
                    self.branch(taken, target);
                }
            }
            0x10 => {
                if !self.fpu.single(op) {
                    return Err((Exc::Ri, pc));
                }
            }
            0x14 => {
                if !self.fpu.word(op) {
                    return Err((Exc::Ri, pc));
                }
            }
            _ => return Err((Exc::Ri, pc)),
        }
        Ok(())
    }
}
