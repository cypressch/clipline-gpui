Add-Type @"
using System;
using System.Runtime.InteropServices;
public class PostHk {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string cls, string title);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
}
"@
$h = [PostHk]::FindWindowW("ClipLineHotkey", "ClipLineHotkey")
if ($h -eq [IntPtr]::Zero) { Write-Output "not found"; exit 1 }
[void][PostHk]::PostMessageW($h, 0x0312, [IntPtr]1, [IntPtr]0)
Write-Output ("posted to 0x{0:X}" -f [int64]$h)
