//! The sketch crate owns the geometry of dimension lines, gaps, arrows and text offsets.
//! The board owns the measured endpoints. Only the display position belongs to this pane.
use cad_values::Vec2;
use egui::{Id, Painter, Pos2, Rect, Response, Sense, Ui, pos2, vec2};
use solidcraft_sketch::{DimFrame, DimLayout, dim_layout, encode_text};

fn sketch(p: Pos2) -> Vec2 {
    Vec2::new(f64::from(p.x), f64::from(p.y))
}

fn screen(p: Vec2) -> Pos2 {
    pos2(p.x as f32, p.y as f32)
}

/// A screen-space frame lets the sketch renderer size leaders in points at any board zoom.
pub(super) fn linear(a: Pos2, b: Pos2) -> DimFrame {
    let dir = (b - a).normalized();
    DimFrame::Linear { p0: sketch(a), p1: sketch(b), dir: Vec2::new(dir.x.into(), dir.y.into()) }
}

/// Render the sketch's output in the active board theme. No dimension geometry is saved here.
fn paint(p: &Painter, layout: &DimLayout, text: &str) {
    let ink = pcbcraft_chrome::canvas_scheme::active().selection;
    for run in &layout.lines {
        p.add(egui::Shape::line(run.iter().copied().map(screen).collect(), egui::Stroke::new(1., ink)));
    }
    for &(tip, dir) in &layout.arrows {
        let t = screen(tip);
        let back = screen(tip - dir * 7.);
        let wing = vec2(dir.y as f32, -dir.x as f32) * 3.;
        p.add(egui::Shape::convex_polygon(vec![t, back + wing, back - wing], ink, egui::Stroke::NONE));
    }
    pcbcraft_chrome::board::dimension_label(p, screen(layout.text), text);
}

/// Only the ink takes a line drag. A diagonal's bounding box must leave the board accessible.
fn line_hit(layout: &DimLayout, at: Pos2) -> bool {
    layout.lines.iter().skip(layout.extensions).any(|run| {
        run.windows(2).any(|pair| {
            let (a, b) = (screen(pair[0]), screen(pair[1]));
            crate::path_edit::projection(at, a, b).1 <= 4.
        })
    })
}

/// Return the same draggable target as a linear dimension, with a radial frame.
pub(super) fn diameter(ui: &mut Ui, p: &Painter, id: Id, center: Pos2, radius: f32, text: &str, interactive: bool) -> (Rect, DimFrame) {
    let frame = DimFrame::Radial { center: sketch(center), radius: radius.into(), diameter: true, arc: None };
    let size = pcbcraft_chrome::board::dimension_label_size(p, text);
    let initial = Rect::from_center_size(center + vec2(1., -1.).normalized() * (radius + size.x * 0.6 + 18.), size);
    let bounds = show(ui, p, id, frame, initial, text, interactive);
    (bounds, frame)
}

/// Keep a dragged offset in the measured frame. SolidCraft flips arrows as space runs out.
pub(super) fn show(ui: &mut Ui, p: &Painter, id: Id, frame: DimFrame, chip: Rect, text: &str, editable: bool) -> Rect {
    let half = Vec2::new(f64::from(chip.width()) * 0.5, f64::from(chip.height()) * 0.5);
    let offset = ui.data(|d| d.get_temp::<Vec2>(id)).unwrap_or_else(|| encode_text(&frame, sketch(chip.center())));
    let layout = dim_layout(&frame, Some(offset), 1., half);
    let center = screen(layout.text);
    let bounds = Rect::from_center_size(center, chip.size());
    // Leave the centre grip and curve available even where the leader crosses them.
    let on_shape = |at: Pos2| match frame {
        DimFrame::Radial { center, radius, .. } => {
            let r = screen(center).distance(at);
            r <= 6. || (r - radius as f32).abs() <= 5.
        }
        _ => false,
    };
    let line = id.with("line");
    if editable
        && let Some(at) = ui.input(|i| i.pointer.hover_pos())
        && p.clip_rect().contains(at)
        && (ui.ctx().is_being_dragged(line) || (!on_shape(at) && !bounds.contains(at) && line_hit(&layout, at)))
    {
        let hit = ui.interact(Rect::from_center_size(at, vec2(10., 10.)), line, Sense::CLICK | Sense::DRAG).on_hover_cursor(egui::CursorIcon::Grab);
        drag(ui, &hit, id, frame, center);
    }
    paint(p, &layout, text);
    bounds
}

/// Start from the original label centre even when grabbed by its leader.
pub(super) fn drag(ui: &Ui, hit: &Response, id: Id, frame: DimFrame, center: Pos2) {
    if let Some(delta) = hit.total_drag_delta() {
        let start = id.with("grab");
        let at = ui.data_mut(|d| {
            if hit.drag_started() {
                d.insert_temp(start, center);
            }
            d.get_temp::<Pos2>(start).unwrap_or(center) + delta
        });
        let at = ui.clip_rect().shrink(12.).clamp(at);
        let next = encode_text(&frame, sketch(at));
        if ui.data(|d| d.get_temp::<Vec2>(id)) != Some(next) {
            ui.data_mut(|d| d.insert_temp(id, next));
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use solidcraft_sketch::{ConstraintKind as C, Sketch, SolveStatus, solve};

    /// Qualify the shared solver for a cutout constrained by diameter at a fixed centre.
    #[test]
    fn diameter_drives_a_round_cutout() {
        let mut sk = Sketch::new();
        let circle = sk.add_circle(Vec2::ZERO, 2., Some(0), None).unwrap();
        sk.add_constraint(C::Diameter { c: circle, value: 6. }, None).unwrap();
        assert!(matches!(solve(&mut sk).status, SolveStatus::Solved));
        assert!((sk.radius(circle).unwrap() - 3.).abs() < 1e-6);
        assert_eq!(sk.point(0), Some(Vec2::ZERO));
    }

    /// The arc endpoints share the adjacent edges' points, so a new radius moves both joins.
    #[test]
    fn radius_moves_tangent_points_on_board_edges() {
        let mut sk = Sketch::new();
        let a = Vec2::new(8., 0.);
        let b = Vec2::new(10., 2.);
        let top = sk.add_line(Vec2::ZERO, a, None, None, None).unwrap();
        let right = sk.add_line(b, Vec2::new(10., 10.), None, None, None).unwrap();
        let (start, i) = sk.curves[top].kind.ends().unwrap();
        let (j, end) = sk.curves[right].kind.ends().unwrap();
        let arc = sk.add_arc(Vec2::new(8., 2.), a, b, [None, Some(i), Some(j)], None).unwrap();
        for kind in [
            C::Fix { p: start },
            C::Fix { p: end },
            C::LineAngle { l: top, value: 0. },
            C::LineAngle { l: right, value: std::f64::consts::FRAC_PI_2 },
            C::Radius { c: arc, value: 3. },
            C::Tangent { a: top, b: arc },
            C::Tangent { a: right, b: arc },
        ] {
            sk.add_constraint(kind, None).unwrap();
        }
        assert!(matches!(solve(&mut sk).status, SolveStatus::Solved));
        let (u, v) = (sk.point(i).unwrap(), sk.point(j).unwrap());
        assert!((u.x - 7.).hypot(u.y) < 1e-6);
        assert!((v.x - 10.).hypot(v.y - 3.) < 1e-6);
    }
}
