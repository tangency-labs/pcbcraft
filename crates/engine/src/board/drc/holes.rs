//! Drill-spacing checks shared by the synchronous checker and the resumable job: the optional
//! hole-to-hole and hole-to-copper rules, and drills that overlap or touch, which are
//! reported whatever the rules say.
//!
//! Holes are via drills, plated pad drills and slots, and non-plated holes and slots, all
//! taken from the checked snapshot. A hole passes through every copper layer, or through those of a
//! blind or buried via, so the hole-to-copper rule also applies on layers where the hole has no
//! land, and holes without a layer in common are not compared. Both rules measure
//! from the finished drill edge and use the shared bounds index, never an all-pairs scan.
//! Zone fills are left to the copper clearance check; filled copper is not measured here.
use super::{Findings, Item, Kind, Point, Violation, mm};
use crate::board::{
    arc::geometry::ArcGeometry,
    clearance::{BoardGeometry, ObjectKind, index::Tree},
    geometry::Contour,
    rules::HoleSpacing,
    test_points::Flags,
    via_protection::ViaProtection,
    view::{BoardView, FootprintView},
};
use crate::nets::NetAddress;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// The net a via declares: its authored assignment, or else its board-local net.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum ViaNet {
    Assigned(NetAddress),
    Local(usize),
}

/// What decides whether one via is a copy of another on the same layers.
#[derive(Clone, PartialEq)]
pub(super) struct ViaFacts {
    at: Point,
    /// `None` when the via declares no net and follows the copper it touches.
    net: Option<ViaNet>,
    /// Land diameter, drill, authored protection and test-point marks: what fabrication builds.
    build: (i64, i64, Option<ViaProtection>, Flags),
}

/// One drilled opening. `name` uses the item names reported for the same object elsewhere:
/// a via UUID, `footprint-N:pad`, `footprint-N:npth:index` or `footprint-N:np_slot:index`.
#[derive(Clone, PartialEq)]
pub(super) struct Hole {
    pub(super) name: String,
    pub(super) contour: Contour,
    /// The copper layers it passes through; `None` for the whole board.
    pub(super) layers: Option<Vec<Uuid>>,
    /// For a via drill, what makes it a copy of another via; `None` for footprint holes.
    pub(super) via: Option<ViaFacts>,
}

impl Hole {
    /// Whether some copper layer has both holes.
    fn meets(&self, other: &Self) -> bool {
        match (&self.layers, &other.layers) {
            (Some(a), Some(b)) => a.iter().any(|layer| b.contains(layer)),
            _ => true,
        }
    }

    /// Whether both holes are vias that copy each other: one centre, the same layers, one
    /// net, and the same land, drill, protection and test-point marks, so that either can be
    /// removed. Vias on one centre and the same layers share their copper, so a via that
    /// declares no net matches any; two different declared nets keep them apart.
    fn duplicates(&self, other: &Self) -> bool {
        match (&self.via, &other.via) {
            (Some(a), Some(b)) => {
                a.at == b.at && self.layers == other.layers && a.build == b.build && (a.net.is_none() || b.net.is_none() || a.net == b.net)
            }
            _ => false,
        }
    }
}

/// The drilled openings of one projected footprint: plated pad drills and slots first, then
/// non-plated holes and slots, numbered as in the clearance items (1-based).
pub(super) fn footprint_holes<'a>(footprint: &'a FootprintView<'_>) -> impl Iterator<Item = Hole> + 'a {
    let id = &footprint.id;
    let pads = footprint.pads.iter().filter_map(move |pad| {
        let contour = match (pad.plated_slot, pad.drill_nm) {
            (Some(slot), _) => slot.contour(),
            (None, Some(drill)) if drill > 0 => Contour::capsule(pad.center, pad.center, drill as f64 / 2.),
            _ => return None,
        };
        Some(Hole { name: format!("{id}:{}", pad.number), contour, layers: None, via: None })
    });
    let npth = footprint.non_plated_holes.iter().enumerate().map(move |(index, hole)| Hole {
        name: format!("{id}:npth:{}", index + 1),
        contour: Contour::capsule(hole.center, hole.center, hole.diameter_nm as f64 / 2.),
        layers: None,
        via: None,
    });
    let slots = footprint.mechanical_slots.iter().enumerate().map(move |(index, slot)| Hole {
        name: format!("{id}:np_slot:{}", index + 1),
        contour: slot.contour(),
        layers: None,
        via: None,
    });
    pads.chain(npth).chain(slots)
}

