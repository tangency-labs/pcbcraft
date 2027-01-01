//! Scalar property fields retain invalid typed lengths until an explicit validated Apply.
use super::*;
use pcbcraft_chrome::units::{self, Unit};
use pcbcraft_chrome::{automation, controls};
use pcbcraft_engine::{authoring::Primitive, schematic::ElectricalType};

/// Shown below the reference offset fields when the default pad clearance trims the reference.
pub(super) const REFERENCE_CLIPPED: &str = "This reference may violate the default pad clearance";

/// Both limits of a tolerance when it is first turned on: 0.05 mm.
const DEFAULT_TOLERANCE_NM: i64 = 50_000;

/// Shown below Fill when None is chosen for artwork whose stroke is zero, which Apply refuses.
pub(super) const UNFILLED_NEEDS_STROKE: &str = "Set a stroke above 0 mm to remove the fill";

/// The attributes that keep a power symbol off the board, the bill of materials and the
/// pick-and-place files, as the bundled Power symbols set them. Without the first, Update PCB
/// would ask for a footprint.
const POWER_EXCLUSIONS: [&str; 3] = ["exclude_from_board", "exclude_from_bom", "exclude_from_position_files"];

/// The reference prefix of the bundled Power symbols, so a power symbol uses up no part number.
const POWER_PREFIX: &str = "PWR";

/// Typed numbers by field path: the text the field started with and the current text.
type Numbers = BTreeMap<String, (String, String)>;

/// The draft settings that change with **Power symbol**: the role with its pin, the
/// [`POWER_EXCLUSIONS`], and the reference, which bundled Power symbols hide.
#[derive(Debug)]
struct RoleSettings {
    behavior: Value,
    exclusions: [bool; 3],
    /// `None` when the symbol stores no text settings for its reference, which is then visible.
    reference_visible: Option<bool>,
    reference_prefix: Value,
    /// The reference text settings and their typed numbers that only this role stores. They leave
    /// the draft while the other role is on, and return with this one.
    parked_reference: Option<(Value, Numbers)>,
}

/// A symbol pin offered as the power pin. Pins that several units share are listed once.
#[derive(Debug)]
struct PowerPin {
    number: String,
    name: Option<String>,
    electrical_type: ElectricalType,
}

/// The symbol's pins in drawing order, the active unit first.
fn power_pins(item: &Item) -> Vec<PowerPin> {
    let mut pins: Vec<PowerPin> = Vec::new();
    for primitive in item.objects.values().chain(item.other_units.values().flat_map(|objects| objects.values())) {
        if let Primitive::Pin { number, name, electrical_type, .. } = primitive
            && !pins.iter().any(|pin| pin.number == *number)
        {
            pins.push(PowerPin { number: number.clone(), name: name.clone(), electrical_type: *electrical_type });
        }
    }
    pins
}

/// The pin that **Power symbol** selects when it is turned on; the designer can choose another
/// one before Apply. A power input comes first, as on the bundled Power symbols; a power output
/// gets no preference, since the symbol names a net and doesn't drive it. Without a power input
/// it is the first pin. Returns `None` only for a symbol without pins.
fn default_power_pin(pins: &[PowerPin]) -> Option<&PowerPin> {
    pins.iter().find(|pin| pin.electrical_type == ElectricalType::PowerIn).or_else(|| pins.first())
}

#[derive(Debug)]
pub(super) struct Draft {
    pub(super) revision: u64,
    object: Option<u64>,
    kind: Kind,
    value: Value,
    original: Value,
    numbers: Numbers,
    /// The assembly label defaults (body centre, no rotation, default size) when the draft was
    /// taken, ignoring stored custom settings: a newly enabled or re-enabled custom setting
    /// starts from its current default, never from the override it replaces.
    assembly_label: Option<pcbcraft_engine::board::definition::ResolvedAssemblyLabel>,
    /// Pins offered as the power pin; filled for symbol definition metadata only.
    power_pins: Vec<PowerPin>,
    /// The symbol has a simulation model, which a power symbol can't have.
    simulated: bool,
    /// Settings of the role that **Power symbol** last switched away from in this draft.
    other_role: Option<RoleSettings>,
}
impl Draft {
    /// Capture the selected primitive or definition metadata with its document authority.
    pub(super) fn new(item: &Item, object: Option<u64>, revision: u64) -> Self {
        let mut value=object.and_then(|id|item.objects.get(&id)).and_then(|primitive|serde_json::to_value(primitive).ok()).unwrap_or_else(||json!({"operation":"metadata","name":item.name,"license":item.license,"source":item.source,"reference_prefix":item.reference_prefix,"default_value":item.default_value}));
        if object.is_none() && item.kind == Kind::Symbol {
            value["symbol_settings"] = json!({"behavior":item.behavior,"defaults":item.defaults,"category":item.category});
        }
        if object.is_none() && item.kind == Kind::Footprint {
            value["footprint_reference"] = json!({
                "enabled": item.reference_font.is_some(),
                "offset": item.reference_offset.unwrap_or(pcbcraft_engine::board::DEFAULT_REFERENCE_OFFSET),
            });
            // Every setting is optional; the metadata edit always sends the complete record.
            value["assembly_label"] = serde_json::to_value(item.assembly_label.unwrap_or_default()).unwrap_or_else(|_| json!({}));
            value["courtyard_required"] = json!(item.courtyard_required);
        }
        // Absent heights are shown as empty fields; an empty field keeps the height unset.
        for key in ["graphic", "artwork"] {
            if let Some(outline) = value.get_mut(key).and_then(Value::as_object_mut)
                && outline.get("purpose").and_then(Value::as_str) == Some("courtyard")
            {
                outline.entry("height_min_nm").or_insert(Value::Null);
                outline.entry("height_max_nm").or_insert(Value::Null);
            }
        }
        if let Some(pad) = value.get_mut("pad").and_then(Value::as_object_mut) {
            pad.entry("corner_radius_nm").or_insert(json!(0));
            pad.entry("drill_nm").or_insert(Value::Null);
        }
        let assembly_label =
            (object.is_none() && item.kind == Kind::Footprint).then(|| item.draft_footprint().ok()).flatten().map(|mut definition| {
                definition.assembly_label = None;
                definition.assembly_label()
            });
        let power_pins = if object.is_none() && item.kind == Kind::Symbol { power_pins(item) } else { Vec::new() };
        Self {
            revision,
            object,
            kind: item.kind,
            original: value.clone(),
            value,
            numbers: BTreeMap::new(),
            assembly_label,
            power_pins,
            simulated: item.simulation.is_some(),
            other_role: None,
        }
    }
    /// The edited JSON value, for harness tests of the property controls.
    #[cfg(test)]
    pub(super) fn value(&self) -> &Value {
        &self.value
    }
    /// Invalid numeric text is also unsaved input even while the last valid scalar is unchanged.
    pub(super) fn dirty(&self) -> bool {
        self.value != self.original || self.numbers.values().any(|(old, new)| old != new)
    }
    /// Use human-readable fields rather than exposing serialization keys or a JSON text editor.
    /// `reference_clipped` flags a possible default pad clearance violation for the committed generated
    /// reference; a warning then sits below the reference offset fields while the reference is
    /// enabled (#613).
    pub(super) fn show(&mut self, ui: &mut Ui, expanded: bool, reference_clipped: bool, scope: &str) {
        if self.value["type"] == "pin"
            && self.value.get("appearance").is_none()
            && controls::named_button(ui, true, "Add pin lead", format!("{scope}:add_pin_lead")).clicked()
        {
            self.value["appearance"] = serde_json::to_value(pcbcraft_engine::schematic::PinAppearance::default()).unwrap_or(Value::Null);
        }
        let pad = self.value["type"] == "pad";
        let mut hidden = Vec::new();
        if self.value["type"] == "pin" {
            // Preserve terminal pull declarations without exposing raw schema fields.
            hidden.extend(["alternates", "internal_pull", "pull_resistance_range"]);
            if self.value.get("appearance").is_some() {
                alternate_fields(ui, &mut self.value, scope);
            }
        }
        // Preserve category references in metadata edits without exposing raw identity fields
        // as a substitute for a category-selection workflow.
        if self.kind == Kind::Symbol {
            hidden.push("category");
            // `default_fields` shows these grouped by field.
            hidden.push("defaults");
            // Shown as a checkbox and a pin choice; see `power_symbol`.
            hidden.push("behavior");
        }
        if self.kind == Kind::Footprint {
            // Footprint artwork offers only the fills it can hold; see `footprint_fill`.
            hidden.push("fill");
        }
        if self.kind == Kind::Footprint && self.object.is_none() {
            hidden.extend(["reference_prefix", "default_value", "footprint_reference", "assembly_label"]);
            let reference = &mut self.value["footprint_reference"];
            let mut enabled = reference["enabled"].as_bool().unwrap_or_default();
            let response = ui.checkbox(&mut enabled, "Generate silkscreen reference");
            automation::publish(ui, &response, format!("{scope}:reference:enabled"));
            if response.changed() {
                reference["enabled"] = json!(enabled);
            }
            if enabled {
                fields(ui, &mut reference["offset"], &mut self.numbers, ".footprint_reference.offset", expanded, &[], scope);
                if reference_clipped {
                    pcbcraft_chrome::controls::warning(ui, "library:reference-clearance", REFERENCE_CLIPPED);
                }
            } else {
                self.numbers.remove(".footprint_reference.offset.x_nm");
                self.numbers.remove(".footprint_reference.offset.y_nm");
            }
            // The assembly label shows the designator. Each setting is either its default (the
            // body centre, no rotation, the default size) or a custom value.
            ui.label("Assembly label");
            let defaults = self.assembly_label;
            let label = &mut self.value["assembly_label"];
            if !label.is_object() {
                *label = json!({});
            }
            for (key, name, default) in [
                ("position", "Custom label position", defaults.map_or(json!({"x_nm": 0, "y_nm": 0}), |d| json!(d.position))),
                ("rotation", "Custom label rotation", defaults.map_or(json!(0), |d| json!(d.rotation))),
                ("size", "Custom label size", json!(defaults.map_or(pcbcraft_engine::board::definition::AssemblyLabel::DEFAULT_SIZE, |d| d.size))),
            ] {
                let mut custom = label.get(key).is_some();
                let response = ui.checkbox(&mut custom, name);
                automation::publish(ui, &response, format!("{scope}:assembly_label:{key}"));
                if response.changed()
                    && let Some(object) = label.as_object_mut()
                {
                    if custom {
                        object.insert(key.into(), default);
                    } else {
                        object.remove(key);
                    }
                }
                let path = format!(".assembly_label.{key}");
                if custom {
                    fields(ui, &mut label[key], &mut self.numbers, &path, expanded, &[], scope);
                } else {
                    self.numbers.retain(|field, _| field != &path && !field.starts_with(&format!("{path}.")));
                }
            }
            if label.as_object().is_some_and(|object| !object.is_empty())
                && controls::named_button(ui, true, "Reset assembly label", format!("{scope}:assembly_label:reset")).clicked()
            {
                *label = json!({});
                self.numbers.retain(|field, _| !field.starts_with(".assembly_label."));
            }
        }
        // Shown as its own checkboxes; see `finished_hole`.
        hidden.push("finished_hole");
        if pad {
            hidden.extend(["copper", "pad_stack", "opposite_copper", "castellated"]);
            if self.value["pad"]["shape"] != "rounded_rectangle" {
                hidden.push("corner_radius_nm");
            }
            if self.value["pad"]["shape"].get("polygon").is_some() {
                hidden.extend(["width_nm", "height_nm"]);
            }
            if self.value["pad"]["shape"] == "circle" {
                hidden.push("height_nm");
            }
            let mut kind = if self.value["pad"].get("plated_slot").is_some() {
                hidden.push("drill_nm");
                "plated_slot"
            } else if self.value["pad"]["copper"] == "all_copper" {
                "through_hole"
            } else {
                "smd"
            }
            .to_owned();
            let before = kind.clone();
            properties::named_choice(
                ui,
                "Pad type",
                egui::Id::unique("pad_type"),
                &mut kind,
                &[("smd", "SMD".into()), ("through_hole", "Through hole".into()), ("plated_slot", "Plated slot".into())],
                &format!("{scope}:pad_type"),
            );
            if kind != before {
                self.value["pad"]["copper"] = json!(if kind == "smd" { "component_side" } else { "all_copper" });
                let pad = &mut self.value["pad"];
                reconcile_pad_type(pad, &kind);
                let smaller_side = pad["width_nm"].as_i64().unwrap_or(600_000).min(pad["height_nm"].as_i64().unwrap_or(600_000));
                pad["drill_nm"] = if kind == "through_hole" { json!(smaller_side / 2) } else { Value::Null };
                if kind == "plated_slot" {
                    pad["plated_slot"] = json!({"width_nm":(smaller_side / 4).max(1),"length_nm":(smaller_side / 2).max(1),"rotation_mdeg":0});
                    hidden.push("drill_nm");
                } else if let Some(fields) = pad.as_object_mut() {
                    fields.remove("plated_slot");
                    hidden.retain(|field| *field != "drill_nm");
                }
                // An SMD pad has no hole, so typed hole limits would stay pending with no field
                // to apply or reset them; drilled pad types keep them.
                let smd = kind == "smd";
                self.numbers.retain(|path, _| {
                    path != ".pad.drill_nm" && !path.starts_with(".pad.plated_slot.") && !(smd && path.starts_with(".hole.tolerance."))
                });
            }
            if kind == "through_hole" {
                let mut castellated = self.value["pad"]["castellated"].as_bool().unwrap_or(false);
                let response = ui.checkbox(&mut castellated, "Castellated");
                automation::publish(ui, &response, format!("{scope}:castellated"));
                if response.changed()
                    && let Some(fields) = self.value["pad"].as_object_mut()
                {
                    if castellated {
                        fields.insert("castellated".into(), json!(true));
                    } else {
                        fields.remove("castellated");
                    }
                }
            }
        }
        let old_shape = self.value["pad"]["shape"].clone();
        fields(ui, &mut self.value, &mut self.numbers, "", expanded, &hidden, scope);
        self.power_symbol(ui, scope);
        if let Some(defaults) = self.value.pointer_mut("/symbol_settings/defaults") {
            default_fields(ui, defaults, &mut self.numbers, expanded, scope);
        }
        if self.kind == Kind::Footprint {
            self.footprint_fill(ui, scope);
            self.finished_hole(ui, expanded, scope);
        }
        if pad && self.value["pad"]["shape"] != old_shape {
            self.value["pad"]["corner_radius_nm"] = json!(if self.value["pad"]["shape"] == "rounded_rectangle" {
                self.value["pad"]["width_nm"].as_i64().unwrap_or(600_000).min(self.value["pad"]["height_nm"].as_i64().unwrap_or(600_000)) / 4
            } else {
                0
            });
            self.numbers.remove(".pad.corner_radius_nm");
        }
        if pad && let Some(mut authored) = self.pad_for_stack() {
            let before = (authored.pad_stack.clone(), authored.opposite_copper.clone());
            crate::pad_properties::stack_fields(
                ui,
                ui.make_persistent_id(("pad-stack", self.object)),
                &mut authored,
                Unit::Mm,
                None,
                Some(&format!("{scope}:stack")),
            );
            if (&before.0, &before.1) != (&authored.pad_stack, &authored.opposite_copper)
                && let Some(fields) = self.value["pad"].as_object_mut()
            {
                for (key, value) in [("pad_stack", json!(authored.pad_stack)), ("opposite_copper", json!(authored.opposite_copper))] {
                    if value.is_null() {
                        fields.remove(key);
                    } else {
                        fields.insert(key.into(), value);
                    }
                }
            }
        }
    }

