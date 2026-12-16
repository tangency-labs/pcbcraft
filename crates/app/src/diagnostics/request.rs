//! Correlate authenticated socket and editor activity without logging wire payloads.
use super::{AtomicU64, DEBUG, INFO, Instant, Ordering, TRACE, WARN, event};
use pcbcraft_engine::error_codes::ErrorCode;
use serde_json::Value;

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Resolve names through the published catalogs. An arbitrary string in the command
/// field (even a plausible identifier) is never safe to copy into a diagnostic.
fn name(body: &Value) -> &'static str {
    match body["method"].as_str() {
        Some("engine.execute") => {
            let id = body["params"]["command"].as_str().unwrap_or_default();
            if let Some(c) = pcbcraft_engine::command(id) {
                return c.id;
            }
            static WINDOW: std::sync::LazyLock<std::collections::HashSet<String>> = std::sync::LazyLock::new(|| {
                crate::live_editor::described_window_commands().iter().filter_map(|v| v["id"].as_str().map(str::to_owned)).collect()
            });
            WINDOW.get(id).map_or("unknown", String::as_str)
        }
        Some("engine.commands") => "engine.commands",
        Some("project.inspect") => "project.inspect",
        Some("project.resolve_counterparts") => "project.resolve_counterparts",
        Some("project.cross_probe") => "project.cross_probe",
        Some("editor.inspect") => "editor.inspect",
        _ => "unknown",
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RequestTrace {
    id: u64,
    command: &'static str,
    queued: Instant,
}

impl Default for RequestTrace {
    fn default() -> Self {
        Self { id: NEXT.fetch_add(1, Ordering::Relaxed), command: "unknown", queued: Instant::now() }
    }
}

impl RequestTrace {
    pub(crate) fn new(body: &Value) -> Self {
        let trace = Self { command: name(body), ..Self::default() };
        trace.record(INFO, "received");
        trace
    }

    fn record(self, level: usize, stage: &'static str) {
        event(level, format_args!("mcp.{stage} request={} command={} elapsed_ms={}", self.id, self.command, self.queued.elapsed().as_millis()));
    }

    pub(crate) fn taken(self) {
        event(INFO, format_args!("mcp.dispatch request={} command={} ui_wait_us={}", self.id, self.command, self.queued.elapsed().as_micros()));
    }

    /// Connect a synchronous editor result to the new revision or asynchronous file job.
    pub(crate) fn completed(self, app: &crate::PcbApp, success: bool) {
        match self.command {
            "project.rename" => super::rename(self.id, app.session.revision(), success),
            "file.save" | "file.save_as" | "file.archive_folder" if success => {
                if let Some(op) = app.files.pending_save() {
                    event(INFO, format_args!("mcp.save request={} operation={op} outcome=pending", self.id));
                }
            }
            _ => {}
        }
        self.record(TRACE, "dispatch_end");
    }

    /// Drop all error details, including codes outside the published vocabulary.
    pub(crate) fn result(self, response: &Value) {
        if response.get("error").is_some() {
            let code = response["code"].as_str().and_then(ErrorCode::parse).map_or("unknown", ErrorCode::as_str);
            event(WARN, format_args!("mcp.failed request={} command={} code={code}", self.id, self.command));
        } else {
            self.record(DEBUG, "answered");
        }
    }

    /// Distinguish a failed socket write from a delivered command failure.
    pub(crate) fn sent(self, success: bool) {
        if success {
            self.record(INFO, "reply");
        } else {
            self.disconnected();
        }
    }

    /// Record a cancellation the socket can no longer relay after timeout or disconnect.
    pub(crate) fn cancelled(self) {
        self.record(WARN, "cancelled outcome=cancelled");
    }

    pub(crate) fn disconnected(self) {
        self.record(WARN, "disconnected outcome=unknown");
    }
    pub(crate) fn timeout(self) {
        self.record(WARN, "timeout outcome=unknown");
    }
}
