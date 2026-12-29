//! Circular artwork and land outlines in footprint coordinates, without rendering chords.
use super::*;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

type Pt = (f64, f64);

#[derive(Clone, Copy)]
struct CutAngle {
    angle: f64,
    deg: Option<u16>,
}

#[derive(Clone, Copy)]
pub(super) struct CircularPath {
    center: Pt,
    radius: f64,
    start: f64,
    end: f64,
    sweep: f64,
    lo_deg: Option<u16>,
    hi_deg: Option<u16>,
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

fn unrotate_deg(x: f64, y: f64, degrees: u16) -> Pt {
    let (cos, sin) = arc_cos_sin_deg(degrees);
    (x * cos - y * sin, x * sin + y * cos)
}

fn convex_winding(vertices: &[Pt]) -> Option<f64> {
    let n = vertices.len();
    if n < 3 {
        return None;
    }
    let mut winding = 0.0_f64;
    for i in 0..n {
        let (a, b, c) = (vertices[i], vertices[(i + 1) % n], vertices[(i + 2) % n]);
        let cross = (b.0 - a.0) * (c.1 - b.1) - (b.1 - a.1) * (c.0 - b.0);
        if cross == 0. {
            continue;
        }
        if winding == 0. {
            winding = cross.signum();
        } else if cross.signum() != winding {
            return None;
        }
    }
    (winding != 0.).then_some(winding)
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
                // Transported arcs can wind repeatedly. Cuts cover one turn and extra
                // revolutions retrace the same ink, so preserve only the first turn.
                (center, radius_nm, i32::from(start_degrees).rem_euclid(360), i32::from(sweep_degrees).clamp(-360, 360))
            }
            _ => return None,
        };
        if radius_nm <= 0 {
            return None;
        }
        let center = (center.x_nm as f64, center.y_nm as f64);
        let radius = radius_nm as f64;
        let end_deg = start_deg + sweep_deg;
        let start_norm = start_deg.rem_euclid(360) as u16;
        let end_norm = end_deg.rem_euclid(360) as u16;
        let point_at_deg = |deg: u16| {
            let (cos, sin) = arc_cos_sin_deg(deg);
            (center.0 + radius * cos, center.1 + radius * sin)
        };
        let (start_pt, end_pt) = (point_at_deg(start_norm), point_at_deg(end_norm));
        let (lo_deg, hi_deg) = if sweep_deg >= 0 { (Some(start_norm), Some(end_norm)) } else { (Some(end_norm), Some(start_norm)) };
        let (lo_point, hi_point) = if sweep_deg >= 0 { (Some(start_pt), Some(end_pt)) } else { (Some(end_pt), Some(start_pt)) };
        Some(Self {
            center,
            radius,
            start: f64::from(start_deg).to_radians(),
            end: f64::from(end_deg).to_radians(),
            sweep: f64::from(sweep_deg).to_radians(),
            lo_deg,
            hi_deg,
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

    fn endpoint_cuts(self) -> [CutAngle; 2] {
        let (lo, hi) = self.bounds();
        [CutAngle { angle: lo, deg: self.lo_deg }, CutAngle { angle: hi, deg: self.hi_deg }]
    }

    // Keep translations out of the distance. The radial vector has length r exactly;
    // diagonal components must also match so a perpendicular projection cancels.
    fn distance_at(self, center: Pt, cut: CutAngle) -> f64 {
        let (dx, dy) = (self.center.0 - center.0, self.center.1 - center.1);
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let (cos, sin) = match cut.deg {
            Some(45) => (q, q),
            Some(135) => (-q, q),
            Some(225) => (-q, -q),
            Some(315) => (q, -q),
            Some(deg) => arc_cos_sin_deg(deg),
            None => cos_sin_rad(cut.angle),
        };
        let base = dx * dx + dy * dy + self.radius * self.radius;
        let cross = 2. * self.radius * (dx * cos + dy * sin);
        if cross < -0.5 * base {
            // Near opposite vectors, avoid subtracting nearly equal squared lengths.
            (dx + self.radius * cos).hypot(dy + self.radius * sin)
        } else {
            (base + cross).sqrt()
        }
    }

    fn at_cut(self, cut: CutAngle) -> Pt {
        if let Some(deg) = cut.deg {
            let (cos, sin) = arc_cos_sin_deg(deg);
            return (self.center.0 + self.radius * cos, self.center.1 + self.radius * sin);
        }
        self.at(cut.angle)
    }

    fn rect_endpoint_margin(self, local_center: Pt, half_w: f64, half_h: f64, rotation: u16, deg: u16) -> f64 {
        let (cos, sin) = arc_cos_sin_deg((deg + rotation % 360) % 360);
        let (lx, ly) = (local_center.0 + self.radius * cos, local_center.1 + self.radius * sin);
        (half_w - lx.abs()).min(half_h - ly.abs())
    }

    fn shape_margin(self, shape: &ClosedRegion, cut: CutAngle) -> f64 {
        match shape {
            ClosedRegion::Rect { center, half_w, half_h, rotation } => {
                let local_center = unrotate_deg(self.center.0 - center.0, self.center.1 - center.1, *rotation);
                if let Some(deg) = cut.deg {
                    return self.rect_endpoint_margin(local_center, *half_w, *half_h, *rotation, deg);
                }
                let (cos, sin) = cos_sin_rad(cut.angle + f64::from(*rotation % 360).to_radians());
                let (lx, ly) = (local_center.0 + self.radius * cos, local_center.1 + self.radius * sin);
                (half_w - lx.abs()).min(half_h - ly.abs())
            }
            ClosedRegion::Circle { center, radius } => {
                if self.center == *center {
                    return *radius - self.radius;
                }
                let (lo, _) = self.bounds();
                let norm = |a: f64| lo + (a - lo).rem_euclid(TAU);
                let near = self.direction(*center);
                let d = (self.center.0 - center.0).hypot(self.center.1 - center.1);
                let cut_norm = norm(cut.angle);
                let near_norm = norm(near);
                if cut.angle == near_norm || cut_norm == near_norm {
                    return *radius - (d - self.radius).abs();
                }
                let far_norm = norm(near + PI);
                if cut.angle == far_norm || cut_norm == far_norm {
                    return *radius - (d + self.radius);
                }
                *radius - self.distance_at(*center, cut)
            }
            ClosedRegion::Polygon(_) => shape.signed_margin(self.at_cut(cut)),
        }
    }

    fn union_margin(self, shapes: &[ClosedRegion], exposed: &[ExposedBoundary], cut: CutAngle, work: &mut Budget) -> Result<f64, CheckError> {
        let margin = shapes.iter().map(|shape| self.shape_margin(shape, cut)).fold(f64::NEG_INFINITY, f64::max);
        settle_seam_margin(margin, self.at_cut(cut), exposed, work)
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

    fn order_cuts(self, cuts: &mut Vec<CutAngle>, work: &mut Budget) -> Result<(), CheckError> {
        work.charge(sort_units(cuts.len() + 2))?;
        let (lo, hi) = self.bounds();
        for cut in cuts.iter_mut() {
            cut.angle = lo + (cut.angle - lo).rem_euclid(TAU);
        }
        cuts.retain(|c| c.angle > lo && c.angle < hi);
        cuts.extend(self.endpoint_cuts());
        cuts.sort_by(|a, b| a.angle.total_cmp(&b.angle));
        let mut deduped: Vec<CutAngle> = Vec::with_capacity(cuts.len());
        for cut in cuts.drain(..) {
            if let Some(last) = deduped.last_mut()
                && last.angle == cut.angle
            {
                if last.deg.is_none() {
                    last.deg = cut.deg;
                }
            } else {
                deduped.push(cut);
            }
        }
        *cuts = deduped;
        Ok(())
    }

    fn radial_corner_cuts(self, pad: &MeasuredLand, work: &mut Budget) -> Result<Vec<(f64, f64)>, CheckError> {
        let mut cuts = Vec::new();
        match pad {
            MeasuredLand::RoundedRect { center, width_nm, height_nm, rotation, radius_nm } => {
                work.charge(4)?;
                let iw = *width_nm as f64 / 2. - *radius_nm;
                let ih = *height_nm as f64 / 2. - *radius_nm;
                let (cx, cy) = (center.x_nm as f64, center.y_nm as f64);
                let (lx, ly) = unrotate_f64(self.center.0 - cx, self.center.1 - cy, *rotation);
                for (sx, sy) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
                    let (rx, ry) = rotate_f64(sx * iw, sy * ih, *rotation);
                    let corner = (rx + cx, ry + cy);
                    let d = (corner.0 - self.center.0).hypot(corner.1 - self.center.1);
                    let angle = self.direction(corner);
                    let near_toward = d == self.radius
                        || (d > self.radius && sx * lx >= iw && sy * ly >= ih)
                        || (d < self.radius && d > 0. && sx * lx <= iw && sy * ly <= ih);
                    if near_toward {
                        cuts.push((angle, (d - self.radius).abs() - *radius_nm));
                    }
                    if d > 0. && sx * lx >= iw && sy * ly >= ih {
                        cuts.push((angle + PI, d + self.radius - *radius_nm));
                    }
                }
            }
            MeasuredLand::Polygon { vertices, radius_nm } => {
                work.charge(vertices.len())?;
                if let Some(winding) = convex_winding(vertices) {
                    let n = vertices.len();
                    for k in 0..n {
                        let (prev, v, next) = (vertices[(k + n - 1) % n], vertices[k], vertices[(k + 1) % n]);
                        let cross = (v.0 - prev.0) * (next.1 - v.1) - (v.1 - prev.1) * (next.0 - v.0);
                        if cross * winding <= 0. {
                            continue;
                        }
                        let (vx, vy) = (self.center.0 - v.0, self.center.1 - v.1);
                        let d = vx.hypot(vy);
                        let dot_prev = vx * (prev.0 - v.0) + vy * (prev.1 - v.1);
                        let dot_next = vx * (next.0 - v.0) + vy * (next.1 - v.1);
                        let angle = self.direction(v);
                        let near_toward = d == self.radius || (d > 0. && (d - self.radius) * dot_prev <= 0. && (d - self.radius) * dot_next <= 0.);
                        if near_toward {
                            cuts.push((angle, (d - self.radius).abs() - *radius_nm));
                        }
                        if d > 0. && dot_prev <= 0. && dot_next <= 0. {
                            cuts.push((angle + PI, d + self.radius - *radius_nm));
                        }
                    }
                }
            }
            MeasuredLand::Analytic { .. } => {}
        }
        Ok(cuts)
    }

    // An oval is a thickened segment. If this path is centered on one end, its
    // outward half has constant clearance; the inward half can still hit the body.
    fn concentric_endcap(self, pad: &MeasuredLand) -> Option<(Pt, f64)> {
        let MeasuredLand::RoundedRect { center, width_nm, height_nm, rotation, radius_nm } = pad else {
            return None;
        };
        let (w, h) = (*width_nm as f64 / 2. - radius_nm, *height_nm as f64 / 2. - radius_nm);
        let axis = (self.center.0 - center.x_nm as f64, self.center.1 - center.y_nm as f64);
        let (x, y) = unrotate_f64(axis.0, axis.1, *rotation);
        ((w == 0. || h == 0.) && x.abs() == w && y.abs() == h).then_some((axis, self.radius - radius_nm))
    }

    /// Least signed distance from this path to copper, before the half stroke is taken off.
    pub(super) fn silk(self, pad: &MeasuredLand, half_stroke: f64, work: &mut Budget) -> Result<f64, CheckError> {
        // A circular land has a single radial minimum. Avoid a trig round trip at tangency.
        if let MeasuredLand::RoundedRect { center, radius_nm, width_nm, height_nm, .. } = pad
            && *width_nm as f64 == 2. * radius_nm
            && width_nm == height_nm
        {
            work.charge(1)?;
            let p = (center.x_nm as f64, center.y_nm as f64);
            if p == self.center || arc_contains_angle(self.start, self.sweep, self.direction(p)) {
                return Ok(((p.0 - self.center.0).hypot(p.1 - self.center.1) - self.radius).abs() - radius_nm);
            }
            let [a, b] = self.endpoint_cuts().map(|cut| self.distance_at(p, cut));
            return Ok(a.min(b) - radius_nm);
        }
        let mut angles = Vec::new();
        for edge in land_edges(pad, work)? {
            work.charge(8)?;
            self.cuts(edge, &mut angles);
        }
        let exact_corners = self.radial_corner_cuts(pad, work)?;
        let (lo, hi) = self.bounds();
        let mut samples: Vec<(f64, Option<f64>)> = Vec::with_capacity(angles.len() + exact_corners.len() + 2);
        for a in angles {
            let norm = lo + (a - lo).rem_euclid(TAU);
            if norm > lo && norm < hi {
                samples.push((norm, None));
            }
        }
        for (a, dist) in exact_corners {
            let norm = lo + (a - lo).rem_euclid(TAU);
            if norm >= lo && norm <= hi {
                samples.push((norm, Some(dist)));
            }
        }
        samples.extend([(lo, None), (hi, None)]);
        work.charge(sort_units(samples.len()))?;
        samples.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f64, Option<f64>)> = Vec::with_capacity(samples.len());
        for (angle, exact) in samples {
            if let Some(last) = merged.last_mut()
                && last.0 == angle
            {
                last.1 = match (last.1, exact) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) | (None, Some(a)) => Some(a),
                    (None, None) => None,
                };
            } else {
                merged.push((angle, exact));
            }
        }
        let endcap = self.concentric_endcap(pad);
        let sample = |angle| {
            if let Some(((x, y), clearance)) = endcap {
                let (cos, sin) = cos_sin_rad(angle);
                if x * cos + y * sin >= 0. {
                    return clearance;
                }
            }
            signed_dist_point_to_pad(self.at(angle), pad)
        };
        let mut best = f64::INFINITY;
        for (i, &(angle, exact)) in merged.iter().enumerate() {
            work.charge(2 * pad.work_units())?;
            let dist = exact.unwrap_or_else(|| sample(angle));
            best = best.min(dist);
            if i > 0 {
                // The sign is constant between cuts, so a midpoint finds any overlap.
                best = best.min(sample((merged[i - 1].0 + angle) / 2.));
            }
        }
        if best < 0. { self.deepest_in_copper(pad, half_stroke, best, work) } else { Ok(best) }
    }

    /// Lower `best` to the deepest point of this path inside `pad`.
    ///
    /// Inside copper the depth is the distance to the nearest edge, so it can peak where the
    /// nearest edge changes, which is not a cut. Between cuts the distance to each edge is
    /// monotone, so the larger of its two end values bounds the depth on the whole span. Spans
    /// are split until that bound cannot change the reported nanometres. A path outside the
    /// core of a dilated land is deepest at a cut that `silk` has already measured. Adjacent
    /// angles must still certify the clearance floor or the check returns a precision error.
    fn deepest_in_copper(self, pad: &MeasuredLand, half_stroke: f64, mut best: f64, work: &mut Budget) -> Result<f64, CheckError> {
        let (core, edges) = match pad {
            MeasuredLand::Analytic { all_edges, .. } => {
                work.charge(all_edges.len())?;
                (None, all_edges.clone())
            }
            _ => {
                work.charge(4 * pad.work_units())?;
                let core = dilated_core(pad);
                let edges = core.iter().flat_map(|(vertices, _)| polygon_edges(vertices)).map(|(a, b)| LandBoundaryEdge::Line(a, b)).collect();
                (core, edges)
            }
        };
        let radius = core.as_ref().map_or(0., |&(_, radius)| radius);
        work.charge(edges.len().saturating_mul(16))?;
        let mut angles = Vec::new();
        for &edge in &edges {
            self.cuts(edge, &mut angles);
            match edge {
                LandBoundaryEdge::Line(a, b) if radius > 0. => {
                    // The core of an oval has no interior, but its line is the deepest copper.
                    let mut ts = Vec::new();
                    segment_circle_crossings(a, b, self.center, self.radius, &mut ts);
                    let on_path = |t: f64| arc_contains_angle(self.start, self.sweep, self.direction((a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1))));
                    if ts.into_iter().any(on_path) {
                        best = best.min(-radius);
                    }
                }
                LandBoundaryEdge::Arc { center: c, radius: r, sweep, .. } if sweep.abs() < TAU && r > 0. => {
                    // Cut where the path enters or leaves the sector that the arc spans.
                    let reach = 2. * ((c.0 - self.center.0).hypot(c.1 - self.center.1) + self.radius) / r;
                    for p in edge.endpoints() {
                        let (dx, dy) = (reach * (p.0 - c.0), reach * (p.1 - c.1));
                        let (a, b) = ((c.0 - dx, c.1 - dy), (c.0 + dx, c.1 + dy));
                        let mut ts = Vec::new();
                        segment_circle_crossings(a, b, self.center, self.radius, &mut ts);
                        angles.extend(ts.into_iter().map(|t| self.direction((a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1)))));
                    }
                }
                _ => {}
            }
        }
        let (lo, hi) = self.bounds();
        work.charge(sort_units(angles.len() + 2))?;
        for angle in &mut angles {
            *angle = lo + (*angle - lo).rem_euclid(TAU);
        }
        angles.retain(|&angle| angle > lo && angle < hi);
        angles.extend([lo, hi]);
        angles.sort_by(f64::total_cmp);
        angles.dedup();
        let inside = |p: Pt| match &core {
            Some((vertices, _)) => polygon_signed_margin(vertices, p) > 0.,
            None => signed_dist_point_to_pad(p, pad) < 0.,
        };
        let mut spans = Vec::new();
        for pair in angles.windows(2) {
            work.charge(edges.len())?;
            if let &[lo, hi] = pair
                && inside(self.at((lo + hi) / 2.))
            {
                spans.push((lo, hi));
            }
        }
        // A rounded rectangle is deepest at its center. Use the same core and radius
        // arithmetic as the samples, even for dimensions beyond exact f64 integers.
        let depth_bound = match pad {
            MeasuredLand::RoundedRect { center, .. } => signed_dist_point_to_pad((center.x_nm as f64, center.y_nm as f64), pad),
            _ => f64::NEG_INFINITY,
        };
        while let Some((lo, hi)) = spans.pop() {
            work.charge(edges.len().saturating_mul(8))?;
            let mid = (lo + hi) / 2.;
            let p = self.at(mid);
            best = best.min(signed_dist_point_to_pad(p, pad));
            let ends = [self.at(lo), self.at(hi)];
            let lower = -edges.iter().map(|&edge| farthest_from_edge(edge, ends, p)).fold(f64::INFINITY, f64::min) - radius;
            // Compare in reported clearance units. Adding a large half stroke back to the
            // floor can round the threshold above `best` and keep settled spans splitting.
            let settled = lower.max(depth_bound) - half_stroke >= (best - half_stroke).floor();
            if settled {
                continue;
            }
            if !(mid > lo && mid < hi) {
                if !matches!(pad, MeasuredLand::RoundedRect { .. }) {
                    work.charge(edges.len())?;
                    let reach = self.radius * (hi - lo);
                    if -strip_half_width(&edges, p, reach) - radius - half_stroke >= (best - half_stroke).floor() {
                        continue;
                    }
                }
                return Err(CheckError::TooLarge { what: "Silkscreen arc precision (bits)".into(), limit: f64::MANTISSA_DIGITS as usize });
            }
            spans.extend([(lo, mid), (mid, hi)]);
        }
        Ok(best)
    }

    pub(super) fn courtyard(self, shapes: &[ClosedRegion], exposed: &[ExposedBoundary], work: &mut Budget) -> Result<f64, CheckError> {
        // Evaluate support directly at a face normal or farthest radius. Projecting
        // the resulting world point back can turn exact tangency into a negative ULP.
        work.charge(8)?;
        let ends = self.endpoints();
        if let [ClosedRegion::Rect { center, half_w, half_h, rotation }] = shapes {
            let axis = -f64::from(*rotation).to_radians();
            let (x, y) = unrotate_deg(self.center.0 - center.0, self.center.1 - center.1, *rotation);
            let (mut best, mut count) = (f64::INFINITY, 0);
            for (angle, margin) in [(axis, half_w - x), (axis + FRAC_PI_2, half_h - y), (axis + PI, half_w + x), (axis + PI + FRAC_PI_2, half_h + y)]
            {
                if arc_contains_angle(self.start, self.sweep, angle) {
                    best = best.min(margin - self.radius);
                    count += 1;
                }
            }
            if count < 4 {
                if let (Some(lo_deg), Some(hi_deg)) = (self.lo_deg, self.hi_deg) {
                    for deg in [lo_deg, hi_deg] {
                        best = best.min(self.rect_endpoint_margin((x, y), *half_w, *half_h, *rotation, deg));
                    }
                } else {
                    for p in ends {
                        best = best.min(shapes[0].signed_margin(p));
                    }
                }
            }
            return Ok(best);
        }
        if let [ClosedRegion::Circle { center, radius }] = shapes {
            if self.center == *center || arc_contains_angle(self.start, self.sweep, self.direction(*center) + PI) {
                return Ok(radius - ((self.center.0 - center.0).hypot(self.center.1 - center.1) + self.radius));
            }
            let [a, b] = self.endpoint_cuts().map(|cut| self.distance_at(*center, cut));
            return Ok(radius - a.max(b));
        }
        let mut cuts = Vec::new();
        let units = shapes.iter().map(ClosedRegion::scan_units).sum::<usize>();
        work.charge(units.saturating_mul(16))?;
        for shape in shapes {
            match shape {
                ClosedRegion::Circle { center, .. } => {
                    let angle = self.direction(*center);
                    cuts.extend([CutAngle { angle, deg: None }, CutAngle { angle: angle + PI, deg: None }]);
                }
                ClosedRegion::Rect { rotation, .. } => {
                    let base = (360 - (*rotation % 360)) % 360;
                    for k in 0..4_u16 {
                        let deg = (base + k * 90) % 360;
                        cuts.push(CutAngle { angle: f64::from(deg).to_radians(), deg: Some(deg) });
                    }
                }
                ClosedRegion::Polygon(vertices) => {
                    // Extrema only: crossings with exposed edges are added below, and a crossing
                    // with an interior seam does not change whether the path is enclosed.
                    for (a, b) in polygon_edges(vertices) {
                        let (p, q) = if a <= b { (a, b) } else { (b, a) };
                        let normal = (q.1 - p.1).atan2(q.0 - p.0) + FRAC_PI_2;
                        for angle in [self.direction(a), normal] {
                            cuts.extend([angle, angle + PI].map(|angle| CutAngle { angle, deg: None }));
                        }
                    }
                }
            }
        }
        work.charge(exposed.len().saturating_mul(8))?;
        for boundary in exposed {
            match *boundary {
                ExposedBoundary::Segment((a, b)) => {
                    cuts.push(CutAngle { angle: self.direction(a), deg: None });
                    cuts.push(CutAngle { angle: self.direction(b), deg: None });
                    let mut ts = Vec::new();
                    segment_circle_crossings(a, b, self.center, self.radius, &mut ts);
                    for t in ts {
                        let p = (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
                        cuts.push(CutAngle { angle: self.direction(p), deg: None });
                    }
                }
                ExposedBoundary::Arc { center, radius, theta0, theta1 } => {
                    for theta in [theta0, theta1] {
                        let (c, s) = cos_sin_rad(theta);
                        cuts.push(CutAngle { angle: self.direction((center.0 + radius * c, center.1 + radius * s)), deg: None });
                    }
                    let mut angs = Vec::new();
                    circle_circle_crossings(self.center, self.radius, center, radius, &mut angs);
                    cuts.extend(angs.into_iter().map(|angle| CutAngle { angle, deg: None }));
                }
            }
        }
        self.order_cuts(&mut cuts, work)?;
        // Only refine spans outside the union: exposed crossings are cuts, so a span whose
        // midpoint lies inside cannot protrude. On each outside span a rectangle's four side
        // margins, a circle's radial margin, and each negative polygon edge distance attain
        // their minima at endpoints. A cut between inside spans is inside too, so skip it.
        let mut best = f64::INFINITY;
        let mut terms: Option<Vec<OutsideMarginTerm>> = None;
        let mut spans = Vec::new();
        let mut previous_outside = false;
        for (i, &lo) in cuts.iter().enumerate() {
            work.charge(units.saturating_mul(2))?;
            let mut outside = false;
            if let Some(&hi) = cuts.get(i + 1) {
                let mid = CutAngle { angle: (lo.angle + hi.angle) / 2., deg: None };
                let mid_margin = self.union_margin(shapes, exposed, mid, work)?;
                best = best.min(mid_margin);
                outside = mid_margin < 0.;
                if outside {
                    spans.push((lo, hi));
                }
            }
            // A zero-length path has one cut and no span.
            if previous_outside || outside || cuts.len() == 1 {
                best = best.min(self.union_margin(shapes, exposed, lo, work)?);
            }
            previous_outside = outside;
        }
        while let Some((lo, hi)) = spans.pop() {
            work.charge(units.saturating_mul(8))?;
            let mid = CutAngle { angle: (lo.angle + hi.angle) / 2., deg: None };
            let (a, b, p) = (self.at_cut(lo), self.at_cut(hi), self.at_cut(mid));
            best = best.min(self.union_margin(shapes, exposed, mid, work)?);
            let mut lower = f64::NEG_INFINITY;
            for shape in shapes {
                let bound = match shape {
                    ClosedRegion::Polygon(_) if shape.signed_margin(p) >= 0. => 0.,
                    ClosedRegion::Polygon(v) => polygon_edges(v)
                        .into_iter()
                        .map(|(c, d)| -point_to_segment_dist(a, c, d).max(point_to_segment_dist(b, c, d)))
                        .fold(f64::NEG_INFINITY, f64::max),
                    _ => self.shape_margin(shape, lo).min(self.shape_margin(shape, hi)),
                };
                lower = lower.max(bound);
            }
            if lower >= best.floor().min(0.) {
                continue;
            }
            // Splitting cannot settle a handoff at a whole number of nanometres, because the
            // two sides round to either side of it. Prove those spans with exact integers.
            if best < 0. && hi.angle - lo.angle <= HANDOFF_SPAN_RAD {
                if terms.is_none() {
                    work.charge(units)?;
                }
                let terms = terms.get_or_insert_with(|| outside_margin_terms(shapes));
                if handoff::arc_stays_within(terms, self.center, self.radius, (lo.angle, hi.angle), -best.floor(), work)? {
                    continue;
                }
            }
            if mid.angle == lo.angle || mid.angle == hi.angle {
                return Err(CheckError::TooLarge { what: "Courtyard arc precision (bits)".into(), limit: f64::MANTISSA_DIGITS as usize });
            }
            spans.extend([(lo, mid), (mid, hi)]);
        }
        Ok(best)
    }
}

