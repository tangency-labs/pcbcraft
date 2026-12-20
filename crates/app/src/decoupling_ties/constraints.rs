//! The Placement constraints section of Properties in the schematic and PCB editors. For one
//! selected capacitor it shows the pin the capacitor decouples, the limit and the measured
//! distance, and edits them through the same [`EDIT`](super::EDIT) command as the Decoupling form,
//! one undo step per change. For another part it lists the capacitors tied to its pins.

use super::{Capacitor, optional_length, pin_label, row_state_text};
use crate::ViewId;
use egui::Ui;
use pcbcraft_chrome::{
    Tokens, automation, controls, properties, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    Project, SheetTarget,
    board::view::{BoardTarget, BoardView},
    decoupling::{self, Row},
};
use serde_json::{Value, json};

/// The pin picker's text while the capacitor has no tie.
const CHOOSE: &str = "Choose a pin";
/// The pin picker's key for a stored tie that one pin cannot show, such as one with two pins.
const STORED: &str = "stored";

/// What the section was read for: the revision, the project with its first sheet, the board the
/// distances were asked from (`None` in the schematic) and the `component-N`.
type Key = (u64, SheetTarget, Option<BoardTarget>, String);

/// What the user did in the section this frame.
#[derive(Default)]
pub(crate) struct Outcome {
    /// The [`EDIT`](super::EDIT) parameters, without a revision, of a change to store.
    pub(crate) edit: Option<Value>,
    /// The limit field has the focus and holds text that is not stored yet.
    pub(crate) editing: bool,
}

/// What the section shows for one part at one revision. Reading the pin choices traces the
/// project's connectivity and measuring resolves pad copper, so neither runs every frame.
#[derive(Clone)]
struct Facts {
    key: Key,
    /// The part as a capacitor with the parts it could serve; `None` for other parts.
    capacitor: Option<Capacitor>,
    /// The measured ties in which the part is the capacitor or the part served.
    rows: Vec<Row>,
}

/// An edited limit that has not been stored, with why it cannot be.
#[derive(Clone)]
struct LimitDraft {
    /// What the draft was typed for; anything else drops it.
    key: Key,
    text: String,
    /// The display unit that a bare number in `text` is in.
    unit: Unit,
    error: Option<String>,
}

impl LimitDraft {
    /// Show a typed length in the new display unit, with its size unchanged. Text that is not a
    /// length stays as it is, and is then read in the new unit.
    fn set_unit(&mut self, unit: Unit) {
        if self.unit != unit {
            if let Ok(nm) = units::parse_length(self.text.trim(), self.unit) {
                self.text = units::edit_label(nm, unit);
            }
            self.unit = unit;
        }
    }
}

/// The facts for part `component`, read again only when the revision, project, board or part
/// changed. Distances come from `board`, or from the project's only board when it is `None`.
/// One entry per view is kept, so earlier revisions do not pile up.
fn facts(ui: &Ui, scope: &str, project: &Project, component: &str, board: Option<BoardView<'_>>, revision: u64) -> Facts {
    let id = egui::Id::unique(("decoupling_facts", scope));
    let key = (revision, project.sheet_target(), board.map(|board| board.target), component.to_owned());
    if let Some(facts) = ui.data(|data| data.get_temp::<Facts>(id)).filter(|facts| facts.key == key) {
        return facts;
    }
    let capacitor = decoupling::is_capacitor(project, component).then(|| {
        let choices = decoupling::choices(project, &[component.to_owned()]).pop().unwrap_or_default();
        Capacitor::read(project, component.to_owned(), project_reference(project, component).unwrap_or_default(), choices)
    });
    let involved = |row: &Row| row.capacitor == component || row.part == component;
    let rows = if project.decoupling().ties.is_empty() {
        Vec::new()
    } else {
        board.map_or_else(|| project.decoupling_rows(), BoardView::decoupling).into_iter().filter(involved).collect()
    };
    let facts = Facts { key, capacitor, rows };
    ui.data_mut(|data| data.insert_temp(id, facts.clone()));
    facts
}

