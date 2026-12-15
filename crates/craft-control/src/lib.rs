//! Bounded line framing and authenticated local transport for Craft applications.

use std::io::{self, BufRead, Write};

#[cfg(not(target_arch = "wasm32"))]
pub mod loopback;

/// The result of reading one newline-delimited frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// The original bytes, without the terminating newline.
    Message(Vec<u8>),
    /// The frame exceeded the caller's limit. The reader is positioned at the next frame.
    Oversized,
}

/// One newline-delimited frame together with the instant its first bytes arrived and the wire
/// byte count excluding the terminating newline.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct TimedFrame {
    /// The decoded frame, or [`Frame::Oversized`] when it exceeded the caller's byte limit.
    pub frame: Frame,
    /// Monotonic instant captured right after the first non-empty chunk arrived, excluding idle
    /// wait before the request began.
    pub started_at: std::time::Instant,
    /// System-clock time read together with `started_at`, so a timing record's wall-clock start
    /// is the frame's arrival rather than a later sample less elapsed time.
    pub started_wall: std::time::SystemTime,
    /// Payload bytes in the frame, excluding its terminating newline.
    pub payload_bytes: usize,
}

/// Read one frame, buffering at most `limit` bytes. Drain oversized frames so a stdio
/// server can reject the request and continue. A final line at EOF may omit its newline.
pub fn read_frame(input: &mut impl BufRead, limit: usize) -> io::Result<Option<Frame>> {
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let chunk = input.fill_buf()?;
        if chunk.is_empty() {
            return if oversized { Ok(Some(Frame::Oversized)) } else { Ok((!line.is_empty()).then_some(Frame::Message(line))) };
        }
        let newline = chunk.iter().position(|&byte| byte == b'\n');
        let content_len = newline.unwrap_or(chunk.len());
        if !oversized {
            oversized = line.len().saturating_add(content_len) > limit;
            if oversized {
                line.clear();
            } else {
                line.extend_from_slice(&chunk[..content_len]);
            }
        }
        input.consume(content_len + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(Some(if oversized { Frame::Oversized } else { Frame::Message(line) }));
        }
    }
}

/// Read one frame like [`read_frame`], capturing when its first bytes arrive and how many
/// payload bytes were read (excluding the terminating newline).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_frame_timed(input: &mut impl BufRead, limit: usize) -> io::Result<Option<TimedFrame>> {
    let mut line = Vec::new();
    let mut oversized = false;
    let mut started_at = None;
    let mut payload_bytes: usize = 0;
    loop {
        let chunk = input.fill_buf()?;
        if chunk.is_empty() {
            let Some((started_at, started_wall)) = started_at else {
                return Ok(None);
            };
            let frame = if oversized {
                Frame::Oversized
            } else if line.is_empty() {
                return Ok(None);
            } else {
                Frame::Message(line)
            };
            return Ok(Some(TimedFrame { frame, started_at, started_wall, payload_bytes }));
        }
        let (start, start_wall) = *started_at.get_or_insert_with(|| (std::time::Instant::now(), std::time::SystemTime::now()));
        let newline = chunk.iter().position(|&byte| byte == b'\n');
        let content_len = newline.unwrap_or(chunk.len());
        payload_bytes = payload_bytes.saturating_add(content_len);
        if !oversized {
            oversized = line.len().saturating_add(content_len) > limit;
            if oversized {
                line.clear();
            } else {
                line.extend_from_slice(&chunk[..content_len]);
            }
        }
        input.consume(content_len + usize::from(newline.is_some()));
        if newline.is_some() {
            let frame = if oversized { Frame::Oversized } else { Frame::Message(line) };
            return Ok(Some(TimedFrame { frame, started_at: start, started_wall: start_wall, payload_bytes }));
        }
    }
}

/// Write a frame and flush it so a request or reply can reach a waiting peer.
pub fn write_frame(output: &mut impl Write, message: &[u8]) -> io::Result<()> {
    output.write_all(message)?;
    output.write_all(b"\n")?;
    output.flush()
}
