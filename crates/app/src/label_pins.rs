//! "Label Pins…" lists the pins of one placed symbol with the label each would get, and adds
//! the chosen labels with their wires as one undo step. The engine plans every label and decides
//! which pins can take one; this form edits the request and shows the answer.

use crate::{Dialog, PcbApp, ViewInput};
use pcbcraft_chrome::{
    automation, controls, rule_form, settings, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    Project, SheetTarget,
    schematic::label_pins::{DEFAULT_LENGTH_NM, Kind, LABEL_PINS, MAX_LENGTH_NM, Preview, Skip},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Shown in place of Add Labels once the form no longer matches its view or revision.
const STALE: &str = "View or project changed. Cancel, then choose Label Pins again.";
/// Width of the pin name fields.
const NAME_WIDTH: f32 = 180.0;
/// Longest list of names the form reads.
const MAX_LIST_BYTES: usize = 64 * 1024;

/// One pin of the symbol.
#[derive(Debug)]
struct Row {
    pin: String,
    /// The pin's own name, when it has one.
    own: String,
    /// Label text before the prefix and suffix.
    name: String,
    chosen: bool,
    /// Why no label is possible whatever its name is.
    fixed: Option<Skip>,
}

#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    sheet: SheetTarget,
    symbol: String,
    title: String,
    unit: Unit,
    kind: Kind,
    prefix: String,
    suffix: String,
    length: String,
    list: String,
    rows: Vec<Row>,
    /// The request the preview answers, and the engine's answer or refusal.
    preview: Option<(Value, Result<Preview, String>)>,
    error: Option<String>,
}