/// Draw the section for the one selected part `component` (`component-N`, empty for a board-only
/// footprint) and return the change made in it. The PCB editor passes its `board`. The schematic
/// passes `None`, which measures on the project's only board and reads "not placed" without one.
/// Nothing is drawn for a part that is neither a capacitor nor has capacitors tied to it. With
/// `enabled` false the values show but cannot change. Live targets are
/// `properties:decoupling:<view>:pin` (each choice `…:pin:component-N:<pin>`), `…:limit` and
/// `…:clear`.
pub(crate) fn placement_constraints(
    ui: &mut Ui,
    project: &Project,
    component: &str,
    board: Option<BoardView<'_>>,
    (unit, view, revision): (Unit, ViewId, u64),
    enabled: bool,
) -> Outcome {
    let mut outcome = Outcome::default();
    if component.is_empty() {
        return outcome;
    }
    let scope = format!("properties:decoupling:{}", view.0);
    let facts = facts(ui, &scope, project, component, board, revision);
    let served: Vec<&Row> = facts.rows.iter().filter(|row| row.part == component).collect();
    if facts.capacitor.is_none() && served.is_empty() {
        return outcome;
    }
    properties::section(ui, "Placement constraints");
    properties::label_column(ui, ui.available_width() * 0.45, |ui| {
        if let Some(capacitor) = &facts.capacitor {
            outcome = ui.add_enabled_ui(enabled, |ui| capacitor_fields(ui, project, &facts, capacitor, unit, &scope)).inner;
        }
        if !served.is_empty() {
            ui.label("Decoupled by");
        }
        for row in served {
            let noun = if row.pins.len() == 1 { "pin" } else { "pins" };
            let (state, over) = row_state_text(row, unit);
            let text = format!("{noun} {} · {state}", row.pins.join(", "));
            properties::field(ui, &row.capacitor_reference, |ui| ui.add(state_label(text, over)));
        }
    });
    outcome
}

/// A measured state at the size of the other values, in the error colour when the capacitor is too far away.
/// A long one takes a second line, as it would otherwise widen the panel, with "over 2 mm" in one piece.
fn state_label(text: String, over: bool) -> egui::Label {
    let text = match text.split_once(", over ") {
        Some((state, limit)) => format!("{state}, over\u{a0}{}", limit.replace(' ', "\u{a0}")),
        None => text,
    };
    let text = egui::RichText::new(text);
    egui::Label::new(if over { text.color(Tokens::get().error) } else { text }).wrap()
}

/// The reference of part `id` (`component-N`) in the project, or `None` when it was deleted.
fn project_reference(project: &Project, id: &str) -> Option<String> {
    project.components().find(|component| component.id() == id).map(|part| part.reference().to_owned())
}

/// The reference of part `id` (`component-N`): from the capacitor's choices, else the project,
/// else "Deleted part".
fn reference(project: &Project, capacitor: &Capacitor, id: &str) -> String {
    if let Some(choice) = capacitor.choices.iter().find(|choice| choice.part == id) {
        return choice.reference.clone();
    }
    project_reference(project, id).unwrap_or_else(|| "Deleted part".into())
}

