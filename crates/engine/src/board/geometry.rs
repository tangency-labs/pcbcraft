//! Supported copper contours shared by connectivity, clearance and board-edge checks.
//! Integer cores expanded by a floating radius preserve the existing nanometer
//! projection, including rotated pad rounding and half-nanometer track/via radii.
use super::arc::{
    ArcTrack, Direction,
    geometry::{ArcGeometry, CONTACT_TOLERANCE_NM},
    squared_distance,
};
use crate::schematic::Point;
use pcbcraft_geometry::{ErrorCode, GeometryError, planar::Regions};
use std::{cmp::Ordering, sync::Arc};

/// One circular-arc edge in board coordinates (X right, Y down), reusing the shared copper-arc
/// center, endpoint and direction contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ArcEdge {
    pub center: Point,
    pub start: Point,
    pub end: Point,
    pub direction: Direction,
}

pub(crate) mod polygon;

/// Copper from a rounded core, simple polygon, native circular sweep, or resolved planar material.
#[derive(Clone, Debug, PartialEq)]
pub struct Contour {
    pub(crate) core: [Point; 4],
    pub(crate) radius: f64,
    polygon: Option<Arc<[Point]>>,
    concave: bool,
    pub(super) arc: Option<Box<ArcGeometry>>,
    regions: Option<Arc<Regions>>,
}

impl Contour {
    /// Store a validated, nonempty analytic profile in board coordinates. The
    /// anchor is retained for scope and display, independently of material.
    pub fn from_regions(regions: Arc<Regions>, anchor: Point) -> Self {
        Self { core: [anchor; 4], radius: 0.0, polygon: None, concave: false, arc: None, regions: Some(regions) }
    }

    /// Borrow placed analytic material, including its holes, without rebuilding it.
    pub fn resolved_regions(&self) -> Option<&Regions> {
        self.regions.as_deref()
    }

    /// Return a convex core and its expansion radius in nanometres.
    pub fn rounded_core(&self) -> Option<(&[Point], f64)> {
        (self.arc.is_none() && self.regions.is_none() && !self.concave).then(|| (self.vertices(), self.radius))
    }

    /// The outline vertices, using the inline points for compact primitives.
    pub(crate) fn vertices(&self) -> &[Point] {
        self.polygon.as_deref().unwrap_or(&self.core)
    }

