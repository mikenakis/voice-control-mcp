namespace VoiceControlMcpTray;

using System;
using System.Globalization;
using System.IO;

/// <summary>
/// [Claude] Appends lines to the log file of the daemon, <c>daemon.log</c> in the state folder, in the format of the
/// [Claude] daemon, so that one file tells what both did.
/// [Claude] The daemon renames the file when it grows too big (<c>console/log-file.ts</c>), so each line is appended
/// [Claude] with its own open and close.
/// </summary>
sealed class LogFile
{
	const int attemptCount = 3;
	readonly object @lock = new();
	public string FilePath { get; }

	public LogFile( string filePath )
	{
		FilePath = filePath;
	}

	public void Append( string message )
	{
		string timestamp = DateTime.UtcNow.ToString( "yyyy-MM-dd'T'HH:mm:ss.fff'Z'", CultureInfo.InvariantCulture );
		string line = $"{timestamp} {message}\n";
		lock( @lock )
		{
			// [Claude] Try again a few times when the file is busy, because the daemon may be appending to it or
			// [Claude] renaming it at the same moment; drop the line after that, because the log must not stop the
			// [Claude] application.
			for( int attempt = 1; attempt <= attemptCount; attempt++ )
			{
				try
				{
					File.AppendAllText( FilePath, line );
					return;
				}
				catch( IOException ) when( attempt < attemptCount )
				{
					System.Threading.Thread.Sleep( 50 );
				}
				catch( IOException )
				{
					return;
				}
			}
		}
	}
}
