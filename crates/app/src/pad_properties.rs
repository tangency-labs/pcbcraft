//! Shared pad-stack fields for reusable footprints and placed-pad overrides.

use egui::{Id, Ui};
use pcbcraft_chrome::{automation, controls, properties, shell, units::Unit};
use pcbcraft_engine::{
    board::{
        definition::{CopperBinding, PadShape, RectPad},
        padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack},
        setup::Stratum,
        view::BoardView,
    },
    schematic::Point,
};
use serde_json::{Value, json};

/// Shown when a placed castellated pad is inspected read-only because overrides are unsupported.
pub(super) const CASTELLATED_OVERRIDE_NOTICE: &str = "Board-local pad overrides do not support castellated pads.";

/// Unapplied fields of a selected pad, with the properties and the revision they were typed over.
#[derive(Clone)]
struct Staged {
    revision: u64,
    base: RectPad,
    draft: RectPad,
}

/// Edit the selected pad: its board-local properties are staged until Apply or Reset, and its
/// test point changes at once, also on a locked part. An edit that leaves the pad's own
/// properties alone, such as a mark, keeps what is staged; any other change of the pad drops it.
/// Returns the command and its parameters, without board and revision.
pub(super) fn placed(
    ui: &mut Ui,
    board: BoardView<'_>,
    address: (&str, &str),
    unit: Unit,
    view: crate::editor_view::ViewId,
    revision: u64,
    enabled: bool,
) -> Option<(&'static str, Value)> {
    let (footprint, number) = address;
    let handle = format!("pad_inspector:{}:{footprint}:{number}", view.0);
    let auth = board.pad_properties(footprint, number)?;
    let castellated = auth.default.castellated || auth.effective.castellated;
    let id = ui.make_persistent_id(("pad-properties", board.target.board, footprint, number));
    let mut draft = if castellated {
        auth.effective.clone()
    } else {
        // The staged fields were shown one edit ago at most, and that edit left the pad itself
        // alone: a test point mark, from here or from the context menu.
        ui.data_mut(|data| data.get_temp::<Staged>(id))
            .filter(|staged| (staged.revision..=staged.revision + 1).contains(&revision) && staged.base == *auth.effective)
            .map_or_else(|| auth.effective.clone(), |staged| staged.draft)
    };
    let placement = board.footprint(footprint)?;
    let layers = layer_choices(board, placement.bottom);
    let mut action = None;
    properties::identity(ui, "Pad Properties", &format!("{} · Pad {number}", placement.reference));
    ui.label(if auth.overridden { "Board override" } else { "Footprint default" });
    if castellated {
        ui.label(shell::dim(CASTELLATED_OVERRIDE_NOTICE));
    }
    let object = crate::board_test_points::marks::Object::Pad { footprint: footprint.to_owned(), pad: number.to_owned() };
    let mark =
        ui.add_enabled_ui(enabled, |ui| crate::board_test_points::marks::field(ui, view, &object, board, std::slice::from_ref(&placement))).inner;
    ui.add_enabled_ui(enabled && !auth.locked && !castellated, |ui| {
        egui::ScrollArea::vertical().id_salt(id).max_height(440.).show(ui, |ui| {
            default_fields(ui, id, &mut draft, unit, &handle);
            stack_fields(ui, id.with("stack"), &mut draft, unit, Some(&layers), Some(&handle));
        });
        ui.horizontal_wrapped(|ui| {
            let apply = ui.add_enabled_ui(!castellated && draft != *auth.effective, |ui| controls::button(ui, "Apply")).inner;
            automation::publish(ui, &apply, format!("{handle}:apply"));
            if apply.clicked() {
                action = Some(json!({"footprint":footprint,"pad":number,"properties":draft}));
            }
            if auth.overridden {
                let reset = controls::button(ui, "Reset to footprint");
                automation::publish(ui, &reset, format!("{handle}:reset"));
                if reset.clicked() {
                    action = Some(json!({"footprint":footprint,"pad":number,"properties":null}));
                }
            }
        });
    });
    if draft != *auth.effective {
        crate::board_panels::mark_property_edit(ui);
    }
    ui.data_mut(|data| data.insert_temp(id, Staged { revision, base: auth.effective.clone(), draft }));
    mark.map(|params| (pcbcraft_engine::SET_TEST_POINT, params))
        .or_else(|| action.map(|params| (pcbcraft_engine::board::padstack::SET_PAD_PROPERTIES, params)))
}

