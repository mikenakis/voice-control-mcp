namespace VoiceControlMcpTray;

using System;
using System.Diagnostics;
using System.IO;
using System.Threading;
using System.Windows.Forms;

/// <summary>
/// [Claude] Shows the icon of Voice Control MCP in the notification area, with the state of the daemon in its picture
/// [Claude] and its tooltip, and the menu items "Open log", "Restart" and "Quit".
/// </summary>
sealed class TrayApplicationContext : ApplicationContext
{
	// [Claude] Windows cuts the tooltip of a notification icon at 127 characters.
	const int maximumTooltipLength = 127;

	readonly SynchronizationContext synchronizationContext;
	readonly string title;
	readonly LogFile logFile;
	readonly StatusIconSet iconSet = new();
	readonly NotifyIcon notifyIcon;
	readonly ToolStripMenuItem restartItem;
	readonly DaemonSupervisor supervisor;

	public TrayApplicationContext( string repositoryFolder, string? machine, LogFile logFile )
	{
		// [Claude] Install the synchronization context of Windows Forms now, because Application.Run installs it only
		// [Claude] later, and the supervisor needs it to report on the thread of the user interface.
		SynchronizationContext.SetSynchronizationContext( new WindowsFormsSynchronizationContext() );
		synchronizationContext = SynchronizationContext.Current!;
		title = machine == null ? "Voice Control MCP" : $"Voice Control MCP ({machine})";
		this.logFile = logFile;

		ContextMenuStrip menu = new();
		ToolStripMenuItem openLogItem = new( "Open log", null, ( _, _ ) => OpenLog() );
		openLogItem.Font = new System.Drawing.Font( openLogItem.Font, System.Drawing.FontStyle.Bold );
		restartItem = new ToolStripMenuItem( "Restart", null, ( _, _ ) => supervisor!.Restart() );
		restartItem.ToolTipText = "Restarts the daemon as soon as no job is busy (voice-control-mcp restart).";
		menu.Items.Add( openLogItem );
		menu.Items.Add( restartItem );
		menu.Items.Add( new ToolStripSeparator() );
		menu.Items.Add( new ToolStripMenuItem( "Quit", null, ( _, _ ) => supervisor!.Quit() ) );

		notifyIcon = new NotifyIcon { ContextMenuStrip = menu, Visible = true };
		notifyIcon.DoubleClick += ( _, _ ) => OpenLog();
		ShowStatus( new DaemonStatus( DaemonState.Updating, "starting" ) );

		logFile.Append( $"tray: started, running the daemon from {repositoryFolder}" );
		supervisor = new DaemonSupervisor( repositoryFolder, machine, logFile, status => synchronizationContext.Post( _ => ShowStatus( status ), null ) );
		supervisor.Start();
	}

	void ShowStatus( DaemonStatus status )
	{
		notifyIcon.Icon = iconSet.IconFromState( status.State );
		string tooltip = $"{title}: {status.Text}";
		notifyIcon.Text = tooltip.Length <= maximumTooltipLength ? tooltip : tooltip[..maximumTooltipLength];
		restartItem.Enabled = status.State is DaemonState.Running or DaemonState.Connected;
		if( status.State == DaemonState.Stopped )
			ExitThread();
	}

	void OpenLog()
	{
		if( !File.Exists( logFile.FilePath ) )
			logFile.Append( "tray: Open log" );
		Process.Start( new ProcessStartInfo( logFile.FilePath ) { UseShellExecute = true } )?.Dispose();
	}

	protected override void Dispose( bool disposing )
	{
		if( disposing )
		{
			notifyIcon.Visible = false;
			notifyIcon.Dispose();
			iconSet.Dispose();
		}
		base.Dispose( disposing );
	}
}
