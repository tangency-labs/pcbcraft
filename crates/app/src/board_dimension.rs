//! Place › Dimension: pick a feature of a part or the board origin, then a feature of another
//! part, and the two picks become a placement dimension through `pcb.add_relation`, the same
//! command MCP clients send. With Driving on, the engine decides the outcome: a free axis is set,
//! an implied dimension is added as a reference, and a second setter is refused with the existing
//! dimension named; the status bar then offers Add as reference. Esc drops the first pick, then
//! leaves the tool. Added dimensions are not drawn on the canvas yet.
use crate::{canvas_camera::Camera, editor_view::ViewInput};
use egui::{Rect, Response, Ui};
use pcbcraft_engine::{board::view::BoardView, schematic::Point};
use serde_json::{Value, json};

/// The screen distance, in points, within which a click picks the board origin.
const ORIGIN_PICK_PX: f32 = 10.;

/// Dimension tool state for one board view.
#[derive(Debug, Default)]
pub(super) struct Dimension {
    pub(super) tool: bool,
    /// Add the next dimension as driving.
    pub(super) driving: bool,
    /// The first pick: its native reference and where it is.
    first: Option<(Value, Point)>,
    /// The parameters of a driving add the engine refused for a set axis, and the refusal text.
    /// The status bar offers them again as a reference while that text is the message shown.
    pub(super) refused: Option<(Value, String)>,
}

impl Dimension {
    /// Arm the tool with no pick, keeping the Driving choice.
    pub(super) fn start(&mut self) {
        *self = Self { tool: true, driving: self.driving, ..Self::default() };
    }
    /// Leave the tool and drop any pick, keeping the Driving choice.
    pub(super) fn cancel(&mut self) {
        *self = Self { driving: self.driving, ..Self::default() };
    }
    /// Esc drops the first pick or the refused offer first, then leaves the tool. Returns false
    /// when idle.
    pub(super) fn escape(&mut self) -> bool {
        let picked = self.first.take().is_some();
        if self.refused.take().is_some() || picked {
            return true;
        }
        std::mem::take(&mut self.tool)
    }
    /// Whether Add as reference is offered: `message` is still the refusal of the kept add.
    pub(super) fn offered(&self, message: &str) -> bool {
        self.refused.as_ref().is_some_and(|(_, refusal)| refusal == message)
    }
    /// Whether the tool owns canvas input.
    pub(super) fn busy(&self) -> bool {
        self.tool
    }
}

/// One click of the armed tool: where it landed, the part under it and the origin pick radius.
#[derive(Debug)]
pub(super) struct Click {
    pub(super) source: ViewInput,
    pub(super) at: Point,
    pub(super) footprint: Option<String>,
    pub(super) origin_radius_nm: f64,
}

/// Turn a click while the tool is armed into a [`Click`]; right-click leaves the tool. Returns
/// whether the tool used the input, and the click to resolve against the feature catalog.
pub(super) fn interact(
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &mut Dimension,
    enabled: bool,
    source: Option<ViewInput>,
    footprint_at: impl Fn(egui::Pos2) -> Option<String>,
) -> (bool, Option<Click>) {
    if !state.tool {
        return (false, None);
    }
    if !enabled {
        return (true, None);
    }
    if crate::board_canvas::secondary_pressed_here(response) {
        state.cancel();
        return (true, None);
    }
    let rect = response.rect;
    let click = response.clicked().then(|| response.hover_pos()).flatten().zip(source).map(|(pointer, source)| {
        let millimetre = camera.screen(Point { x_nm: 1_000_000, y_nm: 0 }, rect).distance(camera.screen(Point { x_nm: 0, y_nm: 0 }, rect));
        Click {
            source,
            at: crate::board_tracks::copper_target(pointer, camera, rect, view),
            footprint: footprint_at(pointer),
            origin_radius_nm: f64::from(ORIGIN_PICK_PX) * 1_000_000. / f64::from(millimetre.max(f32::EPSILON)),
        }
    });
    (true, click)
}

