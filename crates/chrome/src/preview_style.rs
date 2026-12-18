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
        let outline = stroke_band_outline(path, r, closed);
        let mut mesh = Mesh::default();
        for &point in &outline {
            mesh.colored_vertex(point, fill);
        }
        // The band is a strip of quads between its two offset sides, closed by two cap fans.
        let n = path.len();
        let caps = if closed { 0 } else { CAP_STEPS as u32 - 1 };
        let right = |i: usize| i as u32;
        let left = |i: usize| (n + caps as usize + (n - 1 - i)) as u32;
        for i in 0..n - 1 {
            mesh.add_triangle(right(i), right(i + 1), left(i + 1));
            mesh.add_triangle(right(i), left(i + 1), left(i));
        }
        let end_cap = n as u32;
        let start_cap = (2 * n) as u32 + caps;
        let mut fan = |center: Pos2, from: u32, first: u32, to: u32| {
            let hub = mesh.vertices.len() as u32;
            mesh.colored_vertex(center, fill);
            let ring = std::iter::once(from).chain(first..first + caps).chain(std::iter::once(to)).collect::<Vec<_>>();
            for pair in ring.windows(2) {
                mesh.add_triangle(hub, pair[0], pair[1]);
            }
        };
        if !closed {
            fan(path[n - 1], right(n - 1), end_cap, left(n - 1));
            fan(path[0], left(0), start_cap, right(0));
        }
        p.add(Shape::mesh(mesh));
        let (outer, holes) = if closed {
            let (a, b) = (&outline[..n - 1], &outline[n..2 * n - 1]);
            if Rect::from_points(a).area() >= Rect::from_points(b).area() { (a, vec![b.to_vec()]) } else { (b, vec![a.to_vec()]) }
        } else {
            (outline.as_slice(), Vec::new())
        };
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
                for [a, b] in legs() {
                    along += a.distance(b);
                    let next = (along / length * (through - allocated) as f32).round() as usize;
                    emitted += segment_hatch_strokes(a, b, width, clip, next - previous, stripe);
                    previous = next;
                }
            } else {
                emitted += polygon_hatches_with_budget(outer, &holes, clip, through - allocated, stripe);
            }
            allocated = through;
        }
        p.add(Shape::closed_line(outer.to_vec(), outline_stroke));
        for hole in holes {
            p.add(Shape::closed_line(hole, outline_stroke));
        }
    }
    emitted
}

/// Segments per semicircular end cap of [`stroke_band_outline`].
const CAP_STEPS: usize = 8;

/// The closed outline of a round-capped band of half-width `r` around an open centerline of at
/// least two distinct points: the right side forward, the end cap, the left side backward and the
/// start cap (`2 * points.len() + 2 * (CAP_STEPS - 1)` points).
/// For a loop the endpoint repeats, both end normals match and both cap fans are omitted.
fn stroke_band_outline(points: &[Pos2], r: f32, closed: bool) -> Vec<Pos2> {
    let n = points.len();
    let direction = |i: usize| (points[i + 1] - points[i]).normalized();
    let normals: Vec<Vec2> = (0..n)
        .map(|i| {
            let tangent = match i {
                i if closed && (i == 0 || i == n - 1) => (direction(n - 2) + direction(0)).normalized(),
                0 => direction(0),
                i if i == n - 1 => direction(n - 2),
                i => {
                    let sum = direction(i - 1) + direction(i);
                    if sum.length_sq() > 1e-6 { sum.normalized() } else { direction(i) }
                }
            };
            vec2(-tangent.y, tangent.x)
        })
        .collect();
    let mut outline = Vec::with_capacity(2 * n + 2 * (CAP_STEPS - 1));
    outline.extend((0..n).map(|i| points[i] - normals[i] * r));
    let cap = |outline: &mut Vec<Pos2>, center: Pos2, outward: Vec2| {
        let base = outward.angle();
        for step in 1..CAP_STEPS {
            let angle = base + std::f32::consts::PI * (step as f32 / CAP_STEPS as f32 - 0.5);
            outline.push(center + Vec2::angled(angle) * r);
        }
    };
    if !closed {
        cap(&mut outline, points[n - 1], direction(n - 2));
    }
    outline.extend((0..n).rev().map(|i| points[i] + normals[i] * r));
    if !closed {
        cap(&mut outline, points[0], -direction(0));
    }
    outline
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

/// Collect clipped 45° diagonal hatch strokes filling the interior of `points` minus `holes`.
/// Strictly bounded by [`MAX_HATCH_STROKES_PER_PRIMITIVE`].
pub fn polygon_hatch_strokes(points: &[Pos2], holes: &[Vec<Pos2>], clip: Rect, emit: impl FnMut([Pos2; 2])) -> usize {
    polygon_hatches_with_budget(points, holes, clip, MAX_HATCH_STROKES_PER_PRIMITIVE, emit)
}

fn polygon_hatches_with_budget(points: &[Pos2], holes: &[Vec<Pos2>], clip: Rect, budget: usize, emit: impl FnMut([Pos2; 2])) -> usize {
    if points.len() < 3 || budget == 0 || !clip.is_positive() {
        return 0;
    }
    let bounds = Rect::from_points(points).intersect(clip);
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

/// Hatch the interior once while keeping the projected perimeter stroke.
pub fn hatched_polygon_with_stroke(p: &Painter, points: &[Pos2], holes: &[Vec<Pos2>], triangles: Option<&[[u32; 3]]>, outline: Stroke) {
    let color = outline.color;
    if points.len() < 3 {
        return;
    }
    let clip = p.clip_rect();
    if !Rect::from_points(points).intersects(clip.expand(2.0 + outline.width * 0.5)) {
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
    p.add(Shape::closed_line(points.to_vec(), outline));
    for hole in holes {
        if hole.len() >= 3 {
            p.add(Shape::closed_line(hole.clone(), outline));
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
