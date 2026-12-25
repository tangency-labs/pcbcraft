//! Named colour schemes for the PCB canvas and the footprint editor.
//!
//! A scheme gives one colour to every item those canvases draw: each copper layer by its position
//! in the stack, each technical layer per side, the board outline, holes, selection, ratsnest,
//! design-rule markers and the canvas itself. Items are keyed by role, never by a layer's name.
//!
//! The scheme in use is set with [`apply`] when the preference changes. Without an explicit
//! scheme the canvas follows the interface: [`classic`] with a dark interface and [`light`] with
//! a light one. Per-board layer colours are personal overrides that callers resolve before
//! asking the scheme, and net colours belong to one design, so neither lives here. Print and
//! plot output keep their own fixed palette.
//!
//! Schemes are exchanged as `pcbcraft-canvas-scheme/1` JSON text; see [`parse`] and
//! [`export`]. This module is presentation only: it reads and writes text, never files.

use std::{cell::RefCell, rc::Rc, sync::LazyLock};

use egui::Color32;
use serde_json::{Map, Value, json};

/// The format tag every scheme file carries.
pub const FORMAT: &str = "pcbcraft-canvas-scheme/1";
/// Largest scheme file read, in bytes.
pub const MAX_BYTES: usize = 64 * 1024;
/// Most characters in a scheme's name.
pub const MAX_NAME: usize = 80;
/// Most inner copper colours a scheme defines; inner layers past the last one repeat the list.
pub const MAX_INNER: usize = 30;
/// Most schemes a person may keep besides the built-in ones.
pub const MAX_CUSTOM: usize = 64;

/// The longest ID a scheme can be kept under: a [`MAX_NAME`] name whose every character
/// lowercases to two (`İ` gives `i-`), behind the `custom-` prefix a built-in's ID gets and a
/// `-64` collision suffix, with room to spare.
pub const MAX_ID_BYTES: usize = 192;
/// The ID that means "follow the interface theme" in preferences and commands.
pub const FOLLOW: &str = "follow";

/// One colour for each side of a technical layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sided {
    pub front: Color32,
    pub back: Color32,
}

impl Sided {
    /// The same colour on both sides.
    pub(crate) const fn both(color: Color32) -> Self {
        Self { front: color, back: color }
    }

    /// The colour for the front (`true`) or back side.
    pub fn side(self, front: bool) -> Color32 {
        if front { self.front } else { self.back }
    }
}

/// A named canvas colour scheme. Every colour is opaque.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasScheme {
    /// Stable identity: a built-in's fixed ID, or the ID a saved or imported scheme was given
    /// when it was added. Renaming never changes it.
    pub id: String,
    pub name: String,
    /// Whether the scheme is meant for a dark canvas. Items a file leaves out take the colours of
    /// the built-in scheme for this base.
    pub dark: bool,
    /// The canvas behind everything.
    pub background: Color32,
    /// Grid dots and lines, before the grid opacity preference fades them.
    pub grid: Color32,
    /// Pad numbers, references, footprint names and other annotation text on the canvas.
    pub text: Color32,
    /// The routing crosshair and the full-window crosshair lines.
    pub cursor: Color32,
    /// The origin cross of the footprint editor's canvas, where its grid is anchored.
    pub origin: Color32,
    pub copper_front: Color32,
    pub copper_back: Color32,
    /// Inner copper from the top: Inner 1, Inner 2 and so on. Never empty; inner layers past the
    /// end repeat the list from Inner 1.
    pub copper_inner: Vec<Color32>,
    pub silkscreen: Sided,
    pub mask: Sided,
    pub paste: Sided,
    pub adhesive: Sided,
    pub fabrication: Sided,
    pub courtyard: Sided,
    /// The board outline (edge cuts).
    pub outline: Color32,
    pub mechanical: Color32,
    pub user: Color32,
    /// The opening of a plated hole or slot.
    pub plated_hole: Color32,
    /// The opening of a non-plated hole or slot.
    pub non_plated_hole: Color32,
    /// Via copper.
    pub via: Color32,
    /// Copper of a pad on every copper layer.
    pub through_hole_pad: Color32,
    /// Selected items, editing handles and the selection box.
    pub selection: Color32,
    /// The editing handle under the pointer.
    pub hover: Color32,
    /// The track, via and drawing being placed.
    pub route_preview: Color32,
    /// Copper that blocks the route being placed, and rule areas.
    pub collision: Color32,
    /// Ratsnest lines (airwires), drawn see-through.
    pub ratsnest: Color32,
    /// Design rule check markers.
    pub drc_error: Color32,
}

/// How one item is read from and written to a scheme.
pub struct Item {
    /// The key in a scheme file.
    pub key: &'static str,
    /// The Preferences group the item is listed under.
    pub group: &'static str,
    /// The name shown in Preferences.
    pub label: &'static str,
    pub get: fn(&CanvasScheme) -> Color32,
    pub set: fn(&mut CanvasScheme, Color32),
}

/// Declare one table row for a plain colour field.
macro_rules! item {
    ($key:literal, $group:literal, $label:literal, $($field:ident).+) => {
        Item { key: $key, group: $group, label: $label, get: |s| s.$($field).+, set: |s, c| s.$($field).+ = c }
    };
}

