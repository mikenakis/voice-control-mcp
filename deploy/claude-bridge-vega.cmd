@echo off
rem [Claude] Runs the Claude Bridge daemon on Vega in this console window, until Ctrl+C or closing the window.
rem [Claude] Alex starts it himself when he wants the bridge there (his decision of 2026-11-26), so it is not a
rem [Claude] service; it plays the part of systemd on Orion by starting the daemon again after it exits for a
rem [Claude] restart (claude-bridge restart) or a crash.
rem [Claude] Ctrl+C makes the daemon exit with code 0, which ends the loop.
setlocal
set BRIDGE_MACHINE=vega
if not defined BRIDGE_RELAY_URL set BRIDGE_RELAY_URL=wss://claude-bridge.example.com/agent
title Claude Bridge (Vega)
cd /d "%~dp0.."

:run
node console\bridge.ts daemon
set code=%errorlevel%
if %code%==0 goto :end
echo.
echo The daemon exited with code %code%; starting it again in 5 seconds (Ctrl+C to stop).
timeout /t 5 /nobreak >nul
goto :run

:end
endlocal