    /// Show whether the symbol is a power symbol and, if so, which pin its Value names the net of.
    /// The checkbox is disabled, with the reason on hover, while the symbol has no pin or has a
    /// simulation model. Other selections show nothing. The controls are published as
    /// `{scope}:power_symbol` and `{scope}:power_pin`, each pin as `{scope}:power_pin:{number}`.
    fn power_symbol(&mut self, ui: &mut Ui, scope: &str) {
        if self.value.get("symbol_settings").is_none() {
            return;
        }
        let mut power = !self.value["symbol_settings"]["behavior"].is_null();
        let refusal = if power {
            None
        } else if self.simulated {
            Some("A symbol with a simulation model can't be a power symbol.")
        } else if self.power_pins.is_empty() {
            Some("Add a pin first; it carries the net.")
        } else {
            None
        };
        let response = ui
            .add_enabled_ui(refusal.is_none(), |ui| controls::named_checkbox(ui, &mut power, "Power symbol", format!("{scope}:power_symbol")))
            .inner;
        if response.on_disabled_hover_text(refusal.unwrap_or_default()).changed() {
            self.set_power(power);
        }
        if let Some(Value::String(terminal)) = self.value.pointer_mut("/symbol_settings/behavior/terminal") {
            let options = self
                .power_pins
                .iter()
                .map(|pin| {
                    let text = pin.name.as_ref().map_or_else(|| pin.number.clone(), |name| format!("{} · {name}", pin.number));
                    (pin.number.as_str(), text)
                })
                .collect::<Vec<_>>();
            properties::named_choice(ui, "Power pin", egui::Id::unique("power_pin"), terminal, &options, &format!("{scope}:power_pin"));
        }
    }

    /// Turn the power role on or off in this draft, with the settings that belong to it; see
    /// [`RoleSettings`]. The draft keeps the settings of the role it leaves, so switching back
    /// before Apply restores them, including edits that were not applied.
    fn set_power(&mut self, power: bool) {
        let mut left = self.role_settings();
        let next = self.other_role.take().unwrap_or_else(|| {
            if power {
                RoleSettings {
                    behavior: default_power_pin(&self.power_pins).map_or(Value::Null, |pin| json!({"type":"power","terminal":pin.number})),
                    exclusions: [true; 3],
                    reference_visible: Some(false),
                    reference_prefix: json!(POWER_PREFIX),
                    parked_reference: None,
                }
            } else {
                RoleSettings {
                    behavior: Value::Null,
                    exclusions: [false; 3],
                    reference_visible: left.reference_visible.map(|_| true),
                    reference_prefix: if left.reference_prefix == POWER_PREFIX { json!("U") } else { left.reference_prefix.clone() },
                    parked_reference: None,
                }
            }
        });
        self.value["reference_prefix"] = next.reference_prefix;
        let settings = &mut self.value["symbol_settings"];
        settings["behavior"] = next.behavior;
        let empty = json!(pcbcraft_engine::library::Defaults::default());
        if settings["defaults"].is_null() {
            settings["defaults"] = empty.clone();
        }
        let defaults = &mut settings["defaults"];
        for (key, excluded) in POWER_EXCLUSIONS.into_iter().zip(next.exclusions) {
            defaults["metadata"]["attributes"][key] = json!(excluded);
        }
        if let Some(layouts) = defaults["field_layout"].as_object_mut() {
            if let Some(visible) = next.reference_visible {
                let layout = layouts.entry("reference").or_insert_with(|| {
                    let (layout, numbers) =
                        next.parked_reference.unwrap_or_else(|| (json!(pcbcraft_engine::schematic::fields::Layout::default()), BTreeMap::new()));
                    self.numbers.extend(numbers);
                    layout
                });
                layout["visible"] = json!(visible);
            } else if let Some(layout) = layouts.remove("reference") {
                let prefix = format!("{FIELD_LAYOUT}.reference.");
                let (parked, kept) = std::mem::take(&mut self.numbers).into_iter().partition(|(path, _)| path.starts_with(&prefix));
                self.numbers = kept;
                left.parked_reference = Some((layout, parked));
            }
        }
        self.other_role = Some(left);
        if self.original["symbol_settings"]["defaults"].is_null() && *defaults == empty {
            *defaults = Value::Null;
        }
    }

    /// The settings of the draft's current role, as [`Self::set_power`] switches them.
    fn role_settings(&self) -> RoleSettings {
        let settings = &self.value["symbol_settings"];
        RoleSettings {
            behavior: settings["behavior"].clone(),
            exclusions: POWER_EXCLUSIONS.map(|key| settings["defaults"]["metadata"]["attributes"][key] == true),
            reference_visible: settings["defaults"]["field_layout"]["reference"]["visible"].as_bool(),
            reference_prefix: self.value["reference_prefix"].clone(),
            parked_reference: None,
        }
    }

