@echo off
rem Portable launcher: everything lives beside this file, nothing installs
rem to C:. Data (settings, characters, muse-bridge.json) goes to .\data.
setlocal
set "ROOT=%~dp0"
set "FIDGET_DATA_DIR=%ROOT%data"
set "FIDGET_HARNESS=muse"
set "FIDGET_CHARACTERS=%ROOT%characters"
rem Long Muse tasks can run for hours; do not let the default 120s turn
rem timeout cancel them. The adapter's own wait (muse-bridge.json
rem wait_secs, default 3600) should stay under this.
set "FIDGET_HARNESS_TURN_TIMEOUT=86400"
if not exist "%FIDGET_DATA_DIR%" mkdir "%FIDGET_DATA_DIR%"
if not exist "%FIDGET_DATA_DIR%\muse-bridge.json" (
  copy /y "%ROOT%muse-bridge.example.json" "%FIDGET_DATA_DIR%\muse-bridge.json" >nul
  echo First run: edit data\muse-bridge.json and fill in session_id.
)
start "" "%ROOT%fidget.exe"
endlocal
