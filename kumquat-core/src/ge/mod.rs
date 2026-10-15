//! The GE, the PSP's graphics engine: a display-list processor in front of a software
//! rasteriser. Sources: the pspsdk's (BSD) libgu, read as the description of the commands and
//! their argument layouts (src/gu/guInternal.h numbers them; each sceGu* function shows a
//! command's fields), and pspgu.h for the vertex, texture, blend and test encodings
//! (docs/CLEAN-ROOM.md).
//!
//! A command is one word: the command in bits 31:24 and a 24-bit argument. The GE keeps the last
//! argument of every command (`regs`), which is all of its state apart from the matrices and the
//! CLUT. Lists run synchronously: [`Ge::run`] executes from a PC to END or to the stall address
//! and reports why it stopped; time does not pass while the GE draws (COMPAT).

mod batch;
mod fast;
mod patch;
mod pool;
mod raster;
mod texture;
mod vertex;

use crate::mem::Memory;

pub mod cmd {
    pub const NOP: u32 = 0x00;
    pub const VADDR: u32 = 0x01;
    pub const IADDR: u32 = 0x02;
    pub const PRIM: u32 = 0x04;
    pub const BEZIER: u32 = 0x05;
    pub const SPLINE: u32 = 0x06;
    pub const PATCH_DIVISION: u32 = 0x36;
    pub const PATCH_PRIMITIVE: u32 = 0x37;
    pub const BBOX: u32 = 0x07;
    pub const JUMP: u32 = 0x08;
    pub const BJUMP: u32 = 0x09;
    pub const CALL: u32 = 0x0A;
    pub const RET: u32 = 0x0B;
    pub const END: u32 = 0x0C;
    pub const SIGNAL: u32 = 0x0E;
    pub const FINISH: u32 = 0x0F;
    pub const BASE: u32 = 0x10;
    pub const VTYPE: u32 = 0x12;
    pub const OFFSET_ADDR: u32 = 0x13;
    pub const ORIGIN: u32 = 0x14;
    pub const LIGHTING_ENABLE: u32 = 0x17;
    pub const CULL_ENABLE: u32 = 0x1D;
    pub const TEXTURE_ENABLE: u32 = 0x1E;
    pub const FOG_ENABLE: u32 = 0x1F;
    pub const DITHER_ENABLE: u32 = 0x20;
    pub const BLEND_ENABLE: u32 = 0x21;
    pub const ALPHA_TEST_ENABLE: u32 = 0x22;
    pub const Z_TEST_ENABLE: u32 = 0x23;
    pub const STENCIL_ENABLE: u32 = 0x24;
    pub const COLOR_TEST_ENABLE: u32 = 0x27;
    pub const LOGIC_OP_ENABLE: u32 = 0x28;
    pub const BONE_NUM: u32 = 0x2A;
    pub const BONE_DATA: u32 = 0x2B;
    pub const WORLD_NUM: u32 = 0x3A;
    pub const WORLD_DATA: u32 = 0x3B;
    pub const VIEW_NUM: u32 = 0x3C;
    pub const VIEW_DATA: u32 = 0x3D;
    pub const PROJ_NUM: u32 = 0x3E;
    pub const PROJ_DATA: u32 = 0x3F;
    pub const TGEN_NUM: u32 = 0x40;
    pub const TGEN_DATA: u32 = 0x41;
    pub const VP_XSCALE: u32 = 0x42;
    pub const VP_YSCALE: u32 = 0x43;
    pub const VP_ZSCALE: u32 = 0x44;
    pub const VP_XCENTER: u32 = 0x45;
    pub const VP_YCENTER: u32 = 0x46;
    pub const VP_ZCENTER: u32 = 0x47;
    pub const TEX_SCALE_U: u32 = 0x48;
    pub const TEX_SCALE_V: u32 = 0x49;
    pub const TEX_OFFSET_U: u32 = 0x4A;
    pub const TEX_OFFSET_V: u32 = 0x4B;
    pub const OFFSET_X: u32 = 0x4C;
    pub const OFFSET_Y: u32 = 0x4D;
    pub const SHADE_MODE: u32 = 0x50;
    pub const NORMAL_REVERSE: u32 = 0x51;
    pub const MATERIAL_UPDATE: u32 = 0x53;
    pub const MATERIAL_EMISSIVE: u32 = 0x54;
    pub const AMBIENT_COLOR: u32 = 0x55;
    pub const MATERIAL_DIFFUSE: u32 = 0x56;
    pub const MATERIAL_SPECULAR: u32 = 0x57;
    pub const AMBIENT_ALPHA: u32 = 0x58;
    pub const MATERIAL_SPECULAR_COEF: u32 = 0x5B;
    pub const AMBIENT_LIGHT_COLOR: u32 = 0x5C;
    pub const AMBIENT_LIGHT_ALPHA: u32 = 0x5D;
    pub const LIGHT_MODE: u32 = 0x5E;
    pub const LIGHT_TYPE0: u32 = 0x5F;
    /// Per light, three apart: position x/y/z, direction, attenuation (constant, linear,
    /// quadratic), and the ambient/diffuse/specular colours (one each).
    pub const LIGHT0_POS: u32 = 0x63;
    pub const LIGHT0_DIR: u32 = 0x6F;
    pub const LIGHT0_ATTEN: u32 = 0x7B;
    /// One per light.
    pub const LIGHT0_EXPONENT: u32 = 0x87;
    pub const LIGHT0_CUTOFF: u32 = 0x8B;
    pub const LIGHT0_AMBIENT: u32 = 0x8F;
    pub const LIGHT0_DIFFUSE: u32 = 0x90;
    pub const LIGHT0_SPECULAR: u32 = 0x91;
    pub const LIGHT_ENABLE0: u32 = 0x18;
    pub const CULL: u32 = 0x9B;
    pub const FBP: u32 = 0x9C;
    pub const FBW: u32 = 0x9D;
    pub const ZBP: u32 = 0x9E;
    pub const ZBW: u32 = 0x9F;
    pub const TEX_ADDR0: u32 = 0xA0;
    pub const TEX_BUFW0: u32 = 0xA8;
    pub const CLUT_ADDR: u32 = 0xB0;
    pub const CLUT_ADDR_HI: u32 = 0xB1;
    pub const TRX_SRC: u32 = 0xB2;
    pub const TRX_SRC_W: u32 = 0xB3;
    pub const TRX_DST: u32 = 0xB4;
    pub const TRX_DST_W: u32 = 0xB5;
    pub const TEX_SIZE0: u32 = 0xB8;
    pub const TEX_MAP_MODE: u32 = 0xC0;
    pub const TEX_SHADE_MAP: u32 = 0xC1;
    pub const TEX_MODE: u32 = 0xC2;
    pub const TEX_FORMAT: u32 = 0xC3;
    pub const CLUT_LOAD: u32 = 0xC4;
    pub const CLUT_FORMAT: u32 = 0xC5;
    pub const TEX_FILTER: u32 = 0xC6;
    pub const TEX_WRAP: u32 = 0xC7;
    pub const TEX_LEVEL: u32 = 0xC8;
    pub const TEX_FUNC: u32 = 0xC9;
    pub const TEX_ENV_COLOR: u32 = 0xCA;
    pub const FOG_FAR: u32 = 0xCD;
    pub const FOG_RANGE: u32 = 0xCE;
    pub const FOG_COLOR: u32 = 0xCF;
    pub const TEX_LOD_SLOPE: u32 = 0xD0;
    pub const FB_FORMAT: u32 = 0xD2;
    pub const DITH0: u32 = 0xE2;
    pub const LOGIC_OP: u32 = 0xE6;
    pub const CLEAR_MODE: u32 = 0xD3;
    pub const SCISSOR1: u32 = 0xD4;
    pub const SCISSOR2: u32 = 0xD5;
    pub const MIN_Z: u32 = 0xD6;
    pub const MAX_Z: u32 = 0xD7;
    pub const COLOR_TEST: u32 = 0xD8;
    pub const COLOR_REF: u32 = 0xD9;
    pub const COLOR_TESTMASK: u32 = 0xDA;
    pub const ALPHA_TEST: u32 = 0xDB;
    pub const STENCIL_TEST: u32 = 0xDC;
    pub const STENCIL_OP: u32 = 0xDD;
    pub const Z_TEST: u32 = 0xDE;
    pub const BLEND_MODE: u32 = 0xDF;
    pub const BLEND_FIXA: u32 = 0xE0;
    pub const BLEND_FIXB: u32 = 0xE1;
    pub const Z_MASK: u32 = 0xE7;
    pub const MASK_COLOR: u32 = 0xE8;
    pub const MASK_ALPHA: u32 = 0xE9;
    pub const TRX_START: u32 = 0xEA;
    pub const TRX_SRC_POS: u32 = 0xEB;
    pub const TRX_DST_POS: u32 = 0xEC;
    pub const TRX_SIZE: u32 = 0xEE;
}

