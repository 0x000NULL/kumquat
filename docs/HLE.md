# HLE modules

Every library Kumquat implements, by the name games import it under, with each function's status.
NIDs are computed from the names (`kernel/nid.rs`: the first four bytes of SHA-1, little-endian);
none is copied. A call to a function not listed lands in `Kernel::missing` (and `--trace-hle`) and
returns 0.

Status: **done** (behaves as documented, covered by a test program), **basic** (works for the
calls seen so far; edge cases open), **stub** (returns success, does nothing).

Each library is a static table of `Func`s in its own file; `Kernel::call(name, args)` runs one by
name, so a test can poke a module in isolation.

## ThreadManForUser (`kernel/thread.rs`)

| Function | Status |
|---|---|
| sceKernelCreateThread, sceKernelStartThread | basic |
| sceKernelExitThread, sceKernelExitDeleteThread, sceKernelDeleteThread | basic |
| sceKernelTerminateThread, sceKernelTerminateDeleteThread | basic |
| sceKernelGetThreadId, sceKernelGetThreadCurrentPriority, sceKernelChangeThreadPriority | basic |
| sceKernelRotateThreadReadyQueue, sceKernelReferThreadStatus, sceKernelGetThreadExitStatus | basic |
| sceKernelWaitThreadEnd(CB) | basic (no callbacks yet) |
| sceKernelDelayThread(CB), sceKernelSleepThread(CB), sceKernelWakeupThread | basic |
| sceKernelCreateSema, DeleteSema, SignalSema, WaitSema(CB), PollSema, ReferSemaStatus | basic |
| sceKernelCreateLwMutex, DeleteLwMutex, LockLwMutex(CB), TryLockLwMutex, UnlockLwMutex | basic (hello) |
| sceKernelGetSystemTimeLow, GetSystemTimeWide, GetSystemTime | done |

## SysMemUserForUser (`kernel/sysmem.rs`)

| Function | Status |
|---|---|
| sceKernelMaxFreeMemSize, TotalFreeMemSize | done |
| sceKernelAllocPartitionMemory (Low, High, Addr, Low/HighAligned), FreePartitionMemory, GetBlockHeadAddr | basic (hello) |
| sceKernelDevkitVersion | done (6.60) |
| sceKernelSetCompiledSdkVersion (all variants), GetCompiledSdkVersion, SetCompilerVersion | done |
| sceKernelPrintf | basic (%d %i %u %x %X %p %c %s) |

## IoFileMgrForUser (`kernel/io.rs`)

| Function | Status |
|---|---|
| sceIoOpen, sceIoClose, sceIoRead, sceIoWrite, sceIoLseek, sceIoLseek32 | basic (stdout/stderr to the TTY: hello) |
| sceIoDopen, sceIoDread, sceIoDclose, sceIoGetstat, sceIoChdir | basic |
| sceIoMkdir, sceIoRmdir, sceIoRemove, sceIoRename | basic (memory stick only) |
| sceIoDevctl, sceIoIoctl | stub |

## StdioForUser (`kernel/io.rs`)

sceKernelStdin, sceKernelStdout, sceKernelStderr: done.

## sceDisplay, sceGe_user (`kernel/display.rs`)

| Function | Status |
|---|---|
| sceDisplaySetMode, GetMode, SetFrameBuf, GetFrameBuf | basic (hello) |
| sceDisplayWaitVblankStart(CB), WaitVblank(CB), GetVcount, IsVblank | basic |
| sceGeEdramGetAddr, sceGeEdramGetSize | done |

## LoadExecForUser, UtilsForUser, sceUtility, scePower (`kernel/misc.rs`)

| Function | Status |
|---|---|
| sceKernelExitGame, ExitGameWithStatus | done |
| sceKernelRegisterExitCallback | stub |
| sceKernelDcache* / Icache* | stub (caches not emulated) |
| sceKernelLibcTime, LibcClock, LibcGettimeofday | done (fixed epoch) |
| sceUtilityGetSystemParamInt, GetSystemParamString | done |
| scePowerSet/GetClockFrequency family | done (the CPU clock sets emulated speed) |
| scePower battery, lock, tick, callbacks | stub |

## Kernel internals

- Module loader (`kernel/loader.rs`): ELF and PRX (type A relocations), imports patched to
  `jr ra; syscall`, module_start from the module's own entry table, module_start_thread_parameter.
- Trampolines in kernel RAM at 0x08000000: a thread's return address (ends the thread with v0).
