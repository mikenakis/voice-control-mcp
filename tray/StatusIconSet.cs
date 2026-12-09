namespace VoiceControlMcpTray;

using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows.Forms;

/// <summary>
/// [Claude] Makes the icons of the notification area from the program icon (`VoiceMcp.ico`, embedded in the program),
/// [Claude] with its bubble recolored green while the daemon is connected to the MCP server, amber while it runs but is
/// [Claude] not connected, and gray while it doesn't run; the white of the icon stays white.
/// [Claude] The whole bubble changes color, because a small mark in a 16-pixel icon is hard to see.
/// </summary>
sealed class StatusIconSet : IDisposable
{
	const string programIconResourceName = "VoiceMcp.ico";
	static readonly Color idleGray = Color.FromArgb( 0x80, 0x80, 0x80 );
	static readonly Color connectedGreen = Color.FromArgb( 0x1E, 0x9E, 0x3E );
	static readonly Color disconnectedAmber = Color.FromArgb( 0xE0, 0x8A, 0x00 );

	readonly Dictionary<DaemonState, Icon> iconFromState = new();

	public Icon IconFromState( DaemonState state )
	{
		if( !iconFromState.TryGetValue( state, out Icon? icon ) )
		{
			icon = MakeIcon( state );
			iconFromState.Add( state, icon );
		}
		return icon;
	}

	static Icon MakeIcon( DaemonState state )
	{
		Color bubbleColor = state switch
		{
			DaemonState.Connected => connectedGreen,
			DaemonState.Running => disconnectedAmber,
			_ => idleGray,
		};
		// [Claude] Take the image of the program icon at the size that Windows shows small icons at for the current
		// [Claude] scaling, so that the icon is not scaled and blurred.
		using Stream stream = typeof( StatusIconSet ).Assembly.GetManifestResourceStream( programIconResourceName )
			?? throw new InvalidOperationException( $"The program has no embedded resource {programIconResourceName}." );
		using Icon programIcon = new( stream, SystemInformation.SmallIconSize );
		using Bitmap bitmap = programIcon.ToBitmap();
		Recolor( bitmap, bubbleColor );
		// PEARL: [Claude] Icon.FromHandle does not take ownership of the handle that Bitmap.GetHicon creates, so the
		// icon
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
	/// [Claude] Replaces the bubble color of `bitmap` with `newColor`, keeping the white and the transparency.
	/// [Claude] The bubble color is taken to be the most frequent opaque color of the image.
	/// [Claude] Each pixel is placed on the line from the bubble color to white, so that the anti-aliased edges between
	/// [Claude] the bubble and the white keep their blend, and then given the same place on the line from `newColor` to
	/// [Claude] white.
	/// </summary>
	static void Recolor( Bitmap bitmap, Color newColor )
	{
		Color? found = MostFrequentOpaqueColor( bitmap );
		if( found is not Color oldColor )
			return;
		int towardsWhiteR = 255 - oldColor.R;
		int towardsWhiteG = 255 - oldColor.G;
		int towardsWhiteB = 255 - oldColor.B;
		int lengthSquared = towardsWhiteR * towardsWhiteR + towardsWhiteG * towardsWhiteG + towardsWhiteB * towardsWhiteB;
		for( int y = 0; y < bitmap.Height; y++ )
			for( int x = 0; x < bitmap.Width; x++ )
			{
				Color pixel = bitmap.GetPixel( x, y );
				if( pixel.A == 0 )
					continue;
				double whiteness = lengthSquared == 0 ? 0 : Math.Clamp( ((pixel.R - oldColor.R) * towardsWhiteR
					+ (pixel.G - oldColor.G) * towardsWhiteG + (pixel.B - oldColor.B) * towardsWhiteB) / (double)lengthSquared, 0, 1 );
				bitmap.SetPixel( x, y, Color.FromArgb( pixel.A, towardsWhite( newColor.R ), towardsWhite( newColor.G ), towardsWhite( newColor.B ) ) );

				int towardsWhite( int channel ) => (int)Math.Round( channel + (255 - channel) * whiteness );
			}
	}

	static Color? MostFrequentOpaqueColor( Bitmap bitmap )
	{
		Dictionary<int, int> countFromArgb = new();
		for( int y = 0; y < bitmap.Height; y++ )
			for( int x = 0; x < bitmap.Width; x++ )
			{
				Color pixel = bitmap.GetPixel( x, y );
				if( pixel.A == 255 )
					countFromArgb[pixel.ToArgb()] = countFromArgb.GetValueOrDefault( pixel.ToArgb() ) + 1;
			}
		if( countFromArgb.Count == 0 )
			return null;
		KeyValuePair<int, int> mostFrequent = default;
		foreach( KeyValuePair<int, int> entry in countFromArgb )
			if( entry.Value > mostFrequent.Value )
				mostFrequent = entry;
		return Color.FromArgb( mostFrequent.Key );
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
