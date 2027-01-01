//! Board inspection primitives; physical geometry and selection ownership stay with callers.
pub use crate::preview_style::{DEFERRED_PREVIEW_OPACITY, PreviewState};
use crate::{Tokens, canvas_scheme};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, Vec2, vec2};

const CONTEXT_OPACITY: f32 = 0.42;

/// Traditional solder-mask green for the 3D view, which keeps its own fixed palette. The canvases
/// take solder-mask colours from the canvas scheme.
pub const SOLDER_MASK_GREEN: Color32 = Color32::from_rgb(20, 103, 55);

/// The least contrast between selected and unselected copper that still reads as a selection.
const MIN_SELECTION_CHANGE: f64 = 1.25;

/// Selected copper: `color` lightened, or `selection` when lightening cannot be seen, as with
/// copper that is already pure yellow or near white. The selection colour is used only when it
/// differs from `color` more than the lightened colour does, so a layer drawn in the selection
/// colour itself keeps the lightened stroke.
pub fn selected_copper(color: Color32, selection: Color32) -> Color32 {
    let change = |candidate| solidcraft_theme::contrast_ratio(candidate, color);
    let lighter = copper_emphasis(color, Some(true));
    if change(lighter) < MIN_SELECTION_CHANGE && change(selection) > change(lighter) { selection } else { lighter }
}

/// Preserve layer hues when lightening selections or dimming copper during a net highlight.
pub fn copper_emphasis(color: Color32, emphasized: Option<bool>) -> Color32 {
    match emphasized {
        Some(true) => color.lerp_to_gamma(Color32::WHITE, 0.35),
        Some(false) => color.gamma_multiply(CONTEXT_OPACITY),
        None => color,
    }
}

/// Keep non-copper context visible at reduced opacity while copper is emphasized.
pub fn context_painter(painter: &Painter, dimmed: bool) -> Painter {
    let mut painter = painter.clone();
    if dimmed {
        painter.multiply_opacity(CONTEXT_OPACITY);
    }
    painter
}

/// Return a painter for deferred route-preview geometry (tail sections, clearance bands and vias).
pub fn deferred_preview_painter(painter: &Painter) -> Painter {
    crate::preview_style::deferred_painter(painter)
}

/// Resolved airwire stroke colour: a custom class colour drawn semi-transparent behind copper,
/// or the canvas scheme's default ratsnest colour when no class override applies.
pub fn airwire_color(custom: Option<Color32>) -> Color32 {
    match custom {
        Some(color) => color.gamma_multiply(0.75),
        None => canvas_scheme::active().ratsnest.gamma_multiply(0.55),
    }
}

/// Paint an accepted logical connection behind copper without suggesting routed geometry, in the
/// canvas scheme's ratsnest colour drawn see-through.
pub fn airwire(p: &Painter, from: Pos2, to: Pos2) {
    airwire_with_color(p, from, to, None);
}

/// Paint an accepted logical connection behind copper with an optional per-net-class colour.
pub fn airwire_with_color(p: &Painter, from: Pos2, to: Pos2, color: Option<Color32>) {
    p.line_segment([from, to], Stroke::new(1., airwire_color(color)));
}

/// Paint a force vector: an arrow from a footprint's origin to where its connections would be
/// shortest, in the canvas scheme's ratsnest colour. Arrows shorter than a pixel are not drawn.
pub fn force_vector(p: &Painter, from: Pos2, to: Pos2) {
    let along = to - from;
    let length = along.length();
    if !length.is_finite() || length < 1. {
        return;
    }
    let color = canvas_scheme::active().ratsnest;
    let direction = along / length;
    let head = length.min(10.);
    let base = to - direction * head;
    let side = direction.rot90() * (head * 0.4);
    p.line_segment([from, base], Stroke::new(1.5, color));
    p.add(Shape::convex_polygon(vec![to, base + side, base - side], color, Stroke::NONE));
}

/// Emphasize an existing unrouted connection belonging to the selected reference's component.
pub fn selected_airwire(p: &Painter, from: Pos2, to: Pos2) {
    p.line_segment([from, to], Stroke::new(1.5, canvas_scheme::active().selection));
}

/// Outline visible reference ink for hover or selection without expanding the footprint body bounds.
pub fn reference_outline(p: &Painter, bounds: Rect, selected: bool, color: Color32) {
    reference_outline_with_state(p, bounds, selected, color, PreviewState::Solid);
}

/// Outline visible reference ink with an explicit [`PreviewState`]. `Solid` matches
/// [`reference_outline`]; `CommitHatched` draws a screen-space hatched preview frame around the
/// moving reference bounds.
pub fn reference_outline_with_state(p: &Painter, bounds: Rect, selected: bool, color: Color32, state: PreviewState) {
    if bounds.is_finite() && bounds.is_positive() {
        let color = copper_emphasis(color, Some(true)).gamma_multiply(if selected { 1.0 } else { 0.6 });
        match state {
            PreviewState::CommitHatched => crate::preview_style::hatched_rect(p, bounds.expand(2.0), color, false),
            PreviewState::DeferredDimmed => {
                let dimmed = deferred_preview_painter(p);
                dimmed.rect_stroke(bounds.expand(2.0), 0.0, Stroke::new(1.0, color), egui::StrokeKind::Outside);
            }
            PreviewState::Solid => {
                p.rect_stroke(bounds.expand(2.0), 0.0, Stroke::new(1.0, color), egui::StrokeKind::Outside);
            }
        }
    }
}

/// Connect selected or moving reference ink to its physical owner with a view-only dashed leader.
/// Suppress the leader when ink is hidden or overlaps the owner; canvas clipping remains the painter's responsibility.
pub fn reference_owner_link(p: &Painter, bounds: Rect, owner: Pos2, color: Color32) {
    if !bounds.is_finite() || !bounds.is_positive() || bounds.contains(owner) {
        return;
    }
    let stroke = Stroke::new(1., copper_emphasis(color, Some(true)).gamma_multiply(0.65));
    p.extend(egui::Shape::dashed_line(&[bounds.clamp(owner), owner], stroke, 4., 3.));
    p.circle_stroke(owner, 3., stroke);
}

/// The ratsnest is a view overlay, separate from physical drawing layers.
pub fn ratsnest_visibility(ui: &mut egui::Ui, visible: &mut bool) -> egui::Response {
    crate::controls::checkbox(ui, visible, "Ratsnest")
}

/// Paint layer linework at its physical screen width with round ends. Missing width retains
/// legacy hairlines; selection and handles use the canvas scheme's selection colour, previews its
/// route preview colour, under any interface theme.
pub fn drawing(p: &Painter, points: Vec<Pos2>, closed: bool, width: Option<f32>, selected: bool, preview: bool, color: Color32) {
    drawing_with_state(p, points, closed, width, selected, preview, color, PreviewState::Solid);
}

/// Paint layer linework with an explicit [`PreviewState`]. `Solid` matches [`drawing`] exactly;
/// `CommitHatched` paints the layer's color with screen-space diagonal hatching; `DeferredDimmed`
/// renders unhatched at reduced opacity.
#[allow(clippy::too_many_arguments)]
pub fn drawing_with_state(
    p: &Painter,
    points: Vec<Pos2>,
    closed: bool,
    width: Option<f32>,
    selected: bool,
    preview: bool,
    color: Color32,
    state: PreviewState,
) {
    let s = canvas_scheme::active();
    match state {
        PreviewState::DeferredDimmed => {
            drawing(&deferred_preview_painter(p), points, closed, width, selected, true, color);
            return;
        }
        PreviewState::CommitHatched => {
            let ink = if selected && !preview { s.selection } else { color };
            crate::preview_style::hatched_polyline(p, &points, closed, width.unwrap_or(1.5), ink);
            if selected {
                drawing_vertices(p, &points, closed);
            }
            return;
        }
        PreviewState::Solid => {}
    }
    let color = if selected {
        s.selection
    } else if preview {
        s.route_preview
    } else {
        color
    };
    if let Some(width) = width {
        for (a, b) in points.iter().zip(points.iter().cycle().skip(1)).take(points.len().saturating_sub(usize::from(!closed))) {
            if selected {
                track(p, [*a, *b], width.max(1.) + 3., s.selection, false, false);
            }
            track(p, [*a, *b], width, color, false, preview);
        }
    } else {
        p.add(egui::Shape::Path(egui::epaint::PathShape {
            points: points.clone(),
            closed,
            fill: Color32::TRANSPARENT,
            stroke: Stroke::new(1.5, color).into(),
        }));
    }
    if selected {
        drawing_vertices(p, &points, closed);
    }
}

/// Draw the shared handles for an editable PCB canvas path, in the canvas scheme's selection
/// colour.
pub fn drawing_vertices(p: &Painter, points: &[Pos2], closed: bool) {
    path_handles(p, points, closed, canvas_scheme::active().selection);
}

/// Side of a full-size canvas handle.
const HANDLE_SIDE: f32 = 9.;

/// Draw a handle on each vertex of an editable path. A vertex with both neighbours close on
/// screen gets a smaller handle, or none when they are closer still, so a path with many vertices
/// stays visible between its handles; zooming in brings them back. The ends of an open path keep
/// full-size handles. Where a vertex can be grabbed does not depend on its handle.
pub fn path_handles(p: &Painter, points: &[Pos2], closed: bool, color: Color32) {
    for (&point, side) in points.iter().zip(path_handle_sides(points, closed)) {
        if let Some(side) = side {
            handle(p, point, side, color);
        }
    }
}

/// Handle side for each vertex of a path: half the distance to its farther neighbour, at most
/// [`HANDLE_SIDE`], and `None` below 3 points.
fn path_handle_sides(points: &[Pos2], closed: bool) -> Vec<Option<f32>> {
    let count = points.len();
    (0..count)
        .map(|i| {
            if count < 3 || !closed && (i == 0 || i == count - 1) {
                return Some(HANDLE_SIDE);
            }
            let gap = points[i].distance(points[(i + count - 1) % count]).max(points[i].distance(points[(i + 1) % count]));
            Some((gap / 2.).min(HANDLE_SIDE)).filter(|side| *side >= 3.)
        })
        .collect()
}

/// Draw one white square handle with sides of `side` points, bordered inside in `color`. A handle
/// smaller than [`HANDLE_SIDE`] gets a thinner border, so its white centre still shows.
fn handle(p: &Painter, center: Pos2, side: f32, color: Color32) {
    let border = Stroke::new(if side < HANDLE_SIDE { 1. } else { 1.5 }, color);
    p.rect(Rect::from_center_size(center, vec2(side, side)), 0, Color32::WHITE, border, egui::StrokeKind::Inside);
}

/// Draw full-size handles at `points`, such as the corners of a box: white squares bordered in
/// `color`, so they stand out on light and dark canvases and on ink of the same colour. Canvases
/// outside the PCB scheme, such as the symbol editor, pass their own colour.
pub fn vertex_handles(p: &Painter, points: impl IntoIterator<Item = Pos2>, color: Color32) {
    for point in points {
        handle(p, point, HANDLE_SIDE, color);
    }
}

/// Paint a translucent halo along a selected path, 4 points past each side of ink `width` points
/// wide. Paint it before the ink. Paths with fewer than two points are skipped.
pub fn selection_halo(p: &Painter, points: Vec<Pos2>, closed: bool, width: f32, color: Color32) {
    if points.len() < 2 {
        return;
    }
    let stroke = Stroke::new(width + 8., color.gamma_multiply(0.35));
    p.add(if closed { egui::Shape::closed_line(points, stroke) } else { egui::Shape::line(points, stroke) });
}

/// Tint the inside of a selected shape. `points` must outline a convex polygon.
pub fn selection_tint(p: &Painter, points: Vec<Pos2>, color: Color32) {
    if points.len() >= 3 {
        p.add(egui::Shape::convex_polygon(points, color.gamma_multiply(0.12), Stroke::NONE));
    }
}

