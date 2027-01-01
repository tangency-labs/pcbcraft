//! Footprint Editor read-only dialog for checking surface pads against IPC-7351 computed lands.
//!
//! Uses the `library.check_land_pattern_deviation` item handler against the active editor snapshot. Opening, editing inputs, switching
//! presets, paginating or closing this dialog never mutates footprint geometry, document revision
//! or undo history.

#[cfg(target_arch = "wasm32")]
mod browser;

use super::*;
use pcbcraft_chrome::{
    Tokens, automation, controls,
    library_workspace::{self, TableEntry},
    shell, units,
};
use pcbcraft_engine::board::land_pattern::check_authoring_item;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// Number of matched land deviation rows shown per table page.
const ROWS_PER_PAGE: usize = 25;
/// Dialog width in logical points, giving the input grid and 7-column report table room.
const DIALOG_WIDTH: f32 = 880.0;
/// Maximum unmatched pad numbers printed inline before summarizing the remainder.
const MAX_INLINE_UNMATCHED: usize = 16;

/// Cache key covering the footprint revision and every form field so stale results are never displayed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheKey {
    doc_revision: u64,
    family: String,
    density: String,
    nominal_length_mm: String,
    lead_span_min_mm: String,
    lead_span_max_mm: String,
    terminal_length_min_mm: String,
    terminal_length_max_mm: String,
    terminal_width_min_mm: String,
    terminal_width_max_mm: String,
    body_width_min_mm: String,
    body_width_max_mm: String,
    pitch_mm: String,
    pin_count: String,
    fabrication_tol_mm: String,
    placement_tol_mm: String,
    tolerance_mm: String,
}

/// One matched land row parsed from the shared command's JSON reply.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
struct LandRow {
    number: String,
    center_x_nm: i64,
    center_y_nm: i64,
    width_nm: i64,
    height_nm: i64,
    largest_nm: u64,
}

/// Parsed summary and per-land report returned by `library.check_land_pattern_deviation`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
struct ReportView {
    standard_edition: String,
    table: String,
    goals_edition: String,
    outer_nm: i64,
    inner_nm: i64,
    land_width_nm: i64,
    lands: Vec<LandRow>,
    missing: PadList,
    extra: PadList,
    largest_deviation_nm: Option<u64>,
    tolerance_nm: Option<i64>,
    within_tolerance: Option<bool>,
}

impl ReportView {
    /// Extract typed display fields from the canonical `library.check_land_pattern_deviation` reply.
    fn from_reply(reply: &Value) -> Result<Self, String> {
        let standard_edition = reply["standard_edition"].as_str().ok_or("Missing standard_edition in deviation reply.")?.to_owned();
        let pattern = &reply["pattern"];
        let table = pattern["goals"]["table"].as_str().ok_or("Missing goal table in deviation reply.")?.to_owned();
        let goals_edition = pattern["goals"]["edition"].as_str().ok_or("Missing goal edition in deviation reply.")?.to_owned();
        let outer_nm = pattern["outer_nm"].as_i64().ok_or("Missing outer_nm in deviation reply.")?;
        let inner_nm = pattern["inner_nm"].as_i64().ok_or("Missing inner_nm in deviation reply.")?;
        let land_width_nm = pattern["land_width_nm"].as_i64().ok_or("Missing land_width_nm in deviation reply.")?;
        let report = &reply["report"];
        let lands_raw = report["lands"].as_array().ok_or("Missing lands array in deviation reply.")?;
        let mut lands = Vec::with_capacity(lands_raw.len());
        for entry in lands_raw {
            let number = entry["number"].as_str().ok_or("Missing pad number in deviation row.")?.to_owned();
            let center_x_nm = entry["center_x_nm"].as_i64().ok_or("Missing center_x_nm in deviation row.")?;
            let center_y_nm = entry["center_y_nm"].as_i64().ok_or("Missing center_y_nm in deviation row.")?;
            let width_nm = entry["width_nm"].as_i64().ok_or("Missing width_nm in deviation row.")?;
            let height_nm = entry["height_nm"].as_i64().ok_or("Missing height_nm in deviation row.")?;
            let largest_nm = center_x_nm.unsigned_abs().max(center_y_nm.unsigned_abs()).max(width_nm.unsigned_abs()).max(height_nm.unsigned_abs());
            lands.push(LandRow { number, center_x_nm, center_y_nm, width_nm, height_nm, largest_nm });
        }
        let strings = |value: &Value| -> Vec<String> {
            value.as_array().map(|arr| arr.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect()).unwrap_or_default()
        };
        let missing = PadList::new(&strings(&report["missing"]));
        let extra = PadList::new(&strings(&report["extra"]));
        let largest_deviation_nm = reply.get("largest_deviation_nm").and_then(Value::as_u64);
        let tolerance_nm = reply.get("tolerance_nm").and_then(Value::as_i64);
        let within_tolerance = reply.get("within_tolerance").and_then(Value::as_bool);
        Ok(Self {
            standard_edition,
            table,
            goals_edition,
            outer_nm,
            inner_nm,
            land_width_nm,
            lands,
            missing,
            extra,
            largest_deviation_nm,
            tolerance_nm,
            within_tolerance,
        })
    }
}

