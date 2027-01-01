//! Board Properties editing: footprint transforms, copper sizes and locks, and the committed
//! length and rotation fields they share. Each returns at most one command for the caller.
use super::{layer_name, property};
use egui::Ui;
use pcbcraft_chrome::{automation, units};

/// Edit one footprint's X, Y, rotation and side in place. Each field submits the full transform
/// through `pcb.set_footprint_transform` once, on release or confirmation, keeping the other
/// values; the caller adds the board and `revision`. Length drafts belong to `view` and
/// `revision`, so another view or a newer revision never submits them. Unchanged values submit nothing.
pub(super) fn footprint_transform(
    ui: &mut Ui,
    footprint: &pcbcraft_engine::board::view::FootprintView<'_>,
    unit: units::Unit,
    view: crate::editor_view::ViewId,
    revision: u64,
) -> Option<(&'static str, serde_json::Value)> {
    let limit = pcbcraft_engine::schematic::MAX_CENTER_NM;
    let handle = format!("footprint_transform:{}:{}", view.0, footprint.id);
    let (mut x, mut y, mut rotation, mut bottom) = (footprint.position.x_nm, footprint.position.y_nm, footprint.rotation, footprint.bottom);
    let mut changed = false;
    ui.label("X");
    if let Some(value) =
        committed_length(ui, ("Footprint X", (view, &footprint.id), Some(&format!("{handle}:x"))), x, -limit..=limit, unit, revision, false)
    {
        (x, changed) = (value, true);
    }
    ui.end_row();
    ui.label("Y");
    if let Some(value) =
        committed_length(ui, ("Footprint Y", (view, &footprint.id), Some(&format!("{handle}:y"))), y, -limit..=limit, unit, revision, false)
    {
        (y, changed) = (value, true);
    }
    ui.end_row();
    ui.label("Rotation");
    if let Some(value) = committed_degrees(ui, ("Footprint rotation", &footprint.id), rotation, &format!("{handle}:rotation")) {
        (rotation, changed) = (value, true);
    }
    ui.end_row();
    ui.label("Side");
    ui.horizontal(|ui| {
        for (key, label, value) in [("top", "Top", false), ("bottom", "Bottom", true)] {
            let response = ui.selectable_label(bottom == value, label);
            automation::publish(ui, &response, format!("{handle}:side:{key}"));
            if response.clicked() && bottom != value {
                (bottom, changed) = (value, true);
            }
        }
    });
    ui.end_row();
    changed.then(|| {
        (
            pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
            serde_json::json!({"footprint":footprint.id,"x_nm":x,"y_nm":y,"rotation":rotation,"side":if bottom { "back" } else { "front" }}),
        )
    })
}

/// Edit a drawing's physical stroke independently of its centreline. SET_DRAWING
/// replaces arc data, so include every original circular edge even for a width edit.
pub(super) fn line_width(
    ui: &mut Ui,
    drawing: &pcbcraft_engine::board::drawing::Drawing,
    unit: units::Unit,
    view: crate::editor_view::ViewId,
    revision: u64,
    default_nm: i64,
) -> Option<(&'static str, serde_json::Value)> {
    use pcbcraft_engine::board::track::{MAX_WIDTH_NM, MIN_WIDTH_NM};
    ui.label("Line width");
    let handle = format!("drawing_width:{}:{}", view.0, drawing.id);
    let width = if let Some(width) = drawing.stroke_nm {
        committed_length(ui, ("Drawing line width", (view, drawing.id), Some(&handle)), width, MIN_WIDTH_NM..=MAX_WIDTH_NM, unit, revision, false)
    } else {
        ui.horizontal(|ui| {
            ui.label("Hairline");
            let label = format!("Use {}", units::edit_label(default_nm, unit));
            pcbcraft_chrome::controls::named_button(ui, true, label, handle).clicked().then_some(default_nm)
        })
        .inner
    };
    ui.end_row();
    width.map(|width| {
        let mut params = serde_json::json!({"drawing":drawing.id,"points":drawing.points,"closed":drawing.closed,"stroke_nm":width});
        if !drawing.arcs.is_empty() {
            params["arcs"] = serde_json::json!(drawing.arcs);
        }
        (pcbcraft_engine::SET_DRAWING, params)
    })
}