    /// Return a conservative core for the router's obstacle detours. A circular sweep uses
    /// its endpoints and in-sweep extreme points, so a hull grown by the copper radius
    /// encloses the whole arc rather than only its start point. Resolved regions use their
    /// bounding box, and every other contour uses its own outline vertices.
    pub(super) fn routing_hull_vertices(&self) -> std::borrow::Cow<'_, [Point]> {
        if let Some(arc) = self.arc_geometry() {
            return std::borrow::Cow::Owned(arc.routing_core());
        }
        if self.regions.is_none() {
            return std::borrow::Cow::Borrowed(self.vertices());
        }
        let [left, top, right, bottom] = self.bounds();
        let [left, top, right, bottom] = [left.floor() as i64, top.floor() as i64, right.ceil() as i64, bottom.ceil() as i64];
        std::borrow::Cow::Owned([(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x_nm, y_nm)| Point { x_nm, y_nm }).to_vec())
    }

    /// Return a copy of the compact core for consumers with fixed-width cache keys.
    pub(crate) fn compact_core(&self) -> Option<[Point; 4]> {
        (self.arc.is_none() && self.regions.is_none() && self.polygon.is_none()).then_some(self.core)
    }

    /// Use an already validated pad outline and its optional round stroke.
    pub(crate) fn polygon(points: Arc<[Point]>, stroke_nm: i64) -> Self {
        let concave = stroke_nm == 0 && !polygon::strictly_convex(&points);
        Self { core: [points[0]; 4], radius: stroke_nm as f64 / 2., polygon: Some(points), concave, arc: None, regions: None }
    }

    /// Resolve a non-arc conductor to exact planar material in the caller's coordinate frame.
    /// Convex cores retain the analytic rounded path. Simple concave outlines are polygons,
    /// with a positive clearance offset applied to the entire outline.
    pub fn planar_region(
        &self,
        point: impl Fn(Point) -> [i64; 2],
        expansion_nm: i64,
    ) -> pcbcraft_geometry::Result<pcbcraft_geometry::planar::Regions> {
        if self.arc.is_some() {
            return Err(GeometryError::new(ErrorCode::InvalidParams, "Circular sweeps need their own planar construction"));
        }
        if self.regions.is_some() {
            return Err(GeometryError::new(ErrorCode::InvalidParams, "Resolved material needs an explicit planar coordinate transform"));
        }
        let points: Vec<_> = self.vertices().iter().copied().map(point).collect();
        if self.concave {
            debug_assert_eq!(self.radius, 0., "validated concave copper has no stroke");
            let core = Regions::polygon(&points)?;
            if expansion_nm == 0 { Ok(core) } else { core.offset(expansion_nm) }
        } else {
            Regions::rounded_core(&points, self.radius + expansion_nm as f64)
        }
    }

    /// Build an unexpanded polygon with four inline points.
    pub(super) fn quadrilateral(core: [Point; 4]) -> Self {
        Self { core, radius: 0., polygon: None, concave: false, arc: None, regions: None }
    }

    /// Capture the exact sweep of a validated native arc for candidate enumeration and probes.
    pub fn circular(track: &ArcTrack) -> Result<Self, crate::CommandError> {
        ArcGeometry::from_track(track).map(Self::from_arc).map_err(crate::CommandError::InvalidParams)
    }

    /// Return the validated sweep for a circular contour.
    pub fn arc_geometry(&self) -> Option<&ArcGeometry> {
        self.arc.as_deref()
    }

    /// Store the sweep and an authored centerline anchor for outline containment.
    pub(super) fn from_arc(arc: ArcGeometry) -> Self {
        Self { core: [arc.start_point(); 4], radius: arc.half_width(), polygon: None, concave: false, arc: Some(Box::new(arc)), regions: None }
    }

    /// Normalize numerical equality for comparisons involving a circular sweep.
    pub(super) fn clearance_gap(&self, other: &Self, gap: f64, required: f64) -> f64 {
        if gap != f64::MIN_POSITIVE
            && (self.arc.is_some() || other.arc.is_some() || self.regions.is_some() || other.regions.is_some())
            && (gap - required).abs() <= CONTACT_TOLERANCE_NM
        {
            required
        } else {
            gap
        }
    }

    /// Resolve a trusted pad through the same contour used for copper connectivity.
    /// `size_nm` is the authored width and height before rotation. A circle takes its radius
    /// from that diameter, so rounding its rotated bounds cannot make it depend on the angle.
    pub(super) fn pad(
        center: Point,
        corners: [Point; 4],
        shape: impl std::borrow::Borrow<super::definition::PadShape>,
        corner_radius_nm: i64,
        size_nm: (i64, i64),
    ) -> Self {
        use super::definition::PadShape;
        let shape = shape.borrow();
        if let PadShape::Polygon { points, stroke_nm } = shape {
            return Self::polygon(points.clone(), *stroke_nm);
        }
        if *shape == PadShape::Rectangle {
            return Self::quadrilateral(corners);
        }
        if shape.uses_analytic_material() {
            // An unresolvable analytic land cannot prove copper contact.
            return Self::from_regions(Arc::new(Regions::default()), center);
        }
        let c = &corners;
        let (ux, uy) = ((c[1].x_nm - c[0].x_nm) as f64, (c[1].y_nm - c[0].y_nm) as f64);
        let (vx, vy) = ((c[3].x_nm - c[0].x_nm) as f64, (c[3].y_nm - c[0].y_nm) as f64);
        let (w, h) = (ux.hypot(uy), vx.hypot(vy));
        let radius = match shape {
            PadShape::Rectangle
            | PadShape::Polygon { .. }
            | PadShape::Compound { .. }
            | PadShape::ChamferedRectangle { .. }
            | PadShape::Trapezoid { .. } => 0.,
            PadShape::RoundedRectangle => (corner_radius_nm as f64).min(w.min(h) / 2.),
            PadShape::Circle => size_nm.0.min(size_nm.1) as f64 / 2.,
            PadShape::Oval => w.min(h).round() / 2.,
        };
        let (x, y) = if *shape == PadShape::RoundedRectangle {
            ((c[0].x_nm as f64 + c[2].x_nm as f64) / 2., (c[0].y_nm as f64 + c[2].y_nm as f64) / 2.)
        } else {
            (center.x_nm as f64, center.y_nm as f64)
        };
        let (iw, ih) = match shape {
            PadShape::Circle => (0., 0.),
            PadShape::Oval => ((w.round() / 2. - radius).max(0.), (h.round() / 2. - radius).max(0.)),
            _ => ((w / 2. - radius).max(0.), (h / 2. - radius).max(0.)),
        };
        let core = [(-iw, -ih), (iw, -ih), (iw, ih), (-iw, ih)].map(|(a, b)| Point {
            x_nm: (x + a * ux / w.max(1.) + b * vx / h.max(1.)).round() as i64,
            y_nm: (y + a * uy / w.max(1.) + b * vy / h.max(1.)).round() as i64,
        });
        Self { core, radius, polygon: None, concave: false, arc: None, regions: None }
    }

    /// A round-ended segment in board nanometers. A zero-length skeleton is supported for
    /// preview endpoints and vias; width and coordinates obey the existing track limits.
    pub fn segment(start: Point, end: Point, width_nm: i64) -> Result<Self, crate::CommandError> {
        if !crate::wire::valid_point(&start)
            || !crate::wire::valid_point(&end)
            || !(super::track::MIN_WIDTH_NM..=super::track::MAX_WIDTH_NM).contains(&width_nm)
        {
            return Err(crate::CommandError::InvalidParams("bounded coordinates and a supported copper width are required".into()));
        }
        Ok(Self::capsule(start, end, width_nm as f64 / 2.))
    }

    /// Construct a trusted native segment or circle, preserving fractional radii.
    pub(crate) fn capsule(start: Point, end: Point, radius: f64) -> Self {
        Self { core: [start, end, end, start], radius, polygon: None, concave: false, arc: None, regions: None }
    }

    /// Only straight, nondegenerate capsule cores describe track centerlines.
    pub(super) fn track_centerline(&self) -> Option<[Point; 2]> {
        let [a, b, c, d] = self.core;
        (self.regions.is_none() && self.polygon.is_none() && a == d && b == c && a != b).then_some([a, b])
    }

    /// Interval where a track would be too close to this convex copper core.
    /// A line through the core meets it at edges or starts/ends inside it.
    pub(super) fn track_proximity(&self, leg: [Point; 2], expansion: f64) -> Option<(f64, f64)> {
        // A compound profile can give several separate contact intervals.
        if self.regions.is_some() {
            return None;
        }
        self.edges()
            .filter_map(|(a, b)| proximity_interval(leg, [a, b], self.radius + expansion))
            .chain(self.contains_core(leg[0]).then_some((0., 0.)))
            .chain(self.contains_core(leg[1]).then_some((1., 1.)))
            .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
    }

    /// Parameter intervals for closed copper contact, or strictly subminimum gaps
    /// when a positive clearance is supplied. Include the polygon interior in both.
    pub(super) fn polygon_proximity_intervals(&self, leg: [Point; 2], track_radius: f64, clearance: f64) -> Vec<(f64, f64)> {
        let mut intervals = Vec::new();
        let radius = self.radius + track_radius + clearance;
        let (ax, ay) = (leg[0].x_nm as f64, leg[0].y_nm as f64);
        let (dx, dy) = ((leg[1].x_nm - leg[0].x_nm) as f64, (leg[1].y_nm - leg[0].y_nm) as f64);
        let mut splits = vec![0.0_f64, 1.0_f64];
        for (c, d) in self.edges() {
            if let Some(span) = polygon_edge_interval(leg, [c, d], radius, clearance == 0.) {
                intervals.push(span);
            }
            let (cx, cy) = (c.x_nm as f64, c.y_nm as f64);
            let (ex, ey) = ((d.x_nm - c.x_nm) as f64, (d.y_nm - c.y_nm) as f64);
            let denom = dx * ey - dy * ex;
            if denom.abs() > 1e-12 {
                let t = ((cx - ax) * ey - (cy - ay) * ex) / denom;
                let u = ((cx - ax) * dy - (cy - ay) * dx) / denom;
                if t > 0. && t < 1. && (-1e-9..=1. + 1e-9).contains(&u) {
                    splits.push(t);
                }
            }
        }
        splits.sort_by(f64::total_cmp);
        for pair in splits.windows(2) {
            if pair[1] - pair[0] > 1e-12 {
                let mid = 0.5 * (pair[0] + pair[1]);
                if polygon::inside_open_within(self.vertices(), ax + mid * dx, ay + mid * dy, 0.) {
                    intervals.push((pair[0], pair[1]));
                }
            }
        }
        intervals
    }

    /// Copper separation in nanometers. Zero or negative means contact; containment may return
    /// zero. Arc pairs normalize numerical tangency using the documented arc contact tolerance.
    /// If a resolved query fails, return a positive sentinel that fails clearance without proving contact.
    pub fn gap(&self, other: &Self) -> f64 {
        if let Some((regions, candidate)) = self.region_pair(other) {
            // A failed measurement neither proves contact nor clears any positive spacing.
            return candidate.gap_to_region(regions).map_or(f64::MIN_POSITIVE, |gap| self.clearance_gap(other, gap, 0.0));
        }
        let arc_gap = match (self.arc_geometry(), other.arc_geometry()) {
            (Some(a), Some(b)) => Some(a.arc_gap(b)),
            (Some(a), None) => Some(a.contour_gap(other)),
            (None, Some(b)) => Some(b.contour_gap(self)),
            (None, None) => None,
        };
        if let Some(gap) = arc_gap {
            return self.clearance_gap(other, gap, 0.);
        }
        if self.vertices().iter().any(|p| other.contains_core(*p)) || other.vertices().iter().any(|p| self.contains_core(*p)) {
            return 0.;
        }
        self.edges()
            .flat_map(|(a, b)| other.edges().map(move |(c, d)| segment_distance(a, b, c, d) - self.radius - other.radius))
            .fold(f64::INFINITY, f64::min)
    }

    /// Closed copper contact, including tangency and degenerate segment skeletons.
    pub fn touches(&self, other: &Self) -> bool {
        if let Some((regions, candidate)) = self.region_pair(other) {
            // A failed geometric query also cannot establish electrical connectivity.
            return candidate.gap_to_region(regions).is_ok_and(|gap| self.clearance_gap(other, gap, 0.0) <= 0.0);
        }
        self.gap(other) <= 0.
    }

    /// Prefer the resolved operand where one is available and return the other as the candidate.
    fn region_pair<'a>(&'a self, other: &'a Self) -> Option<(&'a Regions, &'a Self)> {
        self.resolved_regions().map(|regions| (regions, other)).or_else(|| other.resolved_regions().map(|regions| (regions, self)))
    }

    /// Compare physical material in nanometres. Missing material or an unsupported query returns an error.
    pub(super) fn gap_to_region(&self, regions: &Regions) -> pcbcraft_geometry::Result<f64> {
        let gap = if let Some(other) = self.resolved_regions() {
            regions.material_gap_nm(other)?
        } else if let Some(arc) = self.arc_geometry() {
            let (x, y) = arc.center();
            let sweep = if arc.direction() == Direction::Clockwise { arc.sweep() } else { -arc.sweep() };
            let stroke = Regions::circular_stroke([x as i64, y as i64], arc.radius(), arc.start_angle(), sweep, arc.half_width())?;
            // The authored end may be up to one nanometre off the circle and
            // carries its own round copper cap in the native contact predicate.
            let end = point_nm_f64(arc.end_point());
            let cap_gap = regions.segment_gap_nm(end, end)?.map(|gap| gap - arc.half_width());
            match (regions.material_gap_nm(&stroke)?, cap_gap) {
                (Some(stroke), Some(cap)) => Some(stroke.min(cap)),
                (stroke, cap) => stroke.or(cap),
            }
        } else if self.orientation() == 0 {
            // A point or line core has no planar area. Measure its closed
            // skeleton directly before subtracting the finite copper radius.
            let mut nearest = f64::INFINITY;
            for (a, b) in self.edges() {
                if let Some(gap) = regions.segment_gap_nm(point_nm_f64(a), point_nm_f64(b))? {
                    nearest = nearest.min(gap - self.radius);
                }
            }
            nearest.is_finite().then_some(nearest)
        } else {
            let planar = self.planar_region(|p| [p.x_nm, p.y_nm], 0)?;
            regions.material_gap_nm(&planar)?
        };
        gap.ok_or_else(|| GeometryError::new(ErrorCode::InvalidParams, "Copper clearance needs nonempty material"))
    }

    /// Core edges, collapsing the repeated capsule skeleton to its one closed segment.
    /// Point and oval degeneracies retain at least one edge for distance evaluation.
    pub(crate) fn edges(&self) -> impl Iterator<Item = (Point, Point)> + '_ {
        let points = self.vertices();
        let count = if self.polygon.is_none() && self.core[0] == self.core[3] && self.core[1] == self.core[2] { 1 } else { points.len() };
        points.iter().copied().zip(points.iter().copied().cycle().skip(1)).take(if self.regions.is_some() { 0 } else { count })
    }

    /// Orientation of the projected core. A collapsed point or line has no interior.
    fn orientation(&self) -> i128 {
        if self.polygon.is_some() {
            return self
                .edges()
                .map(|(a, b)| i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm))
                .sum::<i128>()
                .signum();
        }
        let [a, b, _, d] = self.core;
        (i128::from(b.x_nm - a.x_nm) * i128::from(d.y_nm - a.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(d.x_nm - a.x_nm)).signum()
    }

    /// Check containment in a core with area. Line and point cores are handled by edge distance.
    pub(crate) fn contains_core(&self, p: Point) -> bool {
        if let Some(regions) = self.resolved_regions() {
            return regions.signed_point_margin_nm(point_nm_f64(p)).is_ok_and(|margin| margin.is_some_and(|margin| margin <= 0.0));
        }
        if self.concave { polygon::contains_closed(self.vertices(), p) } else { self.orientation() != 0 && inside(p, self.vertices()) }
    }

    /// Signed distance from a point to the boundary, positive inside. Inside an area core,
    /// the expansion adds to the nearest core edge distance; outside the core it subtracts
    /// the distance back to the core. This also supports point and segment cores.
    pub(crate) fn boundary_margin_nm(&self, point: Point) -> f64 {
        if let Some(regions) = self.resolved_regions() {
            return regions.signed_point_margin_nm(point_nm_f64(point)).ok().flatten().map_or(f64::NEG_INFINITY, |margin| -margin);
        }
        let distance = self.edges().map(|(a, b)| point_distance(point, a, b)).fold(f64::INFINITY, f64::min);
        if self.contains_core(point) { self.radius + distance } else { self.radius - distance }
    }

    /// Compare a footprint-local boundary margin against a threshold in half nanometres.
    /// For native half-nanometre radii on polygon/core contours, compare squared distances before
    /// taking any square root. Callers must supply bounded native footprint geometry (offsets and
    /// dimensions ≤100 mm, including integer-projected corners); the squared cross products then
    /// fit in i128. Analytic regions, arcs and oblique rounded rectangles with a fractional native
    /// radius are compared in f64 without adding an acceptance tolerance.
    pub(crate) fn cmp_local_boundary_margin(&self, point: Point, twice_target: i64) -> Ordering {
        let twice_radius = 2. * self.radius;
        if self.regions.is_some() || self.arc.is_some() || twice_radius.fract() != 0. {
            return self.boundary_margin_nm(point).total_cmp(&(twice_target as f64 / 2.));
        }
        let inside = self.contains_core(point);
        let delta = if inside { twice_target - twice_radius as i64 } else { twice_radius as i64 - twice_target };
        if delta < 0 {
            return if inside { Ordering::Greater } else { Ordering::Less };
        }
        let squared = i128::from(delta).pow(2);
        let nearest = self.edges().map(|(a, b)| cmp_local_segment_distance(point, a, b, squared)).min().unwrap_or(Ordering::Greater);
        if inside { nearest } else { nearest.reverse() }
    }

    /// Whether the material covers `point`, its boundary included. Unlike
    /// [`Self::boundary_margin_nm`], this measures a circular sweep along its whole arc.
    pub(super) fn covers_point(&self, point: Point) -> bool {
        match self.arc_geometry() {
            Some(arc) => arc.touches_point_radius(point, 0.),
            None => self.boundary_margin_nm(point) >= 0.,
        }
    }

    /// Check a rectangular anchor, including re-entrant edges that can cut between its corners.
    pub(crate) fn encloses_centered_rectangle(&self, x: i64, y: i64) -> bool {
        if let Some(regions) = self.resolved_regions() {
            let (x, y) = (x as f64, y as f64);
            return regions.covers_box([-x, -y, x, y]).unwrap_or(false);
        }
        let corners = [(-x, -y), (x, -y), (x, y), (-x, y)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
        corners.iter().all(|&corner| self.boundary_margin_nm(corner) >= 0.)
            && (!self.concave || {
                let anchor = Self::quadrilateral(corners);
                self.edges().all(|(a, b)| !anchor.penetrates_segment(a, b))
            })
    }

    /// Test a round-ended segment against the pad, with a zero-length segment for an endpoint or via.
    pub(crate) fn overlaps_segment(&self, start: Point, end: Point, radius: f64) -> bool {
        self.touches(&Self::capsule(start, end, radius))
    }

    /// Test whether an unexpanded board edge enters copper's interior. Exact tangency is
    /// distinct from penetration, including point/line cores and a zero rounding radius.
    pub(crate) fn penetrates_segment(&self, start: Point, end: Point) -> bool {
        if let Some(regions) = self.resolved_regions() {
            return regions.segment_penetrates(point_nm_f64(start), point_nm_f64(end)).unwrap_or(true);
        }
        if let Some(arc) = self.arc_geometry() {
            return arc.distance_to_segment(start, end) < arc.half_width() - CONTACT_TOLERANCE_NM;
        }
        if self.radius > 0. {
            return self.contains_core(start)
                || self.contains_core(end)
                || self.edges().any(|(a, b)| segment_distance(start, end, a, b) < self.radius);
        }
        if self.concave { polygon::penetrates(self.vertices(), start, end) } else { self.segment_enters_core(start, end) }
    }

    /// Clip a segment to the open convex core. Boundary-only contact has no interior interval;
    /// crossing through vertices still has one. Integer cross products retain the existing
    /// orientation test, with floating parameters only for the intersection interval.
    fn segment_enters_core(&self, start: Point, end: Point) -> bool {
        let cross = |a: Point, b: Point, p: Point| {
            (b.x_nm - a.x_nm) as i128 * (p.y_nm - a.y_nm) as i128 - (b.y_nm - a.y_nm) as i128 * (p.x_nm - a.x_nm) as i128
        };
        let orientation = self.orientation();
        if orientation == 0 {
            return false;
        }
        let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
        for (a, b) in self.edges().filter(|(a, b)| a != b) {
            let from = orientation * cross(a, b, start);
            let to = orientation * cross(a, b, end);
            if from <= 0 && to <= 0 {
                return false;
            }
            if from <= 0 {
                enter = enter.max(from as f64 / (from - to) as f64);
            } else if to <= 0 {
                leave = leave.min(from as f64 / (from - to) as f64);
            }
        }
        enter < leave
    }

    /// Exact analytic separation from this contour to a circular-arc edge in nanometers.
    /// The edge is its start-radius sweep plus the radial join to an authored end off that
    /// circle, so copper reached only by the join has zero gap and the caller's open-interior
    /// penetration test tells a crossing from tangency.
    /// Zero or negative means contact; core containment returns zero. Circular copper sweeps
    /// normalize numerical tangency using the documented arc contact tolerance, and measure the
    /// join through its two ends, as their penetration test does.
    pub(crate) fn gap_to_arc(&self, arc: ArcEdge) -> f64 {
        if let Some(regions) = self.resolved_regions() {
            let Ok(edge_arc) = ArcGeometry::from_edge(arc) else {
                return f64::INFINITY;
            };
            let (cx, cy) = edge_arc.center();
            let sweep = if edge_arc.direction() == Direction::Clockwise { edge_arc.sweep() } else { -edge_arc.sweep() };
            let sweep_gap = regions.arc_gap_nm([cx, cy], edge_arc.radius(), edge_arc.start_angle(), sweep).ok().flatten();
            let end_gap = regions.signed_point_margin_nm(point_nm_f64(edge_arc.end_point())).ok().flatten().map(|margin| margin.max(0.0));
            let join_gap = radial_join(arc).and_then(|(from, to)| regions.segment_gap_nm([from.0, from.1], [to.0, to.1]).ok().flatten());
            return [sweep_gap, end_gap, join_gap].into_iter().flatten().fold(f64::INFINITY, f64::min);
        }
        if let Some(copper_arc) = self.arc_geometry() {
            let Ok(edge_arc) = ArcGeometry::from_edge(arc) else {
                return f64::INFINITY;
            };
            let gap = copper_arc.distance_to_arc(&edge_arc) - copper_arc.half_width();
            return if gap.abs() <= CONTACT_TOLERANCE_NM { 0. } else { gap };
        }
        if self.contains_core(arc.start) || self.contains_core(arc.end) {
            return 0.;
        }
        if self.radius == 0. && self.join_enters_core(arc) {
            return 0.;
        }
        let join = radial_join(arc);
        let d_core = self
            .edges()
            .map(|(a, b)| {
                let sweep = segment_to_arc_distance(a, b, arc);
                join.map_or(sweep, |(from, to)| sweep.min(xy_segment_distance(point_xy(a), point_xy(b), from, to)))
            })
            .fold(f64::INFINITY, f64::min);
        if d_core == 0. && self.radius == 0. {
            return 0.;
        }
        d_core - self.radius
    }

    /// Test whether an unexpanded circular-arc board edge enters copper's open interior.
    /// The edge is its start-radius sweep plus the radial join to an authored end that lies
    /// off that circle; either part entering the interior is penetration. Exact tangency is
    /// distinct from penetration, including sharp rectangular cores and circular copper sweeps.
    pub(crate) fn penetrates_arc(&self, arc: ArcEdge) -> bool {
        if let Some(regions) = self.resolved_regions() {
            let Ok(edge_arc) = ArcGeometry::from_edge(arc) else {
                return true;
            };
            let (cx, cy) = edge_arc.center();
            let sweep = if edge_arc.direction() == Direction::Clockwise { edge_arc.sweep() } else { -edge_arc.sweep() };
            if regions.arc_penetrates([cx, cy], edge_arc.radius(), edge_arc.start_angle(), sweep).unwrap_or(true) {
                return true;
            }
            if squared_distance(arc.center, arc.start) == squared_distance(arc.center, arc.end) {
                return false;
            }
            let (jx, jy) = edge_arc.circular_end();
            return regions.segment_penetrates([jx, jy], point_nm_f64(arc.end)).unwrap_or(true);
        }
        if let Some(copper_arc) = self.arc_geometry() {
            return ArcGeometry::from_edge(arc)
                .is_ok_and(|edge_arc| copper_arc.distance_to_arc(&edge_arc) < copper_arc.half_width() - CONTACT_TOLERANCE_NM);
        }
        if self.radius > 0. {
            return self.contains_core(arc.start)
                || self.contains_core(arc.end)
                || self.edges().any(|(a, b)| segment_to_arc_distance(a, b, arc) < self.radius);
        }
        self.arc_enters_core(arc) || self.join_enters_core(arc)
    }

    /// Test whether the radial join from the sweep's circular end to an off-circle authored end
    /// enters the open core. The join is at most about 1 nm long, so it is evaluated relative to
    /// the integer authored end: each edge's side test is an exact integer term plus a small
    /// floating term along the join. Points exactly on an edge are boundary, not interior.
    fn join_enters_core(&self, arc: ArcEdge) -> bool {
        let orientation = self.orientation();
        let (start_sq, end_sq) = (squared_distance(arc.center, arc.start), squared_distance(arc.center, arc.end));
        if orientation == 0 || start_sq == end_sq || end_sq == 0 {
            return false;
        }
        // Offset from the authored end E to the circular end: (E - C) * (r / |E - C| - 1),
        // with the radius difference taken from the exact squared radii.
        let (ex, ey) = relative(arc.end, arc.center);
        let (start_len, end_len) = ((start_sq as f64).sqrt(), (end_sq as f64).sqrt());
        let scale = (start_sq - end_sq) as f64 / (end_len * (start_len + end_len));
        let (dx, dy) = (ex as f64 * scale, ey as f64 * scale);
        let origin = arc.end;
        // Each edge a -> b with its side value at the authored end (exact) and its rate along the join.
        let lines: Vec<_> = self
            .edges()
            .filter(|(a, b)| a != b)
            .map(|(a, b)| {
                let (ux, uy) = (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
                let (ox, oy) = (i128::from(origin.x_nm) - i128::from(a.x_nm), i128::from(origin.y_nm) - i128::from(a.y_nm));
                let base = (ux * oy - uy * ox) as f64;
                let rate = ux as f64 * dy - uy as f64 * dx;
                let ((ax, ay), (bx, by)) = (relative(a, origin), relative(b, origin));
                ((ax as f64, ay as f64), (bx as f64, by as f64), base, rate)
            })
            .collect();
        let inside = |t: f64| {
            let (px, py) = (t * dx, t * dy);
            if !self.concave {
                return lines.iter().all(|&(_, _, base, rate)| orientation as f64 * (base + t * rate) > 0.);
            }
            let mut inside = false;
            for &((ax, ay), (bx, by), base, rate) in &lines {
                let directed = base + t * rate;
                if directed == 0. && px >= ax.min(bx) && px <= ax.max(bx) && py >= ay.min(by) && py <= ay.max(by) {
                    return false;
                }
                if (ay > py) != (by > py) && (directed > 0.) == (by > ay) {
                    inside = !inside;
                }
            }
            inside
        };
        let mut breaks = vec![0., 1.];
        breaks.extend(lines.iter().filter(|line| line.3 != 0.).map(|&(_, _, base, rate)| -base / rate).filter(|t| *t > 0. && *t < 1.));
        breaks.sort_by(f64::total_cmp);
        breaks.windows(2).any(|w| w[1] > w[0] && inside(0.5 * (w[0] + w[1])))
    }

    /// Test open-interior penetration by splitting the circular sweep at computed intersections
    /// and sampling intervening midpoints, skipping angular spans at floating-point noise scale.
    /// A sampled midpoint lies strictly inside the open arc interval, so only a point exactly
    /// on an edge is boundary, for convex and concave cores alike. An edge whose line is
    /// exactly tangent to the circle (decided in integers) keeps the whole circle on the
    /// center's closed side, so a sample within rounding distance of that edge takes its side
    /// from the center instead of its rounded coordinates: an exact tangent is boundary contact.
    /// A tangent edge never crosses the circle, so its rounded roots are not split points.
    /// A pad vertex exactly on the circle (decided in integers) is itself a split point, and an
    /// edge ending there contributes only its other root, computed from the vertex's exact zero
    /// root, so no rounded root sits next to the vertex. An interval next to such a vertex takes
    /// its side from the vertex's corner without sampling: the arc leaves the vertex along its
    /// integer tangent direction, tilted toward the center, which is inside the corner or not by
    /// exact cross products. That holds only up to the next crossing, so where an edge's other
    /// root lies on the vertex's side of the corner parameter only by its exact sign (its rounded
    /// parameter lands on or past the corner's), it is kept as a split point at the corner's
    /// parameter on that side: the corner decides the sliver up to it and the interval beyond is
    /// sampled. Spans at floating-point noise scale are skipped as elsewhere.
    fn arc_enters_core(&self, arc: ArcEdge) -> bool {
        const TANGENT_BAND_NM: f64 = 1e-3;
        let orientation = self.orientation();
        if orientation == 0 {
            return false;
        }
        let r_sq = squared_distance(arc.center, arc.start);
        let tangents: Vec<_> = self
            .edges()
            .filter_map(|(a, b)| {
                let ((ux, uy), (ox, oy)) = (relative(b, a), relative(arc.center, a));
                let cross = ux.checked_mul(oy)?.checked_sub(uy.checked_mul(ox)?)?;
                let len_sq = ux.checked_mul(ux)?.checked_add(uy.checked_mul(uy)?)?;
                (len_sq != 0 && cross.checked_mul(cross)? == r_sq.checked_mul(len_sq)?).then_some((a, b, orientation * cross.signum() > 0))
            })
            .collect();
        let interior_side = |(a, b): (Point, Point), x: f64, y: f64| {
            let c = (b.x_nm as f64 - a.x_nm as f64) * (y - a.y_nm as f64) - (b.y_nm as f64 - a.y_nm as f64) * (x - a.x_nm as f64);
            (orientation as f64) * c > 0.
        };
        let (a0, sweep, sign) = arc_angles(arc);
        // Pad vertices exactly on the circle with their sweep parameter and the integer
        // directions of the edges arriving at and leaving them.
        let edges: Vec<_> = self.edges().filter(|(a, b)| a != b).collect();
        let corners: Vec<_> = (0..edges.len())
            .filter_map(|i| {
                let ((prev, v), (_, next)) = (edges[(i + edges.len() - 1) % edges.len()], edges[i]);
                if squared_distance(arc.center, v) != r_sq {
                    return None;
                }
                let (px, py) = relative(v, arc.center);
                let delta = if v == arc.start {
                    0.
                } else if v == arc.end {
                    sweep
                } else {
                    (sign * ((py as f64).atan2(px as f64) - a0)).rem_euclid(std::f64::consts::TAU)
                };
                Some((v, delta, relative(v, prev), relative(next, v)))
            })
            .collect();
        // Whether the arc next to a corner, on the side of `ahead` (the sweep's direction), enters
        // the open corner: the side of each corner edge is the sign of its cross product with the
        // arc's tangent direction, or with the direction to the center where that is zero.
        let enters_corner = |v: Point, u_in: (i128, i128), u_out: (i128, i128), ahead: bool| {
            let (px, py) = relative(v, arc.center);
            let forward = if (sign > 0.) == ahead { (-py, px) } else { (py, -px) };
            let side = |u: (i128, i128)| {
                let turn = cross_int(u, forward);
                let turn = if turn != 0 { turn } else { cross_int(u, (-px, -py)) };
                orientation * turn.signum() > 0
            };
            if orientation * cross_int(u_in, u_out) >= 0 { side(u_in) && side(u_out) } else { side(u_in) || side(u_out) }
        };
        let strictly_inside = |x: f64, y: f64| {
            for &(a, b, center_inside) in &tangents {
                let (ax, ay) = (a.x_nm as f64, a.y_nm as f64);
                let (dx, dy) = (b.x_nm as f64 - ax, b.y_nm as f64 - ay);
                let len = dx.hypot(dy);
                let along = ((x - ax) * dx + (y - ay) * dy) / len;
                let offset = (dx * (y - ay) - dy * (x - ax)) / len;
                if offset.abs() <= TANGENT_BAND_NM && along > TANGENT_BAND_NM && along < len - TANGENT_BAND_NM {
                    return center_inside && (self.concave || self.edges().filter(|&edge| edge != (a, b)).all(|edge| interior_side(edge, x, y)));
                }
            }
            if self.concave { polygon::inside_open_within(self.vertices(), x, y, 0.) } else { self.edges().all(|edge| interior_side(edge, x, y)) }
        };
        let (cx, cy) = (arc.center.x_nm as f64, arc.center.y_nm as f64);
        let r = arc_radius(arc);
        // Split parameters, each with a tie rank (-1 before, 0 at, 1 after an on-circle corner
        // with the same parameter) and the on-circle corner it is the parameter of, if any.
        let corner_at = |p: Point| corners.iter().position(|corner| corner.0 == p);
        let mut params = vec![(0.0_f64, 0_i8, corner_at(arc.start)), (sweep, 0, corner_at(arc.end))];
        params.extend(corners.iter().enumerate().filter(|(_, corner)| corner.1 > 0. && corner.1 < sweep).map(|(i, corner)| (corner.1, 0, Some(i))));
        // The sweep's direction at a point on the circle, as an integer tangent.
        let forward = |(px, py): (i128, i128)| if sign > 0. { (-py, px) } else { (py, -px) };
        for (a, b) in self.edges() {
            if tangents.iter().any(|&(ta, tb, _)| (ta, tb) == (a, b)) {
                continue;
            }
            let on_circle = |p: Point| squared_distance(arc.center, p) == r_sq;
            let (u, from_a, from_b) = (relative(b, a), relative(a, arc.center), relative(b, arc.center));
            let len_sq_int = dot_int(u, u);
            // An edge ending on the circle has the exact root there (a corner); its other root
            // follows from the exact sum of both roots, -2 (a - C).u / |u|^2.
            let (exact_roots, vertex) = match (on_circle(a), on_circle(b)) {
                _ if len_sq_int == 0 => continue,
                (true, true) => (Some(vec![]), None),
                (true, false) => (Some(vec![-2. * dot_int(from_a, u) as f64 / len_sq_int as f64]), Some(a)),
                (false, true) => (Some(vec![1. - 2. * dot_int(from_b, u) as f64 / len_sq_int as f64]), Some(b)),
                (false, false) => (None, None),
            };
            // That other root is v - 2 ((v - C).u / |u|^2) u for the on-circle vertex v: ahead of
            // v in the sweep's direction (1) or behind it (-1), by exact signs. Where its rounded
            // parameter lands on or past the corner's (within a quarter turn), it is pinned to the
            // corner's parameter on its exact side, so the corner decides only the sliver between
            // them and the rest of the interval is sampled beyond the crossing.
            let pinned = |delta: f64| {
                let i = corner_at(vertex?)?;
                let (v, corner_delta, _, _) = corners[i];
                let pv = relative(v, arc.center);
                let side = -dot_int(pv, u).signum() * dot_int(u, forward(pv)).signum();
                let gap = (delta - corner_delta + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                let over = (side > 0 && gap <= 0.) || (side < 0 && gap >= 0.);
                (over && gap.abs() < std::f64::consts::FRAC_PI_2).then_some((corner_delta, side as i8))
            };
            let (ax, ay, bx, by) = (a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
            let (dx, dy) = (bx - ax, by - ay);
            let len_sq = dx * dx + dy * dy;
            if len_sq == 0. {
                continue;
            }
            let (fx, fy) = (ax - cx, ay - cy);
            let half_b = fx * dx + fy * dy;
            let c = fx * fx + fy * fy - r * r;
            let disc = half_b * half_b - len_sq * c;
            let roots = match exact_roots {
                Some(roots) => roots,
                None if disc < 0. => continue,
                None => vec![(-half_b - disc.sqrt()) / len_sq, (-half_b + disc.sqrt()) / len_sq],
            };
            for t in roots {
                if !(0.0..=1.0).contains(&t) {
                    continue;
                }
                let (ix, iy) = (fx + t * dx, fy + t * dy);
                let delta = (sign * (iy.atan2(ix) - a0)).rem_euclid(std::f64::consts::TAU);
                if let Some((corner_delta, side)) = pinned(delta) {
                    if (side > 0 && corner_delta < sweep) || (side < 0 && corner_delta > 0. && corner_delta <= sweep) {
                        params.push((corner_delta, side, None));
                    }
                } else if ray_in_arc(arc, ix, iy) && delta > 0. && delta < sweep {
                    params.push((delta, 0, None));
                }
            }
        }
        params.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.1.cmp(&q.1)));
        params.dedup_by(|later, kept| {
            let same = later.0 == kept.0 && later.1 == kept.1;
            if same {
                kept.2 = kept.2.or(later.2);
            }
            same
        });
        params.windows(2).any(|w| {
            let ((start, _, start_corner), (end, _, end_corner)) = (w[0], w[1]);
            if end - start <= 1e-12 {
                return false;
            }
            let corner = match (start_corner, end_corner) {
                (Some(i), _) => Some((i, true)),
                (None, Some(i)) => Some((i, false)),
                (None, None) => None,
            };
            if let Some((i, ahead)) = corner {
                let (v, _, u_in, u_out) = corners[i];
                return enters_corner(v, u_in, u_out, ahead);
            }
            let angle = a0 + sign * 0.5 * (start + end);
            strictly_inside(cx + r * angle.cos(), cy + r * angle.sin())
        })
    }

    /// Test copper contact between two pads, including containment and rounded edges.
    pub(crate) fn overlaps(&self, other: &Self) -> bool {
        self.touches(other)
    }

    /// Bound the nearest pair of core points, expanding each by its own copper radius and
    /// rounding outward to whole nanometres. Overlapping cores use a common point. This is
    /// display geometry only: it does not change the checking distance or predicate.
    /// For circular sweeps or resolved material, return the conservative envelope of both contours.
    pub fn nearest_pair_bounds(&self, other: &Self) -> [Point; 2] {
        if self.arc.is_some() || other.arc.is_some() || self.regions.is_some() || other.regions.is_some() {
            let [ax, ay, bx, by] = self.bounds();
            let [cx, cy, dx, dy] = other.bounds();
            return [
                Point { x_nm: ax.min(cx).floor() as i64, y_nm: ay.min(cy).floor() as i64 },
                Point { x_nm: bx.max(dx).ceil() as i64, y_nm: by.max(dy).ceil() as i64 },
            ];
        }
        let (a, b) = self.nearest_core_pair(other);
        [
            Point {
                x_nm: (a.0 - self.radius).min(b.0 - other.radius).floor() as i64,
                y_nm: (a.1 - self.radius).min(b.1 - other.radius).floor() as i64,
            },
            Point {
                x_nm: (a.0 + self.radius).max(b.0 + other.radius).ceil() as i64,
                y_nm: (a.1 + self.radius).max(b.1 + other.radius).ceil() as i64,
            },
        ]
    }

    /// The middle of the gap between this contour and a circular-arc edge: halfway between the
    /// nearest point on the copper boundary and the nearest point on the arc, rounded to whole
    /// nanometres. Display geometry only: matches [`Self::gap_midpoint`] for straight edges, and
    /// uses the sweep midpoint for circular copper.
    pub(crate) fn gap_midpoint_to_arc(&self, arc: ArcEdge) -> Point {
        if self.regions.is_some() {
            return self.core[0];
        }
        if let Some(copper_arc) = self.arc_geometry() {
            return copper_arc.midpoint();
        }
        let ((ax, ay), (bx, by)) = self.nearest_core_arc_pair(arc);
        let (dx, dy) = (bx - ax, by - ay);
        let length = dx.hypot(dy);
        let shift = if length > 0. { self.radius / 2. / length } else { 0. };
        Point { x_nm: ((ax + bx) / 2. + dx * shift).round() as i64, y_nm: ((ay + by) / 2. + dy * shift).round() as i64 }
    }

    /// The nearest pair of a core point and a point on `arc`, in caller order.
    fn nearest_core_arc_pair(&self, arc: ArcEdge) -> Witness {
        for endpoint in [arc.start, arc.end] {
            if self.contains_core(endpoint) {
                let point = point_xy(endpoint);
                return (point, point);
            }
        }
        self.edges()
            .map(|(a, b)| closest_segment_arc_pair(a, b, arc))
            .min_by(|left, right| witness_distance_sq(*left).total_cmp(&witness_distance_sq(*right)))
            .unwrap_or_else(|| (point_xy(self.core[0]), closest_point_on_arc(self.core[0], arc)))
    }

    /// The middle of the gap between two contours: halfway between the nearest points of their
    /// copper boundaries, rounded to whole nanometres. Each nearest core point moves out by its
    /// own radius towards the other; cores that cross or overlap give a point they share. Like
    /// [`Self::nearest_pair_bounds`], display geometry only. An arc uses its sweep midpoint.
    /// A resolved contour uses its anchor, or the midpoint of two such anchors.
    pub fn gap_midpoint(&self, other: &Self) -> Point {
        match (self.regions.is_some(), other.regions.is_some()) {
            (true, true) => {
                let (a, b) = (self.core[0], other.core[0]);
                return Point { x_nm: a.x_nm.midpoint(b.x_nm), y_nm: a.y_nm.midpoint(b.y_nm) };
            }
            (true, false) => return self.core[0],
            (false, true) => return other.core[0],
            (false, false) => {}
        }
        if let Some(arc) = self.arc_geometry().or_else(|| other.arc_geometry()) {
            return arc.midpoint();
        }
        let ((ax, ay), (bx, by)) = self.nearest_core_pair(other);
        let (dx, dy) = (bx - ax, by - ay);
        let length = dx.hypot(dy);
        let shift = if length > 0. { (self.radius - other.radius) / 2. / length } else { 0. };
        Point { x_nm: ((ax + bx) / 2. + dx * shift).round() as i64, y_nm: ((ay + by) / 2. + dy * shift).round() as i64 }
    }

    /// The point halfway between the closest boundary points of two separated contours, rounded
    /// to whole nanometres. Unlike [`Self::gap_midpoint`], circular sweeps and resolved
    /// material use their measured boundaries instead of an anchor, so the point lies in the
    /// gap. `None` when such contours touch, or when their closest points cannot be measured.
    pub(super) fn nearest_boundary_midpoint(&self, other: &Self) -> Option<Point> {
        let straight = |contour: &Self| contour.arc.is_none() && contour.regions.is_none();
        if straight(self) && straight(other) {
            return Some(self.gap_midpoint(other));
        }
        let (first, second) = (self.material().ok()?, other.material().ok()?);
        let [a, b] = first.nearest_boundary_points_nm(&second).ok()??;
        Some(Point { x_nm: a[0].midpoint(b[0]).round() as i64, y_nm: a[1].midpoint(b[1]).round() as i64 })
    }

    /// The planar material of any contour in board nanometres, borrowed when already resolved.
    fn material(&self) -> pcbcraft_geometry::Result<std::borrow::Cow<'_, Regions>> {
        use std::borrow::Cow;
        if let Some(regions) = self.resolved_regions() {
            return Ok(Cow::Borrowed(regions));
        }
        if let Some(arc) = self.arc_geometry() {
            return arc.stroke_regions(0.).map(Cow::Owned);
        }
        self.planar_region(|p| [p.x_nm, p.y_nm], 0).map(Cow::Owned)
    }

    /// The nearest pair of core points, in caller order. A core point inside the other core is
    /// shared; otherwise the closest witnesses of every pair of core edges decide.
    fn nearest_core_pair(&self, other: &Self) -> Witness {
        let shared = self
            .vertices()
            .iter()
            .find(|&&point| other.contains_core(point))
            .or_else(|| other.vertices().iter().find(|&&point| self.contains_core(point)));
        if let Some(&point) = shared {
            let point = point_xy(point);
            return (point, point);
        }
        self.edges()
            .flat_map(|(a, b)| other.edges().map(move |(c, d)| closest_segment_pair(a, b, c, d)))
            .min_by(|left, right| witness_distance_sq(*left).total_cmp(&witness_distance_sq(*right)))
            .unwrap_or_else(|| (point_xy(self.core[0]), point_xy(other.core[0])))
    }

    /// Bounds for pruning pad contact and clearance candidates before testing their contours.
    pub fn bounds(&self) -> [f64; 4] {
        if let Some(bounds) = self.resolved_regions().and_then(Regions::bounds_nm) {
            return bounds;
        }
        if let Some(arc) = self.arc_geometry() {
            return arc.bounds();
        }
        let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for p in self.vertices() {
            let (x, y) = (p.x_nm as f64, p.y_nm as f64);
            bounds = [bounds[0].min(x - self.radius), bounds[1].min(y - self.radius), bounds[2].max(x + self.radius), bounds[3].max(y + self.radius)];
        }
        bounds
    }
}