type ReportResult = Result<ReportView, String>;

/// Dialog-owned state for the read-only IPC-7351 land pattern deviation checker.
#[derive(Debug)]
pub(crate) struct Draft {
    pub(super) document: u64,
    family: String,
    density: String,
    nominal_length_mm: String,
    lead_span_min_mm: String,
    lead_span_max_mm: String,
    terminal_length_min_mm: String,
    terminal_length_max_mm: String,
    terminal_width_min_mm: String,
    terminal_width_max_mm: String,
    body_width_min_mm: String,
    body_width_max_mm: String,
    pitch_mm: String,
    pin_count: String,
    fabrication_tol_mm: String,
    placement_tol_mm: String,
    tolerance_mm: String,
    page: usize,
    cache: Option<(CacheKey, ReportResult)>,
    pending: Option<(CacheKey, Receiver<ReportResult>)>,
    #[cfg(target_arch = "wasm32")]
    browser_job: Option<browser::Running>,
    initial: bool,
}

impl Draft {
    /// The dialog's Close target `land_pattern:<document>:close`, which `editor.inspect` reports
    /// as its dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("land_pattern:{}:close", self.document)
    }

    /// Open a read-only land pattern deviation checker for `doc`, pre-filling an example
    /// package preset matching whether the footprint has more than two pads.
    pub(super) fn new(document: u64, doc: &Document) -> Self {
        let pad_count =
            doc.session.snapshot().objects.values().filter(|p| matches!(p, pcbcraft_engine::authoring::Primitive::Pad { .. })).take(3).count();
        let mut draft = Self {
            document,
            family: String::new(),
            density: "b".into(),
            nominal_length_mm: String::new(),
            lead_span_min_mm: String::new(),
            lead_span_max_mm: String::new(),
            terminal_length_min_mm: String::new(),
            terminal_length_max_mm: String::new(),
            terminal_width_min_mm: String::new(),
            terminal_width_max_mm: String::new(),
            body_width_min_mm: String::new(),
            body_width_max_mm: String::new(),
            pitch_mm: String::new(),
            pin_count: String::new(),
            fabrication_tol_mm: "0.10".into(),
            placement_tol_mm: "0.05".into(),
            tolerance_mm: String::new(),
            page: 0,
            cache: None,
            pending: None,
            #[cfg(target_arch = "wasm32")]
            browser_job: None,
            initial: true,
        };
        if pad_count > 2 {
            draft.apply_soic8_preset();
        } else {
            draft.apply_chip_0603_preset();
        }
        draft
    }

    /// Populate synthetic 1608 metric (0603 inch) chip package dimensions as a starting example.
    fn apply_chip_0603_preset(&mut self) {
        self.family = "chip".into();
        self.density = "b".into();
        self.nominal_length_mm = "1.60".into();
        self.lead_span_min_mm = "1.50".into();
        self.lead_span_max_mm = "1.70".into();
        self.terminal_length_min_mm = "0.20".into();
        self.terminal_length_max_mm = "0.50".into();
        self.terminal_width_min_mm = "0.70".into();
        self.terminal_width_max_mm = "0.90".into();
        self.body_width_min_mm.clear();
        self.body_width_max_mm.clear();
        self.pitch_mm.clear();
        self.pin_count.clear();
        self.fabrication_tol_mm = "0.10".into();
        self.placement_tol_mm = "0.05".into();
        self.page = 0;
    }

    /// Populate synthetic SOIC-8 (3.9 mm body, 1.27 mm pitch) package dimensions as a starting example.
    fn apply_soic8_preset(&mut self) {
        self.family = "gull_wing".into();
        self.density = "b".into();
        self.nominal_length_mm.clear();
        self.lead_span_min_mm = "5.80".into();
        self.lead_span_max_mm = "6.20".into();
        self.terminal_length_min_mm = "0.40".into();
        self.terminal_length_max_mm = "1.27".into();
        self.terminal_width_min_mm = "0.31".into();
        self.terminal_width_max_mm = "0.51".into();
        self.body_width_min_mm = "3.80".into();
        self.body_width_max_mm = "4.00".into();
        self.pitch_mm = "1.27".into();
        self.pin_count = "8".into();
        self.fabrication_tol_mm = "0.10".into();
        self.placement_tol_mm = "0.05".into();
        self.page = 0;
    }

    /// Snapshot every input that determines the cached deviation report.
    fn cache_key(&self, doc_revision: u64) -> CacheKey {
        CacheKey {
            doc_revision,
            family: self.family.clone(),
            density: self.density.clone(),
            nominal_length_mm: self.nominal_length_mm.clone(),
            lead_span_min_mm: self.lead_span_min_mm.clone(),
            lead_span_max_mm: self.lead_span_max_mm.clone(),
            terminal_length_min_mm: self.terminal_length_min_mm.clone(),
            terminal_length_max_mm: self.terminal_length_max_mm.clone(),
            terminal_width_min_mm: self.terminal_width_min_mm.clone(),
            terminal_width_max_mm: self.terminal_width_max_mm.clone(),
            body_width_min_mm: self.body_width_min_mm.clone(),
            body_width_max_mm: self.body_width_max_mm.clone(),
            pitch_mm: self.pitch_mm.clone(),
            pin_count: self.pin_count.clone(),
            fabrication_tol_mm: self.fabrication_tol_mm.clone(),
            placement_tol_mm: self.placement_tol_mm.clone(),
            tolerance_mm: self.tolerance_mm.clone(),
        }
    }

    /// Build the canonical JSON parameter object for `library.check_land_pattern_deviation`.
    fn build_command_params(&self) -> Result<Value, String> {
        let mm = |label: &str, text: &str| units::parse_length(text, units::Unit::Mm).map_err(|error| format!("{label}: {error}"));
        let mut input = serde_json::Map::new();
        input.insert("family".into(), json!(self.family));
        input.insert("density".into(), json!(self.density));
        input.insert(
            "lead_span".into(),
            json!({
                "min_nm": mm("Lead span L min (mm)", &self.lead_span_min_mm)?,
                "max_nm": mm("Lead span L max (mm)", &self.lead_span_max_mm)?,
            }),
        );
        input.insert(
            "terminal_length".into(),
            json!({
                "min_nm": mm("Terminal length T min (mm)", &self.terminal_length_min_mm)?,
                "max_nm": mm("Terminal length T max (mm)", &self.terminal_length_max_mm)?,
            }),
        );
        input.insert(
            "terminal_width".into(),
            json!({
                "min_nm": mm("Terminal width W min (mm)", &self.terminal_width_min_mm)?,
                "max_nm": mm("Terminal width W max (mm)", &self.terminal_width_max_mm)?,
            }),
        );
        input.insert("fabrication_tolerance_nm".into(), json!(mm("Fabrication tolerance F (mm)", &self.fabrication_tol_mm)?));
        input.insert("placement_tolerance_nm".into(), json!(mm("Placement tolerance P (mm)", &self.placement_tol_mm)?));

        if self.family == "chip" {
            input.insert("nominal_length_nm".into(), json!(mm("Nominal length (mm)", &self.nominal_length_mm)?));
        } else if self.family == "gull_wing" {
            input.insert("pitch_nm".into(), json!(mm("Pitch (mm)", &self.pitch_mm)?));
            let pins = self.pin_count.trim().parse::<u16>().map_err(|_| "Pin count must be an even whole number between 2 and 1024.".to_owned())?;
            input.insert("pin_count".into(), json!(pins));
            let has_min = !self.body_width_min_mm.trim().is_empty();
            let has_max = !self.body_width_max_mm.trim().is_empty();
            if has_min || has_max {
                if !(has_min && has_max) {
                    return Err("Body width A (mm): provide both min and max, or leave both blank.".into());
                }
                input.insert(
                    "body_width".into(),
                    json!({
                        "min_nm": mm("Body width A min (mm)", &self.body_width_min_mm)?,
                        "max_nm": mm("Body width A max (mm)", &self.body_width_max_mm)?,
                    }),
                );
            }
        }

        let mut params = serde_json::Map::new();
        params.insert("input".into(), Value::Object(input));
        if !self.tolerance_mm.trim().is_empty() {
            let tol_nm = mm("Max deviation limit (mm)", &self.tolerance_mm)?;
            if tol_nm < 0 {
                return Err("Max deviation limit (mm) must not be negative.".into());
            }
            params.insert("tolerance_nm".into(), json!(tol_nm));
        }
        Ok(Value::Object(params))
    }

    /// Run once on open and thereafter only by request. Editing invalidates both successful
    /// reports and errors. At most one immutable snapshot is being checked per dialog.
    fn refresh(&mut self, ctx: &Context, doc: &Document, requested: bool) {
        let key = self.cache_key(doc.session.revision());
        if self.cache.as_ref().is_some_and(|(cached, _)| *cached != key) {
            self.cache = None;
        }
        if let Some((started, receiver)) = &self.pending {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("Footprint check stopped before returning a report.".into()),
            };
            if *started == key {
                self.cache = Some((key.clone(), result));
            }
            self.pending = None;
            #[cfg(target_arch = "wasm32")]
            {
                self.browser_job = None;
            }
        }
        if !std::mem::take(&mut self.initial) && !requested {
            return;
        }
        let params = match self.build_command_params() {
            Ok(params) => params,
            Err(message) => {
                self.cache = Some((key, Err(message)));
                return;
            }
        };
        self.cache = None;
        let snapshot = doc.session.snapshot();
        let (sender, receiver) = channel();
        let ctx = ctx.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let run = move || {
            let result =
                check_authoring_item(&snapshot, &params["input"], params.get("tolerance_nm")).and_then(|reply| ReportView::from_reply(&reply));
            let _ = sender.send(result);
            ctx.request_repaint();
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Err(error) = std::thread::Builder::new().name("check-land-pattern".into()).spawn(run) {
            self.cache = Some((key, Err(error.to_string())));
            return;
        }
        #[cfg(target_arch = "wasm32")]
        match browser::start(&snapshot, &params, sender, ctx) {
            Ok(job) => self.browser_job = Some(job),
            Err(message) => {
                self.cache = Some((key, Err(message)));
                return;
            }
        }
        self.pending = Some((key, receiver));
    }

    /// Read the most recently computed result without cloning on idle frames.
    fn report(&self) -> Option<&Result<ReportView, String>> {
        self.cache.as_ref().map(|(_, result)| result)
    }
}

