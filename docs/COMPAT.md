# Compatibility

Every test program and title with its result. Per-game hacks need a justification here first.

## Own test programs (tests/roms, MIT)

| Program | What it checks | Result |
|---|---|---|
| hello | newlib start-up through the HLE (module_start, threads, LwMutex, sysmem, stdio), TTY through sceIoWrite, a framebuffer through sceDisplay | 4/4 pass (M0) |
| cpu | integer ALU, shifts and rotates, CLZ/CLO, SEB/SEH, WSBH/WSBW, BITREV, EXT/INS, MOVZ/MOVN, MIN/MAX, MULT/DIV, MADD/MSUB(U), LWL/LWR/SWL/SWR, sign extension, no load delay, LL/SC, delay slots, the branch-likely family, link registers | 74/74 pass (M1) |
| fpu | ADD/SUB/MUL/DIV/SQRT.S, ABS/NEG/MOV.S, infinities, NaN, ROUND/TRUNC/CEIL/FLOOR.W.S, CVT.W.S under the four rounding modes, CVT.S.W, all sixteen compare conditions via BC1T, BC1FL nullification, LWC1/SWC1/MFC1/MTC1, FCR31 RM | 47/47 pass (M1) |
| kernel | threads and priorities (preemption on StartThread and on a semaphore signal), thread arguments and exit status, semaphores (poll, overflow, timeout), event flags (AND/OR, WAITCLEAR, Clear, Poll), the recursive LwMutex against another thread, DelayThread timing, wakeup counting, callbacks (Notify, Check, counts, arguments), vblank and a vblank sub-interrupt handler, a GE list (clear, sprite, exclusive edges) with its finish callback | 66/66 pass (M2) |
| stick | the memory stick as CORE-ABI v1.6 has it (needs an empty stick folder): a file written and read back, stat'd by other cases, the PSP's own error numbers (non-empty rmdir 0x8001005A, missing file, existing directory), remove and rmdir, the free-space devctl at most 1 GiB, a save and a load through sceUtilitySavedata (AUTOSAVE, AUTOLOAD) | 21/21 pass (M7; also through kumquat-ffi, 8 stick writes) |
| bench | not a test: the speed workload (`scripts/bench-m8.sh`); its checksum is checked against a host computation | checksum matches |

## Public test suites

None used yet (docs/CLEAN-ROOM.md "Test suites").

## Goldens

The pinned hashes in tests/golden.toml (the gu pages) and tests/compat.toml are **regression
goldens**: Kumquat's own renders, reviewed by eye, with no hardware reference.
The GE's correctness check is gu's 18 exact pixel readbacks (own_programs.rs `gu`). Known GE
gaps: the VRAM depth mirror at 0x04600000 (pspsdk zbufferfog) is not emulated; dithering is
applied to 16-bit framebuffers only; clipping is against w > 0, not the near plane.

**Sampling rule (2026-10-13):** the rasteriser samples at pixel centres (x + 0.5, y + 0.5) for
coverage and every interpolated value. The evidence is shipped art: Ridge Racer's title
background is two mirrored halves (x 0..240 and 480..240, both u 0..240, 240 texels of art in
a 256-wide texture) that meet exactly at x = 240. Sampled at pixel corners, pixel 240 reads the
padding texel and draws a dark seam; at centres it reads texel 239 and the halves join. The
change moved every golden by up to half a pixel (edges, gradients, filtered texel boundaries
only; re-reviewed and re-pinned 2026-10-13) while all exact readbacks still pass (gu 18/18,
vfpu 75/75).

## Titles (KUMQUAT_ROMS)

