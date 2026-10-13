#!/bin/sh
# Build Kumquat's own test programs (tests/roms, MIT) into tests/roms/bin with its MANIFEST.
#   sh scripts/build-test-roms.sh            # anywhere with Docker: runs itself in the pinned image
#   sh scripts/build-test-roms.sh --inside   # inside the image (what the first form runs)
#
# The toolchain is the pspdev Docker image (open pspsdk, BSD; GCC GPLv3; newlib), pinned by digest
# in scripts/rom-toolchain-pin.txt. It is used only to build the programs; nothing of it is linked
# into Kumquat. Never use its PrxEncrypter: Kumquat's programs are plain PRXs.
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

if [ "${1:-}" != "--inside" ]; then
    IMAGE="$(grep -E '^pspdev/pspdev@sha256:' "$ROOT/scripts/rom-toolchain-pin.txt" | cut -d' ' -f1)"
    # MSYS_NO_PATHCONV: Git Bash would rewrite the container paths.
    MSYS_NO_PATHCONV=1 docker run --rm -v "$ROOT:/src" -w /src "$IMAGE" sh scripts/build-test-roms.sh --inside
    exit $?
fi

BUILD=/tmp/kq-build
rm -rf "$BUILD"
cp -r "$ROOT/tests/roms" "$BUILD"
rm -rf "$BUILD/bin"
ROMS="$ROOT/tests/roms"
mkdir -p "$ROMS/bin"
for dir in "$BUILD"/*/; do
    name="$(basename "$dir")"
    [ "$name" = common ] && continue
    make -s -C "$dir"
    cp "$dir/EBOOT.PBP" "$ROMS/bin/$name.pbp"
done

# The programs are committed in tests/roms/bin, with MANIFEST: the SHA-1 of every source that
# builds them, then of each program (own_roms_are_current checks it).
(
    cd "$ROMS"
    find . -type f ! -path './bin/*' ! -name expected.txt | sed 's#^\./##' | LC_ALL=C sort | xargs sha1sum
    find bin -name '*.pbp' | LC_ALL=C sort | xargs sha1sum
) > "$ROMS/bin/MANIFEST"
cat "$ROMS/bin/MANIFEST"