    /// Show the tolerance of the selected pad's plated hole or non-plated hole, and whether a
    /// plated one is press-fit. Both are absent until turned on, so an ordinary hole keeps its
    /// record unchanged. A pad without a hole shows nothing. The controls are published as
    /// `{scope}:hole:tolerance` and `{scope}:hole:press_fit`, the limits as
    /// `{scope}:field:hole.tolerance.plus_nm` and `minus_nm`.
    fn finished_hole(&mut self, ui: &mut Ui, expanded: bool, scope: &str) {
        let pad = self.value["type"] == "pad";
        let key = match self.value["type"].as_str() {
            Some("pad") if self.value["pad"].get("plated_slot").is_some() || self.value["pad"]["copper"] == "all_copper" => "pad",
            Some("non_plated_hole") => "hole",
            _ => return,
        };
        let path = ".hole.tolerance";
        let mut hole = self.value[key].get("finished_hole").cloned().unwrap_or_else(|| json!({}));
        let mut toleranced = hole.get("tolerance").is_some();
        if controls::named_checkbox(ui, &mut toleranced, "Hole tolerance", format!("{scope}:hole:tolerance")).changed() {
            self.numbers.retain(|field, _| !field.starts_with(path));
            if let Some(hole) = hole.as_object_mut() {
                if toleranced {
                    hole.insert("tolerance".into(), json!({"plus_nm": DEFAULT_TOLERANCE_NM, "minus_nm": DEFAULT_TOLERANCE_NM}));
                } else {
                    hole.remove("tolerance");
                }
            }
        }
        if let Some(tolerance) = hole.get_mut("tolerance") {
            fields(ui, tolerance, &mut self.numbers, path, expanded, &[], scope);
        }
        if pad {
            let mut press_fit = hole["press_fit"] == true;
            if controls::named_checkbox(ui, &mut press_fit, "Press-fit", format!("{scope}:hole:press_fit")).changed()
                && let Some(hole) = hole.as_object_mut()
            {
                if press_fit {
                    hole.insert("press_fit".into(), json!(true));
                } else {
                    hole.remove("press_fit");
                }
            }
        }
        if let Some(fields) = self.value[key].as_object_mut() {
            if hole.as_object().is_some_and(|hole| hole.is_empty()) {
                fields.remove("finished_hole");
            } else {
                fields.insert("finished_hole".into(), hole);
            }
        }
    }

    /// Show Fill for footprint artwork that can carry one: a closed silkscreen rectangle, circle
    /// or polyline. Artwork that is already filled shows it too, so a fill that its layer or shape
    /// no longer allows can be cleared; Apply refuses such a fill with the reason. The choice is
    /// published as `{scope}:field:artwork.graphic.fill`, with `:none` and `:solid` options,
    /// matching the generic field handles. Choosing None for artwork without a stroke shows
    /// [`UNFILLED_NEEDS_STROKE`], since nothing of it would be left to draw. Other selections
    /// show nothing.
    fn footprint_fill(&mut self, ui: &mut Ui, scope: &str) {
        let Some(artwork) =
            self.value.get("artwork").and_then(|artwork| serde_json::from_value::<pcbcraft_engine::board::definition::Artwork>(artwork.clone()).ok())
        else {
            return;
        };
        if !artwork.can_fill() && !artwork.filled() {
            return;
        }
        let Some(Value::String(fill)) = self.value["artwork"]["graphic"].get_mut("fill") else { return };
        let options = ["none", "solid"].map(|option| (option, display(option)));
        properties::named_choice(
            ui,
            "Fill",
            egui::Id::unique(".artwork.graphic.fill"),
            fill,
            &options,
            &format!("{scope}:field:artwork.graphic.fill"),
        );
        if fill == "none" {
            // Read the stroke as typed; text that is not a length has its own error on Apply.
            let mut stroke = self.value["artwork"]["graphic"]["stroke_nm"].clone();
            if resolve(&mut stroke, &self.numbers, ".artwork.graphic.stroke_nm").is_ok() && stroke == 0 {
                controls::warning(ui, "library:fill-needs-stroke", UNFILLED_NEEDS_STROKE);
            }
        }
    }

    /// Use parsed dimensions to initialize a land without consuming the user's buffered text.
    /// Invalid fields keep their last value in this view and are reported by Apply.
    fn pad_for_stack(&self) -> Option<pcbcraft_engine::board::definition::RectPad> {
        use pcbcraft_engine::board::{
            MAX_REFERENCE_OFFSET_NM,
            definition::{PadShape, RectPad},
        };
        let mut pad = self.value["pad"].clone();
        for (field, range) in [
            ("width_nm", 1..=MAX_REFERENCE_OFFSET_NM),
            ("height_nm", 1..=MAX_REFERENCE_OFFSET_NM),
            ("rotation", 0..=359),
            ("corner_radius_nm", 0..=MAX_REFERENCE_OFFSET_NM),
        ] {
            let mut value = pad[field].clone();
            if resolve(&mut value, &self.numbers, &format!(".pad.{field}")).is_ok() && value.as_i64().is_some_and(|number| range.contains(&number)) {
                pad[field] = value;
            }
        }
        let mut authored: RectPad = serde_json::from_value(pad).ok()?;
        if authored.shape == PadShape::Circle {
            authored.height_nm = authored.width_nm;
        }
        Some(authored)
    }

    /// Parse all typed lengths once at Apply; native schema validation then checks the transaction.
    pub(super) fn action(&self) -> Result<Action, String> {
        let mut value = self.value.clone();
        // These rows share labels between fields, so an error also names the field.
        if let Some(defaults) = value.pointer_mut("/symbol_settings/defaults") {
            for (id, title) in default_field_titles(defaults) {
                if let Some(layout) = defaults.pointer_mut(&format!("/field_layout/{id}")) {
                    resolve(layout, &self.numbers, &format!("{FIELD_LAYOUT}.{id}")).map_err(|error| format!("{title}: {error}"))?;
                }
            }
        }
        for key in ["pad", "hole"] {
            if let Some(tolerance) = value.get_mut(key).and_then(|part| part.pointer_mut("/finished_hole/tolerance")) {
                resolve(tolerance, &self.numbers, ".hole.tolerance")?;
            }
        }
        resolve(&mut value, &self.numbers, "")?;
        if value["type"] == "pin" && value["name"].as_str().is_some_and(|name| name.trim().is_empty()) {
            value["name"] = Value::Null;
        }
        if value["type"] == "pad" && value["pad"]["shape"] == "circle" {
            value["pad"]["height_nm"] = value["pad"]["width_nm"].clone();
        }
        if let Some(object) = self.object {
            let mut primitive: pcbcraft_engine::authoring::Primitive = serde_json::from_value(value).map_err(|e| e.to_string())?;
            if let pcbcraft_engine::authoring::Primitive::Pad { pad } = &mut primitive {
                pad.update_polygon_envelope();
            }
            if let Some((points, stroke_nm)) = pcbcraft_engine::authoring::courtyard::courtyard_polygon(&primitive) {
                let original_stroke = serde_json::from_value::<pcbcraft_engine::authoring::Primitive>(self.original.clone())
                    .ok()
                    .and_then(|existing| pcbcraft_engine::authoring::courtyard::courtyard_polygon(&existing).map(|(_, stroke)| stroke));
                if original_stroke != Some(stroke_nm) {
                    pcbcraft_engine::authoring::courtyard::validate_stroke(stroke_nm)?;
                }
                pcbcraft_engine::authoring::courtyard::validate_polygon(points)?;
            }
            Ok(Action::Replace { object, primitive })
        } else {
            serde_json::from_value(value).map_err(|e| e.to_string())
        }
    }

    /// Render the buffered stroke-width field for a selected courtyard outline.
    /// Returns `true` when Enter was pressed while the field had focus.
    pub(super) fn show_courtyard_stroke(&mut self, ui: &mut Ui, scope: &str) -> bool {
        let stroke_nm = self
            .value
            .get("artwork")
            .and_then(|a| a.get("graphic"))
            .and_then(|g| g.get("stroke_nm"))
            .and_then(Value::as_i64)
            .unwrap_or(pcbcraft_engine::authoring::courtyard::DEFAULT_STROKE_NM);
        let initial = format!("{}", stroke_nm as f64 / 1_000_000.0);
        let field = self.numbers.entry(".artwork.graphic.stroke_nm".into()).or_insert_with(|| (initial.clone(), initial));
        let response = properties::named_text(ui, "Stroke (mm)", &mut field.1, format!("{scope}:stroke"));
        response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
    }

    /// Render the buffered height band fields for a selected courtyard outline. An empty
    /// minimum means the board surface and an empty maximum means unlimited.
    /// Returns `true` when Enter was pressed while either field had focus.
    pub(super) fn show_courtyard_heights(&mut self, ui: &mut Ui, scope: &str) -> bool {
        let Some(artwork) = self.value.get("artwork") else {
            return false;
        };
        let initial = |key: &str| artwork.get(key).and_then(Value::as_i64).map(|nm| format!("{}", nm as f64 / 1_000_000.0)).unwrap_or_default();
        let (min_init, max_init) = (initial("height_min_nm"), initial("height_max_nm"));
        let min_field = self.numbers.entry(".artwork.height_min_nm".into()).or_insert_with(|| (min_init.clone(), min_init));
        let min_resp = properties::named_text(ui, &label(".artwork.height_min_nm"), &mut min_field.1, format!("{scope}:height_min"));
        let max_field = self.numbers.entry(".artwork.height_max_nm".into()).or_insert_with(|| (max_init.clone(), max_init));
        let max_resp = properties::named_text(ui, &label(".artwork.height_max_nm"), &mut max_field.1, format!("{scope}:height_max"));
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        enter && (min_resp.lost_focus() || max_resp.lost_focus())
    }

    /// Render the buffered layer purpose selector for a selected courtyard outline.
    pub(super) fn show_courtyard_purpose(&mut self, ui: &mut Ui, scope: &str) {
        let Some(Value::String(purpose)) = self.value.get_mut("artwork").and_then(|a| a.get_mut("purpose")) else {
            return;
        };
        let options = choices(".artwork.purpose").iter().map(|option| (*option, display(option))).collect::<Vec<_>>();
        properties::named_choice(
            ui,
            &label(".artwork.purpose"),
            egui::Id::unique(".artwork.purpose"),
            purpose,
            &options,
            &format!("{scope}:purpose"),
        );
    }

    /// Render the buffered X and Y coordinate fields for the selected courtyard vertex.
    /// Returns `true` when Enter was pressed while either field had focus.
    pub(super) fn show_courtyard_vertex(&mut self, ui: &mut Ui, index: usize, scope: &str) -> bool {
        self.show_courtyard_vertex_labeled(ui, index, "Vertex X (mm)", "Vertex Y (mm)", scope)
    }

    /// Render numbered vertex coordinate fields for the expanded properties dialog.
    /// Returns `true` when Enter was pressed while either field had focus.
    pub(super) fn show_courtyard_vertex_row(&mut self, ui: &mut Ui, index: usize, scope: &str) -> bool {
        let x_label = format!("Vertex {} X (mm)", index + 1);
        let y_label = format!("Vertex {} Y (mm)", index + 1);
        self.show_courtyard_vertex_labeled(ui, index, &x_label, &y_label, scope)
    }