/// Every via drill of the board, in authored via order, with the net each via declares.
fn via_holes(view: BoardView<'_>) -> impl Iterator<Item = Hole> + '_ {
    let local = &view.project().board.local_nets;
    view.vias().iter().map(move |via| Hole {
        name: via.id.to_string(),
        contour: Contour::capsule(via.at, via.at, via.drill_nm as f64 / 2.),
        layers: via.span_layers(),
        via: Some(ViaFacts {
            at: via.at,
            net: via.net_assignment.map(ViaNet::Assigned).or_else(|| local.copper(via.id).map(ViaNet::Local)),
            build: (via.diameter_nm, via.drill_nm, via.protection, via.test_points),
        }),
    })
}

/// Every drilled opening on the board, footprint drills and via drills, as `(name, contour)`
/// with the names DRC reports. For commands that add drills and must keep them out of
/// existing holes whatever the rules say.
pub(in crate::board) fn drilled_holes(view: BoardView<'_>) -> Vec<(String, Contour)> {
    view.footprints()
        .flat_map(|footprint| footprint_holes(&footprint).collect::<Vec<_>>())
        .chain(via_holes(view))
        .map(|hole| (hole.name, hole.contour))
        .collect()
}

/// Collect every footprint hole of the board for the synchronous checker.
pub(super) fn board_holes(view: BoardView<'_>) -> Vec<Hole> {
    view.footprints().flat_map(|footprint| footprint_holes(&footprint).collect::<Vec<_>>()).collect()
}

/// A resumable drill-spacing pass. Each step does a bounded number of candidate queries and
/// measurements against each hole's local neighbours. With the hole-to-hole rule unset the
/// pass still reports drills that overlap or touch, against a limit of zero.
pub(super) struct HoleCheck {
    holes: Vec<Hole>,
    tree: Tree,
    hole_to_hole: Option<i64>,
    hole_to_copper: Option<i64>,
    copper_layers: Vec<Uuid>,
    /// Copper items of each hole's own object (via land, pad lands and barrels), by name.
    owners: HashMap<String, Vec<usize>>,
    /// The hole being inspected; holes before it are finished.
    next: usize,
    /// The open candidate list of hole `next`, when a step stopped inside it.
    cursor: Option<Cursor>,
    /// Hole `next` has finished its hole-to-hole pass and needs its hole-to-copper pass.
    copper_next: bool,
}

impl HoleCheck {
    /// Capture footprint holes already collected by the caller, add the via drills and index
    /// them. Copper is indexed only when the hole-to-copper rule is set.
    pub(super) fn new(view: BoardView<'_>, geometry: &BoardGeometry, mut holes: Vec<Hole>, rules: &HoleSpacing) -> Self {
        let (hole_to_hole, hole_to_copper) = (rules.hole_to_hole_nm, rules.hole_to_copper_nm);
        holes.extend(via_holes(view));
        let tree = Tree::new(holes.iter().map(|hole| hole.contour.bounds()).collect());
        let mut owners = HashMap::<String, Vec<usize>>::new();
        let mut copper_layers = Vec::new();
        if hole_to_copper.is_some() && !holes.is_empty() {
            for (index, item) in geometry.items.iter().enumerate() {
                if matches!(item.kind, ObjectKind::Pad | ObjectKind::Via) {
                    owners.entry(item.name.clone()).or_default().push(index);
                }
            }
            copper_layers =
                view.layers().into_iter().filter(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper).map(|layer| layer.id).collect();
        }
        Self { holes, tree, hole_to_hole, hole_to_copper, copper_layers, owners, next: 0, cursor: None, copper_next: false }
    }

    /// Holes this pass inspects, for progress reporting.
    pub(super) fn len(&self) -> usize {
        self.holes.len()
    }

    /// Holes already inspected, for progress reporting.
    pub(super) fn done(&self) -> usize {
        self.next
    }

    /// Spend up to `budget` work units, returning true once every hole has been inspected.
    /// A candidate query costs one unit per started [`CANDIDATES_PER_UNIT`] candidates (at
    /// least one), and each measurement and each reported copper finding costs one unit, so a
    /// wide rule window is split across steps. The open candidate list, its offset, the
    /// nearest copper found so far and the reporting position carry over, and each finding is
    /// pushed exactly once. A query is indivisible: a step that cannot afford one still runs
    /// it, then yields. A zero budget does no work.
    pub(super) fn step(&mut self, geometry: &BoardGeometry, budget: usize, found: &mut Findings) -> bool {
        let mut remaining = budget;
        while self.next < self.holes.len() && remaining > 0 {
            let mut cursor = match self.cursor.take() {
                Some(cursor) => cursor,
                None => {
                    let cursor = self.open(self.next, self.copper_next, geometry);
                    remaining = remaining.saturating_sub(cursor.candidates.len().div_ceil(CANDIDATES_PER_UNIT).max(1));
                    cursor
                }
            };
            let take = remaining.min(cursor.candidates.len() - cursor.offset);
            for &candidate in &cursor.candidates[cursor.offset..cursor.offset + take] {
                if cursor.copper {
                    self.measure_copper(self.next, candidate, geometry, &mut cursor.nearest);
                } else if let Some(finding) = self.measure_pair(self.next, candidate) {
                    found.push(finding);
                }
            }
            cursor.offset += take;
            remaining -= take;
            if cursor.offset < cursor.candidates.len() {
                self.cursor = Some(cursor);
                break;
            }
            if cursor.copper {
                let nearest = &mut cursor.nearest;
                let report = cursor.report.get_or_insert_with(|| std::mem::take(nearest).into_iter().collect());
                let emit = remaining.min(report.len() - cursor.reported);
                self.report_copper(self.next, &report[cursor.reported..cursor.reported + emit], geometry, found);
                cursor.reported += emit;
                remaining -= emit;
                if cursor.reported < report.len() {
                    self.cursor = Some(cursor);
                    break;
                }
            }
            if !cursor.copper && self.hole_to_copper.is_some() {
                self.copper_next = true;
            } else {
                self.next += 1;
                self.copper_next = false;
            }
        }
        self.next == self.holes.len()
    }

    /// Query the candidates of hole `index` for one rule. Without a hole-to-copper rule the
    /// copper list is empty; without a hole-to-hole rule the hole list holds the holes whose
    /// bounds meet this hole's.
    fn open(&self, index: usize, copper: bool, geometry: &BoardGeometry) -> Cursor {
        let bounds = self.holes[index].contour.bounds();
        let candidates = match (copper, self.hole_to_hole, self.hole_to_copper) {
            (false, limit, _) => self.tree.candidates(bounds, limit.unwrap_or(0) as f64),
            (true, _, Some(limit)) => {
                geometry.candidates_near(bounds, limit as f64, self.holes[index].layers.as_deref().unwrap_or(&self.copper_layers))
            }
            _ => Vec::new(),
        };
        Cursor { copper, candidates, offset: 0, nearest: BTreeMap::new(), report: None, reported: 0 }
    }

    /// Measure hole `index` against candidate `other` under the hole-to-hole rule, or against
    /// a limit of zero when the rule is unset. Both `index` and `other` must be valid indices
    /// into `self.holes`. Returns `None` when `other <= index` (so each pair is visited once),
    /// when both holes belong to the same object or share no copper layer, or when their gap
    /// meets the limit without overlapping or touching. Overlapping or touching holes always
    /// violate, with or without a rule, and two vias that duplicate each other are named so
    /// one can be removed.
    pub(super) fn measure_pair(&self, index: usize, other: usize) -> Option<Violation> {
        let (hole, near) = (&self.holes[index], &self.holes[other]);
        let limit = self.hole_to_hole.unwrap_or(0);
        if other <= index || near.name == hole.name || !hole.meets(near) {
            return None;
        }
        let gap = hole.contour.gap(&near.contour);
        if !violates(gap, limit) {
            return None;
        }
        let message = if hole.duplicates(near) {
            let (first, second) = if hole.name <= near.name { (hole, near) } else { (near, hole) };
            format!("Vias {} and {} are on the same position, net and layers; remove one of them", first.name, second.name)
        } else if gap > 0. {
            format!("Hole-to-hole distance {} is below the {} rule", mm(gap), mm(limit as f64))
        } else if self.hole_to_hole.is_some() {
            format!("Drilled holes overlap or touch; distance {} is below the {} rule", mm(0.), mm(limit as f64))
        } else {
            "Drilled holes overlap or touch".to_owned()
        };
        Some(violation(Kind::HoleToHole, message, super::Measure::new(gap, limit), (&hole.name, &hole.contour), (&near.name, &near.contour)))
    }

    /// The holes this pass inspects, in report order.
    pub(super) fn holes(&self) -> &[Hole] {
        &self.holes
    }

    /// Copper layers the hole-to-copper rule searches; empty when that rule is unset.
    pub(super) fn copper_layers(&self) -> &[Uuid] {
        &self.copper_layers
    }

    /// Hole indices within the hole-to-hole window of hole `index`, ascending; with the rule
    /// unset the window is the hole's own bounds. [`Self::step`] measures hole `index` against exactly these.
    pub(super) fn pair_candidates(&self, index: usize, geometry: &BoardGeometry) -> Vec<usize> {
        self.open(index, false, geometry).candidates
    }

    /// Copper item indices within the hole-to-copper window of hole `index`; empty when the
    /// rule is unset. [`Self::step`] measures hole `index` against exactly these.
    pub(super) fn copper_candidates(&self, index: usize, geometry: &BoardGeometry) -> Vec<usize> {
        self.open(index, true, geometry).candidates
    }

    /// The hole-to-copper findings [`Self::step`] reports for hole `index`, in the same order:
    /// one per copper object, by name.
    pub(super) fn copper_findings(&self, index: usize, geometry: &BoardGeometry) -> Vec<Violation> {
        let mut nearest = BTreeMap::new();
        for candidate in self.copper_candidates(index, geometry) {
            self.measure_copper(index, candidate, geometry, &mut nearest);
        }
        nearest.iter().map(|(name, &(gap, candidate))| self.copper_violation(index, name, gap, candidate, geometry)).collect()
    }

    /// Record copper candidate `candidate` in `nearest` when it is of another net, or of no
    /// net, and closer than the hole-to-copper limit to hole `index`. The hole's own lands and
    /// barrel, copper on the same physical island or the same single resolved net as them, and
    /// copper on layers the hole does not pass through are excluded. Only the nearest land of each copper object is kept.
    fn measure_copper(&self, index: usize, candidate: usize, geometry: &BoardGeometry, nearest: &mut BTreeMap<String, (f64, usize)>) {
        let hole = &self.holes[index];
        let Some(limit) = self.hole_to_copper else { return };
        let owners = self.owners.get(&hole.name).map_or(&[][..], Vec::as_slice);
        let item = &geometry.items[candidate];
        if item.mechanical
            || !matches!(item.kind, ObjectKind::Pad | ObjectKind::Track | ObjectKind::Via)
            || item.name == hole.name
            // The index also returns copper on other layers for an object that spans several.
            || hole.layers.as_ref().is_some_and(|layers| !item.layers.iter().any(|layer| layers.contains(layer)))
            || owners.iter().any(|&owner| same_net(&geometry.items[owner], item))
        {
            return;
        }
        let gap = hole.contour.clearance_gap(&item.contour, hole.contour.gap(&item.contour), limit as f64);
        if violates(gap, limit) && nearest.get(item.name.as_str()).is_none_or(|(best, _)| gap < *best) {
            nearest.insert(item.name.clone(), (gap, candidate));
        }
    }

    /// Push one hole-to-copper finding per recorded copper object of hole `index`, in order.
    fn report_copper(&self, index: usize, nearest: &[(String, (f64, usize))], geometry: &BoardGeometry, found: &mut Findings) {
        for (name, (gap, candidate)) in nearest {
            found.push(self.copper_violation(index, name, *gap, *candidate, geometry));
        }
    }

    /// The finding for copper object `name`, whose nearest violating land is `candidate`.
    fn copper_violation(&self, index: usize, name: &str, gap: f64, candidate: usize, geometry: &BoardGeometry) -> Violation {
        let hole = &self.holes[index];
        let limit = self.hole_to_copper.unwrap_or_default();
        let message = if gap <= 0. {
            format!("Drilled hole touches copper of another net; distance {} is below the {} rule", mm(0.), mm(limit as f64))
        } else {
            format!("Hole-to-copper distance {} is below the {} rule", mm(gap), mm(limit as f64))
        };
        violation(
            Kind::HoleToCopper,
            message,
            super::Measure::new(gap, limit),
            (&hole.name, &hole.contour),
            (name, &geometry.items[candidate].contour),
        )
    }
}

/// One rule's candidate list for the hole being inspected, resumable across steps.
struct Cursor {
    copper: bool,
    candidates: Vec<usize>,
    offset: usize,
    /// Nearest violating land per copper object, by name; used only when `copper`.
    nearest: BTreeMap<String, (f64, usize)>,
    /// `nearest` in name order once every candidate is measured, and how much is reported.
    report: Option<Vec<(String, (f64, usize))>>,
    reported: usize,
}

/// Candidates collected per budget unit by one query. Collecting a candidate is one bounds
/// test, a push and its share of a sort, far cheaper than measuring a contour gap (one unit),
/// so a query that returns a few thousand candidates costs a few dozen units.
const CANDIDATES_PER_UNIT: usize = 64;

/// A strict minimum: equality passes, while contact or overlap fails even at a zero limit.
pub(in crate::board) fn violates(gap: f64, limit: i64) -> bool {
    gap <= 0. || gap < limit as f64
}

/// Copper on the hole owner's physical island, or on its one resolved net, is the same net.
/// Unknown or conflicting membership never proves it.
pub(in crate::board) fn same_net(owner: &Item, copper: &Item) -> bool {
    owner.island == copper.island || (owner.intended_nets.len() == 1 && owner.intended_nets == copper.intended_nets)
}

/// Name both objects in canonical order and mark the middle of the gap between them.
/// Circular sweeps use [`arc_gap_midpoint`]; other copper keeps [`Contour::gap_midpoint`].
fn violation(kind: Kind, message: String, measure: super::Measure, a: (&str, &Contour), b: (&str, &Contour)) -> Violation {
    let (first, second) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    let at: Point = match (first.1.arc_geometry(), second.1.arc_geometry()) {
        (None, Some(arc)) => arc_gap_midpoint(first.1, arc),
        (Some(arc), None) => arc_gap_midpoint(second.1, arc),
        _ => first.1.gap_midpoint(second.1),
    };
    Violation { kind, message, at, items: vec![first.0.to_owned(), second.0.to_owned()], clearance: None, nets: Vec::new(), measure: Some(measure) }
}

/// Mark the middle of the gap between a hole and a circular copper sweep. The hole core is
/// its centre or, for a slot, its cap-centre segment. [`nearest_segment_arc_pair`] finds the
/// nearest centreline points, then each is moved out to its own boundary (drill edge and
/// copper edge). Overlapping boundaries still give the midpoint of those two edge points,
/// which lies inside the overlap.
fn arc_gap_midpoint(hole: &Contour, arc: &ArcGeometry) -> Point {
    let core = hole.vertices();
    let (p, q) = nearest_segment_arc_pair(as_f64(core[0]), as_f64(core[1]), arc);
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    let length = dx.hypot(dy);
    if length == 0. {
        return Point { x_nm: q.0.round() as i64, y_nm: q.1.round() as i64 };
    }
    let (ux, uy) = (dx / length, dy / length);
    let drill = (p.0 + ux * hole.radius, p.1 + uy * hole.radius);
    let copper = (q.0 - ux * arc.half_width(), q.1 - uy * arc.half_width());
    Point { x_nm: ((drill.0 + copper.0) / 2.).round() as i64, y_nm: ((drill.1 + copper.1) / 2.).round() as i64 }
}

/// The nearest pair `(on segment a–b, on the sweep's centreline)`, chosen directly from every
/// place the minimum can occur: segment ends projected onto the sweep, sweep ends projected
/// onto the segment, the segment's closest approach to the circle when its angle lies inside
/// the sweep, and segment–circle crossings inside the sweep (distance zero). Ties keep the
/// first candidate in that order, so the result is deterministic.
fn nearest_segment_arc_pair(a: (f64, f64), b: (f64, f64), arc: &ArcGeometry) -> ((f64, f64), (f64, f64)) {
    let (cx, cy) = arc.center();
    let radius = arc.radius();
    let on_circle = |p: (f64, f64)| {
        let (dx, dy) = (p.0 - cx, p.1 - cy);
        let distance = dx.hypot(dy);
        (distance > 0. && arc.contains_angle(dy.atan2(dx))).then(|| (cx + dx / distance * radius, cy + dy / distance * radius))
    };
    let mut candidates = vec![(a, nearest_on_arc(arc, a)), (b, nearest_on_arc(arc, b))];
    for end in [as_f64(arc.start_point()), as_f64(arc.end_point())] {
        candidates.push((nearest_on_segment(a, b, end), end));
    }
    let foot = nearest_on_segment(a, b, (cx, cy));
    if let Some(q) = on_circle(foot) {
        candidates.push((foot, q));
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    if length > 0. {
        // |a + t·d − c|² = R² as a quadratic in t.
        let (fx, fy) = (a.0 - cx, a.1 - cy);
        let half_b = fx * dx + fy * dy;
        let discriminant = half_b * half_b - length * (fx * fx + fy * fy - radius * radius);
        if discriminant >= 0. {
            for t in [(-half_b - discriminant.sqrt()) / length, (-half_b + discriminant.sqrt()) / length] {
                let crossing = (a.0 + t * dx, a.1 + t * dy);
                if (0. ..=1.).contains(&t)
                    && let Some(q) = on_circle(crossing)
                {
                    candidates.push((crossing, q));
                }
            }
        }
    }
    let squared = |(p, q): &((f64, f64), (f64, f64))| (q.0 - p.0).powi(2) + (q.1 - p.1).powi(2);
    candidates.into_iter().reduce(|best, next| if squared(&next) < squared(&best) { next } else { best }).unwrap_or((a, nearest_on_arc(arc, a)))
}

/// The point of the sweep's centreline nearest `p`: the radial projection when its angle
/// lies inside the sweep, otherwise the nearer authored endpoint.
fn nearest_on_arc(arc: &ArcGeometry, p: (f64, f64)) -> (f64, f64) {
    let (cx, cy) = arc.center();
    let (dx, dy) = (p.0 - cx, p.1 - cy);
    let distance = dx.hypot(dy);
    if distance > 0. && arc.contains_angle(dy.atan2(dx)) {
        return (cx + dx / distance * arc.radius(), cy + dy / distance * arc.radius());
    }
    let (start, end) = (as_f64(arc.start_point()), as_f64(arc.end_point()));
    let squared = |t: (f64, f64)| (t.0 - p.0).powi(2) + (t.1 - p.1).powi(2);
    if squared(start) <= squared(end) { start } else { end }
}

/// The point of segment `a`–`b` nearest `p`; a degenerate segment is the point `a`.
fn nearest_on_segment(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    if length == 0. {
        return a;
    }
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0., 1.);
    (a.0 + t * dx, a.1 + t * dy)
}

fn as_f64(point: Point) -> (f64, f64) {
    (point.x_nm as f64, point.y_nm as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::arc::{ArcTrack, Direction};

    /// A hole beside a quarter arc is marked in the gap, not at the arc's midpoint.
    #[test]
    fn hole_to_arc_marker_lies_in_the_gap() {
        let at = |x_nm, y_nm| Point { x_nm, y_nm };
        let arc = ArcTrack {
            id: Uuid::from_u128(1),
            layer: Uuid::from_u128(2),
            width_nm: 200_000,
            center: at(0, 0),
            start: at(10_000_000, 0),
            end: at(0, 10_000_000),
            direction: Direction::Clockwise,
        };
        let copper = Contour::from_arc(ArcGeometry::from_track(&arc).unwrap());
        let hole = Contour::capsule(at(10_500_000, 0), at(10_500_000, 0), 150_000.);
        let marker = violation(Kind::HoleToCopper, String::new(), super::super::Measure::new(0., 0), ("arc", &copper), ("hole", &hole)).at;
        // Drill edge at 10.35 mm, copper edge at 10.1 mm.
        assert_eq!(marker, at(10_225_000, 0));
        let slot = Contour::capsule(at(10_500_000, -1_000_000), at(10_500_000, 1_000_000), 150_000.);
        let marker = violation(Kind::HoleToCopper, String::new(), super::super::Measure::new(0., 0), ("hole", &slot), ("arc", &copper)).at;
        assert!((marker.x_nm - 10_225_000).abs() <= 2 && marker.y_nm.abs() <= 2, "{marker:?}");
        // A slot centred on the arc's centre: the gap is between (0, 9) and (0, 10) mm.
        let slot = Contour::capsule(at(0, -9_000_000), at(0, 9_000_000), 150_000.);
        let marker = violation(Kind::HoleToCopper, String::new(), super::super::Measure::new(0., 0), ("hole", &slot), ("arc", &copper)).at;
        assert_eq!(marker, at(0, 9_525_000));
        // A slot crossing the sweep's chord: the gap is about 0.316 mm beyond its (5, 8) mm end.
        let slot = Contour::capsule(at(-5_000_000, 8_000_000), at(5_000_000, 8_000_000), 150_000.);
        let marker = violation(Kind::HoleToCopper, String::new(), super::super::Measure::new(0., 0), ("hole", &slot), ("arc", &copper)).at;
        assert!((marker.x_nm - 5_163_245).abs() <= 2 && (marker.y_nm - 8_261_191).abs() <= 2, "{marker:?}");
    }
}
