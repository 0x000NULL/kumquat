#!/usr/bin/env bash
# The speed bench (Starfruit's scripts/bench-m8.sh, for Kumquat's frames): `kumquat --bench` on
# each exit title, best of two runs. Each row runs from boot for its frame count with its input
# script (tests/inputs/) and must end on its pinned frame hash (tests/compat.toml; the core is
# deterministic, so the hash is the same on every machine). Gate, per row, on the better of its
# two runs: p99 <= 16.7 ms (the 99th percentile frame time over frames 61..N) and fps >= 59.94.
# worst and worst60 are reported, not gated. Until M8 this is a reading, not a gate.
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
  best_p99=""
  best_fps=""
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
    p99=$(sed -n 's/.* p99=\([0-9.]*\)ms.*/\1/p' <<<"$line")
    fps=$(sed -n 's/.* fps=\([0-9.]*\) .*/\1/p' <<<"$line")
    if [ -z "$best_p99" ] || awk -v a="$p99" -v b="$best_p99" 'BEGIN { exit !(a < b) }'; then
      best_p99=$p99
      best_fps=$fps
    fi
  done
  if awk -v p="$best_p99" -v f="$best_fps" 'BEGIN { exit !(p <= 16.7 && f >= 59.94) }'; then
    echo "  PASS  $what: p99 ${best_p99}ms, ${best_fps} fps"
  else
    echo "  FAIL  $what: p99 ${best_p99}ms, ${best_fps} fps (gate: p99 <= 16.7ms, fps >= 59.94)"
    fail=1
  fi
done
exit $fail
