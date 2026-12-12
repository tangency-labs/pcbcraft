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

/// Gaps narrower than this are touching openings. Board coordinates are whole nanometres, so
/// turning a part rounds the corners of abutting openings apart by a fraction of one; such a
/// gap is below the resolution of the board and is never printable mask.
const TOUCH_NM: f64 = 1.0;

/// The narrowest strip found between the inspected object and one other object, with the
/// opening of each that bounds it.
struct Sliver {
    gap: f64,
    at: Point,
    openings: [usize; 2],
}

/// A resumable sliver pass. Each step spends a bounded number of work units on candidate
/// queries, pair measurements and findings; with the rule unset it finishes on its first
/// step with no findings.
///
/// Objects are inspected one at a time, each against the objects after it on the same face.
/// Only the inspected object's results are held, at most one per later object, and they are
/// reported before the next object starts, so retained detail does not grow with the number
/// of findings.
pub(super) struct SliverCheck {
    /// The minimum strip of mask in nanometres; `None` checks nothing.
    limit: Option<f64>,
    faces: [Vec<Shape>; 2],
    trees: [Tree; 2],
    /// Openings the capture could not resolve, still to report.
    incomplete: IntoIter<(String, Point, Vec<String>)>,
    /// Face and opening being inspected; earlier openings are finished.
    face: usize,
    next: usize,
    /// Candidates of opening `next` still to measure.
    candidates: Option<IntoIter<usize>>,
    /// Narrowest strip between the inspected object and each later owner.
    slivers: BTreeMap<usize, Sliver>,
    /// Later owners whose distance to the inspected object could not be measured, with the
    /// place and openings to report.
    unmeasured: BTreeMap<usize, (Point, [usize; 2])>,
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
        Self {
            limit,
            faces,
            trees,
            incomplete: incomplete.into_iter(),
            face: 0,
            next: 0,
            candidates: None,
            slivers: BTreeMap::new(),
            unmeasured: BTreeMap::new(),
        }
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

    /// Results held for the inspected object and not yet reported.
    #[cfg(test)]
    pub(super) fn held(&self) -> usize {
        self.slivers.len() + self.unmeasured.len()
    }

    /// Spend up to `budget` work units, returning true once every opening has been inspected
    /// and every finding pushed. A candidate query, a measurement and a finding each cost one
    /// unit; unfinished work of any kind carries over between steps. Findings are one
    /// `mask_sliver` per face and pair of objects, at the narrowest strip between them, and
    /// one `mask_sliver_unavailable` per unresolved opening or unmeasured pair, in an order
    /// that does not depend on the budget. A zero budget does no work.
    pub(super) fn step(&mut self, budget: usize, found: &mut Findings) -> bool {
        let Some(limit) = self.limit else { return true };
        for _ in 0..budget {
            if let Some((reason, at, items)) = self.incomplete.next() {
                found.push(unavailable(&reason, at, items));
                continue;
            }
            if self.face == 2 {
                return true;
            }
            let shapes = &self.faces[self.face];
            if let Some(candidates) = &mut self.candidates {
                match candidates.next() {
                    Some(other) if other > self.next => self.measure(self.next, other, limit),
                    Some(_) => {}
                    None => {
                        self.candidates = None;
                        self.next += 1;
                    }
                }
                continue;
            }
            // Between openings: report a finished object's results before the next one starts.
            let finished = self.next > 0 && shapes.get(self.next).is_none_or(|shape| shape.owner != shapes[self.next - 1].owner);
            if finished && let Some(finding) = self.take_finding(limit) {
                found.push(finding);
                continue;
            }
            if let Some(shape) = self.faces[self.face].get(self.next) {
                self.candidates = Some(self.trees[self.face].candidates(shape.contour.bounds(), limit).into_iter());
            } else {
                (self.face, self.next) = (self.face + 1, 0);
            }
        }
        false
    }

    /// Measure openings `a < b` of the current face and keep the narrowest strip between
    /// their objects. Contours of one object, overlapping or touching openings, gaps at or
    /// above the limit and gaps whose middle another opening covers are not slivers. The
    /// middle is halfway between the closest boundary points of the two openings; a pair
    /// whose distance or closest points cannot be measured is kept as unmeasured.
    fn measure(&mut self, a: usize, b: usize, limit: f64) {
        let shapes = &self.faces[self.face];
        let (first, second) = (&shapes[a], &shapes[b]);
        if first.owner == second.owner {
            return;
        }
        let key = second.owner;
        let unmeasured = || (first.contour.gap_midpoint(&second.contour), [a, b]);
        let gap = first.contour.gap(&second.contour);
        if gap == f64::MIN_POSITIVE {
            self.unmeasured.entry(key).or_insert_with(unmeasured);
            return;
        }
        let gap = first.contour.clearance_gap(&second.contour, gap, limit);
        if gap < TOUCH_NM || gap >= limit || self.slivers.get(&key).is_some_and(|known| known.gap <= gap) {
            return;
        }
        let Some(at) = first.contour.nearest_boundary_midpoint(&second.contour) else {
            self.unmeasured.entry(key).or_insert_with(unmeasured);
            return;
        };
        let probe = [at.x_nm as f64, at.y_nm as f64, at.x_nm as f64, at.y_nm as f64];
        let covered =
            self.trees[self.face].candidates(probe, 0.).into_iter().any(|other| other != a && other != b && shapes[other].contour.covers_point(at));
        if !covered {
            self.slivers.insert(key, Sliver { gap, at, openings: [a, b] });
        }
    }

    /// Take the next result held for the inspected object, unmeasured pairs first, then
    /// slivers, each in owner order. `None` once nothing is held.
    fn take_finding(&mut self, limit: f64) -> Option<Violation> {
        let shapes = &self.faces[self.face];
        let names = |openings: [usize; 2]| {
            let mut items = openings.map(|index| shapes[index].item.to_string()).to_vec();
            items.sort();
            items.dedup();
            items
        };
        if let Some((_, (at, openings))) = self.unmeasured.pop_first() {
            return Some(unavailable("could not measure the distance between two openings", at, names(openings)));
        }
        let (_, sliver) = self.slivers.pop_first()?;
        let side = if self.face == 0 { "Front" } else { "Back" };
        Some(Violation {
            kind: Kind::MaskSliver,
            message: format!("{side} solder mask sliver {} is below the {} rule", mm(sliver.gap), mm(limit)),
            at: sliver.at,
            items: names(sliver.openings),
            nets: Vec::new(),
        })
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