/// Paint one copper track segment at its physical width with round ends, never thinner than a
/// hairline. Selection and previews lighten the supplied layer color without adding an outline;
/// a selected track whose copper is already too light to change visibly, such as SolidCraft 95's
/// yellow, takes the canvas scheme's selection colour instead.
pub fn track(p: &Painter, ends: [Pos2; 2], width: f32, color: Color32, selected: bool, preview: bool) {
    let width = width.max(1.);
    let fill = if selected { selected_copper(color, canvas_scheme::active().selection) } else { copper_emphasis(color, preview.then_some(true)) };
    p.line_segment(ends, Stroke::new(width, fill));
    for end in ends {
        p.circle_filled(end, width / 2., fill);
    }
}

/// Paint one copper track segment with an explicit [`PreviewState`].
pub fn track_with_state(p: &Painter, ends: [Pos2; 2], width: f32, color: Color32, selected: bool, preview: bool, state: PreviewState) {
    match state {
        PreviewState::Solid => track(p, ends, width, color, selected, preview),
        PreviewState::CommitHatched => {
            let ink = copper_emphasis(color, selected.then_some(true));
            crate::preview_style::hatched_segment(p, ends, width, ink);
        }
        PreviewState::DeferredDimmed => track(&deferred_preview_painter(p), ends, width, color, selected, true),
    }
}

/// Shade the clearance around a round-ended segment or via, leaving nearby copper visible.
/// The caller supplies the drawn copper width and clearance in logical screen points.
pub fn routing_clearance(p: &Painter, [a, b]: [Pos2; 2], width: f32, clearance: f32) {
    let color = canvas_scheme::active().text.gamma_multiply(0.19);
    let radius = width.max(1.0) / 2.0 + clearance;
    let direction = (b - a).normalized();
    if direction == egui::Vec2::ZERO {
        p.circle_filled(a, radius, color);
        return;
    }
    let points = [(a, -direction), (b, direction)]
        .into_iter()
        .flat_map(|(center, outward)| {
            (0..=12).map(move |step| {
                let angle = outward.angle() + std::f32::consts::PI * (step as f32 / 12.0 - 0.5);
                center + egui::Vec2::angled(angle) * radius
            })
        })
        .collect();
    p.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
}

/// Paint a previewed route as one line through `points`, in the previews' lighter `color`, or the
/// clearance around it when `clearance` is given. Segments drawn one by one overlap at their
/// joints, which shows as a row of dots along a curve when the ink is see-through. Both ends are
/// round, like the ends of the track it becomes.
pub fn routing_path(p: &Painter, points: Vec<Pos2>, width: f32, clearance: Option<f32>, color: Color32) {
    routing_path_section(p, points, width, clearance, color, [true, true]);
}

/// Only exposed ends get a cap. Adjacent spans share their cross section.
pub fn routing_path_section(p: &Painter, mut points: Vec<Pos2>, width: f32, clearance: Option<f32>, color: Color32, caps: [bool; 2]) {
    // Points closer than this make spikes in a wide see-through line, as where two arcs almost meet.
    let first = points.first().copied();
    let last = points.last().copied();
    points.dedup_by(|next, kept| next.distance(*kept) < 0.25);
    if points.len() == 1 && first != last {
        points.extend(last);
    } else if let (Some(last), Some(end)) = (last, points.last_mut()) {
        *end = last;
    }

    if points.len() < 2 {
        return;
    }
    let width = width.max(1.);
    let stroke = match clearance {
        Some(clearance) => Stroke::new(width + 2. * clearance, canvas_scheme::active().text.gamma_multiply(0.19)),
        None => Stroke::new(width, copper_emphasis(color, Some(true))),
    };
    let last = points.len() - 1;
    for (exposed, (end, inner)) in caps.into_iter().zip([(points[0], points[1]), (points[last], points[last - 1])]) {
        if !exposed {
            continue;
        }
        let outward = (end - inner).angle();
        let cap = (0..=12).map(|step| end + egui::Vec2::angled(outward + std::f32::consts::PI * (step as f32 / 12. - 0.5)) * stroke.width / 2.);
        p.add(Shape::convex_polygon(cap.collect(), stroke.color, Stroke::NONE));
    }
    p.add(Shape::line(points, stroke));
}

/// Paint the projected finished opening without a copper annulus or pad label.
pub fn non_plated_hole(p: &Painter, center: Pos2, radius: f32, selected: bool) {
    non_plated_hole_with_state(p, center, radius, selected, PreviewState::Solid);
}

/// Paint a non-plated hole with an explicit [`PreviewState`].
pub fn non_plated_hole_with_state(p: &Painter, center: Pos2, radius: f32, selected: bool, state: PreviewState) {
    let s = canvas_scheme::active();
    let ink = if selected { s.selection } else { s.text };
    match state {
        PreviewState::Solid => {
            p.circle(center, radius, s.non_plated_hole, egui::Stroke::new(1., ink));
        }
        PreviewState::CommitHatched => crate::preview_style::hatched_circle(p, center, radius.max(2.), 0.0, ink, None),
        PreviewState::DeferredDimmed => {
            deferred_preview_painter(p).circle(center, radius, s.non_plated_hole, egui::Stroke::new(1., ink));
        }
    }
}

/// Paint the capsule of a finished non-plated slot.
pub fn non_plated_slot(p: &Painter, ends: [Pos2; 2], radius: f32, selected: bool) {
    non_plated_slot_with_state(p, ends, radius, selected, PreviewState::Solid);
}

/// Paint a non-plated slot with an explicit [`PreviewState`].
pub fn non_plated_slot_with_state(p: &Painter, ends: [Pos2; 2], radius: f32, selected: bool, state: PreviewState) {
    if ends[0] == ends[1] {
        non_plated_hole_with_state(p, ends[0], radius, selected, state);
        return;
    }
    let s = canvas_scheme::active();
    let ink = if selected { s.selection } else { s.text };
    match state {
        PreviewState::Solid => {
            p.add(egui::Shape::convex_polygon(slot_polygon(ends, radius), s.non_plated_hole, Stroke::new(1., ink)));
        }
        PreviewState::CommitHatched => crate::preview_style::hatched_segment(p, ends, (radius * 2.0).max(2.0), ink),
        PreviewState::DeferredDimmed => {
            deferred_preview_painter(p).add(egui::Shape::convex_polygon(slot_polygon(ends, radius), s.non_plated_hole, Stroke::new(1., ink)));
        }
    }
}

/// Paint a pad's plated drill or slot on its own, as a board thumbnail does: the outline of
/// [`non_plated_slot`] (a circle when the ends meet) filled with the scheme's plated hole colour,
/// as the board canvas fills plated pad openings.
pub fn plated_slot_opening(p: &Painter, ends: [Pos2; 2], radius: f32) {
    let s = canvas_scheme::active();
    let edge = Stroke::new(1., s.text);
    if ends[0] == ends[1] {
        p.circle(ends[0], radius, s.plated_hole, edge);
    } else {
        p.add(egui::Shape::convex_polygon(slot_polygon(ends, radius), s.plated_hole, edge));
    }
}

/// Paint a through via: a round pad of `radius` with its drill hole, never smaller than a dot.
/// Selection lightens through-hole copper without an accent ring. Net focus takes precedence
/// over selection, matching pads; the placement preview retains its separate ghost color.
pub fn via(p: &Painter, center: Pos2, radius: f32, drill_radius: f32, selected: bool, preview: bool, emphasized: Option<bool>) {
    let s = canvas_scheme::active();
    let fill = if preview { s.route_preview.gamma_multiply(0.6) } else { copper_emphasis(s.via, emphasized.or_else(|| selected.then_some(true))) };
    via_land(p, center, radius, drill_radius, fill);
}

/// Paint a through via with an explicit [`PreviewState`].
#[allow(clippy::too_many_arguments)]
pub fn via_with_state(
    p: &Painter,
    center: Pos2,
    radius: f32,
    drill_radius: f32,
    selected: bool,
    preview: bool,
    emphasized: Option<bool>,
    state: PreviewState,
) {
    match state {
        PreviewState::Solid => via(p, center, radius, drill_radius, selected, preview, emphasized),
        PreviewState::CommitHatched => {
            let s = canvas_scheme::active();
            let radius = radius.max(2.);
            let drill = drill_radius.clamp(0.5, radius - 0.5);
            let ink = copper_emphasis(s.via, emphasized.or_else(|| selected.then_some(true)));
            crate::preview_style::hatched_circle(p, center, radius, drill, ink, Some(s.plated_hole));
        }
        PreviewState::DeferredDimmed => via(&deferred_preview_painter(p), center, radius, drill_radius, selected, true, emphasized),
    }
}

/// Mark a blocking via's copper while preserving its physical drill opening.
pub fn collision_via(p: &Painter, center: Pos2, radius: f32, drill_radius: f32) {
    via_land(p, center, radius, drill_radius, canvas_scheme::active().collision);
}

/// Highlight an old track span that automatic cleanup will remove when the active edit commits.
pub fn removal_track(p: &Painter, ends: [Pos2; 2], width: f32) {
    let color = canvas_scheme::active().collision;
    let body = width.max(1.5);
    let tint = color.gamma_multiply(0.28);
    p.line_segment(ends, Stroke::new(body, tint));
    for end in ends {
        p.circle_filled(end, body / 2., tint);
    }
    p.extend(clipped_dashes(ends[0], ends[1], p.clip_rect(), Stroke::new(1.5, color), [5., 4.]));
}

/// Highlight an old via that automatic cleanup will remove when the active edit commits.
pub fn removal_via(p: &Painter, center: Pos2, radius: f32, drill_radius: f32) {
    let color = canvas_scheme::active().collision;
    let radius = radius.max(2.5);
    via_land(p, center, radius, drill_radius, color.gamma_multiply(0.32));
    let stroke = Stroke::new(1.5, color);
    p.circle_stroke(center, radius + 1., stroke);
    let arm = (radius * 0.85).max(3.);
    p.line_segment([center + egui::vec2(-arm, -arm), center + egui::vec2(arm, arm)], stroke);
    p.line_segment([center + egui::vec2(-arm, arm), center + egui::vec2(arm, -arm)], stroke);
}

/// Draw a filled annulus around the actual via drill, which shows the plated-hole colour.
fn via_land(p: &Painter, center: Pos2, radius: f32, drill_radius: f32, fill: Color32) {
    let radius = radius.max(2.);
    p.circle_filled(center, radius, fill);
    p.circle_filled(center, drill_radius.clamp(0.5, radius - 0.5), canvas_scheme::active().plated_hole);
}

/// Draw a measuring ruler: a dashed accent line with end ticks and a label near its middle.
pub fn measurement(p: &Painter, a: Pos2, b: Pos2, label: &str) {
    let t = Tokens::plain();
    let stroke = Stroke::new(1.5, canvas_scheme::active().selection);
    p.extend(egui::Shape::dashed_line(&[a, b], stroke, 6., 4.));
    let direction = (b - a).normalized();
    let normal = if direction.is_finite() && direction.length_sq() > 0. { vec2(-direction.y, direction.x) } else { vec2(0., 1.) };
    for end in [a, b] {
        p.line_segment([end - normal * 6., end + normal * 6.], stroke);
    }
    let galley = p.layout_no_wrap(label.to_owned(), FontId::proportional(t.font_small), t.text);
    let at = a + (b - a) / 2. + normal * 14.;
    let rect = Rect::from_center_size(at, galley.size() + vec2(t.space_8, t.space_4));
    p.rect_filled(rect, t.radius_sm, t.panel);
    p.galley(rect.center() - galley.size() / 2., galley, t.text);
}