    /// Shared implementation for editing one courtyard polygon vertex's buffered X/Y lengths.
    fn show_courtyard_vertex_labeled(&mut self, ui: &mut Ui, index: usize, x_label: &str, y_label: &str, scope: &str) -> bool {
        let Some(point) = self
            .value
            .get("artwork")
            .and_then(|a| a.get("graphic"))
            .and_then(|g| g.get("geometry"))
            .and_then(|g| g.get("points"))
            .and_then(Value::as_array)
            .and_then(|pts| pts.get(index))
        else {
            return false;
        };
        let x_nm = point.get("x_nm").and_then(Value::as_i64).unwrap_or(0);
        let y_nm = point.get("y_nm").and_then(Value::as_i64).unwrap_or(0);
        let x_init = format!("{}", x_nm as f64 / 1_000_000.0);
        let y_init = format!("{}", y_nm as f64 / 1_000_000.0);
        let x_key = format!(".artwork.graphic.geometry.points.{index}.x_nm");
        let y_key = format!(".artwork.graphic.geometry.points.{index}.y_nm");
        let x_field = self.numbers.entry(x_key).or_insert_with(|| (x_init.clone(), x_init));
        let x_resp = properties::named_text(ui, x_label, &mut x_field.1, format!("{scope}:vertex:{index}:x"));
        let y_field = self.numbers.entry(y_key).or_insert_with(|| (y_init.clone(), y_init));
        let y_resp = properties::named_text(ui, y_label, &mut y_field.1, format!("{scope}:vertex:{index}:y"));
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        enter && (x_resp.lost_focus() || y_resp.lost_focus())
    }
}
/// Draft path of the default text appearances, keyed by field identity.
const FIELD_LAYOUT: &str = ".symbol_settings.defaults.field_layout";
/// Draft path of the default optional fields, keyed by field identity.
const DEFAULT_FIELDS: &str = ".symbol_settings.defaults.metadata.fields";

/// Identity and heading of every field that the symbol `defaults` give a value or a text
/// appearance: Reference and Value first, then the optional fields in their stored order. An
/// optional field is headed by its name, or "Unnamed field" while that is empty.
fn default_field_titles(defaults: &Value) -> Vec<(String, String)> {
    let optional = defaults["metadata"]["fields"].as_object();
    let mut titles = [("reference", "Reference"), ("value", "Value")]
        .into_iter()
        .filter(|(id, _)| defaults["field_layout"].get(id).is_some())
        .map(|(id, title)| (id.to_owned(), title.to_owned()))
        .collect::<Vec<_>>();
    titles.extend(optional.into_iter().flatten().map(|(id, field)| {
        let name = field["name"].as_str().unwrap_or_default().trim();
        (id.clone(), if name.is_empty() { "Unnamed field" } else { name }.to_owned())
    }));
    titles
}

/// Show a symbol's default attributes, then one headed group per default field with its name
/// and value (optional fields only) and its text appearance. Labels inside a group leave out the
/// field, which the heading names. Draft paths and live handles stay those of the stored record.
fn default_fields(ui: &mut Ui, defaults: &mut Value, numbers: &mut BTreeMap<String, (String, String)>, expanded: bool, scope: &str) {
    if let Some(attributes) = defaults.pointer_mut("/metadata/attributes") {
        fields(ui, attributes, numbers, ".symbol_settings.defaults.metadata.attributes", expanded, &[], scope);
    }
    for (id, title) in default_field_titles(defaults) {
        ui.push_id(("default_field", &id), |ui| {
            properties::section(ui, &title);
            if let Some(field) = defaults.pointer_mut(&format!("/metadata/fields/{id}")) {
                fields(ui, field, numbers, &format!("{DEFAULT_FIELDS}.{id}"), expanded, &[], scope);
            }
            if let Some(layout) = defaults.pointer_mut(&format!("/field_layout/{id}")) {
                fields(ui, layout, numbers, &format!("{FIELD_LAYOUT}.{id}"), expanded, &[], scope);
            }
        });
    }
}

/// Edit exact names and types in the existing one-transaction primitive draft.
/// Omit an empty list so legacy pin primitives retain their representation.
fn alternate_fields(ui: &mut Ui, value: &mut Value, scope: &str) {
    controls::named_collapsing(ui, "pin_alternates", "Alternate pin functions", false, None, format!("{scope}:alternates"), |ui| {
        let mut rows = value.get("alternates").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut remove = None;
        for (index, row) in rows.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                let mut name = row["name"].as_str().unwrap_or_default().to_owned();
                let mut electrical_type = row["electrical_type"].as_str().unwrap_or_default().to_owned();
                let handle = format!("{scope}:alternates:{index}");
                properties::named_text(ui, "Function name", &mut name, format!("{handle}:name"));
                let types: Vec<_> = choices(".electrical_type").iter().map(|&key| (key, display(key))).collect();
                properties::named_choice(
                    ui,
                    "Electrical type",
                    egui::Id::unique("alternate_electrical_type"),
                    &mut electrical_type,
                    &types,
                    &format!("{handle}:electrical_type"),
                );
                *row = json!({"name":name,"electrical_type":electrical_type});
                if controls::named_button(ui, true, "Remove alternate", format!("{handle}:remove")).clicked() {
                    remove = Some(index);
                }
            });
        }
        if let Some(index) = remove {
            rows.remove(index);
        }
        if controls::named_button(ui, rows.len() < pcbcraft_engine::pin_functions::MAX_ALTERNATES, "Add alternate", format!("{scope}:alternates:add"))
            .clicked()
        {
            rows.push(json!({"name":"","electrical_type":"passive"}));
        }
        if rows.is_empty() {
            if let Some(object) = value.as_object_mut() {
                object.remove("alternates");
            }
        } else {
            value["alternates"] = Value::Array(rows);
        }
    });
}

