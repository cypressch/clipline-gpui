@echo off
REM Build ClipLine-GPUI under the MSVC x64 environment.
REM It calls vcvars64.bat from Visual Studio 2022, then forwards args to cargo.
call "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 (
  echo [build] vcvars64.bat failed: check the Visual Studio 2022 installation.
  exit /b 1
)
cd /d "%~dp0.."
cargo %*
