# Kumquat

Kumquat is a PlayStation Portable (PSP) emulator for Windows, macOS and Linux. It's part of Fruit Basket, 15 console emulators and one launcher. No firmware needed.

<img src="docs/media/hero.gif" alt="Kumquat running Lumines" width="480">

[![Download the Fruit Basket launcher](https://img.shields.io/badge/download-Fruit%20Basket%20launcher-c0392b)](https://projects.ethanaldrich.net/fruit-basket/launcher/) [![Latest release](https://img.shields.io/github/v/release/0x000NULL/kumquat?label=release)](https://github.com/0x000NULL/kumquat/releases/latest) [![GitHub downloads](https://img.shields.io/github/downloads/0x000NULL/kumquat/total?label=GitHub%20downloads)](https://github.com/0x000NULL/kumquat/releases) [![License: MIT](https://img.shields.io/github/license/0x000NULL/kumquat)](LICENSE)

Or download Kumquat alone: https://projects.ethanaldrich.net/fruit-basket/kumquat/ · Compatibility list: https://projects.ethanaldrich.net/fruit-basket/kumquat/compat.txt.html

Kumquat is Fruit Basket No. 14. It's a from-scratch PlayStation Portable emulator in Rust. It never uses firmware.
Kumquat has its own kernel. It answers every system call a game makes and finds them by NID.

`QUICKSTART.md` has the keys, the files it opens and how to run it. `CHANGELOG.md` has what changed.
`CONTRIBUTING.md` has building, testing and the project's rules. Compatibility is in `docs/COMPAT.md`. The sources
Kumquat is written from are in `docs/SOURCES.md`. The C ABI the Fruit Basket apps use is in `docs/ffi-v1.6.md`.

```
cargo run --release -p kumquat-frontend -- --headless --frames 60 --dump out.png <game.iso|.cso|.chd|EBOOT.PBP>
```

## How it's built

Most of this code is written by an AI coding agent. I set the rules it works under and the
documents it can use. I write some of the code myself and review the rest. I test the builds by
hand and decide what ships. `docs/SOURCES.md` lists what it's written from, and
`docs/COMPAT.md` lists what was tested.

## Licence

MIT licensed (see `LICENSE`), apart from the vendored H.264 decoder in `vendor/` (BSD-2-Clause).
The Fruit Basket and Kumquat names, marks and icons are not covered by the MIT License. See
`NOTICE`.
