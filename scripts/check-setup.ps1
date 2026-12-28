# Installs vuna on Windows as people do, with the installer's own window, and presses its buttons:
# a new installation, the same version once more while vuna is open, an update, an installation
# that cannot work, and one without a window.
#
# It installs into this user's own profile and starts what it installs, so it is for a computer
# that is thrown away afterwards, such as GitHub's. vuna needs OpenGL to open: without a graphics
# card, give the folder with Mesa's files (scripts/software-opengl.sh).
#
# Usage: scripts/check-setup.ps1 <vuna-win-Setup.exe> <version> <folder for the pictures> [<folder with Mesa>]
param([Parameter(Mandatory)][string]$Setup, [Parameter(Mandatory)][string]$Version, [Parameter(Mandatory)][string]$Pictures, [string]$Mesa)
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'This replaces the vuna of whoever runs it: only for CI' }
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing, System.Windows.Forms

$root = Join-Path $env:LOCALAPPDATA 'vuna'
$manifest = Join-Path $root 'current\sq.version'
$null = New-Item -ItemType Directory -Force $Pictures
$any = [Windows.Automation.Condition]::TrueCondition
$tree = [Windows.Automation.TreeScope]

function Save-Screen([string]$Name) {
    # The names of the buttons change before the window is drawn, and the desktop draws its icons later still.
    Start-Sleep -Seconds 2
    $area = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $picture = [Drawing.Bitmap]::new($area.Width, $area.Height)
    $canvas = [Drawing.Graphics]::FromImage($picture)
    try {
        $canvas.CopyFromScreen($area.Location, [Drawing.Point]::Empty, $area.Size)
        $picture.Save((Join-Path $Pictures "$Name.png"))
    } catch { Write-Host "No picture of ${Name}: $_" } finally { $canvas.Dispose(); $picture.Dispose() }
}

function Get-Window($Process) {
    $Process.Refresh()
    if ($Process.HasExited) { throw "The installer ended with exit code $($Process.ExitCode)" }
    if ($Process.MainWindowHandle -eq 0) { return $null }
    [Windows.Automation.AutomationElement]::FromHandle($Process.MainWindowHandle)
}

# Waits for a button and returns it.
function Wait-Button($Process, [string]$Label, [int]$Seconds = 120) {
    $end = (Get-Date).AddSeconds($Seconds)
    $names = @()
    while ((Get-Date) -lt $end) {
        $window = Get-Window $Process
        if ($window) {
            $all = @($window.FindAll($tree::Descendants, $any))
            $names = @($all | ForEach-Object { $_.Current.Name } | Where-Object { $_ })
            $button = $all | Where-Object { $_.Current.Name -eq $Label -and $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button } | Select-Object -First 1
            if ($button) { return $button }
        }
        Start-Sleep -Milliseconds 250
    }
    Save-Screen 'stuck'
    throw "No button `"$Label`". The window says: $($names -join ' | ')"
}

function Push-Button($Button) {
    $Button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
}

function Assert-Installed([string]$When) {
    if (-not (Test-Path $manifest) -or -not (Get-Content $manifest -Raw).Contains("<version>$Version</version>")) {
        throw "${When}: vuna $Version is not in $root"
    }
    foreach ($file in 'vuna.exe', 'Update.exe', 'current\vuna.exe', 'current\libmpv-2.dll') {
        if (-not (Test-Path (Join-Path $root $file))) { throw "${When}: $file is missing" }
    }
    Write-Host "${When}: ok"
}

function Get-Vuna { @(Get-Process vuna -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$root\*" }) }

function Wait-Vuna([string]$When) {
    foreach ($second in 1..60) {
        if (Get-Vuna | Where-Object { $_.MainWindowHandle -ne 0 }) { Write-Host "${When}: vuna is open"; return }
        Start-Sleep -Seconds 1
    }
    throw "${When}: vuna did not open"
}

if (Test-Path $root) { throw "$root is there already" }

$new = Start-Process $Setup -PassThru
$open = Wait-Button $new 'Open vuna'
Save-Screen '1-installed'
Assert-Installed 'New'
if ($Mesa) { Copy-Item (Join-Path $Mesa '*.dll') (Join-Path $root 'current') -Force }
Push-Button $open
Wait-Vuna 'New'
if (-not $new.WaitForExit(10000)) { throw 'The installer stays after it opened vuna' }

$again = Start-Process $Setup -PassThru
$button = Wait-Button $again 'Install again'
Save-Screen '2-same-version'
Push-Button $button
$button = Wait-Button $again 'Close vuna and go on'
Save-Screen '3-vuna-is-open'
Push-Button $button
$null = Wait-Button $again 'Open vuna'
Save-Screen '4-installed-again'
Assert-Installed 'Again'
if (Get-Vuna) { throw 'Again: the vuna that was open is still there' }
$null = $again.CloseMainWindow()
if (-not $again.WaitForExit(10000) -or $again.ExitCode -ne 0) { throw 'Again: the installer did not close well' }

# An older version is only a number to the installer.
(Get-Content $manifest -Raw).Replace("<version>$Version<", '<version>0.0.1<') | Set-Content $manifest -NoNewline
$update = Start-Process $Setup -PassThru
$null = Wait-Button $update 'Open vuna'
Save-Screen '5-updated'
Assert-Installed 'Update'
$null = $update.CloseMainWindow()
$null = $update.WaitForExit(10000)

# A file that somebody holds: Velopack cannot move the folder away, and what is there has to stay.
(Get-Content $manifest -Raw).Replace("<version>$Version<", '<version>0.0.1<') | Set-Content $manifest -NoNewline
$held = [IO.File]::Open((Join-Path $root 'current\libmpv-2.dll'), 'Open', 'Read', 'None')
try {
    $fails = Start-Process $Setup -PassThru
    $retry = Wait-Button $fails 'Try again'
    Save-Screen '6-failed'
    if (-not (Get-Content $manifest -Raw).Contains('<version>0.0.1<')) { throw 'Failed: the vuna from before is gone' }
} finally { $held.Dispose() }
Push-Button $retry
$null = Wait-Button $fails 'Open vuna'
Assert-Installed 'After a failure'
$null = $fails.CloseMainWindow()
$null = $fails.WaitForExit(10000)

$silent = Start-Process $Setup -ArgumentList '--silent' -PassThru
$null = $silent.Handle # Without it, PowerShell forgets the exit code.
if (-not $silent.WaitForExit(120000) -or $silent.ExitCode -ne 0) { throw "Silent: exit code $($silent.ExitCode)" }
Assert-Installed 'Silent'
