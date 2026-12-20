//! Client-controlled lifetime for the shared, read-only PCB design check.

use std::time::{Duration, Instant};

use craft_control::loopback::Token;
use pcbcraft_engine::{
    Session,
    board::drc::{CheckJob, CheckProgress, CheckSource, Report},
    error_codes::ErrorCode,
};
use serde_json::{Value, json};

use crate::Failure;

/// Tool and live control method for ticketed `pcb.check_design`.
pub const METHOD: &str = "design_check_job";

/// Discoverable input schema matching [`Request::parse`]'s exact action-dependent shapes.
pub fn input_schema() -> Value {
    let ticket = json!({"type": "string", "minLength": 64, "maxLength": 64, "pattern": "^[0-9a-fA-F]{64}$"});
    json!({
        "type": "object",
        "properties": {
            "action": {"type": "string", "enum": ["start", "poll", "cancel"]},
            "params": {"type": "object"},
            "job": ticket,
        },
        "required": ["action"],
        "additionalProperties": false,
        "oneOf": [
            {
                "type": "object",
                "properties": {
                    "action": {"const": "start"},
                    "params": {"type": "object"},
                },
                "required": ["action"],
                "additionalProperties": false,
            },
            {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["poll", "cancel"]},
                    "job": ticket,
                },
                "required": ["action", "job"],
                "additionalProperties": false,
            },
        ],
    })
}