/// Whether a path from `a` through `b` to `c` runs straight on at `b`: both legs lie exactly on
/// one line in integer nanometres (zero cross product, no tolerance) and point the same way.
/// A repeated point or a reversal is not a straight continuation.
pub(crate) fn continues_straight(a: Point, b: Point, c: Point) -> bool {
    let cross = i128::from(b.x_nm - a.x_nm) * i128::from(c.y_nm - b.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(c.x_nm - b.x_nm);
    let forward = i128::from(b.x_nm - a.x_nm) * i128::from(c.x_nm - b.x_nm) + i128::from(b.y_nm - a.y_nm) * i128::from(c.y_nm - b.y_nm);
    cross == 0 && forward > 0
}

/// Point-in-convex-polygon by consistent cross-product sign; boundary points count as inside.
pub(super) fn inside(point: Point, corners: &[Point]) -> bool {
    let mut sign = 0i8;
    for (a, b) in corners.iter().zip(corners.iter().cycle().skip(1)) {
        let cross = (b.x_nm - a.x_nm) as i128 * (point.y_nm - a.y_nm) as i128 - (b.y_nm - a.y_nm) as i128 * (point.x_nm - a.x_nm) as i128;
        let side = cross.signum() as i8;
        if side != 0 {
            if sign != 0 && side != sign {
                return false;
            }
            sign = side;
        }
    }
    true
}

/// Shortest distance between two closed segments in nanometers; zero when they cross.
pub(super) fn segment_distance(a: Point, b: Point, c: Point, d: Point) -> f64 {
    let cross =
        |o: Point, p: Point, q: Point| (p.x_nm - o.x_nm) as i128 * (q.y_nm - o.y_nm) as i128 - (p.y_nm - o.y_nm) as i128 * (q.x_nm - o.x_nm) as i128;
    let (d1, d2, d3, d4) = (cross(c, d, a), cross(c, d, b), cross(a, b, c), cross(a, b, d));
    if d1.signum() * d2.signum() < 0 && d3.signum() * d4.signum() < 0 {
        return 0.;
    }
    [point_distance(a, c, d), point_distance(b, c, d), point_distance(c, a, b), point_distance(d, a, b)].into_iter().fold(f64::INFINITY, f64::min)
}

/// Distance from a point to a closed segment; a degenerate segment is a point.
pub(super) fn point_distance(p: Point, a: Point, b: Point) -> f64 {
    let ((px, py), (ax, ay), (dx, dy), t) = segment_projection(p, a, b);
    ((px - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2)).sqrt()
}

type XY = (f64, f64);
type Witness = (XY, XY);

/// The radial join of an arc edge whose authored end lies off its start-radius circle, from
/// the sweep's circular end to the authored end; `None` when the end is on the circle.
pub(super) fn radial_join(arc: ArcEdge) -> Option<(XY, XY)> {
    if squared_distance(arc.center, arc.start) == squared_distance(arc.center, arc.end) {
        return None;
    }
    ArcGeometry::from_edge(arc).ok().map(|edge_arc| (edge_arc.circular_end(), point_xy(arc.end)))
}

/// Shortest distance between two closed floating segments; zero when they cross.
fn xy_segment_distance(a: XY, b: XY, c: XY, d: XY) -> f64 {
    let cross = |o: XY, p: XY, q: XY| (p.0 - o.0) * (q.1 - o.1) - (p.1 - o.1) * (q.0 - o.0);
    let (d1, d2, d3, d4) = (cross(c, d, a), cross(c, d, b), cross(a, b, c), cross(a, b, d));
    if d1 * d2 < 0. && d3 * d4 < 0. {
        return 0.;
    }
    let to_segment = |p: XY, a: XY, b: XY| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len_sq = dx * dx + dy * dy;
        let t = if len_sq == 0. { 0. } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len_sq).clamp(0., 1.) };
        (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
    };
    [to_segment(a, c, d), to_segment(b, c, d), to_segment(c, a, b), to_segment(d, a, b)].into_iter().fold(f64::INFINITY, f64::min)
}