/// Every item except inner copper, which a file lists under `copper.inner`, in Preferences order.
pub const ITEMS: &[Item] = &[
    item!("background", "Canvas", "Background", background),
    item!("grid", "Canvas", "Grid", grid),
    item!("text", "Canvas", "Labels and pad numbers", text),
    item!("cursor", "Canvas", "Cursor", cursor),
    item!("origin", "Canvas", "Origin", origin),
    item!("copper.front", "Copper", "Front copper", copper_front),
    item!("copper.back", "Copper", "Back copper", copper_back),
    item!("silkscreen.front", "Silkscreen", "Front silkscreen", silkscreen.front),
    item!("silkscreen.back", "Silkscreen", "Back silkscreen", silkscreen.back),
    item!("mask.front", "Solder mask", "Front solder mask", mask.front),
    item!("mask.back", "Solder mask", "Back solder mask", mask.back),
    item!("paste.front", "Paste", "Front paste", paste.front),
    item!("paste.back", "Paste", "Back paste", paste.back),
    item!("adhesive.front", "Adhesive", "Front adhesive", adhesive.front),
    item!("adhesive.back", "Adhesive", "Back adhesive", adhesive.back),
    item!("fabrication.front", "Fabrication", "Front fabrication", fabrication.front),
    item!("fabrication.back", "Fabrication", "Back fabrication", fabrication.back),
    item!("courtyard.front", "Courtyard", "Front courtyard", courtyard.front),
    item!("courtyard.back", "Courtyard", "Back courtyard", courtyard.back),
    item!("board.outline", "Board", "Board outline", outline),
    item!("board.mechanical", "Board", "Mechanical", mechanical),
    item!("board.user", "Board", "User layers", user),
    item!("hole.plated", "Holes and pads", "Plated hole", plated_hole),
    item!("hole.non_plated", "Holes and pads", "Non-plated hole", non_plated_hole),
    item!("via", "Holes and pads", "Via", via),
    item!("pad.through_hole", "Holes and pads", "Through-hole pad", through_hole_pad),
    item!("selection", "Interaction", "Selection", selection),
    item!("hover", "Interaction", "Hover", hover),
    item!("route_preview", "Interaction", "Route preview", route_preview),
    item!("collision", "Interaction", "Blocking copper", collision),
    item!("ratsnest", "Connectivity", "Ratsnest", ratsnest),
    item!("drc.error", "Checks", "Design rule marker", drc_error),
];

/// The file key of the inner copper list.
pub const INNER_KEY: &str = "copper.inner";

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// `color` scaled toward black by `k`, kept opaque, for a fabrication ink derived from the label
/// ink.
fn dim(color: Color32, k: f32) -> Color32 {
    let c = color.gamma_multiply(k);
    rgb(c.r(), c.g(), c.b())
}

impl CanvasScheme {
    /// The colour of inner copper layer `index`, counted from 0 for Inner 1. Past the last
    /// defined colour the list repeats.
    pub fn inner(&self, index: usize) -> Color32 {
        // `copper_inner` is never empty once built or read; fall back to front copper if it is.
        self.copper_inner.get(index % self.copper_inner.len().max(1)).copied().unwrap_or(self.copper_front)
    }

    /// Copper by side: front, back or (`None`) the first inner layer.
    pub fn copper(&self, front: Option<bool>) -> Color32 {
        match front {
            Some(true) => self.copper_front,
            Some(false) => self.copper_back,
            None => self.inner(0),
        }
    }

    /// The colour of the item with file key `key`, including `copper.inner.<n>` from 1.
    pub fn get(&self, key: &str) -> Option<Color32> {
        if let Some(n) = inner_number(key) {
            return self.copper_inner.get(n - 1).copied();
        }
        ITEMS.iter().find(|item| item.key == key).map(|item| (item.get)(self))
    }

    /// Set the item with file key `key`, including `copper.inner.<n>` for `n` up to
    /// [`MAX_INNER`]. Setting an inner layer past the end of the list first extends the list with
    /// the colours those layers showed, repeating it, so layers in between keep their look.
    /// Returns whether the key names an item; an unknown key changes nothing.
    pub fn set(&mut self, key: &str, color: Color32) -> bool {
        let color = rgb(color.r(), color.g(), color.b());
        if let Some(n) = inner_number(key) {
            // What each new layer showed comes from the list before it grew.
            let shown = self.clone();
            while self.copper_inner.len() < n {
                self.copper_inner.push(shown.inner(self.copper_inner.len()));
            }
            self.copper_inner[n - 1] = color;
            return true;
        }
        match ITEMS.iter().find(|item| item.key == key) {
            Some(item) => {
                (item.set)(self, color);
                true
            }
            None => false,
        }
    }

    /// A copy under a new name and ID, for saving the scheme in use as the person's own.
    pub fn renamed(&self, name: &str) -> Result<Self, String> {
        let name = valid_name(name)?;
        Ok(Self { id: slug(&name), name, ..self.clone() })
    }
}

/// `n` for a `copper.inner.<n>` key with `n` from 1 to [`MAX_INNER`].
fn inner_number(key: &str) -> Option<usize> {
    let n: usize = key.strip_prefix(INNER_KEY)?.strip_prefix('.')?.parse().ok()?;
    (1..=MAX_INNER).contains(&n).then_some(n)
}

