//! COP1, the Allegrex's single-precision FPU (MIPS32 manual, vol. II: the .S and .W formats; the
//! Allegrex has no doubles). Registers hold bits; arithmetic is host f32, which is IEEE 754
//! single precision with round-to-nearest-even. Points where the Allegrex may differ from the
//! MIPS32 description (FCR0, NaN and overflow results of the conversions, denormals) are listed
//! in COMPAT "CPU" until a hardware recording settles them.

/// FCR31 bits.
pub const FCR31_RM: u32 = 3;
pub const FCR31_C: u32 = 1 << 23;
pub const FCR31_FS: u32 = 1 << 24;

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Fpu {
    pub f: [u32; 32],
    pub fcr31: u32,
}

#[inline(always)]
fn fl(v: u32) -> f32 {
    f32::from_bits(v)
}

impl Fpu {
    pub fn cfc1(&self, r: usize) -> u32 {
        match r {
            31 => self.fcr31,
            // FCR0 (implementation/revision): not known from a public source yet.
            _ => 0,
        }
    }

    pub fn ctc1(&mut self, r: usize, v: u32) {
        if r == 31 {
            // The writable bits: RM, flags, enables, cause, C, FS.
            self.fcr31 = v & 0x0183_FFFF;
        }
    }

    #[inline]
    pub fn cond(&self) -> bool {
        self.fcr31 & FCR31_C != 0
    }

    /// Float to word under FCR31's rounding mode (or the given one). Out of range and NaN give
    /// 0x7FFFFFFF (the MIPS default result), see COMPAT.
    fn to_word(v: f32, rm: u32) -> u32 {
        if v.is_nan() {
            return 0x7FFF_FFFF;
        }
        let r = match rm {
            0 => v.round_ties_even(),
            1 => v.trunc(),
            2 => v.ceil(),
            _ => v.floor(),
        };
        if r >= 2147483648.0 || r < -2147483648.0 { 0x7FFF_FFFF } else { r as i32 as u32 }
    }

    /// A .S operation (COP1 rs = 10h). Returns false for an unknown function.
    pub fn single(&mut self, op: u32) -> bool {
        let ft = ((op >> 16) & 31) as usize;
        let fs = ((op >> 11) & 31) as usize;
        let fd = ((op >> 6) & 31) as usize;
        let s = fl(self.f[fs]);
        let t = fl(self.f[ft]);
        let res = match op & 0x3F {
            0x00 => s + t,
            0x01 => s - t,
            0x02 => s * t,
            0x03 => s / t,
            0x04 => s.sqrt(),
            // ABS, MOV and NEG work on the bits (no NaN quieting).
            0x05 => return self.put(fd, self.f[fs] & 0x7FFF_FFFF),
            0x06 => return self.put(fd, self.f[fs]),
            0x07 => return self.put(fd, self.f[fs] ^ 0x8000_0000),
            0x0C => return self.put(fd, Self::to_word(s, 0)),
            0x0D => return self.put(fd, Self::to_word(s, 1)),
            0x0E => return self.put(fd, Self::to_word(s, 2)),
            0x0F => return self.put(fd, Self::to_word(s, 3)),
            0x24 => return self.put(fd, Self::to_word(s, self.fcr31 & FCR31_RM)),
            c @ 0x30..=0x3F => {
                let unordered = s.is_nan() || t.is_nan();
                let r = (c & 1 != 0 && unordered) || (c & 2 != 0 && !unordered && s == t) || (c & 4 != 0 && !unordered && s < t);
                self.fcr31 = if r { self.fcr31 | FCR31_C } else { self.fcr31 & !FCR31_C };
                return true;
            }
            _ => return false,
        };
        self.put(fd, res.to_bits())
    }

    /// A .W operation (COP1 rs = 14h): CVT.S.W.
    pub fn word(&mut self, op: u32) -> bool {
        let fs = ((op >> 11) & 31) as usize;
        let fd = ((op >> 6) & 31) as usize;
        match op & 0x3F {
            0x20 => self.put(fd, (self.f[fs] as i32 as f32).to_bits()),
            _ => false,
        }
    }

    #[inline(always)]
    fn put(&mut self, fd: usize, v: u32) -> bool {
        self.f[fd] = v;
        true
    }
}
