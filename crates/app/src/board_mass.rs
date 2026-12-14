//! The board mass window from Analyze > Reports in PCB Layout. It lists what the engine's
//! `pcb.board_mass` finds for Base or one assembly variant: the total, the bare board and each part.
use crate::{Dialog, PcbApp, editor_view::ViewId};
use pcbcraft_chrome::{
    Tokens, controls,
    library_workspace::{self as tables, ItemAction, TableEntry},
    properties, shell,
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::board::{
    mass::{BOARD_MASS, FIELD, Mass},
    view::BoardTarget,
};

/// The tool's description, which is also its accessible name.
pub(super) const DESCRIPTION: &str = "Estimate what the assembled board weighs";
/// The build choice for the project without a variant.
const BASE: &str = "base";

/// One table line.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    /// Stable name: `laminate`, a copper layer's ID or `component-N`.
    key: String,
    item: String,
    value: String,
    mass: String,
    /// The part this line is about, to show it on the board.
    component: Option<String>,
}

/// The estimate shown. The window is modal, so the project cannot change under it.
#[derive(Clone, Debug)]
pub(super) struct Report {
    /// The board view the window opened from. It draws in that view's window, and parts are shown
    /// in that view.
    pub(super) view: ViewId,
    board: BoardTarget,
    /// [`BASE`] or a variant ID.
    build: String,
    total: String,
    lines: Vec<Line>,
    /// Some part has no mass.
    missing: bool,
}

/// A mass in the largest unit that keeps it at 1 or more, with three significant digits.
fn mass_label(mg: f64) -> String {
    let (value, unit) = if mg >= 1e6 {
        (mg / 1e6, "kg")
    } else if mg >= 1e3 {
        (mg / 1e3, "g")
    } else if mg >= 1. || mg == 0. {
        (mg, "mg")
    } else {
        (mg * 1e3, "µg")
    };
    let decimals = if value >= 100. || value == 0. {
        0
    } else if value >= 10. {
        1
    } else {
        2
    };
    format!("{value:.decimals$} {unit}")
}

/// The total, or what is known of it.
fn total(mass: &Mass) -> String {
    let missing = match mass.missing.len() {
        0 => String::new(),
        1 => format!(", not counting {}, which has no mass", mass.missing[0]),
        count => format!(", not counting {count} parts without a mass"),
    };
    match (mass.total_mass_mg, &mass.bare_board.mass_mg.unavailable) {
        (Some(total), _) => format!("Total: {}{missing}", mass_label(total)),
        (None, reason) => format!("Parts: {}{missing}. {}", mass_label(mass.parts_mass_mg), reason.as_deref().unwrap_or_default()),
    }
}

/// The bare board, then the parts: those without a mass first, then the heaviest.
fn lines(mass: &Mass) -> Vec<Line> {
    let shown = |value: Option<f64>, reason: &Option<String>| value.map_or_else(|| reason.clone().unwrap_or_default(), mass_label);
    // The line above the table tells what is missing for the board; its reason is too long for a cell.
    let known = |value: Option<f64>, unknown: &str| value.map_or_else(|| unknown.to_owned(), mass_label);
    let board = &mass.bare_board;
    let mut lines = vec![Line {
        key: "laminate".into(),
        item: "Laminate".into(),
        value: String::new(),
        mass: known(board.laminate_mass_mg.value, "Unknown"),
        component: None,
    }];
    lines.extend(board.copper.iter().map(|layer| Line {
        key: layer.layer.to_string(),
        item: format!("Copper {}", layer.name),
        value: String::new(),
        mass: known(layer.mass_mg.value, if layer.thickness_nm.is_none() { "No thickness" } else { "Unknown" }),
        component: None,
    }));
    let mut parts: Vec<_> = mass.parts.iter().collect();
    let weight = |part: &pcbcraft_engine::board::mass::PartMass| part.mass_mg.value.unwrap_or(f64::INFINITY);
    parts.sort_by(|a, b| weight(b).total_cmp(&weight(a)));
    lines.extend(parts.into_iter().map(|part| Line {
        key: part.component.clone(),
        item: part.reference.clone(),
        value: part.value.clone(),
        mass: shown(part.mass_mg.value, &part.mass_mg.unavailable),
        component: Some(part.component.clone()),
    }));
    lines
}

impl Report {
    /// Show the estimate of the chosen build, or why there is none.
    fn fill(&mut self, mass: Result<Mass, String>) {
        (self.total, self.lines, self.missing) = match mass {
            Ok(mass) => (total(&mass), lines(&mass), !mass.missing.is_empty()),
            Err(error) => (error, Vec::new(), false),
        };
    }
}