/// Why [`Ge::run`] stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Stop {
    /// The PC reached the stall address; more of the list is still to come.
    Stall,
    /// FINISH then END: the list is done; the FINISH argument (low 16 bits) for the callback.
    Finish(u32),
    /// SIGNAL then END: raise the signal callback with the id, then continue.
    Signal(u32),
    /// END with nothing before it, or a runaway list (a step limit, logged).
    End,
}

#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Ge {
    /// The last argument of every command.
    #[cfg_attr(feature = "savestate", serde(with = "crate::state::big"))]
    pub regs: [u32; 256],
    pub world: [f32; 12],
    pub view: [f32; 12],
    pub proj: [f32; 16],
    pub tgen: [f32; 12],
    pub bones: [[f32; 12]; 8],
    world_i: usize,
    view_i: usize,
    proj_i: usize,
    tgen_i: usize,
    bone_i: usize,
    /// The vertex and index addresses (advanced by each PRIM).
    pub vaddr: u32,
    pub iaddr: u32,
    /// The address offset that JUMP/CALL/VADDR add (OFFSET_ADDR, ORIGIN).
    pub offset: u32,
    /// CALL return addresses (with the offset they saved).
    stack: Vec<(u32, u32)>,
    /// The loaded CLUT (up to 1 KB), as CLUT_LOAD copied it.
    #[cfg_attr(feature = "savestate", serde(with = "crate::state::big"))]
    pub clut: [u8; 1024],
    /// The CLUT decoded to RGBA for the format in `clut_rgba_fmt` (u32::MAX: stale), indexed
    /// like the hardware's lookup (up to 0x1FF; 32-bit entries repeat every 256).
    #[cfg_attr(feature = "savestate", serde(with = "crate::state::big_box"))]
    pub(super) clut_rgba: Box<[[u8; 4]; 512]>,
    clut_rgba_fmt: u32,
    /// The vertex buffer PRIM reuses.
    verts: Vec<vertex::ClipV>,
    /// A sprite's per-column u, reused.
    span_u: Vec<f32>,
    /// Draw with the plain rasteriser: every pixel of a triangle's bounding box tested, clears
    /// and texels taken one pixel at a time. The reference the fast paths must match exactly.
    pub plain: bool,
    /// Threads that draw a large primitive's rows (the GE's own included): 1 draws on the
    /// GE's thread alone. From KUMQUAT_GE_THREADS, else the machine's cores (at most 8).
    pub threads: usize,
    /// The bounding-box size, in pixels, from which a primitive is drawn on several threads
    /// (4096 measured best on the development PC: Patapon's mid-sized 3D primitives gain, Lumines does not lose).
    pub thread_min: u64,
    /// The worker pool for `threads`, made on first use.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pool: Option<std::sync::Arc<pool::Pool>>,
    /// Triangles queued for the pool (`batch.rs`); empty whenever `run` has returned.
    #[cfg_attr(feature = "savestate", serde(skip))]
    batch: batch::Batch,
    /// The fast-path state of the current PRIM, by `Batch::state` (`Ge::prim_fast`).
    #[cfg_attr(feature = "savestate", serde(skip))]
    prim_fast: Option<(u64, Option<fast::Fast>)>,
    /// Commands lists may still run this frame (`FRAME_COMMANDS` at each frame's start).
    pub budget: u64,
    /// Lists cut short by the per-frame budget, and calls ended by a fetch from unmapped
    /// memory (see `run`), for --stats.
    pub capped: u64,
    pub unmapped_returns: u64,
    /// Counters for --stats: commands, primitives, pixels written.
    pub commands: u64,
    pub prims: u64,
    pub pixels: u64,
    /// The current primitive's texture level of detail (log2 texels per pixel).
    pub(super) lod: f32,
    /// Its eye distance (w), for slope-mode LOD.
    pub(super) lod_w: f32,
    /// When set, every command run is logged here (`pc: cmd arg`), for --ge-trace.
    pub trace: Option<Vec<String>>,
}