/// Field groups describe the selected object rather than its ordinal in a native array.
pub(super) fn title(draft: &Draft) -> String {
    match draft.value["type"].as_str() {
        Some("pin") => format!("Pin {}", draft.value["number"].as_str().unwrap_or("")),
        Some("pad") => format!("Pad {}", draft.value["pad"]["number"].as_str().unwrap_or("")),
        Some("non_plated_hole") => "Non-plated hole".into(),
        Some("outline") => format!("{} rectangle", display(draft.value["graphic"]["purpose"].as_str().unwrap_or("Technical"))),
        Some(kind) => display(kind),
        None => "Definition".into(),
    }
}
/// Labels follow geometry semantics; explicit units remain beside length input.
/// Default field rows name only the setting, since their group's heading names the field.
fn label(path: &str) -> String {
    if let Some((_, setting)) = [FIELD_LAYOUT, DEFAULT_FIELDS].iter().find_map(|group| path.strip_prefix(group)?.strip_prefix('.')?.split_once('.')) {
        return label(setting.strip_prefix("offset.").unwrap_or(setting));
    }
    let path = path.trim_start_matches('.');
    // Short, so both limits stay readable beside their fields under Hole tolerance.
    if let Some(limit) = path.strip_prefix("hole.tolerance.") {
        return if limit == "plus_nm" { "Plus (mm)" } else { "Minus (mm)" }.into();
    }
    if let Some(axis) = path.strip_prefix("footprint_reference.offset.") {
        return if axis == "x_nm" { "Reference X offset (mm)" } else { "Reference Y offset (mm)" }.into();
    }
    match path {
        "symbol_settings.defaults.metadata.attributes.do_not_populate" => return "Do not populate".into(),
        "symbol_settings.defaults.metadata.attributes.exclude_from_board" => return "Exclude from board".into(),
        "symbol_settings.defaults.metadata.attributes.exclude_from_bom" => return "Exclude from bill of materials".into(),
        "symbol_settings.defaults.metadata.attributes.exclude_from_position_files" => return "Exclude from pick-and-place files".into(),
        "symbol_settings.defaults.metadata.attributes.exclude_from_simulation" => return "Exclude from simulation".into(),
        "assembly_label.position.x_nm" => return "Assembly label X (mm)".into(),
        "assembly_label.position.y_nm" => return "Assembly label Y (mm)".into(),
        "assembly_label.rotation" => return "Assembly label rotation (°)".into(),
        "assembly_label.size.height_nm" => return "Assembly label height (mm)".into(),
        "assembly_label.size.stroke_width_nm" => return "Assembly label stroke (mm)".into(),
        _ => {}
    }
    let names = path
        .split('.')
        .map(|part| match part {
            "x_nm" => "X (mm)".into(),
            "y_nm" => "Y (mm)".into(),
            "width_nm" => "Width (mm)".into(),
            "height_nm" => if path.contains("geometry") { "Text size (mm)" } else { "Height (mm)" }.into(),
            "radius_nm" => "Radius (mm)".into(),
            "corner_radius_nm" => "Corner (mm)".into(),
            "drill_nm" => "Drill (mm)".into(),
            "diameter_nm" => "Finished diameter (mm)".into(),
            "reference_prefix" => "Ref prefix".into(),
            "default_value" => "Value".into(),
            "electrical_type" => "Electrical".into(),
            "length_nm" => "Length (mm)".into(),
            "plated_slot" => "Slot".into(),
            "rotation_mdeg" => "Rotation (°)".into(),
            "stroke_nm" => "Stroke (mm)".into(),
            "height_min_nm" => "Minimum height (mm)".into(),
            "height_max_nm" => "Maximum height (mm)".into(),
            "name_height_nm" => "Name size (mm)".into(),
            "number_height_nm" => "Number size (mm)".into(),
            "name_offset_nm" => "Name offset (mm)".into(),
            "show_name" => "Show name".into(),
            "show_number" => "Show number".into(),
            "courtyard_required" => "Require courtyard".into(),
            "appearance" | "geometry" | "artwork" => String::new(),
            "at" | "center" | "hole" | "pad" | "graphic" | "path" | "points" => String::new(),
            "number" => "Number".into(),
            "name" => "Name".into(),
            "copper" => "Layers".into(),
            "shape" => "Shape".into(),
            "rotation" => "Rotation (°)".into(),
            _ => part.parse::<usize>().map(|index| format!("Point {}", index + 1)).unwrap_or_else(|_| display(part)),
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<String>>();
    names.join(" ")
}
/// Known native enum values are choices, while electrical names/numbers remain editable strings.
fn choices(path: &str) -> &'static [&'static str] {
    match path.rsplit('.').next().unwrap_or("") {
        "electrical_type" => &[
            "passive",
            "input",
            "output",
            "bidirectional",
            "power_in",
            "power_out",
            "unspecified",
            "tri_state",
            "open_collector",
            "open_emitter",
            "no_connect",
        ],
        "shape" => &["rectangle", "rounded_rectangle", "circle", "oval"],
        "orientation" => &["right", "down", "left", "up"],
        "style" => &["line", "inverted", "clock", "inverted_clock"],
        "fill" => &["none", "solid", "background"],
        "copper" => &["component_side", "all_copper"],
        "purpose" => &["fabrication", "silkscreen", "courtyard"],
        "align" => &["start", "middle", "end"],
        _ => &[],
    }
}

/// Recurse over typed native properties. Compact forms omit long provenance/point tables;
/// expanded forms retain the exact same field values and revision as the inspector.
fn fields(
    ui: &mut Ui,
    value: &mut Value,
    numbers: &mut BTreeMap<String, (String, String)>,
    path: &str,
    expanded: bool,
    hidden: &[&str],
    scope: &str,
) {
    let handle = || format!("{scope}:field:{}", path.trim_start_matches('.'));
    match value {
        Value::Object(object) => {
            let mut keys = object.keys().cloned().collect::<Vec<_>>();
            keys.sort_by_key(|key| priority(key));
            for key in keys {
                let Some(value) = object.get_mut(&key) else { continue };
                if ["type", "operation"].contains(&key.as_str()) || hidden.contains(&key.as_str()) {
                    continue;
                }
                if !expanded && ["source", "license", "points"].contains(&key.as_str()) {
                    continue;
                }
                fields(ui, value, numbers, &format!("{path}.{key}"), expanded, hidden, scope);
            }
        }
        Value::Array(values) => {
            for (index, value) in values.iter_mut().enumerate() {
                fields(ui, value, numbers, &format!("{path}.{index}"), expanded, hidden, scope);
            }
        }
        Value::Bool(value) => {
            controls::named_checkbox(ui, value, &label(path), handle());
        }
        Value::Number(number) => {
            let text = number
                .as_i64()
                .map(|n| {
                    if path.ends_with("_nm") {
                        format!("{}", n as f64 / 1_000_000.0)
                    } else if path.ends_with("_mdeg") {
                        format_mdeg(n)
                    } else {
                        n.to_string()
                    }
                })
                .unwrap_or_else(|| number.to_string());
            let field = numbers.entry(path.into()).or_insert_with(|| (text.clone(), text));
            properties::named_text(ui, &label(path), &mut field.1, handle());
        }
        Value::String(text) => {
            let options = choices(path);
            if options.is_empty() {
                properties::named_text(ui, &label(path), text, handle());
            } else {
                let options = options.iter().map(|option| (*option, display(option))).collect::<Vec<_>>();
                properties::named_choice(ui, &label(path), egui::Id::unique(path), text, &options, &handle());
            }
        }
        Value::Null if path.ends_with("drill_nm") || optional_height(path) => {
            let field = numbers.entry(path.into()).or_insert_with(|| (String::new(), String::new()));
            properties::named_text(ui, &label(path), &mut field.1, handle());
        }
        Value::Null if path.ends_with("name") => {
            let mut text = String::new();
            if properties::named_text(ui, &label(path), &mut text, handle()).changed() {
                *value = Value::String(text);
            }
        }
        _ => {}
    }
}
/// Resolve buffered numeric text without changing the draft after a parse failure.
fn resolve(value: &mut Value, numbers: &BTreeMap<String, (String, String)>, path: &str) -> Result<(), String> {
    if let Some((_, text)) = numbers.get(path) {
        if text.trim().is_empty() && (path.ends_with("drill_nm") || optional_height(path)) {
            *value = Value::Null;
            return Ok(());
        }
        let number = if path.ends_with("_nm") {
            units::parse_length(text, Unit::Mm).map_err(|e| format!("{}: {e}", label(path)))?
        } else if path.ends_with("_mdeg") {
            parse_mdeg(text).map_err(|e| format!("{} {e}", label(path)))?
        } else {
            text.parse::<i64>().map_err(|_| format!("{} must be a whole number.", label(path)))?
        };
        *value = json!(number);
        return Ok(());
    }
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                resolve(value, numbers, &format!("{path}.{key}"))?;
            }
        }
        Value::Array(values) => {
            for (index, value) in values.iter_mut().enumerate() {
                resolve(value, numbers, &format!("{path}.{index}"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Courtyard heights are optional lengths, left unset by an empty field.
fn optional_height(path: &str) -> bool {
    path.ends_with("height_min_nm") || path.ends_with("height_max_nm")
}

/// Native serialization order is stable for Git; form order instead follows how dimensions
/// and electrical identities are normally entered.
fn priority(key: &str) -> usize {
    [
        "name",
        "number",
        "electrical_type",
        "appearance",
        "orientation",
        "length_nm",
        "style",
        "show_name",
        "show_number",
        "name_height_nm",
        "number_height_nm",
        "name_offset_nm",
        "at",
        "center",
        "from",
        "to",
        "min",
        "max",
        "shape",
        "width_nm",
        "height_nm",
        "radius_nm",
        "corner_radius_nm",
        "copper",
        "drill_nm",
        "plus_nm",
        "minus_nm",
        "rotation",
        "graphic",
        "purpose",
        "height_min_nm",
        "height_max_nm",
        "reference_prefix",
        "default_value",
        "courtyard_required",
        "license",
        "source",
    ]
    .iter()
    .position(|candidate| *candidate == key)
    .unwrap_or(100)
}
/// Format whole millidegrees as exact degrees without trailing fractional zeros.
fn format_mdeg(mdeg: i64) -> String {
    let frac = (mdeg % 1_000).unsigned_abs();
    if frac == 0 {
        (mdeg / 1_000).to_string()
    } else {
        let whole = mdeg / 1_000;
        let sign = if mdeg < 0 && whole == 0 { "-" } else { "" };
        let trimmed = format!("{frac:03}");
        format!("{sign}{whole}.{}", trimmed.trim_end_matches('0'))
    }
}

/// Parse a non-negative degree value in `[0, 360)` with up to three decimal places into whole millidegrees.
pub(crate) fn parse_mdeg(text: &str) -> Result<i64, &'static str> {
    const RANGE_ERR: &str = "must be at least 0° and less than 360°.";
    let text = text.trim();
    let text = text.strip_suffix('°').unwrap_or(text).trim();
    if text.is_empty() {
        return Err("must be a non-negative number in degrees (up to 3 decimal places).");
    }
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) => (w, f),
        None => (text, ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return Err("must be a non-negative number in degrees (up to 3 decimal places).");
    }
    if frac.len() > 3 || !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err("must be a non-negative number in degrees (up to 3 decimal places).");
    }
    let whole: i64 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| RANGE_ERR)? };
    let mut frac_mdeg: i64 = if frac.is_empty() { 0 } else { frac.parse().map_err(|_| RANGE_ERR)? };
    for _ in frac.len()..3 {
        frac_mdeg *= 10;
    }
    let mdeg = whole.checked_mul(1_000).and_then(|v| v.checked_add(frac_mdeg)).ok_or(RANGE_ERR)?;
    if mdeg >= 360_000 {
        return Err(RANGE_ERR);
    }
    Ok(mdeg)
}

