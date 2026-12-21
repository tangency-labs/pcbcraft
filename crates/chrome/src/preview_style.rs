//! Shared three-state preview presentation (`Solid`, `CommitHatched`, `DeferredDimmed`) and
//! viewport-clipped, strictly bounded screen-space diagonal hatching primitives.
//!
//! Every workspace (PCB Layout, Schematic Editor, Footprint & Symbol Editors) renders click-to-place
//! previews through these helpers so the three states stay consistent across the entire app:
//! - [`PreviewState::Solid`]: already-placed geometry (unchanged colors and strokes).
//! - [`PreviewState::CommitHatched`]: unconfirmed geometry that commits on the next click.
//! - [`PreviewState::DeferredDimmed`]: trailing geometry excluded from the immediate click.

use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};

/// Reduced opacity for deferred preview geometry that will not be committed on the next click.
pub const DEFERRED_PREVIEW_OPACITY: f32 = 0.32;

/// Screen-space diagonal spacing (logical points) between 45° hatch lines.
pub const HATCH_SPACING: f32 = 6.0;

/// Width of diagonal hatch strokes in logical points.
pub const HATCH_STROKE_WIDTH: f32 = 1.25;

/// Crisp outline stroke width in logical points around hatched shapes and capsules.
pub const HATCH_OUTLINE_WIDTH: f32 = 1.25;

/// Translucent interior fill opacity behind hatch lines so wide shapes retain clear color/hue
/// in both Dark and Light themes without reading as solid placed geometry.
pub const HATCH_FILL_OPACITY: f32 = 0.22;

/// Below this screen width (logical points), line/track segments use diagonal cross-ticks centered
/// on the path rather than interior-clipped capsule stripes so thin wires and zoomed-out tracks
/// remain unmistakably hatched at every zoom level.
pub const THIN_LINE_THRESHOLD: f32 = 4.0;

/// Half-length (logical points) of diagonal cross-ticks drawn along thin hatched lines/wires.
const THIN_TICK_HALF_LEN: f32 = 3.25;

/// Hard upper bound on diagonal hatch strokes emitted for any single screen-space primitive.
/// Prevents frame-rate or draw-call blowup on large boards or long off-screen geometry.
pub const MAX_HATCH_STROKES_PER_PRIMITIVE: usize = 128;

/// Visual state of a geometric primitive relative to the next click-to-place action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewState {
    /// Already-placed geometry (including already-fixed segments/vertices of an in-progress
    /// route, wire, or multi-vertex drawing). Renders solidly with unchanged appearance.
    #[default]
    Solid,
    /// Unconfirmed preview geometry that will be placed on the next click.
    /// Renders with a crisp screen-space diagonal hatch pattern and clean outline/caps.
    CommitHatched,
    /// Trailing preview geometry excluded from the immediate click (e.g., sections 2+ and
    /// trailing vias while holding Shift or hovering 'Place next section').
    /// Renders unhatched at [`DEFERRED_PREVIEW_OPACITY`].
    DeferredDimmed,
}

impl PreviewState {
    /// Choose [`Self::CommitHatched`] when the hatched-preview preference is enabled, or
    /// [`Self::Solid`] otherwise.
    #[inline]
    pub const fn commit(hatch: bool) -> Self {
        if hatch { Self::CommitHatched } else { Self::Solid }
    }
}

/// Return a painter configured for [`PreviewState::DeferredDimmed`] geometry (unhatched, reduced opacity).
pub fn deferred_painter(painter: &Painter) -> Painter {
    let mut painter = painter.clone();
    painter.multiply_opacity(DEFERRED_PREVIEW_OPACITY);
    painter
}

