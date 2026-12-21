//! Circular artwork and land outlines in footprint coordinates, without rendering chords.
use super::*;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

type Pt = (f64, f64);

#[derive(Clone, Copy)]
pub(super) struct CircularPath {
    center: Pt,
    radius: f64,
    start: f64,
    end: f64,
    sweep: f64,
    lo_point: Option<Pt>,
    hi_point: Option<Pt>,
}

fn arc_cos_sin_deg(degrees: u16) -> (f64, f64) {
    let deg = degrees % 360;
    let rad = f64::from(deg).to_radians();
    match deg {
        0 => (1., 0.),
        30 => (rad.cos(), 0.5),
        60 => (0.5, rad.sin()),
        90 => (0., 1.),
        120 => (-0.5, rad.sin()),
        150 => (rad.cos(), 0.5),
        180 => (-1., 0.),
        210 => (rad.cos(), -0.5),
        240 => (-0.5, rad.sin()),
        270 => (0., -1.),
        300 => (0.5, rad.sin()),
        330 => (rad.cos(), -0.5),
        _ => (rad.cos(), rad.sin()),
    }
}

fn cos_sin_rad(angle: f64) -> (f64, f64) {
    let quarter = (angle / FRAC_PI_2).round();
    if quarter.is_finite() && quarter.abs() <= 1e9 && angle == quarter * FRAC_PI_2 {
        return arc_cos_sin_deg((quarter as i64).rem_euclid(4) as u16 * 90);
    }
    (angle.cos(), angle.sin())
}

impl CircularPath {
    pub(super) fn artwork(geometry: &Geometry) -> Option<Self> {
        let (center, radius_nm, start_deg, sweep_deg) = match *geometry {
            Geometry::Circle { center, radius_nm } => (center, radius_nm, 0_i32, 360_i32),
            Geometry::Arc { center, radius_nm, start_degrees, sweep_degrees } => {
                (center, radius_nm, i32::from(start_degrees).rem_euclid(360), i32::from(sweep_degrees))
            }
            _ => return None,
        };
        let center = (center.x_nm as f64, center.y_nm as f64);
        let radius = radius_nm as f64;
        let end_deg = start_deg + sweep_deg;
        let point_at_deg = |deg: i32| {
            let (cos, sin) = arc_cos_sin_deg(deg.rem_euclid(360) as u16);
            (center.0 + radius * cos, center.1 + radius * sin)
        };
        let (start_pt, end_pt) = (point_at_deg(start_deg), point_at_deg(end_deg));
        let (lo_point, hi_point) = if sweep_deg >= 0 { (Some(start_pt), Some(end_pt)) } else { (Some(end_pt), Some(start_pt)) };
        Some(Self {
            center,
            radius,
            start: f64::from(start_deg).to_radians(),
            end: f64::from(end_deg).to_radians(),
            sweep: f64::from(sweep_deg).to_radians(),
            lo_point,
            hi_point,
        })
    }

    fn bounds(self) -> (f64, f64) {
        (self.start.min(self.end), self.start.max(self.end))
    }

    fn endpoints(self) -> [Pt; 2] {
        [self.at(self.start), self.at(self.end)]
    }

    fn at(self, angle: f64) -> Pt {
        let (lo, hi) = self.bounds();
        if angle == lo
            && let Some(p) = self.lo_point
        {
            return p;
        }
        if angle == hi
            && let Some(p) = self.hi_point
        {
            return p;
        }
        let (cos, sin) = cos_sin_rad(angle);
        (self.center.0 + self.radius * cos, self.center.1 + self.radius * sin)
    }

    fn direction(self, p: Pt) -> f64 {
        (p.1 - self.center.1).atan2(p.0 - self.center.0)
    }

