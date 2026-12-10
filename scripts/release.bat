@echo off
REM Build a release exe and copy the artifact into dist\.
REM Goes through build.bat (which calls vcvars64.bat) so MSVC/SDK tools are available.
REM Fixed artifact name: ClipLine-GPUI.exe. The updater looks for this asset name;
REM rename it only together with platform\update.rs and the README.
setlocal
cd /d "%~dp0.."
call "%~dp0build.bat" build --release -p clipline-gpui
if errorlevel 1 (
  echo [release] cargo build --release -p clipline-gpui failed
  exit /b 1
)
powershell -NoProfile -NonInteractive -Command "$ErrorActionPreference='Stop'; $meta = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json); $pkg = @($meta.packages | Where-Object { $_.name -eq 'clipline-gpui' }); if ($pkg.Count -ne 1) { throw 'package clipline-gpui not found' }; $version = $pkg[0].version; $dist = Join-Path (Get-Location) 'dist'; [void][IO.Directory]::CreateDirectory($dist); $exe = Join-Path $dist 'ClipLine-GPUI.exe'; Copy-Item -LiteralPath (Join-Path $meta.target_directory 'release/clipline-gpui.exe') -Destination $exe -Force; $hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant(); Set-Content -LiteralPath (Join-Path $dist 'ClipLine-GPUI.exe.sha256') -Value $hash -Encoding ASCII; $git = git rev-parse --short HEAD 2>$null; if ($LASTEXITCODE -ne 0) { $git = 'dev' }; Set-Content -LiteralPath (Join-Path $dist 'version.txt') -Value @($version, $git) -Encoding ASCII; $size = [math]::Round((Get-Item -LiteralPath $exe).Length / 1MB, 1); Write-Output ('[release] dist/ClipLine-GPUI.exe  v' + $version + '  ' + $size + ' MB  sha256=' + $hash)"
exit /b %errorlevel%
