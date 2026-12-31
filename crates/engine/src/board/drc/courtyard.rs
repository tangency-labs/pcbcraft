//! Courtyard overlap decisions shared by the synchronous check and the resumable job.
//!
//! A footprint's courtyard is the union of its courtyard graphics on its placement side.
//! Rectangles and closed polylines are decided exactly from their transformed corners, using
//! integer orientation tests. A finding requires the interiors of two same-side courtyards to
//! overlap, which includes containment; boundaries that only touch along an edge or at a vertex
//! are allowed. So is an overlap no deeper than the whole-nanometre rounding slack
//! ([`ROUNDING_SLACK_NM`]): rotated corners are stored in whole nanometres, so two courtyards
//! placed edge to edge at an angle can cross by a fraction of a nanometre. Bounding boxes only
//! select candidate pairs.
//!
//! Circles and arcs (drawn as polygonized curves), open lines or polylines, text, and degenerate
//! or self-intersecting polygons are unsupported. Their combined bounds keep the previous
//! conservative comparison, and such a finding says that it is conservative. Footprints without
//! courtyard graphics are not checked.
//!
//! Each courtyard graphic also claims a height band above the board, by default from the surface
//! up without limit. Two outlines conflict only when their plan interiors overlap and their bands
//! share a positive thickness, so a low part may sit under a raised one. A finding between outlines
//! that carry a band names both bands.
use super::{BoardView, CopperKeepouts, Findings, Kind, Restriction, Violation};
use crate::{
    board::{
        clearance::ROUNDING_SLACK_NM,
        definition::{FootprintDefinition, GraphicPurpose, HeightBand},
        view::FootprintView,
    },
    schematic::Point,
};
use std::cmp::Ordering;

/// `[min_x, min_y, max_x, max_y]` in board nanometers.
type Bounds = [i64; 4];

/// Scale applied to both outlines before one is shrunk to measure an overlap's depth. A shrunk
/// corner is rounded to the scaled grid, so the shrink adds one scaled unit (1/1024 nm) to the
/// depth: rounding moves a corner less than that, and every edge still moves at least the full
/// depth inward.
const SHRINK_SCALE: i64 = 1_024;

/// Message for an exact interior overlap; kept stable for existing clients.
const OVERLAP: &str = "Footprint courtyards overlap";
/// Message when unsupported courtyard geometry was compared by its bounds.
const CONSERVATIVE: &str = "Footprint courtyard bounds overlap; unsupported courtyard geometry is compared conservatively";

/// One footprint's courtyard captured from a resolved placement, independent of the snapshot.
/// Equal captures give equal overlap decisions against any other courtyard.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Courtyard {
    id: String,
    bottom: bool,
    /// Bounds of every courtyard graphic: the pair candidate filter and rule-area anchor.
    bounds: Bounds,
    /// Combined bounds of positive-thickness courtyard graphics for conservative overlap.
    height_bounds: Option<Bounds>,
    /// Smallest band containing every positive-thickness courtyard graphic of this footprint,
    /// precomputed once during capture so pair checks never re-fold polygon bands. `None` when
    /// every courtyard graphic has zero thickness.
    height: Option<HeightBand>,
    /// Whether any positive-thickness courtyard graphic on this footprint recorded an explicit height bound.
    height_explicit: bool,
    /// Supported graphics as simple polygons with positive orientation.
    polygons: Vec<Polygon>,
    /// Combined bounds of graphics that cannot be decided exactly (for rule areas).
    unsupported: Option<Bounds>,
    /// Combined bounds of positive-thickness unsupported graphics for conservative overlap.
    unsupported_height_bounds: Option<Bounds>,
    /// The smallest band containing every positive-thickness unsupported graphic's band.
    unsupported_height: Option<HeightBand>,
    /// Whether any positive-thickness unsupported courtyard graphic recorded an explicit height bound.
    unsupported_height_explicit: bool,
}

