@rem [Claude] Records a progress note for the bridge job this runs in (BRIDGE_JOB), e.g. bridge-progress "Read the spec".
@rem [Claude] Windows counterpart of bin/bridge-progress, for the PowerShell tool and cmd; Git Bash runs bin/bridge-progress.
@node "%~dp0..\console\bridge.ts" progress %*
