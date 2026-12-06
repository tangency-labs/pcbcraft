//! BOM and placement export from Analyze > Reports in both design workspaces. A board with
//! assembly variants first asks which build to export, Base by default. The ZIP is captured from
//! one engine snapshot and saved through the board output export slot.
use crate::{Dialog, PcbApp, board_outputs, editor_view::Workspace};
use pcbcraft_chrome::{
    controls, properties, shell,
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::{
    EXPORT_ASSEMBLY,
    board::{assembly::archive_name, view::BoardTarget},
};
use serde_json::json;

/// The tool's description, which is also its accessible name.
pub(super) const BOM_DESCRIPTION: &str = "Export the BOM and placement files";

impl PcbApp {
    /// The board a BOM describes: the active PCB view's board, otherwise the project's board.
    pub(super) fn bom_board(&self) -> Option<BoardTarget> {
        let active = &self.views.active;
        let shown = (active.workspace == Workspace::Board && active.definition.is_none()).then_some(active.board.target).flatten();
        shown.or_else(|| self.session.project()?.board_target())
    }

    /// Whether a BOM can be exported now: a board exists and no save or project action is running.
    pub(super) fn bom_export_enabled(&self) -> bool {
        self.bom_board().is_some()
            && self.session.available(EXPORT_ASSEMBLY)
            && !self.fabrication_exports.busy()
            && !self.files.busy()
            && !self.project_action_pending()
    }

    /// The BOM tool of the PCB Analyze tab, matching the schematic ribbon's.
    pub(super) fn bom_tool(&self) -> RibbonTool<'static> {
        RibbonTool {
            icon: ToolIcon::Bom,
            label: "BOM",
            description: BOM_DESCRIPTION,
            shortcut: "",
            enabled: self.bom_export_enabled(),
            active: false,
            menu_check: None,
        }
    }

    /// The board's variants as (ID, name), in stored order.
    fn bom_variants(&self) -> Vec<(String, String)> {
        let (Some(project), Some(board)) = (self.session.project(), self.bom_board()) else { return Vec::new() };
        let variants = project.assembly_variants().iter().filter(|variant| variant.board == board.board);
        variants.map(|variant| (variant.id.to_string(), variant.name.clone())).collect()
    }

    /// Ask for the build when the board has variants; otherwise capture Base and start the save,
    /// or show why the board cannot be exported.
    pub(super) fn export_bom(&mut self, ctx: &egui::Context) {
        if self.bom_variants().is_empty() {
            self.message = self.start_bom_export(ctx, "").err();
        } else {
            self.dialog = Dialog::BomExport(String::new());
        }
    }

    /// Choose Base (the empty key) or a variant, then export it.
    pub(super) fn bom_export_dialog(&mut self, ctx: &egui::Context, mut build: String) {
        let variants = self.bom_variants();
        let mut options = vec![("", "Base".to_owned())];
        options.extend(variants.iter().map(|(id, name)| (id.as_str(), name.clone())));
        let (mut export, mut cancel) = (false, false);
        let closing = shell::dialog_width(ctx, "bom_export", "Export BOM", 360., |ui| {
            properties::choice(ui, "Build", "bom_export_build", &mut build, &options);
            ui.horizontal(|ui| {
                export = controls::named_button(ui, true, "Export", crate::dialog_target!("bom_export", "export")).clicked();
                cancel = controls::named_button(ui, true, "Cancel", crate::dialog_target!("bom_export", "cancel")).clicked();
            });
        });
        if export {
            self.message = self.start_bom_export(ctx, &build).err();
        } else if !cancel && !closing {
            self.dialog = Dialog::BomExport(build);
        }
    }

    fn start_bom_export(&mut self, ctx: &egui::Context, build: &str) -> Result<(), String> {
        let board = self.bom_board().ok_or("Create a board before exporting the BOM.")?;
        let variant = self.bom_variants().into_iter().find(|(id, _)| id == build);
        let params = json!({"board": board.board, "variant": variant.as_ref().map(|(id, _)| id)});
        let archive = self.session.export_assembly_archive(&params).map_err(|error| error.to_string())?;
        let project = self.session.project().map(|project| project.name.clone()).unwrap_or_default();
        let name = archive_name(&project, variant.as_ref().map(|(_, name)| name.as_str()));
        let source = board_outputs::Source { board, opening: self.session.history_root_revision(), kind: board_outputs::Kind::Assembly };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start(ctx, source, name, archive, directory)
    }
}
