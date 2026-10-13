# Fetch the public PSP test programs into a tests directory (the Windows twin of
# scripts/fetch-tests.sh, with the same pins).
#   pwsh -File scripts/fetch-tests.ps1 [tests dir]
#
# No public suite is fetched yet: see scripts/fetch-tests.sh.
param([string]$Dir = "$PSScriptRoot/../tools/tests")
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Dir | Out-Null
Write-Host "public test suites: none pinned yet"