impl Ge {
    /// After a state load: the host's drawing setup (threads, their pool, the plain switch)
    /// comes from the GE that was running.
    #[cfg(feature = "savestate")]
    pub fn adopt_host(&mut self, old: &mut Ge) {
        self.plain = old.plain;
        self.threads = old.threads;
        self.thread_min = old.thread_min;
        self.pool = old.pool.take();
    }

    /// The worker pool for `threads` (made or remade to fit), or `None` for one thread.
    fn pool(&mut self) -> Option<std::sync::Arc<pool::Pool>> {
        if self.threads <= 1 {
            return None;
        }
        if self.pool.as_ref().is_none_or(|p| p.threads() != self.threads) {
            self.pool = Some(std::sync::Arc::new(pool::Pool::new(self.threads - 1)));
        }
        self.pool.clone()
    }

    /// True when the next primitive will decode the CLUT again (`refresh_clut`), so a batch
    /// still reading the old one must be drawn first.
    fn clut_stale(&self) -> bool {
        self.enabled(cmd::TEXTURE_ENABLE)
            && (4..=7).contains(&(self.reg(cmd::TEX_FORMAT) & 0xF))
            && self.clut_rgba_fmt != self.reg(cmd::CLUT_FORMAT) & 3
    }

    /// Brings the decoded CLUT up to date with CLUT_FORMAT (before a primitive samples it).
    fn refresh_clut(&mut self) {
        let fmt = self.reg(cmd::CLUT_FORMAT) & 3;
        if self.clut_rgba_fmt == fmt {
            return;
        }
        for (i, e) in self.clut_rgba.iter_mut().enumerate() {
            let c = if fmt == 3 {
                let o = (i * 4) & 0x3FF;
                u32::from_le_bytes([self.clut[o], self.clut[o + 1], self.clut[o + 2], self.clut[o + 3]])
            } else {
                let o = (i * 2) & 0x3FF;
                u16::from_le_bytes([self.clut[o], self.clut[o + 1]]) as u32
            };
            *e = texture::color8(fmt, c);
        }
        self.clut_rgba_fmt = fmt;
    }
}

