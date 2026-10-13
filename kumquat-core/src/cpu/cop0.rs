//! COP0 as user code can see it. The HLE kernel owns exceptions and interrupts, so this is only
//! a register file: games run in user mode and do not touch it, and the kernel does not run on
//! the CPU. (Fig's cop0.rs, the R3000A's exception machinery, was dropped from the copy.)

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Cop0 {
    pub r: [u32; 32],
}

impl Cop0 {
    pub fn read(&self, r: usize) -> u32 {
        self.r[r]
    }

    pub fn write(&mut self, r: usize, v: u32) {
        self.r[r] = v;
    }
}
