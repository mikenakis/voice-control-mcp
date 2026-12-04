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

rem [Claude] Bring the code up to date at start and at each restart, so that the daemon runs what was last pushed.
rem [Claude] Claude Code also works in this clone, which may hold uncommitted edits or unpushed commits, so the pull
rem [Claude] only fast-forwards, and when it can't, the daemon starts with the code as it is.
:update
for /f %%h in ('git rev-parse HEAD') do set before=%%h
git pull --ff-only
if errorlevel 1 (
    echo.
    echo git pull failed; starting the daemon with the code as it is.
    goto :run
)
rem [Claude] Install the dependencies again when the pull changed them, since the daemon fails to start without them.
git diff --quiet %before% HEAD -- package-lock.json
if errorlevel 1 (
    call npm ci
    if errorlevel 1 (
        echo.
        echo npm ci failed; starting the daemon anyway.
    )
)

:run
node console\bridge.ts daemon
set code=%errorlevel%
if %code%==0 goto :end
rem [Claude] Code 75 is RESTART_EXIT_CODE in console/daemon.ts, which claude-bridge restart makes the daemon exit with.
if %code%==75 goto :update
echo.
echo The daemon exited with code %code%; starting it again in 5 seconds (Ctrl+C to stop).
timeout /t 5 /nobreak >nul
goto :run

:end
endlocal
