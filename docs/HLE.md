# HLE modules

Every library Kumquat implements, by the name games import it under, with each function's status.
NIDs are computed from the names (`kernel/nid.rs`: the first four bytes of SHA-1, little-endian);
none is copied. A call to a function not listed lands in `Kernel::missing` (and `--trace-hle`,
with a0-a3) and returns 0.

A function whose name is not public is named `<library>_<NID>` (`scePower_EBD177D6`), and that
NID is used as it stands (`nid()` recognises the form). Each one's behaviour is inferred (not documented anywhere we may read) from
how titles call it, and the inference is written next to it below.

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
| sceKernelWaitThreadEnd(CB) | basic |
| sceKernelDelayThread(CB), sceKernelSleepThread(CB), sceKernelWakeupThread | basic |
| sceKernelSuspendThread, sceKernelResumeThread | basic: a waiting thread keeps waiting and stays suspended when the wait ends (WAITSUSPEND) (GTA: Liberty City Stories) |
| sceKernelReferThreadProfiler, sceKernelReferGlobalProfiler | stub: no profiler, NULL (GTA: Liberty City Stories) |
| sceKernelCreateSema, DeleteSema, SignalSema, WaitSema(CB), PollSema, ReferSemaStatus | basic |
| sceKernelCancelSema | basic: waiters wake with WAIT_CANCEL and are counted, the count resets (Crisis Core) |
| sceKernelCreateLwMutex, DeleteLwMutex, LockLwMutex(CB), TryLockLwMutex, UnlockLwMutex | basic (hello) |
| sceKernelGetSystemTimeLow, GetSystemTimeWide, GetSystemTime | done |
| sceKernelSysClock2USec(Wide), USec2SysClock(Wide) | done (the clock counts microseconds; GTA: Liberty City Stories) |
| sceKernelChangeCurrentThreadAttr | basic |
| sceKernelCreateCallback, DeleteCallback, NotifyCallback, CancelCallback, GetCallbackCount, CheckCallback, ReferCallbackStatus | basic (Lumines' UMD callback) |

## ThreadManForUser, second table (`kernel/sync.rs`)

| Function | Status |
|---|---|
| sceKernelCreateEventFlag, DeleteEventFlag, SetEventFlag, ClearEventFlag, WaitEventFlag, PollEventFlag | done (kernel) |
| sceKernelWaitEventFlagCB, CancelEventFlag, ReferEventFlagStatus | basic |

## SysMemUserForUser (`kernel/sysmem.rs`)

| Function | Status |
|---|---|
| sceKernelMaxFreeMemSize, TotalFreeMemSize | done |
| sceKernelAllocPartitionMemory (Low, High, Addr, Low/HighAligned), FreePartitionMemory, GetBlockHeadAddr | basic (hello) |
| sceKernelDevkitVersion | done (6.60) |
| sceKernelSetCompiledSdkVersion (all variants), GetCompiledSdkVersion, SetCompilerVersion | done |
| SysMemUserForUser_342061E5 | done, as SetCompiledSdkVersion: Patapon calls it first with its SDK version (0x03070010), just before SetCompilerVersion |
| sceKernelPrintf | basic (%d %i %u %x %X %p %c %s) |

## IoFileMgrForUser (`kernel/io.rs`)

| Function | Status |
|---|---|
| sceIoOpen, sceIoClose, sceIoRead, sceIoWrite, sceIoLseek, sceIoLseek32 | basic (stdout/stderr to the TTY: hello). The bare `umd0:`/`umd1:` device is the disc as a block device, read and sought in 2048-byte sectors (Crisis Core); `disc0:/sce_lbn0x<lbn>_size0x<bytes>` opens a byte span by sector (GTA: Liberty City Stories). The memory stick per CORE-ABI v1.6: case-insensitive, contained paths, a fixed PSP error table. A synchronous UMD sceIoRead blocks its thread for 100 us (a fixed cost, not the drive's rate) with its result set, so other threads run; the async forms complete at once (GTA: Liberty City Stories) |
| sceIoDopen, sceIoDread, sceIoDclose, sceIoGetstat, sceIoChdir | basic |
| sceIoMkdir, sceIoRmdir, sceIoRemove, sceIoRename | basic (memory stick only) |
| sceIoDevctl | basic: memory stick inserted, its state (4 = ready, mscmhc0: 0x02025801), free space (a 1 GiB stick, min(host free, 1 GiB) free), the insert callback; others return 0 |
| sceIoIoctl | basic: UMD files' first sector, position, sector size, volume descriptor, seek (behaviour per uofw isofs) |
| sceIoOpenAsync, CloseAsync, ReadAsync, WriteAsync, LseekAsync, Lseek32Async, IoctlAsync | basic: run at once; the result waits for Wait/Poll, the fd's callback is notified (Patapon). CloseAsync keeps the fd open (a callback can still be set on it) until its result is taken |
| sceIoWaitAsync(CB), PollAsync, GetAsyncStat, SetAsyncCallback, ChangeAsyncPriority | basic |

## StdioForUser (`kernel/io.rs`)

sceKernelStdin, sceKernelStdout, sceKernelStderr: done.

## sceDisplay (`kernel/display.rs`)

| Function | Status |
|---|---|
| sceDisplaySetMode, GetMode, SetFrameBuf, GetFrameBuf | basic (hello, Lumines' double buffering) |
| sceDisplayWaitVblankStart(CB), WaitVblank(CB), GetVcount, IsVblank | basic |
| sceDisplayGetFramePerSec | done (60/1.001 in $f0) |

Also in sceDisplay: sceDisplayGetCurrentHcount and GetAccumulatedHcount, done (286 lines a frame,
from emulated time). In IoFileMgrForUser: sceIoAssign, stub (every device is mounted).

## sceGe_user (`kernel/ge.rs`, the GE itself in `ge/`)

| Function | Status |
|---|---|
| sceGeEdramGetAddr, sceGeEdramGetSize | done |
| sceGeListEnQueue, ListEnQueueHead, ListDeQueue, ListUpdateStallAddr | basic (Lumines): lists run at once, up to their stall |
| sceGeListSync, DrawSync | basic (never wait: lists are done when queued) |
| sceGeSetCallback, UnsetCallback | basic: finish and signal callbacks run as interrupts; SIGNAL's jump, call, return and relative texture/CLUT behaviours run in the list (Patapon) |
| sceGeGetCmd, GetMtx, SaveContext, RestoreContext | basic |
| sceGeBreak, Continue, EdramSetAddrTranslation | stub |

## sceCtrl (`kernel/ctrl.rs`)

| Function | Status |
|---|---|
| sceCtrlSetSamplingCycle, GetSamplingCycle, SetSamplingMode, GetSamplingMode | done |
| sceCtrlPeekBufferPositive/Negative, ReadBufferPositive/Negative | basic: a 64-sample ring filled at vblank; Read waits for the next sample (Lumines) |
| sceCtrlPeekLatch, ReadLatch | basic |
| sceCtrlSetIdleCancelThreshold, GetIdleCancelThreshold | stub |

## sceUmdUser (`kernel/umd.rs`)

| Function | Status |
|---|---|
| sceUmdCheckMedium, Activate, Deactivate, GetDriveStat, GetErrorStat, GetDiscInfo | basic (Lumines) |
| sceUmdWaitDriveStat, WaitDriveStatWithTimer, WaitDriveStatCB, CancelWaitDriveStat | basic |
| sceUmdRegisterUMDCallBack, UnRegisterUMDCallBack | basic: notified on Activate |
| sceUmdReplacePermit, ReplaceProhibit | stub |

## ModuleMgrForUser (`kernel/modmgr.rs`)

| Function | Status |
|---|---|
| sceKernelLoadModule, LoadModuleByID | basic: the game's own modules load and link; Sony's system modules on the disc (sc_sascore, libatrac3plus, pspnet*, ...) and anything in flash0: are records only, their libraries HLE'd; so are encrypted (~PSP) modules whose header names a listed Sony module (`SYSTEM_MODULE_NAMES`: sceAudiocodec_Driver, sceATRAC3plus_Library, sceSAScore, sceVideocodec_Driver, sceMpegbase_Driver, sceMpeg_library), for paths that name no file |
| sceKernelStartModule | basic: module_start in its own thread, the caller waits |
| sceKernelStopModule, UnloadModule, SelfStopUnloadModule, StopUnloadSelfModule | basic: UnloadModule frees the module's memory block (Ratchet & Clank sizes each level's heap after unloading its front end) |
| sceKernelGetModuleIdByAddress, GetModuleId, GetModuleIdList, QueryModuleInfo | basic |

## sceAudio (`kernel/audio.rs`)

| Function | Status |
|---|---|
| sceAudioChReserve, ChRelease, Output, OutputBlocking, OutputPanned, OutputPannedBlocking | basic: a 44.1 kHz timeline; blocking output waits for the previous buffer to end |
| sceAudioGetChannelRestLen, GetChannelRestLength, SetChannelDataLen, ChangeChannelConfig, ChangeChannelVolume | basic |
| sceAudioSRCChReserve, SRCChRelease, SRCOutputBlocking, Output2Reserve, Output2Release, Output2ChangeLength, Output2OutputBlocking, Output2GetRestSample | basic: SRC input at another rate resampled to 44.1 kHz (linear, position carried across buffers) |

The samples are kept on the timeline but not played yet: sound output comes with the frontend.

## sceSasCore (`kernel/sas.rs`)

| Function | Status |
|---|---|
| __sceSasInit, __sceSasCore, __sceSasCoreWithMix | done: per-core (by address) mixer of up to 32 voices, one grain of stereo s16; WithMix adds at the given volumes |
| __sceSasGetEndFlag, GetPauseFlag, GetEnvelopeHeight, GetGrain, GetOutputmode | done |
| __sceSasSetVoice, SetVoicePCM, SetPitch, SetVolume, SetADSR, SetADSRmode, SetSL, SetSimpleADSR, SetKeyOn, SetKeyOff, SetPause, SetGrain, SetOutputmode | done (COMPAT "Audio" for the choices) |
| __sceSasRevType, RevEVOL, RevVON | done: the SPU reverberator with psx-spx's presets (COMPAT "Audio" for the type numbers) |
| __sceSasRevParam | basic: accepted, the presets keep their own delay and feedback |
| __sceSasSetNoise, SetTrianglarWave, SetSteepWave | stub: accepted, nothing synthesized |

## sceRtc (`kernel/rtc.rs`)

| Function | Status |
|---|---|
| sceRtcGetTickResolution, GetCurrentTick, GetAccumulativeTime (and the misspelt GetAccumlativeTime), GetCurrentClock, GetCurrentClockLocalTime | basic: ticks are microseconds since 0001-01-01; the clock starts at 2008-01-01 UTC |
| sceRtcGetTick, SetTick, ConvertUtcToLocalTime, ConvertLocalTimeToUTC, IsLeapYear, GetDaysInMonth, GetDayOfWeek, CheckValid, TickAddMicroseconds, TickAddSeconds, TickAddDays, CompareTick | basic |

## ThreadManForUser, third table (`kernel/pool.rs`)

| Function | Status |
|---|---|
| sceKernelCreateVpl, DeleteVpl, AllocateVpl(CB), TryAllocateVpl, FreeVpl, CancelVpl, ReferVplStatus | basic (Ridge Racer): the pool from the partition, first fit inside, 8-byte aligned; waiters served on free |
| sceKernelCreateFpl, DeleteFpl, AllocateFpl(CB), TryAllocateFpl, FreeFpl, CancelFpl, ReferFplStatus | basic: no title uses them yet |

## ThreadManForUser, fourth table (`kernel/mutex.rs`)

| Function | Status |
|---|---|
| sceKernelCreateMutex, DeleteMutex, LockMutex(CB), TryLockMutex, UnlockMutex, CancelMutex, ReferMutexStatus | basic (Ratchet & Clank): owner and count kernel-side, attr 0x200 recursive, 0x100 waiters by priority; unlocking to 0 hands it to the first waiter |
| sceKernelCreateMbx, DeleteMbx, SendMbx, ReceiveMbx(CB), PollMbx, CancelReceiveMbx, ReferMbxStatus | basic (Ratchet & Clank): the queue mirrored into the packets' next words, attr 0x400 by message priority; a send to a waiting receiver goes straight to it |

## ThreadManForUser, fifth table (`kernel/msgpipe.rs`)
| Function | Status |
|---|---|
| sceKernelCreateMsgPipe, DeleteMsgPipe, SendMsgPipe(CB), TrySendMsgPipe, ReceiveMsgPipe(CB), TryReceiveMsgPipe, CancelMsgPipe, ReferMsgPipeStatus | basic (Patapon's movie player): a byte FIFO in host memory; sends go to waiting receivers first, receives take from waiting senders after the buffer; mode 0 whole size, 1 any bytes; try calls are all-or-nothing in mode 0; waiters in FIFO order (no priority attr) |

## scePsmf (`kernel/psmf.rs`)
| Function | Status |
|---|---|
| scePsmfSetPsmf, GetPsmfVersion, GetNumberOfStreams, GetNumberOfSpecificStreams, SpecifyStream, GetCurrentStreamType, GetVideoInfo | basic (Patapon): the header's stream table, kept by the psmf object's address; types 0 AVC, 1 Atrac3+, 2 PCM, 3 other |

## sceMpeg (`kernel/mpeg.rs`)

AVC decodes through rusty_h264-decoder (feature `avc`) and Atrac3+ through Kumquat's own
decoder (`codec/atrac3plus.rs`). Everything around the decoders runs, so a movie plays for its
real length (or until skipped).

| Function | Status |
|---|---|
| sceMpegInit, Finish, QueryMemSize, Create, Delete | basic (Ridge Racer) |
| sceMpegRingbufferQueryMemSize, Construct, Destruct, AvailableSize, Put | basic: Put runs the game's read callback (thread::call_guest) |
| sceMpegQueryStreamOffset, QueryStreamSize | done: the PSMF header (checked against Ridge Racer's movie) |
| sceMpegRegistStream, UnRegistStream, FlushAllStream, FlushStream, MallocAvcEsBuf, FreeAvcEsBuf, QueryAtracEsSize, InitAu | basic |
| sceMpegGetAvcAu | basic: access units split at H.264 access unit delimiters in the PES payload; PTS from the PES or +3003 |
| sceMpegGetAtracAu | basic: 2048-sample AUs on a clock from the registered stream's first Atrac PTS, each taking the next sound unit of that stream |
| sceMpegAvcQueryYCbCrSize, AvcInitYCbCr, AvcDecodeYCbCr, AvcDecodeStopYCbCr, AvcCsc | basic (Patapon): picture buffers in Kumquat's own layout (a 16-byte header, then 4:2:0 planes); AvcCsc converts a rectangle into the frame in the handle's pixel format |
| sceMpegAvcDecode | done with the feature `avc` (rusty_h264-decoder): the last AU decoded and converted to the handle's pixel format and stride; black without the feature or on a decode error |
| sceMpegAvcDecodeMode, AvcDecodeStop, AvcDecodeFlush | done |
| sceMpegAtracDecode | basic: the AU's sound unit as 2048 stereo s16 samples (mono on both sides) |
| sceMpegChangeGetAuMode, ChangeGetAvcAuMode | stub |

## sceAtrac3plus (`kernel/atrac.rs`)

Each context reads the RIFF header (channels, frame size, sample count, encoder delay, loop
points), streams through its buffer as a ring, consumes data at the encoded rate and loops.
ATRAC3 (codec 0x1001) decodes through `codec/atrac3.rs` and ATRAC3plus (0x1000) through
`codec/atrac3plus.rs`, each written from its spec in `docs/spec/` alone. Output is stereo s16
(a mono file on both sides). Positions are absolute (the encoder delay included); COMPAT
"Audio" has the model.

| Function | Status |
|---|---|
| sceAtracGetAtracID, ReleaseAtracID, SetData, SetDataAndGetID, SetHalfwayBuffer, SetHalfwayBufferAndGetID | basic (Patapon) |
| sceAtracDecodeData | basic: ATRAC3 (Patapon's music) and ATRAC3plus (Ridge Racer's) decode |
| sceAtracGetRemainFrame, GetStreamDataInfo, AddStreamData, GetNextSample, GetMaxSample, GetNextDecodePosition, GetSoundSample | basic (Patapon) |
| sceAtracGetBitrate, GetChannel, GetOutputChannel (always 2), SetLoopNum, GetLoopStatus, GetBufferInfoForReseting, ResetPlayPosition, GetSecondBufferInfo, SetSecondBuffer, GetInternalErrorInfo | basic |

## sceImpose (`kernel/misc.rs`)

| Function | Status |
|---|---|
| sceImposeSetUMDPopup, GetUMDPopup, SetHomePopup, GetHomePopup, SetLanguageMode | stub |
| sceImposeGetLanguageMode, GetBatteryIconStatus | basic (English, cross confirms; a full battery) |

## InterruptManager (`kernel/intr.rs`)

| Function | Status |
|---|---|
| sceKernelRegisterSubIntrHandler, ReleaseSubIntrHandler, EnableSubIntr, DisableSubIntr | basic: PSP_VBLANK_INT handlers run at every vblank (Lumines) |

## Kernel_Library (`kernel/misc.rs`)

| Function | Status |
|---|---|
| sceKernelCpuSuspendIntr, CpuResumeIntr, CpuResumeIntrWithSync, IsCpuIntrEnable, IsCpuIntrSuspended | basic: the flag only (no interrupt lands inside a syscall) |

## sceSuspendForUser (`kernel/misc.rs`)

| Function | Status |
|---|---|
| sceKernelPowerLock, PowerUnlock, PowerTick | stub |
| sceKernelVolatileMemLock, VolatileMemTryLock, VolatileMemUnlock | basic: 0x08400000, 4 MB |

## LoadExecForUser, UtilsForUser, sceUtility, scePower (`kernel/misc.rs`)

| Function | Status |
|---|---|
| sceKernelExitGame, ExitGameWithStatus | done |
| sceKernelRegisterExitCallback | stub |
| sceKernelDcache* / Icache* | stub (caches not emulated) |
| sceKernelLibcTime, LibcClock, LibcGettimeofday | done (fixed epoch) |
| sceKernelSetGPO | stub (the debug LEDs) |
| sceUtilityGetSystemParamInt, GetSystemParamString | done |
| sceUtilityLoadModule, UnloadModule, LoadNetModule, UnloadNetModule, LoadAvModule, UnloadAvModule | stub (the modules are HLE'd) |
| sceUtilityOskInitStart, GetStatus, Update, ShutdownStart | basic until M6: each field gets its initial text (or "KUMQUAT"), result CHANGED, written at ShutdownStart (not InitStart: Ridge Racer clears the fields in between); 10 frames opening, 30 visible, 10 closing |
| sceUtilityMsgDialogInitStart, GetStatus, Update, ShutdownStart, Abort | basic until M6: the default button at once; the message goes to --trace-hle |
| sceUtilitySavedataInitStart, GetStatus, Update, ShutdownStart | basic until M6 (kernel/savedata.rs): requests run at once on ms0:/PSP/SAVEDATA/<game><save>/ (LOAD/SAVE and the LIST, AUTO, READ/WRITE/MAKE, DELETE/ERASE, SIZES, LIST, FILES and GETSIZE modes; list modes take the first fitting name; secure files kept plain); with no memory stick, each mode's NO_MEMSTICK result. Status 1, 2, 3 then 4, 0 |
| scePowerSet/GetClockFrequency family | done (the CPU clock sets emulated speed) |
| scePowerGetPllClockFrequencyInt | done: the larger of the CPU clock and twice the bus clock |
| sceDmacMemcpy, sceDmacTryMemcpy (sceDmac) | done: copied at once (Crisis Core) |
| scePower_EBD177D6 | done, as SetClockFrequency: Patapon calls it with (333, 333, 166) and (222, 222, 111), that call's (pll, cpu, bus) |
| scePower battery, lock, tick, callbacks | stub |

## Kernel internals

- Module loader (`kernel/loader.rs`): ELF and PRX (type A relocations), imports patched to
  `jr ra; syscall`, module_start from the module's own entry table, module_start_thread_parameter.
- Trampolines in kernel RAM at 0x08000000: a thread's return address (ends the thread with v0),
  a callback's return (0x08000008) and an interrupt handler's return (0x08000010). Interrupt
  handlers use a 64 KB stack below 0x08020000.
