//! Engine side of a Craft command run (see `docs/RFC/plugin-host.md`, sections 3–5).
//!
//! Only capture, design-token reads and adoption need the live session. Guest commands and the
//! caller's event sink all run without holding the live lock. No runtime is needed here.

use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub use craft_plugin::PluginHost;
use craft_plugin::{CommandSchema, DesignToken, Effect, FileGrant, HostError, LogLevel, Result, RunUsage};
use serde_json::{Value, json};
use web_time::Instant;

use crate::{PLACE_SYMBOL, Project, Session, annotation, command, is_read_command, schematic::sheet_inspect::INSPECT_SHEET};

/// Review additions for effects outside the open project, not just session scope.
/// In particular, an editable session could replace the entire project or load a library.
const COMMANDS: &[&str] = &[INSPECT_SHEET, "project.rename", PLACE_SYMBOL, annotation::PREVIEW, annotation::APPLY];

/// Notifications delivered synchronously to the caller, not stored in the project.
#[derive(Debug, PartialEq)]
pub enum Event<'a> {
    Log(LogLevel, &'a str),
    Progress(f32, &'a str),
}

/// Disjoint host phases for the caller's MCP phase record, including failed attempts.
/// The engine cannot depend on MCP. Guest time is reported separately in `usage`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunReport {
    pub begin: Duration,
    pub commands: Duration,
    pub commit: Duration,
    pub usage: Option<RunUsage>,
}

/// One invocation's connection to an open electronics session. The caller supplies
/// the approved package hash, never a value taken from command arguments.
pub struct SessionHost {
    live: Arc<Mutex<Session>>,
    package_hash: String,
    cancelled: Arc<AtomicBool>,
    sink: Box<dyn FnMut(Event<'_>) + Send>,
    transaction: Option<Transaction>,
    report: RunReport,
}

struct Transaction {
    base: Arc<Project>,
    revision: u64,
    generation: u64,
    catalog_identity: Arc<()>,
    scratch: Session,
    poisoned: bool,
}

/// The `actual` document id of a stale adoption whose live project was closed.
const CLOSED: &str = "closed";

fn refused(reason: &str) -> HostError {
    HostError::CommandFailed { command: "plugin.run".into(), reason: reason.into() }
}

fn token(session: &Session) -> Option<DesignToken> {
    Some(DesignToken {
        document_id: format!("{}:{}", session.project()?.id(), session.history_root_revision()),
        revision: session.revision().to_string(),
    })
}

impl Transaction {
    fn capture(live: &Session) -> Result<Self> {
        // A temporary sheet projection is missing the outer transaction's final
        // reconciliation. Never treat it as the canonical open project.
        if live.defer_net_reconciliation {
            return Err(refused("cannot start a plugin on an isolated sheet"));
        }
        let base = live.snapshot().ok_or_else(|| refused("open a project first"))?;
        let scratch = Session {
            scope: live.scope(),
            project: Some(base.clone()),
            revision: live.revision(),
            history_root_revision: live.history_root_revision(),
            ..Session::empty_with_libraries(live.libraries.clone())
        };
        Ok(Self {
            base,
            revision: live.revision(),
            generation: live.libraries.generation(),
            catalog_identity: live.libraries.cache_identity(),
            scratch,
            poisoned: false,
        })
    }

    fn execute(&mut self, name: &str, args: &Value) -> Result<Value> {
        if self.poisoned {
            return Err(refused("an earlier command failed"));
        }
        if !COMMANDS.contains(&name) {
            return Err(HostError::PermissionDenied { permission: format!("command {name} is not exposed to plugins") });
        }
        self.scratch
            .execute(name, args)
            .map_err(|error| HostError::CommandFailed { command: name.into(), reason: format!("{}: {error}", error.code()) })
    }

