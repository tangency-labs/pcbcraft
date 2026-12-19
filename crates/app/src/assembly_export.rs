//! The BOM table from Analyze > Reports in both design workspaces. It calls `Session::bom_view`
//! each frame for live schematic rows, prefix counts and numeric totals. No board is needed.
//! Rows can be per part or grouped, for Base or one assembly variant, sortable like the component fields table. Compared with another
//! build or a BOM file saved earlier it lists the engine's `project.compare_bom` changes
//! instead. **Problems** lists the engine's `project.check_bom` findings, and choosing one goes
//! to its parts. It saves the shown table
//! as a CSV, TSV, XLSX or HTML file, and, when a board exists, the BOM and placement ZIP, whose
//! placement file can apply one of the board's adopted assembly profiles. Every file is captured
//! from one engine snapshot and saved through the board output export slot.
use crate::{
    Dialog, PcbApp, Selection, board_outputs,
    editor_view::{DocumentTarget, Workspace},
};
use pcbcraft_chrome::{
    controls,
    library_workspace::{self as tables, ColumnSort, TableEntry},
    properties, shell,
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::{
    BOM, CHECK_BOM, Project,
    board::assembly::bom::check::{Level, Rule},
    board::assembly::bom::compare::MAX_TEXT_BYTES,
    board::assembly::bom::{BomCategory, BomView, FieldTotal},
    board::{assembly::archive_name, view::BoardTarget},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        mpsc::{Receiver, TryRecvError},
    },
};
#[cfg(not(target_arch = "wasm32"))]
use std::{io::Read as _, sync::mpsc};

/// The tool's description, which is also its accessible name.
pub(super) const BOM_DESCRIPTION: &str = "Show the bill of materials and export it";

/// File formats offered by the table, as (engine key, label).
const FORMATS: [(&str, &str); 4] = [("csv", "CSV"), ("tsv", "TSV"), ("xlsx", "Excel (XLSX)"), ("html", "HTML")];

/// The "Compare with" keys beside the variant IDs: show the BOM itself, compare with Base, or
/// compare with a saved file.
const COMPARE_NONE: &str = "none";
const COMPARE_BASE: &str = "base";
const COMPARE_FILE: &str = "file";
/// The "Rows" key that lists the BOM's problems instead of its rows.
const PROBLEMS: &str = "problems";
/// The heading of the problem list's message column.
const PROBLEM_HEADER: &str = "Problem";

/// The open project: its ID, and the revision it was opened at, which differs when the same file
/// is opened again. A new project changes only the ID.
type Opened = (Option<uuid::Uuid>, u64);

fn opened(session: &pcbcraft_engine::Session) -> Opened {
    (session.project().map(Project::id), session.history_root_revision())
}

/// Why there is nothing to show while no file is chosen.
const NO_FILE: &str = "Choose the BOM file to compare with.";

/// A BOM saved earlier, read from a file the user chose for the open project.
#[derive(Clone, Debug)]
struct Earlier {
    name: String,
    text: Arc<str>,
    /// The project the file was chosen for: another project starts over.
    project: Opened,
}

/// A file choice running off the editor loop: its name and text, or none when cancelled.
#[derive(Debug)]
pub(super) struct FileJob {
    project: Opened,
    result: Receiver<Picked>,
}

#[cfg(test)]
impl FileJob {
    /// A file choice for the project open in `session` that already answered with `picked`.
    pub(super) fn ready(session: &pcbcraft_engine::Session, picked: Result<(String, String), String>) -> Self {
        let (send, result) = mpsc::sync_channel(1);
        send.send(picked.map(Some)).expect("the receiver is open");
        Self { project: opened(session), result }
    }
}

type Picked = Result<Option<(String, String)>, String>;

/// What the open table shows: headers, rows and the line that sums them up, or why not.
/// In the list of problems each row has one cell more than the headers: the component IDs of its
/// parts, separated by commas, which stay with the row when it is sorted.
type Shown = Result<(Vec<String>, Vec<Vec<String>>, String), String>;

