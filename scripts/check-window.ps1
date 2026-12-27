# Starts vuna on Windows as people do, and fails unless its window is up and stays up.
# `vuna mcp` answers without ever making a window, so it does not notice a crash on the way there.
#
# Usage: scripts/check-window.ps1 <vuna.exe>
param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'

$said = Join-Path ([IO.Path]::GetTempPath()) "vuna-window-$PID"
$vuna = Start-Process -FilePath $Exe -PassThru -RedirectStandardOutput "$said.out" -RedirectStandardError "$said.err"
$null = $vuna.Handle # Without it, PowerShell forgets the exit code.
$seen = 0
foreach ($second in 1..60) {
    Start-Sleep -Seconds 1
    $vuna.Refresh()
    if ($vuna.HasExited) {
        Write-Host ('vuna ended after {0} s with exit code 0x{1:x8}' -f $second, $vuna.ExitCode)
        Get-Content "$said.out", "$said.err" -ErrorAction SilentlyContinue | Write-Host
        Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'Application Error' } -MaxEvents 1 -ErrorAction SilentlyContinue |
            Format-List TimeCreated, Message
        exit 1
    }
    if ($vuna.MainWindowHandle -ne 0) { $seen++ }
    if ($seen -ge 15) { break }
}
if ($seen -lt 15) {
    Write-Host 'vuna runs, but its window did not come up in a minute'
    Stop-Process -Id $vuna.Id
    exit 1
}
Write-Host "The window `"$($vuna.MainWindowTitle)`" is up and stays up"
Stop-Process -Id $vuna.Id