/// The board colours from before schemes, chosen for a dark canvas, with a brighter courtyard and
/// the footprint editor's fabrication grey so both read well in the footprint editor.
fn build_classic() -> CanvasScheme {
    let text = rgb(213, 221, 221);
    let background = rgb(0, 16, 32);
    let accent = rgb(58, 136, 238);
    CanvasScheme {
        id: "classic".into(),
        name: "Classic".into(),
        dark: true,
        background,
        grid: rgb(96, 112, 128),
        text,
        cursor: accent,
        origin: text,
        copper_front: rgb(255, 48, 48),
        copper_back: rgb(64, 96, 255),
        copper_inner: vec![rgb(178, 169, 207), rgb(115, 190, 136)],
        silkscreen: Sided::both(rgb(245, 235, 145)),
        mask: Sided::both(rgb(20, 103, 55)),
        paste: Sided::both(rgb(148, 155, 168)),
        adhesive: Sided::both(rgb(148, 155, 168)),
        fabrication: Sided::both(rgb(148, 155, 168)),
        courtyard: Sided::both(rgb(232, 120, 220)),
        outline: text,
        mechanical: text,
        user: text,
        plated_hole: background,
        non_plated_hole: background,
        via: rgb(224, 188, 50),
        through_hole_pad: rgb(224, 188, 50),
        selection: accent,
        hover: accent,
        route_preview: accent,
        collision: rgb(83, 234, 153),
        ratsnest: text,
        drc_error: rgb(240, 110, 110),
    }
}

/// A neutral charcoal canvas with brighter layer colours.
fn build_dark() -> CanvasScheme {
    let text = rgb(222, 222, 222);
    let background = rgb(28, 28, 30);
    CanvasScheme {
        id: "dark".into(),
        name: "Dark".into(),
        background,
        grid: rgb(110, 112, 118),
        text,
        origin: text,
        copper_front: rgb(240, 80, 70),
        copper_back: rgb(90, 140, 255),
        copper_inner: vec![rgb(200, 160, 235), rgb(120, 205, 145), rgb(235, 150, 90), rgb(90, 200, 210)],
        silkscreen: Sided { front: rgb(240, 240, 200), back: rgb(200, 210, 240) },
        fabrication: Sided::both(dim(text, 0.55)),
        courtyard: Sided::both(rgb(220, 130, 220)),
        outline: rgb(240, 220, 90),
        mechanical: text,
        user: text,
        plated_hole: background,
        non_plated_hole: background,
        ..build_classic()
    }
}

/// A light canvas, for a light interface and for screenshots on white pages.
fn build_light() -> CanvasScheme {
    let background = rgb(246, 246, 242);
    let accent = rgb(38, 120, 218);
    CanvasScheme {
        id: "light".into(),
        name: "Light".into(),
        dark: false,
        background,
        grid: rgb(120, 128, 140),
        text: rgb(40, 44, 52),
        cursor: accent,
        origin: rgb(40, 44, 52),
        copper_front: rgb(200, 36, 36),
        copper_back: rgb(36, 72, 200),
        copper_inner: vec![rgb(120, 80, 170), rgb(30, 135, 75)],
        silkscreen: Sided { front: rgb(120, 100, 0), back: rgb(110, 70, 150) },
        mask: Sided::both(rgb(40, 140, 80)),
        paste: Sided::both(rgb(120, 124, 134)),
        adhesive: Sided::both(rgb(150, 110, 60)),
        fabrication: Sided::both(rgb(100, 106, 116)),
        courtyard: Sided::both(rgb(170, 50, 150)),
        outline: rgb(30, 32, 36),
        mechanical: rgb(80, 84, 92),
        user: rgb(100, 104, 112),
        plated_hole: background,
        non_plated_hole: background,
        via: rgb(176, 132, 16),
        through_hole_pad: rgb(176, 132, 16),
        selection: accent,
        hover: accent,
        route_preview: accent,
        collision: rgb(0, 150, 85),
        ratsnest: rgb(60, 64, 72),
        drc_error: rgb(190, 40, 40),
    }
}

/// Close to a manufactured board: green solder mask, white silkscreen and gold pads.
fn build_realistic() -> CanvasScheme {
    let background = rgb(10, 46, 26);
    let gold = rgb(212, 175, 80);
    CanvasScheme {
        id: "realistic".into(),
        name: "Realistic".into(),
        background,
        grid: rgb(90, 140, 110),
        text: rgb(235, 235, 225),
        origin: rgb(235, 235, 225),
        copper_front: rgb(200, 160, 70),
        copper_back: rgb(170, 135, 70),
        copper_inner: vec![rgb(150, 120, 80), rgb(130, 110, 95)],
        silkscreen: Sided::both(rgb(245, 245, 240)),
        mask: Sided::both(rgb(20, 103, 55)),
        paste: Sided::both(rgb(190, 192, 196)),
        outline: rgb(230, 225, 190),
        plated_hole: rgb(18, 18, 18),
        non_plated_hole: rgb(18, 18, 18),
        via: gold,
        through_hole_pad: gold,
        ..build_classic()
    }
}

