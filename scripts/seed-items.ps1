param([int]$Count = 12)
1..$Count | ForEach-Object {
  Set-Clipboard -Value ("page-item-" + $_)
  Start-Sleep -Milliseconds 700
}
Write-Output ("seeded " + $Count)