    // Between cuts the distance to a finite line or arc is monotone: extrema are
    // radial to endpoints, normal to the line, on the line of centers, or crossings.
    fn cuts(self, edge: LandBoundaryEdge, angles: &mut Vec<f64>) {
        for point in edge.endpoints() {
            let angle = self.direction(point);
            angles.extend([angle, angle + PI]);
        }
        match edge {
            LandBoundaryEdge::Line(a, b) => {
                let normal = (b.1 - a.1).atan2(b.0 - a.0) + FRAC_PI_2;
                angles.extend([normal, normal + PI]);
                let mut ts = Vec::new();
                segment_circle_crossings(a, b, self.center, self.radius, &mut ts);
                for t in ts {
                    angles.push(self.direction((a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1))));
                }
            }
            LandBoundaryEdge::Arc { center, radius, .. } => {
                let angle = self.direction(center);
                angles.extend([angle, angle + PI]);
                circle_circle_crossings(self.center, self.radius, center, radius, angles);
            }
        }
    }

    fn order(self, angles: &mut Vec<f64>, work: &mut Budget) -> Result<(), CheckError> {
        work.charge(sort_units(angles.len() + 2))?;
        let (lo, hi) = self.bounds();
        for a in angles.iter_mut() {
            *a = lo + (*a - lo).rem_euclid(TAU);
        }
        angles.retain(|&a| a > lo && a < hi);
        angles.extend([lo, hi]);
        angles.sort_by(f64::total_cmp);
        angles.dedup();
        Ok(())
    }

    pub(super) fn silk(self, pad: &MeasuredLand, work: &mut Budget) -> Result<f64, CheckError> {
        // A circular land has a single radial minimum. Avoid a trig round trip at tangency.
        if let MeasuredLand::RoundedRect { center, radius_nm, width_nm, height_nm, .. } = pad
            && *width_nm as f64 == 2. * radius_nm
            && width_nm == height_nm
        {
            let p = (center.x_nm as f64, center.y_nm as f64);
            if arc_contains_angle(self.start, self.sweep, self.direction(p)) {
                work.charge(1)?;
                return Ok(((p.0 - self.center.0).hypot(p.1 - self.center.1) - self.radius).abs() - radius_nm);
            }
        }
        let mut angles = Vec::new();
        for edge in land_edges(pad, work)? {
            work.charge(8)?;
            self.cuts(edge, &mut angles);
        }
        self.order(&mut angles, work)?;
        let mut best = f64::INFINITY;
        for (i, &angle) in angles.iter().enumerate() {
            work.charge(2 * pad.work_units())?;
            best = best.min(signed_dist_point_to_pad(self.at(angle), pad));
            if i > 0 {
                // Also sample inside spans, where the nearest boundary can change.
                best = best.min(signed_dist_point_to_pad(self.at((angles[i - 1] + angle) / 2.), pad));
            }
        }
        Ok(best)
    }

    pub(super) fn courtyard(self, shapes: &[ClosedRegion], work: &mut Budget) -> Result<f64, CheckError> {
        // Evaluate support directly at a face normal or farthest radius. Projecting
        // the resulting world point back can turn exact tangency into a negative ULP.
        work.charge(8)?;
        let ends = self.endpoints();
        if let [ClosedRegion::Rect { center, half_w, half_h, rotation }] = shapes {
            let axis = -f64::from(*rotation).to_radians();
            let (x, y) = unrotate_f64(self.center.0 - center.0, self.center.1 - center.1, *rotation);
            let (mut best, mut count) = (f64::INFINITY, 0);
            for (angle, margin) in [(axis, half_w - x), (axis + FRAC_PI_2, half_h - y), (axis + PI, half_w + x), (axis + PI + FRAC_PI_2, half_h + y)]
            {
                if arc_contains_angle(self.start, self.sweep, angle) {
                    best = best.min(margin - self.radius);
                    count += 1;
                }
            }
            if count < 4 {
                for p in ends {
                    best = best.min(shapes[0].signed_margin(p));
                }
            }
            return Ok(best);
        }
        if let [ClosedRegion::Circle { center, radius }] = shapes {
            if arc_contains_angle(self.start, self.sweep, self.direction(*center) + PI) {
                return Ok(radius - ((self.center.0 - center.0).hypot(self.center.1 - center.1) + self.radius));
            }
            return Ok(shapes[0].signed_margin(ends[0]).min(shapes[0].signed_margin(ends[1])));
        }
        let mut angles = Vec::new();
        let units = shapes.iter().map(ClosedRegion::scan_units).sum::<usize>();
        work.charge(units.saturating_mul(16))?;
        for shape in shapes {
            match shape {
                ClosedRegion::Circle { center, .. } => {
                    let angle = self.direction(*center);
                    angles.extend([angle, angle + PI]);
                }
                ClosedRegion::Rect { rotation, .. } => {
                    let axis = -f64::from(*rotation).to_radians();
                    angles.extend([axis, axis + FRAC_PI_2, axis + PI, axis + PI + FRAC_PI_2]);
                }
                ClosedRegion::Polygon(vertices) => {
                    for (a, b) in polygon_edges(vertices) {
                        self.cuts(LandBoundaryEdge::Line(a, b), &mut angles);
                    }
                }
            }
        }
        self.order(&mut angles, work)?;
        let mut best = f64::INFINITY;
        for &angle in &angles {
            work.charge(units)?;
            best = best.min(union_courtyard_margin(shapes, self.at(angle)));
        }
        // On each span a rectangle's four side margins and a circle's radial margin
        // attain their minima at endpoints. For a polygon outside span, each negative
        // edge distance does too. Max of these minima bounds the envelope from below.
        let mut spans: Vec<_> = angles.windows(2).map(|w| (w[0], w[1])).collect();
        while let Some((lo, hi)) = spans.pop() {
            work.charge(units.saturating_mul(8))?;
            let mid = (lo + hi) / 2.;
            let (a, b, p) = (self.at(lo), self.at(hi), self.at(mid));
            best = best.min(union_courtyard_margin(shapes, p));
            let mut lower = f64::NEG_INFINITY;
            for shape in shapes {
                let bound = match shape {
                    ClosedRegion::Polygon(_) if shape.signed_margin(p) >= 0. => 0.,
                    ClosedRegion::Polygon(v) => polygon_edges(v)
                        .into_iter()
                        .map(|(c, d)| -point_to_segment_dist(a, c, d).max(point_to_segment_dist(b, c, d)))
                        .fold(f64::NEG_INFINITY, f64::max),
                    _ => shape.signed_margin(a).min(shape.signed_margin(b)),
                };
                lower = lower.max(bound);
            }
            if lower >= best.floor().min(0.) {
                continue;
            }
            if mid == lo || mid == hi {
                return Err(CheckError::TooLarge { what: "Courtyard arc precision (bits)".into(), limit: f64::MANTISSA_DIGITS as usize });
            }
            spans.extend([(lo, mid), (mid, hi)]);
        }
        Ok(best)
    }
}

