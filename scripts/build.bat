@echo off
REM Build ClipLine-GPUI under the MSVC x64 environment.
REM It calls vcvars64.bat from Visual Studio 2022, then forwards args to cargo.
setlocal DisableDelayedExpansion
if exist "%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" set "PATH=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer;%PATH%"
call "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 (
  echo [build] vcvars64.bat failed: check the Visual Studio 2022 installation.
  exit /b 1
)
cd /d "%~dp0.."
REM Put --workspace before any arguments forwarded to the test binary.
set "cargo_args=%*"
if /i "%1"=="check" goto check_workspace
if /i "%1"=="test" goto test_workspace
cargo %*
exit /b %errorlevel%

:check_workspace
cargo check --workspace %cargo_args:~5%
exit /b %errorlevel%

:test_workspace
cargo test --workspace %cargo_args:~4%
exit /b %errorlevel%