/// Draw a driving dimension between `a` and `b`, set off by `offset` screen pixels: thin
/// extension lines from the measured points, a dimension line with arrowheads, and `label` in a
/// chip at its middle. Callers choose the offset direction so the dimension sits outside the shape.
pub fn dimension(p: &Painter, a: Pos2, b: Pos2, offset: Vec2, label: &str) {
    let ink = canvas_scheme::active().selection;
    let stroke = Stroke::new(1., ink);
    let (from, to) = (a + offset, b + offset);
    let gap = offset.normalized() * 3.;
    if offset.length() > 4. {
        let faint = Stroke::new(1., ink.gamma_multiply(0.6));
        p.line_segment([a + gap, from + gap], faint);
        p.line_segment([b + gap, to + gap], faint);
    }
    p.line_segment([from, to], stroke);
    let direction = (to - from).normalized();
    if direction.is_finite() && (to - from).length() > 16. {
        let normal = vec2(-direction.y, direction.x);
        for (tip, back) in [(from, direction), (to, -direction)] {
            let base = tip + back * 7.;
            p.add(Shape::convex_polygon(vec![tip, base + normal * 3., base - normal * 3.], ink, Stroke::NONE));
        }
    }
    dimension_label(p, from + (to - from) / 2., label);
}

/// The screen size of the chip [`dimension_label`] draws for `label`, so callers can place
/// labels clear of each other before painting.
pub fn dimension_label_size(p: &Painter, label: &str) -> Vec2 {
    label_chip_size(p, label, f32::INFINITY)
}

/// The widest a [`refusal_label`] runs before it wraps, in screen points, so a long reason stays
/// a compact block beside the pointer instead of one line across the canvas.
pub const REFUSAL_WIDTH: f32 = 320.;

/// The screen size of the chip [`refusal_label`] draws for `label`, wrapped at
/// [`REFUSAL_WIDTH`] (or the painter's clip width, when narrower), so callers can keep it
/// inside the canvas.
pub fn refusal_label_size(p: &Painter, label: &str) -> Vec2 {
    label_chip_size(p, label, REFUSAL_WIDTH)
}

/// The size of the chip for `label` wrapped at `wrap` points of text, or the painter's clip
/// width less the chip's padding when that is narrower.
fn label_chip_size(p: &Painter, label: &str, wrap: f32) -> Vec2 {
    let t = Tokens::plain();
    p.layout(label.to_owned(), FontId::proportional(t.font_small), t.text, chip_wrap(p, wrap)).size() + vec2(t.space_8, t.space_4)
}

/// The text width a chip wraps at: `wrap`, but no wider than the painter's clip rect less the
/// chip's padding, and at least one point.
fn chip_wrap(p: &Painter, wrap: f32) -> f32 {
    wrap.min(p.clip_rect().width() - Tokens::plain().space_8).max(1.)
}

/// Draw a dimension value in a small chip centred on `at`, as [`dimension`] and edge-length
/// labels do. The chip is [`dimension_label_size`] big.
pub fn dimension_label(p: &Painter, at: Pos2, label: &str) {
    let t = Tokens::plain();
    label_chip(p, at, label, t.text, canvas_scheme::active().selection.gamma_multiply(0.6), f32::INFINITY);
}

/// Draw a refusal in the same chip as [`dimension_label`], with its text and border in the
/// theme's error colour, for a canvas tool that says at the pointer why a click there would do
/// nothing. Long reasons wrap at [`REFUSAL_WIDTH`]; the chip is [`refusal_label_size`] big.
pub fn refusal_label(p: &Painter, at: Pos2, label: &str) {
    let t = Tokens::plain();
    label_chip(p, at, label, t.error, t.error.gamma_multiply(0.6), REFUSAL_WIDTH);
}

/// The chip [`dimension_label`] and [`refusal_label`] share: `label` in `ink` on the panel
/// colour inside a `border`, centred on `at` and wrapped at `wrap` points or the painter's clip
/// width, whichever is narrower.
fn label_chip(p: &Painter, at: Pos2, label: &str, ink: Color32, border: Color32, wrap: f32) {
    let t = Tokens::plain();
    let galley = p.layout(label.to_owned(), FontId::proportional(t.font_small), ink, chip_wrap(p, wrap));
    let rect = Rect::from_center_size(at, galley.size() + vec2(t.space_8, t.space_4));
    p.rect(rect, t.radius_sm, t.panel, Stroke::new(1., border), egui::StrokeKind::Inside);
    p.galley(rect.center() - galley.size() / 2., galley, ink);
}

/// The stroke of an alignment relation between two placement picks: thin and see-through.
pub fn relation_stroke() -> Stroke {
    Stroke::new(1., canvas_scheme::active().text.gamma_multiply(0.45))
}

/// Dash and gap length of an alignment relation line, in screen points.
const RELATION_DASH: [f32; 2] = [4., 3.];

/// Join two aligned placement picks with a dashed relation line. Only the part inside the
/// painter's clip is dashed, so a long relation at deep zoom costs only its visible dashes.
pub fn placement_relation(p: &Painter, a: Pos2, b: Pos2) {
    p.extend(relation_dashes(a, b, p.clip_rect()));
}

/// Join each decoupling capacitor's pad to the pin it serves: the ends, the distance and whether the
/// capacitor is too far away. The line is dashed and takes the error colour when it is. A strip in the
/// canvas background lies behind the dashes and each label has an opaque chip, so both can be read over
/// copper of the same colour. Labels go on top of every line, as ties to one pin run close together.
pub fn decoupling_ties(p: &Painter, ties: &[([Pos2; 2], String, bool)]) {
    let t = Tokens::plain();
    let scheme = canvas_scheme::active();
    let color = |too_far: bool| if too_far { scheme.drc_error } else { scheme.text };
    for ([a, b], _, too_far) in ties {
        if let Some((start, end)) = clip_span(*a, *b, p.clip_rect()) {
            let [dash, gap] = RELATION_DASH;
            let ends = [*a + (*b - *a) * start, *a + (*b - *a) * end];
            p.line_segment(ends, Stroke::new(5., scheme.background));
            p.extend(Shape::dashed_line(&ends, Stroke::new(2., color(*too_far)), dash, gap));
        }
    }
    for ([a, b], label, too_far) in ties {
        let color = color(*too_far);
        let galley = p.layout_no_wrap(label.clone(), FontId::proportional(t.font_small), color);
        let middle = *a + (*b - *a) / 2.;
        let rect = Rect::from_center_size(middle - vec2(0., galley.size().y / 2. + t.space_4), galley.size() + vec2(t.space_8, t.space_4));
        p.rect(rect, t.radius_sm, scheme.background, Stroke::new(1., color), egui::StrokeKind::Inside);
        p.galley(rect.center() - galley.size() / 2., galley, color);
    }
}

/// The dashes of the relation line `a`-`b` that can show in `clip`. The kept part starts on a
/// whole dash period from `a`, so every dash stays where the unclipped line puts it.
fn relation_dashes(a: Pos2, b: Pos2, clip: Rect) -> Vec<Shape> {
    clipped_dashes(a, b, clip, relation_stroke(), RELATION_DASH)
}

#[test]
fn removal_dashes_expand_only_visible_periods() {
    let clip = Rect::from_min_max(Pos2::ZERO, Pos2::new(900., 600.));
    let dashes = |y| clipped_dashes(Pos2::new(-409_600., y), Pos2::new(409_600., y), clip, Stroke::NONE, [5., 4.]);
    assert!((100..=103).contains(&dashes(300.).len()));
    assert!(dashes(-100.).is_empty());
}

/// Clip before expanding dashes, backing up to a period boundary to preserve phase
/// relative to `a`. Callers supply finite positive dash and gap lengths.
fn clipped_dashes(a: Pos2, b: Pos2, clip: Rect, stroke: Stroke, [dash, gap]: [f32; 2]) -> Vec<Shape> {
    let length = a.distance(b);
    let Some((start, end)) = clip_span(a, b, clip.expand(dash)).filter(|_| length > 0.) else { return Vec::new() };
    let period = dash + gap;
    let start = (start * length / period).floor() * period / length;
    Shape::dashed_line(&[a + (b - a) * start, a + (b - a) * end], stroke, dash, gap)
}

/// The part of the segment `a`-`b` inside `clip`, as start and end fractions of the segment;
/// `None` when the segment misses `clip`.
fn clip_span(a: Pos2, b: Pos2, clip: Rect) -> Option<(f32, f32)> {
    let d = b - a;
    let (mut start, mut end) = (0_f32, 1_f32);
    for (step, room) in [(-d.x, a.x - clip.min.x), (d.x, clip.max.x - a.x), (-d.y, a.y - clip.min.y), (d.y, clip.max.y - a.y)] {
        if step == 0. {
            if room < 0. {
                return None;
            }
        } else if step < 0. {
            start = start.max(room / step);
        } else {
            end = end.min(room / step);
        }
    }
    (start < end).then_some((start, end))
}

/// Draw a placement dimension: the value line from `ends`, moved by `offset`, with end ticks; an
/// extension line from each anchor that is off the moved line; and `label` beside its middle.
/// A driving dimension is drawn at full strength, a reference one thinner and dimmer. The label
/// ink and its backing both come from the canvas scheme, which is chosen apart from the interface.
pub fn placement_dimension(p: &Painter, anchors: [Pos2; 2], ends: [Pos2; 2], offset: Vec2, label: &str, driving: bool) {
    let t = Tokens::plain();
    let scheme = canvas_scheme::active();
    let text = scheme.text;
    let color = if driving { text } else { text.gamma_multiply(0.6) };
    let stroke = Stroke::new(if driving { 1.5 } else { 1. }, color);
    let [a, b] = ends.map(|end| end + offset);
    let outward = if offset.length_sq() > 0. { offset.normalized() } else { vec2(0., -1.) };
    for (anchor, end) in anchors.into_iter().zip([a, b]) {
        if anchor.distance(end) > 0.5 {
            p.line_segment([anchor, end + outward * 3.], stroke);
        }
    }
    p.line_segment([a, b], stroke);
    let direction = (b - a).normalized();
    let across = if direction.is_finite() && direction.length_sq() > 0. { vec2(-direction.y, direction.x) } else { outward };
    for end in [a, b] {
        p.line_segment([end - across * 4., end + across * 4.], stroke);
    }
    let galley = p.layout_no_wrap(label.to_owned(), FontId::proportional(t.font_small), color);
    let at = a + (b - a) / 2. + outward * (galley.size().y / 2. + t.space_4);
    let rect = Rect::from_center_size(at, galley.size() + vec2(t.space_8, t.space_4));
    p.rect_filled(rect, t.radius_sm, scheme.background.gamma_multiply(0.85));
    p.galley(rect.center() - galley.size() / 2., galley, color);
}

/// Mark a design rules finding: a small warning triangle in the error color, filled and ringed
/// when it is the focused finding.
pub fn drc_marker(p: &Painter, at: Pos2, focused: bool) {
    let s = canvas_scheme::active();
    let size = if focused { 9. } else { 6. };
    let points = vec![at + vec2(0., -size), at + vec2(size * 0.9, size * 0.6), at + vec2(-size * 0.9, size * 0.6)];
    if focused {
        p.circle_stroke(at, size * 1.6, Stroke::new(1.5, s.drc_error));
        p.add(egui::Shape::convex_polygon(points, s.drc_error, Stroke::new(1., s.background)));
    } else {
        p.add(egui::Shape::closed_line(points, Stroke::new(1.5, s.drc_error)));
    }
}

/// The stroke of a test point ring, over its halo.
pub fn test_point_stroke() -> Stroke {
    Stroke::new(2., Tokens::get().accent)
}