/// Layer colours that stay apart for the common forms of colour blindness, from the Okabe–Ito
/// palette, on a black canvas.
fn build_colour_blind() -> CanvasScheme {
    let background = rgb(0, 0, 0);
    CanvasScheme {
        id: "colour-blind".into(),
        name: "Colour-blind safe".into(),
        background,
        grid: rgb(100, 100, 100),
        text: rgb(240, 240, 240),
        cursor: rgb(255, 255, 255),
        origin: rgb(240, 240, 240),
        copper_front: rgb(230, 159, 0),
        copper_back: rgb(86, 180, 233),
        copper_inner: vec![rgb(0, 158, 115), rgb(204, 121, 167), rgb(0, 114, 178)],
        silkscreen: Sided::both(rgb(240, 228, 66)),
        mask: Sided::both(rgb(0, 100, 75)),
        fabrication: Sided::both(rgb(150, 150, 150)),
        courtyard: Sided::both(rgb(110, 110, 110)),
        outline: rgb(255, 255, 255),
        mechanical: rgb(200, 200, 200),
        user: rgb(200, 200, 200),
        plated_hole: background,
        non_plated_hole: background,
        via: rgb(213, 94, 0),
        through_hole_pad: rgb(213, 94, 0),
        selection: rgb(255, 255, 255),
        hover: rgb(255, 255, 255),
        route_preview: rgb(255, 255, 255),
        collision: rgb(213, 94, 0),
        ratsnest: rgb(200, 200, 200),
        drc_error: rgb(255, 80, 80),
        ..build_classic()
    }
}

static BUILTIN: LazyLock<Vec<CanvasScheme>> = LazyLock::new(|| {
    let mut all = vec![build_classic(), build_dark(), build_light(), build_realistic(), build_colour_blind()];
    all.extend(crate::canvas_scheme_themes::schemes());
    all
});

/// The built-in schemes, in Preferences order: Classic, Dark, Light, Realistic and
/// Colour-blind safe, then the schemes matching the toolkit's interface themes by name (see
/// [`crate::canvas_scheme_themes`]), each with its theme's ID.
pub fn builtin() -> &'static [CanvasScheme] {
    &BUILTIN
}

/// The Classic scheme; the dark interface's default.
pub fn classic() -> &'static CanvasScheme {
    &BUILTIN[0]
}

/// The light canvas; the light interface's default.
pub fn light() -> &'static CanvasScheme {
    &BUILTIN[2]
}

/// The scheme "Follow interface theme" resolves to for a dark or light interface without a
/// matching theme scheme.
pub fn follow(dark: bool) -> &'static CanvasScheme {
    if dark { classic() } else { light() }
}

/// The scheme "Follow interface theme" resolves to: the built-in scheme matching the interface
/// theme with ID `theme`, or [`follow`] for the interface's base when there is none.
pub fn follow_theme(theme: Option<&str>, dark: bool) -> &'static CanvasScheme {
    theme
        .filter(|id| crate::canvas_scheme_themes::THEMES.contains(id))
        .and_then(|id| builtin().iter().find(|scheme| scheme.id == id))
        .unwrap_or_else(|| follow(dark))
}

/// A built-in scheme or one of `custom` by ID. [`FOLLOW`] is not a scheme and finds nothing.
pub fn find<'a>(id: &str, custom: &'a [CanvasScheme]) -> Option<&'a CanvasScheme> {
    builtin().iter().find(|s| s.id == id).or_else(|| custom.iter().find(|s| s.id == id))
}

thread_local! {
    /// The scheme the person chose, or `None` to follow the interface. Like the interface palette
    /// it belongs to the UI thread drawing the frame, so tests side by side don't share it.
    static CHOSEN: RefCell<Option<Rc<CanvasScheme>>> = const { RefCell::new(None) };
    /// Shared copies of the two followed schemes, so [`active`] never copies a scheme.
    static FOLLOWED: [Rc<CanvasScheme>; 2] = [Rc::new(light().clone()), Rc::new(classic().clone())];
}

/// Use `scheme` on this thread's canvases, or follow the interface theme with `None`. Call it
/// when the choice changes; the caller repaints.
pub fn apply(scheme: Option<&CanvasScheme>) {
    CHOSEN.with_borrow_mut(|chosen| match (chosen.as_deref(), scheme) {
        (Some(current), Some(scheme)) if current == scheme => {}
        _ => *chosen = scheme.map(|s| Rc::new(s.clone())),
    });
}

/// The scheme the canvases draw with now: the applied one, or the followed scheme for the current
/// interface base ([`crate::theme::is_dark`]).
pub fn active() -> Rc<CanvasScheme> {
    if let Some(chosen) = CHOSEN.with_borrow(Clone::clone) {
        return chosen;
    }
    let dark = crate::theme::is_dark();
    FOLLOWED.with(|followed| followed[usize::from(dark)].clone())
}

/// An ID from a name: lower-case letters, digits and dashes, as theme files use.
fn slug(name: &str) -> String {
    let id = solidcraft_ui_kit::theme_files::slug(name);
    if id == "theme" { "scheme".into() } else { id }
}

/// The name trimmed, or why not: it must have at most [`MAX_NAME`] characters as given, the
/// limit command discovery states, and at least one once trimmed.
fn valid_name(name: &str) -> Result<String, String> {
    let too_long = name.chars().count() > MAX_NAME;
    let name = name.trim();
    if name.is_empty() || too_long {
        return Err(format!("a scheme name must be 1 to {MAX_NAME} characters"));
    }
    Ok(name.to_owned())
}