/// Keep overall size available in Properties. Individual edge and corner edits live on the canvas.
/// Width and height use the command's default smaller-coordinate anchor.
pub(super) fn outline_dimensions(
    ui: &mut Ui,
    drawing: &pcbcraft_engine::board::drawing::Drawing,
    unit: units::Unit,
    view: crate::editor_view::ViewId,
    revision: u64,
) -> Option<(&'static str, serde_json::Value)> {
    use pcbcraft_engine::board::drawing::dimensions::MAX_DIMENSION_NM;
    let handle = format!("outline_dimension:{}:{}", view.0, drawing.id);
    let salt = (view, drawing.id);
    let mut edit = None;
    for (axis, label, name) in [(0, "Width", "width"), (1, "Height", "height")] {
        let Some((low, high)) = drawing.extent(axis).filter(|_| drawing.arcs.is_empty() || drawing.can_stretch(axis)) else { continue };
        ui.label(label);
        let accessible = if axis == 0 { "Outline width" } else { "Outline height" };
        let target = format!("{handle}:{name}");
        if let Some(value) = committed_length(ui, (accessible, salt, Some(&target)), high - low, 1..=MAX_DIMENSION_NM, unit, revision, false) {
            edit = Some(serde_json::json!({"drawing":drawing.id,"dimension":name,"value_nm":value}));
        }
        ui.end_row();
    }
    edit.map(|params| (pcbcraft_engine::SET_OUTLINE_DIMENSION, params))
}

/// A whole-degree rotation field, 0 through 359 with wrap-around, that keeps its draft while
/// dragged or typed into and returns once on release or confirmation, only when it changed.
fn committed_degrees(ui: &mut Ui, salt: (&str, impl std::hash::Hash + std::fmt::Debug), model: u16, handle: &str) -> Option<u16> {
    let id = ui.scope_id().with(&salt);
    let mut value = ui.data(|data| data.get_temp::<i64>(id)).unwrap_or(i64::from(model));
    let response = ui.add(egui::DragValue::new(&mut value).speed(1.0).suffix("°"));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, salt.0));
    automation::publish(ui, &response, handle);
    let commit = response.drag_stopped() || (response.changed() && !response.dragged());
    if response.dragged() || response.has_focus() {
        ui.data_mut(|data| data.insert_temp(id, value));
    } else {
        ui.data_mut(|data| data.remove::<i64>(id));
    }
    let degrees = value.rem_euclid(360) as u16;
    (commit && degrees != model).then_some(degrees)
}

