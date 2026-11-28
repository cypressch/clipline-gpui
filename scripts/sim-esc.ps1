Add-Type @"
using System;
using System.Runtime.InteropServices;
public class EscSim {
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, IntPtr extra);
}
"@
[EscSim]::keybd_event(0x1B, 0, 0, [IntPtr]::Zero)
Start-Sleep -Milliseconds 60
[EscSim]::keybd_event(0x1B, 0, 2, [IntPtr]::Zero)
Write-Output "esc sent"