| Title | Boot executable | Result |
|---|---|---|
| Lumines (ULUS10002) | plain BOOT.BIN (PRX, 796208 bytes) | **M2 gate** (titles.rs, behaviour only). **M3 exit** checkpoints pinned in tests/compat.toml (reviewed 2026-10-13): the Ubisoft, Bandai and Q Entertainment logos (frames 300, 600, 800), the title screen with no input (1100), then with tests/inputs/lumines.toml the log-in screens (name, design) and the main menu (1900). No missing NIDs, no faults; silent (SAS is M5). (The M2 note of a name-entry screen at frame 900 was a sceCtrl bug feeding inverted buttons, fixed in 4d0a13d: the logos and title screen were being skipped.) **M6:** with a memory stick, the log-in character saves to ULUS10002LUMINES and a second boot loads it straight to the main menu (titles.rs `lumines_save_survives_a_restart`); the game saves only once mscmhc0:'s state devctl 0x02025801 reports 4. |
| Patapon (UCUS98711) | plain BOOT.BIN (static ELF, 2380452 bytes) | **No longer a v1.0 exit title (2026-10-14):** menus + intro movie; stops at the pact screen (set aside). The only ATRAC3-music title (its title music). boots: without a memory stick it asks "No Memory Stick Duo... Play game anyway?"; answered Yes (tests/inputs/patapon.toml) it reaches the title screen (logo, NEW GAME / CONTINUE) by frame 2000. **M3 exit** checkpoints pinned in tests/compat.toml (reviewed 2026-10-13): the question (600), the Japan Studio logo (1000), loading (1500), the title (2400). Two functions known only by NID, inferred from its calls (HLE.md). Its disc modules (libccc, libfont, psmf, wrapped in `~SCE`) are Sony's and HLE'd. With a memory stick it reaches the title (the black screen of 2026-10-13 was gone by M5) with CONTINUE selected. **M6:** NEW GAME (tests/inputs/patapon-newgame.toml) plays the intro movie (message pipes, scePsmf, the sceMpeg YCbCr path; titles.rs `patapon_new_game_plays_the_intro_movie`), then the "To those who seeketh earthend" pact screen. **Post-1.0 (2026-10-16): the pact screen works.** It is a cursor screen: the d-pad or the stick moves the quill, and X signs only while the quill is on the "Sign" plate. Earlier runs never moved the quill, so it looked stuck. With tests/inputs/patapon-pact.toml it signs, and the drum scene follows by frame ~6200. **In-game (2026-10-16):** with tests/inputs/patapon-ingame.toml (commands on the beat) it plays the first mission (the PON tutorial, the march with combos, MISSION COMPLETE by ~20100), takes the name, and saves from the obelisk to UCUS98711_DATA01; a second boot's CONTINUE loads it into Patapolis (titles.rs `patapon_save_survives_a_restart`). No missing NIDs. Six checkpoints past the pact (`patapon-ingame`: pact signed 5500, drum 6200, the flag-bearer 10200, the march 13200, MISSION COMPLETE 20100, the save prompt 25100) pinned 2026-10-16 after review. The 1-px white frame around the playfield in the tutorial and march shots is the game's camera-mode border (it shows with the "◎:Camera" hint). Untested: the attack command (CIRCLE CIRCLE SQUARE CIRCLE), which mission 1 does not teach |
| Ridge Racer (ULUS10001) | plain BOOT.BIN (PRX, 2585164 bytes); its kmodule PRXs are `~PSP` (Sony system modules, HLE'd) | exit title (replaces Tekken). Boots: its own no-memory-stick prompt (OK with X), the Namco logo, the Rally-X loading game (SELECT leaves it), the intro movie (AVC and its ATRAC3plus sound since M5; START skips it) and the **title screen** (PRESS START BUTTON) by frame 1850. No missing NIDs. **M4 exit**: checkpoints pinned in tests/compat.toml (reviewed 2026-10-13). **M6:** with a fresh memory stick the driver profile is created and saved (the OSK's text and result are written at ShutdownStart, since the game's second, refused OSK setup clears them), then World Tours and machine selection (`ridge_racer_driver_profile_saves`, tests/inputs/ridgeracer-profile.toml). Not in-race yet |
| Ratchet & Clank: Size Matters (UCUS98633) | plain BOOT.BIN (PRX, 403789 bytes); its game PRXs are plain | exit title (replaces Daxter). Boots with a memory stick (`--ms`): logo movie (AVC since M5; its track is silent), the beach title movie (with sound), main menu (3D, correct), New Game's in-engine space flight to Pokitaru (3D, frames ~1950-2700 under the scripted input), an FMV (AVC since M5), then the Pokitaru beach. **M6:** with sceKernelUnloadModule freeing module memory, Ratchet stands on the beach and the pause menu draws in full (titles.rs `ratchet_reaches_the_beach`, tests/inputs/ratchet-beach.toml); before, the level heap came up short, the HUD's buffer was NULL and a level list did BASE 0, CALL 0 (PROGRESS) |
| Burnout Legends (ULUS10025) | plain BOOT.BIN (PRX, 5075133 bytes); its UMD modules are plain | **v1.0 exit title** (replaces Patapon, 2026-10-14; chosen 2026-10-14 for reaching a race with a real save and calling no missing NID). **M8:** with tests/inputs/burnout.toml on a fresh stick: the intro movie (AVC), the title, New Profile (the name keyboard, "save your profile? YES"), World Tour, the Compact class, and the first race, in traffic, by frame 4000. The profile is a real save (ULUS10025SAVE000: DATA.BIN, ICON0.PNG, PARAM.SFO); a second boot loads it (savedata mode 4) and skips New Profile (titles.rs `burnout_profile_survives_a_restart`); a state taken mid-race replays exactly (states.rs). All nine checkpoints pinned 2026-10-14 (the 1200 logo's mirrored lettering is the title movie's own art: that frame has no GE list, and the same AVC path reads Ridge Racer's card correctly). bench-m8 row: 4300 frames (the race); it passes the v1.0 speed bar (the Q = 2 frame queue, 2026-10-15) on the development PC (0 misses, slack 2.2 ms, p99 23 ms) and on the A18 Pro at abb306d (slack +2.85 to +8.6 ms), thin margins. Cross-platform risk: its mipmapped textures pick their level through the host's `log2f`; the A18's hash matched the development PC's (63006c5cdc096ef6) at abb306d, but another libm could round a LOD differently and change a pixel (watch any hash mismatch on a new platform) |
| Daxter (UCUS98618) | **encrypted only**: BOOT.BIN is 4949041 zero bytes, EBOOT.BIN `~PSP` | **cannot boot (encrypted-only)**: the decrypter is deferred (2026-10-13); no longer an exit title |
| Tekken: Dark Resurrection (ULUS10139) | **encrypted only**: BOOT.BIN is 4835824 zero bytes, EBOOT.BIN `~PSP` | **cannot boot (encrypted-only)**: the decrypter is deferred (2026-10-13); no longer an exit title |
| Crisis Core: Final Fantasy VII (ULUS10336) | plain BOOT.BIN (PRX, 2162537 bytes) | **M8:** boots to its opening movie (by frame 1800). It reads the disc through the bare `umd1:` block device (sectors, not bytes), copies with sceDmacMemcpy, and calls sceKernelCancelSema and scePowerGetPllClockFrequencyInt; all four added. With tests/inputs/crisiscore.toml (UP to New Game at the title, X, X for Normal Mode) it plays the opening movie and is in-engine by frame 19000 (Zack at the station, real-time 3D; the movie runs to ~18500), then the Shinra training room scene at 20000. A button during the attract movie brings the title menu up over it; its cursor starts on Load Game, which with no save runs the save list (LOAD_NO_DATA) and goes back to the logos, as it should. Its movies turn the loop filter off and end many slices in skipped macroblocks, and the AVC decoder left the last such span unreconstructed: a green bar along the bottom macroblock row (fixed by a patch to the vendored decoder, vendor/README.md; titles.rs `crisis_core_movie_has_no_green_bar`). Four checkpoints pinned 2026-10-15 (the title, the mode menu, in-engine at 19500, the training room at 20000) |
| Grand Theft Auto: Liberty City Stories (ULUS10041, v1.05) | plain BOOT.BIN (PRX, 4539836 bytes) | **M8:** plays the Rockstar North logo movie (frame 900), then its intro movie (the title cards, the illustrated credits) through frame 5400. The intro was black: the game plays it through the first movie's ring buffer, whose Atrac clock and end-of-stream flag carried over, so sceMpegGetAtracAu never completed and the video waited on the audio; sceMpegRegistStream now starts a registered stream's clock again. It loads six Sony system modules by `disc0:/sce_lbn0x.._size0x..` paths, all `~PSP`: sceAudiocodec_Driver, sceATRAC3plus_Library, sceSAScore, sceVideocodec_Driver, sceMpegbase_Driver, sceMpeg_library. They are HLE'd by the name in their ~PSP header (modmgr.rs `SYSTEM_MODULE_NAMES`, the same treatment as the file names), never decrypted. Also uses sceKernelSysClock2USec(Wide). With START pressed every 300 frames from 1400 and CROSS every 300 from 1550 it loads Liberty City and is in-game by frame 4000 (Toni beside his car, the HUD). The loading bar used to fill and restart for ever: the stream thread (higher priority) completed a read request inside the instant sceIoRead before the main thread had stored the request's handle, so the completion handler saw a mismatch and never signalled; a synchronous UMD read now blocks its thread for 100 us. Uses sceKernelSuspendThread/ResumeThread. Four checkpoints pinned 2026-10-15 with tests/inputs/gta.toml (the Rockstar Leeds logo, the loading screen, the pause map, in-game at 4000) |
| WipEout Pure (UCUS98612, v1.04) | plain BOOT.BIN (PRX, 3754677 bytes); videocodec.prx and mpegbase.prx `~PSP` (Sony system modules) | **exit candidate, not taken (2026-10-14):** reaches its language selection by frame 1800, calling seven NIDs Kumquat lacks: ThreadManForUser 0x20fff560, 0x27e22ec2, 0x3ad58b8c, 0x94416130 (sceKernelGetThreadmanIdList), 0xc68d9437, 0xd8b299ae, and UtilsForUser 0x37fb5c42 (2301 calls). Not in KUMQUAT_ROMS |
| Monster Hunter Freedom Unite (ULUS10391) | plain BOOT.BIN (static ELF, 1910332 bytes) | **exit candidate, not taken (2026-10-14):** loops loading `disc0:/sce_lbn0x11981_size0x59c0`, which is neither `~PSP` nor an ELF (not investigated: perhaps a packed or game-encrypted module). Not in KUMQUAT_ROMS |

All eight are CHDs (KUMQUAT_ROMS MANIFEST). `kumquat-test <image> --boot-info` gives the
line per image.

Encrypted-only titles (an `~PSP` EBOOT.BIN and no plain BOOT.BIN) are listed here and reported
as found. A clean-room decrypter for them was approved (2026-10-13, feature
`prx-decrypt`), but no clean description of the procedure exists to write it from, so it is
deferred (2026-10-13): they cannot boot, and substitute exit titles
replace them.

## CPU

Behaviour taken from the MIPS32 description and not yet confirmed on hardware (documented
exclusions until a hardware recording settles them):
- DIV/DIVU by zero leave the R3000's results (HI = dividend, LO = -1 or 1).
- FCR0 reads 0.
- FPU conversions of NaN and out-of-range values give 0x7FFFFFFF; denormals are IEEE (no flush).
- INS with msb < pos leaves rt unchanged.
- Whether a successful SC clears the link (so a second SC fails) is not tested; Kumquat clears it.
- FPU arithmetic always rounds to nearest even: FCR31's rounding mode applies to CVT.W.S only.
- FCR31: the writable bits are taken as 0x0183FFFF (RM, flags, enables, cause, C, FS); only RM is
  tested.
- The caches are not emulated (CACHE is a no-op; the kernel's cache calls only return).

VFPU (cpu/vfpu.rs), not confirmed on hardware:
- vsin, vcos, vasin, vexp2, vlog2 and their variants are computed in f64 with Kumquat's own
  series and rounded to f32 (exact to about 1 ulp, deterministic on every host); the VFPU's own
  approximations are not documented. vrcp, vrsq, vsqrt and vdiv are IEEE.
- vdot, vhdp, vfad, vmmul and vtfm sum in f32, left to right; the hardware's internal precision
  is not documented.
- Denormals are IEEE (no flush to zero).
- vf2in/vf2iz/vf2iu/vf2id: NaN gives 0x7FFFFFFF; out-of-range values saturate.
- The random number generator (vrnds, vrndi, vrndf1/2) is an xorshift seeded by vrnds; the
  hardware generator is not documented.
- lv.q/sv.q need only 4-byte alignment (a 16-byte misalignment does not fault).
- A prefix lane that swizzles past a vector's size reads the register's next lane round the
  column (or row).
- vlgb, vsbz and vwbn fault as unimplemented (no title has used them yet).

## GE (ge/)

- Lists run to completion (or to their stall address) inside the call that queues or un-stalls
  them, and take no emulated time; sceGeListSync and sceGeDrawSync never wait.
- Without the stencil test the framebuffer's alpha (stencil) bits are left unchanged; only clear
  mode and stencil operations write them.
- **A fetch from unmapped GE memory ends the current call (RET), or the list when no call is
  open.** Inferred, not documented: the game runs on hardware, so the GE can't hang there; RET
  is the minimal behaviour consistent with that (2026-10-14). Seen in Ratchet &
  Clank, whose level list does BASE 0, CALL 0 (sceGuCallList(NULL)'s encoding); no OFFSET_ADDR or
  ORIGIN_ADDR precedes it. Test: `a_call_into_unmapped_memory_returns`.
- **A per-frame command cap** (`FRAME_COMMANDS`, 5M; a busy 3D frame runs some hundred
  thousand): a runaway list ends there, `Ge::capped` counts it, and kumquat-test reports it.
  Test: `a_runaway_list_stops_at_the_frame_budget`.
- Pixels are sampled at integer coordinates with a top-left rule (a quad on integer corners
  covers [x0, x1) x [y0, y1), like a sprite).
- Not yet (M3): lighting, fog, dithering, logic ops, face culling, mipmaps (level 0 only),
  Bezier and spline surfaces, the bounding-box test (BJUMP never jumps), texture projection from
  normals and environment mapping. The DXT block layout (colour part first) is unconfirmed.

## Kernel

- sceKernelDevkitVersion reports 6.60 (0x06060010), so no title finds the system too old.
- The wall clock (sceKernelLibcTime) starts at 2008-01-01 00:00:00 UTC at boot, for determinism.
- System parameters: English, cross confirms, 12-hour clock, MM/DD/YYYY, UTC.
- UIDs are odd and increasing from 0x00100001.
- sceKernelDelayThread waits at least 200 us.
- A thread's stack is filled with 0xFF unless PSP_THREAD_ATTR_NO_FILLSTACK; sp starts 64 bytes below
  the top (or below its copied arguments).
- Type B PRX relocations (PT 0x700000A1) are not implemented yet: such a module fails to load with
  a named error.
- sceIoDevctl / sceIoIoctl return 0 for every command until a title needs one.
- Sub-interrupt handlers (only PSP_VBLANK_INT is raised) run at vblank on a kernel interrupt stack
  with the interrupted code's gp; GE finish and signal callbacks run the same way. No thread
  switch happens until the last handler returns.
- sceKernelVolatileMemLock always succeeds (0x08400000, 4 MB).
- Asynchronous IO finishes at once; setting an fd's callback while a result is waiting notifies it
  then (on hardware the operation would finish after the callback was set).
- The memory stick is 1 GB with 512 MB free; its insert callback is told "inserted" when it is
  registered.
- sceAtrac decodes ATRAC3 and ATRAC3plus (docs/CLEAN-ROOM.md "Codecs"; the model under
  "Audio").

## Movies (sceMpeg)

- AVC decodes through rusty_h264-decoder (feature `avc`); every PSMF movie on the Ridge Racer and
  Ratchet & Clank discs is H.264 Main profile, level 2.1, CABAC, and none uses B-frames (decode
  order is display order; checked by POC over Ridge Racer's intro and Ratchet's 640 pictures, no
  decode errors). Pictures convert as BT.601 limited range; the alpha of the output is opaque.
  A failed decode leaves a black frame and counts in the handle's `avc.errors`.
- Movie audio decodes (sceMpegAtracDecode, ATRAC3plus). From Ridge Racer's and Ratchet &
  Clank's movies, settling docs/spec/psmf-audio.md's UNKNOWNs 3, 4 and 8:
  - Each private-stream-1 payload starts with the sub-stream id, a byte 00, and a 2-byte
    big-endian count that is always there: the bytes finishing the sound unit cut at the end
    of the stream's previous pack (0 when none). The next `0F D0` sits exactly at 4 + count.
    So the elementary stream is every payload after its 4 bytes, and a stream joined
    mid-way skips the first count bytes.
  - Sound units are an 8-byte header (`0F D0`, the config word, 4 zero bytes in every unit
    seen) and one frame: Ridge 0x2845 (stereo, 560-byte frames), Ratchet 0x285C (stereo, 744).
    Each pack's PTS is that of the first unit starting in it; units step 4180 ticks.
  - Ratchet's movies carry seven audio streams (sub-ids 0-6, one pack each in turn: its
    languages); the game registers stream 0. Only the registered stream's packs feed the
    units and the audio clock. Its first movie's track decodes to exact silence (a logo).
  - Kumquat's model (the API is UNKNOWN in the spec): one AU is one sound unit, decoded to
    2048 stereo s16 samples (8192 bytes, the size Kumquat's QueryAtracEsSize reports). Should
    the units ever fall behind the audio clock, the stream resynchronises at the clock's pack
    (counted in the ring's `a_resyncs`; 0 in every run).
  - Tests: titles.rs `ridge_racer_movie_audio_plays` and
    `ratchet_movie_plays_its_registered_audio_stream` (no failed unit, no resync, loud);
    mutation-checked (silence; taking every stream's bytes).

## Audio

- sceSasCore (`kernel/sas.rs`) mixes VAG ADPCM and PCM voices with pitch (linear interpolation)
  and ADSR envelopes. Kumquat's choices where its sources stop:
  - A VAG block's end flag ends the voice unless it has the repeat bit and the voice was set to
    loop; a looping voice also goes round at the end of its data (to the last loop-start block).
  - The curve numbers of `__sceSasSetADSRmode`: 0 linear increase, 1 linear decrease, 2 linear
    with a quarter rate above 3/4 height, 3 exponential decrease, 4 as 2, 5 direct. Before any
    SetADSR/SetADSRmode a voice attacks at once, holds, and releases at once.
  - `__sceSasSetSimpleADSR` runs the SPU's envelope slopes (psx-spx) on the 0x40000000 scale.
  - The effect: the SPU's reverberator (psx-spx, as Fig runs it) on a buffer of its own, fed
    by each voice's effect volumes, out at EVOL when RevVON's wet switch is on. RevType's numbers
    follow the PS2 SPU2's effect modes (ps2sdk libsd: 1 room, 2-4 studio small/medium/large,
    5 hall, 6 space echo, 7 echo = psx-spx's half echo, 8 delay, 9 pipe = room; anything else
    off), with psx-spx's preset registers. That the PSP's numbering matches is an assumption,
    which a listening check (types 2 and 3) confirms or corrects. RevParam's delay and feedback are not applied.
  - Noise, triangle and steep-wave voices play nothing.
- sceAtrac (`kernel/atrac.rs`, ATRAC3 by `codec/atrac3.rs`). Where the spec marks the library's
  behaviour UNKNOWN, Kumquat's model, checked against Patapon's stream (ATRAC3 joint stereo,
  192-byte frames, `fact` = 1412173 samples + 1902 skip, loop 473275..1414074):
  - Positions are absolute samples from the first frame, the encoder delay (`fact`'s last
    value) included, as the `smpl` loop points are: Patapon's total + skip is its inclusive loop
    end + 1, which fixes both choices. Playback starts at the skip and ends at total + skip.
  - The buffer is a ring over file offsets (byte f at `buf + f % size`). GetStreamDataInfo
    offers the contiguous span after the last byte read, up to the ring's end, never over bytes
    not yet decoded, and no further than the file; GetBufferInfoForReseting points at the
    frame's slot in the ring.
  - DecodeData returns the samples from the position to its frame's end (shorter at the skip,
    the loop end and the end) as interleaved stereo s16; GetNextSample says the same count. A
    mono file comes out on both sides: Ridge Racer (sceAtracSetDataAndGetID, a mono ATRAC3plus
    file) steps its output pointer by 4 bytes a sample (1071 samples = 4284 bytes, then 8192
    for 2048), and all its audio channels are stereo. This settles the ATRAC3plus spec's
    UNKNOWN 6 for these setters.
  - A loop jumps to its start once past its inclusive end, and a streamed one asks for data
    again from the loop start's frame. At any jump (the start, ResetPlayPosition, a loop) the
    decoder is reset and primed with the two frames before (output discarded; the spec's §17.2
    suggestion; Kumquat's choice, not observed behaviour), when the buffer still holds them since its last refill; so the start and a
    loop sound as a straight decode would. A frame whose bytes are not there plays as silence.
  - Ridge Racer's header settles more of the ATRAC3plus spec's UNKNOWNs: `fact` holds the
    total (1122975) and the encoder delay (3025 = 2048 + 977, so its first DecodeData gives
    1071 samples), and the `smpl` loop starts at 3025, the skip itself: loop points are
    absolute, as Patapon's showed. Its config word is 0x242E, as the spec computed.
  - The ATRAC3plus spec's start-up example (§17.3) first called frames 1 and 2 of a repeated
    frame identical; Kumquat found frame 1's first samples still carry frame 0 through the PQF
    history, and the spec author corrected §17.3 (2026-10-14, committed as delivered): frame
    2 starts 222 222 222 222 222 221 ..., frame 1 differs from it only in samples 0-367. The
    codec test `startup_matches_the_spec` checks those numbers.
  - The decoder's three open questions in the spec (§3.10 band count, §3.12 matrix selector 2,
    §3.13 joint-stereo weight ramp) run the reference behaviour (`atrac3::Options`, all
    true); Patapon decodes its 635 frames with no error under them, and they wait for an
    ear check.
- Ridge Racer: its ATRAC3plus menu music (mono, 64 kbit/s) plays from about 9 s, looping
  (titles.rs `ridge_racer_atrac3plus_music_plays`, frames 600-1000: no decode error, RMS about
  2250 against about 850 for the SAS voices alone). The decoded stream alone has harmonic
  peaks at 114, 228 and 457 Hz, 98% of its energy below 4 kHz and no step at frame
  boundaries. Decoding costs nothing visible on its bench row.
- Patapon: its ATRAC3 music plays by the title (titles.rs `patapon_atrac3_music_plays`, frames
  1800-2400: no decode error, RMS about 2650, no SAS voice in that window). Its 55 Hz bass and
  L/R correlation (0.6) match the same file decoded whole from RAM.
  - Output mode 1 (multichannel) writes stereo like mode 0. `__sceSasCore` does not block.
- The SRC channel (sceAudioSRCChReserve at 8-48 kHz) is resampled to the 44.1 kHz mix by
  linear interpolation, its position carried from buffer to buffer: the long-run length is
  exact (each buffer lasts its true time, give or take a sample) and buffers join without a
  step (audio.rs tests). The PSP's own filter is unknown; linear is Kumquat's choice. No bench
  title resamples (Patapon and Ratchet use sceAudioOutput2, 44.1 kHz).
- Lumines: menu music audible (titles.rs `lumines_menu_music_plays`); 0.005% of samples clip in
  its first minute, at the mixer's s16 clamp.