/// Ring a test point just outside the round land of `radius` screen pixels that a probe meets,
/// with a smallest size that stays visible when zoomed out; a long pad reaches past it. A thin
/// halo in the canvas background separates the ring from copper without cutting its track off. A `proposed` point, not marked yet, is dashed.
pub fn test_point_ring(p: &Painter, center: Pos2, radius: f32, proposed: bool) {
    let radius = radius.max(3.) + 2.;
    let stroke = test_point_stroke();
    p.circle_stroke(center, radius, Stroke::new(stroke.width + 1., canvas_scheme::active().background));
    if !proposed {
        p.circle_stroke(center, radius, stroke);
        return;
    }
    // Eight dashes keep the same look at every size.
    for dash in 0..8 {
        let at = |part: f32| center + radius * Vec2::angled((dash as f32 + part) * std::f32::consts::TAU / 8.);
        p.add(Shape::line((0..=4).map(|step| at(step as f32 * 0.15)).collect(), stroke));
    }
}

/// Distinguish the snapped drawing target from authored vertices without changing its position.
pub fn drawing_target(p: &Painter, point: Pos2) {
    p.circle_stroke(point, 5., Stroke::new(1., canvas_scheme::active().selection));
}

/// Draw the dashed line that a snapped point shares with its reference `points[0]`, which gets a ring,
/// in the canvas selection accent. Outline points and free points of a route use it.
pub fn drawing_alignment(p: &Painter, points: [Pos2; 2]) {
    let extension = (points[1] - points[0]).normalized() * 16.;
    let stroke = Stroke::new(1., canvas_scheme::active().selection.gamma_multiply(0.7));
    p.extend(egui::Shape::dashed_line(&[points[0] - extension, points[1] + extension], stroke, 4., 3.));
    drawing_target(p, points[0]);
}

/// Return the canvas scheme's copper colours; `None` denotes the first internal layer.
pub fn copper_color(front: Option<bool>) -> Color32 {
    canvas_scheme::active().copper(front)
}

/// Screen-space hit area for a placement's pad-center markers, with screen-space padding for reliable pointer selection.
/// These sizes are UI affordances, not pad dimensions or a manufactured footprint outline.
pub fn marker_bounds(pads: &[Pos2], center: Pos2) -> Rect {
    let bounds = pads.iter().fold(Rect::from_pos(center), |bounds, point| bounds.union(Rect::from_pos(*point)));
    bounds.expand2(if bounds.height() > bounds.width() { vec2(18.0, 12.0) } else { vec2(12.0, 18.0) })
}

/// A projected copper pad or an explicitly shape-less legacy marker.
#[derive(Clone, Debug)]
pub struct PadDrawing {
    pub number: String,
    pub center: Pos2,
    pub copper: Option<[Pos2; 4]>,
    /// Resolved display color for this pad's actual visible copper layer; None for legacy markers.
    pub color: Option<Color32>,
    pub contour: PadContour,
    pub drill_radius: Option<f32>,
    /// Projected round cap centres and radius for an independent plated slot.
    pub plated_slot: Option<([Pos2; 2], f32)>,
    pub through_hole: bool,
    pub net: Option<String>,
}

/// Tessellate a slot from the projected cap centres and physical radius. A degenerate
/// spine is a circle, preserving the equal-width-and-length case.
fn slot_polygon([a, b]: [Pos2; 2], radius: f32) -> Vec<Pos2> {
    let axis = b - a;
    let angle = axis.y.atan2(axis.x);
    [a, b]
        .into_iter()
        .enumerate()
        .flat_map(|(end, center)| {
            (0..=16).map(move |i| {
                let theta = angle + (0.5 + end as f32 + i as f32 / 16.) * std::f32::consts::PI;
                center + vec2(theta.cos(), theta.sin()) * radius
            })
        })
        .collect()
}

/// Physical land contour, with screen-projected radius independent of UI corner tokens.
#[derive(Clone, Debug)]
pub enum PadContour {
    Rectangle,
    RoundedRectangle { radius: f32 },
    Circle,
    Oval,
    Polygon { points: Vec<Pos2>, radius: f32, triangles: Option<Vec<[u32; 3]>> },
    Mesh { points: Vec<Pos2>, triangles: Vec<[u32; 3]> },
}

/// Tessellate a physical contour in its own rotated axes without inflating its copper bounds.
pub fn pad_contour(pad: &PadDrawing) -> Vec<Pos2> {
    if let PadContour::Polygon { points, radius, .. } = &pad.contour {
        return rounded_polygon(points, *radius);
    }
    let Some(corners) = pad.copper else { return Vec::new() };
    let u = corners[1] - corners[0];
    let v = corners[3] - corners[0];
    let width = u.length();
    let height = v.length();
    if width <= f32::EPSILON || height <= f32::EPSILON {
        return corners.to_vec();
    }
    let at = |x: f32, y: f32| corners[0] + u * (x / width) + v * (y / height);
    match pad.contour {
        PadContour::Rectangle => corners.to_vec(),
        PadContour::Polygon { .. } => Vec::new(),
        PadContour::Mesh { .. } => corners.to_vec(),
        PadContour::Circle => (0..64)
            .map(|i| {
                let angle = i as f32 * std::f32::consts::TAU / 64.;
                at(width * (1. + angle.cos()) / 2., height * (1. + angle.sin()) / 2.)
            })
            .collect(),
        PadContour::RoundedRectangle { .. } | PadContour::Oval => {
            let radius = match pad.contour {
                PadContour::RoundedRectangle { radius } => radius.min(width.min(height) / 2.),
                _ => width.min(height) / 2.,
            };
            [(width - radius, radius), (width - radius, height - radius), (radius, height - radius), (radius, radius)]
                .into_iter()
                .enumerate()
                .flat_map(|(corner, (x, y))| {
                    (0..=8).map(move |step| {
                        let angle = (corner as f32 - 1. + step as f32 / 8.) * std::f32::consts::FRAC_PI_2;
                        at(x + radius * angle.cos(), y + radius * angle.sin())
                    })
                })
                .collect()
        }
    }
}

/// Outline the same rendered material, including the boundary of any mesh hole.
pub fn pad_outline(pad: &PadDrawing, stroke: Stroke) -> Shape {
    let PadContour::Mesh { points, triangles } = &pad.contour else { return Shape::closed_line(pad_contour(pad), stroke) };
    let mut boundary = std::collections::BTreeSet::new();
    for &[a, b, c] in triangles {
        for (from, to) in [(a, b), (b, c), (c, a)] {
            let key = (from.min(to) as usize, from.max(to) as usize);
            if !boundary.insert(key) {
                boundary.remove(&key);
            }
        }
    }
    Shape::Vec(boundary.into_iter().map(|(from, to)| Shape::line_segment([points[from], points[to]], stroke)).collect())
}

/// Sample the outward round stroke at each vertex of a strictly convex screen polygon.
fn rounded_polygon(points: &[Pos2], radius: f32) -> Vec<Pos2> {
    if radius <= f32::EPSILON || points.len() < 3 {
        return points.to_vec();
    }
    let cross = |a: egui::Vec2, b: egui::Vec2| a.x * b.y - a.y * b.x;
    let orient = cross(points[1] - points[0], points[2] - points[1]).signum();
    let normal = |edge: egui::Vec2| vec2(edge.y, -edge.x).normalized() * orient;
    let mut outline = Vec::with_capacity(points.len() * 9);
    for (i, &corner) in points.iter().enumerate() {
        let from = normal(corner - points[(i + points.len() - 1) % points.len()]);
        let to = normal(points[(i + 1) % points.len()] - corner);
        let start = from.y.atan2(from.x);
        let sweep = cross(from, to).atan2(from.dot(to));
        outline.extend((0..=8).map(|step| {
            let angle = start + sweep * step as f32 / 8.;
            corner + vec2(angle.cos(), angle.sin()) * radius
        }));
    }
    outline
}

/// Shrink an anchor-centered label rectangle until all its corners fit the convex copper core.
fn polygon_label_scale(points: &[Pos2], center: Pos2, axis: Vec2, width: f32, height: f32) -> f32 {
    let along = axis.normalized() * (width * 0.5);
    let across = axis.rot90().normalized() * (height * 0.5);
    let centroid = points.iter().fold(Vec2::ZERO, |sum, p| sum + (*p - center)) / points.len() as f32;
    points.iter().zip(points.iter().cycle().skip(1)).fold(1_f32, |scale, (&a, &b)| {
        let normal = (b - a).rot90();
        let reach = normal.dot(along).abs() + normal.dot(across).abs();
        if reach == 0. {
            return scale;
        }
        let inward = normal.dot(centroid + (center - a)).signum();
        let distance = inward * normal.dot(center - a);
        scale.min((distance / reach).max(0.))
    })
}

#[cfg(test)]
#[test]
fn polygon_pad_label_is_limited_by_copper_at_the_anchor() {
    let points = [egui::pos2(-2., -2.), egui::pos2(98., -2.), egui::pos2(-2., 98.)];
    for points in [points, [points[2], points[1], points[0]]] {
        let scale = polygon_label_scale(&points, Pos2::ZERO, Vec2::X, 200., 200.);
        assert!((scale - 0.02).abs() < 1e-6);
    }
}

/// Size and orient pad labels within the land. Snapshot-local net labels appear only when both
/// lines fit; zooming out removes text before it obscures copper or protrudes into a gap.
/// Solid lands use their copper for contrast. Plated openings use a fine halo to keep the
/// annotation readable across the drill opening and the surrounding copper.
fn pad_label(p: &Painter, pad: &PadDrawing, corners: [Pos2; 4], copper: Color32) {
    let mut axis = corners[1] - corners[0];
    let mut width = axis.length();
    let mut height = (corners[3] - corners[0]).length();
    if height > width * 1.3 {
        std::mem::swap(&mut width, &mut height);
        axis = corners[3] - corners[0];
    }
    // Fit in an inscribed rectangle, including curved corners rather than just the land's
    // bounding box. This keeps the two-line annotation out of adjacent clearance gaps.
    match pad.contour {
        PadContour::Circle | PadContour::Oval => {
            width *= std::f32::consts::FRAC_1_SQRT_2;
            height *= std::f32::consts::FRAC_1_SQRT_2;
        }
        PadContour::RoundedRectangle { radius } => {
            let inset = 2. * radius.min(width.min(height) / 2.) * (1. - std::f32::consts::FRAC_1_SQRT_2);
            width -= inset;
            height -= inset;
        }
        PadContour::Polygon { ref points, .. } => {
            let scale = polygon_label_scale(points, pad.center, axis, width, height);
            width *= scale;
            height *= scale;
        }
        PadContour::Rectangle | PadContour::Mesh { .. } => {}
    }
    if width < 12. || height < 12. {
        return;
    }
    let size_for = |text: &str, lines: f32| {
        ((width - 5.) / (text.lines().map(str::len).max().unwrap_or(1) as f32 * 0.65)).min((height - 3.) / (1.2 * lines)).min(28.)
    };
    let both = pad.net.as_ref().map(|net| format!("{}\n{net}", pad.number));
    let (text, size) = match both {
        Some(text) if size_for(&text, 2.) >= 7. => {
            let size = size_for(&text, 2.);
            (text, size)
        }
        _ => (pad.number.clone(), size_for(&pad.number, 1.)),
    };
    if size < 7. {
        return;
    }
    let mut angle = axis.y.atan2(axis.x);
    if angle > std::f32::consts::FRAC_PI_2 {
        angle -= std::f32::consts::PI;
    }
    if angle < -std::f32::consts::FRAC_PI_2 {
        angle += std::f32::consts::PI;
    }
    let opening = pad.drill_radius.is_some() || pad.plated_slot.is_some();
    let canvas = canvas_scheme::active().plated_hole;
    let label_ink = copper_label_ink(if opening { canvas } else { copper });
    let galley = crate::canvas_text::layout(p, text, FontId::monospace(size), label_ink, egui::Align::Center);
    if matches!(pad.contour, PadContour::Polygon { .. }) && (galley.rect.width() > width - 2. || galley.rect.height() > height - 2.) {
        return;
    }
    let pos = pad.center - galley.rect.center().to_vec2();
    let text = egui::epaint::TextShape::new(pos, galley, label_ink).with_angle_and_anchor(angle, Align2::CENTER_CENTER);
    p.add(if opening { outlined_copper_label(text, canvas) } else { egui::Shape::Text(text) });
}