/// Format a nanometer dimension in millimeters with 3 decimal places (1 µm resolution).
fn format_mm(nm: i64) -> String {
    format!("{:.3} mm", nm as f64 / 1_000_000.0)
}

/// Format a signed nanometer deviation in millimeters with 4 decimal places (0.1 µm resolution),
/// preserving an explicit sign for non-zero deltas.
fn format_signed_mm(nm: i64) -> String {
    if nm == 0 {
        return "0.0000".into();
    }
    let sign = if nm > 0 { "+" } else { "-" };
    let mag = nm.unsigned_abs() as f64 / 1_000_000.0;
    format!("{sign}{mag:.4}")
}

/// Format an unsigned nanometer magnitude in millimeters with 4 decimal places.
fn format_mag_mm(nm: u64) -> String {
    format!("{:.4}", nm as f64 / 1_000_000.0)
}

/// Prepare summaries and hover text only once, while building the report.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
struct PadList {
    count: usize,
    inline: String,
    full: String,
}

impl PadList {
    fn new(pads: &[String]) -> Self {
        let count = pads.len();
        let full = pads.join(", ");
        let inline = if count <= MAX_INLINE_UNMATCHED {
            full.clone()
        } else {
            format!("{} · +{} more", pads[..MAX_INLINE_UNMATCHED].join(", "), count - MAX_INLINE_UNMATCHED)
        };
        Self { count, inline, full }
    }
}

