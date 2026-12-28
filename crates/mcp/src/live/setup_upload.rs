//! Native-only transport for complete Board Setup and reusable block insertion requests. The editor still sees one
//! ordinary engine request, with no change to command API versions or project semantics.
use craft_control::loopback::{AUTH_LIMIT, Connection};
use pcbcraft_engine::{PREVIEW_BOARD_SETUP, SET_BOARD_SETUP, clipboard::blocks::INSERT, error_codes::ErrorCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Instant;

use crate::{Failure, timing::elapsed_ns};

use super::VERSIONED_EXECUTE;

const METHOD: &str = "transport.board_setup_v1";
const READY: &str = "board_setup_v1";
const ACK_LIMIT: usize = 1024;

/// JSON bytes excluding LF, matching the existing MCP stdio limit. This is not a bound on
/// decoded heap use; the native endpoint reserves one upload through editor completion.
pub const MAX_BODY_BYTES: usize = 16 << 20;

/// A small, already authenticated request to reserve exactly one body.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Upload {
    command: String,
    bytes: usize,
}

impl Upload {
    /// Admit only complete setup commands and single-block insertions ahead of body allocation.
    /// A non-upload remains on the unmodified single-frame path.
    pub fn from_header(header: &mut Value) -> Result<Option<Self>, Failure> {
        if header["method"] != METHOD {
            return Ok(None);
        }
        if header.as_object().is_none_or(|object| object.len() != 2) {
            return Err(invalid_header());
        }
        let upload: Self = serde_json::from_value(header["params"].take()).map_err(|_| invalid_header())?;
        if !uploadable(&upload.command) || upload.bytes == 0 {
            return Err(invalid_header());
        }
        if upload.bytes > MAX_BODY_BYTES {
            return Err(over_cap());
        }
        Ok(Some(upload))
    }

    /// Authorize transfer, not execution, then decode exactly the declared JSON frame. The
    /// second frame cannot substitute another command. Setup still requires compact replies;
    /// block insertion checks the complete candidate reply size before publication.
    pub fn receive(self, peer: &mut Connection) -> Result<Value, Failure> {
        peer.send(&json!({"upload": READY})).map_err(|_| invalid_body())?;
        let body = peer.receive_exact(self.bytes, MAX_BODY_BYTES).map_err(|_| invalid_body())?;
        if command(&body) != Some(self.command.as_str())
            || (self.command != INSERT && body["params"]["inspect"] != false)
            || body.get("token").is_some()
        {
            return Err(invalid_body());
        }
        Ok(body)
    }