/// The last comparison with everything it was made from, so an idle dialog doesn't repeat it.
#[derive(Clone, Debug)]
struct Compared {
    project: Opened,
    revision: u64,
    build: String,
    compare: String,
    file: Option<Arc<str>>,
    shown: Shown,
}

/// Table state owned by the open dialog and kept for the session when it closes. The build, row
/// mode, format, profile and sort never touch the project.
#[derive(Clone, Debug)]
pub(super) struct Table {
    /// Base (empty) or a variant ID.
    build: String,
    /// Generic placement rows (empty) or the ID of an assembly profile the board adopts.
    profile: String,
    /// `parts`, `grouped` or [`PROBLEMS`].
    rows: String,
    /// `categories` (grouped by designator prefix) or `flat`.
    view: String,
    /// Collapsed category keys when `view == "categories"`.
    collapsed: BTreeSet<String>,
    /// The level of each of the BOM check's rules, in their order.
    levels: [String; Rule::ALL.len()],
    /// Names of the fields every part must fill, separated by commas.
    required: String,
    /// [`COMPARE_NONE`], [`COMPARE_BASE`], a variant ID or [`COMPARE_FILE`].
    compare: String,
    earlier: Option<Earlier>,
    /// Why the last file choice failed and the project it was for, until a file is chosen.
    choice_error: Option<(Opened, String)>,
    compared: Option<Compared>,
    format: String,
    sort: ColumnSort,
    /// The headers `sort` was chosen for. Its column means another one when they change.
    sorted: Vec<String>,
}

impl Default for Table {
    fn default() -> Self {
        Self {
            build: String::new(),
            profile: String::new(),
            rows: "parts".into(),
            view: "categories".into(),
            collapsed: BTreeSet::new(),
            levels: Rule::ALL.map(|rule| rule.default_level().id().to_owned()),
            required: String::new(),
            compare: COMPARE_NONE.into(),
            earlier: None,
            choice_error: None,
            compared: None,
            format: "csv".into(),
            sort: ColumnSort::default(),
            sorted: Vec::new(),
        }
    }
}

impl Table {
    fn comparing(&self) -> bool {
        self.compare != COMPARE_NONE
    }

    /// Whether the table lists the BOM's problems. A comparison takes precedence.
    fn checking(&self) -> bool {
        !self.comparing() && self.rows == PROBLEMS
    }

    /// The engine parameters of the BOM check for the chosen build.
    fn check_params(&self) -> Value {
        let mut names: Vec<String> = Vec::new();
        for name in split_names(&self.required) {
            if !names.iter().any(|known| known.to_lowercase() == name.to_lowercase()) {
                names.push(name);
            }
        }
        let severity: serde_json::Map<_, _> = Rule::ALL.iter().zip(&self.levels).map(|(rule, level)| (rule.id().to_owned(), json!(level))).collect();
        json!({"variant": (!self.build.is_empty()).then_some(&self.build), "required_fields": names, "severity": severity})
    }

