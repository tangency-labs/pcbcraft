//! Colours and sizes. Every colour the chrome uses comes from [`Tokens`]. The values are SolidCraft's
//! dark and light palettes, so PCBCraft looks like family from the first frame.
//!
//! The schematic canvas has its own tokens because it is themed apart from the chrome. The PCB
//! canvas and the footprint editor draw from [`crate::canvas_scheme`] instead, which follows the
//! dark or light base set here unless the person chose a scheme.

use std::cell::Cell;

use egui::{Color32, CornerRadius, Stroke};

pub use solidcraft_ui_kit::theme_files::{self, ThemeFile};

thread_local! {
    /// Theme state belongs to the UI thread drawing the frame, so tests running side by side can't
    /// change one another's palette.
    static DARK: Cell<bool> = const { Cell::new(true) };
    /// The palette of a shared theme file in place of the built-in one of its base, keyed by that
    /// base. `None`: PCBcraft's own Dark and Light palettes.
    static THEMED: Cell<Option<(bool, Tokens)>> = const { Cell::new(None) };
    /// The schematic and symbol drawing palette for that theme (see [`Tokens::drawing`]).
    static DRAWING: Cell<Option<(bool, Tokens)>> = const { Cell::new(None) };
}

/// Unresolved parameter references on the paper, such as a misspelt `@sheet.Titel`, are drawn
/// as typed in this orange, which reads on the paper in either theme.
pub const SCHEMATIC_UNRESOLVED: Color32 = Color32::from_rgb(214, 108, 16);
/// Width of the frame lines drawn on the paper, in logical points.
pub const SCHEMATIC_PAPER_BORDER: f32 = 1.0;
/// Offset and opacity of the soft shadow that lifts the paper off the canvas.
pub const SCHEMATIC_PAPER_SHADOW: egui::Vec2 = egui::vec2(2.0, 3.0);
pub const SCHEMATIC_PAPER_SHADOW_ALPHA: u8 = 40;

/// Default schematic zoom and drawing weights, in logical points.
pub const SCHEMATIC_GRID_SPACING: f32 = 10.16;
pub const SCHEMATIC_GRID_DOT_RADIUS: f32 = 0.75;
/// Minimum spacing between painted grid dots when zoomed out.
pub const SCHEMATIC_MIN_GRID_SPACING: f32 = 5.0;
/// Space around the contents when fitting the schematic to its viewport.
pub const SCHEMATIC_FIT_MARGIN: f32 = 28.0;
pub const SCHEMATIC_SYMBOL_STROKE: f32 = 1.6;
/// Opacity of a Do not populate symbol's body, pins and fields over the paper, applied to the
/// themed ink so the dimming matches in dark and light themes and its text stays readable.
pub const SCHEMATIC_DNP_OPACITY: f32 = 0.5;
/// Width of the thin cross drawn over a Do not populate symbol's body, in logical points.
pub const SCHEMATIC_DNP_CROSS_STROKE: f32 = 1.0;
/// Size of the `DNP` tag after a Do not populate symbol's reference, relative to that reference.
pub const SCHEMATIC_DNP_TAG_SCALE: f32 = 0.8;
/// PCBcraft Next's minimum catalog extent, in schematic grid units, and maximum scale.
pub const SCHEMATIC_PREVIEW_EXTENT: egui::Vec2 = egui::vec2(10.0, 64.0 / SCHEMATIC_GRID_SPACING);
pub const SCHEMATIC_PREVIEW_MAX_STEP: f32 = 1.4 * SCHEMATIC_GRID_SPACING;
/// Fine symbol strokes in the library; canvas and placement feedback keep their own weight.
pub const SCHEMATIC_PREVIEW_STROKE: f32 = 1.1;
/// Radius of a terminal marker while the Wire tool is active.
pub const SCHEMATIC_PIN_RADIUS: f32 = 3.0;
/// Terminal/node target radius in logical points, independent of canvas zoom.
pub const SCHEMATIC_PIN_HIT_RADIUS: f32 = 14.0;
/// Wire stroke target radius for selection and connection, independent of canvas zoom.
pub const SCHEMATIC_WIRE_HIT_RADIUS: f32 = 10.0;
/// Keep reshape handles precise even though electrical connection targets are larger.
pub const SCHEMATIC_HANDLE_HIT_RADIUS: f32 = 8.0;
/// Wiring crosshair half-extent in logical points.
pub const WIRE_CURSOR_ARM: f32 = 12.0;
/// Empty center of each wiring crosshair arm, in logical points.
pub const WIRE_CURSOR_GAP: f32 = 3.0;
/// Radius of the ring around a snapped connection target, in logical points.
pub const WIRE_CURSOR_TARGET_RADIUS: f32 = 7.0;
/// Radius of the dot marking the snapped free point under the wiring crosshair, in logical points.
pub const WIRE_CURSOR_SNAP_RADIUS: f32 = 2.0;
/// Radius of a connected branch dot as a multiple of the drawn wire width.
pub const SCHEMATIC_JUNCTION_RADIUS_RATIO: f32 = 1.25;
/// Half the side of the open square on an unconnected wire end.
pub const SCHEMATIC_DANGLING_HALF_SIZE: f32 = 2.5;
/// Radius of the ring marking where Slice will split a wire.
pub const SCHEMATIC_BREAK_MARK_RADIUS: f32 = 4.0;
/// Half the side of the square handles on a selected wire's corners and free ends.
pub const SCHEMATIC_HANDLE_HALF_SIZE: f32 = 3.0;