/// The physical purpose of a projected technical rectangle, independent of copper color.
#[derive(Clone, Copy, Debug)]
pub enum GraphicStyle {
    Fabrication,
    Silkscreen,
    Courtyard,
}

/// Shared front technical-layer defaults used by both the layer legend and the physical painter,
/// from the canvas scheme.
pub fn graphic_color(style: GraphicStyle) -> Color32 {
    let s = canvas_scheme::active();
    match style {
        GraphicStyle::Fabrication => s.fabrication.front,
        GraphicStyle::Silkscreen => s.silkscreen.front,
        GraphicStyle::Courtyard => s.courtyard.front,
    }
}

/// A projected, unfilled rectangle with a physical layer role.
#[derive(Clone, Debug)]
pub struct GraphicDrawing {
    pub points: Vec<Pos2>,
    pub style: GraphicStyle,
    /// Effective visible technical-layer color; None keeps the shared library-preview default.
    pub color: Option<Color32>,
    pub closed: bool,
    pub triangles: Vec<[u32; 3]>,
    pub stroke_width: Option<f32>,
    /// Reference paths do not expand the footprint's selection bounds.
    pub reference: bool,
}

impl GraphicDrawing {
    /// Draw a footprint path in its layer pass, preserving the selection tint.
    pub fn paint(&self, context: &Painter, emphasized: bool) {
        let width = match self.style {
            GraphicStyle::Fabrication => 0.8,
            GraphicStyle::Silkscreen => 1.2,
            GraphicStyle::Courtyard => 0.7,
        };
        let base = self.color.unwrap_or_else(|| graphic_color(self.style));
        let color = copper_emphasis(base, emphasized.then_some(true));
        match self.stroke_width {
            Some(width) => GraphicDrawing::paint_physical(context, &self.points, &self.triangles, self.closed, width, color),
            None => {
                let stroke = Stroke::new(width, color);
                context.add(if self.closed {
                    egui::Shape::closed_line(self.points.clone(), stroke)
                } else {
                    egui::Shape::line(self.points.clone(), stroke)
                });
            }
        }
    }

    /// Paint a triangulated fill followed by its optional physical outline.
    pub fn paint_physical(p: &Painter, points: &[Pos2], triangles: &[[u32; 3]], closed: bool, width: f32, color: Color32) {
        if !triangles.is_empty() {
            let mut mesh = egui::Mesh::default();
            for &point in points {
                mesh.colored_vertex(point, color);
            }
            mesh.indices.extend(triangles.iter().flatten().copied());
            p.add(egui::Shape::mesh(mesh));
        }
        if width > 0.0 {
            physical_stroke(p, points, closed, width, color);
        }
    }

    /// Screen-space ink bounds including physical stroke width.
    pub fn bounds(&self) -> Rect {
        self.points.iter().fold(Rect::NOTHING, |rect, point| rect.union(Rect::from_pos(*point))).expand(self.stroke_width.unwrap_or(0.0) / 2.0)
    }
}

/// Bounds include pads and fixed technical graphics. Legacy markers retain their
/// generous selection affordance; physical dimensions are never inflated to match that affordance.
pub fn footprint_bounds(pads: &[PadDrawing], graphics: &[GraphicDrawing], center: Pos2) -> Rect {
    if pads.iter().all(|p| p.copper.is_none() && p.drill_radius.is_none() && p.plated_slot.is_none()) && graphics.is_empty() {
        return marker_bounds(&pads.iter().map(|p| p.center).collect::<Vec<_>>(), center);
    }
    let mut bounds = Rect::from_pos(center);
    for pad in pads {
        bounds = bounds.union(Rect::from_pos(pad.center));
        if let PadContour::Mesh { points, .. } = &pad.contour {
            for &point in points {
                bounds = bounds.union(Rect::from_pos(point));
            }
        }
        if let Some(points) = pad.copper {
            for point in points {
                bounds = bounds.union(Rect::from_pos(point));
            }
        } else if let Some((ends, radius)) = pad.plated_slot {
            bounds = bounds.union(Rect::from_two_pos(ends[0], ends[1]).expand(radius));
        } else if let Some(radius) = pad.drill_radius {
            bounds = bounds.union(Rect::from_pos(pad.center).expand(radius));
        }
    }
    for graphic in graphics.iter().filter(|graphic| !graphic.reference) {
        bounds = bounds.union(graphic.bounds());
    }
    bounds.expand(4.0)
}

/// The editor-only reference label drawn above a footprint without generated silkscreen lettering.
///
/// The painter and [`footprint_reference_bounds`] take the same value, so the hover outline, hit
/// area and visibility cull always match the drawn text. An empty `text` paints nothing.
#[derive(Clone, Copy, Debug)]
pub struct EditorReference<'a> {
    /// The designator to show; empty when the footprint has silkscreen reference lettering.
    pub text: &'a str,
    /// Screen offset of the label from its default anchor above the footprint.
    pub shift: egui::Vec2,
    /// Font size in points, normally from [`editor_reference_size`].
    pub size: f32,
    /// Clockwise screen angle in radians.
    pub angle: f32,
}

impl<'a> EditorReference<'a> {
    /// A label at the default anchor and the zoom-independent body font size, for previews
    /// that have no board camera.
    pub fn fixed(text: &'a str) -> Self {
        Self { text, shift: egui::Vec2::ZERO, size: Tokens::plain().font_body, angle: 0. }
    }
}

/// Font size of the editor-only reference label at a view scale of `px_per_mm` screen points per
/// millimetre.
///
/// The label grows with zoom so it stays readable next to enlarged pads, never drops below the
/// body font size and stops at a fixed upper limit. The result is a whole number of points: egui
/// caches laid-out text by font size, so rounding keeps zoom steps from re-laying out every label.
pub fn editor_reference_size(px_per_mm: f32) -> f32 {
    /// Height the label follows while zooming, like lettering of this physical size.
    const HEIGHT_MM: f32 = 0.5;
    /// The same ceiling as pad labels, so the reference never outgrows the pad annotations.
    const MAX_SIZE: f32 = 28.;
    let body = Tokens::plain().font_body;
    (px_per_mm * HEIGHT_MM).round().clamp(body, MAX_SIZE)
}

/// Anchor for the editor-only reference on footprints without generated silkscreen lettering.
fn reference_anchor(bounds: Rect, shift: egui::Vec2) -> Pos2 {
    bounds.center_top() - vec2(0., Tokens::plain().space_2) + shift
}

/// Hit bounds for the editor-only reference, using the same font and anchor as its painter.
pub fn footprint_reference_bounds(p: &Painter, bounds: Rect, reference: EditorReference<'_>) -> Rect {
    let size = p.layout_no_wrap(reference.text.to_owned(), FontId::proportional(reference.size), canvas_scheme::active().text).size();
    editor_label_rect(reference_anchor(bounds, reference.shift), size, reference.angle)
}

fn editor_label_rect(anchor: Pos2, size: egui::Vec2, angle: f32) -> Rect {
    let (sin, cos) = angle.sin_cos();
    let rotated = size * cos.abs() + vec2(size.y, size.x) * sin.abs();
    Align2::CENTER_BOTTOM.anchor_size(anchor, rotated)
}

/// Paint physical land contours and plated drills at their projected dimensions, with separate
/// technical graphics and lighter layer-colored selection ink. Only legacy definitions use center markers. Small
/// lands omit labels before they become illegible; physical dimensions never depend on zoom.
/// With copper emphasis active, use the caller's pad colors and dim technical graphics and text.
#[allow(clippy::too_many_arguments)]
pub fn footprint(
    p: &Painter,
    pads: &[PadDrawing],
    graphics: &[GraphicDrawing],
    reference: &str,
    center: Pos2,
    copper: Color32,
    selected: bool,
    highlighted: bool,
    copper_focused: bool,
    reference_shift: egui::Vec2,
) {
    let bounds = footprint_bounds(pads, graphics, center);
    let reference = EditorReference { shift: reference_shift, ..EditorReference::fixed(reference) };
    footprint_in_bounds_with_state(
        p,
        pads,
        graphics,
        reference,
        center,
        copper,
        selected,
        highlighted,
        copper_focused,
        bounds,
        None,
        None,
        PreviewState::Solid,
    );
}

/// Paint a footprint with an explicit [`PreviewState`].
#[allow(clippy::too_many_arguments)]
pub fn footprint_with_state(
    p: &Painter,
    pads: &[PadDrawing],
    graphics: &[GraphicDrawing],
    reference: &str,
    center: Pos2,
    copper: Color32,
    selected: bool,
    highlighted: bool,
    copper_focused: bool,
    reference_shift: egui::Vec2,
    preview_state: PreviewState,
) {
    let bounds = footprint_bounds(pads, graphics, center);
    let reference = EditorReference { shift: reference_shift, ..EditorReference::fixed(reference) };
    footprint_in_bounds_with_state(
        p,
        pads,
        graphics,
        reference,
        center,
        copper,
        selected,
        highlighted,
        copper_focused,
        bounds,
        None,
        None,
        preview_state,
    );
}

/// A plated slot opening with its pad label and styling as resolved by its own footprint pass,
/// held back so it can be painted after copper from footprints painted later.
#[derive(Clone, Debug)]
pub struct SlotOpening {
    pad: PadDrawing,
    corners: [Pos2; 4],
    color: Color32,
    dimmed: bool,
    state: PreviewState,
}

/// Paint a polyline as a round aperture of diameter `width` sweeps it, as Gerber plots it.
///
/// Each adjacent pair is drawn as its own segment at exactly `width`, and a disc of half that
/// width fills each vertex once. A multi-point egui stroke would miter its joins, leaving a
/// corner outside the swept stroke. A closed path also joins its last vertex to the first. A
/// one-point path draws just its disc, so dots such as those of `i` and `j` survive.
pub fn physical_stroke(p: &Painter, points: &[Pos2], closed: bool, width: f32, color: Color32) {
    let stroke = Stroke::new(width, color);
    for pair in points.windows(2) {
        p.line_segment([pair[0], pair[1]], stroke);
    }
    if closed
        && points.len() > 2
        && let (Some(last), Some(first)) = (points.last(), points.first())
    {
        p.line_segment([*last, *first], stroke);
    }
    for point in points {
        p.circle_filled(*point, width / 2., color);
    }
}

/// Paint a deferred slot opening and its pad label exactly as its own footprint pass would have.
pub fn slot_opening(p: &Painter, opening: &SlotOpening) {
    let dimmed;
    let p = if opening.state == PreviewState::DeferredDimmed {
        dimmed = deferred_preview_painter(p);
        &dimmed
    } else {
        p
    };
    land_opening(p, &context_painter(p, opening.dimmed), &opening.pad, opening.corners, opening.color, opening.state);
}

/// Paint the selection frame and editor reference from the caller's shared visible hit bounds.
/// With `slots`, plated slot openings and their labels are collected for [`slot_opening`]
/// instead of being painted here; without it, every opening is painted in this pass.
/// `reference` must be the same value the caller passed to [`footprint_reference_bounds`].
#[allow(clippy::too_many_arguments)]
pub fn footprint_in_bounds(
    p: &Painter,
    pads: &[PadDrawing],
    graphics: &[GraphicDrawing],
    reference: EditorReference<'_>,
    center: Pos2,
    copper: Color32,
    selected: bool,
    highlighted: bool,
    copper_focused: bool,
    bounds: Rect,
    reference_overview: Option<egui::Shape>,
    slots: Option<&mut Vec<SlotOpening>>,
) {
    footprint_in_bounds_with_state(
        p,
        pads,
        graphics,
        reference,
        center,
        copper,
        selected,
        highlighted,
        copper_focused,
        bounds,
        reference_overview,
        slots,
        PreviewState::Solid,
    );
}

