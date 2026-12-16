# Contributing to Kumquat

Kumquat is a from-scratch PlayStation Portable emulator in Rust, Fruit Basket No. 14. The other
fruits share its layout. Fig (PlayStation) was the template for the workspace, the test harness, CI
and the docs. The same goes for releases, the FFI and the desktop frontend. Fig was also the model
for a high-level-emulated kernel. Starfruit (Nintendo 64) started at the same time from its own copy
of Fig's CPU. The two share no code. `docs/COMPAT.md` lists every test program and title with its
result. `docs/SOURCES.md` records the sources, crates and exposures. `docs/HLE.md` lists every
module and NID implemented, with its status.

## Ground rules

- Kumquat is written from these sources only:
  - psdevwiki's PSP pages
  - the open pspsdk headers and samples (BSD), as an SDK and API description
  - uofw, as documentation of behaviour only. Never copy its code, and record each use.
  - the MIPS32 manuals and public Allegrex/VFPU documentation
  - the CSO/PBP/PRX/ELF/SFO/PMF format documents
  - test-program sources (licence checked and recorded)
  - Fig's code
- These are off-limits, with no source, no diffs and no reading:
  - PPSSPP, including pspautotests' PPSSPP-generated expected outputs
  - JPCSP, PCSP, potemkin, Vita3K's PSP paths, Adrenaline and any other PSP emulator
  - leaked Sony SDK material and firmware dumps
  - wiki pages derived from any of these

  I can't accept a contribution that's derived from one of them.
- There's no firmware and there won't be any. That means no firmware dump, no flash0 and no
  real-firmware `.prx` in any frontend or test. Every module is high-level emulated by NID in
  Kumquat's own code. NIDs are computed, never copied. Each is the first 4 bytes of the SHA-1 of
  the name.
- Game images only: `.iso`, `.cso` (CISO v1, zlib), `.chd`, and DRM-free `.pbp`.
- Encrypted executables (`~PSP`): a non-empty plain `BOOT.BIN` is loaded when present. An
  encrypted-only title is logged in `docs/COMPAT.md` and does not boot. A decrypter (the reserved
  cargo feature `prx-decrypt`) is deferred. It waits until a clean description of the procedure
  exists. If it's ever written, it will come from psdevwiki's documentation. Its decrypted bytes
  will stay in memory only. It won't use any emulator, decrypter or libkirk code. Never use the
  toolchain image's PrxEncrypter, pspdecrypt.h or libpspexploit.
- ATRAC3 and ATRAC3plus are decoded from the prose specifications in `docs/spec/`. That's a
  two-session split (`docs/SOURCES.md` "Codecs"). Whoever works on the decoders never reads FFmpeg
  or any other decoder's code. AVC uses the vendored `rusty_h264-decoder` crate
  (`vendor/README.md`). Text inside `vendor/` keeps its original bytes.
- The CPU started from a copy of Fig's R3000A (fig `fig-core/src/cpu/`). It grew into the
  Allegrex inside `kumquat-core`. The copy is recorded in `docs/SOURCES.md`.
- No per-game hacks without a documented justification in `docs/COMPAT.md`.
- A milestone is done only when its gate passes headless through `cargo test`. Don't weaken, skip
  or special-case a test. A change that causes a regression doesn't go in.
- Review a contact sheet of the PNGs before you pin a golden.
- Images are never committed. `KUMQUAT_TESTS_DIR` holds downloaded test programs
  (`scripts/fetch-tests.*`, pinned sources; none yet). `KUMQUAT_ROMS` points at your own images of
  the titles in `docs/COMPAT.md`. Their sha1s go in a `MANIFEST` beside them. Kumquat only reads
  them and never writes next to them. Tests that need them are skipped when the variable isn't set.
- Read `docs/branding/README.txt` before you touch any UI, README, icon, window title or about
  screen. In short:
  - Paper F4EFE3 / Ink 1A1A1A / Seed C8322A (Night 141414 / Cream EDE6D6 / Night seed E5483C)
  - the Archivo ExtraBold wordmark
  - red only as seeds (points, never a fill)
  - the `-small` mark below 32 px
  - the mark only where no game is

  The names and marks are not MIT-licensed (see `NOTICE`).
- Speed is the main risk. iOS forbids a JIT, so the interpreter is the mobile engine. Keep
  fetch/decode, the memory map, the VFPU and the GE rasteriser allocation-free and table-driven.
  Judge speed only under `--profile dist`, never `--release`. The cached interpreter keeps the
  plain interpreter as its reference. The v1.0 speed gate runs under `scripts/bench-m8.sh`. It
  needs 0 misses at Q = 2 (the frame queue) and fps >= 59.94 per row. p99 is reported but not
  gated.
