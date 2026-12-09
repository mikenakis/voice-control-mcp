namespace VoiceControlMcpTray;

using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

enum DaemonState
{
	Updating,
	Running,
	Connected,
	Waiting,
	Stopping,
	Stopped,
}

sealed record DaemonStatus( DaemonState State, string Text );

/// <summary>
/// [Claude] Runs the Voice Control MCP daemon without a console window, on a thread of its own, the way systemd runs it
/// [Claude] on Linux: it updates the code of Voice Control MCP before the first start and before each start after a
/// [Claude] restart, and starts the daemon again after it exits for a restart or a crash.
/// [Claude] It reports what the daemon does through <c>statusChanged</c>, which it calls on its own thread.
/// </summary>
sealed class DaemonSupervisor
{
	// [Claude] RESTART_EXIT_CODE in daemon/daemon.ts, with which the daemon exits for `voice-control-mcp restart`.
	const int restartExitCode = 75;
	// [Claude] An attempt to start the daemon costs about 0.15 s, so the attempts can be frequent.
	static readonly TimeSpan minimumRetryDelay = TimeSpan.FromSeconds( 1 );
	static readonly TimeSpan maximumRetryDelay = TimeSpan.FromSeconds( 10 );
	// [Claude] A daemon that ran this long before it crashed was working, so the next crash starts the delays over.
	static readonly TimeSpan stableRunDuration = TimeSpan.FromMinutes( 1 );
	// [Claude] The daemon stops its jobs and closes its connection to the MCP server before it exits, which takes
	// [Claude] seconds.
	static readonly TimeSpan stopTimeout = TimeSpan.FromSeconds( 20 );

	readonly string repositoryFolder;
	readonly string? machine;
	readonly LogFile logFile;
	readonly Action<DaemonStatus> statusChanged;
	readonly ManualResetEvent quitEvent = new( false );
	readonly object @lock = new();
	Process? daemon;
	DateTime quitTime;
	// [Claude] The number of failed starts in a row; only the first one of a row is logged, so that the log file does
	// [Claude] not fill up while the daemon can't start, such as while another daemon runs.
	int failureCount;

	public DaemonSupervisor( string repositoryFolder, string? machine, LogFile logFile, Action<DaemonStatus> statusChanged )
	{
		this.repositoryFolder = repositoryFolder;
		this.machine = machine;
		this.logFile = logFile;
		this.statusChanged = statusChanged;
	}

	bool Quitting => quitEvent.WaitOne( 0 );

	public void Start()
	{
		Thread thread = new( Run ) { IsBackground = true, Name = "DaemonSupervisor" };
		thread.Start();
	}

	/// <summary>
	/// [Claude] Stops the daemon as Ctrl+C would, by closing its standard input, and ends the thread, which then
	/// [Claude] reports <see cref="DaemonState.Stopped"/>.
	/// </summary>
	public void Quit()
	{
		lock( @lock )
		{
			if( Quitting )
				return;
			quitTime = DateTime.UtcNow;
			quitEvent.Set();
			daemon?.StandardInput.Close();
		}
		logFile.Append( "tray: Quit: stopping the daemon" );
		statusChanged( new DaemonStatus( DaemonState.Stopping, "stopping" ) );
	}

	/// <summary>
	/// [Claude] Runs <c>voice-control-mcp restart</c>, which restarts the daemon once no job is busy.
	/// </summary>
	public void Restart()
	{
		Task.Run( () =>
		{
			(int exitCode, string output) = RunTool( "node", Path.Combine( "daemon", "cli.ts" ), "restart" );
			logFile.Append( $"tray: Restart: {output.Trim()}{(exitCode == 0 ? "" : $" (exit code {exitCode})")}" );
		} );
	}