    /// The declared body size in bytes, excluding its LF, for live timing records.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Select the upload path only if the serialized legacy request with credential would not fit.
/// `secret_len` counts ASCII hexadecimal bytes, including the actual credential length.
pub(super) fn payload(body: &Value, secret_len: usize) -> Result<Option<(Value, Vec<u8>)>, Failure> {
    let Some(command) = command(body) else { return Ok(None) };
    let bytes = serde_json::to_vec(body).map_err(|_| invalid_body())?;
    if bytes.len().saturating_add(b",\"token\":\"\"".len()).saturating_add(secret_len) <= AUTH_LIMIT {
        return Ok(None);
    }
    if command != INSERT && body["params"]["inspect"] != false {
        return Err(Failure::new(
            ErrorCode::InvalidRequest,
            "A large Board Setup request requires `inspect: false`; inspect the project separately.",
        ));
    }
    if bytes.len() > MAX_BODY_BYTES {
        return Err(over_cap());
    }
    let header = json!({"method":METHOD,"params":{"command":command,"bytes":bytes.len()}});
    Ok(Some((header, bytes)))
}

/// Ask for inline editor timing inside the upload body, never in the header: older editors
/// refuse a header with any member beyond `method` and `params`, but ignore an unknown body
/// member. The flag is added only while the body stays within [`MAX_BODY_BYTES`], and the
/// header's declared byte count follows the body. `payload` already chose the upload path and
/// its refusals from the unflagged request, so this never changes which requests succeed.
pub(super) fn with_timing_flag(header: &mut Value, mut bytes: Vec<u8>) -> Vec<u8> {
    let flag = format!(",\"{}\":true}}", crate::timing::WIRE_TIMING_KEY);
    let fits = bytes.len().saturating_sub(1).saturating_add(flag.len()) <= MAX_BODY_BYTES;
    // `payload` serialized a non-empty object, so the body ends with its closing brace.
    if fits && bytes.len() > 2 && bytes.last() == Some(&b'}') {
        bytes.pop();
        bytes.extend_from_slice(flag.as_bytes());
        header["params"]["bytes"] = bytes.len().into();
    }
    bytes
}

/// Wait for the explicit reservation before sending a body. Never retry with another method:
/// an old editor's unknown-method reply is safe and requires an upgrade, not replay of Apply.
pub(super) fn send_body(peer: &mut Connection, bytes: &[u8]) -> Result<(), Failure> {
    let answer = peer.receive(ACK_LIMIT).map_err(|_| missing_ack())?.ok_or_else(missing_ack)?;
    if answer == json!({"upload":READY}) {
        return peer.send_frame(bytes).map_err(|_| {
            Failure::new(ErrorCode::ConnectionFailed, "Could not finish sending the upload. Inspect the project before retrying an edit.")
        });
    }
    if let Some(error) = answer["error"].as_str() {
        if error == format!("Unknown live control method `{METHOD}`") {
            return Err(Failure::new(ErrorCode::Unavailable, "The editor does not support expanded uploads. Update the editor or use headless MCP."));
        }
        return Err(Failure::from_reply(&answer, error));
    }
    Err(missing_ack())
}

/// Like [`send_body`], returning `(ack_wait_ns, send_ns)` for live timing records.
pub(super) fn send_body_timed(peer: &mut Connection, bytes: &[u8]) -> Result<(u64, u64), Failure> {
    let ack_start = Instant::now();
    let answer = peer.receive(ACK_LIMIT).map_err(|_| missing_ack())?.ok_or_else(missing_ack)?;
    let ack_wait_ns = elapsed_ns(ack_start);
    if answer == json!({"upload":READY}) {
        let send_start = Instant::now();
        peer.send_frame(bytes).map_err(|_| {
            Failure::new(ErrorCode::ConnectionFailed, "Could not finish sending the upload. Inspect the project before retrying an edit.")
        })?;
        return Ok((ack_wait_ns, elapsed_ns(send_start)));
    }
    if let Some(error) = answer["error"].as_str() {
        if error == format!("Unknown live control method `{METHOD}`") {
            return Err(Failure::new(ErrorCode::Unavailable, "The editor does not support expanded uploads. Update the editor or use headless MCP."));
        }
        return Err(Failure::from_reply(&answer, error));
    }
    Err(missing_ack())
}

/// Match an exact native execute method and its allowlisted engine command.
fn command(body: &Value) -> Option<&str> {
    matches!(body["method"].as_str()?, "engine.execute" | VERSIONED_EXECUTE)
        .then(|| body["params"]["command"].as_str())
        .flatten()
        .filter(|id| uploadable(id))
}

/// Keep client selection and server header and body admission on one allowlist.
fn uploadable(command: &str) -> bool {
    matches!(command, PREVIEW_BOARD_SETUP | SET_BOARD_SETUP | INSERT)
}

fn invalid_header() -> Failure {
    Failure::new(ErrorCode::InvalidRequest, "Invalid Board Setup or block upload request")
}

fn invalid_body() -> Failure {
    Failure::new(ErrorCode::InvalidRequest, "The upload did not supply the declared Board Setup or block request")
}

fn over_cap() -> Failure {
    Failure::new(ErrorCode::CapExceeded, "The request exceeds the 16 MiB live request limit")
}

fn missing_ack() -> Failure {
    Failure::new(ErrorCode::NoReply, "The editor did not acknowledge the upload; no body was sent")
}
