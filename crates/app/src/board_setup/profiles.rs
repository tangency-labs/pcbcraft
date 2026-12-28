//! Profile and IPC-2581 import previews stay in the captured form; exports own an immutable draft
//! or board snapshot.
use super::*;
use pcbcraft_chrome::automation;
use pcbcraft_engine::board::{
    setup::profile::SetupProfile,
    silkscreen::Settings,
    stack_exchange::{EXPORT_STACKUP_IPC2581, PREVIEW_STACKUP_IPC2581},
};

/// File actions capture or stage a profile or IPC-2581 stackup without applying the board draft.
#[derive(Clone, Copy)]
pub(super) enum ProfileAction {
    Import,
    Export,
    ImportIpc2581,
    ExportIpc2581,
    DiscardIpc2581,
}

/// Cap per-frame reported-property widgets in the preview card so large accepted files stay responsive.
pub(super) const MAX_DISPLAYED_REPORTED_PROPERTIES: usize = 50;

/// Session-scoped IPC-2581 preview state for the reviewed setup and reference replacements.
#[derive(Debug)]
pub(super) struct IpcPreview {
    pub(super) plan_token: String,
    pub(super) staged_setup: serde_json::Value,
    pub(super) reference_params: serde_json::Value,
    pub(super) warnings: Vec<String>,
    pub(super) reported_properties: Vec<String>,
    pub(super) pruned_membership_count: usize,
    pub(super) can_apply: bool,
    pub(super) refusal: Option<String>,
    pub(super) affected_object_count: usize,
}

/// Format a Unix timestamp in seconds as strict UTC `YYYY-MM-DDTHH:MM:SSZ` without external crates.
pub(super) fn utc_timestamp_from_unix(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let time = secs % 86_400;
    let hour = time / 3_600;
    let minute = (time % 3_600) / 60;
    let second = time % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Current wall-clock UTC timestamp for caller-supplied IPC-2581 export headers.
fn current_utc_timestamp() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    #[cfg(target_arch = "wasm32")]
    let secs = (js_sys::Date::now() / 1000.0).max(0.0) as u64;
    utc_timestamp_from_unix(secs)
}

/// Format a frequency in Hz using exact MHz/GHz/kHz labels when divisible, otherwise Hz.
fn format_frequency(hz: u64) -> String {
    if hz >= 1_000_000_000 && hz.is_multiple_of(1_000_000) {
        let ghz = hz as f64 / 1_000_000_000.0;
        format!("{ghz} GHz")
    } else if hz >= 1_000_000 && hz.is_multiple_of(1_000) {
        let mhz = hz as f64 / 1_000_000.0;
        format!("{mhz} MHz")
    } else if hz >= 1_000 && hz.is_multiple_of(1_000) {
        format!("{} kHz", hz / 1_000)
    } else {
        format!("{hz} Hz")
    }
}

/// Present one transient reported material property from `pcb.preview_stackup_ipc2581`.
fn format_reported_property(item: &serde_json::Value) -> String {
    let material = item.get("material").and_then(serde_json::Value::as_str).unwrap_or("Material");
    let quantity = item.get("quantity").and_then(serde_json::Value::as_str).unwrap_or("property");
    let value = item.get("value").and_then(serde_json::Value::as_i64);
    let unit = item.get("unit").and_then(serde_json::Value::as_str).unwrap_or("");
    let freq = item.get("frequency_hz").and_then(serde_json::Value::as_u64).map(|hz| format!(" at {}", format_frequency(hz))).unwrap_or_default();
    let method = item.get("method").and_then(serde_json::Value::as_str).map(|m| format!(" ({m})")).unwrap_or_default();
    match (quantity, value) {
        ("dk", Some(v)) => format!("{material}: Dk {:.6}{freq}", v as f64 / 1_000_000.0),
        ("df", Some(v)) => format!("{material}: Df {:.6}{freq}", v as f64 / 1_000_000.0),
        ("tg", Some(v)) => format!("{material}: Tg {:.3} °C{method}", v as f64 / 1_000.0),
        (_, Some(v)) => format!("{material}: {quantity} = {v} {unit}{freq}{method}"),
        (_, None) => format!("{material}: {quantity}"),
    }
}

