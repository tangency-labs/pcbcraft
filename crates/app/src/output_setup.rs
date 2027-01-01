//! Shared fabrication setup for PCB Layout and Manufacturing.
use crate::{
    Dialog, PcbApp, board_outputs,
    editor_layout::HostId,
    editor_view::{ViewId, Workspace},
    output_fields::{OriginField, layer_choices},
};
use egui::{Context, Ui};
use pcbcraft_chrome::{
    controls, properties, settings, shell,
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::board::{
    fabrication::{archive_name, supports_gerber_layer},
    output_recipe::{self, Content, Recipe, Units},
    panel::{Panel, PanelPreview},
    setup::{Layer, LayerPurpose, Side},
    view::BoardTarget,
};
use serde_json::json;
use uuid::Uuid;

/// A disposable form bound to the physical board, project opening and originating pane.
#[derive(Debug)]
pub(super) struct Draft {
    view: ViewId,
    board: BoardTarget,
    opening: u64,
    revision: u64,
    panel_preview: PanelPreview,
    initialized: bool,
    layers: Vec<Layer>,
    defaults: Content,
    recipes: Vec<Recipe>,
    recipe: Option<Uuid>,
    content: Content,
    output_name: String,
    origin: OriginField,
    feedback: Option<Result<(), String>>,
    /// The board's User layers, offered as the assembly drawing's notes layer.
    user_layers: Vec<Layer>,
    /// The chosen notes layer; never saved in a recipe.
    notes: Option<Uuid>,
    /// The board's saved print sets, by ID and name.
    print_sets: Vec<(Uuid, String)>,
    /// The print set **Generate print set PDF** draws.
    print_set: Option<Uuid>,
    /// One-off Gerber option, not part of a saved recipe.
    neutral_net_names: bool,
    /// The project's assembly variants by name, offered as the assembly drawing's build.
    variants: Vec<(Uuid, String)>,
    /// The build to draw, `None` for Base; never saved in a recipe.
    build: Option<Uuid>,
    /// Whether to open the Manufacturing workspace once the ZIP finishes saving; saved per user,
    /// never in a recipe or project.
    open_in_viewer: bool,
}

impl Draft {
    /// Keep output controls tied to the board and the currently selected recipe.
    fn scope(&self) -> String {
        let recipe = self.recipe.map_or_else(|| "new".to_owned(), |recipe| recipe.to_string());
        format!("output_setup:{}:{}:{recipe}", self.view.0, self.board.board)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// Load the selected recipe or the board's default selection into independent form fields.
    fn load(&mut self, recipe: Option<Uuid>) {
        self.recipe = recipe;
        self.neutral_net_names = false;
        self.content = recipe
            .and_then(|id| self.recipes.iter().find(|entry| entry.id == id))
            .map_or_else(|| self.defaults.clone(), |entry| entry.content.clone());
        self.output_name.clone_from(&self.content.file_stem);
        self.origin = OriginField::new(self.content.origin);
        self.feedback = None;
    }

    /// Resolve the displayed output name into a valid file stem. Preserve a loaded saved recipe's
    /// stored stem verbatim while the field still holds that exact text; normalize only edited input.
    fn resolved_file_stem(&self) -> Result<String, String> {
        if let Some(saved) = self.recipe.and_then(|id| self.recipes.iter().find(|entry| entry.id == id))
            && self.output_name == saved.content.file_stem
        {
            return Ok(saved.content.file_stem.clone());
        }
        output_stem(&self.output_name)
    }

    /// Return the selected recipe ID only when the draft matches that saved recipe unmodified.
    fn saved_recipe(&self, content: &Content) -> Option<Uuid> {
        self.recipe.filter(|id| self.recipes.iter().any(|entry| entry.id == *id && entry.content == *content))
    }

    /// Serialize one valid selection, including signed offsets in the board's own coordinate frame.
    fn validated_content(&self) -> Result<Content, String> {
        if !self.initialized {
            return Err("Initialize this board in PCB Layout → Setup before configuring outputs.".into());
        }
        let mut content = self.content.clone();
        content.file_stem = self.resolved_file_stem()?;
        content.origin = self.origin.anchor()?;
        content.validate()?;
        Ok(content)
    }
}

/// Accept a short name or a pasted ZIP filename; the rendered preview shows the portable result.
fn output_stem(name: &str) -> Result<String, String> {
    let name = name.trim();
    let mut name_without_extension = name;
    if let Some((base, extension)) = name.rsplit_once('.')
        && extension.eq_ignore_ascii_case("zip")
    {
        name_without_extension = base;
        let suffix_start = base.len().saturating_sub("-fabrication".len());
        if base.get(suffix_start..).is_some_and(|suffix| suffix.eq_ignore_ascii_case("-fabrication")) {
            name_without_extension = &base[..suffix_start];
        }
    }
    output_recipe::file_stem_from_name(name_without_extension)
}

/// The drawing PDFs the form can generate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Printed {
    Fabrication,
    Assembly,
    PrintSet,
}

/// Draw the Craft form and return the requested fabrication drawing, assembly drawing or saved
/// print set. Generation requires `idle`; a print set must also be selected to generate its PDF.
fn form(ui: &mut Ui, draft: &mut Draft, idle: bool) -> Option<Printed> {
    let mut picked = draft.recipe;
    let recipe_keys: Vec<_> = draft.recipes.iter().map(|entry| entry.id.to_string()).collect();
    let options: Vec<_> = std::iter::once((None, "new", "New recipe"))
        .chain(draft.recipes.iter().zip(&recipe_keys).map(|(entry, key)| (Some(entry.id), key.as_str(), entry.content.name.as_str())))
        .collect();
    let picker = format!("output_setup:{}:{}:recipe", draft.view.0, draft.board.board);
    if settings::named_choice(ui, "Recipe", &mut picked, &options, &picker) {
        draft.load(picked);
    }
    let scope = draft.scope();
    let mut changed = properties::named_text(ui, "Recipe name", &mut draft.content.name, format!("{scope}:name")).changed();
    ui.separator();
    ui.label(egui::RichText::new("Package").strong());
    changed |= properties::named_text(ui, "Output name", &mut draft.output_name, format!("{scope}:output_name")).changed();
    if let Ok(stem) = draft.resolved_file_stem() {
        properties::field(ui, "ZIP filename", |ui| ui.add(egui::Label::new(shell::dim(archive_name(&stem))).wrap()));
    }
    changed |= draft.origin.show(ui, &scope);
    if draft.content.units == Units::In {
        ui.horizontal_wrapped(|ui| {
            ui.label("This recipe uses inches.");
            if controls::named_button(ui, true, "Use millimeters", format!("{scope}:millimeters")).clicked() {
                draft.content.units = Units::Mm;
                draft.feedback = None;
            }
        });
    }
    if draft.content.assembly_profile.is_some() {
        ui.horizontal_wrapped(|ui| {
            ui.label("This recipe uses an assembly profile.");
            if controls::named_button(ui, true, "Clear assembly profile", format!("{scope}:clear_assembly")).clicked() {
                draft.content.assembly_profile = None;
                draft.feedback = None;
            }
        });
    }
    if draft.content.placement_columns.is_some() {
        ui.horizontal_wrapped(|ui| {
            ui.label("This recipe defines a custom placement column layout.");
            if controls::named_button(ui, true, "Reset placement columns", format!("{scope}:reset_placement_columns")).clicked() {
                draft.content.placement_columns = None;
                draft.feedback = None;
            }
        });
    }

    ui.separator();
    changed |= layer_choices(ui, "Gerber layers", "Surface layers", &draft.layers, &mut draft.content.gerber_layers, &scope);
    draft.content.gerber_layers.retain(|id| {
        if draft.layers.iter().any(|layer| layer.id == *id) {
            return true;
        }
        let mut selected = true;
        changed |= controls::named_checkbox(ui, &mut selected, &format!("Unavailable layer ({id})"), format!("{scope}:layer:{id}")).changed();
        selected
    });
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        changed |= controls::named_checkbox(ui, &mut draft.content.drill, "Excellon drill files", format!("{scope}:drill")).changed();
        ui.label(shell::dim("Plated and any non-plated holes"));
    });
    ui.horizontal_wrapped(|ui| {
        changed |=
            controls::named_checkbox(ui, &mut draft.content.test_netlist, "IPC-D-356A test netlist", format!("{scope}:test_netlist")).changed();
        ui.label(shell::dim("Nets and positions for the bare-board test"));
    });
    ui.horizontal_wrapped(|ui| {
        changed |= controls::checkbox(ui, &mut draft.content.assembly_layers, "Gerber X3 assembly layers").changed();
        ui.label(shell::dim("Component outlines and pin flashes, one file per populated side"));
    });
    ui.horizontal_wrapped(|ui| {
        controls::named_checkbox(ui, &mut draft.neutral_net_names, "Replace Gerber net names", format!("{scope}:neutral_net_names"))
            .on_hover_text("For this ZIP only, generate from the displayed settings. Does not rename nets in the IPC-D-356A test netlist.");
        ui.label(shell::dim("Gerber X2 · millimeters"));
    });
    if draft.neutral_net_names && draft.content.test_netlist {
        controls::warning(ui, &format!("{scope}:neutral_test_netlist_warning"), NEUTRAL_TEST_NETLIST_WARNING);
    }
    let mut enabled = draft.content.panel.is_some();
    ui.horizontal_wrapped(|ui| {
        if controls::named_checkbox(ui, &mut enabled, "Repeat board in a panel", format!("{scope}:panel")).changed() {
            draft.content.panel = enabled.then(|| Panel { rows: 2, columns: 2, spacing_nm: 2_000_000, ..Default::default() });
            changed = true;
        }
        if !crate::IN_BROWSER {
            controls::named_checkbox(ui, &mut draft.open_in_viewer, "Open in Manufacturing after an output run", format!("{scope}:open_in_viewer"));
        }
    });
    if let Some(panel) = &mut draft.content.panel {
        let before = panel.clone();
        panel_form(ui, panel, &scope);
        changed |= *panel != before;
    }
    if changed {
        draft.feedback = None;
    }
    ui.separator();
    ui.label(egui::RichText::new("Fabrication drawing").strong());
    let fabrication = ui.horizontal_wrapped(|ui| {
        let clicked = controls::named_button(ui, idle, "Generate fabrication drawing", format!("{scope}:fabrication_drawing")).clicked();
        ui.label(shell::dim("PDF with the outline, drill table and stackup"));
        clicked
    });
    ui.separator();
    ui.label(egui::RichText::new("Assembly drawing").strong());
    let keys: Vec<_> = draft.user_layers.iter().map(|layer| layer.id.to_string()).collect();
    let notes: Vec<_> = std::iter::once((None, "none", "None"))
        .chain(draft.user_layers.iter().zip(&keys).map(|(layer, key)| (Some(layer.id), key.as_str(), layer.name.as_str())))
        .collect();
    if !draft.variants.is_empty() {
        let keys: Vec<_> = draft.variants.iter().map(|(id, _)| id.to_string()).collect();
        let builds: Vec<_> = std::iter::once((None, "base", "Base"))
            .chain(draft.variants.iter().zip(&keys).map(|((id, name), key)| (Some(*id), key.as_str(), name.as_str())))
            .collect();
        settings::named_choice(ui, "Build", &mut draft.build, &builds, &format!("{scope}:build"));
    }
    settings::named_choice(ui, "Notes layer", &mut draft.notes, &notes, &format!("{scope}:notes_layer"));
    let drawing = ui.horizontal_wrapped(|ui| {
        let clicked = controls::named_button(ui, idle, "Generate assembly drawing", format!("{scope}:assembly_drawing")).clicked();
        ui.label(shell::dim("One PDF page per side with parts"));
        clicked
    });
    if fabrication.inner {
        return Some(Printed::Fabrication);
    }
    ui.separator();
    ui.label(egui::RichText::new("Print set").strong());
    if draft.print_sets.is_empty() {
        ui.label(shell::dim("This board has no saved print sets. Save one with pcb.set_print_set."));
        return drawing.inner.then_some(Printed::Assembly);
    }
    let keys: Vec<_> = draft.print_sets.iter().map(|(id, _)| id.to_string()).collect();
    let sets: Vec<_> = draft.print_sets.iter().zip(&keys).map(|((id, name), key)| (Some(*id), key.as_str(), name.as_str())).collect();
    settings::named_choice(ui, "Print set", &mut draft.print_set, &sets, &format!("{scope}:print_set"));
    let print = ui.horizontal_wrapped(|ui| {
        let clicked =
            controls::named_button(ui, idle && draft.print_set.is_some(), "Generate print set PDF", format!("{scope}:print_set_pdf")).clicked();
        ui.label(shell::dim("One vector PDF page per saved page"));
        clicked
    });
    if drawing.inner { Some(Printed::Assembly) } else { print.inner.then_some(Printed::PrintSet) }
}

