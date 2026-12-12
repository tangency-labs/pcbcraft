//! Revision-bound editing of a symbol's reusable SPICE semiconductor model.
use super::*;
use pcbcraft_chrome::{Tokens, automation, catalog, controls};
use pcbcraft_engine::library::{MAX_SIMULATION_PARAMETERS, SimulationBinding, validate_simulation_parameters};

const SCOPE: &str = "library_simulation_model";

#[derive(Debug)]
pub(crate) struct Draft {
    pub(crate) view: crate::ViewId,
    document: u64,
    revision: u64,
    name: String,
    model: &'static str,
    original: Vec<(String, String)>,
    rows: Vec<(String, String)>,
    error: Option<String>,
}

impl Draft {
    fn new(view: crate::ViewId, document: u64, revision: u64, name: String, model: &'static str, binding: &SimulationBinding) -> Self {
        let rows: Vec<_> = binding.parameters.iter().map(|(name, value)| (name.clone(), value.clone())).collect();
        Self { view, document, revision, name, model, original: rows.clone(), rows, error: None }
    }

    /// Validate the complete parameter map, rejecting duplicate names and invalid scalar values.
    fn parameters(&self) -> Result<BTreeMap<String, String>, String> {
        let mut parameters = BTreeMap::new();
        for (name, value) in &self.rows {
            let name = name.trim();
            if name.is_empty() {
                return Err("Enter a name for each model parameter.".into());
            }
            if parameters.insert(name.to_owned(), value.trim().to_owned()).is_some() {
                return Err(format!("Parameter {name} appears more than once."));
            }
        }
        validate_simulation_parameters(&parameters)?;
        Ok(parameters)
    }

    fn show(&mut self, ui: &mut Ui) {
        properties::identity(ui, &self.name, self.model);
        if let Some(error) = &self.error {
            ui.label(shell::error(error));
        }
        let tokens = Tokens::get();
        let cell_width = ((ui.available_width() - tokens.space_24 * 4.0) / 2.0).max(tokens.space_24);
        ui.horizontal(|ui| {
            for heading in ["Parameter", "Value"] {
                ui.allocate_ui_with_layout(egui::vec2(cell_width, tokens.control_height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add_space(tokens.space_8);
                    ui.label(heading);
                });
            }
        });
        let mut remove = None;
        let mut changed = false;
        egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() * 0.40).max(tokens.control_height * 3.0)).show(ui, |ui| {
            for (index, (name, value)) in self.rows.iter_mut().enumerate() {
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        for (key, text) in [("name", name), ("value", value)] {
                            let field = ui.allocate_ui_with_layout(
                                egui::vec2(cell_width, tokens.control_height),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| controls::text(ui, text),
                            );
                            changed |= field.inner.changed();
                            ui.ctx().accesskit_node_builder(field.inner.id, |node| node.set_label(format!("Parameter {} {key}", index + 1)));
                            automation::publish(ui, &field.inner, format!("{SCOPE}:row:{index}:{key}"));
                        }
                        let button = controls::named_button(ui, true, "Remove", format!("{SCOPE}:row:{index}:remove"));
                        if button.clicked() {
                            remove = Some(index);
                        }
                    });
                });
            }
        });
        if let Some(index) = remove {
            self.rows.remove(index);
            changed = true;
        }
        if controls::named_button(ui, self.rows.len() < MAX_SIMULATION_PARAMETERS, "Add parameter", format!("{SCOPE}:add")).clicked() {
            self.rows.push((String::new(), String::new()));
            changed = true;
        }
        if changed {
            self.error = None;
        }
    }
}

impl PcbApp {
    /// Capture the editor document and revision before opening its model parameter form.
    pub(super) fn begin_library_simulation_model(&mut self, document: u64) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::None) || self.library_editors.busy() {
            return Err("Finish the current library operation before editing the simulation model.".into());
        }
        let view = self.views.active.id();
        let doc = self.library_editors.documents.get(&document).ok_or("The symbol is closed.")?;
        if doc.pending_any() {
            return Err("Apply or reset the pending fields first.".into());
        }
        let item = doc.session.snapshot();
        let binding = item.simulation.as_ref().ok_or("This symbol has no simulation model.")?;
        let model = match binding.model {
            pcbcraft_engine::library::SimulationModel::Diode => "Diode",
            pcbcraft_engine::library::SimulationModel::Npn => "NPN bipolar transistor",
            pcbcraft_engine::library::SimulationModel::Pnp => "PNP bipolar transistor",
            _ => return Err("This symbol has no semiconductor model parameters.".into()),
        };
        self.dialog = Dialog::LibrarySimulationModel(Box::new(Draft::new(view, document, doc.session.revision(), item.name.clone(), model, binding)));
        Ok(())
    }

    /// Retain the draft on validation errors and release it after Apply or dismissal.
    pub(crate) fn library_simulation_model_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        if self.views.view(draft.view).and_then(|view| view.definition) != Some(draft.document) {
            return;
        }
        let form = catalog::property_form_enabled(ctx, SCOPE, "Simulation model", 420.0, "Apply", draft.rows != draft.original, |ui| draft.show(ui));
        if form.close {
            return;
        }
        if form.primary {
            let result = draft
                .parameters()
                .and_then(|parameters| self.library_editors.edit(draft.document, draft.revision, Action::SetSimulationParameters { parameters }));
            match result {
                Ok(()) => {
                    self.message = None;
                    self.library_editors.notice = None;
                    self.repaint_editors(ctx);
                    return;
                }
                Err(error) => draft.error = Some(error),
            }
        }
        self.dialog = Dialog::LibrarySimulationModel(draft);
    }
}
