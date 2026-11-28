param([string]$Action = "check", [int]$Vk = 0x43)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Kbd3 {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, IntPtr extra);
  public struct RECT { public int L; public int T; public int R; public int B; }
}
"@
$procs = Get-Process clipline-gpui -ErrorAction SilentlyContinue
if (-not $procs) { Write-Output "no process"; exit 1 }
$targetPid = $procs[0].Id
function Show-Windows {
  $global:rows = @()
  [void][Kbd3]::EnumWindows({ param($h,$l)
    $owner = 0
    [void][Kbd3]::GetWindowThreadProcessId($h, [ref]$owner)
    if ($owner -eq $targetPid) {
      $r = New-Object Kbd3+RECT
      [void][Kbd3]::GetWindowRect($h, [ref]$r)
      $w = $r.R - $r.L; $ht = $r.B - $r.T
      if ($w -gt 100 -or $ht -gt 100) {
        $vis = [Kbd3]::IsWindowVisible($h)
        $global:rows += ("hwnd=0x{0:X} visible={1} rect={2},{3} {4}x{5}" -f [int64]$h, $vis, $r.L, $r.T, $w, $ht)
      }
    }
    return $true
  }, [IntPtr]::Zero)
  $global:rows | ForEach-Object { Write-Output $_ }
}
if ($Action -eq "toggle") {
  [Kbd3]::keybd_event(0x11, 0, 0, [IntPtr]::Zero)
  [Kbd3]::keybd_event(0x12, 0, 0, [IntPtr]::Zero)
  [Kbd3]::keybd_event([byte]$Vk, 0, 0, [IntPtr]::Zero)
  Start-Sleep -Milliseconds 80
  [Kbd3]::keybd_event([byte]$Vk, 0, 2, [IntPtr]::Zero)
  [Kbd3]::keybd_event(0x12, 0, 2, [IntPtr]::Zero)
  [Kbd3]::keybd_event(0x11, 0, 2, [IntPtr]::Zero)
  Start-Sleep -Milliseconds 700
}
Show-Windows
