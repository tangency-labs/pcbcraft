//! Shared fabrication setup for PCB Layout and Manufacturing.
use crate::{
    Dialog, PcbApp, board_outputs,
    editor_layout::HostId,
    editor_view::{ViewId, Workspace},
};
use egui::{Context, Ui};
use pcbcraft_chrome::{
    controls, properties, settings, shell, units,
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::board::{
    fabrication::{archive_name, supports_gerber_layer},
    origin::Anchor,
    output_recipe::{self, Content, Recipe, Units},
    panel::Panel,
    setup::{Layer, LayerPurpose, Side},
    view::BoardTarget,
};
use serde_json::json;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Board,
    Zero,
    LowerLeft,
    Point,
}

/// A disposable form bound to the physical board, project opening and originating pane.
#[derive(Debug)]
pub(super) struct Draft {
    view: ViewId,
    board: BoardTarget,
    opening: u64,
    revision: u64,
    initialized: bool,
    layers: Vec<Layer>,
    defaults: Content,
    recipes: Vec<Recipe>,
    recipe: Option<Uuid>,
    content: Content,
    output_name: String,
    origin: Origin,
    x: String,
    y: String,
    feedback: Option<Result<(), String>>,
    /// The board's User layers, offered as the assembly drawing's notes layer.
    user_layers: Vec<Layer>,
    /// The chosen notes layer; never saved in a recipe.
    notes: Option<Uuid>,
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
        self.content = recipe
            .and_then(|id| self.recipes.iter().find(|entry| entry.id == id))
            .map_or_else(|| self.defaults.clone(), |entry| entry.content.clone());
        self.output_name.clone_from(&self.content.file_stem);
        let (origin, x, y) = match self.content.origin {
            None => (Origin::Board, 0, 0),
            Some(Anchor::BoardZero) => (Origin::Zero, 0, 0),
            Some(Anchor::OutlineLowerLeft) => (Origin::LowerLeft, 0, 0),
            Some(Anchor::Point { x_nm, y_nm }) => (Origin::Point, x_nm, y_nm),
        };
        self.origin = origin;
        self.x = units::edit_label(x, units::Unit::Mm);
        self.y = units::edit_label(y, units::Unit::Mm);
        self.feedback = None;
    }

    /// Serialize one valid selection, including signed offsets in the board's own coordinate frame.
    fn validated_content(&self) -> Result<Content, String> {
        if !self.initialized {
            return Err("Initialize this board in PCB Layout → Setup before configuring outputs.".into());
        }
        let mut content = self.content.clone();
        content.file_stem = output_stem(&self.output_name)?;
        content.origin = match self.origin {
            Origin::Board => None,
            Origin::Zero => Some(Anchor::BoardZero),
            Origin::LowerLeft => Some(Anchor::OutlineLowerLeft),
            Origin::Point => {
                let x_nm = units::parse_length(&self.x, units::Unit::Mm).map_err(|error| format!("Origin X: {error}"))?;
                let y_nm = units::parse_length(&self.y, units::Unit::Mm).map_err(|error| format!("Origin Y: {error}"))?;
                Some(Anchor::Point { x_nm, y_nm })
            }
        };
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

/// Draw the fields using the existing Craft form and selection controls. Returns whether
/// **Generate assembly drawing** was clicked; it is enabled only when `idle`.
fn form(ui: &mut Ui, draft: &mut Draft, idle: bool) -> bool {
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
    if let Ok(stem) = output_stem(&draft.output_name) {
        properties::field(ui, "ZIP filename", |ui| ui.add(egui::Label::new(shell::dim(archive_name(&stem))).wrap()));
    }
    changed |= settings::named_choice(
        ui,
        "Origin",
        &mut draft.origin,
        &[
            (Origin::Board, "board", "Board placement origin"),
            (Origin::Zero, "zero", "Board zero"),
            (Origin::LowerLeft, "lower_left", "Outline lower left"),
            (Origin::Point, "point", "Fixed point"),
        ],
        &format!("{scope}:origin"),
    );
    if draft.origin == Origin::Point {
        changed |= properties::named_text(ui, "Origin X (mm)", &mut draft.x, format!("{scope}:origin:x")).changed();
        changed |= properties::named_text(ui, "Origin Y (mm, down)", &mut draft.y, format!("{scope}:origin:y")).changed();
    }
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

    ui.separator();
    changed |= layer_choices(ui, &draft.layers, &mut draft.content.gerber_layers, &scope);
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
    ui.label(shell::dim("Gerber X2, optional X3 assembly layers and Excellon · millimeters"));
    let mut enabled = draft.content.panel.is_some();
    if controls::named_checkbox(ui, &mut enabled, "Repeat board in a panel", format!("{scope}:panel")).changed() {
        draft.content.panel = enabled.then(|| Panel { rows: 2, columns: 2, spacing_nm: 2_000_000, ..Default::default() });
        changed = true;
    }
    if let Some(panel) = &mut draft.content.panel {
        let before = panel.clone();
        panel_form(ui, panel, &scope);
        changed |= *panel != before;
    }
    if changed {
        draft.feedback = None;
    }
    ui.separator();
    ui.label(egui::RichText::new("Assembly drawing").strong());
    let keys: Vec<_> = draft.user_layers.iter().map(|layer| layer.id.to_string()).collect();
    let notes: Vec<_> = std::iter::once((None, "none", "None"))
        .chain(draft.user_layers.iter().zip(&keys).map(|(layer, key)| (Some(layer.id), key.as_str(), layer.name.as_str())))
        .collect();
    settings::named_choice(ui, "Notes layer", &mut draft.notes, &notes, &format!("{scope}:notes_layer"));
    let generate = ui.horizontal_wrapped(|ui| {
        let clicked = controls::named_button(ui, idle, "Generate assembly drawing", format!("{scope}:assembly_drawing")).clicked();
        ui.label(shell::dim("One PDF page per side with parts"));
        clicked
    });
    generate.inner
}

/// Keep the integer nanometre model exact unless a displayed millimetre value changes.
fn distance(ui: &mut Ui, label: &str, nm: &mut i64) {
    let label = ui.label(label);
    let mut mm = *nm as f64 / 1e6;
    if ui.add(egui::DragValue::new(&mut mm).speed(0.1).max_decimals(6).suffix(" mm")).labelled_by(label.id).changed() {
        *nm = (mm * 1e6).round() as i64;
    }
}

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
        for (title, features) in [("Fiducials", &mut panel.fiducials), ("Tooling holes", &mut panel.tooling_holes)] {
            ui.label(title);
            features.retain_mut(|feature| {
                ui.horizontal_wrapped(|ui| {
                    for (label, value) in ["X", "Y", "Diameter"].into_iter().zip(feature) {
                        distance(ui, label, value);
                    }
                    !controls::small_button(ui, "Remove").clicked()
                })
                .inner
            });
            if controls::enabled_button(ui, features.len() < 256, format!("Add to {title}")).clicked() {
                features.push([2_000_000, 2_000_000, 1_000_000]);
            }
        }
    });
}