fn point_nm_f64(point: Point) -> [f64; 2] {
    [point.x_nm as f64, point.y_nm as f64]
}

fn point_xy(point: Point) -> XY {
    (point.x_nm as f64, point.y_nm as f64)
}

/// Return the point, segment origin and direction, and its clamped projection fraction.
/// Keeping the fraction separate preserves the arithmetic of the existing gap predicate.
fn segment_projection(p: Point, a: Point, b: Point) -> (XY, XY, XY, f64) {
    let (px, py) = point_xy(p);
    let (ax, ay) = point_xy(a);
    let (bx, by) = point_xy(b);
    let (dx, dy) = (bx - ax, by - ay);
    let length = dx * dx + dy * dy;
    let t = if length > 0. { (((px - ax) * dx + (py - ay) * dy) / length).clamp(0., 1.) } else { 0. };
    ((px, py), (ax, ay), (dx, dy), t)
}

fn closest_point(p: Point, a: Point, b: Point) -> XY {
    let (_, (ax, ay), (dx, dy), t) = segment_projection(p, a, b);
    (ax + t * dx, ay + t * dy)
}

fn witness_distance_sq(((ax, ay), (bx, by)): Witness) -> f64 {
    (ax - bx).powi(2) + (ay - by).powi(2)
}

/// Return paired witnesses in caller order. A strict interior crossing uses its intersection;
/// touching, overlapping collinear, and degenerate segments are covered by endpoint projections.
fn closest_segment_pair(a: Point, b: Point, c: Point, d: Point) -> Witness {
    let cross = |o: Point, p: Point, q: Point| {
        let (px, py) = (i128::from(p.x_nm) - i128::from(o.x_nm), i128::from(p.y_nm) - i128::from(o.y_nm));
        let (qx, qy) = (i128::from(q.x_nm) - i128::from(o.x_nm), i128::from(q.y_nm) - i128::from(o.y_nm));
        px * qy - py * qx
    };
    let (ab_c, ab_d, cd_a, cd_b) = (cross(a, b, c), cross(a, b, d), cross(c, d, a), cross(c, d, b));
    if ab_c.signum() * ab_d.signum() < 0 && cd_a.signum() * cd_b.signum() < 0 {
        let t = cd_a as f64 / (cd_a - cd_b) as f64;
        let ((ax, ay), (bx, by)) = (point_xy(a), point_xy(b));
        let crossing = (ax + t * (bx - ax), ay + t * (by - ay));
        return (crossing, crossing);
    }
    let first = (point_xy(a), closest_point(a, c, d));
    [(point_xy(b), closest_point(b, c, d)), (closest_point(c, a, b), point_xy(c)), (closest_point(d, a, b), point_xy(d))]
        .into_iter()
        .fold(first, |best, pair| if witness_distance_sq(pair) < witness_distance_sq(best) { pair } else { best })
}

/// Compare the squared distance to a bounded closed segment with a squared half-nm threshold.
fn cmp_local_segment_distance(p: Point, a: Point, b: Point, squared: i128) -> Ordering {
    let (dx, dy) = (i128::from(b.x_nm - a.x_nm), i128::from(b.y_nm - a.y_nm));
    let (x, y) = (i128::from(p.x_nm - a.x_nm), i128::from(p.y_nm - a.y_nm));
    let projection = x * dx + y * dy;
    let length_sq = dx * dx + dy * dy;
    if projection <= 0 {
        (4 * (x * x + y * y)).cmp(&squared)
    } else if projection >= length_sq {
        (4 * ((x - dx).pow(2) + (y - dy).pow(2))).cmp(&squared)
    } else {
        (4 * (dx * y - dy * x).pow(2)).cmp(&(squared * length_sq))
    }
}

#[cfg(test)]
mod nearest_pair_tests {
    use super::*;

    fn at(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// Verifies exact tip tangency yields a single station only under closed contact, returns
    /// `None` for strict clearance or smaller radii, and expands to an interval above the gap.
    #[test]
    fn polygon_tip_tangency_is_a_single_station_only_for_closed_contact() {
        // The leg follows (3, 4); the tip is 100 µm along its normal at 4.2 mm.
        let leg = [at(0, 0), at(3_420_000, 4_560_000)];
        let edge = [at(2_440_000, 3_420_000), at(2_440_000, 3_500_000)];
        let t = 4_200_000. / 5_700_000.;
        assert_eq!(polygon_edge_interval(leg, edge, 100_000., true), Some((t, t)));
        assert_eq!(polygon_edge_interval(leg, edge, 100_000., false), None);
        assert_eq!(polygon_edge_interval(leg, edge, 99_999.5, true), None);
        assert!(polygon_edge_interval(leg, edge, 100_000.5, false).is_some_and(|(lo, hi)| lo < t && hi > t));
    }

    #[test]
    fn resolved_contour_respects_ring_holes_and_degenerate_capsules() {
        let profile = Arc::new(Regions::circular_ring([0, 0], 2_000_000.0, 500_000.0).unwrap());
        let ring = Contour::from_regions(profile.clone(), at(0, 0));
        assert!(std::ptr::eq(ring.resolved_regions().unwrap(), profile.as_ref()));
        assert!(ring.rounded_core().is_none() && ring.compact_core().is_none());
        assert_eq!(ring.clone(), ring);
        assert!(!ring.contains_core(at(0, 0)));
        assert!(ring.contains_core(at(2_000_000, 0)));
        assert!((ring.boundary_margin_nm(at(0, 0)) + 1_500_000.0).abs() < 1e-6);
        let bounds = ring.bounds();
        assert!(bounds[0] <= -2_500_000.0 && bounds[2] >= 2_500_000.0);

        let via = Contour::capsule(at(0, 0), at(0, 0), 250_000.5);
        assert!((ring.gap(&via) - 1_249_999.5).abs() < 1e-6);
        assert_eq!(ring.gap(&via), via.gap(&ring));
        assert!(!ring.touches(&via));
        let tangent = Contour::capsule(at(-1_000_000, 2_750_000), at(1_000_000, 2_750_000), 250_000.0);
        assert!(ring.touches(&tangent));
        assert!(!ring.penetrates_segment(at(-1_000_000, 2_500_000), at(1_000_000, 2_500_000)));
        assert!(ring.penetrates_segment(at(0, 0), at(3_000_000, 0)));

        let close = Contour::quadrilateral([at(2_500_002, -500), at(2_501_000, -500), at(2_501_000, 500), at(2_500_002, 500)]);
        assert!((ring.gap(&close) - 2.0).abs() < 1e-6);
        assert!(ring.touches(&Contour::from_regions(profile, at(1, 1))));
    }

    #[test]
    fn resolved_contour_measures_native_arc_sweeps() {
        let arc = Contour::circular(&ArcTrack {
            id: uuid::Uuid::from_u128(1),
            layer: uuid::Uuid::from_u128(2),
            center: at(0, 0),
            start: at(3_000_000, 0),
            end: at(0, 3_000_000),
            width_nm: 250_000,
            direction: Direction::Clockwise,
        })
        .unwrap();
        let ring = Contour::from_regions(Arc::new(Regions::circular_ring([0, 0], 2_000_000.0, 500_000.0).unwrap()), at(0, 0));
        assert!((ring.gap(&arc) - 375_000.0).abs() < 1e-6);
        assert!(!ring.touches(&arc));
    }

    /// The far track endpoint does not affect the local frame; both half-nanometre radii fit.
    #[test]
    fn nearest_bounds_frame_local_parts_of_long_copper() {
        let track = Contour::capsule(at(-10_000, 0), at(10_000, 0), 50.5);
        let via = Contour::capsule(at(250, 190), at(250, 190), 60.5);
        let bounds = [at(189, -51), at(311, 251)];
        assert_eq!(track.nearest_pair_bounds(&via), bounds);
        assert_eq!(via.nearest_pair_bounds(&track), bounds);
    }

    /// Proper crossings and containment choose a point shared by the two cores.
    #[test]
    fn nearest_bounds_cover_crossing_and_contained_cores() {
        let a = Contour::capsule(at(-1_000, 0), at(1_000, 0), 31.5);
        let b = Contour::capsule(at(0, -1_000), at(0, 1_000), 25.0);
        assert_eq!(a.nearest_pair_bounds(&b), [at(-32, -32), at(32, 32)]);
        let pad = Contour::pad(
            at(0, 0),
            [at(-100, -100), at(100, -100), at(100, 100), at(-100, 100)],
            crate::board::definition::PadShape::Rectangle,
            0,
            (200, 200),
        );
        let via = Contour::capsule(at(20, 30), at(20, 30), 10.0);
        assert_eq!(pad.nearest_pair_bounds(&via), [at(10, 20), at(30, 40)]);
    }

    /// The gap midpoint lies halfway between the copper boundaries, not the centres, in either
    /// argument order; crossing cores give their crossing point.
    #[test]
    fn gap_midpoint_is_halfway_between_the_copper_boundaries() {
        let track = Contour::capsule(at(-10_000, 0), at(10_000, 0), 50.);
        let via = Contour::capsule(at(250, 1_000), at(250, 1_000), 100.);
        assert_eq!(track.gap_midpoint(&via), at(250, 475));
        assert_eq!(via.gap_midpoint(&track), at(250, 475));
        let a = Contour::capsule(at(-1_000, 10), at(1_000, 10), 31.5);
        let b = Contour::capsule(at(20, -1_000), at(20, 1_000), 25.0);
        assert_eq!(a.gap_midpoint(&b), at(20, 10));
    }
}

/// Locate closest approach on the first closed segment. For a tied parallel
/// overlap, prefer the station towards the incoming leg's tip.
pub(super) fn closest_station([a, b]: [Point; 2], [c, d]: [Point; 2]) -> f64 {
    let (u, v, w) = (delta(a, b), delta(c, d), delta(a, c));
    let denominator = cross(u, v);
    if denominator != 0. {
        let (t, s) = (cross(w, v) / denominator, cross(w, u) / denominator);
        if (0. ..=1.).contains(&t) && (0. ..=1.).contains(&s) {
            return t;
        }
    }
    let length2 = dot(u, u);
    if length2 == 0. {
        return 0.;
    }
    let project = |p| (dot(delta(a, p), u) / length2).clamp(0., 1.);
    let tip = project(d);
    [(point_distance(d, a, b), project(d)), (point_distance(c, a, b), project(c)), (point_distance(a, c, d), 0.), (point_distance(b, c, d), 1.)]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| (a.1 - tip).abs().total_cmp(&(b.1 - tip).abs())))
        .map_or(0., |(_, station)| station)
}

