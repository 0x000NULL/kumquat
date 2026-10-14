# kumquat-ffi: CORE-ABI mapping and v1.6

**Status: FROZEN 2026-10-14 (agreed by iOS and Android).** Reviewed by the iOS and Android
apps; their amendments are folded in (marked "(review)"), and both
gave a final yes on 534dc23 with two changes made here: the fixed host-error table and the
live-stick rule. Any change from here is a new CORE-ABI revision. The
plan called this "the v1.5 save-directory draft"; v1.5 went to Starfruit (frozen 2026-10-14), so
Kumquat's additions are **v1.6**.

Kumquat (PlayStation Portable, No. 14, `fb_kumquat_`) on fruit-basket-ios `docs/CORE-ABI.md`.
Part 1 is what the existing calls (v1.0, v1.1 and the v1.3 pieces a disc machine needs) mean on
the PSP. Part 2 is v1.6: the additive calls for what the PSP has that no earlier revision covers,
above all a **memory stick that is a directory**, not one save blob.

## 1. Mapping onto v1.0, v1.1 and v1.3

`abi_minor()` returns **6** (the newest revision whose calls the core carries, Durian's and
Starfruit's precedent). Until the freeze the v1.6 calls are not exported and it returns 1.
Kumquat implements all of v1.0 and v1.1, none of v1.2 (one screen, no touch, no lid), none of
v1.4 (a game is one image), none of v1.5 (no C buttons, paks or expansion), these v1.3 pieces:
- the `FbFile` type, with **v1.3's disc rules** (the callbacks stay valid until `destroy`: a UMD
  is read while the game runs, a 1.8 GB image never has to fit in memory);
- `set_axes` (the analog nub);

and all of v1.6 (part 2).

| Call | Kumquat |
|---|---|
| `create` | an executable in memory: a **PBP** (`EBOOT.PBP`, DRM-free) or a bare **ELF/PRX** (homebrew, the golden). `bios` is ignored: there is no firmware, ever (every module is HLE'd by NID); pass NULL/0. Anything else is `FB_ERR_ROM`, an encrypted executable (`~PSP`) included. UMD images use `create_disc` (part 2, item 1) |
| `FbInfo` | **480 × 272**, `fps_num 2997`, `fps_den 50` (59.94 Hz, the vblank Kumquat's kernel keeps), 48000 Hz, **1 port** |
| `FbDisplay` | base = max = 480 × 272, `tv_par` 1/1 (the PSP's LCD is 16:9 at square pixels to within 0.8%), flags 0: fixed size, no 4:3 flag |
| `frame_size` | always 480 × 272 |
| `framebuffer` | RGBA8888 of the display buffer the game set (sceDisplaySetFrameBuf), A = 255. The pointer never moves |
| input mask | port 0, **by position**: A (east, bit 0) = **Circle**, B (south, 1) = **Cross**, X (north, 10) = **Triangle**, Y (west, 11) = **Square**; Select (2), Start (3), the D-pad (4-7), R (8), L (9). Bits 12-20 are ignored. (Cross confirms, as the core's system parameters say, so the app's "B = confirm" convention holds) |
| `set_axes` | LX, LY = **the nub**: -32768..32767, Y positive down, mapped to sceCtrl's 0..255 with 128 at rest; no dead zone (the app's). RX, RY are ignored. Port 0 only |
| `audio_read` | 48 kHz stereo, resampled from the PSP's 44.1 kHz mix, paced by emulated time |
| `sram_*` | **size 0**: a PSP game saves to the memory stick (part 2, item 2), never to a blob. `sram_write` is `FB_ERR_SAVE`, `sram_dirty` false |
| `state_*` | Kumquat's own format: a header, then the core's `KQST` state (`KQST`, its version, the machine). About 36 MB uncompressed: the PSP's 32 MB of RAM (the desktop deflates its slot files to 3-7 MB; an app may compress the buffer). See **States** below. Works with the features kumquat-ffi enables (`savestate` is one of them) |
| `reset` | a power-on with the same game: the stick folder and the host inputs stay |

Host inputs survive `reset` and `state_load` (v1.2 rule (d)): the mask and the axes.

**States.** The header is `KMQF`, the FFI's state version (u32 LE), then a length-prefixed (u32
LE) ASCII **identity**: `<game_id> <exe> <disc_version>`, where `<exe>` is the FNV-1a 64 of the
boot executable (16 hex) and `<disc_version>` the PARAM.SFO's `DISC_VERSION` ("" if none). A
state whose identity differs from the running game's (another game, another version or patch of
it, another build of a homebrew) is `FB_ERR_STATE` and changes nothing (review, item 7); so are
another state version and garbage. `game_id` stays the filing key (part 2, item 3).
- **No UMD and no memory stick** in a state: a load keeps the live ones, so a state never rolls
  a save back.