/// Labelled single-line text field with a generous label column and stable live MCP handle.
fn mm_field(ui: &mut Ui, label: &str, tip: &str, value: &mut String, handle: String) -> egui::Response {
    let t = Tokens::get();
    ui.horizontal(|ui| {
        let label_resp = ui.add_sized(egui::vec2(132.0, t.control_height), egui::Label::new(label).halign(egui::Align::Min)).on_hover_text(tip);
        let response = controls::text(ui, value).labelled_by(label_resp.id).on_hover_text(tip);
        automation::publish(ui, &response, handle);
        response
    })
    .inner
}

/// Build table entries for one page of matched land deviations.
/// `library_workspace::table` automatically truncates long cells and attaches hover tooltips.
fn table_entries(report: &ReportView, page: usize) -> Vec<TableEntry> {
    let start = page.saturating_mul(ROWS_PER_PAGE);
    let end = (start + ROWS_PER_PAGE).min(report.lands.len());
    report.lands[start..end]
        .iter()
        .map(|row| {
            let status = match report.tolerance_nm.and_then(|limit| u64::try_from(limit).ok()) {
                Some(limit) if row.largest_nm <= limit => "Within".to_owned(),
                Some(_) => "Exceeds".to_owned(),
                None if row.largest_nm == 0 => "Exact".to_owned(),
                None => format!("Δ {} mm", format_mag_mm(row.largest_nm)),
            };
            TableEntry {
                key: row.number.clone(),
                selected: false,
                branch: None,
                nested: false,
                cells: vec![
                    row.number.clone(),
                    format_signed_mm(row.center_x_nm),
                    format_signed_mm(row.center_y_nm),
                    format_signed_mm(row.width_nm),
                    format_signed_mm(row.height_nm),
                    format_mag_mm(row.largest_nm),
                    status,
                ],
            }
        })
        .collect()
}

impl Document {
    /// Render the compact Land pattern summary section inside Footprint Definition properties
    /// (when no individual primitive is selected).
    pub(super) fn land_pattern_summary_section(&mut self, ui: &mut Ui, scope: &str) {
        properties::section(ui, "Land pattern");
        ui.label(shell::dim("Compare surface pads · IPC-7351"));
        if controls::named_button(ui, !self.pending(), "Check land pattern…", format!("{scope}:land_pattern")).clicked() {
            self.land_pattern_requested = true;
        }
    }
}

impl PcbApp {
    /// Open the read-only IPC-7351 land pattern deviation dialog for an open footprint document
    /// without changing its revision or undo history.
    pub(super) fn begin_library_land_pattern(&mut self, document: u64) -> Result<(), String> {
        let doc = self.library_editors.documents.get(&document).ok_or("Unknown library document ID.")?;
        if doc.session.snapshot().kind != Kind::Footprint {
            return Err("Land pattern deviation check applies only to footprint definitions.".into());
        }
        self.dialog = Dialog::LibraryLandPattern(Box::new(Draft::new(document, doc)));
        Ok(())
    }

    /// Render the read-only IPC-7351 land pattern deviation dialog in the Footprint Editor.
    pub(crate) fn library_land_pattern_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        let scope = format!("land_pattern:{}", draft.document);
        let tokens = Tokens::get();
        let mut close = false;