impl Courtyard {
    /// Capture the placement's transformed courtyard graphics. Returns `None` when the
    /// footprint has no courtyard points, so it takes no part in courtyard checking.
    pub(super) fn capture(footprint: &FootprintView) -> Option<Self> {
        let mut polygons = Vec::new();
        let mut unsupported = None;
        let mut unsupported_height_bounds = None;
        let mut unsupported_height: Option<HeightBand> = None;
        let mut unsupported_height_explicit = false;
        let mut height_bounds = None;
        let mut height: Option<HeightBand> = None;
        let mut height_explicit = false;
        for graphic in footprint.graphics.iter().filter(|graphic| graphic.purpose == GraphicPurpose::Courtyard) {
            match (graphic.exact && graphic.closed).then(|| Polygon::new(&graphic.points)).flatten() {
                Some(polygon) => {
                    if graphic.height.has_positive_thickness() {
                        height_bounds = join(height_bounds, Some(polygon.bounds));
                        height = Some(height.map_or(graphic.height, |band| band.union(graphic.height)));
                        height_explicit |= graphic.height_explicit;
                    }
                    polygons.push(Polygon { height: graphic.height, height_explicit: graphic.height_explicit, ..polygon });
                }
                None => {
                    if let Some(graphic_bounds) = bounds(&graphic.points) {
                        unsupported = join(unsupported, Some(graphic_bounds));
                        if graphic.height.has_positive_thickness() {
                            unsupported_height_bounds = join(unsupported_height_bounds, Some(graphic_bounds));
                            unsupported_height = Some(unsupported_height.map_or(graphic.height, |band| band.union(graphic.height)));
                            unsupported_height_explicit |= graphic.height_explicit;
                            height_bounds = join(height_bounds, Some(graphic_bounds));
                            height = Some(height.map_or(graphic.height, |band| band.union(graphic.height)));
                            height_explicit |= graphic.height_explicit;
                        }
                    }
                }
            }
        }
        let all = polygons.iter().map(|polygon| polygon.bounds).fold(unsupported, |all, b| join(all, Some(b)))?;
        Some(Self {
            id: footprint.id.clone(),
            bottom: footprint.bottom,
            bounds: all,
            height_bounds,
            height,
            height_explicit,
            polygons,
            unsupported,
            unsupported_height_bounds,
            unsupported_height,
            unsupported_height_explicit,
        })
    }

    /// The footprint item name (`footprint-N`) this courtyard belongs to.
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    /// Bounds of every courtyard graphic, `[min_x, min_y, max_x, max_y]` in board nanometers.
    pub(super) fn bounds(&self) -> Bounds {
        self.bounds
    }

    /// Whether the courtyard is on the bottom side; only same-side courtyards can overlap.
    pub(super) fn bottom(&self) -> bool {
        self.bottom
    }

    /// The courtyard as contours for containment tests: each supported polygon exactly, plus
    /// the combined bounds of unsupported graphics as one conservative rectangle.
    pub(super) fn contours(&self) -> Vec<crate::board::geometry::Contour> {
        use crate::board::geometry::Contour;
        let exact = self.polygons.iter().map(|polygon| Contour::polygon(polygon.points.clone().into(), 0));
        let conservative = self
            .unsupported
            .map(|[x, y, x2, y2]| Contour::quadrilateral([(x, y), (x2, y), (x2, y2), (x, y2)].map(|(x_nm, y_nm)| Point { x_nm, y_nm })));
        exact.chain(conservative).collect()
    }

    /// A placement restriction uses the courtyard on the component's mounting face.
    /// Its owner may occupy the area itself.
    pub(super) fn check_rule_areas(&self, view: BoardView<'_>, keepouts: &CopperKeepouts, found: &mut Findings) {
        self.check_rule_areas_of(view, keepouts, None, found);
    }