    /// The problems in the BOM of the chosen build, most serious first.
    fn problems(&self, session: &mut pcbcraft_engine::Session) -> Shown {
        let report = session.execute(CHECK_BOM, &self.check_params()).map_err(|error| error.to_string())?;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let listed = |value: &Value| value.as_array().into_iter().flatten().map(text).collect::<Vec<_>>().join(",");
        let rows: Vec<_> = report["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|finding| {
                let severity = if finding["severity"] == "error" { "Error" } else { "Warning" };
                vec![severity.to_owned(), text(&finding["message"]), listed(&finding["references"]), listed(&finding["components"])]
            })
            .collect();
        let mut summary = problem_count(rows.len());
        if let Some(unknown @ 1..) = report["unknown"][Rule::PackageMismatch.id()].as_u64() {
            let parts = if unknown == 1 { "part has" } else { "parts have" };
            summary += &format!(" · {unknown} {parts} no footprint on the board to compare");
        }
        Ok((["Severity", PROBLEM_HEADER, "References"].map(str::to_owned).to_vec(), rows, summary))
    }

    /// The engine parameters of the shown table: the build, null for Base, with the row mode, or
    /// with the earlier build or file it is compared with. None while no file is chosen.
    fn params(&self) -> Option<Value> {
        let variant = (!self.build.is_empty()).then_some(&self.build);
        Some(match self.compare.as_str() {
            COMPARE_NONE => json!({"grouped": self.rows == "grouped", "variant": variant}),
            COMPARE_BASE => json!({"variant": variant}),
            COMPARE_FILE => json!({"variant": variant, "before_bom": &*self.earlier.as_ref()?.text}),
            other => json!({"variant": variant, "before_variant": other}),
        })
    }

    /// Problems or changes since the chosen build or file. A comparison is
    /// kept until the project or a choice changes, because a saved file is read again for each.
    fn report(&mut self, session: &mut pcbcraft_engine::Session) -> Shown {
        if self.checking() {
            return self.problems(session);
        }
        let (project, revision) = (opened(session), session.revision());
        let file = self.earlier.as_ref().filter(|_| self.compare == COMPARE_FILE).map(|earlier| earlier.text.clone());
        if self.compare == COMPARE_FILE && file.is_none() {
            return Err(NO_FILE.into());
        }
        if let Some(last) = &self.compared
            && (last.project, last.revision, &last.build, &last.compare) == (project, revision, &self.build, &self.compare)
            && match (&last.file, &file) {
                (Some(last), Some(file)) => Arc::ptr_eq(last, file),
                (last, file) => last.is_none() && file.is_none(),
            }
        {
            return last.shown.clone();
        }
        // Only now, because the parameters hold a copy of the whole file.
        let Some(params) = self.params() else { return Err(NO_FILE.into()) };
        let shown = session.compare_bom(&params).map_err(|error| error.to_string()).map(|comparison| {
            let (header, rows) = without_empty_columns(comparison.table());
            let summary = match rows.len() {
                0 => "No differences".to_owned(),
                1 => "1 difference".to_owned(),
                count => format!("{count} differences"),
            };
            (header, rows, summary)
        });
        self.compared = Some(Compared { project, revision, build: self.build.clone(), compare: self.compare.clone(), file, shown: shown.clone() });
        shown
    }
}

/// The table without the columns that are empty in every row, so that the changes have room. A
/// table without rows keeps all its columns, and the saved file always has them.
fn without_empty_columns((header, rows): (Vec<String>, Vec<Vec<String>>)) -> (Vec<String>, Vec<Vec<String>>) {
    if rows.is_empty() {
        return (header, rows);
    }
    let used: Vec<bool> = (0..header.len()).map(|column| rows.iter().any(|cells| cells.get(column).is_some_and(|cell| !cell.is_empty()))).collect();
    let keep = |cells: Vec<String>| cells.into_iter().zip(&used).filter(|(_, used)| **used).map(|(cell, _)| cell).collect();
    (keep(header), rows.into_iter().map(keep).collect())
}

impl PcbApp {
    /// The board a BOM describes: the active PCB view's board, otherwise the project's board.
    pub(super) fn bom_board(&self) -> Option<BoardTarget> {
        let active = &self.views.active;
        let shown = (active.workspace == Workspace::Board && active.definition.is_none()).then_some(active.board.target).flatten();
        shown.or_else(|| self.session.project()?.board_target())
    }

