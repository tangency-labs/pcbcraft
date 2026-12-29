//! The board statistics window from Analyze > Reports in PCB Layout. It lists the engine's
//! `pcb.board_statistics` figures in the display unit, jumps to the smallest features and saves
//! the report as CSV or JSON through the board output export slot.
use crate::{Dialog, PcbApp, board_outputs, editor_view::ViewId};
use pcbcraft_chrome::{
    Tokens, controls,
    library_workspace::{self as tables, ItemAction, TableEntry},
    properties, shell,
    units::{self, Unit},
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::{
    board::{
        statistics::{Quantity, Row, STATISTICS},
        view::BoardTarget,
    },
    schematic::Point,
};

/// The tool's description, which is also its accessible name.
pub(super) const DESCRIPTION: &str = "Show board size, hole and part counts and smallest features";

/// File formats offered by the window, as (engine key, label).
const FORMATS: [(&str, &str); 2] = [("csv", "CSV"), ("json", "JSON")];

/// The report captured when the window opened. It is modal, so the project cannot change under it.
#[derive(Clone, Debug)]
pub(super) struct Report {
    /// The board view the window opened from. It draws in that view's window, and features are
    /// shown in that view.
    pub(super) view: ViewId,
    board: BoardTarget,
    pub(super) rows: Vec<Row>,
    format: String,
}

/// A figure as the table shows it: lengths in `unit`, areas in square centimetres or inches.
fn value(quantity: &Quantity, unit: Unit) -> String {
    match quantity {
        Quantity::LengthNm(nm) => units::label(nm.round() as i64, unit),
        Quantity::AreaNm2(area) => match unit {
            Unit::Mm => format!("{:.2} cm²", area / 1e14),
            Unit::Mil => format!("{:.3} in²", area / (units::NM_PER_MIL as f64 * 1e3).powi(2)),
        },
        Quantity::Count(count) => count.to_string(),
        Quantity::None => "–".into(),
        Quantity::Unavailable(reason) => reason.clone(),
    }
}

/// The figure column, with hole sizes in `unit`. The table has no section column, so a smallest
/// feature says what it is.
fn label(row: &Row, unit: Unit) -> String {
    match row.hole_nm {
        Some(nm) => format!("{} {}", units::label(nm, unit), row.label),
        None if row.section == "Smallest" => format!("Smallest {}", row.label.to_lowercase()),
        None => row.label.clone(),
    }
}

/// The position column of a smallest feature with its unit once, empty for every other row.
fn position(at: Option<Point>, unit: Unit) -> String {
    at.map_or_else(String::new, |at| {
        let x = units::label(at.x_nm, unit);
        let x = x.split_once(' ').map_or(x.as_str(), |(number, _)| number);
        format!("{x}, {}", units::label(at.y_nm, unit))
    })
}

impl PcbApp {
    /// The ribbon tool, available while the active view shows a board.
    pub(super) fn statistics_tool(&self) -> RibbonTool<'static> {
        RibbonTool {
            icon: ToolIcon::Measure,
            label: "Statistics",
            description: DESCRIPTION,
            shortcut: "",
            enabled: self.views.active.board.target.is_some() && self.session.available(STATISTICS),
            active: false,
            menu_check: None,
        }
    }

    /// Derive the active board's report and open the window, or show why it cannot be derived.
    pub(super) fn open_statistics(&mut self) {
        let Some(board) = self.views.active.board.target else { return };
        match self.session.board_statistics(board) {
            Ok(statistics) => {
                self.dialog =
                    Dialog::Statistics(Box::new(Report { view: self.views.active.id(), board, rows: statistics.rows(), format: "csv".into() }));
            }
            Err(error) => self.message = Some(error.to_string()),
        }
    }

    /// Draw the figures and the export row. A click on a smallest feature closes the window and
    /// frames the objects that make it in the view the window opened from.
    pub(super) fn statistics_dialog(&mut self, ctx: &egui::Context, mut report: Box<Report>) {
        let unit = self.preferences.units;
        let entries: Vec<TableEntry> = report
            .rows
            .iter()
            .map(|row| TableEntry {
                key: format!("{}: {}", label(row, unit), value(&row.quantity, unit)),
                cells: vec![label(row, unit), value(&row.quantity, unit), position(row.at, unit)],
                selected: false,
                branch: None,
                nested: false,
            })
            .collect();
        let handles: Vec<String> = report.rows.iter().map(|row| format!("dialog:statistics:row:{}", row.key)).collect();
        let formats = FORMATS.map(|(key, label)| (key, label.to_owned()));
        let idle = !self.fabrication_exports.busy() && !self.files.busy() && !self.project_action_pending();
        let (mut picked, mut export, mut close) = (None, false, false);
        let body = |ui: &mut egui::Ui, report: &mut Box<Report>| {
            let t = Tokens::get();
            let reserved = t.control_height * 5. + t.space_16 * 6.;
            let height = (ctx.content_rect().height() - reserved).clamp(t.control_height * 4., t.control_height * 16.);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height), egui::Layout::top_down(egui::Align::Min), |ui| {
                tables::table_with_reveal(ui, &["Figure", "Value", "Position"], &entries, false, &handles, |action| {
                    if let ItemAction::Select(index) = action {
                        picked = Some(index);
                    }
                });
            });
            ui.label("Clearance leaves out zone copper. Click a smallest feature to show it on the board.");
            properties::named_choice(ui, "Format", "statistics_format", &mut report.format, &formats, crate::dialog_target!("statistics", "format"));
        };
        let closing = shell::form_dialog_width(ctx, "statistics", "Board statistics", 640., &mut report, body, |ui, _| {
            controls::footer_row(ui, |ui| {
                export = controls::footer_action(ui, idle, "Export file", true, crate::dialog_target!("statistics", "export")).clicked();
                close = controls::footer_action(ui, true, "Close", false, crate::dialog_target!("statistics", "close")).clicked();
            });
        });
        if export {
            self.message = self.start_statistics_file(ctx, &report).err();
        }
        let shown = picked.and_then(|index| report.rows.get(index)).is_some_and(|row| self.show_feature(&report, row));
        if !(shown || close || closing) {
            self.dialog = Dialog::Statistics(report);
        }
    }

    /// Select and frame the objects of a smallest feature in the view the window opened from.
    /// Returns whether `row` has a position to show and that view is still open.
    pub(super) fn show_feature(&mut self, report: &Report, row: &Row) -> bool {
        let Some(at) = row.at.filter(|_| self.views.view(report.view).is_some()) else { return false };
        let drawn = self.views.active.id();
        self.views.bind(report.view);
        self.focus_reported_items(at, report.board, &row.items);
        self.views.bind(drawn);
        true
    }

    /// Write the report in the chosen format from the current project and start its save.
    fn start_statistics_file(&mut self, ctx: &egui::Context, report: &Report) -> Result<(), String> {
        let (name, contents) = self.session.statistics_file(report.board, &report.format).map_err(|error| error.to_string())?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, board_outputs::Kind::Statistics, name, contents.into_bytes(), directory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values follow the display unit, and a missing figure reads as a dash or its reason.
    #[test]
    fn values_follow_the_display_unit() {
        assert_eq!(value(&Quantity::LengthNm(2_540_000.), Unit::Mm), "2.54 mm");
        assert_eq!(value(&Quantity::LengthNm(2_540_000.), Unit::Mil), "100 mil");
        assert_eq!(value(&Quantity::AreaNm2(1.2e15), Unit::Mm), "12.00 cm²");
        assert_eq!(value(&Quantity::AreaNm2(6.4516e14), Unit::Mil), "1.000 in²");
        assert_eq!(value(&Quantity::Count(7), Unit::Mm), "7");
        assert_eq!(value(&Quantity::None, Unit::Mm), "–");
        assert_eq!(value(&Quantity::Unavailable("No outline.".into()), Unit::Mm), "No outline.");
        assert_eq!(position(Some(Point { x_nm: 1_000_000, y_nm: -500_000 }), Unit::Mm), "1, -0.5 mm");
        assert_eq!(position(None, Unit::Mm), "");
        let hole = Row {
            key: "plated_hole_300000".into(),
            section: "Holes",
            label: "plated holes".into(),
            hole_nm: Some(300_000),
            quantity: Quantity::Count(4),
            at: None,
            items: Vec::new(),
        };
        assert_eq!(label(&hole, Unit::Mm), "0.3 mm plated holes");
        assert_eq!(label(&hole, Unit::Mil), format!("{} plated holes", units::label(300_000, Unit::Mil)));
    }
}