    /// [`Self::check_rule_areas`], limited to areas owned by `only_owner` when given, so that
    /// hits from other owners never take a place in the bounded findings.
    pub(super) fn check_rule_areas_of(&self, view: BoardView<'_>, keepouts: &CopperKeepouts, only_owner: Option<&str>, found: &mut Findings) {
        if !keepouts.has(Restriction::Footprints) {
            return;
        }
        let Some(setup) = view.setup() else { return };
        let mut position = setup.copper_stack();
        let Some(layer) = (if self.bottom { position.last() } else { position.next() }) else { return };
        use crate::board::geometry::Contour;
        let layers = [layer.layer];
        let mut seen = std::collections::BTreeSet::new();
        let exact = self.polygons.iter().map(|polygon| (Contour::polygon(polygon.points.clone().into(), 0), false));
        let conservative = self.unsupported.and_then(|[x, y, x2, y2]| {
            (x < x2 && y < y2).then(|| {
                let corners = [(x, y), (x2, y), (x2, y2), (x, y2)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
                (Contour::quadrilateral(corners), true)
            })
        });
        for (contour, conservative) in exact.chain(conservative) {
            for hit in keepouts.matches(&contour, &layers, Restriction::Footprints, &[], Some(&self.id)) {
                match hit.map(|hit| (hit.owner, hit.name)) {
                    Ok((owner, _)) if only_owner.is_some_and(|only| only != owner) => {}
                    Ok((owner, name)) if seen.insert((owner, name)) => found.push(Violation {
                        origin: super::Origin::Standard,
                        kind: Kind::RuleArea,
                        message: if conservative {
                            format!("Courtyard bounds overlap {name}; unsupported courtyard geometry is compared conservatively.")
                        } else {
                            format!("Footprint courtyard overlaps {name}.")
                        },
                        at: Point { x_nm: (self.bounds[0] + self.bounds[2]) / 2, y_nm: (self.bounds[1] + self.bounds[3]) / 2 },
                        items: vec![owner.into(), self.id.clone()],
                        clearance: None,
                        nets: Vec::new(),
                        measure: None,
                    }),
                    Err(message) => BoardView::rule_area_error(message, found),
                    _ => {}
                }
            }
        }
    }

    /// Report the pair when same-side courtyards overlap by more than [`ROUNDING_SLACK_NM`], as
    /// the design check does. See [`Self::overlap_beyond`].
    pub(super) fn overlap(&self, other: &Self) -> Option<Violation> {
        self.overlap_beyond(other, ROUNDING_SLACK_NM)
    }

    /// Whether same-side courtyards overlap at all, without the rounding slack. Placement tools
    /// decide legality with this, so a spot they accept never adds a design-check finding.
    pub(super) fn overlaps_strictly(&self, other: &Self) -> bool {
        self.overlap_beyond(other, 0.).is_some()
    }

    /// Report the pair when same-side courtyards overlap. An exact interior overlap of
    /// supported polygons deeper than `slack_nm` wins (any overlap at zero slack); otherwise
    /// unsupported bounds are compared conservatively against the other footprint's whole
    /// courtyard. Items keep `self` before `other`.
    fn overlap_beyond(&self, other: &Self, slack_nm: f64) -> Option<Violation> {
        if self.bottom != other.bottom || !bounds_overlap(self.bounds, other.bounds) {
            return None;
        }
        let exact = self
            .polygons
            .iter()
            .flat_map(|a| other.polygons.iter().map(move |b| (a, b)))
            .filter(|(a, b)| a.height.meets(b.height) && bounds_overlap(a.bounds, b.bounds))
            .find_map(|(a, b)| a.overlap_beyond(b, slack_nm).map(|at| (at, a.height, b.height, a.height_explicit || b.height_explicit)));
        let (message, at, heights, explicit) = match exact {
            Some((at, a, b, explicit)) => (OVERLAP, at, (a, b), explicit),
            None => {
                // Each branch keeps `self`'s band first, matching the order of the reported items,
                // reads precomputed positive-thickness height bands without re-folding polygons,
                // and skips sides whose outlines all have zero thickness.
                let self_unsupported = self
                    .unsupported_height_bounds
                    .zip(self.unsupported_height)
                    .zip(other.height_bounds.zip(other.height))
                    .filter(|&((a, ah), (b, bh))| ah.meets(bh) && bounds_overlap(a, b))
                    .map(|((a, ah), (b, bh))| (a, b, (ah, bh), self.unsupported_height_explicit || other.height_explicit));
                let other_unsupported = || {
                    other
                        .unsupported_height_bounds
                        .zip(other.unsupported_height)
                        .zip(self.height_bounds.zip(self.height))
                        .filter(|&((b, bh), (a, ah))| bh.meets(ah) && bounds_overlap(b, a))
                        .map(|((b, bh), (a, ah))| (b, a, (ah, bh), self.height_explicit || other.unsupported_height_explicit))
                };
                let (a, b, heights, explicit) = self_unsupported.or_else(other_unsupported)?;
                let at = Point { x_nm: (a[0].max(b[0]) + a[2].min(b[2])) / 2, y_nm: (a[1].max(b[1]) + a[3].min(b[3])) / 2 };
                (CONSERVATIVE, at, heights, explicit)
            }
        };
        let message = if !explicit && heights.0.is_default() && heights.1.is_default() {
            message.to_owned()
        } else {
            format!("{message} in height: {} and {}", heights.0.describe(), heights.1.describe())
        };
        Some(Violation {
            origin: super::Origin::Standard,
            kind: Kind::CourtyardOverlap,
            message,
            at,
            items: vec![self.id.clone(), other.id.clone()],
            clearance: None,
            nets: Vec::new(),
            measure: None,
        })
    }
}

/// The largest distance from the footprint origin to any courtyard point of `definition`, in
/// nanometers, rounded up with a margin for nearest-nanometer placement rounding; `None` when the
/// definition has no courtyard graphics. Mirroring and rotation about the origin keep these
/// distances, so every placement's courtyard lies inside the square of this half-width around
/// its center. That square is a neighbour filter that needs no resolved placement geometry.
pub(super) fn reach_nm(definition: &FootprintDefinition) -> Option<i64> {
    let length = |x: i64, y: i64| (x as f64).hypot(y as f64);
    let rectangles =
        definition.graphics.iter().filter(|graphic| graphic.purpose == GraphicPurpose::Courtyard).map(|graphic| {
            length(graphic.center.x_nm, graphic.center.y_nm) + length(graphic.width_nm.abs() / 2 + 1, graphic.height_nm.abs() / 2 + 1)
        });
    let artwork = definition
        .artwork
        .iter()
        .filter(|artwork| artwork.purpose == GraphicPurpose::Courtyard)
        .flat_map(|artwork| artwork.graphic.paths())
        .flatten()
        .map(|point| length(point.x_nm, point.y_nm));
    rectangles.chain(artwork).reduce(f64::max).map(|reach| (reach.ceil() as i64).saturating_add(2))
}

/// A simple polygon whose interior lies on the positive side of each edge (`cross > 0`).
#[derive(Clone, Debug, PartialEq)]
struct Polygon {
    points: Vec<Point>,
    bounds: Bounds,
    /// The vertical space this outline claims.
    height: HeightBand,
    /// Whether this outline explicitly recorded a height bound.
    height_explicit: bool,
}

/// Where a point lies relative to a polygon, decided exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Location {
    Outside,
    Inside,
    Vertex(usize),
    /// Strictly between the ends of edge `i`, from vertex `i` to vertex `i + 1`.
    Edge(usize),
}

