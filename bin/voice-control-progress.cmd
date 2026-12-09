@rem [Claude] Records a progress note for the Voice Control MCP job this runs in (VOICE_CONTROL_JOB), e.g.
@rem [Claude] voice-control-progress "Read the spec".
@rem [Claude] Windows counterpart of bin/voice-control-progress, for the PowerShell tool and cmd; Git Bash runs
@rem [Claude] bin/voice-control-progress.
@call "%~dp0voice-control-mcp.cmd" progress %*
