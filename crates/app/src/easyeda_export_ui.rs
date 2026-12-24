//! File menu exports of the open project to EasyEDA Pro files.

use super::{Dialog, PcbApp, board_outputs};

impl PcbApp {
    /// Whether an EasyEDA Pro file can be exported now: a project is open and no dialog or
    /// export job is in the way.
    pub(super) fn can_export_easyeda(&self) -> bool {
        matches!(self.dialog, Dialog::None) && self.can_save_project() && !self.fabrication_exports.busy()
    }

    /// Whether the active view's board can be exported to EasyEDA Pro.
    pub(super) fn can_export_easyeda_board(&self) -> bool {
        self.can_export_easyeda()
            && self.session.project().zip(self.views.active.board.target).is_some_and(|(project, target)| project.board_view(target).is_some())
    }

    /// Save every schematic sheet as one EasyEDA Pro `.epru` file, or show why it was refused.
    pub(super) fn export_easyeda_schematic(&mut self, ctx: &egui::Context) {
        let result = self.session.project().ok_or_else(|| "No project is open.".to_owned()).and_then(|project| {
            let (name, exported) = pcbcraft_engine::easyeda_export::export_schematic_file(project).map_err(|error| error.to_string())?;
            let left_out = exported.report.notes().map(|(note, count)| format!("{note} ({count})")).collect::<Vec<_>>();
            Ok((name, exported.epru, left_out))
        });
        self.save_easyeda(ctx, board_outputs::Kind::EasyedaSchematic, result);
    }

    /// Save the active view's board as an EasyEDA Pro `.epru` file, or show why it was refused.
    pub(super) fn export_easyeda_board(&mut self, ctx: &egui::Context) {
        let target = self.views.active.board.target;
        let result = self.session.project().zip(target).ok_or_else(|| "No board is open.".to_owned()).and_then(|(project, target)| {
            let view = project.board_view(target).ok_or("Board unavailable.")?;
            let export = view.easyeda_pro()?;
            let left_out = export.findings.iter().filter_map(|finding| finding["message"].as_str().map(str::to_owned)).collect::<Vec<_>>();
            Ok((export.file.name, export.file.contents, left_out))
        });
        self.save_easyeda(ctx, board_outputs::Kind::EasyedaBoard, result);
    }

    /// Hand one built file (name, text and what was left out) to the export slot. A refusal or
    /// a busy slot becomes the status message, and nothing is written. A destination inside the
    /// open folder project is refused, since a stray file there would make it unreadable.
    fn save_easyeda(&mut self, ctx: &egui::Context, kind: board_outputs::Kind, result: Result<(String, String, Vec<String>), String>) {
        let excluded = self.files.package_excluded_folder().map(std::path::Path::to_owned);
        // Start the dialog beside a folder project rather than inside it.
        let directory = match &excluded {
            Some(folder) => folder.parent().map(std::path::Path::to_owned),
            None => self.files.project_directory(&self.session).map(std::path::Path::to_owned),
        };
        self.file_notice = None;
        self.message = result
            .and_then(|(name, contents, left_out)| {
                self.fabrication_exports.start_file_outside(ctx, kind, name, contents.into_bytes(), directory, excluded)?;
                Ok((!left_out.is_empty()).then(|| format!("EasyEDA Pro export: {}", left_out.join(" "))))
            })
            .unwrap_or_else(Some);
    }
}