/// Group the physical board and surface films, keeping both groups reachable in narrow windows.
fn layer_choices(ui: &mut Ui, layers: &[Layer], selected: &mut Vec<Uuid>, scope: &str) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new("Gerber layers").strong());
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
            group(&mut columns[1], "Surface layers", false);
        });
    } else {
        group(ui, "Copper and outline", true);
        group(ui, "Surface layers", false);
    }
    changed
}

impl PcbApp {
    /// Resolve Layout's explicit board target or the Manufacturing workspace's current project board.
    fn output_board(&self) -> Option<BoardTarget> {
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

    /// Keep the form in the window that opened it.
    pub(super) fn output_setup_host(&self) -> Option<HostId> {
        match &self.dialog {
            Dialog::OutputSetup(draft) => self.views.owner(draft.view),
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
        };
        self.dialog = Dialog::OutputSetup(Box::new(Draft {
            view: self.views.active.id(),
            board: target,
            opening: self.session.history_root_revision(),
            revision: self.session.revision(),
            initialized: board.setup().is_some(),
            layers,
            output_name: defaults.file_stem.clone(),
            content: defaults.clone(),
            defaults,
            recipes: project.output_recipes().iter().filter(|recipe| recipe.content.board == target.board).cloned().collect(),
            recipe: None,
            origin: Origin::Board,
            x: "0".into(),
            y: "0".into(),
            feedback: None,
            user_layers,
            notes: None,
        }));
    }

    /// Keep invalid or failed requests in the open modal. Saving updates only the recipe;
    /// generating captures the displayed selection and leaves the document revision alone.
    pub(super) fn output_setup_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        if self.views.owner(draft.view).is_none() || self.session.history_root_revision() != draft.opening {
            return;
        }
        let stale = self.session.revision() != draft.revision;
        let idle = !stale && !self.fabrication_exports.busy();
        let mut action = shell::FormAction::None;
        let mut drawing = false;
        let closing = shell::form_dialog_width(
            ctx,
            "output_setup",
            "Output Setup",
            540.0,
            &mut draft,
            |ui, draft| {
                drawing = form(ui, draft, idle);
                if let Some(panel) = &draft.content.panel
                    && let Some(board) = self.session.project().and_then(|p| p.board_view(draft.board))
                {
                    let findings = panel.findings(board).unwrap_or_else(|error| vec![error]);
                    for finding in findings.iter().take(8) {
                        ui.label(finding);
                    }
                    if findings.len() > 8 {
                        ui.label(format!("{} more panel findings", findings.len() - 8));
                    }
                }
            },
            |ui, draft| {
                let validation = draft.validated_content();
                let supported = draft.content.units == Units::Mm && draft.content.assembly_profile.is_none();
                let valid = !stale && validation.is_ok();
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
                action = shell::form_actions(
                    ui,
                    "Generate ZIP",
                    valid && supported && !self.fabrication_exports.busy(),
                    "Save recipe",
                    valid && self.session.scope() == pcbcraft_engine::SessionScope::Edit,
                    &draft.scope(),
                );
            },
        );
        if closing || action == shell::FormAction::Cancel {
            return;
        }
        if drawing {
            match self.generate_assembly_drawing(ctx, &draft) {
                Ok(()) => return,
                Err(error) => self.message = Some(error),
            }
        }
        match action {
            shell::FormAction::Save => {
                draft.feedback = Some(self.save_output_recipe(&mut draft));
            }
            shell::FormAction::Primary => match draft.validated_content().and_then(|content| self.generate_output_zip(ctx, &draft, &content)) {
                Ok(()) => return,
                Err(error) => draft.feedback = Some(Err(error)),
            },
            _ => {}
        }
        self.dialog = Dialog::OutputSetup(draft);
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
    /// their inline configuration directly.
    fn generate_output_zip(&mut self, ctx: &Context, draft: &Draft, content: &Content) -> Result<(), String> {
        if self.fabrication_exports.busy() {
            return Err("Finish the current fabrication export first.".into());
        }
        self.file_notice = None;
        let saved = draft.recipe.filter(|id| draft.recipes.iter().any(|entry| entry.id == *id && entry.content == *content));
        let params = match saved {
            Some(recipe) => json!({"board": draft.board.board, "recipe": recipe}),
            None => json!({"board": draft.board.board, "configuration": content}),
        };
        let archive = self.session.export_fabrication_archive(&params).map_err(|error| error.to_string())?;
        let source = board_outputs::Source { board: draft.board, opening: draft.opening, kind: board_outputs::Kind::Fabrication };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.fabrication_exports.start(ctx, source, archive_name(&content.file_stem), archive, directory)?;
        self.message = None;
        Ok(())
    }

    /// Draw the form's board through `BoardView::assembly_drawing`, the function behind the
    /// `pcb.export_assembly_drawing` command, with the chosen notes layer, then hand the PDF to
    /// the export slot. A refusal returns the engine's reason; nothing is saved or edited.
    fn generate_assembly_drawing(&mut self, ctx: &Context, draft: &Draft) -> Result<(), String> {
        let board = self.session.project().and_then(|project| project.board_view(draft.board)).ok_or("The board is no longer available.")?;
        let drawing = board.assembly_drawing(draft.notes).map_err(|error| error.to_string())?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, board_outputs::Kind::Drawing, drawing.name, drawing.bytes, directory)?;
        self.message = None;
        Ok(())
    }
}
