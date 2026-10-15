# vendor/

Third-party crates carried with a Kumquat patch, wired in by `[patch.crates-io]` in the workspace
`Cargo.toml`. Each is the crates.io package unchanged apart from the patch described here; files
keep their original bytes (`.gitattributes`: `vendor/** -text`).

## rusty_h264-decoder 0.16.0

- Source: the crates.io package `rusty_h264-decoder` 0.16.0 (upstream
  https://github.com/remade-with-rust/rusty_h264, commit 63b527c4019a6584eb30d8b181b62ba085c04fef,
  `crates/rusty_h264-decoder`). Licence BSD-2-Clause, Copyright (c) 2026 Mata Network:
  `rusty_h264-decoder/LICENSE`, fetched from that commit because the package ships none.
- Patch (2026-10-15): when a picture's slices turn the loop filter off
  (`disable_deblocking_filter_idc` 1), `deblock` is not called, and it was the only end-of-picture
  flush of the deferred P_Skip span. A slice ending in a run of (0,0) skipped macroblocks then
  left that span unreconstructed: zero samples, a green bar along the bottom macroblock row of
  Crisis Core's movies, inherited by later P pictures that skip the same blocks. `lib.rs` now calls
  the new `mb16.rs` `flush_deferred` (the span and job flush `deblock` starts with) in that case.
- Drop the patch when an upstream release fixes it.
