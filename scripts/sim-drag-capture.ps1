param([string]$OutDir)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class MouseCap {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, IntPtr extra);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][MouseCap]::SetProcessDPIAware()

function Grab([string]$Path) {
  $s = [System.Windows.Forms.SystemInformation]::VirtualScreen
  $bmp = New-Object System.Drawing.Bitmap $s.Width, $s.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($s.X, $s.Y, 0, 0, $bmp.Size)
  $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
}

Start-Sleep -Milliseconds 300
[void][MouseCap]::SetCursorPos(150, 390)
Start-Sleep -Milliseconds 200
[MouseCap]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)
Start-Sleep -Milliseconds 150
[void][MouseCap]::SetCursorPos(220, 400)
Start-Sleep -Milliseconds 500
Grab (Join-Path $OutDir "mid1.png")
[void][MouseCap]::SetCursorPos(320, 450)
Start-Sleep -Milliseconds 500
Grab (Join-Path $OutDir "mid2.png")
Start-Sleep -Milliseconds 300
[MouseCap]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
Start-Sleep -Milliseconds 300
Grab (Join-Path $OutDir "after.png")
Write-Output "capture done"
