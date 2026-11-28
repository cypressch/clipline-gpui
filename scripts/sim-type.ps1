param([string]$Text)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Kb {
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, IntPtr extra);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][Kb]::SetProcessDPIAware()
foreach ($ch in $Text.ToCharArray()) {
  $vk = [byte][char]([string]$ch).ToUpper()
  [Kb]::keybd_event($vk, 0, 0, [IntPtr]::Zero)
  Start-Sleep -Milliseconds 30
  [Kb]::keybd_event($vk, 0, 2, [IntPtr]::Zero)
  Start-Sleep -Milliseconds 30
}
Write-Output ("typed " + $Text)