impl Polygon {
    /// Normalize a closed path: drop repeated points (including a closing copy of the first
    /// point) and straight-through vertices, and orient the interior positively. Returns `None`
    /// for fewer than three corners, zero area, a zero-width spike or a self-intersection.
    fn new(path: &[Point]) -> Option<Self> {
        let mut points: Vec<Point> = Vec::with_capacity(path.len());
        for &point in path {
            if points.last() != Some(&point) {
                points.push(point);
            }
        }
        while points.len() > 1 && points.first() == points.last() {
            points.pop();
        }
        let n = points.len();
        if n < 3 {
            return None;
        }
        let mut kept = Vec::with_capacity(n);
        for i in 0..n {
            let (u, v, w) = (points[(i + n - 1) % n], points[i], points[(i + 1) % n]);
            if cross(u, v, w) == 0 {
                if dot(u, v, w) > 0 {
                    return None;
                }
                continue;
            }
            kept.push(v);
        }
        if kept.len() < 3 {
            return None;
        }
        let area: i128 = (0..kept.len()).map(|i| det(kept[i], kept[(i + 1) % kept.len()])).sum();
        match area.cmp(&0) {
            Ordering::Equal => return None,
            Ordering::Less => kept.reverse(),
            Ordering::Greater => {}
        }
        let polygon = Self { bounds: bounds(&kept)?, points: kept, height: HeightBand::default(), height_explicit: false };
        polygon.is_simple().then_some(polygon)
    }

    /// Edge `i` runs from vertex `i` to the next vertex, wrapping around.
    fn edge(&self, i: usize) -> (Point, Point) {
        (self.points[i], self.points[(i + 1) % self.points.len()])
    }

