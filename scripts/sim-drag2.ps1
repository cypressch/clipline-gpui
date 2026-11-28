param([int]$X1, [int]$Y1, [int]$X2, [int]$Y2)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class DragSim2 {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, IntPtr extra);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][DragSim2]::SetProcessDPIAware()
Start-Sleep -Milliseconds 300
[void][DragSim2]::SetCursorPos($X1, $Y1)
Start-Sleep -Milliseconds 250
[DragSim2]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)
Start-Sleep -Milliseconds 200
$steps = 8
for ($i = 1; $i -le $steps; $i++) {
  $x = [int]($X1 + ($X2 - $X1) * $i / $steps)
  $y = [int]($Y1 + ($Y2 - $Y1) * $i / $steps)
  [void][DragSim2]::SetCursorPos($x, $y)
  Start-Sleep -Milliseconds 90
}
Start-Sleep -Milliseconds 400
[DragSim2]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
Write-Output "drag simulated"
