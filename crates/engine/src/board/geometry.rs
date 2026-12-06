//! Supported copper contours shared by connectivity, clearance and board-edge checks.
//! Integer cores expanded by a floating radius preserve the existing nanometer
//! projection, including rotated pad rounding and half-nanometer track/via radii.
use super::arc::{
    ArcTrack, Direction,
    geometry::{ArcGeometry, CONTACT_TOLERANCE_NM},
};
use crate::schematic::Point;
use pcbcraft_geometry::{ErrorCode, GeometryError, planar::Regions};
use std::{cmp::Ordering, sync::Arc};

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

    /// Return a conservative core for the router's obstacle detours.
    pub(super) fn routing_hull_vertices(&self) -> std::borrow::Cow<'_, [Point]> {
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
    fn gap_to_region(&self, regions: &Regions) -> pcbcraft_geometry::Result<f64> {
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
    /// For native half-nanometre radii, compare squared distances before taking any square root.
    /// Callers must supply bounded native footprint geometry (offsets and dimensions ≤100 mm,
    /// including integer-projected corners); the squared cross products then fit in i128.
    /// An oblique rounded rectangle or analytic region can have a fractional native radius after
    /// projection. Compare that contour in f64 without adding an acceptance tolerance.
    pub(crate) fn cmp_local_boundary_margin(&self, point: Point, twice_target: i64) -> Ordering {
        if self.resolved_regions().is_some() || self.concave {
            return self.boundary_margin_nm(point).total_cmp(&(twice_target as f64 / 2.));
        }
        let twice_radius = 2. * self.radius;
        if twice_radius.fract() != 0. {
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

/// Distance from a point to a closed segment; a degenerate segment is a point.
pub(super) fn point_distance(p: Point, a: Point, b: Point) -> f64 {
    let ((px, py), (ax, ay), (dx, dy), t) = segment_projection(p, a, b);
    ((px - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2)).sqrt()
}

type XY = (f64, f64);
type Witness = (XY, XY);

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

#[cfg(test)]
mod nearest_pair_tests {
    use super::*;

    fn at(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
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
