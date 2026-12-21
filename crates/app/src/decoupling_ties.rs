//! "Decoupling…" ties the selected capacitors to the supply pins of a part, with the longest
//! distance allowed. The engine stores, measures and checks the ties; this form edits the
//! request and lists the dry run's distances.

use crate::{Dialog, PcbApp, ViewId, Workspace};
use egui::Ui;
use pcbcraft_chrome::{
    automation, controls, properties, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    decoupling::{self, Choice, EDIT, Row, State},
    schematic::MAX_CENTER_NM,
};
use serde_json::{Value, json};

mod constraints;
pub(super) use constraints::{Outcome, placement_constraints};

/// Shown in place of the distances once the project changed under the form.
const STALE: &str = "The project changed. Cancel and open Decoupling again.";
/// The part choice that takes the ties away.
const NONE: &str = "none";

/// One capacitor with the parts it could serve, as the form and Properties edit it.
#[derive(Clone, Debug)]
struct Capacitor {
    /// `component-N`.
    id: String,
    reference: String,
    /// The parts it could serve, with the part of its present tie.
    choices: Vec<Choice>,
    /// Its stored tie: the part and the pins.
    tie: Option<(String, Vec<String>)>,
    /// The tie's own limit.
    limit_nm: Option<i64>,
}

impl Capacitor {
    /// Read capacitor `id` (`component-N`) with the parts it could serve (`choices`, from
    /// [`decoupling::choices`]) and its stored tie. A stored part that no longer shares a net is
    /// still offered, with only the stored pins it still has; the others are listed as unavailable.
    fn read(project: &pcbcraft_engine::Project, id: String, reference: String, mut choices: Vec<Choice>) -> Self {
        let stored = project.decoupling().ties.iter().find(|tie| format!("component-{}", tie.capacitor) == id);
        let limit_nm = stored.and_then(|tie| tie.max_distance_nm);
        let tie = stored.map(|tie| (format!("component-{}", tie.part), tie.pins.clone()));
        if let Some((part, pins)) = &tie
            && !choices.iter().any(|choice| choice.part == *part)
            && let Some(component) = project.components().find(|component| component.id() == *part)
        {
            let pin = |number: &String| decoupling::PinChoice { number: number.clone(), name: None, supply: true, ground: false };
            let kept = pins.iter().filter(|number| component.definition.pin_index(number).is_some()).map(pin).collect();
            choices.push(Choice { part: part.clone(), reference: component.reference().to_owned(), pins: kept });
        }
        Self { id, reference, choices, tie, limit_nm }
    }

    /// The pins that a tie to `part` starts with: the stored ones for the same part, else the
    /// suggested ones. `None` when the capacitor shares no supply net with the part.
    fn pins(&self, part: &str) -> Option<Vec<String>> {
        if let Some((_, pins)) = self.tie.as_ref().filter(|(tied, _)| tied == part) {
            return Some(pins.clone());
        }
        self.choices.iter().find(|choice| choice.part == part).map(Choice::suggested)
    }

    /// Whether a tie to `part` with `pins` and `limit_nm` is the one stored already, so a request
    /// can leave it out and an unrelated edit does not check it again.
    fn is_stored(&self, part: &str, pins: &[String], limit_nm: Option<i64>) -> bool {
        let mut pins = pins.to_vec();
        pins.sort();
        pins.dedup();
        self.limit_nm == limit_nm && self.tie.as_ref().is_some_and(|(tied, stored)| tied == part && *stored == pins)
    }
}

#[derive(Debug)]
pub(super) struct Edit {
    view: ViewId,
    /// The revision the choices were read at.
    revision: u64,
    capacitors: Vec<Capacitor>,
    unit: Unit,
    /// `component-N`, [`NONE`], or empty until one is chosen.
    part: String,
    /// The pins of a single capacitor. Several capacitors each get the pins on their own net.
    pins: Vec<String>,
    /// The ties' own limit; blank for the default.
    limit: String,
    /// The capacitors have different limits, and each keeps its own until the field is edited.
    mixed: bool,
    /// The limit field was edited.
    limit_edited: bool,
    default_limit: String,
    /// The request the preview is for.
    key: Option<Value>,
    /// Each capacitor's reference with its pins and distance, as text.
    preview: Result<Vec<(String, String, bool)>, String>,
}

