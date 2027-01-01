//! Symbol Editor dialog for loading, mapping, validating and previewing a CSV/TSV pin table.
//!
//! Staging a valid preview stores an immutable [`ImportPlan`] (with its source text and base
//! revision) on the active symbol document without creating pins or altering document/project
//! history; the plan stays in memory and is not saved. When the table is valid, the dialog also
//! previews the pin-level re-import difference against the open symbol. "Generate symbol" stages
//! the plan and then replaces the symbol's units with the units laid out from it, as one undoable
//! edit.

use super::*;
use pcbcraft_chrome::{
    Tokens, controls,
    library_workspace::{self, TableEntry},
    shell,
};
use pcbcraft_engine::{
    authoring::pin_table::{
        self, ColumnMapping, ColumnRole, Delimiter, ImportPlan, MAX_BYTES, NumberMapping, PinChange, PinChangeKind, PinFieldChange, PinSide,
        PinState, Preview, PreviewRow, SymbolDiff,
        bsdl::{Bsdl, BsdlPin, BsdlPreview, PackagePreview, PackageStatus},
    },
    library::{
        parts::Reference,
        sources::{self, Catalog},
    },
};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc;
use std::sync::{
    Arc,
    mpsc::{Receiver, TryRecvError},
};

/// Number of preview rows displayed per table page to keep large 256+ pin tables responsive.
const ROWS_PER_PAGE: usize = 25;
/// Maximum re-import diff rows displayed inline in the dialog before summarizing remaining changes.
const DIFF_PREVIEW_LIMIT: usize = 12;
/// Maximum BSDL findings displayed inline per package before summarizing the remainder.
const BSDL_FINDING_PREVIEW_LIMIT: usize = 8;
/// Number of BSDL package terminal-to-pad assignments displayed per page when expanded.
const BSDL_MAP_ROWS_PER_PAGE: usize = 10;
/// Width of each BSDL package footprint dropdown.
const BSDL_FOOTPRINT_WIDTH: f32 = 340.0;
/// Dialog width in logical points, giving all seven preview columns room without horizontal cramping.
const DIALOG_WIDTH: f32 = 880.0;
/// Height of the example table shown while the source field is empty.
const EXAMPLE_HEIGHT: f32 = 132.0;
/// Width of the Delimiter label and its dropdown.
const DELIMITER_WIDTH: f32 = 260.0;
/// Stable widget ID for the pin-table source text editor so keyboard focus and Escape handling stay exact.
const SOURCE_TEXT_ID: &str = "pin_table_source_text";

/// Inline Discard / Keep editing confirmation shown when the header close button, Escape or a
/// backdrop click would otherwise drop unsaved pin-table edits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DiscardPrompt {
    #[default]
    Hidden,
    /// Requested this frame: the next render focuses "Keep editing" and scrolls the prompt into view.
    Opening,
    Shown,
}

/// Validated pin-table plan and source state retained on an open symbol document after staging.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StagedPinTable {
    pub(super) plan: ImportPlan,
    pub(super) raw_text: String,
    pub(super) delimiter: Delimiter,
    pub(super) has_header: bool,
    pub(super) mapping: ColumnMapping,
    pub(super) manual_mapping: bool,
}

#[derive(Debug)]
struct LoadedFile {
    name: String,
    text: String,
    bsdl: Option<Arc<Bsdl>>,
}

/// Parsed BSDL entity, per-package footprint selections and latest engine preview.
/// Cleared whenever the source text, delimiter, header or column mapping diverges from the loaded
/// BSDL table so stale pin-to-pad maps are never shown.
#[derive(Debug)]
struct BsdlState {
    parsed: Arc<Bsdl>,
    /// Exact TSV text generated from `parsed`; any edit invalidates this state.
    source_text: String,
    /// Selected exact loaded footprint per declared package name; absent packages stay unmapped.
    footprints: BTreeMap<String, Reference>,
    /// Latest read-only preview computed by [`Bsdl::preview`].
    preview: BsdlPreview,
    /// Library catalog generation when `preview` was computed.
    catalog_generation: u64,
    /// Unavailable-footprint or preview error, if any.
    error: Option<String>,
    /// Packages whose full terminal-to-pad assignment table is expanded.
    expanded_packages: std::collections::BTreeSet<String>,
    /// Current 0-based page index for each expanded package's assignment table.
    package_pages: BTreeMap<String, usize>,
}

impl BsdlState {
    fn new(parsed: Arc<Bsdl>, source_text: String, libraries: &Catalog) -> Result<Self, String> {
        let preview = parsed.preview(&BTreeMap::new())?;
        Ok(Self {
            parsed,
            source_text,
            footprints: BTreeMap::new(),
            preview,
            catalog_generation: libraries.generation(),
            error: None,
            expanded_packages: std::collections::BTreeSet::new(),
            package_pages: BTreeMap::new(),
        })
    }

    fn recompute(&mut self, libraries: &Catalog) {
        let mut resolved = BTreeMap::new();
        let mut errors = Vec::new();
        for (package, reference) in &self.footprints {
            match libraries.footprint(&reference.library, &reference.id, reference.revision) {
                Some(footprint) => {
                    resolved.insert(package.clone(), footprint);
                }
                None => {
                    errors.push(format!(
                        "Unavailable Footprint {}/{} revision {} for pin map {package}.",
                        reference.library, reference.id, reference.revision,
                    ));
                }
            }
        }
        match self.parsed.preview(&resolved) {
            Ok(preview) => {
                self.preview = preview;
                self.error = if errors.is_empty() { None } else { Some(errors.join(" ")) };
            }
            Err(error) => {
                errors.push(error);
                self.error = Some(errors.join(" "));
            }
        }
        self.catalog_generation = libraries.generation();
    }
}

/// Source text and explicit column mapping captured when a file load starts. A finished load is
/// applied only while the draft still matches it, so edits made during a slow load are kept.
#[derive(Debug, PartialEq, Eq)]
struct LoadBase {
    raw_text: String,
    manual_mapping: Option<ColumnMapping>,
}

/// Dialog-owned state for the pin-table preview; never touches symbol history.
#[derive(Debug)]
pub(crate) struct Draft {
    pub(super) document: u64,
    revision: u64,
    symbol: Arc<Item>,
    raw_text: String,
    source_name: Option<String>,
    bsdl: Option<BsdlState>,
    delimiter: Delimiter,
    has_header: bool,
    mapping: ColumnMapping,
    manual_mapping: bool,
    preview: Preview,
    /// Why the valid preview cannot become symbol units (a side over its capacity), computed with
    /// the preview rather than every frame.
    generation_error: Option<String>,
    /// Re-import difference against `symbol`, computed with the preview rather than every frame.
    diff: Option<SymbolDiff>,
    findings_only: bool,
    page: usize,
    file_job: Option<Receiver<Result<Option<LoadedFile>, String>>>,
    /// Draft text and mapping when the pending `file_job` started; `None` when no base was taken.
    load_base: Option<LoadBase>,
    io_error: Option<String>,
    confirm_error: Option<String>,
    revision_stale: bool,
    discard_prompt: DiscardPrompt,
    /// Size of the dialog body last frame, to re-centre the modal after the body changes size.
    body_size: egui::Vec2,
}

impl Draft {
    /// The control that closes the dialog without staging, which `editor.inspect` reports as
    /// its dismiss: `pin_table:<document>:cancel`, or `pin_table:<document>:discard` while the
    /// discard question replaces the footer. Both are disabled while a file loads.
    pub(crate) fn dismiss_target(&self) -> String {
        let action = if self.discard_prompt == DiscardPrompt::Hidden { "cancel" } else { "discard" };
        format!("pin_table:{}:{action}", self.document)
    }

    /// Start a pin-table preview draft bound to one open symbol document revision, restoring any
    /// previously staged source text and mapping so staging stays visible and editable.
    pub(super) fn new(document: u64, revision: u64, symbol: Arc<Item>, staged: Option<&StagedPinTable>) -> Self {
        let (raw_text, delimiter, has_header, manual_mapping, mapping_override) = match staged {
            Some(prev) => {
                (prev.raw_text.clone(), prev.delimiter, prev.has_header, prev.manual_mapping, prev.manual_mapping.then(|| prev.mapping.clone()))
            }
            None => (String::new(), Delimiter::Auto, true, false, None),
        };
        let preview = pin_table::preview(&raw_text, delimiter, has_header, mapping_override);
        let mapping = preview.mapping.clone();
        let generation_error = preview.generation_error();
        let diff = preview.diff_against(&symbol).ok().flatten();
        Self {
            document,
            revision,
            symbol,
            raw_text,
            source_name: None,
            bsdl: None,
            delimiter,
            has_header,
            mapping,
            manual_mapping,
            preview,
            generation_error,
            diff,
            findings_only: false,
            page: 0,
            file_job: None,
            load_base: None,
            io_error: None,
            confirm_error: None,
            revision_stale: false,
            discard_prompt: DiscardPrompt::Hidden,
            body_size: egui::Vec2::ZERO,
        }
    }

    /// True when closing now would lose work: non-empty text that was never staged, or any change
    /// to the source text, delimiter, header flag or column mapping of the staged plan.
    fn has_unsaved_edits(&self, staged: Option<&StagedPinTable>) -> bool {
        match staged {
            Some(staged) => {
                staged.raw_text != self.raw_text
                    || staged.delimiter != self.delimiter
                    || staged.has_header != self.has_header
                    || staged.mapping != self.mapping
                    || staged.manual_mapping != self.manual_mapping
            }
            None => !self.raw_text.trim().is_empty(),
        }
    }

    /// Re-run pure engine parsing and validation after any text, delimiter, header or mapping edit.
    fn recompute(&mut self) {
        if self
            .bsdl
            .as_ref()
            .is_some_and(|bsdl| bsdl.source_text != self.raw_text || self.delimiter != Delimiter::Tab || !self.has_header || self.manual_mapping)
        {
            self.bsdl = None;
        }
        let override_map = self.manual_mapping.then(|| self.mapping.clone());
        self.preview = pin_table::preview(&self.raw_text, self.delimiter, self.has_header, override_map);
        self.mapping = self.preview.mapping.clone();
        self.generation_error = self.preview.generation_error();
        self.diff = self.preview.diff_against(&self.symbol).ok().flatten();
        if self.preview.rows_with_findings_count() == 0 {
            self.findings_only = false;
        }
        let filtered_len = self.visible_row_count();
        let pages = filtered_len.div_ceil(ROWS_PER_PAGE).max(1);
        self.page = self.page.min(pages.saturating_sub(1));
        self.confirm_error = None;
        self.revision_stale = false;
        // Any edit answers a pending discard question with "keep editing".
        self.discard_prompt = DiscardPrompt::Hidden;
    }

    /// Count rows matching the active All / Findings-only filter.
    fn visible_row_count(&self) -> usize {
        if self.findings_only { self.preview.rows_with_findings_count() } else { self.preview.rows.len() }
    }

    /// The parts of the draft a finished file load replaces: source text and any manual mapping.
    fn current_load_base(&self) -> LoadBase {
        LoadBase { raw_text: self.raw_text.clone(), manual_mapping: self.manual_mapping.then(|| self.mapping.clone()) }
    }

    /// Track a started background file load, remembering the draft it will replace.
    #[cfg(not(target_arch = "wasm32"))]
    fn begin_file_job(&mut self, receiver: Receiver<Result<Option<LoadedFile>, String>>) {
        self.file_job = Some(receiver);
        self.load_base = Some(self.current_load_base());
        self.io_error = None;
        self.discard_prompt = DiscardPrompt::Hidden;
    }

    /// Poll a pending background file picker without blocking the UI thread.
    fn poll_file_job(&mut self, libraries: &Catalog) {
        let Some(receiver) = self.file_job.as_ref() else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Pin-table file loader stopped before reporting its result.".into()),
        };
        self.file_job = None;
        let edited_while_loading = self.load_base.take().is_some_and(|base| base != self.current_load_base());
        match result {
            Ok(Some(loaded)) if edited_while_loading => {
                self.io_error = Some(format!(
                    "{} was not loaded because the pin table text or column mapping changed while it was loading. Load it again to replace your edits.",
                    loaded.name
                ));
            }
            Ok(Some(loaded)) => {
                let bsdl = match loaded.bsdl {
                    Some(parsed) => match BsdlState::new(parsed, loaded.text.clone(), libraries) {
                        Ok(state) => Some(state),
                        Err(error) => {
                            self.io_error = Some(format!("{} could not be previewed as BSDL: {error}", loaded.name));
                            return;
                        }
                    },
                    None => None,
                };
                if bsdl.is_some() {
                    // The BSDL reader already wrote a tab-separated table with a header row.
                    self.delimiter = Delimiter::Tab;
                    self.has_header = true;
                }
                self.bsdl = bsdl;
                self.raw_text = loaded.text;
                self.source_name = Some(loaded.name);
                self.manual_mapping = false;
                self.io_error = None;
                self.page = 0;
                self.recompute();
            }
            Ok(None) => {}
            Err(error) => self.io_error = Some(error),
        }
    }

    /// Launch a background native file picker for `.csv`, `.tsv`, `.txt`, `.bsd` or `.bsdl` files.
    fn start_file_load(&mut self, ctx: &Context) {
        if self.file_job.is_some() {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            self.io_error = Some("File loading is unavailable in the browser; paste CSV or TSV text below.".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (send, receive) = mpsc::sync_channel(1);
            let picker = crate::native_picker::NativePicker::start(ctx);
            match std::thread::Builder::new().name("pin-table-file".into()).spawn(move || {
                let outcome = pick_pin_table_file();
                let _ = send.send(outcome);
                drop(picker);
            }) {
                Ok(_) => self.begin_file_job(receive),
                Err(error) => self.io_error = Some(format!("Could not start file loader: {error}")),
            }
        }
    }
}

/// Whether a loaded file name is a BSDL file (`.bsd` or `.bsdl`, any case).
fn is_bsdl_name(name: &str) -> bool {
    std::path::Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("bsd") || extension.eq_ignore_ascii_case("bsdl"))
}

/// Convert raw UTF-8 text from a selected file into a [`LoadedFile`]. BSDL files retain their
/// parsed entity and package pin maps alongside the generated tab-separated pin table.
#[cfg(not(target_arch = "wasm32"))]
fn load_pin_table_text(name: String, text: String) -> Result<LoadedFile, String> {
    if is_bsdl_name(&name) {
        let parsed = Arc::new(pin_table::bsdl::parse(&text).map_err(|error| format!("{name} could not be read as BSDL: {error}"))?);
        let text = parsed.pin_table_text();
        Ok(LoadedFile { name, text, bsdl: Some(parsed) })
    } else {
        Ok(LoadedFile { name, text, bsdl: None })
    }
}

/// Read a bounded regular UTF-8 CSV/TSV file chosen from the native file dialog. A BSDL file
/// (`.bsd`/`.bsdl`, up to 1 MiB) is parsed by the engine's BSDL reader so both its typed pin
/// table and its package pin-to-pad maps stay available for review and footprint mapping.
#[cfg(not(target_arch = "wasm32"))]
fn pick_pin_table_file() -> Result<Option<LoadedFile>, String> {
    use std::io::Read;
    let Some(path) = rfd::FileDialog::new()
        .set_title("Load pin table")
        .add_filter("Pin tables (CSV, TSV, TXT, BSDL)", &["csv", "tsv", "txt", "bsd", "bsdl"])
        .pick_file()
    else {
        return Ok(None);
    };
    if !std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?.file_type().is_file() {
        return Err("Choose a regular CSV or TSV file.".into());
    }
    let mut file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Choose a regular CSV or TSV file.".into());
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("pin-table").to_owned();
    let bsdl = is_bsdl_name(&name);
    let limit = if bsdl { pin_table::bsdl::MAX_BYTES } else { MAX_BYTES };
    let mut bytes = Vec::new();
    file.by_ref().take(limit as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err(if bsdl {
            format!("Selected file exceeds the {} MiB BSDL limit.", limit / (1 << 20))
        } else {
            format!("Selected file exceeds the {} KiB pin-table limit.", MAX_BYTES / 1024)
        });
    }
    let text = String::from_utf8(bytes).map_err(|_| "Pin table file must be valid UTF-8 text.".to_owned())?;
    load_pin_table_text(name, text).map(Some)
}

/// One exact loaded footprint revision offered for mapping a BSDL package.
struct FootprintOption {
    reference: Reference,
    label: String,
}

/// List all exact available loaded footprint revisions in deterministic catalog order.
fn loaded_footprint_options(libraries: &Catalog) -> Vec<FootprintOption> {
    libraries
        .search_revisions("", Some(sources::Kind::Footprint))
        .into_iter()
        .filter_map(|(_, item)| {
            let pad_count = item.footprint()?.pads.len();
            let reference = Reference { library: item.key.library.clone(), id: item.key.id.clone(), revision: item.key.revision };
            let label =
                format!("{}/{} rev {} ({} {})", reference.library, reference.id, reference.revision, pad_count, plural(pad_count, "pad", "pads"),);
            Some(FootprintOption { reference, label })
        })
        .collect()
}

/// Format a package terminal's pad list: a single pad directly, or a parenthesized comma list for
/// a scalar port mapped to multiple pads.
fn format_bsdl_pads(pads: &[String]) -> String {
    if pads.len() == 1 { pads[0].clone() } else { format!("({})", pads.join(", ")) }
}