impl Default for Ge {
    fn default() -> Ge {
        let mut ge = Ge {
            regs: [0; 256],
            world: IDENTITY_4X3,
            view: IDENTITY_4X3,
            proj: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0],
            tgen: IDENTITY_4X3,
            bones: [IDENTITY_4X3; 8],
            world_i: 0,
            view_i: 0,
            proj_i: 0,
            tgen_i: 0,
            bone_i: 0,
            vaddr: 0,
            iaddr: 0,
            offset: 0,
            stack: Vec::new(),
            clut: [0; 1024],
            clut_rgba: Box::new([[0; 4]; 512]),
            clut_rgba_fmt: u32::MAX,
            verts: Vec::new(),
            span_u: Vec::new(),
            plain: false,
            threads: std::env::var("KUMQUAT_GE_THREADS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(8)))
                .max(1),
            thread_min: 4096,
            pool: None,
            batch: batch::Batch::default(),
            prim_fast: None,
            budget: FRAME_COMMANDS,
            capped: 0,
            unmapped_returns: 0,
            commands: 0,
            prims: 0,
            pixels: 0,
            lod: 0.0,
            lod_w: 1.0,
            trace: None,
        };
        ge.regs[cmd::TEX_SCALE_U as usize] = f24(1.0);
        ge.regs[cmd::TEX_SCALE_V as usize] = f24(1.0);
        ge.regs[cmd::SHADE_MODE as usize] = 1;
        // Until a list sets them: the whole 480x272 screen, the full depth range.
        ge.regs[cmd::SCISSOR2 as usize] = (271 << 10) | 479;
        ge.regs[cmd::MAX_Z as usize] = 0xFFFF;
        ge
    }
}

const IDENTITY_4X3: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

/// A 24-bit GE float (the top 24 bits of an f32).
#[inline]
pub fn f24_to_f32(arg: u32) -> f32 {
    f32::from_bits(arg << 8)
}

#[inline]
fn f24(v: f32) -> u32 {
    v.to_bits() >> 8
}

/// A list address: BASE supplies bits 27:24.
#[inline]
fn addr(base: u32, arg: u32) -> u32 {
    ((base << 8) & 0x0F00_0000) | (arg & 0x00FF_FFFF)
}