impl Edit {
    /// The live target prefix `label_pins:<view>` of this form's controls.
    fn scope(&self) -> String {
        format!("label_pins:{}", self.source.view().0)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// The command parameters of the current choices, or what is missing.
    fn request(&self) -> Result<Value, String> {
        let length_nm = units::parse_length(&self.length, self.unit).map_err(|error| format!("Wire length: {error}"))?;
        if !(0..=MAX_LENGTH_NM).contains(&length_nm) {
            return Err(format!("Wire length: enter 0 to {}.", units::label(MAX_LENGTH_NM, self.unit)));
        }
        let pins: Vec<_> = self
            .rows
            .iter()
            .filter(|row| row.chosen && !row.name.trim().is_empty())
            .map(|row| json!({"pin":row.pin,"name":row.name.trim()}))
            .collect();
        if pins.is_empty() {
            return Err("Choose at least one pin with a name.".into());
        }
        Ok(json!({"sheet":self.sheet.id(),"symbol":self.symbol,"style":self.kind,"prefix":self.prefix,"suffix":self.suffix,
            "length_nm":length_nm,"pins":pins,"expected_revision":self.source.revision}))
    }

    /// Plan the current request, unless the shown answer is already for it.
    fn refresh(&mut self, project: &Project) -> Result<(), String> {
        let request = self.request()?;
        if self.preview.as_ref().is_none_or(|(planned, _)| *planned != request) {
            let answer = match project.for_sheet(self.sheet) {
                Some(sheet) => sheet.preview_pin_labels(&request).map_err(|error| error.to_string()),
                None => Err("This sheet no longer exists.".into()),
            };
            self.preview = Some((request, answer));
        }
        Ok(())
    }

    /// Put the names of the pasted list into the rows and choose them. A list that names one pin
    /// twice changes no row and is reported instead.
    fn fill_names(&mut self) {
        let pins: Vec<_> = self.rows.iter().map(|row| (row.pin.as_str(), row.fixed.is_none())).collect();
        match read_list(&self.list, &pins) {
            Ok(names) => {
                for row in &mut self.rows {
                    if let Some(name) = names.get(&row.pin) {
                        row.name.clone_from(name);
                        row.chosen = true;
                    }
                }
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

/// Read one name per line for `pins`, each a pin number and whether it can take a label. A line
/// that starts with a pin number and then a space, tab, comma or semicolon names that pin, and is
/// dropped when the pin cannot take a label. Other lines name the remaining free pins in order;
/// names past the last pin are dropped. Refuses a list that names one pin twice.
fn read_list(text: &str, pins: &[(&str, bool)]) -> Result<BTreeMap<String, String>, String> {
    let mut addressed = BTreeMap::new();
    let mut plain = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let parts = line.split_once([' ', '\t', ',', ';']).map(|(pin, name)| (pin, name.trim_matches([' ', '\t', ',', ';'])));
        match parts.filter(|(pin, name)| pins.iter().any(|(number, _)| number == pin) && !name.is_empty()) {
            Some((pin, name)) => {
                if addressed.insert(pin.to_owned(), name.to_owned()).is_some() {
                    return Err(format!("The list names pin {pin} twice."));
                }
            }
            None => plain.push(line.to_owned()),
        }
    }
    let free = |pin: &str| pins.iter().any(|(number, free)| *free && *number == pin);
    let open: Vec<_> = pins.iter().filter(|(pin, free)| *free && !addressed.contains_key(*pin)).map(|(pin, _)| (*pin).to_owned()).collect();
    addressed.retain(|pin, _| free(pin));
    addressed.extend(open.into_iter().zip(plain));
    Ok(addressed)
}

/// What a skipped pin's row says.
fn reason(skip: Skip) -> &'static str {
    match skip {
        Skip::Connected => "Connected",
        Skip::NoConnect => "No connect",
        Skip::Unnamed => "No name",
        Skip::NoDirection => "No pin direction",
        Skip::Blocked => "Something is in the way",
    }
}

/// The lines about names that join nets: the first few of each kind, then how many more.
fn warnings(preview: &Preview) -> Vec<String> {
    /// Names listed before the rest is only counted.
    const LISTED: usize = 4;
    let mut lines: Vec<_> = preview
        .repeated
        .iter()
        .take(LISTED)
        .map(|(name, pins)| format!("{name} is on pins {}. These pins will be joined.", pins.join(", ")))
        .collect();
    if let more @ 1.. = preview.repeated.len().saturating_sub(LISTED) {
        lines.push(format!("{more} more names are on several pins."));
    }
    if !preview.existing.is_empty() {
        let listed = preview.existing.iter().take(LISTED).cloned().collect::<Vec<_>>().join(", ");
        let more = match preview.existing.len().saturating_sub(LISTED) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        lines.push(format!("Already used as net names: {listed}{more}. The pins will join those nets."));
    }
    lines
}

impl PcbApp {
    /// Open the form for the one selected symbol of the active schematic view. Nothing changes
    /// until Add Labels. An open form, an active tool or another selection opens nothing.
    pub(super) fn begin_label_pins(&mut self) {
        let Some(symbol) = self.views.active.schematic.selection.single_symbol().map(str::to_owned) else { return };
        if !matches!(self.dialog, Dialog::None) || self.views.active.schematic.tool.is_some() {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else { return };
        let Some(project) = self.views.active.snapshot(&self.session) else { return };
        let Some(placed) = project.symbols().iter().find(|placed| placed.id() == symbol) else { return };
        let Some(part) = project.component(placed) else { return };
        // What stands in the way of a pin whatever its label says: plan it with a stand-in name.
        let pins = placed.unit_definition().pins();
        let all: Vec<_> = pins.iter().map(|pin| json!({"pin":pin.number,"name":"-"})).collect();
        let fixed = match project.preview_pin_labels(&json!({"symbol":symbol,"style":Kind::Local,"length_nm":0,"pins":all})) {
            Ok(preview) => preview.skipped,
            // A sheet without room for a label on every pin can still take some.
            Err(_) => BTreeMap::new(),
        };
        let rows = pins
            .iter()
            .map(|pin| {
                let own = project.effective_pin(part, pin).0.unwrap_or_default().to_owned();
                let fixed = fixed.get(&pin.number).copied();
                Row { pin: pin.number.clone(), name: own.clone(), chosen: fixed.is_none() && !own.is_empty(), own, fixed }
            })
            .collect();
        let unit = self.preferences.units;
        self.message = None;
        self.dialog = Dialog::LabelPins(Box::new(Edit {
            source,
            sheet: project.sheet_target(),
            title: format!("Label Pins of {}", project.reference(placed)),
            symbol,
            unit,
            kind: Kind::Local,
            prefix: String::new(),
            suffix: String::new(),
            length: units::edit_label(DEFAULT_LENGTH_NM, unit),
            list: String::new(),
            rows,
            preview: None,
            error: None,
        }));
    }

    /// Render the form. Cancel and closing change nothing; a refusal stays on screen with the
    /// draft. Once the originating view or the project changes, only Cancel remains.
    pub(super) fn label_pins_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source));
        let missing = match self.session.project() {
            Some(project) if current => edit.refresh(project).err(),
            _ => None,
        };
        let scope = edit.scope();
        let refused = missing.or_else(|| edit.preview.as_ref().and_then(|(_, answer)| answer.as_ref().err().cloned()));
        let count = match &edit.preview {
            Some((_, Ok(preview))) if refused.is_none() => preview.labelled.len(),
            _ => 0,
        };
        let ready = current && count > 0;
        let title = edit.title.clone();
        let (mut submit, mut cancel) = (false, false);
        let body = |ui: &mut egui::Ui, edit: &mut Box<Edit>| {
            choices(ui, edit, &scope);
            ui.add_space(8.0);
            pin_table(ui, edit, &scope);
        };
        let closing = shell::form_dialog_width(ctx, "label_pins_dialog", &title, 560.0, &mut edit, body, |ui, edit| {
            if !current {
                ui.label(shell::error(STALE));
            } else if let Some(reason) = edit.error.as_ref().or(refused.as_ref()) {
                ui.label(shell::error(reason.as_str()));
            } else if let Some((_, Ok(preview))) = &edit.preview {
                for line in warnings(preview) {
                    ui.label(line);
                }
            }
            let label = match count {
                0 => "Add Labels".to_owned(),
                1 => "Add 1 Label".to_owned(),
                count => format!("Add {count} Labels"),
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let add = ui.add_enabled(ready, controls::action(&label, true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &add, format!("{scope}:ok"));
                automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = add.clicked();
                cancel = dismiss.clicked();
            });
        });
        // A field changed in this same frame is not in the plan yet: show the new plan first.
        let planned = edit.preview.as_ref().map(|(request, _)| request.clone()).filter(|planned| edit.request().is_ok_and(|now| now == *planned));
        if let Some(params) = planned.filter(|_| submit && ready) {
            match self.session.apply(LABEL_PINS, &params) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                    return;
                }
                Err(error) => edit.error = Some(error.to_string()),
            }
        } else if closing || cancel {
            return;
        }
        self.dialog = Dialog::LabelPins(edit);
    }
}

