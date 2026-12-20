//! The **Export DXF** window: choose board layers and units, then save the drawing that
//! `pcb.export_dxf` writes.
use crate::{
    Dialog, PcbApp, board_outputs,
    editor_view::ViewId,
    output_fields::{OriginField, layer_choices},
};
use egui::{Context, Ui};
use pcbcraft_chrome::{
    automation, controls, settings, shell,
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::board::{
    dxf::{Options, Unit},
    setup::{Layer, LayerPurpose},
    view::BoardTarget,
};
use uuid::Uuid;

/// A disposable form bound to the board, project opening and view it was opened from.
#[derive(Debug)]
pub(super) struct Draft {
    view: ViewId,
    board: BoardTarget,
    opening: u64,
    layers: Vec<Layer>,
    selected: Vec<Uuid>,
    holes: bool,
    unit: Unit,
    separate: bool,
    origin: OriginField,
    /// Why the last export was refused, until something in the form changes.
    error: Option<String>,
}

impl Draft {
    /// The view whose window holds the form.
    pub(super) fn view(&self) -> ViewId {
        self.view
    }

    fn scope(&self) -> String {
        format!("export_dxf:{}:{}", self.view.0, self.board.board)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// What the form asks for, or why it cannot be exported.
    fn options(&self) -> Result<Options, String> {
        if self.selected.is_empty() && !self.holes {
            return Err("Choose at least one layer or the holes.".into());
        }
        Ok(Options {
            layers: self.selected.iter().copied().collect(),
            holes: self.holes,
            unit: self.unit,
            origin: self.origin.anchor()?,
            separate_files: self.separate,
        })
    }

    /// Draw the fields. Any change clears the last refusal.
    fn form(&mut self, ui: &mut Ui) {
        let scope = self.scope();
        let mut changed = layer_choices(ui, "Layers", "Other layers", &self.layers, &mut self.selected, &scope);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            changed |= controls::named_checkbox(ui, &mut self.holes, "Holes", format!("{scope}:holes")).changed();
            ui.label(shell::dim("Finished sizes, plated and non-plated on separate layers"));
        });
        ui.separator();
        changed |= settings::named_choice(
            ui,
            "Units",
            &mut self.unit,
            &[(Unit::Mm, "mm", "Millimeters"), (Unit::Inch, "inch", "Inches")],
            &format!("{scope}:units"),
        );
        changed |= self.origin.show(ui, &scope);
        changed |= settings::named_choice(
            ui,
            "Files",
            &mut self.separate,
            &[(false, "one", "One drawing"), (true, "separate", "One file per layer")],
            &format!("{scope}:files"),
        );
        if self.separate {
            ui.label(shell::dim("Several files are saved as one ZIP; a single file is saved as DXF."));
        }
        if changed {
            self.error = None;
        }
    }
}

impl PcbApp {
    /// The ribbon tool that opens the window for the focused board.
    pub(super) fn dxf_tool(&self) -> RibbonTool<'static> {
        RibbonTool {
            icon: ToolIcon::Shared("export"),
            label: "Export DXF",
            description: "Export board layers as DXF",
            shortcut: "",
            enabled: self.output_board().is_some() && !self.fabrication_exports.busy() && !self.files.busy() && !self.project_action_pending(),
            active: false,
            menu_check: None,
        }
    }

    /// Open the window with the Board Outline and holes chosen, which is what an enclosure needs.
    pub(super) fn begin_dxf(&mut self) {
        if !matches!(self.dialog, Dialog::None) || !self.dxf_tool().enabled {
            return;
        }
        let Some(target) = self.output_board() else { return };
        let Some(board) = self.session.project().and_then(|project| project.board_view(target)) else { return };
        let available = board.dxf_layers();
        let layers: Vec<_> =
            crate::board_panels::ordered_layers(board).into_iter().filter(|layer| available.iter().any(|known| known.id == layer.id)).collect();
        self.dialog = Dialog::Dxf(Box::new(Draft {
            view: self.views.active.id(),
            board: target,
            opening: self.session.history_root_revision(),
            selected: layers.iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect(),
            layers,
            holes: true,
            unit: Unit::Mm,
            separate: false,
            origin: OriginField::new(None),
            error: None,
        }));
    }

    /// Draw the window. A refused export stays open with the reason; a started one closes it.
    pub(super) fn dxf_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        if self.views.owner(draft.view).is_none() || self.session.history_root_revision() != draft.opening {
            return;
        }
        let idle = !self.fabrication_exports.busy();
        let (mut export, mut cancel) = (false, false);
        let closing = shell::form_dialog_width(
            ctx,
            "export_dxf",
            "Export DXF",
            540.0,
            &mut draft,
            |ui, draft| draft.form(ui),
            |ui, draft| {
                let options = draft.options();
                if let Some(error) = options.as_ref().err().or(draft.error.as_ref()) {
                    ui.label(shell::error(error));
                }
                let scope = draft.scope();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let save = ui.add_enabled(idle && options.is_ok(), controls::action("Export", true));
                    let dismiss = ui.add(controls::action("Cancel", false));
                    automation::publish(ui, &save, format!("{scope}:export"));
                    automation::publish(ui, &dismiss, format!("{scope}:cancel"));
                    export = save.clicked();
                    cancel = dismiss.clicked();
                });
            },
        );
        if closing || cancel {
            return;
        }
        if export {
            match self.export_dxf(ctx, &draft) {
                Ok(()) => return,
                Err(error) => draft.error = Some(error),
            }
        }
        self.dialog = Dialog::Dxf(draft);
    }

    /// Write the drawing through `BoardView::dxf`, the function behind `pcb.export_dxf`, and hand
    /// it to the export slot. The project is not edited.
    fn export_dxf(&mut self, ctx: &Context, draft: &Draft) -> Result<(), String> {
        let options = draft.options()?;
        let board = self.session.project().and_then(|project| project.board_view(draft.board)).ok_or("The board is no longer available.")?;
        let (name, bytes) = board.dxf(&options)?.into_download()?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, board_outputs::Kind::Dxf, name, bytes, directory)?;
        self.message = None;
        Ok(())
    }
}
