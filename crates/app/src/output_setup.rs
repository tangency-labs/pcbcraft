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
    setup::Layer,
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
    origin: Origin,
    x: String,
    y: String,
    feedback: Option<Result<(), String>>,
}

impl Draft {
    /// Load the selected recipe or the board's default selection into independent form fields.
    fn load(&mut self, recipe: Option<Uuid>) {
        self.recipe = recipe;
        self.content = recipe
            .and_then(|id| self.recipes.iter().find(|entry| entry.id == id))
            .map_or_else(|| self.defaults.clone(), |entry| entry.content.clone());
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

#[derive(Default, PartialEq, Eq)]
enum Action {
    #[default]
    None,
    Cancel,
    Save,
    Generate,
}

/// Draw the fields using the existing Craft form and selection controls.
fn form(ui: &mut Ui, draft: &mut Draft) {
    let mut picked = draft.recipe;
    let options: Vec<_> =
        std::iter::once((None, "New recipe")).chain(draft.recipes.iter().map(|entry| (Some(entry.id), entry.content.name.as_str()))).collect();
    if settings::choice(ui, "Recipe", &mut picked, &options) {
        draft.load(picked);
    }
    let mut changed = properties::text(ui, "Recipe name", &mut draft.content.name).changed();
    changed |= properties::text(ui, "File stem", &mut draft.content.file_stem).changed();
    changed |= settings::choice(
        ui,
        "Origin",
        &mut draft.origin,
        &[
            (Origin::Board, "Board placement origin"),
            (Origin::Zero, "Board zero"),
            (Origin::LowerLeft, "Outline lower left"),
            (Origin::Point, "Fixed point"),
        ],
    );
    if draft.origin == Origin::Point {
        changed |= properties::text(ui, "Origin X (mm)", &mut draft.x).changed();
        changed |= properties::text(ui, "Origin Y (mm, down)", &mut draft.y).changed();
    }
    if draft.content.units == Units::In {
        ui.horizontal_wrapped(|ui| {
            ui.label("This recipe uses inches.");
            if controls::button(ui, "Use millimeters").clicked() {
                draft.content.units = Units::Mm;
                draft.feedback = None;
            }
        });
    }
    if draft.content.assembly_profile.is_some() {
        ui.horizontal_wrapped(|ui| {
            ui.label("This recipe uses an assembly profile.");
            if controls::button(ui, "Clear assembly profile").clicked() {
                draft.content.assembly_profile = None;
                draft.feedback = None;
            }
        });
    }

    ui.separator();
    ui.label(egui::RichText::new("Gerber layers").strong());
    for layer in &draft.layers {
        let mut selected = draft.content.gerber_layers.contains(&layer.id);
        let label = crate::board_panels::layer_name(layer, &draft.layers);
        if ui.push_id(layer.id, |ui| controls::checkbox(ui, &mut selected, label)).inner.changed() {
            if selected {
                draft.content.gerber_layers.push(layer.id);
            } else {
                draft.content.gerber_layers.retain(|id| *id != layer.id);
            }
            changed = true;
        }
    }
    draft.content.gerber_layers.retain(|id| {
        if draft.layers.iter().any(|layer| layer.id == *id) {
            return true;
        }
        let mut selected = true;
        changed |= controls::checkbox(ui, &mut selected, format!("Unavailable layer ({id})")).changed();
        selected
    });
    ui.separator();
    changed |= controls::checkbox(ui, &mut draft.content.drill, "Excellon drill files").changed();
    if changed {
        draft.feedback = None;
    }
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
        let layers: Vec<_> = crate::board_panels::ordered_layers(board).into_iter().filter(supports_gerber_layer).collect();
        let defaults = Content {
            name: "Fabrication".into(),
            board: target.board,
            units: Units::Mm,
            file_stem: output_recipe::default_file_stem(&project.name),
            gerber_layers: layers.iter().map(|layer| layer.id).collect(),
            drill: true,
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
            content: defaults.clone(),
            defaults,
            recipes: project.output_recipes().iter().filter(|recipe| recipe.content.board == target.board).cloned().collect(),
            recipe: None,
            origin: Origin::Board,
            x: "0".into(),
            y: "0".into(),
            feedback: None,
        }));
    }

    /// Keep invalid or failed requests in the open modal. Saving updates only the recipe;
    /// generating captures the displayed selection and leaves the document revision alone.
    pub(super) fn output_setup_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        if self.views.owner(draft.view).is_none() || self.session.history_root_revision() != draft.opening {
            return;
        }
        let stale = self.session.revision() != draft.revision;
        let mut action = Action::None;
        let closing = shell::form_dialog_width(
            ctx,
            "output_setup",
            "Output Setup",
            440.0,
            &mut draft,
            |ui, draft| form(ui, draft),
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
                ui.horizontal_wrapped(|ui| {
                    if controls::button(ui, "Cancel").clicked() {
                        action = Action::Cancel;
                    }
                    if controls::enabled_button(ui, valid && self.session.scope() == pcbcraft_engine::SessionScope::Edit, "Save recipe").clicked() {
                        action = Action::Save;
                    }
                    if ui.add_enabled(valid && supported && !self.fabrication_exports.busy(), controls::action("Generate ZIP", true)).clicked() {
                        action = Action::Generate;
                    }
                });
            },
        );
        if closing || action == Action::Cancel {
            return;
        }
        match action {
            Action::Save => {
                draft.feedback = Some(self.save_output_recipe(&mut draft));
            }
            Action::Generate => match draft.validated_content().and_then(|content| self.generate_output_zip(ctx, &draft, &content)) {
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
    fn generate_output_zip(&mut self, ctx: &Context, draft: &Draft, content: &Content) -> Result<(), String> {
        if self.fabrication_exports.busy() {
            return Err("Finish the current fabrication export first.".into());
        }
        self.file_notice = None;
        let archive = self
            .session
            .export_fabrication_archive(&json!({"board": draft.board.board, "configuration": content}))
            .map_err(|error| error.to_string())?;
        let source = board_outputs::Source { board: draft.board, opening: draft.opening };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.fabrication_exports.start(ctx, source, archive_name(&content.file_stem), archive, directory)?;
        self.message = None;
        Ok(())
    }
}