/// The label style, name parts, wire length and the list to read names from.
fn choices(ui: &mut egui::Ui, edit: &mut Edit, scope: &str) {
    let kinds = [(Kind::Local, "local", "Local"), (Kind::Global, "global", "Global"), (Kind::Hierarchical, "hierarchical", "Hierarchical")];
    let (mut changed, mut filled) = (false, false);
    egui::Grid::new("label_pins_choices").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
        ui.label("Label style");
        changed |= settings::named_choice(ui, "Label style", &mut edit.kind, &kinds, &format!("{scope}:style"));
        ui.end_row();
        for (label, key, text) in [("Prefix", "prefix", &mut edit.prefix), ("Suffix", "suffix", &mut edit.suffix)] {
            ui.label(label);
            changed |= name_field(ui, label, text, true, format!("{scope}:{key}")).changed();
            ui.end_row();
        }
        ui.label("Wire length");
        let length = rule_form::length_field(ui, &mut edit.length, true, "Wire length");
        automation::publish(ui, &length, format!("{scope}:length"));
        changed |= length.changed();
        ui.end_row();
    });
    controls::named_collapsing(ui, "label_pins_list", "Names from a list", false, None, format!("{scope}:list"), |ui| {
        ui.label("One name per line, in the order of the free pins, or a pin number and a name.");
        let area = controls::text_area(ui, "Label names", ui.scope_id().with("label_pins_names"), &mut edit.list, 5, MAX_LIST_BYTES);
        automation::publish(ui, &area, format!("{scope}:names"));
        if controls::named_button(ui, !edit.list.trim().is_empty(), "Use These Names", format!("{scope}:fill")).clicked() {
            filled = true;
        }
        changed |= area.changed();
    });
    if changed {
        edit.error = None;
    }
    if filled {
        edit.fill_names();
    }
}

