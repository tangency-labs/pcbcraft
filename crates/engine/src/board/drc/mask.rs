//! The optional minimum solder mask sliver, shared by the synchronous checker and the
//! resumable job.
//!
//! The openings are the ones fabrication plots to each mask face: the pad apertures, mask
//! artwork and mechanical-slot openings the silkscreen check captured, plus the vias whose
//! protection leaves the face open. Two openings of different objects on one face that are
//! closer than the rule leave a strip of mask the fabricator may not be able to print.
//! Openings that overlap or touch are one opening and leave no strip, and a gap whose
//! middle another opening covers is open there too. Candidates come from a per-face bounds
//! index, never an all-pairs scan.
use super::{BoardView, Findings, Kind, Point, Violation, mm, silkscreen::Openings, silkscreen::Shape};
use crate::board::{clearance::index::Tree, geometry::Contour, rules::SolderMask};
use std::{collections::BTreeMap, sync::Arc, vec::IntoIter};

/// Gaps narrower than this are touching openings: board coordinates are whole nanometres,
/// so a smaller positive gap is a rounding residue of shared edges, not printable mask.
const TOUCH_NM: f64 = 1.0;

/// The narrowest strip found between two objects on one face.
struct Sliver {
    gap: f64,
    at: Point,
    items: Vec<String>,
}

/// A resumable sliver pass. Each step spends a bounded number of work units on candidate
/// queries and pair measurements; with the rule unset it finishes on its first step with no
/// findings.
pub(super) struct SliverCheck {
    /// The minimum strip of mask in nanometres; `None` checks nothing.
    limit: Option<f64>,
    faces: [Vec<Shape>; 2],
    trees: [Tree; 2],
    incomplete: Vec<(String, Point, Vec<String>)>,
    /// Face and opening being inspected; earlier openings are finished.
    face: usize,
    next: usize,
    /// Candidates of opening `next` still to measure.
    candidates: Option<IntoIter<usize>>,
    /// Narrowest strip per face and unordered owner pair, so each pair is reported once.
    slivers: BTreeMap<(usize, usize, usize), Sliver>,
    /// Owner pairs whose distance could not be measured, reported once each.
    unmeasured: BTreeMap<(usize, usize, usize), (Point, Vec<String>)>,
}

