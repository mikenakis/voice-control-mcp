namespace ClaudeBridgeTray;

using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using System.Windows.Forms;

/// <summary>
/// [Claude] Draws the icons of the notification area: the program icon (`VoiceMcp.svg`), a speech bubble with a
/// [Claude] terminal prompt in it, in a color that is green while the daemon is connected to the relay, amber while it
/// [Claude] runs but is not connected, and gray while it doesn't run.
/// [Claude] The whole bubble changes color, because a small mark in a 16-pixel icon is hard to see.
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
		Color bubbleColor = state switch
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
			using( GraphicsPath bubble = SpeechBubble( unit ) )
			using( SolidBrush bubbleBrush = new( bubbleColor ) )
				graphics.FillPath( bubbleBrush, bubble );
			using( Pen promptPen = new( Color.White, 1.6f * unit ) )
			{
				promptPen.StartCap = LineCap.Round;
				promptPen.EndCap = LineCap.Round;
				promptPen.LineJoin = LineJoin.Round;
				graphics.DrawLines( promptPen, new PointF[] { new( 4 * unit, 4 * unit ), new( 6.75f * unit, 6.5f * unit ), new( 4 * unit, 9 * unit ) } );
				graphics.DrawLine( promptPen, 8.5f * unit, 9 * unit, 12 * unit, 9 * unit );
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

	/// <summary>
	/// [Claude] Returns the outline of the bubble of `VoiceMcp.svg`: a rounded rectangle with a tail at its bottom left,
	/// [Claude] on the 16-unit grid of that file.
	/// </summary>
	static GraphicsPath SpeechBubble( float unit )
	{
		float diameter = 6 * unit;
		GraphicsPath path = new();
		path.AddArc( 0.5f * unit, 1 * unit, diameter, diameter, 180, 90 );
		path.AddArc( 9.5f * unit, 1 * unit, diameter, diameter, 270, 90 );
		path.AddArc( 9.5f * unit, 6 * unit, diameter, diameter, 0, 90 );
		path.AddLine( 7.5f * unit, 12 * unit, 3.5f * unit, 15.5f * unit );
		path.AddLine( 3.5f * unit, 15.5f * unit, 3.5f * unit, 12 * unit );
		path.AddArc( 0.5f * unit, 6 * unit, diameter, diameter, 90, 90 );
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
