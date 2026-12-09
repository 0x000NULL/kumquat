# Kumquat

Fruit Basket No. 14: a from-scratch PlayStation Portable emulator in Rust. No firmware, ever:
Kumquat's own kernel answers every system call a game makes, found by NID.

See `CHANGELOG.md`, `QUICKSTART.md` (keys, files, running it) and `CONTRIBUTING.md` (building,
testing and the project's rules). Compatibility is in `docs/COMPAT.md`, the sources Kumquat is
written from are in `docs/CLEAN-ROOM.md`, and the C ABI the Fruit Basket apps use is in
`docs/ffi-v1.6.md`.

```
cargo run --release -p kumquat-frontend -- --headless --frames 60 --dump out.png <game.iso|.cso|.chd|EBOOT.PBP>
```

MIT licensed (see `LICENSE`), apart from the vendored H.264 decoder in `vendor/` (BSD-2-Clause).
The Fruit Basket and Kumquat names, marks and icons are not covered by the MIT License; see
`NOTICE`.