/// Enum storage names remain unchanged while controls use ordinary readable labels.
fn display(text: &str) -> String {
    let text = text.replace('_', " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod category_tests {
    use super::*;

    /// Editing ordinary definition metadata must not discard a loaded symbol's typed category.
    #[test]
    fn metadata_draft_retains_an_existing_category_binding() {
        let mut symbol = pcbcraft_engine::library::parse_symbol(include_str!("../../../../examples/native-parts/symbols/resistor.json")).unwrap();
        symbol.library = "parts-demo".into();
        symbol.provenance = Some(pcbcraft_engine::library::sources::Provenance {
            library_name: "Native Parts Demo".into(),
            license: "MIT OR Apache-2.0".into(),
            origin: None,
        });
        let item = Item::from_symbol(&symbol).unwrap();
        let mut draft = Draft::new(&item, None, 0);
        draft.value["name"] = json!("Renamed resistor");
        let mut session = Session::new(item, false).unwrap();
        session.execute(0, draft.action().unwrap()).unwrap();
        assert_eq!(session.snapshot().category, symbol.category);
        assert_eq!(session.snapshot().export_native().unwrap()["format"], "pcbcraft-symbol/5");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod default_field_tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::{
        library::Defaults,
        schematic::{
            Point,
            fields::{Field, Layout},
        },
    };

    const NOTE: &str = "00000000-0000-4000-8000-000000000001";

    /// A symbol with placed Reference and Value text and one optional field with an appearance.
    fn symbol() -> Item {
        let mut defaults = Defaults::default();
        defaults.metadata.fields.insert(NOTE.into(), Field { name: "Tolerance".into(), value: "1%".into() });
        for (id, y_nm) in [("reference", -2_540_000), ("value", 2_540_000), (NOTE, 5_080_000)] {
            defaults.field_layout.insert(id.into(), Layout { offset: Some(Point { x_nm: 0, y_nm }), ..Default::default() });
        }
        let mut item = Item::new(Kind::Symbol).unwrap();
        item.defaults = Some(defaults);
        item
    }

    /// Each default field has its own heading, and no row label repeats the stored path.
    #[test]
    fn default_fields_are_grouped_under_their_names() {
        let draft = Draft::new(&symbol(), None, 0);
        let mut h = Harness::builder()
            .with_size(egui::vec2(280., 1400.))
            .build_ui_state(|ui, draft| Draft::show(draft, ui, false, false, "test_definition"), draft);
        h.run();
        for heading in ["Reference", "Tolerance"] {
            h.get_by_label(heading);
        }
        assert_eq!(h.query_all_by_label("Show name").count(), 3);
        assert_eq!(h.query_all_by_label("Visible").count(), 3);
        assert!(h.query_by_label_contains("Symbol settings").is_none());
        assert!(!h.state().dirty());
        h.query_all_by_label("Show name").nth(2).unwrap().click();
        h.run();
        let layout = &h.state().value()["symbol_settings"]["defaults"]["field_layout"];
        assert_eq!((&layout["reference"]["show_name"], &layout[NOTE]["show_name"]), (&json!(false), &json!(true)));
    }

    /// Rows in different groups share a label, so a refused value names its field.
    #[test]
    fn a_refused_appearance_value_names_its_field() {
        let mut draft = Draft::new(&symbol(), None, 0);
        draft.numbers.insert(format!("{FIELD_LAYOUT}.{NOTE}.height_nm"), ("1.27".into(), "tall".into()));
        let error = draft.action().unwrap_err();
        assert!(error.starts_with("Tolerance: Height (mm)"), "{error}");
    }

    /// Showing and applying a symbol without defaults keeps it without defaults, and a pin
    /// draft gains no symbol settings.
    #[test]
    fn absent_defaults_stay_absent() {
        let item = Item::new(Kind::Symbol).unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(280., 900.))
            .build_ui_state(|ui, draft| Draft::show(draft, ui, false, false, "test_definition"), Draft::new(&item, None, 0));
        h.run();
        assert!(!h.state().dirty());
        assert!(
            matches!(h.state().action().unwrap(), Action::Metadata { symbol_settings: Some(settings), .. } if settings.defaults == item.defaults)
        );
        for &object in item.objects.keys() {
            Draft::new(&item, Some(object), 0).action().unwrap();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod power_symbol_tests {
    use super::*;
    use egui_kittest::{
        Harness,
        kittest::{NodeT as _, Queryable},
    };

    fn harness(item: &Item) -> Harness<'static, Draft> {
        let mut h = Harness::builder()
            .with_size(egui::vec2(280., 900.))
            .build_ui_state(|ui, draft| Draft::show(draft, ui, false, false, "test_definition"), Draft::new(item, None, 0));
        h.run();
        h
    }

    fn click(h: &mut Harness<'_, Draft>, label: &str) {
        h.get_by_label(label).click();
        h.run();
    }

    /// Apply the draft to a session of `item` and return the result.
    fn applied(item: Item, draft: &Draft) -> Item {
        let mut session = Session::new(item, false).unwrap();
        session.execute(0, draft.action().unwrap()).unwrap();
        (*session.snapshot()).clone()
    }

    /// Turning the role on also keeps the symbol off the board and hides its reference, as on the
    /// bundled Power symbols; turning it off in a later edit makes the symbol an ordinary board part again.
    #[test]
    fn the_role_and_its_settings_change_together() {
        let item = Item::new(Kind::Symbol).unwrap();
        let mut h = harness(&item);
        assert!(h.query_by_label("Power pin").is_none());
        click(&mut h, "Power symbol");
        h.get_by_label("Power pin");
        let power = applied(item, h.state());
        let symbol = power.symbol().unwrap();
        assert!(symbol.power_terminal().is_some());
        let attributes = &power.defaults.as_ref().unwrap().metadata.attributes;
        assert!(attributes.exclude_from_board && attributes.exclude_from_bom && attributes.exclude_from_position_files);
        assert!(!attributes.exclude_from_simulation && !attributes.do_not_populate);
        assert_eq!(power.reference_prefix, "PWR");
        assert!(!power.defaults.as_ref().unwrap().field_layout["reference"].visible);

        let mut h = harness(&power);
        click(&mut h, "Power symbol");
        assert!(h.query_by_label("Power pin").is_none());
        let ordinary = applied(power, h.state());
        assert_eq!(ordinary.behavior, None);
        assert_eq!(ordinary.reference_prefix, "U");
        let defaults = ordinary.defaults.unwrap();
        assert_eq!(defaults.metadata.attributes, pcbcraft_engine::schematic::fields::Attributes::default());
        assert!(defaults.field_layout["reference"].visible);
    }

    /// Edits made in either role before Apply survive switching away and back.
    #[test]
    fn switching_roles_keeps_unapplied_edits() {
        let mut item = Item::new(Kind::Symbol).unwrap();
        item.defaults = Some(pcbcraft_engine::library::Defaults::default());
        item.reference_prefix = "J".into();
        let mut h = harness(&item);
        click(&mut h, "Exclude from bill of materials");
        click(&mut h, "Power symbol");
        h.state_mut().value["symbol_settings"]["behavior"]["terminal"] = json!("2");
        click(&mut h, "Power symbol");
        let settings = h.state().role_settings();
        assert_eq!((settings.exclusions, settings.reference_prefix), ([false, true, false], json!("J")));
        click(&mut h, "Power symbol");
        assert_eq!(h.state().role_settings().behavior["terminal"], "2");
    }

    /// Reference text settings that only the power role stores, typed numbers included, return
    /// with that role; meanwhile the ordinary symbol stores none and has nothing to apply.
    #[test]
    fn switching_roles_keeps_unapplied_reference_edits() {
        let item = Item::new(Kind::Symbol).unwrap();
        let path = format!("{FIELD_LAYOUT}.reference.height_nm");
        let mut h = harness(&item);
        click(&mut h, "Power symbol");
        let draft = h.state_mut();
        draft.value["symbol_settings"]["defaults"]["field_layout"]["reference"]["show_name"] = json!(true);
        draft.numbers.insert(path.clone(), ("1.27".into(), "2.5".into()));
        click(&mut h, "Power symbol");
        assert!(!h.state().dirty() && !h.state().numbers.contains_key(&path));
        click(&mut h, "Power symbol");
        let power = applied(item, h.state());
        let layout = &power.defaults.as_ref().unwrap().field_layout["reference"];
        assert!(layout.show_name && !layout.visible);
        assert_eq!(layout.height_nm, 2_500_000);
    }

    /// Changing one's mind before Apply leaves nothing to apply, from either starting role.
    #[test]
    fn toggling_twice_leaves_the_draft_clean() {
        let ordinary = Item::new(Kind::Symbol).unwrap();
        let mut power = ordinary.clone();
        power.behavior = Some(pcbcraft_engine::library::Behavior::Power { terminal: "2".into() });
        for item in [ordinary, power] {
            let mut h = harness(&item);
            assert!(!h.state().dirty());
            click(&mut h, "Power symbol");
            assert!(h.state().dirty());
            click(&mut h, "Power symbol");
            assert!(!h.state().dirty(), "{:?}", item.behavior);
        }
    }

    /// A symbol without pins, or with a simulation model, can't be turned into a power symbol.
    #[test]
    fn the_checkbox_is_disabled_when_the_role_is_impossible() {
        let mut bare = Item::new(Kind::Symbol).unwrap();
        bare.objects.retain(|_, primitive| !matches!(primitive, Primitive::Pin { .. }));
        let app = PcbApp::default();
        let simulated = Item::from_symbol(&app.session.libraries().latest_symbol("simulation", "npn").unwrap()).unwrap();
        for item in [bare, simulated] {
            let mut h = harness(&item);
            assert!(h.get_by_label("Power symbol").accesskit_node().is_disabled());
            click(&mut h, "Power symbol");
            assert!(!h.state().dirty());
        }
        let footprint = harness(&Item::new(Kind::Footprint).unwrap());
        assert!(footprint.query_by_label("Power symbol").is_none());
    }

    /// A power input is suggested before earlier pins, a power output is not, and without either
    /// the first pin is.
    #[test]
    fn a_power_input_is_the_suggested_pin() {
        let pins = |types: &[ElectricalType]| {
            (1..)
                .zip(types)
                .map(|(number, &electrical_type)| PowerPin { number: number.to_string(), name: None, electrical_type })
                .collect::<Vec<_>>()
        };
        for (types, expected) in [
            (&[ElectricalType::Passive, ElectricalType::PowerOut, ElectricalType::PowerIn, ElectricalType::PowerIn][..], Some("3")),
            (&[ElectricalType::Passive, ElectricalType::PowerOut], Some("1")),
            (&[], None),
        ] {
            assert_eq!(default_power_pin(&pins(types)).map(|pin| pin.number.as_str()), expected, "{types:?}");
        }
    }

    /// A pin that several units show is offered once.
    #[test]
    fn pins_shared_between_units_are_listed_once() {
        let mut item = Item::new(Kind::Symbol).unwrap();
        let shared = item.objects[&1].clone();
        item.other_units.insert("second".into(), [(9, shared)].into());
        assert_eq!(power_pins(&item).iter().map(|pin| pin.number.as_str()).collect::<Vec<_>>(), ["1", "2"]);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod slot_form_tests {
    use super::*;
    use pcbcraft_engine::{
        authoring::Primitive,
        board::{
            definition::{CopperBinding, PadShape},
            slot::PlatedSlot,
        },
    };

    /// Slot rotation uses degrees in the editor form while storing whole millidegrees.
    #[test]
    fn slot_rotation_field_formats_and_parses_degrees() {
        assert_eq!(label(".pad.plated_slot.rotation_mdeg"), "Slot Rotation (°)");
        assert_eq!(format_mdeg(0), "0");
        assert_eq!(format_mdeg(30_000), "30");
        assert_eq!(format_mdeg(30_500), "30.5");
        assert_eq!(format_mdeg(30_050), "30.05");
        assert_eq!(format_mdeg(30_005), "30.005");
        assert_eq!(format_mdeg(359_999), "359.999");

        assert_eq!(parse_mdeg("0"), Ok(0));
        assert_eq!(parse_mdeg("30"), Ok(30_000));
        assert_eq!(parse_mdeg("30.5"), Ok(30_500));
        assert_eq!(parse_mdeg("30.05"), Ok(30_050));
        assert_eq!(parse_mdeg("30.005"), Ok(30_005));
        assert_eq!(parse_mdeg("30.5°"), Ok(30_500));
        assert_eq!(parse_mdeg("359.999"), Ok(359_999));
        for invalid in ["", "  ", ".", "-5", "30,5", "30.1234", "360", "400", "abc"] {
            assert!(parse_mdeg(invalid).is_err(), "{invalid:?} should be rejected");
        }
        assert_eq!(parse_mdeg("360").unwrap_err(), "must be at least 0° and less than 360°.");
        assert_eq!(parse_mdeg("99999999999999999999").unwrap_err(), "must be at least 0° and less than 360°.");

        let item = Item::new(Kind::Footprint).unwrap();
        let mut session = Session::new(item, false).unwrap();
        let Primitive::Pad { mut pad } = session.snapshot().objects.get(&1).cloned().unwrap() else { panic!("expected pad 1") };
        pad.width_nm = 2_400_000;
        pad.height_nm = 1_200_000;
        pad.shape = PadShape::Rectangle;
        pad.corner_radius_nm = 0;
        pad.copper = CopperBinding::AllCopper;
        pad.drill_nm = None;
        pad.plated_slot = Some(PlatedSlot::new(600_000, 1_400_000, 0).unwrap());
        session.execute(0, Action::Replace { object: 1, primitive: Primitive::Pad { pad } }).unwrap();

        let mut draft = Draft::new(&session.snapshot(), Some(1), session.revision());
        draft.numbers.insert(".pad.plated_slot.rotation_mdeg".into(), ("0".into(), "30.5".into()));
        let Action::Replace { object: 1, primitive: Primitive::Pad { pad } } = draft.action().unwrap() else {
            panic!("expected pad replacement");
        };
        assert_eq!(pad.plated_slot.unwrap().dimensions(), (600_000, 1_400_000, 30_500));

        draft.numbers.insert(".pad.plated_slot.rotation_mdeg".into(), ("0".into(), "30.1234".into()));
        let error = draft.action().unwrap_err();
        assert!(error.contains("Slot Rotation (°)"), "{error}");

        draft.numbers.insert(".pad.plated_slot.rotation_mdeg".into(), ("0".into(), "360".into()));
        let error = draft.action().unwrap_err();
        assert_eq!(error, "Slot Rotation (°) must be at least 0° and less than 360°.");
    }
}
/// Remove copper and hole data incompatible with a staged pad type while retaining valid process openings.
fn reconcile_pad_type(pad: &mut Value, kind: &str) {
    if kind == "smd"
        && let Some(pad) = pad.as_object_mut()
    {
        pad.remove("finished_hole");
    }
    use pcbcraft_engine::board::padstack::{CopperSelector, LayerFeature, PadStack};
    if kind == "through_hole" {
        return;
    }
    if let Some(pad) = pad.as_object_mut() {
        pad.remove("opposite_copper");
        pad.remove("castellated");
        if let Some(value) = pad.get_mut("pad_stack")
            && let Ok(mut stack) = serde_json::from_value::<PadStack>(value.clone())
        {
            stack.copper.retain(|entry| kind == "smd" && entry.layer == CopperSelector::Mounting && entry.feature != LayerFeature::Omitted);
            if stack == PadStack::default() {
                pad.remove("pad_stack");
            } else {
                *value = json!(stack);
            }
        }
    }
}

#[cfg(test)]
mod pad_type_tests {
    use super::*;

    /// Custom copper copies the typed dimensions and leaves invalid text for Apply to report.
    #[test]
    fn pad_stack_custom_uses_buffered_dimensions() {
        use egui_kittest::{Harness, kittest::Queryable};
        use pcbcraft_engine::{authoring::Primitive, board::padstack::LayerFeature};
        let item = Item::new(Kind::Footprint).unwrap();
        let mut draft = Draft::new(&item, Some(1), 0);
        draft.numbers.insert(".pad.width_nm".into(), ("1".into(), "2.4 mm".into()));
        draft.numbers.insert(".pad.height_nm".into(), ("1".into(), "1.8 mm".into()));
        draft.numbers.insert(".pad.rotation".into(), ("0".into(), "invalid angle".into()));
        let mut h = Harness::builder()
            .with_size(egui::vec2(900., 700.))
            .build_ui_state(|ui, draft| Draft::show(draft, ui, true, false, "test_definition"), draft);
        h.get_by_role_and_label(egui::Role::ComboBox, "Copper land").click();
        h.run();
        h.get_by_label("Custom").click();
        h.run();
        let draft = h.state_mut();
        assert!(draft.action().unwrap_err().contains("whole number"));
        draft.numbers.remove(".pad.rotation");
        let Action::Replace { primitive: Primitive::Pad { pad }, .. } = draft.action().unwrap() else { panic!("expected updated pad") };
        let LayerFeature::Shape { land } = &pad.pad_stack.as_ref().unwrap().copper[0].feature else { panic!("expected custom copper") };
        assert_eq!((pad.width_nm, pad.height_nm), (2_400_000, 1_800_000));
        assert_eq!((land.geometry.width_nm, land.geometry.height_nm), (pad.width_nm, pad.height_nm));
    }

    /// Render the Castellated checkbox only for through-hole pads, toggle true/omitted, and clear on type switches.
    #[test]
    fn castellated_checkbox_tracks_through_hole_pad_type() {
        use egui_kittest::{Harness, kittest::Queryable};
        use pcbcraft_engine::authoring::Primitive;

        let item = Item::new(Kind::Footprint).unwrap();
        let draft = Draft::new(&item, Some(1), 0);
        let mut h = Harness::builder()
            .with_size(egui::vec2(900., 700.))
            .build_ui_state(|ui, draft| Draft::show(draft, ui, true, false, "test_definition"), draft);

        // Default pad 1 is SMD, so Castellated is hidden and absent.
        assert!(h.query_by_label("Castellated").is_none());
        assert!(h.state().value["pad"].get("castellated").is_none());

        // Switch to Through hole: Castellated appears unchecked, toggles true and omitted via draft.action().
        h.get_by_role_and_label(egui::Role::ComboBox, "Pad type").click();
        h.run();
        h.get_by_label("Through hole").click();
        h.run();
        assert!(h.query_by_role_and_label(egui::Role::CheckBox, "Castellated").is_some());
        assert!(h.state().value["pad"].get("castellated").is_none());

        h.get_by_role_and_label(egui::Role::CheckBox, "Castellated").click();
        h.run();
        assert_eq!(h.state().value["pad"]["castellated"], json!(true));
        let Action::Replace { primitive: Primitive::Pad { pad }, .. } = h.state().action().unwrap() else { panic!("expected updated pad") };
        assert!(pad.castellated);

        // Unchecking removes the key (never writes explicit false).
        h.get_by_role_and_label(egui::Role::CheckBox, "Castellated").click();
        h.run();
        assert!(h.state().value["pad"].get("castellated").is_none());
        let Action::Replace { primitive: Primitive::Pad { pad }, .. } = h.state().action().unwrap() else { panic!("expected updated pad") };
        assert!(!pad.castellated);

        // Re-check, then switch to Plated slot and SMD: checkbox hides and castellated clears in both transitions.
        for next_type in ["Plated slot", "SMD"] {
            if next_type == "SMD" {
                h.get_by_role_and_label(egui::Role::ComboBox, "Pad type").click();
                h.run();
                h.get_by_label("Through hole").click();
                h.run();
            }
            h.get_by_role_and_label(egui::Role::CheckBox, "Castellated").click();
            h.run();
            assert_eq!(h.state().value["pad"]["castellated"], json!(true));

            h.get_by_role_and_label(egui::Role::ComboBox, "Pad type").click();
            h.run();
            h.get_by_label(next_type).click();
            h.run();
            assert!(h.query_by_label("Castellated").is_none(), "checkbox should hide on {next_type}");
            assert!(h.state().value["pad"].get("castellated").is_none(), "castellated should clear on {next_type}");
            let Action::Replace { primitive: Primitive::Pad { pad }, .. } = h.state().action().unwrap() else { panic!("expected updated pad") };
            assert!(!pad.castellated);
        }
    }

    /// Tolerance and press-fit are off until chosen, take typed lengths, and go away again
    /// without leaving an empty record. A pad without a hole does not offer them.
    #[test]
    fn hole_tolerance_and_press_fit_are_chosen_on_a_pad_with_a_hole() {
        use egui_kittest::{Harness, kittest::Queryable};
        use pcbcraft_engine::{
            authoring::Primitive,
            board::{
                definition::CopperBinding,
                finished_hole::{FinishedHole, Tolerance},
            },
        };
        let show = |draft: Draft| {
            let mut h = Harness::builder()
                .with_size(egui::vec2(900., 1400.))
                .build_ui_state(|ui, draft| Draft::show(draft, ui, true, false, "test_definition"), draft);
            h.run();
            h
        };
        let mut item = Item::new(Kind::Footprint).unwrap();
        let h = show(Draft::new(&item, Some(1), 0));
        assert!(h.query_by_label("Hole tolerance").is_none() && h.query_by_label("Press-fit").is_none());

        let Some(Primitive::Pad { pad }) = item.objects.get_mut(&1) else { panic!("the new footprint starts with a pad") };
        (pad.copper, pad.drill_nm) = (CopperBinding::AllCopper, Some(pad.width_nm.min(pad.height_nm) / 2));
        let mut h = show(Draft::new(&item, Some(1), 0));
        let finished = |h: &Harness<'_, Draft>| match h.state().action() {
            Ok(Action::Replace { primitive: Primitive::Pad { pad }, .. }) => Ok(pad.finished_hole),
            Ok(other) => panic!("expected a pad, got {other:?}"),
            Err(error) => Err(error),
        };
        assert_eq!(finished(&h), Ok(None));
        h.get_by_label("Hole tolerance").click();
        h.run();
        h.get_by_label("Press-fit").click();
        h.run();
        let fit = |plus_nm, minus_nm| FinishedHole { tolerance: Some(Tolerance { plus_nm, minus_nm }), press_fit: true };
        assert_eq!(finished(&h), Ok(Some(fit(DEFAULT_TOLERANCE_NM, DEFAULT_TOLERANCE_NM))));
        h.state_mut().numbers.insert(".hole.tolerance.plus_nm".into(), ("0.05".into(), "0.09".into()));
        assert_eq!(finished(&h), Ok(Some(fit(90_000, DEFAULT_TOLERANCE_NM))));
        h.state_mut().numbers.insert(".hole.tolerance.minus_nm".into(), ("0.05".into(), "wide".into()));
        assert!(finished(&h).unwrap_err().starts_with("Minus (mm)"));
        h.get_by_label("Hole tolerance").click();
        h.run();
        assert_eq!(finished(&h), Ok(Some(FinishedHole { tolerance: None, press_fit: true })));
        h.get_by_label("Press-fit").click();
        h.run();
        assert_eq!(finished(&h), Ok(None));
    }

    /// Switching a toleranced pad to SMD drops its typed hole limits with the hole, so nothing
    /// stays pending without a field to apply or reset it.
    #[test]
    fn switching_a_toleranced_pad_to_smd_clears_its_typed_limits() {
        use egui_kittest::{Harness, kittest::Queryable};
        use pcbcraft_engine::{authoring::Primitive, board::definition::CopperBinding};
        let mut item = Item::new(Kind::Footprint).unwrap();
        let Some(Primitive::Pad { pad }) = item.objects.get_mut(&1) else { panic!("the new footprint starts with a pad") };
        (pad.copper, pad.drill_nm) = (CopperBinding::AllCopper, Some(pad.width_nm.min(pad.height_nm) / 2));
        let mut h = Harness::builder()
            .with_size(egui::vec2(900., 1400.))
            .build_ui_state(|ui, draft| Draft::show(draft, ui, true, false, "test_definition"), Draft::new(&item, Some(1), 0));
        h.run();
        h.get_by_label("Hole tolerance").click();
        h.run();
        h.state_mut().numbers.insert(".hole.tolerance.plus_nm".into(), ("0.05".into(), "0.09".into()));
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pad type").click();
        h.run();
        h.query_all_by_label("SMD").last().unwrap().click();
        h.run();
        assert_eq!(h.state().value["pad"]["copper"], "component_side");
        assert!(!h.state().numbers.keys().any(|path| path.starts_with(".hole.")), "{:?}", h.state().numbers);
        assert!(h.query_by_label("Hole tolerance").is_none());
    }

    /// Keep editable process apertures while removing only copper the new pad type cannot use.
    #[test]
    fn pad_stack_type_change_reconciles_incompatible_copper() {
        let pad = json!({
            "castellated": true,
            "opposite_copper":{"shape":"circle"},
            "pad_stack":{
                "copper":[
                    {"layer":{"side":"mounting"},"feature":{"kind":"shape","land":{
                        "offset":{"x_nm":0,"y_nm":0},
                        "geometry":{"width_nm":900000,"height_nm":900000,"rotation":0,"shape":"circle"}
                    }}},
                    {"layer":{"side":"inner","index":1},"feature":{"kind":"omitted"}}
                ],
                "mounting_mask":{"kind":"omitted"}
            }
        });
        for (kind, copper_count) in [("smd", 1), ("plated_slot", 0), ("through_hole", 2)] {
            let mut draft = pad.clone();
            reconcile_pad_type(&mut draft, kind);
            let stack = &draft["pad_stack"];
            assert_eq!(stack["copper"].as_array().map_or(0, Vec::len), copper_count);
            assert_eq!(stack["mounting_mask"]["kind"], "omitted");
            assert_eq!(draft.get("opposite_copper").is_some(), kind == "through_hole");
            assert_eq!(draft.get("castellated").is_some(), kind == "through_hole");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod assembly_label_form_tests {
    use super::*;

    /// A draft with fabrication geometry but no pads or holes still gives the form its
    /// body-centre default, so a custom position starts there.
    #[test]
    fn definition_form_takes_the_label_default_from_a_draft_without_pads() {
        use pcbcraft_engine::{
            authoring::{Action, Primitive},
            board::definition::{GraphicPurpose, GraphicRect},
            schematic::Point,
        };
        let mut session = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        session.execute(session.revision(), Action::Delete { objects: vec![1, 2, 3] }).unwrap();
        let body = GraphicRect {
            purpose: GraphicPurpose::Fabrication,
            center: Point { x_nm: 4_000_000, y_nm: 0 },
            width_nm: 1_600_000,
            height_nm: 800_000,
            rotation: 0,
            height_min_nm: None,
            height_max_nm: None,
        };
        session.execute(session.revision(), Action::Insert { primitive: Primitive::Outline { graphic: body } }).unwrap();
        assert!(session.snapshot().footprint().is_err());
        let draft = Draft::new(&session.snapshot(), None, session.revision());
        assert_eq!(draft.assembly_label.unwrap().position, Point { x_nm: 4_000_000, y_nm: 0 });
    }

    /// The definition form sets custom label position, rotation and size from typed values,
    /// starts from the resolved defaults, and resets the label to its defaults.
    #[test]
    fn definition_form_sets_and_resets_the_assembly_label() {
        let mut session = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let mut draft = Draft::new(&session.snapshot(), None, session.revision());
        assert_eq!(draft.value["assembly_label"], json!({}));
        let defaults = draft.assembly_label.unwrap();
        assert_eq!(defaults.position, session.snapshot().footprint().unwrap().body_centre());
        assert_eq!((defaults.rotation, defaults.size), (0, pcbcraft_engine::board::definition::AssemblyLabel::DEFAULT_SIZE));
        draft.value["assembly_label"] = json!({"position": defaults.position, "rotation": 0, "size": defaults.size});
        draft.numbers.insert(".assembly_label.position.x_nm".into(), ("0".into(), "1.5".into()));
        draft.numbers.insert(".assembly_label.rotation".into(), ("0".into(), "90".into()));
        draft.numbers.insert(".assembly_label.size.height_nm".into(), ("1".into(), "0.8".into()));
        draft.numbers.insert(".assembly_label.size.stroke_width_nm".into(), ("0.15".into(), "0.1".into()));
        assert_eq!(label(".assembly_label.rotation"), "Assembly label rotation (°)");
        session.execute(session.revision(), draft.action().unwrap()).unwrap();
        let saved = session.snapshot().assembly_label.unwrap();
        assert_eq!(saved.position.map(|position| position.x_nm), Some(1_500_000));
        assert_eq!(saved.rotation, Some(90));
        assert_eq!(saved.size.map(|size| (size.height_nm, size.stroke_width_nm)), Some((800_000, 100_000)));
        assert_eq!(session.snapshot().export_native().unwrap()["format"], "pcbcraft-footprint/22");

        let mut draft = Draft::new(&session.snapshot(), None, session.revision());
        assert_eq!(draft.value["assembly_label"]["rotation"], 90);
        let reseeded = draft.assembly_label.unwrap();
        assert_eq!(
            (reseeded.position, reseeded.rotation, reseeded.size),
            (session.snapshot().footprint().unwrap().body_centre(), 0, pcbcraft_engine::board::definition::AssemblyLabel::DEFAULT_SIZE),
            "custom settings re-enabled in this draft start from the defaults, not the stored overrides"
        );
        draft.value["assembly_label"] = json!({});
        session.execute(session.revision(), draft.action().unwrap()).unwrap();
        assert_eq!(session.snapshot().assembly_label, None, "a reset label uses the defaults");
        assert_eq!(session.snapshot().export_native().unwrap()["format"], "pcbcraft-footprint/22");
    }

    /// Extreme pad extents whose raw bounding-box centre exceeds the ±100 mm offset limit still
    /// seed a clamped default position so enabling Custom label position applies cleanly.
    #[test]
    fn definition_form_clamps_extreme_pad_body_centre_so_apply_succeeds() {
        use pcbcraft_engine::{
            authoring::{Action, Primitive},
            board::definition::{CopperBinding, PadShape, RectPad},
            schematic::Point,
        };
        let mut session = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        session.execute(session.revision(), Action::Delete { objects: vec![1, 2, 3] }).unwrap();
        let pad = |number: &str, x_nm: i64, width_nm: i64| Primitive::Pad {
            pad: RectPad {
                number: number.into(),
                center: Point { x_nm, y_nm: 0 },
                width_nm,
                height_nm: 200_000,
                rotation: 0,
                shape: PadShape::Rectangle,
                corner_radius_nm: 0,
                copper: CopperBinding::ComponentSide,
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
        session.execute(session.revision(), Action::Insert { primitive: pad("1", 99_000_000, 200_000) }).unwrap();
        session.execute(session.revision(), Action::Insert { primitive: pad("2", 100_000_000, 10_000_000) }).unwrap();
        let mut draft = Draft::new(&session.snapshot(), None, session.revision());
        let defaults = draft.assembly_label.unwrap();
        assert_eq!(defaults.position, Point { x_nm: 100_000_000, y_nm: 0 });
        draft.value["assembly_label"] = json!({"position": defaults.position});
        session.execute(session.revision(), draft.action().unwrap()).unwrap();
        assert_eq!(session.snapshot().assembly_label.unwrap().position, Some(Point { x_nm: 100_000_000, y_nm: 0 }));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod fill_form_tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::{
        authoring::{Action, Primitive},
        board::definition::{Artwork, GraphicPurpose},
        library_graphics::{Fill, Geometry, Graphic},
        schematic::Point,
    };

    /// A footprint draft holding one outlined pin-1 triangle, with the Properties form for it.
    fn triangle_form(purpose: GraphicPurpose, closed: bool) -> (Session, Harness<'static, Draft>) {
        styled_triangle_form(purpose, closed, 120_000, Fill::None)
    }

    /// Like [`triangle_form`], with an explicit stroke width and fill.
    fn styled_triangle_form(purpose: GraphicPurpose, closed: bool, stroke_nm: i64, fill: Fill) -> (Session, Harness<'static, Draft>) {
        let mut session = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let points = vec![
            Point { x_nm: -1_700_000, y_nm: -1_500_000 },
            Point { x_nm: -1_100_000, y_nm: -1_500_000 },
            Point { x_nm: -1_700_000, y_nm: -900_000 },
        ];
        let graphic = Graphic { geometry: Geometry::Polyline { points, closed }, stroke_nm, fill };
        session.execute(session.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: Artwork::new(purpose, graphic) } }).unwrap();
        let id = *session.snapshot().objects.keys().next_back().unwrap();
        let draft = Draft::new(&session.snapshot(), Some(id), session.revision());
        let mut h = Harness::builder()
            .with_size(egui::vec2(900., 700.))
            .build_ui_state(|ui, draft| Draft::show(draft, ui, true, false, "test_definition"), draft);
        h.run();
        (session, h)
    }

    /// Closed silkscreen artwork shows Fill; choosing Solid and applying fills it and exports
    /// footprint format 23. Closed fabrication artwork and an open silkscreen polyline show no Fill.
    #[test]
    fn footprint_artwork_form_offers_fill_for_closed_silkscreen_only() {
        let (mut session, mut h) = triangle_form(GraphicPurpose::Silkscreen, true);
        h.get_by_role_and_label(egui::Role::ComboBox, "Fill").click();
        h.run();
        h.get_by_label("Solid").click();
        h.run();
        assert_eq!(h.state().value["artwork"]["graphic"]["fill"], "solid");
        session.execute(session.revision(), h.state().action().unwrap()).unwrap();
        let Primitive::Artwork { artwork } = session.snapshot().objects.values().next_back().unwrap().clone() else { panic!("expected artwork") };
        assert_eq!(artwork.graphic.fill, Fill::Solid);
        assert_eq!(session.snapshot().export_native().unwrap()["format"], "pcbcraft-footprint/23");

        for (purpose, closed) in [(GraphicPurpose::Fabrication, true), (GraphicPurpose::Silkscreen, false)] {
            let (_, h) = triangle_form(purpose, closed);
            assert!(h.query_by_role_and_label(egui::Role::ComboBox, "Fill").is_none(), "{purpose:?} closed={closed}");
        }
    }

    /// A solid mark without a stroke cannot simply lose its fill: choosing None asks for a stroke
    /// beside the control and Apply names the same requirement, until a positive width is typed.
    /// A mark that has a stroke keeps it and shows no warning.
    #[test]
    fn clearing_a_fill_without_a_stroke_asks_for_one() {
        let (mut session, mut h) = styled_triangle_form(GraphicPurpose::Silkscreen, true, 0, Fill::Solid);
        assert!(h.query_by_label(UNFILLED_NEEDS_STROKE).is_none());
        h.state_mut().value["artwork"]["graphic"]["fill"] = json!("none");
        h.run();
        h.get_by_label(UNFILLED_NEEDS_STROKE);
        let error = session.execute(session.revision(), h.state().action().unwrap()).unwrap_err();
        assert!(error.contains("needs a stroke width above zero"), "{error}");

        h.state_mut().numbers.insert(".artwork.graphic.stroke_nm".into(), ("0".into(), "0.12".into()));
        h.run();
        assert!(h.query_by_label(UNFILLED_NEEDS_STROKE).is_none());
        session.execute(session.revision(), h.state().action().unwrap()).unwrap();
        let Primitive::Artwork { artwork } = session.snapshot().objects.values().next_back().unwrap().clone() else { panic!("expected artwork") };
        assert_eq!((artwork.graphic.fill, artwork.graphic.stroke_nm), (Fill::None, 120_000));

        let (_, mut h) = styled_triangle_form(GraphicPurpose::Silkscreen, true, 120_000, Fill::Solid);
        h.state_mut().value["artwork"]["graphic"]["fill"] = json!("none");
        h.run();
        assert!(h.query_by_label(UNFILLED_NEEDS_STROKE).is_none());
    }
}
