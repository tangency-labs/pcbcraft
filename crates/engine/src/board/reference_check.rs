//! Board-local reference geometry queries. Capturing a job never starts or waits for a pour.
use super::{
    fill::{
        Fill, ProblemKind,
        coverage::{self, Coverage},
    },
    reference_intent::ReferenceTarget,
    track::Track,
    view::BoardTarget,
    work::{Progress, Source},
};
use crate::{CommandError, Session};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

/// Check current zone-fill evidence for an addressed straight track and board-local profile.
pub const CHECK: &str = "pcb.check_reference_copper";

/// Position of the chosen reference in the physical stack, measured from the signal layer.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Above,
    Below,
}

/// Each reference reports its own state. An absent or invalid source never appears as a gap.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Evidence {
    Evaluated { geometry: Coverage },
    Unavailable { reason: String },
}

/// Result for one explicit layer/net reference, preserving the profile's selected side.
#[derive(Debug, Serialize)]
pub struct ResultRow {
    pub side: Side,
    pub reference: ReferenceTarget,
    #[serde(flatten)]
    pub evidence: Evidence,
}

/// Geometric results from one authored source and one derived generation, not return-path signoff.
#[derive(Debug, Serialize)]
pub struct Report {
    pub board: BoardTarget,
    pub track: Uuid,
    pub signal_layer: Uuid,
    pub profile: Uuid,
    pub fill_generation: Option<u64>,
    pub references: Vec<ResultRow>,
}

impl Report {
    /// Shared protocol envelope for headless and live jobs.
    pub fn reply(&self, source: &Source) -> Value {
        json!({"revision":source.revision(),"history_root_revision":source.opening,"reference_copper":self})
    }
}

/// A captured, bounded query over a track and at most two references. Only its host publishes.
pub struct Job {
    source: Source,
    track: Track,
    profile: Uuid,
    fill: Option<(u64, Arc<Fill>)>,
    why_unavailable: Option<String>,
    pending: std::vec::IntoIter<(Side, ReferenceTarget, Option<String>)>,
    rows: Vec<ResultRow>,
    total: usize,
    canceled: Arc<AtomicBool>,
}