/// Property controls return domain edits or a captured chooser request to their owning view.
pub(super) enum CopperAction {
    Command(&'static str, serde_json::Value),
    ChooseViaNet(Vec<uuid::Uuid>),
}

/// The selected via when the selection holds nothing else.
pub(super) fn sole_via(target: pcbcraft_engine::board::view::BoardView<'_>, selected: &std::collections::BTreeSet<uuid::Uuid>) -> Option<uuid::Uuid> {
    let mut ids = selected.iter();
    let id = ids.next().filter(|_| ids.next().is_none())?;
    target.vias().iter().find(|via| via.id == *id).map(|via| via.id)
}

/// Inspect selected copper and atomically change its lock state; locked or mixed-locked selections keep sizes read-only.
/// Returns at most one command or a net-chooser request. The caller adds the board and `revision`
/// to commands and captures the selection for chooser requests. Length drafts belong to `view`,
/// `revision` and the whole selection.
/// Committed numeric fields take priority over a simultaneous net-chooser request.
/// Mixed track widths show the first width and set all of them; vias
/// of different sizes show "Mixed" and stay read-only, since each via field sends both sizes.
/// Selected circular arcs come first through [`arc_properties`].
/// While selected tracks meet at a sharp corner, "Corner radius" shows 0, and a committed radius
/// sends `pcb.round_track_corners` for the selected tracks. Without such a corner it is hidden.
pub(super) fn copper_properties(
    ui: &mut Ui,
    target: pcbcraft_engine::board::view::BoardView<'_>,
    selected: &std::collections::BTreeSet<uuid::Uuid>,
    unit: units::Unit,
    view: crate::editor_view::ViewId,
    revision: u64,
    net_choices: &[crate::board_net_choice::NetChoice],
) -> Option<CopperAction> {
    use pcbcraft_engine::board::track::{MAX_VIA_DIAMETER_NM, MAX_WIDTH_NM, MIN_VIA_DRILL_NM, MIN_WIDTH_NM};
    let tracks: Vec<_> = target.tracks().iter().filter(|track| selected.contains(&track.id)).collect();
    let vias: Vec<_> = target.vias().iter().filter(|via| selected.contains(&via.id)).collect();
    let arcs: Vec<_> = target.arc_tracks().iter().filter(|arc| selected.contains(&arc.id)).collect();
    // The whole selection: a draft typed for some tracks never applies to a grown selection.
    let salt = (view, selected);
    let selection = egui::Id::unique((target.target, selected)).value();
    let handle = format!("copper_properties:{}:{selection:016x}", view.0);
    let mut edit = None;
    property(ui, "Selected tracks", &tracks.len().to_string());
    property(ui, "Selected vias", &vias.len().to_string());
    if !arcs.is_empty() {
        property(ui, "Selected arcs", &arcs.len().to_string());
        if let Some(params) = arc_properties(ui, target, &arcs, unit, salt, &handle, revision) {
            return Some(CopperAction::Command(pcbcraft_engine::board::arc::SET_ARCS, params));
        }
    }
    if tracks.is_empty() && vias.is_empty() {
        return None;
    }
    let any_locked = tracks.iter().any(|track| track.locked) || vias.iter().any(|via| via.locked);
    let all_locked = tracks.iter().all(|track| track.locked) && vias.iter().all(|via| via.locked);
    let mut lock = if all_locked {
        "Locked"
    } else if any_locked {
        "Mixed"
    } else {
        "Unlocked"
    };
    let original_lock = lock;
    ui.label("Lock");
    let response = pcbcraft_chrome::controls::Choice::from_id_salt(("copper_lock", salt)).selected_text(lock).show_ui(ui, |ui| {
        for (key, label) in [("unlocked", "Unlocked"), ("locked", "Locked")] {
            let option = ui.selectable_value(&mut lock, label, label);
            automation::publish(ui, &option, format!("{handle}:lock:{key}"));
        }
    });
    response.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Copper lock"));
    automation::publish(ui, &response.response, format!("{handle}:lock"));
    ui.end_row();
    if lock != original_lock {
        let mut params = serde_json::json!({"locked":lock == "Locked"});
        if !tracks.is_empty() {
            params["tracks"] = serde_json::json!(tracks.iter().map(|track| track.id).collect::<Vec<_>>());
        }
        if !vias.is_empty() {
            params["vias"] = serde_json::json!(vias.iter().map(|via| via.id).collect::<Vec<_>>());
        }
        return Some(CopperAction::Command(pcbcraft_engine::SET_COPPER_LOCKED, params));
    }
    if let Some(first) = tracks.first() {
        let layers = target.layers();
        if tracks.iter().all(|track| track.layer == first.layer)
            && let Some(layer) = layers.iter().find(|layer| layer.id == first.layer)
        {
            property(ui, "Layer", layer_name(layer, &layers));
        }
        ui.label("Width");
        // With mixed widths, an entered value equal to the first width still sets every track.
        let mixed = tracks.iter().any(|track| track.width_nm != first.width_nm);
        if let Some(width) = ui
            .add_enabled_ui(!any_locked, |ui| {
                committed_length(
                    ui,
                    ("Selected track width", salt, Some(&format!("{handle}:width"))),
                    first.width_nm,
                    MIN_WIDTH_NM..=MAX_WIDTH_NM,
                    unit,
                    revision,
                    mixed,
                )
            })
            .inner
        {
            edit = Some((
                pcbcraft_engine::SET_TRACK_WIDTH,
                serde_json::json!({"tracks":tracks.iter().map(|t| t.id).collect::<Vec<_>>(),"width_nm":width}),
            ));
        }
        ui.end_row();
        // The field shows 0 (sharp) and commits any radius typed into it; the engine refuses,
        // unchanged, a radius that does not fit. Once every corner is an arc there is nothing
        // left to round, and a 0 here would contradict the canvas.
        if pcbcraft_engine::board::round_corners::has_sharp_joint(&tracks) {
            ui.label("Corner radius");
            if let Some(radius) = ui
                .add_enabled_ui(!any_locked, |ui| {
                    committed_length(
                        ui,
                        ("Round selected track corners", salt, Some(&format!("{handle}:corner_radius"))),
                        0,
                        1..=pcbcraft_engine::board::round_corners::MAX_RADIUS_NM,
                        unit,
                        revision,
                        false,
                    )
                })
                .inner
            {
                edit = Some((
                    pcbcraft_engine::board::round_corners::ROUND_CORNERS,
                    serde_json::json!({"tracks":tracks.iter().map(|t| t.id).collect::<Vec<_>>(),"radius_nm":radius}),
                ));
            }
            ui.end_row();
        }
    }
    if let Some(first) = vias.first() {
        let choices = net_choices;
        let current = if vias.iter().any(|v| v.net_assignment != first.net_assignment) {
            "Mixed".to_owned()
        } else if let Some(address) = first.net_assignment {
            let state = target.via_net_state(address);
            choices.iter().find(|c| c.id == Some(address.net)).map_or_else(
                || format!("{} ({state})", address.net),
                |c| if state == "active" { c.label.clone() } else { format!("{} ({state})", c.label) },
            )
        } else {
            "Automatic".to_owned()
        };
        ui.label("Net");
        let net = ui.add_enabled_ui(!any_locked, |ui| crate::board_net_choice::trigger(ui, "Via net", &current)).inner;
        automation::publish(ui, &net, format!("{handle}:via_net"));
        if net.clicked() {
            // Focus loss may have committed Width earlier in this frame. Publish that edit
            // first; a subsequent click opens the chooser against its resulting revision.
            return Some(match edit {
                Some((command, params)) => CopperAction::Command(command, params),
                None => CopperAction::ChooseViaNet(vias.iter().map(|v| v.id).collect()),
            });
        }
        ui.end_row();
        if let Some(action) = via_protection(ui, &vias, &handle, salt) {
            // As with Net, a width committed earlier in this frame is published first.
            return Some(match edit {
                Some((command, params)) => CopperAction::Command(command, params),
                None => action,
            });
        }
    }
    if let Some(first) = vias.first()
        && !vias.iter().all(|via| (via.diameter_nm, via.drill_nm) == (first.diameter_nm, first.drill_nm))
    {
        // One field would overwrite the other dimension on every via; select matching vias to edit.
        property(ui, "Via pad", "Mixed");
        property(ui, "Via drill", "Mixed");
    } else if let Some(first) = vias.first() {
        let ids: Vec<_> = vias.iter().map(|via| via.id).collect();
        ui.label("Via pad");
        if let Some(pad) = ui
            .add_enabled_ui(!any_locked, |ui| {
                // The pad must stay larger than the drill; a smaller pad is refused rather than
                // silently shrinking the drill, matching the drill field's own limit.
                committed_length(
                    ui,
                    ("Selected via pad", salt, Some(&format!("{handle}:via_pad"))),
                    first.diameter_nm,
                    first.drill_nm + 1..=MAX_VIA_DIAMETER_NM,
                    unit,
                    revision,
                    false,
                )
            })
            .inner
        {
            edit = Some((pcbcraft_engine::SET_VIA_SIZE, serde_json::json!({"vias":ids,"via_diameter_nm":pad,"via_drill_nm":first.drill_nm})));
        }
        ui.end_row();
        ui.label("Via drill");
        if let Some(drill) = ui
            .add_enabled_ui(!any_locked, |ui| {
                committed_length(
                    ui,
                    ("Selected via drill", salt, Some(&format!("{handle}:via_drill"))),
                    first.drill_nm,
                    MIN_VIA_DRILL_NM..=first.diameter_nm - 1,
                    unit,
                    revision,
                    false,
                )
            })
            .inner
        {
            edit = Some((pcbcraft_engine::SET_VIA_SIZE, serde_json::json!({"vias":ids,"via_diameter_nm":first.diameter_nm,"via_drill_nm":drill})));
        }
        ui.end_row();
    }
    edit.map(|(command, params)| CopperAction::Command(command, params))
}

/// Show the selected circular arcs. Layer (a copper layer choice) and width are editable and
/// return the board's complete arc list with the change applied to every selected arc, for one
/// revision-checked `pcb.set_arc_tracks` edit. A mixed layer or width shows "Mixed" or the first
/// width; choosing or entering a value sets it on all of them. One arc also shows its radius,
/// center, ends, direction and length read-only: no command derives a new arc from a changed
/// radius or end. Publishes `{handle}:arc_layer`, `{handle}:arc_layer:{layer id}` per copper
/// layer and `{handle}:arc_width`. The caller adds the board and revision.
fn arc_properties(
    ui: &mut Ui,
    target: pcbcraft_engine::board::view::BoardView<'_>,
    arcs: &[&pcbcraft_engine::board::arc::ArcTrack],
    unit: units::Unit,
    salt: impl std::hash::Hash + std::fmt::Debug + Copy,
    handle: &str,
    revision: u64,
) -> Option<serde_json::Value> {
    use pcbcraft_engine::board::{
        arc::{Direction, geometry::ArcGeometry},
        setup::LayerPurpose,
        track::{MAX_WIDTH_NM, MIN_WIDTH_NM},
    };
    let first = arcs.first()?;
    let layers = target.layers();
    let mixed_layer = arcs.iter().any(|arc| arc.layer != first.layer);
    let current = if mixed_layer {
        "Mixed".to_owned()
    } else {
        layers.iter().find(|layer| layer.id == first.layer).map_or_else(|| first.layer.to_string(), |layer| layer_name(layer, &layers).to_owned())
    };
    let mut layer = None;
    ui.label("Arc layer");
    let response = pcbcraft_chrome::controls::Choice::from_id_salt(("arc_layer", salt)).selected_text(current).show_ui(ui, |ui| {
        for record in layers.iter().filter(|record| record.purpose == LayerPurpose::Copper) {
            let option = ui.selectable_label(!mixed_layer && record.id == first.layer, layer_name(record, &layers));
            automation::publish(ui, &option, format!("{handle}:arc_layer:{}", record.id));
            if option.clicked() && (mixed_layer || record.id != first.layer) {
                layer = Some(record.id);
            }
        }
    });
    response.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Arc layer"));
    automation::publish(ui, &response.response, format!("{handle}:arc_layer"));
    ui.end_row();
    ui.label("Arc width");
    let mixed_width = arcs.iter().any(|arc| arc.width_nm != first.width_nm);
    let width = committed_length(
        ui,
        ("Selected arc width", salt, Some(&format!("{handle}:arc_width"))),
        first.width_nm,
        MIN_WIDTH_NM..=MAX_WIDTH_NM,
        unit,
        revision,
        mixed_width,
    );
    ui.end_row();
    if let [arc] = arcs
        && let Ok(geometry) = ArcGeometry::from_track(arc)
    {
        let point = |at: pcbcraft_engine::schematic::Point| format!("{}, {}", units::label(at.x_nm, unit), units::label(at.y_nm, unit));
        property(ui, "Radius", &units::label(geometry.radius().round() as i64, unit));
        property(ui, "Center", &point(arc.center));
        property(ui, "Start", &point(arc.start));
        property(ui, "End", &point(arc.end));
        property(ui, "Direction", if arc.direction == Direction::Clockwise { "Clockwise" } else { "Counterclockwise" });
        if let Some(length) = arc.length_nm() {
            property(ui, "Length", &units::label(length, unit));
        }
    }
    if layer.is_none() && width.is_none() {
        return None;
    }
    let next: Vec<_> = target
        .arc_tracks()
        .iter()
        .map(|arc| {
            let mut arc = arc.clone();
            if arcs.iter().any(|selected| selected.id == arc.id) {
                arc.layer = layer.unwrap_or(arc.layer);
                arc.width_nm = width.unwrap_or(arc.width_nm);
            }
            arc
        })
        .collect();
    Some(serde_json::json!({ "arcs": next }))
}

/// Choose the protection of the selected vias: the board default or one IPC-4761 based value.
/// Differing values show "Mixed". Choosing a value that every selected via already has submits
/// nothing. Locked vias stay editable because protection changes no copper. Publishes
/// `{handle}:via_protection` and one `{handle}:via_protection:{value}` target per choice, with
/// `board_default` for following the board default.
fn via_protection(
    ui: &mut Ui,
    vias: &[&pcbcraft_engine::board::track::Via],
    handle: &str,
    salt: impl std::hash::Hash + std::fmt::Debug,
) -> Option<CopperAction> {
    use pcbcraft_engine::board::via_protection::ViaProtection;
    let first = vias.first()?;
    // `None` is a mixed selection; `Some(None)` follows the board default.
    let mut protection = vias.iter().all(|via| via.protection == first.protection).then_some(first.protection);
    let original = protection;
    let shown = match protection {
        None => "Mixed",
        Some(None) => "Board default",
        Some(Some(value)) => value.label(),
    };
    ui.label("Protection");
    let response = pcbcraft_chrome::controls::Choice::from_id_salt(("via_protection", salt)).selected_text(shown).show_ui(ui, |ui| {
        let option = ui.selectable_value(&mut protection, Some(None), "Board default");
        automation::publish(ui, &option, format!("{handle}:via_protection:board_default"));
        for value in ViaProtection::ALL {
            let option = ui.selectable_value(&mut protection, Some(Some(value)), value.label());
            automation::publish(ui, &option, format!("{handle}:via_protection:{}", value.as_str()));
        }
    });
    response.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Via protection"));
    automation::publish(ui, &response.response, format!("{handle}:via_protection"));
    ui.end_row();
    if protection == original {
        return None;
    }
    let chosen = protection?;
    Some(CopperAction::Command(
        pcbcraft_engine::SET_VIA_PROTECTION,
        serde_json::json!({"vias":vias.iter().map(|via| via.id).collect::<Vec<_>>(),"protection":chosen.map(ViaProtection::as_str)}),
    ))
}

/// An in-progress length edit, tied to the model value, display unit and project revision it
/// started from, and to a field shown in every pass since. A changed selection or view, any
/// other edit (including a peer's), undo or a unit switch discards it instead of submitting
/// stale text against the new revision.
#[derive(Clone, Debug)]
struct LengthDraft {
    text: String,
    model_nm: i64,
    unit: units::Unit,
    revision: u64,
    pass: u64,
    edited: bool,
    error: Option<String>,
}

/// A length text field using the shared parser: it shows exact editable text in the display unit,
/// accepts `mil`, `mm` or `in` suffixes over that default, and returns whole nanometres once, when
/// focus leaves with changed text that parses inside `range`. Untouched text never re-parses, so
/// no rounding reaches the model. Escape restores the model value; invalid or out-of-range text
/// stays editable with an error and submits nothing. A draft from an earlier `revision`, or one
/// whose field was hidden for a pass, is dropped unsubmitted. When `mixed`, the shown model value
/// stands for several differing values, so any edited text that parses is returned, even text
/// equal to it; untouched text still submits nothing. The salt's name is the accessible label.
fn committed_length(
    ui: &mut Ui,
    field: (&str, impl std::hash::Hash + std::fmt::Debug, Option<&str>),
    model_nm: i64,
    range: std::ops::RangeInclusive<i64>,
    unit: units::Unit,
    revision: u64,
    mixed: bool,
) -> Option<i64> {
    length_edit(ui, field, model_nm, range, unit, (revision, false), mixed).0
}

/// Return both the committed value and whether visible input is still uncommitted or invalid.
/// An explicit form can retain a draft across hidden passes, unlike immediate canvas properties.
fn length_edit(
    ui: &mut Ui,
    field: (&str, impl std::hash::Hash + std::fmt::Debug, Option<&str>),
    model_nm: i64,
    range: std::ops::RangeInclusive<i64>,
    unit: units::Unit,
    (revision, retain_hidden): (u64, bool),
    mixed: bool,
) -> (Option<i64>, bool) {
    let (label, salt, handle) = field;
    let id = ui.scope_id().with((label, salt));
    let shown = units::edit_label(model_nm, unit);
    let pass = ui.ctx().cumulative_pass_nr();
    let fresh = || LengthDraft { text: shown.clone(), model_nm, unit, revision, pass, edited: false, error: None };
    let mut draft = ui
        .data(|data| data.get_temp::<LengthDraft>(id))
        .filter(|d| (d.model_nm, d.unit, d.revision) == (model_nm, unit, revision) && (retain_hidden || d.pass + 1 >= pass))
        .unwrap_or_else(fresh);
    draft.pass = pass;
    let mut committed = None;
    let child = egui::UiBuilder::new().layout(egui::Layout::top_down(egui::Align::Min));
    let child = if retain_hidden { child.scope_id(id.with("input")) } else { child };
    ui.scope_builder(child, |ui| {
        let response = pcbcraft_chrome::controls::text(ui, &mut draft.text).accessible_name(label);
        if let Some(handle) = handle {
            pcbcraft_chrome::automation::publish(ui, &response, handle);
        }
        if response.gained_focus() {
            // Like the spin fields this replaces, focusing selects the value so typing overwrites it.
            let mut state = egui::TextEdit::load_state(ui.ctx(), response.id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(&draft.text)));
            state.store(ui.ctx(), response.id);
        }
        if response.changed() {
            (draft.edited, draft.error) = (true, None);
        }
        // egui drops focus on Escape before this frame's shortcuts run, so the board would also
        // clear its selection. Keep Escape for the field instead: it restores the model value.
        let escaped = response.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if response.has_focus() && !escaped {
            let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: true, ..Default::default() };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
        }
        if escaped {
            response.surrender_focus();
            draft = fresh();
        } else if response.lost_focus() || (retain_hidden && draft.edited && draft.error.is_none() && !response.has_focus()) {
            if !draft.edited || (draft.text == shown && !mixed) {
                draft = fresh();
            } else {
                match units::parse_length(&draft.text, unit) {
                    Err(error) => draft.error = Some(error.to_string()),
                    Ok(nm) if !range.contains(&nm) => {
                        draft.error = Some(format!("Enter {} to {}", units::label(*range.start(), unit), units::label(*range.end(), unit)));
                    }
                    Ok(nm) => {
                        committed = (nm != model_nm || mixed).then_some(nm);
                        draft = fresh();
                    }
                }
            }
        }
        if let Some(error) = &draft.error {
            ui.label(pcbcraft_chrome::shell::error(error.as_str()));
        }
        if !retain_hidden && response.has_focus() && draft.edited && (draft.text != shown || mixed) {
            super::mark_property_edit(ui);
        }
        if response.has_focus() || draft.text != shown || draft.error.is_some() {
            ui.data_mut(|data| data.insert_temp(id, draft.clone()));
        } else {
            ui.data_mut(|data| data.remove::<LengthDraft>(id));
        }
    });
    (committed, draft.edited && (draft.text != shown || mixed))
}