/// The most commands the lists may run in one frame: far above any title's (a busy 3D frame
/// runs some hundred thousand), so only a runaway list reaches it; it then ends, and `capped`
/// counts it.
pub const FRAME_COMMANDS: u64 = 5_000_000;

impl Ge {
    #[inline]
    pub fn reg(&self, c: u32) -> u32 {
        self.regs[c as usize]
    }

    #[inline]
    pub fn regf(&self, c: u32) -> f32 {
        f24_to_f32(self.regs[c as usize])
    }

    #[inline]
    fn enabled(&self, c: u32) -> bool {
        self.regs[c as usize] & 1 != 0
    }

    /// Runs a list from `pc` until END, the stall address (0 = none), a signal or the frame's
    /// command budget. Returns where it stopped and why.
    ///
    /// A fetch from memory that maps to nothing ends the current call as RET would, or the list
    /// when no call is open. Inferred, not documented: Ratchet & Clank calls address 0 (BASE 0,
    /// CALL 0, as sceGuCallList(NULL) would emit) and runs on hardware, so the GE cannot hang
    /// there, and ending the call is the least behaviour consistent with that.
    pub fn run(&mut self, mem: &mut Memory, pc: u32, stall: u32) -> (u32, Stop) {
        let r = self.run_list(mem, pc, stall);
        // Nothing stays queued once the GE stops: the CPU and the display may look at VRAM.
        self.flush(mem);
        r
    }

    fn run_list(&mut self, mem: &mut Memory, mut pc: u32, stall: u32) -> (u32, Stop) {
        let mut prev = cmd::NOP;
        let mut prev_arg = 0;
        let mut prev_pc = pc;
        loop {
            if stall != 0 && (pc & 0x0FFF_FFFF) == (stall & 0x0FFF_FFFF) {
                return (pc, Stop::Stall);
            }
            if self.budget == 0 {
                self.capped += 1;
                return (pc, Stop::End);
            }
            self.budget -= 1;
            if !mem.valid(pc, 4) {
                self.unmapped_returns += 1;
                match self.stack.pop() {
                    Some((ret, off)) => {
                        pc = ret;
                        self.offset = off;
                        continue;
                    }
                    None => return (pc, Stop::End),
                }
            }
            let word = mem.peek32(pc);
            let (c, arg) = (word >> 24, word & 0x00FF_FFFF);
            if let Some(t) = self.trace.as_mut() {
                t.push(format!("{pc:08x}: {c:02x} {arg:06x}"));
            }
            let this_pc = pc;
            pc = pc.wrapping_add(4);
            self.commands += 1;
            match c {
                cmd::END => match prev {
                    cmd::FINISH => return (pc, Stop::Finish(prev_arg & 0xFFFF)),
                    cmd::SIGNAL => match self.signal(prev_arg, arg, prev_pc, pc) {
                        Some(next) => pc = next,
                        None => return (pc, Stop::Signal(prev_arg & 0xFFFF)),
                    },
                    _ => return (pc, Stop::End),
                },
                cmd::JUMP => pc = addr(self.reg(cmd::BASE), arg).wrapping_add(self.offset) & !3,
                cmd::BJUMP => {
                    // Jump when the last bounding box was outside (no BBOX test yet: never).
                }
                cmd::CALL => {
                    self.stack.push((pc, self.offset));
                    pc = addr(self.reg(cmd::BASE), arg).wrapping_add(self.offset) & !3;
                }
                cmd::RET => {
                    if let Some((ret, off)) = self.stack.pop() {
                        pc = ret;
                        self.offset = off;
                    }
                }
                cmd::ORIGIN => {
                    self.offset = pc.wrapping_sub(4);
                    self.regs[c as usize] = arg;
                }
                _ => self.command(mem, c, arg),
            }
            prev = c;
            prev_arg = arg;
            prev_pc = this_pc;
        }
    }