/// Inks for the controls drawn directly on the app bar, when a shared theme's bar needs its own
/// rather than the body inks: SolidCraft 95's white on navy, for example. The bar applies them
/// only to its own contents ([`Tokens::for_ui`], [`crate::shell::app_bar`]); menus, dropdown
/// lists, tooltips and windows opened from the bar keep the body palette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppBarInk {
    /// Labels, the brand, the project title and icon glyphs.
    pub text: Color32,
    /// Secondary labels: the version and the placeholder project title.
    pub text_dim: Color32,
    /// Small marks on the bar, such as the unsaved and Assistant-ready dots.
    pub accent: Color32,
    /// Translucent fill behind a hovered menu or text button.
    pub hover: Color32,
    /// Translucent fill behind a hovered icon button or window control.
    pub hover_button: Color32,
    /// Translucent fill behind an open menu or an active toggle.
    pub hover_strong: Color32,
    /// The dividers between groups of controls.
    pub separator: Color32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    /// Background of the title bar that holds the brand and project actions.
    pub app_bar: Color32,
    pub app_bar_tab: Color32,
    /// The theme's own inks for content drawn on [`Self::app_bar`], when its bar takes them
    /// (see [`Tokens::themed`]). `None`: the bar uses the body inks, as PCBcraft's own palettes
    /// and themes whose body text reads on their bar do.
    pub app_bar_ink: Option<AppBarInk>,
    pub ribbon_tab_text: Color32,
    pub panel: Color32,
    pub panel_header: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub hover: Color32,
    pub field: Color32,
    pub error: Color32,
    /// The schematic and symbol drawing surface: PCBcraft's canvas colour in its own palettes and
    /// the opaque sheet paper of a shared theme (see [`Self::themed`]).
    pub canvas: Color32,
    /// The workspace behind the panels and around a schematic sheet, where nothing is drawn: the
    /// canvas colour in PCBcraft's own palettes and the 3D viewport colour of a shared theme,
    /// as in SolidCraft, moved off the sheet's paper until its edge shows
    /// ([`crate::paper::stage_and_paper`]). Drawing surfaces, including the sheet itself, keep
    /// [`Self::canvas`].
    pub backdrop: Color32,
    pub canvas_ink: Color32,
    pub canvas_grid: Color32,
    /// Fill of symbol bodies drawn with Background fill, in the Symbol Editor and the schematic:
    /// a pale warm tint distinct from the canvas and the paper, so a body reads as a body.
    /// Print output uses opaque white instead.
    pub symbol_body: Color32,
    /// Optional shaded-paper fill: white in light and darker than the canvas in dark.
    /// Uniform presentation uses the resolved canvas colour instead.
    pub schematic_paper: Color32,
    pub schematic_wire: Color32,
    /// Intentional no-connect geometry is distinct from electrical wire ink.
    pub schematic_no_connect: Color32,
    /// Counterpart highlight from another editor, distinct from this view's edit selection.
    pub schematic_highlight: Color32,
    /// Unresolved `@` references in frame text, readable on the paper.
    pub schematic_unresolved: Color32,
    /// Material-role colors for the illustrative stackup, independent of editor layer colors.
    pub stack_copper: Color32,
    pub stack_copper_highlight: Color32,
    pub stack_dielectric: Color32,
    pub stack_dielectric_weave: Color32,
    /// Symbol ink on the Parts library's raised preview tiles.
    pub catalog_symbol: Color32,
    /// Home page: page fill, card surface and border, and secondary text. These and the rail and
    /// primary tile colours below are derived from the rest of the palette by [`Tokens::with_home`].
    pub file_background: Color32,
    pub file_surface: Color32,
    pub file_border: Color32,
    pub file_dim: Color32,
    /// Home page navigation rail and the ink drawn on it.
    pub file_rail: Color32,
    pub file_rail_ink: Color32,
    pub file_rail_hover: Color32,
    /// The Home page's primary action tile.
    pub file_primary: Color32,
    pub file_primary_ink: Color32,
    pub file_primary_border: Color32,
    /// Paged windows such as Preferences: the page body, the sidebar and footer bands, and the
    /// rules between them. Derived from the palette by [`Tokens::with_dialogs`].
    pub dialog_body: Color32,
    pub dialog_footer: Color32,
    pub dialog_rule: Color32,
    /// The selected sidebar page and its ink.
    pub selected_bg: Color32,
    pub form_primary: Color32,
    /// Hints and section titles in forms.
    pub form_dim: Color32,
    /// Icon artwork roles, from SolidCraft's icon palette: outlines drawn over a face, three
    /// passive faces from lightest to darkest, and three active blues from palest to strongest.
    pub icon_ink: Color32,
    /// Line art drawn straight on the interface background, such as ribbon and Browser glyphs.
    pub icon_line: Color32,
    pub icon_face_1: Color32,
    pub icon_face_2: Color32,
    pub icon_face_3: Color32,
    pub icon_active_1: Color32,
    pub icon_active_2: Color32,
    pub icon_active_3: Color32,
    /// A small solid accent label, such as the workspace picker's Current badge, and its text.
    pub badge: Color32,
    pub badge_ink: Color32,

    pub space_2: f32,
    pub space_3: f32,
    pub space_4: f32,
    pub space_6: f32,
    pub space_8: f32,
    pub space_12: f32,
    pub space_16: f32,
    pub space_24: f32,
    pub radius_sm: u8,
    pub radius_md: u8,
    pub radius_lg: u8,
    pub control_height: f32,
    pub control_radius: u8,
    /// Home page layout, in logical points.
    pub file_nav_width: f32,
    pub file_nav_height: f32,
    pub file_back_height: f32,
    pub file_tile_height: f32,
    /// Preferred preview width divided by height.
    pub file_preview_aspect_ratio: f32,
    /// Minimum preview height in logical points.
    pub file_preview_min_height: f32,
    /// Maximum preview height in logical points.
    pub file_preview_max_height: f32,
    pub file_card_inset: f32,
    /// Recent-project cards stay compact even when a grid row has few entries.
    pub file_recent_card_max_width: f32,
    pub file_tile_icon: f32,
    pub file_tile_min_width: f32,
    /// Maximum width of Home start cards, independent of recent-project preview cards.
    pub file_tile_max_width: f32,
    pub file_grid_gap: f32,
    pub file_content_inset_x: f32,
    pub file_content_inset_y: f32,
    pub file_section_gap: f32,
    /// Form layout: the label column unit, the gap between rows, the title bar and footer
    /// heights of a paged window, and the card width its size is measured in.
    pub form_label_width: f32,
    pub form_gap_y: f32,
    pub form_header_height: f32,
    pub form_footer_height: f32,
    pub form_card_width: f32,
    pub font_small: f32,
    pub font_body: f32,
    pub font_label: f32,
    pub font_button: f32,
    pub font_title: f32,
    /// Home page navigation rows and tile titles.
    pub font_heading: f32,
    /// Home page section titles.
    pub font_intro: f32,
    /// The Home page title.
    pub font_start_title: f32,
    /// A settings page heading.
    pub font_page_heading: f32,
}

impl Tokens {
    /// The light palette and shared spacing for the workspace and its chrome.
    pub const fn light() -> Self {
        Self {
            app_bar: Color32::from_rgb(236, 238, 242),
            app_bar_tab: Color32::from_rgb(220, 226, 235),
            app_bar_ink: None,
            ribbon_tab_text: Color32::from_rgb(20, 69, 123),
            panel: Color32::from_rgb(250, 251, 252),
            panel_header: Color32::from_rgb(236, 238, 242),
            border: Color32::from_rgb(208, 212, 220),
            text: Color32::from_rgb(38, 42, 50),
            text_dim: Color32::from_rgb(110, 116, 128),
            accent: Color32::from_rgb(38, 120, 218),
            accent_soft: Color32::from_rgb(214, 230, 250),
            hover: Color32::from_rgb(226, 234, 246),
            field: Color32::WHITE,
            error: Color32::from_rgb(190, 40, 40),
            canvas: Color32::from_rgb(240, 243, 247),
            backdrop: Color32::from_rgb(240, 243, 247),
            canvas_ink: Color32::from_rgb(110, 116, 128),
            canvas_grid: Color32::from_rgb(135, 148, 166),
            symbol_body: Color32::from_rgb(255, 250, 208),
            schematic_paper: Color32::WHITE,
            schematic_wire: Color32::from_rgb(20, 112, 75),
            schematic_no_connect: Color32::from_rgb(30, 90, 190),
            schematic_highlight: Color32::from_rgb(145, 88, 12),
            schematic_unresolved: SCHEMATIC_UNRESOLVED,
            stack_copper: Color32::from_rgb(177, 104, 54),
            stack_copper_highlight: Color32::from_rgb(231, 170, 110),
            stack_dielectric: Color32::from_rgb(177, 202, 192),
            stack_dielectric_weave: Color32::from_rgb(143, 176, 163),
            catalog_symbol: Color32::from_rgb(55, 95, 130),
            // Placeholders until `with_home` derives them from the colours above.
            file_background: Color32::PLACEHOLDER,
            file_surface: Color32::PLACEHOLDER,
            file_border: Color32::PLACEHOLDER,
            file_dim: Color32::PLACEHOLDER,
            file_rail: Color32::PLACEHOLDER,
            file_rail_ink: Color32::PLACEHOLDER,
            file_rail_hover: Color32::PLACEHOLDER,
            file_primary: Color32::PLACEHOLDER,
            file_primary_ink: Color32::PLACEHOLDER,
            file_primary_border: Color32::PLACEHOLDER,
            dialog_body: Color32::PLACEHOLDER,
            dialog_footer: Color32::PLACEHOLDER,
            dialog_rule: Color32::PLACEHOLDER,
            selected_bg: Color32::PLACEHOLDER,
            form_primary: Color32::PLACEHOLDER,
            form_dim: Color32::PLACEHOLDER,
            icon_ink: Color32::from_rgb(0x34, 0x46, 0x5b),
            icon_line: Color32::from_rgb(0x34, 0x46, 0x5b),
            icon_face_1: Color32::from_rgb(0xe2, 0xe8, 0xef),
            icon_face_2: Color32::from_rgb(0xb8, 0xc3, 0xcf),
            icon_face_3: Color32::from_rgb(0x8e, 0x9f, 0xaf),
            icon_active_1: Color32::from_rgb(0xb9, 0xdd, 0xf8),
            icon_active_2: Color32::from_rgb(0x32, 0x8b, 0xd3),
            icon_active_3: Color32::from_rgb(0x23, 0x6e, 0xad),
            badge: Color32::PLACEHOLDER,
            badge_ink: Color32::PLACEHOLDER,

            space_2: 2.0,
            space_3: 3.0,
            space_4: 4.0,
            space_6: 6.0,
            space_8: 8.0,
            space_12: 12.0,
            space_16: 16.0,
            space_24: 24.0,
            radius_sm: 4,
            radius_md: 6,
            radius_lg: 12,
            control_height: 28.0,
            control_radius: 6,
            file_nav_width: 248.0,
            file_nav_height: 38.0,
            file_back_height: 40.0,
            file_tile_height: 68.0,
            file_preview_aspect_ratio: 16.0 / 9.0,
            file_preview_min_height: 112.0,
            file_preview_max_height: 180.0,
            file_card_inset: 10.0,
            file_recent_card_max_width: 320.0,
            file_tile_icon: 32.0,
            file_tile_min_width: 240.0,
            file_tile_max_width: 288.0,
            file_grid_gap: 14.0,
            file_content_inset_x: 40.0,
            file_content_inset_y: 32.0,
            file_section_gap: 28.0,
            form_label_width: 70.0,
            form_gap_y: 5.0,
            form_header_height: 40.0,
            form_footer_height: 48.0,
            form_card_width: 264.0,
            font_small: 11.0,
            font_body: 12.0,
            font_label: 12.5,
            font_button: 13.0,
            font_title: 22.0,
            font_heading: 14.0,
            font_intro: 16.0,
            font_start_title: 28.0,
            font_page_heading: 20.0,
        }
        .with_home(false)
        .with_dialogs(false)
    }

