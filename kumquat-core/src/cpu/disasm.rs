//! A one-line disassembler for traces, in the native syntax (from Fig's, plus the Allegrex
//! extras and the FPU). VFPU ops print as `vfpu`.

const R: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "s0", "s1", "s2", "s3", "s4", "s5",
    "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp", "ra",
];

/// Disassembles `op` at `pc`.
pub fn disasm(op: u32, pc: u32) -> String {
    let rs = R[((op >> 21) & 31) as usize];
    let rt = R[((op >> 16) & 31) as usize];
    let rd = R[((op >> 11) & 31) as usize];
    let sa = (op >> 6) & 31;
    let imm = op & 0xFFFF;
    let simm = imm as u16 as i16 as i32;
    let btarget = pc.wrapping_add(4).wrapping_add((simm << 2) as u32);
    let jtarget = (pc.wrapping_add(4) & 0xF000_0000) | ((op & 0x03FF_FFFF) << 2);
    let mem = |m: &str| format!("{m} {rt}, {simm}({rs})");
    let ft = (op >> 16) & 31;
    let fs = (op >> 11) & 31;
    let fd = (op >> 6) & 31;
    match op >> 26 {
        0x00 => match op & 0x3F {
            0x00 if op == 0 => "nop".into(),
            0x00 => format!("sll {rd}, {rt}, {sa}"),
            0x02 if (op >> 21) & 31 == 1 => format!("rotr {rd}, {rt}, {sa}"),
            0x02 => format!("srl {rd}, {rt}, {sa}"),
            0x03 => format!("sra {rd}, {rt}, {sa}"),
            0x04 => format!("sllv {rd}, {rt}, {rs}"),
            0x06 if sa == 1 => format!("rotrv {rd}, {rt}, {rs}"),
            0x06 => format!("srlv {rd}, {rt}, {rs}"),
            0x07 => format!("srav {rd}, {rt}, {rs}"),
            0x08 => format!("jr {rs}"),
            0x09 => format!("jalr {rd}, {rs}"),
            0x0A => format!("movz {rd}, {rs}, {rt}"),
            0x0B => format!("movn {rd}, {rs}, {rt}"),
            0x0C => format!("syscall {:#x}", (op >> 6) & 0xF_FFFF),
            0x0D => format!("break {:#x}", (op >> 6) & 0xF_FFFF),
            0x0F => "sync".into(),
            0x10 => format!("mfhi {rd}"),
            0x11 => format!("mthi {rs}"),
            0x12 => format!("mflo {rd}"),
            0x13 => format!("mtlo {rs}"),
            0x16 => format!("clz {rd}, {rs}"),
            0x17 => format!("clo {rd}, {rs}"),
            f @ (0x18..=0x1D) => {
                let n = ["mult", "multu", "div", "divu", "madd", "maddu"][(f - 0x18) as usize];
                format!("{n} {rs}, {rt}")
            }
            f @ (0x20..=0x27 | 0x2A | 0x2B | 0x2C | 0x2D) => {
                let n = ["add", "addu", "sub", "subu", "and", "or", "xor", "nor", "", "", "slt", "sltu", "max", "min"][(f - 0x20) as usize];
                format!("{n} {rd}, {rs}, {rt}")
            }
            0x2E => format!("msub {rs}, {rt}"),
            0x2F => format!("msubu {rs}, {rt}"),
            _ => format!(".word {op:08x}"),
        },
        0x01 => {
            let t = (op >> 16) & 31;
            let n = match t {
                0x00 => "bltz",
                0x01 => "bgez",
                0x02 => "bltzl",
                0x03 => "bgezl",
                0x10 => "bltzal",
                0x11 => "bgezal",
                0x12 => "bltzall",
                0x13 => "bgezall",
                _ => return format!(".word {op:08x}"),
            };
            format!("{n} {rs}, {btarget:08x}")
        }
        0x02 => format!("j {jtarget:08x}"),
        0x03 => format!("jal {jtarget:08x}"),
        0x04 => format!("beq {rs}, {rt}, {btarget:08x}"),
        0x05 => format!("bne {rs}, {rt}, {btarget:08x}"),
        0x06 => format!("blez {rs}, {btarget:08x}"),
        0x07 => format!("bgtz {rs}, {btarget:08x}"),
        0x08 => format!("addi {rt}, {rs}, {simm}"),
        0x09 => format!("addiu {rt}, {rs}, {simm}"),
        0x0A => format!("slti {rt}, {rs}, {simm}"),
        0x0B => format!("sltiu {rt}, {rs}, {simm}"),
        0x0C => format!("andi {rt}, {rs}, {imm:#x}"),
        0x0D => format!("ori {rt}, {rs}, {imm:#x}"),
        0x0E => format!("xori {rt}, {rs}, {imm:#x}"),
        0x0F => format!("lui {rt}, {imm:#x}"),
        0x10 => match (op >> 21) & 31 {
            0 => format!("mfc0 {rt}, ${fs}"),
            4 => format!("mtc0 {rt}, ${fs}"),
            _ => format!(".word {op:08x}"),
        },
        0x11 => match (op >> 21) & 31 {
            0 => format!("mfc1 {rt}, $f{fs}"),
            2 => format!("cfc1 {rt}, $fcr{fs}"),
            4 => format!("mtc1 {rt}, $f{fs}"),
            6 => format!("ctc1 {rt}, $fcr{fs}"),
            8 => {
                let n = ["bc1f", "bc1t", "bc1fl", "bc1tl"][(ft & 3) as usize];
                format!("{n} {btarget:08x}")
            }
            0x10 => match op & 0x3F {
                f @ 0..=7 => {
                    let n = ["add.s", "sub.s", "mul.s", "div.s", "sqrt.s", "abs.s", "mov.s", "neg.s"][f as usize];
                    if f < 4 { format!("{n} $f{fd}, $f{fs}, $f{ft}") } else { format!("{n} $f{fd}, $f{fs}") }
                }
                f @ 0x0C..=0x0F => {
                    let n = ["round.w.s", "trunc.w.s", "ceil.w.s", "floor.w.s"][(f - 0x0C) as usize];
                    format!("{n} $f{fd}, $f{fs}")
                }
                0x24 => format!("cvt.w.s $f{fd}, $f{fs}"),
                c @ 0x30..=0x3F => {
                    let n = ["f", "un", "eq", "ueq", "olt", "ult", "ole", "ule", "sf", "ngle", "seq", "ngl", "lt", "nge", "le", "ngt"]
                        [(c - 0x30) as usize];
                    format!("c.{n}.s $f{fs}, $f{ft}")
                }
                _ => format!(".word {op:08x}"),
            },
            0x14 if op & 0x3F == 0x20 => format!("cvt.s.w $f{fd}, $f{fs}"),
            _ => format!(".word {op:08x}"),
        },
        0x14 => format!("beql {rs}, {rt}, {btarget:08x}"),
        0x15 => format!("bnel {rs}, {rt}, {btarget:08x}"),
        0x16 => format!("blezl {rs}, {btarget:08x}"),
        0x17 => format!("bgtzl {rs}, {btarget:08x}"),
        0x1F => {
            let msb = (op >> 11) & 31;
            match op & 0x3F {
                0x00 => format!("ext {rt}, {rs}, {sa}, {}", msb + 1),
                0x04 => format!("ins {rt}, {rs}, {sa}, {}", msb + 1 - sa),
                0x20 => match sa {
                    0x02 => format!("wsbh {rd}, {rt}"),
                    0x03 => format!("wsbw {rd}, {rt}"),
                    0x10 => format!("seb {rd}, {rt}"),
                    0x14 => format!("bitrev {rd}, {rt}"),
                    0x18 => format!("seh {rd}, {rt}"),
                    _ => format!(".word {op:08x}"),
                },
                _ => format!(".word {op:08x}"),
            }
        }
        0x20 => mem("lb"),
        0x21 => mem("lh"),
        0x22 => mem("lwl"),
        0x23 => mem("lw"),
        0x24 => mem("lbu"),
        0x25 => mem("lhu"),
        0x26 => mem("lwr"),
        0x28 => mem("sb"),
        0x29 => mem("sh"),
        0x2A => mem("swl"),
        0x2B => mem("sw"),
        0x2E => mem("swr"),
        0x2F => format!("cache {:#x}, {simm}({rs})", ft),
        0x30 => mem("ll"),
        0x31 => format!("lwc1 $f{ft}, {simm}({rs})"),
        0x38 => mem("sc"),
        0x39 => format!("swc1 $f{ft}, {simm}({rs})"),
        0x12 | 0x18 | 0x19 | 0x1B | 0x32 | 0x34..=0x37 | 0x3A | 0x3C..=0x3F => format!("vfpu {op:08x}"),
        _ => format!(".word {op:08x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::disasm;

    #[test]
    fn a_few_lines() {
        assert_eq!(disasm(0, 0), "nop");
        assert_eq!(disasm(0x8FBF_0010, 0), "lw ra, 16(sp)");
        assert_eq!(disasm(0x0E20_1000, 0x0880_0000), "jal 08804000");
        assert_eq!(disasm(0x03E0_0008, 0), "jr ra");
        assert_eq!(disasm(0x0000_000C | (0x2015 << 6), 0), "syscall 0x2015");
        assert_eq!(disasm(0x7C02_2420, 0), "seb a0, v0");
        assert_eq!(disasm(0x7C42_3A00, 0), "ext v0, v0, 8, 8");
    }
}