    /// A SIGNAL/END pair: the behaviour is SIGNAL's bits 23:16 (behaviours as uofw's GE driver
    /// documents them). Returns where the list goes on, or None when the signal callback should
    /// run (handler suspend or continue): the caller raises it and resumes at the next command.
    /// The 32-bit operand is SIGNAL's low 16 bits over END's low 16 bits.
    fn signal(&mut self, sig: u32, end: u32, sig_pc: u32, next: u32) -> Option<u32> {
        let off = (sig << 16) | (end & 0xFFFF);
        let target = |kind: u32, ge: &Ge| match kind {
            0 => off,
            1 => sig_pc.wrapping_add(off),
            _ => ge.offset.wrapping_add(off),
        };
        match (sig >> 16) & 0xFF {
            0x01 | 0x02 => None,
            b @ (0x10 | 0x13 | 0x15) => Some(
                target(
                    match b {
                        0x10 => 0,
                        0x13 => 1,
                        _ => 2,
                    },
                    self,
                ) & !3,
            ),
            b @ (0x11 | 0x14 | 0x16) => {
                self.stack.push((next, self.offset));
                Some(
                    target(
                        match b {
                            0x11 => 0,
                            0x14 => 1,
                            _ => 2,
                        },
                        self,
                    ) & !3,
                )
            }
            0x12 => match self.stack.pop() {
                Some((ret, o)) => {
                    self.offset = o;
                    Some(ret)
                }
                None => Some(next),
            },
            b @ 0x20..=0x2F => {
                // RTBPn (bit 3 clear: relative to the SIGNAL) or OTBPn (to the origin): sets
                // texture level n's address, and its buffer width from END's bits 23:16.
                let loc = if b & 8 == 0 { sig_pc.wrapping_add(off) } else { self.offset.wrapping_add(off) };
                let n = (b & 7) as usize;
                self.regs[cmd::TEX_ADDR0 as usize + n] = loc & 0xFF_FFFF;
                self.regs[cmd::TEX_BUFW0 as usize + n] = (((loc >> 24) & 0xF) << 16) | ((end >> 16) & 0xFF);
                Some(next)
            }
            b @ 0x30..=0x3F => {
                let loc = if b & 8 == 0 { sig_pc.wrapping_add(off) } else { self.offset.wrapping_add(off) };
                self.regs[cmd::CLUT_ADDR as usize] = loc & 0xFF_FFFF;
                self.regs[cmd::CLUT_ADDR_HI as usize] = ((loc >> 24) & 0xF) << 16;
                Some(next)
            }
            // Pause, sync, break: nothing to do in a synchronous GE.
            _ => Some(next),
        }
    }

    /// Executes one state or drawing command.
    fn command(&mut self, mem: &mut Memory, c: u32, arg: u32) {
        self.regs[c as usize] = arg;
        match c {
            cmd::VADDR => self.vaddr = addr(self.reg(cmd::BASE), arg).wrapping_add(self.offset),
            cmd::IADDR => self.iaddr = addr(self.reg(cmd::BASE), arg).wrapping_add(self.offset),
            cmd::OFFSET_ADDR => self.offset = arg << 8,
            cmd::PRIM => {
                self.prims += 1;
                self.draw(mem, (arg >> 16) & 7, arg & 0xFFFF);
            }
            cmd::BEZIER => self.patch(mem, arg, false),
            cmd::SPLINE => self.patch(mem, arg, true),
            cmd::WORLD_NUM => self.world_i = (arg & 0xF) as usize,
            cmd::WORLD_DATA => {
                if self.world_i < 12 {
                    self.world[self.world_i] = f24_to_f32(arg);
                    self.world_i += 1;
                }
            }
            cmd::VIEW_NUM => self.view_i = (arg & 0xF) as usize,
            cmd::VIEW_DATA => {
                if self.view_i < 12 {
                    self.view[self.view_i] = f24_to_f32(arg);
                    self.view_i += 1;
                }
            }
            cmd::PROJ_NUM => self.proj_i = (arg & 0xF) as usize,
            cmd::PROJ_DATA => {
                if self.proj_i < 16 {
                    self.proj[self.proj_i] = f24_to_f32(arg);
                    self.proj_i += 1;
                }
            }
            cmd::TGEN_NUM => self.tgen_i = (arg & 0xF) as usize,
            cmd::TGEN_DATA => {
                if self.tgen_i < 12 {
                    self.tgen[self.tgen_i] = f24_to_f32(arg);
                    self.tgen_i += 1;
                }
            }
            cmd::BONE_NUM => self.bone_i = (arg & 0x7F) as usize,
            cmd::BONE_DATA => {
                if self.bone_i < 96 {
                    self.bones[self.bone_i / 12][self.bone_i % 12] = f24_to_f32(arg);
                    self.bone_i += 1;
                }
            }
            cmd::CLUT_LOAD => {
                let src = addr(self.reg(cmd::CLUT_ADDR_HI), self.reg(cmd::CLUT_ADDR));
                let n = ((arg & 0x3F) as usize * 32).min(self.clut.len());
                for (i, b) in self.clut[..n].iter_mut().enumerate() {
                    *b = mem.peek8(src + i as u32);
                }
                self.clut_rgba_fmt = u32::MAX;
            }
            cmd::TRX_START => {
                // A transfer may read what the batch draws, or write what it reads.
                self.flush(mem);
                self.transfer(mem, arg & 1 != 0);
            }
            _ => {}
        }
    }