    /// The dark palette using the same layout metrics as the light theme.
    pub const fn dark() -> Self {
        let mut t = Self::light();
        t.app_bar = Color32::from_rgb(35, 37, 39);
        t.app_bar_tab = Color32::from_rgb(57, 62, 64);
        t.ribbon_tab_text = Color32::from_rgb(232, 242, 255);
        t.panel = Color32::from_rgb(48, 51, 53);
        t.panel_header = Color32::from_rgb(59, 63, 65);
        t.border = Color32::from_rgb(81, 87, 90);
        t.text = Color32::from_rgb(240, 242, 241);
        t.text_dim = Color32::from_rgb(177, 186, 185);
        t.accent = Color32::from_rgb(48, 133, 232);
        t.accent_soft = Color32::from_rgb(24, 63, 111);
        t.hover = Color32::from_rgb(67, 75, 75);
        t.field = Color32::from_rgb(37, 40, 41);
        t.error = Color32::from_rgb(255, 128, 128);
        t.canvas = Color32::from_rgb(59, 62, 64);
        t.backdrop = t.canvas;
        t.canvas_ink = Color32::from_rgb(181, 189, 188);
        t.canvas_grid = Color32::from_rgb(100, 106, 109);
        t.symbol_body = Color32::from_rgb(100, 89, 55);
        t.schematic_paper = Color32::from_rgb(43, 46, 48);
        t.schematic_wire = Color32::from_rgb(111, 210, 160);
        t.schematic_no_connect = Color32::from_rgb(110, 175, 255);
        t.schematic_highlight = Color32::from_rgb(240, 192, 106);
        t.catalog_symbol = Color32::from_rgb(143, 176, 205);
        t.stack_dielectric = Color32::from_rgb(57, 90, 80);
        t.stack_dielectric_weave = Color32::from_rgb(78, 113, 99);
        t.icon_ink = Color32::from_rgb(0x1f, 0x20, 0x21);
        t.icon_line = Color32::from_rgb(0xdb, 0xe4, 0xee);
        t.icon_face_1 = Color32::from_rgb(0x8d, 0xa3, 0xc3);
        t.icon_face_2 = Color32::from_rgb(0x6d, 0x81, 0xa2);
        t.icon_face_3 = Color32::from_rgb(0x54, 0x67, 0x82);
        t.icon_active_1 = Color32::from_rgb(0x4e, 0xa1, 0xdc);
        t.icon_active_2 = Color32::from_rgb(0x32, 0x87, 0xd1);
        t.icon_active_3 = Color32::from_rgb(0x29, 0x76, 0xb8);
        t.with_home(true).with_dialogs(true)
    }

    /// Derive the paged window colours from the palette. Dark dialogs use the panel and header directly.
    /// Light dialogs use intermediate bands on a white body.
    /// Selection uses the same accent pair as menus and the ribbon tab.
    pub const fn with_dialogs(mut self, dark: bool) -> Self {
        self.dialog_body = if dark { self.panel } else { self.field };
        self.dialog_footer = if dark { self.panel_header } else { mix(self.panel, self.panel_header, 0.43) };
        self.dialog_rule = if dark { self.app_bar_tab } else { mix(self.panel_header, self.border, 0.2) };
        self.selected_bg = self.accent_soft;
        self.form_primary = self.ribbon_tab_text;
        self.form_dim = self.file_dim;
        self
    }

    /// Derive the Home page colours from the palette, as SolidCraft does for theme files that
    /// leave them out: the page uses the panel and border colours, the cards lift off the page,
    /// and the rail is the accent deepened toward the palette's darkest colour. The hover moves
    /// back toward the accent in dark and deeper in light. The primary tile uses the ribbon tab's
    /// accent pair.
    pub const fn with_home(mut self, dark: bool) -> Self {
        self.file_background = self.panel;
        self.file_surface = if dark { self.panel_header } else { self.field };
        self.file_border = self.border;
        // Captions sit on cards and tinted tiles, so they lean further toward the text than `text_dim`.
        self.file_dim = mix(self.text_dim, self.text, 0.35);
        self.file_rail = if dark { mix(self.accent, self.app_bar, 0.62) } else { mix(self.accent, self.text, 0.15) };
        // The light rail is already near the accent, so its hover deepens instead of brightening.
        self.file_rail_hover = if dark { mix(self.file_rail, self.accent, 0.14) } else { mix(self.file_rail, self.text, 0.2) };
        self.file_rail_ink = if dark { self.text } else { self.panel };
        self.file_primary = self.accent_soft;
        self.file_primary_ink = self.ribbon_tab_text;
        self.file_primary_border = self.accent;
        // Badges share the rail's accent pair, which keeps small text readable on solid accent.
        self.badge = self.file_rail;
        self.badge_ink = self.file_rail_ink;
        self
    }

    /// The current palette on this thread: a shared theme's, when one is applied for the
    /// current base, otherwise PCBcraft's own Dark or Light.
    pub fn get() -> Self {
        let dark = is_dark();
        match THEMED.get() {
            Some((base, tokens)) if base == dark => tokens,
            _ if dark => Self::dark(),
            _ => Self::light(),
        }
    }

    /// The palette for content drawn directly on the app bar: [`Self::app_bar_ink`]'s text, dim
    /// text, accent and icon-button hover in place of the body ones when the theme gives its bar
    /// its own inks; otherwise `self` unchanged. Sizes and every other colour stay the same.
    pub fn on_app_bar(mut self) -> Self {
        if let Some(ink) = self.app_bar_ink {
            self.text = ink.text;
            self.text_dim = ink.text_dim;
            self.accent = ink.accent;
            self.hover = ink.hover_button;
        }
        self
    }

    /// Keep the active tab underline visible against its fill across app bar palettes.
    pub(crate) fn tab_indicator(&self) -> Color32 {
        legible_on(self.accent, &[self.app_bar_tab], 3.0)
    }

    /// The palette for a widget drawn in `ui`: [`Self::on_app_bar`] inside the app bar's own
    /// `Ui` tree ([`crate::shell::in_app_bar`]), else [`Self::get`]. Menus, dropdown lists and
    /// tooltips opened from the bar are separate root `Ui`s, so they get the body palette.
    pub fn for_ui(ui: &egui::Ui) -> Self {
        let t = Self::get();
        if crate::shell::in_app_bar(ui) { t.on_app_bar() } else { t }
    }