impl PcbApp {
    /// The ribbon tool, available while the active view shows a board.
    pub(super) fn mass_tool(&self) -> RibbonTool<'static> {
        RibbonTool {
            icon: ToolIcon::Measure,
            label: "Mass",
            description: DESCRIPTION,
            shortcut: "",
            enabled: self.views.active.board.target.is_some() && self.session.available(BOARD_MASS),
            active: false,
            menu_check: None,
        }
    }

    /// Estimate the active board's mass for Base and open the window.
    pub(super) fn open_mass(&mut self) {
        let Some(board) = self.views.active.board.target else { return };
        let view = self.views.active.id();
        let mut report = Report { view, board, build: BASE.into(), total: String::new(), lines: Vec::new(), missing: false };
        self.weigh(&mut report);
        self.dialog = Dialog::Mass(Box::new(report));
    }

    /// Estimate the mass of the report's build again.
    fn weigh(&self, report: &mut Report) {
        // Every key but Base is the ID of a variant, so one that does not parse is Base.
        let variant = report.build.parse().ok();
        report.fill(self.session.board_mass(report.board, variant).map_err(|error| error.to_string()));
    }

    /// Draw the build choice, the total and the table. A click on a part closes the window and
    /// frames the part in the view the window opened from.
    pub(super) fn mass_dialog(&mut self, ctx: &egui::Context, mut report: Box<Report>) {
        let variants = self.session.project().map(|project| project.assembly_variants().to_vec()).unwrap_or_default();
        let builds: Vec<(String, String)> = std::iter::once((BASE.to_owned(), "Base".to_owned()))
            .chain(variants.iter().map(|variant| (variant.id.to_string(), variant.name.clone())))
            .collect();
        let builds: Vec<(&str, String)> = builds.iter().map(|(key, name)| (key.as_str(), name.clone())).collect();
        let entries: Vec<TableEntry> = report
            .lines
            .iter()
            .map(|line| TableEntry {
                key: format!("{}: {}", line.item, line.mass),
                cells: vec![line.item.clone(), line.value.clone(), line.mass.clone()],
                selected: false,
                branch: None,
                nested: false,
            })
            .collect();
        let handles: Vec<String> = report.lines.iter().map(|line| format!("dialog:mass:row:{}", line.key)).collect();
        let before = report.build.clone();
        let (mut picked, mut close) = (None, false);
        let closing = shell::dialog_width(ctx, "mass", "Board mass", 560., |ui| {
            let t = Tokens::get();
            if builds.len() > 1 {
                properties::named_choice(ui, "Build", "mass_build", &mut report.build, &builds, crate::dialog_target!("mass", "build"));
            }
            ui.label(report.total.as_str());
            let reserved = t.control_height * 6. + t.space_16 * 6.;
            let height = (ctx.content_rect().height() - reserved).clamp(t.control_height * 4., t.control_height * 14.);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height), egui::Layout::top_down(egui::Align::Min), |ui| {
                tables::table_with_reveal(ui, &["Item", "Value", "Mass"], &entries, false, &handles, |action| {
                    if let ItemAction::Select(index) = action {
                        picked = Some(index);
                    }
                });
            });
            if report.missing {
                ui.label(format!("Enter the mass of a part in a field named {FIELD}, such as 12 mg."));
            }
            ui.label("Solder and coatings are left out.");
            close = controls::named_button(ui, true, "Close", crate::dialog_target!("mass", "close")).clicked();
        });
        if report.build != before {
            self.weigh(&mut report);
            picked = None;
        }
        let part = picked.and_then(|index| report.lines.get(index)).and_then(|line| line.component.clone());
        let shown = part.is_some_and(|component| self.show_weighed_part(&report, &component));
        if !(shown || close || closing) {
            self.dialog = Dialog::Mass(report);
        }
    }

    /// Select and frame a part in the view the window opened from. Returns whether the part is
    /// placed and that view is still open.
    pub(super) fn show_weighed_part(&mut self, report: &Report, component: &str) -> bool {
        let placed = self.session.project().and_then(|project| project.board_view(report.board)).and_then(|board| {
            let footprint = board.footprints().find(|footprint| footprint.component == component)?;
            Some((footprint.position, footprint.id))
        });
        let Some((at, footprint)) = placed.filter(|_| self.views.view(report.view).is_some()) else { return false };
        let drawn = self.views.active.id();
        self.views.bind(report.view);
        self.focus_reported_items(at, report.board, &[footprint]);
        self.views.bind(drawn);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masses_read_in_a_fitting_unit() {
        for (mg, label) in [
            (0., "0 mg"),
            (0.35, "350 µg"),
            (0.6, "600 µg"),
            (1., "1.00 mg"),
            (12.34, "12.3 mg"),
            (345.6, "346 mg"),
            (4_370.6, "4.37 g"),
            (38_200., "38.2 g"),
            (1_250_000., "1.25 kg"),
        ] {
            assert_eq!(mass_label(mg), label);
        }
    }
}
