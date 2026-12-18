//! Built-in canvas schemes that match the shared toolkit's interface themes. Each one is derived
//! when first asked for from that theme's own file in the pinned `solidcraft-look`
//! ([`solidcraft_look::themes::BUILTIN`]), so no colour is copied into PCBCraft: a [`Recipe`] names
//! the theme colour each canvas item takes. The scheme's ID is the theme's ID and its name the
//! theme's name, so "Follow interface theme" can find it.
//!
//! Most themes share [`GENERIC`]: the canvas is the theme's 3D viewport, front and back copper its
//! X (red) and Z (blue) axis colours, and selection its accent. Faint theme grids and other marks
//! are then mixed toward white or black until they read on the canvas (see [`legible`]).
//! SolidCraft 95 has its own hand-picked [`SOLIDCRAFT_95`] recipe from its 16-colour palette, used
//! as written. The single-hue phosphor themes take the generic recipe, whose colours are then
//! shades of the one hue. The 1-bit themes have only their ink and paper, so their layers are told
//! apart by greys mixed between the two (see [`one_bit`]).

use egui::Color32;
use serde_json::Value;

use crate::canvas_scheme::{CanvasScheme, Sided};

/// The interface themes that have a matching canvas scheme, by theme ID.
pub const THEMES: &[&str] = &[
    "1-bit",
    "1-bit-dark",
    "akari",
    "amber-phosphor",
    "blueprint",
    "catppuccin-mocha",
    "cga",
    "clay",
    "clay-dark",
    "cupertino",
    "graphite",
    "green-phosphor",
    "gruvbox-dark",
    "gruvbox-light",
    "high-contrast",
    "nord",
    "nosferatu",
    "okibi",
    "one-dark",
    "onyx",
    "platinum-9",
    "solarized-dark",
    "solarized-light",
    "solidcraft-95",
    "tokyo-night",
];

