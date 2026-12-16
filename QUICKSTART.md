# Kumquat: quick start

Kumquat is a PlayStation Portable emulator, Fruit Basket No. 14. It has its own library, a pause
panel and save-state slots. It also has fast-forward and resume where you left off. Rewind is
opt-in. It plays UMD images: an `.iso`, a `.cso` (CISO v1) or a `.chd` (as `chdman createdvd` or
`createcd` makes it). It also plays DRM-free `EBOOT.PBP` games and homebrew. You don't need a
firmware file, because Kumquat runs its own kernel. Games whose only executable is encrypted do not
boot.

## Run it

- Windows: unzip, then double-click `kumquat.exe` or run it from a terminal.
- macOS (x64 and arm64): run `tar xzf kumquat-*.tar.gz`, then `./kumquat`.
  - The binary isn't notarised, so the first launch may need *System Settings › Privacy &
    Security › Open Anyway*.
- Linux: run `tar xzf kumquat-*.tar.gz`, then `./kumquat`. It needs ALSA (`libasound2`) and an X11
  or XWayland display.

Run it with no arguments and the library opens. Add your game folder in *Settings › System*,
or give it on the command line:

```
kumquat --library "D:\Games\PSP"
kumquat "D:\Games\PSP\Lumines (USA).iso"               # play straight away
kumquat --slot 2 "Lumines (USA).iso"                   # start from save-state slot 2 (1-8)
kumquat --no-resume "Lumines (USA).iso"                # start fresh, without the resume point
kumquat --fullscreen --exit-on-quit "Lumines (USA).iso" # for launchers and the couch
```

`--fullscreen` is for that run only (nothing is saved). With `--exit-on-quit`, Quit in the pause
panel closes the program. Without it, Quit opens the library.

## Keys (defaults, rebindable in Settings)

| PSP | Keyboard | Gamepad |
|---|---|---|
| D-pad | arrows | D-pad |
| Cross / Circle / Triangle / Square | X / Z / S / A | South / East / North / West |
| L / R | Q / W | bumpers |
| Select / Start | Right Shift / Enter | Select / Start |
| Analog nub | I / J / K / L (up / left / down / right, full push) | left stick |

- Esc: pause
- Tab: fast-forward
- Backspace (held): rewind, when it's on
- N: frame step (paused)
- F5: save state
- F7: load state
- F2: the states screen
- F4: reset
- F11: full screen
- F12: screenshot

## Files

The memory stick is one folder for every game: `<data dir>/kumquat/ms0`. On Windows that's
`%APPDATA%\kumquat\ms0`. It's laid out like a real stick. Saves are `PSP/SAVEDATA/<game><save>/`.
So you can copy a save folder to or from a PSP or the Fruit Basket apps. Save states go next to the
game as `<game>.s<N>.state`, each with a picture. Slot 9 is the resume point. A save state never
rolls the memory stick back.

## What runs

`docs/COMPAT.md` lists every game and test checked.
