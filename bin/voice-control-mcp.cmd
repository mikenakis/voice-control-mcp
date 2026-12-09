@rem [Claude] Runs voice-control-mcp, built by cargo build --release in this repository; Windows counterpart of
@rem [Claude] bin/voice-control-mcp.
@rem [Claude] A machine that has not been switched to the Rust version yet has no such build, so there the TypeScript
@rem [Claude] version runs, with Node.
@if not exist "%~dp0..\target\release\voice-control-mcp.exe" goto node
@"%~dp0..\target\release\voice-control-mcp.exe" %*
@exit /b %errorlevel%
:node
@node "%~dp0..\daemon\cli.ts" %*
