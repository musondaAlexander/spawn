# Photographs the Spawn window in a few of its states, for the videos:
#   pwsh videos/windows.ps1
# Needs `cargo build -p spawn-tray --bins --examples`. A pretend agent plays
# each state, so it shows nothing of an installed Spawn. Windows open on the
# desktop for a few seconds each. Writes target/videos/window-<state>.png.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$out = Join-Path $root 'target\videos'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class SpawnShot {
    public struct R { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out R r);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
'@
[void][SpawnShot]::SetProcessDPIAware()
foreach ($state in 'alone', 'asked', 'helped') {
    $agent = Start-Process "$root\target\debug\examples\pretend_agent.exe" $state -PassThru -WindowStyle Hidden
    Start-Sleep 1
    $window = Start-Process "$root\target\debug\spawn-tray.exe" '--channel', 'spawn-pretend' -PassThru
    try {
        Start-Sleep 5
        $window.Refresh()
        $rect = New-Object SpawnShot+R
        [void][SpawnShot]::GetClientRect($window.MainWindowHandle, [ref]$rect)
        $image = New-Object Drawing.Bitmap $rect.Right, $rect.Bottom
        $canvas = [Drawing.Graphics]::FromImage($image)
        $dc = $canvas.GetHdc()
        [void][SpawnShot]::PrintWindow($window.MainWindowHandle, $dc, 3) # the inside only
        $canvas.ReleaseHdc($dc)
        $image.Save("$out\window-$state.png")
        "$state $($rect.Right)x$($rect.Bottom)"
    } finally {
        Stop-Process -Id $window.Id, $agent.Id -Force -ErrorAction SilentlyContinue
    }
}
