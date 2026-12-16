# Sources

Kumquat is written from public documentation, the open SDK, and observed behaviour of test
programs. This file records every source used, every third-party crate, and every exposure.
Keep it current.

Most of the code is written by an AI coding agent. The lists below are the rules it worked
under: what it could open and what it could not. They cover what was read while the code was
written. What a model saw in training can't be checked the same way.

## Off-limits (never read, diffed or run for comparison)

- PPSSPP, including pspautotests' expected outputs where PPSSPP generated them
- JPCSP, PCSP, potemkin
- Vita3K's PSP paths, Adrenaline
- any other PSP emulator
- leaked Sony SDK material, firmware dumps, and wiki pages that say they derive from any of the above

No firmware, ever: no flash0, no firmware `.prx`, no PSP firmware dump in any frontend or test.
The kernel is HLE by NID, and NIDs are computed (SHA-1 of the name), never copied.

## Sources used

| Source | What for | Licence / status |
|---|---|---|
| Fig (0x000NULL/fig, house code) at 98daaca | `fig-core/src/cpu/{mod,cop0,disasm,tests}.rs` copied into `kumquat-core/src/cpu` as the starting point (pipeline model, instruction skeleton, disassembler); `icache.rs`, `gte.rs` and the R3000A exception machinery dropped. Fig itself is never touched. Workspace layout, harness, CI and scripts follow Fig's. | MIT, ours |
| Fig (0x000NULL/fig, house code) at 98daacab3faff0ecc8f8a8b2fa4d68439f0d50f0 | `fig-frontend/src/{app,glue,input,window,pixels,rewind,brand,config,debug_ui,settings,render_tests,main}.rs`, `src/overlay/{mod,font5x5}.rs`, `src/screens/{mod,game,library,settings,states}.rs`, `build.rs` and `tests/headless.rs` copied into `kumquat-frontend` (M6) and adapted to the PSP; the line drawings and the 16 px sprite redrawn for Kumquat. Fig itself is never touched. | MIT, ours |
| MIPS32 Architecture manuals (vol. II, instruction set) | the integer ISA, branch-likely, SPECIAL3 (EXT/INS/BSHFL), COP1 `.S`/`.W` | public documentation |
| psdevwiki PSP pages | memory map, PBP, PARAM.SFO, PRX (module info, type A relocations, stub/entry tables), NID scheme | public documentation |
| open pspsdk (pspdev/pspsdk, in the pinned toolchain image) | headers as the API description (function names, struct layouts, constants such as `pspctrl.h` buttons, `psputility_sysparam.h` ids, `pspiofilemgr_*.h` flags and stat layout); `pspkerror.h` generated into `kernel/errors.rs` (see below); the SDK builds our own test programs | BSD (`/usr/local/pspdev/psp/share/licenses/pspsdk/LICENSE` in the image) |
| ECMA-119 (ISO 9660) | UMD file system | public standard |
| CSO (CISO v1) format description | `image/cso.rs` | public format |
| FIPS 180-4 | SHA-1 for NIDs (`kernel/nid.rs`) | public standard |
| uofw `src/kd/isofs/isofs.c` and `src/kd/ge/ge.c`, `include/ge_user.h` at 28306bb | behaviour only: the UMD file ioctls (0x01020006 first sector, 0x01010005 seek, ...) and the GE's SIGNAL behaviours (jump, call, return, relative texture and CLUT bases, and how their address is built) | documentation only, no code copied |
| uofw `include/video/lib_mpeg.h`, `include/utility/utility_savedata.h` at 28306bb | the sceMpeg error numbers (NOT_COMPLETED, INVALID_VALUE, OUT_OF_MEMORY) and the savedata NO_MEMSTICK results | documentation only, no code copied |
| ISO/IEC 13818-1 (MPEG-2 systems) and ITU-T H.264 Annex B | the program-stream pack and PES headers and the PTS layout; start codes and NAL type 9 (access unit delimiter), parsed only (`kernel/mpeg.rs`) | public standards |
| uofw `include/audio.h` at 28306bb | the sceAudio error numbers in `kernel/audio.rs` | documentation only, as above |
| pspsdk source (github.com/pspdev/pspsdk at 244f889, BSD) | the GE as libgu drives it: `src/gu/guInternal.h` (command numbers), the `sceGu*.c` functions (each command's argument fields: draw/depth buffers, textures, CLUT, blend, tests, transfers, matrices, viewport, clear), `pspgu.h` (vertex type bits, primitive types, pixel formats, texture functions, blend factors, test functions, stencil ops), `src/ge/pspge.h` (PspGeCallbackData); `src/gum/pspgum_vfpu.c` for how libgum uses `vmmul`/`vrot`/`vmidt` (the matrix-product orientation) | BSD; an SDK, read as the API description. Only usage was taken: no SDK code is in Kumquat |
| Public VFPU descriptions (register naming, the prefix fields, operation semantics) | `cpu/vfpu.rs` | public documentation |
| The pinned toolchain's `psp-as` and `psp-objdump` (binutils with the Allegrex patches) | run as an oracle: each VFPU form was assembled and dumped to confirm its encoding (field positions, sizes, vcst indices, vrot and prefix immediates). Its source was not read | GPL tool, run only |
| uofw `include/sound/lib_sas.h` at 28306bb | the sceSasCore error numbers in `kernel/sas.rs` | documentation only (a header of error numbers), no code copied |
| psx-spx "SPU ADPCM Samples" and "SPU Voice ADSR" (via Fig's `spu.rs`, house code at 98daaca) | `kernel/sas.rs`: the VAG ADPCM filters and block flags, and the ADSR1/ADSR2 register layout `__sceSasSetSimpleADSR` takes, with the SPU's per-sample envelope slopes | public documentation; Fig is ours |
| psx-spx "SPU Reverb Examples" (psx-spx.consoledev.net, fetched 2026-10-14) and the reverb formula via Fig's `spu.rs` | `kernel/sas.rs`: the SAS effect, the SPU reverberator on its own buffer, and its nine preset register sets (parsed from the page's HTML, not retyped) | public documentation; Fig is ours |
| ps2sdk `libsd.h` (github.com/ps2dev/ps2sdk, Academic Free License 2.0) | the order of the reverb types `__sceSasRevType` takes (off, room, studio 1-3, hall, space, echo, delay, pipe), an assumption that it carries over to the PSP's SAS, which a listening check confirms or corrects (COMPAT "Audio") | AFL-2.0 SDK header, read for the enumeration's order only; no code copied |
| Black-box testing with games' own movie files and calls (2026-10-14) | `kernel/psmf.rs`: the PSMF header's stream table (u16 count at 0x80, 16-byte entries from 0x82: stream id, sub-id, video width/height in 16-pixel units at +12/+13), from the movie files' headers; the scePsmf calls' results and the sceMpeg YCbCr calls' arguments, determined by testing and inspection of how games use them | observation; no emulator, SDK or library source |
| The titles' own sceSasCore calls (`--trace-hle`) | the argument roles of each `__sceSas*` function (core address, grain, voice index, VAG address/size/loop, pitch 0x1000 = 1, volumes to 0x1000, ADSR flag masks, rates on a 0x40000000 envelope) | observation of our own runs |
| uofw `include/common/errors.h` at 28306bb | error numbers pspkerror.h lacks: the mutex and LwMutex errors, the `0x8001xxxx` file errnos, `ILLEGAL_ALIGNMENT_SIZE`, the generic `0x800001xx` argument errors (all marked in `kernel/errors.rs`) | used as documentation only, no code copied (repository licence: not asserted) |

`kernel/errors.rs` was generated from pspkerror.h with:
```
sed -n 's/^[[:space:]]*SCE_KERNEL_ERROR_\([A-Z0-9_]*\)[[:space:]]*=[[:space:]]*\(0x[0-9a-fA-F]*\).*/pub const \1: u32 = \2;/p' pspkerror.h
```

## Test programs

Kumquat's own (MIT), in `tests/roms`, built by `scripts/build-test-roms.sh` in the pspdev
Docker image pinned by digest in `scripts/rom-toolchain-pin.txt` (v20261001, psp-gcc 15.2.0).
The built programs link newlib and the pspsdk's libraries (BSD-style licences) and libgcc (the
GCC Runtime Library Exception). `tests/roms/bin/hello.NOTICE.txt` carries the pspsdk LICENSE and
newlib's COPYING.NEWLIB from the image; `release.yml` ships it beside `hello.pbp` for the app CIs. The image also ships CFW and
decryption tools (`PrxEncrypter`, `pspdecrypt.h`, `libpspexploit`); they are never used.