    /// PCBcraft's own Dark or Light palette for the current base, whatever theme file is applied.
    /// The schematic canvas draws with it, so field text, wires, highlights and selection keep
    /// colours chosen for that canvas rather than a theme's interface text and accent.
    pub fn plain() -> Self {
        if is_dark() {
            // Keep the original drawing selection colour independent of the UI accent.
            Self { accent: Color32::from_rgb(58, 136, 238), ..Self::dark() }
        } else {
            Self::light()
        }
    }

    /// The palette the schematic and symbol drawings use: [`Self::plain`] under PCBcraft's own
    /// themes. Under a shared theme it takes that theme's drawing colours (canvas, paper, symbol
    /// body and inks, see [`Self::themed`]) and an accent, text and error ink that read on its
    /// canvas and paper, while material and icon colours stay plain. The board canvas draws
    /// with [`crate::canvas_scheme`] instead.
    pub fn drawing() -> Self {
        let dark = is_dark();
        match DRAWING.get() {
            Some((base, tokens)) if base == dark => tokens,
            _ => Self::plain(),
        }
    }

    /// [`Self::drawing`] for a theme whose palette is `themed`, on the base `dark`.
    fn drawing_palette(dark: bool, themed: &Tokens) -> Self {
        let mut d = if dark { Self::dark() } else { Self::light() };
        d.canvas = themed.canvas;
        d.backdrop = themed.backdrop;
        d.canvas_ink = themed.canvas_ink;
        d.canvas_grid = themed.canvas_grid;
        d.symbol_body = themed.symbol_body;
        d.schematic_paper = themed.schematic_paper;
        d.schematic_wire = themed.schematic_wire;
        d.schematic_no_connect = themed.schematic_no_connect;
        d.schematic_highlight = themed.schematic_highlight;
        d.schematic_unresolved = themed.schematic_unresolved;
        d.catalog_symbol = themed.catalog_symbol;
        let surfaces = [themed.canvas, themed.schematic_paper];
        // Selected symbol artwork draws in the accent over the body fill as well.
        d.accent = legible_on(themed.accent, &[themed.canvas, themed.schematic_paper, themed.symbol_body], 3.0);
        // Body text reads at 4.5:1 on the shaded paper and at least 3:1 on the sheet's canvas.
        d.text = legible_on(themed.text, &[themed.schematic_paper], 4.5);
        if solidcraft_theme::contrast_ratio(d.text, themed.canvas) < 3.0 {
            d.text = legible_on(d.text, &surfaces, 3.0);
        }
        // Symbol selection outlines and the origin cross draw in it over the body fill too.
        d.text_dim = legible_on(themed.text_dim, &[themed.canvas, themed.schematic_paper, themed.symbol_body], 3.0);
        d.error = legible_on(themed.error, &surfaces, 3.0);
        d
    }

    /// PCBcraft's palette for `dark` with a shared theme's interface colours: panels, text,
    /// accents, fields, the Home page, paged windows and the workspace backdrop take the theme's
    /// tokens, as do the schematic and symbol drawing colours ([`Self::with_themed_drawing`]).
    /// The board canvas keeps its own [`crate::canvas_scheme`], and stackup materials keep their
    /// PCBcraft colours. The app bar takes its colour and inks as `app_bar_inks` describes.
    pub fn themed(dark: bool, theme: &solidcraft_theme::Tokens) -> Self {
        let mut t = if dark { Self::dark() } else { Self::light() };
        t.panel = theme.panel;
        t.panel_header = theme.panel_header;
        t.border = theme.border;
        t.text = theme.text;
        t.text_dim = theme.text_dim;
        t.accent = theme.accent;
        t.accent_soft = theme.accent_soft;
        t.hover = theme.hover;
        t.field = theme.field;
        t.error = theme.error;
        (t.app_bar, t.app_bar_ink) = app_bar_inks(theme);
        t.app_bar_tab = mix(t.app_bar, theme.border, 0.5);
        t.ribbon_tab_text = theme.form_primary;
        t.file_background = theme.file_background;
        t.file_surface = theme.file_surface;
        t.file_border = theme.file_border;
        t.file_dim = theme.file_dim;
        t.file_rail = theme.file_rail;
        t.file_rail_ink = theme.file_rail_ink;
        t.file_rail_hover = theme.file_rail_hover;
        t.file_primary = theme.file_primary;
        t.file_primary_ink = theme.file_primary_ink;
        t.file_primary_border = theme.file_primary_border;
        t.badge = theme.file_rail;
        t.badge_ink = theme.file_rail_ink;
        t.dialog_body = theme.dialog_body;
        t.dialog_footer = theme.dialog_footer;
        t.dialog_rule = theme.dialog_rule;
        t.selected_bg = theme.selected_bg;
        t.form_primary = theme.form_primary;
        t.form_dim = theme.form_dim;
        t.backdrop = mix(theme.viewport_top, theme.viewport_bottom, 0.5);
        t.with_themed_drawing(dark, theme)
    }

    /// The theme file's icon palette, as the shared icon renderer draws with it, applied to
    /// PCBcraft's own icon roles: `ink`, `line` and `passive-1..3` by role name, and the active
    /// ramp from the palette's base (`solid`) ramp, else its `active-1..3` roles. A role the
    /// palette leaves unset keeps PCBcraft's colour, as does a theme without an icon palette.
    fn with_icon_palette(mut self, palette: Option<&solidcraft_ui_kit::icons::Palette>) -> Self {
        let Some(palette) = palette else { return self };
        let names = solidcraft_ui_kit::icons::installed().data().role_names;
        let role = |name: &str| {
            let index = names.iter().position(|n| *n == name)?;
            palette.roles.get(index).copied().flatten().map(|[r, g, b]| Color32::from_rgb(r, g, b))
        };
        let set = |slot: &mut Color32, color: Option<Color32>| {
            if let Some(color) = color {
                *slot = color;
            }
        };
        set(&mut self.icon_ink, role("ink"));
        set(&mut self.icon_line, role("line"));
        set(&mut self.icon_face_1, role("passive-1"));
        set(&mut self.icon_face_2, role("passive-2"));
        set(&mut self.icon_face_3, role("passive-3"));
        let ramp = palette.accents[0].map(|ramp| ramp.map(|[r, g, b]| Color32::from_rgb(r, g, b)));
        set(&mut self.icon_active_1, ramp.map(|r| r[0]).or_else(|| role("active-1")));
        set(&mut self.icon_active_2, ramp.map(|r| r[1]).or_else(|| role("active-2")));
        set(&mut self.icon_active_3, ramp.map(|r| r[2]).or_else(|| role("active-3")));
        self
    }

    /// The schematic and symbol drawing colours for a shared theme on the base `dark`. The canvas
    /// is the theme's opaque sheet paper for that base (`paper_white` or `paper_dark`, as
    /// SolidCraft's sheet that follows the theme), and the backdrop around it the theme's
    /// viewport, moved until the two stand apart ([`crate::paper::stage_and_paper`]). The
    /// optional shaded paper is the theme's field colour. Symbol and frame ink is the sheet's own
    /// ink; the other inks keep the meaning of PCBcraft's own (green wires, blue no-connects, a
    /// warm highlight) through the theme colour with that role. Each ink is mixed toward black or
    /// white until it reads at 3:1 on the canvas, the paper and, for symbol ink, the body fill;
    /// when no mix reaches that on every surface, plain black or white, whichever reads better,
    /// is used ([`legible_on`]). The symbol body is the paper tinted toward the warning colour,
    /// more strongly when it sits too close to the canvas or paper by RGB distance; it has no
    /// contrast check.
    fn with_themed_drawing(mut self, dark: bool, theme: &solidcraft_theme::Tokens) -> Self {
        let (sheet, sheet_ink) = if dark { (theme.paper_dark, theme.paper_dark_ink) } else { (theme.paper_white, theme.paper_ink) };
        let (stage, canvas) = crate::paper::stage_and_paper(sheet, self.backdrop);
        self.backdrop = stage;
        // The optional shaded paper is the theme's field colour, nudged off the canvas when the
        // two are the same.
        let mut paper = theme.field;
        if paper == canvas {
            let [lighter, darker] = [Color32::WHITE, Color32::BLACK].map(|toward| mix(canvas, toward, 0.1));
            paper = if color_distance(lighter, canvas) >= color_distance(darker, canvas) { lighter } else { darker };
        }
        let mut body = mix(paper, theme.warning, 0.2);
        if color_distance(body, canvas) < 40.0 || color_distance(body, paper) < 40.0 {
            body = mix(paper, theme.warning, 0.35);
        }
        let surfaces = [canvas, paper];
        self.canvas = canvas;
        self.schematic_paper = paper;
        self.symbol_body = body;
        self.canvas_ink = legible_on(sheet_ink, &[canvas, paper, body], 3.0);
        self.canvas_grid = legible_on(theme.grid_major, &[canvas], 1.6);
        self.schematic_wire = legible_on(theme.axis_y, &surfaces, 3.0);
        self.schematic_no_connect = legible_on(theme.axis_z, &surfaces, 3.0);
        // A highlight is a mark, not text: 3:1.
        self.schematic_highlight = legible_on(theme.warning, &surfaces, 3.0);
        // Unresolved references are drawn on the canvas (Uniform) or the paper (Shaded).
        self.schematic_unresolved = legible_on(theme.error, &surfaces, 3.0);
        self.catalog_symbol = legible_on(theme.accent, &[theme.field, theme.panel], 3.0);
        self
    }
}

