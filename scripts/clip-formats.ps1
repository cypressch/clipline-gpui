Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$bmp = New-Object System.Drawing.Bitmap 240, 160
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.Clear([System.Drawing.Color]::FromArgb(255, 242, 123, 166))
$g.FillEllipse([System.Drawing.Brushes]::White, 40, 30, 80, 80)
$g.Dispose()
[System.Windows.Forms.Clipboard]::SetImage($bmp)
Start-Sleep -Milliseconds 200
$data = [System.Windows.Forms.Clipboard]::GetDataObject()
$data.GetFormats() | ForEach-Object { Write-Output $_ }
