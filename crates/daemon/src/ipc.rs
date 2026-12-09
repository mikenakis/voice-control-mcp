//! [Claude] The local connection between the daemon and the commands that talk to it (the command-line tool, the
//! [Claude] permission hook, voice-control-progress): a Unix socket on Linux, a named pipe on Windows.
//! [Claude] Each connection carries one HTTP/1.1 request with a JSON body and one reply, the way the daemon of the
//! [Claude] TypeScript version spoke, so that commands and daemons of either version understand each other while
//! [Claude] machines change over.

use interprocess::local_socket::traits::{ListenerExt as _, Stream as _};
use interprocess::local_socket::{GenericFilePath, ListenerOptions, Stream, ToFsName};
use serde_json::Value;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// [Claude] The largest request body the daemon takes.
const MAX_BODY_BYTES: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Value,
}

/// [Claude] Represents a reply: an HTTP status and a JSON body.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

impl Reply {
    pub fn new(status: u16, body: Value) -> Reply {
        Reply { status, body }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}

fn name(socket: &str) -> io::Result<interprocess::local_socket::Name<'_>> {
    socket.to_fs_name::<GenericFilePath>()
}

/// [Claude] Reads the head of an HTTP message (up to its blank line) and returns its first line and the value of
/// [Claude] Content-Length, if any, and whether the body is chunked.
fn read_head(reader: &mut impl BufRead) -> io::Result<(String, Option<usize>, bool)> {
    let mut first = String::new();
    if reader.read_line(&mut first)? == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the connection closed before a request"));
    }
    let (mut length, mut chunked) = (None, false);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            if key == "content-length" {
                length = value.parse().ok();
            } else if key == "transfer-encoding" && value.eq_ignore_ascii_case("chunked") {
                chunked = true;
            }
        }
    }
    Ok((first.trim_end().to_string(), length, chunked))
}

/// [Claude] Reads a body sent in chunks (Transfer-Encoding: chunked), as Node sends one without a length.
fn read_chunked(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let mut size = String::new();
        reader.read_line(&mut size)?;
        let size = usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a bad chunk size"))?;
        if size == 0 {
            let mut end = String::new();
            reader.read_line(&mut end)?;
            return Ok(body);
        }
        if body.len() + size > MAX_BODY_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Request too large."));
        }
        let mut chunk = vec![0; size + 2];
        reader.read_exact(&mut chunk)?;
        body.extend_from_slice(&chunk[..size]);
    }
}

fn read_body(reader: &mut impl BufRead, length: Option<usize>, chunked: bool, to_end: bool) -> io::Result<Vec<u8>> {
    if chunked {
        return read_chunked(reader);
    }
    match length {
        Some(n) if n > MAX_BODY_BYTES => Err(io::Error::new(io::ErrorKind::InvalidData, "Request too large.")),
        Some(n) => {
            let mut body = vec![0; n];
            reader.read_exact(&mut body)?;
            Ok(body)
        }
        None if to_end => {
            let mut body = Vec::new();
            reader.take(MAX_BODY_BYTES as u64).read_to_end(&mut body)?;
            Ok(body)
        }
        None => Ok(Vec::new()),
    }
}

/// [Claude] Represents what a handler of a request can learn about the caller: whether the caller has hung up.
#[derive(Clone)]
pub struct Caller {
    gone: Arc<AtomicBool>,
}

impl Caller {
    pub fn gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }
}

pub type Handler = Arc<dyn Fn(Request, &Caller) -> Reply + Send + Sync>;

/// [Claude] Returns whether a daemon answers on `socket`.
pub fn in_use(socket: &str) -> bool {
    if !cfg!(windows) && !std::path::Path::new(socket).exists() {
        return false;
    }
    name(socket).and_then(Stream::connect).is_ok()
}

