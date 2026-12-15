# Kumquat: quick start

Kumquat is a PlayStation Portable emulator, Fruit Basket No. 14. It has its own library, a pause
panel, save-state slots, fast-forward and resume where you left off (rewind is opt-in). It plays
UMD images: an `.iso`, a `.cso` (CISO v1) or a `.chd` (as `chdman createdvd` or `createcd` makes
it), and DRM-free `EBOOT.PBP` games and homebrew. You don't need a firmware file, because Kumquat
runs its own kernel. Games whose only executable is encrypted do not boot.

## Run it

- Windows: unzip, then double-click `kumquat.exe` or run it from a terminal.
- macOS (x64 and arm64): run `tar xzf kumquat-*.tar.gz`, then `./kumquat`.
  - The binary isn't notarised, so the first launch may need *System Settings › Privacy &
    Security › Open Anyway*.
- Linux: run `tar xzf kumquat-*.tar.gz`, then `./kumquat`. It needs ALSA (`libasound2`) and an X11
  or XWayland display.

If you run it with no arguments, the library opens. Add your game folder in *Settings › System*,
or give it on the command line:

```
kumquat --library "D:\Games\PSP"
kumquat "D:\Games\PSP\Lumines (USA).iso"               # play straight away
kumquat --slot 2 "Lumines (USA).iso"                   # start from save-state slot 2 (1-8)
kumquat --no-resume "Lumines (USA).iso"                # start fresh, without the resume point
kumquat --fullscreen --exit-on-quit "Lumines (USA).iso" # for launchers and the couch
```

`--fullscreen` is for that run only (nothing is saved). `--exit-on-quit` makes Quit in the pause
panel close the program instead of opening the library.

## Keys (defaults, rebindable in Settings)

| PSP | Keyboard | Gamepad |
|---|---|---|
| D-pad | arrows | D-pad |
| Cross / Circle / Triangle / Square | X / Z / S / A | South / East / North / West |
| L / R | Q / W | bumpers |
| Select / Start | Right Shift / Enter | Select / Start |
| Analog nub | I / J / K / L (up / left / down / right, full push) | left stick |

Esc pause, Tab fast-forward, Backspace (held) rewind when it is on, N frame step (paused), F5 save
state, F7 load state, F2 the states screen, F4 reset, F11 full screen, F12 screenshot.

## Files

The memory stick is one folder for every game, `<data dir>/kumquat/ms0` (`%APPDATA%\kumquat\ms0`
on Windows), laid out like a real stick. Saves are `PSP/SAVEDATA/<game><save>/`, so a save folder
copied from or to a PSP or the Fruit Basket apps works. Save states go next to the game as
`<game>.s<N>.state`, each with a picture. Slot 9 is the resume point. A save state never rolls the
memory stick back.

## What runs

`docs/COMPAT.md` lists every game and test checked.
