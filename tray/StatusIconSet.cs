namespace ClaudeBridgeTray;

using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using System.Windows.Forms;

/// <summary>
/// [Claude] Draws the icons of the notification area: an arch, the bridge, on a rounded square, which is green while
/// [Claude] the daemon is connected to the relay, amber while it runs but is not connected, and gray while it doesn't
/// [Claude] run.
/// [Claude] The whole square changes color, because a small mark in a 16-pixel icon is hard to see.
/// </summary>
sealed class StatusIconSet : IDisposable
{
	static readonly Color idleGray = Color.FromArgb( 0x80, 0x80, 0x80 );
	static readonly Color connectedGreen = Color.FromArgb( 0x1E, 0x9E, 0x3E );
	static readonly Color disconnectedAmber = Color.FromArgb( 0xE0, 0x8A, 0x00 );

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
		Color squareColor = state switch
		{
			DaemonState.Connected => connectedGreen,
			DaemonState.Running => disconnectedAmber,
			_ => idleGray,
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
			using( SolidBrush squareBrush = new( squareColor ) )
				graphics.FillPath( squareBrush, square );
			using( Pen archPen = new( Color.White, 1.8f * unit ) )
			{
				archPen.StartCap = LineCap.Round;
				archPen.EndCap = LineCap.Round;
				graphics.DrawArc( archPen, 3 * unit, 5 * unit, 10 * unit, 10 * unit, 180, 180 );
				graphics.DrawLine( archPen, 2 * unit, 10 * unit, 14 * unit, 10 * unit );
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