/// Paint a footprint with an explicit [`PreviewState`]. `Solid` matches [`footprint_in_bounds`]
/// identically; `CommitHatched` renders pads and technical graphics hatched in their layer colors;
/// `DeferredDimmed` renders unhatched at reduced opacity.
#[allow(clippy::too_many_arguments)]
pub fn footprint_in_bounds_with_state(
    p: &Painter,
    pads: &[PadDrawing],
    graphics: &[GraphicDrawing],
    reference: EditorReference<'_>,
    center: Pos2,
    copper: Color32,
    selected: bool,
    highlighted: bool,
    copper_focused: bool,
    bounds: Rect,
    reference_overview: Option<egui::Shape>,
    slots: Option<&mut Vec<SlotOpening>>,
    preview_state: PreviewState,
) {
    footprint_in_bounds_with_reference_state(
        p,
        pads,
        graphics,
        reference,
        center,
        copper,
        selected,
        highlighted,
        copper_focused,
        bounds,
        reference_overview,
        slots,
        preview_state,
        preview_state,
    );
}

/// Paint a footprint with independent [`PreviewState`] values for the footprint body/pads and for
/// its physical reference graphics (so dragging a reference designator hatches the moving reference
/// strokes while keeping the stationary footprint pads and body solid).
#[allow(clippy::too_many_arguments)]
pub fn footprint_in_bounds_with_reference_state(
    p: &Painter,
    pads: &[PadDrawing],
    graphics: &[GraphicDrawing],
    reference: EditorReference<'_>,
    center: Pos2,
    copper: Color32,
    selected: bool,
    highlighted: bool,
    copper_focused: bool,
    bounds: Rect,
    reference_overview: Option<egui::Shape>,
    mut slots: Option<&mut Vec<SlotOpening>>,
    preview_state: PreviewState,
    reference_state: PreviewState,
) {
    let dimmed = deferred_preview_painter(p);
    let reference_context = context_painter(if reference_state == PreviewState::DeferredDimmed { &dimmed } else { p }, copper_focused);
    let p = if preview_state == PreviewState::DeferredDimmed { &dimmed } else { p };
    let reference_overview = reference_overview.filter(|_| reference_state == PreviewState::Solid);
    let hatched = preview_state == PreviewState::CommitHatched;
    let reference_hatched = reference_state == PreviewState::CommitHatched;
    let t = Tokens::plain();
    let s = canvas_scheme::active();
    let ink = copper_emphasis(pads.first().and_then(|pad| pad.color).unwrap_or(copper), (selected || highlighted).then_some(true));
    let context = context_painter(p, copper_focused);
    for graphic in graphics.iter().filter(|graphic| !graphic.reference || reference_overview.is_none()) {
        let width = match graphic.style {
            GraphicStyle::Fabrication => 0.8,
            GraphicStyle::Silkscreen => 1.2,
            GraphicStyle::Courtyard => 0.7,
        };
        let base = graphic.color.unwrap_or_else(|| graphic_color(graphic.style));
        let context = if graphic.reference { &reference_context } else { &context };
        let graphic_hatched = if graphic.reference { reference_hatched } else { hatched };
        let color = copper_emphasis(base, (!graphic_hatched && (selected || highlighted)).then_some(true));
        if graphic_hatched {
            if !graphic.triangles.is_empty() {
                crate::preview_style::hatched_artwork(context, &graphic.points, &graphic.triangles, graphic.stroke_width.unwrap_or_default(), color);
            } else {
                crate::preview_style::hatched_polyline(context, &graphic.points, graphic.closed, graphic.stroke_width.unwrap_or(width), color);
            }
        } else {
            graphic.paint(context, selected || highlighted);
        }
    }
    if let Some(label) = reference_overview {
        reference_context.add(label);
    }
    if selected || highlighted {
        context.rect_stroke(bounds, t.radius_sm, Stroke::new(1.5, ink), egui::StrokeKind::Inside);
    }
    let extent = pads.iter().fold(Rect::from_pos(center), |r, p| r.union(Rect::from_pos(p.center)));
    let (offset, align) = if extent.height() > extent.width() { (vec2(9., 0.), Align2::LEFT_CENTER) } else { (vec2(0., 9.), Align2::CENTER_TOP) };
    for pad in pads {
        let color = copper_emphasis(pad.color.unwrap_or(copper), (!hatched && !copper_focused && (selected || highlighted)).then_some(true));
        if pad.copper.is_some() {
            footprint_land(p, &context, pad, color, slots.as_deref_mut(), copper_focused, preview_state);
        } else {
            if !plated_opening(p, &context, pad, preview_state) {
                if hatched {
                    crate::preview_style::hatched_circle(p, pad.center, 5., 0.0, color, None);
                } else {
                    p.circle_stroke(pad.center, 5., Stroke::new(1.5, color));
                    p.line_segment([pad.center - vec2(2., 0.), pad.center + vec2(2., 0.)], Stroke::new(1., color));
                    p.line_segment([pad.center - vec2(0., 2.), pad.center + vec2(0., 2.)], Stroke::new(1., color));
                }
            }
            context.text(pad.center + offset, align, &pad.number, FontId::proportional(t.font_small), s.text);
        }
    }
    let context = reference_context;
    let anchor = reference_anchor(bounds, reference.shift);
    let font = FontId::proportional(reference.size);
    let color = copper_emphasis(s.text, (selected || highlighted).then_some(true));
    if reference.angle == 0. {
        context.text(anchor, Align2::CENTER_BOTTOM, reference.text, font, color);
    } else {
        let galley = context.layout_no_wrap(reference.text.to_owned(), font, color);
        let center = editor_label_rect(anchor, galley.size(), reference.angle).center();
        let at = center - galley.rect.center().to_vec2();
        context.add(egui::epaint::TextShape::new(at, galley, color).with_angle_and_anchor(reference.angle, Align2::CENTER_CENTER));
    }
}

/// Paint footprint pads that carry copper lands in an earlier pass than their footprint, such
/// as lands on inactive layers that must stay beneath active-layer tracks. Each land and its
/// label look as [`footprint_in_bounds`] would paint them, including the selection tint when
/// `emphasized`; pads without copper are skipped because their markers belong to the footprint.
pub fn footprint_lands(p: &Painter, pads: &[PadDrawing], copper: Color32, emphasized: bool, copper_focused: bool) {
    let context = context_painter(p, copper_focused);
    for pad in pads.iter().filter(|pad| pad.copper.is_some()) {
        let color = copper_emphasis(pad.color.unwrap_or(copper), (!copper_focused && emphasized).then_some(true));
        footprint_land(p, &context, pad, color, None, copper_focused, PreviewState::Solid);
    }
}

/// Paint one copper land and its opening and label. With `slots`, a plated slot's opening and
/// label are deferred to [`slot_opening`]; pads without copper paint nothing.
fn footprint_land(
    p: &Painter,
    context: &Painter,
    pad: &PadDrawing,
    color: Color32,
    slots: Option<&mut Vec<SlotOpening>>,
    dimmed: bool,
    state: PreviewState,
) {
    let Some(points) = pad.copper else { return };
    // Deferred bodies already use the dimmed painter; only delayed openings need to recover it.
    paint_pad_copper_with_state(p, pad, color, PreviewState::commit(state == PreviewState::CommitHatched));
    match slots {
        Some(slots) if pad.plated_slot.is_some() => slots.push(SlotOpening { pad: pad.clone(), corners: points, color, dimmed, state }),
        _ => land_opening(p, context, pad, points, color, state),
    }
}

/// Use the supplied triangulation for a simple concave pad and the rounded convex path otherwise.
pub fn paint_pad_copper(p: &egui::Painter, pad: &PadDrawing, color: Color32) {
    paint_pad_copper_with_state(p, pad, color, PreviewState::Solid);
}

/// Paint copper pad material with an explicit [`PreviewState`].
pub fn paint_pad_copper_with_state(p: &egui::Painter, pad: &PadDrawing, color: Color32, state: PreviewState) {
    match state {
        PreviewState::DeferredDimmed => {
            paint_pad_copper(&deferred_preview_painter(p), pad, color);
        }
        PreviewState::CommitHatched => match &pad.contour {
            PadContour::Mesh { points, triangles } => crate::preview_style::hatched_mesh(p, points, triangles, color),
            PadContour::Polygon { points, triangles: Some(triangles), .. } => {
                crate::preview_style::hatched_polygon(p, points, &[], Some(triangles), color);
            }
            _ => crate::preview_style::hatched_convex_polygon(p, &pad_contour(pad), color),
        },
        PreviewState::Solid => {
            if let PadContour::Polygon { points, triangles: Some(triangles), .. } | PadContour::Mesh { points, triangles } = &pad.contour {
                let mut mesh = egui::Mesh::default();
                for &point in points {
                    mesh.colored_vertex(point, color);
                }
                mesh.indices.extend(triangles.iter().flatten().copied());
                p.add(egui::Shape::mesh(mesh));
            } else {
                p.add(egui::Shape::convex_polygon(pad_contour(pad), color, Stroke::NONE));
            }
        }
    }
}

/// Open a land's plated hole or slot to the canvas, then label the land above the opening.
fn land_opening(p: &Painter, context: &Painter, pad: &PadDrawing, points: [Pos2; 4], color: Color32, state: PreviewState) {
    plated_opening(p, context, pad, state);
    let mut label_painter = p.clone();
    label_painter.multiply_opacity(f32::from(color.a()) / 255.0);
    pad_label(&label_painter, pad, points, color);
}

/// Paint a physical plated opening even when its displayed layer omits copper.
fn plated_opening(p: &Painter, context: &Painter, pad: &PadDrawing, state: PreviewState) -> bool {
    let s = canvas_scheme::active();
    let hole_edge = Stroke::new(0.7, s.text.gamma_multiply(0.5));
    if let Some((ends, radius)) = pad.plated_slot.filter(|(ends, _)| ends[0] != ends[1]) {
        let opening = slot_polygon(ends, radius);
        p.add(egui::Shape::convex_polygon(opening.clone(), s.plated_hole, Stroke::NONE));
        if state == PreviewState::CommitHatched {
            crate::preview_style::hatched_segment(context, ends, 2.0 * radius, s.text);
        } else {
            context.add(egui::Shape::closed_line(opening, hole_edge));
        }
    } else if let Some(radius) = pad.plated_slot.map(|(_, radius)| radius).or(pad.drill_radius) {
        p.circle_filled(pad.center, radius, s.plated_hole);
        if state == PreviewState::CommitHatched {
            crate::preview_style::hatched_circle(context, pad.center, radius, 0., s.text, None);
        } else {
            context.circle_stroke(pad.center, radius, hole_edge);
        }
    } else {
        return false;
    }
    true
}

/// Explain an empty board once in the canvas; normal populated views need no instructional copy.
pub fn empty(p: &Painter, rect: Rect) {
    let t = Tokens::plain();
    p.text(rect.center(), Align2::CENTER_CENTER, "No footprints placed", FontId::proportional(t.font_body), canvas_scheme::active().text);
}

/// Intent from the shared layer-color form; the host validates and persists appearance separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerColorAction {
    None,
    /// Let the host validate the typed hex and synchronize only the disposable preview.
    HexChanged,
    Apply,
    Reset,
    Cancel,
}

