//! Small HTTP-over-Unix-socket helpers shared by roster and app test fixtures.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

/// Upper bound on HTTP request headers read by test fixtures.
pub const MAX_HEADER_BYTES: usize = 8192;

/// Marks `directory` private (`0o700`) and binds a `0o600` Unix listener at
/// `directory.join(name)`.
pub fn bind_private(directory: &Path, name: &str) -> io::Result<(PathBuf, UnixListener)> {
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    let path = directory.join(name);
    let listener = bind_socket(&path)?;
    Ok((path, listener))
}

/// Binds a Unix socket at `path` with mode `0o600`.
fn bind_socket(path: &Path) -> io::Result<UnixListener> {
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Drops `listener`, removes `path`, and binds a replacement `0o600` listener
/// at the same path.
pub fn replace_socket(listener: UnixListener, path: &Path) -> io::Result<UnixListener> {
    drop(listener);
    fs::remove_file(path)?;
    bind_socket(path)
}

/// Waits up to `timeout` for a connection on a nonblocking `listener`, then
/// configures the accepted stream with blocking I/O and 5-second timeouts.
pub fn accept(listener: &UnixListener, timeout: Duration, label: &str) -> io::Result<UnixStream> {
    accept_until(listener, Instant::now() + timeout, label)
}

/// Waits until `deadline` for a connection on a nonblocking `listener`, then
/// configures the accepted stream with blocking I/O and 5-second timeouts.
pub fn accept_until(
    listener: &UnixListener,
    deadline: Instant,
    label: &str,
) -> io::Result<UnixStream> {
    listener.set_nonblocking(true)?;
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("fixture timed out waiting for {label}"),
                    ));
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    };
    configure_stream(&stream)?;
    Ok(stream)
}

/// Configures an accepted fixture stream for blocking I/O with 5-second
/// read/write timeouts.
fn configure_stream(stream: &UnixStream) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    Ok(())
}

/// Reads an HTTP request header block terminated by `\r\n\r\n`, bounded to
/// [`MAX_HEADER_BYTES`] bytes.
pub fn read_headers(stream: &mut UnixStream) -> io::Result<String> {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        bytes.push(byte[0]);
        if bytes.len() >= MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "fixture HTTP headers exceeded bound",
            ));
        }
    }
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Reads the `Content-Length` body declared by `headers_lower` (lowercased),
/// returning an empty vector when no `Content-Length` header is present.
pub fn read_body(
    stream: &mut UnixStream,
    headers_lower: &str,
    limit: usize,
) -> io::Result<Vec<u8>> {
    let Some(length) = headers_lower
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
    else {
        return Ok(Vec::new());
    };
    let length: usize = length
        .trim()
        .parse()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if length >= limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("fixture HTTP body {length} exceeded bound {limit}"),
        ));
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body)?;
    Ok(body)
}

/// Writes an `HTTP/1.1` fixture response with `Content-Length` and
/// `Connection: close`.
pub fn write_response(stream: &mut UnixStream, status: u16, body: &str) -> io::Result<()> {
    write_bytes(stream, status, None, body.as_bytes())
}

/// [`write_response`] with a body that is no text, such as a picture, and the
/// version it is, if it has one.
pub fn write_bytes(
    stream: &mut UnixStream,
    status: u16,
    version: Option<&str>,
    body: &[u8],
) -> io::Result<()> {
    let etag = version.map_or_else(String::new, |version| format!("ETag: \"{version}\"\r\n"));
    let mut reply = format!(
        "HTTP/1.1 {status} Fixture\r\n{etag}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    reply.extend_from_slice(body);
    // In one piece: a client may hang up once it has read a refusal's status.
    stream.write_all(&reply)
}
