Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Vis2 {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public struct RECT { public int L; public int T; public int R; public int B; }
}
"@
[void][Vis2]::SetProcessDPIAware()
$proc = Get-Process clipline-gpui -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $proc) { Write-Output "no-process"; exit 1 }
$best = 0
$target = [IntPtr]::Zero
[void][Vis2]::EnumWindows({ param($h,$l)
  $owner = 0
  [void][Vis2]::GetWindowThreadProcessId($h, [ref]$owner)
  if ($owner -eq $proc.Id) {
    $r = New-Object Vis2+RECT
    [void][Vis2]::GetWindowRect($h, [ref]$r)
    $w = $r.R - $r.L
    if ($w -gt $script:best) { $script:best = $w; $script:target = $h }
  }
  return $true
}, [IntPtr]::Zero)
if ($target -eq [IntPtr]::Zero) { Write-Output "no-window"; exit 2 }
Write-Output ("visible=" + [Vis2]::IsWindowVisible($target) + " width=" + $best)
