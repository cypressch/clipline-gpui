param([string]$Folder)
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class WinFinder {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder sb, int n);
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder sb, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, IntPtr extra);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public struct RECT { public int L; public int T; public int R; public int B; }
}
"@
[void][WinFinder]::SetProcessDPIAware()
Start-Process explorer.exe $Folder
Start-Sleep -Seconds 3
$target = [IntPtr]::Zero
[WinFinder]::EnumWindows({ param($h,$l)
  $sb = New-Object System.Text.StringBuilder 256
  [void][WinFinder]::GetClassName($h, $sb, 256)
  if ($sb.ToString() -eq "CabinetWClass") {
    $tb = New-Object System.Text.StringBuilder 512
    [void][WinFinder]::GetWindowText($h, $tb, 512)
    if ($tb.ToString() -like "*droptest*") { $script:target = $h }
  }
  return $true
}, [IntPtr]::Zero) | Out-Null
if ($target -eq [IntPtr]::Zero) { Write-Output "explorer window not found"; exit 2 }
[void][WinFinder]::ShowWindow($target, 9)
[void][WinFinder]::SetForegroundWindow($target)
Start-Sleep -Milliseconds 600
$r = New-Object WinFinder+RECT
[void][WinFinder]::GetWindowRect($target, [ref]$r)
Write-Output ("explorer rect: " + $r.L + "," + $r.T + " " + ($r.R-$r.L) + "x" + ($r.B-$r.T))
$dropX = $r.L + 320
$dropY = $r.T + 320
Write-Output ("drop at " + $dropX + "," + $dropY)

[void][WinFinder]::SetCursorPos(150, 390)
Start-Sleep -Milliseconds 250
[WinFinder]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)
Start-Sleep -Milliseconds 200
foreach ($p in @(@(190,398), @(230,406), @(400,520), @($dropX, $dropY))) {
  [void][WinFinder]::SetCursorPos($p[0], $p[1])
  Start-Sleep -Milliseconds 250
}
Start-Sleep -Milliseconds 800
[WinFinder]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
Start-Sleep -Milliseconds 1200
Write-Output "drop simulated"
