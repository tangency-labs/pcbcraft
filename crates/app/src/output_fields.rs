//! Form fields shared by the windows that write board files: the output origin and the layer list.
use egui::Ui;
use pcbcraft_chrome::{controls, properties, settings, shell, units};
use pcbcraft_engine::board::{
    origin::Anchor,
    setup::{Layer, LayerPurpose},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Board,
    Zero,
    LowerLeft,
    Point,
}

/// The origin choice and the text of its fixed point, which is read only when it is chosen.
#[derive(Debug)]
pub(super) struct OriginField {
    choice: Choice,
    x: String,
    y: String,
}

impl OriginField {
    /// Show a stored origin; `None` is the board's placement origin.
    pub(super) fn new(origin: Option<Anchor>) -> Self {
        let (choice, x, y) = match origin {
            None => (Choice::Board, 0, 0),
            Some(Anchor::BoardZero) => (Choice::Zero, 0, 0),
            Some(Anchor::OutlineLowerLeft) => (Choice::LowerLeft, 0, 0),
            Some(Anchor::Point { x_nm, y_nm }) => (Choice::Point, x_nm, y_nm),
        };
        Self { choice, x: units::edit_label(x, units::Unit::Mm), y: units::edit_label(y, units::Unit::Mm) }
    }

    /// The chosen origin, with a fixed point in the board's own coordinate frame.
    ///
    /// # Errors
    /// Names the coordinate that is not a length.
    pub(super) fn anchor(&self) -> Result<Option<Anchor>, String> {
        Ok(match self.choice {
            Choice::Board => None,
            Choice::Zero => Some(Anchor::BoardZero),
            Choice::LowerLeft => Some(Anchor::OutlineLowerLeft),
            Choice::Point => {
                let x_nm = units::parse_length(&self.x, units::Unit::Mm).map_err(|error| format!("Origin X: {error}"))?;
                let y_nm = units::parse_length(&self.y, units::Unit::Mm).map_err(|error| format!("Origin Y: {error}"))?;
                Some(Anchor::Point { x_nm, y_nm })
            }
        })
    }

    /// Draw the fields with targets under `scope`. Returns whether something changed.
    pub(super) fn show(&mut self, ui: &mut Ui, scope: &str) -> bool {
        let mut changed = settings::named_choice(
            ui,
            "Origin",
            &mut self.choice,
            &[
                (Choice::Board, "board", "Board placement origin"),
                (Choice::Zero, "zero", "Board zero"),
                (Choice::LowerLeft, "lower_left", "Outline lower left"),
                (Choice::Point, "point", "Fixed point"),
            ],
            &format!("{scope}:origin"),
        );
        if self.choice == Choice::Point {
            changed |= properties::named_text(ui, "Origin X (mm)", &mut self.x, format!("{scope}:origin:x")).changed();
            changed |= properties::named_text(ui, "Origin Y (mm, down)", &mut self.y, format!("{scope}:origin:y")).changed();
        }
        changed
    }
}

/// Draw `layers` as checkboxes in two groups, copper and outline beside `rest`, which stay
/// reachable in narrow windows. Returns whether the selection changed.
pub(super) fn layer_choices(ui: &mut Ui, title: &str, rest: &str, layers: &[Layer], selected: &mut Vec<Uuid>, scope: &str) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(title).strong());
        let all = controls::small_button(ui, "Select all");
        pcbcraft_chrome::automation::publish(ui, &all, format!("{scope}:layers:all"));
        if all.clicked() {
            *selected = layers.iter().map(|layer| layer.id).collect();
            changed = true;
        }
        let clear = controls::small_button(ui, "Clear layers");
        pcbcraft_chrome::automation::publish(ui, &clear, format!("{scope}:layers:clear"));
        if clear.clicked() {
            selected.clear();
            changed = true;
        }
    });
    let mut group = |ui: &mut Ui, title: &str, board: bool| {
        ui.label(shell::dim(title));
        for layer in layers.iter().filter(|layer| matches!(layer.purpose, LayerPurpose::Copper | LayerPurpose::Outline) == board) {
            let mut enabled = selected.contains(&layer.id);
            let label = crate::board_panels::layer_name(layer, layers);
            if ui.push_id(layer.id, |ui| controls::named_checkbox(ui, &mut enabled, label, format!("{scope}:layer:{}", layer.id))).inner.changed() {
                if enabled {
                    selected.push(layer.id);
                } else {
                    selected.retain(|id| *id != layer.id);
                }
                changed = true;
            }
        }
    };
    if ui.available_width() >= 400.0 {
        ui.columns(2, |columns| {
            group(&mut columns[0], "Copper and outline", true);
            group(&mut columns[1], rest, false);
        });
    } else {
        group(ui, "Copper and outline", true);
        group(ui, rest, false);
    }
    changed
}
