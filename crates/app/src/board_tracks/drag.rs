//! Presentation and candidate selection for connected-track drags.
//! Only the owning pane can publish a position accepted by copper preparation.
use super::{BTreeSet, Point, Replacement};
use pcbcraft_engine::board::movement::TrackDrag;

type Offset = (i64, i64);

#[derive(Clone, Debug)]
pub(super) struct DragBoundary {
    pub(super) blocked: Offset,
    pub(super) remaining: u8,
}

impl DragBoundary {
    pub(super) fn probe(&mut self, clear: Offset) -> Option<Offset> {
        let mid = (clear.0.midpoint(self.blocked.0), clear.1.midpoint(self.blocked.1));
        if self.remaining == 0 || mid == clear || mid == self.blocked {
            return None;
        }
        self.remaining -= 1;
        Some(mid)
    }
}

/// The visible release stays at the pointer during validation, then eases directly
/// to the verified landing. Intermediate search positions are never painted.
#[derive(Clone, Debug)]
pub(super) struct DragDrop {
    from: Offset,
    started: Option<f64>,
    pub(super) preview: Vec<Replacement>,
}

impl DragDrop {
    pub(super) fn new(from: Offset, preview: Vec<Replacement>) -> Self {
        Self { from, started: None, preview }
    }

    pub(super) fn settle(&mut self, ui: &egui::Ui, landing: Offset, geometry: &TrackDrag, slide: bool, pickup: Point) -> bool {
        if landing == self.from {
            return true;
        }
        let now = ui.input(|i| i.time);
        let duration = f64::from(ui.style().animation_time).min(0.12);
        let start = *self.started.get_or_insert(now);
        if now - start >= duration {
            return true;
        }
        let t = 1. - (1. - (now - start) / duration).powi(3);
        let at = interpolate(self.from, landing, t);
        if let Ok(paths) = geometry.paths_at(at, slide, pickup) {
            self.preview = paths;
        }
        ui.ctx().request_repaint();
        false
    }
}

fn interpolate(from: Offset, to: Offset, t: f64) -> Offset {
    let axis = |a: i64, b: i64| a + ((b - a) as f64 * t).round() as i64;
    (axis(from.0, to.0), axis(from.1, to.1))
}

/// View-owned Stop preview. Only a result for the adopted pointer request can replace it.
#[derive(Clone, Debug, Default)]
pub(super) struct ClearanceStop {
    pub(super) target: Offset,
    clear: Offset,
    pub(super) generation: Option<u64>,
    pub(super) paths: Vec<Replacement>,
    pub(super) blockers: BTreeSet<String>,
}

impl ClearanceStop {
    /// Keep a forward preview only while its sweep fits within the new target. A latched
    /// release always requires its own endpoint, even if a shorter hover sweep is pending.
    fn use_request(&self, requested: Offset, placing: bool) -> bool {
        if requested == self.target {
            return true;
        }
        let delta = |point: Offset| (point.0 as f64 - self.clear.0 as f64, point.1 as f64 - self.clear.1 as f64);
        let (x, y) = delta(requested);
        let (tx, ty) = delta(self.target);
        !placing && (x != 0. || y != 0.) && x * tx + y * ty >= x * x + y * y
    }
}

impl super::SegmentDrag {
    /// Keep the verified preview while a Stop sweep checks a new target. Replacing a request
    /// revokes its result before the worker can publish, including on a nearer release.
    pub(super) fn update_stop(
        &mut self,
        preparation: &mut super::preparation::Preparation,
        board: super::BoardTarget,
        sizes: (i64, i64, i64),
        offset: Offset,
        drop_requested: bool,
        (remove_loops, remove_vias): (bool, bool),
    ) -> Result<bool, String> {
        let Some(stop) = self.stop.as_mut() else { return Ok(false) };
        stop.target = offset;
        if drop_requested {
            self.held = false;
            self.placing = true;
        }
        if let Some(requested) =
            preparation.stop_target(sizes, remove_loops, remove_vias).filter(|&requested| stop.use_request(requested, self.placing))
        {
            if let Some(landing) = preparation.stop_landing() {
                let generation = preparation.ready_generation();
                if stop.generation != generation {
                    stop.generation = generation;
                    stop.clear = landing.offset;
                    stop.paths.clone_from(&landing.paths);
                    stop.blockers.clone_from(&preparation.collisions);
                }
                if requested == offset {
                    if self.placing {
                        if !stop.paths.is_empty() {
                            preparation.promote_stop();
                        }
                        return Ok(true);
                    }
                    return Ok(false);
                }
            } else if let Some(reason) = preparation.refusal() {
                if requested == offset {
                    return if self.placing { Err(reason.to_owned()) } else { Ok(false) };
                }
            } else {
                return Ok(false);
            }
        }
        if offset == (0, 0) && stop.clear == (0, 0) {
            preparation.cancel();
            stop.blockers.clear();
            return Ok(self.placing);
        }
        let mut params = super::json!({"board":board.board,"expected_revision":self.source.revision});
        super::apply_loop_params(&mut params, remove_loops, remove_vias);
        let edit = super::Command::new(self.source, pcbcraft_engine::RESHAPE_TRACKS, params);
        preparation.request_stop(
            edit,
            self.layer.clone(),
            sizes,
            pcbcraft_engine::board::track::preparation::StopCursor {
                geometry: self.geometry.clone(),
                pickup: self.pickup,
                target: offset,
                previous_clear: stop.clear,
                remove_loops,
                remove_vias,
            },
        );
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pending hover toward +125 µm can neither survive a +50 µm release nor supply
    /// the invalid +62.5 µm boundary probe from an older collision result.
    #[test]
    fn pending_clearance_sample_stays_within_retarget() {
        let mut stop = ClearanceStop::default();
        let requested = (125_000, 0);
        for y in [0, 100, 200, 300] {
            stop.target = (800_000, y);
            assert!(stop.use_request(requested, false));
            assert!(!stop.use_request(requested, true));
        }
        for target in [(50_000, 0), (50_000, 125_000), (-300_000, 0), (0, 0)] {
            stop.target = target;
            assert!(!stop.use_request(requested, false));
            assert!(!stop.use_request(requested, true));
        }
        stop.target = requested;
        assert!(stop.use_request(requested, true));
    }
}