/// Which theme colour each canvas item takes. A key is a theme colour (`text`), an element of a
/// colour list (`app_bar_icon.2`), or an icon palette entry (`icon_palette.form.1`).
struct Recipe {
    background: &'static str,
    grid: &'static str,
    text: &'static str,
    cursor: &'static str,
    origin: &'static str,
    copper_front: &'static str,
    copper_back: &'static str,
    copper_inner: &'static [&'static str],
    silkscreen: [&'static str; 2],
    mask: [&'static str; 2],
    paste: &'static str,
    adhesive: &'static str,
    fabrication: [&'static str; 2],
    courtyard: [&'static str; 2],
    outline: &'static str,
    mechanical: &'static str,
    user: &'static str,
    hole: &'static str,
    via: &'static str,
    through_hole_pad: &'static str,
    selection: &'static str,
    hover: &'static str,
    route_preview: &'static str,
    collision: &'static str,
    ratsnest: &'static str,
    drc_error: &'static str,
    /// Whether marks are mixed toward legibility on the canvas. A hand-picked recipe is used as
    /// written.
    adjust: bool,
}

/// The recipe most themes share.
const GENERIC: Recipe = Recipe {
    background: "viewport_bottom",
    grid: "grid_major",
    text: "text",
    cursor: "accent",
    origin: "text",
    copper_front: "axis_x",
    copper_back: "axis_z",
    copper_inner: &["axis_y", "icon_palette.surface.1", "dimension", "icon_palette.solid.1"],
    silkscreen: ["warning", "icon_palette.mesh.0"],
    mask: ["sketch_ink", "sketch_accent"],
    paste: "isoparm",
    adhesive: "construction_geom",
    fabrication: ["text_dim", "text_dim"],
    courtyard: ["icon_palette.form.1", "icon_palette.constraint.1"],
    outline: "dimension",
    mechanical: "text_dim",
    user: "text_dim",
    hole: "viewport_bottom",
    via: "icon_palette.mesh.1",
    through_hole_pad: "icon_palette.mesh.1",
    selection: "accent",
    hover: "accent",
    route_preview: "accent",
    collision: "sketch_accent",
    ratsnest: "text_dim",
    drc_error: "error",
    adjust: true,
};

/// SolidCraft 95: the teal desktop of its 3D view, with yellow front and lime back copper, white
/// silkscreen and labels, a black board edge, silver pads and a white selection that stands
/// clear of the teal and of every copper colour, all from the theme's 16-colour palette.
const SOLIDCRAFT_95: Recipe = Recipe {
    background: "viewport_bottom",                                           // teal #008080
    grid: "sketch",                                                          // navy
    text: "dimension",                                                       // white
    cursor: "dimension",                                                     // white
    origin: "dimension",                                                     // white
    copper_front: "warning",                                                 // yellow
    copper_back: "axis_y",                                                   // lime
    copper_inner: &["app_bar_icon.2", "icon_palette.form.0", "accent_soft"], // cyan, pink, silver
    silkscreen: ["dimension", "accent_soft"],                                // white, silver
    mask: ["agent_ok", "agent_ok"],                                          // green
    paste: "accent_soft",                                                    // silver
    adhesive: "construction_geom",                                           // olive
    fabrication: ["accent_soft", "accent_soft"],
    courtyard: ["icon_palette.form.0", "icon_palette.form.0"], // pink
    outline: "text",                                           // black
    mechanical: "accent_soft",
    user: "accent_soft",
    hole: "viewport_bottom",
    via: "accent_soft",
    through_hole_pad: "accent_soft",
    selection: "hover_edge_halo",     // white
    hover: "hover_edge_halo",         // white
    route_preview: "form_error_fill", // pale yellow
    collision: "app_bar_icon.2",      // cyan
    ratsnest: "accent_soft",
    drc_error: "form_error", // maroon
    adjust: false,
};

/// An opaque `#rrggbb` (alpha, if any, ignored) from a theme value.
fn hex(value: &Value) -> Option<Color32> {
    let text = value.as_str()?.strip_prefix('#')?;
    let channel = |i: usize| text.get(i..i + 2).and_then(|c| u8::from_str_radix(c, 16).ok());
    Some(Color32::from_rgb(channel(0)?, channel(2)?, channel(4)?))
}

/// The colour `key` names in a theme file (see [`Recipe`]), or `None` when the theme lacks it.
fn pick(theme: &Value, key: &str) -> Option<Color32> {
    let mut parts = key.split('.');
    let first = parts.next()?;
    let mut value = if first == "icon_palette" { theme.get("icon_palette")?.get(parts.next()?)? } else { theme.get("colors")?.get(first)? };
    for index in parts {
        value = value.get(index.parse::<usize>().ok()?)?;
    }
    hex(value)
}

/// `color`, mixed toward white on a dark canvas or black on a light one in 5% steps until its
/// contrast with `background` is at least `ratio`.
pub(crate) fn legible(color: Color32, background: Color32, ratio: f64) -> Color32 {
    let toward = if solidcraft_theme::contrast_ratio(Color32::WHITE, background) >= solidcraft_theme::contrast_ratio(Color32::BLACK, background) {
        Color32::WHITE
    } else {
        Color32::BLACK
    };
    (0..=20)
        .map(|step| color.lerp_to_gamma(toward, step as f32 * 0.05))
        .find(|&mixed| solidcraft_theme::contrast_ratio(mixed, background) >= ratio)
        .unwrap_or(toward)
}

/// The canvas scheme for theme `id` from its file `text`, or `None` when the file lacks a colour
/// the recipe needs.
fn derive(id: &str, text: &str) -> Option<CanvasScheme> {
    let theme: Value = serde_json::from_str(text).ok()?;
    derive_from(id, &theme, false)
}

/// For a theme without an icon palette, the theme colour that stands in for each icon palette
/// entry [`GENERIC`] uses: one of a distinct hue, so the layers that take them stay apart.
const ICON_STAND_INS: &[(&str, &str)] = &[
    ("icon_palette.surface.1", "agent_ok"),
    ("icon_palette.solid.1", "bend_up"),
    ("icon_palette.mesh.0", "body"),
    ("icon_palette.mesh.1", "body_edge"),
    ("icon_palette.form.1", "bend_down"),
    ("icon_palette.constraint.1", "agent_busy"),
];

/// The canvas scheme for theme `id` from its parsed file `theme`, with the [`GENERIC`] recipe or
/// SolidCraft 95's. With `stand_ins`, an icon palette entry the theme lacks takes the colour
/// [`ICON_STAND_INS`] names; otherwise, and for any other colour, a missing colour gives `None`.
fn derive_from(id: &str, theme: &Value, stand_ins: bool) -> Option<CanvasScheme> {
    let recipe = if id == "solidcraft-95" { &SOLIDCRAFT_95 } else { &GENERIC };
    let stand_in = |key: &str| ICON_STAND_INS.iter().find(|(entry, _)| *entry == key).and_then(|(_, color)| pick(theme, color));
    let get = |key: &str| pick(theme, key).or_else(|| stand_ins.then(|| stand_in(key)).flatten());
    // The canvas itself never falls back to another colour.
    let background = pick(theme, recipe.background)?;
    let mark = |key: &str, ratio: f64| -> Option<Color32> {
        let color = get(key)?;
        Some(if recipe.adjust { legible(color, background, ratio) } else { color })
    };
    let sided = |keys: [&str; 2], ratio: f64| -> Option<Sided> { Some(Sided { front: mark(keys[0], ratio)?, back: mark(keys[1], ratio)? }) };
    Some(CanvasScheme {
        id: id.to_owned(),
        name: theme.get("name")?.as_str()?.to_owned(),
        dark: theme.get("base")?.as_str()? == "dark",
        background,
        grid: mark(recipe.grid, 3.0)?,
        text: mark(recipe.text, 4.5)?,
        cursor: mark(recipe.cursor, 3.0)?,
        origin: mark(recipe.origin, 4.5)?,
        copper_front: mark(recipe.copper_front, 3.0)?,
        copper_back: mark(recipe.copper_back, 3.0)?,
        copper_inner: recipe.copper_inner.iter().map(|key| mark(key, 3.0)).collect::<Option<_>>()?,
        silkscreen: sided(recipe.silkscreen, 3.0)?,
        mask: sided(recipe.mask, 1.0)?,
        paste: Sided::both(mark(recipe.paste, 1.5)?),
        adhesive: Sided::both(mark(recipe.adhesive, 1.5)?),
        fabrication: sided(recipe.fabrication, 3.0)?,
        courtyard: sided(recipe.courtyard, 3.0)?,
        outline: mark(recipe.outline, 3.0)?,
        mechanical: mark(recipe.mechanical, 3.0)?,
        user: mark(recipe.user, 3.0)?,
        plated_hole: get(recipe.hole)?,
        non_plated_hole: get(recipe.hole)?,
        via: mark(recipe.via, 3.0)?,
        through_hole_pad: mark(recipe.through_hole_pad, 3.0)?,
        selection: mark(recipe.selection, 3.0)?,
        hover: mark(recipe.hover, 3.0)?,
        route_preview: mark(recipe.route_preview, 3.0)?,
        collision: mark(recipe.collision, 3.0)?,
        ratsnest: mark(recipe.ratsnest, 3.0)?,
        drc_error: mark(recipe.drc_error, 3.0)?,
    })
}

/// The 1-bit themes: every theme colour is the ink or the paper.
const ONE_BIT: &[&str] = &["1-bit", "1-bit-dark"];

/// Give a two-colour theme's scheme layers told apart by grey level: `ink` mixed toward the
/// `background` by a fraction that keeps each mark at 3:1 or more, or less for the translucent
/// mask and paste. Text, cursor, origin, silkscreen, outline, selection and errors stay full ink.
fn one_bit(mut scheme: CanvasScheme) -> CanvasScheme {
    let ink = scheme.text;
    let background = scheme.background;
    let grey = |k: f32| ink.lerp_to_gamma(background, k);
    scheme.copper_front = ink;
    scheme.copper_back = grey(0.5);
    scheme.copper_inner = vec![grey(0.2), grey(0.35), grey(0.45)];
    scheme.mask = Sided::both(grey(0.7));
    scheme.paste = Sided::both(grey(0.8));
    scheme.adhesive = Sided::both(grey(0.8));
    scheme.fabrication = Sided::both(grey(0.4));
    scheme.courtyard = Sided::both(grey(0.3));
    scheme.mechanical = grey(0.4);
    scheme.user = grey(0.4);
    scheme.via = grey(0.25);
    scheme.through_hole_pad = grey(0.25);
    scheme.grid = grey(0.5);
    scheme.ratsnest = grey(0.4);
    scheme.hover = grey(0.3);
    scheme.route_preview = grey(0.3);
    scheme.collision = grey(0.15);
    scheme
}

std::thread_local! {
    /// Schemes derived for imported themes (or `None` when a theme keeps its base's canvas), with
    /// the whole theme definition they came from, so a canvas drawn every frame derives each one
    /// once and a changed colour, option default or overlay derives it again.
    static IMPORTED: std::cell::RefCell<Vec<(crate::theme::ThemeFile, Option<CanvasScheme>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// At most this many imported theme schemes are kept; the oldest goes first.
const IMPORTED_KEPT: usize = 16;

/// The canvas scheme matching an imported interface theme, derived with the [`GENERIC`] recipe
/// as the built-in themes' schemes are, its ID and name the theme's. A colour the theme leaves out
/// is its base's (dark or light), as the interface resolves it; an icon colour, without an icon
/// palette, is a theme colour of its own hue (see [`ICON_STAND_INS`]). `None` when the theme sets
/// no 3D viewport colour of its own to use as the canvas (see [`sets_viewport`]), so the stock
/// canvas of its base stays.
pub fn imported(theme: &crate::theme::ThemeFile) -> Option<CanvasScheme> {
    IMPORTED.with_borrow_mut(|kept| {
        if let Some((_, scheme)) = kept.iter().find(|(from, _)| from == theme) {
            return scheme.clone();
        }
        let scheme = derive_imported(theme);
        if kept.len() >= IMPORTED_KEPT {
            kept.remove(0);
        }
        kept.push((theme.clone(), scheme.clone()));
        scheme
    })
}

/// [`imported`] without the cache: the theme resolved as the interface resolves it, with its
/// option defaults and the overlays they turn on, then derived. `None` when [`sets_viewport`] is
/// false or the resolved theme lacks a colour the recipe needs.
fn derive_imported(theme: &crate::theme::ThemeFile) -> Option<CanvasScheme> {
    if !sets_viewport(theme) {
        return None;
    }
    let resolved = crate::theme::theme_files::resolve(theme);
    let icons = crate::theme::theme_files::resolve_icon_palette(theme, &std::collections::BTreeMap::new());
    let full = crate::theme::theme_files::export(&theme.name, theme.base, &resolved, icons);
    derive_from(&theme.id, &full, true)
}

/// Whether `theme` sets a 3D viewport colour of its own: in its colour table, or in an overlay
/// its option defaults turn on. The base's stock colour does not count. Since an active overlay
/// replaces the table's entry, resolving the theme with two different probe colours in its table
/// gives the same viewport colour both times only when an overlay supplies it.
fn sets_viewport(theme: &crate::theme::ThemeFile) -> bool {
    if theme.colors.contains_key(GENERIC.background) {
        return true;
    }
    if theme.overlays.is_empty() {
        return false;
    }
    let probe = |color: &str| {
        let mut probe = theme.clone();
        probe.colors.insert(GENERIC.background.into(), Value::from(color));
        let resolved = crate::theme::theme_files::resolve(&probe);
        pick(&crate::theme::theme_files::export(&probe.name, probe.base, &resolved, None), GENERIC.background)
    };
    let first = probe("#010203");
    first.is_some() && first == probe("#fdfcfb")
}

/// The theme-matched schemes in [`THEMES`] that the pinned toolkit ships, sorted by name. A theme
/// the toolkit lacks, or whose file lacks a colour, is left out.
pub fn schemes() -> Vec<CanvasScheme> {
    let mut schemes: Vec<_> = THEMES
        .iter()
        .filter_map(|id| solidcraft_look::themes::BUILTIN.iter().find(|(theme, _)| theme == id).and_then(|(id, text)| derive(id, text)))
        .map(|scheme| if ONE_BIT.contains(&scheme.id.as_str()) { one_bit(scheme) } else { scheme })
        .collect();
    schemes.sort_by(|a, b| a.name.cmp(&b.name));
    schemes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A theme whose only viewport colour comes from an overlay its option default turns on.
    const OVERLAY_ONLY: &str = r##"{"format":"solidcraft-theme/1","name":"Overlay only","base":"dark","colors":{},"options":[{"id":"accent","type":"none"},{"id":"variant","type":"bool","default":true}],"overlays":[{"when":{"opt":"variant","eq":true},"colors":{"viewport_bottom":"#304050"}}]}"##;

    /// The same theme with a base viewport colour and the overlay's option `on` by default.
    fn overlay_bench(on: bool) -> crate::theme::ThemeFile {
        let text = format!(
            r##"{{"format":"solidcraft-theme/1","name":"Overlay bench","base":"dark","colors":{{"viewport_bottom":"#102030"}},"options":[{{"id":"accent","type":"none"}},{{"id":"variant","type":"bool","default":{on}}}],"overlays":[{{"when":{{"opt":"variant","eq":true}},"colors":{{"viewport_bottom":"#304050"}}}}]}}"##
        );
        crate::theme::theme_files::parse(&text).expect("the bench theme reads")
    }

    /// A viewport colour set only by an active overlay still gives a derived canvas, and one an
    /// inactive overlay or the base alone would give does not.
    #[test]
    fn an_active_overlay_viewport_colour_gives_a_canvas() {
        let theme = crate::theme::theme_files::parse(OVERLAY_ONLY).expect("the theme reads");
        let scheme = imported(&theme).expect("the overlay's viewport colour is the canvas");
        assert_eq!(scheme.background, Color32::from_rgb(0x30, 0x40, 0x50));
        let off = crate::theme::theme_files::parse(&OVERLAY_ONLY.replace(r#""default":true"#, r#""default":false"#)).expect("the theme reads");
        assert_eq!(imported(&off), None, "an inactive overlay leaves the stock canvas");
    }

    /// Changing an option default re-derives the scheme instead of reusing the cached one.
    #[test]
    fn a_changed_option_default_derives_the_scheme_again() {
        assert_eq!(imported(&overlay_bench(false)).map(|scheme| scheme.background), Some(Color32::from_rgb(0x10, 0x20, 0x30)));
        assert_eq!(imported(&overlay_bench(true)).map(|scheme| scheme.background), Some(Color32::from_rgb(0x30, 0x40, 0x50)));
    }
}