    /// Whether the BOM table can open: a project is open. No board is needed.
    pub(super) fn bom_export_enabled(&self) -> bool {
        self.session.available(BOM)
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

    /// Open the BOM table with the choices it had when last closed, at first Base, per part, CSV.
    pub(super) fn open_bom(&mut self) {
        if self.bom_export_enabled() {
            self.dialog = Dialog::Bom(Box::new(self.bom_table.clone()));
        }
    }

    /// Whether a file or ZIP can be saved now: no save, export or project action is running.
    fn bom_save_idle(&self) -> bool {
        !self.fabrication_exports.busy() && !self.files.busy() && !self.project_action_pending()
    }

    /// Draw the table and its exports. A variant the engine refuses (one with choices for
    /// deleted parts) shows the refusal instead of rows.
    pub(super) fn bom_dialog(&mut self, ctx: &egui::Context, mut table: Box<Table>) {
        let Some(project) = self.session.snapshot() else { return };
        let mut builds = vec![(String::new(), "Base".to_owned())];
        builds.extend(project.assembly_variants().iter().map(|variant| (variant.id.to_string(), variant.name.clone())));
        if !builds.iter().any(|(id, _)| *id == table.build) {
            table.build.clear();
        }
        let profiles = profile_choices(&project, self.bom_board());
        if !profiles.iter().any(|(id, _)| *id == table.profile) {
            table.profile.clear();
        }
        self.poll_bom_file(&mut table);
        let mut compare_options = vec![(COMPARE_NONE.to_owned(), "Nothing".to_owned())];
        compare_options.extend(
            builds
                .iter()
                .filter(|(id, _)| *id != table.build)
                .map(|(id, name)| (if id.is_empty() { COMPARE_BASE.to_owned() } else { id.clone() }, name.clone())),
        );
        compare_options.push((COMPARE_FILE.to_owned(), "Saved BOM file".to_owned()));
        if !compare_options.iter().any(|(id, _)| *id == table.compare) {
            table.compare = COMPARE_NONE.into();
        }
        let mut view = None;
        let (headers, mut rows, summary) = if table.comparing() || table.checking() {
            match table.report(&mut self.session) {
                Ok((headers, rows, summary)) => (headers, rows, Ok(summary)),
                Err(error) => (Vec::new(), Vec::new(), Err(error)),
            }
        } else {
            match self.session.bom_view(&table.params().unwrap_or_default()) {
                Ok(bom) => {
                    let summary = format!("{} rows · {} parts", bom.totals.row_count, bom.totals.quantity);
                    let headers = bom.columns.clone();
                    view = Some(bom);
                    (headers, Vec::new(), Ok(summary))
                }
                Err(error) => (Vec::new(), Vec::new(), Err(error.to_string())),
            }
        };
        // The BOM itself says when it has problems, so they are seen before it is exported.
        let listing = summary.is_ok() && !table.comparing() && !table.checking();
        let problems = if listing { self.session.check_bom(&table.check_params()).map(|report| report.findings.len()) } else { Ok(0) };
        if table.sorted != headers {
            table.sort = ColumnSort::default();
            table.sorted.clone_from(&headers);
        }
        let (entries, toggle_keys) = if let Some(view) = &view {
            build_entries(view, &table)
        } else {
            table.sort.apply(&mut rows, |cells, column| cells.get(column).map_or("", String::as_str));
            let entries: Vec<TableEntry> = rows
                .iter()
                .enumerate()
                .map(|(index, cells)| TableEntry {
                    key: index.to_string(),
                    cells: cells.iter().take(headers.len()).cloned().collect(),
                    selected: false,
                    branch: None,
                    nested: false,
                })
                .collect();
            (entries, Vec::new())
        };
        let header_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
        let build_options: Vec<(&str, String)> = builds.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
        let profile_options: Vec<(&str, String)> = profiles.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
        let row_options = [("parts", "Per part".to_owned()), ("grouped", "Grouped".to_owned()), (PROBLEMS, "Problems".to_owned())];
        let view_options = [("categories", "By prefix".to_owned()), ("flat", "Flat".to_owned())];
        let level_options = Level::ALL.map(|level| {
            let name = match level {
                Level::Error => "Error",
                Level::Warning => "Warning",
                Level::Off => "Off",
            };
            (level.id(), name.to_owned())
        });
        let compare_refs: Vec<(&str, String)> = compare_options.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
        let format_options: Vec<(&str, String)> = FORMATS.iter().map(|(key, label)| (*key, (*label).to_owned())).collect();
        let (idle, board) = (self.bom_save_idle(), self.bom_board().is_some());
        let (mut export, mut assembly, mut close, mut choose) = (false, false, false, false);
        let choosing = self.bom_file.is_some();
        let mut chosen = None;
        let closing = shell::dialog_width(ctx, "bom", "Bill of materials", 1040., |ui| {
            properties::label_column(ui, ui.available_width() / 3., |ui| {
                properties::named_choice(ui, "Build", "bom_build", &mut table.build, &build_options, crate::dialog_target!("bom", "build"));
                properties::named_choice(ui, "Compare", "bom_compare", &mut table.compare, &compare_refs, crate::dialog_target!("bom", "compare"));
                if table.compare == COMPARE_FILE {
                    ui.horizontal(|ui| {
                        choose = controls::named_button(ui, !choosing, "Choose file", crate::dialog_target!("bom", "compare_file")).clicked();
                        ui.label(table.earlier.as_ref().map_or("No file chosen", |earlier| &earlier.name));
                    });
                    if let Some((_, error)) = &table.choice_error {
                        ui.label(shell::error(error));
                    }
                }
                if !table.comparing() {
                    properties::named_choice(ui, "Rows", "bom_rows", &mut table.rows, &row_options, crate::dialog_target!("bom", "rows"));
                }
                if !table.comparing() && !table.checking() {
                    properties::named_choice(
                        ui,
                        "Categories",
                        "bom_categories",
                        &mut table.view,
                        &view_options,
                        crate::dialog_target!("bom", "categories"),
                    );
                }
                if table.checking() {
                    for (rule, level) in Rule::ALL.into_iter().zip(&mut table.levels) {
                        let (label, handle) = match rule {
                            Rule::MissingNumber => ("No part number", crate::dialog_target!("bom", "missing_number")),
                            Rule::NumberConflict => ("Conflicting data", crate::dialog_target!("bom", "number_conflict")),
                            Rule::PackageMismatch => ("Wrong footprint", crate::dialog_target!("bom", "package_mismatch")),
                            Rule::RequiredField => ("Empty field", crate::dialog_target!("bom", "required_field")),
                        };
                        properties::named_choice(ui, label, ("bom_level", rule.id()), level, &level_options, handle);
                    }
                    properties::named_text(ui, "Required fields", &mut table.required, crate::dialog_target!("bom", "required"));
                }
                match &summary {
                    Ok(summary) => {
                        ui.horizontal(|ui| {
                            ui.label(summary);
                            match &problems {
                                Ok(0) => {}
                                Ok(count) => {
                                    ui.label(shell::dim(problem_count(*count)));
                                }
                                Err(error) => {
                                    ui.label(shell::error(error.to_string()));
                                }
                            }
                        });
                    }
                    Err(error) if table.compare == COMPARE_FILE && table.earlier.is_none() => {
                        ui.label(shell::dim(error));
                    }
                    Err(error) => {
                        ui.label(shell::error(error));
                    }
                }
                let (empty, height) = match (table.comparing(), table.checking()) {
                    (true, _) => ("No differences", 360.),
                    (false, true) => ("No problems", 240.),
                    (false, false) => ("No parts", 360.),
                };
                let checking = table.checking();
                // A problem is a sentence; the other cells of the list are short.
                let columns: Vec<_> =
                    header_refs.iter().map(|header| (*header, if checking && *header == PROBLEM_HEADER { 6. } else { 1. })).collect();
                let clicked = tables::weighted_sortable_table(ui, "bom_table", &columns, &mut table.sort, &entries, empty, height);
                if checking {
                    chosen = clicked;
                } else if let Some(Some(category)) = clicked.and_then(|index| toggle_keys.get(index))
                    && !table.collapsed.remove(category)
                {
                    table.collapsed.insert(category.clone());
                }
                if let Some(view) = &view
                    && !view.totals.fields.is_empty()
                {
                    ui.label(totals_summary(&view.totals.fields));
                }
                properties::named_choice(ui, "Format", "bom_format", &mut table.format, &format_options, crate::dialog_target!("bom", "format"));
                if board {
                    properties::named_choice(
                        ui,
                        "Profile",
                        "bom_profile",
                        &mut table.profile,
                        &profile_options,
                        crate::dialog_target!("bom", "profile"),
                    );
                }
                ui.horizontal(|ui| {
                    export = controls::named_button(
                        ui,
                        idle && summary.is_ok() && !table.checking(),
                        "Export file",
                        crate::dialog_target!("bom", "export"),
                    )
                    .clicked();
                    assembly = controls::named_button(ui, idle && board, "Export assembly ZIP", crate::dialog_target!("bom", "assembly")).clicked();
                });
                close = controls::named_button(ui, true, "Close", crate::dialog_target!("bom", "close")).clicked();
            });
        });
        if choose {
            table.choice_error = self.start_bom_file_choice(ctx).err().map(|error| (opened(&self.session), error));
        }
        if export {
            self.message = self.start_bom_file(ctx, &table).err();
        }
        if assembly {
            self.message = self.start_bom_export(ctx, &table.build, &table.profile).err();
        }
        let parts = chosen.and_then(|row| rows.get(row)?.get(headers.len()));
        if let Some(parts) = parts
            && self.show_components(ctx, &project, parts)
        {
            self.bom_table = *table;
        } else if close || closing {
            self.bom_table = *table;
        } else {
            self.dialog = Dialog::Bom(table);
        }
    }

    /// Select the parts with these comma-separated component IDs in the schematic, on the first sheet
    /// that has one of them, and bring the first into view. Returns false when no sheet can be shown.
    fn show_components(&mut self, ctx: &egui::Context, project: &Project, components: &str) -> bool {
        let wanted: BTreeSet<&str> = components.split(',').collect();
        let found = project.sheets().find_map(|sheet| {
            let shown = project.for_sheet(sheet.target)?;
            let symbols: Vec<_> = shown.symbols().iter().filter(|symbol| wanted.contains(symbol.component_id().as_str())).collect();
            let at = symbols.first()?.position;
            Some((sheet.target, symbols.iter().map(|symbol| symbol.id()).collect::<Vec<_>>(), at))
        });
        let Some((sheet, symbols, at)) = found else { return false };
        let Some(id) = self.views.open_document(self.views.active.id(), DocumentTarget::Sheet(sheet), &self.session) else { return false };
        let Some(view) = self.views.view_mut(id) else { return false };
        // Delete and drags act on the selected wire segment first, so it goes with the old selection.
        view.schematic.selected_leg = None;
        view.schematic.whole_wire_drag = false;
        view.schematic.filter_hint = None;
        view.schematic.selection = Selection::default();
        view.schematic.selection.symbols.extend(symbols);
        view.camera.request_center(at);
        if let Some(host) = self.views.owner(id) {
            ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
        }
        true
    }

    /// Ask for a BOM file saved earlier and read it without holding up the editor. The browser has
    /// no file to ask for and says so.
    fn start_bom_file_choice(&mut self, ctx: &egui::Context) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            Err("Comparing with a saved file needs the desktop app.".into())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (send, result) = mpsc::sync_channel(1);
            let picker = crate::native_picker::NativePicker::start(ctx);
            let started = std::thread::Builder::new().name("bom-file".into()).spawn(move || {
                let _ = send.send(pick_bom_file());
                drop(picker);
            });
            started.map_err(|error| format!("Could not open the file chooser: {error}"))?;
            self.bom_file = Some(FileJob { project: opened(&self.session), result });
            Ok(())
        }
    }

    /// Take a finished file choice into `table`, and drop a file chosen for another project along
    /// with any answer, also a failure, of a chooser opened for it.
    fn poll_bom_file(&mut self, table: &mut Table) {
        let project = opened(&self.session);
        table.earlier.take_if(|earlier| earlier.project != project);
        table.choice_error.take_if(|(failed, _)| *failed != project);
        let Some(job) = &self.bom_file else { return };
        let picked = match job.result.try_recv() {
            Ok(picked) => picked,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The file chooser stopped before reporting its result.".into()),
        };
        let current = job.project == project;
        self.bom_file = None;
        match picked {
            _ if !current => {}
            Ok(Some((name, text))) => {
                table.earlier = Some(Earlier { name, text: text.into(), project });
                table.choice_error = None;
            }
            Ok(None) => {}
            Err(error) => table.choice_error = Some((project, error)),
        }
    }

    /// Capture the shown table in the chosen format and start its save.
    fn start_bom_file(&mut self, ctx: &egui::Context, table: &Table) -> Result<(), String> {
        let mut params = table.params().ok_or("Choose the BOM file to compare with.")?;
        params["format"] = json!(table.format);
        let file = if table.comparing() { self.session.export_bom_changes(&params) } else { self.session.export_bom(&params) };
        let file = file.map_err(|error| error.to_string())?;
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start_file(ctx, board_outputs::Kind::Bom, file.name, file.bytes, directory)
    }

    /// Capture the BOM and placement ZIP of Base (an empty `build`) or a variant and start its
    /// save, or return why the board cannot be exported. A nonempty `profile` names the adopted
    /// assembly profile whose corrections the placement file applies; empty writes generic rows.
    fn start_bom_export(&mut self, ctx: &egui::Context, build: &str, profile: &str) -> Result<(), String> {
        let board = self.bom_board().ok_or("Create a board before exporting the placement file.")?;
        let project = self.session.project().ok_or("Open a project first.")?;
        let variant = if build.is_empty() {
            None
        } else {
            Some(project.assembly_variants().iter().find(|variant| variant.id.to_string() == build).ok_or("The selected build no longer exists.")?)
        };
        let name = archive_name(project, variant);
        let mut params = json!({"board": board.board, "variant": variant.map(|variant| variant.id)});
        if !profile.is_empty() {
            params["assembly_profile"] = json!(profile);
        }
        let archive = self.session.export_assembly_archive(&params).map_err(|error| error.to_string())?;
        let source = board_outputs::Source { board, opening: self.session.history_root_revision(), kind: board_outputs::Kind::Assembly };
        let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
        self.file_notice = None;
        self.fabrication_exports.start(ctx, source, name, archive, directory, false)
    }
}