/// Straight-line distance of two colours in 8-bit RGB.
fn color_distance(a: Color32, b: Color32) -> f32 {
    [(a.r(), b.r()), (a.g(), b.g()), (a.b(), b.b())].iter().map(|(x, y)| (f32::from(*x) - f32::from(*y)).powi(2)).sum::<f32>().sqrt()
}

/// `color` where it reads at `ratio`:1 on every one of `surfaces`; otherwise the least mix of it
/// toward black, then toward white, in 5% steps that does; otherwise whichever of black and white
/// reads best on the worst surface.
fn legible_on(color: Color32, surfaces: &[Color32], ratio: f64) -> Color32 {
    let reads = |c: Color32| surfaces.iter().all(|s| solidcraft_theme::contrast_ratio(c, *s) >= ratio);
    let worst = |c: Color32| surfaces.iter().map(|s| solidcraft_theme::contrast_ratio(c, *s)).fold(f64::INFINITY, f64::min);
    let mut best = None;
    for toward in [Color32::BLACK, Color32::WHITE] {
        if let Some(step) = (0..=20).find(|step| reads(color.lerp_to_gamma(toward, *step as f32 * 0.05))) {
            best = match best {
                Some((s, _)) if s <= step => best,
                _ => Some((step, color.lerp_to_gamma(toward, step as f32 * 0.05))),
            };
        }
    }
    best.map_or_else(|| if worst(Color32::BLACK) >= worst(Color32::WHITE) { Color32::BLACK } else { Color32::WHITE }, |(_, c)| c)
}

/// A shared theme's app bar fill and, when it needs them, its own inks:
/// - body text reads on the theme's bar (4.5:1): that bar with the body inks (`None`), as before;
/// - else the theme's `app_bar_text` reads on it: that bar with [`AppBarInk`] built from the
///   theme's `app_bar_*` tokens, as SolidCraft draws its bar (SolidCraft 95, Gruvbox Light);
/// - else the panel header with the body inks.
///
/// Dim text is the bar ink a quarter of the way to the bar while it still reads at 4.5:1, and
/// the accent keeps the theme's when it reads at 3:1 on the bar, else the bar ink. Separators
/// use SolidCraft's app bar divider mix.
fn app_bar_inks(theme: &solidcraft_theme::Tokens) -> (Color32, Option<AppBarInk>) {
    let bar = theme.app_bar;
    let reads = |ink: Color32, ratio: f64| solidcraft_theme::contrast_ratio(ink, bar) >= ratio;
    if reads(theme.text, 4.5) {
        return (bar, None);
    }
    if !reads(theme.app_bar_text, 4.5) {
        return (theme.panel_header, None);
    }
    let text = theme.app_bar_text;
    let soft = mix(text, bar, 0.25);
    let ink = AppBarInk {
        text,
        text_dim: if reads(soft, 4.5) { soft } else { text },
        accent: if reads(theme.accent, 3.0) { theme.accent } else { text },
        hover: theme.app_bar_hover,
        hover_button: theme.app_bar_hover_button,
        hover_strong: theme.app_bar_hover_strong,
        separator: mix(bar, theme.app_bar_separator, 0.4),
    };
    (bar, Some(ink))
}

/// Move `from` the fraction `k` of the way to `to`, channel by channel in gamma space, like
/// `Color32::lerp_to_gamma`, but usable while building the constant palettes.
const fn mix(from: Color32, to: Color32, k: f32) -> Color32 {
    const fn channel(a: u8, b: u8, k: f32) -> u8 {
        let value = a as f32 + (b as f32 - a as f32) * k;
        (value + 0.5) as u8
    }
    Color32::from_rgb(channel(from.r(), to.r(), k), channel(from.g(), to.g(), k), channel(from.b(), to.b(), k))
}

/// The ink egui draws selected labels and the selection outline in: the accent where it reads at
/// 3:1 on the soft accent fill behind a selected label, else the accent moved the fewest steps
/// toward the body text, black or white until it does, as some themes' accent and soft accent
/// are too close (Gruvbox Dark) or their body text is too (CGA's white on magenta).
fn selection_ink(t: Tokens) -> Color32 {
    let reads = |c: Color32| solidcraft_theme::contrast_ratio(c, t.accent_soft) >= 3.0;
    (0..=10)
        .flat_map(|step| [t.text, Color32::BLACK, Color32::WHITE].map(|toward| mix(t.accent, toward, step as f32 * 0.1)))
        .find(|c| reads(*c))
        .unwrap_or_else(|| if solidcraft_theme::contrast_ratio(Color32::BLACK, t.accent_soft) >= 4.5 { Color32::BLACK } else { Color32::WHITE })
}

/// The ink for text in a selected table row. The shared table fills a selected row with the
/// theme's `selected_bg`; `preferred` is kept where it reads there (4.5:1), otherwise the theme's
/// selected or form ink is used, as in SolidCraft 95 where the selection is navy and body text
/// is black. Unselected rows keep `preferred`.
pub fn row_ink(selected: bool, preferred: Color32) -> Color32 {
    if !selected {
        return preferred;
    }
    let theme = solidcraft_theme::Tokens::get();
    solidcraft_ui_kit::ink_on(&theme, theme.selected_bg, preferred, 4.5)
}

/// Draw the labels added to `ui` in [`row_ink`] when their row is selected, plain and strong
/// text alike.
pub fn selected_row_text(ui: &mut egui::Ui, selected: bool) {
    if selected {
        selected_row_visuals(ui.visuals_mut());
    }
}

/// Recolour `visuals`' body text and its strong text, which egui draws in the active widget
/// colour rather than the override, with [`row_ink`] for a selected row.
fn selected_row_visuals(visuals: &mut egui::Visuals) {
    let text = visuals.override_text_color.unwrap_or_else(|| visuals.text_color());
    let strong = visuals.strong_text_color();
    visuals.override_text_color = Some(row_ink(true, text));
    visuals.widgets.active.fg_stroke.color = row_ink(true, strong);
}

pub fn is_dark() -> bool {
    DARK.get()
}

/// Apply shared surfaces and control corners consistently across resting and interactive states.
fn visuals(t: Tokens, dark: bool) -> egui::Visuals {
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = t.panel;
    v.window_fill = t.panel;
    v.window_stroke = Stroke::new(1.0, t.border);
    v.extreme_bg_color = t.field;
    v.faint_bg_color = t.panel_header;
    v.override_text_color = Some(t.text);
    v.error_fg_color = t.error;
    v.widgets.inactive.weak_bg_fill = t.panel_header;
    v.widgets.inactive.bg_fill = t.panel_header;
    v.widgets.active.weak_bg_fill = t.accent_soft;
    v.selection.bg_fill = t.accent_soft;
    v.selection.stroke = Stroke::new(1.0, selection_ink(t));
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, t.text);
    v.widgets.hovered.weak_bg_fill = t.hover;
    v.widgets.hovered.bg_fill = t.hover;
    v.widgets.open.weak_bg_fill = t.panel_header;
    v.window_corner_radius = CornerRadius::same(t.radius_md);
    v.menu_corner_radius = CornerRadius::same(t.radius_md);
    for widget in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.active, &mut v.widgets.open, &mut v.widgets.hovered] {
        widget.corner_radius = CornerRadius::same(t.control_radius);
    }
    v
}

