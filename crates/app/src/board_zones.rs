//! Zone-specific intent and forms compose the shared board path editor and engine commands.
use crate::board_net_choice::{NetChoice, net_choices};
use crate::{
    Dialog, PcbApp,
    board_drawing::{Command, Reshape, State, Tool},
    editor_view::{ViewId, ViewInput, Workspace},
};
use pcbcraft_chrome::{automation, controls, properties, shell};
use pcbcraft_engine::board::{
    view::BoardView,
    zones::{
        Connection, DEFAULT_MIN_WIDTH_NM, Hatch, Options, Zone,
        reshape::{COPY_ZONE, MERGE_ZONES, SPLIT_ZONE, differing_settings},
    },
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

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
        let body = |ui: &mut egui::Ui, edit: &mut Edit| {
            let refs: Vec<_> = edit.choices.iter().map(|choice| (choice.key(), choice.label.clone())).collect();
            properties::named_choice(ui, "Net", egui::Id::unique("zone_net"), &mut edit.selected, &refs, "new_zone:net");
            ui.horizontal(|ui| {
                let rectangle = controls::checkbox(ui, &mut edit.rectangle, "Rectangle");
                automation::publish(ui, &rectangle, "new_zone:rectangle");
            });
        };
        let closing = shell::form_dialog_width(ctx, "zone_setup", "New Zone", 340.0, &mut edit, body, |ui, _| {
            controls::footer_row(ui, |ui| {
                submit = controls::footer_action(ui, true, "Draw", true, "new_zone:draw").clicked();
                cancel = controls::footer_action(ui, true, "Cancel", false, crate::dialog_target!("zone", "cancel")).clicked();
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

/// What a row of the zone menu does: run a command, or draw on the canvas first.
pub(super) enum MenuAction {
    Run(Box<Command>),
    Draw(uuid::Uuid, Reshape),
}

/// The rows of the canvas menu that change the shape of the selected zones: split, subtract and
/// copy for one zone, merge for several. Nothing is shown without a visible selected zone.
pub(super) fn menu(
    ui: &mut egui::Ui,
    view: BoardView<'_>,
    state: &State,
    hidden: &BTreeSet<String>,
    source: ViewInput,
    unit: pcbcraft_chrome::units::Unit,
) -> Option<MenuAction> {
    use pcbcraft_chrome::{menu::MenuItem, workspace::ToolIcon};
    let selection = state.selection();
    let zones: Vec<_> = view
        .zones()
        .iter()
        .filter(|zone| selection.contains(&zone.id) && zone.layers.iter().any(|layer| !hidden.contains(&layer.to_string())))
        .collect();
    let run = |command, mut params: Value| {
        params["expected_revision"] = json!(source.revision);
        Some(MenuAction::Run(Box::new(Command::new(source, command, params))))
    };
    let mut action = None;
    match zones.as_slice() {
        [] => return None,
        [zone] => {
            let tied = zone.outline_tie.is_some();
            if MenuItem::new("Split zone").tool_icon(ToolIcon::Slice).enabled(!tied).show(ui) {
                action = Some(MenuAction::Draw(zone.id, Reshape::Split));
            }
            if MenuItem::new("Subtract shape from zone").tool_icon(ToolIcon::Shared("cut")).enabled(!tied).show(ui) {
                action = Some(MenuAction::Draw(zone.id, Reshape::Subtract));
            }
            if zone.layers.len() > 1 && MenuItem::new("Split zone by layer").tool_icon(ToolIcon::Shared("split_body")).show(ui) {
                action = run(SPLIT_ZONE, json!({"zone":zone.id,"by_layer":true}));
            }
            let layers = view.layers();
            let stack = view.setup().into_iter().flat_map(|setup| setup.copper_stack()).map(|copper| copper.layer);
            let others: Vec<_> = stack
                .filter(|layer| !zone.on_layer(*layer))
                .filter_map(|layer| layers.iter().find(|record| record.id == layer).map(|record| (layer, record.name.as_str())))
                .collect();
            MenuItem::new("Copy zone to layer").tool_icon(ToolIcon::Shared("copy")).enabled(!others.is_empty()).submenu(ui, |ui| {
                for (layer, name) in others {
                    if MenuItem::new(name).named(&format!("canvas_menu:{}:board:copy_zone:{layer}", source.view().0)).show(ui) {
                        action = run(COPY_ZONE, json!({"zone":zone.id,"layers":[layer]}));
                    }
                }
            });
        }
        several => {
            let ids: Vec<_> = several.iter().map(|zone| zone.id).collect();
            let tied = several.iter().any(|zone| zone.outline_tie.is_some());
            let differing = differing_settings(several);
            let item = MenuItem::new("Merge zones").tool_icon(ToolIcon::Shared("combine")).enabled(!tied);
            if differing.is_empty() {
                if item.show(ui) {
                    action = run(MERGE_ZONES, json!({"zones":ids}));
                }
            } else {
                item.submenu(ui, |ui| {
                    for (zone, settings) in merge_choices(several, &differing, unit) {
                        if MenuItem::new(&settings).named(&format!("canvas_menu:{}:board:merge_keep:{zone}", source.view().0)).show(ui) {
                            action = run(MERGE_ZONES, json!({"zones":ids,"keep":zone}));
                        }
                    }
                });
            }
        }
    }
    pcbcraft_chrome::menu::separator(ui);
    action
}

/// The settings a merge of `zones` can keep: for each distinct set the first zone that has it,
/// and its row. Sets that read the same in `unit` show their exact lengths.
fn merge_choices(zones: &[&Zone], differing: &BTreeSet<String>, unit: pcbcraft_chrome::units::Unit) -> Vec<(Uuid, String)> {
    let mut kept: Vec<&Zone> = Vec::new();
    for zone in zones {
        if !kept.iter().any(|other| other.options == zone.options) {
            kept.push(zone);
        }
    }
    let rows: Vec<_> = kept.iter().map(|zone| described(&zone.options, differing, Some(unit))).collect();
    let row = |(zone, text): (&&Zone, &String)| {
        let shared = rows.iter().filter(|other| *other == text).count() > 1;
        (zone.id, format!("Keep {}", if shared { described(&zone.options, differing, None) } else { text.clone() }))
    };
    kept.iter().zip(&rows).map(row).collect()
}

/// The named settings of a zone in words, such as `priority 3, spoke width 0.4 mm`. Lengths are
/// rounded for display in `unit`, or exact in millimetres without one.
fn described(options: &Options, names: &BTreeSet<String>, unit: Option<pcbcraft_chrome::units::Unit>) -> String {
    let length = |nm: i64| unit.map_or_else(|| format!("{} mm", nm as f64 / 1e6), |unit| pcbcraft_chrome::units::label(nm, unit));
    let area = |nm2: u64| format!("{} mm²", nm2 as f64 / 1e12);
    let words = names.iter().map(|name| match name.as_str() {
        "priority" => format!("priority {}", options.priority),
        "clearance_nm" => options.clearance_nm.map_or_else(|| "the board's clearance".to_owned(), |nm| format!("clearance {}", length(nm))),
        "thermal_gap_nm" => format!("thermal gap {}", length(options.thermal_gap_nm)),
        "spoke_width_nm" => format!("spoke width {}", length(options.spoke_width_nm)),
        "connection" => match options.connection {
            Connection::Thermal => "thermal connection".to_owned(),
            Connection::Solid => "solid connection".to_owned(),
            Connection::None => "no pad connection".to_owned(),
        },
        "min_island_area_nm2" => format!("minimum island area {}", area(options.min_island_area_nm2)),
        "remove_unconnected_islands" if options.remove_unconnected_islands => "unconnected islands removed".to_owned(),
        "remove_unconnected_islands" => "unconnected islands kept".to_owned(),
        "min_width_nm" => format!("minimum width {}", length(options.min_width_nm)),
        "min_unconnected_island_area_nm2" => format!("unconnected island limit {}", area(options.min_unconnected_island_area_nm2)),
        // A setting added later shows its stored name until it has words here.
        other => other.to_owned(),
    });
    words.collect::<Vec<_>>().join(", ")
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
    match state.reshape() {
        Some(Reshape::Split) => {
            ui.label(shell::dim("Draw a line across the zone. Double-click or press Enter to split it."));
        }
        Some(Reshape::Subtract) => {
            ui.label(shell::dim("Draw the shape to remove. Click its first corner or press Enter to close it."));
        }
        None => {}
    }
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
    let (layers, layers_changed) = layer_choice(ui, view, zone, &handle);
    changed |= layers_changed;
    let mut outline_tie_edit: Option<Value> = None;
    if let Some(tie) = zone.outline_tie {
        properties::section(ui, "Board Outline tie");
        ui.label(format!("Follows Board Outline ({} pullback)", pcbcraft_chrome::units::edit_label(tie.pullback_nm, unit)));
        ui.label("Outline pullback");
        let (next_pullback, _) = crate::board_panels::properties::pullback_length(
            ui,
            ("Outline pullback", &format!("{handle}:outline_pullback")),
            tie.pullback_nm,
            unit,
            (revision, false),
        );
        if let Some(pullback_nm) = next_pullback {
            outline_tie_edit = Some(json!({"pullback_nm": pullback_nm}));
        }
        if controls::named_button(ui, true, "Break outline tie", format!("{handle}:break_outline_tie")).clicked() {
            outline_tie_edit = Some(Value::Null);
        }
    }
    let mut options = zone.options.clone();
    let board_min_nm = view.effective_rules().values.min_track_width_nm;
    edit_options(ui, &mut options, &handle, unit, (revision, false), board_min_nm);
    class_thermal_note(ui, view, zone, &handle, unit);
    changed |= options != zone.options || outline_tie_edit.is_some();
    changed.then(|| {
        let mut params = json!({"zone":zone.id,"layers":layers,"options":options});
        if let Some(choice) = choices.iter().find(|choice| choice.key() == net) {
            params["target"] = json!(choice.target);
        }
        if let Some(tie) = outline_tie_edit {
            params["outline_tie"] = tie;
        }
        (pcbcraft_engine::board::zones::SET_ZONE, params)
    })
}

/// Name the net classes that replace this zone's connection, thermal gap or spoke width for its
/// pads, so the fields above read as the zone's own fallback. A class disagreement is shown as
/// the zone setting applying. Shows nothing when no class is involved. Read-only text, so it
/// publishes no targets; MCP reads the same values as each zone's `effective_thermal`.
fn class_thermal_note(ui: &mut egui::Ui, view: BoardView<'_>, zone: &Zone, handle: &str, unit: pcbcraft_chrome::units::Unit) {
    use pcbcraft_engine::board::class_thermal::Source;
    let Ok(thermal) = view.zone_thermal(zone) else { return };
    if !thermal.class_involved() {
        return;
    }
    let names = |classes: &[uuid::Uuid]| {
        classes.iter().map(|id| view.net_class_name(*id).map_or_else(|| id.to_string(), str::to_owned)).collect::<Vec<_>>().join(", ")
    };
    let connection = match thermal.connection {
        Connection::Thermal => "Thermal",
        Connection::Solid => "Solid",
        Connection::None => "None",
    };
    let label = |value: i64| pcbcraft_chrome::units::label(value, unit);
    ui.label(shell::dim("Net class settings for this zone's pads"));
    for (setting, value, source) in [
        ("Connection", connection.to_owned(), &thermal.sources.connection),
        ("Thermal gap", label(thermal.thermal_gap_nm), &thermal.sources.thermal_gap_nm),
        ("Spoke width", label(thermal.spoke_width_nm), &thermal.sources.spoke_width_nm),
    ] {
        match source {
            Source::Zone => {}
            Source::Class { classes } => {
                ui.label(format!("{setting}: {value} from {}", names(classes)));
            }
            Source::ClassConflict { classes } => {
                ui.label(shell::error(format!("{setting}: {} disagree, so the zone's {value} applies", names(classes))));
            }
        }
    }
    // The zone's own warnings are shown with its fields; add those only the class values cause.
    let own = zone.options.warnings();
    for warning in thermal.options(&zone.options).warnings().into_iter().filter(|warning| !own.contains(warning)) {
        controls::warning(ui, &format!("{handle}:class_thermal_warning"), warning.message());
    }
}

/// Offer every copper layer of the board in stack order as a multi-select, published as
/// `{handle}:layers` with one `{handle}:layers:{layer UUID}` choice per layer. Returns the
/// chosen layers and whether they differ from the zone's. Clearing the last layer is not a
/// change: a zone keeps at least one layer, and the next commit sends the current set.
fn layer_choice(ui: &mut egui::Ui, view: BoardView<'_>, zone: &Zone, handle: &str) -> (Vec<String>, bool) {
    // The layer catalog is in UUID order; list the copper layers in stack order instead.
    let stack: Vec<uuid::Uuid> = view.setup().map(|setup| setup.copper_stack().map(|copper| copper.layer).collect()).unwrap_or_default();
    let mut copper: Vec<_> = view.layers().into_iter().filter(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).collect();
    copper.sort_by_key(|l| stack.iter().position(|layer| *layer == l.id).unwrap_or(usize::MAX));
    let copper: Vec<_> = copper.into_iter().map(|l| (l.id.to_string(), l.name)).collect();
    let refs: Vec<_> = copper.iter().map(|(id, label)| (id.as_str(), label.clone())).collect();
    let current: Vec<String> =
        copper.iter().filter(|(id, _)| zone.layers.iter().any(|layer| layer.to_string() == *id)).map(|(id, _)| id.clone()).collect();
    let mut chosen = current.clone();
    properties::named_multi_choice(ui, "Layers", egui::Id::unique(("zone_layers", zone.id)), &mut chosen, &refs, &format!("{handle}:layers"));
    if chosen.is_empty() {
        return (current, false);
    }
    let changed = chosen != current;
    (chosen, changed)
}

/// Edit ordinary zone options without issuing a command. Explicit forms keep hidden text and
/// use the returned pending/invalid status to prevent review of settings not yet committed by the fields.
/// Turning on Remove unconnected islands clears `min_unconnected_island_area_nm2` and hides its
/// field, since every unconnected island is then removed. `board_min_nm` is the board's minimum
/// track width, which a newly chosen hatch starts at or above so that the engine accepts it.
pub(super) fn edit_options(
    ui: &mut egui::Ui,
    options: &mut Options,
    handle: &str,
    unit: pcbcraft_chrome::units::Unit,
    source: (u64, bool),
    board_min_nm: i64,
) -> bool {
    use crate::board_panels::properties::{discard_zone_length, zone_length};
    ui.label("Priority");
    let (priority, mut pending) = scalar(
        ui,
        ("Priority", &format!("{handle}:priority")),
        u64::from(options.priority),
        (0, 1000, "Enter a whole priority from 0 to 1000."),
        source,
    );
    if let Some(priority) = priority {
        options.priority = priority as u16;
    }
    let mut clearance = options.clearance_nm.is_some();
    let override_clearance = controls::checkbox(ui, &mut clearance, "Clearance override");
    automation::publish(ui, &override_clearance, format!("{handle}:clearance_override"));
    let key = format!("{handle}:clearance");
    if clearance {
        let value = options.clearance_nm.unwrap_or(250_000);
        ui.label("Clearance");
        let (next, waiting) = zone_length(ui, ("Clearance", &key), value, unit, source);
        options.clearance_nm = Some(next.unwrap_or(value));
        pending |= waiting;
    } else if options.clearance_nm.take().is_some() {
        discard_zone_length(ui, ("Clearance", &key));
    }
    for (label, field, value) in
        [("Thermal gap", "thermal_gap", &mut options.thermal_gap_nm), ("Spoke width", "spoke_width", &mut options.spoke_width_nm)]
    {
        ui.label(label);
        let (next, waiting) = zone_length(ui, (label, &format!("{handle}:{field}")), *value, unit, source);
        if let Some(next) = next {
            *value = next;
        }
        pending |= waiting;
    }
    let mut connection = match options.connection {
        Connection::Thermal => "thermal",
        Connection::Solid => "solid",
        Connection::None => "none",
    }
    .to_owned();
    properties::named_choice(
        ui,
        "Connection",
        ui.make_persistent_id((handle, "connection")),
        &mut connection,
        &[("thermal", "Thermal".into()), ("solid", "Solid".into()), ("none", "None".into())],
        &format!("{handle}:connection"),
    );
    options.connection = match connection.as_str() {
        "solid" => Connection::Solid,
        "none" => Connection::None,
        _ => Connection::Thermal,
    };
    ui.label("Minimum island area (mm²)");
    let (area, waiting) = scalar(
        ui,
        ("Minimum island area", &format!("{handle}:minimum_island_area")),
        options.min_island_area_nm2,
        (12, pcbcraft_engine::board::zones::MAX_ISLAND_AREA_NM2, "Enter an area from 0 to 1000000 mm² in whole square nanometres."),
        source,
    );
    if let Some(area) = area {
        options.min_island_area_nm2 = area;
    }
    let remove = controls::checkbox(ui, &mut options.remove_unconnected_islands, "Remove unconnected islands");
    automation::publish(ui, &remove, format!("{handle}:remove_unconnected_islands"));
    if options.remove_unconnected_islands {
        // Every unconnected island is removed, so the area limit has nothing left to decide.
        options.min_unconnected_island_area_nm2 = 0;
    } else {
        ui.label("Unconnected island area limit (mm²)");
        let (limit, waiting) = scalar(
            ui,
            ("Unconnected island area limit", &format!("{handle}:unconnected_island_area_limit")),
            options.min_unconnected_island_area_nm2,
            (12, pcbcraft_engine::board::zones::MAX_ISLAND_AREA_NM2, "Enter an area from 0 to 1000000 mm² in whole square nanometres."),
            source,
        );
        if let Some(limit) = limit {
            options.min_unconnected_island_area_nm2 = limit;
        }
        pending |= waiting;
    }
    pending |= minimum_width(ui, handle, &mut options.min_width_nm, unit, source);
    pending |= hatch(ui, handle, options, unit, source, board_min_nm);
    // Valid but probably unintended settings, such as a width that widens every spoke.
    for warning in options.warnings() {
        controls::warning(ui, &format!("{handle}:minimum_width_warning"), warning.message());
    }
    pending || waiting
}

const MINIMUM_COPPER_WIDTH: &str = "Minimum copper width";

/// Clear transient input when the generator first opens or chooses a different layer.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn discard_options_input(ui: &egui::Ui, handle: &str) {
    use crate::board_panels::properties::discard_zone_length;
    for (label, suffix) in [("Priority", "priority"), ("Minimum island area", "minimum_island_area"), ("Hatch angle", "hatch_angle")] {
        ui.data_mut(|data| data.remove::<Scalar>(ui.scope_id().with((label, format!("{handle}:{suffix}").as_str()))));
    }
    for (label, suffix) in [
        ("Clearance", "clearance"),
        ("Thermal gap", "thermal_gap"),
        ("Spoke width", "spoke_width"),
        ("Unconnected island area limit", "unconnected_island_area_limit"),
        (MINIMUM_COPPER_WIDTH, "minimum_width"),
        ("Hatch line width", "hatch_line_width"),
        ("Hatch gap", "hatch_gap"),
    ] {
        discard_zone_length(ui, (label, &format!("{handle}:{suffix}")));
    }
}

/// The optional fill minimum width: a checkbox enables it with the value of new zones, and
/// the length field then edits it within the shared dimension bounds. Clearing the checkbox
/// stores 0, which turns the option off and discards any draft text. Returns whether the
/// length field holds text that is not yet committed.
fn minimum_width(ui: &mut egui::Ui, handle: &str, width_nm: &mut i64, unit: pcbcraft_chrome::units::Unit, source: (u64, bool)) -> bool {
    use crate::board_panels::properties::{discard_zone_length, zone_length};
    let key = format!("{handle}:minimum_width");
    let mut enabled = *width_nm != 0;
    let toggle = controls::checkbox(ui, &mut enabled, MINIMUM_COPPER_WIDTH)
        .on_hover_text("Removes copper strips narrower than this width from the pour. Removing a narrow connection can leave an isolated island.");
    automation::publish(ui, &toggle, format!("{handle}:minimum_width_enabled"));
    if !enabled {
        if *width_nm != 0 {
            discard_zone_length(ui, (MINIMUM_COPPER_WIDTH, &key));
        }
        *width_nm = 0;
        return false;
    }
    let current = if *width_nm == 0 { DEFAULT_MIN_WIDTH_NM } else { *width_nm };
    let (next, waiting) = zone_length(ui, (MINIMUM_COPPER_WIDTH, &key), current, unit, source);
    *width_nm = next.unwrap_or(current);
    waiting
}

/// The fill style: solid, or a grid with its line width, gap and angle. Choosing Hatched starts
/// with 0.25 mm lines, or the zone's or the board's (`board_min_nm`) minimum width when either
/// is wider, and 0.5 mm gaps. Choosing Solid forgets the grid and any draft text. Returns whether
/// a field holds uncommitted text.
fn hatch(ui: &mut egui::Ui, handle: &str, options: &mut Options, unit: pcbcraft_chrome::units::Unit, source: (u64, bool), board_min_nm: i64) -> bool {
    use crate::board_panels::properties::{discard_zone_length, zone_length};
    let lengths = [("Hatch line width", "hatch_line_width"), ("Hatch gap", "hatch_gap")];
    let mut style = if options.hatch.is_some() { "hatched" } else { "solid" }.to_owned();
    properties::named_choice(
        ui,
        "Fill",
        ui.make_persistent_id((handle, "fill_style")),
        &mut style,
        &[("solid", "Solid".into()), ("hatched", "Hatched".into())],
        &format!("{handle}:fill_style"),
    );
    if style == "solid" {
        if options.hatch.take().is_some() {
            for (label, field) in lengths {
                discard_zone_length(ui, (label, &format!("{handle}:{field}")));
            }
            ui.data_mut(|data| data.remove::<Scalar>(ui.scope_id().with(("Hatch angle", format!("{handle}:hatch_angle").as_str()))));
        }
        return false;
    }
    let start = Hatch { line_width_nm: options.min_width_nm.max(board_min_nm).max(250_000), gap_nm: 500_000, angle_mdeg: 0 };
    let hatch = options.hatch.get_or_insert(start);
    let mut pending = false;
    for ((label, field), value) in lengths.into_iter().zip([&mut hatch.line_width_nm, &mut hatch.gap_nm]) {
        ui.label(label);
        let (next, waiting) = zone_length(ui, (label, &format!("{handle}:{field}")), *value, unit, source);
        *value = next.unwrap_or(*value);
        pending |= waiting;
    }
    ui.label("Hatch angle (°)");
    let (angle, waiting) = scalar(
        ui,
        ("Hatch angle", &format!("{handle}:hatch_angle")),
        u64::from(hatch.angle_mdeg.unsigned_abs()),
        (3, 89_999, "Enter an angle from 0 to under 90 degrees."),
        source,
    );
    if let Some(angle) = angle {
        hatch.angle_mdeg = angle as i32;
    }
    pending | waiting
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
fn scalar(
    ui: &mut egui::Ui,
    field: (&str, &str),
    model: u64,
    (places, max, invalid_message): (u32, u64, &str),
    (revision, retain_hidden): (u64, bool),
) -> (Option<u64>, bool) {
    use pcbcraft_chrome::units::{format_fixed_u64, parse_fixed_u64};
    let (label, handle) = field;
    let id = ui.scope_id().with(field);
    let pass = ui.ctx().cumulative_pass_nr();
    let Some(shown) = format_fixed_u64(model, places) else {
        ui.label(shell::error("This field's decimal scale is unsupported."));
        return (None, true);
    };
    let fresh = || Scalar { text: shown.clone(), revision, model, error: false, edited: false, pass };
    let mut draft = ui
        .data(|d| d.get_temp::<Scalar>(id))
        .filter(|d| d.revision == revision && d.model == model && (retain_hidden || d.pass + 1 >= pass))
        .unwrap_or_else(fresh);
    draft.pass = pass;
    let response =
        ui.scope_builder(egui::UiBuilder::new().scope_id(id.with("input")), |ui| controls::text(ui, &mut draft.text).accessible_name(label)).inner;
    automation::publish(ui, &response, handle);
    if response.changed() {
        draft.edited = true;
        draft.error = false;
    }
    let mut result = None;
    let escaped = response.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if response.has_focus() && !escaped {
        let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: true, ..Default::default() };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
    }
    if escaped {
        response.surrender_focus();
        draft = fresh();
    } else if (response.lost_focus() || (retain_hidden && !draft.error && !response.has_focus())) && draft.edited && draft.text != shown {
        let value = parse_fixed_u64(&draft.text, places).filter(|n| *n <= max);
        if let Some(value) = value {
            result = (value != model).then_some(value);
            draft = fresh();
        } else {
            draft.error = true;
        }
    }
    if draft.error {
        ui.label(shell::error(invalid_message));
    }
    let pending = draft.edited && draft.text != shown;
    if !retain_hidden && response.has_focus() && pending {
        crate::board_panels::mark_property_edit(ui);
    }
    let keep = pending || response.has_focus();
    ui.data_mut(|d| {
        if keep {
            d.insert_temp(id, draft);
        } else {
            d.remove::<Scalar>(id);
        }
    });
    (result, pending)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Equal settings share a row, and settings that only read the same stay apart.
    #[test]
    fn a_merge_offers_every_distinct_set_of_settings() {
        let zone = |id: u128, thermal_gap_nm: i64| Zone {
            id: Uuid::from_u128(id),
            layers: vec![Uuid::from_u128(9)],
            net: Uuid::from_u128(8),
            points: Vec::new(),
            holes: Vec::new(),
            options: Options { thermal_gap_nm, ..Options::default() },
            outline_tie: None,
        };
        let zones = [zone(1, 300_000), zone(2, 300_040), zone(3, 300_000), zone(4, 400_000)];
        let zones: Vec<_> = zones.iter().collect();
        let rows = merge_choices(&zones, &differing_settings(&zones), pcbcraft_chrome::units::Unit::Mm);
        let expected = [(1, "Keep thermal gap 0.3 mm"), (2, "Keep thermal gap 0.30004 mm"), (4, "Keep thermal gap 0.4 mm")];
        assert_eq!(rows, expected.map(|(id, text)| (Uuid::from_u128(id), text.to_owned())));
    }
}