/// The distance from `at` to a catalog witness: a point, or the nearest point of a segment.
fn distance(at: Point, witness: &Value) -> Option<f64> {
    let point = |value: &Value| Some((value["x_nm"].as_i64()? as f64, value["y_nm"].as_i64()? as f64));
    let (x, y) = (at.x_nm as f64, at.y_nm as f64);
    let (ax, ay) = point(witness.get("at").or_else(|| witness.get("a"))?)?;
    let (bx, by) = witness.get("b").map_or(Some((ax, ay)), point)?;
    let (dx, dy) = (bx - ax, by - ay);
    let length = dx * dx + dy * dy;
    let t = if length > 0. { (((x - ax) * dx + (y - ay) * dy) / length).clamp(0., 1.) } else { 0. };
    Some((x - ax - t * dx).hypot(y - ay - t * dy))
}

/// The witness's own point: a point feature, or the middle of an edge.
fn anchor(witness: &Value) -> Option<Point> {
    let point = |value: &Value| Some(Point { x_nm: value["x_nm"].as_i64()?, y_nm: value["y_nm"].as_i64()? });
    let a = point(witness.get("at").or_else(|| witness.get("a"))?)?;
    let b = witness.get("b").map_or(Some(a), point)?;
    Some(Point { x_nm: a.x_nm + (b.x_nm - a.x_nm) / 2, y_nm: a.y_nm + (b.y_nm - a.y_nm) / 2 })
}

/// Pick the catalog feature nearest the click: one of the clicked part's features, or the board
/// origin when the click is within the pick radius of it.
pub(super) fn nearest(click: &Click, origin: &Value, part: &Value) -> Option<(Value, Point)> {
    let rows = |catalog: &Value| catalog["features"].as_array().cloned().unwrap_or_default();
    let origin = rows(origin).into_iter().filter(|row| distance(click.at, &row["witness"]).is_some_and(|d| d <= click.origin_radius_nm));
    rows(part)
        .into_iter()
        .chain(origin)
        .filter_map(|row| Some((distance(click.at, &row["witness"])?, row)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .and_then(|(_, row)| Some((row["reference"].clone(), anchor(&row["witness"])?)))
}

impl Dimension {
    /// Take a resolved pick. The first one is kept; the second one returns the
    /// `pcb.add_relation` parameters, horizontal when the picks are further apart in X than in Y.
    pub(super) fn pick(&mut self, pick: (Value, Point)) -> Option<Value> {
        let Some((first, from)) = self.first.take() else {
            self.first = Some(pick);
            return None;
        };
        let (second, to) = pick;
        let kind = if (to.x_nm - from.x_nm).abs() >= (to.y_nm - from.y_nm).abs() { "horizontal" } else { "vertical" };
        let mut params = json!({"relation":{"kind":kind,"refs":[first,second]}});
        if self.driving {
            params["driving"] = json!(true);
        }
        Some(params)
    }
}

/// Paint the snapped pointer and the first pick while the tool is armed.
pub(super) fn paint(ui: &Ui, rect: Rect, camera: &Camera, view: BoardView<'_>, state: &Dimension) {
    if !state.tool {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    if let Some(pointer) = ui.input(|input| input.pointer.hover_pos()).filter(|point| rect.contains(*point)) {
        pcbcraft_chrome::board::drawing_target(&painter, camera.screen(crate::board_tracks::copper_target(pointer, camera, rect, view), rect));
    }
    if let Some((_, at)) = &state.first {
        pcbcraft_chrome::board::drawing_target(&painter, camera.screen(*at, rect));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A segment witness is measured to its nearest point, and its anchor is its middle.
    #[test]
    fn edges_are_measured_to_their_nearest_point() {
        let edge = json!({"kind":"segment","a":{"x_nm":0,"y_nm":0},"b":{"x_nm":0,"y_nm":10}});
        assert_eq!(distance(Point { x_nm: 3, y_nm: 20 }, &edge), Some(3f64.hypot(10.)));
        assert_eq!(distance(Point { x_nm: 3, y_nm: 4 }, &edge), Some(3.));
        assert_eq!(anchor(&edge), Some(Point { x_nm: 0, y_nm: 5 }));
    }
}