/// Classify a polygon edge before computing floating roots. For disjoint segments
/// a minimum is attained at an endpoint projection. At equality those witnesses
/// give the entire tangent set (a single station or a parallel overlap), even
/// when rounding the disk discriminant would erase or widen the contact.
fn polygon_edge_interval([a, b]: [Point; 2], [c, d]: [Point; 2], radius: f64, closed: bool) -> Option<(f64, f64)> {
    let squared = ((2. * radius) as i128).pow(2);
    let u = relative(b, a);
    let length_sq = dot_int(u, u);
    let project = |p| dot_int(relative(p, a), u).clamp(0, length_sq) as f64 / length_sq as f64;
    let mut enters = polygon::intersect(a, b, c, d);
    let (mut lo, mut hi) = (1_f64, 0_f64);
    // The authorized endpoint lies on this pad. Cross products are at most
    // the pad span times (leg length + pad span), so their squares fit i128.
    for (p, x, y, t) in [(a, c, d, 0.), (b, c, d, 1.), (c, a, b, project(c)), (d, a, b, project(d))] {
        let distance = cmp_local_segment_distance(p, x, y, squared);
        if !distance.is_gt() {
            enters |= distance.is_lt();
            lo = lo.min(t);
            hi = hi.max(t);
        }
    }
    if enters {
        // The capsule is convex. Keep the witnesses even for a penetration
        // too shallow for the floating interval to resolve.
        if let Some((start, end)) = proximity_interval([a, b], [c, d], radius) {
            return Some((lo.min(start), hi.max(end)));
        }
        if lo > hi {
            // A proper crossing with neither segment's endpoints in range.
            let v = relative(d, c);
            let t = cross_int(relative(c, a), v) as f64 / cross_int(u, v) as f64;
            return Some((t, t));
        }
    }
    ((enters || closed) && lo <= hi).then_some((lo, hi))
}

/// The parameter interval where a straight leg enters an expanded capsule.
/// End discs and the central strip cover the same capsule as the exact gap check.
pub(super) fn proximity_interval([a, b]: [Point; 2], [c, d]: [Point; 2], radius: f64) -> Option<(f64, f64)> {
    let (u, v, w) = (delta(a, b), delta(c, d), delta(c, a));
    let interval = |offset: f64, slope: f64, low: f64, high: f64| {
        if slope == 0. {
            return (low <= offset && offset <= high).then_some((0., 1.));
        }
        let (x, y) = ((low - offset) / slope, (high - offset) / slope);
        let (start, end) = (x.min(y).max(0.), x.max(y).min(1.));
        (start <= end).then_some((start, end))
    };
    let disc = |at| {
        let w = delta(at, a);
        let length2 = dot(u, u);
        let depth = radius * radius - cross(u, w).powi(2) / length2;
        (depth >= 0.).then(|| depth.sqrt() * length2.sqrt()).and_then(|r| interval(dot(w, u), length2, -r, r))
    };
    let strip = || {
        let length2 = dot(v, v);
        if length2 == 0. {
            return None;
        }
        let height = radius * length2.sqrt();
        let (x0, x1) = interval(dot(w, v), dot(u, v), 0., length2)?;
        let (y0, y1) = interval(cross(v, w), cross(v, u), -height, height)?;
        let (start, end) = (x0.max(y0), x1.min(y1));
        (start <= end).then_some((start, end))
    };
    [disc(c), disc(d), strip()].into_iter().flatten().reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
}

fn delta(a: Point, b: Point) -> (f64, f64) {
    ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64)
}
fn cross(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.0 * b.1 - a.1 * b.0
}
fn dot(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

#[cfg(test)]
#[test]
fn closest_parallel_station_follows_the_tip() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let source = [p(0, 0), p(10, 0)];
    assert_eq!(closest_station(source, [p(4, 1), p(20, 1)]), 1.);
    assert_eq!(closest_station(source, [p(20, 1), p(4, 1)]), 0.4);
}

/// Authored radius of an arc from its center to its start endpoint, in nanometers.
pub(crate) fn arc_radius(arc: ArcEdge) -> f64 {
    ((arc.start.x_nm - arc.center.x_nm) as f64).hypot((arc.start.y_nm - arc.center.y_nm) as f64)
}

/// Start angle, positive angular sweep and direction sign (`+1` CW, `-1` CCW) in board
/// coordinates (X right, Y down). Only a full circle (equal endpoints) has a sweep of 2π.
/// When the endpoint rays are nearly parallel, the rounded `atan2` difference cannot tell a
/// tiny sweep from a near-full one, so exact integer cross and dot products decide, as in
/// `ArcGeometry`; distinct ends on one ray have no angular sweep.
pub(crate) fn arc_angles(arc: ArcEdge) -> (f64, f64, f64) {
    use std::f64::consts::TAU;
    let (s, e) = (relative(arc.start, arc.center), relative(arc.end, arc.center));
    let a0 = (s.1 as f64).atan2(s.0 as f64);
    let a1 = (e.1 as f64).atan2(e.0 as f64);
    let sign = match arc.direction {
        Direction::Clockwise => 1.0,
        Direction::Counterclockwise => -1.0,
    };
    if arc.start == arc.end {
        return (a0, TAU, sign);
    }
    let mut sweep = (sign * (a1 - a0)).rem_euclid(TAU);
    let (cross, dot) = (cross_int(s, e), dot_int(s, e));
    if dot > 0 && (sweep <= 1e-12 || sweep >= TAU - 1e-12) {
        let delta = (cross.unsigned_abs() as f64).atan2(dot as f64);
        let forward = if sign > 0. { cross > 0 } else { cross < 0 };
        sweep = if cross == 0 {
            0.
        } else if forward {
            delta.max(f64::MIN_POSITIVE)
        } else {
            (TAU - delta).min(f64::from_bits(TAU.to_bits() - 1))
        };
    }
    (a0, sweep, sign)
}

/// Whether the ray `(vx, vy)` from `arc.center` lies on the closed arc sweep (including endpoints),
/// using floating-point cross products without `atan2` wrap-around ambiguity.
pub(crate) fn ray_in_arc(arc: ArcEdge, vx: f64, vy: f64) -> bool {
    let (mut sx, mut sy) = ((arc.start.x_nm - arc.center.x_nm) as f64, (arc.start.y_nm - arc.center.y_nm) as f64);
    let (mut ex, mut ey) = ((arc.end.x_nm - arc.center.x_nm) as f64, (arc.end.y_nm - arc.center.y_nm) as f64);
    if arc.direction == Direction::Counterclockwise {
        std::mem::swap(&mut sx, &mut ex);
        std::mem::swap(&mut sy, &mut ey);
    }
    let cross_se = sx * ey - sy * ex;
    let cross_sv = sx * vy - sy * vx;
    let cross_ve = vx * ey - vy * ex;
    if cross_se > 0.0 {
        cross_sv >= 0.0 && cross_ve >= 0.0
    } else if cross_se < 0.0 {
        cross_sv >= 0.0 || cross_ve >= 0.0
    } else {
        cross_sv >= 0.0
    }
}

/// Compare `a * sqrt(m)` with `b * sqrt(n)` without rounding an endpoint onto/off a ray.
/// The terms used below have a nonnegative radicand and squared magnitudes bounded by u128.
fn cmp_radicals(a: i128, m: u128, b: i128, n: u128) -> Ordering {
    let a = if m == 0 { 0 } else { a };
    let b = if n == 0 { 0 } else { b };
    match a.signum().cmp(&b.signum()) {
        Ordering::Equal => {
            let order = (a.unsigned_abs().pow(2) * m).cmp(&(b.unsigned_abs().pow(2) * n));
            if a < 0 { order.reverse() } else { order }
        }
        order => order,
    }
}

fn relative(p: Point, center: Point) -> (i128, i128) {
    (i128::from(p.x_nm) - i128::from(center.x_nm), i128::from(p.y_nm) - i128::from(center.y_nm))
}

/// Strict sweep membership for a horizontal circle root at `(side * sqrt(root_sq), y)`.
fn strictly_in_arc(arc: ArcEdge, side: i128, root_sq: u128, y: i128) -> bool {
    let (mut s, mut e) = (relative(arc.start, arc.center), relative(arc.end, arc.center));
    if arc.direction == Direction::Counterclockwise {
        std::mem::swap(&mut s, &mut e);
    }
    let after_start = cmp_radicals(s.0 * y, 1, s.1 * side, root_sq).is_gt();
    let before_end = cmp_radicals(e.1 * side, root_sq, e.0 * y, 1).is_gt();
    match (s.0 * e.1).cmp(&(s.1 * e.0)) {
        Ordering::Greater => after_start && before_end,
        Ordering::Less => after_start || before_end,
        Ordering::Equal => after_start,
    }
}

/// Closed integer bounding box `[min_x, min_y, max_x, max_y]` of a circular arc, including any
/// cardinal extrema that lie on the arc sweep.
pub(crate) fn arc_bounds(arc: ArcEdge) -> [i64; 4] {
    let r_sq = squared_distance(arc.center, arc.start) as u128;
    let end_sq = squared_distance(arc.center, arc.end) as u128;
    let (ex, ey) = relative(arc.end, arc.center);
    let projected_axis = |v: i128| {
        let guess = (v as f64 * ((r_sq as f64) / (end_sq as f64)).sqrt()).round() as i64;
        match cmp_radicals(v, r_sq, i128::from(guess), end_sq) {
            Ordering::Less => (guess - 1, guess),
            Ordering::Equal => (guess, guess),
            Ordering::Greater => (guess, guess + 1),
        }
    };
    let (lo_x, hi_x) = projected_axis(ex);
    let (lo_y, hi_y) = projected_axis(ey);
    let mut min_x = arc.start.x_nm.min(arc.end.x_nm).min(arc.center.x_nm + lo_x);
    let mut min_y = arc.start.y_nm.min(arc.end.y_nm).min(arc.center.y_nm + lo_y);
    let mut max_x = arc.start.x_nm.max(arc.end.x_nm).max(arc.center.x_nm + hi_x);
    let mut max_y = arc.start.y_nm.max(arc.end.y_nm).max(arc.center.y_nm + hi_y);
    let floor = r_sq.isqrt();
    let r = if floor * floor < r_sq { floor + 1 } else { floor } as i64;
    if integer_ray_in_arc(arc, (1, 0)) {
        max_x = max_x.max(arc.center.x_nm.saturating_add(r));
    }
    if integer_ray_in_arc(arc, (-1, 0)) {
        min_x = min_x.min(arc.center.x_nm.saturating_sub(r));
    }
    if integer_ray_in_arc(arc, (0, 1)) {
        max_y = max_y.max(arc.center.y_nm.saturating_add(r));
    }
    if integer_ray_in_arc(arc, (0, -1)) {
        min_y = min_y.min(arc.center.y_nm.saturating_sub(r));
    }
    [min_x, min_y, max_x, max_y]
}

/// Closest point on a circular arc to `p`, considering endpoints and the radial projection
/// when that ray lies inside the arc sweep.
fn closest_point_on_arc(p: Point, arc: ArcEdge) -> XY {
    let p_xy = point_xy(p);
    let mut best = point_xy(arc.start);
    let mut best_sq = witness_distance_sq((p_xy, best));
    let end = point_xy(arc.end);
    let end_sq = witness_distance_sq((p_xy, end));
    if end_sq < best_sq {
        best = end;
        best_sq = end_sq;
    }
    let (cx, cy) = point_xy(arc.center);
    let (vx, vy) = (p_xy.0 - cx, p_xy.1 - cy);
    let dist = vx.hypot(vy);
    if dist > 0.0 && ray_in_arc(arc, vx, vy) {
        let r = arc_radius(arc);
        let proj = (cx + vx * r / dist, cy + vy * r / dist);
        if witness_distance_sq((p_xy, proj)) < best_sq {
            best = proj;
        }
    }
    best
}

