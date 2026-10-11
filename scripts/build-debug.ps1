# Builds the debug vuna while one is running. Windows will not let a running program be
# replaced, but it lets it be renamed: the running one is put aside (vuna.exe.old-N) and cargo
# writes the new vuna.exe. Close vuna and start it again to run the new one.
#
#   powershell -File scripts/build-debug.ps1
#
# Settings that keep the build within a small PC's memory: no debug information, one job at a
# time less than the cores, no incremental cache (it grows to tens of GB).
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root "target\debug"

# Leftovers of earlier builds go, as far as they are no longer running.
Get-ChildItem -Path $dir -Filter "vuna.exe.old-*" -ErrorAction SilentlyContinue |
    ForEach-Object { Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue }

$exe = Join-Path $dir "vuna.exe"
if (Test-Path $exe) {
    try {
        Remove-Item $exe -Force -ErrorAction Stop
    } catch {
        for ($n = 0; $n -lt 100; $n++) {
            $to = "$exe.old-$n"
            if (-not (Test-Path $to)) { Move-Item $exe $to; break }
        }
    }
}

$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
Set-Location $root
cargo build -p vuna-app -j 2