    /// Non-adjacent edges must not meet; adjacent edges meet only at their shared corner
    /// because straight-through and spike vertices were removed.
    fn is_simple(&self) -> bool {
        let n = self.points.len();
        (0..n).all(|i| {
            (i + 2..n).filter(|&j| !(i == 0 && j == n - 1)).all(|j| {
                let ((a, b), (c, d)) = (self.edge(i), self.edge(j));
                !segments_meet(a, b, c, d)
            })
        })
    }

    /// Classify `p` with exact integer predicates; boundary contact is distinct from interior.
    fn locate(&self, p: Point) -> Location {
        if let Some(i) = self.points.iter().position(|&v| v == p) {
            return Location::Vertex(i);
        }
        let mut winding = 0i32;
        for i in 0..self.points.len() {
            let (a, b) = self.edge(i);
            let side = cross(a, b, p);
            if side == 0 && within(a, b, p) {
                return Location::Edge(i);
            }
            if a.y_nm <= p.y_nm {
                if b.y_nm > p.y_nm && side > 0 {
                    winding += 1;
                }
            } else if b.y_nm <= p.y_nm && side < 0 {
                winding -= 1;
            }
        }
        if winding == 0 { Location::Outside } else { Location::Inside }
    }

    /// The open interior sector at a vertex, from the outgoing edge round to the incoming one.
    fn vertex_sector(&self, i: usize) -> Sector {
        let n = self.points.len();
        let (u, v, w) = (self.points[(i + n - 1) % n], self.points[i], self.points[(i + 1) % n]);
        Sector { start: direction(v, w), end: direction(v, u) }
    }

    /// The open interior half-plane at a point strictly inside edge `i`.
    fn edge_sector(&self, i: usize) -> Sector {
        let (a, b) = self.edge(i);
        Sector { start: direction(a, b), end: direction(b, a) }
    }

    /// The interior sector of this polygon at `p`, when `p` lies on its boundary.
    fn sector_at(&self, location: Location) -> Option<Sector> {
        match location {
            Location::Vertex(i) => Some(self.vertex_sector(i)),
            Location::Edge(i) => Some(self.edge_sector(i)),
            Location::Inside | Location::Outside => None,
        }
    }

    /// A board point inside both interiors, or `None` when the polygons are disjoint or only
    /// touch. Interiors overlap exactly when edges cross properly, a vertex of one lies strictly
    /// inside the other, or the two interior sectors overlap at a boundary contact point.
    fn overlap_witness(&self, other: &Self) -> Option<Point> {
        for i in 0..self.points.len() {
            let (a, b) = self.edge(i);
            for j in 0..other.points.len() {
                let (c, d) = other.edge(j);
                if crosses_properly(a, b, c, d) {
                    return Some(intersection(a, b, c, d));
                }
            }
        }
        for (polygon, against) in [(self, other), (other, self)] {
            for (i, &v) in polygon.points.iter().enumerate() {
                let location = against.locate(v);
                if location == Location::Inside {
                    return Some(v);
                }
                if let Some(sector) = against.sector_at(location)
                    && sector.overlaps(&polygon.vertex_sector(i))
                {
                    return Some(v);
                }
            }
        }
        None
    }

    /// A board point inside both interiors when they overlap by more than
    /// [`ROUNDING_SLACK_NM`], or `None` when they are disjoint, only touch, or cross only by
    /// the rounding of their corners to whole nanometres, as the design check decides.
    #[cfg(test)]
    fn significant_overlap(&self, other: &Self) -> Option<Point> {
        self.overlap_beyond(other, ROUNDING_SLACK_NM)
    }

    /// A board point inside both interiors when they overlap by more than `slack_nm`; a slack
    /// of zero or less is the exact [`Self::overlap_witness`].
    fn overlap_beyond(&self, other: &Self, slack_nm: f64) -> Option<Point> {
        let at = self.overlap_witness(other)?;
        (slack_nm <= 0. || self.overlaps_deeper_than(other, slack_nm)).then_some(at)
    }