/// Zone dimensions reuse the same parser and report when a field is not ready for a review.
pub(crate) fn zone_length(ui: &mut Ui, field: (&str, &str), value: i64, unit: units::Unit, source: (u64, bool)) -> (Option<i64>, bool) {
    let (label, handle) = field;
    length_edit(
        ui,
        (label, handle, Some(handle)),
        value,
        pcbcraft_engine::board::track::MIN_WIDTH_NM..=pcbcraft_engine::board::track::MAX_WIDTH_NM,
        unit,
        source,
        false,
    )
}

/// Outline pullback lengths accept 0 through `MAX_OUTLINE_PULLBACK_NM` with the same unit parser.
pub(crate) fn pullback_length(ui: &mut Ui, field: (&str, &str), value: i64, unit: units::Unit, source: (u64, bool)) -> (Option<i64>, bool) {
    let (label, handle) = field;
    length_edit(ui, (label, handle, Some(handle)), value, 0..=pcbcraft_engine::board::zones::MAX_OUTLINE_PULLBACK_NM, unit, source, false)
}

/// A disabled clearance override no longer has an applicable input or validation error.
pub(crate) fn discard_zone_length(ui: &Ui, field: (&str, &str)) {
    let id = ui.scope_id().with(field);
    ui.data_mut(|data| data.remove::<LengthDraft>(id));
}