/// Install the shared built-in themes, once per process. Call it before preferences are read, so
/// a saved theme ID can be found; later calls do nothing. The icon set is installed first: the
/// toolkit checks each built-in theme's icon palette against it on the first read and keeps that
/// result for the process, so reading the themes before the icons would leave none built in.
pub fn install_themes() {
    crate::ribbon_icons::install();
    solidcraft_look::themes::install();
}

/// Use the same dark surfaces in shared controls, Home and the theme preview.
pub(crate) fn shared_dark() -> solidcraft_theme::Tokens {
    let t = Tokens::dark();
    let mut shared = solidcraft_theme::Tokens {
        app_bar: t.app_bar,
        app_bar_text: t.text,
        app_bar_separator: t.border,
        app_bar_tab_active: t.app_bar_tab,
        toolbar: t.panel,
        control_fill: t.field,
        panel: t.panel,
        panel_header: t.panel_header,
        field: t.field,
        hover: t.hover,
        border: t.border,
        text: t.text,
        text_dim: t.text_dim,
        dialog_body: t.dialog_body,
        dialog_footer: t.dialog_footer,
        dialog_rule: t.dialog_rule,
        dialog_bg: t.panel_header,
        dialog_border: t.border,
        form_ink: t.text,
        form_dim: t.form_dim,
        file_background: t.file_background,
        file_surface: t.file_surface,
        file_border: t.file_border,
        file_dim: t.file_dim,
        ..solidcraft_theme::Tokens::dark()
    }
    .with_accent(t.accent, true);
    shared.accent_soft = t.accent_soft;
    shared.selected_bg = t.selected_bg;
    shared.selected_ink = t.ribbon_tab_text;
    shared.file_rail = t.file_rail;
    shared.file_rail_hover = t.file_rail_hover;
    shared.file_rail_ink = t.file_rail_ink;
    shared.file_primary = t.file_primary;
    shared.file_primary_ink = t.file_primary_ink;
    shared.file_primary_border = t.file_primary_border;
    shared
}

/// Switch to the dark or light palette and style the widgets to match. Call it when the choice
/// changes, not every frame: it asks for a repaint.
pub fn apply(ctx: &egui::Context, dark: bool) {
    apply_theme(ctx, dark, None);
}

