namespace ClaudeBridgeTray;

using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using System.Windows.Forms;

/// <summary>
/// [Claude] Draws the icons of the notification area: an arch, the bridge, on a rounded square, which is orange while
/// [Claude] the daemon runs and gray while it doesn't, with a dot in the corner that is green while the daemon is
/// [Claude] connected to the relay and amber while it is not.
/// </summary>
sealed class StatusIconSet : IDisposable
{
	static readonly Color claudeOrange = Color.FromArgb( 0xD9, 0x77, 0x57 );
	static readonly Color idleGray = Color.FromArgb( 0x8A, 0x8A, 0x8A );
	static readonly Color connectedGreen = Color.FromArgb( 0x2E, 0xB8, 0x4B );
	static readonly Color disconnectedAmber = Color.FromArgb( 0xF2, 0xA9, 0x00 );

	readonly Dictionary<DaemonState, Icon> iconFromState = new();

	public Icon IconFromState( DaemonState state )
	{
		if( !iconFromState.TryGetValue( state, out Icon? icon ) )
		{
			icon = DrawIcon( state );
			iconFromState.Add( state, icon );
		}
		return icon;
	}

	static Icon DrawIcon( DaemonState state )
	{
		bool running = state is DaemonState.Running or DaemonState.Connected;
		Color? dotColor = state switch
		{
			DaemonState.Connected => connectedGreen,
			DaemonState.Running => disconnectedAmber,
			_ => null,
		};
		// [Claude] Draw at the size that Windows shows small icons at for the current scaling, so that the icon is not
		// [Claude] scaled and blurred.
		int size = SystemInformation.SmallIconSize.Width;
		float unit = size / 16f;
		using Bitmap bitmap = new( size, size );
		using( Graphics graphics = Graphics.FromImage( bitmap ) )
		{
			graphics.SmoothingMode = SmoothingMode.AntiAlias;
			graphics.Clear( Color.Transparent );
			using( GraphicsPath square = RoundedSquare( 0.5f * unit, 15 * unit, 3.5f * unit ) )
			using( SolidBrush squareBrush = new( running ? claudeOrange : idleGray ) )
				graphics.FillPath( squareBrush, square );
			using( Pen archPen = new( Color.White, 1.8f * unit ) )
			{
				archPen.StartCap = LineCap.Round;
				archPen.EndCap = LineCap.Round;
				graphics.DrawArc( archPen, 3 * unit, 5 * unit, 10 * unit, 10 * unit, 180, 180 );
				graphics.DrawLine( archPen, 2 * unit, 10 * unit, 14 * unit, 10 * unit );
			}
			if( dotColor is Color color )
			{
				using SolidBrush outlineBrush = new( Color.White );
				using SolidBrush dotBrush = new( color );
				graphics.FillEllipse( outlineBrush, 8.5f * unit, 8.5f * unit, 7.5f * unit, 7.5f * unit );
				graphics.FillEllipse( dotBrush, 9.75f * unit, 9.75f * unit, 5 * unit, 5 * unit );
			}
		}
		// PEARL: [Claude] Icon.FromHandle does not take ownership of the handle that Bitmap.GetHicon creates, so the icon
		// [Claude] is cloned into one that owns its own handle, and the handle is destroyed.
		IntPtr handle = bitmap.GetHicon();
		try
		{
			using Icon borrowedIcon = Icon.FromHandle( handle );
			return (Icon)borrowedIcon.Clone();
		}
		finally
		{
			DestroyIcon( handle );
		}
	}

	static GraphicsPath RoundedSquare( float origin, float side, float radius )
	{
		float diameter = radius * 2;
		float far = origin + side - diameter;
		GraphicsPath path = new();
		path.AddArc( origin, origin, diameter, diameter, 180, 90 );
		path.AddArc( far, origin, diameter, diameter, 270, 90 );
		path.AddArc( far, far, diameter, diameter, 0, 90 );
		path.AddArc( origin, far, diameter, diameter, 90, 90 );
		path.CloseFigure();
		return path;
	}

	[DllImport( "user32.dll", SetLastError = true )]
	[return: MarshalAs( UnmanagedType.Bool )]
	static extern bool DestroyIcon( IntPtr handle );

	public void Dispose()
	{
		foreach( Icon icon in iconFromState.Values )
			icon.Dispose();
		iconFromState.Clear();
	}
}