        let dismissed = shell::scrolling_dialog_width(ctx, "library_land_pattern", "Check land pattern deviation", DIALOG_WIDTH, |ui| {
            ui.label(shell::dim(
                "Compare this footprint's surface pads against IPC-7351 lands computed from package limits. Read-only: never modifies pads or undo history.",
            ));
            ui.add_space(tokens.space_8);

            // Package presets and family/density selectors
            library_workspace::heading(ui, "Package inputs");
            ui.horizontal_wrapped(|ui| {
                ui.label(shell::dim("Examples:"));
                if controls::named_button(ui, true, "0603 chip example", format!("{scope}:preset:chip_0603")).clicked() {
                    draft.apply_chip_0603_preset();
                }
                if controls::named_button(ui, true, "SOIC-8 example", format!("{scope}:preset:soic8")).clicked() {
                    draft.apply_soic8_preset();
                }
            });
            ui.add_space(tokens.space_4);

            ui.columns(2, |cols| {
                properties::named_choice(
                    &mut cols[0],
                    "Family",
                    egui::Id::unique("land_pattern_family"),
                    &mut draft.family,
                    &[("chip", "Chip (two-terminal)".into()), ("gull_wing", "Gull-wing (two-row)".into())],
                    &format!("{scope}:family"),
                );
                properties::named_choice(
                    &mut cols[1],
                    "Density",
                    egui::Id::unique("land_pattern_density"),
                    &mut draft.density,
                    &[("a", "Level A (most)".into()), ("b", "Level B (nominal)".into()), ("c", "Level C (least)".into())],
                    &format!("{scope}:density"),
                );
            });
            ui.add_space(tokens.space_4);

            ui.columns(2, |cols| {
                mm_field(
                    &mut cols[0],
                    "Lead span L min (mm)",
                    "Minimum overall terminal-to-terminal length L or gull-wing lead span.",
                    &mut draft.lead_span_min_mm,
                    format!("{scope}:lead_span_min"),
                );
                mm_field(
                    &mut cols[0],
                    "Lead span L max (mm)",
                    "Maximum overall terminal-to-terminal length L or gull-wing lead span.",
                    &mut draft.lead_span_max_mm,
                    format!("{scope}:lead_span_max"),
                );
                mm_field(
                    &mut cols[0],
                    "Terminal T min (mm)",
                    "Minimum length T of one terminal or lead foot.",
                    &mut draft.terminal_length_min_mm,
                    format!("{scope}:terminal_length_min"),
                );
                mm_field(
                    &mut cols[0],
                    "Terminal T max (mm)",
                    "Maximum length T of one terminal or lead foot.",
                    &mut draft.terminal_length_max_mm,
                    format!("{scope}:terminal_length_max"),
                );
                mm_field(
                    &mut cols[0],
                    "Width W min (mm)",
                    "Minimum width W of one terminal or lead.",
                    &mut draft.terminal_width_min_mm,
                    format!("{scope}:terminal_width_min"),
                );
                mm_field(
                    &mut cols[0],
                    "Width W max (mm)",
                    "Maximum width W of one terminal or lead.",
                    &mut draft.terminal_width_max_mm,
                    format!("{scope}:terminal_width_max"),
                );

                if draft.family == "chip" {
                    mm_field(
                        &mut cols[1],
                        "Nominal L (mm)",
                        "Nominal metric size-code body length (e.g. 1.60 mm for 1608 / 0603) selecting Table 3-5 vs 3-6.",
                        &mut draft.nominal_length_mm,
                        format!("{scope}:nominal_length"),
                    );
                } else {
                    mm_field(&mut cols[1], "Pitch (mm)", "Lead pitch along each gull-wing row (mm).", &mut draft.pitch_mm, format!("{scope}:pitch"));
                    mm_field(
                        &mut cols[1],
                        "Pin count",
                        "Total lead count, even integer from 2 to 1024.",
                        &mut draft.pin_count,
                        format!("{scope}:pin_count"),
                    );
                    mm_field(
                        &mut cols[1],
                        "Body A min (mm)",
                        "Optional minimum body width A (required when T tolerance is at most 0.5 mm).",
                        &mut draft.body_width_min_mm,
                        format!("{scope}:body_width_min"),
                    );
                    mm_field(
                        &mut cols[1],
                        "Body A max (mm)",
                        "Optional maximum body width A (required when T tolerance is at most 0.5 mm).",
                        &mut draft.body_width_max_mm,
                        format!("{scope}:body_width_max"),
                    );
                }
                mm_field(
                    &mut cols[1],
                    "Fab tol F (mm)",
                    "PCB land fabrication tolerance F (mm).",
                    &mut draft.fabrication_tol_mm,
                    format!("{scope}:fabrication_tol"),
                );
                mm_field(
                    &mut cols[1],
                    "Place tol P (mm)",
                    "Placement accuracy P as diameter of true position (mm).",
                    &mut draft.placement_tol_mm,
                    format!("{scope}:placement_tol"),
                );
                mm_field(
                    &mut cols[1],
                    "Check limit (mm)",
                    "Optional maximum allowed deviation (mm). Leave blank to report deviations without pass/fail.",
                    &mut draft.tolerance_mm,
                    format!("{scope}:tolerance"),
                );
            });

            ui.add_space(tokens.space_12);
            library_workspace::heading(ui, "Deviation report");
            ui.label(shell::dim(
                "Compared in the footprint's drawn frame against IPC-7351 zero orientation (orientation.zero is not read). Deltas are existing minus computed.",
            ));
            ui.add_space(tokens.space_4);

            let Some(doc) = self.library_editors.documents.get(&draft.document) else {
                ui.label(shell::error("The footprint document is no longer open."));
                return;
            };
            let requested = controls::named_button(ui, draft.pending.is_none(), "Run check", format!("{scope}:run")).clicked();
            draft.refresh(ctx, doc, requested);

            let mut page = draft.page;
            match draft.report() {
                None => {
                    ui.label(shell::dim(if draft.pending.is_some() {
                        "Checking footprint…"
                    } else {
                        "Inputs changed. Run check for a new report."
                    }));
                }
                Some(Err(message)) => {
                    ui.label(shell::error(message));
                }
                Some(Ok(report)) => {
                    // Name the goal table's edition only where it differs from that of the equations.
                    let table = if report.goals_edition == report.standard_edition {
                        format!("Table {}", report.table)
                    } else {
                        format!("{} Table {}", report.goals_edition, report.table)
                    };
                    ui.label(format!(
                        "{} · {table} · Zmax {} · Gmin {} · Xmax {}",
                        report.standard_edition,
                        format_mm(report.outer_nm),
                        format_mm(report.inner_nm),
                        format_mm(report.land_width_nm),
                    ));
                    let max_summary = report.largest_deviation_nm.map_or_else(|| "none".to_owned(), |nm| format!("{nm} nm"));
                    ui.label(format!(
                        "{} matched · {} missing · {} extra · Max Δ {}",
                        report.lands.len(),
                        report.missing.count,
                        report.extra.count,
                        max_summary,
                    ));

                    if let (Some(limit_nm), Some(within)) = (report.tolerance_nm, report.within_tolerance) {
                        let status_text = if within {
                            format!("Pass: all pads matched and within {limit_nm} nm limit.")
                        } else {
                            format!("Exceeds {limit_nm} nm limit (or unmatched pads present).")
                        };
                        if within {
                            ui.label(shell::dim(status_text));
                        } else {
                            ui.label(shell::error(status_text));
                        }
                    }

                    if report.missing.count != 0 {
                        ui.label(shell::error(format!("Missing pads ({}): {}", report.missing.count, report.missing.inline))).on_hover_ui(|ui| {
                            ui.label(&report.missing.full);
                        });
                    }
                    if report.extra.count != 0 {
                        ui.label(shell::dim(format!("Extra pads ({}): {}", report.extra.count, report.extra.inline))).on_hover_ui(|ui| {
                            ui.label(&report.extra.full);
                        });
                    }

                    if !report.lands.is_empty() {
                        ui.add_space(tokens.space_4);
                        let pages = report.lands.len().div_ceil(ROWS_PER_PAGE).max(1);
                        page = page.min(pages.saturating_sub(1));
                        ui.horizontal_wrapped(|ui| {
                            if controls::named_button(ui, page > 0, "Previous", format!("{scope}:previous")).clicked() {
                                page = page.saturating_sub(1);
                            }
                            ui.label(shell::dim(format!("Page {} of {} · {} matched", page + 1, pages, report.lands.len())));
                            if controls::named_button(ui, page + 1 < pages, "Next", format!("{scope}:next")).clicked() {
                                page = page.saturating_add(1);
                            }
                        });

                        let rows = table_entries(report, page);
                        ui.allocate_ui(egui::vec2(ui.available_width(), 220.0), |ui| {
                            ui.push_id(("land_pattern_deviation_rows", page), |ui| {
                                library_workspace::table(
                                    ui,
                                    &["Pad", "ΔX (mm)", "ΔY (mm)", "ΔWidth (mm)", "ΔHeight (mm)", "Max Δ (mm)", "Status"],
                                    &rows,
                                    |_| {},
                                );
                            });
                        });
                    }
                }
            }
            draft.page = page;

            ui.add_space(tokens.space_12);
            ui.separator();
            ui.horizontal(|ui| {
                if controls::named_button(ui, true, "Close", draft.dismiss_target()).clicked() {
                    close = true;
                }
            });
        });