- **No host paths** (review, item 2): files the game had open on the stick are recorded by their
  path on the stick (relative to `ms0:/`, e.g. `/PSP/SAVEDATA/ULUS10002DATA/DATA.BIN`), with
  position and mode, never the host folder, which on iOS changes across reinstalls and restores.
  On a load they are reopened under the folder the core has then (one missing since the state
  was made fails the load, `FB_ERR_STATE`, and changes nothing).
- App notes (no ABI change): 36 MB exceeds Android's 32 MB rewind budget, so Android disables or
  compresses PSP rewind; Android keys states on the image's sha1.

**The golden** (stop-and-report, frozen with the text): `hello.pbp` (Kumquat's MIT
`tests/roms/bin`) after 60 frames with no input, through `create`: 480 × 272, FNV-1a 64 of the
RGBA frame **`4ffb41d17f9702b5`** (both CPU modes; the cream screen with "HELLO, KUMQUAT"), and
its `game_id` **`psp-06494e2a2f2d5d8a`** (review, item 12: its PARAM.SFO carries pspsdk's
default `DISC_ID`, so the rule in part 2, item 3 gives the executable's hash).

## 2. v1.6 additions

All additive. No v1.0-v1.5 signature, layout or meaning changes.

1. **Games on a UMD image:**
   ```c
   FbCore* fb_kumquat_create_disc(const FbFile* files, size_t count, FbStatus* out);
   ```
   v1.3's shape and **v1.3's rules** (the name is Fig's, with Kumquat's prefix): `files[0]` is
   the image, an **ISO**, a **CSO** (CISO v1) or a **CHD** (by content, never by name); `count`
   above 1 ignores the rest. The array and the names live only for the call; `ctx` and `read`
   stay valid until `destroy`. Reads come only from inside a `fb_kumquat_` call, on its thread.
   On failure the core keeps nothing from the call. A read error is a disc error to the game,
   never a crash. NULL and `FB_ERR_ROM` for: not an image, a damaged image, no `PSP_GAME`, or an
   encrypted-only boot executable (Kumquat boots a plain `BOOT.BIN`, else a plain `EBOOT.BIN`).
   There is no disc swap (the PSP has one UMD and no game asks to change it).
   - **CHD** (review, item 10): the crate is **`chd` 0.3.4** (chd-rs), pure Rust: its codecs are
     `claxon` (FLAC), `flate2` on pure-Rust backends (`zlib-rs`, `miniz_oxide`),
     `lzma-rs-perf-exp` and `ruzstd`. No `-sys` crate and no `cc` build step in kumquat-ffi's tree (`cargo tree -e
     normal,build`), so nothing duplicates symbols in the shared `libfbcore.a`. Fig's core reads
     no CHD (only its fig-test does, with the same crate and version); Kumquat's reader sits in
     `kumquat-core` behind the feature `chd`, which kumquat-ffi enables.
2. **The memory stick (a directory):**
   ```c
   FbStatus fb_kumquat_set_memstick(FbCore* core, const char* dir_utf8);
   uint64_t fb_kumquat_memstick_writes(const FbCore* core);
   ```
   - `set_memstick` gives the core the host folder that **is `ms0:/`**, a real path in the app's
     own storage (review: accepted by both apps; never a callback VFS, SAF or security-scoped
     URLs). iOS uses `Documents/Kumquat/ms0` (visible in Files); Android `filesDir/Kumquat/ms0`
     (with an app-side zip export and import). The app uses **one folder for every PSP game**, as
     the PSP and the desktop do (`<data dir>/kumquat/ms0`): saves are
     `PSP/SAVEDATA/<game id><save name>/` with their `PARAM.SFO`, `ICON0.PNG` and data files,
     exactly as on a real stick, so a folder copied between the desktop, the apps and a PSP (or
     its saves) works.
   - The folder must exist; the core creates what the games create under it, and never touches
     anything outside it.
   - NULL or "" means **no stick inserted** (the default): games see none, as on a PSP without
     one (Patapon asks "play anyway?"; Ratchet & Clank needs one).
   - A **power-on setting**, Durian-style: before the first `run_frame` it applies at once;
     after that, at the next `reset`. It survives `reset` and `state_load`. A folder that does
     not exist is `FB_ERR_ARG` and changes nothing. NULL core: `FB_ERR_ARG`.
   - **Case-insensitive paths** (review, item 1). The PSP's FAT ignores case; APFS, ext4 and
     f2fs do not (NTFS hides the difference on the desktop). Each component of a stick path is
     matched against the existing entries ignoring ASCII case; a new name is created exactly as
     the game spelled it. If two host entries differ only in case, the first in byte-wise sorted
     order wins, always. (Writing `DATA.BIN` then opening `data.bin` finds it, on every host.)
   - **Containment** (review, item 8). Every path is resolved inside the folder: `..` is
     collapsed against the stick's root, and the real location of the existing part of each path
     (symlinks, junctions) must lie inside the folder's own real location, or the call fails
     with the PSP's permission error. A `..` check alone is not enough and is not what is done.
   - **Quiet between calls** (review, item 3). Every write the game makes reaches the OS before
     the `fb_kumquat_` call that made it returns: the core holds no user-space buffer across
     calls (open handles are fine; they are unbuffered). So the app may read or copy the folder
     whenever no `fb_kumquat_` call is running. There is no flush call; a crash or a killed app
     loses only what the game had not written.
   - **A live stick** (review). A change to the folder made outside the core while it has the
     folder set, whether by the app, the Files app or a sync, never crashes the core and never
     makes it write outside the folder. The game sees either the old or the new contents of each
     file, and a file it already has open may keep the old one. The game is guaranteed to see the
     change only after the next reset (or a new create). A state load whose open files have gone
     fails with `FB_ERR_STATE`.
   - **Host errors** (review, item 4). The core maps each host error through Rust's
     `io::ErrorKind` (and, for the few kinds that do not say, a per-OS table) onto this fixed
     list, and never passes a host's own number through (errno values differ between Linux,
     Darwin and the PSP's newlib; Windows has Win32 codes):

     | Error | PSP code |
     |---|---|
     | ENOENT | `0x80010002` |
     | EEXIST | `0x80010011` |
     | ENOTDIR | `0x80010014` |
     | EISDIR | `0x80010015` |
     | ENOSPC | `0x8001001C` |
     | EACCES | `0x8001000D` |
     | ENOTEMPTY | `0x8001005A` |
     | ENAMETOOLONG | `0x8001005B` (also any name component over FAT's 255 bytes, on every host) |
     | anything else | EIO `0x80010005` |

     A path that would leave the folder is EACCES. The savedata utility's requests give its own
     access error instead. Never a panic.
   - **Free space** (review, item 5). `sceIoDevctl`'s free-space query and the savedata
     utility's size queries report **min(host free space, `MS_FREE_CAP` = 1 GiB =
     1,073,741,824 bytes)**, in 32 KiB clusters, on every platform (a stick of 1 GiB), so no old
     game overflows a 32-bit count of KB or clusters. If the host cannot say, 1 GiB.
   - **Stray files** (review, item 8). Directories under `PSP/SAVEDATA` that are not a valid save
     (no or an unparseable `PARAM.SFO`, unreadable names, files where directories should be)
     are skipped or reported to the game as damaged data, never a crash.
   - `memstick_writes` (review, items 4 and 6) counts the **successful** writes the game made to
     the stick (each write call, each file created or truncated, renamed or deleted, each
     directory made or removed, each savedata request that changed the stick). It is monotonic
     from `create` and never resets: not on `reset`, `state_load` or `set_memstick`. When it
     changes, the app may back up or sync the folder (the v1.0 `sram_dirty` idea, for a
     directory). NULL core: 0.
3. **The game's key and title:**
   ```c
   size_t fb_kumquat_game_id(const FbCore* core, char* out, size_t cap); // snprintf style
   size_t fb_kumquat_title(const FbCore* core, char* out, size_t cap);   // UTF-8, snprintf style
   ```
   snprintf style as Durian's and Starfruit's (`out` may be NULL when `cap` is 0). `game_id` is
   what apps key **states** on (saves live on the shared stick and need no key): ASCII
   `[a-z0-9_-]`, at most 32 bytes, stable across runs and devices:
   - the PARAM.SFO's `DISC_ID`, lower case, when it is 4 letters and 5 digits and not pspsdk's
     default `UCJS10041` (which every homebrew built with the default PARAM.SFO carries):
     Lumines → "ulus10002", Patapon → "ucus98711";
   - otherwise: `psp-<FNV-1a 64 of the boot executable, 16 hex>` (20 bytes); `hello.pbp` →
     `psp-06494e2a2f2d5d8a`.
   - **No `DISC_VERSION` suffix** (review, item 7, our call): a game's states keep one key
     across its updates, and a state from another version is refused by the state's identity
     (part 1, **States**), not hidden by a different key.

   `title` is the PARAM.SFO's `TITLE` (the executable's name for a bare ELF), "" if none.
4. **Without booting, for the library:**
   ```c
   // Core-less. Reads only the image's PARAM.SFO (UMD) or the PBP's. Writes game_id and title as
   // above, snprintf style. Returns FB_OK; FB_ERR_ROM for anything create_disc / create would
   // refuse except an encrypted executable (an encrypted game still has a title: the app may
   // list it as unplayable); FB_ERR_ARG for a NULL file. Every read happens inside the call;
   // nothing is retained (v1.4's stricter FbFile rule).
   FbStatus fb_kumquat_probe(const FbFile* file, char* id, size_t id_cap,
                             char* title, size_t title_cap, bool* encrypted);
   ```
   `id` and `title` may be NULL when their cap is 0, and `encrypted` may be NULL (review, item
   9). So the apps never parse ISO 9660, CSO, CHD or SFO themselves (Durian's `set_name` and
   `parent_set` precedent).

**No JIT on mobile** (Starfruit's rule (e)): the interpreter, with the cached interpreter (which
predecodes into data, not code), is the engine on both apps. Speed on the A18 Pro is measured by
`scripts/bench-m8.sh` (M8).

**Not in v1.6:** the network (ad hoc, infrastructure), the camera, GPS and the other
accessories; the second stick (PSP Go's); a UMD swap; the video/music utilities.

Tests (`kumquat-ffi/tests/abi.rs` and the core's I/O tests, no commercial ROMs, on Windows and on the
Linux CI leg, whose file system is case-sensitive):
- the CORE-ABI v1.0 list with `hello.pbp` (picture, the golden and its `game_id`), the own test
  programs (audio pace from the sceAudio programs), state round trips, foreign states and states
  of another build of the same game;
- `abi_minor`, `info`, `display`, `frame_size`, struct layouts;
- the mask by position and the nub;
- `create_disc` on an ISO and a CSO built in the test (the core's `iso9660::build` and
  `cso::build`), and a CHD fixture if one can be made without commercial data; read errors;
  an encrypted-only image refused;
- the stick: `set_memstick` before and after the first frame, no stick, `memstick_writes`
  counting a save made through `sceUtilitySavedata` and never going back, `DATA.BIN` written
  and `data.bin` opened, paths and symlinks that try to leave the folder, stray directories, the
  free-space cap, a state reopening a file under a different folder; the same code for the same
  failure on Windows and Linux (rmdir of a non-empty folder: `0x8001005A`); files changed, added
  and deleted under a live stick between `run_frame` calls, then a reset that shows them;
- `game_id`, `title` and `probe`, the snprintf convention and NULL outputs;
- the iOS and Android builds in CI.