/// Span below which `CircularPath::courtyard` tries an exact proof before splitting again.
const HANDOFF_SPAN_RAD: f64 = 1e-9;

/// Bound depth where adjacent angles straddle a centerline between horizontal or vertical
/// edges. The arc length `reach` bounds displacement from `p` in either coordinate. Only use
/// segments whose perpendicular projections cover that entire neighborhood and which bracket
/// it on opposite sides. Distance to the nearer one cannot exceed half their separation, even
/// with holes or other edges. Without such a pair the bound is infinite.
fn strip_half_width(edges: &[LandBoundaryEdge], p: Pt, reach: f64) -> f64 {
    let (mut left, mut right) = (f64::NEG_INFINITY, f64::INFINITY);
    let (mut bottom, mut top) = (f64::NEG_INFINITY, f64::INFINITY);
    for &edge in edges {
        let LandBoundaryEdge::Line(a, b) = edge else { continue };
        if a.0 == b.0 && p.1 - a.1.min(b.1) > reach && a.1.max(b.1) - p.1 > reach {
            if p.0 - a.0 > reach {
                left = left.max(a.0);
            } else if a.0 - p.0 > reach {
                right = right.min(a.0);
            }
        }
        if a.1 == b.1 && p.0 - a.0.min(b.0) > reach && a.0.max(b.0) - p.0 > reach {
            if p.1 - a.1 > reach {
                bottom = bottom.max(a.1);
            } else if a.1 - p.1 > reach {
                top = top.min(a.1);
            }
        }
    }
    (right - left).min(top - bottom) / 2.
}

