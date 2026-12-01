# Purpose: launch CargoSat (formerly saturn-rs), navigate its menus with simulated keys and save a screenshot of each page.
# Request: "Construis une interface graphique, avec un menu permettant de charger un jeu et un menu
#           permettant de configurer le controleur de jeu" (visual verification of the new GUI).
# Config is redirected to .agent-scripts\smoke-appdata so the user's %APPDATA% is not touched.
param([string]$Exe)

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class W {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
}
"@
# Virtual key, scan code, extended flag for the keys used below.
$KEYS = @{
    "ENTER" = @(0x0D, 0x1C, 0); "ESC" = @(0x1B, 0x01, 0); "DOWN" = @(0x28, 0x50, 1);
    "UP" = @(0x26, 0x48, 1); "RIGHT" = @(0x27, 0x4D, 1); "LEFT" = @(0x25, 0x4B, 1)
}
[W]::SetProcessDPIAware() | Out-Null

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$out = Join-Path $here "screenshots"
$appdata = Join-Path $here "smoke-appdata"
New-Item -ItemType Directory -Force $out, $appdata | Out-Null

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $Exe
$psi.UseShellExecute = $false
$psi.EnvironmentVariables["APPDATA"] = $appdata
$p = [System.Diagnostics.Process]::Start($psi)
Start-Sleep -Seconds 3
$p.Refresh()
$h = $p.MainWindowHandle

function Shot([string]$name) {
    [W]::SetForegroundWindow($h) | Out-Null
    Start-Sleep -Milliseconds 400
    $r = New-Object W+RECT
    [W]::GetWindowRect($h, [ref]$r) | Out-Null
    $bmp = New-Object System.Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size)
    $file = Join-Path $out "$name.png"
    $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
    $file
}
# Post key down/up straight to the window so focus changes can't redirect them.
function Keys([string[]]$names) {
    foreach ($n in $names) {
        $k = $KEYS[$n]
        $l = 1 -bor ($k[1] -shl 16) -bor ($k[2] -shl 24)
        [W]::PostMessage($h, 0x0100, [IntPtr]$k[0], [IntPtr]$l) | Out-Null
        Start-Sleep -Milliseconds 60
        $lu = [int64]$l -bor 0xC0000000
        [W]::PostMessage($h, 0x0101, [IntPtr]$k[0], [IntPtr]$lu) | Out-Null
        Start-Sleep -Milliseconds 200
    }
    Start-Sleep -Milliseconds 300
}

# Keep the window on top, on the screen side away from the mouse cursor so hovering
# doesn't move the menu focus during the test.
$c = New-Object W+POINT
[W]::GetCursorPos([ref]$c) | Out-Null
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$x = if ($c.X -lt $screen.Width / 2) { $screen.Width - 1040 } else { 0 }
[W]::SetWindowPos($h, [IntPtr](-1), $x, 0, 0, 0, 0x0001) | Out-Null
Start-Sleep -Milliseconds 300

Shot "1_menu_principal"
Keys "ENTER"
Shot "2_charger_un_jeu"
Keys "ESC", "DOWN", "ENTER"
Shot "3_controleur"
Keys "DOWN", "DOWN", "ENTER"
Shot "4_capture_touche"
Keys "ESC", "UP", "RIGHT"
Shot "5_controleur_manette"
Keys "ESC", "DOWN", "ENTER"
Shot "6_options"

$p.CloseMainWindow() | Out-Null
if (-not $p.WaitForExit(3000)) { $p.Kill(); "killed" } else { "closed, exit code $($p.ExitCode)" }
