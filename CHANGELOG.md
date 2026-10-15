# Changelog

## v1.0.0 — not yet tagged

Kumquat's first public release; there is no public v0.x.

- PSP games from UMD images (`.iso`, `.cso`, `.chd`) and DRM-free `EBOOT.PBP` files, on a kernel
  written from scratch: no firmware, ever. Games whose executable is only encrypted do not start,
  and the library says so.
- The Allegrex CPU with its FPU and VFPU, the graphics engine (software, on every core of the
  machine), sound (SAS voices, ATRAC3 and ATRAC3+ music, and the movies' audio), and movies
  (MPEG streams with AVC video).
- Tested through play: Lumines, Ridge Racer, Ratchet & Clank: Size Matters, Burnout Legends,
  GTA: Liberty City Stories and Crisis Core reach their games; Patapon its menus and intro movie
  (docs/COMPAT.md has every title tried and how far it goes).
- The memory stick is a folder laid out as a real stick's; saves made through the games' save
  screens survive a restart.
- The desktop player: library (titles and serials read from the discs), pause panel, save-state
  slots with a resume point, fast-forward, opt-in rewind, gamepads (the left stick is the nub),
  and a frame queue that keeps the picture smooth when a game's frames vary in cost.
- `kumquat-ffi`: CORE-ABI v1.6 for the Fruit Basket iOS and Android apps (docs/ffi-v1.6.md).