/// Upper bound on the distance to `edge` along a path between `ends`, on which the distance to
/// the edge's line, circle and endpoints is monotone and `mid` lies.
fn farthest_from_edge(edge: LandBoundaryEdge, ends: [Pt; 2], mid: Pt) -> f64 {
    let farthest = |distance: &dyn Fn(Pt) -> f64| distance(ends[0]).max(distance(ends[1]));
    match edge {
        LandBoundaryEdge::Line(a, b) => farthest(&|p| point_to_segment_dist(p, a, b)),
        LandBoundaryEdge::Arc { center, radius, start_angle, sweep } => {
            let [a, b] = edge.endpoints().map(|end| farthest(&|p| (p.0 - end.0).hypot(p.1 - end.1)));
            let direction = (mid.1 - center.1).atan2(mid.0 - center.0);
            if arc_contains_angle(start_angle, sweep, direction) {
                a.min(b).min(farthest(&|p| ((p.0 - center.0).hypot(p.1 - center.1) - radius).abs()))
            } else {
                a.min(b)
            }
        }
    }
}

/// The polygon that a rounded rectangle or stroked polygon land dilates, and the radius.
fn dilated_core(pad: &MeasuredLand) -> Option<(Vec<Pt>, f64)> {
    match pad {
        MeasuredLand::Analytic { .. } => None,
        MeasuredLand::Polygon { vertices, radius_nm } => Some((vertices.clone(), *radius_nm)),
        MeasuredLand::RoundedRect { center, width_nm, height_nm, rotation, radius_nm } => {
            let w = *width_nm as f64 / 2. - radius_nm;
            let h = *height_nm as f64 / 2. - radius_nm;
            let corners = [(-w, -h), (w, -h), (w, h), (-w, h)].map(|(x, y)| {
                let (x, y) = rotate_f64(x, y, *rotation);
                (x + center.x_nm as f64, y + center.y_nm as f64)
            });
            Some((corners.to_vec(), *radius_nm))
        }
    }
}