/// Keep the integer nanometre model exact unless a displayed millimetre value changes.
fn distance(ui: &mut Ui, label: &str, nm: &mut i64) {
    let label = ui.label(label);
    let mut mm = *nm as f64 / 1e6;
    if ui.add(egui::DragValue::new(&mut mm).speed(0.1).max_decimals(6).suffix(" mm")).labelled_by(label.id).changed() {
        *nm = (mm * 1e6).round() as i64;
    }
}

/// Edit the draft in place, truncating rotations to the new grid size when it fits the copy limit.
fn panel_form(ui: &mut Ui, panel: &mut Panel, scope: &str) {
    ui.horizontal_wrapped(|ui| {
        let rows = ui.label("Rows");
        ui.add(egui::DragValue::new(&mut panel.rows).range(1..=256)).labelled_by(rows.id);
        let columns = ui.label("Columns");
        ui.add(egui::DragValue::new(&mut panel.columns).range(1..=256)).labelled_by(columns.id);
        distance(ui, "Gap", &mut panel.spacing_nm);
    });
    ui.horizontal(|ui| {
        distance(ui, "Required routing or scoring gap", &mut panel.min_gap_nm);
    });
    let count = usize::from(panel.rows) * usize::from(panel.columns);
    if count <= 256 {
        panel.rotations.truncate(count);
        ui.collapsing("Copy rotations (clockwise)", |ui| {
            for i in 0..count {
                let mut angle = panel.rotations.get(i).copied().unwrap_or_default();
                let choices = [(0, "0", "0°"), (90, "90", "90°"), (180, "180", "180°"), (270, "270", "270°")];
                settings::named_choice(ui, &format!("Copy {}", i + 1), &mut angle, &choices, &format!("{scope}:rotation:{i}"));
                if angle != panel.rotations.get(i).copied().unwrap_or_default() {
                    panel.rotations.resize(count, 0);
                    panel.rotations[i] = angle;
                }
            }
        });
    }
    ui.collapsing("Rails and registration", |ui| {
        for (label, width) in ["Top", "Right", "Bottom", "Left"].into_iter().zip(&mut panel.rails_nm) {
            ui.horizontal(|ui| distance(ui, label, width));
        }
        ui.label("X right, Y down from panel top left, then diameter");
        for (title, kind, features) in [("Fiducials", "fiducial", &mut panel.fiducials), ("Tooling holes", "tooling_hole", &mut panel.tooling_holes)]
        {
            ui.label(title);
            let mut index = 0;
            features.retain_mut(|feature| {
                let handle = format!("{scope}:{kind}:{index}:remove");
                index += 1;
                ui.horizontal_wrapped(|ui| {
                    for (label, value) in ["X", "Y", "Diameter"].into_iter().zip(feature) {
                        distance(ui, label, value);
                    }
                    let remove = controls::small_button(ui, "Remove");
                    pcbcraft_chrome::automation::publish(ui, &remove, handle);
                    !remove.clicked()
                })
                .inner
            });
            if controls::enabled_button(ui, features.len() < 256, format!("Add to {title}")).clicked() {
                features.push([2_000_000, 2_000_000, 1_000_000]);
            }
        }
    });
}

