param([int]$Vk = 0x70)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class SendIn {
  [StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public KEYBDINPUT ki; }
  [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
  [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] inputs, int cb);
  [DllImport("user32.dll")] public static extern ushort MapVirtualKey(uint code, uint map);
}
"@
function Key([uint16]$vk, [uint32]$flags) {
  $i = New-Object SendIn+INPUT
  $i.type = 1
  $i.ki.wVk = $vk
  $i.ki.wScan = [SendIn]::MapVirtualKey($vk, 0)
  $i.ki.dwFlags = $flags
  return $i
}
$list = New-Object System.Collections.Generic.List[SendIn+INPUT]
$list.Add((Key 0x11 0))
$list.Add((Key 0x12 0))
$list.Add((Key ([uint16]$Vk) 0))
Start-Sleep -Milliseconds 60
$list.Add((Key ([uint16]$Vk) 2))
$list.Add((Key 0x12 2))
$list.Add((Key 0x11 2))
[void][SendIn]::SendInput($list.Count, $list.ToArray(), [System.Runtime.InteropServices.Marshal]::SizeOf($list[0]))
Write-Output "sent ctrl+alt+vk"