- Commits are signed.

## Layout

```
kumquat-core/     no deps by default (features `cso` = miniz_oxide, `savestate` = serde + bincode,
                  `chd`, `avc` = rusty_h264-decoder)
  cpu/            mod.rs: the Allegrex interpreter (from Fig 98daaca's R3000A copy): MIPS32 + the
                  Allegrex extras (MIN/MAX, CLZ/CLO, EXT/INS, SEB/SEH, BITREV, WSBH/WSBW, ROTR,
                  MADD/MSUB, LL/SC), branch-likely, no load delay. `Cpu::run(mem, budget)` stops on
                  syscall/break/fault (Stop) with pc past a syscall. fpu.rs (COP1 .S/.W), vfpu.rs
                  (COP2: registers, prefixes, vector/matrix ops), cop0.rs (a register file only),
                  disasm.rs, tests.rs; cache.rs: the cached interpreter (the default;
                  KUMQUAT_CPU=plain runs the plain one, the reference): superblocks of decoded ops
                  with handler functions, re-checked against memory when a watched code page is
                  written, and lockstep tests against the plain one
  mem.rs          Memory: 16 KB scratchpad, 2 MB VRAM (mirrored x4), 32 MB RAM; every segment
                  folds with & 0x1FFFFFFF; hardware registers read 0 (counted in io_reads/writes);
                  every RAM write goes through it (`ram` is crate-private; slice_mut_n to write a
                  span) so writes to watched code pages are counted for the block cache
  ge/             the GE: mod.rs (registers, list interpreter: CALL/RET/JUMP, stall, FINISH/SIGNAL,
                  block transfers), vertex.rs (VTYPE layouts, transform), texture.rs (formats,
                  CLUT, swizzle, DXT, filtering), raster.rs (clipping, triangles/sprites/lines, the
                  pixel pipeline `fragment`, exact row spans, clear fills), fast.rs (the
                  fixed-function fast path; `Ge::plain` turns it off and a test draws scenes plain,
                  fast and banded, VRAM must match), pool.rs (row bands on worker threads;
                  Ge::threads / KUMQUAT_GE_THREADS=1 for one thread), batch.rs (fast-path
                  triangles queued and drawn in row bands, each pixel in submission order),
                  patch.rs (bezier, spline)
  image/          mod.rs (SectorSource, MemSource, ReaderSource, sniff), iso9660.rs (+ build() for
                  tests), cso.rs (+ build()), chd.rs, pbp.rs, sfo.rs (+ build())
  codec/          atrac3.rs, atrac3plus.rs (+ atrac3plus_tables.rs, generated by
                  scripts/gen-atrac3plus-tables.py), riff.rs
  elf.rs          ELF/PRX: segments, type A relocations (B is a named error), module info
  kernel/         mod.rs: Kernel, Ctx (arg/ret), Func/Library tables (func! macro), link() of
                  imports to syscall codes, syscall dispatch + --trace-hle, `missing` for unknown
                  NIDs, time in ps, vblank events, reschedule; nid.rs (SHA-1, computed NIDs),
                  errors.rs (pspkerror.h + uofw-documented codes), loader.rs, thread.rs, mutex.rs,
                  sysmem.rs, io.rs (disc0/umd0 over ISO 9660, ms0 over a host dir, stdout/stderr
                  to the TTY), display.rs, ge.rs, intr.rs, sync.rs, ctrl.rs, umd.rs, modmgr.rs
                  (system modules HLE'd, never loaded), audio.rs, sas.rs, atrac.rs, mpeg.rs,
                  psmf.rs, msgpipe.rs, pool.rs, rtc.rs, savedata.rs, misc.rs (LoadExec, Utils, sceUtility, scePower, Kernel_Library)
  lib.rs          Psp { cpu, mem, kernel, sfo }: boot_elf / boot_pbp / boot_umd (BOOT.BIN, else a
                  plain EBOOT.BIN, else BootError::Encrypted), run_frame (idle-skips to the next
                  event when no thread is ready), picture, tty, exit
kumquat-test/     lib: open (iso/cso/pbp/elf/chd by magic), run, frame_hash (xxh3 of w, h, RGBA),
                  write_png, summary (the "ok - / FAIL - / N/M passed" lines), run_test_program,
                  InputScript (sceCtrl button names); bin kumquat-test (--frames --input --png
                  --shots --expect --tty --trace-hle --program --stats --peek --boot-info --ms
                  --watch --break-at --ge-trace --wav; exit 0 pass / 1 check failed / 2 error).
                  tests: golden.rs (tests/golden.toml), compat.rs (tests/compat.toml:
                  KUMQUAT_ROMS checkpoints driven by tests/inputs/; KUMQUAT_GOLDEN_RECORD /
                  KUMQUAT_COMPAT_RECORD=1 write PNGs to target/), own_programs.rs, titles.rs,
                  images.rs, cpu_modes.rs, states.rs
kumquat-frontend/ bin `kumquat` (Fig's frontend at 98daaca, adapted; basket-* v0.6.0): the window
                  (library, game window + pause panel, save states, settings), pads (left stick =
                  nub), --headless/--bench, launcher flags --slot/--no-resume/--fullscreen/
                  --exit-on-quit. glue.rs: Console (Psp + host inputs), 240x136 picture, slots
                  `KMQT`, slot 9 = resume; ms0 = <data>/kumquat/ms0; rewind opt-in
kumquat-ffi/      rlib for the apps (fb_kumquat_*): CORE-ABI v1.0, v1.1, v1.3's FbFile + set_axes,
                  v1.6 (docs/ffi-v1.6.md, frozen); tests/abi.rs (hello golden + game_id)
tests/roms/       own MIT test programs (pspsdk Makefiles; common/kq.h CHECK/CHECK_EQ, kq_done);
                  built into bin/*.pbp + MANIFEST, COMMITTED; hello is the app golden
tests/chd/        synthetic CHD fixtures (make.py)
vendor/           rusty_h264-decoder 0.16.0 with one patch (vendor/README.md)
scripts/          build-test-roms.sh/.ps1 (Docker, image pinned in rom-toolchain-pin.txt),
                  fetch-tests.sh/.ps1 (no public suite pinned yet), bench-m8.sh (the speed gate),
                  gen-atrac3plus-tables.py, nid-names.py, site-data.py (the site's nightly zip and
                  compat.txt; --self-test)
docs/             SOURCES.md, COMPAT.md, HLE.md, ffi-v1.6.md, spec/ (the codec specifications)
.github/          ci.yml (tests on every push and pull request); release.yml (tests, then four
                  player packages; a tag publishes, a manual run uploads artifacts only)
```

