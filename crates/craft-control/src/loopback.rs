//! Native loopback connection with the control token on the first JSON request.

use std::{
    fmt::Write as _,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    time::{Duration, Instant},
};

use serde_json::Value;
use subtle::ConstantTimeEq as _;

use crate::{Frame, read_frame, write_frame};

/// Maximum serialized byte count for the legacy authenticated request, excluding its final LF.
pub const AUTH_LIMIT: usize = 64 * 1024;
const GENERATED_TOKEN_BYTES: usize = 32;

/// A launch credential. Its text is available for distribution through a private app channel.
pub struct Token(String);

impl Token {
    /// Generate a fresh 256-bit token from the operating system.
    pub fn generate() -> io::Result<Self> {
        let mut bytes = [0; GENERATED_TOKEN_BYTES];
        getrandom::fill(&mut bytes).map_err(|error| io::Error::other(format!("could not generate control token: {error}")))?;
        let mut hex = String::with_capacity(2 * bytes.len());
        for byte in bytes {
            write!(&mut hex, "{byte:02x}").map_err(io::Error::other)?;
        }
        Ok(Self(hex))
    }

    /// Load a private token of at least 32 hexadecimal characters, preserving its case.
    pub fn parse(text: &str) -> io::Result<Self> {
        if text.len() < 32 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid control token"));
        }
        Ok(Self(text.to_owned()))
    }

    /// The credential to pass to the client through an app-controlled private channel.
    pub fn secret(&self) -> &str {
        &self.0
    }
}

/// A listener restricted to the local IPv4 loopback address.
pub struct Listener(TcpListener);

impl Listener {
    /// Bind to the requested port, or let the OS choose one when given zero.
    pub fn bind(port: u16) -> io::Result<Self> {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map(Self)
    }

    /// The actual bound port, including when the OS picked it.
    pub fn port(&self) -> io::Result<u16> {
        self.0.local_addr().map(|address| address.port())
    }

    /// Make acceptance return `WouldBlock` when no peer is waiting. Accepted streams stay blocking.
    pub fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        self.0.set_nonblocking(enabled)
    }

    /// Wait for a peer and assign its I/O timeout. Authenticate it on a worker before dispatching
    /// requests so a slow peer does not hold up acceptance of other connections.
    pub fn accept(&self, timeout: Duration) -> io::Result<Connection> {
        self.accept_peer()?.configure(timeout)
    }

    /// Accept a socket without configuring it, so callers can handle socket setup failures
    /// separately from errors returned by the listener.
    pub fn accept_peer(&self) -> io::Result<AcceptedPeer> {
        self.0.accept().map(|(socket, _)| AcceptedPeer(socket))
    }
}

/// A peer accepted on loopback whose socket has yet to be configured.
pub struct AcceptedPeer(TcpStream);

impl AcceptedPeer {
    /// Set blocking I/O and a timeout on this peer before attempting authentication.
    /// An error affects only this peer and closes its socket.
    pub fn configure(self, timeout: Duration) -> io::Result<Connection> {
        self.0.set_nonblocking(false)?;
        Connection::new(self.0, timeout)
    }
}

/// Per-step timings and payload size for [`Connection::connect_timed`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConnectTiming {
    /// Time spent encoding the authenticated first frame to JSON bytes, in nanoseconds.
    pub serialize_ns: u64,
    /// Time spent opening the loopback TCP connection and configuring timeouts, in nanoseconds.
    pub connect_ns: u64,
    /// Time spent writing the first frame to the socket, in nanoseconds.
    pub send_ns: u64,
    /// Payload bytes sent, excluding the trailing newline.
    pub bytes: usize,
}

/// Per-step timings and payload size for [`Connection::authenticate_timed`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuthTiming {
    /// Total duration of reading, decoding and authenticating the first frame, in nanoseconds.
    pub auth_ns: u64,
    /// Payload bytes received for the first frame, excluding the trailing newline.
    pub bytes: usize,
}

/// Per-step timings and payload size for [`Connection::send_timed`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SendTiming {
    /// Time spent encoding the JSON payload, in nanoseconds.
    pub serialize_ns: u64,
    /// Time spent writing the frame to the socket, in nanoseconds.
    pub write_ns: u64,
    /// Payload bytes sent, excluding the trailing newline.
    pub bytes: usize,
}

/// Per-step timings and payload size for [`Connection::receive_timed`] and [`Connection::receive_exact_timed`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReceiveTiming {
    /// Time spent waiting for and reading the frame bytes from the socket, in nanoseconds.
    pub read_ns: u64,
    /// Time spent decoding the JSON payload, in nanoseconds.
    pub parse_ns: u64,
    /// Payload bytes received, excluding the trailing newline.
    pub bytes: usize,
}