/// Name each physical copper layer while keeping library selectors relative to mounting.
pub(super) fn layer_choices(board: BoardView<'_>, bottom: bool) -> Vec<(CopperSelector, String)> {
    board.setup().map_or_else(Vec::new, |setup| {
        let order: Vec<_> = setup
            .stackup()
            .strata
            .iter()
            .filter_map(|stratum| match stratum {
                Stratum::Copper { layer, .. } => Some(*layer),
                _ => None,
            })
            .collect();
        let count = order.len();
        order
            .iter()
            .enumerate()
            .filter_map(|(index, id)| {
                let relative = if bottom { count - 1 - index } else { index };
                let selector = match relative {
                    0 => CopperSelector::Mounting,
                    n if n + 1 == count => CopperSelector::Opposite,
                    n => CopperSelector::Inner { index: n as u8 },
                };
                let label = setup.layers().iter().find(|layer| layer.id == *id)?.name.clone();
                Some((selector, label))
            })
            .collect()
    })
}

/// Edit the shared copper land and the physical drill, independently of the chosen layer.
pub(super) fn default_fields(ui: &mut Ui, id: Id, draft: &mut RectPad, unit: Unit, handle: &str) {
    let mut default = OffsetLand { geometry: draft.land(), offset: Point { x_nm: 0, y_nm: 0 } };
    ui.label("Default copper land");
    land_fields(ui, id.with("default"), &mut default, unit, false, Some(&format!("{handle}:default")));
    draft.width_nm = default.geometry.width_nm;
    draft.height_nm = default.geometry.height_nm;
    draft.shape = default.geometry.shape;
    draft.rotation = default.geometry.rotation;
    draft.corner_radius_nm = default.geometry.corner_radius_nm;
    if let Some(diameter) = &mut draft.drill_nm {
        length(ui, "Drill diameter", diameter, unit, false, Some(&format!("{handle}:drill")));
    }
}

/// The local geometry for the currently selected copper and process layers.
pub(super) struct StackPreview {
    pub(super) land: Option<OffsetLand>,
    pub(super) opening: Option<OffsetLand>,
}