/// The readouts and controls of a capacitor: what it decouples, the measured distance, the pin
/// picker, the limit and Clear tie. Returns the one change made, if any, and whether the limit is
/// being edited. Choosing a pin replaces the tie with one to that pin and keeps the tie's own
/// limit; a limit applies to the stored tie, blank for the project's default; Clear tie removes it.
fn capacitor_fields(ui: &mut Ui, project: &Project, facts: &Facts, capacitor: &Capacitor, unit: Unit, scope: &str) -> Outcome {
    let mut edit = None;
    let default_nm = project.decoupling().max_distance_nm;
    let stored = capacitor.tie.as_ref().map(|(part, pins)| {
        let noun = if pins.len() == 1 { "pin" } else { "pins" };
        format!("{} {noun} {}", reference(project, capacitor, part), pins.join(", "))
    });
    properties::field(ui, "Decouples", |ui| ui.label(stored.as_deref().unwrap_or("Not set")));
    if let Some(row) = facts.rows.iter().find(|row| row.capacitor == capacitor.id) {
        let (state, over) = row_state_text(row, unit);
        properties::field(ui, "Distance", |ui| ui.add(state_label(state, over)));
    }

    // One pin per entry, of every part the capacitor shares a net with.
    let mut options: Vec<(String, String)> = Vec::new();
    let single = capacitor.tie.as_ref().and_then(|(part, pins)| match pins.as_slice() {
        [pin] => Some(format!("{part}:{pin}")),
        _ => None,
    });
    for choice in &capacitor.choices {
        let chosen: Vec<String> = capacitor.tie.iter().filter(|(part, _)| *part == choice.part).flat_map(|(_, pins)| pins.clone()).collect();
        for pin in choice.pins.iter().filter(|pin| !pin.ground || chosen.contains(&pin.number)) {
            options.push((format!("{}:{}", choice.part, pin.number), format!("{} pin {}", choice.reference, pin_label(pin))));
        }
    }
    let mut value = match (&single, &stored) {
        (Some(key), _) if options.iter().any(|(option, _)| option == key) => key.clone(),
        (_, Some(text)) => {
            options.insert(0, (STORED.into(), text.clone()));
            STORED.into()
        }
        _ if options.is_empty() => "No part shares a net".into(),
        _ => CHOOSE.into(),
    };
    let before = value.clone();
    let shown: Vec<(&str, String)> = options.iter().map(|(key, text)| (key.as_str(), text.clone())).collect();
    // A long pin name is cut in the picker, which would otherwise widen the panel. The list shows it whole.
    // With no choices the picker only says why, as its list would open empty.
    let picker = ui.add_enabled_ui(!options.is_empty(), |ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        properties::named_choice(ui, "Pin", (scope, "pin"), &mut value, &shown, &format!("{scope}:pin"))
    });
    picker.inner.on_hover_text("The supply pin this capacitor decouples. Layout › Modify › Decoupling in the PCB editor edits several at once.");
    if value != before
        && value != STORED
        && let Some((part, pin)) = value.split_once(':')
    {
        edit = Some(json!({"ties":[{"capacitor":capacitor.id,"part":part,"pins":[pin],"max_distance_nm":capacitor.limit_nm}]}));
    }

    let draft_id = egui::Id::unique(("decoupling_limit", scope));
    let model = capacitor.limit_nm.map_or_else(String::new, |limit| units::edit_label(limit, unit));
    let mut draft = ui.data(|data| data.get_temp::<LimitDraft>(draft_id)).filter(|draft| draft.key == facts.key).unwrap_or_else(|| LimitDraft {
        key: facts.key.clone(),
        text: model.clone(),
        unit,
        error: None,
    });
    draft.set_unit(unit);
    let hint = default_nm.map_or_else(|| "No limit".to_owned(), |limit| format!("Default {}", units::label(limit, unit)));
    let tied = capacitor.tie.as_ref();
    let response = ui
        .add_enabled_ui(tied.is_some(), |ui| properties::text_hint(ui, &format!("Limit ({})", unit.symbol()), &mut draft.text, &hint))
        .inner
        .on_hover_text("Blank uses the project's default distance.");
    automation::publish(ui, &response, format!("{scope}:limit"));
    if response.changed() {
        draft.error = None;
    }
    let editing = response.has_focus() && draft.text != model;
    if response.lost_focus()
        && draft.text != model
        && let Some((part, pins)) = tied
    {
        match optional_length(&draft.text, unit, "Limit") {
            Ok(limit) if limit == capacitor.limit_nm => draft.text = model.clone(),
            Ok(limit) => edit = Some(json!({"ties":[{"capacitor":capacitor.id,"part":part,"pins":pins,"max_distance_nm":limit}]})),
            Err(error) => draft.error = Some(error),
        }
    }
    if let Some(error) = &draft.error {
        ui.label(shell::error(error.as_str()));
    }
    if draft.text != model || draft.error.is_some() {
        ui.data_mut(|data| data.insert_temp(draft_id, draft));
    } else {
        ui.data_mut(|data| data.remove::<LimitDraft>(draft_id));
    }

    let clear = controls::named_button(ui, tied.is_some(), "Clear tie", format!("{scope}:clear"));
    if clear.on_hover_text("Remove this capacitor's decoupling tie").clicked() {
        edit = Some(json!({"remove":[capacitor.id]}));
    }
    Outcome { edit, editing }
}