/// Convert a monotonic duration to nanoseconds, saturating at `u64::MAX`.
fn duration_ns(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// A blocking JSON-line connection. Callers own request IDs and dispatch.
pub struct Connection {
    reader: BufReader<SocketInput>,
    timeout: Duration,
}

impl Connection {
    /// Connect to a local port and send the first request with the token.
    /// The peer's first reply is read with `receive`. A request whose serialized form, token
    /// included, exceeds [AUTH_LIMIT] fails with `InvalidInput` before connecting; the error
    /// names its size and the limit so the caller can split the work.
    pub fn connect(port: u16, token: &Token, mut first: Value, timeout: Duration) -> io::Result<Self> {
        let request = first.as_object_mut().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "first control request must be an object"))?;
        request.insert("token".to_owned(), Value::String(token.secret().to_owned()));
        let mut line = serde_json::to_vec(&first).map_err(io::Error::other)?;
        if line.len() > AUTH_LIMIT {
            let message =
                format!("first control request is {} bytes, over the {AUTH_LIMIT}-byte limit; split the work into smaller requests", line.len());
            return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
        }
        line.push(b'\n');
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut connection = Self::new(TcpStream::connect_timeout(&address, timeout)?, timeout)?;
        connection.reader.get_mut().socket.write_all(&line)?;
        Ok(connection)
    }

    /// Connect like [`Self::connect`], returning per-step encode, connect and send timings.
    pub fn connect_timed(port: u16, token: &Token, mut first: Value, timeout: Duration) -> io::Result<(Self, ConnectTiming)> {
        let serialize_start = Instant::now();
        let request = first.as_object_mut().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "first control request must be an object"))?;
        request.insert("token".to_owned(), Value::String(token.secret().to_owned()));
        let mut line = serde_json::to_vec(&first).map_err(io::Error::other)?;
        let bytes = line.len();
        if bytes > AUTH_LIMIT {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "first control request is too large"));
        }
        line.push(b'\n');
        let serialize_ns = duration_ns(serialize_start.elapsed());

        let connect_start = Instant::now();
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut connection = Self::new(TcpStream::connect_timeout(&address, timeout)?, timeout)?;
        let connect_ns = duration_ns(connect_start.elapsed());

        let send_start = Instant::now();
        connection.reader.get_mut().socket.write_all(&line)?;
        let send_ns = duration_ns(send_start.elapsed());

        Ok((connection, ConnectTiming { serialize_ns, connect_ns, send_ns, bytes }))
    }

    /// Authenticate an accepted peer's first request and return it with its token removed.
    /// A stalled request returns `TimedOut` as in [Self::receive].
    /// A failed check must end the connection before any request reaches the app.
    pub fn authenticate(&mut self, token: &Token) -> io::Result<Value> {
        let mut first = self.receive(AUTH_LIMIT)?.ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "peer closed before authenticating"))?;
        let supplied = first.as_object_mut().and_then(|request| request.remove("token"));
        if !supplied.as_ref().and_then(Value::as_str).is_some_and(|supplied| bool::from(supplied.as_bytes().ct_eq(token.secret().as_bytes()))) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "invalid control token"));
        }
        Ok(first)
    }

    /// Authenticate like [`Self::authenticate`], returning elapsed duration and received bytes.
    pub fn authenticate_timed(&mut self, token: &Token) -> io::Result<(Value, AuthTiming)> {
        let started = Instant::now();
        let (first, received) = self.receive_timed(AUTH_LIMIT)?;
        let mut first = first.ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "peer closed before authenticating"))?;
        let supplied = first.as_object_mut().and_then(|request| request.remove("token"));
        if !supplied.as_ref().and_then(Value::as_str).is_some_and(|supplied| bool::from(supplied.as_bytes().ct_eq(token.secret().as_bytes()))) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "invalid control token"));
        }
        Ok((first, AuthTiming { auth_ns: duration_ns(started.elapsed()), bytes: received.bytes }))
    }

    /// Send one JSON value. If writing fails, drop the connection because a partial frame may have reached the peer.
    pub fn send(&mut self, value: &Value) -> io::Result<()> {
        let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
        line.push(b'\n');
        self.reader.get_mut().socket.write_all(&line)
    }

    /// Send like [`Self::send`], returning separate serialization and socket write timings.
    pub fn send_timed(&mut self, value: &Value) -> io::Result<SendTiming> {
        let serialize_start = Instant::now();
        let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
        let bytes = line.len();
        line.push(b'\n');
        let serialize_ns = duration_ns(serialize_start.elapsed());

        let write_start = Instant::now();
        self.reader.get_mut().socket.write_all(&line)?;
        let write_ns = duration_ns(write_start.elapsed());

        Ok(SendTiming { serialize_ns, write_ns, bytes })
    }

    /// Send already serialized single-line JSON bytes followed by LF, without copying the body.
    /// The caller supplies the byte budget and must not include a line ending in `bytes`.
    /// One timeout covers the whole frame. Drop the connection on error: the peer may have
    /// received part or all of the frame.
    pub fn send_frame(&mut self, bytes: &[u8]) -> io::Result<()> {
        let deadline = self.frame_deadline()?;
        let socket = &mut self.reader.get_mut().socket;
        let result = write_frame(&mut SocketOutput { socket, deadline }, bytes);
        let restore_timeout = socket.set_write_timeout(Some(self.timeout));
        result.and(restore_timeout)
    }

    /// Check for an observed peer shutdown without waiting for another frame. The caller must
    /// own this connection exclusively: the nonblocking setting is restored before returning.
    /// Buffered or pending input means the peer has not yet been observed closed.
    pub fn peer_closed(&self) -> io::Result<bool> {
        Ok(self.pending_input()? == Some(0))
    }

    /// Invalidate a single-request exchange on shutdown or any unexpected trailing input.
    /// This includes bytes already buffered during authentication and bytes still in the socket;
    /// callers supporting multiple frames should use `peer_closed` instead.
    pub fn peer_closed_or_pending_input(&self) -> io::Result<bool> {
        Ok(self.pending_input()?.is_some())
    }

    /// Probe without consuming data: None means no observed input, zero means shutdown, and
    /// a positive count means buffered or socket input. Restore blocking I/O before returning.
    fn pending_input(&self) -> io::Result<Option<usize>> {
        if !self.reader.buffer().is_empty() {
            return Ok(Some(self.reader.buffer().len()));
        }
        let socket = &self.reader.get_ref().socket;
        socket.set_nonblocking(true)?;
        let result = socket.peek(&mut [0]);
        socket.set_nonblocking(false)?;
        match result {
            Ok(count) => Ok(Some(count)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Read one JSON value within the configured timeout or return `None` when the peer closes.
    /// A stalled frame returns `io::ErrorKind::TimedOut` on every platform.
    /// Drop the connection on error because some of the frame may already have been consumed.
    pub fn receive(&mut self, limit: usize) -> io::Result<Option<Value>> {
        self.reader.get_mut().deadline = self.frame_deadline()?;
        // Close on oversized socket input. Stdio can drain a line to recover, but a socket
        // peer could keep sending indefinitely.
        let mut bounded = (&mut self.reader).take(limit.saturating_add(1) as u64);
        match read_frame(&mut bounded, limit)? {
            Some(Frame::Message(bytes)) => serde_json::from_slice(&bytes).map(Some).map_err(io::Error::other),
            Some(Frame::Oversized) => Err(io::Error::new(io::ErrorKind::InvalidData, "control frame is too large")),
            None => Ok(None),
        }
    }

    /// Read like [`Self::receive`], returning separate read and JSON decode timings plus byte count.
    pub fn receive_timed(&mut self, limit: usize) -> io::Result<(Option<Value>, ReceiveTiming)> {
        self.reader.get_mut().deadline = self.frame_deadline()?;
        let read_start = Instant::now();
        let mut bounded = (&mut self.reader).take(limit.saturating_add(1) as u64);
        let frame = read_frame(&mut bounded, limit)?;
        let read_ns = duration_ns(read_start.elapsed());
        match frame {
            Some(Frame::Message(bytes)) => {
                let len = bytes.len();
                let parse_start = Instant::now();
                let value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                let parse_ns = duration_ns(parse_start.elapsed());
                Ok((Some(value), ReceiveTiming { read_ns, parse_ns, bytes: len }))
            }
            Some(Frame::Oversized) => Err(io::Error::new(io::ErrorKind::InvalidData, "control frame is too large")),
            None => Ok((None, ReceiveTiming { read_ns, parse_ns: 0, bytes: 0 })),
        }
    }

    /// Read exactly `content_bytes` of single-line JSON followed by one LF (not CRLF).
    /// The caller must supply a trusted `limit` for the byte count, excluding the LF. A count
    /// over that limit is rejected before allocation or reading. Early EOF is `UnexpectedEof`;
    /// a wrong terminator, line ending inside the body, or invalid JSON is `InvalidData`.
    /// Socket reads for the body and LF share one deadline. Following bytes remain available
    /// to the connection. Drop it on error because it may have consumed part of the frame.
    pub fn receive_exact(&mut self, content_bytes: usize, limit: usize) -> io::Result<Value> {
        self.reader.get_mut().deadline = self.frame_deadline()?;
        read_exact_json(&mut self.reader, content_bytes, limit)
    }

    /// Read like [`Self::receive_exact`], returning read and parse timings plus payload bytes.
    pub fn receive_exact_timed(&mut self, content_bytes: usize, limit: usize) -> io::Result<(Value, ReceiveTiming)> {
        self.reader.get_mut().deadline = self.frame_deadline()?;
        read_exact_json_timed(&mut self.reader, content_bytes, limit)
    }

    /// Start a fresh absolute deadline for one I/O stage.
    fn frame_deadline(&self) -> io::Result<Instant> {
        Instant::now().checked_add(self.timeout).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "control timeout is too large"))
    }

    /// Apply the socket write timeout and create the reader used for per-frame deadlines.
    fn new(socket: TcpStream, timeout: Duration) -> io::Result<Self> {
        socket.set_write_timeout(Some(timeout))?;
        Ok(Self { reader: BufReader::new(SocketInput { socket, deadline: Instant::now() }), timeout })
    }
}