/// One line per pin: whether it gets a label, its number and own name, the label name and what
/// stands in the way.
fn pin_table(ui: &mut egui::Ui, edit: &mut Edit, scope: &str) {
    let skipped = match &edit.preview {
        Some((_, Ok(preview))) => preview.skipped.clone(),
        _ => BTreeMap::new(),
    };
    let mut changed = false;
    ui.horizontal(|ui| {
        for (label, key, chosen) in [("Choose All", "all", true), ("Choose None", "none", false)] {
            if controls::named_button(ui, true, label, format!("{scope}:{key}")).clicked() {
                for row in edit.rows.iter_mut().filter(|row| row.fixed.is_none()) {
                    row.chosen = chosen;
                }
                changed = true;
            }
        }
    });
    egui::Grid::new("label_pins_rows").num_columns(4).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
        for heading in ["Pin", "Pin name", "Label", ""] {
            ui.strong(heading);
        }
        ui.end_row();
        for row in &mut edit.rows {
            let free = row.fixed.is_none();
            let handle = format!("{scope}:pin:{}", row.pin);
            // As tall as the name field, so that the row's cells share one center line.
            let height = pcbcraft_chrome::Tokens::get().control_height;
            let cell = egui::vec2(height * 2.0, height);
            ui.allocate_ui_with_layout(cell, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_height(cell.y);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                if !free {
                    ui.disable();
                }
                changed |= controls::named_checkbox(ui, &mut row.chosen, &row.pin, format!("{handle}:use")).changed();
            });
            ui.label(&row.own);
            changed |= name_field(ui, &format!("Label of pin {}", row.pin), &mut row.name, free && row.chosen, format!("{handle}:name")).changed();
            let skip = row.fixed.or_else(|| row.chosen.then(|| skipped.get(&row.pin).copied()).flatten());
            let unnamed = (row.chosen && row.name.trim().is_empty()).then_some(Skip::Unnamed);
            ui.label(shell::dim(skip.or(unnamed).map_or("", reason)));
            ui.end_row();
        }
    });
    if changed {
        edit.error = None;
    }
}

/// A fixed-width text field with its accessible name and live target.
fn name_field(ui: &mut egui::Ui, label: &str, text: &mut String, enabled: bool, handle: String) -> egui::Response {
    ui.scope(|ui| {
        ui.set_width(NAME_WIDTH);
        let response = ui.add_enabled_ui(enabled, |ui| controls::text(ui, text)).inner;
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, enabled, label));
        automation::publish(ui, &response, handle);
        response
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Addressed lines win over order, separators vary, and surplus names are dropped.
    #[test]
    fn a_list_names_pins_by_number_or_in_order() {
        let pins = [("3", true), ("4", false), ("5", true), ("A1", true)];
        let read = |text: &str| read_list(text, &pins).map(|names| names.into_iter().collect::<Vec<_>>());
        let pair = |pin: &str, name: &str| (pin.to_owned(), name.to_owned());
        assert_eq!(read("SDA\n\n SCL \n"), Ok(vec![pair("3", "SDA"), pair("5", "SCL")]));
        assert_eq!(read("5, SDA\nA1\tIRQ\nRESET"), Ok(vec![pair("3", "RESET"), pair("5", "SDA"), pair("A1", "IRQ")]));
        assert_eq!(read("a\nb\nc\nd"), Ok(vec![pair("3", "a"), pair("5", "b"), pair("A1", "c")]));
        // Pin 4 takes no label, and its name must not move to another pin.
        assert_eq!(read("4 X\nSDA"), Ok(vec![pair("3", "SDA")]));
        // There is no pin 6, so the line is an ordinary name.
        assert_eq!(read("6 X"), Ok(vec![pair("3", "6 X")]));
        assert_eq!(read("5 A\n5 B"), Err("The list names pin 5 twice.".into()));
        assert_eq!(read("4 A\n4 B"), Err("The list names pin 4 twice.".into()));
    }

    /// Long lists of joined names are cut short and counted.
    #[test]
    fn joined_names_are_listed_then_counted() {
        let mut preview = Preview::default();
        assert!(warnings(&preview).is_empty());
        for n in 0..6 {
            preview.repeated.insert(format!("N{n}"), vec!["1".into(), "2".into()]);
            preview.existing.insert(format!("N{n}"));
        }
        let lines = warnings(&preview);
        assert_eq!(lines[0], "N0 is on pins 1, 2. These pins will be joined.");
        assert_eq!(lines[4], "2 more names are on several pins.");
        assert_eq!(lines[5], "Already used as net names: N0, N1, N2, N3 and 2 more. The pins will join those nets.");
    }
}