    /// Whether two overlapping polygons still overlap when either is shrunk inward by more
    /// than `depth_nm`. A thin sliver along a shared edge vanishes; containment, a crossing and
    /// a narrow arm reaching into the other outline remain. A polygon too small or too detailed
    /// to shrink cleanly is compared through the other one alone, and still counts when every
    /// corner of it lies strictly inside the other outline, as a contained thin outline does.
    /// When neither shrinks, or the outlines are too far out to scale, the overlap counts, so
    /// the check never hides one it cannot measure.
    fn overlaps_deeper_than(&self, other: &Self, depth_nm: f64) -> bool {
        let (Some(a), Some(b)) = (self.scaled(), other.scaled()) else { return true };
        // One scaled unit more than the depth covers rounding the shrunk corners, so an overlap
        // of exactly `depth_nm` passes; one deeper by less than 1/1024 nm can pass too.
        let depth = depth_nm * SHRINK_SCALE as f64 + 1.;
        let inside = |thin: &Self, around: &Self| thin.points.iter().all(|&v| around.locate(v) == Location::Inside);
        match (a.shrunk(depth), b.shrunk(depth)) {
            (None, None) => true,
            (inner_a, inner_b) => {
                let deep_a = inner_a.map_or_else(|| inside(self, other), |inner| inner.overlap_witness(&b).is_some());
                let deep_b = inner_b.map_or_else(|| inside(other, self), |inner| a.overlap_witness(&inner).is_some());
                deep_a || deep_b
            }
        }
    }

    /// This outline with every coordinate multiplied by [`SHRINK_SCALE`], or `None` when a
    /// coordinate would overflow.
    fn scaled(&self) -> Option<Self> {
        let points = self
            .points
            .iter()
            .map(|point| Some(Point { x_nm: point.x_nm.checked_mul(SHRINK_SCALE)?, y_nm: point.y_nm.checked_mul(SHRINK_SCALE)? }))
            .collect::<Option<Vec<_>>>()?;
        Self::new(&points)
    }

    /// This outline with every edge moved `depth` inward and each corner at the meeting of its
    /// moved edges, rounded to whole units. `None` when an edge would turn round or vanish, the
    /// outline would fold over itself or lose its area: the outline is thinner than twice
    /// `depth` somewhere, or a corner is too sharp to move cleanly.
    fn shrunk(&self, depth: f64) -> Option<Self> {
        let n = self.points.len();
        // Unit normal pointing into the interior, which lies left of each edge.
        let inward = |(a, b): (Point, Point)| {
            let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
            let length = dx.hypot(dy);
            (-dy / length, dx / length)
        };
        let mut points = Vec::with_capacity(n);
        for i in 0..n {
            let (before, after) = (inward(self.edge((i + n - 1) % n)), inward(self.edge(i)));
            let meet = 1. + before.0 * after.0 + before.1 * after.1;
            if meet <= f64::EPSILON {
                return None;
            }
            let v = self.points[i];
            let scale = depth / meet;
            points.push(Point {
                x_nm: (v.x_nm as f64 + (before.0 + after.0) * scale).round() as i64,
                y_nm: (v.y_nm as f64 + (before.1 + after.1) * scale).round() as i64,
            });
        }
        let keeps_direction =
            (0..n).all(|i| vdot(direction(self.points[i], self.points[(i + 1) % n]), direction(points[i], points[(i + 1) % n])) > 0);
        let area: i128 = (0..n).map(|i| det(points[i], points[(i + 1) % n])).sum();
        if !keeps_direction || area <= 0 {
            return None;
        }
        Self::new(&points)
    }
}

/// An open angular sector swept in the positive (`cross > 0`) direction from `start` to `end`.
/// Its angle is strictly between zero and a full turn.
#[derive(Clone, Copy, Debug)]
struct Sector {
    start: (i128, i128),
    end: (i128, i128),
}

impl Sector {
    /// Whether direction `d` lies strictly inside the open sector.
    fn contains(&self, d: (i128, i128)) -> bool {
        compare_from(self.start, d, self.start) == Ordering::Greater && compare_from(self.start, d, self.end) == Ordering::Less
    }

    /// Two open sectors at one point overlap exactly when they share a start direction or one
    /// start lies strictly inside the other sector. Sectors meeting only along a ray do not.
    fn overlaps(&self, other: &Self) -> bool {
        same_direction(self.start, other.start) || self.contains(other.start) || other.contains(self.start)
    }
}