	void Run()
	{
		bool updateNeeded = true;
		TimeSpan retryDelay = minimumRetryDelay;
		while( !Quitting )
		{
			if( updateNeeded )
			{
				statusChanged( new DaemonStatus( DaemonState.Updating, "updating the code" ) );
				UpdateCode();
				updateNeeded = false;
				if( Quitting )
					break;
			}
			DateTime startTime = DateTime.UtcNow;
			int exitCode = RunDaemon();
			if( Quitting )
				break;
			if( exitCode == restartExitCode )
			{
				logFile.Append( "tray: the daemon exited for a restart" );
				updateNeeded = true;
				retryDelay = minimumRetryDelay;
				lock( @lock )
					failureCount = 0;
				continue;
			}
			if( DateTime.UtcNow - startTime > stableRunDuration )
				retryDelay = minimumRetryDelay;
			string seconds = $"{retryDelay.TotalSeconds:0} s";
			int failuresInRow;
			lock( @lock )
				failuresInRow = ++failureCount;
			if( failuresInRow == 1 )
				logFile.Append( $"tray: the daemon exited with code {exitCode}; starting it again in {seconds}, then less and less often, up to every {maximumRetryDelay.TotalSeconds:0} s, without logging the failures that follow" );
			statusChanged( new DaemonStatus( DaemonState.Waiting, $"exited with code {exitCode}; starting again in {seconds}" ) );
			quitEvent.WaitOne( retryDelay );
			retryDelay = retryDelay * 2 < maximumRetryDelay ? retryDelay * 2 : maximumRetryDelay;
		}
		logFile.Append( "tray: stopped" );
		statusChanged( new DaemonStatus( DaemonState.Stopped, "stopped" ) );
	}

	/// <summary>
	/// [Claude] Brings the code up to date, so that the daemon runs what was last pushed.
	/// [Claude] Claude Code also works in this clone, which may hold uncommitted edits or unpushed commits, so the pull
	/// [Claude] only fast-forwards, and when it can't, the daemon starts with the code as it is.
	/// </summary>
	void UpdateCode()
	{
		(_, string before) = RunTool( "git", "rev-parse", "HEAD" );
		(int pullExitCode, string pullOutput) = RunTool( "git", "pull", "--ff-only" );
		logFile.Append( $"tray: git pull: {pullOutput.Trim().ReplaceLineEndings( " | " )}" );
		if( pullExitCode != 0 )
		{
			logFile.Append( "tray: git pull failed; starting the daemon with the code as it is" );
			return;
		}
		// [Claude] Install the dependencies again when the pull changed them, since the daemon fails to start without
		// [Claude] them.
		(int diffExitCode, _) = RunTool( "git", "diff", "--quiet", before.Trim(), "HEAD", "--", "package-lock.json" );
		if( diffExitCode == 0 )
			return;
		// PEARL: [Claude] npm is a batch file, which only cmd can run.
		(int npmExitCode, string npmOutput) = RunTool( "cmd", "/c", "npm", "ci" );
		logFile.Append( $"tray: npm ci: {npmOutput.Trim().ReplaceLineEndings( " | " )}" );
		if( npmExitCode != 0 )
			logFile.Append( "tray: npm ci failed; starting the daemon anyway" );
	}

