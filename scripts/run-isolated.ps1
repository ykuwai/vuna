# Runs vuna against a throwaway profile, so a trial never touches the real settings, library or
# caches, and never meets a vuna that is already open.
#
#   powershell -File scripts/run-isolated.ps1            # profile in testdata/profile
#   powershell -File scripts/run-isolated.ps1 -Reset     # starts from an empty profile
#
# It runs dist\vuna.exe (cargo xtask dist) when that exists, else target\debug\vuna.exe
# (cargo build -p vuna-app). Test videos: cargo xtask testdata (needs ffmpeg) writes them to
# testdata/; add that folder in the app the first time.
param([switch]$Reset)

$root = Split-Path -Parent $PSScriptRoot
$profileDir = Join-Path $root "testdata\profile"
if ($Reset -and (Test-Path $profileDir)) { Remove-Item -Recurse -Force $profileDir }
New-Item -ItemType Directory -Force $profileDir | Out-Null

$env:VUNA_PROFILE_DIR = $profileDir
$env:VUNA_INSTANCE_PORT = "47913"
$env:VUNA_MCP_PORT = "47914"

$exe = Join-Path $root "dist\vuna.exe"
if (-not (Test-Path $exe)) {
    $exe = Join-Path $root "target\debug\vuna.exe"
    # The debug build finds libmpv-2.dll through PATH; dist\ carries its own copy.
    $env:PATH = (Join-Path $root "vendor\libmpv") + ";" + $env:PATH
}
if (-not (Test-Path $exe)) { throw "No build found: run 'cargo build -p vuna-app' (or 'cargo xtask dist')" }
Write-Host "running $exe"
Write-Host "profile: $profileDir"
& $exe
