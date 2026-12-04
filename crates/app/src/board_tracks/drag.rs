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

/// Follow the pointer in copper-width increments. A fast pointer event can
/// otherwise skip across an entire trace and land on clear copper on its far side.
#[derive(Clone, Debug)]
pub(super) struct ClearanceStop {
    step_nm: f64,
    pub(super) target: Offset,
    clear: Offset,
    pub(super) paths: Vec<Replacement>,
    pub(super) blockers: BTreeSet<String>,
    boundary: Option<DragBoundary>,
    pub(super) settled: bool,
}

impl ClearanceStop {
    pub(super) fn new(width: i64) -> Self {
        Self {
            step_nm: (width / 2).max(1) as f64,
            target: (0, 0),
            clear: (0, 0),
            paths: Vec::new(),
            blockers: BTreeSet::new(),
            boundary: None,
            settled: true,
        }
    }

    /// A refused shove starts at the known clear side and searches directly
    /// toward the obstacle. Keep the last displayed geometry until the first
    /// verified landing is available, even when the pickup was the only clear point.
    pub(super) fn blocked_shove(target: Offset, clear: Offset, paths: Vec<Replacement>, blockers: &BTreeSet<String>, pixel_nm: f64) -> Self {
        let distance = ((target.0 - clear.0) as f64).hypot((target.1 - clear.1) as f64);
        let probes = (distance / pixel_nm.max(1.)).log2().ceil().clamp(1., 8.) as u8;
        Self {
            target,
            clear,
            paths,
            blockers: blockers.clone(),
            boundary: Some(DragBoundary { blocked: target, remaining: probes }),
            settled: false,
            ..Self::new(1)
        }
    }

    /// A release can immediately adopt the landing already shown by a blocked shove.
    pub(super) fn has_clear_landing(&self) -> bool {
        self.clear != (0, 0)
    }

    /// End the pointer sweep at its verified preview after a terminal refusal.
    pub(super) fn finish_at_clear(&mut self) -> Offset {
        self.settled = true;
        self.boundary = None;
        self.clear
    }

    pub(super) fn advance(
        &mut self,
        target: Offset,
        candidate: Offset,
        paths: &[Replacement],
        ready: bool,
        refused: bool,
        collisions: &BTreeSet<String>,
    ) -> Offset {
        let retarget = target != self.target;
        if self.settled && !retarget {
            return self.clear;
        }
        if (ready || candidate == (0, 0)) && self.clear != candidate {
            self.clear = candidate;
            self.paths = paths.to_vec();
        }
        if retarget {
            let forward = ((candidate.0 - self.clear.0) as f64) * ((target.0 - self.clear.0) as f64)
                + ((candidate.1 - self.clear.1) as f64) * ((target.1 - self.clear.1) as f64)
                > 0.;
            self.target = target;
            self.settled = false;
            // Keep an in-flight step when it still approaches the new pointer.
            // Replacing it on each mouse event starves long validations.
            if !ready && !refused && candidate != self.clear && forward {
                return candidate;
            }
            self.boundary = None;
        }
        if !retarget && refused {
            if !collisions.is_empty() {
                self.blockers.clone_from(collisions);
            } else if self.blockers.is_empty() {
                return candidate;
            }
            self.boundary.get_or_insert(DragBoundary { blocked: candidate, remaining: 8 }).blocked = candidate;
        } else if !retarget && !ready && candidate != (0, 0) {
            return candidate;
        }
        if let Some(boundary) = &mut self.boundary {
            if let Some(next) = boundary.probe(self.clear) {
                return next;
            }
            self.boundary = None;
            self.settled = true;
            if self.clear == (0, 0) {
                self.paths.clear();
            }
            return self.clear;
        }
        if self.clear == target {
            self.blockers.clear();
            self.settled = true;
            return target;
        }
        if ready && !retarget {
            self.blockers.clear();
        }
        let distance = ((target.0 - self.clear.0) as f64).hypot((target.1 - self.clear.1) as f64);
        if distance <= self.step_nm { target } else { interpolate(self.clear, target, self.step_nm / distance) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Releasing during refinement keeps the visible landing even if the
    /// pending candidate completes on the same frame as the release.
    #[test]
    fn release_latches_the_displayed_shove_boundary() {
        let target = (1_000_000, 0);
        let hits = BTreeSet::from(["via".to_owned()]);
        let mut stop = ClearanceStop::blocked_shove(target, (0, 0), Vec::new(), &hits, 10_000.);
        let clear = stop.advance(target, target, &[], false, true, &hits);
        let pending = stop.advance(target, clear, &[], true, false, &BTreeSet::new());
        assert_ne!(clear, pending);
        assert_eq!(stop.finish_at_clear(), clear);
        assert_eq!(stop.advance(target, pending, &[], true, false, &BTreeSet::new()), clear);
    }

    #[test]
    fn pending_clearance_step_survives_pointer_motion_and_can_reverse() {
        let mut stop = ClearanceStop::new(250_000);
        let hits = BTreeSet::new();
        let candidate = stop.advance((800_000, 0), (0, 0), &[], false, false, &hits);
        assert_eq!(candidate, (125_000, 0));
        for y in [100, 200, 300] {
            assert_eq!(stop.advance((800_000, y), candidate, &[], false, false, &hits), candidate);
        }
        assert_eq!(stop.advance((-300_000, 0), candidate, &[], false, false, &hits), (-125_000, 0));
    }
}