        if close || dismissed {
            return;
        }
        self.dialog = Dialog::LibraryLandPattern(draft);
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::tests::click;
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::board::definition::{CopperBinding, PadShape, RectPad};
    use pcbcraft_engine::schematic::Point;

    fn history_fingerprint(h: &Harness<'_, PcbApp>, doc_id: u64) -> (Value, std::sync::Arc<Item>, Value) {
        let session = &h.state().library_editors.documents.get(&doc_id).unwrap().session;
        (session.inspect(), session.snapshot(), h.state().session.inspect())
    }

    fn assert_history_unchanged(h: &Harness<'_, PcbApp>, doc_id: u64, before: &(Value, std::sync::Arc<Item>, Value)) {
        let after = history_fingerprint(h, doc_id);
        assert_eq!(after.0, before.0);
        assert!(std::sync::Arc::ptr_eq(&after.1, &before.1));
        assert_eq!(after.2, before.2);
    }

    fn await_report(h: &mut Harness<'_, PcbApp>) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            h.step();
            if matches!(&h.state().dialog, Dialog::LibraryLandPattern(draft) if draft.report().is_some()) {
                h.run();
                break;
            }
            assert!(std::time::Instant::now() < until, "no checker reply");
            std::thread::yield_now();
        }
    }

    fn rerun(h: &mut Harness<'_, PcbApp>) {
        h.run();
        assert!(matches!(&h.state().dialog, Dialog::LibraryLandPattern(draft) if draft.report().is_none() && draft.pending.is_none()));
        click(h, "Run check");
        await_report(h);
    }

    fn open_builtin_footprint(id: &str) -> (Harness<'static, PcbApp>, u64) {
        let mut app = PcbApp::default();
        let revision = if id == "resistor-0603" { 4 } else { 1 };
        let definition = app.session.libraries().footprint("basic-components", id, revision).unwrap();
        let mut item = Item::from_footprint(&definition).unwrap();
        item.license = "Not recorded".into();
        assert!(item.encode().is_err());
        let doc_id = app.library_editors.open(item, false).unwrap();
        app.place_library_document(&Context::default(), doc_id, pcbcraft_chrome::workspace::Placement::Here).unwrap();
        app.begin_library_land_pattern(doc_id).unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1100.0, 900.0))
            .with_context_setup(pcbcraft_chrome::install)
            .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        await_report(&mut h);
        (h, doc_id)
    }

    /// Opening the checker on the built-in 0603 resistor computes the exact same report as the
    /// shared `library.check_land_pattern_deviation` command and leaves history untouched.
    #[test]
    fn resistor_0603_report_matches_shared_command_and_is_read_only() {
        let (mut h, doc_id) = open_builtin_footprint("resistor-0603");
        let before = history_fingerprint(&h, doc_id);
        let Dialog::LibraryLandPattern(draft) = &h.state().dialog else {
            panic!("expected land pattern dialog");
        };
        let report = draft.report().unwrap().as_ref().unwrap().clone();
        assert_eq!(report.table, "3-5");
        assert_eq!(report.lands.len(), 2);
        assert_eq!(report.lands[0].center_x_nm, 3_997);
        assert_eq!(report.lands[0].width_nm, -171_135);
        assert_eq!(report.lands[0].height_nm, 70_871);
        assert_eq!(report.largest_deviation_nm, Some(171_135));
        assert_eq!((report.missing.count, report.extra.count), (0, 0));

        let mut params = draft.build_command_params().unwrap();
        params["item"] = serde_json::to_value(before.1.as_ref()).unwrap();
        let reply = h.state_mut().session.execute(pcbcraft_engine::library::sources::CHECK_LAND_PATTERN_DEVIATION, &params).unwrap();
        assert_eq!(report, ReportView::from_reply(&reply).unwrap());

        // Editing hides the old result until the next check, even for valid inputs.
        if let Dialog::LibraryLandPattern(draft) = &mut h.state_mut().dialog {
            draft.tolerance_mm = "0.171135".into();
        }
        rerun(&mut h);
        h.get_by_label("Pass: all pads matched and within 171135 nm limit.");
        h.get_by_label("2 matched · 0 missing · 0 extra · Max Δ 171135 nm");
        if let Dialog::LibraryLandPattern(draft) = &h.state().dialog {
            let report = draft.report().unwrap().as_ref().unwrap();
            assert_eq!(report.within_tolerance, Some(true));
        }

        if let Dialog::LibraryLandPattern(draft) = &mut h.state_mut().dialog {
            draft.tolerance_mm = "0.171134".into();
        }
        rerun(&mut h);
        h.get_by_label("Exceeds 171134 nm limit (or unmatched pads present).");
        if let Dialog::LibraryLandPattern(draft) = &h.state().dialog {
            let report = draft.report().unwrap().as_ref().unwrap();
            assert_eq!(report.within_tolerance, Some(false));
        }

        // An older worker reply arriving after a field edit cannot restore the old report.
        if let Dialog::LibraryLandPattern(draft) = &mut h.state_mut().dialog {
            let (old_key, old_result) = draft.cache.take().unwrap();
            let (tx, rx) = channel();
            draft.pending = Some((old_key, rx));
            draft.tolerance_mm = "-".into();
            tx.send(old_result).unwrap();
        }
        rerun(&mut h);
        assert!(matches!(&h.state().dialog, Dialog::LibraryLandPattern(draft) if matches!(draft.report(), Some(Err(_)))));
        assert_history_unchanged(&h, doc_id, &before);
        if let Dialog::LibraryLandPattern(draft) = &mut h.state_mut().dialog {
            draft.tolerance_mm.clear();
        }
        h.run();

        // Switching to SOIC-8 preset updates the report cleanly (6 missing pads on a 2-pad chip).
        click(&mut h, "SOIC-8 example");
        rerun(&mut h);
        if let Dialog::LibraryLandPattern(draft) = &h.state().dialog {
            let report = draft.report().unwrap().as_ref().unwrap();
            assert_eq!(report.table, "3-2");
            assert_eq!(report.lands.len(), 2);
            assert_eq!(report.missing.count, 6);
            assert_eq!(report.missing.full, "3, 4, 5, 6, 7, 8");
        }

        assert_history_unchanged(&h, doc_id, &before);
        click(&mut h, "Close");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_history_unchanged(&h, doc_id, &before);
    }

    /// Invalid dimensions and uncomparable pads surface clear errors instead of silently succeeding.
    #[test]
    fn invalid_inputs_and_angled_pads_report_errors() {
        let (mut h, doc_id) = open_builtin_footprint("soic8");
        let before = history_fingerprint(&h, doc_id);
        if let Dialog::LibraryLandPattern(draft) = &h.state().dialog {
            let report = draft.report().unwrap().as_ref().unwrap();
            assert_eq!(report.lands.len(), 8);
            assert_eq!(report.largest_deviation_nm, Some(418_515));
        }

        // Reversed limits fail validation clearly.
        if let Dialog::LibraryLandPattern(draft) = &mut h.state_mut().dialog {
            draft.lead_span_min_mm = "7.00".into();
            draft.lead_span_max_mm = "6.00".into();
        }
        rerun(&mut h);
        assert_history_unchanged(&h, doc_id, &before);
        if let Dialog::LibraryLandPattern(draft) = &h.state().dialog {
            let err = draft.report().unwrap().as_ref().unwrap_err();
            assert!(err.contains("exceeds its maximum"), "{err}");
        }

        // Footprint with a 45° pad surfaces the engine deviation refusal.
        let mut app = PcbApp::default();
        app.new_library_item(Kind::Footprint);
        let doc_id = app.library_editors.active.unwrap();
        let pad45 = pcbcraft_engine::authoring::Primitive::Pad {
            pad: RectPad {
                number: "1".into(),
                center: Point { x_nm: -750_000, y_nm: 0 },
                width_nm: 900_000,
                height_nm: 900_000,
                rotation: 45,
                shape: PadShape::Rectangle,
                copper: CopperBinding::ComponentSide,
                corner_radius_nm: 0,
                drill_nm: None,
                plated_slot: None,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
                castellated: false,
                finished_hole: None,
            },
        };
        let rev = app.library_editors.documents.get(&doc_id).unwrap().session.revision();
        app.library_editors.edit(doc_id, rev, Action::ReplaceMany { primitives: [(1, pad45)].into_iter().collect() }).unwrap();
        app.begin_library_land_pattern(doc_id).unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1100.0, 900.0))
            .with_context_setup(pcbcraft_chrome::install)
            .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        await_report(&mut h);
        if let Dialog::LibraryLandPattern(draft) = &h.state().dialog {
            let err = draft.report().unwrap().as_ref().unwrap_err();
            assert!(err.contains("45°"), "{err}");
        }
    }

    /// Large multi-pin footprints paginate cleanly and symbol documents are refused.
    #[test]
    fn large_pin_count_paginates_and_symbols_are_refused() {
        let mut app = PcbApp::default();
        app.new_library_item(Kind::Symbol);
        let sym_id = app.library_editors.active.unwrap();
        assert!(app.begin_library_land_pattern(sym_id).is_err());

        let mut definition = (*app.session.libraries().footprint("basic-components", "soic8", 1).unwrap()).clone();
        let template = definition.pads[0].clone();
        definition.pads = (1..=60)
            .map(|i| RectPad {
                number: i.to_string(),
                center: Point { x_nm: if i <= 30 { -3_000_000 } else { 3_000_000 }, y_nm: i64::from(i) * 500_000 },
                ..template.clone()
            })
            .collect();
        let fp_id = app.library_editors.open(Item::from_footprint(&definition).unwrap(), false).unwrap();
        app.place_library_document(&Context::default(), fp_id, pcbcraft_chrome::workspace::Placement::Here).unwrap();
        app.begin_library_land_pattern(fp_id).unwrap();
        if let Dialog::LibraryLandPattern(draft) = &mut app.dialog {
            draft.pin_count = "60".into();
            draft.pitch_mm = "0.50".into();
            draft.terminal_width_min_mm = "0.17".into();
            draft.terminal_width_max_mm = "0.27".into();
        }
        let mut h = Harness::builder()
            .with_size(egui::vec2(1100.0, 900.0))
            .with_context_setup(pcbcraft_chrome::install)
            .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        await_report(&mut h);
        h.get_by_label("Page 1 of 3 · 60 matched");
        click(&mut h, "Next");
        h.get_by_label("Page 2 of 3 · 60 matched");
        click(&mut h, "Previous");
        h.get_by_label("Page 1 of 3 · 60 matched");
    }
}