/// Edit layer overrides using either the placed board's named layers or reusable selectors.
pub(super) fn stack_fields(
    ui: &mut Ui,
    id: Id,
    pad: &mut RectPad,
    unit: Unit,
    board_layers: Option<&[(CopperSelector, String)]>,
    handle: Option<&str>,
) -> StackPreview {
    let default_layers = || {
        let mut layers = vec![(CopperSelector::Mounting, "Mounting copper".into())];
        if pad.copper == CopperBinding::AllCopper {
            layers.push((CopperSelector::Opposite, "Opposite copper".into()));
            layers.extend((1..=62).map(|index| (CopperSelector::Inner { index }, format!("Inner {index} from mounting"))));
        }
        layers
    };
    let library_layers = board_layers.is_none().then(default_layers);
    let layers = board_layers.or(library_layers.as_deref()).unwrap_or_default();
    let layers: Vec<_> =
        layers.iter().filter(|(selector, _)| pad.copper == CopperBinding::AllCopper || *selector == CopperSelector::Mounting).collect();
    let original = pad.clone();
    let default = OffsetLand { geometry: pad.land(), offset: Point { x_nm: 0, y_nm: 0 } };
    let mut editable = pad.clone();
    editable.adopt_legacy_stack();
    let mut stack = editable.pad_stack.take().map_or_else(PadStack::default, |stack| *stack);
    ui.separator();
    ui.label("Layer overrides");
    let mut land = Some(default.clone());
    if !layers.is_empty() && pad.plated_slot.is_none() {
        let keys: Vec<_> = layers
            .iter()
            .map(|(layer, _)| match layer {
                CopperSelector::Mounting => "mounting".to_owned(),
                CopperSelector::Opposite => "opposite".to_owned(),
                CopperSelector::Inner { index } => format!("inner:{index}"),
            })
            .collect();
        let choices: Vec<_> = keys.iter().zip(&layers).map(|(key, (_, label))| (key.as_str(), label.clone())).collect();
        let mut selected = ui.data_mut(|data| data.get_temp::<String>(id)).filter(|key| keys.contains(key)).unwrap_or_else(|| keys[0].clone());
        let selector = handle.map(|handle| format!("{handle}:copper_layer"));
        choice(ui, "Copper layer", id.with("copper"), &mut selected, &choices, selector.as_deref());
        let (layer, _) = layers[keys.iter().position(|key| *key == selected).unwrap_or_default()];
        let previous = stack.copper.iter().find(|entry| entry.layer == *layer).map(|entry| entry.feature.clone());
        let mut next = previous.clone();
        let scope = handle.map(|handle| format!("{handle}:copper:{selected}"));
        feature_fields(
            ui,
            id.with(("feature", selected.as_str())),
            ("Copper land", scope.as_deref()),
            &mut next,
            default.clone(),
            unit,
            pad.copper == CopperBinding::AllCopper,
        );
        land = preview_feature(next.clone(), default.clone());
        if next != previous {
            stack.copper.retain(|entry| entry.layer != *layer);
            if let Some(feature) = next {
                stack.copper.push(CopperOverride { layer: *layer, feature });
                stack.copper.sort_by_key(|entry| entry.layer);
            }
        }
        ui.data_mut(|data| data.insert_temp(id, selected));
    }
    let aperture_choices = [
        ("mounting_mask", "Mounting mask".into()),
        ("opposite_mask", "Opposite mask".into()),
        ("mounting_paste", "Mounting paste".into()),
        ("opposite_paste", "Opposite paste".into()),
    ];
    let aperture_id = id.with("aperture");
    let mut selection = ui
        .data_mut(|data| data.get_temp::<String>(aperture_id))
        .filter(|selected| aperture_choices.iter().any(|(key, _)| *key == selected))
        .unwrap_or_else(|| "mounting_mask".into());
    let selector = handle.map(|handle| format!("{handle}:aperture"));
    choice(ui, "Aperture", aperture_id, &mut selection, &aperture_choices, selector.as_deref());
    let (opposite, paste, feature) = match selection.as_str() {
        "opposite_mask" => (true, false, &mut stack.opposite_mask),
        "mounting_paste" => (false, true, &mut stack.mounting_paste),
        "opposite_paste" => (true, true, &mut stack.opposite_paste),
        _ => (false, false, &mut stack.mounting_mask),
    };
    let scope = handle.map(|handle| format!("{handle}:opening:{selection}"));
    feature_fields(ui, aperture_id.with(&selection), ("Opening", scope.as_deref()), feature, default.clone(), unit, true);
    let opening_override = feature.clone();
    let surface = if opposite { CopperSelector::Opposite } else { CopperSelector::Mounting };
    let opening = if opening_override.is_some() {
        preview_feature(opening_override, default)
    } else if (paste && pad.copper == CopperBinding::AllCopper) || (opposite && pad.copper == CopperBinding::ComponentSide) {
        None
    } else {
        let copper = stack.copper.iter().find(|entry| entry.layer == surface).map(|entry| entry.feature.clone());
        preview_feature(copper, default)
    };
    ui.data_mut(|data| data.insert_temp(aperture_id, selection));
    let mut comparison = original;
    comparison.adopt_legacy_stack();
    if comparison.pad_stack.as_deref().unwrap_or(&PadStack::default()) != &stack {
        pad.opposite_copper = None;
        pad.pad_stack = (stack != PadStack::default()).then(|| Box::new(stack));
    }
    StackPreview { land, opening }
}

/// Show inherited geometry and explicit omissions with the same rules as fabrication.
fn preview_feature(value: Option<LayerFeature>, default: OffsetLand) -> Option<OffsetLand> {
    match value {
        None => Some(default),
        Some(LayerFeature::Shape { land }) => Some(land),
        Some(LayerFeature::Omitted) => None,
    }
}

/// Edit one override without changing the authored default geometry.
fn feature_fields(ui: &mut Ui, id: Id, field: (&str, Option<&str>), value: &mut Option<LayerFeature>, default: OffsetLand, unit: Unit, omit: bool) {
    let (label, handle) = field;
    let mode = match value {
        None => "inherit",
        Some(LayerFeature::Omitted) => "omit",
        Some(LayerFeature::Shape { .. }) => "custom",
    };
    let mut selection = mode.to_owned();
    let mut options = vec![("inherit", "Inherit".into()), ("custom", "Custom".into())];
    if omit {
        options.push(("omit", "Omit".into()));
    }
    let mode_handle = handle.map(|handle| format!("{handle}:mode"));
    choice(ui, label, id, &mut selection, &options, mode_handle.as_deref());
    if selection != mode {
        *value = match selection.as_str() {
            "omit" => Some(LayerFeature::Omitted),
            "custom" => Some(LayerFeature::Shape { land: default }),
            _ => None,
        };
    }
    if let Some(LayerFeature::Shape { land }) = value {
        land_fields(ui, id, land, unit, true, handle);
    }
}