impl Session {
    /// Validate explicit project-local identities and capture only the already completed fill.
    /// A same-revision unfill or repour invalidates this job's source before publication.
    pub fn reference_check_job(&self, params: &Value) -> Result<Job, CommandError> {
        self.authorize_command(CHECK)?;
        self.refuse_stale(CHECK, params)?;
        self.validate_project_command(CHECK, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        let target = snapshot.resolve_board(params["board"].as_str())?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board.".into()))?;
        let track_id = uuid(params, "track")?;
        let tracks = view.tracks();
        let track = tracks
            .binary_search_by_key(&track_id, |track| track.id)
            .ok()
            .and_then(|index| tracks.get(index))
            .cloned()
            .ok_or_else(|| CommandError::NotFound("Choose an existing straight track on the addressed board.".into()))?;
        let profile = uuid(params, "profile")?;
        let mapping = view
            .reference_intent()
            .profile(profile)
            .ok_or_else(|| CommandError::NotFound("Unknown board-local reference profile.".into()))?
            .signal(track.layer)
            .ok_or_else(|| CommandError::Unavailable("The selected profile does not define references for the track's layer.".into()))?;
        // Take authority before looking up a completed slot. A concurrent change can't tag older
        // evidence as current because publication rechecks this authority.
        let fill_authority = snapshot.fill_authority();
        let fill = view.completed_zone_fill();
        let why_unavailable = fill.is_none().then(|| {
            if !view.zone_fill_enabled() {
                "Copper pours are removed. Pour copper and check again.".to_owned()
            } else {
                match view.filled_zones() {
                    Some(Err(reason)) => reason,
                    _ => "No completed current fill. Pour copper or wait for the current pour, then check again.".to_owned(),
                }
            }
        });
        let pending: Vec<_> = [(Side::Above, &mapping.above), (Side::Below, &mapping.below)]
            .into_iter()
            .filter_map(|(side, reference)| {
                reference.as_ref().map(|reference| {
                    let state = view.zone_net_state(reference.net);
                    let problem = if state != "active" {
                        Some(format!("The expected reference net is {state}; review its identity in Board Setup."))
                    } else if fill.as_ref().is_some_and(|(_, fill)| {
                        fill.problems.iter().any(|problem| {
                            matches!(problem.kind, ProblemKind::NetUnavailable | ProblemKind::Unavailable)
                                && view.zones().iter().find(|zone| zone.id == problem.zone).is_none_or(|zone| zone.layer == reference.layer)
                        })
                    }) {
                        Some("Current fill has an unresolved zone on the reference layer; review the zone before interpreting coverage.".into())
                    } else {
                        None
                    };
                    (side, *reference, problem)
                })
            })
            .collect();
        let effective = view.effective_rules();
        let total = pending.len();
        Ok(Job {
            source: Source {
                snapshot,
                fill_authority,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target,
                effective,
            },
            track,
            profile,
            fill,
            why_unavailable,
            pending: pending.into_iter(),
            rows: Vec::with_capacity(total),
            total,
            canceled: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Drain the same captured query in headless execution; no call triggers a fill.
    pub(crate) fn check_reference_copper(&self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.reference_check_job(params)?;
        while !job.step() {}
        if !job.source().is_current(self) {
            return Err(CommandError::Unavailable("The reference evidence changed; check again.".into()));
        }
        let report = job.take_report().ok_or_else(|| CommandError::Unavailable("Reference check canceled.".into()))?;
        Ok(report.reply(job.source()))
    }
}

impl Job {
    /// Immutable publication authority checked by every job host.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Stage progress counts at most two references, never a whole-board sweep.
    pub fn progress(&self) -> Progress {
        Progress { stage: "Checking reference copper", completed: self.rows.len(), total: self.total }
    }

    /// A worker samples this flag between geometric operations; canceled results are not published.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.canceled.clone()
    }

    /// Evaluate at most one reference, preserving failures as unavailable evidence.
    pub fn step(&mut self) -> bool {
        if self.canceled.load(Ordering::Acquire) || !self.source.fill_current() {
            return true;
        }
        let Some((side, reference, problem)) = self.pending.next() else { return true };
        let evidence = if let Some(reason) = problem.or_else(|| self.why_unavailable.clone()) {
            Evidence::Unavailable { reason }
        } else if let Some((_, fill)) = &self.fill {
            match coverage::analyze_cancellable(fill, &self.track, reference.layer, reference.net, Some(&self.canceled)) {
                Ok(geometry) => Evidence::Evaluated { geometry },
                Err(reason) => Evidence::Unavailable { reason },
            }
        } else {
            Evidence::Unavailable { reason: "No current fill was captured.".into() }
        };
        self.rows.push(ResultRow { side, reference, evidence });
        self.pending.len() == 0
    }

    /// Take only a complete, still-authoritative report, once; hosts also check session authority.
    pub fn take_report(&mut self) -> Option<Report> {
        (self.rows.len() == self.total && !self.rows.is_empty() && !self.canceled.load(Ordering::Acquire) && self.source.fill_current()).then(|| {
            Report {
                board: self.source.target(),
                track: self.track.id,
                signal_layer: self.track.layer,
                profile: self.profile,
                fill_generation: self.fill.as_ref().map(|(generation, _)| *generation),
                references: std::mem::take(&mut self.rows),
            }
        })
    }
}

/// Parse stable native UUIDs after the command catalog checked the JSON shape.
fn uuid(params: &Value, name: &str) -> Result<Uuid, CommandError> {
    params[name]
        .as_str()
        .and_then(|text| Uuid::parse_str(text).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams(format!("`{name}` needs a non-nil UUID.")))
}
