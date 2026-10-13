# Build Kumquat's own test programs (the Windows twin of scripts/build-test-roms.sh): runs the
# build inside the pinned pspdev Docker image (scripts/rom-toolchain-pin.txt). Needs Docker.
#   pwsh -File scripts/build-test-roms.ps1
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/..").Path
$image = (Get-Content "$root/scripts/rom-toolchain-pin.txt" | Where-Object { $_ -match '^pspdev/pspdev@sha256:' } | Select-Object -First 1).Split(' ')[0]
docker run --rm -v "${root}:/src" -w /src $image sh scripts/build-test-roms.sh --inside
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
