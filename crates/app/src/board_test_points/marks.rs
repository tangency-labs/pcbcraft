//! Marking one pad or via as a test point by hand: the Properties field and the rows of the
//! canvas context menu. Both return the parameters of one `pcb.set_test_point` call.
use super::PURPOSES;
use crate::ViewId;
use egui::Ui;
use pcbcraft_chrome::{automation, controls, menu::MenuItem, properties, shell, workspace::ToolIcon};
use pcbcraft_engine::board::{
    Pad,
    setup::Side,
    test_points::{Flags, ProbeFaces, Sides},
    view::{BoardView, FootprintView},
};
use serde_json::{Value, json};
use uuid::Uuid;

/// The sides one purpose can have, with their stable keys and labels.
const CHOICES: [(Option<Sides>, &str, &str); 4] =
    [(None, "none", "None"), (Some(Sides::Top), "top", "Top"), (Some(Sides::Bottom), "bottom", "Bottom"), (Some(Sides::Both), "both", "Both")];

/// A pad or via that can carry marks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Object {
    Pad { footprint: String, pad: String },
    Via(Uuid),
}

impl Object {
    /// The object behind a placed pad's address, unless it is a legacy marker without a land.
    pub(crate) fn pad(pad: Pad, board: BoardView<'_>) -> Option<Self> {
        let address = pad.inspect();
        let (footprint, pad) = address["footprint"].as_str().zip(address["pad"].as_str())?;
        board.pad_properties(footprint, pad)?;
        Some(Self::Pad { footprint: footprint.to_owned(), pad: pad.to_owned() })
    }

    /// Parameters that set `purpose` to `sides`, or clear it, without board and revision.
    pub(crate) fn request(&self, purpose: &str, sides: Option<Sides>) -> Value {
        let target = match self {
            Self::Pad { footprint, pad } => json!({"kind":"pad","footprint":footprint,"pad":pad}),
            Self::Via(via) => json!({"kind":"via","via":via}),
        };
        json!({"target":target,"purpose":purpose,"sides":sides})
    }

    /// The marks on this object, and the faces a probe can reach. `footprints` must hold the
    /// pad's footprint. `None` once the object is gone.
    fn marks(&self, board: BoardView<'_>, footprints: &[FootprintView<'_>]) -> Option<(Flags, ProbeFaces)> {
        match self {
            Self::Pad { footprint, pad } => {
                let placed = footprints.iter().find(|placed| placed.id == *footprint)?;
                let flags = board.pad_test_points(footprint).and_then(|marks| marks.get(pad)).copied().unwrap_or_default();
                Some((flags, board.pad_probe_faces(placed, pad)))
            }
            Self::Via(id) => {
                let via = board.vias().iter().find(|via| via.id == *id)?;
                Some((via.test_points, board.via_probe_faces(via)))
            }
        }
    }

    /// The prefix of this object's Properties targets.
    fn handle(&self, view: ViewId) -> String {
        match self {
            Self::Pad { footprint, pad } => format!("test_point:{}:{footprint}:{pad}", view.0),
            Self::Via(via) => format!("test_point:{}:{via}", view.0),
        }
    }
}

/// The side a new mark gets: one with open copper before one the solder mask covers, and with a
/// choice of two the side of the active layer, or the bottom as in the Test Points form. `None`
/// without copper on either face.
fn default_side(faces: ProbeFaces, active: Option<Side>) -> Option<Sides> {
    let order = if active == Some(Side::Front) { [(0, Sides::Top), (1, Sides::Bottom)] } else { [(1, Sides::Bottom), (0, Sides::Top)] };
    [faces.open, faces.copper].into_iter().find_map(|reached| order.into_iter().find(|(face, _)| reached[*face]).map(|(_, side)| side))
}

