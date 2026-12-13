//! The Parallel runs section of Board defaults: limits on how long two nets may run side by side.
use pcbcraft_chrome::{controls, rule_form as form, settings, shell, units};
use pcbcraft_engine::board::{
    rules::{MAX_PARALLEL_RUNS, ParallelLayers, ParallelRun},
    view::BoardView,
};
use uuid::Uuid;

/// Width of a class or layer choice.
const CHOICE_WIDTH: f32 = 150.;
/// Width of a length field.
const LENGTH_WIDTH: f32 = 120.;
/// Values a new limit starts with: a gap of a few default track widths and a run no short
/// breakout reaches.
const NEW_LIMIT: ParallelRun = ParallelRun { classes: [None, None], layers: ParallelLayers::Same, gap_nm: 300_000, length_nm: 20_000_000 };

/// One edited limit. Each untouched length keeps its exact saved value.
#[derive(Debug)]
struct Row {
    original: ParallelRun,
    classes: [Option<Uuid>; 2],
    layers: ParallelLayers,
    gap: String,
    length: String,
}

impl Row {
    fn new(run: ParallelRun, unit: units::Unit) -> Self {
        Self {
            original: run,
            classes: run.classes,
            layers: run.layers,
            gap: units::edit_label(run.gap_nm, unit),
            length: units::edit_label(run.length_nm, unit),
        }
    }

    /// Read the edited limit; text that is not a length is an error.
    fn parse(&self, unit: units::Unit) -> Result<ParallelRun, String> {
        let read = |text: &str, saved: i64| {
            if *text == units::edit_label(saved, unit) { Ok(saved) } else { units::parse_length(text, unit).map_err(|error| error.to_string()) }
        };
        Ok(ParallelRun {
            classes: self.classes,
            layers: self.layers,
            gap_nm: read(&self.gap, self.original.gap_nm)?,
            length_nm: read(&self.length, self.original.length_nm)?,
        })
    }
}

/// The edited list beside the saved one it started from.
#[derive(Debug)]
pub(super) struct ParallelRuns {
    captured: Vec<ParallelRun>,
    rows: Vec<Row>,
    /// Net classes with their names, in name order.
    classes: Vec<(Uuid, String)>,
    /// A limit was just added below the visible rows; the next pass scrolls to it.
    reveal: bool,
}

impl ParallelRuns {
    /// Capture the board's saved limits and the project's net classes.
    pub(super) fn capture(board: BoardView<'_>, unit: units::Unit) -> Self {
        let captured = board.effective_rules().parallel_runs;
        Self { rows: captured.iter().map(|run| Row::new(*run, unit)).collect(), captured, classes: classes(board), reveal: false }
    }

    /// Take over the net classes and saved limits after a class command of the same window. An
    /// unchanged list follows the saved limits, which rebinding a class changes; an edited one
    /// keeps its text.
    pub(super) fn refresh(&mut self, board: BoardView<'_>, unit: units::Unit) {
        let edited = self.changed(unit);
        self.captured = board.effective_rules().parallel_runs;
        self.classes = classes(board);
        if !edited {
            self.revert(unit);
        }
    }

    /// Return to the saved limits.
    pub(super) fn revert(&mut self, unit: units::Unit) {
        self.rows = self.captured.iter().map(|run| Row::new(*run, unit)).collect();
    }

    /// Drop every limit, as built-in defaults have none.
    pub(super) fn clear(&mut self) {
        self.rows.clear();
    }

    /// The complete edited list, or why it cannot be saved.
    pub(super) fn value(&self, unit: units::Unit) -> Result<Vec<ParallelRun>, String> {
        let runs = self.rows.iter().map(|row| row.parse(unit)).collect::<Result<Vec<_>, _>>()?;
        pcbcraft_engine::board::rules::validate_parallel_runs(&runs)?;
        Ok(runs)
    }

    /// Whether the list differs from the saved one; unreadable text counts as a change.
    pub(super) fn changed(&self, unit: units::Unit) -> bool {
        self.value(unit).map_or(true, |runs| runs != self.captured)
    }

    /// Paint two lines per limit, its nets and its lengths, with Add and Remove. `scope` prefixes the live targets.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, unit: units::Unit, enabled: bool, scope: &str) {
        let keys: Vec<_> = self.classes.iter().map(|(id, _)| id.to_string()).collect();
        let mut classes = vec![(None, "any", "Any net")];
        classes.extend(self.classes.iter().zip(&keys).map(|((id, name), key)| (Some(*id), key.as_str(), name.as_str())));
        let layers = [(ParallelLayers::Same, "same", "On one layer"), (ParallelLayers::Neighboring, "neighboring", "On neighbouring layers")];
        form::section(ui, "Parallel runs", |ui| {
            ui.label(shell::dim("How long two nets may run side by side with their tracks closer than a gap. Differential pairs are exempt."));
            let mut removed = None;
            for (index, row) in self.rows.iter_mut().enumerate() {
                let handle = format!("{scope}:parallel_runs:{index}");
                ui.push_id(index, |ui| {
                    // Rows start at the height of their fields, so the words between them line up.
                    ui.spacing_mut().interact_size.y = pcbcraft_chrome::Tokens::get().control_height;
                    ui.add_enabled_ui(enabled, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for (side, class) in row.classes.iter_mut().enumerate() {
                                if side == 1 {
                                    ui.label("and");
                                }
                                let name = ["First net class", "Second net class"][side];
                                sized(ui, CHOICE_WIDTH, |ui| settings::named_choice(ui, name, class, &classes, &format!("{handle}:class:{side}")));
                            }
                            sized(ui, CHOICE_WIDTH, |ui| settings::named_choice(ui, "Layers", &mut row.layers, &layers, &format!("{handle}:layers")));
                        });
                        ui.horizontal_wrapped(|ui| {
                            for (label, name, text) in [("closer than", "gap", &mut row.gap), ("for at most", "length", &mut row.length)] {
                                ui.label(label);
                                let field = sized(ui, LENGTH_WIDTH, |ui| form::length_field(ui, text, enabled, format!("Parallel run {name}")));
                                pcbcraft_chrome::automation::publish(ui, &field, format!("{handle}:{name}"));
                            }
                            if controls::named_button(ui, enabled, "Remove", format!("{handle}:remove")).clicked() {
                                removed = Some(index);
                            }
                        });
                    });
                });
            }
            if let Some(index) = removed {
                self.rows.remove(index);
            }
            let room = enabled && self.rows.len() < MAX_PARALLEL_RUNS;
            let add = controls::named_button(ui, room, "Add limit", format!("{scope}:parallel_runs:add"));
            if std::mem::take(&mut self.reveal) {
                add.scroll_to_me(None);
            }
            if add.clicked() {
                self.rows.push(Row::new(NEW_LIMIT, unit));
                self.reveal = true;
                ui.ctx().request_repaint();
            }
        });
    }
}

/// The project's net classes with their names, in name order.
fn classes(board: BoardView<'_>) -> Vec<(Uuid, String)> {
    let mut classes: Vec<_> = board.net_class_names().map(|(id, name)| (id, name.to_owned())).collect();
    classes.sort_by_key(|(_, name)| name.to_lowercase());
    classes
}

/// Lay a control out in a fixed width, so the lines of a list align.
fn sized<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let height = pcbcraft_chrome::Tokens::get().control_height;
    ui.allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_width(width);
        add(ui)
    })
    .inner
}