// A disk-dilated polygon is covered by the core, parallel offsets and vertex
// disks. Including internal portions of their outlines is safe: they are land too.
fn land_edges(pad: &MeasuredLand, work: &mut Budget) -> Result<Vec<LandBoundaryEdge>, CheckError> {
    work.charge(16 * pad.work_units())?;
    if let MeasuredLand::Analytic { all_edges, .. } = pad {
        return Ok(all_edges.clone());
    }
    let Some((vertices, radius)) = dilated_core(pad) else {
        return Ok(Vec::new());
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
            LandBoundaryEdge::Arc { center, radius, start_angle, sweep } => CircularPath {
                center,
                radius,
                start: start_angle,
                end: start_angle + sweep,
                sweep,
                lo_deg: None,
                hi_deg: None,
                lo_point: None,
                hi_point: None,
            }
            .courtyard(shapes, exposed, work)?,
        };
        best = best.min(margin);
    }
    Ok(best)
}

#[test]
fn strip_bound_requires_both_segments_to_cover_the_span() {
    use LandBoundaryEdge::Line;
    let vertical = [Line((-3., 5.), (-3., -5.)), Line((3., -5.), (3., 5.))];
    assert_eq!(strip_half_width(&vertical, (0., 0.), 1.), 3.);
    assert_eq!(strip_half_width(&vertical, (0., 4.5), 1.), f64::INFINITY);
    assert_eq!(strip_half_width(&vertical, (4., 0.), 0.5), f64::INFINITY);
    let horizontal = [Line((-5., -3.), (5., -3.)), Line((5., 3.), (0., 3.))];
    assert_eq!(strip_half_width(&horizontal, (2., 0.), 1.), 3.);
    assert_eq!(strip_half_width(&horizontal, (0., 0.), 1.), f64::INFINITY);
}