/// The context menu rows for `object`: mark it for the assembled board, or remove a mark it has.
/// With both purposes marked there is one Remove row for each, so every change is one undo step.
/// Rows publish `canvas_menu:VIEW:board:test_point:…`. Returns the chosen change.
pub(crate) fn menu(
    ui: &mut Ui,
    view: ViewId,
    object: &Object,
    board: BoardView<'_>,
    footprints: &[FootprintView<'_>],
    active: Option<Side>,
) -> Option<Value> {
    let (flags, faces) = object.marks(board, footprints)?;
    let row = |ui: &mut Ui, label: &str, key: &str, enabled: bool| {
        let handle = format!("canvas_menu:{}:board:test_point:{key}", view.0);
        MenuItem::new(label).tool_icon(ToolIcon::Pad).named(&handle).enabled(enabled).show(ui)
    };
    match (flags.assembly, flags.fabrication) {
        (None, None) => {
            let side = default_side(faces, active);
            row(ui, "Mark as Test Point", "mark", side.is_some()).then(|| object.request("assembly", side))
        }
        (Some(_), None) => row(ui, "Remove Test Point", "remove", true).then(|| object.request("assembly", None)),
        (None, Some(_)) => row(ui, "Remove Test Point", "remove", true).then(|| object.request("fabrication", None)),
        (Some(_), Some(_)) => {
            for (purpose, label) in [("assembly", "Remove Assembled Board Test Point"), ("fabrication", "Remove Bare Board Test Point")] {
                if row(ui, label, &format!("remove_{purpose}"), true) {
                    return Some(object.request(purpose, None));
                }
            }
            None
        }
    }
}

/// Whether a menu or field offers `choice`: only faces with copper, and always the current one.
fn offered(choice: Option<Sides>, current: Option<Sides>, faces: ProbeFaces) -> bool {
    let [top, bottom] = faces.copper;
    choice == current
        || match choice {
            None => true,
            Some(Sides::Top) => top,
            Some(Sides::Bottom) => bottom,
            Some(Sides::Both) => top && bottom,
        }
}

/// Whether some marked face has no open copper for a probe.
fn covered(flags: Flags, faces: ProbeFaces) -> bool {
    let [top, bottom] = faces.open;
    [flags.assembly, flags.fabrication].into_iter().flatten().any(|sides| match sides {
        Sides::Top => !top,
        Sides::Bottom => !bottom,
        Sides::Both => !(top && bottom),
    })
}

/// The "Test point" field of a selected pad or via: the probed side for each purpose. Publishes
/// `test_point:VIEW:…:PURPOSE` and `…:PURPOSE:SIDE` per choice. Returns the changed purpose.
/// `footprints` must hold a pad's footprint.
pub(crate) fn field(ui: &mut Ui, view: ViewId, object: &Object, board: BoardView<'_>, footprints: &[FootprintView<'_>]) -> Option<Value> {
    let (flags, faces) = object.marks(board, footprints)?;
    let handle = object.handle(view);
    let mut edit = None;
    ui.label("Test point");
    properties::label_column(ui, ui.available_width() * 0.5, |ui| {
        for (purpose, key, label) in PURPOSES {
            let current = if purpose == "assembly" { flags.assembly } else { flags.fabrication };
            let mut chosen = current;
            let scope = format!("{handle}:{key}");
            let shown = CHOICES.iter().find(|(sides, _, _)| *sides == current).map_or("None", |(_, _, text)| *text);
            properties::field(ui, label, |ui| {
                let menu = controls::Choice::from_id_salt(scope.clone()).selected_text(shown).width(ui.available_width()).show_ui(ui, |ui| {
                    for (sides, side, text) in CHOICES.into_iter().filter(|(sides, _, _)| offered(*sides, current, faces)) {
                        let row = ui.selectable_value(&mut chosen, sides, text);
                        automation::publish(ui, &row, format!("{scope}:{side}"));
                    }
                });
                let name = format!("Test point, {}", label.to_lowercase());
                menu.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), name.clone()));
                automation::publish(ui, &menu.response, &scope);
            });
            if chosen != current {
                edit = Some(object.request(purpose, chosen));
            }
        }
    });
    if covered(flags, faces) {
        ui.add(egui::Label::new(shell::dim("A marked side has no open copper.")).wrap());
    }
    edit
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Open copper decides the side of a new mark, then the active layer, then the bottom.
    #[test]
    fn a_new_mark_prefers_open_copper_then_the_active_side() {
        let faces = |copper, open| ProbeFaces { copper, open };
        let both = faces([true; 2], [true; 2]);
        assert_eq!(default_side(both, None), Some(Sides::Bottom));
        assert_eq!(default_side(both, Some(Side::Front)), Some(Sides::Top));
        assert_eq!(default_side(faces([true; 2], [false, true]), Some(Side::Front)), Some(Sides::Bottom));
        assert_eq!(default_side(faces([true, false], [false; 2]), None), Some(Sides::Top));
        assert_eq!(default_side(ProbeFaces::default(), None), None);
    }

    /// Only faces with copper are offered, beside the value the object already has.
    #[test]
    fn choices_follow_the_copper_and_keep_the_current_value() {
        let top = ProbeFaces { copper: [true, false], open: [true, false] };
        let offers = |current| CHOICES.map(|(choice, _, _)| offered(choice, current, top));
        assert_eq!(offers(None), [true, true, false, false]);
        assert_eq!(offers(Some(Sides::Bottom)), [true, true, true, false]);
        assert!(covered(Flags { assembly: Some(Sides::Both), fabrication: None }, top));
        assert!(!covered(Flags { assembly: Some(Sides::Top), fabrication: None }, top));
    }
}