### Test suites (licences checked at M0)

| Candidate | Licence | Status |
|---|---|---|
| pspautotests (github.com/hrydgard/pspautotests, cc5ab46) | **none granted**: LICENSE.txt reads "TO FILL WITH THE LEAST RESTRICTIVE COMPATIBLE LICENSE"; the repository is maintained alongside PPSSPP, and its README says expected outputs are "preferably from a real PSP", so their provenance is mixed | **not used**. Only the README and LICENSE.txt were read, to judge it; no test source and no expected output was opened. |
| pspsdk samples (BSD, in the toolchain image) | BSD | allowed as GE smoke programs, goldens only after a contact-sheet review; not used yet |

Ruling (2026-10-13): pspautotests is **not used** (never open its tests or expected
files); the pspsdk samples are allowed as above; Kumquat's own self-checking MIT programs carry
M1-M4. Behaviour the manuals leave open, which only hardware could settle, is a documented
exclusion in COMPAT with the chosen behaviour and the reason (there is no PSP hardware for
recordings). uofw stays documentation for behaviour and numbers, never code structure.

## Third-party crates

| Crate | Version | Licence | Where |
|---|---|---|---|
| miniz_oxide | 0.9 | MIT OR Zlib OR Apache-2.0 | kumquat-core, feature `cso` (raw deflate for CSO) |
| serde | 1 | MIT OR Apache-2.0 | kumquat-core, feature `savestate`; kumquat-test; kumquat-frontend |
| bincode | 1.3 | MIT | kumquat-core, feature `savestate` |
| libc | 0.2 | MIT OR Apache-2.0 | kumquat-core on Unix hosts only: `statvfs`, the memory stick's free space (bindings; no C is compiled) |
| anyhow | 1 | MIT OR Apache-2.0 | kumquat-test, kumquat-frontend |
| basket-app, basket-ui, basket-build (fruit-basket) | tag v0.6.0 | MIT, ours | kumquat-frontend: the shared frontend (audio, pacing, slots, library, pads, prefs, icon; the design language; the exe icon). Never edited from here. Their own dependencies: cpal (Apache-2.0), gilrs (Apache-2.0 OR MIT), minifb (MIT OR Apache-2.0), tiny-skia (BSD-3-Clause), fontdue (MIT OR Apache-2.0 OR Zlib), png, dirs (MIT OR Apache-2.0), toml, serde, chrono (MIT OR Apache-2.0), raw-window-handle, winresource (MIT, build only, Windows) |
| minifb 0.29, gilrs 0.11, tiny-skia 0.12, dirs 7, chrono 0.4, windows-sys 0.61 | as listed | as above; windows-sys MIT OR Apache-2.0 | kumquat-frontend (the window, pads, drawing, folders, times; windows-sys for the display size) |
| miniz_oxide | 0.9 | MIT OR Zlib OR Apache-2.0 | kumquat-frontend: slot bodies are the core's state deflated (zlib) |
| clap | 4 | MIT OR Apache-2.0 | kumquat-test, kumquat-frontend |
| xxhash-rust | 0.8 | BSL-1.0 | kumquat-test (frame hashes) |
| png | 0.18 | MIT OR Apache-2.0 | kumquat-test, kumquat-frontend |
| toml | 1 | MIT OR Apache-2.0 | kumquat-test (input scripts, goldens), kumquat-frontend (settings) |
| sha1_smol | 1 | BSD-3-Clause | kumquat-test, dev-only (MANIFEST check) |
| rusty_h264-decoder, rusty_h264-common | =0.16.0 | BSD-2-Clause | kumquat-core, feature `avc` (on in kumquat-frontend, kumquat-ffi and kumquat-test): the AVC decoder, `default-features = false` + `std` (no accelerator crate, no allocator crate). Its own dependencies: bytemuck, wide, safe_arch (Zlib OR Apache-2.0 OR MIT), once_cell (MIT OR Apache-2.0), portable-atomic (Apache-2.0 OR MIT, targets without 64-bit atomics). `cargo deny list` (2026-10-14): no copyleft licence anywhere in the workspace. H.264 patent exposure in releases: accepted (2026-10-14) |
| chd (chd-rs) | 0.3.4 | BSD-3-Clause | kumquat-core, feature `chd` (`image/chd.rs`, behind `SectorSource`; used by kumquat-test and kumquat-ffi): PSP images are often kept as CHDs. Its own dependencies, all pure Rust: claxon (Apache-2.0), lzma-rs-perf-exp (MIT), ruzstd (MIT), flate2 + zlib-rs (MIT/Apache-2.0, Zlib), crc + crc-catalog, bitreader, arrayvec, num-traits/num-derive, text_io, byteorder, cfg-if (MIT/Apache-2.0 or Unlicense/MIT), twox-hash (MIT), simd-adler32 (MIT), adler2 (0BSD/MIT/Apache-2.0), unicode-ident (MIT/Apache-2.0 and Unicode-3.0) |

