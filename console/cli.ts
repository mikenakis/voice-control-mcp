// [Claude] Runs daemon/cli.ts for a tray application built before the folder console/ was renamed to daemon/.
// [Claude] Such a build finds the repository by console\cli.ts and runs `node console\cli.ts` after its `git pull`, so
// [Claude] without this file it could not start the daemon until it is rebuilt.
// [Claude] Delete this file once the tray application on every Windows machine has been rebuilt.
import '../daemon/cli.ts';