/// Format a 3D transform's composed origin (in display units) and X/Z basis axes.
pub(crate) fn format_model_transform(tf: &pcbcraft_geometry::Transform, unit: units::Unit) -> String {
    let [tx, ty, tz] = tf.translation_nm;
    let [ax, _, az] = tf.axes;
    let axis = |v: [f64; 3]| format!("({:.3}, {:.3}, {:.3})", clean_zero(v[0]), clean_zero(v[1]), clean_zero(v[2]));
    format!("({}, {}, {}) · X {} · Z {}", units::label(tx, unit), units::label(ty, unit), units::label(tz, unit), axis(ax), axis(az))
}

/// Display axis components with magnitude below `1e-9` as positive zero.
fn clean_zero(v: f64) -> f64 {
    if v.abs() < 1e-9 { 0.0 } else { v }
}

/// Format a model record's `source_frame` metadata in display units.
pub(crate) fn format_source_frame(sf: &pcbcraft_engine::library::parts::SourceFrame, unit: units::Unit) -> String {
    let mut parts = Vec::new();
    if sf.up_axis == Some(pcbcraft_engine::library::parts::UpAxis::Y) {
        parts.push("Y-up".to_owned());
    }
    if let Some(o) = sf.origin_offset {
        parts.push(format!("origin ({}, {}, {})", units::label(o.x_nm, unit), units::label(o.y_nm, unit), units::label(o.z_nm, unit)));
    }
    parts.join(", ")
}

