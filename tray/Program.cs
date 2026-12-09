namespace VoiceControlMcpTray;

using System;
using System.IO;
using System.Threading;
using System.Windows.Forms;

static class Program
{
	/// <summary>
	/// [Claude] Runs the tray application: <c>VoiceControlMcpTray.exe [&lt;machine&gt;]</c>, where the machine, one of
	/// [Claude] the machines of the configuration of Voice Control MCP, defaults to the environment variable
	/// [Claude] VOICE_CONTROL_MACHINE, else to the default machine of the configuration.
	/// </summary>
	[STAThread]
	static int Main( string[] arguments )
	{
		if( arguments.Length > 1 )
		{
			MessageBox.Show( "Usage: VoiceControlMcpTray [<machine>]", "Voice Control MCP" );
			return 2;
		}
		string? machine = arguments.Length == 1 ? arguments[0] : null;
		string repositoryFolder = RepositoryFolder( AppContext.BaseDirectory );
		string stateFolder = StateFolder();
		Directory.CreateDirectory( stateFolder );
		LogFile logFile = new( Path.Combine( stateFolder, "daemon.log" ) );

		// [Claude] Refuse to run a second time for the same state folder, because the second daemon would fail to start
		// [Claude] and its tray application would keep trying.
		string mutexName = $"VoiceControlMcpTray-{stateFolder.ToLowerInvariant().Replace( '\\', '/' )}";
		using Mutex mutex = new( true, mutexName, out bool createdNew );
		if( !createdNew )
		{
			MessageBox.Show( "The Voice Control MCP tray application is already running.", "Voice Control MCP" );
			return 1;
		}

		AppDomain.CurrentDomain.UnhandledException += ( _, e ) => logFile.Append( $"tray: crashed: {e.ExceptionObject}" );
		Application.SetHighDpiMode( HighDpiMode.PerMonitorV2 );
		Application.EnableVisualStyles();
		Application.SetCompatibleTextRenderingDefault( false );
		using TrayApplicationContext context = new( repositoryFolder, machine, logFile );
		Application.Run( context );
		return 0;
	}

	/// <summary>
	/// [Claude] Returns the folder of the voice-control-mcp repository, the first folder above the executable that
	/// [Claude] holds <c>console\cli.ts</c>, because the application is built and run inside the repository.
	/// </summary>
	static string RepositoryFolder( string executableFolder )
	{
		for( DirectoryInfo? folder = new( executableFolder ); folder != null; folder = folder.Parent )
			if( File.Exists( Path.Combine( folder.FullName, "console", "cli.ts" ) ) )
				return folder.FullName;
		throw new InvalidOperationException( $"No folder above {executableFolder} holds console\\cli.ts." );
	}

	/// <summary>
	/// [Claude] Returns the state folder of Voice Control MCP, like <c>defaultStateDir</c> in <c>console/config.ts</c>.
	/// </summary>
	static string StateFolder()
	{
		string? overridden = Environment.GetEnvironmentVariable( "VOICE_CONTROL_STATE_DIR" );
		if( !string.IsNullOrEmpty( overridden ) )
			return Path.GetFullPath( overridden );
		string home = Environment.GetFolderPath( Environment.SpecialFolder.UserProfile );
		return Path.Combine( home, ".voice-control-mcp" );
	}
}
