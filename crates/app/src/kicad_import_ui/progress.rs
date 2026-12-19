//! A worker publishes only its latest snapshot. Painting never waits for conversion.
use pcbcraft_engine::kicad_import::Progress as Work;
use pcbcraft_storage::kicad::ImportStage;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Progress {
    sheet: Option<(usize, usize)>,
    stage: Option<ImportStage>,
}

impl Progress {
    pub(crate) fn update(&mut self, step: ImportStage) {
        match step {
            ImportStage::Refused { .. } => self.sheet = None,
            ImportStage::Work(Work::Sheet(done, total)) => self.sheet = Some((done, total)),
            ImportStage::BoardRead | ImportStage::BoardDefaults => self.sheet = None,
            _ => {}
        }
        self.stage = Some(step);
    }

    fn current(self) -> (&'static str, Option<(usize, usize)>) {
        let count = |label, done, total| (label, Some((done, total)));
        match self.stage {
            None => ("Choosing a file", None),
            Some(ImportStage::ProjectSettings) => ("Reading project settings", None),
            Some(ImportStage::SchematicRead) => ("Reading schematic files", None),
            Some(ImportStage::SchematicConvert { .. }) => ("Preparing schematic", None),
            Some(ImportStage::BoardRead) => ("Reading board file", None),
            Some(ImportStage::BoardConvert { .. }) => ("Parsing board", None),
            Some(ImportStage::BoardDefaults) => ("Applying board settings", None),
            Some(ImportStage::Refused { .. }) => ("Preparing report", None),
            Some(ImportStage::Work(work)) => match work {
                Work::Sheet(..) => ("Preparing sheet", None),
                Work::Symbols(n, total) => count("Placing symbols", n, total),
                Work::Wires(n, total) => count("Connecting wires", n, total),
                Work::Labels(n, total) => count("Placing labels", n, total),
                Work::CheckSchematic => ("Checking schematic", None),
                Work::Models(n, total) => count("Resolving model references", n, total),
                Work::Footprints(n, total) => count("Converting footprints", n, total),
                Work::Routes(n, total) => count("Converting tracks and vias", n, total),
                Work::CheckCopper => ("Checking copper", None),
                Work::Zones => ("Processing copper zones", None),
            },
        }
    }

    pub(super) fn show(self, ui: &mut egui::Ui) {
        if let Some((done, total)) = self.sheet {
            ui.label(format!("Sheet {} of {total}", done + 1));
            pcbcraft_chrome::controls::progress(ui, "kicad_sheets", done as f32 / total.max(1) as f32);
        }
        let (label, count) = self.current();
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(label);
            if let Some((done, total)) = count {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{done} of {total}"));
                });
            }
        });
        if let Some((done, total)) = count {
            pcbcraft_chrome::controls::progress(ui, "kicad_import", done as f32 / total.max(1) as f32);
        } else {
            ui.add_space(pcbcraft_chrome::Tokens::get().space_6);
        }
    }
}

#[test]
fn sheet_and_item_counts_follow_the_current_stage() {
    let mut progress = Progress::default();
    progress.update(ImportStage::Work(Work::Sheet(1, 4)));
    progress.update(ImportStage::Work(Work::Symbols(3, 12)));
    assert_eq!(progress.sheet, Some((1, 4)));
    assert_eq!(progress.current(), ("Placing symbols", Some((3, 12))));
    progress.update(ImportStage::Work(Work::Wires(0, 40)));
    assert_eq!(progress.current(), ("Connecting wires", Some((0, 40))));
    progress.update(ImportStage::BoardRead);
    assert_eq!(progress.sheet, None);
    assert_eq!(progress.current().1, None);
    progress.update(ImportStage::Work(Work::Footprints(7, 10)));
    assert_eq!(progress.current(), ("Converting footprints", Some((7, 10))));
}

#[test]
fn sheet_and_stage_meters_render_independent_fractions() {
    use egui_kittest::{Harness, kittest::Queryable};

    let mut progress = Progress::default();
    progress.update(ImportStage::Work(Work::Sheet(1, 4)));
    progress.update(ImportStage::Work(Work::Symbols(6, 12)));
    let mut h = Harness::builder().with_size(egui::vec2(400., 150.)).build_ui_state(|ui, state: &mut Progress| state.show(ui), progress);
    h.run_steps(2);
    h.get_by_label("Sheet 2 of 4");
    h.get_by_label("25%");
    h.get_by_label("Placing symbols");
    h.get_by_label("6 of 12");
    h.get_by_label("50%");
    h.state_mut().update(ImportStage::Work(Work::Wires(2, 10)));
    h.run_steps(2);
    h.get_by_label("Connecting wires");
    h.get_by_label("20%");
    assert!(h.query_by_label("50%").is_none());
}