impl Edit {
    /// Preview and Apply must agree on which saved plane defaults disappear with their layers.
    pub(super) fn reference_params(&self) -> Result<serde_json::Value, String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut params = json!({});
            self.reference.write_params(&self.candidate, &mut params)?;
            Ok(params)
        }
        #[cfg(target_arch = "wasm32")]
        Ok(json!({}))
    }

    /// Replacing an untouched preview is safe. Invalid and partial physical drafts are edits too.
    fn physical_draft_unchanged(&self) -> bool {
        let baseline = self.ipc_preview.as_ref().map(|p| &p.staged_setup).or(self.applied_setup.as_ref());
        self.material_edit.is_none()
            && baseline
                .is_some_and(|saved| self.candidate.value(self.unit).ok().and_then(|setup| serde_json::to_value(&setup).ok()).as_ref() == Some(saved))
    }

    /// Check at launch and delivery: a file chooser can outlive the draft it opened on.
    fn ipc_import_blocker(&self, unchanged: bool) -> Option<&'static str> {
        if self.board.is_none() || self.initializing {
            Some("Apply board setup before importing IPC-2581.")
        } else if !unchanged {
            Some("Apply or discard layer, stackup or material edits before importing IPC-2581.")
        } else if self.reference_params().is_err() {
            Some("Complete reference plane edits before importing IPC-2581.")
        } else {
            None
        }
    }
    /// True when an unapplicable IPC-2581 preview is still staged unmodified.
    pub(super) fn ipc_preview_blocked(&self) -> bool {
        self.ipc_preview.as_ref().is_some_and(|preview| {
            !preview.can_apply && self.physical_draft_unchanged() && self.reference_params().as_ref().ok() == Some(&preview.reference_params)
        })
    }
    /// Require every print dimension, naming blank or malformed fields without rounding untouched
    /// values. Preview, profile export and Apply share the same complete engine validation.
    pub(super) fn silk_style(&self) -> Result<Settings, String> {
        let values = ["text height", "stroke width", "pad clearance"]
            .into_iter()
            .zip(&self.silkscreen)
            .map(|(label, length)| {
                length.value(self.unit).map_err(|error| format!("Invalid {label}: {error}"))?.ok_or_else(|| format!("Enter a {label}."))
            })
            .collect::<Result<Vec<_>, _>>()?;
        serde_json::from_value(json!({
            "text_height_nm": values[0],
            "stroke_width_nm": values[1],
            "pad_clearance_nm": values[2],
            "text_readability": self.text_readability,
        }))
        .map_err(|e| e.to_string())
    }
    /// The profile page shows editable identity, IPC-2581 stackup exchange controls, and a
    /// human-readable preview of the staged settings. File operations never mark the project
    /// saved or apply a pending draft.
    pub(super) fn profiles(&mut self, ui: &mut Ui, busy: bool) -> Option<ProfileAction> {
        form::heading(ui, "Setup profiles");
        ui.label(
            "Profiles share stackup, embedded materials and silkscreen settings. Import stages the settings for review; Apply updates the board.",
        );
        let mut action = None;
        form::card(ui, |ui| {
            form::named_text(ui, "Profile name", &mut self.profile_name, "board_setup:profiles:name");
            ui.horizontal(|ui| {
                let import = ui.add_enabled(!busy, pcbcraft_chrome::catalog::button("Import profile…", false));
                automation::publish(ui, &import, "board_setup:profiles:import");
                if import.clicked() {
                    action = Some(ProfileAction::Import);
                }
                let export = ui.add_enabled(!busy && self.material_edit.is_none(), pcbcraft_chrome::catalog::button("Export profile…", false));
                automation::publish(ui, &export, "board_setup:profiles:export");
                if export.clicked() {
                    action = Some(ProfileAction::Export);
                }
            });
        });

        properties::section(ui, "IPC-2581 stackup");
        ui.label(
            "Exchange the board's applied uniform physical stackup as IPC-2581 XML. Import previews revision B or C files into this draft with warnings and reported material values; Apply updates the board.",
        );
        let unchanged = !busy && self.physical_draft_unchanged();
        let import_blocker = if busy { Some("Finish the current file operation first.") } else { self.ipc_import_blocker(unchanged) };
        let export_ready = unchanged && self.board.is_some() && !self.initializing && self.ipc_preview.is_none();
        let export_disabled_reason = if busy {
            "Finish the current file operation first."
        } else if self.board.is_none() || self.initializing {
            "Apply board setup before exporting IPC-2581."
        } else if self.material_edit.is_some() {
            "Save or cancel the open material edit before exporting."
        } else {
            "Apply or discard pending setup changes before exporting the applied IPC-2581 stackup."
        };
        form::card(ui, |ui| {
            form::named_text(ui, "IPC-2581 stackup name", &mut self.ipc_stackup_name, "board_setup:profiles:ipc2581:name");
            ui.label("Optional: leave blank when the XML file contains one stackup.");
            ui.horizontal(|ui| {
                let import_ipc = ui
                    .add_enabled(import_blocker.is_none(), pcbcraft_chrome::catalog::button("Import IPC-2581…", false))
                    .on_disabled_hover_text(import_blocker.unwrap_or_default());
                automation::publish(ui, &import_ipc, "board_setup:profiles:ipc2581:import");
                if import_ipc.clicked() {
                    action = Some(ProfileAction::ImportIpc2581);
                }
                let export_ipc = ui
                    .add_enabled(export_ready, pcbcraft_chrome::catalog::button("Export IPC-2581…", false))
                    .on_disabled_hover_text(export_disabled_reason);
                automation::publish(ui, &export_ipc, "board_setup:profiles:ipc2581:export");
                if export_ipc.clicked() {
                    action = Some(ProfileAction::ExportIpc2581);
                }
            });
        });

        if let Some(preview) = &self.ipc_preview {
            properties::section(ui, "IPC-2581 preview");
            form::card(ui, |ui| {
                let strata = self.candidate.setup.stackup().strata.len();
                let copper = strata.div_ceil(2);
                form::field(ui, "Staged stackup", |ui| {
                    ui.label(format!("{copper} copper layers ({strata} strata)"));
                });
                if !preview.can_apply {
                    let reason = preview.refusal.as_deref().unwrap_or("This IPC-2581 stackup cannot be applied as staged.");
                    form::field(ui, "Apply status", |ui| {
                        ui.label(format!("Cannot apply as staged: {reason}"));
                    });
                }
                if preview.affected_object_count > 0 {
                    form::field(ui, "Affected objects", |ui| {
                        let noun = if preview.affected_object_count == 1 { "board object is" } else { "board objects are" };
                        ui.label(format!("{} {noun} affected by this stackup change.", preview.affected_object_count));
                    });
                }
                if preview.pruned_membership_count > 0 {
                    form::field(ui, "Group updates", |ui| {
                        let noun = if preview.pruned_membership_count == 1 { "layer-group membership" } else { "layer-group memberships" };
                        ui.label(format!("{} {noun} will be pruned on Apply.", preview.pruned_membership_count));
                    });
                }
                if !preview.warnings.is_empty() {
                    form::field(ui, "Warnings", |ui| {
                        ui.vertical(|ui| {
                            for warning in &preview.warnings {
                                ui.label(warning);
                            }
                        });
                    });
                }
                if !preview.reported_properties.is_empty() {
                    form::field(ui, "Reported (not stored)", |ui| {
                        ui.vertical(|ui| {
                            for property in preview.reported_properties.iter().take(MAX_DISPLAYED_REPORTED_PROPERTIES) {
                                ui.label(property);
                            }
                            if preview.reported_properties.len() > MAX_DISPLAYED_REPORTED_PROPERTIES {
                                let remaining = preview.reported_properties.len() - MAX_DISPLAYED_REPORTED_PROPERTIES;
                                let noun = if remaining == 1 { "property" } else { "properties" };
                                ui.label(format!("… and {remaining} more reported {noun}."));
                            }
                        });
                    });
                }
                let discard_ipc = ui.add_enabled(!busy, pcbcraft_chrome::catalog::button("Discard IPC-2581 preview", false));
                automation::publish(ui, &discard_ipc, "board_setup:profiles:ipc2581:discard");
                if discard_ipc.clicked() {
                    action = Some(ProfileAction::DiscardIpc2581);
                }
            });
        }

        properties::section(ui, "Current settings");
        form::card(ui, |ui| {
            form::field(ui, "Copper layers", |ui| {
                ui.label(self.candidate.setup.stackup().strata.len().div_ceil(2).to_string());
            });
            let total = self
                .candidate
                .value(self.unit)
                .ok()
                .and_then(|setup| setup.laminate_thickness_nm())
                .map(|n| units::label(n, self.unit))
                .unwrap_or_else(|| "Unspecified".into());
            form::field(ui, "Laminate thickness", |ui| {
                ui.label(total);
            });
            form::field(ui, "Materials", |ui| {
                ui.label(self.candidate.materials.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", "));
            });
            form::field(ui, "Layer groups", |ui| {
                if self.candidate.groups.is_empty() {
                    ui.label("None");
                } else {
                    ui.label(self.candidate.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>().join(", "));
                }
            });
            for (label, length) in ["Text height", "Stroke width", "Pad clearance"].into_iter().zip(&self.silkscreen) {
                form::field(ui, label, |ui| {
                    ui.label(&length.text);
                });
            }
            form::field(ui, "Keep readable", |ui| {
                ui.label(readability_label(self.text_readability));
            });
        });
        if busy {
            ui.spinner();
        }
        if let Some(notice) = &self.profile_notice {
            ui.label(notice);
        }
        if let Some(notice) = &self.ipc_notice {
            ui.label(notice);
        }
        action
    }
}

