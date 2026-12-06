//! Zone-specific intent and forms compose the shared board path editor and engine commands.
use crate::board_net_choice::{NetChoice, net_choices};
use crate::{
    Dialog, PcbApp,
    board_drawing::Tool,
    editor_view::{ViewId, ViewInput, Workspace},
};
use pcbcraft_chrome::{automation, controls, properties, shell};
use pcbcraft_engine::board::{view::BoardView, zones::Connection};
use serde_json::{Value, json};

/// A creation chooser retains its exact view/revision and typed net targets until armed or cancelled.
#[derive(Debug)]
pub(super) struct Edit {
    source: ViewInput,
    choices: Vec<NetChoice>,
    selected: String,
    rectangle: bool,
}
impl PcbApp {
    /// Capture meaningful current nets without promotion; only a completed outline authors intent.
    pub(super) fn begin_zone(&mut self) {
        if self.views.active.workspace != Workspace::Board {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else { return };
        let Some(project) = self.session.project() else { return };
        let rows = match project.inspect_net_registry() {
            Ok(rows) => rows,
            Err(e) => {
                self.message = Some(e);
                return;
            }
        };
        let choices = net_choices(&rows);
        if choices.is_empty() {
            self.message = Some("No current nets are available for a zone.".into());
            return;
        }
        self.views.active.cancel_gesture();
        let selected = choices[0].key().to_owned();
        self.dialog = Dialog::Zone(Box::new(Edit { source, choices, selected, rectangle: false }));
    }
    /// Arm one existing polygon/rectangle gesture after a valid captured net selection.
    pub(super) fn zone_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog(ctx, "zone_setup", "New Zone", |ui| {
            let refs: Vec<_> = edit.choices.iter().map(|choice| (choice.key(), choice.label.clone())).collect();
            properties::named_choice(ui, "Net", egui::Id::unique("zone_net"), &mut edit.selected, &refs, "new_zone:net");
            ui.horizontal(|ui| {
                let rectangle = controls::checkbox(ui, &mut edit.rectangle, "Rectangle");
                automation::publish(ui, &rectangle, "new_zone:rectangle");
            });
            ui.horizontal(|ui| {
                submit = controls::button(ui, "Draw").clicked();
                cancel = controls::named_button(ui, true, "Cancel", crate::dialog_target!("zone", "cancel")).clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if submit {
            if !self.views.active.accepts(edit.source, &self.session) {
                self.message = Some("The board changed; choose the zone net again.".into());
                return;
            }
            if let Some(choice) = edit.choices.iter().find(|choice| choice.key() == edit.selected) {
                let state = &mut self.views.active.board;
                state.tracks.cancel();
                state.drawing.cancel();
                state.zones.zone = true;
                state.zones.zone_target = Some(choice.target.clone());
                state.zones.start(if edit.rectangle { Tool::Rectangle } else { Tool::Lines }, state.active_layer.clone());
                state.zones.zone_source = Some(edit.source);
            }
            return;
        }
        self.dialog = Dialog::Zone(Box::new(edit));
    }
}

/// Edit the selected authored zone through the same command as MCP, retaining full settings.
/// Missing/retired net identities remain visible and are never silently substituted.
/// Popup choices commit when their values change, independently of the trigger's response flags.
pub(super) fn properties(
    ui: &mut egui::Ui,
    view: BoardView<'_>,
    state: &mut crate::board_drawing::State,
    view_id: ViewId,
    unit: pcbcraft_chrome::units::Unit,
    revision: u64,
) -> Option<(&'static str, Value)> {
    let zone = view.zones().iter().find(|z| state.selected.as_ref() == Some(&z.id.to_string()))?;
    let handle = format!("zone_properties:{}:{}", view_id.0, zone.id);
    if state.zone_choices.as_ref().is_none_or(|(target, rev, _)| *target != view.target || *rev != revision) {
        let choices = view.inspect_zone_nets().map(|rows| net_choices(&rows)).unwrap_or_default();
        state.zone_choices = Some((view.target, revision, choices));
    }
    let choices = &state.zone_choices.as_ref()?.2;
    let fill = view.filled_zones();
    let fill_status = if !view.zone_fill_enabled() {
        "Unfilled"
    } else {
        match &fill {
            Some(Ok(result)) if result.zones.iter().any(|z| z.id == zone.id) => "Filled copper",
            Some(Ok(_)) => "Net unavailable",
            Some(Err(_)) => "Fill unavailable",
            None => "Fill pending",
        }
    };
    properties::identity(ui, "Zone", fill_status);
    let status = view.zone_net_state(zone.net);
    let current = choices.iter().find(|c| c.id == Some(zone.net)).map_or_else(|| zone.net.to_string(), |c| c.label.clone());
    let mut net = "current".to_owned();
    let mut refs = vec![("current", format!("{current} ({status})"))];
    refs.extend(choices.iter().filter(|c| c.id != Some(zone.net)).map(|c| (c.key(), c.label.clone())));
    properties::named_choice(ui, "Net", egui::Id::unique(("zone_net_edit", zone.id)), &mut net, &refs, &format!("{handle}:net"));
    let net_changed = net != "current";
    if status != "active" {
        ui.label(shell::error(match status {
            "ambiguous" => "Ambiguous net identity.",
            "retired" => "Retired net identity.",
            _ => "Missing net identity.",
        }));
    }
    let mut changed = net_changed;
    let mut layer = zone.layer.to_string();
    let layers: Vec<_> = view
        .layers()
        .into_iter()
        .filter(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .map(|l| (l.id.to_string(), l.name))
        .collect();
    let refs: Vec<_> = layers.iter().map(|(id, label)| (id.as_str(), label.clone())).collect();
    properties::named_choice(ui, "Layer", egui::Id::unique(("zone_layer", zone.id)), &mut layer, &refs, &format!("{handle}:layer"));
    changed |= layer != zone.layer.to_string();
    let mut options = zone.options.clone();
    let mut priority = i64::from(options.priority);
    ui.label("Priority");
    if let Some(value) = scalar(ui, ("Priority", zone.id, &format!("{handle}:priority")), priority as u64, 1, 1000, revision) {
        priority = value as i64;
        changed = true;
    }
    options.priority = priority as u16;
    let mut clearance = options.clearance_nm.is_some();
    let override_clearance = controls::checkbox(ui, &mut clearance, "Clearance override");
    automation::publish(ui, &override_clearance, format!("{handle}:clearance_override"));
    changed |= override_clearance.changed();
    if clearance {
        let current = options.clearance_nm.unwrap_or(250_000);
        ui.label("Clearance");
        if let Some(value) =
            crate::board_panels::properties::zone_length(ui, ("Clearance", zone.id, &format!("{handle}:clearance")), current, unit, revision)
        {
            options.clearance_nm = Some(value);
            changed = true;
        } else {
            options.clearance_nm = Some(current);
        }
    } else {
        options.clearance_nm = None;
    }
    for (label, field, value) in
        [("Thermal gap", "thermal_gap", &mut options.thermal_gap_nm), ("Spoke width", "spoke_width", &mut options.spoke_width_nm)]
    {
        ui.label(label);
        if let Some(next) = crate::board_panels::properties::zone_length(ui, (label, zone.id, &format!("{handle}:{field}")), *value, unit, revision) {
            *value = next;
            changed = true;
        }
    }
    let original_connection = match options.connection {
        Connection::Thermal => "thermal",
        Connection::Solid => "solid",
        Connection::None => "none",
    };
    let mut connection = original_connection.to_owned();
    properties::named_choice(
        ui,
        "Connection",
        egui::Id::unique(("zone_connection", zone.id)),
        &mut connection,
        &[("thermal", "Thermal".into()), ("solid", "Solid".into()), ("none", "None".into())],
        &format!("{handle}:connection"),
    );
    changed |= connection != original_connection;
    options.connection = match connection.as_str() {
        "solid" => Connection::Solid,
        "none" => Connection::None,
        _ => Connection::Thermal,
    };
    ui.label("Minimum island area (mm²)");
    if let Some(value) = scalar(
        ui,
        ("Minimum island area", zone.id, &format!("{handle}:minimum_island_area")),
        options.min_island_area_nm2,
        1_000_000_000_000,
        pcbcraft_engine::board::zones::MAX_ISLAND_AREA_NM2,
        revision,
    ) {
        options.min_island_area_nm2 = value;
        changed = true;
    }
    let remove_islands = controls::checkbox(ui, &mut options.remove_unconnected_islands, "Remove unconnected islands");
    automation::publish(ui, &remove_islands, format!("{handle}:remove_unconnected_islands"));
    changed |= remove_islands.changed();
    changed |= minimum_width(ui, zone.id, &handle, &mut options.min_width_nm, unit, revision);
    // Valid but probably unintended settings, such as a width that removes every spoke.
    for warning in options.warnings() {
        controls::warning(ui, &format!("{handle}:minimum_width_warning"), warning.message());
    }
    changed.then(|| {
        let mut params = json!({"zone":zone.id,"layer":layer,"options":options});
        if let Some(choice) = choices.iter().find(|choice| choice.key() == net) {
            params["target"] = json!(choice.target);
        }
        (pcbcraft_engine::board::zones::SET_ZONE, params)
    })
}

/// The optional fill minimum width, applied by fabrication export and not by refill, as the
/// checkbox's hover text says: a checkbox enables it with a 0.1 mm starting value, and
/// the length field then edits it within the shared dimension bounds. Clearing the checkbox
/// stores 0, which turns the option off. Returns whether either control changed the width.
fn minimum_width(ui: &mut egui::Ui, zone: uuid::Uuid, handle: &str, width_nm: &mut i64, unit: pcbcraft_chrome::units::Unit, revision: u64) -> bool {
    let mut enabled = *width_nm != 0;
    let toggle = controls::checkbox(ui, &mut enabled, "Minimum width")
        .on_hover_text("Fabrication export trims copper narrower than this. The editor shows the fill untrimmed.");
    automation::publish(ui, &toggle, format!("{handle}:minimum_width_enabled"));
    if !enabled {
        *width_nm = 0;
        return toggle.changed();
    }
    let current = if *width_nm == 0 { 100_000 } else { *width_nm };
    ui.label("Minimum width");
    let edited =
        crate::board_panels::properties::zone_length(ui, ("Minimum width", zone, &format!("{handle}:minimum_width")), current, unit, revision);
    *width_nm = edited.unwrap_or(current);
    toggle.changed() || edited.is_some()
}

/// Scalars commit on focus loss; stale revisions and Escape discard text without a transaction.
#[derive(Clone)]
struct Scalar {
    text: String,
    revision: u64,
    model: u64,
    error: bool,
    edited: bool,
    pass: u64,
}
/// Reuse the shared text control for priority and mm² area, preserving exact untouched model values.
/// Focus-lock Escape belongs to the field so cancellation cannot commit or clear canvas selection.
fn scalar(ui: &mut egui::Ui, field: (&str, uuid::Uuid, &str), model: u64, scale: u64, max: u64, revision: u64) -> Option<u64> {
    let (label, zone, handle) = field;
    let id = ui.scope_id().with((label, zone));
    let pass = ui.ctx().cumulative_pass_nr();
    let shown = if scale == 1 { model.to_string() } else { format!("{}", model as f64 / scale as f64) };
    let fresh = || Scalar { text: shown.clone(), revision, model, error: false, edited: false, pass };
    let mut draft =
        ui.data(|d| d.get_temp::<Scalar>(id)).filter(|d| d.revision == revision && d.model == model && d.pass + 1 >= pass).unwrap_or_else(fresh);
    draft.pass = pass;
    let response = controls::text(ui, &mut draft.text).accessible_name(label);
    automation::publish(ui, &response, handle);
    draft.edited |= response.changed();
    let mut result = None;
    let escaped = response.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if response.has_focus() && !escaped {
        let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: true, ..Default::default() };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
    }
    if escaped {
        response.surrender_focus();
        draft = fresh();
    } else if response.lost_focus() && draft.edited && draft.text != shown {
        let value = draft
            .text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0. && *n <= max as f64 / scale as f64 && (scale != 1 || n.fract() == 0.))
            .map(|n| (n * scale as f64).round() as u64)
            .filter(|n| *n <= max);
        if let Some(value) = value {
            result = (value != model).then_some(value);
            draft = fresh();
        } else {
            draft.error = true;
        }
    }
    if draft.error {
        ui.label(shell::error("Value is outside the supported range."));
    }
    ui.data_mut(|d| d.insert_temp(id, draft));
    result
}