// A disk-dilated polygon is covered by the core, parallel offsets and vertex
// disks. Including internal portions of their outlines is safe: they are land too.
fn land_edges(pad: &MeasuredLand, work: &mut Budget) -> Result<Vec<LandBoundaryEdge>, CheckError> {
    work.charge(16 * pad.work_units())?;
    let (vertices, radius) = match pad {
        MeasuredLand::Analytic { all_edges, .. } => return Ok(all_edges.clone()),
        MeasuredLand::Polygon { vertices, radius_nm } => (vertices.clone(), *radius_nm),
        MeasuredLand::RoundedRect { center, width_nm, height_nm, rotation, radius_nm } => {
            let w = *width_nm as f64 / 2. - radius_nm;
            let h = *height_nm as f64 / 2. - radius_nm;
            let corners = [(-w, -h), (w, -h), (w, h), (-w, h)].map(|(x, y)| {
                let (x, y) = rotate_f64(x, y, *rotation);
                (x + center.x_nm as f64, y + center.y_nm as f64)
            });
            (corners.to_vec(), *radius_nm)
        }
    };
    let mut edges = Vec::new();
    for (a, b) in polygon_edges(&vertices) {
        if radius == 0. {
            edges.push(LandBoundaryEdge::Line(a, b));
            continue;
        }
        edges.push(LandBoundaryEdge::Arc { center: a, radius, start_angle: 0., sweep: TAU });
        let (x, y) = (b.1 - a.1, a.0 - b.0);
        let len = x.hypot(y);
        if len > 0. {
            for scale in [radius / len, -radius / len] {
                let offset = |p: Pt| (p.0 + x * scale, p.1 + y * scale);
                edges.push(LandBoundaryEdge::Line(offset(a), offset(b)));
            }
        }
    }
    Ok(edges)
}

pub(super) fn exterior_margin(
    shapes: &[ClosedRegion],
    exposed: &[ExposedBoundary],
    pad: &MeasuredLand,
    mut best: f64,
    work: &mut Budget,
) -> Result<f64, CheckError> {
    for edge in land_edges(pad, work)? {
        let margin = match edge {
            LandBoundaryEdge::Line(a, b) => segment_courtyard_margin(shapes, exposed, a, b, work)?,
            LandBoundaryEdge::Arc { center, radius, start_angle, sweep } => {
                CircularPath { center, radius, start: start_angle, end: start_angle + sweep, sweep, lo_point: None, hi_point: None }
                    .courtyard(shapes, work)?
            }
        };
        best = best.min(margin);
    }
    Ok(best)
}