/// The comma-separated names in `text` without blank ones. A name in double quotes may contain
/// commas, and two double quotes in it are one.
fn split_names(text: &str) -> Vec<String> {
    let mut names = vec![String::new()];
    let mut quoted = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let name = names.last_mut().filter(|_| character != ',' || quoted);
        match (name, character) {
            (None, _) => names.push(String::new()),
            (Some(name), '"') if quoted && characters.next_if_eq(&'"').is_some() => name.push('"'),
            (Some(name), '"') if quoted || name.trim().is_empty() => quoted = !quoted,
            (Some(name), _) => name.push(character),
        }
    }
    names.iter().map(|name| name.trim().to_owned()).filter(|name| !name.is_empty()).collect()
}

/// The number of problems in words.
fn problem_count(count: usize) -> String {
    match count {
        0 => "No problems".to_owned(),
        1 => "1 problem".to_owned(),
        count => format!("{count} problems"),
    }
}

/// The desktop file chooser for a saved BOM.
#[cfg(not(target_arch = "wasm32"))]
fn pick_bom_file() -> Picked {
    let Some(path) = rfd::FileDialog::new().set_title("Compare with BOM").add_filter("BOM (CSV, TSV)", &["csv", "tsv"]).pick_file() else {
        return Ok(None);
    };
    read_bom_file(&path).map(Some)
}