pub(super) fn parse_board_setup_preview(board_preview: Option<&serde_json::Value>) -> (usize, usize, bool, Option<String>) {
    let changes = board_preview.and_then(|p| p.get("changes"));
    let pruned_membership_count = changes
        .and_then(|c| c.get("pruned_group_memberships"))
        .and_then(serde_json::Value::as_array)
        .map_or(0, |groups| groups.iter().filter_map(|group| group.get("layers").and_then(serde_json::Value::as_array)).map(Vec::len).sum());
    let affected_object_count = changes.and_then(|c| c.get("affected_objects")).and_then(serde_json::Value::as_array).map_or(0, Vec::len);
    let parsed_refusal =
        board_preview.and_then(|p| p.get("refusal")).and_then(|r| r.get("message")).and_then(serde_json::Value::as_str).map(str::to_owned);
    let can_apply = board_preview.and_then(|p| p.get("can_apply")).and_then(serde_json::Value::as_bool).unwrap_or(parsed_refusal.is_none());
    let refusal =
        if can_apply { parsed_refusal } else { parsed_refusal.or_else(|| Some("This IPC-2581 stackup cannot be applied as staged.".into())) };
    (pruned_membership_count, affected_object_count, can_apply, refusal)
}

fn ipc_preview_notice(can_apply: bool) -> &'static str {
    if can_apply {
        "IPC-2581 stackup staged for review. Click Apply board setup to adopt."
    } else {
        "IPC-2581 stackup staged for review, but it cannot be applied as staged. Review the refusal or discard the preview."
    }
}