	int RunDaemon()
	{
		ProcessStartInfo startInfo = NewStartInfo( "node", Path.Combine( "daemon", "cli.ts" ), "daemon", "--stop-on-stdin-close" );
		startInfo.RedirectStandardInput = true;
		Process process;
		try
		{
			process = Process.Start( startInfo ) ?? throw new InvalidOperationException( "Process.Start returned null." );
		}
		catch( Win32Exception exception )
		{
			logFile.Append( $"tray: node can't be started: {exception.Message}" );
			return -1;
		}
		lock( @lock )
		{
			daemon = process;
			// [Claude] Stop the daemon at once when Quit came while it was being started.
			if( Quitting )
				process.StandardInput.Close();
		}
		statusChanged( new DaemonStatus( DaemonState.Running, "running, not connected to the MCP server" ) );
		// [Claude] Follow the connection to the MCP server from the log lines of the daemon (daemon/server-link.ts);
		// [Claude] the daemon writes them to the log file itself, so they aren't written again.
		process.OutputDataReceived += ( _, e ) =>
		{
			if( e.Data == null )
				return;
			// [Claude] Take the last line of a successful start (startDaemon in daemon/daemon.ts) as the end of a row
			// [Claude] of failed starts.
			if( e.Data.Contains( " Voice Control MCP daemon listening on ", StringComparison.Ordinal ) )
			{
				lock( @lock )
				{
					if( failureCount > 0 )
						logFile.Append( $"tray: the daemon started after {failureCount} failed attempts" );
					failureCount = 0;
				}
			}
			else if( e.Data.Contains( " server link connected to ", StringComparison.Ordinal ) )
				statusChanged( new DaemonStatus( DaemonState.Connected, "connected to the MCP server" ) );
			else if( e.Data.Contains( " server link closed", StringComparison.Ordinal ) || e.Data.Contains( " server link connection error", StringComparison.Ordinal ) || e.Data.Contains( " server link can't connect", StringComparison.Ordinal ) || e.Data.Contains( " server link: no pong", StringComparison.Ordinal ) )
				statusChanged( new DaemonStatus( DaemonState.Running, "running, not connected to the MCP server" ) );
		};
		// [Claude] Write what the daemon prints to its standard error to the log file, because that is where a crash,
		// [Claude] or the reason why the daemon can't start, appears; but not for a start that follows a failed one,
		// [Claude] because it most likely fails for the same reason.
		process.ErrorDataReceived += ( _, e ) =>
		{
			if( e.Data == null )
				return;
			lock( @lock )
				if( failureCount == 0 )
					logFile.Append( $"daemon: {e.Data}" );
		};
		process.BeginOutputReadLine();
		process.BeginErrorReadLine();
		// [Claude] Wait with a timeout, because WaitForExit without one also waits until every process that inherited
		// [Claude] the output of the daemon has closed it.
		while( !process.WaitForExit( 1000 ) )
		{
			if( Quitting && DateTime.UtcNow - quitTime > stopTimeout )
			{
				logFile.Append( $"tray: the daemon did not stop within {stopTimeout.TotalSeconds:0} s; killing it" );
				process.Kill( entireProcessTree: true );
			}
		}
		int exitCode = process.ExitCode;
		lock( @lock )
			daemon = null;
		process.Dispose();
		return exitCode;
	}

	/// <summary>
	/// [Claude] Runs a program in the repository folder without a window and returns its exit code with its output and
	/// [Claude] its error output, together.
	/// </summary>
	(int ExitCode, string Output) RunTool( string program, params string[] arguments )
	{
		ProcessStartInfo startInfo = NewStartInfo( program, arguments );
		StringBuilder output = new();
		try
		{
			using Process process = Process.Start( startInfo ) ?? throw new InvalidOperationException( "Process.Start returned null." );
			process.OutputDataReceived += ( _, e ) => Collect( output, e.Data );
			process.ErrorDataReceived += ( _, e ) => Collect( output, e.Data );
			process.BeginOutputReadLine();
			process.BeginErrorReadLine();
			process.WaitForExit();
			lock( output )
				return (process.ExitCode, output.ToString());
		}
		catch( Win32Exception exception )
		{
			return (-1, $"{program} can't be started: {exception.Message}");
		}

		static void Collect( StringBuilder output, string? line )
		{
			if( line == null )
				return;
			lock( output )
				output.AppendLine( line );
		}
	}

	ProcessStartInfo NewStartInfo( string program, params IEnumerable<string> arguments )
	{
		ProcessStartInfo startInfo = new( program )
		{
			WorkingDirectory = repositoryFolder,
			UseShellExecute = false,
			CreateNoWindow = true,
			RedirectStandardOutput = true,
			RedirectStandardError = true,
			StandardOutputEncoding = Encoding.UTF8,
			StandardErrorEncoding = Encoding.UTF8,
		};
		foreach( string argument in arguments )
			startInfo.ArgumentList.Add( argument );
		if( machine != null )
			startInfo.Environment["VOICE_CONTROL_MACHINE"] = machine;
		// [Claude] Make git fail rather than wait for a password, because nobody would see the prompt.
		startInfo.Environment["GIT_TERMINAL_PROMPT"] = "0";
		return startInfo;
	}
}