/// Paired closest witnesses `(on_segment, on_arc)` between a closed segment and a circular arc.
/// A segment-arc intersection yields that shared crossing point.
fn closest_segment_arc_pair(a: Point, b: Point, arc: ArcEdge) -> Witness {
    let mut best = (point_xy(a), closest_point_on_arc(a, arc));
    let mut consider = |pair: Witness| {
        if witness_distance_sq(pair) < witness_distance_sq(best) {
            best = pair;
        }
    };
    consider((point_xy(b), closest_point_on_arc(b, arc)));
    let ((ax, ay), (bx, by)) = (point_xy(a), point_xy(b));
    let (dx, dy) = (bx - ax, by - ay);
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0.0 {
        return best;
    }
    consider((closest_point(arc.start, a, b), point_xy(arc.start)));
    consider((closest_point(arc.end, a, b), point_xy(arc.end)));
    let (cx, cy) = point_xy(arc.center);
    let (fx, fy) = (ax - cx, ay - cy);
    let r = arc_radius(arc);
    let half_b = fx * dx + fy * dy;
    let t_closest = (-half_b / len_sq).clamp(0.0, 1.0);
    let (mx, my) = (fx + t_closest * dx, fy + t_closest * dy);
    let m_dist = mx.hypot(my);
    if m_dist > 0.0 && ray_in_arc(arc, mx, my) {
        consider(((cx + mx, cy + my), (cx + mx * r / m_dist, cy + my * r / m_dist)));
    }
    let c = fx * fx + fy * fy - r * r;
    let disc = half_b * half_b - len_sq * c;
    if disc >= 0.0 {
        let root = disc.sqrt();
        for t in [(-half_b - root) / len_sq, (-half_b + root) / len_sq] {
            if (0.0..=1.0).contains(&t) {
                let (ix, iy) = (fx + t * dx, fy + t * dy);
                if ray_in_arc(arc, ix, iy) {
                    let hit = (cx + ix, cy + iy);
                    return (hit, hit);
                }
            }
        }
    }
    best
}

/// Exact analytic shortest distance from a point to a circular arc in nanometers.
pub(crate) fn point_to_arc_distance(p: Point, arc: ArcEdge) -> f64 {
    let ds = ((p.x_nm - arc.start.x_nm) as f64).hypot((p.y_nm - arc.start.y_nm) as f64);
    let de = ((p.x_nm - arc.end.x_nm) as f64).hypot((p.y_nm - arc.end.y_nm) as f64);
    let mut best = ds.min(de);
    let (vx, vy) = ((p.x_nm - arc.center.x_nm) as f64, (p.y_nm - arc.center.y_nm) as f64);
    let dist = vx.hypot(vy);
    if dist > 0.0 && ray_in_arc(arc, vx, vy) {
        best = best.min((dist - arc_radius(arc)).abs());
    }
    best
}

/// Exact analytic shortest distance between a closed segment and a circular arc in nanometers;
/// zero when they intersect or touch.
pub(crate) fn segment_to_arc_distance(a: Point, b: Point, arc: ArcEdge) -> f64 {
    let mut best = point_to_arc_distance(a, arc).min(point_to_arc_distance(b, arc));
    let (ax, ay, bx, by) = (a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
    let (dx, dy) = (bx - ax, by - ay);
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0.0 {
        return best;
    }
    best = best.min(point_distance(arc.start, a, b)).min(point_distance(arc.end, a, b));
    let (cx, cy) = (arc.center.x_nm as f64, arc.center.y_nm as f64);
    let (fx, fy) = (ax - cx, ay - cy);
    let r = arc_radius(arc);
    let half_b = fx * dx + fy * dy;
    let t_closest = (-half_b / len_sq).clamp(0.0, 1.0);
    let (mx, my) = (fx + t_closest * dx, fy + t_closest * dy);
    let m_dist = mx.hypot(my);
    if m_dist > 0.0 && ray_in_arc(arc, mx, my) {
        best = best.min((m_dist - r).abs());
    }
    let c = fx * fx + fy * fy - r * r;
    let disc = half_b * half_b - len_sq * c;
    if disc >= 0.0 {
        let root = disc.sqrt();
        for t in [(-half_b - root) / len_sq, (-half_b + root) / len_sq] {
            if (0.0..=1.0).contains(&t) {
                let (ix, iy) = (fx + t * dx, fy + t * dy);
                if ray_in_arc(arc, ix, iy) {
                    return 0.0;
                }
            }
        }
    }
    best
}

/// A nonzero radial step from the authored end to its projection onto the start circle.
/// Fill and inter-contour meeting use this same closed segment, not a proximity threshold.
#[derive(Clone, Copy)]
struct RadialJoin {
    center: Point,
    end: Point,
    ray: (i128, i128),
    end_sq: u128,
    radius_sq: u128,
}

/// Order nonnegative rational numbers without overflowing a cross product. The uncommon
/// wide-product case uses Euclid's division, reversing the order at each reciprocal.
fn compare_fractions(mut n: u128, mut d: u128, mut m: u128, mut e: u128) -> Ordering {
    if let (Some(left), Some(right)) = (n.checked_mul(e), m.checked_mul(d)) {
        return left.cmp(&right);
    }
    let mut reverse = false;
    loop {
        let (a, b) = (n % d, m % e);
        let order = (n / d).cmp(&(m / e));
        if order.is_ne() || a == 0 || b == 0 {
            let order = order.then_with(|| a.cmp(&b));
            return if reverse { order.reverse() } else { order };
        }
        (n, d, m, e) = (d, a, e, b);
        reverse = !reverse;
    }
}

/// Compare `sqrt(a) + sqrt(b)` to `sqrt(c)` using bounded squared distances.
fn compare_distance_sum(a: u128, b: u128, c: u128) -> Ordering {
    if let Some(remainder) = c.checked_sub(a + b) { (4 * a * b).cmp(&(remainder * remainder)) } else { Ordering::Greater }
}

fn cross_int(a: (i128, i128), b: (i128, i128)) -> i128 {
    a.0 * b.1 - a.1 * b.0
}

/// Inclusive sweep membership of one real intersection of a line with an arc's start circle,
/// decided without rounding the root. The line is `offset + t * ray` relative to the arc center,
/// `line_cross = cross(ray, offset)`, `disc = |ray|² r² - line_cross²`, and `side` selects the
/// root `t = (side * sqrt(disc) - dot(offset, ray)) / |ray|²`.
fn root_in_sweep(arc: ArcEdge, ray: (i128, i128), line_cross: i128, disc: u128, side: i128) -> bool {
    let (mut s, mut e) = (relative(arc.start, arc.center), relative(arc.end, arc.center));
    if arc.direction == Direction::Counterclockwise {
        std::mem::swap(&mut s, &mut e);
    }
    // Multiply cross(v, root) by the positive ray length squared. The result is
    // line_cross * dot(v, ray) + side * cross(v, ray) * sqrt(discriminant).
    let cross_at_root = |v| {
        let along = dot_int(v, ray);
        let across = side * cross_int(v, ray);
        let lhs_sign = if disc == 0 { 0 } else { across.signum() };
        let rhs_sign = -line_cross.signum() * along.signum();
        if lhs_sign == rhs_sign && lhs_sign != 0 {
            let order = compare_fractions(disc, line_cross.unsigned_abs().pow(2), along.unsigned_abs().pow(2), across.unsigned_abs().pow(2));
            if lhs_sign < 0 { order.reverse() } else { order }
        } else {
            lhs_sign.cmp(&rhs_sign)
        }
    };
    let after_start = !cross_at_root(s).is_lt();
    let before_end = !cross_at_root(e).is_gt();
    match cross_int(s, e).cmp(&0) {
        Ordering::Greater => after_start && before_end,
        Ordering::Less => after_start || before_end,
        Ordering::Equal => after_start,
    }
}

fn dot_int(a: (i128, i128), b: (i128, i128)) -> i128 {
    a.0 * b.0 + a.1 * b.1
}

impl RadialJoin {
    /// Return a closing segment only when the authored end is off the start circle.
    fn of(arc: ArcEdge) -> Option<Self> {
        let radius_sq = squared_distance(arc.center, arc.start) as u128;
        let end_sq = squared_distance(arc.center, arc.end) as u128;
        (radius_sq != end_sq).then_some(Self { center: arc.center, end: arc.end, ray: relative(arc.end, arc.center), end_sq, radius_sq })
    }

    /// Whether rational `n/d` is on the join in center-to-end units, `[1, sqrt(r²/e²)]`
    /// (or the reverse). Integer products for either individual square fit in u128.
    fn contains_fraction(self, n: i128, d: i128) -> bool {
        if n.signum() != d.signum() || n == 0 {
            return false;
        }
        let (n, d) = (n.unsigned_abs(), d.unsigned_abs());
        let order = compare_fractions(n * n, d * d, self.radius_sq, self.end_sq);
        if self.radius_sq > self.end_sq { n >= d && !order.is_gt() } else { n <= d && !order.is_lt() }
    }

    /// Test integer point membership on the closed join, including its projected end.
    fn contains(self, point: Point) -> bool {
        let v = relative(point, self.center);
        cross_int(v, self.ray) == 0 && if self.ray.0 != 0 { self.contains_fraction(v.0, self.ray.0) } else { self.contains_fraction(v.1, self.ray.1) }
    }

    /// Check exact contact with a closed integer segment, including collinear overlap.
    fn meets_segment(self, a: Point, b: Point) -> bool {
        let dir = relative(b, a);
        let v = relative(a, self.center);
        let den = cross_int(self.ray, dir);
        if den == 0 {
            return self.contains(a) || self.contains(b) || point_on_segment(self.end, a, b);
        }
        let segment = cross_int(v, self.ray);
        (0..=den.abs()).contains(&(segment * den.signum())) && self.contains_fraction(cross_int(v, dir), den)
    }

    /// Compare `a * sqrt(radius_sq / end_sq)` with `b` without rounding the projected end.
    fn compare_projected(self, a: i128, b: i128) -> Ordering {
        let sign = a.signum().cmp(&b.signum());
        if sign.is_eq() && a != 0 {
            let absolute = compare_fractions(a.unsigned_abs().pow(2), b.unsigned_abs().pow(2), self.end_sq, self.radius_sq);
            if a < 0 { absolute.reverse() } else { absolute }
        } else {
            sign
        }
    }

    /// Test the projected endpoint against another arc's inclusive angular sweep without
    /// rounding. `offset` is this join's center relative to the other arc's center.
    fn projected_ray_in_sweep(self, arc: ArcEdge, offset: (i128, i128)) -> bool {
        let (mut s, mut e) = (relative(arc.start, arc.center), relative(arc.end, arc.center));
        if arc.direction == Direction::Counterclockwise {
            std::mem::swap(&mut s, &mut e);
        }
        let after_start = !self.compare_projected(cross_int(s, self.ray), -cross_int(s, offset)).is_lt();
        let before_end = !self.compare_projected(cross_int(self.ray, e), -cross_int(offset, e)).is_lt();
        match cross_int(s, e).cmp(&0) {
            Ordering::Greater => after_start && before_end,
            Ordering::Less => after_start || before_end,
            Ordering::Equal => after_start,
        }
    }

    /// Check exact contact between two closed radial joins, including collinear overlap.
    fn meets_join(self, other: Self) -> bool {
        let v = relative(other.center, self.center);
        let den = cross_int(self.ray, other.ray);
        if den != 0 {
            return self.contains_fraction(cross_int(v, other.ray), den) && other.contains_fraction(cross_int(v, self.ray), den);
        }
        if cross_int(v, self.ray) != 0 {
            return false;
        }
        if self.contains(other.end) || other.contains(self.end) {
            return true;
        }
        // With neither authored end contained, collinear joins meet only if both extend
        // into their gap and their projected ends reach or pass each other. Orient the
        // common line from our authored end toward the other one.
        let gap = relative(other.end, self.end);
        let a = dot_int(self.ray, gap).signum();
        let b = dot_int(other.ray, gap).signum();
        if a * (self.radius_sq as i128 - self.end_sq as i128).signum() <= 0 || b * (other.radius_sq as i128 - other.end_sq as i128).signum() >= 0 {
            return false;
        }
        // Signed distance from our projected end to the other's is the sum of three
        // signed roots: the center displacement and the two directed circle radii.
        let terms = [(dot_int(v, gap).signum(), dot_int(v, v) as u128), (-a, self.radius_sq), (b, other.radius_sq)];
        let mut positive = [0; 3];
        let mut negative = [0; 3];
        let (mut pos, mut neg) = (0, 0);
        for (sign, square) in terms {
            if sign > 0 {
                positive[pos] = square;
                pos += 1;
            } else if sign < 0 {
                negative[neg] = square;
                neg += 1;
            }
        }
        match (pos, neg) {
            (0, _) => true,
            (_, 0) => false,
            (1, _) => !compare_distance_sum(negative[0], negative[1], positive[0]).is_lt(),
            _ => !compare_distance_sum(positive[0], positive[1], negative[0]).is_gt(),
        }
    }

    /// Check exact contact with the circular part of an arc, not its own radial join.
    fn meets_sweep(self, arc: ArcEdge) -> bool {
        self.meets_sweep_except(arc, &[])
    }

    /// Test radial-join contact, excluding shared authored vertices of consecutive edges.
    fn meets_sweep_except(self, arc: ArcEdge, shared: &[Point]) -> bool {
        if (!shared.contains(&arc.start) && self.contains(arc.start)) || (!shared.contains(&self.end) && on_sweep_circle(self.end, arc)) {
            return true;
        }
        if self.center == arc.center {
            let r = squared_distance(arc.center, arc.start) as u128;
            return (r != self.end_sq || !shared.contains(&self.end))
                && (self.radius_sq.min(self.end_sq)..=self.radius_sq.max(self.end_sq)).contains(&r)
                && integer_ray_in_arc(arc, self.ray);
        }
        let offset = relative(self.center, arc.center);
        let a = self.end_sq as i128;
        let b = dot_int(offset, self.ray);
        let other_radius = squared_distance(arc.start, arc.center);
        let k = dot_int(offset, offset) + self.radius_sq as i128 - other_radius;
        // Classify the circle equation and its vertex at both endpoints before rounding.
        let projected_f = self.compare_projected(2 * b, -k);
        if projected_f.is_eq() && self.projected_ray_in_sweep(arc, offset) {
            return true;
        }
        let cross = cross_int(self.ray, offset);
        let disc = a * other_radius - cross * cross;
        if disc < 0 {
            return false;
        }
        let authored_f = squared_distance(self.end, arc.center) - other_radius;
        let authored_vertex = (a + b).cmp(&0);
        let projected_vertex = self.compare_projected(a, -b);
        // Clip each circle root to the radial interval using the signs of the equation
        // and position relative to the vertex, without approximating either endpoint.
        [-1, 1].into_iter().any(|side| {
            let left = side < 0;
            let to_root = |vertex: Ordering, equation: Ordering| {
                if disc == 0 {
                    vertex
                } else if left {
                    if vertex.is_lt() { equation.reverse() } else { Ordering::Greater }
                } else if vertex.is_gt() {
                    equation
                } else {
                    Ordering::Less
                }
            };
            let from_authored = to_root(authored_vertex, authored_f.cmp(&0));
            let from_projected = to_root(projected_vertex, projected_f);
            // Endpoints on the sweep were tested exactly above; only test interior roots here.
            from_authored.is_ne()
                && from_projected.is_ne()
                && from_authored != from_projected
                && root_in_sweep(arc, self.ray, cross, disc as u128, side)
        })
    }
}

/// Radial closing joins distinguish proper crossings, collinear overlaps, endpoint touches and gaps.
#[cfg(test)]
#[test]
fn radial_joins_distinguish_crossing_overlap_touch_and_gap() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let join = |center, start, end| {
        super::arc::validate_arc_geometry(center, start, end).unwrap();
        RadialJoin::of(ArcEdge { center, start, end, direction: Direction::Clockwise }).unwrap()
    };
    let rising = join(p(-1, -2), p(2, -2), p(0, 0));
    let falling = join(p(-1, 3), p(2, 3), p(0, 1));
    assert!(rising.meets_join(falling) && falling.meets_join(rising), "proper crossing at (1/4, 1/2)");
    assert!(!rising.meets_join(join(p(-1, 3), p(1, 3), p(0, 1))), "reversed displacement stays away");

    let diagonal = join(p(-1, -1), p(1, 0), p(0, 0));
    let overlap = join(p(2, 2), p(4, 3), p(1, 1));
    assert!(diagonal.meets_join(overlap) && overlap.meets_join(diagonal), "overlap without shared authored endpoints");
    assert!(!diagonal.meets_join(join(p(2, 2), p(4, 2), p(1, 1))), "collinear projections leave a gap");
    assert!(join(p(-1, 0), p(-1, 2), p(0, 0)).meets_join(join(p(3, 0), p(3, 2), p(2, 0))), "projected ends touch exactly");
}

