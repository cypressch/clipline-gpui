param([int]$X = 800, [int]$Y = 200, [int]$Notches = 1)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WheelSim {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, int data, IntPtr e);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][WheelSim]::SetProcessDPIAware()
[void][WheelSim]::SetCursorPos($X, $Y)
Start-Sleep -Milliseconds 250
for ($i = 0; $i -lt $Notches; $i++) {
  [WheelSim]::mouse_event(0x0800, 0, 0, -120, [IntPtr]::Zero)
  Start-Sleep -Milliseconds 200
}
Write-Output "wheel sent"
