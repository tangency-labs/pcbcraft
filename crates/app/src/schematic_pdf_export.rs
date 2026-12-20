//! "Export Schematic PDF…" in the File menu: choose the sheets and the print colours, then save
//! the PDF that `schematic.export_pdf` draws.

use crate::{Dialog, PcbApp, ViewId, Workspace, board_outputs, dialog_target};
use pcbcraft_chrome::{automation, controls, properties, shell};
use pcbcraft_engine::{
    SheetTarget,
    schematic_pdf::{Print, PrintStyle},
};

/// Every sheet, as the form's stored choice.
const ALL: &str = "all";
/// The sheet open in the view the form was opened from.
const OPEN: &str = "open";

/// The project without a variant, as the form's stored choice; every other one is a variant ID.
const BASE: &str = "base";

/// The form's choices.
#[derive(Debug)]
pub(super) struct Edit {
    /// The view the form opened from; it draws in that view's window.
    pub(super) view: ViewId,
    /// The open sheet with its name, when the view shows the schematic of a project with several.
    sheet: Option<(SheetTarget, String)>,
    sheets: String,
    build: String,
    style: String,
    /// Why the last attempt gave no file.
    error: Option<String>,
}

#[cfg(test)]
impl Edit {
    /// Pick every choice by their stored keys.
    pub(super) fn choose(&mut self, sheets: &str, build: &str, style: &str) {
        (self.sheets, self.build, self.style) = (sheets.into(), build.into(), style.into());
    }
}

impl PcbApp {
    /// Whether a schematic can be exported now: a project is open and no file job runs.
    pub(super) fn can_export_schematic_pdf(&self) -> bool {
        matches!(self.dialog, Dialog::None) && self.can_save_project() && !self.fabrication_exports.busy()
    }

    /// Open the form, offering the active view's sheet next to all of them.
    pub(super) fn open_schematic_pdf(&mut self) {
        if !self.can_export_schematic_pdf() {
            return;
        }
        self.views.sync(&self.session);
        let sheet = self.views.active.snapshot(&self.session).filter(|_| self.views.active.workspace == Workspace::Schematic).and_then(|project| {
            let target = project.sheet_target();
            let mut sheets = project.sheets();
            (sheets.len() > 1).then(|| sheets.find(|sheet| sheet.target == target)).flatten().map(|sheet| (target, sheet.name.to_owned()))
        });
        self.dialog = Dialog::SchematicPdf(Box::new(Edit {
            view: self.views.active.id(),
            sheet,
            sheets: ALL.into(),
            build: BASE.into(),
            style: PrintStyle::ALL[0].1.into(),
            error: None,
        }));
    }

    /// Draw the form. Export hands the PDF to the export slot and closes the form; a refusal
    /// keeps it open with the reason.
    pub(super) fn schematic_pdf_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let idle = !self.fabrication_exports.busy();
        let (mut export, mut cancel) = (false, false);
        let variants: Vec<_> = self
            .session
            .project()
            .map(|project| project.assembly_variants().iter().map(|variant| (variant.id.to_string(), variant.name.clone())).collect())
            .unwrap_or_default();
        let body = |ui: &mut egui::Ui, edit: &mut Box<Edit>| {
            if let Some((_, name)) = &edit.sheet {
                let sheets = [(ALL, "All sheets".to_owned()), (OPEN, name.clone())];
                properties::named_choice(ui, "Sheets", "schematic_pdf_sheets", &mut edit.sheets, &sheets, dialog_target!("schematic_pdf", "sheets"));
            }
            if !variants.is_empty() {
                let builds: Vec<_> =
                    std::iter::once((BASE, "Base".to_owned())).chain(variants.iter().map(|(id, name)| (id.as_str(), name.clone()))).collect();
                properties::named_choice(ui, "Build", "schematic_pdf_build", &mut edit.build, &builds, dialog_target!("schematic_pdf", "build"));
            }
            let styles = PrintStyle::ALL.map(|(style, key)| {
                let label = match style {
                    PrintStyle::Monochrome => "Black and white",
                    PrintStyle::Color => "Color",
                };
                (key, label.to_owned())
            });
            properties::named_choice(ui, "Print in", "schematic_pdf_style", &mut edit.style, &styles, dialog_target!("schematic_pdf", "style"));
        };
        let closing = shell::form_dialog_width(ctx, "schematic_pdf", "Export Schematic PDF", 400., &mut edit, body, |ui, edit| {
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let accept = ui.add_enabled(idle, controls::action("Export", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &accept, dialog_target!("schematic_pdf", "ok"));
                automation::publish(ui, &dismiss, dialog_target!("schematic_pdf", "cancel"));
                export = accept.clicked();
                cancel = dismiss.clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if export {
            match self.export_schematic_pdf(ctx, &edit) {
                Ok(()) => return,
                Err(error) => edit.error = Some(error),
            }
        }
        self.dialog = Dialog::SchematicPdf(edit);
    }

    /// Draw the chosen sheets and start saving the PDF. Returns why there is no file.
    fn export_schematic_pdf(&mut self, ctx: &egui::Context, edit: &Edit) -> Result<(), String> {
        let sheet = edit.sheet.as_ref().filter(|_| edit.sheets == OPEN).map(|(target, _)| *target);
        let style = PrintStyle::parse(&edit.style).unwrap_or_default();
        let project = self.session.project().ok_or("No project is open.")?;
        // Every key but Base is a variant ID, so one that does not parse is Base.
        let variant = edit.build.parse().ok().map(|id| project.usable_variant(id)).transpose().map_err(|error| error.to_string())?;
        let pdf = project.schematic_pdf(sheet, Print { style, variant }).map_err(|error| error.to_string())?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, board_outputs::Kind::Schematic, pdf.name, pdf.bytes, directory)?;
        self.message = None;
        Ok(())
    }
}
