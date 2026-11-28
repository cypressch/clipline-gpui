Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Fg {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][Fg]::SetProcessDPIAware()
$h = [Fg]::GetForegroundWindow()
$pid2 = 0
[void][Fg]::GetWindowThreadProcessId($h, [ref]$pid2)
$p = Get-Process -Id $pid2 -ErrorAction SilentlyContinue
Write-Output ("foreground hwnd=0x{0:X} pid={1} name={2}" -f [int64]$h, $pid2, $p.ProcessName)