/// The name and text of a regular UTF-8 file no longer than a comparison reads.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn read_bom_file(path: &std::path::Path) -> Result<(String, String), String> {
    if !std::fs::metadata(path).map_err(|error| error.to_string())?.is_file() {
        return Err("Choose a CSV or TSV file.".into());
    }
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_TEXT_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(format!("A BOM file is at most {} MiB.", MAX_TEXT_BYTES >> 20));
    }
    let text = String::from_utf8(bytes).map_err(|_| "The BOM file isn't UTF-8 text. Export it again as CSV (UTF-8).".to_owned())?;
    Ok((path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned()), text))
}

/// The placement profile choices: generic rows (an empty ID), then each assembly profile the
/// board adopts, labelled with its name and adopted revision. No board offers only generic rows.
fn profile_choices(project: &Project, board: Option<BoardTarget>) -> Vec<(String, String)> {
    let mut choices = vec![(String::new(), "None (generic rows)".to_owned())];
    let Some(view) = board.and_then(|board| project.board_view(board)) else { return choices };
    for adoption in view.assembly_profiles() {
        if let Some(profile) = project.assembly_profiles().get(adoption) {
            choices.push((adoption.profile.to_string(), format!("{} (revision {})", profile.content.name, adoption.revision)));
        }
    }
    choices
}

