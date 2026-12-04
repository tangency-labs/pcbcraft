//! Find the editable position nearest a blocked shove without a host round trip per probe.
use super::*;
use crate::board::movement::TrackDrag;

type Offset = (i64, i64);

/// Captured pointer geometry for a connected shove. Every probe uses the same source and policy.
#[derive(Clone, Debug)]
pub struct ShoveCursor {
    pub geometry: Arc<TrackDrag>,
    pub pickup: Point,
    pub slide: bool,
    pub target: Offset,
    pub previous_clear: Offset,
    pub pixel_nm: u64,
}

impl PartialEq for ShoveCursor {
    /// Reuse a solve only for the same pickup, pointer target and boundary search inputs.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.geometry, &other.geometry)
            && self.pickup == other.pickup
            && self.slide == other.slide
            && self.target == other.target
            && self.previous_clear == other.previous_clear
            && self.pixel_nm == other.pixel_nm
    }
}

/// Dragged paths for the accepted offset. Additional displacements come from the same prepared edit.
pub struct ShoveLanding {
    pub offset: Offset,
    pub paths: Vec<replacements::Replacement>,
}

pub(super) struct Search {
    cursor: ShoveCursor,
    candidate: Offset,
    paths: Vec<replacements::Replacement>,
    clear: Offset,
    blocked: Option<Offset>,
    blockers: BTreeSet<String>,
    remaining: u8,
    best: Option<PreparedCopperEdit>,
}

impl Session {
    /// Admit the requested shove normally. Only this interactive gesture can refine a collision
    /// to a different landing. Direct command clients retain exact-placement semantics.
    pub fn prepare_shove_cursor_with(&self, context: &CopperPreparation, params: &Value, cursor: ShoveCursor) -> Result<CopperEditJob, CommandError> {
        let mut job = self.prepare_copper_edit_with(context, RESHAPE_TRACKS, params)?;
        if !matches!(params["mode"].as_str(), Some("shove" | "shove_vias")) {
            return Err(CommandError::InvalidParams("A shove cursor requires Shove mode.".into()));
        }
        job.cursor = Some(Box::new(Search {
            candidate: cursor.target,
            paths: Vec::new(),
            clear: cursor.previous_clear,
            blocked: None,
            blockers: BTreeSet::new(),
            remaining: 8,
            best: None,
            cursor,
        }));
        Ok(job)
    }
}

impl Search {
    /// Reuse the obstacle index across attempts and retain the best complete edit for publication.
    /// Each new probe yields to the scheduler so web batching and cancellation bound the work.
    /// A probe with no changed geometry retries the retained clear offset.
    pub(super) fn advance(mut self: Box<Self>, job: &mut CopperEditJob) -> bool {
        let blocked = match (job.result.take(), self.blocked) {
            (Some(Err(CommandError::CopperCollision { blockers })), _) if !blockers.is_empty() => {
                self.blockers = blockers;
                self.candidate
            }
            (Some(Ok(mut edit)), Some(blocked)) => {
                edit.shove_landing = Some(ShoveLanding { offset: self.candidate, paths: std::mem::take(&mut self.paths) });
                self.best = Some(edit);
                self.clear = self.candidate;
                blocked
            }
            (result, _) => {
                job.result = result;
                return true;
            }
        };
        self.blocked = Some(blocked);
        let mid = (self.clear.0.midpoint(blocked.0), self.clear.1.midpoint(blocked.1));
        let distance = (blocked.0.abs_diff(self.clear.0) as f64).hypot(blocked.1.abs_diff(self.clear.1) as f64);
        let next = if self.remaining > 0 && distance > self.cursor.pixel_nm.max(1) as f64 && mid != (0, 0) && mid != self.clear && mid != blocked {
            self.remaining -= 1;
            mid
        } else if self.best.is_none() && self.clear != (0, 0) && self.clear != self.candidate {
            self.clear
        } else {
            job.result = Some(match self.best {
                Some(mut edit) => {
                    edit.clearance_collisions = self.blockers;
                    Ok(edit)
                }
                None => Err(CommandError::CopperCollision { blockers: self.blockers }),
            });
            return true;
        };
        let mut params = (*job.params).clone();
        let paths = match self.cursor.geometry.paths_at(next, self.cursor.slide, self.cursor.pickup) {
            Ok(paths) if !paths.is_empty() => paths,
            Ok(_) => {
                if next != self.clear {
                    self.remaining = 0;
                    job.result = Some(Err(CommandError::CopperCollision { blockers: self.blockers.clone() }));
                    return self.advance(job);
                }
                job.result = Some(match self.best {
                    Some(mut edit) => {
                        edit.clearance_collisions = self.blockers;
                        Ok(edit)
                    }
                    None => Err(CommandError::CopperCollision { blockers: self.blockers }),
                });
                return true;
            }
            Err(error) => {
                job.result = Some(Err(error));
                return true;
            }
        };
        params["tracks"] = json!(
            paths
                .iter()
                .map(|r| Ends {
                    track: r.track,
                    start: r.points[0],
                    end: r.points[r.points.len() - 1],
                    bends: r.points[1..r.points.len() - 1].to_vec(),
                })
                .collect::<Vec<_>>()
        );
        let validation = crate::command(RESHAPE_TRACKS)
            .ok_or_else(|| CommandError::Unknown(RESHAPE_TRACKS.into()))
            .and_then(|spec| crate::check_params(spec, &params));
        if let Err(error) = validation {
            job.result = Some(Err(error));
            return true;
        }
        self.candidate = next;
        self.paths = paths;
        *job = Session::copper_job(job.defer_net_reconciliation, &job.context, RESHAPE_TRACKS, Arc::new(params));
        job.cursor = Some(self);
        false
    }
}
