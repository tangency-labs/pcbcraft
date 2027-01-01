//! Compact selection properties and an expanded form edit the same revision-bound draft.
use crate::{Dialog, PcbApp, ViewInput};
use egui::{Rect, Ui};
use pcbcraft_chrome::{
    properties as chrome, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    SET_SYMBOL_FIELDS,
    schematic::{Point, SymbolDefinition},
    selection::Selection,
};
use serde_json::json;
use std::sync::Arc;
pub(crate) mod fields;
pub(crate) mod supply_snapshot;

/// The state line under a Do not populate part's reference on the Properties card.
pub(crate) const DO_NOT_POPULATE: &str = "Do not populate";

#[derive(Debug)]
pub(super) struct State {
    pub(super) draft: Option<Edit>,
    /// The active label, note or drawing inspector compares its fields with the model each pass.
    pub(super) changed_inspector: Option<(ViewInput, Selection)>,
    pub(super) collapsed: bool,
    pub(super) net_draft: Option<crate::net_labels::Edit>,
    pub(super) text_draft: Option<crate::sheet_text::Edit>,
    pub(super) graphic_draft: Option<crate::sheet_graphics::Edit>,
    pub(super) wire_appearance: Option<crate::net_appearance::Inspector>,
    /// Drafts for the sheet's Parameters table, shown while nothing is selected.
    parameters: crate::sheet_parameters::Drafts,
    pub(super) rect: Rect,
}

impl State {
    /// Selection can change without advancing the input epoch or repainting a hidden panel.
    pub(super) fn has_pending_edit(&self, source: ViewInput, selection: &Selection) -> bool {
        self.changed_inspector.as_ref().is_some_and(|(input, owner)| *input == source && owner == selection)
            || self
                .draft
                .as_ref()
                .is_some_and(|edit| edit.source == source && selection.single_symbol() == Some(edit.symbol.as_str()) && edit.changed())
            || self.wire_appearance.as_ref().is_some_and(|edit| edit.has_pending_edit(source, selection))
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            draft: None,
            changed_inspector: None,
            collapsed: false,
            net_draft: None,
            text_draft: None,
            graphic_draft: None,
            wire_appearance: None,
            parameters: Default::default(),
            rect: Rect::NOTHING,
        }
    }
}

/// A form's object and revision are independent of the window presenting it.
#[derive(Clone, Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    symbol: String,
    component: String,
    definition: Arc<SymbolDefinition>,
    unit: String,
    available_units: Vec<String>,
    reference: String,
    value: String,
    designator_locked: bool,
    original_designator_locked: bool,
    metadata: pcbcraft_engine::schematic::fields::Metadata,
    original_metadata: pcbcraft_engine::schematic::fields::Metadata,
    bom_parts: Vec<BomPartDraft>,
    original_bom_parts: Vec<BomPartDraft>,
    #[cfg(not(target_arch = "wasm32"))]
    simulation_source: Option<crate::circuit_flow::SourceEdit>,
    original_layout: pcbcraft_engine::schematic::fields::Layouts,
    appearance: std::collections::BTreeMap<String, fields::Appearance>,
    appearance_field: String,
    rotation: u16,
    x: String,
    y: String,
    units: Unit,
    original_position: Point,
    original: (String, String, u16),
    tab: Tab,
    error: Option<String>,
    /// A new refusal is scrolled into view once; the form body can be taller than the dialog.
    reveal_error: bool,
    focused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BomPartDraft {
    value: String,
    quantity: String,
    manufacturer: String,
    mpn: String,
    datasheet: String,
    description: String,
    fields: std::collections::BTreeMap<String, String>,
}

impl BomPartDraft {
    fn from_part(part: &pcbcraft_engine::part_instances::bom_parts::BomPart) -> Self {
        Self {
            value: part.value.clone(),
            quantity: part.quantity.to_string(),
            manufacturer: part.manufacturer.clone().unwrap_or_default(),
            mpn: part.mpn.clone().unwrap_or_default(),
            datasheet: part.datasheet.clone().unwrap_or_default(),
            description: part.description.clone().unwrap_or_default(),
            fields: part.fields.clone(),
        }
    }