/// Stable key for a category header row, distinct for prefix categories and the catch-all.
fn category_key(category: &BomCategory) -> String {
    format!("category:{}:{}", if category.catch_all { "other" } else { "prefix" }, category.category)
}

/// Label for a category header row: the category name and its row count.
fn category_label(category: &BomCategory) -> String {
    let unit = if category.row_count == 1 { "row" } else { "rows" };
    format!("{} ({} {unit})", category.category, category.row_count)
}

/// Build the table entries and optional category toggle key per display row.
fn build_entries(view: &BomView, table: &Table) -> (Vec<TableEntry>, Vec<Option<String>>) {
    if table.view == "flat" {
        let mut rows: Vec<(usize, &[String])> = view.rows.iter().enumerate().map(|(index, cells)| (index, cells.as_slice())).collect();
        table.sort.apply(&mut rows, |(_, cells), column| cells.get(column).map_or("", String::as_str));
        let entries = rows
            .into_iter()
            .map(|(index, cells)| TableEntry { key: format!("row:{index}"), cells: cells.to_vec(), selected: false, branch: None, nested: false })
            .collect::<Vec<_>>();
        let toggles = vec![None; entries.len()];
        return (entries, toggles);
    }

    let mut entries = Vec::new();
    let mut toggles = Vec::new();
    for category in &view.categories {
        let key = category_key(category);
        let expanded = !table.collapsed.contains(&key);
        let mut cells = vec![String::new(); view.columns.len()];
        if let Some(first) = cells.first_mut() {
            *first = category_label(category);
        }
        for (column, header) in view.columns.iter().enumerate() {
            if let Some(subtotal) = category.subtotals.get(header) {
                cells[column] = subtotal.value.clone();
            }
        }
        if cells.len() > 1
            && let Some(last) = cells.last_mut()
        {
            *last = category.quantity.to_string();
        }
        entries.push(TableEntry { key: key.clone(), cells, selected: false, branch: Some(expanded), nested: false });
        toggles.push(Some(key));
        if expanded {
            let mut rows: Vec<(usize, &[String])> = category.rows.iter().map(|&index| (index, view.rows[index].as_slice())).collect();
            table.sort.apply(&mut rows, |(_, cells), column| cells.get(column).map_or("", String::as_str));
            for (index, cells) in rows {
                entries.push(TableEntry { key: format!("row:{index}"), cells: cells.to_vec(), selected: false, branch: None, nested: true });
                toggles.push(None);
            }
        }
    }
    if !view.rows.is_empty() && !view.totals.fields.is_empty() {
        let mut cells = vec![String::new(); view.columns.len()];
        if let Some(first) = cells.first_mut() {
            *first = "Total".into();
        }
        for (column, header) in view.columns.iter().enumerate() {
            if let Some(total) = view.totals.fields.get(header) {
                cells[column] = total.value.clone();
            }
        }
        if cells.len() > 1
            && let Some(last) = cells.last_mut()
        {
            *last = view.totals.quantity.to_string();
        }
        entries.push(TableEntry { key: "bom:total".into(), cells, selected: false, branch: None, nested: false });
        toggles.push(None);
    }
    (entries, toggles)
}

/// Summary below either BOM layout when at least one custom field is numeric.
fn totals_summary(fields: &BTreeMap<String, FieldTotal>) -> String {
    let parts: Vec<String> =
        fields
            .iter()
            .map(|(header, total)| {
                if total.missing > 0 {
                    format!("{header}: {} ({} missing)", total.value, total.missing)
                } else {
                    format!("{header}: {}", total.value)
                }
            })
            .collect();
    format!("Totals · {}", parts.join(" · "))
}
