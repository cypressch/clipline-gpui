Add-Type @"
using System;
using System.Runtime.InteropServices;
public class AllWin2 {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public struct RECT { public int L; public int T; public int R; public int B; }
}
"@
[void][AllWin2]::SetProcessDPIAware()
$proc = Get-Process clipline-gpui -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $proc) { Write-Output "no-process"; exit 1 }
$found = New-Object System.Collections.ArrayList
[void][AllWin2]::EnumWindows({ param($h,$l)
  $owner = 0
  [void][AllWin2]::GetWindowThreadProcessId($h, [ref]$owner)
  if ($owner -eq $proc.Id) {
    $r = New-Object AllWin2+RECT
    [void][AllWin2]::GetWindowRect($h, [ref]$r)
    $v = [AllWin2]::IsWindowVisible($h)
    [void]$script:found.Add(("hwnd=0x{0:X} visible={1} rect={2},{3} {4}x{5}" -f [int64]$h, $v, $r.L, $r.T, ($r.R-$r.L), ($r.B-$r.T)))
  }
  return $true
}, [IntPtr]::Zero)
foreach ($line in $found) { Write-Output $line }
Write-Output ("count=" + $found.Count)
