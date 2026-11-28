@echo off
REM Build a release exe and copy the artifact into dist\.
REM Goes through build.bat (which calls vcvars64.bat) so MSVC/SDK tools are available.
setlocal
cd /d "%~dp0.."
call "%~dp0build.bat" build --release
if errorlevel 1 (
  echo [release] cargo build --release failed
  exit /b 1
)
REM Read the target dir from cargo metadata instead of duplicating .cargo\config.toml here.
set "TARGETFILE=%TEMP%\clipline-target-dir.txt"
powershell -NoProfile -Command "$j = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json; Set-Content -Path $env:TARGETFILE -Value $j.target_directory -Encoding ASCII"
set /p TARGET=<"%TARGETFILE%"
del /q "%TARGETFILE%" >nul 2>nul
if not defined TARGET (
  echo [release] cannot resolve target_directory
  exit /b 1
)
if not exist dist mkdir dist
copy /y "%TARGET%\release\clipline-gpui.exe" "dist\clipline-gpui.exe" >nul
if errorlevel 1 (
  echo [release] copy failed from %TARGET%\release
  exit /b 1
)
for %%f in ("dist\clipline-gpui.exe") do echo [release] artifact: dist\clipline-gpui.exe  %%~zf bytes