/// [Claude] Starts listening on `socket` and serves each connection on a thread of its own with `handler`.
/// [Claude] The socket on Linux is readable and writable by its owner only.
pub fn serve(socket: &str, handler: Handler, log: crate::log_file::Log) -> io::Result<()> {
    let mut options = ListenerOptions::new().name(name(socket)?);
    #[cfg(unix)]
    {
        use interprocess::os::unix::local_socket::ListenerOptionsExt;
        options = options.mode(0o600);
    }
    // [Claude] Leave the socket file of the listener in place when the listener is dropped, because the daemon removes
    // [Claude] a leftover socket itself before it listens.
    options = options.reclaim_name(false);
    let listener = options.create_sync()?;
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            match conn {
                Ok(conn) => {
                    let (handler, log) = (handler.clone(), log.clone());
                    std::thread::spawn(move || {
                        if let Err(e) = serve_one(conn, &handler) {
                            log(&format!("a local connection failed: {e}"));
                        }
                    });
                }
                Err(e) => log(&format!("a local connection could not be taken: {e}")),
            }
        }
    });
    Ok(())
}

/// [Claude] Represents a connection shared between the thread that reads it and the thread that answers on it.
struct Shared(Arc<Stream>);

impl Read for Shared {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buf)
    }
}

fn serve_one(conn: Stream, handler: &Handler) -> io::Result<()> {
    let conn = Arc::new(conn);
    let mut send = &*conn;
    let mut reader = BufReader::new(Shared(conn.clone()));
    let (first, length, chunked) = read_head(&mut reader)?;
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let reply = match read_body(&mut reader, length, chunked, false) {
        Err(e) if e.to_string() == "Request too large." => Reply::new(413, serde_json::json!({ "error": "Request too large." })),
        Err(e) => return Err(e),
        Ok(bytes) => {
            let body = if bytes.is_empty() { Ok(Value::Object(Default::default())) } else { serde_json::from_slice(&bytes) };
            match body {
                Err(_) => Reply::new(400, serde_json::json!({ "error": "The request is not JSON." })),
                Ok(body) => {
                    // [Claude] Watch the connection while the request is handled, because the permission hook hangs up
                    // [Claude] when Claude Code cancels it, which means that the question was answered elsewhere.
                    let gone = Arc::new(AtomicBool::new(false));
                    let watcher = gone.clone();
                    std::thread::spawn(move || {
                        let mut buf = [0u8; 256];
                        while matches!(reader.read(&mut buf), Ok(n) if n > 0) {}
                        watcher.store(true, Ordering::SeqCst);
                    });
                    handler(Request { method, path, body }, &Caller { gone })
                }
            }
        }
    };
    let text = reply.body.to_string();
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reply.status,
        reason(reply.status),
        text.len()
    );
    send.write_all(head.as_bytes())?;
    send.write_all(text.as_bytes())?;
    send.flush()
}

/// [Claude] Represents why a call to the daemon failed.
#[derive(Debug)]
pub enum CallError {
    /// [Claude] No daemon answers on the socket.
    NotRunning,
    /// [Claude] The daemon answered with an error status; carries its message.
    Refused(u16, String),
    Io(io::Error),
}

/// [Claude] Sends one request to the daemon on `socket` and returns its JSON reply.
pub fn call(socket: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Value, CallError> {
    let mut conn = name(socket).and_then(Stream::connect).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => CallError::NotRunning,
        _ => CallError::Io(e),
    })?;
    let text = body.map(Value::to_string).unwrap_or_default();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: voice-control-mcp\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        text.len()
    );
    conn.write_all(head.as_bytes()).and_then(|_| conn.write_all(text.as_bytes())).and_then(|_| conn.flush()).map_err(CallError::Io)?;
    let mut reader = BufReader::new(conn);
    let (first, length, chunked) = read_head(&mut reader).map_err(CallError::Io)?;
    let status: u16 = first.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(500);
    let bytes = read_body(&mut reader, length, chunked, true).map_err(CallError::Io)?;
    let parsed: Value = if bytes.is_empty() { Value::Object(Default::default()) } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
    if status >= 400 {
        let message = parsed.get("error").and_then(Value::as_str).map_or(format!("HTTP {status}"), str::to_string);
        return Err(CallError::Refused(status, message));
    }
    Ok(parsed)
}