/// An opaque `#rrggbb` colour, either case.
fn parse_color(text: &str) -> Option<Color32> {
    let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(rgb(channel(0)?, channel(2)?, channel(4)?))
}

/// `#rrggbb` in lower case.
pub fn format_color(color: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
}

/// Read a scheme file's text. The ID comes from the name. Refused with the reason, and nothing
/// taken from the file, when it is too large, not JSON, not this format, has no usable name or
/// base, names an unknown item, or gives a colour that is not an opaque `#rrggbb`. Items the file
/// leaves out take the colours of the built-in scheme for its base.
pub fn parse(text: &str) -> Result<CanvasScheme, String> {
    if text.len() > MAX_BYTES {
        return Err(format!("a canvas scheme file is at most {} KiB", MAX_BYTES / 1024));
    }
    let value: Value = serde_json::from_str(text).map_err(|e| format!("not a canvas scheme file: {e}"))?;
    from_value(&value)
}

/// [`parse`] for JSON already read.
pub fn from_value(value: &Value) -> Result<CanvasScheme, String> {
    let object = value.as_object().ok_or("not a canvas scheme file: expected a JSON object")?;
    if object.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(format!("not a canvas scheme file: `format` must be \"{FORMAT}\""));
    }
    for key in object.keys() {
        if !["format", "name", "base", "colors"].contains(&key.as_str()) {
            return Err(format!("unknown field `{key}`"));
        }
    }
    let name = valid_name(object.get("name").and_then(Value::as_str).unwrap_or_default())?;
    let dark = match object.get("base").and_then(Value::as_str) {
        Some("dark") => true,
        Some("light") => false,
        _ => return Err("`base` must be \"dark\" or \"light\"".into()),
    };
    let mut scheme = CanvasScheme { id: slug(&name), name, dark, ..follow(dark).clone() };
    let colors = match object.get("colors") {
        None => return Ok(scheme),
        Some(Value::Object(colors)) => colors,
        Some(_) => return Err("`colors` must be an object of item colours".into()),
    };
    for (key, value) in colors {
        if key == INNER_KEY {
            let list = value.as_array().filter(|list| (1..=MAX_INNER).contains(&list.len()));
            let list = list.ok_or_else(|| format!("`{INNER_KEY}` must be a list of 1 to {MAX_INNER} colours"))?;
            scheme.copper_inner =
                list.iter().map(|c| c.as_str().and_then(parse_color).ok_or_else(|| bad_color(INNER_KEY, c))).collect::<Result<_, _>>()?;
            continue;
        }
        let item = ITEMS.iter().find(|item| item.key == key).ok_or_else(|| format!("unknown item `{key}`"))?;
        let color = value.as_str().and_then(parse_color).ok_or_else(|| bad_color(key, value))?;
        (item.set)(&mut scheme, color);
    }
    Ok(scheme)
}

/// Why `value` is not a colour for `key`.
fn bad_color(key: &str, value: &Value) -> String {
    format!("`{key}`: {value} is not a colour such as \"#1e2a38\"")
}

/// The scheme as a `pcbcraft-canvas-scheme/1` value with every item, in a stable order.
pub fn to_value(scheme: &CanvasScheme) -> Value {
    let mut colors = Map::new();
    for item in ITEMS {
        colors.insert(item.key.into(), Value::String(format_color((item.get)(scheme))));
    }
    colors.insert(INNER_KEY.into(), scheme.copper_inner.iter().map(|&c| Value::String(format_color(c))).collect());
    json!({"format": FORMAT, "name": scheme.name, "base": if scheme.dark { "dark" } else { "light" }, "colors": colors})
}

/// The scheme as file text, ending in a newline.
pub fn export(scheme: &CanvasScheme) -> String {
    let mut text = serde_json::to_string_pretty(&to_value(scheme)).unwrap_or_default();
    text.push('\n');
    text
}

/// Keep `scheme` with the person's schemes and return its ID. A kept scheme with the same ID and
/// the same name is replaced; one with the same ID but another name stays, and the new scheme
/// takes the first free `<id>-2`, `<id>-3`… An ID a built-in uses, or [`FOLLOW`], becomes
/// `custom-<id>`. When [`MAX_CUSTOM`] are kept a new one is refused and nothing changes.
pub fn add(custom: &mut Vec<CanvasScheme>, mut scheme: CanvasScheme) -> Result<String, String> {
    if scheme.id == FOLLOW || builtin().iter().any(|s| s.id == scheme.id) {
        scheme.id = format!("custom-{}", scheme.id);
    }
    let base = scheme.id.clone();
    for n in 2.. {
        match custom.iter().position(|s| s.id == scheme.id) {
            Some(index) if custom[index].name == scheme.name => {
                let id = scheme.id.clone();
                custom[index] = scheme;
                return Ok(id);
            }
            None if builtin().iter().all(|built_in| built_in.id != scheme.id) => break,
            _ => scheme.id = format!("{base}-{n}"),
        }
    }
    if custom.len() >= MAX_CUSTOM {
        return Err(format!("at most {MAX_CUSTOM} canvas schemes can be kept; remove one first"));
    }
    let id = scheme.id.clone();
    custom.push(scheme);
    Ok(id)
}