/// Switch to `theme`'s palette, or to PCBcraft's own Dark or Light (`None`), and style the widgets
/// to match. `dark` is the base: the theme file's own when there is one. The shared toolkit's
/// controls take the theme's resolved tokens, and PCBcraft's chrome takes [`Tokens::themed`].
/// The theme's icon palette, if it has one, recolours both the shared toolkit's icons and
/// PCBcraft's own ribbon icons. Call it when the choice changes, not every frame: it asks for a repaint.
pub fn apply_theme(ctx: &egui::Context, dark: bool, theme: Option<&ThemeFile>) {
    let resolved = theme.map(theme_files::resolve);
    let icons = theme.and_then(|theme| theme_files::resolve_icon_palette(theme, &Default::default()));
    DARK.set(dark);
    solidcraft_theme::set_dark(dark);
    let shared = resolved.or_else(|| dark.then(shared_dark));
    solidcraft_theme::set_custom(shared.map(|tokens| solidcraft_theme::Custom { dark, tokens }));
    // The shared renderer's icons and PCBcraft's own ribbon icons take the same palette.
    solidcraft_ui_kit::icons::set_theme_palette(icons.map(|palette| (dark, palette)));
    let themed = resolved.map(|tokens| Tokens::themed(dark, &tokens).with_icon_palette(icons.as_ref()));
    THEMED.set(themed.map(|tokens| (dark, tokens)));
    DRAWING.set(themed.map(|tokens| (dark, Tokens::drawing_palette(dark, &tokens))));
    let t = Tokens::get();
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.set_visuals(visuals(t, dark));
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(t.space_6, t.space_4);
        s.spacing.button_padding = egui::vec2(t.space_6, t.space_3);
    });
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance of an opaque colour.
    fn luminance(c: Color32) -> f32 {
        let channel = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_stays_readable_in_both_palettes() {
        for t in [Tokens::dark(), Tokens::light()] {
            for surface in [t.panel, t.panel_header, t.field, t.app_bar, t.app_bar_tab] {
                assert!(contrast(t.text, surface) >= 4.5);
            }
            assert!(contrast(t.tab_indicator(), t.app_bar_tab) >= 3.0);
            assert!(contrast(t.text, t.accent_soft) >= 4.5);
            assert!(contrast(t.ribbon_tab_text, t.accent_soft) >= 4.5);
            assert!(contrast(t.text_dim, t.panel) >= 4.5);
            assert!(contrast(t.canvas_ink, t.canvas) >= 3.0);
            assert!(contrast(t.schematic_highlight, t.canvas) >= 4.5);
            // The same schematic ink reads on the paper and on the canvas around it.
            for surface in [t.canvas, t.schematic_paper] {
                assert!(contrast(t.canvas_ink, surface) >= 3.0);
                assert!(contrast(t.schematic_highlight, surface) >= 4.5);
            }
            // Frame labels and unresolved references stay readable on the paper.
            assert!(contrast(t.text_dim, t.schematic_paper) >= 4.5);
            assert!(contrast(SCHEMATIC_UNRESOLVED, t.schematic_paper) >= 3.0);
            assert_ne!(t.schematic_paper, t.canvas, "optional shaded paper stays distinct");
            // Symbol ink reads on a body fill, and the body is visibly distinct from its surroundings.
            assert!(contrast(t.canvas_ink, t.symbol_body) >= 3.0, "ink on the symbol body");
            // A pale body may be as light as the paper, so distinctness is a colour distance.
            for surface in [t.canvas, t.schematic_paper] {
                let distance = [(t.symbol_body.r(), surface.r()), (t.symbol_body.g(), surface.g()), (t.symbol_body.b(), surface.b())]
                    .iter()
                    .map(|(a, b)| (f32::from(*a) - f32::from(*b)).powi(2))
                    .sum::<f32>()
                    .sqrt();
                assert!(distance >= 40.0, "symbol body {:?} too close to {surface:?}", t.symbol_body);
            }
            assert!(contrast(t.error, t.panel) >= 4.5);
        }
    }

    #[test]
    fn home_page_text_stays_readable_in_both_palettes() {
        for t in [Tokens::dark(), Tokens::light()] {
            for (ink, surface) in [
                (t.file_rail_ink, t.file_rail),
                (t.badge_ink, t.badge),
                (t.file_rail_ink, t.file_rail_hover),
                (t.file_primary_ink, t.file_primary),
                (t.text, t.file_surface),
                (t.text, t.file_background),
                (t.file_dim, t.file_surface),
                (t.file_dim, t.file_background),
                (t.file_dim, t.file_primary),
                (t.text, t.hover),
                (t.text, t.dialog_body),
                (t.text, t.dialog_footer),
                (t.form_dim, t.dialog_body),
                (t.form_dim, t.dialog_footer),
                (t.form_primary, t.selected_bg),
                (t.text, t.field),
            ] {
                assert!(contrast(ink, surface) >= 4.5, "{ink:?} on {surface:?}");
            }
        }
    }

    /// Every built-in theme takes over the interface colours and the schematic and symbol
    /// drawing colours, and keeps PCBcraft's material and icon colours for its base. Its
    /// text reads on the chrome, and the drawing inks read on the canvas, the paper and the
    /// symbol body.
    #[test]
    fn built_in_themes_theme_the_chrome_and_the_drawing() {
        install_themes();
        let themes = theme_files::builtin();
        assert!(themes.len() >= 20, "the toolkit's built-in themes are installed");
        for theme in themes {
            let dark = theme.base.is_dark();
            let resolved = theme_files::resolve(theme);
            let t = Tokens::themed(dark, &resolved);
            let base = if dark { Tokens::dark() } else { Tokens::light() };
            let kept = |t: &Tokens| [t.stack_copper, t.stack_dielectric, t.icon_ink, t.icon_line];
            assert_eq!(kept(&t), kept(&base), "{}", theme.id);
            let id = theme.id.as_str();
            let sheet = if dark { resolved.paper_dark } else { resolved.paper_white };
            let viewport = mix(resolved.viewport_top, resolved.viewport_bottom, 0.5);
            assert_eq!(
                (t.backdrop, t.canvas),
                crate::paper::stage_and_paper(sheet, viewport),
                "{id}: the drawing canvas is the theme's opaque sheet on its viewport"
            );
            assert_ne!(t.canvas, t.backdrop, "{id}: the sheet stands off the backdrop");
            assert!(contrast(t.canvas_ink, t.canvas) >= 3.0, "{id}: sheet ink on the sheet");
            assert_ne!(t.schematic_paper, t.canvas, "{id}: shaded paper stays distinct");
            for surface in [t.panel, t.panel_header, t.field, t.dialog_body] {
                assert!(contrast(t.text, surface) >= 3.0, "{id}: text {:?} on {surface:?}", t.text);
            }
            for surface in [t.canvas, t.schematic_paper] {
                for (ink, name) in
                    [(t.canvas_ink, "ink"), (t.schematic_wire, "wire"), (t.schematic_no_connect, "no-connect"), (t.schematic_highlight, "highlight")]
                {
                    assert!(contrast(ink, surface) >= 3.0, "{id}: {name} {ink:?} on {surface:?}");
                }
            }
            assert!(contrast(t.canvas_ink, t.symbol_body) >= 3.0, "{id}: ink on the symbol body");
            for surface in [t.canvas, t.schematic_paper] {
                assert!(contrast(t.schematic_unresolved, surface) >= 3.0, "{id}: unresolved reference on {surface:?}");
            }
            for surface in [t.canvas, t.schematic_paper] {
                let distance = [(t.symbol_body.r(), surface.r()), (t.symbol_body.g(), surface.g()), (t.symbol_body.b(), surface.b())]
                    .iter()
                    .map(|(a, b)| (f32::from(*a) - f32::from(*b)).powi(2))
                    .sum::<f32>()
                    .sqrt();
                assert!(distance >= 40.0, "{id}: symbol body {:?} too close to {surface:?}", t.symbol_body);
            }
            // The app bar's contents draw in its own ink, the body text unless the theme gives one.
            let bar = t.on_app_bar();
            assert!(contrast(bar.text, t.app_bar) >= 3.0, "{}: app bar text {:?} on {:?}", theme.id, bar.text, t.app_bar);
            if t.app_bar_ink.is_none() {
                assert_eq!(bar, t, "{}: a bar without its own ink draws in the body palette", theme.id);
            }
        }
    }

    /// SolidCraft 95's schematic and symbol drawings sit on its white sheet paper over the teal
    /// backdrop, which already stands apart from the paper and so keeps its colour.
    #[test]
    fn solidcraft_95_draws_on_an_opaque_sheet_over_its_teal() {
        install_themes();
        let sc95 = theme_files::find("solidcraft-95", &[]).expect("SolidCraft 95 is built in");
        let resolved = theme_files::resolve(sc95);
        let t = Tokens::themed(sc95.base.is_dark(), &resolved);
        assert_eq!(t.canvas, resolved.paper_white, "the opaque sheet");
        assert_eq!(t.backdrop, mix(resolved.viewport_top, resolved.viewport_bottom, 0.5), "the teal around it");
        assert_ne!(t.canvas, t.backdrop);
    }

    /// SolidCraft 95's black body text does not read on its navy bar, so the bar keeps the navy
    /// and its contents take the theme's white app bar ink and translucent hovers, as SolidCraft
    /// draws them; the body palette that menus and popups opened from the bar use is unchanged.
    /// A theme whose app bar text does not read either keeps the panel header and body inks, and
    /// one whose body text reads on its bar keeps that bar and the body inks, as before.
    #[test]
    fn app_bar_takes_the_themes_own_ink_only_where_body_text_does_not_read() {
        install_themes();
        let sc95 = theme_files::find("solidcraft-95", &[]).expect("SolidCraft 95 is built in");
        let resolved = theme_files::resolve(sc95);
        let t = Tokens::themed(sc95.base.is_dark(), &resolved);
        assert_eq!(t.app_bar, Color32::from_rgb(0x00, 0x00, 0x80), "the navy bar");
        let ink = t.app_bar_ink.expect("SolidCraft 95's bar has its own ink");
        assert_eq!(ink.text, Color32::WHITE);
        let hovers = (resolved.app_bar_hover, resolved.app_bar_hover_button, resolved.app_bar_hover_strong);
        assert_eq!((ink.hover, ink.hover_button, ink.hover_strong), hovers);
        let bar = t.on_app_bar();
        assert_eq!((bar.text, bar.hover), (Color32::WHITE, ink.hover_button));
        assert!(contrast(bar.text_dim, t.app_bar) >= 4.5, "dim bar text reads");
        assert!(contrast(bar.accent, t.app_bar) >= 3.0, "the unsaved and ready dots show");
        for fill in [ink.hover, ink.hover_button, ink.hover_strong] {
            assert!(contrast(ink.text, t.app_bar.blend(fill)) >= 4.5, "bar text on hover {fill:?}");
        }
        assert_eq!((t.text, t.hover, t.accent), (resolved.text, resolved.hover, resolved.accent), "body palette unchanged");

        let mut unreadable = resolved;
        unreadable.app_bar_text = unreadable.text;
        let t = Tokens::themed(false, &unreadable);
        assert_eq!((t.app_bar, t.app_bar_ink), (unreadable.panel_header, None), "fallback to the panel header");
        assert_eq!(t.on_app_bar(), t);

        let nord = theme_files::find("nord", &[]).expect("Nord is built in");
        let resolved = theme_files::resolve(nord);
        let t = Tokens::themed(nord.base.is_dark(), &resolved);
        assert_eq!((t.app_bar, t.app_bar_ink), (resolved.app_bar, None), "body text reads on Nord's bar");
    }

    /// Applying a theme file gives both PCBcraft's chrome and the shared toolkit its colours;
    /// applying none returns both to the plain palette.
    #[test]
    fn apply_theme_sets_the_chrome_and_the_shared_controls() {
        install_themes();
        let ctx = egui::Context::default();
        let nord = theme_files::find("nord", &[]).expect("Nord is built in");
        let resolved = theme_files::resolve(nord);
        apply_theme(&ctx, nord.base.is_dark(), Some(nord));
        assert_eq!(Tokens::get().panel, resolved.panel);
        assert_eq!(solidcraft_theme::Tokens::get().panel, resolved.panel);
        assert_eq!(ctx.global_style().visuals.panel_fill, resolved.panel);
        assert_eq!(Tokens::plain().canvas, Tokens::dark().canvas);
        assert_eq!(row_ink(false, Color32::BLACK), Color32::BLACK, "an unselected row keeps its ink");
        assert_ne!(Tokens::get().panel, Tokens::plain().panel);
        apply(&ctx, true);
        assert_eq!(Tokens::get(), Tokens::dark());
        let shared = solidcraft_theme::Tokens::get();
        let t = Tokens::get();
        assert_eq!((shared.panel, shared.accent, shared.selected_bg), (t.panel, t.accent, t.selected_bg));
        assert_eq!((shared.toolbar, shared.control_fill), (t.panel, t.field));
        assert_eq!((shared.file_rail, shared.file_primary_border), (t.file_rail, t.file_primary_border));
        assert_eq!(shared.file_primary_border, shared.accent);
        assert_eq!(shared.file_primary, shared.selected_bg);
        assert_eq!(Tokens::drawing().accent, Color32::from_rgb(58, 136, 238));
        assert_ne!(Tokens::drawing().accent, t.accent);
        apply(&ctx, false);
        assert_eq!(solidcraft_theme::custom(), None);
    }

    /// Under every theme the drawing palette's accent, text and error inks read on its canvas
    /// and paper (body text at 4.5:1 on the paper, 3:1 around it), the accent also on the symbol body, and without a theme it is the plain palette.
    #[test]
    fn the_drawing_palette_reads_on_the_themed_canvas() {
        install_themes();
        let ctx = egui::Context::default();
        for theme in theme_files::builtin() {
            let dark = theme.base.is_dark();
            apply_theme(&ctx, dark, Some(theme));
            let d = Tokens::drawing();
            for (surface, text_ratio) in [(d.canvas, 3.0), (d.schematic_paper, 4.5)] {
                for (ink, ratio, name) in
                    [(d.accent, 3.0, "accent"), (d.text, text_ratio, "text"), (d.text_dim, 3.0, "dim text"), (d.error, 3.0, "error")]
                {
                    assert!(contrast(ink, surface) >= ratio, "{}: {name} {ink:?} on {surface:?}", theme.id);
                }
            }
            assert!(contrast(d.accent, d.symbol_body) >= 3.0, "{}: selected artwork on the symbol body", theme.id);
            assert!(contrast(d.text_dim, d.symbol_body) >= 3.0, "{}: markers on the symbol body", theme.id);
            assert_eq!(d.canvas, Tokens::get().canvas, "{}", theme.id);
        }
        apply(&ctx, false);
        assert_eq!(Tokens::drawing(), Tokens::light());
    }

    /// A mid-grey accent and dim text that read on a white canvas and light paper but not on the
    /// derived symbol body are darkened until selected artwork and markers read on the body too.
    #[test]
    fn the_drawing_accent_and_dim_text_read_on_the_symbol_body() {
        let mut themed = Tokens::light();
        themed.canvas = Color32::WHITE;
        themed.schematic_paper = Color32::from_rgb(0xf0, 0xf0, 0xf0);
        themed.symbol_body = Color32::from_rgb(0xc0, 0xc0, 0xc0);
        themed.accent = Color32::from_rgb(0x80, 0x80, 0x80);
        themed.text_dim = Color32::from_rgb(0x88, 0x88, 0x88);
        assert!(contrast(themed.accent, themed.symbol_body) < 3.0, "the case needs an accent that fails on the body");
        assert!(contrast(themed.text_dim, themed.symbol_body) < 3.0, "and dim text that fails on it");
        let d = Tokens::drawing_palette(false, &themed);
        for surface in [themed.canvas, themed.schematic_paper, themed.symbol_body] {
            assert!(contrast(d.accent, surface) >= 3.0, "accent {:?} on {surface:?}", d.accent);
            assert!(contrast(d.text_dim, surface) >= 3.0, "dim text {:?} on {surface:?}", d.text_dim);
        }
    }

    /// A theme's icon palette reaches the shared icon renderer and PCBcraft's own icon roles,
    /// and PCBcraft's palettes come back without a theme.
    #[test]
    fn icons_take_the_theme_icon_palette() {
        install_themes();
        let ctx = egui::Context::default();
        let amber = theme_files::find("amber-phosphor", &[]).expect("Amber Phosphor is built in");
        apply_theme(&ctx, true, Some(amber));
        assert!(solidcraft_ui_kit::icons::theme_palette(true).is_some());
        let t = Tokens::get();
        assert_eq!(t.icon_line, Color32::from_rgb(0xf3, 0xca, 0x87));
        assert_eq!(t.icon_face_1, Color32::from_rgb(0xd3, 0xbd, 0xa4));
        assert_eq!(t.icon_active_2, Color32::from_rgb(0xfe, 0xc2, 0x5f));
        assert_ne!(t.icon_active_2, Tokens::dark().icon_active_2);
        apply(&ctx, false);
        assert!(solidcraft_ui_kit::icons::theme_palette_state().is_none());
        assert_eq!(Tokens::get().icon_line, Tokens::light().icon_line);
    }

    /// SolidCraft 95 selects rows in navy under black body text; a selected row's text switches
    /// to an ink that reads on the selection, and every built-in theme's selected text reads.
    #[test]
    fn selected_rows_keep_their_text_readable_under_every_theme() {
        install_themes();
        let ctx = egui::Context::default();
        for theme in theme_files::builtin() {
            apply_theme(&ctx, theme.base.is_dark(), Some(theme));
            let t = Tokens::get();
            let fill = solidcraft_theme::Tokens::get().selected_bg;
            for ink in [t.text, t.text_dim] {
                let ink = row_ink(true, ink);
                assert!(contrast(ink, fill) >= 4.5, "{}: {ink:?} on {fill:?}", theme.id);
            }
            // egui's selectable labels draw selected text in the selection stroke colour.
            let selection = ctx.global_style().visuals.selection;
            assert!(
                contrast(selection.stroke.color, selection.bg_fill) >= 3.0,
                "{}: selected label {:?} on {:?}",
                theme.id,
                selection.stroke.color,
                selection.bg_fill
            );
            // A selected row's bold name is drawn in the strong text colour.
            let mut visuals = ctx.global_style().visuals.clone();
            selected_row_visuals(&mut visuals);
            for ink in [visuals.strong_text_color(), visuals.override_text_color.expect("set")] {
                assert!(contrast(ink, fill) >= 4.5, "{}: strong {ink:?} on {fill:?}", theme.id);
            }
        }
        let classic = theme_files::find("solidcraft-95", &[]).expect("SolidCraft 95 is built in");
        apply_theme(&ctx, false, Some(classic));
        assert_ne!(row_ink(true, Tokens::get().text), Tokens::get().text, "black on navy is replaced");
        apply(&ctx, false);
    }

    /// A theme's accent colours the interface only: a selected board drawing and the board
    /// marquee use the canvas scheme's selection colour (the classic scheme's, which is the dark
    /// palette's accent), so selection reads the same against layer colours under any theme.
    #[test]
    fn board_selection_keeps_the_plain_accent_under_a_theme() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let nord = theme_files::find("nord", &[]).expect("Nord is built in");
        apply_theme(&ctx, nord.base.is_dark(), Some(nord));
        let plain = Tokens::plain().accent;
        let themed = Tokens::get().accent;
        assert_ne!(themed, plain, "the test needs a theme with its own accent");
        let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200., 200.))), ..Default::default() };
        let mut out = ctx.run_ui(raw, |ui| {
            let p = ui.painter();
            crate::board::drawing(p, vec![egui::pos2(10., 10.), egui::pos2(90., 10.)], false, None, true, false, Color32::RED);
            crate::selection::board_marquee(p, egui::Rect::from_min_max(egui::pos2(20., 20.), egui::pos2(80., 80.)), false, 1);
        });
        out.textures_delta.clear();
        let colors: Vec<Color32> = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::LineSegment { stroke, .. } => Some(stroke.color),
                egui::Shape::Rect(rect) => Some(rect.stroke.color),
                egui::Shape::Path(path) => match path.stroke.color {
                    egui::epaint::ColorMode::Solid(color) => Some(color),
                    egui::epaint::ColorMode::UV(_) => None,
                },
                _ => None,
            })
            .collect();
        apply(&ctx, true);
        assert!(colors.contains(&plain), "board selection uses the plain accent: {colors:?}");
        assert!(!colors.contains(&themed), "the theme's accent stays off the board: {colors:?}");
    }

    #[test]
    fn apply_sets_the_palette_and_the_widget_style() {
        let ctx = egui::Context::default();
        apply(&ctx, false);
        assert!(!is_dark());
        assert_eq!(ctx.global_style().visuals.panel_fill, Tokens::light().panel);
        apply(&ctx, true);
        assert!(is_dark());
        assert_eq!(ctx.global_style().visuals.panel_fill, Tokens::dark().panel);
    }
}