    /// A block transfer: a rectangle of 16- or 32-bit pixels between two buffers.
    fn transfer(&mut self, mem: &mut Memory, wide: bool) {
        let bpp = if wide { 4 } else { 2 };
        let src = (self.reg(cmd::TRX_SRC) & 0xFF_FFF0) | ((self.reg(cmd::TRX_SRC_W) << 8) & 0xFF00_0000);
        let dst = (self.reg(cmd::TRX_DST) & 0xFF_FFF0) | ((self.reg(cmd::TRX_DST_W) << 8) & 0xFF00_0000);
        let (sw, dw) = (self.reg(cmd::TRX_SRC_W) & 0x7F8, self.reg(cmd::TRX_DST_W) & 0x7F8);
        let (sx, sy) = (self.reg(cmd::TRX_SRC_POS) & 0x3FF, (self.reg(cmd::TRX_SRC_POS) >> 10) & 0x3FF);
        let (dx, dy) = (self.reg(cmd::TRX_DST_POS) & 0x3FF, (self.reg(cmd::TRX_DST_POS) >> 10) & 0x3FF);
        let w = (self.reg(cmd::TRX_SIZE) & 0x3FF) + 1;
        let h = ((self.reg(cmd::TRX_SIZE) >> 10) & 0x3FF) + 1;
        let mut row = vec![0u8; (w * bpp) as usize];
        for y in 0..h {
            let s = src + ((sy + y) * sw + sx) * bpp;
            let d = dst + ((dy + y) * dw + dx) * bpp;
            for (i, b) in row.iter_mut().enumerate() {
                *b = mem.peek8(s + i as u32);
            }
            mem.write_bytes(d, &row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::RAM_BASE;

    fn list(mem: &mut Memory, at: u32, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            mem.write32(at + 4 * i as u32, *w);
        }
    }

    #[test]
    fn a_call_into_unmapped_memory_returns() {
        let (mut ge, mut mem) = (Ge::default(), Memory::new());
        let at = RAM_BASE + 0x10_0000;
        // BASE 0, CALL 0 (address 0 maps to nothing), then FINISH, END.
        list(&mut mem, at, &[0x1000_0000, 0x0A00_0000, 0x0F00_0000, 0x0C00_0000]);
        let (pc, stop) = ge.run(&mut mem, at, 0);
        assert_eq!(stop, Stop::Finish(0));
        assert_eq!(pc, at + 16);
        assert!(ge.stack.is_empty());
        assert_eq!((ge.unmapped_returns, ge.capped), (1, 0));
        // A list that starts in unmapped memory ends at once.
        assert_eq!(ge.run(&mut mem, 0x0000_0100, 0).1, Stop::End);
        assert_eq!(ge.unmapped_returns, 2);
    }

    #[test]
    fn a_runaway_list_stops_at_the_frame_budget() {
        let (mut ge, mut mem) = (Ge::default(), Memory::new());
        let at = RAM_BASE + 0x10_0000;
        // BASE 0x08, JUMP to itself.
        list(&mut mem, at, &[0x1008_0000, 0x0810_0004]);
        ge.budget = 1000;
        assert_eq!(ge.run(&mut mem, at, 0).1, Stop::End);
        assert_eq!((ge.capped, ge.commands), (1, 1000));
        // The next list in the same frame stops at once.
        list(&mut mem, at + 64, &[0x0F00_0000, 0x0C00_0000]);
        assert_eq!(ge.run(&mut mem, at + 64, 0).1, Stop::End);
        assert_eq!(ge.capped, 2);
    }
}