The CHD layouts (DVD units of 2048 bytes; CD frames of 2352 + 96 bytes with `CHT2`/`CHTR`
track metadata) follow Fig's `chd.rs` (house code) and the chd crate's public API. No MAME or
chdman source was read.
Since 2026-10-15 the crate's `codec_api` feature is on: a multi-hunk read decodes its hunks in
parallel, each worker with its own codecs built from the V5 header's tags, through the crate's
public codec, map and raw-hunk API (`image/chd.rs` `fill_window`). The test fixtures
(`tests/chd/*.chd`) are synthetic discs of our own data, made into CHDs by the `chdman` binary
(MAME 0.264, in a container; `tests/chd/make.py`); running the tool is not reading its source.

## Exposures

- 2026-10-13: uofw `include/common/errors.h` read for error numbers (above). No uofw code read.
- 2026-10-13: pspautotests README.md and LICENSE.txt read to assess the licence (above).
- 2026-10-13: uofw `include/audio.h` read for the sceAudio error numbers. No uofw code read.
- 2026-10-13: uofw isofs.c (ioctl) and ge.c (signal handling) read for behaviour.
- 2026-10-13: pspsdk source (BSD) read for the GE command layouts and libgum's VFPU usage (above).
- 2026-10-14: uofw `include/sound/lib_sas.h` read for the SAS error numbers. No uofw code read.
- 2026-10-14: a web search for SAS documentation returned, among its results, a summary of a
  JavaScript PSP emulator page that says it ports PPSSPP's SAS code. The page was not opened; the
  search tool's own summary said, in one sentence, that its grain routine mixes the active voices
  and blocks the thread for the grain's time. Nothing was taken from it (Kumquat's
  `__sceSasCore` does not block; sceAudio does the timing). Recorded as an exposure.