/// Validate the declaration before reading, and consume at most its body and one delimiter.
/// Reject embedded line endings during the read rather than waiting for the full declaration.
fn read_exact_json(input: &mut impl BufRead, content_bytes: usize, limit: usize) -> io::Result<Value> {
    let body = read_exact_body(input, content_bytes, limit)?;
    serde_json::from_slice(&body).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Like [`read_exact_json`], returning separate read and parse timings.
fn read_exact_json_timed(input: &mut impl BufRead, content_bytes: usize, limit: usize) -> io::Result<(Value, ReceiveTiming)> {
    let read_start = Instant::now();
    let body = read_exact_body(input, content_bytes, limit)?;
    let read_ns = duration_ns(read_start.elapsed());
    let parse_start = Instant::now();
    let value = serde_json::from_slice(&body).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let parse_ns = duration_ns(parse_start.elapsed());
    Ok((value, ReceiveTiming { read_ns, parse_ns, bytes: content_bytes }))
}

/// Read the validated single-line body and its trailing LF.
fn read_exact_body(input: &mut impl BufRead, content_bytes: usize, limit: usize) -> io::Result<Vec<u8>> {
    if content_bytes > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "declared control frame is too large"));
    }
    let mut body = Vec::new();
    body.try_reserve_exact(content_bytes).map_err(|_| io::ErrorKind::OutOfMemory)?;
    while body.len() < content_bytes {
        let chunk = input.fill_buf()?;
        if chunk.is_empty() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "peer closed before completing the control body"));
        }
        let count = chunk.len().min(content_bytes - body.len());
        let part = &chunk[..count];
        if part.iter().any(|byte| matches!(byte, b'\r' | b'\n')) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line ending inside the declared control body"));
        }
        body.extend_from_slice(part);
        input.consume(count);
    }
    let mut delimiter = [0];
    input.read_exact(&mut delimiter)?;
    if delimiter != *b"\n" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "declared control body must be followed by LF"));
    }
    Ok(body)
}

/// Return the remaining I/O budget, or `TimedOut` rather than setting a zero socket timeout.
fn remaining_frame_time(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() { Err(io::ErrorKind::TimedOut.into()) } else { Ok(remaining) }
}

/// Normalize socket timeout errors from platforms that report `WouldBlock` for blocking I/O.
fn normalize_timeout<T>(result: io::Result<T>) -> io::Result<T> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(io::ErrorKind::TimedOut.into()),
        result => result,
    }
}

struct SocketInput {
    socket: TcpStream,
    deadline: Instant,
}

impl Read for SocketInput {
    /// Use the remaining frame budget for each socket read so partial input cannot renew it.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(remaining_frame_time(self.deadline)?))?;
        normalize_timeout(self.socket.read(buffer))
    }
}

struct SocketOutput<'a> {
    socket: &'a mut TcpStream,
    deadline: Instant,
}

impl Write for SocketOutput<'_> {
    /// Use the same deadline for partial writes and the final LF.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(remaining_frame_time(self.deadline)?))?;
        normalize_timeout(self.socket.write(buffer))
    }

    /// The socket has no userspace output buffer to flush.
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

#[cfg(test)]
mod tests;