/// Summarize one BSDL package's port-to-pad assignments in pin declaration order so distinct
/// package maps (including reversed pad assignments on identical ports) stay visibly distinct.
fn bsdl_pad_map_summary(pins: &[BsdlPin], package: &PackagePreview) -> String {
    let format_entry = |pin: &BsdlPin| -> Option<String> {
        let pads = format_bsdl_pads(package.mapping.get(&pin.number)?);
        Some(format!("{}→{pads}", pin.name))
    };
    let head: Vec<String> = pins.iter().filter_map(format_entry).take(5).collect();
    if head.is_empty() {
        "No pad assignments.".to_owned()
    } else if package.mapped_terminal_count <= 5 && head.len() <= 5 {
        format!("Pad map: {}", head.join(", "))
    } else {
        let tail = pins.iter().rev().find_map(format_entry).unwrap_or_default();
        format!("Pad map: {}, …, {} ({} assigned)", head[..4].join(", "), tail, package.mapped_terminal_count)
    }
}

/// Collect every terminal-to-pad assignment in `package.mapping`, ordered by declared pin position
/// (with any remaining mapped terminals appended in key order), returning `(terminal, pin_name,
/// assignment_pads, plain_pads)`.
fn bsdl_package_assignments(pins: &[BsdlPin], package: &PackagePreview) -> Vec<(String, String, String, String)> {
    let mut rows = Vec::with_capacity(package.mapping.len());
    let mut seen = std::collections::BTreeSet::new();
    for pin in pins {
        if let Some(pads) = package.mapping.get(&pin.number) {
            seen.insert(pin.number.as_str());
            rows.push((pin.number.clone(), pin.name.clone(), format_bsdl_pads(pads), pads.join(", ")));
        }
    }
    for (terminal, pads) in &package.mapping {
        if !seen.contains(terminal.as_str()) {
            rows.push((terminal.clone(), "—".to_owned(), format_bsdl_pads(pads), pads.join(", ")));
        }
    }
    rows
}

/// Build one page of table entries for an expanded BSDL package map. Assignment occupies column 0
/// (the widest flex column) so each row unambiguously pairs pin name, terminal and pads.
fn bsdl_package_table_entries(package_name: &str, rows: &[(String, String, String, String)], page: usize) -> Vec<TableEntry> {
    rows.iter()
        .skip(page.saturating_mul(BSDL_MAP_ROWS_PER_PAGE))
        .take(BSDL_MAP_ROWS_PER_PAGE)
        .map(|(terminal, pin_name, formatted_pads, plain_pads)| TableEntry {
            key: format!("bsdl-{package_name}-{terminal}"),
            selected: false,
            branch: None,
            nested: false,
            cells: vec![format!("{pin_name} (#{terminal}) → {formatted_pads}"), terminal.clone(), pin_name.clone(), plain_pads.clone()],
        })
        .collect()
}

/// The example rows shown while the source field is empty: one power pin and one I/O pin.
fn example_rows() -> Vec<TableEntry> {
    [["1", "VCC", "power_in", "main", "top"], ["2", "SDA/GPIO2", "I/O", "main", "left"]]
        .into_iter()
        .map(|cells| TableEntry { key: cells[0].to_owned(), cells: cells.map(str::to_owned).to_vec(), selected: false, branch: None, nested: false })
        .collect()
}

/// Choose singular or plural noun form for a count.
fn plural<'a>(count: usize, singular: &'a str, plural: &'a str) -> &'a str {
    if count == 1 { singular } else { plural }
}

/// Format a nanometre span as millimetres with one decimal place for unit body size previews.
fn format_mm(nm: i64) -> String {
    format!("{:.1} mm", nm as f64 / 1_000_000.0)
}

/// Describe a column option in the mapping dropdowns using its 1-based column index and header text.
fn column_option_label(headers: &[String], index: usize) -> String {
    match headers.get(index).map(|text| text.trim()).filter(|text| !text.is_empty()) {
        Some(header) => format!("Column {}: {header}", index + 1),
        None => format!("Column {}", index + 1),
    }
}

/// Render one labelled column-mapping dropdown at the given bounded width and return whether the
/// selection changed.
fn column_selector(ui: &mut Ui, role: ColumnRole, preview: &Preview, value: &mut Option<usize>, required: bool, width: f32, scope: &str) -> bool {
    let key = match role {
        ColumnRole::Number => "number",
        ColumnRole::Name => "name",
        ColumnRole::ElectricalType => "electrical_type",
        ColumnRole::Unit => "unit",
        ColumnRole::Side => "side",
    };
    let handle = format!("{scope}:column:{key}");
    let selected_text = match *value {
        Some(index) => column_option_label(&preview.headers, index),
        None if required => "Unmapped (required)".to_owned(),
        None => "Not mapped".to_owned(),
    };
    let mut changed = false;
    let response = controls::Choice::from_label(role.label()).selected_text(selected_text).width(width).show_ui(ui, |ui| {
        let none_label = if required { "Unmapped (required)" } else { "Not mapped" };
        let response = ui.selectable_label(value.is_none(), none_label);
        pcbcraft_chrome::automation::publish(ui, &response, format!("{handle}:unmapped"));
        if response.clicked() && value.is_some() {
            *value = None;
            changed = true;
        }
        for index in 0..preview.column_count {
            let label = column_option_label(&preview.headers, index);
            let response = ui.selectable_label(*value == Some(index), label);
            pcbcraft_chrome::automation::publish(ui, &response, format!("{handle}:{index}"));
            if response.clicked() && *value != Some(index) {
                *value = Some(index);
                changed = true;
            }
        }
    });
    pcbcraft_chrome::automation::publish(ui, &response.response, handle);
    changed
}

/// Collect the rows visible on the current page under the active filter.
fn visible_page_rows(preview: &Preview, findings_only: bool, page: usize) -> Vec<&PreviewRow> {
    preview.rows.iter().filter(|row| !findings_only || !row.is_valid()).skip(page.saturating_mul(ROWS_PER_PAGE)).take(ROWS_PER_PAGE).collect()
}

/// Build one page of preview table entries. Pin name occupies column 0 (the widest flex column)
/// and Status lists each finding's full-phrase label (or "OK") so the cell reads without a tooltip.
fn preview_table_entries(preview: &Preview, page_rows: &[&PreviewRow]) -> Vec<TableEntry> {
    page_rows.iter().map(|row| row_to_table_entry(preview, row)).collect()
}

/// Convert one [`PreviewRow`] into a shared chrome [`TableEntry`] without marking invalid rows
/// as selected (which would announce them as selected to screen readers).
fn row_to_table_entry(preview: &Preview, row: &PreviewRow) -> TableEntry {
    let name = row.name.as_deref().unwrap_or("—");
    let number = row.number.as_deref().unwrap_or(row.raw_number.as_str());
    let etype = match row.electrical_type {
        Some(kind) => pin_table::electrical_type_label(kind).to_owned(),
        None if row.raw_type.is_empty() => "(missing)".to_owned(),
        None => format!("? {}", row.raw_type),
    };
    let side = match row.side {
        Some(PinSide::Left) => PinSide::Left.label().to_owned(),
        Some(PinSide::Right) => PinSide::Right.label().to_owned(),
        Some(PinSide::Top) => PinSide::Top.label().to_owned(),
        Some(PinSide::Bottom) => PinSide::Bottom.label().to_owned(),
        None => format!("? {}", row.raw_side),
    };
    let status = if row.is_valid() {
        "OK".to_owned()
    } else {
        row.finding_indices
            .iter()
            .filter_map(|&idx| preview.findings.get(idx))
            .map(|finding| finding.kind.short_label())
            .collect::<Vec<_>>()
            .join(", ")
    };
    TableEntry {
        key: format!("row-{}", row.row_index),
        selected: false,
        branch: None,
        nested: false,
        cells: vec![name.to_owned(), row.row_index.to_string(), number.to_owned(), etype, row.unit.clone(), side, status],
    }
}

/// Collect ordered distinct existing unit names from `change.existing_objects`, falling back to
/// `fallback` when no primitive references are attached.
fn existing_units_label(change: &PinChange, fallback: &str) -> String {
    let mut units: Vec<&str> = Vec::new();
    for reference in &change.existing_objects {
        if !units.contains(&reference.unit.as_str()) {
            units.push(reference.unit.as_str());
        }
    }
    if units.is_empty() { fallback.to_owned() } else { units.join(", ") }
}

/// Format one pin state as a concise summary for added or removed diff rows.
fn format_pin_state(state: &PinState, unit_label: &str) -> String {
    let name = state.name.as_deref().unwrap_or("—");
    let etype = pin_table::electrical_type_label(state.electrical_type);
    let side = state.side.map_or("unspecified", PinSide::label);
    format!("{name} ({etype}, {unit_label}, {side})")
}

/// Format a human-readable before-and-after description of one re-import pin change.
fn format_pin_change_details(change: &PinChange) -> String {
    match change.kind {
        PinChangeKind::Added => change.after.as_ref().map_or_else(String::new, |after| format_pin_state(after, &after.unit)),
        PinChangeKind::Removed => change.before.as_ref().map_or_else(String::new, |before| {
            let units = existing_units_label(change, &before.unit);
            format_pin_state(before, &units)
        }),
        PinChangeKind::Modified => {
            let Some((before, after)) = change.before.as_ref().zip(change.after.as_ref()) else {
                return String::new();
            };
            change
                .changed_fields
                .iter()
                .map(|field| match field {
                    PinFieldChange::Name => {
                        format!("name: {} → {}", before.name.as_deref().unwrap_or("—"), after.name.as_deref().unwrap_or("—"))
                    }
                    PinFieldChange::ElectricalType => format!(
                        "type: {} → {}",
                        pin_table::electrical_type_label(before.electrical_type),
                        pin_table::electrical_type_label(after.electrical_type),
                    ),
                    PinFieldChange::Alternates => "alternate functions removed".to_owned(),
                    PinFieldChange::Unit => format!("unit: {} → {}", existing_units_label(change, &before.unit), after.unit),
                    PinFieldChange::Side => {
                        format!("side: {} → {}", before.side.map_or("unspecified", PinSide::label), after.side.map_or("unspecified", PinSide::label))
                    }
                })
                .collect::<Vec<_>>()
                .join("; ")
        }
    }
}

/// Build the bounded diff table entries shown in the dialog. Details occupies column 0 (the widest
/// flex column) so before-and-after field changes stay readable without tooltips.
fn diff_table_entries(diff: &SymbolDiff) -> Vec<TableEntry> {
    diff.changes
        .iter()
        .take(DIFF_PREVIEW_LIMIT)
        .map(|change| TableEntry {
            key: format!("diff-{}-{}", change.kind.label(), change.number),
            selected: false,
            branch: None,
            nested: false,
            cells: vec![format_pin_change_details(change), change.number.clone(), change.kind.label().to_owned()],
        })
        .collect()
}

impl PcbApp {
    /// Open the pin-table preview dialog for an open symbol document without changing its revision.
    pub(super) fn begin_library_pin_table(&mut self, document: u64) -> Result<(), String> {
        let doc = self.library_editors.documents.get(&document).ok_or("Unknown library document ID.")?;
        if doc.session.snapshot().kind != Kind::Symbol {
            return Err("Pin-table preview applies only to symbol definitions.".into());
        }
        let revision = doc.session.revision();
        let snapshot = doc.session.snapshot();
        let staged = doc.staged_pin_table.as_ref();
        self.dialog = Dialog::LibraryPinTable(Box::new(Draft::new(document, revision, snapshot, staged)));
        Ok(())
    }

    /// Stage a validated [`ImportPlan`] in memory on the owning symbol document.
    /// Never mutates symbol geometry or project undo history. The notice tells the user to
    /// reopen the dialog to generate the symbol, or explains why Generate symbol is unavailable.
    pub(super) fn stage_library_pin_table(&mut self, draft: &Draft, plan: ImportPlan) -> Result<(), String> {
        let pin_count = plan.pins.len();
        let unit_count = plan.units.len();
        self.keep_staged_pin_table(draft, plan)?;
        let next = match &draft.generation_error {
            None => "Reopen the pin table dialog and click Generate symbol to create them.".to_owned(),
            Some(error) => format!("Generate symbol is unavailable: {error}"),
        };
        self.library_editors.notice = Some(format!(
            "Pin table staged ({pin_count} {} across {unit_count} {}); no pins were created. {next}",
            plural(pin_count, "pin", "pins"),
            plural(unit_count, "unit", "units"),
        ));
        Ok(())
    }

    /// Keep a validated plan, with the dialog's source and mapping, on its symbol document.
    fn keep_staged_pin_table(&mut self, draft: &Draft, plan: ImportPlan) -> Result<(), String> {
        let doc = self.library_editors.documents.get_mut(&draft.document).ok_or("Symbol document was closed before staging.")?;
        if doc.session.snapshot().kind != Kind::Symbol {
            return Err("Pin-table preview applies only to symbol definitions.".into());
        }
        if doc.session.revision() != draft.revision {
            return Err("Symbol changed while the pin-table dialog was open; click Refresh revision to stage on the current revision.".into());
        }
        doc.staged_pin_table = Some(StagedPinTable {
            plan,
            raw_text: draft.raw_text.clone(),
            delimiter: draft.delimiter,
            has_header: draft.has_header,
            mapping: draft.mapping.clone(),
            manual_mapping: draft.manual_mapping,
        });
        Ok(())
    }

    /// Stage a validated plan, then replace the symbol's units with the units laid out from it
    /// through the shared engine transaction, so one undo restores the previous units. A refused
    /// generation leaves the symbol unchanged; the plan stays staged.
    pub(super) fn generate_library_pin_table(&mut self, draft: &Draft, plan: ImportPlan) -> Result<(), String> {
        let pins = plan.pins.clone();
        let pin_count = pins.len();
        let unit_count = plan.units.len();
        self.keep_staged_pin_table(draft, plan)?;
        self.library_editors.edit(draft.document, draft.revision, Action::GenerateFromPinTable { pins })?;
        self.library_editors.notice = Some(format!(
            "Generated {pin_count} {} across {unit_count} {} from the pin table. Undo restores the previous symbol.",
            plural(pin_count, "pin", "pins"),
            plural(unit_count, "unit", "units"),
        ));
        Ok(())
    }

    /// Clear any staged pin-table plan on the owning symbol document.
    pub(super) fn clear_staged_pin_table(&mut self, document: u64) {
        if let Some(doc) = self.library_editors.documents.get_mut(&document) {
            doc.staged_pin_table = None;
            self.library_editors.notice = Some("Cleared staged pin table.".into());
        }
    }

    /// Render the modal pin-table preview dialog in the Symbol Editor.
    pub(crate) fn library_pin_table_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        draft.poll_file_job(self.session.libraries());
        if let Some(bsdl_state) = &mut draft.bsdl
            && bsdl_state.catalog_generation != self.session.libraries().generation()
        {
            bsdl_state.recompute(self.session.libraries());
        }
        let available_footprints = if draft.bsdl.is_some() { loaded_footprint_options(self.session.libraries()) } else { Vec::new() };
        let scope = format!("pin_table:{}", draft.document);
        let tokens = Tokens::get();
        let staged = self.library_editors.documents.get(&draft.document).and_then(|doc| doc.staged_pin_table.as_ref());
        let has_staged = staged.is_some();
        let has_unsaved_edits = draft.has_unsaved_edits(staged);
        let source_id = egui::Id::unique(SOURCE_TEXT_ID);
        // egui drops keyboard focus on an unmodified Escape when the pass begins, before this code
        // runs, so `focused()` can no longer tell that the press was meant for the source field.
        // Read the previous frame's focus instead and consume that Escape, so leaving the text field
        // never reaches the shared modal as a close request. An open dropdown keeps its own Escape.
        let popup_open = egui::Popup::is_any_open(ctx);
        let escape_left_source = !popup_open
            && ctx.memory(|mem| mem.had_focus_last_frame(source_id))
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        // While the discard question is open, Escape answers it with "Keep editing".
        let escape_kept_editing = !popup_open
            && !escape_left_source
            && draft.discard_prompt != DiscardPrompt::Hidden
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let mut load_file = false;
        let mut clear_text = false;
        let mut auto_map = false;
        let mut changed = false;
        let mut bsdl_changed = false;
        let mut stage = false;
        let mut generate = false;
        let mut clear_staged = false;
        let mut refresh_revision = false;
        let mut cancel = false;
        let mut discard = false;
        let mut keep_editing = false;
        let loading = draft.file_job.is_some();
        let is_empty = draft.raw_text.trim().is_empty();
        let can_stage = !is_empty && draft.preview.can_accept() && !loading;
        let can_generate = can_stage && draft.generation_error.is_none();
        let total_rows = draft.preview.rows.len();
        let finding_count = draft.preview.findings.len();
        let unit_count = draft.preview.units.len();

