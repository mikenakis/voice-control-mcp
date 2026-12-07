namespace ClaudeBridgeTray;

using System;
using System.IO;
using System.Threading;
using System.Windows.Forms;

static class Program
{
	/// <summary>
	/// [Claude] Runs the tray application: <c>ClaudeBridgeTray.exe [&lt;machine&gt;]</c>, where the machine, one of the
	/// [Claude] machines of the bridge configuration, defaults to the environment variable BRIDGE_MACHINE, else to the
	/// [Claude] default machine of the configuration.
	/// </summary>
	[STAThread]
	static int Main( string[] arguments )
	{
		if( arguments.Length > 1 )
		{
			MessageBox.Show( "Usage: ClaudeBridgeTray [<machine>]", "Claude Bridge" );
			return 2;
		}
		string? machine = arguments.Length == 1 ? arguments[0] : null;
		string repositoryFolder = RepositoryFolder( AppContext.BaseDirectory );
		string stateFolder = StateFolder();
		Directory.CreateDirectory( stateFolder );
		LogFile logFile = new( Path.Combine( stateFolder, "daemon.log" ) );

		// [Claude] Refuse to run a second time for the same state folder, because the second daemon would fail to start
		// [Claude] and its tray application would keep trying.
		string mutexName = $"ClaudeBridgeTray-{stateFolder.ToLowerInvariant().Replace( '\\', '/' )}";
		using Mutex mutex = new( true, mutexName, out bool createdNew );
		if( !createdNew )
		{
			MessageBox.Show( "The Claude Bridge tray application is already running.", "Claude Bridge" );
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
	/// [Claude] Returns the folder of the claude-bridge repository, the first folder above the executable that holds
	/// [Claude] <c>console\bridge.ts</c>, because the application is built and run inside the repository.
	/// </summary>
	static string RepositoryFolder( string executableFolder )
	{
		for( DirectoryInfo? folder = new( executableFolder ); folder != null; folder = folder.Parent )
			if( File.Exists( Path.Combine( folder.FullName, "console", "bridge.ts" ) ) )
				return folder.FullName;
		throw new InvalidOperationException( $"No folder above {executableFolder} holds console\\bridge.ts." );
	}

	/// <summary>
	/// [Claude] Returns the state folder of the bridge, like <c>defaultStateDir</c> in <c>console/config.ts</c>.
	/// </summary>
	static string StateFolder()
	{
		string? overridden = Environment.GetEnvironmentVariable( "BRIDGE_STATE_DIR" );
		if( !string.IsNullOrEmpty( overridden ) )
			return Path.GetFullPath( overridden );
		string home = Environment.GetFolderPath( Environment.SpecialFolder.UserProfile );
		return Path.Combine( home, ".claude-bridge" );
	}
}