impl PcbApp {
    /// Cancel any session-held IPC-2581 setup preview token owned by this form.
    pub(super) fn cancel_ipc_preview(&mut self, edit: &mut Edit) {
        if let Some(preview) = edit.ipc_preview.take() {
            let _ = self.session.execute(pcbcraft_engine::CANCEL_BOARD_SETUP_PREVIEW, &json!({"plan_token": preview.plan_token}));
        }
    }

    /// Name defaults dropped by the desktop reference draft, without relying on the new catalog
    /// to name layers which no longer exist there.
    #[cfg(not(target_arch = "wasm32"))]
    fn warn_removed_defaults(&self, edit: &Edit, warnings: &mut Vec<String>) {
        let Some(board) = self.session.project().and_then(|p| edit.board.and_then(|b| p.board_view(b))) else { return };
        let Some(applied) = board.setup() else { return };
        for row in board.reference_intent().plane_defaults() {
            if edit.candidate.setup.copper(row.layer).is_none()
                && let Some(layer) = applied.layers().iter().find(|l| l.id == row.layer)
            {
                warnings.push(format!("Apply removes the plane default for ‘{}’ (net {}).", layer.name, row.net));
            }
        }
    }

    /// Re-preview with the same reference parameters as Apply, both on initial import with
    /// replacement intent and after an owned Board defaults or Net classes save.
    pub(super) fn refresh_ipc_preview(&mut self, edit: &mut Edit) {
        let Some(previous) = edit.ipc_preview.take() else {
            return;
        };
        let mut setup_value = previous.staged_setup.clone();
        if setup_value.get("stackup").and_then(|s| s.get("layer_groups")).is_none()
            && let Some(stackup) = setup_value.get_mut("stackup").and_then(serde_json::Value::as_object_mut)
        {
            stackup.insert("layer_groups".into(), json!([]));
        }
        let mut params = previous.reference_params.clone();
        params["setup"] = setup_value;
        params["expected_revision"] = json!(edit.source.revision);
        params["resolve_existing_footprints"] = json!(edit.populated);
        if let Some(board) = edit.board {
            params["board"] = json!(board.board);
        }
        match self.session.execute(pcbcraft_engine::PREVIEW_BOARD_SETUP, &params) {
            Ok(reply) => {
                let board_preview = reply.get("board_setup_preview");
                if let Some(plan_token) = board_preview.and_then(|p| p.get("plan_token")).and_then(serde_json::Value::as_str).map(str::to_owned) {
                    let (pruned_membership_count, affected_object_count, can_apply, refusal) = parse_board_setup_preview(board_preview);
                    let pruned_membership_count = previous.pruned_membership_count.max(pruned_membership_count);
                    edit.ipc_notice = Some(ipc_preview_notice(can_apply).into());
                    edit.error = refusal.clone();
                    edit.ipc_preview = Some(IpcPreview {
                        plan_token,
                        staged_setup: previous.staged_setup,
                        reference_params: previous.reference_params,
                        warnings: previous.warnings,
                        reported_properties: previous.reported_properties,
                        pruned_membership_count,
                        can_apply,
                        refusal,
                        affected_object_count,
                    });
                } else {
                    edit.ipc_notice = None;
                    edit.error = Some("IPC-2581 preview could not be refreshed; preview again.".into());
                }
            }
            Err(error) => {
                let _ = self.session.execute(pcbcraft_engine::CANCEL_BOARD_SETUP_PREVIEW, &json!({"plan_token": previous.plan_token}));
                edit.ipc_notice = None;
                edit.error = Some(error.to_string());
            }
        }
    }