impl SliverCheck {
    /// Take the openings the silkscreen check captured, add the vias left open on each face
    /// and index both faces. With the rule unset nothing is collected or indexed.
    pub(super) fn new(view: BoardView<'_>, openings: Openings, rules: &SolderMask) -> Self {
        let limit = rules.min_mask_sliver_nm.map(|limit| limit as f64);
        let Openings { mut faces, mut incomplete } = openings;
        if limit.is_none() {
            faces = [Vec::new(), Vec::new()];
            incomplete.clear();
        } else {
            let mut owner = faces.iter().flatten().map(|shape| shape.owner).max().unwrap_or(0);
            for via in view.vias() {
                let Some(protection) = view.via_protection(via) else { continue };
                owner += 1;
                let item: Arc<str> = Arc::from(via.id.to_string());
                for (face, shapes) in faces.iter_mut().enumerate() {
                    if protection.opens_mask(face == 1) {
                        let contour = Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.);
                        shapes.push(Shape { item: Arc::clone(&item), owner, contour });
                    }
                }
            }
        }
        let trees = faces.each_ref().map(|shapes| Tree::new(shapes.iter().map(|shape| shape.contour.bounds()).collect()));
        Self { limit, faces, trees, incomplete, face: 0, next: 0, candidates: None, slivers: BTreeMap::new(), unmeasured: BTreeMap::new() }
    }

    /// Openings this pass inspects, for progress reporting.
    pub(super) fn len(&self) -> usize {
        self.faces[0].len() + self.faces[1].len()
    }

    /// Openings already inspected, for progress reporting.
    pub(super) fn done(&self) -> usize {
        match self.face {
            0 => self.next,
            1 => self.faces[0].len() + self.next,
            _ => self.len(),
        }
    }

    /// Spend up to `budget` work units, returning true once every opening has been inspected
    /// and the findings pushed. A candidate query and each measurement cost one unit; the
    /// open candidate list carries over between steps. Findings are pushed once, at the end:
    /// one `mask_sliver` per face and pair of objects, at the narrowest strip between them,
    /// and one `mask_sliver_unavailable` per unresolved opening or unmeasured pair. A zero
    /// budget does no work.
    pub(super) fn step(&mut self, budget: usize, found: &mut Findings) -> bool {
        let Some(limit) = self.limit else { return true };
        for _ in 0..budget {
            if self.face == 2 {
                self.flush(limit, found);
                return true;
            }
            let shapes = &self.faces[self.face];
            let Some(candidates) = &mut self.candidates else {
                if self.next >= shapes.len() {
                    (self.face, self.next) = (self.face + 1, 0);
                } else {
                    let bounds = shapes[self.next].contour.bounds();
                    self.candidates = Some(self.trees[self.face].candidates(bounds, limit).into_iter());
                }
                continue;
            };
            let Some(other) = candidates.next() else {
                self.candidates = None;
                self.next += 1;
                continue;
            };
            if other > self.next {
                self.measure(self.next, other, limit);
            }
        }
        false
    }

    /// Measure openings `a < b` of the current face and keep the narrowest strip between
    /// their objects. Contours of one object, overlapping or touching openings, gaps at or
    /// above the limit and gaps whose middle another opening covers are not slivers.
    fn measure(&mut self, a: usize, b: usize, limit: f64) {
        let face = self.face;
        let (first, second) = (&self.faces[face][a], &self.faces[face][b]);
        if first.owner == second.owner {
            return;
        }
        let key = (face, first.owner.min(second.owner), first.owner.max(second.owner));
        let names = || {
            let mut items = vec![first.item.to_string(), second.item.to_string()];
            items.sort();
            items.dedup();
            items
        };
        let gap = first.contour.gap(&second.contour);
        if gap == f64::MIN_POSITIVE {
            self.unmeasured.entry(key).or_insert_with(|| (first.contour.gap_midpoint(&second.contour), names()));
            return;
        }
        let gap = first.contour.clearance_gap(&second.contour, gap, limit);
        if gap < TOUCH_NM || gap >= limit || self.slivers.get(&key).is_some_and(|known| known.gap <= gap) {
            return;
        }
        let at = first.contour.gap_midpoint(&second.contour);
        let probe = [at.x_nm as f64, at.y_nm as f64, at.x_nm as f64, at.y_nm as f64];
        let covered = self.trees[face]
            .candidates(probe, 0.)
            .into_iter()
            .any(|other| other != a && other != b && self.faces[face][other].contour.boundary_margin_nm(at) >= 0.);
        if !covered {
            self.slivers.insert(key, Sliver { gap, at, items: names() });
        }
    }

    /// Push the collected findings in a deterministic order, then forget them.
    fn flush(&mut self, limit: f64, found: &mut Findings) {
        for (reason, at, items) in std::mem::take(&mut self.incomplete) {
            found.push(unavailable(&reason, at, items));
        }
        for (_, (at, items)) in std::mem::take(&mut self.unmeasured) {
            found.push(unavailable("could not measure the distance between two openings", at, items));
        }
        for ((face, ..), sliver) in std::mem::take(&mut self.slivers) {
            let side = if face == 0 { "Front" } else { "Back" };
            found.push(Violation {
                kind: Kind::MaskSliver,
                message: format!("{side} solder mask sliver {} is below the {} rule", mm(sliver.gap), mm(limit)),
                at: sliver.at,
                items: sliver.items,
                nets: Vec::new(),
            });
        }
        self.face = 2;
    }
}

/// A finding that the sliver rule could not check part of the mask, with the reason.
fn unavailable(reason: &str, at: Point, items: Vec<String>) -> Violation {
    Violation {
        kind: Kind::MaskSliverUnavailable,
        message: format!("Solder mask sliver could not be checked: {reason}"),
        at,
        items,
        nets: Vec::new(),
    }
}