#[test]
fn adjacent_silk_angles_require_a_clearance_floor_certificate() {
    // Adjacent angles straddle the diamond's symmetry axis at y = 175_000. At x = 0
    // the distance to either upper edge is 125_000 * 4/5 = 100_000 nm. Each endpoint
    // is closer to one edge, but the farther distances both exceed 100_000 nm.
    let path = CircularPath {
        center: (1e-9, -9_825_000.),
        radius: 10_000_000.,
        start: FRAC_PI_2,
        end: FRAC_PI_2.next_up(),
        sweep: FRAC_PI_2.next_up() - FRAC_PI_2,
        lo_deg: None,
        hi_deg: None,
        lo_point: None,
        hi_point: None,
    };
    let pad = MeasuredLand::Polygon { vertices: vec![(-400_000., 0.), (0., 300_000.), (400_000., 0.), (0., -300_000.)], radius_nm: 0. };
    let check = |half| path.silk(&pad, half, &mut Budget::work(MAX_WORK));
    assert_eq!(check(50_000.), Err(CheckError::TooLarge { what: "Silkscreen arc precision (bits)".into(), limit: f64::MANTISSA_DIGITS as usize }));
    // A half-nanometre shift puts the bound and both endpoints on the same floor.
    assert_eq!((check(50_000.5).unwrap() - 50_000.5).floor(), -150_001.);
}

#[test]
fn artwork_cuts_span_at_most_one_signed_turn() {
    let center = Point { x_nm: 0, y_nm: 0 };
    for sweep_degrees in [i16::MIN, -361, 361, i16::MAX] {
        let arc = Geometry::Arc { center, radius_nm: 1_000_000, start_degrees: 90, sweep_degrees };
        let curve = CircularPath::artwork(&arc).unwrap();
        assert_eq!(curve.sweep, if sweep_degrees < 0 { -TAU } else { TAU });
        assert_eq!(curve.lo_point, curve.hi_point);
    }
}