impl Edit {
    /// The view that opened the form.
    pub(super) fn view(&self) -> ViewId {
        self.view
    }

    /// The live target prefix `decoupling:<view>` of this form's controls.
    fn scope(&self) -> String {
        format!("decoupling:{}", self.view.0)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// The parts that at least one capacitor could serve, by reference, then "None".
    fn parts(&self) -> Vec<(String, String)> {
        let mut parts: Vec<(String, String)> = Vec::new();
        for choice in self.capacitors.iter().flat_map(|capacitor| &capacitor.choices) {
            if !parts.iter().any(|(id, _)| *id == choice.part) {
                parts.push((choice.part.clone(), choice.reference.clone()));
            }
        }
        parts.sort_by(|a, b| pcbcraft_engine::authoring::natural_cmp(&a.1, &b.1));
        parts.push((NONE.into(), "None".into()));
        parts
    }

    /// Take the pins of the chosen part for a single capacitor.
    fn choose_part(&mut self) {
        self.pins = match self.capacitors.as_slice() {
            [only] => only.pins(&self.part).unwrap_or_default(),
            _ => Vec::new(),
        };
    }

    /// The command parameters the fields describe, without revision, or why there are none.
    /// Without a chosen part, an edited limit applies to the ties the capacitors already have.
    /// A chosen part must share a net with every selected capacitor. Ties that would stay as they
    /// are stored are left out, so applying only a new default does not rewrite them, and a stored
    /// pin the part no longer has (listed as unavailable) does not block it. The preview sends
    /// the same request; its rows still list the stored ties, so every selected capacitor shows
    /// its distance.
    fn request(&self) -> Result<Value, String> {
        let limit = optional_length(&self.limit, self.unit, "Max distance")?;
        let mut params = json!({"default_max_distance_nm":optional_length(&self.default_limit, self.unit, "Default distance")?});
        match self.part.as_str() {
            "" if self.limit_edited => {
                let tied: Vec<_> = self.capacitors.iter().filter_map(|capacitor| Some((capacitor, capacitor.tie.as_ref()?))).collect();
                if tied.is_empty() {
                    if limit.is_some() {
                        return Err("Choose a part.".into());
                    }
                } else {
                    let ties: Vec<_> = tied
                        .into_iter()
                        .filter(|(capacitor, (part, pins))| !capacitor.is_stored(part, pins, limit))
                        .map(|(capacitor, (part, pins))| json!({"capacitor":capacitor.id,"part":part,"pins":pins,"max_distance_nm":limit}))
                        .collect();
                    set_ties(&mut params, ties);
                }
            }
            "" => {}
            NONE => {
                let tied: Vec<_> = self.capacitors.iter().filter(|capacitor| capacitor.tie.is_some()).map(|capacitor| &capacitor.id).collect();
                if !tied.is_empty() {
                    params["remove"] = json!(tied);
                }
            }
            part => {
                let single = self.capacitors.len() == 1;
                let pins = |capacitor: &Capacitor| if single { Some(self.pins.clone()) } else { capacitor.pins(part) };
                let own = |capacitor: &Capacitor| if self.mixed { capacitor.limit_nm } else { limit };
                let unserved: Vec<&str> =
                    self.capacitors.iter().filter(|capacitor| pins(capacitor).is_none()).map(|capacitor| capacitor.reference.as_str()).collect();
                if !unserved.is_empty() {
                    return Err(format!("This part shares no net with {}. Choose another part or select fewer capacitors.", unserved.join(", ")));
                }
                if single && self.pins.is_empty() {
                    return Err("Choose at least one pin.".into());
                }
                let ties: Vec<_> = self
                    .capacitors
                    .iter()
                    .filter_map(|capacitor| Some((capacitor, pins(capacitor)?)))
                    .filter(|(capacitor, pins)| !capacitor.is_stored(part, pins, own(capacitor)))
                    .map(|(capacitor, pins)| json!({"capacitor":capacitor.id,"part":part,"pins":pins,"max_distance_nm":own(capacitor)}))
                    .collect();
                set_ties(&mut params, ties);
            }
        }
        Ok(params)
    }
}

/// Put `ties` in the request unless there are none: the command refuses an empty list, and a
/// request that only changes the default distance leaves the key out.
fn set_ties(params: &mut Value, ties: Vec<Value>) {
    if !ties.is_empty() {
        params["ties"] = Value::Array(ties);
    }
}

/// A distance in the form's display units, or `None` for a blank field. A value that cannot be
/// read, is not above zero or is past the longest distance the engine stores says which.
fn optional_length(text: &str, unit: Unit, name: &str) -> Result<Option<i64>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value = units::parse_length(text.trim(), unit).map_err(|error| format!("{name}: {error}"))?;
    if value < 1 {
        Err(format!("{name} must be greater than 0."))
    } else if value > MAX_CENTER_NM {
        Err(format!("{name} must be at most {}.", units::label(MAX_CENTER_NM, unit)))
    } else {
        Ok(Some(value))
    }
}

