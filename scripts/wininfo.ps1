param([string]$ProcName)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Dpi2 {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][Dpi2]::SetProcessDPIAware()
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class W2 {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern long GetWindowLongPtr(IntPtr h, int idx);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
  public struct RECT { public int L; public int T; public int R; public int B; }
  public struct POINT { public int X; public int Y; }
}
"@
$p = Get-Process $ProcName -ErrorAction SilentlyContinue
if (-not $p) { Write-Output "process not found"; exit 1 }
$target = $p.Id
$global:rows = @()
[W2]::EnumWindows({ param($h,$l)
  $owner = 0
  [void][W2]::GetWindowThreadProcessId($h, [ref]$owner)
  if ($owner -eq $target) {
    $wr = New-Object W2+RECT
    [void][W2]::GetWindowRect($h, [ref]$wr)
    $cr = New-Object W2+RECT
    [void][W2]::GetClientRect($h, [ref]$cr)
    $pt = New-Object W2+POINT
    [void][W2]::ClientToScreen($h, [ref]$pt)
    $global:rows += ("exstyle=0x{0:X} window=({1},{2}) {3}x{4} client=({5},{6}) {7}x{8}" -f [int64][W2]::GetWindowLongPtr($h,-20), $wr.L, $wr.T, ($wr.R-$wr.L), ($wr.B-$wr.T), $pt.X, $pt.Y, ($cr.R-$cr.L), ($cr.B-$cr.T))
  }
  return $true
}, [IntPtr]::Zero) | Out-Null
$global:rows | ForEach-Object { Write-Output $_ }