impl PcbApp {
    /// Resolve Layout's explicit board target or the Manufacturing workspace's current project board.
    pub(super) fn output_board(&self) -> Option<BoardTarget> {
        let active = &self.views.active;
        if active.manufacturing.is_some() {
            self.session.project()?.board_target()
        } else if active.workspace == Workspace::Board && active.definition.is_none() {
            active.board.target
        } else {
            None
        }
    }

    /// The same command opens the setup from either workspace.
    pub(super) fn output_setup_tool(&self) -> RibbonTool<'static> {
        RibbonTool {
            icon: ToolIcon::Outputs,
            label: "Output Setup",
            description: "Configure fabrication outputs",
            shortcut: "",
            enabled: self.output_board().is_some() && !self.fabrication_exports.busy() && !self.files.busy() && !self.project_action_pending(),
            active: false,
            menu_check: None,
        }
    }

    /// Keep an output form in the window that opened it.
    pub(super) fn output_setup_host(&self) -> Option<HostId> {
        match &self.dialog {
            Dialog::OutputSetup(draft) => self.views.owner(draft.view),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::ReplacePackage(replace) => self.views.owner(replace.view),
            Dialog::Dxf(draft) => self.views.owner(draft.view()),
            _ => None,
        }
    }

    /// Capture today's board and recipe list. Opening or cancelling the form changes no project data.
    pub(super) fn begin_output_setup(&mut self) {
        if !matches!(self.dialog, Dialog::None) || self.fabrication_exports.busy() || self.files.busy() || self.project_action_pending() {
            return;
        }
        let Some(target) = self.output_board() else { return };
        let Some(project) = self.session.project() else { return };
        let Some(board) = project.board_view(target) else { return };
        let ordered = crate::board_panels::ordered_layers(board);
        let user_layers = ordered.iter().filter(|layer| layer.purpose == LayerPurpose::User).cloned().collect();
        let print_sets: Vec<_> = project
            .print_sets()
            .iter()
            .filter(|set| set.content.pages.iter().all(|page| page.board == target.board))
            .map(|set| (set.id, set.content.name.clone()))
            .collect();
        let mut layers: Vec<_> = ordered.into_iter().filter(supports_gerber_layer).collect();
        // Keep copper in stack order and pair front/back for each surface process.
        layers.sort_by_key(|layer| {
            let purpose = match layer.purpose {
                LayerPurpose::Copper => 0,
                LayerPurpose::Outline => 1,
                LayerPurpose::Mask => 2,
                LayerPurpose::Paste => 3,
                LayerPurpose::Silkscreen => 4,
                _ => 5,
            };
            (purpose, purpose >= 2 && layer.side == Some(Side::Back))
        });
        let defaults = Content {
            name: "Fabrication".into(),
            board: target.board,
            units: Units::Mm,
            file_stem: output_recipe::default_file_stem(self.files.project_file_name(&self.session).unwrap_or(&project.name)),
            gerber_layers: layers.iter().map(|layer| layer.id).collect(),
            drill: true,
            assembly_layers: false,
            panel: None,
            test_netlist: false,
            origin: None,
            assembly_profile: None,
            placement_columns: None,
        };
        self.dialog = Dialog::OutputSetup(Box::new(Draft {
            view: self.views.active.id(),
            board: target,
            opening: self.session.history_root_revision(),
            revision: self.session.revision(),
            panel_preview: PanelPreview::default(),
            initialized: board.setup().is_some(),
            layers,
            output_name: defaults.file_stem.clone(),
            content: defaults.clone(),
            defaults,
            recipes: project.output_recipes().iter().filter(|recipe| recipe.content.board == target.board).cloned().collect(),
            recipe: None,
            origin: OriginField::new(None),
            feedback: None,
            user_layers,
            notes: None,
            print_set: print_sets.first().map(|(id, _)| *id),
            print_sets,
            neutral_net_names: false,
            variants: project.assembly_variants().iter().map(|variant| (variant.id, variant.name.clone())).collect(),
            build: None,
            open_in_viewer: self.preferences.open_manufacturing_after_export,
        }));
    }

    /// Keep invalid or failed requests in the open modal. Saving updates only the recipe;
    /// generating captures the displayed selection and leaves the document revision alone.
    pub(super) fn output_setup_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        if self.views.owner(draft.view).is_none() || self.session.history_root_revision() != draft.opening {
            return;
        }
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum FooterAction {
            None,
            Cancel,
            Save,
            GenerateZip,
            #[cfg(not(target_arch = "wasm32"))]
            PublishFolder,
        }
        let stale = self.session.revision() != draft.revision;
        let idle = !stale && !self.fabrication_exports.busy();
        let mut action = FooterAction::None;
        let mut drawing = None;
        let closing = shell::form_dialog_width(
            ctx,
            "output_setup",
            "Output Setup",
            540.0,
            &mut draft,
            |ui, draft| {
                drawing = properties::label_column(ui, ui.available_width() * 0.4, |ui| form(ui, draft, idle));
                if !stale
                    && let Some(panel) = &draft.content.panel
                    && let Some(board) = self.session.project().and_then(|p| p.board_view(draft.board))
                {
                    for finding in draft.panel_preview.messages(draft.revision, board, panel) {
                        ui.label(finding);
                    }
                }
            },
            |ui, draft| {
                let validation = draft.validated_content();
                let supported = draft.content.units == Units::Mm && draft.content.assembly_profile.is_none();
                let valid = !stale && validation.is_ok();
                #[cfg(not(target_arch = "wasm32"))]
                let saved_unmodified = validation.as_ref().ok().is_some_and(|content| draft.saved_recipe(content).is_some());
                if stale {
                    ui.label(shell::error("The project changed. Reopen Output Setup to use the current board."));
                } else if let Err(error) = validation {
                    ui.label(shell::error(error));
                } else if let Some(feedback) = &draft.feedback {
                    match feedback {
                        Ok(()) => {
                            ui.label(shell::dim("Recipe saved."));
                        }
                        Err(error) => {
                            ui.label(shell::error(error));
                        }
                    }
                }
                let scope = draft.scope();
                let can_run = valid && supported && !self.fabrication_exports.busy();
                let can_save = valid && self.session.scope() == pcbcraft_engine::SessionScope::Edit;
                let tokens = pcbcraft_chrome::Tokens::get();
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), tokens.control_height),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let generate = ui.add_enabled(can_run, controls::action("Generate ZIP", true));
                        pcbcraft_chrome::automation::publish(ui, &generate, format!("{scope}:generate"));
                        if generate.clicked() {
                            action = FooterAction::GenerateZip;
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        {
                            let (can_publish, tooltip) = if draft.neutral_net_names {
                                (false, Some(NEUTRAL_ZIP_ONLY))
                            } else {
                                folder_publish_state(
                                    board_outputs::package::FOLDER_PUBLICATION_SUPPORTED,
                                    valid,
                                    supported,
                                    self.fabrication_exports.busy() || self.files.busy(),
                                    saved_unmodified,
                                )
                            };
                            let mut folder = controls::form_button(ui, can_publish, "Publish as folder…", format!("{scope}:publish_folder"));
                            if let Some(tip) = tooltip {
                                folder = folder.on_disabled_hover_text(tip);
                            }
                            if folder.clicked() {
                                action = FooterAction::PublishFolder;
                            }
                        }
                        if controls::form_button(ui, true, "Cancel", format!("{scope}:cancel")).clicked() {
                            action = FooterAction::Cancel;
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if controls::form_button(ui, can_save, "Save recipe", format!("{scope}:save")).clicked() {
                                action = FooterAction::Save;
                            }
                        });
                    },
                );
            },
        );
        if closing || action == FooterAction::Cancel {
            return;
        }
        if let Some(printed) = drawing {
            match self.generate_drawing(ctx, &draft, printed) {
                Ok(()) => return,
                Err(error) => self.message = Some(error),
            }
        }
        match action {
            FooterAction::Save => {
                draft.feedback = Some(self.save_output_recipe(&mut draft));
            }
            FooterAction::GenerateZip => match draft.validated_content().and_then(|content| self.generate_output_zip(ctx, &draft, &content)) {
                Ok(()) => return,
                Err(error) => draft.feedback = Some(Err(error)),
            },
            #[cfg(not(target_arch = "wasm32"))]
            FooterAction::PublishFolder => match draft.validated_content().and_then(|content| self.publish_output_folder(ctx, &draft, &content)) {
                Ok(()) => return,
                Err(error) => draft.feedback = Some(Err(error)),
            },
            FooterAction::None | FooterAction::Cancel => {}
        }
        self.dialog = Dialog::OutputSetup(draft);
    }

    /// Whether a deferred or open replacement prompt still belongs to the open view and project.
    /// Checking the captured board target matches `board_outputs::Source::current`: undoable
    /// project replacements such as `project.new` or `kicad.import` keep `history_root_revision()`
    /// and the active view ID unchanged, while their new project ID no longer owns the board.
    #[cfg(not(target_arch = "wasm32"))]
    fn package_replacement_current(&self, replace: &ReplacePackage) -> bool {
        self.views.owner(replace.view).is_some()
            && self.session.history_root_revision() == replace.opening
            && self.session.project().is_some_and(|project| project.board_view(replace.run.record().target).is_some())
    }

    /// Discard a pending or in-flight replacement once its view, project opening or target board is
    /// no longer current, without presenting the modal. Safe to call during logic-only passes.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn discard_stale_package_replacement(&mut self) {
        self.fabrication_exports.retain_package_replacement(|view, source| self.views.owner(view).is_some() && source.current(&self.session));
        if self.pending_package.as_ref().is_some_and(|replace| !self.package_replacement_current(replace)) {
            self.pending_package = None;
        }
    }

    /// A different modal may have opened while the folder picker or worker was running.
    /// Discard a stale prompt even while another modal is open so a later Undo cannot revive it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn offer_package_replacement(&mut self) {
        self.discard_stale_package_replacement();
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        if let Some(replace) = self.pending_package.take() {
            self.message.get_or_insert_with(|| replace.error.clone());
            self.dialog = Dialog::ReplacePackage(replace);
        }
    }

    /// Show the refusal returned when `PackageMode::Create` found an existing destination package
    /// and let the user explicitly confirm `PackageMode::Replace` on the same captured run.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn replace_package_dialog(&mut self, ctx: &Context, replace: Box<ReplacePackage>) {
        if !self.package_replacement_current(&replace) {
            self.message.take_if(|message| message == &replace.error);
            return;
        }
        let scope = format!("replace_package:{}", replace.view.0);
        let idle = !self.fabrication_exports.busy() && !self.files.busy();
        let mut confirm = false;
        let mut cancel = false;
        let closing = shell::dialog_width(ctx, "replace_package", "Replace fabrication package", 460.0, |ui| {
            ui.label(shell::error(&replace.error));
            ui.label(format!("Destination: {}", replace.destination.display()));
            ui.label(shell::dim("Replace exchanges the existing package folder atomically if it belongs to this project, board and recipe."));
            let tokens = pcbcraft_chrome::Tokens::get();
            ui.add_space(tokens.space_4);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), tokens.control_height),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let button = ui.add_enabled(idle, controls::action("Replace", true));
                    pcbcraft_chrome::automation::publish(ui, &button, format!("{scope}:replace"));
                    if button.clicked() {
                        confirm = true;
                    }
                    if controls::form_button(ui, true, "Cancel", format!("{scope}:cancel")).clicked() {
                        cancel = true;
                    }
                },
            );
        });
        if closing || cancel {
            self.message.take_if(|message| message == &replace.error);
            return;
        }
        if confirm {
            if self.files.busy() {
                self.message = Some("Finish the current project file operation first.".into());
                return;
            }
            self.message.take_if(|message| message == &replace.error);
            let root = self.files.package_excluded_folder().map(std::path::Path::to_owned);
            if let Err(error) = self.fabrication_exports.start_package_replace(
                ctx,
                replace.view,
                replace.opening,
                replace.destination,
                replace.generation,
                replace.run,
                root,
            ) {
                self.package_status = Some(Err(error));
                self.present_package_status();
            }
            return;
        }
        self.dialog = Dialog::ReplacePackage(replace);
    }

    /// Store a new or existing recipe through the revision-checked project edit command.
    fn save_output_recipe(&mut self, draft: &mut Draft) -> Result<(), String> {
        let content = draft.validated_content()?;
        let id = match draft.recipe {
            Some(id) => id,
            None => output_recipe::new_id().map_err(|error| error.to_string())?,
        };
        self.run(output_recipe::SET_OUTPUT_RECIPE, &json!({"recipe": id, "content": content, "expected_revision": draft.revision}));
        if let Some(error) = self.message.take() {
            return Err(error);
        }
        draft.recipe = Some(id);
        draft.revision = self.session.revision();
        if let Some(project) = self.session.project() {
            draft.recipes = project.output_recipes().iter().filter(|entry| entry.content.board == draft.board.board).cloned().collect();
        }
        Ok(())
    }

    /// Capture the complete ZIP before handing it to the existing single export slot.
    /// An unmodified saved recipe runs through the captured recipe path; unsaved drafts use
    /// their inline configuration directly. Once the export is queued, the "Open in Manufacturing
    /// after an output run" checkbox value is remembered in the per-user preference, even if the
    /// later save is cancelled or fails; a refused start leaves the preference unchanged.
    fn generate_output_zip(&mut self, ctx: &Context, draft: &Draft, content: &Content) -> Result<(), String> {
        if self.fabrication_exports.busy() {
            return Err("Finish the current fabrication export first.".into());
        }
        self.file_notice = None;
        let saved = draft.saved_recipe(content);
        let archive = match saved {
            Some(recipe) if draft.neutral_net_names => self
                .session
                .export_fabrication_recipe_archive(&json!({"board": draft.board.board, "recipe": recipe}), true)
                .map_err(|error| error.to_string())?,
            Some(recipe) => {
                self.session.export_fabrication_archive(&json!({"board": draft.board.board, "recipe": recipe})).map_err(|error| error.to_string())?
            }
            None => {
                let params = if draft.neutral_net_names {
                    json!({"board": draft.board.board, "configuration": content, "neutral_net_names": true})
                } else {
                    json!({"board": draft.board.board, "configuration": content})
                };
                self.session.export_fabrication_archive(&params).map_err(|error| error.to_string())?
            }
        };
        let source = board_outputs::Source { board: draft.board, opening: draft.opening, kind: board_outputs::Kind::Fabrication };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.fabrication_exports.start(ctx, source, archive_name(&content.file_stem), archive, directory, draft.open_in_viewer)?;
        self.preferences.open_manufacturing_after_export = draft.open_in_viewer;
        self.message = None;
        Ok(())
    }

    /// Capture one saved, unmodified recipe run and publish it as an atomic folder through the
    /// existing single export slot. Unsaved or modified drafts are refused before capture.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn publish_output_folder(&mut self, ctx: &Context, draft: &Draft, content: &Content) -> Result<(), String> {
        if draft.neutral_net_names {
            return Err(NEUTRAL_ZIP_ONLY.into());
        }
        if !board_outputs::package::FOLDER_PUBLICATION_SUPPORTED {
            return Err(board_outputs::package::UNSUPPORTED_PLATFORM_REASON.into());
        }
        if self.fabrication_exports.busy() {
            return Err("Finish the current fabrication export first.".into());
        }
        if self.files.busy() {
            return Err("Finish the current project file operation first.".into());
        }
        let recipe = draft.saved_recipe(content).ok_or_else(|| "Save the recipe first.".to_owned())?;
        self.file_notice = None;
        let params = json!({"board": draft.board.board, "recipe": recipe});
        let run = self.session.export_fabrication_recipe(&params).map_err(|error| error.to_string())?;
        let root = self.files.package_excluded_folder().map(std::path::Path::to_owned);
        self.fabrication_exports.start_package(ctx, draft.view, draft.opening, content.file_stem.clone(), run, root)?;
        self.message = None;
        Ok(())
    }

    /// Hand the export slot a fabrication drawing, an assembly drawing with the chosen notes layer
    /// and build, or the selected saved print-set PDF. Use the same engine paths as the export
    /// commands. A refusal returns the reason without saving or editing the project.
    fn generate_drawing(&mut self, ctx: &Context, draft: &Draft, printed: Printed) -> Result<(), String> {
        let project = self.session.project().ok_or("No project is open.")?;
        let board = project.board_view(draft.board).ok_or("The board is no longer available.")?;
        let (kind, name, bytes) = match printed {
            Printed::PrintSet => return self.generate_print_set(ctx, draft),
            Printed::Fabrication => board.fabrication_drawing().map(|drawing| (board_outputs::Kind::FabricationDrawing, drawing.name, drawing.bytes)),
            Printed::Assembly => {
                let variant = draft.build.map(|id| project.usable_variant(id)).transpose().map_err(|error| error.to_string())?;
                board.assembly_drawing(draft.notes, variant).map(|drawing| (board_outputs::Kind::Drawing, drawing.name, drawing.bytes))
            }
        }
        .map_err(|error| error.to_string())?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, kind, name, bytes, directory)?;
        self.message = None;
        Ok(())
    }

    /// Draw the chosen saved print set through `BoardView::print_set`, the function behind the
    /// `pcb.export_print_set` command, then hand the PDF to the export slot. A refusal, such as
    /// a page naming a layer the board no longer has, returns the engine's reason; nothing is
    /// saved or edited.
    fn generate_print_set(&mut self, ctx: &Context, draft: &Draft) -> Result<(), String> {
        let id = draft.print_set.ok_or("Choose a print set.")?;
        let printed =
            self.session.print_set_document(&serde_json::json!({"board":draft.board.board,"print_set":id})).map_err(|error| error.to_string())?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, board_outputs::Kind::PrintSet, printed.name, printed.bytes, directory)?;
        self.message = None;
        Ok(())
    }
}

