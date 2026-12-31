//! Shared stack exchange queries. Import adoption remains an ordinary setup Apply.

use super::{export, read::import};
use crate::{BOARD, Command, CommandError, EXPECTED_REVISION, Param, ParamKind, Session};
use serde_json::{Value, json};
use std::io::{self, Write};

/// Export the current uniform stack without changing the project or preview authority.
pub const EXPORT_STACKUP_IPC2581: &str = "pcb.export_stackup_ipc2581";
/// Review a revision B/C stack through the session's ordinary setup preview capability.
pub const PREVIEW_STACKUP_IPC2581: &str = "pcb.preview_stackup_ipc2581";
const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;

pub(crate) const COMMANDS: [Command; 2] = [
    Command {
        id: EXPORT_STACKUP_IPC2581,
        title: "Export IPC-2581 Stackup",
        summary: "Export a uniform stack as IPC-2581 revision C. Report unmapped fields and reject unknown required dimensions.",
        params: &[
            BOARD,
            Param {
                required: true,
                name: "timestamp",
                summary: "Caller-supplied creation time in YYYY-MM-DDTHH:MM:SSZ",
                kind: ParamKind::UtcTimestamp,
            },
            Param { required: false, ..EXPECTED_REVISION },
        ],
    },
    Command {
        id: PREVIEW_STACKUP_IPC2581,
        title: "Preview IPC-2581 Stackup",
        summary: "Preview a uniform IPC-2581 revision B or C stack. Return a normalized setup, warnings, reported properties and an Apply token without editing the board.",
        params: &[
            BOARD,
            Param {
                required: true,
                name: "xml",
                summary: "IPC-2581 XML text, at most 16 MiB; no file paths or external entities",
                kind: ParamKind::Ipc2581Xml,
            },
            Param {
                required: false,
                name: "stackup",
                summary: "Exact stackup name when the document contains more than one",
                kind: ParamKind::StackupName,
            },
            Param {
                required: false,
                name: "resolve_existing_footprints",
                summary: "Consent reviewed by ordinary setup Apply",
                kind: ParamKind::ResolveExistingFootprints,
            },
            EXPECTED_REVISION,
        ],
    },
];

impl Session {
    /// Produce an exchange response through catalog, board and revision validation. Queries do
    /// not edit history. Failed imports or oversized combined responses retain prior authority.
    pub(crate) fn stackup_exchange(&mut self, id: &str, params: &Value) -> Result<Value, CommandError> {
        if id == PREVIEW_STACKUP_IPC2581 {
            return self.preview_stackup_ipc2581_with_reply_check(params, |_| Ok(()));
        }
        self.validate_project_command(id, params)?;
        if params.get("expected_revision").is_some() {
            self.check_revision(params)?;
        }
        let setup = self.open_project()?.board_setup().ok_or_else(|| CommandError::Unavailable("initialize board setup first".into()))?;
        let timestamp = params["timestamp"].as_str().ok_or_else(|| invalid("IPC-2581 export requires a timestamp string"))?;
        Ok(json!({"revision":self.revision(),"ipc2581":export(setup, timestamp)?}))
    }

    /// Review an IPC stack while allowing a live transport to check its complete reply and
    /// authorize publication before replacing the session's current setup preview. A rejected
    /// reply or refused authorization leaves prior authority intact.
    /// Hosts may call this directly, so it applies the session's command scope itself, before
    /// reading any parameter.
    pub fn preview_stackup_ipc2581_with_reply_check<E: From<CommandError>>(
        &mut self,
        params: &Value,
        check_reply: impl FnOnce(&Value) -> Result<(), E>,
    ) -> Result<Value, E> {
        self.authorize_command(PREVIEW_STACKUP_IPC2581)?;
        self.refuse_stale(PREVIEW_STACKUP_IPC2581, params)?;
        self.validate_project_command(PREVIEW_STACKUP_IPC2581, params)?;
        self.check_revision(params)?;
        let setup = self.open_project()?.board_setup().ok_or_else(|| CommandError::Unavailable("initialize board setup first".into()))?;
        let xml = params["xml"].as_str().ok_or_else(|| invalid("IPC-2581 preview requires XML text"))?;
        let (imported, pruned) = import(setup, xml, params.get("stackup").and_then(Value::as_str))?;
        let mut result = json!({"revision":self.revision(),"setup":imported.setup,"warnings":imported.warnings,"reported_properties":imported.reported_properties});
        let mut request = json!({"setup":result["setup"],"expected_revision":self.revision()});
        for field in ["board", "resolve_existing_footprints"] {
            if let Some(value) = params.get(field) {
                request[field] = value.clone();
            }
        }
        bounded(&result)?;
        let preview = self.prepare_board_setup_preview(&request, Some(pruned))?;
        result["board_setup_preview"] = json!(preview.report);
        bounded(&result)?;
        check_reply(&result)?;
        self.setup_preview = Some(preview);
        Ok(result)
    }
}

/// Count escaped JSON bytes without allocating another encoded response buffer.
fn bounded(value: &Value) -> Result<(), CommandError> {
    serde_json::to_writer(ReplySize(MAX_REPLY_BYTES), value)
        .map_err(|_| CommandError::Unavailable("IPC-2581 review exceeds the response byte budget".into()))
}

struct ReplySize(usize);
impl Write for ReplySize {
    /// Refuse before the counter can overflow; a failed write changes no session authority.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.0 {
            return Err(io::Error::other("response budget exhausted"));
        }
        self.0 -= bytes.len();
        Ok(bytes.len())
    }
    /// Counting has no buffered or external state.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Invalid transport fields never echo file contents or paths in diagnostics.
fn invalid(message: &str) -> CommandError {
    CommandError::InvalidParams(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Escaping and JSON delimiters count toward the exact serialized response limit.
    #[test]
    fn serialized_reply_budget_has_an_exact_boundary() {
        let mut text = "\"".repeat((MAX_REPLY_BYTES - 2) / 2);
        let last_good = json!(&text);
        assert_eq!(serde_json::to_vec(&last_good).unwrap().len(), MAX_REPLY_BYTES);
        assert!(bounded(&last_good).is_ok());
        text.push('a');
        let first_bad = json!(text);
        assert_eq!(serde_json::to_vec(&first_bad).unwrap().len(), MAX_REPLY_BYTES + 1);
        assert!(matches!(bounded(&first_bad), Err(CommandError::Unavailable(message)) if message.contains("response byte budget")));
    }
}
