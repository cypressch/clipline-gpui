param([int]$X, [int]$Y)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Mv {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][Mv]::SetProcessDPIAware()
[void][Mv]::SetCursorPos($X, $Y)
Write-Output "moved"