    /// Convert one dialog draft row into a BOM-only part for `part.set_fields`.
    ///
    /// Parses `quantity` as an unsigned integer (returning a 1-based row error on parse failure),
    /// trims `value` and optional text fields, and omits blank optional values (`manufacturer`,
    /// `mpn`, `datasheet`, `description`) while keeping `fields` intact. The engine validates
    /// quantity bounds (`1..=MAX_QUANTITY`), normalizes custom fields, and checks the complete
    /// list before committing.
    fn to_part(&self, row: usize) -> Result<pcbcraft_engine::part_instances::bom_parts::BomPart, String> {
        let quantity = self.quantity.trim().parse::<u32>().map_err(|_| {
            format!(
                "BOM-only part {}: quantity must be a whole number from 1 to {}.",
                row + 1,
                pcbcraft_engine::part_instances::bom_parts::MAX_QUANTITY
            )
        })?;
        let optional = |text: &str| {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        Ok(pcbcraft_engine::part_instances::bom_parts::BomPart {
            value: self.value.trim().to_owned(),
            quantity,
            manufacturer: optional(&self.manufacturer),
            mpn: optional(&self.mpn),
            datasheet: optional(&self.datasheet),
            description: optional(&self.description),
            fields: self.fields.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    General,
    BomParts,
    Terminals,
    Library,
}

/// Definition actions leave the property draft only after its source and pending edits are checked.
#[derive(Clone, Copy)]
enum LibraryAction {
    EditCopy,
    EditLibrary,
    PackageModel,
    Sources,
}

impl Edit {
    /// Address the selected symbol consistently across inline and expanded Properties.
    fn scope(&self) -> String {
        format!("properties:{}:symbol:{}", self.source.view().0, self.symbol)
    }

    /// Keep the draft open with the refusal and bring it into view on the next frame.
    fn refuse(&mut self, error: String) {
        self.error = Some(error);
        self.reveal_error = true;
    }

    fn has_simulation_source(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.simulation_source.is_some();
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Keep the same transaction controls available above or below the property fields.
    fn inline_actions(&mut self, ui: &mut Ui, current: &Self) -> bool {
        if let Some(error) = &self.error {
            ui.label(shell::error(error));
        }
        if !self.changed() {
            return false;
        }
        let scope = self.scope();
        let apply = pcbcraft_chrome::controls::named_button(ui, true, "Apply changes", format!("{scope}:apply")).clicked();
        if pcbcraft_chrome::controls::named_button(ui, true, "Reset changes", format!("{scope}:reset")).clicked() {
            *self = current.clone();
        }
        apply
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn simulation_source_changed(&self) -> bool {
        self.simulation_source.as_ref().is_some_and(crate::circuit_flow::SourceEdit::changed)
    }

    #[cfg(target_arch = "wasm32")]
    fn simulation_source_changed(&self) -> bool {
        false
    }

    /// Present the source settings with the selected symbol's other instance properties.
    #[cfg(not(target_arch = "wasm32"))]
    fn simulation_source_fields(&mut self, ui: &mut Ui) {
        let scope = format!("{}:simulation", self.scope());
        if let Some(source) = &mut self.simulation_source {
            pcbcraft_chrome::controls::named_collapsing_unindented(ui, "simulation-source", "Simulation source", true, None, scope.clone(), |ui| {
                source.show(ui, &scope)
            });
        }
    }

    /// Keep pending changes distinguishable from a view-only inspection.
    fn changed(&self) -> bool {
        (&self.reference, &self.value, self.rotation) != (&self.original.0, &self.original.1, self.original.2)
            || self.position() != Ok(self.original_position)
            || self.designator_locked != self.original_designator_locked
            || self.metadata != self.original_metadata
            || self.simulation_source_changed()
            || self.layouts().as_ref() != Ok(&self.original_layout)
    }

    /// Whether the BOM-only parts tab has unsaved additions, edits or removals.
    fn bom_parts_changed(&self) -> bool {
        self.bom_parts != self.original_bom_parts
    }

    /// Parse all BOM-only part rows into engine records before sending `part.set_fields`.
    fn parsed_bom_parts(&self) -> Result<Vec<pcbcraft_engine::part_instances::bom_parts::BomPart>, String> {
        self.bom_parts.iter().enumerate().map(|(index, draft)| draft.to_part(index)).collect()
    }

    /// Parse both axes before submitting any field, naming invalid coordinates in the error.
    /// The command validates the narrower schematic bounds before committing the whole draft.
    fn position(&self) -> Result<Point, String> {
        Ok(Point {
            x_nm: units::parse_length(&self.x, self.units).map_err(|error| format!("X: {error}"))?,
            y_nm: units::parse_length(&self.y, self.units).map_err(|error| format!("Y: {error}"))?,
        })
    }

    /// Reformat valid draft coordinates in the new display unit without applying them. Invalid
    /// text stays visible for correction, with bare values subsequently read in the new unit.
    fn set_units(&mut self, unit: Unit) {
        if self.units != unit {
            for text in [&mut self.x, &mut self.y] {
                if let Ok(nm) = units::parse_length(text, self.units) {
                    *text = units::edit_label(nm, unit);
                }
            }
            for draft in self.appearance.values_mut() {
                draft.set_units(self.units, unit);
            }
            self.units = unit;
        }
    }

    /// Record intent for a future annotator without disabling deliberate reference edits.
    fn designator_lock(&mut self, ui: &mut Ui) {
        let handle = format!("{}:designator_locked", self.scope());
        pcbcraft_chrome::controls::named_checkbox(ui, &mut self.designator_locked, "Lock designator", handle)
            .on_hover_text("Record a lock for future automatic annotation. Manual reference edits remain available.");
    }

    /// Both forms edit the same placement draft. Enter in a coordinate field requests Apply.
    fn position_fields(&mut self, ui: &mut Ui) -> bool {
        let scope = self.scope();
        let x = chrome::named_text(ui, "X", &mut self.x, format!("{scope}:x"));
        let y = chrome::named_text(ui, "Y", &mut self.y, format!("{scope}:y"));
        (x.lost_focus() || y.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter))
    }

    /// The compact and expanded forms share reference/value/orientation and coordinate drafts.
    fn fields(&mut self, ui: &mut Ui) -> bool {
        let scope = self.scope();
        chrome::named_text(ui, "Reference", &mut self.reference, format!("{scope}:reference"));
        self.designator_lock(ui);
        chrome::named_text(ui, "Value", &mut self.value, format!("{scope}:value"));
        chrome::named_rotation(ui, &mut self.rotation, &format!("{scope}:rotation"));
        self.position_fields(ui)
    }
}

impl PcbApp {
    /// Capture the focused sheet's actual selection, never a cross-probe highlight or another view.
    pub(super) fn read_property_edit(&self) -> Option<Edit> {
        let source = self.views.active.input(&self.session)?;
        let id = self.views.active.schematic.selection.single_symbol()?;
        let project = self.views.active.snapshot(&self.session)?;
        let symbol = project.symbol(id)?;
        let component = project.component(symbol)?;
        let reference = component.reference().to_owned();
        let value = component.display_value().into_owned();
        let rotation = u16::from(symbol.turns()) * 90;
        let units = self.preferences.units;
        let bom_parts: Vec<_> = component.bom_parts.iter().map(BomPartDraft::from_part).collect();
        Some(Edit {
            source,
            symbol: id.to_owned(),
            component: component.id(),
            definition: symbol.definition.clone(),
            unit: symbol.unit_id().to_owned(),
            available_units: project.available_units(&component.id()).iter().map(|unit| unit.unit_id().to_owned()).collect(),
            original: (reference.clone(), value.clone(), rotation),
            designator_locked: component.designator_locked(),
            original_designator_locked: component.designator_locked(),
            metadata: component.metadata.clone(),
            original_metadata: component.metadata.clone(),
            original_bom_parts: bom_parts.clone(),
            bom_parts,
            #[cfg(not(target_arch = "wasm32"))]
            simulation_source: crate::circuit_flow::SourceEdit::for_component(project.as_ref(), component, self.views.active.simulation.as_ref()),
            original_layout: symbol.field_layout.clone(),
            appearance: fields::appearances(&component.metadata, &symbol.field_layout, units),
            reference,
            value,
            rotation,
            x: units::edit_label(symbol.position.x_nm, units),
            y: units::edit_label(symbol.position.y_nm, units),
            units,
            original_position: symbol.position,
            tab: Tab::General,
            appearance_field: "reference".into(),
            error: None,
            reveal_error: false,
            focused: false,
        })
    }

    /// Drop a drawing's unapplied draft once that drawing is no longer the single selection.
    /// Called every frame before either card is drawn, so it also runs while Properties is
    /// hidden or the Net Inspector holds the card: reselecting the drawing never restores an
    /// edit made before the selection moved.
    pub(super) fn drop_stale_graphic_draft(&mut self) {
        let selected = self.views.active.schematic.selection.single_graphic();
        let properties = &mut self.views.active.schematic.properties;
        if properties.graphic_draft.as_ref().is_some_and(|draft| Some(draft.graphic_id()) != selected) {
            properties.graphic_draft = None;
            if properties.changed_inspector.as_ref().is_some_and(|(_, owner)| owner.single_graphic().is_some()) {
                properties.changed_inspector = None;
            }
        }
    }

    /// Keep the inspector's geometry stable across selection changes. A modal replaces its
    /// controls with a read-only summary, preserving clearance without competing field editors.
    pub(super) fn selection_properties(&mut self, ui: &mut Ui, canvas: Rect, area: Rect) -> Rect {
        if !self.properties_open || (area.width() < 600.0 && self.parts.open) {
            let properties = &mut self.views.active.schematic.properties;
            if let Some(inspector) = &mut properties.wire_appearance {
                inspector.clear_width_focus();
            }
            properties.rect = Rect::NOTHING;
            return Rect::NOTHING;
        }
        self.views.active.schematic.properties.changed_inspector = None;
        let nets_selected =
            crate::net_appearance::has_net_selection(self.session.project(), self.views.active.target(), &self.views.active.schematic.selection);
        if !nets_selected {
            self.views.active.schematic.properties.wire_appearance = None;
        }
        if self.views.active.schematic.selection.single_net_label().is_some() {
            self.views.active.schematic.properties.draft = None;
            if let Some(rect) = self.net_label_inspector(ui, canvas, area) {
                return rect;
            }
        } else {
            self.views.active.schematic.properties.net_draft = None;
        }
        if self.views.active.schematic.selection.single_text().is_some() {
            self.views.active.schematic.properties.draft = None;
            if let Some(rect) = self.text_inspector(ui, canvas, area) {
                return rect;
            }
        } else {
            self.views.active.schematic.properties.text_draft = None;
        }
        if self.views.active.schematic.selection.single_graphic().is_some() {
            self.views.active.schematic.properties.draft = None;
            if let Some(rect) = self.graphic_inspector(ui, canvas, area) {
                return rect;
            }
        }
        let width = pcbcraft_chrome::workspace::panels::card_width(canvas, true);
        let Some(current) = self.read_property_edit() else {
            if self.views.active.schematic.properties.draft.take().is_some_and(|edit| edit.changed()) {
                self.message = Some("Selection changed; unapplied property edits were discarded.".into());
            }
            let count = self.views.active.schematic.selection.len() + self.views.active.inspection.len();
            let enabled = matches!(self.dialog, Dialog::None);
            let mut net_rules = false;
            let mut net_appearance = None;
            let inspection_labels = crate::inspection_selection::labels(&self.session, &self.views.active.inspection);
            if nets_selected && enabled && !self.views.active.schematic.properties.collapsed {
                self.sync_wire_appearance();
            }
            let appearance_enabled = enabled && !self.files.busy() && !self.project_action_pending();
            let sheet = match self.views.active.target() {
                Some(crate::editor_view::DocumentTarget::Sheet(sheet)) if count == 0 => Some(sheet),
                _ => None,
            };
            let project = self.session.snapshot();
            let highlighted_net = if count == 0 {
                self.views.net_probe_for(self.views.active.id(), &self.session).map(|probe| {
                    project
                        .as_deref()
                        .and_then(|project| {
                            let graph = project.borrowed_electrical_connectivity();
                            probe
                                .schematic
                                .as_ref()
                                .and_then(|endpoints| endpoints.iter().find_map(|&endpoint| graph.net_index_for_endpoint(endpoint)))
                                .map(|index| crate::net_appearance::NetIdentity::at(project, index))
                        })
                        .unwrap_or_else(|| crate::net_appearance::NetIdentity::named(probe.name.clone()))
                })
            } else {
                None
            };
            let revision = self.session.revision();
            let view = self.views.active.id();
            let properties = &mut self.views.active.schematic.properties;
            let bulk = properties.wire_appearance.as_ref().is_some_and(crate::net_appearance::Inspector::is_bulk);
            let mut parameter_change = None;
            let (rect, collapse, close) = self.views.active.panels[crate::workspace_panels::PROPERTIES].show_dismissible(
                ui,
                egui::Id::unique(("selection_properties", self.views.host)),
                "Properties",
                canvas,
                area,
                properties.collapsed,
                width,
                |ui| {
                    chrome::inspector_body(ui);
                    if let Some(identity) = &highlighted_net {
                        crate::net_appearance::identity_row(ui, identity);
                    }
                    if let (Some(sheet), Some(project)) = (sheet, project.as_deref())
                        && enabled
                    {
                        parameter_change = crate::sheet_parameters::show(ui, project, sheet, revision, &mut properties.parameters, view);
                        return;
                    }
                    if let [label] = inspection_labels.as_slice() {
                        ui.label(label);
                    } else if !inspection_labels.is_empty() {
                        ui.label(format!("{} pins selected", inspection_labels.len()));
                    }
                    if inspection_labels.is_empty() || count > inspection_labels.len() {
                        ui.label(if count == 0 { "Nothing selected".to_owned() } else { format!("{count} items selected") });
                    }
                    if nets_selected {
                        let rules_label = if bulk { "Manage net classes…" } else { "Net rules…" };
                        net_rules = ui.add_enabled_ui(enabled, |ui| pcbcraft_chrome::controls::button(ui, rules_label)).inner.clicked();
                        if enabled && let Some(inspector) = &mut properties.wire_appearance {
                            net_appearance = ui.add_enabled_ui(appearance_enabled, |ui| inspector.show(ui)).inner;
                        }
                    }
                },
            );
            if close {
                self.properties_open = false;
            }
            if collapse {
                self.views.active.schematic.properties.collapsed = !self.views.active.schematic.properties.collapsed;
            }
            self.views.active.schematic.properties.rect = rect;
            if net_rules {
                if bulk {
                    self.begin_rules();
                } else {
                    self.begin_net_rules();
                }
            }
            if let Some((command, params)) = net_appearance {
                self.run(command, &params);
                if self.message.is_none() {
                    self.views.active.schematic.properties.wire_appearance = None;
                }
            }
            // A paper or frame pick takes the Browser's deferred path, so it is validated against
            // this view and revision exactly like the sheet's context menu.
            match (parameter_change, sheet) {
                (Some(crate::sheet_parameters::Edit::Parameter(change)), Some(sheet)) => {
                    self.run(pcbcraft_engine::parameters::SET, &change.params(sheet, revision));
                }
                (Some(crate::sheet_parameters::Edit::PageReferences(mut params)), Some(_)) => {
                    params["expected_revision"] = serde_json::json!(revision);
                    self.run(pcbcraft_engine::page_references::SET, &params);
                }
                (Some(crate::sheet_parameters::Edit::Page(action)), Some(_)) => {
                    let view = self.views.active.id();
                    self.queue_view_action(ui.ctx(), view, crate::editor_windows::ViewAction::Browse(action));
                }
                _ => {}
            }
            return rect;
        };
        let enabled = matches!(self.dialog, Dialog::None);
        let units = self.preferences.units;
        let footprint = self.package_label(&current.component);
        let project = self.session.snapshot();
        let view = self.views.active.id();
        let ties_enabled = enabled && !self.files.busy() && !self.project_action_pending();
        let mut constraints = crate::decoupling_ties::Outcome::default();
        let native_part = self
            .session
            .project()
            .and_then(|project| project.components().find(|part| part.id() == current.component))
            .is_some_and(|part| part.part.is_some());
        let state = &mut self.views.active.schematic.properties;
        let mut edit = match state.draft.take() {
            Some(edit) if edit.source == current.source && edit.symbol == current.symbol => {
                #[cfg(not(target_arch = "wasm32"))]
                let edit = if edit
                    .simulation_source
                    .as_ref()
                    .zip(current.simulation_source.as_ref())
                    .is_some_and(|(draft, current)| draft.needs_refresh(current))
                {
                    Edit { simulation_source: current.simulation_source.clone(), ..edit }
                } else {
                    edit
                };
                edit
            }
            Some(edit) => {
                if edit.changed() {
                    self.message = Some("Selection or revision changed; unapplied property edits were discarded.".into());
                }
                current.clone()
            }
            None => current.clone(),
        };
        let mut apply = false;
        let mut more = false;
        let mut place_unit = None;
        let mut choose = false;
        let can_choose = !edit.changed();
        edit.set_units(units);
        let (rect, collapse, close) = self.views.active.panels[crate::workspace_panels::PROPERTIES].show_dismissible(
            ui,
            egui::Id::unique(("selection_properties", self.views.host)),
            "Properties",
            canvas,
            area,
            state.collapsed,
            width,
            |ui| {
                chrome::inspector_body(ui);
                // The saved Base attribute that this card edits, not an unapplied draft or the
                // previewed variant's choice, which the canvas marks show.
                let fitting = edit.original_metadata.attributes.do_not_populate.then_some(DO_NOT_POPULATE);
                chrome::identity_with_state(ui, &edit.reference, &edit.value, fitting);
                if !enabled {
                    return;
                }
                let has_source = edit.has_simulation_source();
                if has_source {
                    apply |= edit.inline_actions(ui, &current);
                }
                #[cfg(not(target_arch = "wasm32"))]
                edit.simulation_source_fields(ui);
                apply |= edit.fields(ui);
                let scope = edit.scope();
                chrome::field(ui, "Footprint", |ui| {
                    let response = pcbcraft_chrome::controls::bounded_button(ui, "choose_footprint", &footprint, ui.available_width(), can_choose)
                        .on_hover_text("Choose footprint");
                    pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:footprint"));
                    choose = response.clicked();
                });
                if native_part
                    && let Some(part) = self
                        .session
                        .project()
                        .and_then(|project| project.components().find(|part| part.id() == edit.component))
                        .and_then(|part| part.part.as_ref())
                {
                    if let Some(manufacturer) = &part.manufacturer {
                        chrome::field(ui, "MPN", |ui| {
                            ui.label(&manufacturer.mpn);
                        });
                    }
                    if part.compatibility()["status"] == "does_not_meet_requirements" {
                        ui.label(shell::error("Manufacturer part needs review"));
                    }
                }
                if !edit.original_bom_parts.is_empty() {
                    let summary = if edit.original_bom_parts.len() == 1 {
                        format!("{}× {}", edit.original_bom_parts[0].quantity, edit.original_bom_parts[0].value)
                    } else {
                        format!("{} items", edit.original_bom_parts.len())
                    };
                    chrome::field(ui, "BOM-only parts", |ui| {
                        ui.label(summary);
                    });
                }
                if !has_source {
                    apply |= edit.inline_actions(ui, &current);
                }
                ui.separator();
                ui.label(shell::dim(format!("Unit {} · {} pins", edit.unit, edit.definition.unit(&edit.unit).map_or(0, |unit| unit.pins().len()))));
                for unit in &edit.available_units {
                    if pcbcraft_chrome::controls::named_button(
                        ui,
                        !edit.changed(),
                        format!("Place unit {unit}"),
                        format!("{scope}:place_unit:{unit}"),
                    )
                    .clicked()
                    {
                        place_unit = Some(unit.clone());
                    }
                }
                // Like the footprint, a tie waits until the draft above is applied or reset.
                if let Some(project) = project.as_deref() {
                    let source = (units, view, edit.source.revision);
                    let enabled = ties_enabled && !edit.changed();
                    constraints = crate::decoupling_ties::placement_constraints(ui, project, &edit.component, None, source, enabled);
                }
                more = pcbcraft_chrome::controls::named_button(ui, true, "More properties ↗", format!("{scope}:more")).clicked();
            },
        );
        if close {
            self.properties_open = false;
        }
        if collapse {
            self.views.active.schematic.properties.collapsed = !self.views.active.schematic.properties.collapsed;
        }
        if apply {
            match self.apply_property_edit(&edit) {
                Ok(false) => {}
                Ok(true) => {
                    if let Some(current) = self.read_property_edit() {
                        edit = current;
                    }
                }
                Err(error) => edit.error = Some(error),
            }
        }
        if constraints.editing {
            self.views.active.schematic.properties.changed_inspector = Some((edit.source, self.views.active.schematic.selection.clone()));
        }
        // Placement constraints edit through the Decoupling form's command, one undo step each.
        if let Some(mut params) = constraints.edit {
            params["expected_revision"] = json!(edit.source.revision);
            self.run(pcbcraft_engine::decoupling::EDIT, &params);
            if self.message.is_none()
                && let Some(current) = self.read_property_edit()
            {
                edit = current;
            }
            self.repaint_editors(ui.ctx());
        }
        if more {
            self.dialog = Dialog::EditFields(Box::new(edit.clone()));
        }
        if choose {
            if native_part {
                self.begin_native_part_properties(edit.component.clone());
            } else {
                self.begin_footprint_assignment(Some(edit.component.clone()));
            }
        }
        if let Some(unit) = place_unit {
            self.views.active.schematic.tool = Some(crate::schematic_canvas::Tool::PlaceSymbol {
                definition: edit.definition.clone(),
                unit,
                component: Some(edit.component.clone()),
                part: None,
                value: edit.value.clone(),
                revision: self.session.revision(),
                turns: 0,
            });
        }
        self.views.active.schematic.properties.draft = Some(edit);
        self.views.active.schematic.properties.rect = rect;
        rect
    }

    /// Describe the exact assignment without resolving a newer library revision.
    fn package_label(&self, component: &str) -> String {
        self.session
            .project()
            .and_then(|p| p.footprint_assignments().into_iter().find(|a| a["component"] == component))
            .and_then(|a| a["definition"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "Choose footprint…".into())
    }

    /// Commit supported properties in one command and undo step. A stale view cannot redirect the edit.
    /// Returns whether it was made: an edit that would join nets opens their review instead.
    fn apply_property_edit(&mut self, edit: &Edit) -> Result<bool, String> {
        if !self.views.active.accepts(edit.source, &self.session) {
            return Err("View or project changed; reopen properties to continue.".into());
        }
        if self.views.active.schematic.selection.single_symbol() != Some(edit.symbol.as_str()) {
            return Err("Selection changed; reopen properties to continue.".into());
        }
        let position = edit.position()?;
        let layouts = edit.layouts()?;
        let mut params = json!({"symbol":edit.symbol,"reference":edit.reference,"value":edit.value,"rotation":edit.rotation,
            "metadata":edit.metadata,"field_layout":layouts,"designator_locked":edit.designator_locked,
            "x_nm":position.x_nm,"y_nm":position.y_nm,"auto_heal":self.preferences.auto_heal_wires,"expected_revision":edit.source.revision});
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(source) = &edit.simulation_source
            && source.changed()
        {
            params["simulation_source"] = json!(source.settings()?);
        }
        if let Some(crate::editor_view::DocumentTarget::Sheet(sheet)) = self.views.active.target() {
            params["sheet"] = json!(sheet.id());
        }
        if let Err(error) = self.session.apply(SET_SYMBOL_FIELDS, &params) {
            self.review_net_joins(SET_SYMBOL_FIELDS, &params, &error);
            return if matches!(self.dialog, Dialog::NetJoin(_)) { Ok(false) } else { Err(error.to_string()) };
        }
        self.views.active.schematic.properties.draft = None;
        self.views.sync(&self.session);
        self.message = None;
        Ok(true)
    }

    /// Present component, placement and library actions using the shared Preferences form
    /// chrome. Definition authoring and package choice have explicit actions rather than raw fields.
    pub(super) fn symbol_properties_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        edit.set_units(self.preferences.units);
        let mut apply = false;
        let mut choose = false;
        let mut library_action = None;
        let mut pin_function = None;
        let mut save_bom_parts = false;
        let can_choose = !edit.changed() && !edit.bom_parts_changed();
        let title = format!("{} · Symbol properties", edit.original.0);
        let footprint = self.package_label(&edit.component);
        let project = self.views.active.snapshot(&self.session);
        let scope = edit.scope();
        let placed = crate::library_editors::placed::Placed::Symbol(edit.symbol.clone());
        let library_refusal = (edit.tab == Tab::Library).then(|| self.placed_library_item(edit.source.view(), &placed).err()).flatten();
        let action = pcbcraft_chrome::catalog::property_form(ctx, "edit_fields", &title, 760.0, "OK", |ui| {
            ui.label(shell::dim(&edit.definition.name));
            chrome::named_tabs(
                ui,
                &mut edit.tab,
                &[
                    (Tab::General, "general", "General"),
                    (Tab::BomParts, "bom_parts", "BOM-only parts"),
                    (Tab::Terminals, "terminals", "Pin functions"),
                    (Tab::Library, "library", "Library"),
                ],
                &format!("{scope}:tab"),
            );
            ui.add_space(pcbcraft_chrome::Tokens::get().space_8);
            match edit.tab {
                Tab::General => {
                    chrome::group(ui, "Part fields", |ui| {
                        apply |= edit.metadata_fields(ui);
                        let response = chrome::field_action(ui, "Footprint", &footprint, can_choose);
                        pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:footprint"));
                        choose = response.clicked();
                        pcbcraft_chrome::controls::named_collapsing(
                            ui,
                            "text_appearance",
                            "Text appearance",
                            false,
                            None,
                            format!("{scope}:appearance"),
                            |ui| edit.field_appearance(ui),
                        );
                    });
                    ui.add_space(pcbcraft_chrome::Tokens::get().space_12);
                    let mut position_apply = false;
                    chrome::split(ui, |ui, column| {
                        if column == 0 {
                            chrome::group(ui, "Placement", |ui| {
                                chrome::field(ui, "Unit", |ui| {
                                    ui.label(edit.unit.as_str());
                                });
                                chrome::named_rotation(ui, &mut edit.rotation, &format!("{scope}:rotation"));
                                position_apply = edit.position_fields(ui);
                            });
                        } else {
                            chrome::group(ui, "Attributes", |ui| edit.attributes(ui));
                        }
                    });
                    apply |= position_apply;
                    #[cfg(not(target_arch = "wasm32"))]
                    edit.simulation_source_fields(ui);
                }
                Tab::BomParts => {
                    ui.label(shell::dim(
                        "BOM-only parts (screws, standoffs, heatsinks) appear in the BOM with their quantity, disappear when this component is deleted, and never enter the netlist or board.",
                    ));
                    if edit.changed() {
                        ui.label(shell::dim("Save BOM-only parts here, then use OK to apply your other changes."));
                    }
                    ui.add_space(pcbcraft_chrome::Tokens::get().space_8);
                    let mut remove = None;
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        if edit.bom_parts.is_empty() {
                            ui.label(shell::dim("No BOM-only parts attached to this component."));
                        }
                        for (index, row) in edit.bom_parts.iter_mut().enumerate() {
                            ui.push_id(("bom_part", index), |ui| {
                                chrome::group(ui, &format!("BOM-only part {}", index + 1), |ui| {
                                    chrome::named_text(ui, "Value", &mut row.value, format!("{scope}:bom_part:{index}:value"));
                                    chrome::named_text(ui, "Quantity", &mut row.quantity, format!("{scope}:bom_part:{index}:quantity"));
                                    chrome::named_text(ui, "Manufacturer", &mut row.manufacturer, format!("{scope}:bom_part:{index}:manufacturer"));
                                    chrome::named_text(ui, "MPN", &mut row.mpn, format!("{scope}:bom_part:{index}:mpn"));
                                    chrome::named_text(ui, "Datasheet", &mut row.datasheet, format!("{scope}:bom_part:{index}:datasheet"));
                                    chrome::named_text(ui, "Description", &mut row.description, format!("{scope}:bom_part:{index}:description"));
                                    if pcbcraft_chrome::controls::named_button(ui, true, "Remove", format!("{scope}:bom_part:{index}:remove"))
                                        .clicked()
                                    {
                                        remove = Some(index);
                                    }
                                });
                            });
                            ui.add_space(pcbcraft_chrome::Tokens::get().space_8);
                        }
                    });
                    if let Some(index) = remove {
                        edit.bom_parts.remove(index);
                    }
                    ui.horizontal(|ui| {
                        let can_add = edit.bom_parts.len() < pcbcraft_engine::part_instances::bom_parts::MAX_BOM_PARTS;
                        if pcbcraft_chrome::controls::named_button(ui, can_add, "Add BOM-only part", format!("{scope}:bom_part:add")).clicked() {
                            edit.bom_parts.push(BomPartDraft {
                                value: String::new(),
                                quantity: "1".into(),
                                manufacturer: String::new(),
                                mpn: String::new(),
                                datasheet: String::new(),
                                description: String::new(),
                                fields: Default::default(),
                            });
                        }
                        if pcbcraft_chrome::controls::named_button(
                            ui,
                            edit.bom_parts_changed(),
                            "Save BOM-only parts",
                            format!("{scope}:bom_part:save"),
                        )
                        .clicked()
                        {
                            save_bom_parts = true;
                        }
                        if edit.bom_parts_changed()
                            && pcbcraft_chrome::controls::named_button(ui, true, "Reset BOM-only parts", format!("{scope}:bom_part:reset")).clicked()
                        {
                            edit.bom_parts = edit.original_bom_parts.clone();
                            edit.error = None;
                        }
                    });
                }
                Tab::Terminals => {
                    if !can_choose {
                        ui.label(shell::dim("Save or reset pending property changes before selecting a pin function."));
                    }
                    if let Some(project) = project.as_deref()
                        && let Some(part) = pin_function_owner(project, &edit.symbol)
                    {
                        pin_function = terminal_functions(ui, &edit, project, part, can_choose);
                    }
                }
                Tab::Library => {
                    if self.views.active.accepts(edit.source, &self.session)
                        && let Some(selection) = project
                            .as_deref()
                            .and_then(|project| project.component(project.symbol(&edit.symbol)?))
                            .and_then(|component| component.part.as_ref())
                    {
                        let orderable = selection.manufacturer.as_ref().map(|part| part.reference());
                        supply_snapshot::show(ui, &self.session, orderable.as_ref());
                    }
                    chrome::group(ui, "Pinned symbol", |ui| {
                        chrome::field(ui, "Library", |ui| {
                            ui.label(&edit.definition.library);
                        });
                        chrome::field(ui, "Symbol", |ui| {
                            ui.label(&edit.definition.id);
                        });
                        chrome::field(ui, "Revision", |ui| {
                            ui.label(edit.definition.revision().to_string());
                        });
                    });
                    chrome::group(ui, "Library actions", |ui| {
                        let pending = "Apply or cancel pending property changes before opening library actions.";
                        let refusal = if can_choose { library_refusal.as_deref() } else { Some(pending) };
                        if !crate::IN_BROWSER
                            && project
                                .as_deref()
                                .and_then(|p| p.component(p.symbol(&edit.symbol)?))
                                .and_then(|c| c.part.as_ref())
                                .is_some_and(|p| p.package.is_some())
                            && pcbcraft_chrome::controls::named_button(ui, can_choose, "Edit package 3D model…", format!("{scope}:package_model"))
                                .on_disabled_hover_text(pending)
                                .on_hover_text("Open the generic part in Parts Library. Read-only parts open as copies.")
                                .clicked()
                        {
                            library_action = Some(LibraryAction::PackageModel);
                        }
                        if crate::library_editors::placed::properties_button(ui, pcbcraft_engine::authoring::Kind::Symbol, &scope, refusal) {
                            library_action = Some(LibraryAction::EditLibrary);
                        }
                        if pcbcraft_chrome::controls::named_button(ui, can_choose, "Edit symbol in this project…", format!("{scope}:edit_copy"))
                            .on_hover_text(
                                "Copy this symbol for this part only. Apply to part instance in the Symbol Editor; libraries do not change.",
                            )
                            .on_disabled_hover_text(pending)
                            .clicked()
                        {
                            library_action = Some(LibraryAction::EditCopy);
                        }
                        if pcbcraft_chrome::controls::named_button(ui, can_choose, "Manage libraries…", format!("{scope}:manage_libraries"))
                            .on_disabled_hover_text(pending)
                            .clicked()
                        {
                            library_action = Some(LibraryAction::Sources);
                        }
                        ui.label(shell::dim(
                            "Edit symbol in this project makes a Project-only copy. Placed parts take a newer library revision only through Libraries → Updates.",
                        ));
                    });
                }
            }
            if let Some(error) = &edit.error {
                let refusal = ui.label(shell::error(error));
                if std::mem::take(&mut edit.reveal_error) {
                    refusal.scroll_to_me(Some(egui::Align::Center));
                }
            }
        });
        apply |= action.primary;
        if let Some((terminal, function)) = pin_function {
            if !self.views.active.accepts(edit.source, &self.session) {
                edit.refuse("View or project changed; reopen symbol properties to continue.".into());
                self.dialog = Dialog::EditFields(Box::new(edit));
                return;
            }
            self.run(
                pcbcraft_engine::pin_functions::SET,
                &json!({
                    "target":{"part":edit.component,"terminal":terminal},"function":function,"expected_revision":edit.source.revision
                }),
            );
            if let Some(error) = self.message.take() {
                edit.refuse(error);
                self.dialog = Dialog::EditFields(Box::new(edit));
            } else if let Some(mut refreshed) = self.read_property_edit() {
                refreshed.tab = Tab::Terminals;
                self.dialog = Dialog::EditFields(Box::new(refreshed));
            }
        } else if save_bom_parts {
            if !self.views.active.accepts(edit.source, &self.session) {
                edit.refuse("View or project changed; reopen symbol properties to continue.".into());
                self.dialog = Dialog::EditFields(Box::new(edit));
                return;
            }
            match edit.parsed_bom_parts() {
                Ok(parts) => {
                    self.run(
                        pcbcraft_engine::part_instances::SET_FIELDS,
                        &json!({"edits":[{"component":edit.component,"bom_parts":parts}],"expected_revision":edit.source.revision}),
                    );
                    if let Some(error) = self.message.take() {
                        edit.refuse(error);
                        self.dialog = Dialog::EditFields(Box::new(edit));
                    } else if let Some(refreshed) = self.read_property_edit().filter(|current| current.symbol == edit.symbol) {
                        // SET_FIELDS changed only the attachments. Keep even invalid General input
                        // and advance the draft to the revision that includes the saved parts.
                        // The dialog owns the pending edits; retire the inspector's pre-save copy.
                        if let Some(view) = self.views.view_mut(edit.source.view()) {
                            view.schematic.properties.draft = None;
                        }
                        edit.source = refreshed.source;
                        edit.bom_parts = refreshed.bom_parts;
                        edit.original_bom_parts = refreshed.original_bom_parts;
                        edit.error = None;
                        self.dialog = Dialog::EditFields(Box::new(edit));
                    }
                }
                Err(error) => {
                    edit.refuse(error);
                    self.dialog = Dialog::EditFields(Box::new(edit));
                }
            }
        } else if apply {
            if !self.views.active.accepts(edit.source, &self.session) {
                self.message = Some("View or project changed; reopen the symbol fields to continue editing.".into());
                return;
            }
            if edit.bom_parts_changed() && !edit.changed() {
                match edit.parsed_bom_parts() {
                    Ok(parts) => {
                        self.run(
                            pcbcraft_engine::part_instances::SET_FIELDS,
                            &json!({"edits":[{"component":edit.component,"bom_parts":parts}],"expected_revision":edit.source.revision}),
                        );
                        if let Some(error) = self.message.take() {
                            edit.refuse(error);
                            self.dialog = Dialog::EditFields(Box::new(edit));
                        } else if let Some(view) = self.views.view_mut(edit.source.view()) {
                            // General edits may have been reverted only in the dialog.
                            view.schematic.properties.draft = None;
                        }
                    }
                    Err(error) => {
                        edit.refuse(error);
                        self.dialog = Dialog::EditFields(Box::new(edit));
                    }
                }
            } else if edit.bom_parts_changed() {
                edit.refuse("Save or reset BOM-only parts before applying placement and field changes.".into());
                self.dialog = Dialog::EditFields(Box::new(edit));
            } else if let Err(error) = self.apply_property_edit(&edit) {
                edit.refuse(error);
                self.dialog = Dialog::EditFields(Box::new(edit));
            } else if let Dialog::NetJoin(review) = &mut self.dialog {
                review.then(crate::net_join::Then::EditFields(Box::new(edit)));
            }
        } else if choose {
            self.begin_footprint_assignment(Some(edit.component));
        } else if let Some(library_action) = library_action {
            if !self.views.active.accepts(edit.source, &self.session) || !can_choose {
                edit.refuse("View or project changed; reopen symbol properties to continue.".into());
                self.dialog = Dialog::EditFields(Box::new(edit));
            } else {
                match library_action {
                    LibraryAction::EditCopy => {
                        self.select(pcbcraft_engine::selection::Selection::one_symbol(edit.symbol.clone()));
                        if let Err(error) = self.fork_library_selection(pcbcraft_engine::authoring::Kind::Symbol) {
                            edit.refuse(error);
                            self.dialog = Dialog::EditFields(Box::new(edit));
                        }
                    }
                    LibraryAction::PackageModel => {
                        if let Err(error) = self.edit_placed_package(ctx, &edit.component) {
                            edit.refuse(error);
                            self.dialog = Dialog::EditFields(Box::new(edit));
                        }
                    }
                    LibraryAction::EditLibrary => {
                        if let Err(error) = self.request_placed_library_item(ctx, edit.source.view(), placed) {
                            edit.refuse(error);
                            self.dialog = Dialog::EditFields(Box::new(edit));
                        }
                    }
                    LibraryAction::Sources => self.open_library_workspace(ctx),
                }
            }
        } else if action.close {
            if let Some(view) = self.views.view_mut(edit.source.view()) {
                view.schematic.properties.draft = None;
            }
        } else {
            self.dialog = Dialog::EditFields(Box::new(edit));
        }
    }
}

/// Resolve a modal's addressed placement and logical part using the sheet and part indexes.
fn pin_function_owner<'a>(project: &'a pcbcraft_engine::Project, symbol: &str) -> Option<&'a pcbcraft_engine::schematic::PartInstance> {
    #[cfg(test)]
    PIN_MODAL_LOOKUPS.set(PIN_MODAL_LOOKUPS.get() + 1);
    project.component(project.symbol(symbol)?)
}

#[cfg(test)]
thread_local! {
    /// Count actual modal owner queries without mixing independent test frames.
    static PIN_MODAL_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Render effective pin functions in the placed unit's pin list. A selection is a separate
/// immediate edit rather than an uncommitted field on the placement draft. Supply ranges
/// display the pinned part definition's ratings for the declared power inputs.
fn terminal_functions(
    ui: &mut Ui,
    edit: &Edit,
    project: &pcbcraft_engine::Project,
    part: &pcbcraft_engine::schematic::PartInstance,
    enabled: bool,
) -> Option<(String, Option<String>)> {
    use pcbcraft_engine::schematic::ElectricalType::PowerIn;

    let pins = edit.definition.unit(&edit.unit).map_or(&[][..], |unit| unit.pins());
    let definition = part.part.as_ref();
    let show_supply = definition.is_some() && pins.iter().any(|pin| pin.electrical_type == PowerIn);
    let scope = edit.scope();
    let mut selected = None;
    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        egui::Grid::new("property_terminals").num_columns(if show_supply { 5 } else { 3 }).show(ui, |ui| {
            ui.strong("Terminal");
            ui.strong("Name");
            ui.strong("Electrical type");
            if show_supply {
                ui.strong("Supply minimum");
                ui.strong("Supply maximum");
            }
            ui.end_row();
            for pin in pins {
                ui.label(&pin.number);
                let (name, kind) = project.effective_pin(part, pin);
                if pin.alternates.is_empty() {
                    ui.label(name.unwrap_or("—"));
                } else {
                    let mut current = project.pin_function(part, &pin.number).unwrap_or_default().to_owned();
                    let mut options = vec![("", format!("{} (Primary)", pin.name.as_deref().unwrap_or("—")))];
                    options.extend(pin.alternates.iter().map(|alternate| (alternate.name.as_str(), alternate.name.clone())));
                    let prior = current.clone();
                    ui.add_enabled_ui(enabled, |ui| {
                        let response = chrome::named_choice(
                            ui,
                            "",
                            egui::IdSalt::new(("pin_function", &pin.number)),
                            &mut current,
                            &options,
                            &format!("{scope}:terminal:{}:function", pin.number),
                        );
                        response.widget_info(|| {
                            let mut info =
                                egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), format!("Pin function for terminal {}", pin.number));
                            info.current_text_value = options.iter().find(|(value, _)| *value == current.as_str()).map(|(_, label)| label.clone());
                            info
                        });
                    });
                    if current != prior {
                        selected = Some((pin.number.clone(), (!current.is_empty()).then_some(current)));
                    }
                }
                ui.label(kind.as_str().replace('_', " "));
                if show_supply {
                    let range = definition.and_then(|part| part.supply_range(&pin.number));
                    let show = |bound: Option<&pcbcraft_engine::library::parts::Value>| {
                        bound.map_or_else(|| if pin.electrical_type == PowerIn { "Unknown" } else { "—" }.into(), |value| value.display())
                    };
                    ui.label(show(range.and_then(|range| range.supply_min.as_ref())));
                    ui.label(show(range.and_then(|range| range.supply_max.as_ref())));
                }
                ui.end_row();
            }
        });
    });
    selected
}