Workspace: edition 2024, rust-version 1.89, release = thin LTO, `dist` profile = fat LTO.

## Commands

```powershell
cargo test --workspace
cargo run --release -p kumquat-test -- tests/roms/bin/hello.pbp --frames 30 --tty --program --png out.png
cargo run --release -p kumquat-test -- <image> --frames 600 --trace-hle 2> trace.txt   # every HLE call
cargo run --release -p kumquat-frontend -- --headless --frames 60 --dump out.png <image>
sh scripts/build-test-roms.sh       # after editing tests/roms (Docker); commit tests/roms/bin
bash scripts/bench-m8.sh "$KUMQUAT_ROMS"                 # the speed gate (dist build)
```

`KUMQUAT_TESTS_REQUIRED=1` turns a skip into a failure (CI sets it). Run `.ps1` scripts with
`pwsh -File`. The test programs' sources are LF (.gitattributes) because MANIFEST hashes them.
Linux builds need `pkg-config` and the ALSA and udev headers (`libasound2-dev libudev-dev`).

## Shared docs

The fruit-basket repository's `docs/` cover re-pins, releases and launcher flags. Those are
ECOSYSTEM, LAUNCHER-CONTRACT, RELEASING and DEPS. The basket-* crates are used at tag v0.6.0.
CORE-ABI is defined in the fruit-basket-ios repository's `docs/CORE-ABI.md`. Fig's v1.3 mapping is
in the fig repository's `docs/ffi-v1.3.md`. Any ABI change is a new CORE-ABI revision.

## CI

`.github/workflows/ci.yml` runs on GitHub-hosted runners on every push and pull request. It:

- runs `scripts/site-data.py --self-test`
- then runs `cargo test --workspace` with `KUMQUAT_TESTS_REQUIRED=1` twice, the second time with
  `KUMQUAT_CPU=plain`
- builds kumquat-ffi for aarch64-apple-ios and aarch64-apple-ios-sim
- checks it for aarch64-linux-android

`release.yml` runs the tests, then builds the windows-x64, linux-x64, macos-x64 and macos-arm64
packages. Only a `v*` tag publishes a release. That release has the checksums, hello.pbp with its
NOTICE for the apps, and the CHANGELOG notes.