- 2026-10-14: psdevwiki's PSP search returned 403 (Cloudflare), as before; no SAS page read.

## Codecs (decided 2026-10-14)

- **ATRAC3 and ATRAC3plus: a two-session split.** A separate spec author reads FFmpeg's
  ATRAC3/ATRAC3plus decoders (LGPL) as behaviour only, with the
  public write-ups (the linux-minidisc ATRAC3plus notes, psdevwiki, the RIFF/AT3 header docs),
  and writes prose specifications with tables as numbers and no code: `docs/spec/atrac3.md`,
  `atrac3-tables.md`, `atrac3plus.md`, `atrac3plus-tables.md`, `psmf-audio.md`, each with a
  provenance header, reviewed for leaked code before they land. Kumquat's decoders are written
  from those files alone: the implementer never opens FFmpeg, its diffs, or any other decoder's
  code. A grey area, accepted: the tables come from LGPL code, carried as numbers. Order: ATRAC3
  (Patapon), then ATRAC3plus (Ridge Racer's stream, movie audio); silence until each lands.
- **ATRAC3 decoder landed 2026-10-14:** `kumquat-core/src/codec/atrac3.rs` and `codec/riff.rs`,
  written by the implementer from `docs/spec/atrac3.md` and `atrac3-tables.md` alone. The Huffman
  books are built from their canonical code lengths and the window and IMDCT cosines computed
  from the spec's formulas; the code lengths, band edges, QMF half-taps and the other small
  tables are carried from `atrac3-tables.md` as numbers. The unit tests are the spec's worked
  examples. Checked only
  against our own runs: a game's stream decodes with no frame error, and its statistics look
  like music. The sceAtrac buffer model (absolute positions, the ring, loops) was settled by
  testing with games' own files and calls (COMPAT "Audio").
- **ATRAC3plus decoder landed 2026-10-14:** `kumquat-core/src/codec/atrac3plus.rs`, written by
  the implementer from `docs/spec/atrac3plus.md` alone. Its tables, `codec/atrac3plus_tables.rs`,
  are generated by `scripts/gen-atrac3plus-tables.py`, which parses `atrac3plus-tables.md`
  (never retyped), rebuilds every prefix codebook's canonical codewords from its length counts
  and checks them against the spec's own listing, checks each book's Kraft sum, H2's mirror of
  H1 and the spec's stated check values. The unit tests are the spec's worked examples (§18).
  Checked only against our own runs: a game's stream decodes with no frame error, and testing
  with games' own calls settled the mono output layout (COMPAT "Audio").
  The spec author corrected `atrac3plus.md` §17.3 (and §3.6's summary) on 2026-10-14 after
  Kumquat's start-up result; the corrected file (sha256 65c45ed8...) is committed as delivered.
- **PSMF movie audio (2026-10-14):** `kernel/mpeg.rs` splits the private-stream-1 payloads into
  sound units from `docs/spec/psmf-audio.md` alone; its UNKNOWNs were settled by testing with
  games' own movie streams (COMPAT "Movies").
- **ATRAC3 spec landed 2026-10-14:** `docs/spec/atrac3.md` and `docs/spec/atrac3-tables.md`,
  committed as delivered (reviewed: prose, maths and numeric tables only).
  Written by the spec author from FFmpeg n7.1 (b08d7969, LGPL-2.1) as behaviour, plus
  MultimediaWiki (ATRAC3, RealAudio atrc), Wikipedia, the PSPSDK pspatrac3.h documentation and the
  hcs64 forums; its own provenance header lists every file and page. The implementer has never
  read the reference. Where the spec flags FFmpeg as possibly wrong
  (§3.10 band count, §3.12 matrix selector 2, §3.13 joint-stereo weights), the spec's
  recommendation is implemented behind a switch and settled by ear and by traces. The sceAtrac
  buffer API values the spec marks UNKNOWN are taken from the games' own calls.
- **ATRAC3plus and PSMF audio spec landed 2026-10-14:** `docs/spec/atrac3plus.md`,
  `atrac3plus-tables.md` (the 146 codebooks as bits = value) and `psmf-audio.md`, committed as
  delivered and reviewed the same way. Same method and reference (FFmpeg n7.1 b08d7969 as
  behaviour), plus multimedia.cx (PSMF), Doom9, the FFmpeg-devel PSMF audio threads and trac
  #3233, and a VLC commit read as prose by the spec author only. The implementer has read none of
  them. The spec's computed AT3+ config word for a game's stream (0x242E: mono, 44.1 kHz,
  376-byte frames) matches the real header's bytes after the GUID (`24 2E`).
- **AVC: the `rusty_h264-decoder` crate** (BSD-2, pure Rust), `default-features = false`, an exact
  `=` pin, behind kumquat-core's cargo feature `avc` (on in release builds); black frames when the
  feature is off or a decode fails. H.264 patent exposure in releases: accepted. Its
  licence and its transitive dependencies are listed under "Third-party crates" when it lands.
  Since 2026-10-15 the decoder crate is carried in `vendor/rusty_h264-decoder` (the crates.io
  0.16.0 package, its LICENSE fetched from upstream commit 63b527c) with one Kumquat patch, by
  `[patch.crates-io]`: a picture with the loop filter off now flushes the deferred P_Skip span that
  only `deblock` used to flush (Crisis Core's green bottom row). Reading and patching the decoder's
  own source is within its BSD-2 licence; it is not emulator code. Details in `vendor/README.md`.

## Decryption (feature `prx-decrypt`; not written)

A decrypter for encrypted-only executables was approved on 2026-10-13 and deferred the
same day. Nothing was written: `prx-decrypt` stays reserved, no key is in the repository, and
Daxter and Tekken stay unbootable. Read as documentation while judging it (no decrypter,
emulator or libkirk code was opened): psdevwiki's `KIRK`, `PRX_File_Format` and `Keys` pages, and
SilverSpring's blog posts on PRX decryption and the KIRK engine (archived by uofw). None of them
describes the procedure that turns a tag's keys and the scrambled header into a KIRK 7/1 block,
so the decrypter is deferred until a clean description turns up.
