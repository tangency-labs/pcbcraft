use super::*;
use std::io::Cursor;

use serde_json::json;

/// The exact count is in bytes, escaping is allowed, and probing the next frame loses no input.
#[test]
fn exact_body_preserves_buffered_following_frame() -> io::Result<()> {
    let body = r#"{"text":"µ\n"}"#;
    let frames = format!("{body}\n{{}}\n");
    // The delimiter and part of the following frame land in one refill.
    let mut input = BufReader::with_capacity(5, Cursor::new(frames.as_bytes()));
    assert_eq!(read_exact_json(&mut input, body.len(), body.len())?, json!({"text": "µ\n"}));
    assert!(!input.buffer().is_empty());
    assert_eq!(read_frame(&mut input, 2)?, Some(Frame::Message(b"{}".to_vec())));
    Ok(())
}

/// Oversized and unallocatable declarations return errors before reading input.
#[test]
fn exact_body_checks_limit_before_touching_input() {
    let mut input = Cursor::new(b"{}\n");
    let error = read_exact_json(&mut input, usize::MAX, 2).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let error = read_exact_json(&mut input, usize::MAX, usize::MAX).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
    assert_eq!(input.position(), 0);
}

/// Reject incomplete reads, the wrong delimiter, in-body line endings, and invalid JSON.
#[test]
fn exact_body_requires_single_line_json_and_final_lf() {
    use io::ErrorKind::{InvalidData, UnexpectedEof};

    for (bytes, declared, expected) in [
        (&b""[..], 2, UnexpectedEof),
        (b"{", 2, UnexpectedEof),
        (b"{}", 2, UnexpectedEof),
        (b"{}\r\n", 2, InvalidData),
        (b"{}\r\n", 3, InvalidData),
        (b"{}\n \n", 4, InvalidData),
        (b"{} \n", 2, InvalidData),
        (b"{!\n", 2, InvalidData),
        (b"\n", 0, InvalidData),
    ] {
        assert_eq!(read_exact_json(&mut Cursor::new(bytes), declared, 4).unwrap_err().kind(), expected, "{bytes:?} at {declared}");
    }
}

/// The legacy line reader still drains oversized stdio input and accepts CRLF and EOF.
#[test]
fn legacy_line_reader_keeps_stdio_recovery() -> io::Result<()> {
    let mut input = Cursor::new(b"1234\n{}\r\n{}");
    assert_eq!(read_frame(&mut input, 3)?, Some(Frame::Oversized));
    for expected in [&b"{}\r"[..], b"{}"] {
        assert_eq!(read_frame(&mut input, 3)?, Some(Frame::Message(expected.to_vec())));
    }
    assert_eq!(read_frame(&mut input, 3)?, None);
    Ok(())
}

/// Strict body framing coexists with the authenticated request and legacy JSON replies.
#[test]
fn pre_serialized_frame_exchanges_after_legacy_auth() -> io::Result<()> {
    let timeout = Duration::from_secs(2);
    let token = Token::generate()?;
    let listener = Listener::bind(0)?;
    let mut client = Connection::connect(listener.port()?, &token, json!({"id": 1}), timeout)?;
    let mut server = listener.accept(timeout)?;
    assert_eq!(server.authenticate(&token)?, json!({"id": 1}));

    let body = br#"{"id":2}"#;
    client.send_frame(body)?;
    client.send(&json!({"id": 3}))?;
    assert_eq!(server.receive_exact(body.len(), body.len())?, json!({"id": 2}));
    assert_eq!(server.receive(64)?, Some(json!({"id": 3})));
    Ok(())
}

/// A socket I/O stage that has already spent its budget does not perform another operation.
#[test]
fn socket_adapters_respect_expired_deadline() -> io::Result<()> {
    let listener = Listener::bind(0)?;
    let _peer = TcpStream::connect((Ipv4Addr::LOCALHOST, listener.port()?))?;
    let AcceptedPeer(mut socket) = listener.accept_peer()?;
    let deadline = Instant::now();
    assert_eq!(SocketOutput { socket: &mut socket, deadline }.write(b"\n").unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(SocketInput { socket, deadline }.read(&mut [0]).unwrap_err().kind(), io::ErrorKind::TimedOut);
    Ok(())
}

/// An oversized first request is refused before connecting, with its size and the limit in
/// the error so a caller can split the work.
#[test]
fn oversized_first_request_names_its_size_and_the_limit() -> io::Result<()> {
    let token = Token::generate()?;
    let request = json!({"id": 1, "params": "x".repeat(AUTH_LIMIT)});
    let size = serde_json::to_vec(&json!({"id": 1, "params": "x".repeat(AUTH_LIMIT), "token": token.secret()}))?.len();
    let Err(error) = Connection::connect(0, &token, request, Duration::from_secs(2)) else {
        panic!("an oversized first request must be refused");
    };
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        format!("first control request is {size} bytes, over the {AUTH_LIMIT}-byte limit; split the work into smaller requests")
    );
    Ok(())
}