/// Use the shared modal surface and egui picker for an opaque PCB color draft.
/// Hex edits stay pending until Apply; Cancel never changes any layer appearance.
#[allow(clippy::too_many_arguments)]
pub fn color_dialog(
    ctx: &egui::Context,
    title: &str,
    name: &str,
    reset: &str,
    rgb: &mut [u8; 3],
    hex: &mut String,
    error: Option<&str>,
    scope: &str,
) -> LayerColorAction {
    let mut action = LayerColorAction::None;
    let closing = crate::shell::scrolling_dialog(ctx, "board_color", title, |ui| {
        ui.label(name);
        let previous = *rgb;
        ui.scope(|ui| crate::settings::color_picker(ui, rgb, scope));
        if *rgb != previous {
            let [r, g, b] = *rgb;
            *hex = format!("#{r:02X}{g:02X}{b:02X}");
        }
        if crate::properties::named_text(ui, "Hex", hex, format!("{scope}:hex")).changed() {
            action = LayerColorAction::HexChanged;
        }
        if let Some(error) = error {
            ui.label(crate::shell::error(error));
        }
        ui.horizontal(|ui| {
            if crate::controls::named_button(ui, true, "Apply color", format!("{scope}:apply")).clicked() {
                action = LayerColorAction::Apply;
            }
            if crate::controls::named_button(ui, true, reset, format!("{scope}:reset")).clicked() {
                action = LayerColorAction::Reset;
            }
            if crate::controls::named_button(ui, true, "Cancel", format!("{scope}:cancel")).clicked() {
                action = LayerColorAction::Cancel;
            }
        });
    });
    if closing { LayerColorAction::Cancel } else { action }
}

/// FigCraft's layer visibility control: an always-visible eye outline, with a pupil when
/// shown or a slash when hidden. The quiet button shares the app's palette and focus styling.
/// Its toggle semantics remain available to keyboard and assistive-technology users.
/// Returns a click intent; the caller changes visibility through its shared state handler.
pub fn layer_visibility(ui: &mut egui::Ui, name: &str, visible: bool) -> egui::Response {
    visibility(ui, &format!("layer {name}"), visible)
}

/// The eye toggle for one net's airwires: open when they are drawn, crossed out when hidden.
/// Its accessible name is "Show ratsnest for NET". Returns a click intent; the caller changes
/// the view's ratsnest filter through its shared handler.
pub fn ratsnest_net_visibility(ui: &mut egui::Ui, net: &str, visible: bool) -> egui::Response {
    visibility(ui, &format!("ratsnest for {net}"), visible)
}

/// The eye toggle for one net class's airwires: open when drawn, crossed out when hidden.
/// Its accessible name is "Show ratsnest for class CLASS".
pub fn ratsnest_class_visibility(ui: &mut egui::Ui, class: &str, visible: bool) -> egui::Response {
    visibility(ui, &format!("ratsnest for class {class}"), visible)
}

/// Shared eye toggle for authored field visibility and canvas layers, with explicit accessibility.
/// `name` identifies the object, such as "layer F.Cu" or "Reference", without an action prefix.
pub fn visibility(ui: &mut egui::Ui, name: &str, visible: bool) -> egui::Response {
    let t = Tokens::get();
    let (rect, response) = ui.allocate_exact_size(vec2(t.space_24, t.space_24), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), visible, format!("Show {name}")));
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if response.hovered() || response.has_focus() {
            p.rect_filled(rect, t.radius_sm, t.hover);
        }
        let ink = if visible { t.icon_line } else { t.text_dim };
        let at = |x: f32, y: f32| rect.center() + vec2(x - 11.0, y - 11.0) * (t.space_16 / 14.0);
        let outline = [(4., 11.), (8., 7.), (14., 7.), (18., 11.), (14., 15.), (8., 15.), (4., 11.)];
        p.add(egui::Shape::line(outline.into_iter().map(|(x, y)| at(x, y)).collect(), Stroke::new(1.0, ink)));
        if visible {
            p.circle_filled(at(11., 11.), t.space_2, ink);
        } else {
            p.line_segment([at(4., 17.), at(18., 5.)], Stroke::new(1.0, ink));
        }
    }
    response.on_hover_text(format!("{} {name}", if visible { "Hide" } else { "Show" }))
}

/// Technical layer keys use existing theme roles, with board-edge ink distinct from details.
pub fn technical_layer_color(edge: bool) -> Color32 {
    if edge { Tokens::plain().text } else { Tokens::plain().text_dim }
}

/// Paint a layer-color key without depending on optional font glyph coverage.
pub fn layer_swatch(ui: &mut egui::Ui, color: Color32) {
    let size = Tokens::get().space_8;
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), size / 2.0, color);
}

/// Reserve a bounded upper-left Browser above Layers, keeping its header visible in short areas.
pub fn browser_bottom(area: Rect) -> f32 {
    area.top() + (area.height() * 0.5).min(320.0).max(crate::workspace::floating_card_min_height()).min(area.height())
}

/// Paint the board's own canvas with the preferred grid style, independently of the schematic
/// and chrome theme. A hidden grid still leaves snapping to the caller's camera.
pub fn canvas(p: &Painter, rect: Rect, origin: Pos2, step: f32, opacity: u8, style: crate::grid::Style) {
    let s = canvas_scheme::active();
    p.rect_filled(rect, 0, s.background);
    let Some(color) = crate::grid::color(s.grid, opacity) else {
        return;
    };
    crate::grid::paint_style(p, rect, origin, step, color, style);
}

/// Keep domain annotation ink legible against either a dark or a bright copper swatch: white on
/// dark copper, and on bright copper the scheme's background when that is dark, else near-black.
fn copper_label_ink(copper: Color32) -> Color32 {
    let bright = |color: Color32| {
        let [r, g, b, _] = color.to_normalized_gamma_f32();
        0.2126 * r + 0.7152 * g + 0.0722 * b > 0.65
    };
    if !bright(copper) {
        return Color32::WHITE;
    }
    let background = canvas_scheme::active().background;
    if bright(background) { Color32::from_rgb(20, 20, 24) } else { background }
}

/// Paint repeated upright names wholly within a visible track's copper. Clipping the centerline
/// first bounds text preparation for long off-screen segments; sub-legible widths show no text.
pub fn track_net_label(p: &Painter, ends: [Pos2; 2], width: f32, name: &str, copper: Color32) {
    track_net_labels(p, ends, width, name, copper, |shape| {
        p.add(shape);
    });
}

/// Lay out sparse upright labels in the visible span; the caller controls overlap and painting.
fn track_net_labels(p: &Painter, ends: [Pos2; 2], width: f32, name: &str, copper: Color32, mut emit: impl FnMut(egui::epaint::TextShape)) {
    let size = (width - 4.).min(14.);
    if size < 7. {
        return;
    }
    let delta = ends[1] - ends[0];
    let length = delta.length();
    if length <= f32::EPSILON {
        return;
    }
    let axis = delta / length;
    let clip = p.clip_rect().shrink(width / 2.);
    let (mut lo, mut hi) = (0.0_f32, length);
    for (origin, step, min, max) in [(ends[0].x, axis.x, clip.min.x, clip.max.x), (ends[0].y, axis.y, clip.min.y, clip.max.y)] {
        if step.abs() <= f32::EPSILON {
            if origin < min || origin > max {
                return;
            }
        } else {
            let a = (min - origin) / step;
            let b = (max - origin) / step;
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
        }
    }
    if lo >= hi {
        return;
    }
    let ink = copper_label_ink(copper);
    let galley = crate::canvas_text::layout(p, name.to_owned(), FontId::monospace(size), ink, egui::Align::Center);
    if galley.size().y > width - 2. || galley.size().x + 16. > hi - lo {
        return;
    }
    let mut angle = axis.y.atan2(axis.x);
    if angle > std::f32::consts::FRAC_PI_2 {
        angle -= std::f32::consts::PI;
    }
    if angle < -std::f32::consts::FRAC_PI_2 {
        angle += std::f32::consts::PI;
    }
    let count = ((hi - lo) / (galley.size().x + 120.).max(400.)).floor().max(1.) as usize;
    for i in 0..count {
        let center = ends[0] + axis * (lo + (hi - lo) * (i as f32 + 0.5) / count as f32);
        let pos = center - galley.rect.center().to_vec2();
        emit(egui::epaint::TextShape::new(pos, galley.clone(), ink).with_angle_and_anchor(angle, Align2::CENTER_CENTER));
    }
}

mod track_labels;
pub use track_labels::TrackLabels;

/// Center a readable name across the via's full diameter, independently of its drill size.
/// A fine glyph halo maintains contrast across both ring and hole. Hide names
/// that cannot fit inside the circular outline at 11 pt or would be clipped by the viewport.
pub fn via_net_label(p: &Painter, center: Pos2, diameter: f32, name: &str) {
    if let Some(shape) = via_net_label_shape(p, center, diameter, name) {
        p.add(shape);
    }
}

/// Group foreground and halo into one removable annotation, rejecting unreadable or clipped text.
fn via_net_label_shape(p: &Painter, center: Pos2, diameter: f32, name: &str) -> Option<egui::Shape> {
    if name.is_empty() || !diameter.is_finite() || diameter <= 10. || !p.clip_rect().contains(center) {
        return None;
    }
    let halo = canvas_scheme::active().background;
    let ink = copper_label_ink(halo);
    let galley = crate::canvas_text::layout(p, name.to_owned(), FontId::monospace(14.), ink, egui::Align::Center);
    let extent = galley.mesh_bounds.size().length();
    if !extent.is_finite() || extent <= f32::EPSILON {
        return None;
    }
    // Reserving ten points on the diagonal keeps the text and its fine outline inside
    // the circle, including its corners, with at least two points clear of the outer edge.
    let scale = ((diameter - 10.) / extent).min(1.);
    if 14. * scale < 11. {
        return None;
    }
    let mut text = egui::epaint::TextShape::new(Pos2::ZERO, galley, ink);
    text.transform(egui::emath::TSTransform::from_scaling(scale));
    text.pos = center - text.galley.mesh_bounds.center().to_vec2();
    if !p.clip_rect().contains_rect(text.visual_bounding_rect().expand(COPPER_LABEL_HALO)) {
        return None;
    }
    Some(outlined_copper_label(text, halo))
}

const COPPER_LABEL_HALO: f32 = 0.75;

/// Outline an annotation for contrast where it crosses both a plated opening and its copper.
fn outlined_copper_label(text: egui::epaint::TextShape, halo: Color32) -> egui::Shape {
    let offset = COPPER_LABEL_HALO;
    let mut shapes = Vec::with_capacity(5);
    for shift in [vec2(-offset, 0.), vec2(offset, 0.), vec2(0., -offset), vec2(0., offset)] {
        let mut outline = text.clone().with_override_text_color(halo);
        outline.pos += shift;
        shapes.push(egui::Shape::Text(outline));
    }
    shapes.push(egui::Shape::Text(text));
    egui::Shape::Vec(shapes)
}

#[cfg(test)]
mod net_label_tests;

#[cfg(test)]
mod reference_tests;

#[cfg(test)]
mod stroke_tests;

#[cfg(test)]
mod placement_tests;

#[cfg(test)]
mod slot_tests {
    use super::*;

    #[test]
    fn plated_openings_without_copper_hatch_only_for_commit() {
        let ctx = egui::Context::default();
        let center = Pos2::new(50., 50.);
        for plated_slot in [None, Some(([center - vec2(16., 0.), center + vec2(16., 0.)], 8.))] {
            let pad = PadDrawing {
                number: "1".into(),
                center,
                copper: None,
                color: None,
                contour: PadContour::Circle,
                drill_radius: Some(8.),
                plated_slot,
                through_hole: true,
                net: None,
            };
            for state in [PreviewState::Solid, PreviewState::DeferredDimmed, PreviewState::CommitHatched] {
                let mut output = ctx.run_ui(Default::default(), |ui| {
                    assert!(plated_opening(ui.painter(), ui.painter(), &pad, state));
                });
                output.textures_delta.clear();
                let stripes = output.shapes.iter().filter(|s| matches!(s.shape, Shape::LineSegment { .. })).count();
                assert_eq!(stripes > 0, state == PreviewState::CommitHatched);
                assert!(stripes <= crate::preview_style::MAX_HATCH_STROKES_PER_PRIMITIVE);
            }
        }
    }

