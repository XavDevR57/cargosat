# Purpose: launch the release CargoSat (formerly saturn-rs) GUI for a few seconds to check it starts without crashing.
# Request: "Code en Rust un emulateur pour cette console ... Pour Windows, Linux, Android" (build verification).
# Config is redirected to .agent-scripts\smoke-appdata so the user's %APPDATA% is not touched.
param([string]$Exe)

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$appdata = Join-Path $here "smoke-appdata"
New-Item -ItemType Directory -Force $appdata | Out-Null

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $Exe
$psi.UseShellExecute = $false
$psi.EnvironmentVariables["APPDATA"] = $appdata
$p = [System.Diagnostics.Process]::Start($psi)
Start-Sleep -Seconds 4
if ($p.HasExited) {
    "EXITED early with code $($p.ExitCode)"
} else {
    "RUNNING after 4s (pid $($p.Id)), window title: '$($p.MainWindowTitle)'"
    $p.CloseMainWindow() | Out-Null
    if (-not $p.WaitForExit(3000)) { $p.Kill(); "killed" } else { "closed cleanly, exit code $($p.ExitCode)" }
}
Get-ChildItem -Recurse $appdata | Select-Object FullName, Length | Format-Table -AutoSize | Out-String -Width 200