/// A validated lifecycle request. Only start takes parameters for the engine command.
pub enum Request<'a> {
    Start(&'a Value),
    Poll(&'a str),
    Cancel(&'a str),
}

impl<'a> Request<'a> {
    /// Reject ambiguous or malformed lifecycle requests before touching a job slot.
    pub fn parse(args: &'a Value) -> Result<Self, Failure> {
        let invalid = || Failure::new(ErrorCode::InvalidParams, "Use start with optional params, or poll/cancel with a job ticket");
        let args = args.as_object().ok_or_else(invalid)?;
        let params = args.get("params");
        match args.get("action").and_then(Value::as_str) {
            Some("start") if args.keys().all(|key| matches!(key.as_str(), "action" | "params")) && params.is_none_or(Value::is_object) => {
                Ok(Self::Start(params.unwrap_or(&Value::Null)))
            }
            Some(action @ ("poll" | "cancel")) if args.len() == 2 => {
                let ticket = args
                    .get("job")
                    .and_then(Value::as_str)
                    .filter(|ticket| ticket.len() == 64 && ticket.bytes().all(|byte| byte.is_ascii_hexdigit()))
                    .ok_or_else(invalid)?;
                Ok(if action == "poll" { Self::Poll(ticket) } else { Self::Cancel(ticket) })
            }
            _ => Err(invalid()),
        }
    }
}

/// One unguessable job ticket and a renewable inactivity deadline. The host also scopes
/// the ticket to its session/endpoint.
pub struct Ticket {
    secret: Token,
    deadline: Instant,
}

impl Ticket {
    /// Allocate a job ticket without retaining any document data.
    pub fn new() -> Result<Self, Failure> {
        let secret = Token::generate().map_err(|error| Failure::new(ErrorCode::Unavailable, error.to_string()))?;
        Ok(Self { secret, deadline: Instant::now() + Duration::from_secs(60) })
    }

    /// Compare against the ticket returned by start.
    pub fn matches(&self, ticket: &str) -> bool {
        self.secret.secret() == ticket
    }

    /// Time until an idle job is reclaimed; zero means the ticket can no longer be used.
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// Retain the job for another minute after a successful poll.
    pub fn renew(&mut self) {
        self.deadline = Instant::now() + Duration::from_secs(60);
    }

    /// The current stage and stage-local counters, not a project-wide percentage.
    pub fn progress(&self, progress: CheckProgress) -> Value {
        json!({"job":self.secret.secret(), "state":"running", "progress":{
            "stage":progress.stage,"completed":progress.completed,"total":progress.total
        }})
    }
}

/// Match the existing blocking command's revision/report payload on success.
pub fn completed(source: &CheckSource, report: Report) -> Value {
    json!({"state":"completed", "revision":source.revision(), "design_check":report})
}

/// Refuse to replace an unfinished or uncollected job, which may belong to another caller.
pub fn busy() -> Failure {
    Failure::new(ErrorCode::Busy, "A design check is already running or waiting to be collected; retry later")
}

/// Do not disclose whether a ticket belongs to another endpoint or was already consumed.
pub fn not_found() -> Failure {
    Failure::new(ErrorCode::NotFound, "Design check job not found or expired; start a new check")
}

/// No report is published when the caller cancels.
pub fn cancelled() -> Failure {
    Failure::new(ErrorCode::Cancelled, "Design check cancelled")
}

/// A result from a different project revision must not be presented as current.
pub fn stale(session: &Session) -> Failure {
    Failure::new(ErrorCode::StaleRevision, "Project changed during design check; start a new check")
        .with_details(serde_json::Map::from_iter([("current_revision".into(), session.revision().into())]))
}

/// How long one headless poll keeps checking before it reports progress. A poll always
/// finishes the batch it started, so one long stage can exceed this.
const POLL_SLICE: Duration = Duration::from_millis(250);

/// Engine work units per batch; the poll slice is checked between batches.
const BATCH: usize = 256;

pub(crate) struct HeadlessJob {
    slot: Option<(Ticket, CheckJob)>,
    slice: Duration,
}

impl Default for HeadlessJob {
    fn default() -> Self {
        Self { slot: None, slice: POLL_SLICE }
    }
}

impl std::fmt::Debug for HeadlessJob {
    /// Show occupancy without displaying the job's ticket or project.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeadlessDesignCheck").field("occupied", &self.slot.is_some()).finish()
    }
}

impl HeadlessJob {
    /// Drop expired work before dispatching another backend request. Between calls, no work runs
    /// and at most one snapshot is retained; closing the server drops that snapshot as well.
    pub fn discard_expired(&mut self) {
        if self.slot.as_ref().is_some_and(|(ticket, _)| ticket.remaining().is_zero()) {
            self.slot = None;
        }
    }

    /// Hold one immutable check. A headless poll runs engine batches until the check finishes
    /// or the poll slice has passed, so the number of polls follows the check's running time
    /// rather than its stage and pair counts. The serial stdio server takes the next request
    /// (such as cancel) when the poll returns; no worker thread is started.
    pub fn call(&mut self, session: &Session, args: &Value) -> Result<Value, Failure> {
        let (id, cancel) = match Request::parse(args)? {
            Request::Start(params) => {
                if self.slot.is_some() {
                    return Err(busy());
                }
                let job = session.design_check_job(params)?;
                let ticket = Ticket::new()?;
                let response = ticket.progress(job.progress());
                self.slot = Some((ticket, job));
                return Ok(response);
            }
            Request::Poll(id) => (id, false),
            Request::Cancel(id) => (id, true),
        };
        let (ticket, job) = self.slot.as_mut().filter(|(ticket, _)| ticket.matches(id)).ok_or_else(not_found)?;
        if cancel || !job.source().is_current(session) {
            self.slot = None;
            return Err(if cancel { cancelled() } else { stale(session) });
        }
        let started = Instant::now();
        while !job.step(BATCH) {
            if started.elapsed() >= self.slice {
                ticket.renew();
                return Ok(ticket.progress(job.progress()));
            }
        }
        let result = job.take_report().map(|report| completed(job.source(), report)).ok_or_else(cancelled);
        self.slot = None;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An expired ticket cannot monopolize the single job slot or be revived by polling.
    #[test]
    fn design_check_expired_ticket_is_reclaimed() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let mut slot = HeadlessJob::default();
        let start = json!({"action":"start"});
        let first = slot.call(&session, &start).unwrap();
        slot.slot.as_mut().unwrap().0.deadline = Instant::now();
        slot.discard_expired();
        assert_eq!(slot.call(&session, &json!({"action":"poll","job":first["job"]})).unwrap_err().code(), "not_found");
        assert_ne!(slot.call(&session, &start).unwrap()["job"], first["job"]);
    }

    /// One poll is no longer one engine batch. Every stage boundary and every 256 courtyard
    /// pairs used to end a poll: at least 10 polls for any board, and about 2,000 for the
    /// 499,500 courtyard pairs of 1,000 footprints. A poll now keeps working until the check
    /// finishes or its slice has passed.
    #[test]
    fn design_check_poll_works_for_its_slice_not_one_batch() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let revision = session.revision();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision})).unwrap();
        let expected = session.execute(pcbcraft_engine::CHECK_DESIGN, &json!({})).unwrap();
        let start = json!({"action":"start"});
        // A zero slice is the old one-batch poll: one running reply per stage at least.
        let mut slot = HeadlessJob { slice: Duration::ZERO, ..HeadlessJob::default() };
        let first = slot.call(&session, &start).unwrap();
        let poll = json!({"action":"poll","job":first["job"]});
        let mut batches = 0;
        while slot.call(&session, &poll).unwrap()["state"] == "running" {
            batches += 1;
        }
        assert!(batches >= 9, "{batches} one-batch polls");
        // A cancel after real progress publishes nothing and frees the slot.
        let started = slot.call(&session, &start).unwrap();
        let poll = json!({"action":"poll","job":started["job"]});
        let progress = slot.call(&session, &poll).unwrap();
        assert_eq!(progress["state"], "running");
        assert_ne!(progress["progress"]["stage"], started["progress"]["stage"]);
        assert_eq!(slot.call(&session, &json!({"action":"cancel","job":started["job"]})).unwrap_err().code(), "cancelled");
        assert_eq!(slot.call(&session, &poll).unwrap_err().code(), "not_found");
        assert!(slot.slot.is_none());
        let mut slot = HeadlessJob { slice: Duration::from_secs(60), ..HeadlessJob::default() };
        let first = slot.call(&session, &start).unwrap();
        let done = slot.call(&session, &json!({"action":"poll","job":first["job"]})).unwrap();
        assert_eq!(done, json!({"state":"completed","revision":expected["revision"],"design_check":expected["design_check"]}));
        assert!(slot.slot.is_none());
    }
}