    /// The painter draws physical slot ends and sides, not a round marker at the pad centre.
    #[test]
    fn tilted_slot_polygon_follows_the_projected_spine() {
        let ends = [Pos2::new(0., 0.), Pos2::new(30., 40.)];
        let polygon = slot_polygon(ends, 5.);
        let axis = (ends[1] - ends[0]).normalized();
        let normal = vec2(-axis.y, axis.x);
        let along = |v: egui::Vec2| (v.dot(axis), v.dot(normal));
        let (left, across, right, other_side) = polygon.iter().fold((0_f32, 0_f32, 0_f32, 0_f32), |(l, t, r, b), vertex| {
            let (x, y) = along(*vertex - ends[0]);
            (l.min(x), t.min(y), r.max(x), b.max(y))
        });
        for (actual, expected) in [(left, -5.), (across, -5.), (right, 55.), (other_side, 5.)] {
            assert!((actual - expected).abs() < 0.001);
        }
    }
}

/// Short diagonal strokes at the real polygon boundary distinguish zone intent from fill.
/// Screen-space spacing stays stable while panning; viewport clipping never creates fake edges.
pub fn zone_hatch(p: &Painter, points: &[Pos2], color: Color32) {
    zone_hatch_with_holes(p, points, &[], color);
}

/// Highlight a pour's closed outline or hole ring on the board canvas while stepping through
/// the Pour Inspector. Draws a translucent halo under a crisp selection-accented stroke without
/// edit handles so highlighting reads clearly over copper fills and never implies a mutable edit
/// selection.
pub fn pour_highlight_outline(p: &Painter, points: Vec<Pos2>, color: Color32) {
    if points.len() < 2 {
        return;
    }
    let accent = selected_copper(color, canvas_scheme::active().selection);
    p.add(egui::Shape::closed_line(points.clone(), Stroke::new(5.0, accent.gamma_multiply(0.32))));
    p.add(egui::Shape::closed_line(points, Stroke::new(2.2, accent)));
}

/// Screen-space half-width in points of the outer halo stroke drawn around a focused island.
pub const ISLAND_HIGHLIGHT_EDGE_PAD: f32 = 2.5;
/// Screen-space outer radius in points of the focused island's copper-point marker halo.
pub const ISLAND_HIGHLIGHT_MARKER_RADIUS: f32 = 8.0;

/// Highlight a single retained copper island's exact boundary edges (outer contour and holes)
/// together with a target marker at a verified point on its retained copper. Purely read-only
/// without edit handles.
pub fn island_highlight_edges(p: &Painter, edges: &[[Pos2; 2]], point: Option<Pos2>, color: Color32) {
    let accent = selected_copper(color, canvas_scheme::active().selection);
    let halo = Stroke::new(ISLAND_HIGHLIGHT_EDGE_PAD * 2.0, accent.gamma_multiply(0.35));
    let crisp = Stroke::new(2.2, accent);
    for &segment in edges {
        p.line_segment(segment, halo);
    }
    for &segment in edges {
        p.line_segment(segment, crisp);
    }
    if let Some(at) = point {
        let marker_halo_width = 3.0;
        p.circle_stroke(at, ISLAND_HIGHLIGHT_MARKER_RADIUS - marker_halo_width * 0.5, Stroke::new(marker_halo_width, accent.gamma_multiply(0.35)));
        p.circle_stroke(at, 4.5, Stroke::new(1.8, accent));
        p.circle_filled(at, 1.8, accent);
    }
}

/// Hatch the material between the exterior and any interior zone boundaries.
pub fn zone_hatch_with_holes(p: &Painter, points: &[Pos2], holes: &[Vec<Pos2>], color: Color32) {
    zone_hatch_segments_with_holes(points, holes, p.clip_rect(), |segment| {
        p.line_segment(segment, Stroke::new(0.7, color.gamma_multiply(0.5)));
    });
}

/// Scan globally phased 45-degree lines through the polygon, retaining only bounded end strokes.
/// Pairing half-open edge intersections handles concavity and either winding. Work is bounded
/// by the visible diagonal range and 512 scan lines, independently of offscreen polygon area.
#[cfg(test)]
fn zone_hatch_segments(points: &[Pos2], clip: Rect, emit: impl FnMut([Pos2; 2])) {
    zone_hatch_segments_with_holes(points, &[], clip, emit);
}

/// Pair crossings of the exterior and interior paths in the same scan.
fn zone_hatch_segments_with_holes(points: &[Pos2], holes: &[Vec<Pos2>], clip: Rect, mut emit: impl FnMut([Pos2; 2])) {
    const SPACING: f32 = 18.;
    const LENGTH: f32 = 18.;
    if points.len() < 3 {
        return;
    }
    let bounds = Rect::from_points(points).intersect(clip.expand(LENGTH));
    if !bounds.is_positive() {
        return;
    }
    let first = ((bounds.left() + bounds.top()) / SPACING).floor() * SPACING;
    let count = (((bounds.right() + bounds.bottom() - first) / SPACING).ceil() as usize).min(512);
    let mut intersections = Vec::with_capacity(points.len());
    for index in 0..count {
        let diagonal = first + index as f32 * SPACING;
        intersections.clear();
        let edges = std::iter::once(points)
            .chain(holes.iter().map(Vec::as_slice))
            .flat_map(|ring| ring.iter().zip(ring.iter().cycle().skip(1)).take(ring.len()));
        for (a, b) in edges {
            let (start, end) = (a.x + a.y, b.x + b.y);
            if (start <= diagonal && end > diagonal) || (end <= diagonal && start > diagonal) {
                intersections.push(a.x + (diagonal - start) * (b.x - a.x) / (end - start));
            }
        }
        intersections.sort_by(f32::total_cmp);
        for pair in intersections.as_chunks::<2>().0 {
            let a = egui::pos2(pair[0], diagonal - pair[0]);
            let b = egui::pos2(pair[1], diagonal - pair[1]);
            let delta = b - a;
            let length = delta.length();
            if length <= 2. * LENGTH {
                if Rect::from_two_pos(a, b).intersects(clip) {
                    emit([a, b]);
                }
            } else {
                let stub = delta * (LENGTH / length);
                for segment in [[a, a + stub], [b - stub, b]] {
                    if Rect::from_two_pos(segment[0], segment[1]).intersects(clip) {
                        emit(segment);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod zone_hatch_tests;

#[cfg(test)]
mod selection_tests {
    use super::*;

    /// Copper that lightening visibly changes keeps its hue; SolidCraft 95's yellow and lime,
    /// which lightening leaves almost as they are, take the scheme's selection colour.
    #[test]
    fn selected_copper_falls_back_to_the_selection_colour_when_lightening_cannot_show() {
        let white = Color32::WHITE;
        let red = Color32::from_rgb(200, 52, 52);
        assert_eq!(selected_copper(red, white), copper_emphasis(red, Some(true)));
        for copper in [Color32::from_rgb(255, 255, 0), Color32::from_rgb(0, 255, 0)] {
            assert_eq!(selected_copper(copper, white), white);
        }
        let scheme = canvas_scheme::follow_theme(Some("solidcraft-95"), false);
        assert_eq!(selected_copper(scheme.copper_front, scheme.selection), Color32::WHITE);
    }

    /// A layer drawn in the scheme's own selection colour, such as Green Phosphor's inner
    /// copper, keeps the lightened stroke instead of taking a selection colour identical to it.
    #[test]
    fn selected_copper_keeps_lightening_when_the_layer_is_the_selection_colour() {
        let phosphor = Color32::from_rgb(0x4d, 0xff, 0x79);
        assert_eq!(selected_copper(phosphor, phosphor), copper_emphasis(phosphor, Some(true)));
    }

    /// A marked test point is one closed ring over a halo in both themes; a proposed one is dashed.
    #[test]
    fn test_point_rings_tell_marked_from_proposed() {
        for dark in [true, false] {
            for proposed in [false, true] {
                let ctx = egui::Context::default();
                crate::install(&ctx);
                crate::theme::apply(&ctx, dark);
                let mut inks = None;
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    inks = Some((test_point_stroke(), canvas_scheme::active().background));
                    test_point_ring(ui.painter(), egui::pos2(50., 50.), 10., proposed);
                });
                out.textures_delta.clear();
                let (ink, halo) = inks.unwrap();
                assert_ne!(ink.color, halo);
                let circles = |color: Color32| {
                    let hits = |shape: &&egui::epaint::ClippedShape| matches!(&shape.shape, Shape::Circle(circle) if circle.stroke.color == color);
                    out.shapes.iter().filter(hits).count()
                };
                let dashes = out.shapes.iter().filter(|shape| matches!(shape.shape, Shape::Path(_))).count();
                assert_eq!((circles(halo), circles(ink.color), dashes), if proposed { (1, 0, 8) } else { (1, 1, 0) });
            }
        }
    }

    /// A many-sided outline keeps its line visible: handles shrink as it is zoomed out, then
    /// disappear. A corner with one distant neighbour and the ends of an open path stay full size.
    #[test]
    fn crowded_path_handles_shrink_then_disappear() {
        let circle = |radius: f32| -> Vec<Pos2> {
            (0..64).map(|i| egui::pos2(0., 0.) + radius * egui::Vec2::angled(i as f32 * std::f32::consts::TAU / 64.)).collect()
        };
        assert!(path_handle_sides(&circle(400.), true).iter().all(|side| *side == Some(HANDLE_SIDE)));
        assert!(path_handle_sides(&circle(100.), true).iter().all(|side| side.is_some_and(|side| (4.0..6.0).contains(&side))));
        assert!(path_handle_sides(&circle(30.), true).iter().all(Option::is_none));
        let open = path_handle_sides(&circle(30.), false);
        assert_eq!((open[0], open[1], open[63]), (Some(HANDLE_SIDE), None, Some(HANDLE_SIDE)));
        let chamfered = [egui::pos2(0., 0.), egui::pos2(100., 0.), egui::pos2(102., 2.), egui::pos2(102., 100.), egui::pos2(0., 100.)];
        assert!(path_handle_sides(&chamfered, true).iter().all(|side| *side == Some(HANDLE_SIDE)));
    }
}

#[cfg(test)]
mod refusal_label_tests {
    use super::*;

    /// A long refusal wraps into a block no wider than the refusal width, while a dimension chip
    /// of the same text stays on one line; a short refusal is as big as its dimension chip.
    #[test]
    fn long_refusals_wrap_at_the_refusal_width() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let long =
            "The tracks are 1.75 mm apart edge to edge, more than the 1 mm a coupled pair allows (4 track widths or 1 mm, whichever is larger)";
        let mut sizes = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let p = ui.painter().with_clip_rect(Rect::from_min_size(Pos2::ZERO, vec2(1200., 800.)));
            sizes = Some((
                refusal_label_size(&p, long),
                dimension_label_size(&p, long),
                refusal_label_size(&p, "Short"),
                dimension_label_size(&p, "Short"),
            ));
        });
        out.textures_delta.clear();
        let (refusal, dimension, short_refusal, short_dimension) = sizes.unwrap();
        let padding = Tokens::plain().space_8;
        assert!(refusal.x <= REFUSAL_WIDTH + padding, "{refusal:?}");
        assert!(refusal.y > dimension.y, "wrapped onto more lines: {refusal:?} vs {dimension:?}");
        assert!(dimension.x > REFUSAL_WIDTH + padding, "{dimension:?}");
        assert_eq!(short_refusal, short_dimension);
    }
}
