#!/bin/sh
# Fetch the public PSP test programs into a tests directory (CI; scripts/fetch-tests.ps1 is the
# Windows twin, with the same pins).
#   sh scripts/fetch-tests.sh <tests dir>
#
# No public suite is fetched yet: the candidates' licences were checked at M0
# (docs/CLEAN-ROOM.md "Test suites"), and none is used before its ruling. Each one added here is
# pinned (a release SHA-256 or a commit) and recorded in CLEAN-ROOM with its licence.
set -eu
DIR="$1"
mkdir -p "$DIR"
echo "public test suites: none pinned yet"
