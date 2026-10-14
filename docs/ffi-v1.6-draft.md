# kumquat-ffi: CORE-ABI mapping and v1.6 (DRAFT)

**Status: DRAFT 2026-10-14, for review by the iOS and Android apps.
Nothing here is frozen.** The plan called this "the v1.5 save-directory draft"; v1.5 went to
Starfruit (frozen 2026-10-14), so Kumquat's additions are proposed as **v1.6**.

Kumquat (PlayStation Portable, No. 14, `fb_kumquat_`) on fruit-basket-ios `docs/CORE-ABI.md`.
Part 1 is what the existing calls (v1.0, v1.1 and the v1.3 pieces a disc machine needs) mean on
the PSP. Part 2 is v1.6: the additive calls for what the PSP has that no earlier revision covers,
above all a **memory stick that is a directory**, not one save blob.

## 1. Mapping onto v1.0, v1.1 and v1.3

`abi_minor()` returns **6** (the newest revision whose calls the core carries, Durian's and
Starfruit's precedent). Kumquat implements all of v1.0 and v1.1, none of v1.2 (one screen, no
touch, no lid), none of v1.4 (a game is one image), none of v1.5 (no C buttons, paks or
expansion), these v1.3 pieces:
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
| `state_*` | Kumquat's own format: a header (`KMQF`, the FFI's version, the game's `game_id`), then the core's `KQST` state (`KQST`, its version, the machine). About 36 MB uncompressed: the PSP's 32 MB of RAM (the desktop deflates its slot files to 3-7 MB; an app may compress the buffer). **No UMD and no memory stick**: a load keeps the live ones, so a state never rolls a save back; files the game had open on the stick are reopened by path and position (one deleted since the state fails the load, `FB_ERR_STATE`, and changes nothing). Another game's or version's state, or garbage, is `FB_ERR_STATE` and changes nothing |
| `reset` | a power-on with the same game: the stick folder and the host inputs stay |

Host inputs survive `reset` and `state_load` (v1.2 rule (d)): the mask and the axes.

**The golden** (stop-and-report, not pinned): `hello.pbp` (Kumquat's MIT `tests/roms/bin`) after
60 frames with no input, through `create`: 480 × 272, FNV-1a 64 of the RGBA frame
**`4ffb41d17f9702b5`** (both CPU modes; the cream screen with "HELLO, KUMQUAT"). Its `game_id` is
in part 2, item 3.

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
2. **The memory stick (a directory):**
   ```c
   FbStatus fb_kumquat_set_memstick(FbCore* core, const char* dir_utf8);
   uint64_t fb_kumquat_memstick_writes(const FbCore* core);
   ```
   - `set_memstick` gives the core the host folder that **is `ms0:/`**. The app owns it, and
     uses **one folder for every PSP game**, as the PSP and the desktop do
     (`<data dir>/kumquat/ms0`): saves are `PSP/SAVEDATA/<game id><save name>/` with their
     `PARAM.SFO`, `ICON0.PNG` and data files, exactly as on a real stick, so a folder copied
     between the desktop, the apps and a PSP (or its saves) works.
   - The folder must exist; the core creates what the games create under it, and never touches
     anything outside it (paths are resolved inside it; `..` cannot leave it).
   - NULL or "" means **no stick inserted** (the default): games see none, as on a PSP without
     one (Patapon asks "play anyway?"; Ratchet & Clank needs one).
   - A **power-on setting**, Durian-style: before the first `run_frame` it applies at once;
     after that, at the next `reset`. It survives `reset` and `state_load`. A folder that does
     not exist is `FB_ERR_ARG` and changes nothing. NULL core: `FB_ERR_ARG`.
   - `memstick_writes` counts the writes the game made to the stick (each file written, created,
     renamed or deleted, each directory made or removed) since `create`: when it changes, the
     app may back up or sync the folder (the v1.0 `sram_dirty` idea, for a directory). NULL
     core: 0.
   - The core writes the stick **as the game writes it** (the desktop does the same); there is
     no flush call. A crash or a killed app loses only what the game had not written.
   - **Why a path, not callbacks:** the save utility and the games use a file system (create,
     write, seek, rename, delete, list, stat) that a `read`-style callback set would have to
     mirror whole. Both apps have a writable directory of their own (iOS Application Support or
     Documents; Android `filesDir`), and Rust's `std::fs` works on both. **Question for the
     reviewers:** is a path into the app's own storage acceptable on both platforms (Android's
     SAF-only folders would need the app to keep the stick in `filesDir` and export it)?
3. **The game's key and title:**
   ```c
   size_t fb_kumquat_game_id(const FbCore* core, char* out, size_t cap); // snprintf style
   size_t fb_kumquat_title(const FbCore* core, char* out, size_t cap);   // UTF-8, snprintf style
   ```
   snprintf style as Durian's and Starfruit's. `game_id` is what apps key **states** on (saves
   live on the shared stick and need no key): ASCII `[a-z0-9_-]`, at most 32 bytes, stable across
   runs and devices:
   - the PARAM.SFO's `DISC_ID`, lower case, when it is 4 letters and 5 digits: Lumines →
     "ulus10002", Patapon → "ucus98711";
   - otherwise (homebrew without a usable `DISC_ID`): `psp-<FNV-1a 64 of the boot executable, 16
     hex>` (20 bytes). The value for `hello.pbp` goes in the frozen text.
   `title` is the PARAM.SFO's `TITLE` (the executable's name for a bare ELF), "" if none.
4. **Without booting, for the library:**
   ```c
   // Core-less. Reads only the image's PARAM.SFO (UMD) or the PBP's. Writes game_id and title as
   // above, snprintf style. Returns FB_OK; FB_ERR_ROM for anything create_disc / create would
   // refuse except an encrypted executable (an encrypted game still has a title: the app may
   // list it as unplayable); FB_ERR_ARG for NULL. Every read happens inside the call; nothing is
   // retained (v1.4's stricter FbFile rule).
   FbStatus fb_kumquat_probe(const FbFile* file, char* id, size_t id_cap,
                             char* title, size_t title_cap, bool* encrypted);
   ```
   So the apps never parse ISO 9660, CSO, CHD or SFO themselves (Durian's `set_name` and
   `parent_set` precedent).

**No JIT on mobile** (Starfruit's rule (e)): the interpreter, with the cached interpreter (which
predecodes into data, not code), is the engine on both apps. Speed on the A18 Pro is measured by
`scripts/bench-m8.sh` (M8).

**Not in v1.6:** the network (ad hoc, infrastructure), the camera, GPS and the other
accessories; the second stick (PSP Go's); a UMD swap; the video/music utilities.

Tests kumquat-ffi will ship (`kumquat-ffi/tests/abi.rs`, on Windows, no commercial ROMs):
- the CORE-ABI v1.0 list with `hello.pbp` (picture, the golden), the own test programs (audio
  pace from the sceAudio programs), state round trips and foreign states;
- `abi_minor` (6), `info`, `display`, `frame_size`, struct layouts;
- the mask by position and the nub;
- `create_disc` on an ISO and a CSO built in the test (the core's `iso9660::build` and
  `cso::build`), and a CHD fixture if one can be made without commercial data; read errors;
  an encrypted-only image refused;
- the stick: `set_memstick` before and after the first frame, no stick, `memstick_writes`
  counting a save made through `sceUtilitySavedata` by an own test program, paths that try to
  leave the folder;
- `game_id`, `title` and `probe`, the snprintf convention;
- the iOS and Android builds in CI.