#[cfg(test)]
mod coordinate_tests;
#[cfg(test)]
mod field_tests;
#[cfg(test)]
mod pin_function_projection_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{click, harness, resistor_at_origin};
    use egui_kittest::kittest::Queryable;

    /// Compact and expanded views retain one draft and publish one transaction, while Cancel
    /// and external revisions never apply pending text to a different object.
    #[test]
    fn compact_and_expanded_properties_share_atomic_history() {
        let mut h = harness();
        resistor_at_origin(&mut h);
        h.state_mut().properties_open = true;
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol("symbol-2".into()));
        h.run();
        let before = h.state().session.snapshot().unwrap();
        h.get_by_label("Value").click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_label("Value").type_text("4.7k");
        h.run();
        click(&mut h, "More properties ↗");
        assert_eq!(h.get_by_label("Value").value().as_deref(), Some("4.7k"));
        h.get_by_label("Rotation").scroll_to_me();
        h.run();
        click(&mut h, "Rotation");
        click(&mut h, "90°");
        let revision = h.state().session.revision();
        click(&mut h, "OK");
        assert_eq!(h.state().session.revision(), revision + 1);
        assert_eq!(h.state().session.inspect()["project"]["schematic"]["symbols"][0]["rotation"], 90);
        assert_eq!(h.state().session.inspect()["project"]["schematic"]["symbols"][0]["value"], "4.7k");
        h.state_mut().session.apply("edit.undo", &serde_json::Value::Null).unwrap();
        h.run();
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        click(&mut h, "More properties ↗");
        click(&mut h, "Cancel");
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }

    /// The first real constructor enables Properties; headless composition retains explicit
    /// panel choices. Hiding the panel changes no authored document data.
    #[test]
    fn properties_toggle_is_a_window_action() {
        let mut h = crate::tests::startup_harness();
        assert!(h.state().properties_open);
        crate::tests::new_project_tile(&h).click();
        h.run();
        let before = h.state().session.inspect();
        click(&mut h, "View");
        click(&mut h, "Toggle Properties");
        assert!(!h.state().properties_open);
        assert_eq!(h.state().session.inspect(), before);
    }

    /// The card names a saved Do not populate state under the reference and value, and a fitted
    /// part's card has no such line.
    #[test]
    fn card_header_shows_do_not_populate() {
        let mut h = harness();
        resistor_at_origin(&mut h);
        h.state_mut().properties_open = true;
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol("symbol-2".into()));
        h.run();
        assert!(h.query_by_label(DO_NOT_POPULATE).is_none(), "a fitted part shows no state line");
        let (reference, value, mut metadata) = {
            let project = h.state().session.snapshot().unwrap();
            let part = project.component(&project.symbols()[0]).unwrap();
            (part.reference().to_owned(), part.value().to_owned(), part.metadata.clone())
        };
        metadata.attributes.do_not_populate = true;
        let revision = h.state().session.revision();
        let params = json!({"symbol":"symbol-2","reference":reference,"value":value,"metadata":metadata,"expected_revision":revision});
        h.state_mut().run(SET_SYMBOL_FIELDS, &params);
        h.run();
        assert_eq!(h.state().session.revision(), revision + 1);
        let state = h.get_by_label(DO_NOT_POPULATE).rect();
        assert!(h.state().views.active.schematic.properties.rect.contains_rect(state), "the state line is on the card: {state:?}");
    }

    /// A narrow host stacks Browser and Properties without clipping editable controls.
    #[test]
    fn compact_host_stacks_properties_with_bounded_fields() {
        let mut h = harness();
        resistor_at_origin(&mut h);
        h.state_mut().properties_open = true;
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol("symbol-2".into()));
        for width in [1200.0, 420.0] {
            h.set_size(egui::vec2(width, 900.0));
            h.run();
            for label in ["Reference", "Value", "X", "Y"] {
                let rect = h.get_by_label(label).rect();
                assert!(rect.left() >= 0.0 && rect.right() <= width, "{label}: {rect:?}");
            }
            if width < 600.0 {
                assert!(h.state().views.active.schematic.properties.rect.top() > h.state().browser.rect().bottom());
            }
        }
    }
}