/// Clip segment `[a, b]` to `clip` via Liang–Barsky in O(1). Returns `None` if outside `clip`.
pub fn clip_segment_to_rect(a: Pos2, b: Pos2, clip: Rect) -> Option<[Pos2; 2]> {
    if !clip.is_positive() || !a.is_finite() || !b.is_finite() {
        return None;
    }
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;
    let checks = [(-dx, a.x - clip.min.x), (dx, clip.max.x - a.x), (-dy, a.y - clip.min.y), (dy, clip.max.y - a.y)];
    for (p, q) in checks {
        if p.abs() <= f32::EPSILON {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    if t0 > t1 {
        return None;
    }
    Some([pos2(a.x + t0 * dx, a.y + t0 * dy), pos2(a.x + t1 * dx, a.y + t1 * dy)])
}

/// Intersect line `P(t) = (u0 + t * du, v0 + t * dv)` with axis-aligned box `u_range × v_range`.
fn line_rect_interval(origin: (f32, f32), dir: (f32, f32), u_range: (f32, f32), v_range: (f32, f32)) -> Option<(f32, f32)> {
    let mut lo = f32::NEG_INFINITY;
    let mut hi = f32::INFINITY;
    for (o, d, (min, max)) in [(origin.0, dir.0, u_range), (origin.1, dir.1, v_range)] {
        if d.abs() <= f32::EPSILON {
            if o < min || o > max {
                return None;
            }
        } else {
            let a = (min - o) / d;
            let b = (max - o) / d;
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
        }
    }
    (lo <= hi).then_some((lo, hi))
}

/// Intersect unit-speed line `P(t) = (u0 + t * du, v0 + t * dv)` with disc centered at `(cu, cv)` of radius `r`.
fn line_disc_interval(u0: f32, v0: f32, du: f32, dv: f32, cu: f32, cv: f32, r: f32) -> Option<(f32, f32)> {
    let ox = u0 - cu;
    let oy = v0 - cv;
    let b = ox * du + oy * dv;
    let c = ox * ox + oy * oy - r * r;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let root = disc.sqrt();
    Some((-b - root, -b + root))
}

/// Compute the exact chord where diagonal line `x + y = d` intersects the round-ended capsule
/// spanning `[a, b]` with radius `r`. Returns `None` if the line misses the capsule.
fn diagonal_capsule_chord(a: Pos2, b: Pos2, r: f32, d: f32) -> Option<[Pos2; 2]> {
    let delta = b - a;
    let len = delta.length();
    if len <= f32::EPSILON {
        return diagonal_circle_chord(a, r, d);
    }
    let ux = delta.x / len;
    let uy = delta.y / len;
    // Perpendicular unit vector (-uy, ux)
    let vx = -uy;
    let vy = ux;
    // Parameterize x + y = d with unit direction (s, -s) where s = 1/sqrt(2), origin at (d/2, d/2).
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let p0x = 0.5 * d - a.x;
    let p0y = 0.5 * d - a.y;
    let u0 = p0x * ux + p0y * uy;
    let v0 = p0x * vx + p0y * vy;
    let du = s * (ux - uy);
    let dv = s * (vx - vy);

    // Because a capsule is convex, its intersection with the line is the union of the rectangle
    // [0, len] × [-r, r] and the two end discs at (0, 0) and (len, 0), forming one interval.
    let mut t_lo = f32::INFINITY;
    let mut t_hi = f32::NEG_INFINITY;
    for interval in [
        line_rect_interval((u0, v0), (du, dv), (0.0, len), (-r, r)),
        line_disc_interval(u0, v0, du, dv, 0.0, 0.0, r),
        line_disc_interval(u0, v0, du, dv, len, 0.0, r),
    ]
    .into_iter()
    .flatten()
    {
        t_lo = t_lo.min(interval.0);
        t_hi = t_hi.max(interval.1);
    }
    if !(t_lo < t_hi && t_lo.is_finite() && t_hi.is_finite()) {
        return None;
    }
    let at = |t: f32| pos2(0.5 * d + t * s, 0.5 * d - t * s);
    Some([at(t_lo), at(t_hi)])
}

/// Compute the exact chord where diagonal line `x + y = d` intersects the circle `(center, r)`.
fn diagonal_circle_chord(center: Pos2, r: f32, d: f32) -> Option<[Pos2; 2]> {
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let ox = 0.5 * d - center.x;
    let oy = 0.5 * d - center.y;
    let (t_lo, t_hi) = line_disc_interval(ox, oy, s, -s, 0.0, 0.0, r)?;
    if !t_lo.is_finite() || !t_hi.is_finite() || t_lo >= t_hi {
        return None;
    }
    let at = |t: f32| pos2(0.5 * d + t * s, 0.5 * d - t * s);
    Some([at(t_lo), at(t_hi)])
}

/// Compute the visible capsule polygon points (two semicircular end caps joined by side edges)
/// for a crisp capsule outline.
fn capsule_outline_points(a: Pos2, b: Pos2, r: f32) -> Vec<Pos2> {
    let delta = b - a;
    if delta.length_sq() <= f32::EPSILON {
        return (0..24)
            .map(|i| {
                let theta = i as f32 * std::f32::consts::TAU / 24.0;
                a + vec2(theta.cos(), theta.sin()) * r
            })
            .collect();
    }
    let axis = delta.normalized();
    let mut points = Vec::with_capacity(20);
    for (center, outward) in [(a, -axis), (b, axis)] {
        let base = outward.angle();
        for step in 0..=8 {
            let angle = base + std::f32::consts::PI * (step as f32 / 8.0 - 0.5);
            points.push(center + Vec2::angled(angle) * r);
        }
    }
    points
}

/// Emit thin-line diagonal cross-ticks along `clipped` with spacing `step`, emitting at most `budget` ticks.
fn emit_thin_ticks(clipped: [Pos2; 2], step: f32, budget: usize, mut emit: impl FnMut([Pos2; 2])) -> usize {
    if budget == 0 {
        return 0;
    }
    let delta = clipped[1] - clipped[0];
    let len = delta.length();
    if len <= f32::EPSILON {
        let diag = vec2(THIN_TICK_HALF_LEN, -THIN_TICK_HALF_LEN) * std::f32::consts::FRAC_1_SQRT_2;
        emit([clipped[0] - diag, clipped[0] + diag]);
        return 1;
    }
    let dir = delta / len;
    // Choose a 45° diagonal tick direction that is never nearly parallel to the segment itself.
    let d1 = vec2(std::f32::consts::FRAC_1_SQRT_2, -std::f32::consts::FRAC_1_SQRT_2);
    let d2 = vec2(std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2);
    let tick_dir = if dir.dot(d1).abs() > 0.85 { d2 } else { d1 } * THIN_TICK_HALF_LEN;
    let effective_step = step.max(len / budget as f32);
    let count = ((len / effective_step).floor() as usize).clamp(1, budget);
    let mut emitted = 0;
    for i in 0..count {
        let frac = (i as f32 + 0.5) / count as f32;
        let center = clipped[0] + delta * frac;
        emit([center - tick_dir, center + tick_dir]);
        emitted += 1;
    }
    emitted
}

/// Collect clipped diagonal hatch strokes for one round-ended segment `[a, b]` of screen width `width`.
/// Strictly bounded by `budget` (at most [`MAX_HATCH_STROKES_PER_PRIMITIVE`]).
pub fn segment_hatch_strokes(a: Pos2, b: Pos2, width: f32, clip: Rect, budget: usize, mut emit: impl FnMut([Pos2; 2])) -> usize {
    let budget = budget.min(MAX_HATCH_STROKES_PER_PRIMITIVE);
    if budget == 0 || !clip.is_positive() {
        return 0;
    }
    let width = width.max(1.0);
    if width < THIN_LINE_THRESHOLD {
        let Some(clipped) = clip_segment_to_rect(a, b, clip.expand(THIN_TICK_HALF_LEN)) else {
            return 0;
        };
        return emit_thin_ticks(clipped, HATCH_SPACING, budget, emit);
    }
    let r = width * 0.5;
    // Reflect descending spines and the viewport together so x + y = d crosses the
    // capsule at ≥45°. The same reflection maps the clipped chords back to screen space.
    let reflect = (b.x - a.x) * (b.y - a.y) < 0.0;
    let transform = |p: Pos2| if reflect { pos2(p.x, -p.y) } else { p };
    let (a, b) = (transform(a), transform(b));
    let clip = Rect::from_two_pos(transform(clip.min), transform(clip.max));
    let mut emit = |seg: [Pos2; 2]| emit(seg.map(transform));
    let expanded = clip.expand(r + 1.0);
    let Some(clipped_spine) = clip_segment_to_rect(a, b, expanded) else {
        return 0;
    };
    let bounds = Rect::from_two_pos(clipped_spine[0], clipped_spine[1]).expand(r).intersect(clip);
    if !bounds.is_positive() {
        return 0;
    }
    let d_min = bounds.left() + bounds.top();
    let d_max = bounds.right() + bounds.bottom();
    let span = (d_max - d_min).max(0.0);
    let step = HATCH_SPACING.max(span / budget as f32);
    // Center small shares too: a one-stripe leg should cross its middle, not graze a cap.
    let count = ((span / step).round() as usize).clamp(1, budget);
    let first = d_min + (span - (count - 1) as f32 * step) * 0.5;
    let mut emitted = 0;
    for i in 0..count {
        if emitted >= budget {
            break;
        }
        let d = first + i as f32 * step;
        if let Some([p0, p1]) = diagonal_capsule_chord(a, b, r, d)
            && let Some(seg) = clip_segment_to_rect(p0, p1, clip)
        {
            emit(seg);
            emitted += 1;
        }
    }
    if emitted == 0 {
        let mid = clipped_spine[0].lerp(clipped_spine[1], 0.5);
        if let Some([p0, p1]) = diagonal_capsule_chord(a, b, r, mid.x + mid.y)
            && let Some(seg) = clip_segment_to_rect(p0, p1, clip)
        {
            emit(seg);
            emitted += 1;
        }
    }
    emitted
}

/// Paint a single click-to-commit hatched track/line segment `[a, b]` with screen width `width`.
/// Thin segments (`< THIN_LINE_THRESHOLD`) paint a crisp centerline with diagonal cross-ticks;
/// wide segments paint a translucent capsule fill, clipped 45° interior hatch stripes, and a crisp
/// round-ended capsule outline.
pub fn hatched_segment(p: &Painter, ends: [Pos2; 2], width: f32, color: Color32) {
    hatched_segment_with_budget(p, ends, width, color, MAX_HATCH_STROKES_PER_PRIMITIVE);
}

/// Paint one hatched segment with an explicit hatch-stroke cap (clamped to [`MAX_HATCH_STROKES_PER_PRIMITIVE`]).
pub fn hatched_segment_with_budget(p: &Painter, [a, b]: [Pos2; 2], width: f32, color: Color32, budget: usize) -> usize {
    let clip = p.clip_rect();
    let width = width.max(1.0);
    if width < THIN_LINE_THRESHOLD {
        let Some(clipped) = clip_segment_to_rect(a, b, clip.expand(THIN_TICK_HALF_LEN + width)) else {
            return 0;
        };
        p.line_segment(clipped, Stroke::new(width.max(1.25), color.gamma_multiply(0.8)));
        let tick_stroke = Stroke::new(HATCH_STROKE_WIDTH, color);
        return segment_hatch_strokes(a, b, width, clip, budget, |seg| {
            p.line_segment(seg, tick_stroke);
        });
    }
    let r = width * 0.5;
    let Some(clipped_spine) = clip_segment_to_rect(a, b, clip.expand(r + 2.0)) else {
        return 0;
    };
    let fill_color = color.gamma_multiply(HATCH_FILL_OPACITY);
    let outline_points = capsule_outline_points(clipped_spine[0], clipped_spine[1], r);
    p.add(Shape::convex_polygon(outline_points.clone(), fill_color, Stroke::NONE));
    let hatch_stroke = Stroke::new(HATCH_STROKE_WIDTH, color);
    let emitted = segment_hatch_strokes(a, b, width, clip, budget, |seg| {
        p.line_segment(seg, hatch_stroke);
    });
    // Draw the crisp outline around the true capsule (clipped by egui's clip_rect).
    let true_outline = if clipped_spine == [a, b] { outline_points } else { capsule_outline_points(a, b, r) };
    p.add(Shape::closed_line(true_outline, Stroke::new(HATCH_OUTLINE_WIDTH, color)));
    emitted
}

/// Paint a click-to-commit hatched polyline (open or closed) with a shared total hatch-stroke
/// budget bounded by [`MAX_HATCH_STROKES_PER_PRIMITIVE`].
pub fn hatched_polyline(p: &Painter, points: &[Pos2], closed: bool, width: f32, color: Color32) {
    if points.is_empty() {
        return;
    }
    if points.len() == 1 {
        hatched_circle(p, points[0], (width * 0.5).max(2.0), 0.0, color, None);
        return;
    }
    if width >= THIN_LINE_THRESHOLD {
        if points.len() == 2 {
            hatched_segment(p, [points[0], points[1]], width, color);
        } else {
            let mut path = points.to_vec();
            if closed && path.first() != path.last() {
                path.push(points[0]);
            }
            paint_stroke_paths(p, &[path], width, color, true);
        }
        return;
    }
    let width = width.max(1.0);
    let visible_clip = p.clip_rect().expand(THIN_TICK_HALF_LEN + width);
    let seg_count = if closed && points.len() > 2 { points.len() } else { points.len() - 1 };
    let visible: Vec<_> = (0..seg_count).filter_map(|i| clip_segment_to_rect(points[i], points[(i + 1) % points.len()], visible_clip)).collect();
    let total = visible.iter().map(|[a, b]| a.distance(*b)).sum::<f32>();
    if total <= f32::EPSILON {
        if let Some(&ends) = visible.first() {
            hatched_segment(p, ends, width, color);
        }
        return;
    }
    let line_stroke = Stroke::new(width.max(1.25), color.gamma_multiply(0.8));
    for &clipped in &visible {
        p.line_segment(clipped, line_stroke);
    }
    paint_path_ticks(p, visible, total, color);
}

/// Space ticks by visible distance, carrying the next tick across sample boundaries.
fn paint_path_ticks(p: &Painter, segments: impl IntoIterator<Item = [Pos2; 2]>, total: f32, color: Color32) -> usize {
    let count = ((total / HATCH_SPACING).round() as usize).clamp(1, MAX_HATCH_STROKES_PER_PRIMITIVE);
    let step = total / count as f32;
    let mut next = step * 0.5;
    let mut emitted = 0;
    let tick_stroke = Stroke::new(HATCH_STROKE_WIDTH, color);
    let s = std::f32::consts::FRAC_1_SQRT_2;
    for [a, b] in segments {
        let len = a.distance(b);
        if len <= f32::EPSILON {
            continue;
        }
        let dir = (b - a) / len;
        let tick = if dir.dot(vec2(s, -s)).abs() > 0.85 { vec2(s, s) } else { vec2(s, -s) } * THIN_TICK_HALF_LEN;
        while next <= len && emitted < count {
            let center = a + dir * next;
            p.line_segment([center - tick, center + tick], tick_stroke);
            emitted += 1;
            next += step;
        }
        next -= len;
    }
    emitted
}

/// Paint click-to-commit hatched round-capped stroked paths that share one hatch budget, such as
/// the sampled visible pieces of an arc track. Unlike [`hatched_polyline`], a wide path is one band
/// (one translucent fill, one set of 45° stripes and one crisp outline with round end caps), so a
/// finely sampled curve shows no seams between its samples. Thin paths paint a centerline with
/// cross-ticks spaced evenly along the whole path. Returns the hatch strokes emitted, at most
/// [`MAX_HATCH_STROKES_PER_PRIMITIVE`] over all `paths`; paths outside the clip emit none.
pub fn hatched_stroke_paths(p: &Painter, paths: &[Vec<Pos2>], width: f32, color: Color32) -> usize {
    paint_stroke_paths(p, paths, width, color, false)
}

fn paint_stroke_paths(p: &Painter, paths: &[Vec<Pos2>], width: f32, color: Color32, transverse: bool) -> usize {
    let clip = p.clip_rect();
    if !clip.is_positive() {
        return 0;
    }
    let width = width.max(1.0);
    let r = width * 0.5;
    let paths: Vec<Vec<Pos2>> = paths
        .iter()
        .map(|path| {
            let mut kept: Vec<Pos2> = Vec::with_capacity(path.len());
            for &point in path.iter().filter(|point| point.is_finite()) {
                if kept.last().is_none_or(|last: &Pos2| last.distance_sq(point) > 1e-6) {
                    kept.push(point);
                }
            }
            kept
        })
        .filter(|path| path.len() >= 2 && Rect::from_points(path).expand(r + THIN_TICK_HALF_LEN + 1.0).intersects(clip))
        .collect();
    if width < THIN_LINE_THRESHOLD {
        let visible_clip = clip.expand(THIN_TICK_HALF_LEN + width);
        let segments: Vec<[Pos2; 2]> =
            paths.iter().flat_map(|path| path.windows(2).filter_map(|leg| clip_segment_to_rect(leg[0], leg[1], visible_clip))).collect();
        let total: f32 = segments.iter().map(|[a, b]| a.distance(*b)).sum();
        let line_stroke = Stroke::new(width.max(1.25), color.gamma_multiply(0.8));
        for path in &paths {
            p.add(Shape::line(path.clone(), line_stroke));
        }
        return paint_path_ticks(p, segments, total, color);
    }
    let fill = color.gamma_multiply(HATCH_FILL_OPACITY);
    let hatch_stroke = Stroke::new(HATCH_STROKE_WIDTH, color);
    let outline_stroke = Stroke::new(HATCH_OUTLINE_WIDTH, color);
    // Divide the budget before scanning: an earlier band must not starve later windows.
    let mut total = 0.0;
    let mut distances = Vec::with_capacity(paths.len());
    for path in &paths {
        for leg in path.windows(2) {
            if let Some([a, b]) = clip_segment_to_rect(leg[0], leg[1], clip.expand(r)) {
                total += a.distance(b);
            }
        }
        distances.push(total);
    }
    let mut allocated = 0;
    let mut emitted = 0;
    for (path, distance) in paths.iter().zip(distances) {
        let closed = path.len() > 3 && path.first() == path.last();
        let band = build_stroke_band(path, r, closed, fill);
        p.add(Shape::mesh(band.mesh));
        if total > 0.0 {
            let through = (distance / total * MAX_HATCH_STROKES_PER_PRIMITIVE as f32).round() as usize;
            let stripe = |seg| {
                p.line_segment(seg, hatch_stroke);
            };
            if transverse && !closed {
                // Keep diagonal track stripes transverse without painting a capsule at every join.
                let mut along = 0.;
                let mut previous = 0;
                let legs = || path.windows(2).filter_map(|w| clip_segment_to_rect(w[0], w[1], clip.expand(r)));
                let length: f32 = legs().map(|[a, b]| a.distance(b)).sum();
                if length > 0.0 {
                    for [a, b] in legs() {
                        along += a.distance(b);
                        let next = (along / length * (through - allocated) as f32).round() as usize;
                        emitted += segment_hatch_strokes(a, b, width, clip, next - previous, stripe);
                        previous = next;
                    }
                }
            } else {
                emitted += polygon_hatches_with_budget(&band.outer, &band.holes, clip, through - allocated, stripe);
            }
            allocated = through;
        }
        p.add(Shape::closed_line(band.outer, outline_stroke));
        for hole in band.holes {
            p.add(Shape::closed_line(hole, outline_stroke));
        }
    }
    emitted
}

/// Segments per semicircular end cap (and full 180° round join) of [`build_stroke_band`].
const CAP_STEPS: usize = 8;

/// Built constant-width band geometry for one open or closed polyline: a single fill mesh,
/// one continuous exterior outline, and any surviving inner contours.
struct StrokeBand {
    mesh: Mesh,
    outer: Vec<Pos2>,
    holes: Vec<Vec<Pos2>>,
}

/// Signed area (doubled) of a closed polygon ring; positive means clockwise in screen space (+y down).
fn ring_signed_area2(ring: &[Pos2]) -> f32 {
    if ring.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0_f32;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    sum
}

/// Squared distance from `p` to segment `[a, b]`.
fn point_segment_distance_sq(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq <= f32::EPSILON {
        return p.distance_sq(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance_sq(a + ab * t)
}

/// Minimum squared distance from `p` to any leg of a closed loop `loop_pts` (without repeated endpoint).
fn point_loop_distance_sq(p: Pos2, loop_pts: &[Pos2]) -> f32 {
    let mut min_sq = f32::INFINITY;
    for i in 0..loop_pts.len() {
        let a = loop_pts[i];
        let b = loop_pts[(i + 1) % loop_pts.len()];
        min_sq = min_sq.min(point_segment_distance_sq(p, a, b));
    }
    min_sq
}

/// Even-odd point-in-polygon test on a closed ring (without repeated endpoint).
fn point_in_ring(p: Pos2, ring: &[Pos2]) -> bool {
    let mut inside = false;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y) {
            inside = !inside;
        }
    }
    inside
}

/// True when two open segments `(a, b)` and `(c, d)` strictly cross each other.
fn segments_properly_intersect(a: Pos2, b: Pos2, c: Pos2, d: Pos2) -> bool {
    let orient = |p: Pos2, q: Pos2, r: Pos2| (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    ((o1 > 1e-6 && o2 < -1e-6) || (o1 < -1e-6 && o2 > 1e-6)) && ((o3 > 1e-6 && o4 < -1e-6) || (o3 < -1e-6 && o4 > 1e-6))
}

/// Check whether `inner` is a genuine, non-collapsed, non-inverted hole of closed centerline `loop_pts`
/// stroked at half-width `r`. Returns `false` whenever the inward offset reverses direction, leaves
/// the centerline interior, collapses, self-intersects, or leaves no interior point outside the swept stroke.
fn is_valid_inner_hole(inner: &[Pos2], inner_spans: &[(usize, usize)], legs: &[(Vec2, f32)], loop_pts: &[Pos2], r: f32, expected_sign: f32) -> bool {
    if inner.len() < 3 || expected_sign.abs() <= 1e-3 {
        return false;
    }
    let area2 = ring_signed_area2(inner);
    if area2 * expected_sign <= 1e-3 {
        return false;
    }
    // Each inner offset leg must advance in the same direction as its centerline leg; an inward
    // offset that passes through the center or pinches a narrow loop reverses leg direction.
    for (i, &(dir, _)) in legs.iter().enumerate() {
        let start = inner[inner_spans[i].1];
        let end = inner[inner_spans[i + 1].0];
        // A locally consumed chamfer has both endpoints at the surviving edges' intersection.
        if start != end && (end - start).dot(dir) <= 1e-4 {
            return false;
        }
    }
    let r_tol_sq = (r * 0.95).powi(2);
    for &v in inner {
        if !point_in_ring(v, loop_pts) || point_loop_distance_sq(v, loop_pts) < r_tol_sq {
            return false;
        }
    }
    let m = inner.len();
    for i in 0..m {
        let a = inner[i];
        let b = inner[(i + 1) % m];
        let mid = a.lerp(b, 0.5);
        if !point_in_ring(mid, loop_pts) || point_loop_distance_sq(mid, loop_pts) < r_tol_sq {
            return false;
        }
        // Only check non-adjacent edges for self-intersection; keep work bounded for fine loops.
        if m <= 256 {
            for j in (i + 2)..m {
                if i == 0 && j == m - 1 {
                    continue;
                }
                if segments_properly_intersect(a, b, inner[j], inner[(j + 1) % m]) {
                    return false;
                }
            }
        }
    }
    let centroid = inner.iter().fold(Vec2::ZERO, |acc, p| acc + p.to_vec2()) / m as f32;
    let center = centroid.to_pos2();
    if point_in_ring(center, inner) && point_in_ring(center, loop_pts) && point_loop_distance_sq(center, loop_pts) >= r_tol_sq {
        return true;
    }
    // Concave holes may have their centroid outside; verify an interior point slightly inward from an edge.
    let sign = expected_sign.signum();
    for i in 0..m {
        let a = inner[i];
        let b = inner[(i + 1) % m];
        let edge = b - a;
        let len = edge.length();
        if len <= 1e-4 {
            continue;
        }
        let inward = vec2(-edge.y / len, edge.x / len) * sign;
        let probe = a.lerp(b, 0.5) + inward * (len * 0.05).min(0.5);
        if point_in_ring(probe, inner) && point_in_ring(probe, loop_pts) && point_loop_distance_sq(probe, loop_pts) >= r_tol_sq {
            return true;
        }
    }
    false
}

/// Positive distance erodes the interior; negative distance expands filled ink.
/// Trim offset intersections before flattening arcs so a vanished tab or neck can
/// leave one or more separate openings, regardless of the source winding.
fn offset_loops(points: &[Pos2], distance: f32) -> Vec<Vec<Pos2>> {
    use cavalier_contours::polyline::{PlineSource, PlineSourceMut, Polyline, seg_arc_radius_and_center};
    let mut path = Polyline::new_closed();
    for &p in points {
        path.add(f64::from(p.x), f64::from(p.y), 0.0);
    }
    let signed = if ring_signed_area2(points) > 0.0 { distance } else { -distance };
    path.parallel_offset(f64::from(signed))
        .into_iter()
        .filter(|line| line.is_closed())
        .map(|line| {
            let mut ring = Vec::new();
            for (a, b) in line.iter_segments() {
                ring.push(pos2(a.x as f32, a.y as f32));
                if a.bulge != 0.0 {
                    let (radius, center) = seg_arc_radius_and_center(a, b);
                    let start = (a.y - center.y).atan2(a.x - center.x);
                    push_arc(&mut ring, pos2(center.x as f32, center.y as f32), start as f32, (4.0 * a.bulge.atan()) as f32, radius as f32);
                }
            }
            ring
        })
        .filter(|ring| ring.len() >= 3 && ring_signed_area2(ring).abs() > 1e-5)
        .collect()
}

/// Tessellate disjoint contours by horizontal slabs. Between consecutive vertex
/// heights, paired boundary edges enclose trapezoids without overlap or fans
/// spanning a hole. Use exactly the contours supplied to the hatch scan.
fn contour_mesh(outer: &[Pos2], holes: &[Vec<Pos2>], fill: Color32) -> Mesh {
    let rings = std::iter::once(outer).chain(holes.iter().map(Vec::as_slice));
    let mut levels: Vec<_> = rings.clone().flatten().map(|p| p.y).collect();
    levels.sort_unstable_by(f32::total_cmp);
    levels.dedup();
    let edges = rings.flat_map(|ring| ring.iter().zip(ring.iter().cycle().skip(1)));
    let mut mesh = Mesh::default();
    let mut sides = Vec::new();
    for slab in levels.windows(2) {
        let (top, bottom) = (slab[0], slab[1]);
        sides.clear();
        for (&a, &b) in edges.clone() {
            if a.y.min(b.y) <= top && a.y.max(b.y) >= bottom {
                let x = |y| a.x + (b.x - a.x) * ((y - a.y) / (b.y - a.y));
                sides.push((x(top), x(bottom)));
            }
        }
        sides.sort_unstable_by(|a, b| (a.0 + a.1).total_cmp(&(b.0 + b.1)));
        for pair in sides.as_chunks::<2>().0 {
            let base = mesh.vertices.len() as u32;
            for (x0, x1) in pair {
                mesh.colored_vertex(pos2(*x0, top), fill);
                mesh.colored_vertex(pos2(*x1, bottom), fill);
            }
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base + 2, base + 1, base + 3);
        }
    }
    mesh
}

/// Push an arc of radius `r` around `center` from angle `from` through signed sweep `sweep`
/// (excluding both endpoints).
fn push_arc(out: &mut Vec<Pos2>, center: Pos2, from: f32, sweep: f32, r: f32) {
    let steps = ((sweep.abs() / std::f32::consts::PI * CAP_STEPS as f32).ceil() as usize).clamp(1, CAP_STEPS);
    for step in 1..steps {
        let angle = from + sweep * (step as f32 / steps as f32);
        out.push(center + Vec2::angled(angle) * r);
    }
}

/// Push a constant-width round-outer / miter-inner corner join at `vertex` from incoming leg
/// `(d_prev, l_prev)` to outgoing leg `(d_next, l_next)` into the two offset sides (`minus` is
/// `-normal(d)`, `plus` is `+normal(d)` where `normal(d) = (-d.y, d.x)`).
#[allow(clippy::too_many_arguments)]
fn push_join(minus: &mut Vec<Pos2>, plus: &mut Vec<Pos2>, vertex: Pos2, d_prev: Vec2, l_prev: f32, d_next: Vec2, l_next: f32, r: f32) {
    let n_prev = vec2(-d_prev.y, d_prev.x);
    let n_next = vec2(-d_next.y, d_next.x);
    let cross = d_prev.x * d_next.y - d_prev.y * d_next.x;
    let dot = d_prev.dot(d_next).clamp(-1.0, 1.0);
    if cross.abs() <= 1e-5 && dot > 0.0 {
        minus.push(vertex - n_prev * r);
        plus.push(vertex + n_prev * r);
        return;
    }
    let miter_point = |n0: Vec2, n1: Vec2| -> Pos2 {
        let denom = 1.0 + dot;
        if denom > 1e-4 {
            let t = r * cross.abs() / denom;
            if t <= l_prev.min(l_next) + 1e-4 {
                return vertex + (n0 + n1) * (r / denom);
            }
        }
        // Sharp hairpin or short leg: bevel the inner join inside the swept envelope.
        let sum = n0 + n1;
        if sum.length_sq() > 1e-6 { vertex + sum.normalized() * r } else { vertex + n0 * r }
    };
    // For very gentle bends (e.g. finely sampled arcs), the exact outer miter matches the round
    // join within a quarter pixel while keeping one vertex per sample.
    let gentle_outer_miter = dot > 0.9 && {
        let cos_half = ((1.0 + dot) * 0.5).sqrt();
        r * (1.0 / cos_half - 1.0) <= 0.25
    };
    if cross > 0.0 {
        // Turning toward +normal: -normal is the outer side (round join), +normal is the inner side (miter).
        if gentle_outer_miter {
            minus.push(vertex - (n_prev + n_next) * (r / (1.0 + dot)));
        } else {
            let p_in = vertex - n_prev * r;
            let p_out = vertex - n_next * r;
            minus.push(p_in);
            let sweep = cross.atan2(dot);
            push_arc(minus, vertex, (-n_prev).angle(), sweep, r);
            minus.push(p_out);
        }
        plus.push(miter_point(n_prev, n_next));
    } else if cross < 0.0 {
        // Turning toward -normal: +normal is the outer side (round join), -normal is the inner side (miter).
        if gentle_outer_miter {
            plus.push(vertex + (n_prev + n_next) * (r / (1.0 + dot)));
        } else {
            let p_in = vertex + n_prev * r;
            let p_out = vertex + n_next * r;
            plus.push(p_in);
            let sweep = -(-cross).atan2(dot);
            push_arc(plus, vertex, n_prev.angle(), sweep, r);
            plus.push(p_out);
        }
        minus.push(miter_point(-n_prev, -n_next));
    } else {
        // 180° reversal: cap around the turn on the minus side and pivot at the vertex on plus.
        let a0 = (-n_prev).angle();
        minus.push(vertex - n_prev * r);
        push_arc(minus, vertex, a0, std::f32::consts::PI, r);
        minus.push(vertex - n_next * r);
        plus.push(vertex);
    }
}

/// A short chamfer can disappear before the rest of a loop does. Collapse just that quad's
/// inner edge onto the crossing of its neighbors, retaining their parallel offset lines.
fn trim_reversed_edges(side: &mut [Pos2], spans: &[(usize, usize)], legs: &[(Vec2, f32)]) {
    let n = legs.len();
    for (i, &(dir, _)) in legs.iter().enumerate() {
        if spans.first() != spans.last() && (i == 0 || i + 1 == n) {
            continue; // Open endpoints are trimmed against their caps instead.
        }
        let a = spans[i].1;
        let b = spans[i + 1].0;
        if (side[b] - side[a]).dot(dir) > 1e-4 || spans[i].0 != a || spans[i + 1].1 != b {
            continue;
        }
        let prev = (i + n - 1) % n;
        let next = (i + 1) % n;
        let p = side[spans[prev].1];
        let q = side[spans[next + 1].0];
        let u = legs[prev].0;
        let v = legs[next].0;
        let cross = |x: Vec2, y: Vec2| x.x * y.y - x.y * y.x;
        let det = cross(u, v);
        if det.abs() <= 1e-5 {
            continue;
        }
        let t = cross(q - p, v) / det;
        let s = cross(u, q - p) / det;
        if (0.0..=(side[a] - p).dot(u)).contains(&t) && (0.0..=(q - side[b]).dot(v)).contains(&s) {
            side[a] = p + u * t;
            side[b] = side[a];
        }
    }
}

/// On a short dogleg the inner offset can run into the next bend's outer arc.
/// Clip that arc against the long leg's offset, in either traversal direction. Reuse
/// the crossing for the covered vertices so the strip and join fans still share edges.
fn trim_internal_bends(side: &mut [Pos2], spans: &[(usize, usize)], points: &[Pos2], offset: f32) {
    for i in 1..points.len() - 1 {
        let (pivot, end) = spans[i];
        if pivot != end {
            continue;
        }
        for (prev, next) in [(i - 1, i + 1), (i + 1, i - 1)] {
            let (first, last) = spans[next];
            if first == last {
                continue;
            }
            let dir = (points[i] - points[prev]).normalized();
            let normal = vec2(-dir.y, dir.x) * if next > i { offset.signum() } else { -offset.signum() };
            let gap = |p: Pos2| (p - points[i]).dot(normal) - offset.abs();
            let index = |k| if next > i { first + k } else { last - k };
            if gap(side[index(0)]) >= -1e-4 {
                continue;
            }
            for k in 1..=last - first {
                let covered = index(k - 1);
                let a = side[covered];
                let b = side[index(k)];
                if gap(b) >= 0.0 {
                    let hit = a.lerp(b, gap(a) / (gap(a) - gap(b)));
                    if (hit - points[prev]).dot(dir) >= 0.0 && (hit - points[i]).dot(dir) <= 0.0 {
                        side[pivot.min(covered)..=pivot.max(covered)].fill(hit);
                    }
                    break;
                }
            }
        }
    }
}

/// Build a cap in outline order. If the adjacent leg overlaps the cap, trim the covered
/// chords and use the crossing as both the join and fan hub instead of tapering the leg.
fn stroke_cap(points: &[Pos2], r: f32, start: bool, minus: &mut [Pos2], plus: &mut [Pos2]) -> (Pos2, Vec<Pos2>) {
    let at = |i| if start { points[i] } else { points[points.len() - 1 - i] };
    let center = at(0);
    let outward = (center - at(1)).normalized();
    let normal = vec2(-outward.y, outward.x);
    let mut arc = Vec::with_capacity(CAP_STEPS + 1);
    arc.push(center - normal * r);
    push_arc(&mut arc, center, (-normal).angle(), std::f32::consts::PI, r);
    arc.push(center + normal * r);
    if points.len() >= 3 {
        let incoming = (at(1) - at(2)).normalized();
        let turn = incoming.x * outward.y - incoming.y * outward.x;
        if turn.abs() <= 1e-5 {
            return (center, arc);
        }
        let inward = vec2(-incoming.y, incoming.x) * turn.signum();
        let gap = |p: Pos2| (p - at(1)).dot(inward) - r;
        // Walk from the inner endpoint toward the exposed part of the cap.
        if turn > 0.0 {
            arc.reverse();
        }
        if gap(arc[0]) < -1e-4
            && let Some(i) = arc.iter().position(|&p| gap(p) >= 0.0)
        {
            let a = arc[i - 1];
            let b = arc[i];
            let hit = a.lerp(b, gap(a) / (gap(a) - gap(b)));
            if (hit - at(2)).dot(incoming) >= 0.0 {
                let side = if (turn > 0.0) == start { minus } else { plus };
                let index = if start { 0 } else { side.len() - 2 };
                side[index..index + 2].fill(hit);
                arc.drain(..i);
                arc.insert(0, hit);
                if turn > 0.0 {
                    arc.reverse();
                }
                return (hit, arc);
            }
        }
        if turn > 0.0 {
            arc.reverse();
        }
    }
    (center, arc)
}

/// Collapse a terminal straight run to its swept interval when the bend is one
/// endpoint. Keep the bend attached: a run spanning both sides cannot be
/// replaced by a single leg without moving the join.
fn simplify_terminal_run(points: &mut Vec<Pos2>) {
    let n = points.len();
    if n < 3 {
        return;
    }
    let end = points[n - 1];
    let axis = (points[n - 2] - end).normalized();
    let normal = vec2(-axis.y, axis.x);
    let mut start = n - 2;
    while start > 0 && (points[start - 1] - end).dot(normal).abs() <= 1e-4 {
        start -= 1;
    }
    if start == n - 2 {
        return;
    }
    let bend = points[start];
    let mut tip = end;
    for &p in &points[start + 1..] {
        if p.distance_sq(bend) > tip.distance_sq(bend) {
            tip = p;
        }
    }
    if points[start + 1..].iter().all(|&p| point_segment_distance_sq(p, bend, tip) <= 1e-8) {
        points.truncate(start + 1);
        points.push(tip);
    }
}

/// Build constant-width band geometry (mesh, continuous exterior outline, and genuine hole if any)
/// for an open or closed polyline of half-width `r`.
fn build_stroke_band(points: &[Pos2], r: f32, closed: bool, fill: Color32) -> StrokeBand {
    // A sample on a straight run must not shorten the leg available to a miter.
    // Keep the original samples for stripe allocation; simplify only the offset geometry.
    // A retrace along one axis sweeps exactly the interval between its extrema.
    // Normalize before constructing either cap or triangulating the band.
    if points.len() > 2 {
        let axis = (points[1] - points[0]).normalized();
        let along = |p: Pos2| (p - points[0]).dot(axis);
        let (mut lo, mut hi) = (points[0], points[1]);
        for &p in &points[2..] {
            if along(p) < along(lo) {
                lo = p;
            } else if along(p) > along(hi) {
                hi = p;
            }
        }
        if points.iter().all(|&p| point_segment_distance_sq(p, lo, hi) <= 1e-8) {
            return build_stroke_band(&[lo, hi], r, false, fill);
        }
    }
    let mut corners: Vec<Pos2>;
    let points = if closed {
        points
    } else {
        corners = Vec::with_capacity(points.len());
        for &point in points {
            if let &[.., a, b] = corners.as_slice()
                && (b - a).dot(point - b) > 0.0
                && point_segment_distance_sq(b, a, point) <= 1e-8
            {
                corners.pop();
            }
            corners.push(point);
        }
        simplify_terminal_run(&mut corners);
        corners.reverse();
        simplify_terminal_run(&mut corners);
        corners.reverse();
        corners.as_slice()
    };
    let n = points.len();
    let leg_count = n - 1;
    let legs: Vec<(Vec2, f32)> = (0..leg_count)
        .map(|i| {
            let delta = points[i + 1] - points[i];
            let len = delta.length();
            (if len > 1e-6 { delta / len } else { Vec2::X }, len)
        })
        .collect();

    // Build constant-width minus (-normal) and plus (+normal) offset chains.
    let mut minus = Vec::with_capacity(n * 3);
    let mut plus = Vec::with_capacity(n * 3);
    let mut minus_spans = Vec::with_capacity(n);
    let mut plus_spans = Vec::with_capacity(n);

    for i in 0..n {
        let m0 = minus.len();
        let p0 = plus.len();
        if closed {
            if i == n - 1 {
                // Closed loops reuse vertex 0's join; do not duplicate it in the ring.
                minus_spans.push(minus_spans[0]);
                plus_spans.push(plus_spans[0]);
                continue;
            }
            let prev = if i == 0 { leg_count - 1 } else { i - 1 };
            let next = i;
            push_join(&mut minus, &mut plus, points[i], legs[prev].0, legs[prev].1, legs[next].0, legs[next].1, r);
        } else if i == 0 {
            let n0 = vec2(-legs[0].0.y, legs[0].0.x);
            minus.push(points[0] - n0 * r);
            plus.push(points[0] + n0 * r);
        } else if i == n - 1 {
            let nl = vec2(-legs[leg_count - 1].0.y, legs[leg_count - 1].0.x);
            minus.push(points[n - 1] - nl * r);
            plus.push(points[n - 1] + nl * r);
        } else {
            push_join(&mut minus, &mut plus, points[i], legs[i - 1].0, legs[i - 1].1, legs[i].0, legs[i].1, r);
        }
        minus_spans.push((m0, minus.len() - 1));
        plus_spans.push((p0, plus.len() - 1));
    }

    trim_reversed_edges(&mut minus, &minus_spans, &legs);
    trim_reversed_edges(&mut plus, &plus_spans, &legs);
    let caps = if closed {
        None
    } else {
        trim_internal_bends(&mut minus, &minus_spans, points, -r);
        trim_internal_bends(&mut plus, &plus_spans, points, r);
        let end = stroke_cap(points, r, false, &mut minus, &mut plus);
        let start = stroke_cap(points, r, true, &mut minus, &mut plus);
        Some((end, start))
    };

    // Triangulate the fill cleanly: one quad per constant-width leg, round join fans on outer corners,
    // and semicircular cap fans at open ends.
    let mut mesh = Mesh::default();
    let minus_base = 0u32;
    for &pt in &minus {
        mesh.colored_vertex(pt, fill);
    }
    let plus_base = mesh.vertices.len() as u32;
    for &pt in &plus {
        mesh.colored_vertex(pt, fill);
    }

    let add_fan = |mesh: &mut Mesh, center: Pos2, ring: &[Pos2]| {
        if ring.len() < 2 {
            return;
        }
        let hub = mesh.vertices.len() as u32;
        mesh.colored_vertex(center, fill);
        let first = mesh.vertices.len() as u32;
        for &pt in ring {
            mesh.colored_vertex(pt, fill);
        }
        for i in 0..(ring.len() as u32 - 1) {
            mesh.add_triangle(hub, first + i, first + i + 1);
        }
    };

    // For each leg i -> i+1, connect the exit of vertex i to the entry of vertex i+1.
    for i in 0..leg_count {
        let m_start = minus_base + minus_spans[i].1 as u32;
        let m_end = minus_base + minus_spans[i + 1].0 as u32;
        let p_start = plus_base + plus_spans[i].1 as u32;
        let p_end = plus_base + plus_spans[i + 1].0 as u32;
        mesh.add_triangle(m_start, m_end, p_end);
        mesh.add_triangle(m_start, p_end, p_start);
    }

    // Fill every round outer join fan from its inner join pivot.
    let join_vertices = if closed { 0..leg_count } else { 1..(n - 1) };
    for i in join_vertices {
        let (m0, m1) = minus_spans[i];
        let (p0, p1) = plus_spans[i];
        if m1 > m0 {
            let hub = plus_base + p0 as u32;
            for k in m0..m1 {
                mesh.add_triangle(hub, minus_base + k as u32, minus_base + (k + 1) as u32);
            }
        } else if p1 > p0 {
            let hub = minus_base + m0 as u32;
            for k in p0..p1 {
                mesh.add_triangle(hub, plus_base + k as u32, plus_base + (k + 1) as u32);
            }
        }
    }

    if let Some(((end, end_cap_arc), (start, start_cap_arc))) = caps {
        add_fan(&mut mesh, end, &end_cap_arc);
        add_fan(&mut mesh, start, &start_cap_arc);
        let mut outer = minus;
        outer.extend_from_slice(&end_cap_arc[1..end_cap_arc.len() - 1]);
        outer.extend(plus.into_iter().rev());
        outer.extend_from_slice(&start_cap_arc[1..start_cap_arc.len() - 1]);
        outer.dedup();
        StrokeBand { mesh, outer, holes: Vec::new() }
    } else {
        let loop_pts = &points[..leg_count];
        let loop_area2 = ring_signed_area2(loop_pts);
        // In screen space (+y down), positive signed area is clockwise, so -normal points outward and
        // +normal points inward; negative signed area reverses that.
        let pick_minus_outer =
            if loop_area2.abs() > 1e-6 { loop_area2 > 0.0 } else { Rect::from_points(&minus).area() >= Rect::from_points(&plus).area() };
        let (outer, mut inner, inner_spans) = if pick_minus_outer { (minus, plus, &plus_spans) } else { (plus, minus, &minus_spans) };
        let holes = if is_valid_inner_hole(&inner, inner_spans, &legs, loop_pts, r, loop_area2) {
            inner.dedup();
            if inner.first() == inner.last() {
                inner.pop();
            }
            vec![inner]
        } else {
            // A failed local join says nothing about the rest of the opening.
            let remaining = offset_loops(loop_pts, r);
            mesh = contour_mesh(&outer, &remaining, fill);
            remaining
        };
        StrokeBand { mesh, outer, holes }
    }
}

/// Collect clipped diagonal hatch strokes for a circle or annulus `(center, radius, inner_radius)`.
/// Strictly bounded by [`MAX_HATCH_STROKES_PER_PRIMITIVE`].
pub fn circle_hatch_strokes(center: Pos2, radius: f32, inner_radius: f32, clip: Rect, mut emit: impl FnMut([Pos2; 2])) -> usize {
    if !clip.is_positive() || !center.is_finite() || !radius.is_finite() || radius <= 0.0 {
        return 0;
    }
    let bounds = Rect::from_center_size(center, Vec2::splat(radius * 2.0)).intersect(clip);
    if !bounds.is_positive() {
        return 0;
    }
    let d_min = bounds.left() + bounds.top();
    let d_max = bounds.right() + bounds.bottom();
    let span = (d_max - d_min).max(0.0);
    // An annulus can split each diagonal into 2 strokes, so reserve space to stay strictly <= cap.
    let max_lines = if inner_radius > 0.0 { MAX_HATCH_STROKES_PER_PRIMITIVE / 2 } else { MAX_HATCH_STROKES_PER_PRIMITIVE };
    let step = HATCH_SPACING.max(span / max_lines as f32);
    let first = (d_min / step).floor() * step;
    let count = (((d_max - first) / step).ceil() as usize + 1).min(max_lines);
    let inner = inner_radius.clamp(0.0, (radius - 0.5).max(0.0));
    let mut emitted = 0;

    let mut try_diag = |d: f32, emitted: &mut usize| {
        if *emitted >= MAX_HATCH_STROKES_PER_PRIMITIVE {
            return;
        }
        let Some([p0, p1]) = diagonal_circle_chord(center, radius, d) else {
            return;
        };
        if inner > 0.0
            && let Some([h0, h1]) = diagonal_circle_chord(center, inner, d)
        {
            for seg in [[p0, h0], [h1, p1]] {
                if *emitted >= MAX_HATCH_STROKES_PER_PRIMITIVE {
                    break;
                }
                if seg[0].distance_sq(seg[1]) > 0.25
                    && let Some(clipped) = clip_segment_to_rect(seg[0], seg[1], clip)
                {
                    emit(clipped);
                    *emitted += 1;
                }
            }
        } else if let Some(clipped) = clip_segment_to_rect(p0, p1, clip) {
            emit(clipped);
            *emitted += 1;
        }
    };

    for i in 0..count {
        try_diag(first + i as f32 * step, &mut emitted);
    }
    if emitted == 0 {
        try_diag(center.x + center.y, &mut emitted);
    }
    emitted
}

/// Paint a click-to-commit hatched circle or annulus (via, circular pad, circle graphic, or hole).
/// When `inner_radius > 0.0` and `hole_bg` is `Some`, the inner opening is filled with `hole_bg`
/// and outlined cleanly.
pub fn hatched_circle(p: &Painter, center: Pos2, radius: f32, inner_radius: f32, color: Color32, hole_bg: Option<Color32>) {
    let clip = p.clip_rect();
    if !radius.is_finite() || radius <= 0.0 || !Rect::from_center_size(center, Vec2::splat(radius * 2.0 + 4.0)).intersects(clip) {
        return;
    }
    p.circle_filled(center, radius, color.gamma_multiply(HATCH_FILL_OPACITY));
    let hatch_stroke = Stroke::new(HATCH_STROKE_WIDTH, color);
    circle_hatch_strokes(center, radius, inner_radius, clip, |seg| {
        p.line_segment(seg, hatch_stroke);
    });
    p.circle_stroke(center, radius, Stroke::new(HATCH_OUTLINE_WIDTH, color));
    if inner_radius > 0.0 {
        let hole_r = inner_radius.clamp(0.5, (radius - 0.5).max(0.5));
        if let Some(bg) = hole_bg {
            p.circle_filled(center, hole_r, bg);
        }
        p.circle_stroke(center, hole_r, Stroke::new(0.8, color.gamma_multiply(0.8)));
    }
}

/// Most centerline samples [`hatched_ring`] takes over all its visible pieces.
const MAX_RING_SAMPLES: usize = 256;

/// Paint a click-to-commit hatched stroked circle (a ring of centerline `radius` and stroke
/// `width`, such as a full-circle board drawing under a move or paste preview). A wide ring that
/// lies wholly inside the clip is one annulus: a translucent fill, diagonal stripes between its
/// inner and outer edges and crisp outlines on both edges. A thin ring, or a ring the clip cuts,
/// is sampled only along its visible pieces (at most [`MAX_RING_SAMPLES`] samples in all) and
/// painted through [`hatched_stroke_paths`]. Returns the hatch strokes emitted, at most
/// [`MAX_HATCH_STROKES_PER_PRIMITIVE`]; a ring outside the clip emits none.
pub fn hatched_ring(p: &Painter, center: Pos2, radius: f32, width: f32, color: Color32) -> usize {
    use std::f32::consts::{PI, TAU};

    let clip = p.clip_rect();
    let width = width.max(1.0);
    let half = width * 0.5;
    if !clip.is_positive() || !center.is_finite() || !radius.is_finite() || radius <= 0.0 {
        return 0;
    }
    let outer = radius + half;
    if !Rect::from_center_size(center, Vec2::splat(outer * 2.0)).intersects(clip.expand(1.0)) {
        return 0;
    }
    // A clip wholly inside the inner edge sees none of the ring.
    let inner = radius - half;
    let farthest = [clip.left_top(), clip.right_top(), clip.left_bottom(), clip.right_bottom()]
        .into_iter()
        .map(|corner| corner.distance(center))
        .fold(0.0_f32, f32::max);
    if inner > 0.0 && farthest < inner - 1.0 {
        return 0;
    }
    let visible = clip.expand(half + THIN_TICK_HALF_LEN + 1.0);
    let wholly_visible = visible.contains_rect(Rect::from_center_size(center, Vec2::splat(radius * 2.0)));
    // The angular step keeps the chord within an eighth of a pixel of the circle.
    let sagitta_step = (2.0 * (1.0 - 0.125 / radius.max(1.0)).clamp(-1.0, 1.0).acos()).clamp(1e-4, PI / 4.0);
    let point = |angle: f32| center + Vec2::angled(angle) * radius;
    if wholly_visible && width >= THIN_LINE_THRESHOLD {
        let samples = ((TAU / sagitta_step).ceil() as usize).clamp(16, MAX_RING_SAMPLES);
        let fill = color.gamma_multiply(HATCH_FILL_OPACITY);
        let inner = inner.max(0.0);
        let mut mesh = Mesh::default();
        for i in 0..samples {
            let direction = Vec2::angled(TAU * i as f32 / samples as f32);
            mesh.colored_vertex(center + direction * outer, fill);
            mesh.colored_vertex(center + direction * inner, fill);
        }
        for i in 0..samples as u32 {
            let j = (i + 1) % samples as u32;
            mesh.add_triangle(2 * i, 2 * j, 2 * j + 1);
            mesh.add_triangle(2 * i, 2 * j + 1, 2 * i + 1);
        }
        p.add(Shape::mesh(mesh));
        let hatch_stroke = Stroke::new(HATCH_STROKE_WIDTH, color);
        let emitted = circle_hatch_strokes(center, outer, inner, clip, |seg| {
            p.line_segment(seg, hatch_stroke);
        });
        p.circle_stroke(center, outer, Stroke::new(HATCH_OUTLINE_WIDTH, color));
        if inner > 0.0 {
            p.circle_stroke(center, inner, Stroke::new(HATCH_OUTLINE_WIDTH, color));
        }
        return emitted;
    }
    // Cut the circle where its centerline crosses the expanded clip and keep the windows whose
    // middle is inside: at most 8 crossings, so at most 8 windows (1 when nothing crosses).
    let mut cuts: Vec<f32> = Vec::with_capacity(8);
    for x in [visible.left(), visible.right()] {
        let cosine = (x - center.x) / radius;
        if (-1.0..=1.0).contains(&cosine) {
            cuts.extend([cosine.acos(), -cosine.acos()]);
        }
    }
    for y in [visible.top(), visible.bottom()] {
        let sine = (y - center.y) / radius;
        if (-1.0..=1.0).contains(&sine) {
            cuts.extend([sine.asin(), PI - sine.asin()]);
        }
    }
    let mut cuts: Vec<f32> = cuts.into_iter().map(|angle| angle.rem_euclid(TAU)).collect();
    cuts.sort_by(f32::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let windows: Vec<[f32; 2]> = if cuts.is_empty() {
        if visible.contains(point(0.0)) { vec![[0.0, TAU]] } else { Vec::new() }
    } else {
        (0..cuts.len())
            .map(|i| [cuts[i], if i + 1 < cuts.len() { cuts[i + 1] } else { cuts[0] + TAU }])
            .filter(|&[a, b]| b - a > 1e-6 && visible.contains(point((a + b) * 0.5)))
            .collect()
    };
    if windows.is_empty() {
        return 0;
    }
    let length: f32 = windows.iter().map(|[a, b]| b - a).sum();
    let step = sagitta_step.max(length / (MAX_RING_SAMPLES - windows.len()) as f32);
    let mut budget = MAX_RING_SAMPLES - windows.len();
    let paths: Vec<Vec<Pos2>> = windows
        .iter()
        .enumerate()
        .map(|(index, &[a, b])| {
            let reserve = windows.len() - index - 1;
            let pieces = (((b - a) / step).ceil() as usize).clamp(1, (budget - reserve).max(1));
            budget = budget.saturating_sub(pieces);
            (0..=pieces).map(|i| point(a + (b - a) * i as f32 / pieces as f32)).collect()
        })
        .collect();
    hatched_stroke_paths(p, &paths, width, color)
}

// An artwork offset may return disjoint islands as well as holes inside the largest loop.
fn contour_bounds(points: &[Pos2], loops: &[Vec<Pos2>]) -> Rect {
    loops.iter().fold(Rect::from_points(points), |bounds, ring| bounds.union(Rect::from_points(ring)))
}

/// Collect clipped 45° diagonal hatch strokes filling the contours by the even-odd rule.
/// Strictly bounded by [`MAX_HATCH_STROKES_PER_PRIMITIVE`].
pub fn polygon_hatch_strokes(points: &[Pos2], holes: &[Vec<Pos2>], clip: Rect, emit: impl FnMut([Pos2; 2])) -> usize {
    polygon_hatches_with_budget(points, holes, clip, MAX_HATCH_STROKES_PER_PRIMITIVE, emit)
}

fn polygon_hatches_with_budget(points: &[Pos2], holes: &[Vec<Pos2>], clip: Rect, budget: usize, emit: impl FnMut([Pos2; 2])) -> usize {
    if points.len() < 3 || budget == 0 || !clip.is_positive() {
        return 0;
    }
    let bounds = contour_bounds(points, holes).intersect(clip);
    if !bounds.is_positive() {
        return 0;
    }
    let edges = std::iter::once(points)
        .chain(holes.iter().map(Vec::as_slice))
        .flat_map(|ring| ring.iter().copied().zip(ring.iter().copied().cycle().skip(1)).take(ring.len()));
    boundary_hatches(edges, bounds, clip, budget, emit)
}

fn boundary_hatches(
    edges: impl Iterator<Item = (Pos2, Pos2)> + Clone,
    bounds: Rect,
    clip: Rect,
    budget: usize,
    mut emit: impl FnMut([Pos2; 2]),
) -> usize {
    let d_min = bounds.left() + bounds.top();
    let d_max = bounds.right() + bounds.bottom();
    let span = (d_max - d_min).max(0.0);
    let step = HATCH_SPACING.max(span / MAX_HATCH_STROKES_PER_PRIMITIVE as f32);
    let first = (d_min / step).floor() * step;
    let count = (((d_max - first) / step).ceil() as usize + 1).min(MAX_HATCH_STROKES_PER_PRIMITIVE);
    let mut intersections = Vec::new();
    let mut scan = |diagonal: f32, visit: &mut dyn FnMut([Pos2; 2])| {
        let mut total = 0;
        intersections.clear();
        for (a, b) in edges.clone() {
            let (start, end) = (a.x + a.y, b.x + b.y);
            if (start <= diagonal && end > diagonal) || (end <= diagonal && start > diagonal) {
                intersections.push(a.x + (diagonal - start) * (b.x - a.x) / (end - start));
            }
        }
        intersections.sort_by(f32::total_cmp);
        for pair in intersections.as_chunks::<2>().0 {
            let a = pos2(pair[0], diagonal - pair[0]);
            let b = pos2(pair[1], diagonal - pair[1]);
            if let Some(clipped) = clip_segment_to_rect(a, b, clip)
                && clipped[0] != clipped[1]
            {
                visit(clipped);
                total += 1;
            }
        }
        total
    };
    let mut visit_all = |visit: &mut dyn FnMut([Pos2; 2])| {
        let mut total = 0;
        for i in 0..count {
            total += scan(first + i as f32 * step, visit);
        }
        if total == 0 {
            let center = bounds.center();
            total = scan(center.x + center.y, visit);
            // The box center can lie on a diagonal edge. Cross a visible nonparallel
            // boundary instead; scan verifies a positive-length interior interval.
            if total == 0
                && let Some(d) = edges.clone().filter_map(|(a, b)| clip_segment_to_rect(a, b, clip)).find_map(|[a, b]| {
                    let (lo, hi) = (a.x + a.y, b.x + b.y);
                    (lo != hi).then_some((lo + hi) * 0.5)
                })
            {
                total = scan(d, visit);
            }
        }
        total
    };
    // Cache only what can be drawn. If split diagonals overflow, rescan and take one
    // interval per bin, rotating within bins to avoid always picking one side of a hole.
    let mut cached = Vec::new();
    let total = visit_all(&mut |seg| {
        if cached.len() < budget {
            cached.push(seg);
        }
    });
    if total <= budget {
        cached.into_iter().for_each(emit);
        return total;
    }
    let mut index = 0;
    let mut bin = 0;
    visit_all(&mut |seg| {
        if bin < budget {
            let start = bin * total / budget;
            let end = (bin + 1) * total / budget;
            if index == start + bin % (end - start) {
                emit(seg);
                bin += 1;
            }
        }
        index += 1;
    });
    bin
}

/// Paint a click-to-commit hatched convex polygon with translucent fill, clipped 45° hatch lines,
/// and a crisp perimeter outline.
pub fn hatched_convex_polygon(p: &Painter, points: &[Pos2], color: Color32) {
    if points.len() < 3 {
        return;
    }
    let clip = p.clip_rect();
    if !Rect::from_points(points).intersects(clip.expand(2.0)) {
        return;
    }
    p.add(Shape::convex_polygon(points.to_vec(), color.gamma_multiply(HATCH_FILL_OPACITY), Stroke::NONE));
    let hatch_stroke = Stroke::new(HATCH_STROKE_WIDTH, color);
    polygon_hatch_strokes(points, &[], clip, |seg| {
        p.line_segment(seg, hatch_stroke);
    });
    p.add(Shape::closed_line(points.to_vec(), Stroke::new(HATCH_OUTLINE_WIDTH, color)));
}

/// Paint a click-to-commit hatched general polygon (optionally with holes and/or a precomputed
/// triangulation for concave fill). When `triangles` is `None`, only the clipped diagonal hatch
/// lines and crisp perimeter outline are drawn (safe for arbitrary concave polygons).
pub fn hatched_polygon(p: &Painter, points: &[Pos2], holes: &[Vec<Pos2>], triangles: Option<&[[u32; 3]]>, color: Color32) {
    hatched_polygon_with_stroke(p, points, holes, triangles, Stroke::new(HATCH_OUTLINE_WIDTH, color));
}

/// Hatch the union of a solid silkscreen polygon and its round physical stroke.
/// A full-width opaque outline would obscure stripes on narrow artwork.
pub fn hatched_artwork(p: &Painter, points: &[Pos2], triangles: &[[u32; 3]], width: f32, color: Color32) {
    let outline = Stroke::new(HATCH_OUTLINE_WIDTH, color);
    if width > 0.0 && points.len() >= 3 {
        let mut ring = points.to_vec();
        ring.dedup();
        if ring.first() == ring.last() {
            ring.pop();
        }
        // A stroke that seals a narrow mouth can leave an enclosed cavity.
        let mut loops = if ring.len() >= 3 { offset_loops(&ring, -width * 0.5) } else { Vec::new() };
        let area = |i: usize| ring_signed_area2(&loops[i]).abs();
        if let Some(index) = (0..loops.len()).max_by(|&a, &b| area(a).total_cmp(&area(b))) {
            let outer = loops.swap_remove(index);
            p.add(Shape::mesh(contour_mesh(&outer, &loops, color.gamma_multiply(HATCH_FILL_OPACITY))));
            hatched_polygon_with_stroke(p, &outer, &loops, None, outline);
            return;
        }
    }
    hatched_polygon_with_stroke(p, points, &[], Some(triangles), outline);
}

/// Hatch the interior once while keeping the projected perimeter stroke.
pub fn hatched_polygon_with_stroke(p: &Painter, points: &[Pos2], holes: &[Vec<Pos2>], triangles: Option<&[[u32; 3]]>, outline: Stroke) {
    let color = outline.color;
    if points.len() < 3 {
        return;
    }
    let clip = p.clip_rect();
    if !contour_bounds(points, holes).intersects(clip.expand(2.0 + outline.width * 0.5)) {
        return;
    }
    if let Some(triangles) = triangles
        && !triangles.is_empty()
    {
        let fill = color.gamma_multiply(HATCH_FILL_OPACITY);
        let mut mesh = Mesh::default();
        for &pt in points {
            mesh.colored_vertex(pt, fill);
        }
        mesh.indices.extend(triangles.iter().flatten().copied());
        p.add(Shape::mesh(mesh));
    }
    let hatch_stroke = Stroke::new(HATCH_STROKE_WIDTH, color);
    polygon_hatch_strokes(points, holes, clip, |seg| {
        p.line_segment(seg, hatch_stroke);
    });
    if outline.width > 0.0 {
        p.add(Shape::closed_line(points.to_vec(), outline));
        for hole in holes {
            if hole.len() >= 3 {
                p.add(Shape::closed_line(hole.clone(), outline));
            }
        }
    }
}

/// Paint a click-to-commit hatched mesh (e.g., a polygon pad with cutouts), computing its boundary
/// loops for hatch scanlines and outline strokes while keeping work strictly bounded.
pub fn hatched_mesh(p: &Painter, points: &[Pos2], triangles: &[[u32; 3]], color: Color32) {
    if points.is_empty() || triangles.is_empty() {
        return;
    }
    let clip = p.clip_rect();
    let bounds = Rect::from_points(points).intersect(clip);
    if !bounds.is_positive() {
        return;
    }
    let fill = color.gamma_multiply(HATCH_FILL_OPACITY);
    let mut mesh = Mesh::default();
    for &pt in points {
        mesh.colored_vertex(pt, fill);
    }
    mesh.indices.extend(triangles.iter().flatten().copied());
    p.add(Shape::mesh(mesh));

    // Extract undirected boundary edges (edges belonging to exactly one triangle).
    let mut boundary = std::collections::BTreeSet::new();
    for &[a, b, c] in triangles {
        for (from, to) in [(a, b), (b, c), (c, a)] {
            let key = (from.min(to) as usize, from.max(to) as usize);
            if !boundary.insert(key) {
                boundary.remove(&key);
            }
        }
    }
    let edges = boundary.iter().map(|&(i, j)| (points[i], points[j]));
    let hatch_stroke = Stroke::new(HATCH_STROKE_WIDTH, color);
    boundary_hatches(edges.clone(), bounds, clip, MAX_HATCH_STROKES_PER_PRIMITIVE, |seg| {
        p.line_segment(seg, hatch_stroke);
    });
    let outline = Stroke::new(HATCH_OUTLINE_WIDTH, color);
    for (a, b) in edges {
        if let Some(clipped) = clip_segment_to_rect(a, b, clip.expand(HATCH_OUTLINE_WIDTH)) {
            p.line_segment(clipped, outline);
        }
    }
}

/// Paint a click-to-commit hatched axis-aligned rectangle (e.g., sheet symbol, rectangle preview).
pub fn hatched_rect(p: &Painter, rect: Rect, color: Color32, fill: bool) {
    if !rect.is_positive() {
        return;
    }
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    if fill {
        hatched_convex_polygon(p, &corners, color);
    } else {
        hatched_polygon(p, &corners, &[], None, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offscreen_primitives_emit_zero_hatch_strokes() {
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 300.0));
        assert_eq!(segment_hatch_strokes(pos2(500.0, 0.0), pos2(900.0, 0.0), 10.0, clip, 128, |_| {}), 0);
        assert_eq!(segment_hatch_strokes(pos2(500.0, 0.0), pos2(900.0, 0.0), 1.5, clip, 128, |_| {}), 0);
        assert_eq!(circle_hatch_strokes(pos2(600.0, 100.0), 20.0, 5.0, clip, |_| {}), 0);
        let poly = [pos2(500.0, 500.0), pos2(700.0, 500.0), pos2(700.0, 700.0), pos2(500.0, 700.0)];
        assert_eq!(polygon_hatch_strokes(&poly, &[], clip, |_| {}), 0);
    }

    #[test]
    fn huge_primitives_stay_strictly_bounded_by_max_hatch_strokes() {
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(4000.0, 3000.0));

        let mut wide_seg = 0;
        segment_hatch_strokes(pos2(-100_000.0, 1500.0), pos2(100_000.0, 1500.0), 800.0, clip, MAX_HATCH_STROKES_PER_PRIMITIVE, |[a, b]| {
            assert!(clip.expand(0.01).contains(a) && clip.expand(0.01).contains(b));
            wide_seg += 1;
        });
        assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&wide_seg));

        let mut thin_seg = 0;
        segment_hatch_strokes(pos2(-100_000.0, 1500.0), pos2(100_000.0, 1500.0), 1.5, clip, MAX_HATCH_STROKES_PER_PRIMITIVE, |_| {
            thin_seg += 1;
        });
        assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&thin_seg));

        let mut circle = 0;
        circle_hatch_strokes(pos2(2000.0, 1500.0), 5000.0, 1000.0, clip, |[a, b]| {
            assert!(clip.expand(0.01).contains(a) && clip.expand(0.01).contains(b));
            circle += 1;
        });
        assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&circle));

        let huge_poly = [pos2(-50_000.0, -50_000.0), pos2(50_000.0, -50_000.0), pos2(50_000.0, 50_000.0), pos2(-50_000.0, 50_000.0)];
        let mut poly_count = 0;
        polygon_hatch_strokes(&huge_poly, &[], clip, |[a, b]| {
            assert!(clip.expand(0.01).contains(a) && clip.expand(0.01).contains(b));
            poly_count += 1;
        });
        assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&poly_count));
    }

    #[test]
    fn split_diagonals_reach_all_three_arms_of_a_large_c() {
        let clip = Rect::from_min_max(Pos2::ZERO, pos2(1024.0, 1024.0));
        let points = [
            Pos2::ZERO,
            pos2(1024.0, 0.0),
            pos2(1024.0, 64.0),
            pos2(64.0, 64.0),
            pos2(64.0, 960.0),
            pos2(1024.0, 960.0),
            pos2(1024.0, 1024.0),
            pos2(0.0, 1024.0),
        ];
        let check = |strokes: Vec<Pos2>| {
            assert!(strokes.len() <= MAX_HATCH_STROKES_PER_PRIMITIVE);
            assert!(strokes.iter().any(|p| p.x > 800.0 && p.y < 64.0));
            assert!(strokes.iter().any(|p| p.x < 64.0 && (400.0..600.0).contains(&p.y)));
            assert!(strokes.iter().any(|p| p.x > 800.0 && p.y > 960.0));
        };
        let mut strokes = Vec::new();
        polygon_hatch_strokes(&points, &[], clip, |[a, b]| strokes.push(a.lerp(b, 0.5)));
        check(strokes);

        let faces = [[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 7], [4, 5, 6], [4, 6, 7]];
        let mut output = egui::Context::default().run_ui(Default::default(), |ui| {
            hatched_mesh(&ui.painter().with_clip_rect(clip), &points, &faces, Color32::RED);
        });
        output.textures_delta.clear();
        let mut strokes = Vec::new();
        for shape in output.shapes {
            if let Shape::LineSegment { points: [a, b], .. } = shape.shape
                && a.x != b.x
                && a.y != b.y
            {
                strokes.push(a.lerp(b, 0.5));
            }
        }
        check(strokes);
    }

    #[test]
    fn clipped_wide_ring_hatches_both_ends_of_both_visible_sides() {
        let clip = Rect::from_min_max(Pos2::ZERO, pos2(1600.0, 900.0));
        let mut output = egui::Context::default().run_ui(Default::default(), |ui| {
            hatched_ring(&ui.painter().with_clip_rect(clip), clip.center(), 700.0, 12.0, Color32::RED);
        });
        output.textures_delta.clear();
        let mut ends = [[false; 2]; 2];
        let mut count = 0;
        for shape in output.shapes {
            if let Shape::LineSegment { points: [a, b], .. } = shape.shape {
                count += 1;
                let mid = a.lerp(b, 0.5);
                let side = usize::from(mid.x > clip.center().x);
                ends[side][0] |= mid.y < 120.0;
                ends[side][1] |= mid.y > 780.0;
            }
        }
        assert_eq!(ends, [[true; 2]; 2]);
        assert!(count <= MAX_HATCH_STROKES_PER_PRIMITIVE);
    }

    #[test]
    fn fallback_crosses_a_triangle_whose_box_center_is_on_the_hypotenuse() {
        let points = [pos2(0.5, 0.5), pos2(2.5, 0.5), pos2(0.5, 2.5)];
        let mut strokes = Vec::new();
        polygon_hatch_strokes(&points, &[], Rect::from_points(&points), |s| strokes.push(s));
        assert_eq!(strokes.len(), 1);
        let [a, b] = strokes[0];
        let mid = a.lerp(b, 0.5);
        assert!(a != b && mid.x > 0.5 && mid.y > 0.5 && mid.x + mid.y < 3.0);
    }

    #[test]
    fn wide_polyline_has_one_strip_and_only_exterior_outlines() {
        let ctx = egui::Context::default();
        let points = [pos2(20., 50.), pos2(50., 50.), pos2(80., 50.), pos2(80., 80.), pos2(20., 80.)];
        for closed in [false, true] {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                hatched_polyline(ui.painter(), if closed { &points } else { &points[..3] }, closed, 10., Color32::WHITE);
            });
            output.textures_delta.clear();
            let count = |test: fn(&Shape) -> bool| output.shapes.iter().filter(|s| test(&s.shape)).count();
            assert_eq!(count(|s| matches!(s, Shape::Mesh(_))), 1);
            assert_eq!(count(|s| matches!(s, Shape::Path(path) if path.closed)), if closed { 2 } else { 1 });
            assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&count(|s| matches!(s, Shape::LineSegment { .. }))));
        }
    }

    #[test]
    fn wide_polyline_join_preserves_constant_stroke_width_and_contains_hatches() {
        let ctx = egui::Context::default();
        let clip = Rect::from_min_max(Pos2::ZERO, pos2(300.0, 300.0));
        // Both turn directions of a 90° L-bend with width 20 (half-width 10).
        let right_turn = [pos2(20.0, 50.0), pos2(80.0, 50.0), pos2(80.0, 110.0)];
        let left_turn = [pos2(20.0, 150.0), pos2(80.0, 150.0), pos2(80.0, 90.0)];
        let short = [right_turn[0], right_turn[1], pos2(80.0, 55.0)];
        let short_edges = [pos2(20.0, 40.0), pos2(80.0, 40.0), pos2(90.0, 50.0), pos2(90.0, 55.0), pos2(20.0, 60.0)];
        let sampled = [short[0], short[1], short[2], right_turn[2]];
        let dogleg = [short[0], short[1], short[2], pos2(140.0, 55.0)];
        let dogleg_edges = [pos2(20.0, 40.0), pos2(20.0, 60.0), pos2(80.0, 40.0), pos2(140.0, 45.0), pos2(140.0, 65.0)];
        let right_edges = [pos2(20.0, 40.0), pos2(80.0, 40.0), pos2(90.0, 50.0), pos2(90.0, 110.0), pos2(70.0, 60.0)];
        for (pts, probe_outer, expected_edges) in [
            (&short[..], pos2(50.0, 59.0), short_edges),
            (&[short[2], short[1], short[0]], pos2(50.0, 59.0), short_edges),
            (&sampled, pos2(50.0, 59.0), right_edges),
            (&dogleg, pos2(50.0, 59.0), dogleg_edges),
            (&[dogleg[3], dogleg[2], dogleg[1], dogleg[0]], pos2(50.0, 59.0), dogleg_edges),
            (&right_turn, pos2(75.0, 41.0), right_edges),
            (&left_turn, pos2(75.0, 159.0), [pos2(20.0, 160.0), pos2(80.0, 160.0), pos2(90.0, 150.0), pos2(90.0, 90.0), pos2(70.0, 140.0)]),
        ] {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                hatched_polyline(&ui.painter().with_clip_rect(clip), pts, false, 20.0, Color32::WHITE);
            });
            output.textures_delta.clear();
            let meshes = output.shapes.iter().filter(|s| matches!(s.shape, Shape::Mesh(_))).count();
            let outlines: Vec<&Vec<Pos2>> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Path(path) if path.closed => Some(&path.points),
                    _ => None,
                })
                .collect();
            assert_eq!(meshes, 1);
            assert_eq!(outlines.len(), 1);
            let outer = outlines[0];
            for expected in expected_edges {
                assert!(outer.iter().any(|p| p.distance(expected) < 1e-2), "outline missing constant-width corner/edge point {expected:?}");
            }
            assert!(point_in_ring(probe_outer, outer), "outer edge tapered inward and excluded {probe_outer:?}");
            if pts.len() == 4 {
                for y in [40.0, 60.0] {
                    assert!(outer.windows(2).any(|w| {
                        (w[0].y - y).abs() < 1e-3 && (w[1].y - y).abs() < 1e-3 && w[0].x.min(w[1].x) <= 20.0 && w[0].x.max(w[1].x) >= 70.0
                    }));
                }
            }
            let mut hatches = 0;
            for shape in &output.shapes {
                if let Shape::LineSegment { points: [a, b], .. } = shape.shape {
                    hatches += 1;
                    for pt in [a, b, a.lerp(b, 0.5)] {
                        let dist = pts.windows(2).map(|w| point_segment_distance_sq(pt, w[0], w[1])).fold(f32::INFINITY, f32::min).sqrt();
                        assert!(dist <= 10.05, "hatch point {pt:?} extends beyond constant-width band (dist={dist})");
                        // Endpoints on the semicircular cap can lie at most one chord sagitta (~0.2 px) outside the polygonal arc.
                        assert!(
                            point_in_ring(pt, outer) || point_loop_distance_sq(pt, outer).sqrt() <= 0.3,
                            "hatch point {pt:?} outside exterior outline"
                        );
                    }
                }
            }
            assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&hatches));
        }
    }

    #[test]
    fn retraced_band_has_only_the_two_exterior_caps() {
        let (a, b, c) = (pos2(20., 50.), pos2(80., 50.), pos2(40., 50.));
        let straight = build_stroke_band(&[a, b], 10., false, Color32::WHITE);
        assert!(straight.outer.contains(&pos2(10., 50.)) && straight.outer.contains(&pos2(90., 50.)));
        for path in [vec![a, b, c], vec![a, c, b, a], vec![c, b, a, c]] {
            let band = build_stroke_band(&path, 10., false, Color32::WHITE);
            assert_eq!(band.outer, straight.outer);
            assert_eq!(band.mesh.vertices, straight.mesh.vertices);
            assert_eq!(band.mesh.indices, straight.mesh.indices);
        }
    }

    #[test]
    fn retraced_terminal_runs_match_the_bent_band_in_both_directions() {
        let (a, b, c, d) = (pos2(20., 10.), pos2(20., 50.), pos2(80., 50.), pos2(50., 50.));
        for mut path in [vec![a, b, c, d], vec![a, b, c, d, pos2(70., 50.), b], vec![pos2(20., 30.), a, b, c, d]] {
            for expected in [[a, b, c], [c, b, a]] {
                let bent = build_stroke_band(&expected, 10., false, Color32::WHITE);
                let band = build_stroke_band(&path, 10., false, Color32::WHITE);
                assert_eq!(band.outer, bent.outer);
                assert_eq!(band.mesh.vertices, bent.mesh.vertices);
                assert_eq!(band.mesh.indices, bent.mesh.indices);
                path.reverse();
            }
        }
    }

    #[test]
    fn thick_filled_artwork_keeps_visible_stripes_across_the_stroke() {
        let points = [pos2(20., 40.), pos2(100., 40.), pos2(100., 48.), pos2(20., 48.)];
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            hatched_artwork(ui.painter(), &points, &[[0, 1, 2], [0, 2, 3]], 20., Color32::WHITE);
        });
        out.textures_delta.clear();
        let mut crossing = false;
        for s in out.shapes {
            match s.shape {
                Shape::LineSegment { points: [a, b], stroke } => {
                    assert_eq!(stroke.width, HATCH_STROKE_WIDTH);
                    crossing |= a.y.min(b.y) < 31. && a.y.max(b.y) > 57.;
                }
                Shape::Path(path) => {
                    assert!(path.closed && path.stroke.width == HATCH_OUTLINE_WIDTH);
                    assert_eq!(Rect::from_points(&path.points), Rect::from_points(&points).expand(10.));
                }
                Shape::Mesh(mesh) => assert!(mesh.vertices.iter().all(|v| v.color.a() < 255)),
                Shape::Noop => (),
                _ => panic!("unexpected overlay on hatched artwork"),
            }
        }
        assert!(crossing);
    }

    #[test]
    fn split_artwork_hatches_an_island_outside_the_largest_contour() {
        let largest = [pos2(10., 10.), pos2(110., 10.), pos2(110., 110.), pos2(10., 110.)];
        let island = vec![pos2(200., 100.), pos2(240., 100.), pos2(240., 140.), pos2(200., 140.)];
        let bounds = Rect::from_points(&island);
        let ctx = egui::Context::default();
        for clip in [bounds.expand(5.), bounds.union(Rect::from_points(&largest))] {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                hatched_polygon(&ui.painter().with_clip_rect(clip), &largest, std::slice::from_ref(&island), None, Color32::WHITE);
            });
            out.textures_delta.clear();
            let mut stripes = 0;
            let mut on_island = false;
            for shape in out.shapes {
                if let Shape::LineSegment { points: [a, b], .. } = shape.shape {
                    stripes += 1;
                    on_island |= bounds.contains(a + (b - a) * 0.5);
                }
            }
            assert!(on_island);
            assert!(stripes <= MAX_HATCH_STROKES_PER_PRIMITIVE);
        }
    }

    #[test]
    fn filled_artwork_keeps_the_cavity_when_the_stroke_seals_its_mouth() {
        for (half_gap, outlines) in [(8., 2), (15., 1)] {
            let points = [
                pos2(0., 0.),
                pos2(100., 0.),
                pos2(100., 50. - half_gap),
                pos2(80., 50. - half_gap),
                pos2(80., 20.),
                pos2(20., 20.),
                pos2(20., 80.),
                pos2(80., 80.),
                pos2(80., 50. + half_gap),
                pos2(100., 50. + half_gap),
                pos2(100., 100.),
                pos2(0., 100.),
            ];
            let ctx = egui::Context::default();
            let mut out = ctx.run_ui(Default::default(), |ui| {
                hatched_artwork(ui.painter(), &points, &[], 24., Color32::WHITE);
            });
            out.textures_delta.clear();
            let center = pos2(50., 50.);
            let (mut paths, mut stripes, mut meshes) = (0, 0, 0);
            for s in out.shapes {
                match s.shape {
                    Shape::Mesh(mesh) => {
                        meshes += 1;
                        for triangle in mesh.indices.as_chunks::<3>().0 {
                            let vertices = triangle.map(|i| mesh.vertices[i as usize].pos);
                            assert!(!Rect::from_points(&vertices).contains(center));
                        }
                    }
                    Shape::LineSegment { points: [a, b], .. } => {
                        stripes += 1;
                        assert!(point_segment_distance_sq(center, a, b) > 16_f32.powi(2));
                    }
                    Shape::Path(path) if path.closed => paths += 1,
                    _ => (),
                }
            }
            assert_eq!((meshes, paths), (1, outlines));
            assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&stripes));
        }
    }

    #[test]
    fn collapsed_tab_preserves_the_opening_in_both_windings() {
        let mut points = [
            pos2(20., 40.),
            pos2(60., 40.),
            pos2(60., 36.),
            pos2(64., 36.),
            pos2(64., 40.),
            pos2(120., 40.),
            pos2(120., 140.),
            pos2(20., 140.),
            pos2(20., 40.),
        ];
        for _ in 0..2 {
            let band = build_stroke_band(&points, 10., true, Color32::WHITE);
            let center = pos2(70., 92.);
            assert_eq!(band.holes.len(), 1);
            assert!(point_in_ring(center, &band.holes[0]));
            assert!(!point_in_ring(pos2(62., 38.), &band.holes[0]));
            let count = polygon_hatch_strokes(&band.outer, &band.holes, Rect::from_points(&band.outer), |[a, b]| {
                assert!(point_segment_distance_sq(center, a, b) > 35_f32.powi(2));
            });
            assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&count));
            points.reverse();
        }
    }

    #[test]
    fn vanished_chamfer_keeps_the_rest_of_the_opening_clear() {
        let mut points = [pos2(0., 4.), pos2(4., 0.), pos2(100., 0.), pos2(100., 100.), pos2(0., 100.), pos2(0., 4.)];
        for _ in 0..2 {
            let band = build_stroke_band(&points, 10., true, Color32::WHITE);
            assert_eq!(band.holes.len(), 1);
            assert_eq!(band.holes[0].len(), 4);
            assert!(band.holes[0].contains(&pos2(10., 10.)));
            let center = pos2(50., 50.);
            assert!(point_in_ring(center, &band.holes[0]));
            let count = polygon_hatch_strokes(&band.outer, &band.holes, Rect::from_points(&band.outer), |[a, b]| {
                assert!(point_segment_distance_sq(center, a, b) >= 39.9_f32.powi(2));
            });
            assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&count));
            points.reverse();
        }
    }

    #[test]
    fn closed_wide_stroke_drops_collapsed_inner_contour_and_preserves_genuine_hole() {
        let ctx = egui::Context::default();
        let clip = Rect::from_min_max(Pos2::ZERO, pos2(200.0, 200.0));
        let center = pos2(100.0, 100.0);
        let circle =
            |radius: f32| -> Vec<Pos2> { (0..96).map(|i| center + Vec2::angled(std::f32::consts::TAU * i as f32 / 96.0) * radius).collect() };

        // Native unfilled circle with projected radius 4 and stroke width 12 (r = 6 > 4):
        // inward offset collapses past the center and must not become a false hole.
        let small_circle = circle(4.0);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            hatched_polyline(&ui.painter().with_clip_rect(clip), &small_circle, true, 12.0, Color32::WHITE);
        });
        output.textures_delta.clear();
        let outlines: Vec<&Vec<Pos2>> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Path(path) if path.closed => Some(&path.points),
                _ => None,
            })
            .collect();
        assert_eq!(outlines.len(), 1, "collapsed inner contour must not emit a false hole outline");
        assert!(outlines[0].iter().all(|p| (p.distance(center) - 10.0).abs() < 0.2));
        let mut hatches = 0;
        let mut covers_center = false;
        for shape in &output.shapes {
            if let Shape::LineSegment { points: [a, b], .. } = shape.shape {
                hatches += 1;
                if point_segment_distance_sq(center, a, b).sqrt() <= 3.5 {
                    covers_center = true;
                }
            }
        }
        assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&hatches));
        assert!(covers_center, "hatches must cover the center when the closed stroke covers it");

        // Collapsed thin rectangle (100x8 with width 12, r = 6 > 4): no false inner contour.
        let thin_rect = [pos2(50.0, 96.0), pos2(150.0, 96.0), pos2(150.0, 104.0), pos2(50.0, 104.0)];
        let mut output = ctx.run_ui(Default::default(), |ui| {
            hatched_polyline(&ui.painter().with_clip_rect(clip), &thin_rect, true, 12.0, Color32::WHITE);
        });
        output.textures_delta.clear();
        let rect_outlines = output.shapes.iter().filter(|s| matches!(&s.shape, Shape::Path(path) if path.closed)).count();
        assert_eq!(rect_outlines, 1);

        // Genuine hole: circle with projected radius 20 and stroke width 12 (inner radius 14 > 0).
        let wide_circle = circle(20.0);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            hatched_polyline(&ui.painter().with_clip_rect(clip), &wide_circle, true, 12.0, Color32::WHITE);
        });
        output.textures_delta.clear();
        let hole_outlines: Vec<&Vec<Pos2>> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Path(path) if path.closed => Some(&path.points),
                _ => None,
            })
            .collect();
        assert_eq!(hole_outlines.len(), 2, "genuine inner hole must be preserved");
        assert!(hole_outlines[0].iter().all(|p| (p.distance(center) - 26.0).abs() < 0.25));
        assert!(hole_outlines[1].iter().all(|p| (p.distance(center) - 14.0).abs() < 0.25));
        let mut ring_hatches = 0;
        for shape in &output.shapes {
            if let Shape::LineSegment { points: [a, b], .. } = shape.shape {
                ring_hatches += 1;
                let mid_dist = a.lerp(b, 0.5).distance(center);
                assert!(mid_dist >= 13.5, "hatch stroke must stay outside the genuine hole (dist={mid_dist})");
            }
        }
        assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&ring_hatches));
    }

    #[test]
    fn small_visible_primitives_always_emit_at_least_one_hatch_stroke() {
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 300.0));
        // Place a tiny 2x2 pad between 6 px diagonal grid lines.
        let tiny_poly = [pos2(1.0, 1.0), pos2(3.0, 1.0), pos2(3.0, 3.0), pos2(1.0, 3.0)];
        assert!(polygon_hatch_strokes(&tiny_poly, &[], clip, |_| {}) >= 1);
        assert!(circle_hatch_strokes(pos2(2.0, 2.0), 1.5, 0.0, clip, |_| {}) >= 1);
        assert!(segment_hatch_strokes(pos2(1.5, 1.5), pos2(2.5, 1.5), 5.0, clip, MAX_HATCH_STROKES_PER_PRIMITIVE, |_| {}) >= 1);
        assert!(segment_hatch_strokes(pos2(1.5, 1.5), pos2(2.5, 1.5), 1.5, clip, MAX_HATCH_STROKES_PER_PRIMITIVE, |_| {}) >= 1);
    }

    #[test]
    fn wide_diagonal_capsules_have_multiple_transverse_clipped_stripes() {
        let clip = Rect::from_min_max(pos2(120.0, 100.0), pos2(180.0, 200.0));
        for (a, b) in [(pos2(100.0, 200.0), pos2(200.0, 100.0)), (pos2(100.0, 100.0), pos2(200.0, 200.0))] {
            for width in [4.0, 12.0] {
                let count = segment_hatch_strokes(a, b, width, clip, MAX_HATCH_STROKES_PER_PRIMITIVE, |[u, v]| {
                    assert!(clip.expand(0.01).contains(u) && clip.expand(0.01).contains(v));
                    assert!((v - u).dot((b - a).normalized()).abs() < 0.01);
                });
                assert!((10..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&count));
            }
        }
    }

    #[test]
    fn dense_polyline_distributes_its_budget_over_the_visible_length() {
        let ctx = egui::Context::default();
        let ink = Color32::from_rgb(220, 80, 60);
        let pts: Vec<_> = (0..256).map(|i| pos2(10.0 + i as f32 * 4.0, 100.0)).collect();
        for width in [1.5, 10.0] {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                hatched_polyline(ui.painter(), &pts, false, width, ink);
            });
            output.textures_delta.clear();
            let mut bins = [0; 5];
            for shape in output.shapes {
                if let Shape::LineSegment { points: [a, b], stroke } = shape.shape
                    && stroke.color == ink
                {
                    let x = a.lerp(b, 0.5).x;
                    bins[((x - 10.0) / 204.0) as usize] += 1;
                }
            }
            assert!(bins.iter().sum::<usize>() <= MAX_HATCH_STROKES_PER_PRIMITIVE);
            assert!(bins.iter().all(|&n| n > 0), "width={width}: {bins:?}");
        }
    }

    #[test]
    fn long_polyline_stays_bounded_by_max_hatch_strokes() {
        let ctx = egui::Context::default();
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(1200.0, 800.0));
        let pts: Vec<Pos2> = (0..256).map(|i| pos2(10.0 + i as f32 * 4.0, if i % 2 == 0 { 100.0 } else { 700.0 })).collect();
        for width in [1.5_f32, 10.0_f32] {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let painter = ui.painter().with_clip_rect(clip);
                hatched_polyline(&painter, &pts, false, width, Color32::from_rgb(220, 80, 60));
            });
            output.textures_delta.clear();
            let line_segments = output.shapes.iter().filter(|shape| matches!(shape.shape, Shape::LineSegment { .. })).count();
            // Thin mode emits at most 255 centerline segments + 128 hatch ticks; wide mode emits at most 128 hatch strokes.
            let upper = if width < THIN_LINE_THRESHOLD { 255 + MAX_HATCH_STROKES_PER_PRIMITIVE } else { MAX_HATCH_STROKES_PER_PRIMITIVE };
            assert!(line_segments <= upper, "width={width} emitted {line_segments} line segments (upper={upper})");
        }
    }

    /// A finely sampled arc band is one hatched primitive: one outline, a shared stroke budget
    /// across its visible pieces, and nothing emitted for pieces outside the clip.
    #[test]
    fn stroke_paths_paint_one_band_per_piece_with_a_shared_bound() {
        let ctx = egui::Context::default();
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(1200.0, 800.0));
        let arc = |center: Pos2, radius: f32, from: f32, to: f32| -> Vec<Pos2> {
            (0..=256).map(|i| center + Vec2::angled(from + (to - from) * i as f32 / 256.0) * radius).collect()
        };
        let pieces =
            vec![arc(pos2(600.0, 400.0), 300.0, 0.0, 3.0), arc(pos2(600.0, 400.0), 380.0, 3.2, 6.0), arc(pos2(5000.0, 5000.0), 50.0, 0.0, 3.0)];
        let ink = Color32::from_rgb(220, 80, 60);
        for width in [1.5_f32, 40.0_f32] {
            let mut emitted = 0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                emitted = hatched_stroke_paths(&ui.painter().with_clip_rect(clip), &pieces, width, ink);
            });
            output.textures_delta.clear();
            let hatches = output
                .shapes
                .iter()
                .filter(|shape| matches!(&shape.shape, Shape::LineSegment { stroke, .. } if (stroke.width - HATCH_STROKE_WIDTH).abs() < 0.01))
                .count();
            assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&emitted), "width={width} emitted {emitted}");
            assert_eq!(hatches, emitted, "width={width}");
            if width >= THIN_LINE_THRESHOLD {
                let outlines = output.shapes.iter().filter(|shape| matches!(&shape.shape, Shape::Path(path) if path.closed)).count();
                assert_eq!(outlines, 2, "one outline per visible piece, none per sample");
                assert_eq!(output.shapes.iter().filter(|shape| matches!(shape.shape, Shape::Mesh(_))).count(), 2);
            }
        }
        let mut offscreen = usize::MAX;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            offscreen = hatched_stroke_paths(&ui.painter().with_clip_rect(clip), &pieces[2..], 40.0, ink);
        });
        output.textures_delta.clear();
        assert_eq!(offscreen, 0, "an off-screen piece emits no hatch stroke");
        assert!(!output.shapes.iter().any(|shape| matches!(shape.shape, Shape::Mesh(_))), "an off-screen piece paints no fill");
    }
    /// A hatched ring is one bounded primitive whether it is wholly on screen (an annulus with
    /// both edges outlined), cut by the clip (only its visible pieces are sampled) or thin, and
    /// emits nothing when the clip misses it or lies wholly inside its hole.
    #[test]
    fn hatched_ring_is_bounded_and_clipped_in_every_case() {
        let ctx = egui::Context::default();
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(1200.0, 800.0));
        let ink = Color32::from_rgb(220, 80, 60);
        let paint = |center: Pos2, radius: f32, width: f32| {
            let mut emitted = usize::MAX;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                emitted = hatched_ring(&ui.painter().with_clip_rect(clip), center, radius, width, ink);
            });
            output.textures_delta.clear();
            (emitted, output.shapes)
        };
        let hatches = |shapes: &[egui::epaint::ClippedShape]| {
            shapes
                .iter()
                .filter(|shape| matches!(&shape.shape, Shape::LineSegment { stroke, .. } if (stroke.width - HATCH_STROKE_WIDTH).abs() < 0.01))
                .count()
        };
        // Wholly visible and wide: one annulus fill, both edges outlined, stripes inside the band.
        let (emitted, shapes) = paint(pos2(600.0, 400.0), 200.0, 30.0);
        assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&emitted));
        assert_eq!(hatches(&shapes), emitted);
        assert_eq!(shapes.iter().filter(|shape| matches!(shape.shape, Shape::Mesh(_))).count(), 1);
        assert_eq!(shapes.iter().filter(|shape| matches!(shape.shape, Shape::Circle(_))).count(), 2);
        for shape in &shapes {
            if let Shape::LineSegment { points, stroke } = &shape.shape
                && (stroke.width - HATCH_STROKE_WIDTH).abs() < 0.01
            {
                let middle = points[0].lerp(points[1], 0.5).distance(pos2(600.0, 400.0));
                assert!((184.0..=216.0).contains(&middle), "a stripe stays in the band, not the hole: {middle}");
            }
        }
        // Huge, cut by the clip, wide or thin: sampled pieces, shared stroke bound, all bands bounded.
        for width in [1.5_f32, 60.0] {
            let (emitted, shapes) = paint(pos2(600.0, 100_400.0), 100_000.0, width);
            assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&emitted), "width={width} emitted {emitted}");
            assert_eq!(hatches(&shapes), emitted, "width={width}");
            // Thin pieces are centerlines of their samples; wide ones are band outlines (two sides
            // plus two caps of CAP_STEPS - 1 points each, at most 8 pieces).
            let points: usize = shapes.iter().map(|shape| if let Shape::Path(path) = &shape.shape { path.points.len() } else { 0 }).sum();
            assert!((1..=2 * MAX_RING_SAMPLES + 16 * CAP_STEPS).contains(&points), "width={width} painted {points} path points");
        }
        // Thin and wholly visible: one centerline with ticks.
        let (emitted, shapes) = paint(pos2(600.0, 400.0), 200.0, 1.5);
        assert!((1..=MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&emitted));
        assert_eq!(hatches(&shapes), emitted);
        // Off screen, and a clip wholly inside the hole: nothing at all.
        for (center, radius) in [(pos2(5000.0, 5000.0), 100.0), (pos2(600.0, 400.0), 50_000.0)] {
            let (emitted, shapes) = paint(center, radius, 30.0);
            assert_eq!(emitted, 0);
            let painted = shapes
                .iter()
                .filter(|shape| matches!(shape.shape, Shape::Mesh(_) | Shape::Circle(_) | Shape::Path(_) | Shape::LineSegment { .. }))
                .count();
            assert_eq!(painted, 0, "radius={radius}");
        }
    }
}
