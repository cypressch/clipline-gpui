param([string]$Text)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Pm {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public struct RECT { public int L; public int T; public int R; public int B; }
}
"@
[void][Pm]::SetProcessDPIAware()
$proc = Get-Process clipline-gpui -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $proc) { Write-Output "no process"; exit 1 }
$target = [IntPtr]::Zero
$best = 0
[void][Pm]::EnumWindows({ param($h,$l)
  $owner = 0
  [void][Pm]::GetWindowThreadProcessId($h, [ref]$owner)
  if ($owner -eq $proc.Id) {
    $r = New-Object Pm+RECT
    [void][Pm]::GetWindowRect($h, [ref]$r)
    $w = $r.R - $r.L
    if ($w -gt $best) { $best = $w; $script:target = $h }
  }
  return $true
}, [IntPtr]::Zero)
if ($target -eq [IntPtr]::Zero) { Write-Output "window not found"; exit 2 }
foreach ($ch in $Text.ToCharArray()) {
  [void][Pm]::PostMessageW($target, 0x0102, [IntPtr][int][char]$ch, [IntPtr]1)
  Start-Sleep -Milliseconds 60
}
Write-Output ("posted " + $Text + " to 0x" + ([int64]$target).ToString("X"))