/// Integer point membership in the start-radius sweep and its closing radial segment.
pub(crate) fn point_on_arc(point: Point, arc: ArcEdge) -> bool {
    point == arc.start || point == arc.end || on_sweep_circle(point, arc) || RadialJoin::of(arc).is_some_and(|join| join.contains(point))
}

/// Test integer point membership in the inclusive start-radius sweep, excluding the radial join.
fn on_sweep_circle(point: Point, arc: ArcEdge) -> bool {
    squared_distance(arc.center, point) == squared_distance(arc.center, arc.start) && integer_ray_in_arc(arc, relative(point, arc.center))
}

/// Test a nonzero integer ray from the arc center against the inclusive sweep, regardless of radius.
fn integer_ray_in_arc(arc: ArcEdge, v: (i128, i128)) -> bool {
    let (mut s, mut e) = (relative(arc.start, arc.center), relative(arc.end, arc.center));
    if arc.direction == Direction::Counterclockwise {
        std::mem::swap(&mut s, &mut e);
    }
    let after_start = s.0 * v.1 >= s.1 * v.0;
    let before_end = v.0 * e.1 >= v.1 * e.0;
    match (s.0 * e.1).cmp(&(s.1 * e.0)) {
        Ordering::Greater => after_start && before_end,
        Ordering::Less => after_start || before_end,
        Ordering::Equal => after_start,
    }
}

/// Whether an integer point lies on the closed straight segment, including point segments.
pub(crate) fn point_on_segment(p: Point, a: Point, b: Point) -> bool {
    let (dx, dy) = (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
    let (px, py) = (i128::from(p.x_nm) - i128::from(a.x_nm), i128::from(p.y_nm) - i128::from(a.y_nm));
    dx * py == dy * px && (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm) && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm)
}

/// Segment contact with the sweep or its radial join, not with a padded arc.
pub(crate) fn segment_meets_arc(a: Point, b: Point, arc: ArcEdge) -> bool {
    segment_meets_arc_except(a, b, arc, &[])
}

/// Whether a line and an arc meet somewhere other than the listed shared end vertices.
pub(super) fn segment_meets_arc_except(a: Point, b: Point, arc: ArcEdge, shared: &[Point]) -> bool {
    if [a, b].iter().any(|&p| !shared.contains(&p) && on_sweep_circle(p, arc))
        || [arc.start, arc.end].iter().any(|&p| !shared.contains(&p) && point_on_segment(p, a, b))
        || RadialJoin::of(arc).is_some_and(|join| {
            if shared.contains(&arc.end) {
                // Noncollinear lines can meet only at their shared vertex. Collinear lines
                // overlap if they both leave that vertex along the same ray.
                let other = if a == arc.end { b } else { a };
                let dir = relative(other, arc.end);
                cross_int(dir, join.ray) == 0 && dot_int(dir, join.ray).signum() == (join.radius_sq as i128 - join.end_sq as i128).signum()
            } else {
                join.meets_segment(a, b)
            }
        })
    {
        return true;
    }
    let (dx, dy) = (i128::from(b.x_nm - a.x_nm), i128::from(b.y_nm - a.y_nm));
    let (fx, fy) = (i128::from(a.x_nm - arc.center.x_nm), i128::from(a.y_nm - arc.center.y_nm));
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0 {
        return false;
    }
    let cross = dx * fy - dy * fx;
    let disc = len_sq * squared_distance(arc.center, arc.start) - cross * cross;
    if disc < 0 {
        return false;
    }
    let along = fx * dx + fy * dy;
    [-1, 1].into_iter().any(|side| {
        let from_a = cmp_radicals(side, disc as u128, along, 1);
        let from_b = cmp_radicals(side, disc as u128, along + len_sq, 1);
        if from_a.is_lt() || from_b.is_gt() || (from_a.is_eq() && shared.contains(&a)) || (from_b.is_eq() && shared.contains(&b)) {
            return false;
        }
        // Decide the sweep from exact signs: a root beside a permitted shared vertex may round
        // onto that vertex, which the inclusive floating-point sweep would count as contact.
        root_in_sweep(arc, (dx, dy), cross, disc as u128, side)
    })
}

/// Whether the circular sweeps or their radial joins share a boundary point.
pub(crate) fn arcs_meet(a: ArcEdge, b: ArcEdge) -> bool {
    let (join_a, join_b) = (RadialJoin::of(a), RadialJoin::of(b));
    if on_sweep_circle(a.start, b)
        || on_sweep_circle(b.start, a)
        || on_sweep_circle(a.end, b)
        || on_sweep_circle(b.end, a)
        || join_a.is_some_and(|join| join.meets_sweep(b) || join_b.is_some_and(|other| join.meets_join(other)))
        || join_b.is_some_and(|join| join.meets_sweep(a))
    {
        return true;
    }
    let (r1, r2, centers) = (squared_distance(a.center, a.start), squared_distance(b.center, b.start), squared_distance(a.center, b.center));
    if centers == 0 {
        // Coincident sweeps overlap iff one contains an endpoint ray of the other. The
        // authored end need not itself lie on the circle, so test rays on equal circles.
        return r1 == r2 && [(a.end, b), (b.end, a)].into_iter().any(|(end, arc)| integer_ray_in_arc(arc, relative(end, arc.center)));
    }
    // Separate disjoint, tangent and secant circles in integer space before taking a root.
    // The validated ±1 m coordinates bound both nonnegative products below u128::MAX.
    let discriminant = (4 * r1 as u128 * r2 as u128).checked_sub((centers - r1 - r2).unsigned_abs().pow(2));
    let Some(discriminant) = discriminant else { return false };
    let (dx, dy) = delta(a.center, b.center);
    let denom = 2.0 * centers as f64;
    let along_a = (centers + r1 - r2) as f64 / denom;
    let along_b = (r1 - r2 - centers) as f64 / denom;
    let across = (discriminant as f64).sqrt() / denom;
    [-across, across]
        .into_iter()
        .any(|t| ray_in_arc(a, along_a * dx - t * dy, along_a * dy + t * dx) && ray_in_arc(b, along_b * dx - t * dy, along_b * dy + t * dx))
}

/// Whether two arc edges meet away from their common authored vertices. Unlike the DRC
/// predicate (which counts any contact), this permits the intended closure of a simple ring.
pub(super) fn arcs_meet_except(a: ArcEdge, b: ArcEdge, shared: &[Point]) -> bool {
    let (join_a, join_b) = (RadialJoin::of(a), RadialJoin::of(b));
    if [(a, b), (b, a)]
        .into_iter()
        .any(|(edge, other)| [edge.start, edge.end].into_iter().any(|point| !shared.contains(&point) && point_on_arc(point, other)))
        || join_a.is_some_and(|join| join.meets_sweep_except(b, shared))
        || join_b.is_some_and(|join| join.meets_sweep_except(a, shared))
        || join_a.zip(join_b).is_some_and(|(p, q)| {
            if p.end == q.end && shared.contains(&p.end) {
                cross_int(p.ray, q.ray) == 0
                    && dot_int(p.ray, q.ray).signum() * (p.radius_sq as i128 - p.end_sq as i128).signum()
                        == (q.radius_sq as i128 - q.end_sq as i128).signum()
            } else {
                p.meets_join(q)
            }
        })
    {
        return true;
    }
    let (r1, r2, centers) = (squared_distance(a.center, a.start), squared_distance(b.center, b.start), squared_distance(a.center, b.center));
    if centers == 0 {
        if r1 != r2 {
            return false;
        }
        let same_ray = |u, v| cross_int(u, v) == 0 && dot_int(u, v) > 0;
        let clockwise_rays = |edge: ArcEdge| {
            let start = relative(edge.start, edge.center);
            let end = relative(edge.end, edge.center);
            if edge.direction == Direction::Clockwise { (start, end) } else { (end, start) }
        };
        let (s1, e1) = clockwise_rays(a);
        let (s2, e2) = clockwise_rays(b);
        if same_ray(s1, s2) && same_ray(e1, e2) {
            return true;
        }
        return [(s1, b), (e1, b), (s2, a), (e2, a)].into_iter().any(|(ray, edge)| {
            if !integer_ray_in_arc(edge, ray) {
                return false;
            }
            let permitted = shared.iter().any(|&point| squared_distance(a.center, point) == r1 && same_ray(relative(point, a.center), ray));
            let start = relative(edge.start, a.center);
            let end = relative(edge.end, a.center);
            (!same_ray(ray, start) && !same_ray(ray, end)) || !permitted
        });
    }
    let Some(discriminant) = (4 * r1 as u128 * r2 as u128).checked_sub((centers - r1 - r2).unsigned_abs().pow(2)) else { return false };
    let center_line = relative(b.center, a.center);
    let mut permitted_sides = [false; 3];
    for &point in shared {
        if squared_distance(a.center, point) == r1 && squared_distance(b.center, point) == r2 {
            let side = cross_int(center_line, relative(point, a.center)).signum();
            permitted_sides[(side + 1) as usize] = true;
        }
    }
    let (dx, dy) = delta(a.center, b.center);
    let denom = 2.0 * centers as f64;
    let along_a = (centers + r1 - r2) as f64 / denom;
    let along_b = (r1 - r2 - centers) as f64 / denom;
    let across = (discriminant as f64).sqrt() / denom;
    [-1_i128, 1].into_iter().any(|side| {
        let side = if discriminant == 0 { 0 } else { side };
        if permitted_sides[(side + 1) as usize] {
            return false;
        }
        let t = side as f64 * across;
        ray_in_arc(a, along_a * dx - t * dy, along_a * dy + t * dx) && ray_in_arc(b, along_b * dx - t * dy, along_b * dy + t * dx)
    })
}

/// An exact tangent through the authored end must not miss after floating-point root rounding.
#[cfg(test)]
#[test]
fn tangent_segment_meets_exact_radius_arc_end() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let arc = ArcEdge { center: p(0, 0), start: p(5_000_000, 0), end: p(3_000_000, 4_000_000), direction: Direction::Clockwise };
    let (a, b) = (p(5_800_000, 1_900_000), p(-4_200_000, 9_400_000));
    assert!(RadialJoin::of(arc).is_none());
    assert!(segment_meets_arc(a, b, arc));
    assert!(segment_meets_arc(b, a, arc));
}

/// A line leaving a permitted shared vertex has its other circle root just outside the sweep.
/// That root rounds onto the vertex in f64, where the inclusive float sweep test counts it, so
/// the surviving root is decided exactly. Without the permission the vertex itself still meets.
#[cfg(test)]
#[test]
fn surviving_root_beside_a_shared_vertex_is_decided_exactly() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let center = p(-400_000_000, -400_000_000);
    let (shared, far, end) = (p(99_999_999, 99_999_998), p(599_999_996, -400_000_000), p(-899_999_998, 99_999_999));
    super::arc::validate_arc_geometry(center, shared, end).unwrap();
    let arc = ArcEdge { center, start: shared, end, direction: Direction::Clockwise };
    assert!(RadialJoin::of(arc).is_none());
    // The other root is shared + t * (far - shared) with t = 2 / |far - shared|², about 4e-18.
    let (dx, dy) = ((far.x_nm - shared.x_nm) as f64, (far.y_nm - shared.y_nm) as f64);
    let t = 2.0 / (dx * dx + dy * dy);
    let (fx, fy) = ((shared.x_nm - center.x_nm) as f64, (shared.y_nm - center.y_nm) as f64);
    assert_eq!((fx + t * dx, fy + t * dy), (fx, fy), "the root rounds onto the shared vertex");
    assert!(ray_in_arc(arc, fx + t * dx, fy + t * dy), "so the float sweep test would report contact");
    let reversed = ArcEdge { start: end, end: shared, direction: Direction::Counterclockwise, ..arc };
    for arc in [arc, reversed] {
        for (a, b) in [(shared, far), (far, shared)] {
            assert!(!segment_meets_arc_except(a, b, arc, &[shared]), "{a:?}->{b:?}");
            assert!(segment_meets_arc_except(a, b, arc, &[]));
            assert!(segment_meets_arc(a, b, arc));
        }
    }
}

/// A shared authored end must meet even when rounded circle intersections miss both sweeps.
#[cfg(test)]
#[test]
fn exact_radius_arcs_meet_at_shared_end() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let end = p(3_000_000, 4_000_000);
    let a = ArcEdge { center: p(0, 0), start: p(5_000_000, 0), end, direction: Direction::Clockwise };
    let b = ArcEdge { center: p(3_793_359, 6_720_088), start: p(3_793_359, 9_553_513), end, direction: Direction::Counterclockwise };
    assert!(RadialJoin::of(a).is_none() && RadialJoin::of(b).is_none());
    assert!(arcs_meet(a, b));
    assert!(arcs_meet(b, a));
}

