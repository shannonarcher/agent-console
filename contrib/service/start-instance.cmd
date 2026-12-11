@echo off
rem Starts one Agent Console instance with its own port and state (START).
rem Copy it next to the instance's bin\ folder and edit the settings below. It
rem - does nothing when something already listens on the port (a second copy would fail),
rem - logs to state\web.log, or to a new state\web-NNNN.log when an old process still holds
rem   web.log open, instead of failing silently and starting nothing,
rem - writes when it started and how it exited, and returns the console's exit code (so
rem   install-windows-task.ps1 -Start can restart it after a crash).
setlocal

rem ---- settings ----
if not defined PORT set PORT=4810
if not defined HOST_PORT set HOST_PORT=4811
if not defined STATE_DIR set STATE_DIR=%~dp0state
if not defined STATIC_DIR set STATIC_DIR=%~dp0bin\static
if not defined EXE set EXE=%~dp0bin\agent-console.exe
rem other settings (ENGINES, AGENT_CWD, PROJECTS_DIR, IDLE_MINUTES, ...) as needed:
rem set ENGINES=claude,mock
rem ------------------

if not exist "%EXE%" (
  echo Agent Console: %EXE% not found.
  exit /b 2
)
if not exist "%STATE_DIR%" mkdir "%STATE_DIR%"

netstat -ano -p tcp | findstr /r /c:":%PORT% .*LISTENING" >nul && (
  echo Agent Console is already running on port %PORT%.
  exit /b 0
)

set LOG=%STATE_DIR%\web.log
(type nul >> "%LOG%") 2>nul || set LOG=%STATE_DIR%\web-%RANDOM%.log
echo Agent Console on http://127.0.0.1:%PORT%  log: %LOG%
>> "%LOG%" echo [%DATE% %TIME%] starting on port %PORT%
"%EXE%" >> "%LOG%" 2>&1
set CODE=%ERRORLEVEL%
>> "%LOG%" echo [%DATE% %TIME%] exited with %CODE%
exit /b %CODE%
