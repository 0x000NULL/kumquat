//! SysMemUserForUser: memory partitions and blocks. Partition 2 (user) is RAM from 0x08800000
//! to the end; blocks are carved first-fit from the bottom (type 0, Low), the top (type 1,
//! High) or at a given address (type 2, Addr), in 256-byte units. Kumquat's own allocations
//! (the loaded game, thread stacks) come from the same partition, as on hardware.
#![allow(non_snake_case)]

use super::errors::*;
use super::{Ctx, Library};
use crate::func;
use crate::mem::{USER_BASE, USER_END};

const UNIT: u32 = 0x100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Place {
    Low,
    High,
    Addr(u32),
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Block {
    pub uid: u32,
    pub addr: u32,
    pub size: u32,
    pub name: String,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Partition {
    pub start: u32,
    pub end: u32,
    /// Blocks in address order.
    pub blocks: Vec<Block>,
}

impl Partition {
    /// The free gaps, in address order.
    fn gaps(&self) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut at = self.start;
        for b in &self.blocks {
            if b.addr > at {
                out.push((at, b.addr));
            }
            at = at.max(b.addr + b.size);
        }
        if self.end > at {
            out.push((at, self.end));
        }
        out
    }

    pub fn alloc(&mut self, uid: u32, name: &str, place: Place, size: u32, align: u32) -> Option<u32> {
        let size = size.checked_add(UNIT - 1)? & !(UNIT - 1);
        let align = align.max(UNIT);
        if size == 0 {
            return None;
        }
        let addr = match place {
            Place::Low => self.gaps().into_iter().find_map(|(a, b)| {
                let s = a.next_multiple_of(align);
                (s.checked_add(size)? <= b).then_some(s)
            })?,
            Place::High => self.gaps().into_iter().rev().find_map(|(a, b)| {
                let s = b.checked_sub(size)? & !(align - 1);
                (s >= a).then_some(s)
            })?,
            Place::Addr(want) => {
                let s = want & !(UNIT - 1);
                self.gaps().into_iter().find(|&(a, b)| s >= a && s.checked_add(size).is_some_and(|e| e <= b))?;
                s
            }
        };
        let i = self.blocks.partition_point(|b| b.addr < addr);
        self.blocks.insert(i, Block { uid, addr, size, name: name.to_string() });
        Some(addr)
    }

    pub fn free(&mut self, uid: u32) -> bool {
        match self.blocks.iter().position(|b| b.uid == uid) {
            Some(i) => {
                self.blocks.remove(i);
                true
            }
            None => false,
        }
    }

    pub fn max_free(&self) -> u32 {
        self.gaps().iter().map(|(a, b)| b - a).max().unwrap_or(0)
    }

    pub fn total_free(&self) -> u32 {
        self.gaps().iter().map(|(a, b)| b - a).sum()
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct SysMem {
    pub user: Partition,
    /// The firmware version games are told (sceKernelDevkitVersion).
    pub devkit_version: u32,
    pub compiled_sdk_version: u32,
    pub compiler_version: u32,
}

impl SysMem {
    pub fn new() -> SysMem {
        SysMem {
            user: Partition { start: USER_BASE, end: USER_END, blocks: Vec::new() },
            // 6.60: the last firmware, so games never find the system too old. (COMPAT "Kernel")
            devkit_version: 0x0606_0010,
            compiled_sdk_version: 0,
            compiler_version: 0,
        }
    }

    pub fn partition(&mut self, id: u32) -> Option<&mut Partition> {
        // Partition 2 is user memory; 6 (user, the "kernel 2" alias some SDKs pass) maps there too.
        match id {
            2 | 6 => Some(&mut self.user),
            _ => None,
        }
    }

    pub fn block(&self, uid: u32) -> Option<&Block> {
        self.user.blocks.iter().find(|b| b.uid == uid)
    }
}

impl Default for SysMem {
    fn default() -> Self {
        Self::new()
    }
}

pub static SYSMEM: Library = Library {
    name: "SysMemUserForUser",
    funcs: &[
        func!(sceKernelMaxFreeMemSize, 0),
        func!(sceKernelTotalFreeMemSize, 0),
        func!(sceKernelAllocPartitionMemory, 5),
        func!(sceKernelFreePartitionMemory, 1),
        func!(sceKernelGetBlockHeadAddr, 1),
        func!(sceKernelDevkitVersion, 0),
        func!(sceKernelSetCompiledSdkVersion, 1),
        func!(sceKernelSetCompiledSdkVersion370, 1),
        func!(sceKernelSetCompiledSdkVersion380_390, 1),
        func!(sceKernelSetCompiledSdkVersion395, 1),
        func!(sceKernelSetCompiledSdkVersion401_402, 1),
        func!(sceKernelSetCompiledSdkVersion500_505, 1),
        func!(sceKernelSetCompiledSdkVersion507, 1),
        func!(sceKernelSetCompiledSdkVersion600_602, 1),
        func!(sceKernelSetCompiledSdkVersion603_605, 1),
        func!(sceKernelSetCompiledSdkVersion606, 1),
        func!(SysMemUserForUser_342061E5, 1),
        func!(sceKernelGetCompiledSdkVersion, 0),
        func!(sceKernelSetCompilerVersion, 1),
        func!(sceKernelPrintf, 4),
    ],
};

fn sceKernelMaxFreeMemSize(c: &mut Ctx) {
    let v = c.k.sysmem.user.max_free();
    c.ret(v);
}

fn sceKernelTotalFreeMemSize(c: &mut Ctx) {
    let v = c.k.sysmem.user.total_free();
    c.ret(v);
}

fn sceKernelAllocPartitionMemory(c: &mut Ctx) {
    let (part, ty, size, addr) = (c.arg(0), c.arg(2), c.arg(3), c.arg(4));
    let name = c.str_arg(1);
    let place = match ty {
        0 => (Place::Low, UNIT),
        1 => (Place::High, UNIT),
        2 => (Place::Addr(addr), UNIT),
        // LowAligned / HighAligned: `addr` is the alignment (a power of two).
        3 | 4 if addr.is_power_of_two() => (if ty == 3 { Place::Low } else { Place::High }, addr),
        3 | 4 => return c.ret(ILLEGAL_ALIGNMENT_SIZE),
        _ => return c.ret(ILLEGAL_MEMBLOCKTYPE),
    };
    let uid = c.k.new_uid();
    let Some(p) = c.k.sysmem.partition(part) else {
        return c.ret(ILLEGAL_PARTITION);
    };
    match p.alloc(uid, &name, place.0, size, place.1) {
        Some(_) => c.ret(uid),
        None => c.ret(MEMBLOCK_ALLOC_FAILED),
    }
}

fn sceKernelFreePartitionMemory(c: &mut Ctx) {
    let uid = c.arg(0);
    let ok = c.k.sysmem.user.free(uid);
    c.ret(if ok { 0 } else { UNKNOWN_UID });
}

fn sceKernelGetBlockHeadAddr(c: &mut Ctx) {
    let v = c.k.sysmem.block(c.arg(0)).map_or(UNKNOWN_UID, |b| b.addr);
    c.ret(v);
}

fn sceKernelDevkitVersion(c: &mut Ctx) {
    let v = c.k.sysmem.devkit_version;
    c.ret(v);
}

fn set_sdk(c: &mut Ctx) {
    c.k.sysmem.compiled_sdk_version = c.arg(0);
    c.ret(0);
}

fn sceKernelSetCompiledSdkVersion(c: &mut Ctx) {
    set_sdk(c)
}
/// Known only by its NID. Patapon calls it first thing with its SDK version (0x03070010),
/// just before sceKernelSetCompilerVersion, where pspsdk programs call
/// sceKernelSetCompiledSdkVersion: it is handled as that call.
fn SysMemUserForUser_342061E5(c: &mut Ctx) {
    set_sdk(c)
}
fn sceKernelSetCompiledSdkVersion370(c: &mut Ctx) {
    set_sdk(c)
}
fn sceKernelSetCompiledSdkVersion380_390(c: &mut Ctx) {
    set_sdk(c)
}
fn sceKernelSetCompiledSdkVersion395(c: &mut Ctx) {
    set_sdk(c)
}
fn sceKernelSetCompiledSdkVersion401_402(c: &mut Ctx) {
    set_sdk(c)
}
fn sceKernelSetCompiledSdkVersion500_505(c: &mut Ctx) {
    set_sdk(c)
}
fn sceKernelSetCompiledSdkVersion507(c: &mut Ctx) {
    set_sdk(c)
}
fn sceKernelSetCompiledSdkVersion600_602(c: &mut Ctx) {
    set_sdk(c)
}
fn sceKernelSetCompiledSdkVersion603_605(c: &mut Ctx) {
    set_sdk(c)
}
fn sceKernelSetCompiledSdkVersion606(c: &mut Ctx) {
    set_sdk(c)
}

fn sceKernelGetCompiledSdkVersion(c: &mut Ctx) {
    let v = c.k.sysmem.compiled_sdk_version;
    c.ret(v);
}

fn sceKernelSetCompilerVersion(c: &mut Ctx) {
    c.k.sysmem.compiler_version = c.arg(0);
    c.ret(0);
}

/// sceKernelPrintf: the kernel's printf to the TTY (the common conversions, args a1-a3, t0-t3).
fn sceKernelPrintf(c: &mut Ctx) {
    let fmt = c.str_arg(0);
    let args: Vec<u32> = (1..8).map(|i| c.arg(i)).collect();
    let s = super::io::format(&fmt, &args, c.mem);
    c.k.write_tty(&s);
    c.ret(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_high_addr() {
        let mut p = Partition { start: 0x0880_0000, end: 0x0880_1000, blocks: Vec::new() };
        assert_eq!(p.alloc(1, "a", Place::Low, 0x10, 0), Some(0x0880_0000));
        assert_eq!(p.alloc(2, "b", Place::High, 0x200, 0), Some(0x0880_0E00));
        assert_eq!(p.alloc(3, "c", Place::Addr(0x0880_0800), 0x100, 0), Some(0x0880_0800));
        assert_eq!(p.alloc(4, "d", Place::Addr(0x0880_0800), 0x100, 0), None);
        assert_eq!(p.max_free(), 0x700);
        assert_eq!(p.total_free(), 0x1000 - 0x100 - 0x200 - 0x100);
        assert!(p.free(3));
        assert_eq!(p.max_free(), 0xD00);
        assert_eq!(p.alloc(5, "e", Place::Low, 0x100, 0x400), Some(0x0880_0400));
        assert_eq!(p.alloc(6, "f", Place::Low, 0x10000, 0), None);
    }
}
