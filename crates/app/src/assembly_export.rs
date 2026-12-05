//! Base BOM and placement export from Analyze > Reports in both design workspaces. The ZIP is
//! captured from one engine snapshot and saved through the board output export slot.
use crate::{PcbApp, board_outputs, editor_view::Workspace};
use pcbcraft_chrome::workspace::{RibbonTool, ToolIcon};
use pcbcraft_engine::{
    EXPORT_ASSEMBLY,
    board::{assembly::archive_name, view::BoardTarget},
};
use serde_json::json;

/// The tool's description, which is also its accessible name.
pub(super) const BOM_DESCRIPTION: &str = "Export the Base BOM and placement files";

impl PcbApp {
    /// The board a BOM describes: the active PCB view's board, otherwise the project's board.
    fn bom_board(&self) -> Option<BoardTarget> {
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

    /// Capture the files and start the save, or show why the board cannot be exported.
    pub(super) fn export_bom(&mut self, ctx: &egui::Context) {
        self.message = self.start_bom_export(ctx).err();
    }

    fn start_bom_export(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let board = self.bom_board().ok_or("Create a board before exporting the BOM.")?;
        let archive = self.session.export_assembly_archive(&json!({"board": board.board})).map_err(|error| error.to_string())?;
        let name = archive_name(&self.session.project().map(|project| project.name.clone()).unwrap_or_default(), None);
        let source = board_outputs::Source { board, opening: self.session.history_root_revision(), kind: board_outputs::Kind::Assembly };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start(ctx, source, name, archive, directory)
    }
}