/// Edit physical dimensions and orientation, retaining exact nanometers until a field changes.
fn land_fields(ui: &mut Ui, id: Id, land: &mut OffsetLand, unit: Unit, offset: bool, handle: Option<&str>) {
    let shape = match land.geometry.shape {
        PadShape::Rectangle => "rect",
        PadShape::RoundedRectangle => "rounded",
        PadShape::Circle => "circle",
        PadShape::Oval => "oval",
        PadShape::Polygon { .. } => "polygon",
        PadShape::Compound { .. } => "compound",
        PadShape::ChamferedRectangle { .. } => "chamfered",
        PadShape::Trapezoid { .. } => "trapezoid",
    };
    if land.geometry.shape.is_polygon() || land.geometry.shape.uses_analytic_material() {
        ui.label(match shape {
            "polygon" => "Polygon",
            "compound" => "Compound",
            "chamfered" => "Chamfered rectangle",
            _ => "Trapezoid",
        });
    } else {
        let mut selected = shape.to_owned();
        let shape_handle = handle.map(|handle| format!("{handle}:shape"));
        choice(
            ui,
            "Shape",
            id.with("shape"),
            &mut selected,
            &[("rect", "Rectangle".into()), ("rounded", "Rounded rectangle".into()), ("circle", "Circle".into()), ("oval", "Obround".into())],
            shape_handle.as_deref(),
        );
        if selected != shape {
            land.geometry.shape = match selected.as_str() {
                "rounded" => PadShape::RoundedRectangle,
                "circle" => PadShape::Circle,
                "oval" => PadShape::Oval,
                _ => PadShape::Rectangle,
            };
            land.geometry.corner_radius_nm =
                if land.geometry.shape == PadShape::RoundedRectangle { (land.geometry.width_nm.min(land.geometry.height_nm) / 4).max(1) } else { 0 };
        }
        length(ui, "Width", &mut land.geometry.width_nm, unit, false, handle.map(|handle| format!("{handle}:width")).as_deref());
        if land.geometry.shape == PadShape::Circle {
            land.geometry.height_nm = land.geometry.width_nm;
        } else {
            length(ui, "Height", &mut land.geometry.height_nm, unit, false, handle.map(|handle| format!("{handle}:height")).as_deref());
        }
        if land.geometry.shape == PadShape::RoundedRectangle {
            length(
                ui,
                "Corner radius",
                &mut land.geometry.corner_radius_nm,
                unit,
                false,
                handle.map(|handle| format!("{handle}:corner_radius")).as_deref(),
            );
        }
    }
    let angle = properties::field(ui, "Angle", |ui| ui.add(egui::DragValue::new(&mut land.geometry.rotation).range(0..=359).suffix("°")));
    if angle.has_focus() {
        crate::board_panels::mark_property_edit(ui);
    }
    if let Some(handle) = handle {
        automation::publish(ui, &angle, format!("{handle}:angle"));
    }
    if offset {
        length(ui, "Offset X", &mut land.offset.x_nm, unit, true, handle.map(|handle| format!("{handle}:offset_x")).as_deref());
        length(ui, "Offset Y", &mut land.offset.y_nm, unit, true, handle.map(|handle| format!("{handle}:offset_y")).as_deref());
    }
}

/// Convert a displayed length only on an explicit edit.
fn length(ui: &mut Ui, label: &str, value: &mut i64, unit: Unit, signed: bool, handle: Option<&str>) {
    let limit = pcbcraft_engine::board::MAX_REFERENCE_OFFSET_NM;
    let min = if signed { -limit } else { 1 };
    let response = length_in_range(ui, label, value, unit, min..=limit);
    // DragValue retains unfinished text even when it cannot update the numeric draft.
    if response.has_focus() {
        crate::board_panels::mark_property_edit(ui);
    }
    if let Some(handle) = handle {
        automation::publish(ui, &response, handle);
    }
}

fn choice(ui: &mut Ui, label: &str, id: Id, value: &mut String, options: &[(&str, String)], handle: Option<&str>) {
    if let Some(handle) = handle {
        properties::named_choice(ui, label, id, value, options, handle);
    } else {
        properties::choice(ui, label, id, value, options);
    }
}

/// Use the shared property row and convert displayed lengths only after an edit.
pub(super) fn length_in_range(ui: &mut Ui, label: &str, value: &mut i64, unit: Unit, range: std::ops::RangeInclusive<i64>) -> egui::Response {
    let scale = unit.nm_per_unit() as f64;
    let mut shown = *value as f64 / scale;
    let range = *range.start() as f64 / scale..=*range.end() as f64 / scale;
    let response =
        properties::field(ui, label, |ui| ui.add(egui::DragValue::new(&mut shown).range(range).speed(0.01).suffix(format!(" {}", unit.symbol()))));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, response.enabled(), label));
    if response.changed() {
        *value = (shown * scale).round() as i64;
    }
    response
}
