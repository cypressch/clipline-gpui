Add-Type @"
using System;
using System.Runtime.InteropServices;
public class MouseSim3 {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, IntPtr extra);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][MouseSim3]::SetProcessDPIAware()
Start-Sleep -Milliseconds 300
[void][MouseSim3]::SetCursorPos(150, 390)
Start-Sleep -Milliseconds 250
[MouseSim3]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)
Start-Sleep -Milliseconds 200
foreach ($p in @(@(190,398), @(230,406), @(320,450), @(600,560), @(900,700))) {
  [void][MouseSim3]::SetCursorPos($p[0], $p[1])
  Start-Sleep -Milliseconds 140
}
Start-Sleep -Milliseconds 700
[MouseSim3]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
Write-Output "simulated drag done"
