Set-Clipboard -Value "event-test-1"
Start-Sleep -Milliseconds 120
$p = Join-Path $env:APPDATA "clipline.chenclub.top\data.json"
$d = Get-Content $p -Raw | ConvertFrom-Json
Write-Output ("count=" + $d.items.Count)
if ($d.items.Count -gt 0) { Write-Output ("first=" + $d.items[0].text) }