/// Format a package binding's `alignment` metadata in display units and degrees.
pub(crate) fn format_alignment(alignment: &pcbcraft_engine::library::parts::Alignment, unit: units::Unit) -> String {
    let mut parts = Vec::new();
    if let Some(o) = alignment.offset {
        parts.push(format!("offset ({}, {}, {})", units::label(o.x_nm, unit), units::label(o.y_nm, unit), units::label(o.z_nm, unit)));
    }
    if let Some(r) = alignment.rotation_mdeg {
        let deg = |mdeg: u32| {
            let v = f64::from(mdeg) / 1000.0;
            if mdeg.is_multiple_of(1000) { format!("{v:.0}°") } else { format!("{v:.3}°") }
        };
        parts.push(format!("rot ({}, {}, {})", deg(r.x), deg(r.y), deg(r.z)));
    }
    parts.join(", ")
}

/// Format an imported STEP body's per-axis `scale_ppm` as unitless factors.
pub(crate) fn format_scale_ppm(scale: pcbcraft_engine::board::footprint_assets::Axes) -> String {
    let factor = |v: u32| format!("{:.3}", f64::from(v) * 1e-6);
    format!("({}, {}, {})", factor(scale.x), factor(scale.y), factor(scale.z))
}

/// Show `Embed` as “Embedded” and `Link` as “Linked” in Properties.
fn storage_label(storage: pcbcraft_engine::part_instances::model_storage::ModelMode) -> &'static str {
    match storage {
        pcbcraft_engine::part_instances::model_storage::ModelMode::Embed => "Embedded",
        pcbcraft_engine::part_instances::model_storage::ModelMode::Link => "Linked",
    }
}

