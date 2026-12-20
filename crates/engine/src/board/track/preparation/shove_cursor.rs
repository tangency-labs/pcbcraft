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
            (Some(Err(CommandError::CopperCollision { blockers })), _) if self.best.is_some() => {
                // A collision among candidate fragments has no source obstacle to
                // highlight. Keep the last fully validated landing and its blockers.
                if let Some(mut edit) = self.best.take() {
                    edit.clearance_collisions.extend(self.blockers);
                    job.result = Some(Ok(edit));
                } else {
                    job.result = Some(Err(CommandError::CopperCollision { blockers }));
                }
                return true;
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
        let inspect_vias = job.inspect_vias;
        *job = Session::copper_job(job.policy(), &job.context, RESHAPE_TRACKS, Arc::new(params));
        job.inspect_vias = inspect_vias;
        job.cursor = Some(self);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A later self-collision cannot revoke a completely prepared nearer edit.
    /// Without an accepted edit the same collision remains a refusal.
    #[test]
    fn candidate_only_collision_retains_the_verified_shove_landing() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let layer = crate::board::track::tests::copper_layers(&session)[0];
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        session
            .apply(
                crate::ADD_TRACKS,
                &json!({
                    "layer":layer,"width_nm":250_000,"points":[point(0,0),point(5_000_000,0)],
                    "expected_revision":session.revision()
                }),
            )
            .unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let id = board.tracks()[0].id;
        let geometry = Arc::new(TrackDrag::capture(board, &BTreeSet::from([id]), id).unwrap());
        let context = session.copper_preparation(target).unwrap();
        let clear = (0, 1_000_000);
        let paths = geometry.paths_at(clear, true, point(2_500_000, 0)).unwrap();
        let params = json!({"board":target.board,"mode":"shove","expected_revision":session.revision(),
            "tracks":[{"track":id,"start":point(0,clear.1),"end":point(5_000_000,clear.1)}]});
        for has_best in [false, true] {
            let cursor = ShoveCursor {
                geometry: geometry.clone(),
                pickup: point(2_500_000, 0),
                slide: true,
                target: (0, 2_000_000),
                previous_clear: clear,
                pixel_nm: 10_000,
            };
            let mut job = session.prepare_shove_cursor_with(&context, &params, cursor).unwrap();
            let mut search = job.cursor.take().unwrap();
            if has_best {
                let mut accepted = session.prepare_copper_edit_with(&context, RESHAPE_TRACKS, &params).unwrap();
                while !accepted.step(64) {}
                let mut edit = accepted.take_result().unwrap().unwrap();
                edit.shove_landing = Some(ShoveLanding { offset: clear, paths: paths.clone() });
                search.best = Some(edit);
            }
            search.blocked = Some((0, 3_000_000));
            search.blockers.insert("original blocker".into());
            job.result = Some(Err(CommandError::CopperCollision { blockers: BTreeSet::new() }));
            assert!(search.advance(&mut job));
            let result = job.take_result();
            if has_best {
                let edit = result.unwrap().unwrap();
                assert_eq!(edit.shove_landing().unwrap().offset, clear);
                assert_eq!(edit.shove_landing().unwrap().paths, paths);
                assert!(edit.drag_clearance_collisions().contains("original blocker"));
                let revision = session.revision();
                session.commit_copper_edit(edit).unwrap();
                assert_eq!(session.revision(), revision + 1);
                assert_eq!(session.project().unwrap().board_view(target).unwrap().tracks()[0].start, point(0, clear.1));
            } else {
                assert!(matches!(result,Err(CommandError::CopperCollision { blockers }) if blockers.is_empty()));
            }
        }
    }
}
