//! Place › Dimension: pick a feature of a part or the board origin, then a feature of another
//! part, and the two picks become a placement dimension through `pcb.add_relation`, the same
//! command MCP clients send. With Driving on, the engine decides the outcome: a free axis is set,
//! an implied dimension is added as a reference, and a second setter is refused with the existing
//! dimension named; the status bar then offers Add as reference. The status bar names the first
//! pick while it is kept, a second pick the engine refuses leaves the first pick in place for
//! another try, and an added dimension is confirmed with its features and value until the next
//! edit. Esc drops the first pick, then leaves the tool. Added dimensions are not drawn on the
//! canvas yet.
use crate::{canvas_camera::Camera, editor_view::ViewInput};
use egui::{Rect, Response, Ui};
use pcbcraft_engine::schematic::Point;
use serde_json::{Value, json};

/// The screen distance, in points, within which a click picks the board origin.
const ORIGIN_PICK_PX: f32 = 10.;

/// Dimension tool state for one board view.
#[derive(Debug, Default)]
pub(super) struct Dimension {
    pub(super) tool: bool,
    /// Add the next dimension as driving.
    pub(super) driving: bool,
    /// The first pick: its native reference, where it is and its name.
    first: Option<(Value, Point, String)>,
    /// The parameters of a driving add the engine refused for a set axis, and the refusal text.
    /// The status bar offers them again as a reference while that text is the message shown.
    pub(super) refused: Option<(Value, String)>,
    /// The confirmation of the last added dimension and the project revision it was added at.
    added: Option<(u64, String)>,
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
    /// Esc drops the first pick or the offer shown beside `message` first, then leaves the
    /// tool. A kept refusal whose message is no longer shown is dropped without using the key.
    /// Returns false when idle.
    pub(super) fn escape(&mut self, message: Option<&str>) -> bool {
        let picked = self.first.take().is_some();
        let offered = message.is_some_and(|message| self.offered(message));
        if self.refused.take().is_some() && offered || picked {
            return true;
        }
        std::mem::take(&mut self.tool)
    }
    /// Whether Add as reference is offered: `message` is still the refusal of the kept add.
    pub(super) fn offered(&self, message: &str) -> bool {
        self.refused.as_ref().is_some_and(|(_, refusal)| refusal == message)
    }
    /// The status bar text while the tool is armed: the first pick while it is kept, else the
    /// two steps.
    pub(super) fn status(&self) -> String {
        match &self.first {
            Some((_, _, name)) => format!("Dimension · First pick: {name} · Click a feature of another part · Esc drops the pick"),
            None => "Dimension · Click a part feature or the board origin, then a feature of another part · Esc cancels".into(),
        }
    }
    /// The name of the kept first pick.
    pub(super) fn first_name(&self) -> Option<&str> {
        self.first.as_ref().map(|(_, _, name)| name.as_str())
    }
    /// Drop the first pick once the engine has taken the pair, added or offered as a reference.
    pub(super) fn finish(&mut self) {
        self.first = None;
    }
    /// Keep the confirmation of a dimension added at project `revision`.
    pub(super) fn confirm(&mut self, revision: u64, text: String) {
        self.added = Some((revision, text));
    }
    /// The confirmation of the last added dimension while the project is still at the revision
    /// it was added at; any later edit or undo ends it.
    pub(super) fn confirmation(&self, revision: u64) -> Option<&str> {
        self.added.as_ref().filter(|(at, _)| *at == revision).map(|(_, text)| text.as_str())
    }
    /// Whether the tool owns canvas input.
    pub(super) fn busy(&self) -> bool {
        self.tool
    }
    /// Move the kept first pick to where its feature is now, since a live edit may have moved
    /// it since the pick. `catalog` lists the features of a footprint, or the board origin for
    /// `None`. A first pick whose feature is gone is dropped; returns false then.
    pub(super) fn refresh(&mut self, catalog: impl FnOnce(Option<&str>) -> Value) -> bool {
        let Some((reference, at, _)) = &mut self.first else { return true };
        let fp = reference["fp"].as_u64().map(|fp| format!("footprint-{fp}"));
        let rows = catalog(fp.as_deref());
        let current = rows["features"].as_array().into_iter().flatten().find(|row| row["reference"] == *reference);
        match current.and_then(|row| anchor(&row["witness"])) {
            Some(point) => *at = point,
            None => self.first = None,
        }
        self.first.is_some()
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
/// whether the tool used the input, and the click to resolve against the feature catalog. The
/// click keeps the pointer's own place: the catalog ranks features, so no snap may move it.
pub(super) fn interact(
    response: &Response,
    camera: &Camera,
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
            at: camera.unsnapped(pointer, rect),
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

/// Name a catalog reference for the status bar, e.g. "R1 pad 1 center"; `part` is the designator
/// of the footprint it names, unused for the board origin.
pub(super) fn name(reference: &Value, part: &str) -> String {
    let pad = reference["pad"].as_str().unwrap_or_default();
    let corner = match reference["corner"].as_str().unwrap_or_default() {
        "ll" => "lower-left",
        "lr" => "lower-right",
        "ur" => "upper-right",
        "ul" => "upper-left",
        other => other,
    };
    let side = reference["side"].as_str().unwrap_or_default();
    match reference["tag"].as_str().unwrap_or_default() {
        "board.origin" => "board origin".into(),
        "fp.origin" => format!("{part} origin"),
        "pad.center" => format!("{part} pad {pad} center"),
        "pad.corner" => format!("{part} pad {pad} {corner} corner"),
        "pad.edge" => format!("{part} pad {pad} {side} edge"),
        "courtyard.edge" => format!("{part} courtyard edge"),
        tag => format!("{part} {tag}"),
    }
}

/// Whether a catalog reference is a pad or courtyard edge rather than a point.
fn is_edge(reference: &Value) -> bool {
    reference["tag"].as_str().is_some_and(|tag| tag.ends_with(".edge"))
}

impl Dimension {
    /// Take a resolved pick and its name. The first one is kept; the second one returns the
    /// `pcb.add_relation` parameters: a gap between two edges, point-to-edge with one edge, and
    /// between two points vertical when they are further apart in Y than in X, else horizontal.
    /// The first pick stays until [`Self::finish`], so a refused pair can be picked again.
    pub(super) fn pick(&mut self, pick: (Value, Point), name: String) -> Option<Value> {
        let Some((first, from, _)) = &self.first else {
            self.first = Some((pick.0, pick.1, name));
            return None;
        };
        let (second, to) = pick;
        let kind = match (is_edge(first), is_edge(&second)) {
            (true, true) => "gap",
            (true, false) | (false, true) => "point_edge",
            _ if (to.x_nm - from.x_nm).abs() >= (to.y_nm - from.y_nm).abs() => "horizontal",
            _ => "vertical",
        };
        let mut params = json!({"relation":{"kind":kind,"refs":[first,second]}});
        if self.driving {
            params["driving"] = json!(true);
        }
        Some(params)
    }
}

/// Paint the pointer, where a click ranks the features, and the first pick with its name while
/// the tool is armed.
pub(super) fn paint(ui: &Ui, rect: Rect, camera: &Camera, state: &Dimension) {
    if !state.tool {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    if let Some(pointer) = ui.input(|input| input.pointer.hover_pos()).filter(|point| rect.contains(*point)) {
        pcbcraft_chrome::board::drawing_target(&painter, camera.screen(camera.unsnapped(pointer, rect), rect));
    }
    if let Some((_, at, name)) = &state.first {
        let at = camera.screen(*at, rect);
        pcbcraft_chrome::board::drawing_target(&painter, at);
        painter.text(at + egui::vec2(8., -8.), egui::Align2::LEFT_BOTTOM, name, egui::FontId::proportional(12.), ui.visuals().strong_text_color());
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

    /// Edge picks take the kinds their references allow: one edge gives a point-to-edge
    /// dimension in either order, two edges a gap, and two points an axis by the larger offset.
    #[test]
    fn edge_picks_take_the_edge_kinds() {
        let point = json!({"tag":"board.origin"});
        let edge = json!({"tag":"pad.edge","fp":1});
        let courtyard = json!({"tag":"courtyard.edge","fp":2});
        let kind = |a: &Value, b: &Value| {
            let mut state = Dimension::default();
            assert_eq!(state.pick((a.clone(), Point { x_nm: 0, y_nm: 0 }), "a".into()), None);
            state.pick((b.clone(), Point { x_nm: 5, y_nm: 1 }), "b".into()).map(|params| params["relation"]["kind"].clone())
        };
        assert_eq!(kind(&point, &edge), Some(json!("point_edge")));
        assert_eq!(kind(&edge, &point), Some(json!("point_edge")));
        assert_eq!(kind(&edge, &courtyard), Some(json!("gap")));
        assert_eq!(kind(&point, &point), Some(json!("horizontal")));
    }

    /// Each catalog tag is named with its part's designator, and the board origin without one.
    #[test]
    fn picks_are_named_for_the_status_bar() {
        let named = |reference: Value| name(&reference, "R1");
        assert_eq!(named(json!({"tag":"board.origin"})), "board origin");
        assert_eq!(named(json!({"tag":"fp.origin","fp":1})), "R1 origin");
        assert_eq!(named(json!({"tag":"pad.center","fp":1,"pad":"2"})), "R1 pad 2 center");
        assert_eq!(named(json!({"tag":"pad.corner","fp":1,"pad":"1","corner":"ul"})), "R1 pad 1 upper-left corner");
        assert_eq!(named(json!({"tag":"pad.edge","fp":1,"pad":"1","side":"top"})), "R1 pad 1 top edge");
        assert_eq!(named(json!({"tag":"courtyard.edge","fp":1,"rect":0})), "R1 courtyard edge");
    }

    /// A second pick leaves the first one kept until the pair is finished, and a confirmation
    /// ends with the revision it was added at.
    #[test]
    fn the_first_pick_stays_until_the_pair_is_finished() {
        let mut state = Dimension::default();
        let pad = json!({"tag":"pad.center","fp":1,"pad":"1"});
        assert_eq!(state.pick((pad.clone(), Point { x_nm: 0, y_nm: 0 }), "R1 pad 1 center".into()), None);
        assert!(state.pick((pad.clone(), Point { x_nm: 5, y_nm: 0 }), "R1 pad 2 center".into()).is_some());
        assert_eq!(state.first_name(), Some("R1 pad 1 center"));
        state.finish();
        assert_eq!(state.first_name(), None);
        state.confirm(7, "Added".into());
        assert_eq!((state.confirmation(7), state.confirmation(8)), (Some("Added"), None));
    }
}