    fn adopt(&self, live: &mut Session, package_hash: &str) -> Result<()> {
        if self.poisoned {
            return Err(refused("a command failed"));
        }
        let candidate = self.scratch.snapshot().ok_or_else(|| refused("missing candidate"))?;
        if !candidate.same_document(&self.base) {
            return Err(refused("a plugin cannot replace the open project"));
        }
        if self.scratch.revision() == self.revision {
            return Ok(());
        }

        // A metadata-only save can swap snapshots without advancing the revision.
        // Independent catalogs can have equal generations; Arc<()> equality is not identity.
        if live.revision() != self.revision
            || !live.project.as_ref().is_some_and(|current| Arc::ptr_eq(current, &self.base))
            || live.libraries.generation() != self.generation
            || !Arc::ptr_eq(&live.libraries.cache_identity(), &self.catalog_identity)
        {
            let expected = DesignToken {
                document_id: format!("{}:{}", self.base.id(), self.scratch.history_root_revision()),
                revision: self.revision.to_string(),
            };
            // A closed project is stale too. Token parts must be non-empty, and "closed"
            // cannot equal a `<project id>:<root revision>` document id.
            let actual = token(live).unwrap_or_else(|| DesignToken { document_id: CLOSED.into(), revision: live.revision().to_string() });
            return Err(HostError::StaleRevision { expected, actual });
        }
        // Keep the adopted revision at least as high as any revision the plugin observed
        // in the scratch session so a later live edit never reuses an observed number.
        let floor = candidate.highest_id().max(self.scratch.revision());
        live.publish_change_checked(candidate, floor, |_| Ok::<_, HostError>(()))?;
        live.report_committed("plugin.run", &json!({"package_hash":package_hash}));
        Ok(())
    }
}

impl SessionHost {
    pub fn new(
        live: Arc<Mutex<Session>>,
        package_hash: impl Into<String>,
        cancelled: Arc<AtomicBool>,
        sink: impl FnMut(Event<'_>) + Send + 'static,
    ) -> Self {
        Self { live, package_hash: package_hash.into(), cancelled, sink: Box::new(sink), transaction: None, report: RunReport::default() }
    }

    /// Most recent run, retained through commit or rollback until the next begin.
    pub fn report(&self) -> RunReport {
        self.report
    }

    fn session(&self) -> Result<MutexGuard<'_, Session>> {
        self.live.lock().map_err(|_| refused("live session lock poisoned"))
    }

    fn commit(&mut self) -> Result<()> {
        let transaction = self.transaction.take().ok_or_else(|| refused("no active transaction"))?;
        let mut live = self.session()?;
        if self.is_cancelled() {
            return Err(HostError::Cancelled);
        }
        transaction.adopt(&mut live, &self.package_hash)
    }
}

impl PluginHost for SessionHost {
    fn command_catalog(&self) -> Vec<CommandSchema> {
        COMMANDS
            .iter()
            .filter_map(|id| command(id))
            .map(|entry| CommandSchema {
                name: entry.id.into(),
                input_schema: entry.to_json()["params"].take(),
                // Engine contracts describe inputs only. Don't invent restrictions on replies.
                output_schema: json!({}),
                effect: if is_read_command(entry.id) { Effect::Read } else { Effect::Edit },
                group: None,
            })
            .collect()
    }

    fn begin_transaction(&mut self) -> Result<()> {
        if self.transaction.is_some() {
            return Err(refused("transaction already active"));
        }
        let start = Instant::now();
        let transaction = self.session().and_then(|live| Transaction::capture(&live));
        self.report = RunReport { begin: start.elapsed(), ..RunReport::default() };
        self.transaction = Some(transaction?);
        Ok(())
    }

    fn run_command(&mut self, name: &str, args: &Value) -> Result<Value> {
        let start = Instant::now();
        let transaction = self.transaction.as_mut().ok_or_else(|| refused("no active transaction"))?;
        let result = transaction.execute(name, args);
        transaction.poisoned |= result.is_err();
        self.report.commands += start.elapsed();
        result
    }

    fn commit_transaction(&mut self) -> Result<()> {
        let start = Instant::now();
        let result = self.commit();
        self.report.commit += start.elapsed();
        result
    }

    fn rollback_transaction(&mut self) -> Result<()> {
        self.transaction = None;
        Ok(())
    }

    fn design_token(&self) -> Result<Option<DesignToken>> {
        self.session().map(|live| token(&live))
    }

    fn granted_folders(&self) -> Vec<FileGrant> {
        Vec::new()
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn log(&mut self, message: &str) {
        self.log_level(LogLevel::Info, message);
    }

    fn log_level(&mut self, level: LogLevel, message: &str) {
        (self.sink)(Event::Log(level, message));
    }

    fn progress(&mut self, fraction: f32, message: &str) {
        (self.sink)(Event::Progress(fraction, message));
    }

    fn run_usage(&mut self, usage: RunUsage) {
        self.report.usage = Some(usage);
    }
}

#[cfg(test)]
mod tests;