/// What the dry run says about one capacitor, and whether its distance is over the limit.
fn describe(capacitor: &Capacitor, rows: &[Value], unit: Unit) -> (String, String, bool) {
    let Some(row) = rows.iter().find(|row| row["capacitor"] == json!(capacitor.id)) else {
        return (capacitor.reference.clone(), "Not tied".into(), false);
    };
    let pins: Vec<&str> = row["pins"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let target = format!("{} {}", row["part_reference"].as_str().unwrap_or("Deleted part"), pins.join(", "));
    let (state, over) = state_text(row["state"].as_str(), row["distance_nm"].as_i64(), row["max_distance_nm"].as_i64(), unit);
    (capacitor.reference.clone(), format!("{target} · {state}"), over)
}

/// The words for a tie's state as [`decoupling::State`] names it (`measured`, `no_shared_net`,
/// ...), with the measured distance and the limit that applies, and whether it is a problem:
/// over the limit, not on the same net, unmeasurable or with its part deleted. Any other state,
/// or a measured one without a distance, reads "not placed".
fn state_text(state: Option<&str>, distance_nm: Option<i64>, limit_nm: Option<i64>, unit: Unit) -> (String, bool) {
    match (state, distance_nm) {
        (Some("measured"), Some(distance)) => {
            let shown = units::label(distance, unit);
            match limit_nm.filter(|limit| distance > *limit) {
                Some(limit) => (format!("{shown}, over {}", units::label(limit, unit)), true),
                None => (shown, false),
            }
        }
        (Some("no_shared_net"), _) => ("not on the same net".into(), true),
        (Some("unmeasured"), _) => ("cannot be measured".into(), true),
        (Some("part_missing"), _) => ("part deleted".into(), true),
        _ => ("not placed".into(), false),
    }
}

/// [`state_text`] for a tie measured on the board.
fn row_state_text(row: &Row, unit: Unit) -> (String, bool) {
    let (state, distance) = match &row.state {
        State::Measured { distance_nm, .. } => ("measured", Some(*distance_nm)),
        State::NoSharedNet => ("no_shared_net", None),
        State::Unmeasured => ("unmeasured", None),
        State::PartMissing => ("part_missing", None),
        State::NotPlaced => ("not_placed", None),
    };
    state_text(Some(state), distance, row.max_distance_nm, unit)
}

/// A pin as the pickers list it: its number, then its name when it has one.
fn pin_label(pin: &decoupling::PinChoice) -> String {
    pin.name.as_ref().map_or_else(|| pin.number.clone(), |name| format!("{} {name}", pin.number))
}

/// The pins of `choice` to offer, as (number, label), when `chosen` are chosen already. Ground
/// pins are left out unless chosen, so a chosen one can be taken away; a chosen pin the part no
/// longer offers, such as one gone from a new symbol, is listed last as unavailable.
fn pin_options(choice: &Choice, chosen: &[String]) -> Vec<(String, String)> {
    let offered = choice.pins.iter().filter(|pin| !pin.ground || chosen.contains(&pin.number)).map(|pin| (pin.number.clone(), pin_label(pin)));
    let gone = chosen.iter().filter(|number| !choice.pins.iter().any(|pin| pin.number == **number));
    offered.chain(gone.map(|number| (number.clone(), format!("{number} (unavailable)")))).collect()
}

impl PcbApp {
    /// The capacitors among the active board view's selected footprints, by reference, and the
    /// other selected components.
    fn selected_capacitors(&self) -> (Vec<(String, String)>, Vec<String>) {
        let view = &self.views.active;
        let Some(project) = self.session.project().filter(|_| view.workspace == Workspace::Board) else { return Default::default() };
        let Some(board) = view.board.target.and_then(|target| project.board_view(target)) else { return Default::default() };
        let (mut capacitors, mut others) = (Vec::new(), Vec::new());
        for footprint in board.footprints_for_ids(&view.board.selection).filter(|footprint| !footprint.component.is_empty()) {
            if decoupling::is_capacitor(project, &footprint.component) {
                capacitors.push((footprint.component.clone(), footprint.reference.to_string()));
            } else {
                others.push(footprint.component.clone());
            }
        }
        capacitors.sort_by(|a, b| pcbcraft_engine::authoring::natural_cmp(&a.1, &b.1));
        (capacitors, others)
    }

    /// Open the form for the selected capacitors. A selected part that they can serve is
    /// chosen already, else the part they are all tied to. A stored part that no longer shares a
    /// net is still offered with the stored pins it has. Does nothing without a capacitor or
    /// with another dialog open.
    pub(super) fn begin_decoupling(&mut self) {
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        let (selected, others) = self.selected_capacitors();
        let Some(project) = self.session.project().filter(|_| !selected.is_empty()) else { return };
        let ties = project.decoupling();
        let ids: Vec<String> = selected.iter().map(|(id, _)| id.clone()).collect();
        let capacitors: Vec<_> = selected
            .into_iter()
            .zip(decoupling::choices(project, &ids))
            .map(|((id, reference), choices)| Capacitor::read(project, id, reference, choices))
            .collect();
        let offered = |part: &&String| capacitors.iter().any(|capacitor| capacitor.choices.iter().any(|choice| choice.part == **part));
        let tied = capacitors.first().and_then(|first| first.tie.as_ref()).map(|(part, _)| part);
        let tied = tied.filter(|part| capacitors.iter().all(|capacitor| capacitor.tie.as_ref().is_some_and(|(other, _)| other == *part)));
        let part = others.iter().find(offered).or(tied.filter(offered)).cloned().unwrap_or_default();
        let unit = self.preferences.units;
        let text = |limit: Option<i64>| limit.map_or_else(String::new, |limit| units::edit_label(limit, unit));
        let first = capacitors.first().and_then(|capacitor| capacitor.limit_nm);
        let mixed = capacitors.iter().any(|capacitor| capacitor.limit_nm != first);
        let mut edit = Edit {
            view: self.views.active.id(),
            revision: self.session.revision(),
            capacitors,
            unit,
            part,
            pins: Vec::new(),
            limit: text(first.filter(|_| !mixed)),
            mixed,
            limit_edited: false,
            default_limit: text(ties.max_distance_nm),
            key: None,
            preview: Err(String::new()),
        };
        edit.choose_part();
        self.message = None;
        self.dialog = Dialog::Decoupling(Box::new(edit));
    }

    /// Whether the Modify menu offers the form: a capacitor is selected.
    pub(super) fn can_tie_capacitors(&self) -> bool {
        !self.selected_capacitors().0.is_empty()
    }

    /// Dry-run the request again when a field changed, and return whether it was. Never changes
    /// the project or its history.
    fn refresh_decoupling(&mut self, edit: &mut Edit) -> bool {
        let request = match edit.request() {
            Ok(request) => request,
            Err(error) => {
                let changed = edit.preview.as_ref().err() != Some(&error);
                (edit.key, edit.preview) = (None, Err(error));
                return changed;
            }
        };
        if edit.key.as_ref() == Some(&request) {
            return false;
        }
        let mut params = request.clone();
        params["dry_run"] = json!(true);
        params["expected_revision"] = json!(edit.revision);
        edit.preview = self.session.execute(EDIT, &params).map_err(|error| error.to_string()).map(|reply| {
            let rows = reply["decoupling"]["ties"].as_array().map_or(&[][..], Vec::as_slice);
            edit.capacitors.iter().map(|capacitor| describe(capacitor, rows, edit.unit)).collect()
        });
        edit.key = Some(request);
        true
    }

    /// Render the form and store the ties through the shared engine command. An OK click in the
    /// frame that changed a field is ignored, so only distances that were shown are stored. Cancel
    /// and closing change nothing.
    pub(super) fn decoupling_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.session.revision() == edit.revision && self.views.view(edit.view).is_some();
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let body = |ui: &mut Ui, edit: &mut Box<Edit>| {
            properties::label_column(ui, ui.available_width() * 0.45, |ui| fields(ui, edit, &scope));
            ui.add_space(pcbcraft_chrome::Tokens::get().space_8);
            if let Ok(rows) = &edit.preview {
                distances(ui, rows);
            }
        };
        let closing = shell::form_dialog_width(ctx, "decoupling_dialog", "Decoupling", 440.0, &mut edit, body, |ui, edit| {
            if !current {
                ui.label(shell::error(STALE));
            } else if let Err(error) = &edit.preview
                && !error.is_empty()
            {
                ui.label(shell::error(error.as_str()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ok = ui.add_enabled(current && edit.preview.is_ok(), controls::action("OK", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &ok, format!("{scope}:ok"));
                automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = ok.clicked();
                cancel = dismiss.clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if current && self.refresh_decoupling(&mut edit) {
            ctx.request_repaint();
            submit = false;
        }
        if submit
            && current
            && edit.preview.is_ok()
            && edit.key.is_some()
            && let Ok(mut params) = edit.request()
        {
            params["expected_revision"] = json!(edit.revision);
            match self.run_project_command(EDIT, &params, None) {
                None => return,
                Some(error) => {
                    self.message = None;
                    edit.preview = Err(error.to_string());
                }
            }
        }
        self.dialog = Dialog::Decoupling(edit);
    }
}

/// Draw each measured tie as a line between its pads with the distance between their edges.
pub(super) fn paint(p: &egui::Painter, rect: egui::Rect, camera: &crate::canvas_camera::Camera, unit: Unit, rows: Vec<Row>) {
    let ties: Vec<_> = rows
        .iter()
        .filter_map(|row| match &row.state {
            State::Measured { distance_nm, capacitor, pin } => {
                Some(([capacitor.at, pin.at].map(|at| camera.screen(at, rect)), units::label(*distance_nm, unit), row.too_far()))
            }
            _ => None,
        })
        .collect();
    pcbcraft_chrome::board::decoupling_ties(p, &ties);
}

/// The part, the pins of a single capacitor, and the two limits.
fn fields(ui: &mut Ui, edit: &mut Edit, scope: &str) {
    let parts = edit.parts();
    let options: Vec<(&str, String)> = parts.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
    let before = edit.part.clone();
    properties::named_choice(ui, "Part", (scope, "part"), &mut edit.part, &options, &format!("{scope}:part"));
    if edit.part != before {
        edit.choose_part();
    }
    if let [only] = edit.capacitors.as_slice()
        && let Some(choice) = only.choices.iter().find(|choice| choice.part == edit.part)
    {
        let owned = pin_options(choice, &edit.pins);
        let options: Vec<(&str, String)> = owned.iter().map(|(number, text)| (number.as_str(), text.clone())).collect();
        properties::named_multi_choice(ui, "Pins", (scope, "pins"), &mut edit.pins, &options, &format!("{scope}:pins"));
    }
    let symbol = edit.unit.symbol();
    let hint = if edit.mixed { "Mixed" } else { "" };
    let limit = properties::text_hint(ui, &format!("Max distance ({symbol})"), &mut edit.limit, hint);
    automation::publish(ui, &limit, format!("{scope}:limit"));
    if limit.on_hover_text("Blank uses the default distance.").changed() {
        (edit.mixed, edit.limit_edited) = (false, true);
    }
    properties::named_text(ui, &format!("Default distance ({symbol})"), &mut edit.default_limit, format!("{scope}:default"))
        .on_hover_text("For every tie in the project without its own distance. Blank for no limit.");
}

/// One line per capacitor: its pins and the distance on the board.
fn distances(ui: &mut Ui, rows: &[(String, String, bool)]) {
    egui::ScrollArea::vertical().id_salt("decoupling_distances").max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
        properties::label_column(ui, ui.available_width() * 0.45, |ui| {
            for (reference, text, over) in rows {
                properties::field(ui, reference, |ui| if *over { ui.label(shell::error(text.as_str())) } else { ui.label(text) });
            }
        });
    });
}