    /// A completion belongs only to the exact form ticket and captured view/revision. Closing,
    /// reopening or replacing the project discards stale imports without releasing running jobs.
    pub(super) fn poll_setup_profile(&mut self, edit: &mut Edit, valid: bool) {
        let Some((ticket, result)) = self.board_profile_files.poll() else { return };
        if edit.profile_ticket != Some(ticket) {
            return;
        }
        edit.profile_ticket = None;
        if !valid && matches!(&result, Ok(profile_io::Outcome::Imported(_) | profile_io::Outcome::IpcImported(_))) {
            edit.error = Some("The project or view changed; the imported settings were not adopted.".into());
            return;
        }
        match result {
            Ok(profile_io::Outcome::Imported(profile)) => {
                match edit.candidate.value(edit.unit).and_then(|setup| setup.with_profile(&profile).map_err(|e| e.to_string())) {
                    Ok(setup) => {
                        self.cancel_ipc_preview(edit);
                        let group_notice = if edit.candidate.groups != setup.stackup().layer_groups {
                            " This draft replaces the previous layer groups with the profile's groups."
                        } else {
                            ""
                        };
                        edit.candidate = Candidate::new(setup, edit.unit);
                        edit.silkscreen =
                            [profile.silkscreen.text_height_nm, profile.silkscreen.stroke_width_nm, profile.silkscreen.pad_clearance_nm]
                                .map(|n| Length::new(Some(n), edit.unit));
                        edit.text_readability = profile.silkscreen.text_readability;
                        edit.profile_name = profile.name.clone();
                        edit.locked.clear();
                        edit.material_edit = None;
                        edit.error = None;
                        edit.ipc_notice = None;
                        edit.profile_notice = Some(format!("Imported {}.{group_notice}", profile.name));
                    }
                    Err(error) => edit.error = Some(error),
                }
            }
            Ok(profile_io::Outcome::Exported) => {
                edit.profile_notice = Some(if crate::IN_BROWSER { "Profile download started." } else { "Profile exported." }.into())
            }
            Ok(profile_io::Outcome::IpcImported(xml)) => {
                if let Some(reason) = edit.ipc_import_blocker(edit.physical_draft_unchanged()) {
                    edit.error = Some(reason.into());
                    return;
                }
                let mut params = json!({
                    "xml": xml,
                    "expected_revision": edit.source.revision,
                    "resolve_existing_footprints": edit.populated,
                });
                if let Some(board) = edit.board {
                    params["board"] = json!(board.board);
                }
                if !edit.ipc_stackup_name.is_empty() {
                    params["stackup"] = json!(edit.ipc_stackup_name);
                }
                match self.session.execute(PREVIEW_STACKUP_IPC2581, &params) {
                    Ok(reply) => {
                        let setup_value = reply.get("setup").cloned().unwrap_or(serde_json::Value::Null);
                        let board_preview = reply.get("board_setup_preview");
                        let token = board_preview.and_then(|p| p.get("plan_token")).and_then(serde_json::Value::as_str).map(str::to_owned);
                        match (serde_json::from_value::<BoardSetup>(setup_value.clone()), token) {
                            (Ok(setup), Some(plan_token)) => {
                                let warnings: Vec<String> = reply
                                    .get("warnings")
                                    .and_then(serde_json::Value::as_array)
                                    .map(|items| items.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
                                    .unwrap_or_default();
                                let reported_properties = reply
                                    .get("reported_properties")
                                    .and_then(serde_json::Value::as_array)
                                    .map(|items| items.iter().map(format_reported_property).collect())
                                    .unwrap_or_default();
                                let (pruned_membership_count, affected_object_count, can_apply, refusal) = parse_board_setup_preview(board_preview);
                                edit.candidate = Candidate::new(setup, edit.unit);
                                let reference_params = match edit.reference_params() {
                                    Ok(params) => params,
                                    Err(error) => {
                                        let _ = self.session.execute(pcbcraft_engine::CANCEL_BOARD_SETUP_PREVIEW, &json!({"plan_token": plan_token}));
                                        edit.ipc_preview = None;
                                        edit.error = Some(error);
                                        return;
                                    }
                                };
                                let review_references = reference_params != json!({});
                                #[cfg(not(target_arch = "wasm32"))]
                                let warnings = {
                                    let mut warnings = warnings;
                                    self.warn_removed_defaults(edit, &mut warnings);
                                    warnings
                                };
                                edit.error = if can_apply { None } else { refusal.clone() };
                                edit.ipc_notice = Some(ipc_preview_notice(can_apply).into());
                                edit.ipc_preview = Some(IpcPreview {
                                    plan_token,
                                    staged_setup: setup_value,
                                    reference_params,
                                    warnings,
                                    reported_properties,
                                    pruned_membership_count,
                                    can_apply,
                                    refusal,
                                    affected_object_count,
                                });
                                edit.locked.clear();
                                edit.material_edit = None;
                                edit.profile_notice = None;
                                if review_references {
                                    self.refresh_ipc_preview(edit);
                                }
                            }
                            (Err(error), _) => edit.error = Some(error.to_string()),
                            (_, None) => edit.error = Some("IPC-2581 preview did not return a plan token.".into()),
                        }
                    }
                    Err(error) => edit.error = Some(error.to_string()),
                }
            }
            Ok(profile_io::Outcome::IpcExported) => {
                let base = if crate::IN_BROWSER { "IPC-2581 stackup download started." } else { "IPC-2581 stackup exported." };
                let unmapped = std::mem::take(&mut edit.ipc_export_unmapped);
                edit.ipc_notice = Some(if unmapped.is_empty() { base.into() } else { format!("{base} Unmapped fields: {}.", unmapped.join(", ")) });
            }
            Ok(profile_io::Outcome::Cancelled) => {
                edit.ipc_export_unmapped.clear();
            }
            Err(error) => {
                edit.ipc_export_unmapped.clear();
                edit.error = Some(error);
            }
        }
    }
    /// Encode before starting export, capturing exactly this draft or board snapshot. Import/export
    /// file errors remain in the form; the shared project save lifecycle and undo history are untouched.
    pub(super) fn start_setup_profile(&mut self, ctx: &Context, edit: &mut Edit, action: ProfileAction) {
        match action {
            ProfileAction::Import => match self.board_profile_files.start(ctx, None) {
                Ok(ticket) => {
                    edit.profile_ticket = Some(ticket);
                    edit.profile_notice = None;
                    edit.error = None;
                }
                Err(error) => edit.error = Some(error),
            },
            ProfileAction::Export => {
                let save = edit
                    .candidate
                    .value(edit.unit)
                    .and_then(|setup| SetupProfile::new(edit.profile_name.clone(), setup, edit.silk_style()?))
                    .and_then(|profile| profile.encode())
                    .map(|bytes| {
                        let name = edit.profile_name.chars().filter(|c| c.is_alphanumeric() || *c == '-').take(48).collect::<String>();
                        Some((format!("{}.pcsetup.json", if name.is_empty() { "board-setup" } else { &name }), bytes))
                    });
                match save.and_then(|save| self.board_profile_files.start(ctx, save)) {
                    Ok(ticket) => {
                        edit.profile_ticket = Some(ticket);
                        edit.profile_notice = None;
                        edit.error = None;
                    }
                    Err(error) => edit.error = Some(error),
                }
            }
            ProfileAction::ImportIpc2581 => {
                if let Some(reason) = edit.ipc_import_blocker(edit.physical_draft_unchanged()) {
                    edit.error = Some(reason.into());
                    return;
                }
                match self.board_profile_files.start_ipc(ctx, None) {
                    Ok(ticket) => {
                        edit.profile_ticket = Some(ticket);
                        edit.ipc_notice = None;
                        edit.error = None;
                    }
                    Err(error) => edit.error = Some(error),
                }
            }
            ProfileAction::ExportIpc2581 => {
                if edit.board.is_none() || edit.initializing {
                    edit.error = Some("Apply board setup before exporting IPC-2581.".into());
                    return;
                }
                if edit.ipc_preview.is_some() || !edit.physical_draft_unchanged() {
                    edit.error = Some("Apply or discard pending setup changes before exporting the applied IPC-2581 stackup.".into());
                    return;
                }
                let mut params = json!({
                    "timestamp": current_utc_timestamp(),
                    "expected_revision": edit.source.revision,
                });
                if let Some(board) = edit.board {
                    params["board"] = json!(board.board);
                }
                let reply = match self.session.execute(EXPORT_STACKUP_IPC2581, &params) {
                    Ok(reply) => reply,
                    Err(error) => {
                        edit.error = Some(error.to_string());
                        return;
                    }
                };
                let Some(xml) = reply.get("ipc2581").and_then(|v| v.get("xml")).and_then(serde_json::Value::as_str) else {
                    edit.error = Some("IPC-2581 export did not return XML text.".into());
                    return;
                };
                let unmapped = reply
                    .get("ipc2581")
                    .and_then(|v| v.get("unmapped_fields"))
                    .and_then(serde_json::Value::as_array)
                    .map(|items| items.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default();
                let base = edit.profile_name.chars().filter(|c| c.is_alphanumeric() || *c == '-').take(48).collect::<String>();
                let filename = format!("{}-stackup.xml", if base.is_empty() { "board" } else { &base });
                match self.board_profile_files.start_ipc(ctx, Some((filename, xml.as_bytes().to_vec()))) {
                    Ok(ticket) => {
                        edit.profile_ticket = Some(ticket);
                        edit.ipc_export_unmapped = unmapped;
                        edit.ipc_notice = None;
                        edit.error = None;
                    }
                    Err(error) => edit.error = Some(error),
                }
            }
            ProfileAction::DiscardIpc2581 => {
                self.cancel_ipc_preview(edit);
                if let Some(board) = self.session.project().and_then(|project| edit.board.and_then(|target| project.board_view(target)))
                    && let Some(setup) = board.setup()
                {
                    edit.candidate = Candidate::new(setup.clone(), edit.unit);
                }
                edit.locked.clear();
                edit.material_edit = None;
                edit.error = None;
                edit.ipc_notice = Some("IPC-2581 preview discarded.".into());
            }
        }
    }
}