        let dismissed = shell::scrolling_dialog_width(ctx, "library_pin_table", "Pin table preview", DIALOG_WIDTH, |ui| {
            let outer_height = (ctx.content_rect().height() - tokens.form_header_height - 4.0 * tokens.space_16).max(0.0);
            let footer_id = ui.make_persistent_id("pin_table_footer_height");
            let reserved_footer = ui.data(|data| data.get_temp::<f32>(footer_id)).unwrap_or(tokens.form_footer_height + tokens.space_24);
            let body_max_height = (outer_height - reserved_footer - tokens.space_16).max(80.0);

            egui::ScrollArea::vertical().id_salt("pin_table_body").max_height(body_max_height).auto_shrink([false, true]).show(ui, |ui| {
                pcbcraft_chrome::workspace::describe_scroll_viewport(ui);
                ui.label(shell::dim(
                    "Paste a CSV or TSV pin table or load a UTF-8 file to check it. Staging keeps the validated plan with this open symbol and creates no pins. Generate symbol replaces the symbol's units with one unit per table unit, as one undoable edit.",
                ));
                ui.add_space(tokens.space_8);

                // Source table
                library_workspace::heading(ui, "Source table");
                ui.horizontal_wrapped(|ui| {
                    let load_label = if loading { "Loading file…" } else { "Load file…" };
                    if controls::form_button(ui, !loading && !IN_BROWSER, load_label, format!("{scope}:load")).clicked() {
                        load_file = true;
                    }
                    if controls::form_button(ui, !draft.raw_text.is_empty() && !loading, "Clear", format!("{scope}:clear")).clicked() {
                        clear_text = true;
                    }
                    ui.add_space(tokens.space_8);
                    // Auto names the detected delimiter only while it is the active choice; with an
                    // explicit delimiter selected it stays "Auto", so the option that restores detection
                    // remains recognisable.
                    let auto_label = if draft.delimiter == Delimiter::Auto && !is_empty {
                        format!("Auto ({})", draft.preview.delimiter.label())
                    } else {
                        Delimiter::Auto.label().to_owned()
                    };
                    let mut value = draft.delimiter.as_str().to_owned();
                    let options: Vec<(&str, String)> = Delimiter::ALL
                        .iter()
                        .map(|mode| (mode.as_str(), if *mode == Delimiter::Auto { auto_label.clone() } else { mode.label().to_owned() }))
                        .collect();
                    ui.allocate_ui(egui::vec2(DELIMITER_WIDTH, tokens.control_height), |ui| {
                        pcbcraft_chrome::properties::named_choice(
                            ui,
                            "Delimiter",
                            "pin_table_delimiter",
                            &mut value,
                            &options,
                            &format!("{scope}:delimiter"),
                        );
                    });
                    if let Some(mode) = Delimiter::parse(&value).filter(|mode| *mode != draft.delimiter) {
                        draft.delimiter = mode;
                        changed = true;
                    }
                    if controls::named_checkbox(ui, &mut draft.has_header, "First row is header", format!("{scope}:header")).changed() {
                        changed = true;
                    }
                });
                if IN_BROWSER {
                    ui.label(shell::dim("File loading is unavailable in the browser; paste CSV or TSV text below."));
                } else if let Some(name) = &draft.source_name {
                    ui.label(shell::dim(format!("Loaded file: {name}")));
                }
                if let Some(io_error) = &draft.io_error {
                    ui.label(shell::error(io_error));
                }
                ui.add_space(tokens.space_4);
                let source_label = ui.label(shell::dim(format!("Pin table text (CSV or TSV, up to {} KiB):", MAX_BYTES / 1024)));
                // A visible field outline, like the app's other text fields; the multiline editor itself
                // stays native for its hint, monospace text and Escape handling.
                let field = egui::Frame::new()
                    .fill(tokens.field)
                    .stroke(egui::Stroke::new(1.0, tokens.border))
                    .corner_radius(tokens.control_radius)
                    .inner_margin(tokens.space_4);
                field.show(ui, |ui| {
                    egui::ScrollArea::vertical().id_salt("pin_table_source_scroll").max_height(132.0).show(ui, |ui| {
                        let editor = egui::TextEdit::multiline(&mut draft.raw_text)
                            .frame(egui::Frame::NONE)
                            .id(source_id)
                            .font(egui::TextStyle::Monospace)
                            .desired_rows(5)
                            .desired_width(f32::INFINITY)
                            .hint_text("Paste CSV or TSV text here")
                            .show(ui);
                        // egui 0.37 wraps the text field's response in a WidgetAtomResponse; take the owned
                        // inner Response, because `labelled_by` consumes it.
                        let response = editor.response.response.labelled_by(source_label.id);
                        pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:text"));
                        if response.changed() {
                            draft.source_name = None;
                            draft.bsdl = None;
                            draft.io_error = None;
                            changed = true;
                        }
                    })
                });
                if is_empty {
                    // An empty field shows the expected columns as a table, as import dialogs do.
                    ui.label(shell::dim("Expected columns, for example:"));
                    ui.allocate_ui(egui::vec2(ui.available_width(), EXAMPLE_HEIGHT), |ui| {
                        ui.push_id("pin_table_example", |ui| {
                            library_workspace::table(ui, &["Number", "Name", "Type", "Unit", "Side"], &example_rows(), |_| {});
                        });
                    });
                }

                if let Some(bsdl_state) = &mut draft.bsdl {
                    ui.add_space(tokens.space_12);
                    library_workspace::heading(ui, "BSDL packages");
                    let total_packages = bsdl_state.preview.packages.len();
                    let mapped_packages = bsdl_state.preview.packages.iter().filter(|pkg| pkg.status == PackageStatus::Mapped).count();
                    let unmapped = bsdl_state.preview.not_mapped();
                    let default_part =
                        bsdl_state.preview.default_package.as_deref().map(|name| format!(" · Default package: {name}")).unwrap_or_default();
                    ui.label(format!(
                        "Entity: {}{default_part} · {total_packages} {} ({mapped_packages} mapped · {} not mapped)",
                        bsdl_state.preview.entity,
                        plural(total_packages, "package", "packages"),
                        unmapped.len(),
                    ));
                    if !unmapped.is_empty() {
                        ui.label(shell::dim(format!("Not mapped: {}", unmapped.join(", "))));
                    }
                    if let Some(error) = &bsdl_state.error {
                        ui.label(shell::error(error));
                    }
                    for finding in &bsdl_state.preview.findings {
                        ui.label(shell::error(format!("• {}", finding.message)));
                    }
                    if available_footprints.is_empty() && !bsdl_state.preview.packages.is_empty() {
                        ui.label(shell::dim("No loaded footprints available to map; packages stay unmapped."));
                    }
                    for package in &bsdl_state.preview.packages {
                        ui.add_space(tokens.space_4);
                        let status_text = match package.status {
                            PackageStatus::Mapped => match &package.footprint {
                                Some(fp) => format!(
                                    "Mapped ({} {} → {}/{} rev {})",
                                    package.mapped_terminal_count,
                                    plural(package.mapped_terminal_count, "terminal", "terminals"),
                                    fp.library,
                                    fp.id,
                                    fp.revision,
                                ),
                                None => "Mapped".to_owned(),
                            },
                            PackageStatus::NotMapped => "Not mapped".to_owned(),
                            PackageStatus::Findings => {
                                let count = package.findings.len().saturating_add(package.truncated_count);
                                format!("{count} {}", plural(count, "finding", "findings"))
                            }
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&package.name);
                            ui.label(format!(
                                "{status_text} · {} {} · {} {}",
                                package.mapped_terminal_count,
                                plural(package.mapped_terminal_count, "terminal", "terminals"),
                                package.pad_count,
                                plural(package.pad_count, "pad", "pads"),
                            ));
                        });
                        ui.label(shell::dim(bsdl_pad_map_summary(&bsdl_state.preview.pins, package)));

                        let current = bsdl_state.footprints.get(&package.name).cloned();
                        let selected_text = match &current {
                            Some(reference) => format!("{}/{} rev {}", reference.library, reference.id, reference.revision),
                            None => "Not mapped".to_owned(),
                        };
                        let handle = format!("{scope}:bsdl:package:{}:footprint", package.name);
                        let choice_label = format!("Footprint for {}", package.name);
                        let choice_response = controls::Choice::from_label(&choice_label)
                            .selected_text(selected_text)
                            .width(BSDL_FOOTPRINT_WIDTH)
                            .show_ui(ui, |ui| {
                                let none_response = ui.selectable_label(current.is_none(), "Not mapped");
                                pcbcraft_chrome::automation::publish(ui, &none_response, format!("{handle}:unmapped"));
                                if none_response.clicked() && current.is_some() {
                                    bsdl_state.footprints.remove(&package.name);
                                    bsdl_changed = true;
                                }
                                for option in &available_footprints {
                                    let selected = current.as_ref() == Some(&option.reference);
                                    let item_response = ui.selectable_label(selected, &option.label);
                                    pcbcraft_chrome::automation::publish(
                                        ui,
                                        &item_response,
                                        format!("{handle}:{}:{}:{}", option.reference.library, option.reference.id, option.reference.revision),
                                    );
                                    if item_response.clicked() && !selected {
                                        bsdl_state.footprints.insert(package.name.clone(), option.reference.clone());
                                        bsdl_changed = true;
                                    }
                                }
                            });
                        pcbcraft_chrome::automation::publish(ui, &choice_response.response, handle);

                        if !package.mapping.is_empty() {
                            let expanded = bsdl_state.expanded_packages.contains(&package.name);
                            let toggle_label = if expanded {
                                format!("Hide {} pad map", package.name)
                            } else {
                                format!("Show {} pad map ({})", package.name, package.mapping.len())
                            };
                            if controls::form_button(ui, true, &toggle_label, format!("{scope}:bsdl:package:{}:toggle_map", package.name)).clicked() {
                                if expanded {
                                    bsdl_state.expanded_packages.remove(&package.name);
                                } else {
                                    bsdl_state.expanded_packages.insert(package.name.clone());
                                }
                            }
                            if bsdl_state.expanded_packages.contains(&package.name) {
                                let assignments = bsdl_package_assignments(&bsdl_state.preview.pins, package);
                                let total_assignments = assignments.len();
                                let pages = total_assignments.div_ceil(BSDL_MAP_ROWS_PER_PAGE).max(1);
                                let page = bsdl_state.package_pages.entry(package.name.clone()).or_insert(0);
                                *page = (*page).min(pages.saturating_sub(1));
                                ui.horizontal_wrapped(|ui| {
                                    if controls::form_button(
                                        ui,
                                        *page > 0,
                                        &format!("Previous {} page", package.name),
                                        format!("{scope}:bsdl:package:{}:previous", package.name),
                                    )
                                    .clicked()
                                    {
                                        *page = page.saturating_sub(1);
                                    }
                                    ui.label(shell::dim(format!(
                                        "{} map: Page {} of {} · {} {}",
                                        package.name,
                                        *page + 1,
                                        pages,
                                        total_assignments,
                                        plural(total_assignments, "assignment", "assignments"),
                                    )));
                                    if controls::form_button(
                                        ui,
                                        *page + 1 < pages,
                                        &format!("Next {} page", package.name),
                                        format!("{scope}:bsdl:package:{}:next", package.name),
                                    )
                                    .clicked()
                                    {
                                        *page = page.saturating_add(1);
                                    }
                                });
                                let current_page = *page;
                                let map_rows = bsdl_package_table_entries(&package.name, &assignments, current_page);
                                let table_height = (map_rows.len() as f32) * 38.0 + 56.0;
                                ui.allocate_ui(egui::vec2(ui.available_width(), table_height), |ui| {
                                    ui.push_id(("bsdl_package_map", &package.name, current_page), |ui| {
                                        library_workspace::table(ui, &["Assignment", "Terminal", "Pin name", "Pads"], &map_rows, |_| {});
                                    });
                                });
                            }
                        }

                        if !package.findings.is_empty() {
                            for finding in package.findings.iter().take(BSDL_FINDING_PREVIEW_LIMIT) {
                                ui.label(shell::error(format!("• {}", finding.message)));
                            }
                            let omitted_inline = package.findings.len().saturating_sub(BSDL_FINDING_PREVIEW_LIMIT);
                            let total_omitted = omitted_inline.saturating_add(package.truncated_count);
                            if total_omitted > 0 {
                                ui.label(shell::error(format!(
                                    "+{total_omitted} more {} not shown.",
                                    plural(total_omitted, "finding", "findings"),
                                )));
                            }
                        }
                    }
                }

                ui.add_space(tokens.space_12);

                // Column mapping
                ui.horizontal(|ui| {
                    library_workspace::heading(ui, "Column mapping");
                    ui.add_space(tokens.space_8);
                    if controls::form_button(ui, draft.preview.column_count > 0, "Auto-map columns", format!("{scope}:auto_map")).clicked() {
                        auto_map = true;
                    }
                });
                if draft.preview.column_count == 0 {
                    ui.label(shell::dim("Paste or load a table to map its columns to pin fields."));
                } else {
                    // `Choice::from_label` lays out each label and trigger in a nested `ui.horizontal`,
                    // which does not wrap inside `ui.horizontal_wrapped`. Split the five selectors into
                    // two explicit rows sized to the dialog width so the modal never widens past the
                    // viewport and clips left-aligned controls off the left edge.
                    let dropdown_width = ((ui.available_width() - 280.0) / 3.0).clamp(120.0, 168.0);
                    ui.horizontal(|ui| {
                        let mut number_col = draft.mapping.single_number();
                        if column_selector(ui, ColumnRole::Number, &draft.preview, &mut number_col, true, dropdown_width, &scope) {
                            draft.mapping.number = number_col.map(NumberMapping::Single);
                            draft.mapping.number_separator = None;
                            draft.manual_mapping = true;
                            changed = true;
                        }
                        if column_selector(ui, ColumnRole::Name, &draft.preview, &mut draft.mapping.name, false, dropdown_width, &scope) {
                            draft.manual_mapping = true;
                            changed = true;
                        }
                        if column_selector(
                            ui,
                            ColumnRole::ElectricalType,
                            &draft.preview,
                            &mut draft.mapping.electrical_type,
                            false,
                            dropdown_width,
                            &scope,
                        ) {
                            draft.manual_mapping = true;
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        if column_selector(ui, ColumnRole::Unit, &draft.preview, &mut draft.mapping.unit, false, dropdown_width, &scope) {
                            draft.manual_mapping = true;
                            changed = true;
                        }
                        if column_selector(ui, ColumnRole::Side, &draft.preview, &mut draft.mapping.side, false, dropdown_width, &scope) {
                            draft.manual_mapping = true;
                            changed = true;
                        }
                    });
                }

                ui.add_space(tokens.space_12);

                // Live preview
                library_workspace::heading(ui, "Live preview");
                if is_empty {
                    ui.label(shell::dim("Paste or load a pin table to preview."));
                } else {
                    let table_findings = draft.preview.table_finding_count();
                    let row_issue_count = draft.preview.rows_with_findings_count();
                    let ready_rows = if table_findings > 0 { 0 } else { draft.preview.valid_row_count };
                    ui.label(format!(
                        "{total_rows} {} parsed · {ready_rows} ready · {finding_count} {} · {unit_count} {}",
                        plural(total_rows, "row", "rows"),
                        plural(finding_count, "finding", "findings"),
                        plural(unit_count, "unit", "units"),
                    ));

                    if table_findings > 0 {
                        ui.add_space(tokens.space_4);
                        ui.label(shell::error(format!(
                            "Table {} ({table_findings}) — fix before staging:",
                            plural(table_findings, "finding", "findings"),
                        )));
                        for finding in draft.preview.findings.iter().filter(|finding| finding.row.is_none()) {
                            ui.label(shell::error(format!("• {}", finding.message)));
                        }
                    }

                    if !draft.preview.units.is_empty() {
                        let unit_line = draft
                            .preview
                            .units
                            .iter()
                            .take(6)
                            .map(|unit| {
                                format!(
                                    "{} ({} {}, {} × {})",
                                    unit.unit,
                                    unit.pin_count,
                                    plural(unit.pin_count, "pin", "pins"),
                                    format_mm(unit.estimated_width_nm),
                                    format_mm(unit.estimated_height_nm),
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(" · ");
                        let suffix = if draft.preview.units.len() > 6 {
                            format!(" · +{} more", draft.preview.units.len() - 6)
                        } else {
                            String::new()
                        };
                        ui.label(shell::dim(format!("Units: {unit_line}{suffix}")));
                    }

                    let visible_count = draft.visible_row_count();
                    let pages = visible_count.div_ceil(ROWS_PER_PAGE).max(1);
                    draft.page = draft.page.min(pages.saturating_sub(1));

                    if total_rows > 0 {
                        ui.horizontal_wrapped(|ui| {
                            let filter_label = format!("Show findings only ({row_issue_count})");
                            ui.add_enabled_ui(row_issue_count > 0, |ui| {
                                if controls::named_checkbox(ui, &mut draft.findings_only, &filter_label, format!("{scope}:findings_only")).changed() {
                                    draft.page = 0;
                                }
                            });
                            ui.add_space(tokens.space_8);
                            if controls::form_button(ui, draft.page > 0, "Previous", format!("{scope}:previous")).clicked() {
                                draft.page = draft.page.saturating_sub(1);
                            }
                            ui.label(shell::dim(format!("Page {} of {} · {} shown", draft.page + 1, pages, visible_count)));
                            if controls::form_button(ui, draft.page + 1 < pages, "Next", format!("{scope}:next")).clicked() {
                                draft.page = draft.page.saturating_add(1);
                            }
                        });

                        let page_rows = visible_page_rows(&draft.preview, draft.findings_only, draft.page);
                        let table_rows = preview_table_entries(&draft.preview, &page_rows);
                        ui.allocate_ui(egui::vec2(ui.available_width(), 240.0), |ui| {
                            ui.push_id(("pin_table_preview_rows", draft.findings_only, draft.page), |ui| {
                                library_workspace::table(
                                    ui,
                                    &["Pin name", "Row", "Number", "Electrical type", "Unit", "Side", "Status"],
                                    &table_rows,
                                    |_| {},
                                );
                            });
                        });

                        let page_findings: Vec<_> =
                            page_rows.iter().flat_map(|row| row.finding_indices.iter().filter_map(|&idx| draft.preview.findings.get(idx))).collect();
                        if !page_findings.is_empty() {
                            ui.add_space(tokens.space_4);
                            ui.label(shell::error(format!(
                                "Row {} on this page ({} of {} total):",
                                plural(page_findings.len(), "finding", "findings"),
                                page_findings.len(),
                                finding_count.saturating_sub(table_findings),
                            )));
                            for finding in page_findings {
                                ui.label(shell::error(format!("• {}", finding.message)));
                            }
                        }
                    }
                }

                if let Some(diff) = &draft.diff {
                    ui.add_space(tokens.space_12);
                    library_workspace::heading(ui, "Changes against current symbol");
                    if diff.is_empty() {
                        ui.label(shell::dim(format!("No pin changes against the current symbol ({} unchanged).", diff.unchanged_count)));
                    } else {
                        let total_changes = diff.changes.len();
                        if total_changes == 0 {
                            ui.label(format!("Unit changes only · {} unchanged pins", diff.unchanged_count));
                        } else {
                            ui.label(format!(
                                "{total_changes} {} against the current symbol · {} modified · {} added · {} removed · {} unchanged",
                                plural(total_changes, "change", "changes"),
                                diff.modified_count,
                                diff.added_count,
                                diff.removed_count,
                                diff.unchanged_count,
                            ));
                        }
                        if let Some(change) = &diff.active_unit_change {
                            ui.label(format!("Active unit: {} → {}", change.before, change.after));
                        }
                        if let Some(change) = &diff.default_unit_change {
                            ui.label(format!("Default unit: {} → {}", change.before, change.after));
                        }
                        if let Some(change) = &diff.unit_order_change {
                            ui.label(format!("Unit order: {} → {}", change.before.join(", "), change.after.join(", ")));
                        }
                        if !diff.added_units.is_empty() || !diff.removed_units.is_empty() {
                            let mut unit_parts = Vec::new();
                            if !diff.added_units.is_empty() {
                                unit_parts.push(format!("Added units: {}", diff.added_units.join(", ")));
                            }
                            if !diff.removed_units.is_empty() {
                                unit_parts.push(format!("Removed units: {}", diff.removed_units.join(", ")));
                            }
                            ui.label(shell::dim(unit_parts.join(" · ")));
                        }
                        // Losses can fall outside the limited table, including pins removed outright.
                        let losing_alternates: Vec<_> = diff
                            .changes
                            .iter()
                            .filter(|change| change.before.as_ref().is_some_and(|pin| !pin.alternates.is_empty()))
                            .map(|change| change.number.as_str())
                            .collect();
                        if !losing_alternates.is_empty() {
                            let warning = format!("Generate symbol will remove alternate functions from pins: {}", losing_alternates.join(", "));
                            ui.colored_label(ui.visuals().warn_fg_color, warning);
                        }
                        if diff.has_terminal_number_changes {
                            ui.label(shell::dim(
                                "Terminal numbers changed (added or removed). Use Remap pins if renumbering existing terminals for placed copies.",
                            ));
                        }
                        if !diff.changes.is_empty() {
                            let diff_rows = diff_table_entries(diff);
                            let table_height = ((diff_rows.len() as f32) * 38.0 + 56.0).min(212.0);
                            ui.allocate_ui(egui::vec2(ui.available_width(), table_height), |ui| {
                                ui.push_id("pin_table_diff_rows", |ui| {
                                    library_workspace::table(ui, &["Details", "Pin", "Change"], &diff_rows, |_| {});
                                });
                            });
                            if diff.changes.len() > DIFF_PREVIEW_LIMIT {
                                let remaining = diff.changes.len() - DIFF_PREVIEW_LIMIT;
                                ui.label(shell::dim(format!(
                                    "+{remaining} more {} not shown in this preview.",
                                    plural(remaining, "change", "changes"),
                                )));
                            }
                        }
                    }
                }
            });

            let footer_response = ui.scope(|ui| {
                ui.add_space(tokens.space_8);
                ui.separator();

                if let Some(confirm_error) = &draft.confirm_error {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(shell::error(confirm_error));
                        if draft.revision_stale && controls::form_button(ui, true, "Refresh revision", format!("{scope}:refresh")).clicked() {
                            refresh_revision = true;
                        }
                    });
                    ui.add_space(tokens.space_4);
                }

                if draft.discard_prompt != DiscardPrompt::Hidden {
                    // The footer becomes the decision, so the question sits where the actions were.
                    let question = if has_staged {
                        "Close without staging? Your pin-table edits will be lost. The previously staged plan stays on this symbol."
                    } else {
                        "Close without staging? Your pin-table edits will be lost."
                    };
                    let prompt = ui.label(question);
                    ui.add_space(tokens.space_4);
                    ui.horizontal(|ui| {
                        let keep = controls::form_button(ui, true, "Keep editing", format!("{scope}:keep"));
                        if controls::form_button(ui, !loading, "Discard pin-table edits", format!("{scope}:discard")).clicked() {
                            discard = true;
                        }
                        if draft.discard_prompt == DiscardPrompt::Opening {
                            // Focus the safe answer so Enter or Space keeps the edits.
                            keep.request_focus();
                            prompt.scroll_to_me(Some(egui::Align::Center));
                            draft.discard_prompt = DiscardPrompt::Shown;
                        }
                        if keep.clicked() {
                            keep_editing = true;
                        }
                    });
                } else {
                    let readiness = if loading {
                        "Loading pin-table file…".to_owned()
                    } else if can_stage {
                        format!(
                            "Ready to stage {total_rows} {} across {unit_count} {}.",
                            plural(total_rows, "pin", "pins"),
                            plural(unit_count, "unit", "units"),
                        )
                    } else if is_empty {
                        "Nothing to stage yet.".to_owned()
                    } else {
                        format!("Resolve {finding_count} {} before staging.", plural(finding_count, "finding", "findings"))
                    };
                    ui.label(shell::dim(readiness));
                    if can_stage && let Some(error) = &draft.generation_error {
                        ui.label(shell::dim(format!("Generate symbol is unavailable: {error}")));
                    }
                    ui.add_space(tokens.space_4);
                    // Footer order as in the shared form footer: the primary action at the right edge.
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), tokens.control_height),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            let stage_response = ui.add_enabled(can_stage, controls::action("Stage pin table", true));
                            pcbcraft_chrome::automation::publish(ui, &stage_response, format!("{scope}:stage"));
                            if stage_response.clicked() {
                                stage = true;
                            }
                            if controls::form_button(ui, can_generate, "Generate symbol", format!("{scope}:generate")).clicked() {
                                generate = true;
                            }
                            if controls::form_button(ui, !loading, "Cancel", format!("{scope}:cancel")).clicked() {
                                cancel = true;
                            }
                            if has_staged && controls::form_button(ui, !loading, "Clear staged plan", format!("{scope}:clear_staged")).clicked() {
                                clear_staged = true;
                            }
                        },
                    );
                }
            });
            let footer_height = footer_response.response.rect.height();
            if (footer_height - reserved_footer).abs() >= 1.0 {
                ui.data_mut(|data| data.insert_temp(footer_id, footer_height));
                ui.ctx().request_repaint();
            }

            // The centred modal is placed from its previous frame's size and repaints by itself
            // only after its first sizing pass. A body that grew or shrank without new input (a
            // recomputed preview, a finished file load) would stay off-centre, with the footer
            // below a short window, until the next event. One more frame settles it.
            let body_size = ui.min_rect().size();
            if (body_size - draft.body_size).abs().max_elem() > 0.5 {
                draft.body_size = body_size;
                ui.ctx().request_repaint();
            }
        });

        if (cancel || discard) && !loading {
            return;
        }
        if keep_editing || escape_kept_editing {
            draft.discard_prompt = DiscardPrompt::Hidden;
            ctx.memory_mut(|mem| mem.request_focus(source_id));
        } else if dismissed && !loading {
            if !has_unsaved_edits {
                return;
            }
            // Header close, Escape or a backdrop click asks before dropping edits. Repeating it
            // re-focuses the open question and scrolls it back into view.
            draft.discard_prompt = DiscardPrompt::Opening;
            ctx.request_repaint();
        }
        if load_file {
            draft.start_file_load(ctx);
        }
        if refresh_revision && let Some(doc) = self.library_editors.documents.get(&draft.document) {
            draft.revision = doc.session.revision();
            draft.symbol = doc.session.snapshot();
            draft.diff = draft.preview.diff_against(&draft.symbol).ok().flatten();
            draft.confirm_error = None;
            draft.revision_stale = false;
        }
        if clear_staged {
            self.clear_staged_pin_table(draft.document);
            draft.confirm_error = None;
            draft.revision_stale = false;
        }
        if clear_text {
            draft.raw_text.clear();
            draft.source_name = None;
            draft.bsdl = None;
            draft.io_error = None;
            draft.confirm_error = None;
            draft.revision_stale = false;
            draft.manual_mapping = false;
            draft.page = 0;
            draft.recompute();
        } else if auto_map {
            draft.manual_mapping = false;
            draft.recompute();
        } else if changed {
            draft.recompute();
        } else if bsdl_changed {
            if let Some(bsdl_state) = &mut draft.bsdl {
                bsdl_state.recompute(self.session.libraries());
            }
            draft.discard_prompt = DiscardPrompt::Hidden;
        }

        let is_empty = draft.raw_text.trim().is_empty();
        let can_stage = !is_empty && draft.preview.can_accept() && !loading;
        let can_generate = can_stage && draft.generation_error.is_none();
        let generate = generate && can_generate;
        if (stage && can_stage) || generate {
            let plan = draft.preview.into_import_plan(draft.revision);
            let outcome = if generate {
                plan.and_then(|plan| self.generate_library_pin_table(&draft, plan))
            } else {
                plan.and_then(|plan| self.stage_library_pin_table(&draft, plan))
            };
            match outcome {
                Ok(()) => return,
                Err(error) => {
                    draft.revision_stale =
                        self.library_editors.documents.get(&draft.document).is_some_and(|doc| doc.session.revision() != draft.revision);
                    draft.confirm_error = Some(error);
                    ctx.request_repaint();
                }
            }
        }

        self.dialog = Dialog::LibraryPinTable(draft);
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::tests::click;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    const DISCARD_QUESTION: &str = "Close without staging? Your pin-table edits will be lost.";
    const DISCARD_QUESTION_STAGED: &str =
        "Close without staging? Your pin-table edits will be lost. The previously staged plan stays on this symbol.";

    /// Assert the inline discard question is not shown and the normal footer actions are.
    fn assert_footer_without_discard_question(h: &Harness<'_, PcbApp>) {
        assert!(h.query_by_label(DISCARD_QUESTION).is_none());
        assert!(h.query_by_label(DISCARD_QUESTION_STAGED).is_none());
        assert!(h.query_by_label("Keep editing").is_none());
        assert!(h.query_by_label("Discard pin-table edits").is_none());
        h.get_by_label("Stage pin table");
        h.get_by_label("Cancel");
    }

    /// Assert the inline discard question replaced the footer and its safe answer has keyboard focus.
    fn assert_discard_question(h: &Harness<'_, PcbApp>, question: &str) {
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
        h.get_by_label(question);
        assert!(h.get_by_label("Keep editing").is_focused());
        h.get_by_label("Discard pin-table edits");
        assert!(h.query_by_label("Stage pin table").is_none());
        assert!(h.query_by_label("Cancel").is_none());
    }

    /// Everything staging must leave alone: the symbol session's revision, dirty flag, undo/redo
    /// availability and item, the identity of its current snapshot, and the project session's
    /// revision and undo/redo availability. Any recorded edit would advance a revision.
    fn history_fingerprint(h: &Harness<'_, PcbApp>, doc_id: u64) -> (serde_json::Value, std::sync::Arc<Item>, serde_json::Value) {
        let session = &h.state().library_editors.documents.get(&doc_id).unwrap().session;
        (session.inspect(), session.snapshot(), h.state().session.inspect())
    }

    fn assert_history_unchanged(h: &Harness<'_, PcbApp>, doc_id: u64, before: &(serde_json::Value, std::sync::Arc<Item>, serde_json::Value)) {
        let after = history_fingerprint(h, doc_id);
        assert_eq!(after.0, before.0);
        assert!(std::sync::Arc::ptr_eq(&after.1, &before.1));
        assert_eq!(after.2, before.2);
    }

    fn draft_text(h: &Harness<'_, PcbApp>) -> String {
        let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
            panic!("expected pin table dialog");
        };
        draft.raw_text.clone()
    }

    fn synthetic_256_csv(with_duplicates: bool) -> String {
        let mut csv = String::from("Number,Name,Type,Unit,Side\n");
        for i in 1..=256 {
            let number = if with_duplicates {
                match i {
                    100 => 10,
                    200 => 20,
                    _ => i,
                }
            } else {
                i
            };
            let unit = format!("bank-{}", ((i - 1) / 64) + 1);
            let side = if i % 2 == 1 { "left" } else { "right" };
            let etype = match i % 4 {
                0 => "power_in",
                1 => "input",
                2 => "output",
                _ => "I/O",
            };
            csv.push_str(&format!("{number},SIG_{i}/ALT_{i},{etype},{unit},{side}\n"));
        }
        csv
    }

    fn symbol_harness(size: egui::Vec2) -> (Harness<'static, PcbApp>, u64) {
        let mut app = PcbApp::default();
        app.new_library_item(Kind::Symbol);
        let doc_id = app.library_editors.active.unwrap();
        app.begin_library_pin_table(doc_id).unwrap();
        let mut h =
            Harness::builder().with_size(size).with_context_setup(pcbcraft_chrome::install).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        (h, doc_id)
    }

    /// The starter symbol of an empty editor is clean, but a pin table staged on it is work to keep, so
    /// closing asks until the staged table is cleared.
    #[test]
    fn a_pin_table_staged_on_the_starter_is_unsaved_work() {
        let mut app = PcbApp::default();
        app.enter_workspace(&Context::default(), "symbol_editor", pcbcraft_chrome::workspace::Placement::Here).unwrap();
        let id = app.library_editors.active.unwrap();
        assert!(!app.library_editors.document_unsaved(id));
        app.begin_library_pin_table(id).unwrap();
        let Dialog::LibraryPinTable(draft) = &mut app.dialog else { panic!("expected pin table dialog") };
        draft.raw_text = synthetic_256_csv(false);
        draft.recompute();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1024.0, 820.0))
            .with_context_setup(pcbcraft_chrome::install)
            .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        h.get_by_label("Stage pin table").scroll_to_me();
        h.run();
        click(&mut h, "Stage pin table");
        let app = h.state_mut();
        assert!(!app.library_editors.documents[&id].session.dirty());
        assert!(app.library_editors.document_unsaved(id) && app.library_editors.has_unpublished_work(id));
        assert!(app.library_editors.close(id, false).is_err());
        app.clear_staged_pin_table(id);
        app.library_editors.close(id, false).unwrap();
    }

    fn click_at(h: &mut Harness<'_, PcbApp>, pos: egui::Pos2) {
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run();
        }
    }

    fn type_multiline(h: &mut Harness<'_, PcbApp>, lines: &[&str]) {
        h.get_by_role(egui::accesskit::Role::MultilineTextInput).click();
        h.run();
        for (idx, line) in lines.iter().enumerate() {
            if idx > 0 {
                h.key_press(egui::Key::Enter);
                h.run();
            }
            h.get_by_role(egui::accesskit::Role::MultilineTextInput).type_text(line);
            h.run();
        }
    }

    /// Advances keyboard focus with Tab until the pin-table source text field is focused.
    fn tab_to_source_field(h: &mut Harness<'_, PcbApp>) -> egui::Id {
        let source_id = egui::Id::unique(SOURCE_TEXT_ID);
        for _ in 0..12 {
            if h.ctx.memory(|mem| mem.focused() == Some(source_id)) {
                return source_id;
            }
            h.key_press(egui::Key::Tab);
            h.run();
        }
        panic!("Tab did not reach pin-table source text field; focused = {:?}", h.ctx.memory(|mem| mem.focused()));
    }

    fn assert_no_findings_filter(h: &Harness<'_, PcbApp>) {
        let has_filter = h
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .any(|node| node.accesskit_node().label().unwrap_or_default().contains("Show findings only"));
        assert!(!has_filter);
    }

    fn synthetic_40_rows_with_30_errors_csv() -> String {
        let mut csv = String::from("Number,Name,Type,Unit,Side\n");
        for i in 1..=40 {
            let etype = if i <= 30 { "unknown_type" } else { "input" };
            let side = if i % 2 == 1 { "left" } else { "right" };
            csv.push_str(&format!("{i},PIN_{i},{etype},main,{side}\n"));
        }
        csv
    }

    /// Empty dialog opens without any red validation error; typing through the real text field
    /// clears stale file metadata and recomputes live; pasting a 256-pin CSV with 2 duplicates
    /// disables staging, lets the user toggle the findings-only filter, and after fixing duplicates
    /// clicking "Stage pin table" stages an `ImportPlan` without mutating symbol revision, exposes
    /// it in `inspect()`, and restores the exact staged text, delimiter and mapping on reopen.
    #[test]
    fn dialog_256_pin_csv_with_two_duplicates_filter_fix_and_stage() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let revision_before = h.state().library_editors.documents.get(&doc_id).unwrap().session.revision();

        // Empty state renders the prompt once, shows the calm footer line, and omits findings/pager controls.
        assert_no_findings_filter(&h);
        assert!(h.query_by_label("Previous").is_none());
        h.get_by_label("Paste or load a pin table to preview.");
        h.get_by_label("Nothing to stage yet.");

        // Drive real TextEdit typing to exercise response.changed() clearing source_name and io_error.
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.source_name = Some("stale.csv".into());
            draft.io_error = Some("Previous I/O error".into());
        }
        h.run();
        type_multiline(&mut h, &["Number,Name,Type,Unit,Side", "1,VCC,power_in,main,top", "1,GND,power_in,main,bottom"]);
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            assert!(draft.source_name.is_none());
            assert!(draft.io_error.is_none());
            assert_eq!(draft.preview.rows.len(), 2);
            assert_eq!(draft.preview.rows_with_findings_count(), 1);
        }
        h.get_by_label("Show findings only (1)");

        // Clear via the real Clear button, then load the 256-pin CSV with 2 duplicates.
        click(&mut h, "Clear");
        assert_no_findings_filter(&h);
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = synthetic_256_csv(true);
            draft.recompute();
        }
        h.run();

        // Clicking Stage pin table while invalid does not close or stage.
        h.get_by_label("Stage pin table").scroll_to_me();
        h.run();
        click(&mut h, "Stage pin table");
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
        assert!(h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.is_none());

        // Toggle findings-only filter through the real checkbox control.
        h.get_by_label("Show findings only (2)").scroll_to_me();
        h.run();
        click(&mut h, "Show findings only (2)");
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            assert!(draft.findings_only);
            assert_eq!(draft.visible_row_count(), 2);
        }

        // Fix the duplicates and click "Stage pin table".
        let expected_csv = synthetic_256_csv(false);
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = expected_csv.clone();
            draft.recompute();
        }
        h.run();
        h.get_by_label("Stage pin table").scroll_to_me();
        h.run();
        click(&mut h, "Stage pin table");

        assert!(matches!(h.state().dialog, Dialog::None));
        let (expected_mapping, expected_delimiter) = {
            let doc = h.state().library_editors.documents.get(&doc_id).unwrap();
            assert_eq!(doc.session.revision(), revision_before);
            let staged = doc.staged_pin_table.as_ref().expect("staged pin table");
            assert_eq!(staged.plan.base_revision, revision_before);
            assert_eq!(staged.plan.pins.len(), 256);
            assert_eq!(staged.plan.units.len(), 4);
            assert_eq!(staged.plan.pins[0].name.as_deref(), Some("SIG_1/ALT_1"));
            (staged.mapping.clone(), staged.delimiter)
        };
        assert!(h.state().library_editors.notice.as_deref().unwrap_or_default().contains("256 pins across 4 units"));
        let inspected = h.state().library_editors.inspect();
        assert_eq!(inspected["documents"][0]["staged_pin_table"]["pin_count"], 256);
        assert_eq!(inspected["documents"][0]["staged_pin_table"]["unit_count"], 4);

        // Reopening restores the exact staged source text, delimiter and mapping, and exposes Clear staged plan.
        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        h.run();
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            assert_eq!(draft.raw_text, expected_csv);
            assert_eq!(draft.mapping, expected_mapping);
            assert_eq!(draft.delimiter, expected_delimiter);
        }
        h.get_by_label("Clear staged plan").scroll_to_me();
        h.run();
        click(&mut h, "Clear staged plan");
        assert!(h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.is_none());
    }

    /// A 256-pin table with 16 pins per side in each of 4 units: "Generate symbol" closes the
    /// dialog, stages the plan and creates 4 units of 64 pins as one library undo step. The
    /// 32-per-side table of the staging test cannot be placed, so Generate symbol stays disabled
    /// and says which unit side is over its capacity.
    #[test]
    fn dialog_generates_256_pins_in_4_units_and_one_undo_restores_the_symbol() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let original = h.state().library_editors.documents.get(&doc_id).unwrap().session.snapshot();
        let revision = h.state().library_editors.documents.get(&doc_id).unwrap().session.revision();

        // 32 pins per side are more than a unit side holds: staging stays possible, generation does not.
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = synthetic_256_csv(false);
            draft.recompute();
            assert!(draft.generation_error.as_deref().is_some_and(|error| error.contains("Unit 'bank-1' has 32 pins on its")));
        }
        h.run();
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Generate symbol").accesskit_node().is_disabled());

        let mut csv = String::from("Number,Name,Type,Unit,Side\n");
        for i in 1..=256 {
            let unit = (i - 1) / 64 + 1;
            let side = ["left", "right", "top", "bottom"][(i - 1) % 64 / 16];
            let etype = if i % 2 == 0 { "output" } else { "input" };
            csv.push_str(&format!("{i},SIG_{i},{etype},bank-{unit},{side}\n"));
        }
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = csv;
            draft.recompute();
            assert_eq!(draft.generation_error, None);
        }
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        click(&mut h, "Generate symbol");

        assert!(matches!(h.state().dialog, Dialog::None));
        let doc = h.state().library_editors.documents.get(&doc_id).unwrap();
        assert_eq!(doc.session.revision(), revision + 1);
        assert_eq!(doc.staged_pin_table.as_ref().map(|staged| staged.plan.pins.len()), Some(256));
        let item = doc.session.snapshot();
        assert_eq!(item.unit_order, ["bank-1", "bank-2", "bank-3", "bank-4"]);
        let symbol = item.symbol().unwrap();
        assert_eq!(symbol.units().len(), 4);
        assert!(symbol.units().iter().all(|unit| unit.pins().len() == 64));
        assert!(doc.selection.is_empty());
        assert!(h.state().library_editors.notice.as_deref().unwrap_or_default().contains("Generated 256 pins across 4 units"));

        // One undo step restores the starting symbol.
        h.state_mut().library_editors.edit(doc_id, revision + 1, Action::Undo).unwrap();
        let restored = h.state().library_editors.documents.get(&doc_id).unwrap().session.snapshot();
        assert_eq!(restored.native().unwrap(), original.native().unwrap());
    }

    /// Column remapping via the labelled ComboBox updates the preview live; Escape closes an open
    /// ComboBox popup before dismissing the modal; Escape with unsaved text asks Discard / Keep
    /// editing and a second Escape keeps editing; Cancel discards cleanly; and Escape closes an
    /// empty dialog immediately.
    #[test]
    fn dialog_column_remapping_choice_escape_and_cancel() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 760.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Signal\tPin\tType\nTXD\t1\toutput\nRXD\t2\tinput\n".into();
            draft.recompute();
            assert_eq!(draft.mapping.single_number(), Some(1));
        }
        h.run();

        // Open the labelled Pin number ComboBox, choose "Unmapped (required)", and verify preview blocks staging.
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin number").click();
        h.run();
        click(&mut h, "Unmapped (required)");
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            assert_eq!(draft.mapping.single_number(), None);
            assert!(!draft.preview.can_accept());
        }
        h.get_by_label("Table finding (1) — fix before staging:");

        // Click Auto-map columns to restore valid header mapping.
        click(&mut h, "Auto-map columns");
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            assert_eq!(draft.mapping.single_number(), Some(1));
            assert!(draft.preview.can_accept());
        }

        // Open Pin number ComboBox again: the first Escape closes the popup only and asks nothing.
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin number").click();
        h.run();
        h.get_by_label("Unmapped (required)");
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
        assert!(h.query_by_label("Unmapped (required)").is_none());
        assert_footer_without_discard_question(&h);

        // The second Escape would close the modal, so it asks first; a third Escape keeps editing.
        h.key_press(egui::Key::Escape);
        h.run();
        assert_discard_question(&h, DISCARD_QUESTION);
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
        assert_footer_without_discard_question(&h);
        assert_eq!(h.ctx.memory(|mem| mem.focused()), Some(egui::Id::unique(SOURCE_TEXT_ID)));
        assert_eq!(draft_text(&h), "Signal\tPin\tType\nTXD\t1\toutput\nRXD\t2\tinput\n");

        // Explicit Cancel discards cleanly.
        h.get_by_label("Cancel").scroll_to_me();
        h.run();
        click(&mut h, "Cancel");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.is_none());
        // Let egui drop focus from the source field that no longer exists.
        h.run_steps(2);
        assert_ne!(h.ctx.memory(|mem| mem.focused()), Some(egui::Id::unique(SOURCE_TEXT_ID)));

        // Reopening an empty dialog allows Escape to close immediately.
        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
    }

    /// Keyboard navigation and unsaved-edit protection: Tab enters and leaves the source text field
    /// without inserting a tab character; Escape inside the focused text field only leaves the
    /// field (no question, footer intact); a backdrop click then asks Discard / Keep editing with
    /// focus on Keep editing, and Enter keeps editing with focus back in the field; the header
    /// close button asks the same question, and Discard closes without staging.
    #[test]
    fn dialog_keyboard_tab_escape_and_backdrop_protection() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));

        // Tab reaches the source field and Tab leaves it without inserting '\t'.
        let source_id = tab_to_source_field(&mut h);
        h.key_press(egui::Key::Tab);
        h.run();
        assert_ne!(h.ctx.memory(|mem| mem.focused()), Some(source_id));
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            assert!(!draft.raw_text.contains('\t'));
        }

        // Type CSV into the source field via real keyboard input, then press Escape while focused.
        type_multiline(&mut h, &["Number,Name,Type,Unit,Side", "1,VCC,power_in,main,top"]);
        assert_eq!(h.ctx.memory(|mem| mem.focused()), Some(source_id));
        assert_footer_without_discard_question(&h);
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
        assert_ne!(h.ctx.memory(|mem| mem.focused()), Some(source_id));
        assert_footer_without_discard_question(&h);
        assert!(draft_text(&h).contains("1,VCC,power_in,main,top"));

        // The question is absent before the backdrop click, so its appearance proves the click
        // reached the backdrop and was turned into a question instead of a silent close.
        click_at(&mut h, egui::pos2(5.0, 5.0));
        assert_discard_question(&h, DISCARD_QUESTION);
        assert!(draft_text(&h).contains("1,VCC,power_in,main,top"));

        // Enter on the focused Keep editing restores the footer and returns focus to the field.
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
        assert_footer_without_discard_question(&h);
        assert_eq!(h.ctx.memory(|mem| mem.focused()), Some(source_id));
        assert!(draft_text(&h).contains("1,VCC,power_in,main,top"));

        // The header close button asks the same question; Discard closes without staging.
        click(&mut h, "Close Pin table preview");
        assert_discard_question(&h, DISCARD_QUESTION);
        click(&mut h, "Discard pin-table edits");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.is_none());
    }

    /// Escape in the focused source field of a reopened, unchanged staged plan leaves the field
    /// without closing the dialog; a second Escape closes the clean dialog and keeps the plan. A
    /// mapping-only change to the staged plan counts as unsaved: Escape asks, naming the kept plan,
    /// "Keep editing" returns to the form, and Cancel leaves the staged plan untouched.
    #[test]
    fn dialog_escape_in_source_field_of_reopened_staged_plan() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let staged_text = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n2,GND,power_in,main,bottom\n";
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = staged_text.into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("Stage pin table").scroll_to_me();
        h.run();
        click(&mut h, "Stage pin table");
        assert!(matches!(h.state().dialog, Dialog::None));

        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        h.run();
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            let staged = h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.as_ref();
            assert!(!draft.has_unsaved_edits(staged));
        }
        let source_id = tab_to_source_field(&mut h);
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
        assert_ne!(h.ctx.memory(|mem| mem.focused()), Some(source_id));
        assert_footer_without_discard_question(&h);
        h.get_by_label("Clear staged plan");

        h.key_press(egui::Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.is_some());

        // Unmapping the optional Pin name column changes the staged plan's mapping only.
        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin name").click();
        h.run();
        click(&mut h, "Not mapped");
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            assert_eq!(draft.raw_text, staged_text);
            assert_eq!(draft.mapping.name, None);
        }
        h.key_press(egui::Key::Escape);
        h.run();
        assert_discard_question(&h, DISCARD_QUESTION_STAGED);
        click(&mut h, "Keep editing");
        assert_footer_without_discard_question(&h);
        h.get_by_label("Cancel").scroll_to_me();
        h.run();
        click(&mut h, "Cancel");
        assert!(matches!(h.state().dialog, Dialog::None));
        let doc = h.state().library_editors.documents.get(&doc_id).unwrap();
        let staged = doc.staged_pin_table.as_ref().expect("staged plan kept");
        assert_eq!(staged.raw_text, staged_text);
        assert!(staged.mapping.name.is_some());
    }

    /// Short-host viewport (L7): scrolling the modal brings footer buttons cleanly inside the
    /// viewport; revision mismatch reports inline beside the footer with a Refresh revision button
    /// that preserves text and mapping; non-symbol documents refuse the pin-table preview.
    #[test]
    fn dialog_short_host_footer_reachable_revision_refresh_and_non_symbol_refusal() {
        let mut app = PcbApp::default();
        app.new_library_item(Kind::Footprint);
        let fp_id = app.library_editors.active.unwrap();
        assert!(app.begin_library_pin_table(fp_id).is_err());

        let viewport_size = egui::vec2(960.0, 420.0);
        let (mut h, doc_id) = symbol_harness(viewport_size);
        let original_text = "Number,Name,Type\n1,VCC,power_in\n".to_owned();
        let original_mapping = {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = original_text.clone();
            draft.recompute();
            draft.mapping.clone()
        };
        h.run();

        // Scroll footer controls into view and assert both lie inside the 960x420 viewport.
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport_size);
        h.get_by_label("Cancel").scroll_to_me();
        h.run();
        assert!(viewport.contains_rect(h.get_by_label("Cancel").rect()));
        assert!(viewport.contains_rect(h.get_by_label("Stage pin table").rect()));

        // Advance the underlying symbol revision behind the dialog's back.
        h.state_mut().library_editors.edit(doc_id, 0, Action::AddUnit { unit: "aux".into() }).unwrap();
        let before_refusal = history_fingerprint(&h, doc_id);
        click(&mut h, "Stage pin table");
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
        h.get_by_label("Symbol changed while the pin-table dialog was open; click Refresh revision to stage on the current revision.");
        // The refused stage stores nothing and records nothing.
        assert!(h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.is_none());
        assert_history_unchanged(&h, doc_id, &before_refusal);

        // Refresh revision clears the error and preserves text and mapping so Stage pin table succeeds.
        h.get_by_label("Refresh revision").scroll_to_me();
        h.run();
        click(&mut h, "Refresh revision");
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            assert_eq!(draft.raw_text, original_text);
            assert_eq!(draft.mapping, original_mapping);
            assert!(draft.confirm_error.is_none());
        }
        h.get_by_label("Stage pin table").scroll_to_me();
        h.run();
        let before_stage = history_fingerprint(&h, doc_id);
        click(&mut h, "Stage pin table");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.as_ref().unwrap().plan.base_revision, 1);
        // A successful stage keeps the plan in memory only: no symbol or project history entry.
        assert_history_unchanged(&h, doc_id, &before_stage);
    }

    /// The modal is centred from its previous frame's size, so when the body grows without any
    /// input (here, text set and recomputed directly) the dialog must settle within the same
    /// `run`: further frames must not move the footer, and it must lie inside a short window.
    #[test]
    fn dialog_recentres_after_body_grows_without_input() {
        let viewport_size = egui::vec2(960.0, 420.0);
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport_size);
        let (mut h, _doc_id) = symbol_harness(viewport_size);
        let empty_cancel = h.get_by_label("Cancel").rect();
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n2,GND,power_in,main,bottom\n".into();
            draft.recompute();
        }
        h.run();
        let settled_header = h.get_by_label("Close Pin table preview").rect();
        assert!(viewport.contains_rect(settled_header));
        h.run_steps(3);
        assert_eq!(h.get_by_label("Close Pin table preview").rect(), settled_header);
        h.get_by_label("Cancel").scroll_to_me();
        h.run();
        let cancel = h.get_by_label("Cancel").rect();
        assert!(viewport.contains_rect(cancel));
        assert!(viewport.contains_rect(h.get_by_label("Stage pin table").rect()));
        let pin_number = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin number").rect();
        let side = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Side").rect();
        assert!(pin_number.min.x >= viewport.min.x && pin_number.max.x <= viewport.max.x);
        assert!(side.min.x >= viewport.min.x && side.max.x <= viewport.max.x);
        assert!(viewport.contains_rect(empty_cancel));
        h.run_steps(3);
        assert_eq!(h.get_by_label("Cancel").rect(), cancel);
    }

    /// A table at both input caps (4,096 data rows padded to just under 256 KiB) still yields one
    /// bounded page: every row is parsed once, the dialog renders only `ROWS_PER_PAGE` of them, and
    /// the table-level pin limit blocks staging. One byte or one row past a cap is refused or
    /// truncated with a stated finding rather than parsed further. Counts only; no timing.
    #[test]
    fn dialog_preview_at_size_and_row_caps_stays_bounded() {
        let header = "Number,Name,Type,Unit,Side,Notes\n";
        let rows = |count: usize, pad: usize| {
            let mut text = String::from(header);
            for i in 1..=count {
                let side = if i % 2 == 1 { "left" } else { "right" };
                text.push_str(&format!("{i},S{i:04},input,bank-{},{side},{}\n", (i - 1) / 128 + 1, "n".repeat(pad)));
            }
            text
        };
        let pad = (MAX_BYTES - rows(pin_table::MAX_ROWS, 0).len()) / pin_table::MAX_ROWS;
        let at_caps = rows(pin_table::MAX_ROWS, pad);
        assert!(at_caps.len() <= MAX_BYTES && at_caps.len() > MAX_BYTES - pin_table::MAX_ROWS, "fixture is {} bytes", at_caps.len());

        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = at_caps;
            draft.recompute();
            assert_eq!(draft.preview.rows.len(), pin_table::MAX_ROWS);
            assert!(draft.preview.findings.iter().any(|finding| finding.kind == pin_table::FindingKind::TooManyPins));
            assert!(!draft.preview.can_accept());
            assert_eq!(visible_page_rows(&draft.preview, false, 0).len(), ROWS_PER_PAGE);
        }
        h.run();
        h.get_by_label(&format!("Page 1 of {} · {} shown", pin_table::MAX_ROWS.div_ceil(ROWS_PER_PAGE), pin_table::MAX_ROWS));
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());

        let too_large = "x".repeat(MAX_BYTES + 1);
        let refused = pin_table::preview(&too_large, Delimiter::Auto, true, None);
        assert!(refused.rows.is_empty());
        assert!(refused.findings.iter().any(|finding| finding.kind == pin_table::FindingKind::InputTooLarge));

        let too_many = pin_table::preview(&rows(pin_table::MAX_ROWS + 1, 0), Delimiter::Auto, true, None);
        assert_eq!(too_many.rows.len(), pin_table::MAX_ROWS);
        assert!(too_many.findings.iter().any(|finding| finding.kind == pin_table::FindingKind::TooManyPins
            && finding.message.contains(&format!("more than {} rows", pin_table::MAX_ROWS))));
    }

    /// Snapshot state: empty dialog on open, showing only the empty-state prompt with no red findings.
    #[test]
    fn shot_empty_dialog() {
        let (h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        assert_no_findings_filter(&h);
        assert!(h.query_by_label("Previous").is_none());
        h.get_by_label("Paste or load a pin table to preview.");
        h.get_by_label("Nothing to stage yet.");
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: pasted valid multi-unit CSV rows ready to stage.
    #[test]
    fn shot_pasted_valid_rows() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n\
                              1,VCC,power_in,power,top\n\
                              2,GND,power_in,power,bottom\n\
                              3,SDA/GPIO2,I/O,io,left\n\
                              4,SCL/GPIO3,I/O,io,left\n\
                              5,TXD,output,io,right\n\
                              6,RXD,input,io,right\n"
                .into();
            draft.recompute();
            assert!(draft.preview.can_accept());
        }
        h.run();
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: pasted CSV containing duplicate pin number, unknown electrical type and unknown side.
    #[test]
    fn shot_rows_with_errors() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n\
                              1,VCC,power_in,main,top\n\
                              1,GND,power_in,main,bottom\n\
                              3,SDA/GPIO2,analog_magic,main,left\n\
                              4,SCL/GPIO3,I/O,main,diagonal\n"
                .into();
            draft.recompute();
            assert_eq!(draft.preview.rows_with_findings_count(), 3);
        }
        h.run();
        h.get_by_label("Show findings only (3)");
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: table-level findings banner when Pin number is unmapped.
    #[test]
    fn shot_table_findings() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Signal,Dir,Bank\nTXD,output,io\nRXD,input,io\n".into();
            draft.recompute();
            assert_eq!(draft.mapping.single_number(), None);
            assert_eq!(draft.preview.table_finding_count(), 1);
        }
        h.run();
        h.get_by_label("Table finding (1) — fix before staging:");
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: Show findings only toggled on with a multi-page filtered table.
    #[test]
    fn shot_findings_only_paged() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = synthetic_40_rows_with_30_errors_csv();
            draft.recompute();
            assert_eq!(draft.preview.rows_with_findings_count(), 30);
        }
        h.run();
        click(&mut h, "Show findings only (30)");
        h.get_by_label("Page 1 of 2 · 30 shown");
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: column mapping dropdown open on a reordered TSV table.
    #[test]
    fn shot_column_mapping() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Signal\tPin\tDir\tBank\tEdge\nTXD\t1\toutput\tio\tright\nRXD\t2\tinput\tio\tleft\n".into();
            draft.recompute();
            assert_eq!(draft.mapping.single_number(), Some(1));
        }
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin number").click();
        h.run();
        h.get_by_label("Unmapped (required)");
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: reopened dialog with a previously staged plan showing Clear staged plan in the footer.
    #[test]
    fn shot_reopen_staged() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n1,VCC,power_in,power,top\n2,GND,power_in,power,bottom\n".into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("Stage pin table").scroll_to_me();
        h.run();
        click(&mut h, "Stage pin table");
        assert!(matches!(h.state().dialog, Dialog::None));

        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        h.run();
        h.get_by_label("Clear staged plan").scroll_to_me();
        h.run();
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Clear staged plan").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: Loaded file caption and inline file I/O error line under Source table.
    #[test]
    fn shot_loaded_file_and_io_error() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n".into();
            draft.source_name = Some("mcu-pins.csv".into());
            draft.io_error = Some(format!("Selected file exceeds the {} KiB pin-table limit.", MAX_BYTES / 1024));
            draft.recompute();
        }
        h.run();
        h.get_by_label("Loaded file: mcu-pins.csv");
        h.get_by_label(&format!("Selected file exceeds the {} KiB pin-table limit.", MAX_BYTES / 1024));
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: confirm/stage error rendered inline beside the footer with Refresh revision action.
    #[test]
    fn shot_confirm_error() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n2,GND,power_in,main,bottom\n".into();
            draft.recompute();
        }
        h.run();
        h.state_mut().library_editors.edit(doc_id, 0, Action::AddUnit { unit: "aux".into() }).unwrap();
        h.get_by_label("Stage pin table").scroll_to_me();
        h.run();
        let before_refusal = history_fingerprint(&h, doc_id);
        click(&mut h, "Stage pin table");
        assert!(h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.is_none());
        assert_history_unchanged(&h, doc_id, &before_refusal);
        h.get_by_label("Refresh revision").scroll_to_me();
        h.run();
        h.get_by_label("Symbol changed while the pin-table dialog was open; click Refresh revision to stage on the current revision.");
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Refresh revision").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// A valid two-unit table that every unit can place.
    const TWO_UNIT_TABLE: &str = "Number,Name,Type,Unit,Side\n\
                                  1,VCC,power_in,power,top\n\
                                  2,GND,power_in,power,bottom\n\
                                  3,SDA/GPIO2,I/O,io,left\n\
                                  4,TXD,output,io,right\n";

    /// Snapshot state: a valid table ready to stage, with Generate symbol enabled.
    #[test]
    fn shot_generate_enabled() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = TWO_UNIT_TABLE.into();
            draft.recompute();
            assert_eq!(draft.generation_error, None);
        }
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        assert!(h.query_by_label_contains("Generate symbol is unavailable").is_none());
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Generate symbol").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: a valid table with 18 left pins beside a top pin; Stage pin table stays enabled,
    /// Generate symbol is disabled, and the footer says which unit side to split.
    #[test]
    fn shot_generate_unavailable() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let mut csv = String::from("Number,Name,Type,Unit,Side\n");
        for i in 1..=18 {
            csv.push_str(&format!("{i},IN_{i},input,main,left\n"));
        }
        // A top pin makes left a side with occupied neighbours, so it holds 17 pins, not 21.
        csv.push_str("19,OUT,output,main,right\n20,AUX,input,main,top\n");
        let line = {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = csv;
            draft.recompute();
            let error = draft.generation_error.clone().unwrap();
            assert!(error.contains("Unit 'main' has 18 pins on its left side"), "{error}");
            format!("Generate symbol is unavailable: {error}")
        };
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        h.get_by_label(&line);
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Generate symbol").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: the symbol editor after Generate symbol, with the dialog closed, the
    /// generated units in place and the notice that names the counts and Undo.
    #[test]
    fn shot_after_generate() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = TWO_UNIT_TABLE.into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        click(&mut h, "Generate symbol");
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(
            h.state().library_editors.notice(),
            Some("Generated 4 pins across 2 units from the pin table. Undo restores the previous symbol.")
        );
        let item = h.state().library_editors.documents.get(&doc_id).unwrap().session.snapshot();
        assert_eq!(item.unit_order, ["power", "io"]);
    }

    /// Snapshot state: Generate symbol refused because the symbol changed while the dialog was
    /// open; the dialog stays open with the error and Refresh revision, and nothing changed.
    #[test]
    fn shot_generate_refused() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = TWO_UNIT_TABLE.into();
            draft.recompute();
        }
        h.run();
        h.state_mut().library_editors.edit(doc_id, 0, Action::AddUnit { unit: "aux".into() }).unwrap();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        let before_refusal = history_fingerprint(&h, doc_id);
        click(&mut h, "Generate symbol");
        assert!(h.state().library_editors.documents.get(&doc_id).unwrap().staged_pin_table.is_none());
        assert_history_unchanged(&h, doc_id, &before_refusal);
        h.get_by_label("Refresh revision").scroll_to_me();
        h.run();
        h.get_by_label("Symbol changed while the pin-table dialog was open; click Refresh revision to stage on the current revision.");
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: native file picker in flight, showing Loading file… and disabling Cancel/Stage.
    #[test]
    fn shot_loading() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let (_hold_sender, receiver) = mpsc::sync_channel(1);
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.file_job = Some(receiver);
        }
        h.run_steps(2);
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Loading file…").accesskit_node().is_disabled());
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").accesskit_node().is_disabled());
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    type FileJobSender = mpsc::SyncSender<Result<Option<LoadedFile>, String>>;

    const LOADED_CSV: &str = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n2,GND,power_in,main,bottom\n";
    const STALE_LOAD_ERROR: &str =
        "mcu-pins.csv was not loaded because the pin table text or column mapping changed while it was loading. Load it again to replace your edits.";

    /// Start a slow file load the way the Load file… button does, with the picker still open.
    fn begin_slow_file_load(h: &mut Harness<'_, PcbApp>) -> FileJobSender {
        let (sender, receiver) = mpsc::sync_channel(1);
        let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
            panic!("expected pin table dialog");
        };
        draft.begin_file_job(receiver);
        sender
    }

    /// Finish the pending file load with `mcu-pins.csv` and let the dialog poll it.
    fn finish_file_load(h: &mut Harness<'_, PcbApp>, sender: &FileJobSender) {
        sender.send(Ok(Some(LoadedFile { name: "mcu-pins.csv".into(), text: LOADED_CSV.into(), bsdl: None }))).unwrap();
        h.run();
    }

    fn draft_of<'a>(h: &'a Harness<'_, PcbApp>) -> &'a Draft {
        let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
            panic!("expected pin table dialog");
        };
        draft
    }

    /// Text typed into the source field while a slow file load is pending is kept when the load
    /// finishes: the file is not applied, the user is told why, and Load file… is available again.
    #[test]
    fn slow_file_load_keeps_text_typed_while_loading() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let sender = begin_slow_file_load(&mut h);
        h.run_steps(2);
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Loading file…").accesskit_node().is_disabled());

        type_multiline(&mut h, &["Pin,Name", "7,RESET"]);
        assert_eq!(draft_text(&h), "Pin,Name\n7,RESET");
        finish_file_load(&mut h, &sender);

        let draft = draft_of(&h);
        assert!(draft.file_job.is_none());
        assert_eq!(draft.raw_text, "Pin,Name\n7,RESET");
        assert_eq!(draft.source_name, None);
        assert_eq!(draft.io_error.as_deref(), Some(STALE_LOAD_ERROR));
        h.get_by_label(STALE_LOAD_ERROR);
        assert!(h.query_by_label("Loaded file: mcu-pins.csv").is_none());
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Load file…").accesskit_node().is_disabled());
    }

    /// A manual column mapping chosen while a slow file load is pending survives the load: the
    /// file is not applied and the explicit mapping stays.
    #[test]
    fn slow_file_load_keeps_manual_mapping_chosen_while_loading() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let text = "Signal\tPin\tType\nTXD\t1\toutput\nRXD\t2\tinput\n";
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = text.into();
            draft.recompute();
        }
        h.run();
        let sender = begin_slow_file_load(&mut h);
        h.run();

        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin number").click();
        h.run();
        click(&mut h, "Unmapped (required)");
        assert!(draft_of(&h).manual_mapping);
        finish_file_load(&mut h, &sender);

        let draft = draft_of(&h);
        assert!(draft.file_job.is_none());
        assert_eq!(draft.raw_text, text);
        assert!(draft.manual_mapping);
        assert_eq!(draft.mapping.single_number(), None);
        assert_eq!(draft.source_name, None);
        assert_eq!(draft.io_error.as_deref(), Some(STALE_LOAD_ERROR));
        h.get_by_label(STALE_LOAD_ERROR);
    }

    /// A slow load into a draft left unchanged while it was pending still applies the file:
    /// the text is replaced, the earlier manual mapping is reset to auto-mapping, and the
    /// loaded table is ready to stage.
    #[test]
    fn slow_file_load_into_unchanged_draft_replaces_text_and_mapping() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Signal\tPin\tType\nTXD\t1\toutput\n".into();
            draft.recompute();
        }
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin number").click();
        h.run();
        click(&mut h, "Unmapped (required)");
        assert!(draft_of(&h).manual_mapping);

        let sender = begin_slow_file_load(&mut h);
        h.run_steps(3);
        finish_file_load(&mut h, &sender);

        let draft = draft_of(&h);
        assert!(draft.file_job.is_none());
        assert!(draft.load_base.is_none());
        assert_eq!(draft.raw_text, LOADED_CSV);
        assert_eq!(draft.source_name.as_deref(), Some("mcu-pins.csv"));
        assert_eq!(draft.io_error, None);
        assert!(!draft.manual_mapping);
        assert_eq!(draft.mapping.single_number(), Some(0));
        assert!(draft.preview.can_accept());
        h.get_by_label("Loaded file: mcu-pins.csv");
        assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Stage pin table").accesskit_node().is_disabled());
    }

    /// A loaded BSDL file keeps its parsed entity and package pin maps alongside the generated
    /// tab-separated table, so identical ports with reversed pad assignments preview distinctly.
    #[test]
    fn loaded_bsdl_file_previews_as_a_tab_separated_pin_table() {
        const TINY: &str = "entity TINY is port (TDI : in bit; TDO : out bit; VCC : linkage bit); constant SOT : PIN_MAP_STRING := \"TDI:1, TDO:2, VCC:3\"; end TINY;";
        const TINY_REVERSED: &str = "entity TINY is port (TDI : in bit; TDO : out bit; VCC : linkage bit); constant SOT : PIN_MAP_STRING := \"TDI:3, TDO:2, VCC:1\"; end TINY;";
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.delimiter = Delimiter::Comma;
            draft.has_header = false;
        }
        assert!(is_bsdl_name("tiny.BSDL") && is_bsdl_name("part.bsd") && !is_bsdl_name("pins.csv") && !is_bsdl_name("bsdl"));
        let loaded = load_pin_table_text("tiny.BSDL".into(), TINY.into()).unwrap();
        let expected_text = loaded.text.clone();
        let sender = begin_slow_file_load(&mut h);
        sender.send(Ok(Some(loaded))).unwrap();
        h.run();

        let draft = draft_of(&h);
        assert!(draft.file_job.is_none());
        assert_eq!(draft.io_error, None);
        assert_eq!(draft.raw_text, expected_text);
        assert_eq!(draft.source_name.as_deref(), Some("tiny.BSDL"));
        assert_eq!(draft.delimiter, Delimiter::Tab);
        assert!(draft.has_header);
        assert_eq!(draft.preview.rows.len(), 3);
        assert!(draft.preview.rows.iter().all(|row| row.electrical_type.is_some()));
        assert!(draft.preview.can_accept());
        let bsdl = draft.bsdl.as_ref().expect("expected BSDL preview state");
        assert_eq!(bsdl.preview.entity, "TINY");
        assert_eq!(bsdl.preview.not_mapped(), ["SOT"]);
        h.get_by_label("Loaded file: tiny.BSDL");
        h.get_by_label("Entity: TINY · 1 package (0 mapped · 1 not mapped)");
        h.get_by_label("Not mapped: SOT");
        h.get_by_label("Pad map: TDI→1, TDO→2, VCC→3");

        let reversed = load_pin_table_text("tiny-reversed.bsdl".into(), TINY_REVERSED.into()).unwrap();
        let sender = begin_slow_file_load(&mut h);
        sender.send(Ok(Some(reversed))).unwrap();
        h.run();
        h.get_by_label("Pad map: TDI→3, TDO→2, VCC→1");
        assert!(h.query_by_label("Pad map: TDI→1, TDO→2, VCC→3").is_none());
    }

    /// Build a 100-pin two-package BSDL fixture (TQFP100 + FBGA100) for GUI package-mapping tests,
    /// optionally swapping only terminals 50 and 51 (0-based indices 49 and 50) in both packages.
    fn synthetic_two_package_bsdl_with_swap(swap_50_51: bool) -> String {
        const PORTS: [(&str, usize, bool); 13] = [
            ("TCK", 1, false),
            ("TMS", 1, false),
            ("TDI", 1, false),
            ("TRST_N", 1, false),
            ("TDO", 1, false),
            ("PA", 32, true),
            ("PB", 32, true),
            ("ADDR", 16, true),
            ("RESET_N", 1, false),
            ("CLKOUT", 1, false),
            ("VCC", 6, true),
            ("GND", 6, true),
            ("NC", 1, false),
        ];
        let map_index = |n: usize| match (swap_50_51, n) {
            (true, 49) => 50,
            (true, 50) => 49,
            _ => n,
        };
        let build_map = |pad: fn(usize) -> String| {
            let mut next = 0;
            let mut parts = Vec::new();
            for (port, width, vector) in PORTS {
                let pads: Vec<String> = (next..next + width).map(|n| pad(map_index(n))).collect();
                next += width;
                parts.push(if vector { format!("\"{port}:({})", pads.join(", ")) } else { format!("\"{port}:{}", pads[0]) });
            }
            parts.join(",\" &\n      ") + "\""
        };
        let tqfp = build_map(|n| (n + 1).to_string());
        let fbga = build_map(|n| {
            const ROWS: [char; 10] = ['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'J', 'K'];
            format!("{}{}", ROWS[n / 10], n % 10 + 1)
        });
        format!(
            r#"entity SYNTH100 is
  generic (PHYSICAL_PIN_MAP : string := "TQFP100");
  port (
    TCK, TMS, TDI, TRST_N : in bit;
    TDO : out bit;
    PA : inout bit_vector(0 to 31);
    PB : inout bit_vector(31 downto 0);
    ADDR : out bit_vector(0 to 15);
    RESET_N : in bit;
    CLKOUT : buffer bit;
    VCC : linkage bit_vector(1 to 6);
    GND : linkage bit_vector(1 to 6);
    NC : linkage bit
  );
  constant TQFP100 : PIN_MAP_STRING :=
      {tqfp};
  constant FBGA100 : PIN_MAP_STRING :=
      {fbga};
end SYNTH100;
"#
        )
    }

    /// Loading a two-package 100-pin BSDL file surfaces both packages unmapped; selecting an exact
    /// loaded QFP footprint maps all 100 terminals while the BGA package stays visibly unmapped,
    /// and editing the source text invalidates the stale BSDL maps.
    #[test]
    fn loaded_two_package_bsdl_maps_chosen_qfp_and_keeps_other_unmapped() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 960.0));
        let pads: Vec<Value> = (1..=100)
            .enumerate()
            .map(|(index, number)| {
                json!({
                    "number": number.to_string(),
                    "center": {"x_nm": (index % 25) as i64 * 600_000, "y_nm": (index / 25) as i64 * 2_000_000},
                    "width_nm": 300_000,
                    "height_nm": 1_500_000,
                    "rotation": 0,
                    "shape": "rectangle",
                    "copper": "component_side"
                })
            })
            .collect();
        let footprint_doc = json!({
            "format": "pcbcraft-footprint/1",
            "library": "bsdl-fixture",
            "id": "tqfp-100",
            "revision": 1,
            "name": "TQFP-100 fixture",
            "license": "MIT OR Apache-2.0",
            "source": {"kind": "original", "reference": "test fixture", "locator": "pin_table tests"},
            "pads": pads,
            "graphics": []
        });
        let documents = BTreeMap::from([
            (
                "library.json".to_owned(),
                json!({"format":"pcbcraft-library/1","id":"bsdl-fixture","name":"BSDL fixture","license":"MIT OR Apache-2.0"}).to_string(),
            ),
            ("footprints/tqfp-100.json".to_owned(), footprint_doc.to_string()),
        ]);
        h.state_mut().session.execute(sources::LOAD, &json!({"source":"bsdl-gui-test","documents":documents})).unwrap();
        let before = history_fingerprint(&h, doc_id);

        let loaded = load_pin_table_text("synth100.bsdl".into(), synthetic_two_package_bsdl()).unwrap();
        let sender = begin_slow_file_load(&mut h);
        sender.send(Ok(Some(loaded))).unwrap();
        h.run();

        {
            let draft = draft_of(&h);
            assert_eq!(draft.preview.rows.len(), 100);
            assert!(draft.preview.rows.iter().all(|row| row.electrical_type.is_some()));
            assert!(draft.preview.can_accept());
            let bsdl = draft.bsdl.as_ref().expect("expected BSDL preview state");
            assert_eq!(bsdl.preview.entity, "SYNTH100");
            assert_eq!(bsdl.preview.default_package.as_deref(), Some("TQFP100"));
            assert_eq!(bsdl.preview.not_mapped(), ["TQFP100", "FBGA100"]);
            assert!(bsdl.preview.packages.iter().all(|pkg| pkg.status == PackageStatus::NotMapped && pkg.package.is_none()));
        }
        h.get_by_label("Entity: SYNTH100 · Default package: TQFP100 · 2 packages (0 mapped · 2 not mapped)");
        h.get_by_label("Not mapped: TQFP100, FBGA100");
        h.get_by_label("Pad map: TCK→1, TMS→2, TDI→3, TRST_N→4, …, NC→100 (100 assigned)");
        h.get_by_label("Pad map: TCK→A1, TMS→A2, TDI→A3, TRST_N→A4, …, NC→K10 (100 assigned)");

        // Choose the exact loaded QFP footprint for TQFP100 and leave FBGA100 unmapped.
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Footprint for TQFP100").click();
        h.run();
        click(&mut h, "bsdl-fixture/tqfp-100 rev 1 (100 pads)");

        {
            let draft = draft_of(&h);
            let bsdl = draft.bsdl.as_ref().expect("expected BSDL preview state");
            assert_eq!(bsdl.error, None);
            assert_eq!(bsdl.preview.not_mapped(), ["FBGA100"]);
            let [qfp, bga] = bsdl.preview.packages.as_slice() else {
                panic!("expected two BSDL packages");
            };
            assert_eq!(qfp.name, "TQFP100");
            assert_eq!(qfp.status, PackageStatus::Mapped);
            assert!(qfp.findings.is_empty(), "{:?}", qfp.findings);
            assert_eq!(qfp.mapped_terminal_count, 100);
            assert_eq!(qfp.pad_count, 100);
            let package = qfp.package.as_ref().expect("expected mapped native Package");
            assert_eq!(package.footprint, Reference { library: "bsdl-fixture".into(), id: "tqfp-100".into(), revision: 1 });
            assert_eq!(package.mapping.len(), 100);
            assert!(package.mapping.iter().all(|(terminal, mapped_pads)| mapped_pads == &vec![terminal.clone()]));
            package.validate().unwrap();

            assert_eq!(bga.name, "FBGA100");
            assert_eq!(bga.status, PackageStatus::NotMapped);
            assert!(bga.package.is_none() && bga.footprint.is_none());
            assert_eq!(bga.mapped_terminal_count, 100);
        }
        h.get_by_label("Entity: SYNTH100 · Default package: TQFP100 · 2 packages (1 mapped · 1 not mapped)");
        h.get_by_label("Not mapped: FBGA100");
        h.get_by_label("Mapped (100 terminals → bsdl-fixture/tqfp-100 rev 1) · 100 terminals · 100 pads");
        assert_history_unchanged(&h, doc_id, &before);

        // Editing the source text invalidates stale BSDL maps and removes the BSDL section.
        let source_id = egui::Id::unique(SOURCE_TEXT_ID);
        h.ctx.memory_mut(|mem| mem.request_focus(source_id));
        h.run();
        assert_eq!(h.ctx.memory(|mem| mem.focused()), Some(source_id));
        h.event(egui::Event::Text("edited".into()));
        h.run();
        assert!(draft_of(&h).bsdl.is_none());
        assert!(h.query_by_label("BSDL packages").is_none());
        assert!(h.query_by_label("Not mapped: FBGA100").is_none());
    }

    /// Build the default unswapped 100-pin two-package BSDL fixture.
    fn synthetic_two_package_bsdl() -> String {
        synthetic_two_package_bsdl_with_swap(false)
    }

    /// Expanding a BSDL package's paginated assignment view surfaces every terminal, pin name and
    /// pad list (for both mapped and unselected packages): swapping only terminals 50 and 51 keeps
    /// the compact summary and TSV identical while visibly changing their displayed assignments.
    #[test]
    fn loaded_bsdl_package_map_view_distinguishes_swapped_middle_terminals() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 1500.0));
        let pads: Vec<Value> = (1..=100)
            .enumerate()
            .map(|(index, number)| {
                json!({
                    "number": number.to_string(),
                    "center": {"x_nm": (index % 25) as i64 * 600_000, "y_nm": (index / 25) as i64 * 2_000_000},
                    "width_nm": 300_000,
                    "height_nm": 1_500_000,
                    "rotation": 0,
                    "shape": "rectangle",
                    "copper": "component_side"
                })
            })
            .collect();
        let footprint_doc = json!({
            "format": "pcbcraft-footprint/1",
            "library": "bsdl-fixture",
            "id": "tqfp-100",
            "revision": 1,
            "name": "TQFP-100 fixture",
            "license": "MIT OR Apache-2.0",
            "source": {"kind": "original", "reference": "test fixture", "locator": "pin_table tests"},
            "pads": pads,
            "graphics": []
        });
        let documents = BTreeMap::from([
            (
                "library.json".to_owned(),
                json!({"format":"pcbcraft-library/1","id":"bsdl-fixture","name":"BSDL fixture","license":"MIT OR Apache-2.0"}).to_string(),
            ),
            ("footprints/tqfp-100.json".to_owned(), footprint_doc.to_string()),
        ]);
        h.state_mut().session.execute(sources::LOAD, &json!({"source":"bsdl-gui-test","documents":documents})).unwrap();

        let original = load_pin_table_text("synth100.bsdl".into(), synthetic_two_package_bsdl_with_swap(false)).unwrap();
        let original_tsv = original.text.clone();
        let sender = begin_slow_file_load(&mut h);
        sender.send(Ok(Some(original))).unwrap();
        h.run();

        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Footprint for TQFP100").click();
        h.run();
        click(&mut h, "bsdl-fixture/tqfp-100 rev 1 (100 pads)");

        const TQFP_SUMMARY: &str = "Pad map: TCK→1, TMS→2, TDI→3, TRST_N→4, …, NC→100 (100 assigned)";
        const FBGA_SUMMARY: &str = "Pad map: TCK→A1, TMS→A2, TDI→A3, TRST_N→A4, …, NC→K10 (100 assigned)";
        h.get_by_label(TQFP_SUMMARY);
        h.get_by_label(FBGA_SUMMARY);

        // Expand mapped TQFP100 and page through middle terminals 50 (page 5) and 51 (page 6).
        click(&mut h, "Show TQFP100 pad map (100)");
        h.get_by_label("TQFP100 map: Page 1 of 10 · 100 assignments");
        for _ in 0..4 {
            click(&mut h, "Next TQFP100 page");
        }
        h.get_by_label("TQFP100 map: Page 5 of 10 · 100 assignments");
        h.get_by_label("PB[19] (#50) → 50");
        click(&mut h, "Next TQFP100 page");
        h.get_by_label("TQFP100 map: Page 6 of 10 · 100 assignments");
        h.get_by_label("PB[18] (#51) → 51");
        click(&mut h, "Hide TQFP100 pad map");

        // Expand unselected FBGA100 and verify terminals 50 and 51 are also inspectable.
        click(&mut h, "Show FBGA100 pad map (100)");
        h.get_by_label("FBGA100 map: Page 1 of 10 · 100 assignments");
        for _ in 0..4 {
            click(&mut h, "Next FBGA100 page");
        }
        h.get_by_label("PB[19] (#50) → E10");
        click(&mut h, "Next FBGA100 page");
        h.get_by_label("PB[18] (#51) → F1");
        click(&mut h, "Hide FBGA100 pad map");

        // Load a second BSDL file that swaps only terminals 50 and 51 in both packages.
        let swapped = load_pin_table_text("synth100-swapped.bsdl".into(), synthetic_two_package_bsdl_with_swap(true)).unwrap();
        assert_eq!(swapped.text, original_tsv);
        let sender = begin_slow_file_load(&mut h);
        sender.send(Ok(Some(swapped))).unwrap();
        h.run();

        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Footprint for TQFP100").click();
        h.run();
        click(&mut h, "bsdl-fixture/tqfp-100 rev 1 (100 pads)");

        // Compact summaries remain identical while the per-package views show the swapped pads.
        h.get_by_label(TQFP_SUMMARY);
        h.get_by_label(FBGA_SUMMARY);

        click(&mut h, "Show TQFP100 pad map (100)");
        for _ in 0..4 {
            click(&mut h, "Next TQFP100 page");
        }
        h.get_by_label("PB[19] (#50) → 51");
        assert!(h.query_by_label("PB[19] (#50) → 50").is_none());
        click(&mut h, "Next TQFP100 page");
        h.get_by_label("PB[18] (#51) → 50");
        assert!(h.query_by_label("PB[18] (#51) → 51").is_none());
        click(&mut h, "Hide TQFP100 pad map");

        click(&mut h, "Show FBGA100 pad map (100)");
        for _ in 0..4 {
            click(&mut h, "Next FBGA100 page");
        }
        h.get_by_label("PB[19] (#50) → F1");
        assert!(h.query_by_label("PB[19] (#50) → E10").is_none());
        click(&mut h, "Next FBGA100 page");
        h.get_by_label("PB[18] (#51) → E10");
        assert!(h.query_by_label("PB[18] (#51) → F1").is_none());
    }

    /// Snapshot state: short host viewport (960x420) scrolled to the dialog footer.
    #[test]
    fn shot_short_host_footer() {
        let viewport_size = egui::vec2(960.0, 420.0);
        let (mut h, _doc_id) = symbol_harness(viewport_size);
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n2,GND,power_in,main,bottom\n".into();
            draft.recompute();
        }
        h.run();
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport_size);
        h.get_by_label("Cancel").scroll_to_me();
        h.run();
        assert!(viewport.contains_rect(h.get_by_label("Cancel").rect()));
        assert!(viewport.contains_rect(h.get_by_label("Stage pin table").rect()));
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: inline Discard / Keep editing question after the header close button is
    /// clicked with unsaved text, with keyboard focus on Keep editing.
    #[test]
    fn shot_discard_question() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n2,GND,power_in,main,bottom\n".into();
            draft.recompute();
        }
        h.run();
        assert_footer_without_discard_question(&h);
        click(&mut h, "Close Pin table preview");
        assert_discard_question(&h, DISCARD_QUESTION);
    }

    /// Snapshot state: keyboard focus on the pin-table source text field reached by Tab from the first control.
    #[test]
    fn shot_keyboard_focus_first_field() {
        let (mut h, _doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let source_id = tab_to_source_field(&mut h);
        assert_eq!(h.ctx.memory(|mem| mem.focused()), Some(source_id));
        assert!(h.ctx.egui_wants_keyboard_input());
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Re-importing a modified CSV against a generated symbol previews exactly the 3 changed pin
    /// names without altering history, then applies them in one undo step that restores the prior names.
    #[test]
    fn dialog_reimport_previews_three_name_changes_and_applies_with_undo() {
        let base_csv = "Number,Name,Type,Unit,Side\n\
                        1,VCC,power_in,power,top\n\
                        2,GND,power_in,power,bottom\n\
                        3,SDA/GPIO2,I/O,io,left\n\
                        4,SCL/GPIO3,I/O,io,left\n\
                        5,TXD,output,io,right\n\
                        6,RXD,input,io,right\n";
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = base_csv.into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        click(&mut h, "Generate symbol");
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));

        // Re-open on the generated symbol: unchanged table reports 0 changes and 6 unchanged pins.
        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        h.run();
        h.get_by_label("Changes against current symbol").scroll_to_me();
        h.run();
        h.get_by_label("No pin changes against the current symbol (6 unchanged).");

        // Change 3 pin names and recompute: history stays untouched and exactly 3 changes preview.
        let before_reimport = history_fingerprint(&h, doc_id);
        let updated_csv = "Number,Name,Type,Unit,Side\n\
                           1,VDD_3V3,power_in,power,top\n\
                           2,GND,power_in,power,bottom\n\
                           3,I2C_SDA,I/O,io,left\n\
                           4,SCL/GPIO3,I/O,io,left\n\
                           5,TXD,output,io,right\n\
                           6,UART_RX,input,io,right\n";
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = updated_csv.into();
            draft.recompute();
            let diff = draft.diff.as_ref().unwrap();
            assert_eq!(diff.changes.len(), 3);
            assert_eq!(diff.modified_count, 3);
            assert_eq!(diff.added_count, 0);
            assert_eq!(diff.removed_count, 0);
            assert_eq!(diff.unchanged_count, 3);
            assert!(!diff.has_terminal_number_changes);
        }
        h.run();
        assert_history_unchanged(&h, doc_id, &before_reimport);
        h.get_by_label("3 changes against the current symbol · 3 modified · 0 added · 0 removed · 3 unchanged").scroll_to_me();
        h.run();
        h.get_by_label("name: VCC → VDD_3V3");
        h.get_by_label("name: SDA/GPIO2 → I2C_SDA");
        h.get_by_label("name: RXD → UART_RX");

        // Apply through Generate symbol and verify one Undo restores the previous pin names.
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        click(&mut h, "Generate symbol");
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));

        let pin_names = |app: &PcbApp| -> std::collections::BTreeMap<String, Option<String>> {
            let item = app.library_editors.documents.get(&doc_id).unwrap().session.snapshot();
            item.objects
                .values()
                .chain(item.other_units.values().flat_map(|unit| unit.values()))
                .filter_map(|primitive| match primitive {
                    pcbcraft_engine::authoring::Primitive::Pin { number, name, .. } => Some((number.clone(), name.clone())),
                    _ => None,
                })
                .collect()
        };
        let after_apply = pin_names(h.state());
        assert_eq!(after_apply.get("1").and_then(Option::as_deref), Some("VDD_3V3"));
        assert_eq!(after_apply.get("3").and_then(Option::as_deref), Some("I2C_SDA"));
        assert_eq!(after_apply.get("6").and_then(Option::as_deref), Some("UART_RX"));

        let rev = h.state().library_editors.documents.get(&doc_id).unwrap().session.revision();
        h.state_mut().library_editors.edit(doc_id, rev, Action::Undo).unwrap();
        let after_undo = pin_names(h.state());
        assert_eq!(after_undo.get("1").and_then(Option::as_deref), Some("VCC"));
        assert_eq!(after_undo.get("3").and_then(Option::as_deref), Some("SDA/GPIO2"));
        assert_eq!(after_undo.get("6").and_then(Option::as_deref), Some("RXD"));
    }

    #[test]
    fn reimport_warns_about_alternates_beyond_the_visible_diff_rows() {
        use pcbcraft_engine::schematic::{AlternatePinFunction, ElectricalType};

        let (mut h, _) = symbol_harness(egui::vec2(1024.0, 820.0));
        let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
            panic!("expected pin table dialog");
        };
        // Added pins fill the inline table before the removed pin is listed.
        draft.raw_text = "Number,Name,Type,Unit,Side\n".into();
        for i in 1..=DIFF_PREVIEW_LIMIT {
            draft.raw_text.push_str(&format!("B{i},IN{i},input,main,left\n"));
        }
        let item = Arc::make_mut(&mut draft.symbol);
        let Some(pcbcraft_engine::authoring::Primitive::Pin { alternates, .. }) = item.objects.get_mut(&1) else {
            panic!("expected default pin 1");
        };
        alternates.push(AlternatePinFunction { name: "UART_TX".into(), electrical_type: ElectricalType::Output });
        draft.recompute();
        h.run();
        h.get_by_label("Changes against current symbol").scroll_to_me();
        h.run();
        h.get_by_label("Generate symbol will remove alternate functions from pins: 1");
    }

    /// Snapshot state: dialog reopened on a generated symbol with the unchanged staged table,
    /// showing zero pin changes against the current symbol.
    #[test]
    fn shot_reimport_diff_no_changes() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = TWO_UNIT_TABLE.into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        click(&mut h, "Generate symbol");
        h.run();

        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        h.run();
        h.get_by_label("No pin changes against the current symbol (4 unchanged).").scroll_to_me();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: dialog reopened on a generated symbol after editing 3 pin names, showing
    /// the 3 modified rows in the Changes against current symbol table.
    #[test]
    fn shot_reimport_diff_changes() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = TWO_UNIT_TABLE.into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        click(&mut h, "Generate symbol");
        h.run();

        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n\
                              1,VDD,power_in,power,top\n\
                              2,GND,power_in,power,bottom\n\
                              3,I2C_SDA,I/O,io,left\n\
                              4,UART_TX,output,io,right\n"
                .into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("3 changes against the current symbol · 3 modified · 0 added · 0 removed · 1 unchanged").scroll_to_me();
        h.run();
        h.get_by_label("name: VCC → VDD");
        h.get_by_label("name: SDA/GPIO2 → I2C_SDA");
        h.get_by_label("name: TXD → UART_TX");
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    /// Snapshot state: dialog showing added and removed terminal numbers with the pin-remap note.
    #[test]
    fn shot_reimport_diff_terminal_numbers() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = TWO_UNIT_TABLE.into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        click(&mut h, "Generate symbol");
        h.run();

        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = "Number,Name,Type,Unit,Side\n\
                              1,VCC,power_in,power,top\n\
                              20,GND,power_in,power,bottom\n\
                              3,SDA/GPIO2,I/O,io,left\n\
                              4,TXD,output,io,right\n"
                .into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("2 changes against the current symbol · 0 modified · 1 added · 1 removed · 3 unchanged").scroll_to_me();
        h.run();
        h.get_by_label("Terminal numbers changed (added or removed). Use Remap pins if renumbering existing terminals for placed copies.");
        assert!(matches!(h.state().dialog, Dialog::LibraryPinTable(_)));
    }

    #[test]
    fn reimport_shows_new_default_and_order_with_unchanged_pins() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
            panic!("expected pin table dialog");
        };
        draft.raw_text = TWO_UNIT_TABLE.into();
        draft.recompute();
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        click(&mut h, "Generate symbol");
        h.run();
        let rev = h.state().library_editors.documents.get(&doc_id).unwrap().session.revision();
        h.state_mut().library_editors.edit(doc_id, rev, Action::SelectUnit { unit: "io".into() }).unwrap();
        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        h.run();
        h.get_by_label("Unit changes only · 4 unchanged pins").scroll_to_me();
        h.run();
        h.get_by_label("Active unit: io → power");
        assert!(h.query_by_label_contains("Default unit:").is_none());

        let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
            panic!("expected pin table dialog");
        };
        let mut rows: Vec<_> = TWO_UNIT_TABLE.lines().collect();
        rows[1..].rotate_left(2);
        draft.raw_text = rows.join("\n");
        draft.recompute();
        h.run();
        h.get_by_label("Unit changes only · 4 unchanged pins").scroll_to_me();
        h.run();
        assert!(h.query_by_label_contains("Active unit:").is_none());
        h.get_by_label("Default unit: power → io");
        h.get_by_label("Unit order: power, io → io, power");
    }

    /// Re-opening on a draft symbol with an extra zero-pin unit shows the removed unit without
    /// claiming no changes and without rendering an empty diff table.
    #[test]
    fn dialog_reimport_reports_removed_zero_pin_unit_without_empty_table() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = TWO_UNIT_TABLE.into();
            draft.recompute();
        }
        h.run();
        h.get_by_label("Generate symbol").scroll_to_me();
        h.run();
        click(&mut h, "Generate symbol");
        h.run();

        let rev = h.state().library_editors.documents.get(&doc_id).unwrap().session.revision();
        h.state_mut().library_editors.edit(doc_id, rev, Action::AddUnit { unit: "aux".into() }).unwrap();

        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        {
            let Dialog::LibraryPinTable(draft) = &h.state().dialog else {
                panic!("expected pin table dialog");
            };
            let diff = draft.diff.as_ref().unwrap();
            assert!(diff.changes.is_empty());
            assert_eq!(diff.removed_units, vec!["aux"]);
            assert!(!diff.is_empty());
        }
        h.run();
        h.get_by_label("Removed units: aux").scroll_to_me();
        h.run();
        h.get_by_label("Unit changes only · 4 unchanged pins");
        assert!(h.query_by_label_contains("No pin changes against the current symbol").is_none());
        assert!(h.query_by_label("No matching items").is_none());
    }

    /// Consolidating or removing a shared multi-unit pin lists all existing units from
    /// `existing_objects` instead of repeating `before.unit`.
    #[test]
    fn format_pin_change_details_lists_all_units_for_shared_multi_unit_pins() {
        let before = PinState {
            number: "1".into(),
            name: Some("VCC".into()),
            electrical_type: pcbcraft_engine::schematic::ElectricalType::PowerIn,
            alternates: Vec::new(),
            unit: "main".into(),
            side: Some(PinSide::Left),
        };
        let after = PinState { unit: "main".into(), ..before.clone() };
        let objects = vec![
            pin_table::ExistingPinRef { unit: "main".into(), object: "10".into() },
            pin_table::ExistingPinRef { unit: "aux".into(), object: "20".into() },
        ];
        let consolidated = PinChange {
            number: "1".into(),
            kind: PinChangeKind::Modified,
            changed_fields: vec![PinFieldChange::Unit],
            before: Some(before.clone()),
            after: Some(after),
            existing_objects: objects.clone(),
        };
        assert_eq!(format_pin_change_details(&consolidated), "unit: main, aux → main");

        let removed = PinChange {
            number: "1".into(),
            kind: PinChangeKind::Removed,
            changed_fields: Vec::new(),
            before: Some(before.clone()),
            after: None,
            existing_objects: objects,
        };
        assert_eq!(format_pin_change_details(&removed), "VCC (Power in, main, aux, Left)");

        let fallback = PinChange {
            number: "1".into(),
            kind: PinChangeKind::Removed,
            changed_fields: Vec::new(),
            before: Some(before),
            after: None,
            existing_objects: Vec::new(),
        };
        assert_eq!(format_pin_change_details(&fallback), "VCC (Power in, main, Left)");
    }

    /// Staging an over-capacity table keeps staging available and explains the capacity limit in
    /// the notice instead of telling the user to click Generate symbol. Staging a fitting table
    /// tells the user to reopen the dialog before generating.
    #[test]
    fn staging_notice_distinguishes_fitting_and_over_capacity_tables() {
        let (mut h, doc_id) = symbol_harness(egui::vec2(1024.0, 820.0));
        let mut oversized = String::from("Number,Name,Type,Unit,Side\n");
        for i in 1..=22 {
            oversized.push_str(&format!("{i},P{i},input,main,left\n"));
        }
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = oversized;
            draft.recompute();
            assert!(draft.generation_error.as_deref().is_some_and(|e| e.contains("Unit 'main' has 22 pins on its left side")));
        }
        h.run();
        h.get_by_label("Stage pin table").scroll_to_me();
        h.run();
        click(&mut h, "Stage pin table");
        assert!(matches!(h.state().dialog, Dialog::None));
        let notice = h.state().library_editors.notice().unwrap().to_owned();
        assert!(notice.contains("Pin table staged (22 pins across 1 unit); no pins were created."), "{notice}");
        assert!(notice.contains("Generate symbol is unavailable: Unit 'main' has 22 pins on its left side"), "{notice}");
        assert!(!notice.contains("click Generate symbol"), "{notice}");

        h.state_mut().begin_library_pin_table(doc_id).unwrap();
        h.run();
        {
            let Dialog::LibraryPinTable(draft) = &mut h.state_mut().dialog else {
                panic!("expected pin table dialog");
            };
            draft.raw_text = TWO_UNIT_TABLE.into();
            draft.recompute();
            assert_eq!(draft.generation_error, None);
        }
        h.run();
        h.get_by_label("Stage pin table").scroll_to_me();
        h.run();
        click(&mut h, "Stage pin table");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(
            h.state().library_editors.notice(),
            Some(
                "Pin table staged (4 pins across 2 units); no pins were created. Reopen the pin table dialog and click Generate symbol to create them."
            )
        );
    }

    /// Generating a replacement symbol from pane B clears primitive and vertex selections in every
    /// retained pane (pane A) because every generated object receives a fresh ID, while preserving
    /// pane A's navigation and any unapplied property fields.
    #[test]
    fn generate_from_pin_table_clears_retained_pane_selections_while_preserving_navigation_and_pending_fields() {
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 820.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), PcbApp::default());
        h.state_mut().new_library_item(Kind::Symbol);
        h.run();
        let doc_id = h.state().library_editors.active.unwrap();
        click(&mut h, "View");
        h.get_by_label("Split library workspace").scroll_to_me();
        h.run();
        click(&mut h, "Split library workspace");
        let panes = h.state().views.hosts[&h.state().views.main].layout.visible_views();
        assert_eq!(panes.len(), 2);
        let (pane_a, pane_b) = (panes[0], panes[1]);
        let ctx = Context::default();

        let existing_pin = {
            let doc = &h.state().library_editors.documents[&doc_id];
            *doc.session.snapshot().objects.keys().next().expect("default symbol primitive")
        };
        h.state_mut()
            .run_window_command(
                &ctx,
                "app.library_view",
                &serde_json::json!({"document": doc_id, "view": pane_a.0, "selected": existing_pin, "zoom_percent": 200}),
            )
            .unwrap();
        h.state_mut().library_editors.documents.get_mut(&doc_id).unwrap().selected_vertex = Some(0);
        // Bind pane B so pane A is parked in `presentations`.
        h.state_mut()
            .run_window_command(&ctx, "app.library_view", &serde_json::json!({"document": doc_id, "view": pane_b.0, "zoom_percent": 100}))
            .unwrap();
        assert_eq!(h.state().inspect_library_view(pane_a).unwrap()["selected"], existing_pin);
        assert_eq!(h.state().inspect_library_view(pane_a).unwrap()["zoom_percent"].as_f64(), Some(200.0));

        let pins = pin_table::preview(TWO_UNIT_TABLE, Delimiter::Auto, true, None).into_import_plan(0).unwrap().pins;
        let revision = h.state().library_editors.documents[&doc_id].session.revision();
        h.state_mut().library_editors.edit(doc_id, revision, Action::GenerateFromPinTable { pins: pins.clone() }).unwrap();

        let inspected_a = h.state().inspect_library_view(pane_a).unwrap();
        assert_eq!(inspected_a["selected"], serde_json::Value::Null);
        assert_eq!(inspected_a["selection"], serde_json::json!([]));
        assert_eq!(inspected_a["zoom_percent"].as_f64(), Some(200.0));

        // Rebinding pane A must not restore the deleted primitive or vertex selection.
        assert_eq!(h.state_mut().bind_library_view(pane_a), Some(doc_id));
        let doc = &h.state().library_editors.documents[&doc_id];
        assert_eq!(doc.selected, None);
        assert!(doc.selection.is_empty());
        assert_eq!(doc.selected_vertex, None);

        // Now select a generated pin in pane A and leave unapplied property fields dirty;
        // generating from pane B still clears pane A's stale selection without silently
        // discarding pane A's draft.
        let new_pin = doc
            .session
            .snapshot()
            .objects
            .iter()
            .find_map(|(&id, primitive)| matches!(primitive, pcbcraft_engine::authoring::Primitive::Pin { .. }).then_some(id))
            .expect("generated pin primitive");
        // Undo removes the generated pin; redo removes the original primitive restored by undo.
        for (action, removed) in [(Action::Undo, new_pin), (Action::Redo, existing_pin)] {
            let doc = h.state_mut().library_editors.documents.get_mut(&doc_id).unwrap();
            assert!(doc.session.snapshot().objects.contains_key(&removed));
            doc.selection = [removed].into_iter().collect();
            doc.selected = Some(removed);
            doc.selected_vertex = Some(0);
            assert_eq!(h.state_mut().bind_library_view(pane_b), Some(doc_id));
            assert_eq!(h.state().inspect_library_view(pane_a).unwrap()["selected"], removed);
            let revision = h.state().library_editors.documents[&doc_id].session.revision();
            h.state_mut().library_editors.edit(doc_id, revision, action).unwrap();
            let inspected = h.state().inspect_library_view(pane_a).unwrap();
            assert_eq!(inspected["selected"], serde_json::Value::Null);
            assert_eq!(inspected["selection"], serde_json::json!([]));
            assert_eq!(inspected["zoom_percent"].as_f64(), Some(200.0));
            assert_eq!(h.state_mut().bind_library_view(pane_a), Some(doc_id));
            let doc = &h.state().library_editors.documents[&doc_id];
            assert!(!doc.session.snapshot().objects.contains_key(&removed));
            assert_eq!(doc.selected, None);
            assert!(doc.selection.is_empty());
            assert_eq!(doc.selected_vertex, None);
        }
        h.state_mut()
            .run_window_command(&ctx, "app.library_view", &serde_json::json!({"document": doc_id, "view": pane_b.0, "properties": false}))
            .unwrap();
        h.state_mut()
            .run_window_command(
                &ctx,
                "app.library_view",
                &serde_json::json!({"document": doc_id, "view": pane_a.0, "selected": new_pin, "properties": true}),
            )
            .unwrap();
        h.run();
        h.get_by_label("Name").click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_label("Name").type_text("Unapplied");
        h.run();
        assert_eq!(h.state_mut().bind_library_view(pane_a), Some(doc_id));
        assert!(h.state().library_editors.documents[&doc_id].pending());
        assert_eq!(h.state().library_editors.documents[&doc_id].selected, Some(new_pin));

        assert_eq!(h.state_mut().bind_library_view(pane_b), Some(doc_id));
        assert_eq!(h.state().inspect_library_view(pane_a).unwrap()["pending_fields"], true);
        let revision = h.state().library_editors.documents[&doc_id].session.revision();
        h.state_mut().library_editors.edit(doc_id, revision, Action::GenerateFromPinTable { pins }).unwrap();

        let inspected_a = h.state().inspect_library_view(pane_a).unwrap();
        assert_eq!(inspected_a["selected"], serde_json::Value::Null);
        assert_eq!(inspected_a["selection"], serde_json::json!([]));
        assert_eq!(inspected_a["pending_fields"], true);
        assert_eq!(inspected_a["zoom_percent"].as_f64(), Some(200.0));
        assert_eq!(h.state_mut().bind_library_view(pane_a), Some(doc_id));
        let doc = &h.state().library_editors.documents[&doc_id];
        assert_eq!(doc.selected, None);
        assert!(doc.selection.is_empty());
        assert_eq!(doc.selected_vertex, None);
        assert!(doc.pending());

        assert_eq!(h.state_mut().bind_library_view(pane_b), Some(doc_id));
        for action in [Action::Undo, Action::Redo] {
            let revision = h.state().library_editors.documents[&doc_id].session.revision();
            h.state_mut().library_editors.edit(doc_id, revision, action).unwrap();
            assert_eq!(h.state().inspect_library_view(pane_a).unwrap()["pending_fields"], true);
        }
    }
}