/// A sweep that only touches a pad still penetrates when its radial join to an off-circle
/// authored end enters the pad; with the end on the circle the contact stays boundary-only.
#[cfg(test)]
#[test]
fn radial_join_into_a_pad_is_penetration_and_tangent_sweep_is_not() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let corners = [p(-1_000_000, 5_000_000), p(1_000_000, 5_000_000), p(1_000_000, 7_000_000), p(-1_000_000, 7_000_000)];
    let sharp = Contour::quadrilateral(corners);
    let resolved = Contour::from_regions(Arc::new(Regions::polygon(&corners.map(|c| [c.x_nm, c.y_nm])).unwrap()), p(0, 6_000_000));
    let quarter = |end| {
        let arc = ArcEdge { center: p(0, 0), start: p(5_000_000, 0), end, direction: Direction::Clockwise };
        super::arc::validate_arc_geometry(arc.center, arc.start, arc.end).unwrap();
        arc
    };
    let into_pad = quarter(p(0, 5_000_001));
    assert!(!sharp.arc_enters_core(into_pad), "the sweep alone only touches the near side");
    assert!(sharp.join_enters_core(into_pad));
    assert!(sharp.penetrates_arc(into_pad), "sharp core: the radial join enters by 1 nm");
    assert!(resolved.penetrates_arc(into_pad), "resolved material: the radial join enters by 1 nm");
    let tangent = quarter(p(0, 5_000_000));
    assert!(!sharp.penetrates_arc(tangent), "sharp core: boundary-only contact");
    assert!(!resolved.penetrates_arc(tangent), "resolved material: boundary-only contact");
}

/// A sharp pad that crosses only an open arc edge's radial join has zero gap to the edge, so
/// the open-interior test reports the crossing; one just past the join keeps a positive gap.
#[cfg(test)]
#[test]
fn radial_join_crossing_has_zero_gap_and_penetrates() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let arc = ArcEdge { center: p(0, 0), start: p(0, -1000), end: p(1001, 0), direction: Direction::Clockwise };
    super::arc::validate_arc_geometry(arc.center, arc.start, arc.end).unwrap();
    let sliver = |dx: i64| [p(1000 + dx, -1), p(1_001_000 + dx, 1_999_999), p(2_001_000 + dx, 2_999_999)];
    let pads = |points: [Point; 3]| {
        let resolved = Contour::from_regions(Arc::new(Regions::polygon(&points.map(|c| [c.x_nm, c.y_nm])).unwrap()), points[0]);
        [Contour::polygon(Arc::from(points), 0), resolved]
    };
    for (index, pad) in pads(sliver(0)).iter().enumerate() {
        assert!(pad.edges().all(|(a, b)| segment_to_arc_distance(a, b, arc) > 0.), "the sweep alone stays clear");
        assert_eq!(pad.gap_to_arc(arc), 0., "pad {index}: the join meets the pad");
        assert!(pad.penetrates_arc(arc), "pad {index}: the join crosses the pad's interior");
    }
    for (index, pad) in pads(sliver(1)).iter().enumerate() {
        assert!(pad.gap_to_arc(arc) > 0., "pad {index}: the pad lies past the join");
        assert!(!pad.penetrates_arc(arc), "pad {index}");
    }
}

/// Nearly parallel endpoint rays take their sweep from exact integer products, so a short
/// open arc never becomes a full turn that samples its start point's antipode.
#[cfg(test)]
#[test]
fn short_arc_with_equal_rounded_angles_is_not_a_full_turn() {
    use std::f64::consts::{FRAC_PI_2, TAU};
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (center, start, end) = (p(0, 0), p(-500_000_000, 1), p(-499_999_999, 1));
    super::arc::validate_arc_geometry(center, start, end).unwrap();
    let short = ArcEdge { center, start, end, direction: Direction::Counterclockwise };
    let (_, sweep, _) = arc_angles(short);
    assert!(sweep > 0. && sweep < 1e-12, "short sweep {sweep}");
    let (_, long, _) = arc_angles(ArcEdge { direction: Direction::Clockwise, ..short });
    assert!(long > TAU - 1e-12 && long < TAU, "near-full sweep {long}");
    let pad = Contour::quadrilateral([p(499_500_000, -1_000_000), p(500_500_000, -1_000_000), p(500_500_000, 1), p(499_500_000, 1)]);
    assert!(pad.contains_core(p(500_000_000, -1)), "the pad holds the start point's antipode");
    assert!(!pad.penetrates_arc(short));
    let quarter = ArcEdge { center, start: p(5_000_000, 0), end: p(0, 5_000_000), direction: Direction::Clockwise };
    assert_eq!(arc_angles(quarter).1, FRAC_PI_2, "well-separated endpoints keep their sweep");
}

/// An arc midpoint inside a concave pad by less than the segment sampler's 1e-4 nm band is
/// still interior; an exact tangency at the same edge stays boundary-only.
#[cfg(test)]
#[test]
fn arc_midpoint_just_inside_a_concave_pad_edge_penetrates() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let notched: Arc<[Point]> = [p(10_000, -5_000), p(20_000, -5_000), p(20_000, 5_000), p(15_000, 5_000), p(15_000, 2_000), p(10_000, 2_000)].into();
    let pad = Contour::polygon(notched, 0);
    assert!(pad.concave);
    let arc = |x_nm| {
        let arc = ArcEdge { center: p(0, 0), start: p(x_nm, -10_000), end: p(x_nm, 10_000), direction: Direction::Clockwise };
        super::arc::validate_arc_geometry(arc.center, arc.start, arc.end).unwrap();
        arc
    };
    assert!(pad.penetrates_arc(arc(1)), "midpoint x = 10000.00005 nm lies inside the edge at x = 10000 nm");
    assert!(!pad.penetrates_arc(arc(0)), "exact tangency at (10000, 0) is boundary contact");
}

/// A diagonal edge exactly tangent to the arc circle is boundary contact even when the
/// sampled tangent point rounds across it (at k = 1000 the old float test sampled
/// (-1000.0000000000002, -1000) inside the pad); one nanometre closer, the sweep enters the
/// pad. With the pad interior on the center's side of the tangent line the sweep runs inside it.
#[cfg(test)]
#[test]
fn diagonal_exact_tangency_with_a_concave_pad_is_boundary_contact() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for k in [1_000, 10_000] {
        let arc = ArcEdge { center: p(0, 0), start: p(-k, k), end: p(k, -k), direction: Direction::Clockwise };
        super::arc::validate_arc_geometry(arc.center, arc.start, arc.end).unwrap();
        let q = k / 4;
        let pad = |dx: i64| {
            let ring = [(-6, -2), (-2, -6), (-4, -8), (-6, -6), (-5, -5), (-7, -3)];
            let pad = Contour::polygon(ring.map(|(x, y)| p(x * q + dx, y * q)).into(), 0);
            assert!(pad.concave);
            pad
        };
        assert!(!pad(0).arc_enters_core(arc), "k = {k}: the pad lies in x + y <= -2k and touches the sweep at (-k, -k)");
        assert!(!pad(0).penetrates_arc(arc), "k = {k}: exact diagonal tangency is boundary contact");
        assert!(pad(1).penetrates_arc(arc), "k = {k}: one nanometre closer, the sweep enters the pad");
        let convex = Contour::polygon([p(-6 * q, -2 * q), p(-2 * q, -6 * q), p(-4 * q, -8 * q), p(-8 * q, -4 * q)].into(), 0);
        assert!(!convex.concave);
        assert!(!convex.penetrates_arc(arc), "k = {k}: convex core, exact diagonal tangency is boundary contact");
        let ring = [p(-2 * q, -6 * q), p(-6 * q, -2 * q), p(-5 * q, -2 * q), p(-4 * q, -3 * q), p(-3 * q, -2 * q), p(-2 * q, -2 * q)];
        let enclosing = Contour::polygon(ring.into(), 0);
        assert!(enclosing.concave);
        assert!(enclosing.penetrates_arc(arc), "k = {k}: interior on the center's side, the sweep runs inside the pad");
    }
}

/// A pad that touches the arc circle exactly at one of its vertices, at the end of an exactly
/// tangent edge, is boundary contact even where the sample next to that vertex rounds into the
/// pad (the old float test sampled (-1000.0000055242718, -999.9999944757283) inside the concave
/// pad and (-70545.00049305544, -70544.99950694457) inside the convex one), for either vertex
/// order and arc direction; one nanometre closer, the sweep enters the pad. In the board-scale
/// case the other edge at the vertex is nearly tangent: its rounded root there split off a
/// sliver whose sample, 1.28e-3 nm from the vertex, rounded into the pad.
#[cfg(test)]
#[test]
fn arc_touching_a_pad_vertex_on_a_tangent_edge_is_boundary_contact() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let concave = [(-1_500, -500), (-1_000, -1_000), (-1_000, -2_000), (-1_500, -1_500), (-1_250, -1_250), (-1_750, -750)];
    let convex = [(-106_826, -34_264), (-70_545, -70_545), (-92_714, -114_883), (-143_107, -92_714)];
    let sliver = [
        (-56_897_237, 145_225_719),
        (-56_782_613, 144_795_879),
        (-44_857_628, 100_077_366),
        (-44_857_448, 100_077_414),
        (-50_820_002, 122_436_630),
        (-56_897_012, 145_225_779),
    ];
    let origin = ((0, 0), (-1_000, 1_000), (1_000, -1_000));
    let quad = ((0, 0), (-70_545, 70_545), (70_545, -70_545));
    let board = ((-80_149_493, 138_564_711), (-73_918_325, 115_197_831), (-86_380_661, 161_931_591));
    for ((center, start, end), ring, is_concave, closer) in
        [(origin, &concave[..], true, 1), (quad, &convex[..], false, 1), (board, &sliver[..], true, -1)]
    {
        let point = |(x, y): (i64, i64)| p(x, y);
        let clockwise = ArcEdge { center: point(center), start: point(start), end: point(end), direction: Direction::Clockwise };
        let counterclockwise = ArcEdge { start: point(end), end: point(start), direction: Direction::Counterclockwise, ..clockwise };
        for arc in [clockwise, counterclockwise] {
            super::arc::validate_arc_geometry(arc.center, arc.start, arc.end).unwrap();
            for reversed in [false, true] {
                let pad = |dx: i64| {
                    let mut points: Vec<_> = ring.iter().map(|&(x, y)| p(x + dx, y)).collect();
                    if reversed {
                        points.reverse();
                    }
                    let pad = Contour::polygon(points.into(), 0);
                    assert_eq!(pad.concave, is_concave);
                    pad
                };
                let case = format!("center {center:?}, {:?}, reversed = {reversed}", arc.direction);
                assert!(!pad(0).arc_enters_core(arc), "{case}: the pad lies outside the circle and touches the sweep at one vertex");
                assert!(!pad(0).penetrates_arc(arc), "{case}: touching at a vertex is boundary contact");
                assert!(pad(closer).penetrates_arc(arc), "{case}: one nanometre closer, the sweep enters the pad");
            }
        }
    }
}

/// A pad vertex exactly on the circle whose outgoing edge (70.65 mm long) is tilted one unit
/// toward the center, (v - C).u = -1: the edge crosses the circle again about 6e-16 rad past
/// the vertex, below the resolution of the sweep parameter, and beyond that crossing the sweep
/// runs up to 0.44 mm inside the triangle. The corner decides only the sliver before the
/// crossing, so the penetration is found for either vertex order and arc direction.
#[cfg(test)]
#[test]
fn arc_past_a_near_tangent_edge_at_an_on_circle_vertex_penetrates() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let triangle = [p(-27_738_914, 40_037_888), p(27_362_212, 84_264_163), p(2_814_252, 58_410_109)];
    let (center, start, end) = (p(2_287_112, 2_628_727), p(-35_122_049, -27_397_299), p(39_696_273, 32_654_753));
    let counterclockwise = ArcEdge { center, start, end, direction: Direction::Counterclockwise };
    let clockwise = ArcEdge { start: end, end: start, direction: Direction::Clockwise, ..counterclockwise };
    for arc in [counterclockwise, clockwise] {
        super::arc::validate_arc_geometry(arc.center, arc.start, arc.end).unwrap();
        assert_eq!(squared_distance(center, triangle[0]), squared_distance(center, start));
        for reversed in [false, true] {
            let mut points = triangle.to_vec();
            if reversed {
                points.reverse();
            }
            let pad = Contour::polygon(points.into(), 0);
            assert!(!pad.concave);
            let case = format!("{:?}, reversed = {reversed}", arc.direction);
            assert!(pad.arc_enters_core(arc), "{case}: past the edge's second crossing the sweep runs inside the pad");
            assert!(pad.penetrates_arc(arc), "{case}: the sweep enters the pad");
        }
    }
}

/// Count half-open ray crossings using the start-radius circle followed by a radial join
/// from its projected end to the authored end (at most 1 nm). That closes the fill path at
/// the shared vertex without treating nearby independent edges as meeting. Sweep interiors
/// exclude tangencies (even parity); a sweep endpoint counts when its adjacent arc has Y > ray Y.
pub(crate) fn arc_horizontal_crossings(point: Point, arc: ArcEdge) -> usize {
    let (px, py) = relative(point, arc.center);
    let (sx, sy) = relative(arc.start, arc.center);
    let (ex, ey) = relative(arc.end, arc.center);
    let r_sq = squared_distance(arc.center, arc.start);
    let e_sq = squared_distance(arc.center, arc.end);
    let mut count = 0;
    let root_sq = r_sq - py * py;
    if root_sq > 0 {
        let root_sq = root_sq as u128;
        for side in [-1, 1] {
            if cmp_radicals(side, root_sq, px, 1).is_gt() && strictly_in_arc(arc, side, root_sq, py) {
                count += 1;
            }
        }
    }
    let dir = if arc.direction == Direction::Clockwise { 1 } else { -1 };
    if sy == py && sx > px && (dir * sx > 0 || (sx == 0 && sy < 0)) {
        count += 1;
    }
    let end_y = cmp_radicals(ey, r_sq as u128, py, e_sq as u128);
    if end_y.is_eq() && cmp_radicals(ex, r_sq as u128, px, e_sq as u128).is_gt() && (-dir * ex > 0 || (ex == 0 && ey < 0)) {
        count += 1;
    }
    // A radial join's ray intersection is X = ex * py / ey. A horizontal join (ey == 0)
    // cannot straddle the ray ordinate, so there is no division or rounding at that case.
    if end_y.is_gt() != (ey > py) && (ex * py - px * ey).signum() == ey.signum() {
        count += 1;
    }
    count
}
