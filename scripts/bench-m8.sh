#!/usr/bin/env bash
# The speed bench (Starfruit's scripts/bench-m8.sh, for Kumquat's frames): `kumquat --bench` on
# each exit title, best of two runs. Each row runs from boot for its frame count with its input
# script (tests/inputs/) and must end on its pinned frame hash (tests/compat.toml; the core is
# deterministic, so the hash is the same on every machine).
#
# The gate is the frame queue (2026-10-15: speed bar = Q2 frame queue, as Starfruit): the
# app runs emulation up to 2 frames ahead of a 59.94 Hz display, simulated from the measured frame
# costs over frames 61..N (`--bench`'s recurrence): frame i is shown at (i + 2) x 16.683 ms and may
# start only once frame i - 2 has been shown, so at most 2 frames are banked; a frame that finishes
# after it is shown is a miss. Pass, per row, on the better of its two runs (fewer misses, then
# more fps): misses_q2 = 0 and fps >= 59.94. The Q = 1 and 3 counts, slack_q2 (the smallest margin
# at Q = 2), p50/p90/p99, worst and worst60 are reported, not gated.
#
#   scripts/bench-m8.sh ROMS      # ROMS: the folder holding the exit titles (KUMQUAT_ROMS)
#
# It builds the shipped profile first (`--profile dist`: fat LTO, one codegen unit). Never judge
# speed under `--release`. It reads the images and writes nothing beside them. bash 3.2-safe.
set -euo pipefail
roms="${1:?usage: scripts/bench-m8.sh ROMS}"
cd "$(dirname "$0")/.."
cargo build --profile dist -p kumquat-frontend
kumquat=target/dist/kumquat
[ -x "$kumquat" ] || kumquat=target/dist/kumquat.exe

# frames | image | input script | expected hash | what is on screen at the end | "ms" when the row
# needs a memory stick (a fresh empty temporary directory each run)
rows=(
  "1100|Lumines - Puzzle Fusion (USA) (En,Ja).chd|lumines.toml|68fca5e100d78c39|Lumines: the title"
  "2400|Patapon (USA).chd|patapon.toml|5d494e1211d41feb|Patapon: the title"
  "2000|Ridge Racer (USA) (En,Fr,De,Es,It).chd|ridgeracer.toml|4026347a103bb625|Ridge Racer: the title"
  "2700|Ratchet & Clank - Size Matters (USA) (En,Fr,De,Es,It).chd|ratchet.toml|5166d92303d7676a|Ratchet & Clank: the space flight to Pokitaru (in-engine 3D)|ms"
  "4300|Burnout Legends (USA) (En,Fr,De,Es,It,Nl) (v1.00).chd|burnout.toml|63006c5cdc096ef6|Burnout Legends: the first World Tour race (after a new profile is saved)|ms"
)

fail=0
for row in "${rows[@]}"; do
  IFS='|' read -r frames image input want what stick <<<"$row"
  best_miss=""
  best_fps=""
  best_p99=""
  best_slack=""
  for run in 1 2; do
    ms=()
    if [ "$stick" = "ms" ]; then
      msdir=$(mktemp -d)
      ms=(--ms "$msdir")
    fi
    line=$("$kumquat" --bench "$frames" --input "tests/inputs/$input" ${ms[@]+"${ms[@]}"} "$roms/$image")
    if [ "$stick" = "ms" ]; then
      rm -rf "$msdir"
    fi
    echo "run $run: $line"
    got=${line##*hash=}
    if [ "$got" != "$want" ]; then
      echo "  HASH MISMATCH ($what): got $got, want $want"
      fail=1
    fi
    miss=$(sed -n 's/.* misses_q2=\([0-9]*\) .*/\1/p' <<<"$line")
    fps=$(sed -n 's/.* fps=\([0-9.]*\) .*/\1/p' <<<"$line")
    p99=$(sed -n 's/.* p99=\([0-9.]*\)ms.*/\1/p' <<<"$line")
    slack=$(sed -n 's/.* slack_q2=\(-*[0-9.]*\)ms.*/\1/p' <<<"$line")
    if [ -z "$best_miss" ] || [ "$miss" -lt "$best_miss" ] ||
      { [ "$miss" -eq "$best_miss" ] && awk -v a="$fps" -v b="$best_fps" 'BEGIN { exit !(a > b) }'; }; then
      best_miss=$miss
      best_fps=$fps
      best_p99=$p99
      best_slack=$slack
    fi
  done
  if [ "$best_miss" -eq 0 ] && awk -v f="$best_fps" 'BEGIN { exit !(f >= 59.94) }'; then
    echo "  PASS  $what: 0 misses at Q=2 (slack ${best_slack}ms), ${best_fps} fps, p99 ${best_p99}ms"
  else
    echo "  FAIL  $what: ${best_miss} misses at Q=2 (slack ${best_slack}ms), ${best_fps} fps (gate: 0 misses at Q=2, fps >= 59.94)"
    fail=1
  fi
done
exit $fail