/// Use the trimmed source filename or, if missing or blank, the record name and
/// library/id with revision. Append the storage label when requested.
fn body_display_name(body: &pcbcraft_engine::board::model_pose::ResolvedModelBody, include_storage: bool) -> String {
    let base = if let Some(path) = body.source_path.as_deref() {
        let leaf = path.rsplit(['/', '\\']).next().unwrap_or(path).trim();
        if !leaf.is_empty() {
            leaf.to_owned()
        } else {
            format!("{} ({}/{} r{})", body.record.name, body.definition.library, body.definition.id, body.definition.revision)
        }
    } else {
        format!("{} ({}/{} r{})", body.record.name, body.definition.library, body.definition.id, body.definition.revision)
    };
    if include_storage { format!("{base} ({})", storage_label(body.storage)) } else { base }
}

/// Display resolved 3D model metadata, source frame, alignment and composed world pose inside
/// a 2-column Properties grid, publishing automation handles for inspection.
pub(crate) fn footprint_model_rows(
    ui: &mut Ui,
    model: &pcbcraft_engine::board::model_pose::ResolvedFootprintModel,
    world_pose: Option<&pcbcraft_geometry::Transform>,
    unit: units::Unit,
    handle: &str,
) {
    if model.bodies.len() > 1 {
        property(ui, "3D models", &format!("{} bodies", model.bodies.len()));

        ui.label("Model binding");
        let binding_label = ui.label(model.status.label());
        automation::publish(ui, &binding_label, format!("{handle}:model_binding"));
        ui.end_row();

        if let Some(storage) = model.storage {
            property(ui, "Model storage", storage_label(storage));
        }

        if let Some(note) = &model.pose_unavailable_reason {
            ui.label("3D world pose");
            let pose_label = ui.label(note.as_str());
            automation::publish(ui, &pose_label, format!("{handle}:model_world_pose"));
            ui.end_row();
        }

        let show_per_body_storage = model.storage.is_none();
        for (index, body) in model.bodies.iter().enumerate() {
            let n = index + 1;
            property(ui, &format!("Body {n}"), &body_display_name(body, show_per_body_storage));
            if let Some(alignment) = &body.alignment {
                property(ui, &format!("Body {n} alignment"), &format_alignment(alignment, unit));
            }
            if let Some(scale) = body.scale_ppm {
                property(ui, &format!("Body {n} scale"), &format_scale_ppm(scale));
            }
            if let Some(pose) = &body.world_pose {
                ui.label(format!("Body {n} world pose"));
                let pose_label = ui.label(format_model_transform(pose, unit));
                automation::publish(ui, &pose_label, format!("{handle}:model_world_pose:{index}"));
                ui.end_row();
            }
        }
        if let Some(reason) = &model.reason {
            property(ui, "Model note", reason);
        }
        return;
    }

    if let Some(body) = model.bodies.first().filter(|b| b.kicad_rotation) {
        property(ui, "3D model", &body_display_name(body, false));
    } else if let Some(definition) = &model.definition {
        let label = match &model.record {
            Some(record) => format!("{} ({}/{} r{})", record.name, definition.library, definition.id, definition.revision),
            None => format!("{}/{} r{}", definition.library, definition.id, definition.revision),
        };
        property(ui, "3D model", &label);
    } else {
        property(ui, "3D model", "None");
    }

    ui.label("Model binding");
    let binding_label = ui.label(model.status.label());
    automation::publish(ui, &binding_label, format!("{handle}:model_binding"));
    ui.end_row();

    if let Some(storage) = model.storage {
        property(ui, "Model storage", storage_label(storage));
    }
    if let Some(sf) = &model.source_frame {
        property(ui, "Source frame", &format_source_frame(sf, unit));
    }
    if let Some(alignment) = &model.alignment {
        property(ui, "Model alignment", &format_alignment(alignment, unit));
    }
    if let Some(scale) = model.bodies.first().and_then(|b| b.scale_ppm) {
        property(ui, "Model scale", &format_scale_ppm(scale));
    }

    if let Some(world_pose) = world_pose {
        ui.label("3D world pose");
        let pose_label = ui.label(format_model_transform(world_pose, unit));
        automation::publish(ui, &pose_label, format!("{handle}:model_world_pose"));
        ui.end_row();
    } else if let Some(note) = &model.pose_unavailable_reason {
        ui.label("3D world pose");
        let pose_label = ui.label(note.as_str());
        automation::publish(ui, &pose_label, format!("{handle}:model_world_pose"));
        ui.end_row();
    }

    if let Some(reason) = &model.reason {
        property(ui, "Model note", reason);
    }
}