/// Shown in Output Setup when both Gerber net-name replacement and the IPC-D-356A test netlist
/// are checked, so the user sees before generating that the test netlist keeps design net names.
pub(crate) const NEUTRAL_TEST_NETLIST_WARNING: &str = "The test netlist in this ZIP still includes your original net names.";

#[cfg(not(target_arch = "wasm32"))]
const NEUTRAL_ZIP_ONLY: &str = "Replace Gerber net names applies to Generate ZIP only.";

/// Enable "Publish as folder…" only on Linux for a valid, supported, saved and unmodified recipe
/// while the export slot is idle. Non-Linux native targets show the stub's own refusal reason;
/// unsaved or modified recipes ask the user to save first.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn folder_publish_state(
    platform_supported: bool,
    valid: bool,
    supported_recipe: bool,
    busy: bool,
    saved_unmodified: bool,
) -> (bool, Option<&'static str>) {
    if !platform_supported {
        return (false, Some(board_outputs::package::UNSUPPORTED_PLATFORM_REASON));
    }
    if !saved_unmodified {
        return (false, Some("Save the recipe first."));
    }
    (valid && supported_recipe && !busy, None)
}

/// A refused `PackageMode::Create` attempt whose destination already holds a package, held until
/// the user explicitly chooses Replace or Cancel.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub(super) struct ReplacePackage {
    view: ViewId,
    opening: u64,
    destination: std::path::PathBuf,
    generation: board_outputs::package::PackageGeneration,
    run: pcbcraft_engine::board::fabrication::GeneratedRun,
    error: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl ReplacePackage {
    /// Keep the captured run and observed destination bound to the originating view and opening.
    pub(super) fn new(
        view: ViewId,
        opening: u64,
        destination: std::path::PathBuf,
        generation: board_outputs::package::PackageGeneration,
        run: pcbcraft_engine::board::fabrication::GeneratedRun,
        error: String,
    ) -> Self {
        Self { view, opening, destination, generation, run, error }
    }

    /// The dialog's Cancel target, reported by `editor.inspect`.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("replace_package:{}:cancel", self.view.0)
    }
}