/// Compare the positive angles of `x` and `y` measured from `origin`, each in `[0, 2π)`.
fn compare_from(origin: (i128, i128), x: (i128, i128), y: (i128, i128)) -> Ordering {
    let half = |d: (i128, i128)| {
        let c = vcross(origin, d);
        u8::from(!(c > 0 || (c == 0 && vdot(origin, d) > 0)))
    };
    half(x).cmp(&half(y)).then_with(|| 0.cmp(&vcross(x, y)))
}

/// Same direction, not merely parallel.
fn same_direction(a: (i128, i128), b: (i128, i128)) -> bool {
    vcross(a, b) == 0 && vdot(a, b) > 0
}

/// The direction vector from `a` to `b`.
fn direction(a: Point, b: Point) -> (i128, i128) {
    (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm))
}

fn vcross(a: (i128, i128), b: (i128, i128)) -> i128 {
    a.0 * b.1 - a.1 * b.0
}

fn vdot(a: (i128, i128), b: (i128, i128)) -> i128 {
    a.0 * b.0 + a.1 * b.1
}

/// Orientation of `p` relative to the line from `a` to `b`.
fn cross(a: Point, b: Point, p: Point) -> i128 {
    vcross(direction(a, b), direction(a, p))
}

/// Dot product of the directions from `v` to `u` and from `v` to `w`.
fn dot(u: Point, v: Point, w: Point) -> i128 {
    vdot(direction(v, u), direction(v, w))
}

/// Twice the signed area contribution of one edge.
fn det(a: Point, b: Point) -> i128 {
    i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm)
}

/// Whether a point already collinear with segment `a`–`b` lies within its closed extent.
fn within(a: Point, b: Point, p: Point) -> bool {
    a.x_nm.min(b.x_nm) <= p.x_nm && p.x_nm <= a.x_nm.max(b.x_nm) && a.y_nm.min(b.y_nm) <= p.y_nm && p.y_nm <= a.y_nm.max(b.y_nm)
}

/// Each segment's ends lie strictly on opposite sides of the other's line.
fn crosses_properly(a: Point, b: Point, c: Point, d: Point) -> bool {
    cross(a, b, c).signum() * cross(a, b, d).signum() < 0 && cross(c, d, a).signum() * cross(c, d, b).signum() < 0
}

/// Closed segments share at least one point, including touching ends and collinear overlap.
pub(in crate::board) fn segments_meet(a: Point, b: Point, c: Point, d: Point) -> bool {
    crosses_properly(a, b, c, d)
        || (cross(a, b, c) == 0 && within(a, b, c))
        || (cross(a, b, d) == 0 && within(a, b, d))
        || (cross(c, d, a) == 0 && within(c, d, a))
        || (cross(c, d, b) == 0 && within(c, d, b))
}

/// The nearest-nanometer crossing of two properly crossing segments, as a marker location.
fn intersection(a: Point, b: Point, c: Point, d: Point) -> Point {
    let (r, s) = (direction(a, b), direction(c, d));
    let t = vcross(direction(a, c), s) as f64 / vcross(r, s) as f64;
    Point { x_nm: (a.x_nm as f64 + t * r.0 as f64).round() as i64, y_nm: (a.y_nm as f64 + t * r.1 as f64).round() as i64 }
}

/// Bounds of a point set, or `None` when it is empty.
fn bounds(points: &[Point]) -> Option<Bounds> {
    let first = points.first()?;
    Some(
        points
            .iter()
            .fold([first.x_nm, first.y_nm, first.x_nm, first.y_nm], |b, p| [b[0].min(p.x_nm), b[1].min(p.y_nm), b[2].max(p.x_nm), b[3].max(p.y_nm)]),
    )
}

/// The union of two optional bounds.
fn join(a: Option<Bounds>, b: Option<Bounds>) -> Option<Bounds> {
    match (a, b) {
        (Some(a), Some(b)) => Some([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]),
        (a, b) => a.or(b),
    }
}

/// Bounds whose interiors overlap; shared edges or corners do not count.
pub(super) fn bounds_overlap(a: Bounds, b: Bounds) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

#[cfg(test)]
#[path = "courtyard_tests.rs"]
mod tests;