/// The person's schemes as saved in preferences: each a scheme file value with its `id`.
pub fn save_list(custom: &[CanvasScheme]) -> Value {
    custom
        .iter()
        .map(|scheme| {
            let mut value = to_value(scheme);
            if let Some(object) = value.as_object_mut() {
                object.insert("id".into(), Value::String(scheme.id.clone()));
            }
            value
        })
        .collect()
}

/// Read [`save_list`]'s value back. Each entry keeps its saved ID when that is a valid, unused
/// one; an entry that no longer reads is left out, rather than losing the others, and the reasons
/// are returned for the caller to log.
pub fn read_list(saved: &Value) -> (Vec<CanvasScheme>, Vec<String>) {
    let mut custom = Vec::new();
    let mut errors = Vec::new();
    for value in saved.as_array().map(Vec::as_slice).unwrap_or_default().iter().take(MAX_CUSTOM) {
        let id = value.get("id").and_then(Value::as_str).map(str::to_owned);
        let mut file = value.clone();
        if let Some(object) = file.as_object_mut() {
            object.remove("id");
        }
        let read = from_value(&file).and_then(|mut scheme| {
            if let Some(id) = id.filter(|id| !id.is_empty() && *id == slug(id)) {
                scheme.id = id;
            }
            if custom.iter().any(|kept: &CanvasScheme| kept.id == scheme.id) {
                return Err(format!("a second scheme with ID `{}`", scheme.id));
            }
            add(&mut custom, scheme)
        });
        if let Err(e) = read {
            errors.push(e);
        }
    }
    (custom, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Classic keeps the board's copper, pad, silkscreen and mask colours from before schemes;
    /// its fabrication and courtyard colours are brighter so they read in the footprint editor.
    #[test]
    fn classic_keeps_the_board_layer_colours() {
        let s = classic();
        assert_eq!(s.background, rgb(0, 16, 32));
        assert_eq!((s.copper_front, s.copper_back), (rgb(255, 48, 48), rgb(64, 96, 255)));
        assert_eq!(s.copper_inner, vec![rgb(178, 169, 207), rgb(115, 190, 136)]);
        assert_eq!(s.through_hole_pad, rgb(224, 188, 50));
        assert_eq!(s.silkscreen.front, rgb(245, 235, 145));
        assert_eq!(s.mask.back, rgb(20, 103, 55));
        assert_eq!((s.fabrication.front, s.courtyard.front), (rgb(148, 155, 168), rgb(232, 120, 220)));
        // The footprint editor's origin cross and hovered handles keep the colours they had.
        assert_eq!((s.origin, s.hover), (s.text, s.selection));
    }

    #[test]
    fn built_in_ids_are_unique_and_every_colour_is_opaque() {
        let ids: std::collections::BTreeSet<_> = builtin().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids.len(), builtin().len());
        assert!(!ids.contains(FOLLOW));
        for scheme in builtin() {
            assert!(!scheme.copper_inner.is_empty(), "{}", scheme.id);
            for item in ITEMS {
                assert_eq!((item.get)(scheme).a(), 255, "{} {}", scheme.id, item.key);
            }
            assert_eq!(find(&scheme.id, &[]), Some(scheme));
        }
        assert!(follow(true).dark && !follow(false).dark);
    }

    /// Inner copper is looked up by position; past the last defined colour the list repeats.
    #[test]
    fn inner_copper_repeats_past_the_last_defined_colour() {
        let s = classic();
        assert_eq!(s.inner(0), s.copper_inner[0]);
        assert_eq!(s.inner(1), s.copper_inner[1]);
        assert_eq!(s.inner(2), s.copper_inner[0]);
        assert_eq!(s.inner(29), s.copper_inner[1]);
        assert_eq!(s.copper(None), s.copper_inner[0]);
        assert_eq!(s.get("copper.inner.2"), Some(s.copper_inner[1]));
        assert_eq!(s.get("copper.inner.3"), None, "only defined colours are read back");
        assert_eq!(s.get("copper.inner.0"), None);
        assert_eq!(s.get("no.such.item"), None);
    }

    /// WCAG contrast ratio of two opaque colours.
    fn contrast(a: Color32, b: Color32) -> f64 {
        solidcraft_theme::contrast_ratio(a, b)
    }

    /// Built-in grids, courtyards and labels read on their own background. Only the built-in
    /// schemes are checked; a person's own colours are theirs to choose.
    #[test]
    fn built_in_marks_read_on_their_background() {
        for s in builtin() {
            assert!(contrast(s.grid, s.background) >= 3.0, "{} grid", s.id);
            assert!(contrast(s.courtyard.front, s.background) >= 3.0, "{} courtyard", s.id);
            assert!(contrast(s.text, s.background) >= 4.5, "{} text", s.id);
            for (mark, name) in [(s.origin, "origin"), (s.hover, "hover")] {
                assert!(contrast(mark, s.background) >= 3.0, "{} {name}", s.id);
            }
        }
    }

    /// Every interface theme on the list has a scheme under its own ID, and its front and back
    /// copper are far apart in colour.
    #[test]
    fn every_listed_theme_has_a_scheme() {
        for id in crate::canvas_scheme_themes::THEMES {
            let scheme = find(id, &[]).unwrap_or_else(|| panic!("no scheme for the `{id}` theme"));
            let [a, b] = [scheme.copper_front, scheme.copper_back].map(|c| c.to_array().map(f32::from));
            let distance = (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt();
            assert!(distance >= 80.0, "{id}: front and back copper too alike ({distance})");
        }
        let themed: Vec<_> = builtin()[5..].iter().map(|s| s.name.as_str()).collect();
        assert!(themed.is_sorted(), "{themed:?}");
        assert_eq!(themed.len(), crate::canvas_scheme_themes::THEMES.len());
        assert!(themed.contains(&"SolidCraft 95") && themed.contains(&"Gruvbox Light"));
    }

    /// Follow takes the scheme of the interface theme in use, and the base's scheme otherwise.
    #[test]
    fn follow_matches_the_interface_theme() {
        assert_eq!(follow_theme(Some("solidcraft-95"), false).name, "SolidCraft 95");
        assert_eq!(follow_theme(Some("solarized-light"), false).id, "solarized-light");
        assert!(!follow_theme(Some("solarized-light"), false).dark);
        assert_eq!(follow_theme(Some("nord"), true).id, "nord");
        assert_eq!(follow_theme(Some("unknown-theme"), true), classic(), "no scheme matches that theme");
        for id in ["amber-phosphor", "green-phosphor", "high-contrast", "1-bit", "1-bit-dark"] {
            assert_eq!(follow_theme(Some(id), true).id, id, "{id} has its own scheme");
        }
        assert_eq!(follow_theme(None, false), light());
    }

    /// Without a chosen scheme the canvas follows the interface base; a chosen one stays put.
    #[test]
    fn the_default_follows_the_interface_and_a_choice_detaches_it() {
        let ctx = egui::Context::default();
        apply(None);
        crate::theme::apply(&ctx, true);
        assert_eq!(*active(), *classic());
        crate::theme::apply(&ctx, false);
        assert_eq!(*active(), *light());
        let realistic = find("realistic", &[]).unwrap();
        apply(Some(realistic));
        assert_eq!(*active(), *realistic);
        crate::theme::apply(&ctx, true);
        assert_eq!(*active(), *realistic, "a chosen scheme ignores the interface");
        apply(None);
        assert_eq!(*active(), *classic());
    }

    /// Export writes every item; reading it back gives the same scheme, and a saved list keeps
    /// the IDs it was given.
    #[test]
    fn files_round_trip() {
        for scheme in builtin() {
            let read = parse(&export(scheme)).unwrap();
            assert_eq!(CanvasScheme { id: scheme.id.clone(), ..read }, *scheme);
        }
        let mut mine = find("realistic", &[]).unwrap().renamed("  Bench green ").unwrap();
        mine.copper_inner = vec![rgb(1, 2, 3); MAX_INNER];
        assert_eq!((mine.id.as_str(), mine.name.as_str()), ("bench-green", "Bench green"));
        assert!(classic().renamed(&"x".repeat(MAX_NAME)).is_ok());
        assert!(classic().renamed(&format!(" {}", "x".repeat(MAX_NAME))).is_err(), "the limit counts the name as given");
        // The longest ID a valid name can give still fits MAX_ID_BYTES with prefix and suffix.
        let widest = classic().renamed(&"\u{130}".repeat(MAX_NAME)).unwrap();
        assert!(format!("custom-{}-{MAX_CUSTOM}", widest.id).len() <= MAX_ID_BYTES, "{}", widest.id.len());
        let mut kept = Vec::new();
        assert_eq!(add(&mut kept, mine.clone()), Ok("bench-green".into()));
        kept[0].id = "bench-green-2".into();
        assert_eq!(read_list(&save_list(&kept)), (kept, Vec::new()), "the saved ID survives a rename");
    }

    /// The origin and hover items are written by export and read back with the colours they were
    /// given.
    #[test]
    fn new_items_round_trip_through_a_file() {
        let mut scheme = classic().renamed("Marks").unwrap();
        let keys = ["origin", "hover"];
        for (n, key) in (1u8..).zip(keys) {
            assert!(scheme.set(key, rgb(n, 2 * n, 3 * n)), "{key}");
        }
        let text = export(&scheme);
        for key in keys {
            assert!(text.contains(&format!("\"{key}\"")), "{key} missing from {text}");
        }
        let read = parse(&text).unwrap();
        assert_eq!(read, scheme);
        assert_eq!((read.origin, read.hover), (rgb(1, 2, 3), rgb(2, 4, 6)));
    }

    /// A partial file takes the rest from its base; inner copper may be shorter than the base's.
    #[test]
    fn a_partial_file_takes_the_rest_from_its_base() {
        let text =
            r##"{"format":"pcbcraft-canvas-scheme/1","name":"Mine","base":"light","colors":{"background":"#FFFFFF","copper.inner":["#123456"]}}"##;
        let scheme = parse(text).unwrap();
        assert_eq!(scheme.background, Color32::WHITE);
        assert_eq!(scheme.copper_front, light().copper_front);
        assert_eq!(scheme.inner(3), rgb(0x12, 0x34, 0x56));
        assert!(!scheme.dark);
    }

    /// Bad files are refused with a reason that names the problem.
    #[test]
    fn bad_files_are_refused_with_the_reason() {
        let file = |body: &str| format!(r#"{{"format":"pcbcraft-canvas-scheme/1","name":"X","base":"dark"{body}}}"#);
        for (text, reason) in [
            ("not json".to_owned(), "not a canvas scheme file"),
            ("[]".to_owned(), "not a canvas scheme file"),
            (r#"{"format":"solidcraft-theme/1","name":"X","base":"dark"}"#.to_owned(), "`format`"),
            (r#"{"format":"pcbcraft-canvas-scheme/1","name":" ","base":"dark"}"#.to_owned(), "name"),
            (r#"{"format":"pcbcraft-canvas-scheme/1","name":"X","base":"dim"}"#.to_owned(), "`base`"),
            (file(r##","extra":1"##), "unknown field `extra`"),
            (file(r##","colors":{"copper.middle":"#000000"}"##), "unknown item `copper.middle`"),
            (file(r##","colors":{"background":"#00000080"}"##), "`background`"),
            (file(r##","colors":{"background":"red"}"##), "`background`"),
            (file(r##","colors":{"copper.inner":[]}"##), "`copper.inner`"),
            (file(r##","colors":{"copper.inner":["#000000","nope"]}"##), "`copper.inner`"),
            (file(r##","colors":[]"##), "`colors`"),
            (" ".repeat(MAX_BYTES + 1), "at most"),
        ] {
            let error = parse(&text).unwrap_err();
            assert!(error.contains(reason), "{text:.60}: {error}");
        }
    }

    /// Built-in and reserved IDs are not taken over; the same ID replaces; the cap holds.
    #[test]
    fn adding_keeps_ids_stable_and_bounded() {
        let mut kept = Vec::new();
        assert_eq!(add(&mut kept, classic().clone()), Ok("custom-classic".into()));
        assert_eq!(add(&mut kept, classic().renamed("Follow").unwrap()), Ok("custom-follow".into()));
        let mut changed = classic().clone();
        changed.background = Color32::WHITE;
        assert_eq!(add(&mut kept, changed), Ok("custom-classic".into()));
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].background, Color32::WHITE);
        for n in kept.len()..MAX_CUSTOM {
            add(&mut kept, classic().renamed(&format!("s{n}")).unwrap()).unwrap();
        }
        let before = kept.clone();
        assert!(add(&mut kept, classic().renamed("one more").unwrap()).is_err());
        assert_eq!(kept, before);
    }

    /// Names that slug to the same ID are kept side by side; only the same name replaces.
    #[test]
    fn colliding_ids_get_a_number_and_the_same_name_replaces() {
        let mut kept = Vec::new();
        let named = |name: &str| classic().renamed(name).unwrap();
        assert_eq!(add(&mut kept, named("Bench!")), Ok("bench".into()));
        assert_eq!(add(&mut kept, named("Bench?")), Ok("bench-2".into()));
        assert_eq!(add(&mut kept, named("Bench.")), Ok("bench-3".into()));
        let mut changed = named("Bench?");
        changed.background = Color32::WHITE;
        assert_eq!(add(&mut kept, changed), Ok("bench-2".into()));
        assert_eq!(
            kept.iter().map(|s| (s.id.as_str(), s.name.as_str())).collect::<Vec<_>>(),
            [("bench", "Bench!"), ("bench-2", "Bench?"), ("bench-3", "Bench.")]
        );
        assert_eq!(kept[1].background, Color32::WHITE);
        // Names without letters or digits share the fallback ID and still don't replace each other.
        assert_ne!(add(&mut kept, named("☃")), add(&mut kept, named("✈")));
    }

    #[test]
    fn numbered_custom_ids_skip_built_in_schemes() {
        let mut kept = Vec::new();
        for name in ["Platinum", "platinum", "PLatinum", "PLAtinum", "PLATinum", "PLATInum", "PLATINum", "PLATINUm"] {
            add(&mut kept, classic().renamed(name).unwrap()).unwrap();
        }
        let name = "PLATINUM";
        let id = add(&mut kept, classic().renamed(name).unwrap()).unwrap();
        assert_eq!(id, "platinum-10");
        assert_eq!(find(&id, &kept).unwrap().name, name);
        assert_eq!(read_list(&save_list(&kept)), (kept, Vec::new()));
    }

    #[test]
    fn set_names_items_by_key() {
        let mut s = classic().clone();
        assert!(s.set("courtyard.back", Color32::RED));
        assert_eq!(s.courtyard.back, Color32::RED);
        assert!(s.set("copper.inner.2", Color32::BLUE));
        assert_eq!(s.inner(1), Color32::BLUE);
        // Past the list, the layers in between keep the colours they showed.
        assert!(s.set("copper.inner.5", Color32::GREEN));
        let c = &classic().copper_inner;
        assert_eq!(s.copper_inner, vec![c[0], Color32::BLUE, c[0], Color32::BLUE, Color32::GREEN]);
        assert!(s.set(&format!("copper.inner.{MAX_INNER}"), Color32::RED));
        assert_eq!(s.copper_inner.len(), MAX_INNER);
        assert!(!s.set(&format!("copper.inner.{}", MAX_INNER + 1), Color32::BLUE));
        assert!(!s.set("nothing", Color32::BLUE));
        assert_eq!(s.get("courtyard.back"), Some(Color32::RED));
    }
}
