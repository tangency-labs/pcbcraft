//! The PCBCraft window, the same on the desktop and in the browser.
//!
//! Every change to the project goes through [`Session::execute`], with commands from the engine's
//! catalog, the same ones MCP runs. Preferences belong to the person, not the project, so they live
//! here and stay out of the command set.

use pcbcraft_chrome::menu::CheckKind;
use std::sync::Arc;

mod adoption_work;
mod annotation_review;
mod app_workspace;
mod arrange_circle;
mod arrangements;
mod assembly_export;
mod assembly_variants;
#[cfg(not(target_arch = "wasm32"))]
mod assistant;
#[cfg(not(target_arch = "wasm32"))]
mod autosave;
mod board_appearance;
mod board_artwork_import;
mod board_canvas;
mod board_clipboard;
mod board_code;
#[cfg(not(target_arch = "wasm32"))]
mod board_compare;
mod board_dimension;
mod board_dimensions;
mod board_drawing;
mod board_drc;
mod board_dxf;
mod board_fanout;
mod board_fills;
mod board_mass;
mod board_measure;
mod board_move;
mod board_nudge;
mod board_outline_corners;
mod board_outline_dimensions;
mod board_outputs;
mod board_panels;
mod board_presets;
mod board_properties;
mod board_reference;
#[cfg(not(target_arch = "wasm32"))]
mod board_reference_check;
mod board_renumber;
mod board_rules;
mod board_select_matching;
mod board_setup;
mod board_statistics;
mod board_straighten;
mod board_test_points;
mod board_tracks;
mod board_update;
mod board_view_presets;
mod board_voltage_drop;
mod board_waivers;
mod board_workspace;
mod board_zones;
#[cfg(any(target_arch = "wasm32", test))]
mod browser_recovery;
mod bus;
mod canvas_camera;
mod canvas_scheme_files;
#[cfg(not(target_arch = "wasm32"))]
mod circuit_flow;
mod clipboard;
mod command_search;
mod comments;
mod component_table;
mod decoupling_ties;
mod definition_graphics;
#[cfg(not(target_arch = "wasm32"))]
mod desktop_update;
#[cfg(not(target_arch = "wasm32"))]
pub mod diagnostics;
mod dialog_report;
#[cfg(not(target_arch = "wasm32"))]
mod easyeda_export_ui;
#[cfg(not(target_arch = "wasm32"))]
mod easyeda_import_ui;
mod editor_layout;
mod editor_view;
mod editor_windows;
mod editor_workspace;
mod erc_waivers;
mod example_projects;
mod external_clipboard;
mod fabrication_check;
mod field_actions;
mod footprint_array;
mod footprint_assignment;
mod hierarchy;
mod home;
mod inline_text;
mod inspection_selection;
mod issue_report;
mod junction_detach;
pub mod keymap;
#[cfg(not(target_arch = "wasm32"))]
mod kicad_import_ui;
mod label_pins;
mod launch_splash;
mod library_editors;
mod library_preview;
mod library_workspace;
#[cfg(not(target_arch = "wasm32"))]
mod live_control;
mod live_editor;
mod manufacturing;
mod matching_group_editor;
#[cfg(not(target_arch = "wasm32"))]
mod menu_entry;
mod model_frame;
#[cfg(not(target_arch = "wasm32"))]
mod model_preview;
#[cfg(not(target_arch = "wasm32"))]
mod native_cache;
mod native_part_properties;
#[cfg(not(target_arch = "wasm32"))]
mod native_picker;
mod native_sources;
#[cfg(not(target_arch = "wasm32"))]
pub use native_sources::git::CacheLease as GitCacheLease;
mod native_viewport;
pub mod nav_mode;
mod net_appearance;
mod net_class_editor;
mod net_highlight;
mod net_inspector;
mod net_join;
mod net_labels;
mod no_connect;
#[cfg(not(target_arch = "wasm32"))]
mod offscreen;
mod output_fields;
mod output_setup;
mod pad_properties;
mod page_references;
mod pair_editor;
mod part_documents;
mod parts_browser;
mod path_edit;
#[cfg(feature = "performance-harness")]
pub mod performance;
#[cfg(any(test, feature = "performance-harness"))]
#[path = "performance/capacity_refusal.rs"]
mod performance_capacity_refusal;
mod placement_filters;
mod power_tree;
mod precision;
mod preferences;
mod project_browser;
mod project_files;
mod project_lifecycle;
#[cfg(not(target_arch = "wasm32"))]
mod project_template;
mod project_thumbnail;
#[cfg(not(target_arch = "wasm32"))]
mod project_versions;
mod properties;
mod rating_rules;
#[cfg(not(target_arch = "wasm32"))]
mod recent_projects;
mod recovery_offer;
mod render_workspace;
mod schematic_pdf_export;
#[cfg(not(target_arch = "wasm32"))]
mod step_export_dialog;
#[cfg(not(target_arch = "wasm32"))]
pub use render_workspace::snapshot as board_snapshot;
#[cfg(not(target_arch = "wasm32"))]
pub use render_workspace::step_export;
mod replace_text;
mod requirement_input;
mod ribbon;
mod rule_diagram;
mod schematic_canvas;
#[cfg(not(target_arch = "wasm32"))]
pub use board_canvas::snapshot as layout_snapshot;
#[cfg(not(target_arch = "wasm32"))]
pub use schematic_canvas::snapshot as sheet_snapshot;
mod selection_filters;
mod sheet_editing;
mod sheet_graphics;
mod sheet_parameters;
mod sheet_split;
mod sheet_text;
mod status_text;
mod theme_import;
#[cfg(not(target_arch = "wasm32"))]
mod ui_automation;
mod unit_swap;
mod unsaved;
mod window_commands;
mod wire_cleanup;
mod workspace_panels;

use editor_view::{EditorView, ViewId, ViewInput, Workspace};
use editor_windows::EditorWindows;
use editor_workspace::EditorViews;
use schematic_canvas::{Click, PartDrag, SymbolAction, Tool};
use window_commands::Panel;

use eframe::Frame;
use egui::{Key, Modifiers, RichText, Ui};
use pcbcraft_chrome::{
    MenuItem, Tokens, grid,
    menu::{self, MenuIcon},
    shell::{self, dim},
    theme, units, workspace,
};
use pcbcraft_engine::selection::Selection;
use pcbcraft_engine::{
    CONNECT_PINS, DELETE_SYMBOL, MIRROR_SYMBOL, MOVE_SYMBOL, PLACE_SYMBOL, ROTATE_SYMBOL, Session, command,
    schematic::{QuarterTurn, SymbolDefinition},
};
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
pub use board_outputs::package::{PackageMode, PackagePublication, publish_package_folder};
#[cfg(not(target_arch = "wasm32"))]
pub use editor_windows::app_icon;
pub use editor_windows::{APP_ID, APP_TITLE, MAIN_WINDOW_MIN_SIZE, desktop_window_chrome};
pub use pcbcraft_chrome::i18n::LanguageChoice;
pub use preferences::{Navigation, Preferences, ScrollAction, ThemeChoice, ZoomAround};
use project_files::SaveFormat;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const BUILD_SHA: Option<&str> = option_env!("PCBCRAFT_BUILD_SHA");
const PREFERENCES_KEY: &str = "pcbcraft.preferences";
#[cfg(not(target_arch = "wasm32"))]
const RECENT_PROJECTS_KEY: &str = "pcbcraft.recent_projects";
#[cfg(not(target_arch = "wasm32"))]
const OPEN_PROJECT_DIRECTORY_KEY: &str = "pcbcraft.open_project_directory";
#[cfg(not(target_arch = "wasm32"))]
const TEMPLATE_DIRECTORY_KEY: &str = "pcbcraft.template_directory";
/// App bar width below which the Help menu gives way, leaving About and Connect AI assistants
/// to the Home page.
const COMPACT_APP_BAR: f32 = 380.0;
/// The least room, in points, left in the status bar for a board status label after a tool's
/// status; with less, the label is left out instead of shrinking to its elision mark.
const STATUS_LABEL_ROOM: f32 = 48.0;
#[cfg(not(target_arch = "wasm32"))]
const ASSISTANT_LAYOUT_KEY: &str = "pcbcraft.assistant.layout";
#[cfg(not(target_arch = "wasm32"))]
const ASSISTANT_SETTINGS_KEY: &str = "pcbcraft.assistant.settings";

pub(crate) const POST_PLACEMENT_SHORTCUT_ACTION: &str = "Remove loops from last route";
/// A browser keeps Ctrl+N and Ctrl+Q for itself, and has no window of ours to quit.
const IN_BROWSER: bool = cfg!(target_arch = "wasm32");

/// Escape a file path for the status bar's fixed UI font: each non-ASCII character becomes a
/// distinct `\u{...}` escape and a literal backslash doubles, so two different paths cannot
/// collapse to the same label and the text still rasterises. Kept local to display.
#[cfg(not(target_arch = "wasm32"))]
fn status_path(path: &str) -> String {
    use std::fmt::Write as _;
    let mut escaped = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            // Double a literal backslash so an ASCII `\u{...}` in the path stays distinct from
            // an encoded non-ASCII character.
            '\\' => escaped.push_str("\\\\"),
            c if c.is_ascii() => escaped.push(c),
            c => {
                let _ = write!(escaped, "\\u{{{:x}}}", c as u32);
            }
        }
    }
    escaped
}

/// The Help rows, in SolidCraft's order. Returns the row picked this frame.
/// Connect AI assistants is desktop only: the browser can't host a local connection.
/// Application Menu Entry shows only when `menu_entry` says PCBcraft runs from an AppImage.
fn help_menu(ui: &mut Ui, menu_entry: bool) -> Option<Help> {
    let mut pick = None;
    if MenuItem::new("About PCBCraft").icon(MenuIcon::Help).show(ui) {
        pick = Some(Help::About);
    }
    if MenuItem::new("Keyboard Shortcuts").icon(MenuIcon::Keyboard).show(ui) {
        pick = Some(Help::Shortcuts);
    }
    if MenuItem::new("Report an Issue…").icon(MenuIcon::Bug).show(ui) {
        pick = Some(Help::Report);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        menu::separator(ui);
        if MenuItem::new("Check for Updates…").named("help:check_updates").show(ui) {
            pick = Some(Help::CheckUpdates);
        }
        if menu_entry && MenuItem::new("Application Menu Entry…").named("help:menu_entry").show(ui) {
            pick = Some(Help::MenuEntry);
        }
        if MenuItem::new("Connect AI assistants…").icon(MenuIcon::Assistant).show(ui) {
            pick = Some(Help::Connect);
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = menu_entry;
    pick
}

/// What the application-wide utilities at the end of an app bar asked for this frame.
#[derive(Default)]
struct Utilities {
    preferences: bool,
    help: Option<Help>,
    #[cfg(not(target_arch = "wasm32"))]
    assistant: bool,
}

/// Include the abbreviated checkout revision in the version shown by nightly packages.
fn display_version() -> String {
    match option_env!("PCBCRAFT_NIGHTLY_REVISION") {
        Some(revision) if !revision.is_empty() => format!("{VERSION} nightly ({revision})"),
        _ => VERSION.to_owned(),
    }
}

/// Draw the same right-side utilities in every workspace. Wide windows show the version and
/// issue-report action, and narrow windows keep the update offer accessible as an icon.
/// `menu_entry` adds the AppImage's Application Menu Entry row to Help.
fn utilities(
    ui: &mut Ui,
    width: f32,
    assistant: Option<(bool, pcbcraft_chrome::assistant::Status)>,
    update: Option<&str>,
    menu_entry: bool,
    preferences_shortcut: &str,
    assistant_shortcut: &str,
) -> Utilities {
    let mut picked = Utilities::default();
    if width >= 950.0 {
        ui.label(shell::dim_in(ui, format!("v{}", display_version())));
        ui.add_space(Tokens::get().space_8);
        if menu::labeled_action(ui, MenuIcon::Bug, "Report a bug").clicked() {
            picked.help = Some(Help::Report);
        }
    }
    if width >= COMPACT_APP_BAR
        && let Some(pick) = menu::help(ui, |ui| help_menu(ui, menu_entry)).flatten()
    {
        picked.help = Some(pick);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(version) = update {
        let tip = format!("PCBcraft {version} is available");
        let response = if width >= 740.0 {
            menu::labeled_action(ui, MenuIcon::Download, "Update available").on_hover_text(tip)
        } else {
            menu::quick_action(ui, MenuIcon::Download, "Update available", "", true).on_hover_text(tip)
        };
        pcbcraft_chrome::automation::publish(ui, &response, "app_bar:updates");
        if response.clicked() {
            picked.help = Some(Help::UpdateAvailable);
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = update;
    picked.preferences = menu::quick_action(ui, MenuIcon::Settings, "Preferences", preferences_shortcut, true).clicked();
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((open, status)) = assistant {
        picked.assistant = pcbcraft_chrome::assistant::toolbar(ui, open, status, assistant_shortcut);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (assistant, assistant_shortcut);
    picked
}

/// A row in the Help menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Help {
    About,
    Shortcuts,
    Report,
    #[cfg(not(target_arch = "wasm32"))]
    CheckUpdates,
    #[cfg(not(target_arch = "wasm32"))]
    UpdateAvailable,
    #[cfg(not(target_arch = "wasm32"))]
    MenuEntry,
    #[cfg(not(target_arch = "wasm32"))]
    Connect,
}

/// The scoped live target `dialog:<kind>:<action>` of a button in a simple app-owned dialog.
/// `kind` is the dialog's `kind` in `editor.inspect`'s `dialog` report, so a target names the
/// dialog it acts on. The dialog publishes it with `controls::named_button`, which keeps the
/// generic `button:<label>` name working beside it. With only `kind` it gives the scope
/// `dialog:<kind>` for a shared form that appends its own `:<action>` names.
macro_rules! dialog_target {
    ($kind:literal) => {
        concat!("dialog:", $kind)
    };
    ($kind:literal, $action:literal) => {
        concat!("dialog:", $kind, ":", $action)
    };
}
pub(crate) use dialog_target;

/// The kind and scoped button targets of one name prompt.
pub(crate) struct NamePrompt {
    /// The prompt's `kind` in `editor.inspect`'s `dialog` report, which the browser build omits.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) kind: &'static str,
    /// Submits the name.
    pub(crate) ok: &'static str,
    /// Closes the prompt without applying the name; reported as its `dismiss`.
    pub(crate) cancel: &'static str,
}

/// The name prompt for `command`: kind `rename_project` for `project.rename`, otherwise the
/// generic `name`, each with its `dialog:<kind>:ok` and `dialog:<kind>:cancel` targets.
pub(crate) fn name_prompt(command: &str) -> NamePrompt {
    if command == "project.rename" {
        NamePrompt { kind: "rename_project", ok: dialog_target!("rename_project", "ok"), cancel: dialog_target!("rename_project", "cancel") }
    } else {
        NamePrompt { kind: "name", ok: dialog_target!("name", "ok"), cancel: dialog_target!("name", "cancel") }
    }
}

#[derive(Debug, Default)]
enum Dialog {
    #[default]
    None,
    NoConnects(Box<no_connect::Inspection>),
    /// Which category field holds the voltage rating, and how much of it may be used.
    RatingRules(Box<rating_rules::Edit>),
    /// The reason for accepting one ERC finding.
    WaiveErc(Box<erc_waivers::Draft>),
    #[cfg(not(target_arch = "wasm32"))]
    KiCadImport(kicad_import_ui::Status),
    #[cfg(not(target_arch = "wasm32"))]
    EasyEDAImport(easyeda_import_ui::Status),
    /// Name and title block values of a new project started from a template.
    #[cfg(not(target_arch = "wasm32"))]
    Template(Box<project_template::Edit>),
    /// Project-wide component rows with a previewed grouped field edit.
    ComponentTable(Box<component_table::Table>),
    /// The project's named assembly variants and the parts each one fits.
    Variants(Box<assembly_variants::Table>),
    /// The BOM table with its build, row mode and export format.
    Bom(Box<assembly_export::Table>),
    /// Board size, counts and smallest features, captured when the window opened.
    Statistics(Box<board_statistics::Report>),
    /// What the board and its parts weigh, for the chosen build.
    Mass(Box<board_mass::Report>),
    /// The board's results against fabrication profiles opened from files.
    FabricationCheck(Box<fabrication_check::Edit>),
    /// Lists a junction's branches and previews detaching the chosen one, for its opening view and revision.
    DetachBranch(Box<junction_detach::Edit>),
    AddLibrary(Option<String>),
    ProjectLifecycle(Box<project_lifecycle::View>),
    #[cfg(not(target_arch = "wasm32"))]
    AddConnection(Box<native_sources::connection::Flow>),
    DeleteLibrary(native_sources::lifecycle::DeleteDraft),
    #[cfg(not(target_arch = "wasm32"))]
    DeleteLibraryItem(Box<native_sources::items::Draft>),
    NativePart(Box<native_part_properties::Edit>),
    PasteOptions(Box<clipboard::Options>),
    BoardPasteOptions(Box<board_clipboard::Options>),
    ExternalPasteOptions(Box<external_clipboard::Options>),
    /// Asks for the name that `project.rename` takes.
    Name {
        command: &'static str,
        text: String,
        error: Option<String>,
        focused: bool,
    },
    /// Names and manages a captured arrangement in the window that opened the form.
    Arrangement(arrangements::Edit),
    /// Revision-bound create/rename/delete forms for an explicitly addressed flat sheet.
    Sheet(sheet_editing::Edit),
    Hierarchy(hierarchy::Edit),
    SplitSheet(Box<sheet_split::Edit>),
    MergeSheet(Box<sheet_split::MergeEdit>),
    /// A captured before/after review of rerouting the selected schematic wires.
    WireCleanup(Box<wire_cleanup::Edit>),
    /// The nets that a refused placement or move would join, before it is accepted.
    NetJoin(Box<net_join::Review>),
    /// A search through schematic text with the changes it would make, before they are applied.
    ReplaceText(Box<replace_text::Edit>),
    /// Labels for the pins of one symbol, reviewed before they are added.
    LabelPins(Box<label_pins::Edit>),
    UnitSwap(Box<unit_swap::Edit>),
    NetLabel(Box<net_labels::Edit>),
    Text(Box<sheet_text::Edit>),
    /// Chooses and pins a package independently of board placement.
    Footprint(Box<footprint_assignment::Edit>),
    /// A captured engine-owned schematic-to-PCB update review.
    BoardUpdate(Box<board_update::Edit>),
    /// A separate preview for board-ordered schematic reference renumbering.
    BoardRenumber(Box<board_renumber::Edit>),
    /// Reviews the engine's annotation proposal and applies only that reviewed token.
    Annotate(Box<annotation_review::Edit>),
    BoardColor(board_appearance::Edit),
    BrowseRenderBoard(render_workspace::Browse),
    Zone(Box<board_zones::Edit>),
    CopperPour(board_fills::PourDialog),
    ViaNet(Box<board_net_choice::Edit>),
    /// Nets of the overlapping zones at a refused Via tool click, shown at the placement point.
    ViaZoneNet(Box<board_net_choice::ZoneChoice>),
    /// Custom tool dimensions and optional reusable presets, independent of board setup.
    RoutingSize(board_presets::Edit),
    /// The reason for accepting one design check finding.
    Waive(Box<board_waivers::Draft>),
    ViewPreset(board_view_presets::Edit),
    /// The saved versions of the open project: its Local History and Git History tabs.
    #[cfg(not(target_arch = "wasm32"))]
    Versions(Box<project_versions::Edit>),
    /// Board outline corner chamfer preview and commit dialog.
    OutlineCorners(Box<board_outline_corners::Edit>),
    /// The length and corner change of each net before Straighten Tracks is applied.
    StraightenTracks(Box<board_straighten::Edit>),
    /// Preview of the selected pads' proposed plane connections.
    Fanout(Box<board_fanout::Edit>),
    /// Choice of the properties other board objects must share to be selected.
    SelectMatching(Box<board_select_matching::Edit>),
    /// Settings of a new QR code, before the click that places it.
    Code(Box<board_code::Edit>),
    /// SVG or DXF artwork import onto a board layer, previewed by the engine before commit.
    ArtworkImport(Box<board_artwork_import::Edit>),
    /// Probe limits and the pads and vias they would mark as test points.
    TestPoints(Box<board_test_points::Edit>),
    /// Matching blocks to place and route like the selected one, before they change.
    CopyLayout(Box<copy_layout::Edit>),
    /// A validated selection, bound to the board and revision shown before replacement.
    OutlinePreview {
        view: ViewId,
        params: Value,
        loops: usize,
        replaced: usize,
    },
    /// Places around a circle for the selected footprints, before they are applied.
    ArrangeCircle(Box<arrange_circle::Edit>),
    /// Grid or circular array placement for the selected footprints, before it is applied.
    FootprintArray(Box<footprint_array::Edit>),
    Decoupling(Box<decoupling_ties::Edit>),
    /// Disposable layer/stackup edits retain their originating board and revision.
    BoardSetup(Box<board_setup::Edit>),
    OutputSetup(Box<output_setup::Draft>),
    #[cfg(not(target_arch = "wasm32"))]
    ReplacePackage(Box<output_setup::ReplacePackage>),
    /// The layers and units of a DXF export; nothing is stored in the project.
    Dxf(Box<board_dxf::Draft>),
    /// Sheets and print colours of a schematic PDF.
    SchematicPdf(Box<schematic_pdf_export::Edit>),
    /// What a board assembly STEP export holds.
    #[cfg(not(target_arch = "wasm32"))]
    StepExport(Box<step_export_dialog::Edit>),
    BoardProperties(Box<board_properties::Edit>),
    BoardRules(Box<board_rules::Edit>),
    Rules(Box<net_class_editor::Edit>),
    Pairs(Box<pair_editor::Edit>),
    /// A board's length-matching groups with their routed-length report, bound to its source view.
    MatchingGroups(Box<matching_group_editor::Edit>),
    /// Sparse schematic wire appearance owned by one captured net identity and revision.
    /// Expanded selection properties retain their originating view and revision.
    EditFields(Box<properties::Edit>),
    /// Closing a definition or quitting protects authoring documents separately from the project.
    LibraryClose(Option<u64>),
    LocalFootprint(library_editors::LooseEndReview),
    /// Ask before another placed part's library item replaces a changed one in the editor pane.
    LibraryReplace(library_editors::placed::Replacement),
    LibraryProperties(u64, ViewId),
    LibraryArray(Box<library_editors::editing::ArrayDraft>),
    LibraryCourtyard(Box<library_editors::courtyard::CourtyardDraft>),
    #[cfg(not(target_arch = "wasm32"))]
    FootprintModel(Box<library_editors::footprint_model::Draft>),
    LibraryLandPattern(Box<library_editors::land_pattern::Draft>),
    LibraryPinRemap(Box<library_editors::remap::Draft>),
    LibraryPinTable(Box<library_editors::pin_table::Draft>),
    LibraryPinList(Box<library_editors::pin_list::Draft>),
    LibrarySimulationModel(Box<library_editors::simulation_model::Draft>),
    LibraryPublish(library_editors::publishing::Draft),
    PartReference(Box<part_documents::picker::State>),
    NewLibrary(library_editors::publishing::NewLibrary),
    /// Import 3D model… after a STEP file was picked.
    #[cfg(not(target_arch = "wasm32"))]
    ModelImport(Box<library_editors::publishing::ModelImport>),
    /// Asks whether to save unsaved changes before closing, New Project or Open.
    SaveChanges(unsaved::Then),
    Recovery,
    SaveEncoding,
    /// The local issue report draft every reporting entry point opens.
    Report(Box<issue_report::Draft>),
    #[cfg(not(target_arch = "wasm32"))]
    ArchiveFolder {
        trash_source: bool,
    },
    #[cfg(not(target_arch = "wasm32"))]
    LocalMcp {
        error: Option<String>,
        copied: bool,
    },
    Preferences(preferences::PreferencesWindow),
    /// Finds a command of the live catalog by name and runs it.
    CommandSearch(Box<command_search::Search>),
    /// Add an agent. `return_to` is the Preferences window to go back to, when it opened from there.
    #[cfg(not(target_arch = "wasm32"))]
    Agent {
        form: Box<assistant::AgentForm>,
        return_to: Option<preferences::PreferencesWindow>,
    },
    About,
    #[cfg(not(target_arch = "wasm32"))]
    Updates,
    /// Add, update or remove the running AppImage's application menu entry.
    #[cfg(not(target_arch = "wasm32"))]
    MenuEntry,
}

impl Dialog {
    /// The Preferences window that is open, or that waits behind the Add Agent dialog it opened
    /// and resumes when that dialog closes; `None` for any other dialog.
    fn preferences_window(&mut self) -> Option<&mut preferences::PreferencesWindow> {
        match self {
            Dialog::Preferences(window) => Some(window),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::Agent { return_to: Some(window), .. } => Some(window),
            _ => None,
        }
    }
}

/// The frame-start snapshot [`PcbApp::frame_changed`] compares against.
type FrameState = (u64, Preferences, std::mem::Discriminant<Dialog>, bool, Vec<(u64, u64, bool)>);

/// The host owns the project session and independent library authoring documents, each with
/// its own file/history lifecycle. Its schematic view holds
/// navigation and unfinished input separately; split panes share the project authority.
#[derive(Debug, Default)]
pub struct PcbApp {
    #[cfg(not(target_arch = "wasm32"))]
    automation: ui_automation::Automation,
    clipboard_request: Option<(ViewInput, bool)>,
    library_sources: native_sources::Sources,
    #[cfg(not(target_arch = "wasm32"))]
    library_checks: library_workspace::checks::Checks,
    library_inventory: std::cell::RefCell<library_workspace::project::Cache>,
    manufacturing_files: manufacturing::Files,
    /// The package read that Home's Gerber Viewer started, until its result has been applied.
    home_package: Option<manufacturing::HomePackage>,
    manufacturing_checks: manufacturing::Checks,
    render_worker: render_workspace::Worker,
    /// The 3D workspace's latest model state check, shared by its views.
    #[cfg(not(target_arch = "wasm32"))]
    render_models: render_workspace::Models,
    #[cfg(not(target_arch = "wasm32"))]
    model_preview_worker: model_preview::Worker,
    arrangements: arrangements::Arrangements,
    views: EditorViews,
    windows: EditorWindows,
    integrated_titlebar: bool,
    /// The OS draws the window buttons over integrated title bars (macOS).
    system_window_buttons: bool,
    #[cfg(not(target_arch = "wasm32"))]
    assistant: assistant::Assistant,
    session: Session,
    library_editors: library_editors::Editors,
    pending_part_navigation: Option<u64>,
    part_updates: Vec<part_documents::DependencyUpdate>,
    #[cfg(not(target_arch = "wasm32"))]
    live_control: Option<live_control::LiveControl>,
    #[cfg(not(target_arch = "wasm32"))]
    startup_live_mcp: Option<std::path::PathBuf>,
    #[cfg(not(target_arch = "wasm32"))]
    remote_check: live_control::RemoteCheck,
    #[cfg(not(target_arch = "wasm32"))]
    remote_fabrication: live_control::RemoteFabrication,
    #[cfg(not(target_arch = "wasm32"))]
    remote_copper: live_control::RemoteCopper,
    #[cfg(not(target_arch = "wasm32"))]
    remote_pair: live_control::RemotePair,
    #[cfg(not(target_arch = "wasm32"))]
    remote_package_completion: live_control::RemotePackageCompletion,
    #[cfg(not(target_arch = "wasm32"))]
    remote_adoption: live_control::RemoteAdoption,
    #[cfg(not(target_arch = "wasm32"))]
    remote_netlist_comparison: live_control::RemoteNetlistComparison,
    #[cfg(not(target_arch = "wasm32"))]
    remote_screenshots: live_control::RemoteScreenshots,
    #[cfg(not(target_arch = "wasm32"))]
    remote_library_waits: live_control::RemoteLibraryWaits,
    files: project_files::ProjectFiles,
    file_notice: Option<String>,
    /// Brief non-blocking status notice from interactive loop removal (`kept_narrower`, `kept_locked`,
    /// live `Shift+D` toggle, or post-placement shortcut hint).
    pub(crate) loop_notice: Option<String>,
    /// The refusal last shown in the status bar, in the display units.
    status_text: status_text::Cache,
    duplicate_notice: annotation_review::DuplicateNotice,
    preferences: Preferences,
    keymap: keymap::Keymap,
    board_appearance: board_appearance::Appearance,
    board_profile_files: board_setup::profile_io::Files,
    routing_presets: board_presets::Presets,
    view_presets: board_view_presets::Presets,
    outline_corner_memory: board_outline_corners::Memory,
    /// The one fabrication export that may be saving at a time.
    fabrication_exports: board_outputs::Exports,
    /// Post-save status-bar detail for the active STEP assembly export, appended only when
    /// saving completes and cleared on cancellation or failure.
    #[cfg(not(target_arch = "wasm32"))]
    step_export_note: Option<String>,
    /// A completed STEP save awaiting the next painted pass, independent of project notices.
    #[cfg(not(target_arch = "wasm32"))]
    saved_step_notice: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pending_package: Option<Box<output_setup::ReplacePackage>>,
    // Only Output Setup can dispatch a folder job, so another cannot start before paint.
    #[cfg(not(target_arch = "wasm32"))]
    package_status: Option<Result<String, String>>,
    /// Fabrication profiles the fabrication check window last had open, kept until the app closes.
    fabrication_profiles: Vec<Arc<pcbcraft_engine::board::fabrication_profile::FabricationProfile>>,
    /// The one profile check that may be running at a time.
    fabrication_run: Option<fabrication_check::Run>,
    net_inspector: net_inspector::NetInspector,
    comments: comments::Comments,
    power_tree: power_tree::View,
    parts: parts_browser::PartsBrowser,
    library_preferences: placement_filters::Settings,
    browser: project_browser::ProjectBrowser,
    /// The ribbon's stable saved slot, mapped to the active workspace's visual tab order.
    ribbon_tab: usize,
    dialog: Dialog,
    /// What Cancel would restore while Preferences was open last frame: another dialog that took
    /// its place meanwhile cancels its draft instead of leaving it applied.
    preferences_cancel: Option<preferences::Rollback>,
    /// The running workers of Version History, which can outlive its dialog.
    #[cfg(not(target_arch = "wasm32"))]
    version_workers: project_versions::Workers,
    /// The running restore of a version and how the last one ended, for live clients.
    #[cfg(not(target_arch = "wasm32"))]
    version_restores: project_versions::Restores,
    /// The BOM table's last choices, restored when it opens again in this session.
    bom_table: assembly_export::Table,
    /// A BOM file being chosen for the table's comparison.
    bom_file: Option<assembly_export::FileJob>,
    #[cfg(not(target_arch = "wasm32"))]
    updater: desktop_update::Updater,
    /// The running Linux AppImage's optional application menu entry.
    #[cfg(not(target_arch = "wasm32"))]
    menu_entry: menu_entry::MenuEntry,
    /// Whether the Home page replaces the ribbon and canvas. The project stays open behind it.
    home: bool,
    #[cfg(not(target_arch = "wasm32"))]
    home_open_path: Option<String>,
    /// Project previews for Home's bundled example cards, prepared when Home is first drawn.
    example_previews: example_projects::ExamplePreviews,
    /// The project path the desktop command line asked to open, spent on the first drawn
    /// frame; `None` keeps startup at Home.
    #[cfg(not(target_arch = "wasm32"))]
    startup_open: Option<std::path::PathBuf>,
    /// Set once the command line's startup open has a running worker, cleared when a result
    /// comes back for it; a failed result then also reports once to the launching terminal.
    /// A setup failure that never starts a worker prints once without setting it.
    /// Opens started in the window (picker or recents) never set it.
    #[cfg(not(target_arch = "wasm32"))]
    startup_open_pending: bool,
    /// The animated logo over the window while the desktop app starts; `None` once it has
    /// faded, and for hosts that never asked for it.
    launch_splash: Option<launch_splash::LaunchSplash>,
    /// Startup open failures printed to the launching terminal, kept for tests.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    startup_reports: Vec<String>,
    /// Why the last command failed, until the next one runs.
    message: Option<String>,
    /// Advisory from the last completed canvas placement, separate from errors and tool state.
    placement_notice: Option<(u64, ViewId, String)>,
    /// The revision an edit left a named net without any label or power symbol, and the
    /// warning to show for it while that revision is current. See [`PcbApp::note_net_names_lost`].
    net_warning: Option<(u64, String)>,
    /// The revision whose model warnings the message line has shown.
    model_notice_revision: u64,
    /// Selection inspector visibility belongs to this native host.
    properties_open: bool,
    /// Set once closing the window has been answered for, so the next close request passes.
    close_allowed: bool,
    /// Set when closing chose not to wait for a pending file job, so exit keeps recovery even if
    /// that job finishes or fails before `on_exit` runs.
    #[cfg(not(target_arch = "wasm32"))]
    close_keeps_recovery: bool,
    /// Session revision covered by Close approval; if any edit commits afterwards, exit keeps
    /// recovery rather than discarding an unapproved change.
    #[cfg(not(target_arch = "wasm32"))]
    close_approved_revision: Option<u64>,
    /// Close, New Project or Open held back until the running file operation finishes.
    waiting: Option<unsaved::Waiting>,
    /// The snapped point under the pointer on a schematic canvas in the last frame, for the
    /// status bar's coordinate readout. `None` when the pointer is off every canvas.
    pointer: Option<pcbcraft_engine::schematic::Point>,
    /// The point being found this frame; it becomes `pointer` at the start of the next.
    pointer_next: Option<pcbcraft_engine::schematic::Point>,
    /// Whether the browser's leave-page warning is on, once it has been set.
    #[cfg(target_arch = "wasm32")]
    leave_warning: Option<bool>,
    /// The palette, theme file and zoom last applied, so they are set only when they change. The
    /// whole file is kept, so a re-imported theme with the same ID but new colours is applied.
    applied: Option<(bool, Option<pcbcraft_chrome::theme::ThemeFile>, f32)>,
    /// The theme file picker Preferences › Appearance opened, until it reports.
    theme_import: theme_import::ThemeImport,
    /// The colour scheme file dialog Preferences › Appearance opened, until it reports.
    canvas_scheme_files: canvas_scheme_files::SchemeFiles,
    /// Smoothed frame-rate state and bounded frame-time history for the bottom-right HUD.
    frame_rate: pcbcraft_chrome::frame_rate::FrameRate,
    /// Previous frame's total CPU time (UI and rendering, excluding vsync) in milliseconds, read
    /// from eframe's frame info.
    frame_cpu_ms: f64,
    /// Cached GPU backend and adapter name for the frame-rate details panel (`"CPU"` fallback).
    renderer_label: String,
    /// Recovery snapshots of unsaved work and the opt-in timed save to the project.
    #[cfg(not(target_arch = "wasm32"))]
    autosave: autosave::Autosave,
    /// The browser tab's recovery entry for unsaved work.
    #[cfg(target_arch = "wasm32")]
    browser_recovery: browser_recovery::Recorder,
    recovery: recovery_offer::Startup,
}

/// The Schematic workspace's ribbon tabs, in order.
const SIMULATION_RIBBON_TABS: [&str; 2] = ["Run", "Capture"];
const RUN_SIMULATION_TAB: usize = 7;
const SIMULATION_TAB_ORDER: [usize; 2] = [RUN_SIMULATION_TAB, 0];
const RIBBON_TABS: [&str; 5] = ["Capture", "Sheets", "Analyze", "Libraries", "View"];
const BOARD_RIBBON_TABS: [&str; 6] = ["Layout", "Draw", "Analyze", "Manufacture", "Libraries", "View"];
const VIEW_TAB: usize = 1;

/// Built-in workspace contributions. The picker handles presentation only; each document
/// renderer and input handler retain their own state over the shared session.
const WORKSPACES: workspace::Workspaces<'static> = workspace::Workspaces {
    entries: &[
        workspace::Workspace {
            id: "schematic",
            multiple_views: true,
            title: "Schematic",
            description: "Capture circuits, place symbols and connect pins",
            tabs: Some("Capture · Sheets · Analyze · Libraries · View"),
            icon: workspace::WorkspaceIcon::Schematic,
            current: true,
        },
        workspace::Workspace {
            id: "board",
            multiple_views: true,
            title: "PCB Layout",
            description: "Inspect footprint placements and linked schematic components",
            tabs: Some("Layout · Draw · Analyze · Manufacture · Libraries · View"),
            icon: workspace::WorkspaceIcon::Layout,
            current: false,
        },
        workspace::Workspace {
            id: "library",
            title: "Parts Library",
            description: "Browse and manage native libraries",
            tabs: Some("Manage · View"),
            icon: workspace::WorkspaceIcon::Library,
            multiple_views: true,
            current: false,
        },
        workspace::Workspace {
            id: "symbol_editor",
            title: "Symbol Editor",
            description: "Author symbol definitions and pins",
            tabs: Some("Draw · Library · View"),
            icon: workspace::WorkspaceIcon::Schematic,
            multiple_views: true,
            current: false,
        },
        workspace::Workspace {
            id: "footprint_editor",
            title: "Footprint Editor",
            description: "Author footprint definitions and pads",
            tabs: Some("Draw · Library · View"),
            icon: workspace::WorkspaceIcon::Layout,
            multiple_views: true,
            current: false,
        },
        workspace::Workspace {
            id: "manufacturing",
            title: "Manufacturing",
            description: "Review Gerber layers and drill hits from a fabrication ZIP",
            tabs: Some("Review · View"),
            icon: workspace::WorkspaceIcon::Factory,
            multiple_views: true,
            current: false,
        },
        workspace::Workspace {
            id: "render",
            multiple_views: true,
            title: "3D render",
            description: "Inspect the PCB outline, thickness and drill holes",
            tabs: Some("View"),
            icon: workspace::WorkspaceIcon::Render,
            current: false,
        },
        workspace::Workspace {
            id: "simulate",
            multiple_views: true,
            title: "Simulation",
            description: "Inspect time-varying voltage and current on the schematic",
            tabs: if IN_BROWSER { None } else { Some("Run") },
            icon: workspace::WorkspaceIcon::Simulate,
            current: false,
        },
    ],
    footer: "Symbol and footprint definitions keep their own histories while schematic and PCB views share the project.",
    native_windows: !IN_BROWSER,
    search: None,
};

impl PcbApp {
    /// The state captured at the start of a frame whose change by its end repaints the editors:
    /// the session revision, preferences, open dialog kind, home view and library editor stamp.
    fn frame_state(&self) -> FrameState {
        (self.session.revision(), self.preferences.clone(), std::mem::discriminant(&self.dialog), self.home, self.library_editors.stamp())
    }

    /// Whether the current state differs from `before`. The current state is compared by
    /// reference, so an unchanged frame copies no preferences or custom themes.
    fn frame_changed(&self, before: &FrameState) -> bool {
        let (revision, preferences, dialog, home, stamp) = before;
        *revision != self.session.revision()
            || *preferences != self.preferences
            || *dialog != std::mem::discriminant(&self.dialog)
            || *home != self.home
            || *stamp != self.library_editors.stamp()
    }

    /// Start on Home with no project loaded, restoring settings and desktop recent paths.
    /// Recent history does not read project files. Desktop startup independently scans for
    /// abandoned recovery entries without delaying Home.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Home uses custom fonts on its first frame; installing during that frame is too late.
        pcbcraft_chrome::install(&cc.egui_ctx);
        let preferences = cc.storage.and_then(|s| s.get_string(PREFERENCES_KEY)).map(|text| Preferences::parse(&text)).unwrap_or_default();
        #[cfg(not(target_arch = "wasm32"))]
        let model_directories = preferences.kicad_model_directories();
        let keymap = cc.storage.and_then(|s| s.get_string(keymap::STORAGE_KEY)).map(|text| keymap::Keymap::parse(&text)).unwrap_or_default();
        let mut views = EditorViews::default();
        views.set_grid_defaults(preferences.schematic_grid_nm, preferences.board_grid_nm);
        views.set_snap_defaults(preferences.schematic_grid_snap, preferences.board_grid_snap);
        let renderer_label = cc
            .wgpu_render_state
            .as_ref()
            .map(|state| {
                let info = state.adapter.get_info();
                format!("{:?} · {}", info.backend, info.name)
            })
            .unwrap_or_else(|| "CPU".to_owned());
        Self {
            library_sources: native_sources::Sources::restore(cc.storage.and_then(|s| s.get_string(native_sources::STORAGE_KEY))),
            home: true,
            #[cfg(not(target_arch = "wasm32"))]
            home_open_path: None,
            properties_open: true,
            arrangements: cc.storage.map(arrangements::load).unwrap_or_default(),
            preferences,
            keymap,
            library_preferences: placement_filters::Settings::parse(cc.storage.and_then(|s| s.get_string(placement_filters::STORAGE_KEY))),
            board_appearance: board_appearance::Appearance::from_storage(
                cc.storage.and_then(|storage| storage.get_string(board_appearance::STORAGE_KEY)),
            )
            .with_loop_storage(cc.storage.and_then(|storage| storage.get_string(board_appearance::LOOP_STORAGE_KEY))),
            routing_presets: board_presets::Presets::from_storage(cc.storage.and_then(|storage| storage.get_string(board_presets::STORAGE_KEY))),
            view_presets: board_view_presets::Presets::from_storage(
                cc.storage.and_then(|storage| storage.get_string(board_view_presets::STORAGE_KEY)),
            ),
            outline_corner_memory: board_outline_corners::Memory::from_storage(
                cc.storage.and_then(|storage| storage.get_string(board_outline_corners::STORAGE_KEY)),
            ),
            views,
            renderer_label,
            render_worker: render_workspace::Worker::new(cc.wgpu_render_state.clone()),
            #[cfg(not(target_arch = "wasm32"))]
            render_models: render_workspace::Models::default(),
            #[cfg(not(target_arch = "wasm32"))]
            model_preview_worker: model_preview::Worker::new(cc.wgpu_render_state.clone()),
            #[cfg(not(target_arch = "wasm32"))]
            files: {
                let mut files = project_files::ProjectFiles::with_desktop_history(
                    cc.storage.and_then(|storage| storage.get_string(RECENT_PROJECTS_KEY)).as_deref(),
                    cc.storage.and_then(|storage| storage.get_string(OPEN_PROJECT_DIRECTORY_KEY)),
                    cc.storage.and_then(|storage| storage.get_string(TEMPLATE_DIRECTORY_KEY)),
                );
                files.model_directories = model_directories;
                files
            },
            #[cfg(not(target_arch = "wasm32"))]
            recovery: recovery_offer::Startup::start((!cfg!(test)).then(pcbcraft_storage::recovery::default_dir).flatten(), &cc.egui_ctx),
            #[cfg(not(target_arch = "wasm32"))]
            menu_entry: menu_entry::MenuEntry::detect(),
            #[cfg(target_arch = "wasm32")]
            recovery: recovery_offer::Startup::start(browser_recovery::web::store().ok(), &cc.egui_ctx),
            #[cfg(target_arch = "wasm32")]
            browser_recovery: match browser_recovery::web::store() {
                Ok(store) => browser_recovery::Recorder::with_lock(store, browser_recovery::web::hold_tab(&cc.egui_ctx)),
                Err(reason) => browser_recovery::Recorder::unavailable(reason),
            },
            #[cfg(not(target_arch = "wasm32"))]
            assistant: assistant::Assistant::from_setting(
                cc.storage.and_then(|s| s.get_string(ASSISTANT_LAYOUT_KEY)).as_deref(),
                cc.storage.and_then(|s| s.get_string(ASSISTANT_SETTINGS_KEY)).as_deref(),
            ),
            ..Self::default()
        }
    }

    /// Enable window controls in the app bar when the desktop launcher removes OS decorations.
    pub fn with_integrated_titlebar(mut self, enabled: bool) -> Self {
        self.set_integrated_titlebar(enabled);
        self
    }

    /// Configure window controls in place, avoiding a whole-app move during desktop startup.
    /// On macOS the system's own window buttons take the place of the bar's.
    pub fn set_integrated_titlebar(&mut self, enabled: bool) {
        self.integrated_titlebar = enabled;
        self.system_window_buttons = enabled && cfg!(target_os = "macos");
    }

    /// Open `path` through the ordinary project-file worker when this window first draws,
    /// instead of waiting for a choice on Home. The path names a project folder, its
    /// `project.json` or a `.pc` archive, the same targets recent projects reopen. The
    /// ordinary completion path enters the workspace on success; on failure the status bar
    /// reports the error and Home stays usable. The path is spent on that first frame either
    /// way. Desktop only: the browser has no command line.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_startup_project(mut self, path: std::path::PathBuf) -> Self {
        self.set_startup_project(path);
        self
    }

    /// Queue a project for the first frame without moving the application state.
    /// The normal file worker opens it with the same error handling as `with_startup_project`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_startup_project(&mut self, path: std::path::PathBuf) {
        self.startup_open = Some(path);
    }

    /// Show the animated logo over the window as this launch starts. It plays once, keeps
    /// looping while a startup project opens, and fades into the window; a click or key skips
    /// it. Only the desktop launcher asks for it: tests, embedded hosts and the browser, whose
    /// page shows its own, start without it.
    pub fn set_launch_splash(&mut self, enabled: bool) {
        self.launch_splash = enabled.then(launch_splash::LaunchSplash::default);
    }

    /// Whether startup work the splash should wait for is still running: a command-line
    /// project that has not finished opening.
    fn startup_loading(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.startup_open.is_some() || self.startup_open_pending;
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Enable live MCP for this launch after the requested startup project has opened.
    /// This option comes from the native launcher, outside the live command surface.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_startup_live_mcp(&mut self, path: std::path::PathBuf) {
        self.startup_live_mcp = Some(path);
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn preferences(&self) -> &Preferences {
        &self.preferences
    }

    pub fn preferences_mut(&mut self) -> &mut Preferences {
        &mut self.preferences
    }

    pub fn keymap(&self) -> &keymap::Keymap {
        &self.keymap
    }

    pub fn keymap_mut(&mut self) -> &mut keymap::Keymap {
        &mut self.keymap
    }

    /// Active pointer-motion navigation mode for the focused view, if any.
    pub fn active_nav_mode(&self) -> Option<nav_mode::NavMode> {
        self.views.active.nav_toggle.active
    }

    /// Runtime view ID of the focused pane.
    pub fn active_view_id(&self) -> u64 {
        self.views.active.id().0
    }

    /// Current 2D camera `(zoom, [offset_x, offset_y])` for the focused canvas view.
    pub fn active_camera_2d(&self) -> Option<(f32, [f32; 2])> {
        let active = &self.views.active;
        if let Some(doc_id) = active.definition {
            let (zoom, offset) = self.library_editors.view_camera(doc_id, active.id())?.view_transform();
            return Some((zoom, [offset.x, offset.y]));
        }
        if let Some(mfg) = &active.manufacturing {
            let (zoom, offset) = mfg.camera.view_transform();
            return Some((zoom, [offset.x, offset.y]));
        }
        if active.auxiliary() {
            return None;
        }
        let (zoom, offset) = active.camera.view_transform();
        Some((zoom, [offset.x, offset.y]))
    }

    /// Current 3D Render camera `(target, yaw, pitch, distance)` once geometry is ready.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn active_render_camera(&self) -> Option<([f64; 3], f64, f64, f64)> {
        self.views.active.render.as_ref().and_then(render_workspace::State::camera_snapshot)
    }

    /// Enable or disable named automation target publication during frames (for headless tests).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_automation_observing(&mut self, observing: bool) {
        self.automation.observing = observing;
    }

    /// Keymap overrides to persist: while Preferences is open (including while adding an agent
    /// from it), hold the last applied snapshot so unapplied edits are written only when confirmed
    /// with Apply or OK.
    fn persisted_keymap(&self) -> std::borrow::Cow<'_, keymap::Keymap> {
        let open_preferences = match &self.dialog {
            Dialog::Preferences(window) => Some(window),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::Agent { return_to: Some(window), .. } => Some(window),
            _ => None,
        };
        if let Some(kept) =
            open_preferences.map(|window| window.kept_keymap()).or_else(|| self.preferences_cancel.as_ref().map(|rollback| &rollback.2))
        {
            std::borrow::Cow::Owned(keymap::Keymap::from_custom(kept.clone()))
        } else {
            std::borrow::Cow::Borrowed(&self.keymap)
        }
    }

    /// Restore unapplied shortcut edits when another dialog displaces an open Preferences window
    /// (or an Add Agent dialog waiting to return to it) before Apply or OK confirms them.
    pub(crate) fn dismiss_unapplied_preferences(&mut self) {
        if let Some(window) = self.dialog.preferences_window() {
            self.keymap.stop_capture();
            self.keymap.custom = window.kept_keymap().clone();
        }
    }

    /// The key shown on the ribbon's Search commands control and the File menu row: the keymap's
    /// key on desktop, none in the browser, which keeps Ctrl+K for itself. The control is shown in
    /// both, so the browser keeps a pointer and keyboard-reachable way to open command search.
    pub(crate) fn command_search_shortcut(&self) -> String {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.keymap.display_or_empty(keymap::FILE_COMMAND_SEARCH)
        }
        #[cfg(target_arch = "wasm32")]
        {
            String::new()
        }
    }

    /// Run a command through the shared session, then discard view state invalidated by it.
    /// A failure shows in the status bar and leaves the document and surviving view state intact.
    /// Commands that support automatic wire cleanup default to the person's current preference;
    /// the explicit Heal command always cleans up, without changing that preference. Schematic
    /// deletes likewise take the keep-wires preference unless `keep_wires` is given. On the
    /// desktop, a command that changes the session and ran for a long time requests a recovery
    /// snapshot on the next frame.
    /// A schematic edit refused because it joins nets opens the review that can accept it.
    fn run(&mut self, id: &str, params: &Value) {
        if let Some(error) = self.run_project_command(id, params, None) {
            self.review_net_joins(id, params, &error);
        }
    }

    /// Share command errors, recovery and view synchronization with immediate canvas nudges.
    /// Returns the refusal, if any, for callers that act on its reason.
    fn run_project_command(
        &mut self,
        id: &str,
        params: &Value,
        nudge: Option<&mut Option<pcbcraft_engine::board::movement::NudgeBurst>>,
    ) -> Option<pcbcraft_engine::CommandError> {
        self.file_notice = None;
        self.placement_notice = None;
        self.loop_notice = None;
        let mut params = params.clone();
        self.window_defaults(id, &mut params);
        #[cfg(not(target_arch = "wasm32"))]
        let (started, revision) = (std::time::Instant::now(), self.session.revision());
        let revision_before = self.session.revision();
        // An edit of the selected pad's own properties or test point keeps it selected.
        let edited_pad = match id {
            pcbcraft_engine::board::padstack::SET_PAD_PROPERTIES => Some(&params),
            pcbcraft_engine::SET_TEST_POINT => Some(&params["target"]),
            _ => None,
        };
        let selected_pad = if let Some(edited) = edited_pad
            && let [source @ pcbcraft_engine::board::correspondence::Source::Pad(pad)] = self.views.active.inspection.as_slice()
        {
            let address = pad.pad.inspect();
            (address["footprint"] == edited["footprint"]
                && address["pad"] == edited["pad"]
                && (params["board"].is_null() || address["board"] == params["board"]))
                .then_some((self.views.active.id(), *source))
        } else {
            None
        };
        let result = if let Some(state) = nudge {
            pcbcraft_engine::board::movement::NudgeBurst::step(state, &mut self.session, id, &params).map(|_| ())
        } else if pcbcraft_engine::library::sources::lifecycle::is_advised_placement(id) {
            self.session.apply_with_placement_findings(id, &params).map(|findings| {
                if !findings.is_empty()
                    && let Some(project) = self.session.project()
                {
                    let notice = project_lifecycle::placement_notice(project, &findings);
                    self.placement_notice = Some((self.session.revision(), self.views.active.id(), notice));
                }
            })
        } else {
            self.session.apply(id, &params).map(|_| ())
        };
        #[cfg(not(target_arch = "wasm32"))]
        if id == "project.rename" {
            diagnostics::rename(0, self.session.revision(), result.is_ok());
        }
        let error = result.err();
        self.message = error.as_ref().map(ToString::to_string);
        let lost: Vec<_> = self.session.take_net_names_lost().iter().map(pcbcraft_engine::net_labels::name_loss::NetNameLoss::message).collect();
        if self.session.revision() != revision_before {
            self.note_net_names_lost(lost);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.session.revision() != revision {
            self.autosave.command_took(started.elapsed());
        }
        if self.message.is_none() && matches!(id, "edit.undo" | "edit.redo") {
            self.restore_local_history();
        }
        self.views.sync(&self.session);
        if self.message.is_none()
            && let Some((view, pad)) = selected_pad
        {
            let _ = self.select_inspection(view, vec![pad], "replace");
        }
        error
    }

    /// Keep the warning for nets the latest edit left without any label or power symbol: the
    /// first message, with a count of any others. It shows in the status bar only while the
    /// current revision is the one the edit produced, so any later edit, Undo or Redo hides it.
    /// An empty list keeps the warning of the current revision, since Copy and an edit that
    /// changed nothing report no loss either, and drops one of an earlier revision.
    fn note_net_names_lost(&mut self, messages: Vec<String>) {
        if messages.is_empty() && self.current_net_warning().is_some() {
            return;
        }
        self.net_warning = messages.first().map(|first| {
            let more = match messages.len() - 1 {
                0 => String::new(),
                1 => " (1 more net)".to_owned(),
                count => format!(" ({count} more nets)"),
            };
            (self.session.revision(), format!("{first}{more}"))
        });
    }

    /// Note the `net_names_lost` messages of an `execute` reply; see [`Self::note_net_names_lost`].
    /// Live MCP and Assistant edits pass their reply here too, so they warn as editor edits do;
    /// a reply without the field, or a failure, counts as an empty list.
    fn note_reply_net_names_lost(&mut self, reply: &Value) {
        let messages = reply["net_names_lost"]
            .as_array()
            .map(|lost| lost.iter().filter_map(|entry| entry["message"].as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        self.note_net_names_lost(messages);
    }

    /// The net-name warning for the current revision, if the latest edit left one.
    fn current_net_warning(&self) -> Option<&str> {
        self.net_warning.as_ref().filter(|(revision, _)| *revision == self.session.revision()).map(|(_, text)| text.as_str())
    }

    /// Add the values the window's own controls give a project command in an object of
    /// parameters, keeping any already given: the wire auto-heal and keep-wires-on-delete
    /// preferences for a command that takes them, and the focused view's sheet for a
    /// sheet-scoped command. Other values and non-object parameters are left as they are.
    fn window_defaults(&self, id: &str, params: &mut Value) {
        let takes = |name: &str| pcbcraft_engine::command(id).is_some_and(|c| c.params.iter().any(|p| p.name == name));
        if takes("auto_heal")
            && let Some(params) = params.as_object_mut()
        {
            params.entry("auto_heal").or_insert(json!(self.preferences.auto_heal_wires));
        }
        if takes("keep_wires")
            && let Some(params) = params.as_object_mut()
        {
            params.entry("keep_wires").or_insert(json!(self.preferences.keep_wires_on_delete));
        }
        if pcbcraft_engine::sheets::scoped_command(id)
            && let Some(object) = params.as_object_mut()
            && !object.contains_key("sheet")
            && let Some(crate::editor_view::DocumentTarget::Sheet(sheet)) = self.views.active.target()
        {
            object.insert("sheet".into(), json!(sheet.id()));
        }
    }

    /// Clear a placement advisory only when it belongs to the given view.
    fn clear_placement_notice_for(&mut self, view: ViewId) {
        if self.placement_notice.as_ref().is_some_and(|(_, owner, _)| *owner == view) {
            self.placement_notice = None;
        }
    }

    /// Clear a placement advisory only when it belongs to the currently active view.
    fn clear_active_placement_notice(&mut self) {
        self.clear_placement_notice_for(self.views.active.id());
    }

    /// Start a symbol preview at the current project revision.
    fn begin_placement(&mut self, definition: Arc<SymbolDefinition>) {
        if self.views.active.workspace != Workspace::Schematic {
            return;
        }
        self.views.sync(&self.session);
        self.message = None;
        self.clear_active_placement_notice();
        self.views.active.schematic.tool = Some(Tool::PlaceSymbol {
            unit: definition.unit_id().to_owned(),
            component: None,
            part: None,
            value: definition.default_value().to_owned(),
            definition,
            revision: self.session.revision(),
            turns: 0,
        });
    }

    /// Arm the ordinary placement tool with an instance Value captured by any catalog gesture.
    fn begin_template(&mut self, placement: parts_browser::Placement) {
        self.begin_placement(placement.definition);
        if let Some(Tool::PlaceSymbol { part, .. }) = &mut self.views.active.schematic.tool {
            *part = placement.part;
        }
        if let Some(Tool::PlaceSymbol { value, .. }) = &mut self.views.active.schematic.tool {
            *value = placement.value;
        }
    }

    /// Start a fresh wire draft at the current revision, accepting empty space or existing endpoints.
    fn begin_wire(&mut self) {
        if self.views.active.workspace != Workspace::Schematic {
            return;
        }
        self.views.sync(&self.session);
        self.message = None;
        self.clear_active_placement_notice();
        self.views.active.schematic.wire_draft = schematic_canvas::Draft::default();
        self.views.active.schematic.tool = Some(Tool::Wire { revision: self.session.revision(), start: None });
    }

    /// Apply the Draw wire shortcut (W) to the active schematic view. With the Wire tool already
    /// active, W keeps the route in progress and flags [`schematic_canvas::KeyClick::Wire`], so the
    /// canvas handles it as a primary click at the pointer: it starts a wire, places a corner or ends
    /// the wire on a target. With no tool active it arms the tool and flags
    /// [`schematic_canvas::KeyClick::Idle`], so a hovered wire start begins the wire there. With
    /// another tool active it replaces that tool and only arms. Outside the schematic workspace it
    /// does nothing, so no flag waits for a later frame.
    fn draw_wire_shortcut(&mut self) {
        if self.views.active.workspace != Workspace::Schematic {
            return;
        }
        let click = match self.views.active.schematic.tool {
            Some(Tool::Wire { .. }) => Some(schematic_canvas::KeyClick::Wire),
            None => Some(schematic_canvas::KeyClick::Idle),
            Some(_) => None,
        };
        if click != Some(schematic_canvas::KeyClick::Wire) {
            self.begin_wire();
        }
        self.views.active.schematic.wire_draft.click_requested = click;
    }

    /// Start a new project, first asking whether to save any unsaved changes it would replace.
    fn new_project(&mut self, ctx: &egui::Context) {
        self.unless_unsaved(unsaved::Then::New, ctx);
    }

    /// Open an editable Untitled project through `project.new`, leaving naming and a destination
    /// to the first save, and enter the workspace. The open project is replaced as an undoable
    /// step, as for an agent; a failure shows in the status bar and leaves Home as it was.
    fn start_new_project(&mut self) {
        self.start_new_project_in(Workspace::Schematic);
    }

    /// Create through the shared command, then explicitly target the new project's sheet or
    /// board in the focused pane. New schematics request Fit once the canvas has its viewport;
    /// a failed command preserves Home and the existing view target.
    fn start_new_project_in(&mut self, workspace: Workspace) {
        self.checkpoint_arrangements();
        let params = if workspace == Workspace::Board { serde_json::json!({"create_board":true}) } else { Value::Null };
        self.run("project.new", &params);
        if self.message.is_none() {
            if let Some(project) = self.session.project() {
                let target = match workspace {
                    Workspace::Schematic => editor_view::DocumentTarget::Sheet(project.sheet_target()),
                    Workspace::Board => project
                        .board_target()
                        .map_or_else(|| editor_view::DocumentTarget::BoardWorkspace(project.id()), editor_view::DocumentTarget::Board),
                };
                self.views.active.open_document(target, &self.session);
                if workspace == Workspace::Schematic {
                    self.views.active.camera.request_fit();
                }
            }
            self.home = false;
        }
    }

    /// Open the name dialog for `command`, starting from the current name when renaming.
    fn ask_name(&mut self, command: &'static str) {
        let text = match command {
            "project.rename" => self.session.project().map(|p| p.name.clone()).unwrap_or_default(),
            _ => String::new(),
        };
        self.dialog = Dialog::Name { command, text, error: None, focused: false };
    }

    /// Open a file that replaces the current session, first asking whether to save unsaved changes.
    fn open_project_file(&mut self, ctx: &egui::Context) {
        self.unless_unsaved(unsaved::Then::Open, ctx);
    }

    /// Start the platform picker after the unsaved-project decision has been made.
    fn pick_project_file(&mut self, ctx: &egui::Context) {
        self.message = self.files.open(&self.session, ctx).err();
        self.file_notice = None;
        self.placement_notice = None;
        self.loop_notice = None;
    }

    /// Start the open the desktop command line asked for, once, on the frame that first runs
    /// the file poll; the path is spent whether or not the worker starts. Mirrors a
    /// recent-project reopen: no picker or disk access runs on the editor thread, the
    /// ordinary completion path adopts or reports the result, and a worker that cannot start
    /// reports in the status bar and records one startup failure.
    /// A started worker marks the job so its failure also reaches the launching terminal.
    /// Only the native launcher sets a startup path.
    #[cfg(not(target_arch = "wasm32"))]
    fn begin_startup_open(&mut self, ctx: &egui::Context) {
        let Some(path) = self.startup_open.take() else { return };
        let path = Self::resolve_startup_path(path);
        self.file_notice = None;
        self.placement_notice = None;
        self.loop_notice = None;
        if let Some(error) = self.files.open_startup_path(path, self.session.revision(), ctx).err() {
            self.startup_live_mcp = None;
            self.print_startup_failure(&error);
            self.message = Some(error);
        } else {
            self.startup_open_pending = true;
        }
    }

    /// Resolve the path named on the command line against the launching directory, so `.` and
    /// a bare `project.json` or `.pc` name keep a parent directory and a file name for the
    /// ordinary open. This is lexical resolution only; filesystem lookup for a nameless
    /// directory such as `..` or a drive/share root belongs to the native file worker.
    #[cfg(not(target_arch = "wasm32"))]
    fn resolve_startup_path(path: std::path::PathBuf) -> std::path::PathBuf {
        std::path::absolute(&path).unwrap_or(path)
    }

    /// The desktop logger records only the failure event. Hosts without diagnostics keep
    /// the original terminal error, which can include the supplied path.
    #[cfg(not(target_arch = "wasm32"))]
    fn print_startup_failure(&mut self, error: &str) {
        if diagnostics::startup_failure() {
            return;
        }
        eprintln!("{error}");
        #[cfg(test)]
        self.startup_reports.push(error.to_owned());
    }

    /// Decide the launching terminal's part in one file poll result. While the worker has
    /// no result yet `update` is `None` and the startup arming survives the frame; the
    /// worker cannot finish in the frame that starts it, so no result-free frame may
    /// consume it. The first result consumes the arming whatever it is, and only an error
    /// also prints to the terminal. Picker and recents opens never arm, so they never print.
    #[cfg(not(target_arch = "wasm32"))]
    fn report_startup_open(&mut self, update: Option<&project_files::Update>) {
        let Some(update) = update else { return };
        if std::mem::take(&mut self.startup_open_pending) {
            if !matches!(update, project_files::Update::Opened) {
                self.startup_live_mcp = None;
            }
            if let project_files::Update::Error(error) = update {
                self.print_startup_failure(error);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn begin_startup_live_mcp(&mut self, ctx: &egui::Context) {
        if self.startup_open_pending {
            return;
        }
        let Some(path) = self.startup_live_mcp.take() else { return };
        let result = if self.live_control.is_some() {
            Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a local MCP connection is already enabled"))
        } else {
            live_control::LiveControl::start_with_file(ctx, &path)
        };
        match result {
            Ok(control) => self.live_control = Some(control),
            Err(error) => {
                let message = format!("Could not start the local MCP connection using {}: {error}", path.display());
                self.print_startup_failure(&message);
                self.message = Some(message);
            }
        }
    }

    /// Start a save or download for the current snapshot and report setup failures.
    fn save_project_file(&mut self, encoding: Option<SaveFormat>, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.fabrication_exports.package_busy() {
            self.message = Some("Finish the current fabrication export first.".into());
            return;
        }
        self.message = self.files.save(&self.session, encoding, ctx).err();
        self.file_notice = None;
        self.placement_notice = None;
    }

    /// Draw an engine command's catalog title and use the session to decide whether it is available.
    /// Return true on activation so the caller can open the command dialog.
    fn command_row(&self, ui: &mut Ui, id: &str, suffix: &str, shortcut: &str, icon: MenuIcon) -> bool {
        let title = command(id).map_or(id, |c| c.title);
        let label = format!("{title}{suffix}");
        MenuItem::new(&label).named(&format!("file:{id}")).icon(icon).shortcut(shortcut).enabled(self.session.available(id)).show(ui)
    }

    /// Show the File commands and route them through the existing project dialogs and file jobs.
    /// Open and save actions are disabled while a file job is in flight. The browser offers
    /// Download, while desktop Save As opens the encoding chooser. Preferences and Keyboard
    /// Shortcuts sit above Quit, as in SolidCraft.
    fn file_menu(&mut self, ui: &mut Ui) {
        let new_shortcut = if IN_BROWSER { String::new() } else { self.keymap.display_or_empty(keymap::FILE_NEW) };
        if self.command_row(ui, "project.new", "", &new_shortcut, MenuIcon::New) {
            self.new_project(ui.ctx());
        }
        let file_ready = !self.files.busy();
        let open_shortcut = if IN_BROWSER { String::new() } else { self.keymap.display_or_empty(keymap::FILE_OPEN) };
        if MenuItem::new("Open…").named("file:open").icon(MenuIcon::Open).shortcut(&open_shortcut).enabled(file_ready).show(ui) {
            self.open_project_file(ui.ctx());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if MenuItem::new("Import…").named("file:import").enabled(file_ready).show(ui) {
            self.request_kicad_import(ui.ctx());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if MenuItem::new("Import EasyEDA Pro…").named("file:import_easyeda").enabled(file_ready).show(ui) {
            self.request_easyeda_import(ui.ctx());
        }
        let can_import_artwork = self.can_import_artwork();
        if MenuItem::new("Import Artwork…").named("file:import_artwork").enabled(can_import_artwork).show(ui) {
            self.open_artwork_import();
        }

        menu::separator(ui);
        let can_save = self.can_save_project();
        if IN_BROWSER {
            if MenuItem::new("Download Project…").named("file:download").icon(MenuIcon::Download).enabled(can_save).show(ui) {
                self.primary_save(ui.ctx());
            }
        } else {
            let save_shortcut = self.keymap.display_or_empty(keymap::FILE_SAVE);
            if MenuItem::new("Save").named("file:save").icon(MenuIcon::Save).shortcut(&save_shortcut).enabled(can_save).show(ui) {
                self.primary_save(ui.ctx());
            }
            let save_as_shortcut = self.keymap.display_or_empty(keymap::FILE_SAVE_AS);
            if MenuItem::new("Save As…").named("file:save_as").icon(MenuIcon::Save).shortcut(&save_as_shortcut).enabled(can_save).show(ui) {
                self.dialog = Dialog::SaveEncoding;
            }
            #[cfg(not(target_arch = "wasm32"))]
            if MenuItem::new("Archive Project Folder…")
                .named("file:archive_folder")
                .icon(MenuIcon::Save)
                .enabled(can_save && self.files.archive_source(&self.session).is_some())
                .show(ui)
            {
                self.dialog = Dialog::ArchiveFolder { trash_source: false };
            }
            #[cfg(not(target_arch = "wasm32"))]
            if MenuItem::new("Version History…").named("file:versions").enabled(file_ready && self.can_show_versions()).show(ui) {
                self.message = self.show_versions(ui.ctx()).err();
            }
        }
        if MenuItem::new("Export Schematic PDF…").named("file:export_schematic_pdf").enabled(self.can_export_schematic_pdf()).show(ui) {
            self.open_schematic_pdf();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if MenuItem::new("Export EasyEDA Pro Schematic…").named("file:export_easyeda_schematic").enabled(self.can_export_easyeda()).show(ui) {
            self.export_easyeda_schematic(ui.ctx());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if MenuItem::new("Export EasyEDA Pro Board…").named("file:export_easyeda_board").enabled(self.can_export_easyeda_board()).show(ui) {
            self.export_easyeda_board(ui.ctx());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if MenuItem::new("Export STEP…").named("file:export_step").enabled(self.can_export_step()).show(ui) {
            self.open_step_export();
        }

        menu::separator(ui);
        if MenuItem::new("Close Project").named("file:close_project").enabled(self.can_close_document()).show(ui) {
            self.message = self.request_close_document(ui.ctx()).err();
        }
        if self.command_row(ui, "project.rename", "…", "", MenuIcon::Rename) {
            self.ask_name("project.rename");
        }
        if MenuItem::new("Project Lifecycle…").enabled(!self.home && file_ready && self.session.project().is_some()).show(ui) {
            self.open_project_lifecycle();
        }

        if !self.home {
            let tabs = self.arrangements.tabs();
            if let Some(intent) = pcbcraft_chrome::arrangements::menu(ui, &tabs, self.arrangements.active()) {
                self.arrangement_intent(ui.ctx(), intent);
            }
        }

        // SolidCraft ends File with Preferences and Keyboard Shortcuts, above Quit.
        menu::separator(ui);
        let preferences_shortcut = self.keymap.display_or_empty(keymap::FILE_PREFERENCES);
        if MenuItem::new("Preferences…").named("file:preferences").icon(MenuIcon::Settings).shortcut(&preferences_shortcut).show(ui) {
            self.open_preferences();
        }
        if MenuItem::new("Keyboard Shortcuts…").named("file:keyboard_shortcuts").icon(MenuIcon::Keyboard).show(ui) {
            self.open_preferences_with(preferences::PreferencesWindow::at_shortcuts);
        }
        // The browser keeps its own Ctrl+K, so this row and the ribbon control open command search there.
        let search_shortcut = self.command_search_shortcut();
        if MenuItem::new("Search Commands…").icon(MenuIcon::Search).shortcut(&search_shortcut).show(ui) {
            self.open_command_search(ui.ctx());
        }
        if !IN_BROWSER {
            let quit_shortcut = self.keymap.display_or_empty(keymap::FILE_QUIT);
            if MenuItem::new("Quit").named("file:quit").icon(MenuIcon::Close).shortcut(&quit_shortcut).show(ui) {
                self.request_project_close(ui.ctx());
            }
        }
    }

    /// The selected symbol's shown reference, if it still exists.
    fn selected_reference(&self) -> Option<String> {
        let project = self.views.active.snapshot(&self.session)?;
        let id = self.views.active.schematic.selection.single_symbol()?;
        project.symbols().iter().find(|symbol| symbol.id() == id).map(|symbol| project.reference(symbol))
    }

    /// Rotate, delete, edit fields, open the symbol component's footprint chooser or the pin label
    /// form, or pick up a symbol with its wires attached (Grab) or disconnected (DisconnectMove).
    /// Pickup stays view-only until a click commits it; deleting clears selection and failures show in status.
    fn edit_selected(&mut self, action: SymbolAction) {
        if self.views.active.workspace != Workspace::Schematic {
            return;
        }
        self.views.sync(&self.session);
        let Some(id) = self.views.active.schematic.selection.single_symbol().map(str::to_owned) else { return };
        let revision = self.session.revision();
        match action {
            SymbolAction::Grab | SymbolAction::DisconnectMove => {
                if let Some(symbol) =
                    self.views.active.snapshot(&self.session).and_then(|project| project.symbols().iter().find(|symbol| symbol.id() == id).cloned())
                {
                    self.clear_active_placement_notice();
                    self.views.active.schematic.tool = Some(Tool::Move {
                        symbol: symbol.clone(),
                        turns: 0,
                        offset: egui::Vec2::ZERO,
                        revision,
                        disconnect: matches!(action, SymbolAction::DisconnectMove),
                        pickup: true,
                    });
                }
            }
            SymbolAction::Rotate(turn) => {
                self.run(ROTATE_SYMBOL, &json!({"symbol": id, "clockwise": turn == QuarterTurn::Clockwise, "expected_revision": revision}))
            }
            SymbolAction::Mirror(axis) => self.run(MIRROR_SYMBOL, &json!({"symbol": id, "axis": axis.as_str(), "expected_revision": revision})),
            SymbolAction::Delete => {
                self.run(DELETE_SYMBOL, &json!({"symbol": id, "expected_revision": revision}));
                if self.message.is_none() {
                    self.select(Selection::default());
                }
            }
            SymbolAction::LabelPins => self.begin_label_pins(),
            SymbolAction::SwapUnit => self.begin_unit_swap(),
            SymbolAction::AssignFootprint => {
                let component = self
                    .views
                    .active
                    .snapshot(&self.session)
                    .and_then(|p| p.symbols().iter().find(|s| s.id() == id).and_then(|s| p.component(s)).map(|c| c.id()));
                self.begin_footprint_assignment(component);
            }
            SymbolAction::EditFields => {
                if let Some(edit) = self.read_property_edit() {
                    self.dialog = Dialog::EditFields(Box::new(edit));
                }
            }
        }
    }

    /// Run a wire menu row through the shared commands at the revision the menu opened on, so an
    /// edit made meanwhile (by an agent, say) makes it fail visibly instead of hitting the wrong
    /// leg. A successful edit clears the selection, whose wire may no longer exist. Select Wire
    /// only widens the local selection and Clean Up only opens its review; both are ignored
    /// if their captured revision is stale. Detach Branch opens a revision-bound review without
    /// editing and returns before the shared edit path, reporting a stale menu instead of using it.
    fn edit_wire(&mut self, action: schematic_canvas::WireAction, leg: &schematic_canvas::LegTarget) {
        use schematic_canvas::WireAction;
        let (command, at) = match action {
            WireAction::Heal => {
                self.run(pcbcraft_engine::HEAL_WIRES, &json!({"items":Selection::one_wire(leg.wire.clone()),"expected_revision":leg.revision}));
                if self.message.is_none() {
                    self.select(Selection::default());
                }
                return;
            }
            WireAction::CleanUp => {
                if leg.revision == self.session.revision() {
                    self.begin_wire_cleanup_with_items(Selection::one_wire(leg.wire.clone()));
                }
                return;
            }
            WireAction::SelectWire => {
                if leg.revision == self.session.revision() {
                    self.select(Selection::one_wire(leg.wire.clone()));
                    self.views.active.schematic.whole_wire_drag = true;
                }
                return;
            }
            WireAction::Slice => match leg.split {
                Some(point) => (pcbcraft_engine::SLICE_WIRE, Some(point)),
                None => return,
            },
            WireAction::Break => (pcbcraft_engine::BREAK_WIRE, Some(leg.inside())),
            WireAction::DetachBranch => {
                self.begin_detach_branch(leg);
                return;
            }
            WireAction::DeleteSegment => (pcbcraft_engine::DELETE_WIRE_SEGMENT, Some(leg.inside())),
            WireAction::Delete => (pcbcraft_engine::DELETE_WIRE, None),
        };
        let mut params = json!({"wire": leg.wire, "expected_revision": leg.revision});
        if let Some(at) = at {
            params["at"] = json!(at);
        }
        self.run(command, &params);
        if self.message.is_none() {
            self.select(Selection::default());
        }
    }

    /// Join two selected wires at the crossing their menu was opened on, through the shared
    /// command at that revision, so an edit made meanwhile fails visibly. Success clears the
    /// selection, whose wires were split at the junction.
    fn join_wires(&mut self, join: &schematic_canvas::JoinTarget) {
        let [wire, other] = &join.wires;
        let mut params = json!({"wire": wire, "other": other, "expected_revision": join.revision});
        if let Some(at) = join.at {
            params["at"] = json!(at);
        }
        self.run(pcbcraft_engine::JOIN_WIRES, &params);
        if self.message.is_none() {
            self.select(Selection::default());
        }
    }

    /// Commit a finished reshape drag through the matching shared command at the revision the
    /// drag began on, so an edit made meanwhile makes it fail visibly. Segments rebind to the
    /// new geometry when unambiguous, otherwise clear; corner/junction edits retain the
    /// grabbed wire or marker selection.
    /// Dropping a junction on an explicit endpoint attaches it; free positions only reshape it.
    fn reshape_wire(&mut self, drag: &schematic_canvas::ReshapeDrag, to: pcbcraft_engine::wire::Anchor, revision: u64) {
        use pcbcraft_engine::wire::{Anchor, Reshape};
        let (command, params) = match (&drag.edit, to) {
            (Reshape::Segment { wire, at }, Anchor::Free(to)) => (
                pcbcraft_engine::MOVE_WIRE_SEGMENT,
                json!({"wire": wire, "at": at, "to": to,
                "connect_ends":drag.connection_ends().iter().map(|id|format!("junction-{id}")).collect::<Vec<_>>()}),
            ),
            (Reshape::Corner { wire, at }, Anchor::Free(to)) => (pcbcraft_engine::MOVE_WIRE_CORNER, json!({"wire": wire, "at": at, "to": to})),
            (Reshape::Junction(id), Anchor::Free(to)) => (pcbcraft_engine::MOVE_JUNCTION, json!({"junction": format!("junction-{id}"), "to": to})),
            (Reshape::Junction(id), Anchor::Existing(_) | Anchor::Split { .. }) => {
                (pcbcraft_engine::ATTACH_JUNCTION, json!({"junction": format!("junction-{id}"), "to": to.inspect()}))
            }
            _ => return,
        };
        let mut params = params;
        params["expected_revision"] = json!(revision);
        let selected_segment = self.views.active.schematic.selected_leg.is_some();
        self.run(command, &params);
        if self.message.is_none() && selected_segment {
            if let (Reshape::Segment { wire, .. }, Anchor::Free(to)) = (&drag.edit, to)
                && let Some(leg) = self
                    .views
                    .active
                    .snapshot(&self.session)
                    .and_then(|project| schematic_canvas::LegTarget::at_model(&project, wire, to, self.session.revision()))
            {
                self.select_leg(leg);
            } else {
                self.select(Selection::default());
            }
        }
    }

    /// Mirror a multi-item selection as one group edit about its center; a lone selected symbol
    /// keeps the single-symbol command. Both are revision-checked and failures show in status.
    fn mirror_selected(&mut self, axis: pcbcraft_engine::schematic::MirrorAxis) {
        if self.views.active.workspace != Workspace::Schematic {
            return;
        }
        let selection = &self.views.active.schematic.selection;
        if selection.len() > 1 || selection.single_text().is_some() || selection.single_graphic().is_some() {
            self.run(
                pcbcraft_engine::MIRROR_ITEMS,
                &json!({"items":self.views.active.schematic.selection,"axis":axis.as_str(),"expected_revision":self.session.revision()}),
            );
        } else {
            self.edit_selected(SymbolAction::Mirror(axis));
        }
    }

    /// Turn a multi-item selection a quarter turn about its center as one
    /// revision-checked `schematic.rotate_items`, as R and Shift+R turn one symbol. A selection of one item
    /// or none changes nothing here; a refusal shows in status and keeps the selection.
    fn rotate_selected(&mut self, turn: QuarterTurn) {
        if self.views.active.workspace != Workspace::Schematic || self.views.active.schematic.selection.len() < 2 {
            return;
        }
        self.run(pcbcraft_engine::ROTATE_ITEMS, &json!({"items":self.views.active.schematic.selection,"clockwise":turn == QuarterTurn::Clockwise,"expected_revision":self.session.revision()}));
    }

    /// Pick up a multi-item selection for a group move from outside the canvas, as the ribbon's
    /// Move does: the group's grid-snapped center follows the pointer once it is over the canvas
    /// and a click places it, cutting contacts outside the selection as M does. Nothing starts
    /// without an editable schematic view, or when the category filters exclude part of the
    /// selection, as M declines then too.
    fn begin_group_move(&mut self) {
        let (Some(source), Some(project)) = (self.views.active.input(&self.session), self.views.active.snapshot(&self.session)) else {
            return;
        };
        let mut items = self.views.active.schematic.selection.clone();
        self.views.active.filters.retain(&mut items, Some(&*project));
        if items.len() < 2 || items != self.views.active.schematic.selection {
            return;
        }
        let Some(origin) = items.grid_center(&project) else { return };
        self.view_click(source, Click::MoveItems { items, origin, pickup: true, disconnect: true });
    }

    /// Delete the selected segment, or the complete item selection when there is no segment.
    /// Both paths use revision-checked shared commands; failures retain the valid selection.
    fn delete_selection(&mut self) {
        if self.views.active.workspace != Workspace::Schematic {
            return;
        }
        if let Some(leg) = self.views.active.schematic.selected_leg.clone() {
            self.edit_wire(schematic_canvas::WireAction::DeleteSegment, &leg);
            return;
        }
        self.run(pcbcraft_engine::DELETE_ITEMS, &json!({"items":self.views.active.schematic.selection,"expected_revision":self.session.revision()}));
        if self.message.is_none() {
            self.select(Selection::default());
        }
    }

    /// Open Preferences on its first page, remembering the current settings for Cancel.
    fn open_preferences(&mut self) {
        self.open_preferences_with(preferences::PreferencesWindow::new);
    }

    /// Open Preferences as `open` does, or, when it is already open, show that page in the open
    /// window so its draft and what Cancel restores survive. A window another dialog displaced
    /// this frame is cancelled first, so the new one does not start from its draft.
    pub(crate) fn open_preferences_with(&mut self, open: fn(Preferences, &keymap::Keymap) -> preferences::PreferencesWindow) {
        self.keymap.stop_capture();
        #[cfg(not(target_arch = "wasm32"))]
        if let Dialog::Agent { return_to, .. } = &mut self.dialog
            && let Some(window) = return_to.take()
        {
            self.dialog = Dialog::Preferences(window);
        }
        if let Dialog::Preferences(window) = &mut self.dialog {
            window.turn_to(open(self.preferences.clone(), &self.keymap));
            return;
        }
        if let Some((kept, seen, shortcuts)) = self.preferences_cancel.take() {
            preferences::cancel_replaced(kept, &seen, &mut self.preferences);
            self.keymap.stop_capture();
            self.keymap.custom = shortcuts;
        }
        self.dialog = Dialog::Preferences(open(self.preferences.clone(), &self.keymap));
    }

    /// Run a Help row: a dialog, Preferences on its Shortcuts page, or the local report draft.
    fn help_action(&mut self, pick: Help) {
        match pick {
            Help::About => self.dialog = Dialog::About,
            Help::Shortcuts => self.open_preferences_with(preferences::PreferencesWindow::at_shortcuts),
            Help::Report => self.open_report(),
            #[cfg(not(target_arch = "wasm32"))]
            Help::CheckUpdates => {
                self.updater.request_manual();
                self.dialog = Dialog::Updates;
            }
            #[cfg(not(target_arch = "wasm32"))]
            Help::UpdateAvailable => self.dialog = Dialog::Updates,
            #[cfg(not(target_arch = "wasm32"))]
            Help::MenuEntry => {
                self.menu_entry.open(false);
                self.dialog = Dialog::MenuEntry;
            }
            #[cfg(not(target_arch = "wasm32"))]
            Help::Connect => self.dialog = Dialog::LocalMcp { error: None, copied: false },
        }
    }

    /// Open a new report draft with technical details from the current screen.
    fn open_report(&mut self) {
        let mut draft = issue_report::Draft::new(self.report_details());
        draft.host = self.views.host;
        self.dialog = Dialog::Report(Box::new(draft));
    }

    /// The editor window that owns the open reporter, form or command search: the one
    /// that opened it. Other windows' app bars stay disabled meanwhile, so they can't replace it.
    /// Command search falls back to the main window once its originating editor is closed.
    fn window_dialog_host(&self) -> Option<editor_layout::HostId> {
        match &self.dialog {
            Dialog::Report(draft) => Some(draft.host),
            Dialog::LibrarySimulationModel(draft) => self.views.owner(draft.view),
            Dialog::Statistics(report) => self.views.owner(report.view),
            Dialog::Mass(report) => self.views.owner(report.view),
            Dialog::FabricationCheck(edit) => self.views.owner(edit.view),
            Dialog::ArtworkImport(edit) => self.views.owner(edit.view),
            Dialog::TestPoints(edit) => self.views.owner(edit.view),
            Dialog::CopyLayout(edit) => self.views.owner(edit.view),
            Dialog::OutlinePreview { view, .. } => self.views.owner(*view),
            Dialog::ArrangeCircle(edit) => self.views.owner(edit.view),
            Dialog::FootprintArray(edit) => self.views.owner(edit.view),
            Dialog::Decoupling(edit) => self.views.owner(edit.view()),
            Dialog::Waive(draft) => self.views.owner(draft.view),
            Dialog::SchematicPdf(edit) => self.views.owner(edit.view),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::StepExport(edit) => self.views.owner(edit.view),
            Dialog::BoardRenumber(edit) => self.views.owner(edit.source.view()),
            Dialog::StraightenTracks(edit) => self.views.owner(edit.source.view()),
            Dialog::Fanout(edit) => self.views.owner(edit.source.view()),
            Dialog::CommandSearch(search) => search.view.and_then(|view| self.views.owner(view)),
            _ => None,
        }
    }

    /// The window that draws the open dialog: its owning view's or initiating window when the
    /// dialog has one, as the editor frames route it, otherwise the main window. Compiled for
    /// every target because the shared editor frame routes dialogs through it.
    pub(crate) fn dialog_host(&self) -> editor_layout::HostId {
        let owned = self
            .arrangement_dialog_host()
            .or_else(|| self.rule_dialog_host())
            .or_else(|| match &self.dialog {
                Dialog::BoardProperties(edit) => self.views.owner(edit.source.view()),
                Dialog::OutlineCorners(edit) => self.views.owner(edit.source.view()),
                Dialog::SelectMatching(edit) => self.views.owner(edit.source.view()),
                Dialog::Code(edit) => self.views.owner(edit.source.view()),
                Dialog::ReplaceText(edit) => self.views.owner(edit.source.view()),
                Dialog::LabelPins(edit) => self.views.owner(edit.source.view()),
                Dialog::UnitSwap(edit) => self.views.owner(edit.source.view()),
                Dialog::ViewPreset(edit) => self.views.owner(edit.view),
                _ => None,
            })
            .or_else(|| self.copper_pour_host())
            .or_else(|| self.paste_options_host())
            .or_else(|| self.board_paste_options_host())
            .or_else(|| self.external_paste_options_host());
        let owned = owned.or_else(|| self.render_browse_host());
        owned.or_else(|| self.window_dialog_host()).unwrap_or(self.views.main)
    }

    /// Technical details for a new report: version, host, screen and whether a project is open.
    /// The screen is Home or the title of the workspace drawn in the bound host, including the
    /// library, manufacturing, render and definition editors that cover the schematic or board.
    /// Status messages are left out: they can name files, projects, nets or parts.
    fn report_details(&self) -> String {
        let host = if IN_BROWSER { "browser".to_owned() } else { format!("desktop ({}, {})", std::env::consts::OS, std::env::consts::ARCH) };
        let key = self.workspace_key();
        let screen = if self.home { "Home" } else { WORKSPACES.entries.iter().find(|entry| entry.id == key).map_or(key, |entry| entry.title) };
        let project = if self.session.project().is_some() { "open" } else { "none" };
        format!("PCBCraft {}\nHost: {host}\nScreen: {screen}\nProject: {project}", display_version())
    }

    /// Save/download availability belongs to the whole open project, even if the active view's
    /// sheet was deleted. A pending file operation still prevents starting another save.
    fn can_save_project(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.fabrication_exports.package_busy() {
            return false;
        }
        !self.files.busy() && self.session.project().is_some()
    }

    /// Save the current desktop file or choose the encoding for a browser download.
    fn primary_save(&mut self, ctx: &egui::Context) {
        if IN_BROWSER {
            self.dialog = Dialog::SaveEncoding;
        } else {
            self.save_project_file(None, ctx);
        }
    }

    /// Report the open project's name and save state for the shared app bar.
    fn project_title(&self) -> Option<(String, bool)> {
        self.session.project().map(|project| (project.name.clone(), self.files.dirty(&self.session)))
    }

    /// Show the project's title and unsaved state beside the Home, file and history actions.
    /// Undo and Redo dispatch through the same engine commands as their keyboard shortcuts.
    /// The version and bug report are shown when the app bar has space, and About from 380 points.
    /// Disabling application actions leaves the integrated native window controls available.
    fn app_bar(&mut self, ui: &mut Ui, actions_enabled: bool) {
        let project = self.project_title();
        let title = project.as_ref().map(|(name, dirty)| (name.as_str(), *dirty));
        let mut picked = Utilities::default();
        let mut home = false;
        let assistant = self.assistant_toolbar();
        let update = self.update_version_owned();
        let menu_entry = self.menu_entry_available();
        let preferences_shortcut = self.keymap.display_or_empty(keymap::FILE_PREFERENCES);
        let assistant_shortcut = self.keymap.display_or_empty(keymap::ASSISTANT_TOGGLE);
        let draw_views = self.view_controls();
        let mut strip = None;
        shell::app_bar(
            ui,
            title,
            self.integrated_titlebar,
            actions_enabled,
            |ui| home = menu::quick_action(ui, MenuIcon::Home, "Home", "", true).clicked(),
            |ui| {
                menu::file(ui, |ui| self.file_menu(ui));
                let (save_icon, save_label, save_key) = if IN_BROWSER {
                    (MenuIcon::Download, "Download Project", String::new())
                } else {
                    (MenuIcon::Save, "Save Project", self.keymap.display_or_empty(keymap::FILE_SAVE))
                };
                if menu::quick_action(ui, save_icon, save_label, &save_key, self.can_save_project()).clicked() {
                    self.primary_save(ui.ctx());
                }
                for (command, icon, label, action_id) in
                    [("edit.undo", MenuIcon::Undo, "Undo", keymap::EDIT_UNDO), ("edit.redo", MenuIcon::Redo, "Redo", keymap::EDIT_REDO)]
                {
                    let shortcut = self.keymap.display_or_empty(action_id);
                    if menu::quick_action(ui, icon, label, &shortcut, self.session.available(command)).clicked() {
                        self.run(command, &Value::Null);
                        self.repaint_editors(ui.ctx());
                    }
                }
            },
            |ui| strip = draw_views(ui),
            |ui, width| picked = utilities(ui, width, assistant, update.as_deref(), menu_entry, &preferences_shortcut, &assistant_shortcut),
        );
        if let Some(action) = strip {
            self.strip_action(ui.ctx(), action);
        }
        self.apply_utilities(ui.ctx(), picked);
        if home {
            self.show_home();
        }
    }

    /// Whether Help offers the application menu entry: only a running Linux AppImage can add itself.
    fn menu_entry_available(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.menu_entry.available();
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Snapshot the offer before the app bar borrows the app for its file actions.
    fn update_version_owned(&self) -> Option<String> {
        #[cfg(not(target_arch = "wasm32"))]
        return self.updater.available_version().map(str::to_owned);
        #[cfg(target_arch = "wasm32")]
        None
    }

    /// The Assistant's app-bar state where this host supports it and the toolbar preference
    /// shows it: whether its view is open in the workspace, and whether an agent is answering.
    fn assistant_toolbar(&self) -> Option<(bool, pcbcraft_chrome::assistant::Status)> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.assistant.toolbar_visible() {
            let (open, status) = self.assistant.toolbar_state();
            return Some((open && !self.home, status));
        }
        None
    }

    /// Act on the utilities picked this frame: the Assistant toggles on its own, and Preferences
    /// wins over a Help row.
    fn apply_utilities(&mut self, ctx: &egui::Context, picked: Utilities) {
        #[cfg(not(target_arch = "wasm32"))]
        if picked.assistant {
            self.toggle_assistant(ctx);
        }
        if picked.preferences {
            self.open_preferences();
        } else if let Some(pick) = picked.help {
            self.help_action(pick);
        }
    }

    /// Open the Assistant from Home in the workspace. In the workspace, toggle its visibility.
    #[cfg(not(target_arch = "wasm32"))]
    fn toggle_assistant(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.home) {
            self.assistant.open(ctx);
        } else {
            self.assistant.toggle(ctx);
        }
    }

    /// Draw the main host's Assistant over `workspace`, serve its chat, and open the settings
    /// it asks for. Every workspace calls this, so the toolbar toggle works wherever it shows.
    #[cfg(not(target_arch = "wasm32"))]
    fn host_assistant(&mut self, ctx: &egui::Context, workspace: Option<egui::Rect>, can_edit: bool, has_document: bool) {
        let workspace = workspace.map(|bounds| assistant::Workspace { bounds, integrated_titlebar: self.integrated_titlebar });
        self.assistant.show(ctx, workspace, &self.session, can_edit, has_document, &self.keymap);
        self.serve_chat(ctx);
        if let Some(request) = self.assistant.take_settings_request() {
            self.open_assistant_settings_with_ctx(ctx, request);
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        }
    }

    /// Exercise the same dialog replacement in tests that have no viewport to repaint.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    fn open_assistant_settings(&mut self, request: assistant::SettingsRequest) {
        self.open_assistant_settings_with_ctx(&egui::Context::default(), request);
    }

    /// A popped-out Assistant bypasses the displaced dialog's close handler. Retire any remap or
    /// board setup review or Detach Branch mark and repaint affected editors through the host context.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_assistant_settings_with_ctx(&mut self, ctx: &egui::Context, request: assistant::SettingsRequest) {
        self.dismiss_library_pin_remap();
        self.dismiss_board_setup();
        self.dismiss_detach_branch(ctx);
        match request {
            assistant::SettingsRequest::Settings => self.open_preferences_with(preferences::PreferencesWindow::at_ai),
            assistant::SettingsRequest::Add(form) => {
                self.keymap.stop_capture();
                let return_to = match std::mem::replace(&mut self.dialog, Dialog::None) {
                    Dialog::Preferences(window) => Some(window),
                    Dialog::Agent { return_to, .. } => return_to,
                    _ => None,
                };
                self.dialog = Dialog::Agent { form, return_to };
            }
        }
    }

    /// Route the Assistant toggle and report whether its chat owns the canvas keys. Exact
    /// bindings on the actions in `ignore` (those the current workspace never dispatches) do not
    /// block modifier-tolerant matching of the Assistant chords.
    #[cfg(not(target_arch = "wasm32"))]
    fn assistant_shortcuts(&mut self, ctx: &egui::Context, ignore: &[&str]) -> bool {
        if !matches!(self.dialog, Dialog::None) || !self.assistant.enabled() {
            return false;
        }
        // A plain-key toggle binding never takes a key from a focused text editor; the default
        // command chord still toggles while editing.
        if self.keymap.consume_unless_typing_ignoring(ctx, keymap::ASSISTANT_TOGGLE, ctx.egui_wants_keyboard_input(), ignore) {
            self.toggle_assistant(ctx);
            return true;
        }
        !self.home && self.assistant.shortcuts(ctx, &self.keymap, ignore)
    }

    /// Render task-oriented tabs for the focused workspace, preserving stable saved slots.
    /// Unsupported slots fall back to its first tab; quick actions use the focused view.
    fn ribbon(&mut self, ui: &mut Ui) -> Option<workspace::RibbonBackground> {
        use workspace::{RibbonTool, ToolIcon};
        let simulation = self.views.active.is_simulation();
        let current = self.views.active.workspace;
        let board = current == Workspace::Board;
        let order: &[usize] = if simulation {
            &SIMULATION_TAB_ORDER
        } else if board {
            &ribbon::BOARD_TAB_ORDER
        } else {
            &ribbon::TAB_ORDER
        };
        let mut tab = order.iter().position(|slot| *slot == self.ribbon_tab).unwrap_or(0);
        let entries = self.workspace_entries();
        let tabs: &[&str] = if simulation {
            &SIMULATION_RIBBON_TABS
        } else if board {
            &BOARD_RIBBON_TABS
        } else {
            &RIBBON_TABS
        };
        let has_project = self.session.project().is_some();
        // Keep Fit beside Search commands when the active tab's commands fold away.
        let quick = [RibbonTool {
            icon: ToolIcon::Fit,
            label: "Fit",
            description: if board { "Fit board" } else { "Fit schematic" },
            shortcut: "",
            enabled: has_project,
            active: false,
            menu_check: None,
        }];
        let search = self.command_search_shortcut();
        let response = workspace::ribbon_with_controls(
            ui,
            if simulation { "Simulation" } else { current.title() },
            tabs,
            &mut tab,
            workspace::RibbonLayout {
                workspaces: workspace::Workspaces { entries: &entries, search: Some(&search), ..WORKSPACES },
                quick: &quick,
                pinned_fields: if board { self.pinned_board_fields() } else { 0 },
                controls_label: if board && self.views.active.board.tracks.tune.tool { "Layer & tuning" } else { "Layer & sizes" },
            },
            |ui, section| match section {
                workspace::RibbonSection::Commands(shown) => {
                    let slot = order[shown];
                    #[cfg(not(target_arch = "wasm32"))]
                    if simulation && slot == RUN_SIMULATION_TAB {
                        self.simulation_run_tab(ui);
                        return;
                    }
                    if slot == VIEW_TAB {
                        self.view_tab(ui);
                    } else if board && slot != 3 {
                        self.board_tab(ui, slot);
                    } else {
                        self.ported_ribbon_tab(ui, slot);
                    }
                }
                workspace::RibbonSection::Controls { compact } => self.board_ribbon_controls(ui, compact),
            },
        );
        self.ribbon_tab = order[tab];
        if response.quick.is_some() {
            self.fit_view(self.views.active.id());
        }
        if response.search {
            self.open_command_search(ui.ctx());
        }
        if let Some(pick) = response.workspace {
            self.pick_workspace(ui.ctx(), pick);
        }
        response.background
    }

    /// How many fields [`Self::board_ribbon_controls`] draws in the PCB ribbon's controls area,
    /// so the ribbon reserves room for each: the layer, then the track width and via size, plus the
    /// corner radius while the track tool is armed and the via net while the via tool is. While
    /// Route › Pair or Track group is armed it is the layer and that tool's width, gap and corner
    /// radius, plus a group's gap within pairs and its wide gap while it has such nets. While
    /// Route › Tune length is armed it is the layer and the meander's spacing and bump sides.
    fn pinned_board_fields(&self) -> usize {
        let tracks = &self.views.active.board.tracks;
        if tracks.bundle.tool {
            4 + usize::from(tracks.bundle.has_pairs()) + usize::from(tracks.bundle.has_wide())
        } else if tracks.tune.tool {
            3
        } else if tracks.pair.tool {
            4
        } else {
            3 + usize::from(tracks.tool) + usize::from(tracks.via_tool)
        }
    }

    /// The View tab: control the workspace grid, PCB dimension and relation display, contextual
    /// panels, navigation and editor layout. Each group's caption also lists its actions in a
    /// menu, with check marks for the toggles.
    fn view_tab(&mut self, ui: &mut Ui) {
        use workspace::{RibbonTool, ToolIcon};

        let has_project = self.session.project().is_some();
        let schematic = self.views.active.workspace == Workspace::Schematic;
        let parts = schematic && self.session.available(PLACE_SYMBOL);
        // PCB Layout lists a board's nets, so it needs a board this view can resolve.
        let board_nets = self.views.active.workspace == Workspace::Board
            && !self.views.active.auxiliary()
            && self.session.project().zip(self.views.active.board.target).is_some_and(|(project, target)| project.board_view(target).is_some());
        let grid = [RibbonTool {
            icon: ToolIcon::Grid,
            label: "Grid",
            description: "Show grid",
            shortcut: "",
            enabled: has_project,
            active: self.preferences.grid_visible(!schematic),
            menu_check: Some(pcbcraft_chrome::menu::CheckKind::Toggle),
        }];
        // PCB Layout lists the board's placement dimensions, relations and test points as menu
        // rows, so the ribbon row keeps its width.
        let board = &self.views.active.board;
        let overlays = [
            RibbonTool {
                icon: ToolIcon::Measure,
                label: "Show dimensions",
                description: "Show placement dimensions",
                shortcut: "",
                enabled: board_nets,
                active: board.dimensions_visible(),
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Align,
                label: "Show relations",
                description: "Show alignment relations",
                shortcut: "",
                enabled: board_nets,
                active: board.relations_visible(),
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Pad,
                label: "Show test points",
                description: "Show marked test points",
                shortcut: "",
                enabled: board_nets,
                active: board.test_points_visible(),
                menu_check: Some(CheckKind::Toggle),
            },
        ];
        let overlays: &[RibbonTool<'_>] = if schematic { &[] } else { &overlays };
        match workspace::ribbon_group_with_menu(ui, "Display", &grid, overlays) {
            Some(0) => self.preferences.set_grid_visible(!schematic, !self.preferences.grid_visible(!schematic)),
            Some(1) => {
                let board = &mut self.views.active.board;
                board.set_dimensions_visible(!board.dimensions_visible());
            }
            Some(2) => {
                let board = &mut self.views.active.board;
                board.set_relations_visible(!board.relations_visible());
            }
            Some(3) => {
                let board = &mut self.views.active.board;
                board.set_test_points_visible(!board.test_points_visible());
            }
            _ => {}
        }
        workspace::ribbon_separator(ui);
        let panels = [
            RibbonTool {
                icon: ToolIcon::Browser,
                label: "Browser",
                description: "Toggle Browser",
                shortcut: "",
                enabled: has_project,
                active: has_project && self.browser.open,
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Symbol,
                label: "Parts Catalog",
                description: "Open Parts Catalog",
                shortcut: "",
                enabled: parts,
                active: parts && self.parts.open,
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Nets,
                label: "Nets",
                description: "Toggle Net Inspector",
                shortcut: "",
                // PCB Layout lists the board's nets with their per-view ratsnest toggles.
                enabled: has_project && (schematic || board_nets),
                active: has_project && self.net_inspector.open,
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Shared("drawing_note"),
                label: "Comments",
                description: "Toggle Comments",
                shortcut: "",
                enabled: has_project && (schematic || board_nets),
                active: has_project && self.comments.open,
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Settings,
                label: "Properties",
                description: "Toggle Properties",
                shortcut: "",
                enabled: has_project && (schematic || board_nets),
                active: self.panel_open(Panel::Properties),
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Select,
                label: "Selection filters",
                description: "Toggle Selection filters",
                shortcut: "",
                enabled: has_project,
                active: self.views.active.filters_open,
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Zone,
                label: "Pours",
                description: "Toggle Pour Inspector",
                shortcut: "",
                enabled: has_project && board_nets,
                active: has_project && board_nets && self.views.active.board.pour_inspector.open,
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Sheet,
                label: "Layers",
                description: "Toggle Layers",
                shortcut: "",
                enabled: has_project && board_nets,
                active: board_nets && !self.views.active.board.layers_panel_hidden,
                menu_check: Some(CheckKind::Toggle),
            },
        ];
        let toggled = match workspace::ribbon_group(ui, "Panels", &panels) {
            Some(0) => Some(Panel::Browser),
            Some(1) => Some(Panel::Parts),
            Some(2) => Some(Panel::Nets),
            Some(3) => Some(Panel::Comments),
            Some(4) => Some(Panel::Properties),
            Some(5) => Some(Panel::Filters),
            Some(6) => Some(Panel::Pours),
            Some(7) => Some(Panel::Layers),
            _ => None,
        };
        if let Some(panel) = toggled
            && let Err(error) = self.set_panel(ui.ctx(), panel, !self.panel_open(panel))
        {
            self.message = Some(error);
        }
        workspace::ribbon_separator(ui);
        // Zoom steps and Zoom to selection drive the sheet or board camera; other panes keep Fit.
        let active = &self.views.active;
        let canvas = has_project && !active.auxiliary();
        let selected = canvas && active.any_selected();
        let tool =
            |icon, label, description, shortcut, enabled| RibbonTool { icon, label, description, shortcut, enabled, active: false, menu_check: None };
        let mut navigate = vec![tool(ToolIcon::ZoomSelection, "Zoom to selection", "Zoom to selection", "", selected)];
        // Fit stays in the Navigate menu as well as the fixed ribbon header.
        let menu = [
            tool(ToolIcon::Fit, "Fit", if schematic { "Fit schematic" } else { "Fit board" }, "", has_project),
            tool(ToolIcon::ZoomIn, "Zoom in", "Zoom in", if schematic { "+" } else { "" }, canvas),
            tool(ToolIcon::ZoomOut, "Zoom out", "Zoom out", if schematic { "-" } else { "" }, canvas),
        ];
        if !schematic {
            navigate.push(RibbonTool {
                icon: ToolIcon::FlipView,
                label: "Flip view",
                description: "View the board from below",
                shortcut: "",
                enabled: self.session.project().and_then(|project| project.board_target()).is_some(),
                active: self.views.active.camera.mirrored(),
                menu_check: Some(pcbcraft_chrome::menu::CheckKind::Toggle),
            });
        }
        let shown = navigate.len();
        match workspace::ribbon_group_with_menu(ui, "Navigate", &navigate, &menu) {
            Some(0) => self.message = self.zoom_to_selection(ui.ctx(), self.views.active.id()).err(),
            Some(1) if !schematic => {
                let camera = &mut self.views.active.camera;
                camera.set_mirrored(!camera.mirrored());
            }
            Some(index) if index == shown => self.fit_view(self.views.active.id()),
            Some(index) if index > shown => self.views.active.camera.zoom_step(if index == shown + 1 { 1 } else { -1 }),
            _ => {}
        }
        workspace::ribbon_separator(ui);
        // The same Preferences dialog as File → Preferences…, opened at the view options. The
        // description stays platform-neutral because it names the button's live MCP target. No
        // shortcut is shown: Command+Comma opens Preferences at its first page, not this one.
        let mut editors = vec![
            RibbonTool {
                icon: ToolIcon::SplitView,
                label: "Split",
                description: "Split editor views",
                shortcut: "",
                enabled: has_project,
                active: self.views.is_split(),
                menu_check: Some(CheckKind::Toggle),
            },
            RibbonTool {
                icon: ToolIcon::Settings,
                label: "Preferences",
                description: "Open Preferences at the view options",
                shortcut: "",
                enabled: true,
                active: false,
                menu_check: None,
            },
        ];
        if !IN_BROWSER {
            editors.push(RibbonTool {
                icon: ToolIcon::EditorWindow,
                label: if self.views.host != self.views.main { "Dock" } else { "Detach" },
                description: if self.views.host != self.views.main { "Dock editor view" } else { "Detach active editor view" },
                shortcut: "",
                enabled: has_project,
                active: false,
                menu_check: None,
            });
            editors.push(RibbonTool {
                icon: ToolIcon::EditorWindow,
                label: "New window",
                description: "Open another editor window",
                shortcut: "",
                enabled: has_project,
                active: false,
                menu_check: None,
            });
        }
        match workspace::ribbon_group(ui, "Editors", &editors) {
            Some(0) => self.split_editors(ui.ctx(), !self.views.is_split()),
            Some(1) => self.open_preferences_with(preferences::PreferencesWindow::at_views),
            Some(2) => self.toggle_editor_window(ui.ctx()),
            Some(3) => self.open_editor_window(ui.ctx()),
            _ => {}
        }
    }

    /// Select and center a Browser pick only in its originating view and revision. Selection is
    /// view state, so the project and its revision are unchanged; stale picks do not move a camera.
    /// Returns whether the pick was selected; selection filters can exclude it.
    fn show_pick(&mut self, source: ViewInput, pick: project_browser::Pick) -> bool {
        if self.views.active.workspace != Workspace::Schematic
            || self.home
            || !matches!(self.dialog, Dialog::None)
            || !self.views.active.accepts(source, &self.session)
        {
            return false;
        }
        self.select(if pick.wire { Selection::one_wire(pick.id) } else { Selection::one_symbol(pick.id) });
        self.views.active.camera.center_on(pick.at);
        !self.views.active.schematic.selection.is_empty()
    }

    /// Apply a Browser intent after deferred view validation. Only the originating pane
    /// navigates; object picks then use the existing selection coordinator and camera methods.
    /// Invalid targets select nothing, and native render slots return to the main host. A zoomed
    /// pick that was selected asks the view's camera to frame it once its canvas geometry settles;
    /// navigation before then cancels that request.
    fn apply_browser_action(&mut self, ctx: &egui::Context, source: ViewId, action: project_browser::Action) {
        use project_browser::Action;
        if let Action::ManageSheet { command, sheet } = action {
            self.begin_sheet_edit(source, command, sheet);
            return;
        }
        if action == Action::UpdatePcb {
            self.message = self.begin_board_update(source).err();
            return;
        }
        if action == Action::RenumberReferences {
            self.message = self.begin_board_renumber(source).err();
            return;
        }
        if let Action::SetPage { sheet, paper, orientation } = action {
            let params =
                json!({"sheet":sheet.id(),"paper":paper.as_str(),"orientation":orientation.as_str(),"expected_revision":self.session.revision()});
            self.run(pcbcraft_engine::sheets::page::SET_PAGE, &params);
            return;
        }
        if let Action::SetTemplate { sheet, template } = action {
            let params = json!({"sheet":sheet.id(),"template":template,"expected_revision":self.session.revision()});
            self.run(pcbcraft_engine::sheets::page::SET_TEMPLATE, &params);
            return;
        }
        let Some(project) = self.session.project() else {
            return;
        };
        let valid = match &action {
            Action::CloseProject
            | Action::ManageSheet { .. }
            | Action::SetPage { .. }
            | Action::SetTemplate { .. }
            | Action::UpdatePcb
            | Action::RenumberReferences => false,
            Action::HighlightNet { board, membership } => {
                project.board_view(*board).is_some_and(|view| view.net_membership_name(*membership).is_some())
            }
            Action::ActivateLayer { board, id } => {
                project.board_view(*board).is_some_and(|view| view.layers().iter().any(|layer| layer.id.to_string() == *id))
            }
            Action::OpenDocument(_) => true,
            Action::Inspection { source, .. } => match source {
                pcbcraft_engine::board::correspondence::Source::Terminal(target) => {
                    project.for_sheet(target.sheet).is_some_and(|sheet| sheet.terminal_position(target.terminal).is_some())
                }
                pcbcraft_engine::board::correspondence::Source::Pad(target) => {
                    project.board_view(target.board).and_then(|board| crate::inspection_selection::pad(board, target.pad)).is_some()
                }
            },
            Action::Schematic { sheet, pick, .. } => project.for_sheet(*sheet).is_some_and(|project| {
                if pick.wire {
                    project.wires().iter().any(|wire| wire.id() == pick.id)
                } else {
                    project.symbols().iter().any(|symbol| symbol.id() == pick.id)
                }
            }),
            Action::Zone { board, id, .. } => project.board_view(*board).is_some_and(|view| view.zones().iter().any(|z| z.id == *id)),
            Action::Footprint { board, id, .. } => {
                project.board_view(*board).is_some_and(|board| board.footprint_ids().any(|footprint| footprint == *id))
            }
        };
        if !valid {
            return;
        }
        let Some(view) = action.target().and_then(|target| self.views.open_document(source, target, &self.session)) else {
            return;
        };
        self.views.bind(view);
        match action {
            Action::OpenDocument(_)
            | Action::CloseProject
            | Action::ManageSheet { .. }
            | Action::SetPage { .. }
            | Action::SetTemplate { .. }
            | Action::UpdatePcb
            | Action::RenumberReferences => {}
            Action::Schematic { pick, zoom, .. } => {
                if let Some(source) = self.views.active.input(&self.session) {
                    let at = pick.at;
                    let selected = self.show_pick(source, pick);
                    self.views.active.camera.request_center(at);
                    if zoom && selected {
                        self.frame_browser_pick(ctx);
                    }
                }
            }
            Action::HighlightNet { membership, .. } => {
                self.message = self
                    .views
                    .set_net_probe(view, &self.session, Some(net_highlight::Source::Board(membership)), self.preferences.selection_follow)
                    .err();
                self.repaint_editors(ctx);
            }
            Action::ActivateLayer { id, .. } => {
                self.views.active.board.set_layer(&id, true, None);
                self.repaint_editors(ctx);
            }
            Action::Inspection { source, modifiers } => self.pick_browser_inspection(source, modifiers),
            Action::Zone { board, id, zoom } => {
                let active = &self.views.active;
                if let Some(zone) = project.board_view(board).and_then(|view| view.zones().iter().find(|zone| zone.id == id))
                    && active.filters.zones
                    && !board_clipboard::busy(&active.board)
                    && zone.layers.iter().any(|layer| !active.board.hidden_layers.contains(&layer.to_string()))
                {
                    let center = pcbcraft_engine::board::fill::pour_center(zone, None).or_else(|| zone.points.first().copied());
                    self.select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
                        zones: std::collections::BTreeSet::from([id]),
                        ..Default::default()
                    });
                    if zoom {
                        self.frame_browser_pick(ctx);
                    } else if let Some(center) = center {
                        self.views.active.camera.request_center(center);
                    }
                    self.repaint_editors(ctx);
                }
            }
            Action::Footprint { id, at, zoom, .. } => {
                self.views.select_board(std::collections::BTreeSet::from([id.clone()]), &self.session, self.preferences.selection_follow);
                self.views.active.camera.request_center(at);
                // Selection filters can refuse a locked footprint and keep another selection,
                // which Zoom to selection must not frame instead.
                if zoom && self.views.active.board.selection.contains(&id) {
                    self.frame_browser_pick(ctx);
                }
            }
        }
        self.views.bind_main();
    }

    /// Frame the active view's new Browser pick once its canvas settles. The selected objects'
    /// extent is captured now, so a document the pane just opened frames against its own new
    /// geometry, and navigation before then cancels the request like a deferred center.
    fn frame_browser_pick(&mut self, ctx: &egui::Context) {
        let view = &mut self.views.active;
        let bounds = if view.workspace == Workspace::Board {
            let Some(project) = self.session.snapshot() else {
                return;
            };
            let selection = board_clipboard::selection(&view.board, &project);
            view.board
                .target
                .and_then(|target| project.board_view(target))
                .map_or(egui::Rect::NOTHING, |board| view.camera.board_selection_bounds(board, &selection))
        } else {
            view.snapshot(&self.session).map_or(egui::Rect::NOTHING, |project| view.camera.selection_bounds(&project, &view.schematic.selection))
        };
        if view.camera.request_frame(bounds) {
            if view.workspace == Workspace::Board {
                view.board.drc.clear_deferred_frame_hint();
            }
            ctx.request_repaint();
        }
    }

    /// Show the command error or placement hint alongside the project name, and at the right
    /// the focused view's grid spacing, which can be changed there. Home has no canvas, so it
    /// shows no grid. Density annotations follow the visible grid style, independently of snapping.
    /// PCB views report their active tool/layer and explicitly label a hidden active layer.
    /// A mirrored board keeps its orientation label alongside action hints and errors.
    fn status(&mut self, ui: &mut Ui) {
        // Any other schematic tool in the owning view retires a placement advisory, including
        // tools that a canvas drag starts, so ending that tool without an edit does not bring
        // the advisory back.
        if self.views.active.schematic.tool.as_ref().is_some_and(|tool| !matches!(tool, Tool::PlaceSymbol { component: None, .. })) {
            self.clear_active_placement_notice();
        }
        let name = self.session.project().map_or("No project open", |p| p.name.as_str()).to_owned();
        // Show which local copy is open, so two folders/archives of the same project can be told
        // apart without leaving the editor. Read-only: this never derives document identity.
        // The status bar uses a fixed UI font without CJK glyphs, so non-ASCII characters become
        // distinct `\u{...}` escapes: the label rasterises and two paths that differ only there
        // stay distinguishable. `ProjectFiles::location` still keeps the real path for logic.
        #[cfg(not(target_arch = "wasm32"))]
        let location = self.files.location(&self.session).map(|path| status_path(&path));
        #[cfg(target_arch = "wasm32")]
        let location: Option<String> = None;
        let message = self.message.clone();
        let net_warning = self.current_net_warning().map(str::to_owned);
        let cancelable = if matches!(self.dialog, Dialog::None) && !self.home && self.views.active.workspace == Workspace::Board {
            self.cancelable_pour()
        } else {
            None
        };
        let mut cancel_pour = false;
        let mut add_reference = false;
        let mut reset_filters = false;
        let mut place_next_section = false;
        let mut next_section_hovered = false;
        let route_action_view = (!self.home && self.views.active.workspace == Workspace::Board && self.views.active.board.tracks.routing())
            .then_some((self.views.active.id(), !self.views.active.board.tracks.committing()));
        let grid_view = (!self.home && self.session.project().is_some()).then(|| self.views.active.id());
        let mut spacing = self.views.active.camera.snap_nm();
        let mut snap = self.views.active.camera.snap_enabled();
        let grid_workspace = self.views.active.workspace;
        let every = grid::shown_every(self.views.active.camera.snap_step()).unwrap_or(1);
        let grid_style = if !self.preferences.grid_visible(self.views.active.workspace == Workspace::Board) {
            grid::Style::Off
        } else if self.views.active.workspace == Workspace::Board {
            self.preferences.board_grid_style
        } else {
            grid::Style::Dots
        };
        let mut grid_changed = false;
        let mut unit = self.preferences.units;
        // The refusal in the display units, kept as written where a net's name reads like a length.
        let session = &self.session;
        let shown_message = message.as_deref().map(|message| {
            self.status_text.get(message, unit, session.revision(), || session.project().map(status_text::net_names).unwrap_or_default()).to_owned()
        });
        let pointer = self.pointer.filter(|_| grid_view.is_some());
        let units_shortcut = self.keymap.display_or_empty(keymap::VIEW_SWITCH_UNITS);
        let mut board_status =
            self.session.project().and_then(|project| self.views.active.board.target.and_then(|target| project.board_view(target))).and_then(
                |board| {
                    let layers = board.layers();
                    layers.iter().find(|layer| self.views.active.board.active_layer.as_deref() == Some(layer.id.to_string().as_str())).map(|layer| {
                        let name = crate::board_panels::layer_name(layer, &layers);
                        let hidden = self.views.active.board.hidden_layers.contains(&layer.id.to_string());
                        let tool = match self.views.active.board.drawing.tool {
                            Some(board_drawing::Tool::Lines) => "Line · ",
                            Some(board_drawing::Tool::Rectangle) => "Rectangle · ",
                            Some(board_drawing::Tool::Circle) => "Circle · ",
                            Some(board_drawing::Tool::Arc) => "Arc · ",
                            Some(board_drawing::Tool::Code) => "QR code · ",
                            None => "",
                        };
                        format!("{tool}{name}{}", if hidden { " (hidden)" } else { "" })
                    })
                },
            );
        if let Some((input, ratsnest, _)) = &self.views.active.board.ratsnest_cache
            && input.revision == self.session.revision()
            && Some(ratsnest.board) == self.views.active.board.target
        {
            let missing = if ratsnest.missing.is_empty() {
                String::new()
            } else {
                format!(" · {} missing endpoint{}", ratsnest.missing.len(), if ratsnest.missing.len() == 1 { "" } else { "s" })
            };
            // The count stays unfiltered; per-net and per-class filters say how many of them this view hides.
            let board = &self.views.active.board;
            let filtered = if board.ratsnest_nets.is_default() && !board.ratsnest_classes.has_hidden_filter() {
                String::new()
            } else {
                self.session
                    .project()
                    .and_then(|project| project.board_view(ratsnest.board))
                    .and_then(|view| board.airwire_nets.hidden(ratsnest, view, &board.ratsnest_nets, &board.ratsnest_classes))
                    .map_or_else(|| " · ratsnest filtered".to_owned(), |n| format!(" · {n} hidden"))
            };
            board_status = Some(format!(
                "{} · {} airwire{}{filtered}{missing}",
                board_status.as_deref().unwrap_or("Board"),
                ratsnest.lines.len(),
                if ratsnest.lines.len() == 1 { "" } else { "s" }
            ));
        }
        // One shared place for every tool and paste entry point: once a tool, a paste preview or a
        // pending board gesture owns the canvas, an earlier excluded-click hint no longer applies.
        let view = &mut self.views.active;
        if view.schematic.tool.is_some() || view.schematic.clipboard.active() {
            view.schematic.filter_hint = None;
        }
        if board_clipboard::busy(&view.board) {
            view.board.filter_hint = None;
        }
        // The hint shows where its view's message would; an error, paste or placement takes that place.
        let filter_hint = if message.is_some() || view.board.clipboard.active() {
            None
        } else if view.workspace == Workspace::Board {
            view.board.filter_hint.clone().filter(|_| view.board.placement.is_none())
        } else if view.schematic.clipboard.active() {
            None
        } else {
            view.schematic.filter_hint.clone()
        };
        shell::status_bar(
            ui,
            |ui| {
                if let Some(location) = &location {
                    ui.label(dim(name)).on_hover_text(format!("Location: {location}"));
                } else {
                    ui.label(dim(name));
                }
                if let Some(probe) = self.views.net_probe_for(self.views.active.id(), &self.session) {
                    ui.label(dim(probe.status()));
                }
                if let Some(status) = crate::inspection_selection::counterpart_status(&self.session, &self.views.active.inspection) {
                    ui.label(dim(status));
                }
                if !self.home
                    && self.views.active.workspace == Workspace::Board
                    && self.views.active.board.target.is_some()
                    && self.views.active.camera.mirrored()
                {
                    ui.label(dim("Bottom view"));
                }
                // A warned placement's advisory never replaces another schematic hint. It shows in
                // place of the PlaceSymbol hint while Repeat keeps the tool armed, otherwise when no
                // tool, paste, file job or file notice needs the bar, and beside the hint of a
                // selection made before the placement (later selection changes clear it in the owning
                // view).
                let mut placement_notice = (!self.home && self.views.active.workspace == Workspace::Schematic && !self.fabrication_exports.busy())
                    .then(|| {
                        self.placement_notice.as_ref().filter(|(rev, view, _)| *rev == self.session.revision() && *view == self.views.active.id())
                    })
                    .flatten()
                    .map(|(_, _, notice)| notice.as_str());
                if let Some(message) = message {
                    // A refused driving dimension can still be added as a reference. The button goes
                    // first so a long refusal truncates instead of pushing it out of the row.
                    if self.views.active.board.dimension.offered(&message) {
                        add_reference = pcbcraft_chrome::controls::small_button(ui, "Add as reference").clicked();
                    }
                    ui.label(shell::error(shown_message.as_deref().unwrap_or(message.as_str())));
                    if let Some(notice) = &self.file_notice {
                        ui.label(dim(notice.as_str()));
                    }
                } else if let Some(warning) = net_warning.as_deref() {
                    pcbcraft_chrome::controls::warning(ui, "status:net_names_lost", warning);
                    if let Some(notice) = &self.file_notice {
                        ui.label(dim(notice.as_str()));
                    }
                } else if placement_notice.is_some() && self.files.busy() {
                    ui.label(dim("File operation in progress"));
                } else if self.views.active.board.clipboard.active() {
                    ui.label(dim("Paste · Click to place · R rotate · Esc cancel"));
                } else if self.views.active.workspace == Workspace::Board && self.views.active.board.placement.is_some() {
                    ui.label(dim("Place footprints · Click to place · R rotate · Esc cancel"));
                } else if self.views.active.workspace == Workspace::Board {
                    let empty = self.session.project().is_some_and(|project| project.board_target().is_none());
                    ui.label(dim(board_status.as_deref().unwrap_or(if empty { "No board" } else { "Board" })));
                    if let Some(hint) = &filter_hint {
                        ui.label(dim(hint.as_str()));
                    }
                    if self.views.active.board.measure.tool {
                        ui.label(dim("Measure · Click a start point, then an end point · Esc clears"));
                    }
                    if self.views.active.board.dimension.tool {
                        if let Some(added) = self.views.active.board.dimension.confirmation(self.session.revision()) {
                            ui.label(added);
                        }
                        ui.label(dim(self.views.active.board.dimension.status()));
                    }
                    if self.views.active.board.drawing.tool == Some(board_drawing::Tool::Code) {
                        ui.label(dim("Click to place · R to rotate · Esc to cancel"));
                    }
                    // Keep the inspection prompt ahead of long tool hints on narrow canvases.
                    if self.views.active.board.tracks.tune.tool {
                        // The tune tool's refusal, in the pointer label's words, takes the place of
                        // its prompt; never the copper worker's raw reason or route lifecycle text.
                        match self.views.active.board.tracks.tune_status() {
                            Some(refusal) => ui.label(dim(format!("Tune length · {refusal}"))),
                            None => ui.label(dim(self.views.active.board.tracks.tune.prompt())),
                        };
                    } else if let Some(status) = self.views.active.board.tracks.preparation_status() {
                        ui.label(dim(status));
                    }
                    if self.views.active.board.tracks.tool {
                        ui.label(dim(if self.views.active.board.tracks.routing() {
                            "Route · Shift+Click next section · / flip · V via · Backspace undo · Enter finish · Esc cancel"
                        } else {
                            "Route · Click a start point · Esc cancel"
                        }));
                    }
                    if self.views.active.board.tracks.pair.tool {
                        if let Some(readout) = self.views.active.board.tracks.pair_readout(
                            self.views.active.input(&self.session),
                            self.views.active.board.active_layer.as_deref(),
                            self.views.active.board.target,
                            self.session.revision(),
                            self.preferences.units,
                        ) {
                            ui.label(readout);
                        }
                        ui.label(dim(self.views.active.board.tracks.pair.prompt(&self.keymap)));
                    }
                    if self.views.active.board.tracks.bundle.tool {
                        ui.label(dim(self.views.active.board.tracks.bundle.prompt(&self.keymap)));
                    }
                    // A label squeezed out by a long tool status would show only its elision mark.
                    let fits = |ui: &Ui| ui.available_width() >= STATUS_LABEL_ROOM;
                    if !empty && fits(ui) {
                        ui.label(dim(self.views.active.board.drc.status(self.views.active.board.target, &self.session)));
                        if let Some(hint) = self.views.active.board.drc.collapsed_focus_hint(
                            self.views.active.board.target,
                            &self.session,
                            self.views.active.camera.has_pending_frame(),
                        ) && fits(ui)
                        {
                            ui.label(dim(hint));
                        }
                    }
                    if let Some(status) = self.views.active.board.fills.status()
                        && fits(ui)
                    {
                        ui.add(egui::Label::new(dim(status)).truncate());
                    }
                    if cancelable.is_some() {
                        cancel_pour = pcbcraft_chrome::controls::small_button(ui, "Cancel pour").clicked();
                    }
                    if let Some(notice) = &self.loop_notice {
                        ui.label(dim(notice.as_str()));
                    }
                    // File results, such as a saved fabrication archive, would otherwise be hidden
                    // behind the board status in this workspace.
                    if let Some(notice) = &self.file_notice {
                        ui.label(dim(notice.as_str()));
                    }
                } else if self.views.active.schematic.clipboard.active() || self.views.active.board.clipboard.active() {
                    ui.label(dim(if self.views.active.schematic.clipboard.can_rotate() {
                        "Paste · Click to place · R rotate · Esc cancel"
                    } else {
                        "Paste · Click to place · Esc cancel"
                    }));
                } else if let Some(hint) = &filter_hint {
                    // A Shift or Ctrl click keeps its selection, so the hint comes before the selection summaries.
                    ui.label(dim(hint.as_str()));
                } else if self.views.active.schematic.tool.is_none()
                    && !self.views.active.schematic.selection.no_connects.is_empty()
                    && self.views.active.schematic.selection.len() == self.views.active.schematic.selection.no_connects.len()
                {
                    let count = self.views.active.schematic.selection.len();
                    ui.label(dim(format!("{count} no-connect marker{} selected · Del delete", if count == 1 { "" } else { "s" })));
                } else if self.views.active.schematic.tool.is_none() && self.views.active.schematic.selection.len() > 1 {
                    if let Some(notice) = &self.file_notice {
                        ui.label(dim(notice.as_str()));
                    }
                    ui.label(dim(format!("{} items selected · Drag to move · Del delete", self.views.active.schematic.selection.len())));
                } else if let (None, Some(reference)) = (&self.views.active.schematic.tool, self.selected_reference()) {
                    if let Some(notice) = &self.file_notice {
                        ui.label(dim(notice.as_str()));
                    }
                    ui.label(dim(format!("{reference} selected · R rotate · E edit fields · Del delete")));
                } else if let Some(status) = self.bus_status() {
                    ui.label(dim(status));
                } else if let Some(tool) = &self.views.active.schematic.tool {
                    if matches!(tool, Tool::PlaceSymbol { component: None, .. })
                        && !self.files.busy()
                        && self.file_notice.is_none()
                        && let Some(notice) = placement_notice.take()
                    {
                        ui.add(egui::Label::new(notice).truncate()).on_hover_text(notice);
                    } else {
                        ui.label(match tool {
                            Tool::NoConnect { .. } => dim("No connect · Esc cancel"),
                            Tool::Field { .. } => dim("Move symbol field · Esc to cancel"),
                            Tool::SheetGesture { drag, .. } => dim(if drag.pin.is_some() {
                                "Move sheet pin · Esc to cancel"
                            } else if drag.corner.is_some() {
                                "Resize sheet · Esc to cancel"
                            } else {
                                "Move sheet · Esc to cancel"
                            }),
                            Tool::NetLabel { .. } => dim("Place net label · R to rotate · Esc to cancel"),
                            Tool::Text { .. } => dim("Place text · R to rotate · Esc to cancel"),
                            Tool::Graphic { draft: sheet_graphics::Draft::Handle { .. }, .. } => dim("Reshape drawing · Esc to cancel"),
                            Tool::Graphic { draft: sheet_graphics::Draft::Draw { kind: sheet_graphics::Kind::Line, points }, .. } => {
                                dim(if points.is_empty() {
                                    "Line · Click a start point · Esc to cancel"
                                } else {
                                    "Line · Click points · Double-click or Enter to finish · Backspace undo point · Esc finish"
                                })
                            }
                            Tool::Graphic { draft: sheet_graphics::Draft::Draw { points, .. }, .. } => dim(if points.is_empty() {
                                "Rectangle · Click a corner · Esc to cancel"
                            } else {
                                "Rectangle · Click the opposite corner · Esc to restart"
                            }),
                            Tool::Hierarchy { new_label: Some(label), .. } => {
                                dim(format!("Place hierarchical label {} · R rotate · X/Y mirror · Esc to cancel", label.name))
                            }
                            Tool::Hierarchy { .. } => dim("Hierarchical sheet or label · Esc to cancel"),
                            Tool::PlaceSymbol { definition, .. } => dim(format!("Place {} · R rotate · Esc to cancel", definition.name)),
                            Tool::Move { disconnect: true, .. } => dim("Disconnect and move symbol · R rotate · Esc cancel"),
                            Tool::Move { pickup: true, .. } => dim("Grab symbol · R rotate · Click or Enter to place · Esc cancel"),
                            Tool::Move { .. } => dim("Move symbol · R rotate · Esc cancel"),
                            Tool::MoveItems { pickup: true, disconnect: true, .. } => dim("Move selection · Click or Enter to place · Esc cancel"),
                            Tool::MoveItems { pickup: true, .. } => dim("Grab selection · Click or Enter to place · Esc cancel"),
                            Tool::MoveItems { .. } => dim("Grab selection · Esc to cancel"),
                            Tool::Reshape { drag, .. } if drag.pickup => dim("Grab wire · Click or Enter to place · Esc cancel"),
                            Tool::Reshape { .. } => dim("Reshape wire · Esc to cancel"),
                            Tool::BoxSelect { .. } => dim("Select items · Esc to cancel"),
                            Tool::Wire { start: None, .. } => dim("Wire · Click a start point"),
                            Tool::Wire { start: Some(_), .. } => dim("Wire · Click corners · Enter finish · Space flip · Esc cancel"),
                            Tool::Bus { .. } | Tool::BusEntry { .. } | Tool::BusMove { .. } => dim(""),
                        });
                    }
                } else if self.views.active.schematic.selected_leg.is_some() {
                    ui.label(dim("Wire segment selected · Del delete"));
                } else if self.views.active.schematic.selection.single_wire().is_some() {
                    ui.label(dim(if self.views.active.schematic.whole_wire_drag {
                        "Whole wire selected · Drag to move · Del delete"
                    } else {
                        "Wire selected · Drag a segment, corner or free end to reshape · Del delete"
                    }));
                } else if self.files.busy() {
                    ui.label(dim("File operation in progress"));
                } else if let Some(notice) = &self.file_notice {
                    ui.label(dim(notice.as_str()));
                } else if let Some(notice) = placement_notice.take() {
                    ui.add(egui::Label::new(notice).truncate()).on_hover_text(notice);
                }
                // Only a selection hint can have answered above with no tool, paste, file job,
                // file notice or error: keep the fresher advisory visible beside it.
                if self.message.is_none()
                    && self.file_notice.is_none()
                    && filter_hint.is_none()
                    && self.views.active.schematic.tool.is_none()
                    && !self.views.active.schematic.clipboard.active()
                    && !self.views.active.board.clipboard.active()
                    && !self.files.busy()
                    && let Some(notice) = placement_notice
                {
                    ui.add(egui::Label::new(notice).truncate()).on_hover_text(notice);
                }
                // Last, so a long path truncates behind the errors, hints and notices instead of
                // pushing them past the clip edge. Hovering the project name still shows it all.
                if let Some(location) = &location {
                    ui.label(dim(format!(" · {location}")));
                }
            },
            |ui| {
                #[cfg(not(target_arch = "wasm32"))]
                let recovery_notice = self.autosave.notice();
                #[cfg(target_arch = "wasm32")]
                let recovery_notice = self.browser_recovery.notice();
                if let Some(notice) = recovery_notice {
                    // The notice is shown in the bar, cut short past 360 points so the grid and
                    // unit controls keep their room; hovering shows all of it.
                    ui.scope(|ui| {
                        ui.set_max_width(ui.available_width().min(360.0));
                        ui.add(egui::Label::new(shell::error(notice)).truncate()).on_hover_text(notice);
                    });
                }
                // Right to left: units, then grid, then stable routing actions, then the pointer's
                // coordinates. Putting Place next section before the pointer readout keeps it from
                // shifting sideways when the pointer leaves the canvas to click it.
                if grid_view.is_some() {
                    units::toggle(ui, &mut unit, &units_shortcut);
                    grid_changed = grid::spacing_menu(
                        ui,
                        &mut spacing,
                        &mut snap,
                        grid_workspace.grid_presets(),
                        grid_workspace.grid_default_nm(),
                        every,
                        unit,
                        grid_style,
                    );
                }
                if let Some((view_id, can_place)) = route_action_view {
                    let response = ui
                        .add_enabled_ui(can_place, |ui| {
                            pcbcraft_chrome::controls::small_button(ui, "Place next section")
                                .on_hover_text("Place only the first previewed section (Shift+Click)")
                        })
                        .inner;
                    pcbcraft_chrome::automation::publish_enabled(ui, &response, format!("route:{}:place_next_section", view_id.0), can_place);
                    place_next_section = response.clicked();
                    next_section_hovered = can_place && response.hovered();
                }
                if let Some(point) = pointer {
                    let text = format!("X {}  Y {}", units::readout(point.x_nm, unit), units::readout(point.y_nm, unit));
                    ui.label(dim(text)).on_hover_text("Pointer position on the grid");
                }
                #[cfg(not(target_arch = "wasm32"))]
                if self.live_control.is_some() {
                    ui.label(dim("Local MCP enabled"));
                }
                // Laid out with the right end, so a long name or hint truncates before it rather than hide it.
                if filter_hint.is_some() {
                    reset_filters = pcbcraft_chrome::controls::small_button(ui, "Reset filters").clicked();
                }
            },
        );
        if let Some(id) = grid_view.filter(|_| grid_changed) {
            self.set_view_grid(id, spacing);
        }
        if let Some(id) = grid_view.filter(|_| self.views.active.camera.snap_enabled() != snap) {
            self.set_view_snap(id, snap);
        }
        if let Some(target) = cancelable.filter(|_| cancel_pour) {
            self.cancel_copper_pour(ui.ctx(), target);
        }
        if add_reference && let Some((params, _)) = self.views.active.board.dimension.refused.take() {
            self.run("pcb.add_relation", &params);
            if self.message.is_none() {
                self.dimension_added(&params);
            }
            self.repaint_editors(ui.ctx());
        }
        if self.views.active.board.tracks.next_section_hovered != next_section_hovered {
            self.views.active.board.tracks.next_section_hovered = next_section_hovered;
            self.repaint_editors(ui.ctx());
        }
        if place_next_section {
            self.views.active.board.tracks.next_section_requested = true;
            self.repaint_editors(ui.ctx());
        }
        if reset_filters {
            if let Err(error) = self.reset_selection_filters(self.views.active.id()) {
                self.message = Some(error);
            }
            self.repaint_editors(ui.ctx());
        }
        self.preferences.units = unit;
    }

    /// Draw the schematic and send completed edits through the shared command catalog using each
    /// gesture's starting revision to reject stale actions. M picks up a multi-item selection or a
    /// selected wire for disconnected translation, or a sole selected/otherwise hovered symbol
    /// for disconnected movement. G grabs a multi-item selection, hovered symbol or wire handle
    /// while retaining external attachments. Pickup stays view-only until a click commits it.
    /// Cancel clears only the local preview, and an unfinished tool cannot be replaced by a queued shortcut.
    /// R or Shift+R rotates an active symbol/field preview, otherwise targeting hovered text before its body.
    /// D opens a component's saved datasheet
    /// through the host without publishing an engineering edit.
    fn canvas(&mut self, ui: &mut Ui) {
        let snapshot = self.views.active.snapshot(&self.session);
        let sources = snapshot.as_deref().map(|project| self.views.active.source_labels(project)).unwrap_or_default();
        let label = if self.views.is_split() { format!("Schematic canvas {}", self.views.active.id().0 + 1) } else { "Schematic canvas".to_owned() };
        let source = self.views.active.input(&self.session);
        // Web wheel events reach the canvas before it gains keyboard focus. Native windows
        // still require OS focus so an inactive host cannot act on canvas input.
        let navigation_enabled = ui.is_enabled()
            && (IN_BROWSER || ui.input(|input| input.focused))
            && !self.home
            && !self.project_action_pending()
            && self.views.active.schematic.text_edit.is_none()
            && matches!(self.dialog, Dialog::None)
            && !self.parts.is_modal()
            && !egui::Popup::is_any_open(ui.ctx());
        let input_enabled = navigation_enabled;
        // Disabled input on any frame cancels a box and keeps the selection it started from, so a
        // later enabled release cannot commit it. Canvas clicks are dropped while a dialog is open.
        if !input_enabled && matches!(self.views.active.schematic.tool, Some(Tool::BoxSelect { .. })) {
            self.views.active.schematic.tool = None;
        }
        let click = ui
            .push_id(self.views.active.widget_id(), |ui| {
                shell::canvas(ui, |ui| {
                    if snapshot.as_deref().is_some()
                        && let Some(point) = pointer_on_canvas(ui, &self.views.active.camera)
                    {
                        self.pointer_next = Some(point);
                    }
                    // The view sync after the shortcuts resets the draft unless a wire is being
                    // drawn, so the placing Enter joins it here.
                    if std::mem::take(&mut self.views.active.schematic.place_requested) {
                        self.views.active.schematic.wire_draft.finish_requested = true;
                    }
                    let editing = std::mem::take(&mut self.views.active.schematic.edit_requested);
                    if editing && input_enabled && self.views.active.schematic.tool.is_none() {
                        // The field or symbol under the pointer goes first, then the one selected
                        // symbol, hierarchical label or sheet.
                        let filters = self.views.active.filters;
                        let rect = ui.available_rect_before_wrap();
                        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|p| filters.symbols && rect.contains(*p));
                        let field = pointer.and_then(|p| {
                            snapshot
                                .as_deref()
                                .and_then(|project| schematic_canvas::fields::at(ui, project, &self.views.active.camera, rect, p, &sources))
                        });
                        if let (Some(field), Some(source)) = (field, source) {
                            self.begin_inline_text(source, inline_text::Target::Symbol { symbol: field.symbol, field: field.field });
                        } else {
                            let hovered = pointer
                                .and_then(|p| {
                                    snapshot.as_deref().and_then(|project| schematic_canvas::symbol_at(project, &self.views.active.camera, rect, p))
                                })
                                .map(|(symbol, _)| symbol.id());
                            let selection = &self.views.active.schematic.selection;
                            let lone = hierarchy::lone_item(selection).filter(|(kind, _)| kind.allowed(filters));
                            if let Some(symbol) = hovered.or_else(|| selection.single_symbol().filter(|_| filters.symbols).map(str::to_owned)) {
                                self.select(Selection::one_symbol(symbol));
                                self.edit_selected(SymbolAction::EditFields);
                            } else if let (Some((kind, id)), Some(source)) = (lone, source) {
                                self.hierarchy_action(source, kind, id, hierarchy::Action::Edit);
                            }
                        }
                    }
                    let mut moving = std::mem::take(&mut self.views.active.schematic.move_requested);
                    let rotating = std::mem::take(&mut self.views.active.schematic.rotate_requested);
                    let mirroring = self.views.active.schematic.mirror_requested.take();
                    let datasheet = std::mem::take(&mut self.views.active.schematic.datasheet_requested);
                    if datasheet
                        && input_enabled
                        && self.views.active.filters.symbols
                        && let Some(project) = snapshot.as_deref()
                    {
                        self.open_datasheet(ui, project, &sources);
                    }
                    // Group and wire selections take M before hovered symbol handling, including
                    // when a wire segment was highlighted. Reuse the same group translation tool.
                    if moving
                        && input_enabled
                        && self.views.active.schematic.tool.is_none()
                        && (self.views.active.schematic.selection.len() > 1
                            || self.views.active.schematic.selection.single_wire().is_some()
                            || self.views.active.schematic.selection.single_graphic().is_some()
                            || !self.views.active.schematic.selection.sheets.is_empty()
                            || !self.views.active.schematic.selection.hierarchical_labels.is_empty()
                            || !self.views.active.schematic.selection.sheet_pins.is_empty()
                            || self.views.active.schematic.selected_bus().is_some())
                    {
                        moving = false;
                        let rect = ui.available_rect_before_wrap();
                        let mut items = self.views.active.schematic.selection.clone();
                        self.views.active.filters.retain(&mut items, snapshot.as_deref());
                        if items == self.views.active.schematic.selection
                            && let Some(source) = source
                            && let Some(pointer) = ui.input(|input| input.pointer.hover_pos()).filter(|point| rect.contains(*point))
                        {
                            // A sheet pin alone keeps its wires, as M over the pin and the ribbon's Move do.
                            if let Some(pin) = items.single_sheet_pin() {
                                self.hierarchy_action(source, hierarchy::Kind::SheetPin, pin, hierarchy::Action::Move);
                            } else {
                                let origin = self.views.active.camera.snap(pointer, rect);
                                self.view_click(source, Click::MoveItems { items, origin, pickup: true, disconnect: true });
                            }
                        }
                    }
                    // A label or sheet pin selected alone by a box or a modified click takes R, X
                    // and Y as one picked by a plain click does.
                    let (rotating, mirroring) = if input_enabled
                        && self.views.active.schematic.tool.is_none()
                        && (rotating.is_some() || mirroring.is_some())
                        && let Some((kind, id)) =
                            self.views.active.schematic.lone_hierarchy_selection().filter(|(kind, _)| *kind != hierarchy::Kind::Sheet)
                    {
                        if let Some(source) = source
                            && let Some(action) = rotating.map(hierarchy::Action::Rotate).or(mirroring.map(hierarchy::Action::Mirror))
                        {
                            self.hierarchy_action(source, kind, id, action);
                        }
                        (None, None)
                    } else {
                        (rotating, mirroring)
                    };
                    // R or Shift+R on a group turns it about its center; a lone item keeps its own path.
                    let rotating = if let Some(turn) = rotating
                        && input_enabled
                        && self.views.active.schematic.tool.is_none()
                        && self.views.active.schematic.selection.len() > 1
                    {
                        self.rotate_selected(turn);
                        None
                    } else {
                        rotating
                    };
                    // X/Y on a group or a lone drawing mirror it about its center; a lone symbol
                    // keeps the hover path.
                    let mirroring = match mirroring {
                        Some(axis)
                            if input_enabled
                                && self.views.active.schematic.tool.is_none()
                                && (self.views.active.schematic.selection.len() > 1
                                    || self.views.active.schematic.selection.single_graphic().is_some()) =>
                        {
                            self.mirror_selected(axis);
                            None
                        }
                        other => other,
                    };
                    if (moving || rotating.is_some() || mirroring.is_some())
                        && input_enabled
                        && self.views.active.schematic.tool.is_none()
                        && self.views.active.filters.symbols
                        && self.views.active.schematic.selection.len() <= 1
                    {
                        let rect = ui.available_rect_before_wrap();
                        let hovered = snapshot.as_deref().and_then(|project| {
                            let pointer = ui.input(|input| input.pointer.hover_pos())?;
                            rect.contains(pointer)
                                .then(|| schematic_canvas::symbol_at(project, &self.views.active.camera, rect, pointer))
                                .flatten()
                                .map(|(symbol, _)| symbol.id())
                        });
                        let field = if rotating.is_some() {
                            snapshot.as_deref().and_then(|project| {
                                let pointer = ui.input(|i| i.pointer.hover_pos())?;
                                rect.contains(pointer)
                                    .then(|| schematic_canvas::fields::at(ui, project, &self.views.active.camera, rect, pointer, &sources))
                                    .flatten()
                            })
                        } else {
                            None
                        };
                        if let (Some(field), Some(source), Some(turn)) = (field, source, rotating) {
                            self.view_click(source, Click::RotateField(field, turn));
                        } else {
                            let selected = self.views.active.schematic.selection.single_symbol().map(str::to_owned);
                            let target = if moving { selected.or(hovered) } else { hovered.or(selected) };
                            if let Some(symbol) = target {
                                self.select(Selection::one_symbol(symbol));
                                let action = match (moving, mirroring) {
                                    (true, _) => SymbolAction::DisconnectMove,
                                    (false, Some(axis)) => SymbolAction::Mirror(axis),
                                    (false, None) => SymbolAction::Rotate(rotating.unwrap_or_default()),
                                };
                                self.edit_selected(action);
                            }
                        }
                    }
                    if let Some(project) = snapshot.as_deref() {
                        if self.schematic_clipboard_canvas(ui, project, &label, input_enabled) {
                            return None;
                        }
                        let highlight = self.views.schematic_paint_highlight(self.views.active.id(), &self.session);
                        let counterparts = self.views.inspection_counterparts(self.views.active.id(), &self.session);
                        let net = self.views.net_probe_for(self.views.active.id(), &self.session).and_then(|probe| probe.schematic.clone());
                        let edited = self.views.active.schematic.text_edit.as_ref().map(|edit| edit.target.clone());
                        #[cfg(not(target_arch = "wasm32"))]
                        let flow_rect = ui.available_rect_before_wrap();
                        #[cfg(not(target_arch = "wasm32"))]
                        let input_enabled = if let Some(flow) = self.views.active.simulation.as_mut().filter(|flow| flow.active) {
                            let schematic_tool = self.views.active.schematic.tool.is_some();
                            if schematic_tool {
                                flow.cancel_probe_placement();
                            }
                            let captured = flow.probe_input(
                                ui,
                                project,
                                &self.views.active.schematic.selection,
                                &self.views.active.camera,
                                flow_rect,
                                self.session.revision(),
                                input_enabled && !schematic_tool,
                            );
                            input_enabled && !captured
                        } else {
                            input_enabled
                        };
                        let click = schematic_canvas::show(
                            ui,
                            project,
                            &sources,
                            &self.views.active.schematic.variant_preview,
                            self.session.revision(),
                            self.views.active.id(),
                            &mut self.views.active.camera,
                            &mut self.views.active.schematic.overlap_cache,
                            &mut self.views.active.schematic.preview_cache,
                            self.views.active.schematic.tool.clone(),
                            &self.views.active.schematic.selection,
                            self.views.active.schematic.selected_leg.as_ref(),
                            self.views.active.schematic.whole_wire_drag,
                            self.views.active.schematic.selected_hierarchy,
                            &highlight,
                            net.as_deref(),
                            &self.views.active.inspection,
                            &counterparts,
                            self.views.active.filters,
                            input_enabled,
                            navigation_enabled,
                            &mut self.views.active.nav_toggle,
                            input_enabled,
                            self.preferences.navigation,
                            self.preferences.schematic_display(),
                            self.preferences.auto_heal_wires,
                            self.parts.repeats(),
                            self.preferences.units,
                            &self.views.active.schematic.wire_draft,
                            &label,
                            edited.as_ref(),
                            &self.keymap,
                            Some(crate::library_editors::placed::Access::new(self.session.libraries(), &self.library_sources.registered)),
                            false,
                            &Default::default(),
                        );
                        #[cfg(not(target_arch = "wasm32"))]
                        if let Some(flow) = &self.views.active.simulation {
                            flow.paint(ui, project, &self.views.active.camera, flow_rect, self.session.revision());
                        }
                        self.show_inline_text(ui, project);
                        #[cfg(not(target_arch = "wasm32"))]
                        self.commit_simulation_setup(project);
                        return click;
                    }
                    let t = Tokens::get();
                    ui.centered_and_justified(|ui| {
                        ui.label(RichText::new("No project open. Choose File, then New Project.").size(t.font_button).color(t.canvas_ink));
                    });
                    None
                })
            })
            .inner;
        self.views.active.schematic.wire_draft.finish_requested = false;
        self.views.active.schematic.wire_draft.click_requested = None;
        if let (Some(source), Some(click)) = (source, click) {
            self.view_click(source, click);
            if matches!(self.dialog, Dialog::Hierarchy(_) | Dialog::Sheet(_)) {
                ui.ctx().send_viewport_cmd_to(editor_windows::viewport(self.views.main), egui::ViewportCommand::Focus);
            }
            // Selection can change after the other pane was painted, without a document edit.
            self.repaint_editors(ui.ctx());
        }
    }

    /// Apply canvas input only to its originating view, sheet and revision. The shared session
    /// remains the sole mutation authority; stale input cannot alter selection or a new preview.
    /// Each accepted click replaces the excluded-objects hint of the one before.
    fn view_click(&mut self, source: ViewInput, click: Click) {
        if self.views.active.workspace != Workspace::Schematic
            || self.home
            || !matches!(self.dialog, Dialog::None)
            || !self.views.active.accepts(source, &self.session)
        {
            return;
        }
        if let Click::Excluded(click, excluded) = click {
            self.view_click(source, *click);
            self.views.active.schematic.filter_hint = self.views.active.filters.excluded_hint(Workspace::Schematic, excluded);
            return;
        }
        self.views.active.schematic.filter_hint = None;
        if let Click::WirePoint(anchor, _) | Click::StartWire(anchor) = &click
            && let Some(project) = self.views.active.snapshot(&self.session)
            && let Some(at) = anchor.position(&project)
            && let Err(error) = project.wire_attachment_policy().check(at)
        {
            self.message = Some(error.to_string());
            return;
        }
        match (self.views.active.schematic.tool.clone(), click) {
            (None, Click::ProbeNet(endpoint)) => {
                self.message = self
                    .views
                    .set_net_probe(source.view(), &self.session, endpoint.map(net_highlight::Source::Schematic), self.preferences.selection_follow)
                    .err();
            }
            (None, Click::InspectPin(pin, modifiers)) => self.inspect_pin(pin, modifiers),
            (None, Click::SelectWithInspection(items)) => {
                let inspection = self.views.active.inspection.clone();
                self.select(items);
                self.views.active.inspection = inspection;
            }
            (None, Click::BeginNoConnect) => self.begin_no_connect(),
            (None | Some(Tool::NoConnect { .. }), Click::NoConnect(target, marked)) => self.set_no_connect(source, target, marked),
            (Some(Tool::NoConnect { .. }), Click::CancelNoConnect) => {
                self.views.active.schematic.tool = None;
                self.clear_active_placement_notice();
            }
            (Some(Tool::NoConnect { .. }), Click::InvalidNoConnect) => {
                self.message = Some("No-connect marks attach to a pin lead or an open wire end.".into())
            }
            (_, Click::ToolAction(action, ctx)) => self.canvas_tool_action(&ctx, action),
            (_, Click::Bus(event)) => self.bus_event(source, event),
            (None, Click::SplitNetLabel(id)) => self.begin_split_sheet_with_items(Selection::one_net_label(id)),
            (None, Click::GrabField(drag)) => {
                self.select(Selection::one_symbol(drag.symbol.clone()));
                self.views.active.schematic.tool = Some(Tool::Field { drag, revision: source.revision });
            }
            (None, Click::EditField(field)) => {
                self.begin_inline_text(source, inline_text::Target::Symbol { symbol: field.symbol, field: field.field })
            }
            (None, Click::RotateField(drag, turn)) => {
                if let Some(layouts) = self.views.active.snapshot(&self.session).and_then(|p| schematic_canvas::fields::rotated(&p, &drag, turn)) {
                    self.select(Selection::one_symbol(drag.symbol.clone()));
                    self.set_field_layout(&drag.symbol, layouts, source.revision);
                }
            }
            (Some(Tool::Field { drag, revision }), Click::FinishField(layouts)) => {
                self.views.active.schematic.tool = None;
                if let Some(layouts) = layouts {
                    self.set_field_layout(&drag.symbol, layouts, revision);
                }
            }
            (Some(Tool::NetLabel { .. }), Click::NetLabelCommit(label)) => self.commit_net_label(source, label),
            (Some(Tool::NetLabel { .. }), Click::NetLabelCancel) => {
                self.views.active.schematic.tool = None;
                self.clear_active_placement_notice();
            }
            (Some(Tool::NetLabel { mut label, revision, drag, .. }), Click::NetLabelRotate(rotation, turn)) => {
                label.rotation = turn.degrees(rotation);
                self.views.active.schematic.tool = Some(Tool::NetLabel { label, revision, drag, orient_to_pin: false });
            }
            (None, Click::NetLabelDrag(label, offset)) => {
                self.select(Selection::one_net_label(label.id));
                self.views.active.schematic.tool =
                    Some(Tool::NetLabel { label, revision: source.revision, drag: Some(offset), orient_to_pin: false });
            }
            (None, Click::NetLabelAction(label, action)) => self.net_label_action(source, label, action),
            (Some(Tool::Text { .. }), Click::TextCommit(text)) => self.commit_text(source, text),
            (Some(Tool::Text { .. }), Click::TextCancel) => self.views.active.schematic.tool = None,
            (Some(Tool::Text { mut text, revision }), Click::TextRotate(turn)) => {
                text.rotation = turn.degrees(text.rotation);
                self.views.active.schematic.tool = Some(Tool::Text { text, revision });
            }
            (None, Click::TextAction(text, action)) => self.text_action(source, text, action),
            (Some(Tool::Graphic { draft: sheet_graphics::Draft::Draw { kind, points }, revision }), Click::GraphicPoint(at, finish)) => {
                self.graphic_point(kind, points, revision, at, finish)
            }
            (Some(Tool::Graphic { draft: sheet_graphics::Draft::Draw { kind, points }, revision }), Click::GraphicFinish) => {
                self.finish_graphic(kind, points, revision)
            }
            (Some(Tool::Graphic { draft: sheet_graphics::Draft::Draw { kind, mut points }, revision }), Click::GraphicBack) => {
                points.pop();
                self.views.active.schematic.tool = Some(Tool::Graphic { draft: sheet_graphics::Draft::Draw { kind, points }, revision });
            }
            (Some(Tool::Graphic { .. }), Click::GraphicCancel) => self.views.active.schematic.tool = None,
            (None, Click::GraphicHandle(graphic, handle)) => {
                self.select(Selection::one_graphic(graphic.id));
                self.views.active.schematic.tool =
                    Some(Tool::Graphic { draft: sheet_graphics::Draft::Handle { graphic, handle }, revision: source.revision });
            }
            (Some(Tool::Graphic { draft: sheet_graphics::Draft::Handle { graphic, handle }, revision }), Click::GraphicReshape(to)) => {
                self.views.active.schematic.tool = None;
                if let Some(to) = to {
                    self.reshape_graphic(&graphic, sheet_graphics::reshaped(&graphic.shape, handle, to), revision);
                }
            }
            (None, Click::GraphicAction(graphic, action)) => self.graphic_action(source, graphic, action),
            (None, Click::SelectHierarchy(kind, id)) => {
                self.select(Selection::default());
                self.views.active.schematic.selected_hierarchy = Some((kind, id));
            }
            (None, Click::GrabSheetGesture(drag)) => {
                self.select(Selection::default());
                self.views.active.schematic.selected_hierarchy =
                    Some(drag.pin.map_or((hierarchy::Kind::Sheet, drag.block.id), |pin| (hierarchy::Kind::SheetPin, pin)));
                self.views.active.schematic.tool = Some(Tool::SheetGesture { drag, revision: source.revision });
            }
            (Some(Tool::SheetGesture { drag, revision }), Click::FinishSheetGesture(geometry)) => {
                self.views.active.schematic.tool = None;
                if let Some(geometry) = geometry {
                    let mut params = json!({"id":format!("sheet-symbol-{}",drag.block.id),"x_nm":geometry.at.x_nm,"y_nm":geometry.at.y_nm,"expected_revision":revision});
                    let command = if let Some(pin) = drag.pin {
                        params["pin"] = json!(format!("label-{pin}"));
                        pcbcraft_engine::hierarchy::MOVE_SHEET_PIN
                    } else if drag.corner.is_some() {
                        params["width_nm"] = json!(geometry.size.x_nm);
                        params["height_nm"] = json!(geometry.size.y_nm);
                        pcbcraft_engine::hierarchy::RESIZE_SHEET
                    } else {
                        pcbcraft_engine::hierarchy::MOVE_SHEET
                    };
                    self.run(command, &params);
                }
            }
            (Some(Tool::Hierarchy { kind, id, new_label, .. }), Click::HierarchyPlace(at)) => self.hierarchy_place(source, kind, id, new_label, at),
            (Some(Tool::Hierarchy { kind, id, offset, revision, held, new_label: Some(mut label) }), Click::HierarchyFacing(facing)) => {
                label.orientation = facing;
                self.views.active.schematic.tool = Some(Tool::Hierarchy { kind, id, offset, revision, held, new_label: Some(label) });
            }
            (Some(Tool::Hierarchy { .. }), Click::HierarchyCancel) => self.views.active.schematic.tool = None,
            (None, Click::HierarchyLabelDrag(id, offset)) => {
                self.select(Selection::default());
                self.views.active.schematic.selected_hierarchy = Some((hierarchy::Kind::Label, id));
                self.views.active.schematic.tool = Some(Tool::Hierarchy {
                    kind: hierarchy::Kind::Label,
                    id: Some(id),
                    offset,
                    revision: source.revision,
                    held: true,
                    new_label: None,
                });
            }
            (None, Click::HierarchyAction(kind, id, action)) => self.hierarchy_action(source, kind, id, action),
            (None, Click::HierarchyClipboard(kind, id, action, ctx)) => self.hierarchy_clipboard_action(&ctx, kind, id, action),
            (Some(Tool::PlaceSymbol { definition, unit, component, part, value, revision, turns }), Click::Place(point)) => {
                self.views.active.schematic.tool = None;
                let mut params =
                    json!({"x_nm": point.x_nm, "y_nm": point.y_nm, "expected_revision": revision, "rotation": u16::from(turns) * 90, "unit":unit});
                if let Some(component) = component {
                    params["component"] = json!(component);
                    self.run(pcbcraft_engine::PLACE_UNIT, &params);
                } else {
                    params["value"] = json!(value);
                    self.place_native_template(
                        &parts_browser::Placement { definition: definition.clone(), value: value.clone(), part: part.clone() },
                        params,
                    );
                    if self.parts.repeats() && self.message.is_none() && self.session.revision() > revision {
                        self.views.active.schematic.tool =
                            Some(Tool::PlaceSymbol { definition, unit, component: None, part, value, revision: self.session.revision(), turns });
                    }
                }
            }
            (Some(Tool::Wire { revision, start: None }), Click::WirePoint(anchor, _)) => {
                self.views.active.schematic.tool = Some(Tool::Wire { revision, start: Some(anchor) });
            }
            // A click with no tool, or the Draw wire shortcut that just armed the tool over a target.
            (None | Some(Tool::Wire { start: None, .. }), Click::StartWire(anchor)) => {
                self.begin_wire();
                self.views.active.schematic.tool = Some(Tool::Wire { revision: self.session.revision(), start: Some(anchor) });
            }
            (Some(Tool::Wire { revision, start: Some(from) }), Click::WirePoint(to, finish)) => {
                if let Some(project) = self.views.active.snapshot(&self.session)
                    && let (Some(a), Some(b)) = (from.position(&project), to.position(&project))
                    && a != b
                {
                    if finish || !matches!(to, pcbcraft_engine::wire::Anchor::Free(_)) {
                        let Some(path) = self.views.active.schematic.wire_draft.path(a, b, self.preferences.auto_heal_wires) else {
                            self.message = Some("Wire preview exceeds the supported geometry limits.".to_owned());
                            return;
                        };
                        self.run(
                            pcbcraft_engine::DRAW_WIRE,
                            &json!({"from": from.inspect(), "to": to.inspect(), "bends": &path[1..path.len()-1], "expected_revision": revision}),
                        );
                        if self.message.is_none() {
                            self.begin_wire();
                        }
                    } else if !self.views.active.schematic.wire_draft.corner(a, b, self.preferences.auto_heal_wires) {
                        self.message = Some("Wire has too many corners; finish it before continuing.".to_owned());
                    }
                }
            }
            (None | Some(Tool::Wire { start: None, .. }), Click::Grab(symbol, offset, pickup)) => {
                self.select(Selection::one_symbol(symbol.id()));
                self.views.active.schematic.tool =
                    Some(Tool::Move { symbol, turns: 0, offset, revision: self.session.revision(), disconnect: false, pickup });
            }
            (None, Click::StartBox(drag)) => {
                self.clear_active_placement_notice();
                self.views.active.schematic.tool = Some(Tool::BoxSelect { drag, revision: self.session.revision() });
            }
            (None | Some(Tool::BoxSelect { .. }), Click::SelectItems(items)) => {
                self.views.active.schematic.tool = None;
                self.select(items);
            }
            (None, Click::Select(symbol)) => {
                self.select(symbol.map(Selection::one_symbol).unwrap_or_default());
            }
            (None, Click::SelectLeg(leg)) => self.select_leg(leg),
            (None | Some(Tool::Wire { start: None, .. }), Click::MoveItems { items, origin, pickup, disconnect }) => {
                let whole_wire_drag = (pickup || self.views.active.schematic.whole_wire_drag) && items.single_wire().is_some();
                self.select(items.clone());
                self.views.active.schematic.whole_wire_drag = whole_wire_drag;
                self.views.active.schematic.tool = Some(Tool::MoveItems { items, origin, revision: self.session.revision(), pickup, disconnect });
            }
            (Some(Tool::MoveItems { items, revision, disconnect, .. }), Click::FinishItems(delta)) => {
                self.views.active.schematic.tool = None;
                if let Some(delta) = delta {
                    self.run(
                        pcbcraft_engine::MOVE_ITEMS,
                        &json!({"items":items,"dx_nm":delta.x_nm,"dy_nm":delta.y_nm,"disconnect":disconnect,"expected_revision":revision}),
                    );
                }
            }
            (None | Some(Tool::Wire { start: None, .. }), Click::GrabReshape(drag)) => {
                if let Some(marker) = &drag.marker {
                    self.select(Selection::one_no_connect(pcbcraft_engine::no_connect::Attachment::WireEnd(marker.clone())));
                } else if let pcbcraft_engine::wire::Reshape::Segment { wire, at } = &drag.edit {
                    if let Some(leg) = self
                        .views
                        .active
                        .snapshot(&self.session)
                        .and_then(|project| schematic_canvas::LegTarget::at_model(&project, wire, *at, self.session.revision()))
                    {
                        self.select_leg(leg);
                    } else {
                        return;
                    }
                } else {
                    self.select(Selection::one_wire(drag.wire.clone()));
                }
                self.views.active.schematic.tool = Some(Tool::Reshape { drag, revision: self.session.revision() });
            }
            (Some(Tool::Reshape { drag, revision }), Click::FinishReshape(to)) => {
                self.views.active.schematic.tool = None;
                if let Some(to) = to {
                    self.reshape_wire(&drag, to, revision);
                }
            }
            (None, Click::DeleteItems) => self.delete_selection(),
            (_, Click::Drop(PartDrag { placement, source: drag_source }, point)) => {
                if !self.views.active.accepts(drag_source, &self.session) {
                    return;
                }
                let revision = drag_source.revision;
                self.views.active.schematic.tool = None;
                self.place_native_template(
                    &placement,
                    json!({"x_nm": point.x_nm, "y_nm": point.y_nm, "expected_revision": revision, "value":placement.value}),
                );
                if self.parts.repeats() && self.message.is_none() && self.session.revision() > revision {
                    let notice = self.placement_notice.take();
                    self.begin_template(placement);
                    self.placement_notice = notice;
                }
            }

            (None, Click::WireEdit(action, leg)) => self.edit_wire(action, &leg),
            (None, Click::JoinWires(join)) => self.join_wires(&join),
            (None, Click::EditLibrarySymbol(symbol, ctx)) => {
                self.select(Selection::one_symbol(symbol.clone()));
                self.message = self.request_placed_library_item(&ctx, source.view(), library_editors::placed::Placed::Symbol(symbol)).err();
            }
            (None, Click::EditSymbolInProject(symbols)) => {
                if let [symbol] = symbols.as_slice() {
                    self.select(Selection::one_symbol(symbol.clone()));
                }
                self.message = self.fork_library_selection(pcbcraft_engine::authoring::Kind::Symbol).err();
            }
            (None, Click::Edit(action, symbol)) => {
                self.select(Selection::one_symbol(symbol));
                self.edit_selected(action);
            }
            (Some(Tool::Move { symbol, turns, revision, disconnect, .. }), Click::FinishMove(position)) => {
                self.views.active.schematic.tool = None;
                if let Some(point) = position {
                    self.run(
                        MOVE_SYMBOL,
                        &json!({
                            "symbol": symbol.id(), "x_nm": point.x_nm, "y_nm": point.y_nm, "expected_revision": revision, "disconnect":disconnect,
                            "rotation": u16::from((symbol.turns() + turns) % 4) * 90,
                        }),
                    );
                }
            }
            (Some(Tool::Wire { .. }), Click::CancelWire) => {
                self.views.active.schematic.tool = None;
                self.message = None;
                self.clear_active_placement_notice();
            }
            _ => {}
        }
    }

    /// Context menus share the same catalog, drawing and preview handlers as ribbon actions.
    /// Clipboard edits use shared commands; placement still uses validated canvas input.
    fn canvas_tool_action(&mut self, ctx: &egui::Context, action: schematic_canvas::ToolAction) {
        use schematic_canvas::ToolAction;
        match action {
            ToolAction::Copy | ToolAction::Cut => self.copy_schematic_clipboard(ctx, matches!(action, ToolAction::Cut)),
            ToolAction::Paste | ToolAction::PasteOptions => self.request_clipboard(ctx, matches!(action, ToolAction::PasteOptions)),
            ToolAction::Duplicate => self.duplicate_schematic_clipboard(),
            ToolAction::MoveToNewSheet => self.begin_split_sheet(),
            ToolAction::Symbols => self.parts.focus_search(),
            ToolAction::Wire => self.begin_wire(),
            ToolAction::Ground => self.begin_ground(ctx),
            ToolAction::SelectAll => self.select_all_schematic(),
            ToolAction::UnselectAll => self.select(Selection::default()),
            ToolAction::Fit => self.views.active.camera.request_fit(),
            ToolAction::ZoomToSelection => self.message = self.zoom_to_selection(ctx, self.views.active.id()).err(),
            ToolAction::Grid(spacing) => self.set_view_grid(self.views.active.id(), spacing),
            ToolAction::Arrange(arrange) => self.arrange_symbols(arrange),
            ToolAction::Repeat(repeat) => self.parts.set_repeat(repeat),
            ToolAction::FlipWire => {
                self.views.active.schematic.wire_draft.horizontal_first = !self.views.active.schematic.wire_draft.horizontal_first;
            }
            ToolAction::Rotate(turn) => {
                if let Some(Tool::PlaceSymbol { turns, .. }) = &mut self.views.active.schematic.tool {
                    *turns = turn.turns(*turns);
                }
            }
            ToolAction::Cancel => {
                self.views.active.schematic.tool = None;
                self.views.active.schematic.wire_draft = schematic_canvas::Draft::default();
                self.views.active.schematic.preview_cache.clear();
                self.message = None;
                self.clear_active_placement_notice();
            }
        }
    }

    /// Select supported items on the focused sheet, buses, bus entries, sheet symbols and
    /// hierarchical labels included, respecting
    /// its category filters. No model data or revision changes; cross-probe highlights never
    /// supply editing targets.
    fn select_all_schematic(&mut self) {
        let Some(project) = self.views.active.snapshot(&self.session) else { return };
        let mut selected = Selection {
            symbols: project.symbols().iter().map(|symbol| symbol.id()).collect(),
            wires: project.wires().iter().map(|wire| wire.id()).collect(),
            net_labels: project.net_labels().iter().map(|label| label.object_id()).collect(),
            no_connects: project.no_connect_appearances().map(|(target, _)| target).collect(),
            texts: project.texts().iter().map(|text| text.object_id()).collect(),
            graphics: project.graphics().iter().map(|graphic| graphic.object_id()).collect(),
            buses: project.buses().iter().map(|bus| bus.object_id()).collect(),
            bus_entries: project.bus_entries().iter().map(|entry| entry.object_id()).collect(),
            sheets: project.sheet_symbols().iter().map(|block| format!("sheet-symbol-{}", block.id)).collect(),
            hierarchical_labels: project.hierarchical_labels().iter().map(|label| format!("label-{}", label.id)).collect(),
            // Sheet pins come with their sheet symbols.
            sheet_pins: std::collections::BTreeSet::new(),
        };
        self.views.active.filters.retain(&mut selected, Some(&project));
        self.select(selected);
    }

    /// Read the armed pair or bundle tool's keys into its requests: a group's track gap, the sideways step, corner
    /// radius and corner shortcuts, then Enter or End to finish, as KiCad's pair router does,
    /// Backspace and `/`. V requests a via pair or explains the single-layer limit for a group.
    /// A pair in progress or a group with a picked pad gets these keys before board shortcuts.
    fn pair_tool_keys(&mut self, ctx: &egui::Context, route_keys: Modifiers) {
        let group = self.views.active.board.tracks.bundle.tool;
        if group {
            let larger = ctx.input_mut(|input| self.keymap.consume_in_input_allowing_ctrl_bypass(input, keymap::BOARD_GAP_UP, true));
            let smaller = ctx.input_mut(|input| self.keymap.consume_in_input_allowing_ctrl_bypass(input, keymap::BOARD_GAP_DOWN, true));
            self.views.active.board.tracks.bundle.gap.steps += i32::from(larger) - i32::from(smaller);
        }
        if ctx.input_mut(|input| self.keymap.consume_in_input_allowing_ctrl_bypass(input, keymap::BOARD_ROUTE_OFFSET, true)) {
            let tracks = &mut self.views.active.board.tracks;
            if group { tracks.bundle.toggle_offset(ctx) } else { tracks.pair.toggle_offset(ctx) }
        }
        let larger = ctx.input_mut(|input| self.keymap.consume_in_input_allowing_ctrl_bypass(input, keymap::BOARD_RADIUS_UP, true));
        let smaller = ctx.input_mut(|input| self.keymap.consume_in_input_allowing_ctrl_bypass(input, keymap::BOARD_RADIUS_DOWN, true));
        let corners = self.keymap.consume(ctx, keymap::BOARD_ROUTE_CORNERS);
        let tracks = &mut self.views.active.board.tracks;
        tracks.corners_requested = corners;
        let radius = if group { &mut tracks.bundle.radius } else { &mut tracks.pair.radius };
        radius.steps += i32::from(larger) - i32::from(smaller);
        tracks.finish_requested = ctx.input_mut(|i| i.consume_key(route_keys, Key::Enter) || i.consume_key(route_keys, Key::End));
        tracks.backspace_requested = ctx.input_mut(|i| i.consume_key(route_keys, Key::Backspace));
        tracks.posture_requested = ctx.input_mut(|i| i.consume_key(route_keys, Key::Slash));
        tracks.via_requested = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::V));
    }

    /// Dispatch the last-route chord before modifier-tolerant fallbacks, but yield to exact
    /// keymap bindings and unfinished board edits. Merely arming a tool without points is safe.
    fn post_placement_shortcut(&mut self, ctx: &egui::Context) {
        let routing = self.preferences.routing;
        let shortcut = routing.post_placement_shortcut;
        if routing.post_placement_loop_removal
            && !self.home
            && self.views.active.workspace == Workspace::Board
            && ctx.input(|i| i.focused && i.key_pressed(shortcut.key.egui_key()))
            && !self.project_action_pending()
            && matches!(self.dialog, Dialog::None)
            && !self.parts.is_modal()
            && !egui::Popup::is_any_open(ctx)
            && !ctx.egui_wants_keyboard_input()
            && self.views.active.schematic.text_edit.is_none()
            && !self.views.active.schematic.clipboard.active()
            && !self.views.active.board.has_pending_edit()
            && shortcut.conflict_warning(&self.keymap).is_none()
            && ctx.input_mut(|input| shortcut.consume_exact(input))
        {
            self.trigger_post_placement_loop_removal();
        }
    }

    /// Route shortcuts only from the addressed view, outside text fields and dialogs. A different
    /// view leaves the keys unconsumed. Assistant focus suppresses canvas tools.
    /// On Home, Escape returns to the workspace and the canvas keys do nothing. In the workspace,
    /// Escape closes the expanded catalog or releases compact search focus before cancelling
    /// a canvas tool, after popups have priority.
    fn shortcuts(&mut self, ctx: &egui::Context, assistant_keys: bool, view: ViewId) {
        if view != self.views.active.id() || !ctx.input(|input| input.focused) || self.project_action_pending() {
            return;
        }
        self.views.active.schematic.rotate_requested = None;
        self.views.active.schematic.mirror_requested = None;
        self.views.active.schematic.edit_requested = false;
        self.views.active.schematic.datasheet_requested = false;
        self.views.active.schematic.move_requested = false;
        self.views.active.schematic.place_requested = false;
        self.views.active.board.move_requested = false;
        self.views.active.board.rotate_requested = 0;
        self.views.active.board.flip_requested = false;
        if self.views.active.schematic.text_edit.is_some() {
            return;
        }
        if !self.home && !assistant_keys && matches!(self.dialog, Dialog::None) && !egui::Popup::is_any_open(ctx) && self.take_panel_escape(ctx) {
            return;
        }
        if !self.home
            && self.views.active.workspace == Workspace::Schematic
            && !assistant_keys
            && matches!(self.dialog, Dialog::None)
            && !egui::Popup::is_any_open(ctx)
            && self.parts.take_escape(ctx)
        {
            return;
        }
        if !self.home
            && self.views.active.workspace == Workspace::Board
            && !assistant_keys
            && matches!(self.dialog, Dialog::None)
            && !egui::Popup::is_any_open(ctx)
            && !ctx.text_edit_focused()
        {
            // A route in progress turns the front/back layer keys into a via; a group refuses one.
            let routing = {
                let tracks = &self.views.active.board.tracks;
                tracks.routing() || tracks.pair.routing() || tracks.bundle.progress().1
            };
            let layer_direction = ctx.input_mut(|input| {
                if self.keymap.consume_in_input_allowing_ctrl_bypass(input, keymap::BOARD_FRONT_LAYER, routing) {
                    Some("front")
                } else if self.keymap.consume_in_input_allowing_ctrl_bypass(input, keymap::BOARD_BACK_LAYER, routing) {
                    Some("back")
                } else if self.keymap.consume_in_input(input, keymap::BOARD_NEXT_LAYER) {
                    Some("next")
                } else if self.keymap.consume_in_input(input, keymap::BOARD_PREV_LAYER) {
                    Some("previous")
                } else {
                    None
                }
            });
            // Mid-route, PgUp and PgDn drop a via and continue on front or back copper, as in
            // KiCad, instead of changing layer by abandoning the route.
            let layer_direction = match layer_direction {
                Some(side @ ("front" | "back")) if routing => {
                    if let Some(state) = self.views.view_mut(view) {
                        state.board.tracks.via_side_requested = Some(if side == "front" {
                            pcbcraft_engine::board::setup::Side::Front
                        } else {
                            pcbcraft_engine::board::setup::Side::Back
                        });
                    }
                    None
                }
                other => other,
            };
            if let Some(direction) = layer_direction {
                let _ = self.navigate_board_layer(view, direction);
            }
        }
        if self.parts.is_modal() || !matches!(self.dialog, Dialog::None) {
            return;
        }
        if ctx.egui_wants_keyboard_input() && !pcbcraft_chrome::workspace::browser_has_keyboard_focus(ctx) {
            if !self.home
                && !assistant_keys
                && !self.views.active.auxiliary()
                && !egui::Popup::is_any_open(ctx)
                && !ctx.text_edit_focused()
                && self.views.active.workspace == Workspace::Board
                && !self.views.active.schematic.clipboard.active()
                && !self.views.active.board.clipboard.active()
                && self.views.active.board.drc.has_fold_control_focus(ctx)
            {
                self.views.active.board.drc.shortcuts_from_fold_focus(ctx, &self.keymap);
            }
            return;
        }
        if self.clipboard_shortcuts(ctx, assistant_keys) {
            return;
        }
        if self.views.active.schematic.clipboard.active() || self.views.active.board.clipboard.active() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !self.home
            && !assistant_keys
            && !egui::Popup::is_any_open(ctx)
            && self.views.active.workspace == Workspace::Board
            && self.views.active.board.reference_check.pending()
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.views.active.board.reference_check.cancel();
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !self.home
            && !assistant_keys
            && !egui::Popup::is_any_open(ctx)
            && self.views.active.simulation.as_mut().is_some_and(|flow| flow.probe_escape(ctx))
        {
            self.repaint_editors(ctx);
            return;
        }
        // An idle Escape dismisses the shared probe before touching local edit selection.
        let idle = match self.views.active.workspace {
            Workspace::Schematic => self.views.active.schematic.tool.is_none(),
            Workspace::Board => !board_clipboard::busy(&self.views.active.board) && !self.views.active.board.drc.pending(),
        };
        if idle
            && !self.home
            && !assistant_keys
            && !self.views.active.auxiliary()
            && !egui::Popup::is_any_open(ctx)
            && self.views.net_probe_current(&self.session)
            && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.views.clear_net_probe();
            self.repaint_editors(ctx);
            return;
        }
        // + and - step the sheet zoom; on a board they already change the active layer, as in
        // KiCad. = is the unshifted + key on many keyboards.
        let sheet = self.views.active.workspace == Workspace::Schematic && !self.views.active.auxiliary();
        if !self.home && !assistant_keys && sheet && !egui::Popup::is_any_open(ctx) {
            let steps = ctx.input_mut(|i| {
                let zoom_in = i.consume_key(Modifiers::NONE, Key::Plus)
                    || i.consume_key(Modifiers::SHIFT, Key::Plus)
                    || i.consume_key(Modifiers::NONE, Key::Equals)
                    || i.consume_key(Modifiers::SHIFT, Key::Equals);
                let zoom_out = i.consume_key(Modifiers::NONE, Key::Minus);
                i32::from(zoom_in) - i32::from(zoom_out)
            });
            if steps != 0 {
                self.views.active.camera.zoom_step(steps);
            }
        }
        if self.home {
            if !egui::Popup::is_any_open(ctx) && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.home = false;
            }
        } else if !assistant_keys && !egui::Popup::is_any_open(ctx) && self.views.active.workspace == Workspace::Board {
            self.consume_inspection_edit_keys(ctx);
            self.views.active.board.drc.shortcuts(ctx, &self.keymap);
            if self.views.active.board.drc.pending() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                if self.views.active.board.drc.cancel() {
                    self.views.active.cancel_board_pending_frame();
                }
                return;
            }
            // Ctrl temporarily bypasses the routing grid while these tool controls stay available.
            let routing = {
                let tracks = &self.views.active.board.tracks;
                tracks.tool || tracks.pair.tool || tracks.bundle.tool
            };
            let route_keys = Modifiers { ctrl: routing && ctx.input(|i| i.modifiers.ctrl), ..Modifiers::NONE };
            if ctx.input_mut(|i| i.consume_key(route_keys, Key::Escape))
                && (!board_clipboard::busy(&self.views.active.board)
                    || (!self.views.active.board.movement.escape()
                        && !self.views.active.board.measure.escape()
                        && !self.dimension_escape()
                        && !self.views.active.board.tracks.escape()
                        && !self.views.active.board.zones.escape()
                        && !self.views.active.board.drawing.escape()
                        && self.views.active.board.draft.take().is_none()
                        && self.views.active.board.reference_drag.take().is_none()
                        && self.views.active.board.placement.take().is_none()
                        && self.views.active.board.box_drag.take().is_none()))
            {
                self.views.active.board.filter_hint = None;
                self.select_board_items(Default::default());
            }
            // Backspace deletes like Delete (it is the delete key on Mac keyboards), except while a
            // route or line tool owns it for removing the last vertex below.
            let board = &self.views.active.board;
            let backspace_deletes = !board.tracks.route_tool_armed()
                && board.zones.tool != Some(board_drawing::Tool::Lines)
                && board.drawing.tool != Some(board_drawing::Tool::Lines);
            // A Delete/Backspace chord bound to an action that runs here (Shift+Delete, say) stays for
            // that action's own dispatch below.
            let board_actions = keymap::active_in(keymap::Scope::Board);
            let delete = ctx.input_mut(|i| {
                self.keymap.consume_unbound_key(i, Key::Delete, &board_actions)
                    || (backspace_deletes && self.keymap.consume_unbound_key(i, Key::Backspace, &board_actions))
            });
            // The earlier board's canvas never takes a deletion request, so one made there would
            // delete from the current board once the comparison closes.
            if delete && !board_clipboard::shows_earlier(&self.views.active.board) {
                if !board_clipboard::busy(&self.views.active.board) {
                    self.delete_board_items();
                } else if !self.views.active.board.tracks.selected.is_empty() {
                    self.views.active.board.tracks.delete_requested = true;
                } else if self.views.active.board.zones.selected.is_some() {
                    self.views.active.board.zones.delete_requested = true;
                } else if self.views.active.board.drawing.selected.is_some() {
                    self.views.active.board.drawing.delete_requested = true;
                }
            }
            if !board_clipboard::busy(&self.views.active.board) && self.keymap.consume(ctx, keymap::EDIT_SELECT_ALL) {
                self.select_all_board();
            }
            // A pair route in progress has first access to its keys, before a shortcut saved for
            // one of them could replace the tool and drop the route.
            if (self.views.active.board.tracks.pair.routing() || self.views.active.board.tracks.bundle.progress().0 > 0)
                && !self.views.active.board.tracks.tool
            {
                self.pair_tool_keys(ctx, route_keys);
            }
            // G steps Route › Tune length to the next matching group of the track under the pointer.
            if self.views.active.board.tracks.tune.tool && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::G)) {
                self.views.active.board.tracks.tune.next_group();
            }
            if self.keymap.consume(ctx, keymap::BOARD_ROUTE_GROUP) {
                self.start_route_group();
            }
            if self.keymap.consume(ctx, keymap::BOARD_ROUTE) {
                self.start_route();
            }
            if self.keymap.consume(ctx, keymap::BOARD_ROUTE_PAIR) {
                self.start_route_pair();
            }
            if !self.views.active.board.editing_footprint() {
                let remove = self.keymap.consume(ctx, keymap::BOARD_REMOVE_POURS);
                let pour = !remove && self.keymap.consume(ctx, keymap::BOARD_POUR_COPPER);
                // Pours change the current board, which the earlier one would hide.
                let hidden = board_clipboard::shows_earlier(&self.views.active.board);
                if remove && !hidden {
                    self.unfill_zones(ctx);
                } else if pour && !hidden {
                    self.refill_zones(ctx);
                }
            }
            if self.keymap.consume(ctx, keymap::BOARD_VIA) {
                self.start_via();
            }
            if self.keymap.consume(ctx, keymap::BOARD_MEASURE) {
                self.start_measure();
            }
            self.view_preset_shortcuts(ctx, self.views.active.id());
            self.views.active.board.tracks.connected_requested = self.keymap.consume(ctx, keymap::BOARD_SELECT_CONNECTED);
            if (self.views.active.board.tracks.tool
                || self.views.active.board.tracks.dragging()
                || self.views.active.board.tracks.radius.approaching())
                && self.keymap.consume(ctx, keymap::BOARD_TOGGLE_LOOP_REMOVAL)
            {
                self.preferences.routing.auto_remove_loops = !self.preferences.routing.auto_remove_loops;
                self.views.active.board.tracks.invalidate_preview_preparation();
                self.loop_notice = Some(if self.preferences.routing.auto_remove_loops {
                    "Automatic loop removal enabled.".to_owned()
                } else {
                    "Automatic loop removal disabled.".to_owned()
                });
            }
            self.views.active.board.tracks.drag_segment_requested = self.keymap.consume(ctx, keymap::BOARD_DRAG_TRACK);
            if self.views.active.board.tracks.tool {
                let routing = self.preferences.routing;
                let corners = self.keymap.consume(ctx, keymap::BOARD_ROUTE_CORNERS);
                let larger = ctx.input_mut(|input| self.keymap.consume_in_input_allowing_ctrl_bypass(input, keymap::BOARD_RADIUS_UP, true));
                let smaller = ctx.input_mut(|input| self.keymap.consume_in_input_allowing_ctrl_bypass(input, keymap::BOARD_RADIUS_DOWN, true));
                let tracks = &mut self.views.active.board.tracks;
                tracks.corners_requested = corners;
                tracks.corner_radius.steps += i32::from(larger) - i32::from(smaller);
                // The frame can end with different modifiers than the Enter press. Consume
                // eligible presses like consume_key, retaining the first press's exact intent.
                let mut enter = None;
                ctx.input_mut(|i| {
                    i.events.retain(|event| {
                        let egui::Event::Key { key: Key::Enter, pressed: true, modifiers, .. } = event else { return true };
                        let held = routing.modifier_loop_removal && routing.remove_loops_modifier.matches(*modifiers);
                        let bypass = Modifiers { ctrl: modifiers.ctrl, ..Modifiers::NONE };
                        if held || modifiers.matches_logically(bypass) {
                            enter.get_or_insert(held);
                            return false;
                        }
                        true
                    });
                });
                tracks.finish_requested = enter.is_some();
                tracks.finish_remove_loops_modifier = enter.unwrap_or(false);
                tracks.backspace_requested = ctx.input_mut(|i| i.consume_key(route_keys, Key::Backspace));
                tracks.posture_requested = ctx.input_mut(|i| i.consume_key(route_keys, Key::Slash));
                tracks.via_requested = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::V));
            } else if (self.views.active.board.tracks.pair.tool && !self.views.active.board.tracks.pair.routing())
                || (self.views.active.board.tracks.bundle.tool && self.views.active.board.tracks.bundle.progress().0 == 0)
            {
                self.pair_tool_keys(ctx, route_keys);
            }
            if self.views.active.board.zones.tool == Some(board_drawing::Tool::Lines) {
                self.views.active.board.zones.finish_requested = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                self.views.active.board.zones.backspace_requested = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace));
            }
            if self.views.active.board.drawing.tool == Some(board_drawing::Tool::Lines) {
                self.views.active.board.drawing.finish_requested = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                self.views.active.board.drawing.backspace_requested = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace));
            }
            self.views.active.board.move_requested = self.keymap.consume(ctx, keymap::BOARD_MOVE);
            self.views.active.board.flip_requested = self.keymap.consume(ctx, keymap::BOARD_FLIP);
            self.views.active.board.net_highlight_requested = self.keymap.consume(ctx, keymap::VIEW_HIGHLIGHT_NET);
            self.views.active.board.rotate_requested = if self.keymap.consume(ctx, keymap::BOARD_ROTATE_CW) {
                270
            } else if self.keymap.consume(ctx, keymap::BOARD_ROTATE_CCW) {
                90
            } else {
                0
            };
            if board_clipboard::shows_earlier(&self.views.active.board) {
                let board = &mut self.views.active.board;
                (board.move_requested, board.flip_requested, board.rotate_requested) = (false, false, 0);
            }
            if self.keymap.consume(ctx, keymap::VIEW_GRID_COARSER) {
                self.cycle_grid(false);
            } else if self.keymap.consume(ctx, keymap::VIEW_GRID_FINER) {
                self.cycle_grid(true);
            }
        } else if !assistant_keys && !egui::Popup::is_any_open(ctx) {
            if self.views.active.workspace == Workspace::Schematic
                && self.views.active.schematic.tool.is_none()
                && self.keymap.consume(ctx, keymap::EDIT_SELECT_ALL)
            {
                self.select_all_schematic();
            }
            if self.keymap.consume(ctx, keymap::SCHEMATIC_LEAVE_SHEET) {
                self.leave_sheet();
                return;
            }
            if self.keymap.consume(ctx, keymap::SCHEMATIC_FIND_REPLACE) {
                self.begin_replace_text();
                return;
            }
            if self.keymap.consume(ctx, keymap::SCHEMATIC_ADD_GLOBAL_LABEL) {
                self.begin_net_label(pcbcraft_engine::net_labels::Style::Global);
                return;
            }
            if self.keymap.consume(ctx, keymap::SCHEMATIC_ADD_LOCAL_LABEL) {
                self.begin_net_label(pcbcraft_engine::net_labels::Style::Local);
                return;
            }
            if self.keymap.consume(ctx, keymap::SCHEMATIC_ADD_POWER) {
                self.parts.focus_power();
                return;
            }
            if self.keymap.consume(ctx, keymap::SCHEMATIC_ADD_HIERARCHICAL_LABEL) {
                self.begin_hierarchy(hierarchy::Kind::Label);
                return;
            }
            if self.keymap.consume(ctx, keymap::SCHEMATIC_ADD_TEXT) {
                self.begin_text();
                return;
            }
            if self.keymap.consume(ctx, keymap::SCHEMATIC_ADD_SHEET) {
                self.begin_hierarchy(hierarchy::Kind::Sheet);
            }
            self.consume_inspection_edit_keys(ctx);
            if self.bus_keys(ctx) {
                return;
            }
            let selected_net_label =
                self.views.active.schematic.selection.single_net_label().is_some() || self.views.active.schematic.selection.single_text().is_some();
            let selected_hierarchy = self.views.active.schematic.selected_hierarchy.is_some();
            let hierarchy_hovered = self.views.active.schematic.selection.len() <= 1
                && ctx.input(|i| {
                    i.key_pressed(Key::Delete)
                        || i.key_pressed(Key::Backspace)
                        || [
                            keymap::SCHEMATIC_EDIT,
                            keymap::SCHEMATIC_ROTATE,
                            keymap::SCHEMATIC_ROTATE_CW,
                            keymap::SCHEMATIC_MOVE,
                            keymap::SCHEMATIC_MIRROR_X,
                            keymap::SCHEMATIC_MIRROR_Y,
                        ]
                        .into_iter()
                        .any(|action| self.keymap.matches(action, i))
                })
                && self.views.active.snapshot(&self.session).is_some_and(|project| {
                    selected_net_label
                        || selected_hierarchy
                        || ctx.input(|i| i.pointer.hover_pos()).is_some_and(|pointer| {
                            hierarchy::hovered(&project, &self.views.active.camera, ctx, pointer, self.views.active.filters)
                                || net_labels::hovered(&project, &self.views.active.camera, ctx, pointer, self.views.active.filters)
                                || sheet_text::hovered(&project, &self.views.active.camera, ctx, pointer, self.views.active.filters)
                        })
                });
            // Ctrl temporarily bypasses the wire grid without disabling tool controls.
            let wire_keys = Modifiers {
                ctrl: matches!(self.views.active.schematic.tool, Some(Tool::Wire { .. })) && ctx.input(|i| i.modifiers.ctrl),
                ..Modifiers::NONE
            };
            if ctx.input_mut(|i| i.consume_key(wire_keys, Key::Escape)) {
                // Cancel an anchored wire before leaving drawing mode; other tools exit at once.
                match self.views.active.schematic.tool.take() {
                    Some(Tool::Wire { start: Some(_), .. }) => self.begin_wire(),
                    // Esc ends the line being drawn, keeping it, or drops a rectangle's first
                    // corner; a second Esc leaves the tool. A line the engine refuses is dropped
                    // with its reason shown, so Esc always moves toward leaving the tool.
                    Some(Tool::Graphic { draft: sheet_graphics::Draft::Draw { kind, points }, revision }) if !points.is_empty() => {
                        self.finish_graphic(kind, points, revision);
                        if self.message.is_some() {
                            self.views.active.schematic.tool = Some(Tool::Graphic {
                                draft: sheet_graphics::Draft::Draw { kind, points: Vec::new() },
                                revision: self.session.revision(),
                            });
                        }
                    }
                    Some(_) => {
                        self.message = None;
                        self.clear_active_placement_notice();
                    }
                    None => {
                        self.clear_active_placement_notice();
                        self.select(Selection::default());
                    }
                }
            }
            // Enter places the item that follows the pointer. Read here, before any dialog, so the
            // Enter that confirms a form cannot also place; repeats of a held key are dropped.
            if self.views.active.schematic.tool.as_ref().is_some_and(Tool::places_on_click) {
                self.views.active.schematic.place_requested = ctx.input_mut(|i| {
                    let mut fresh = false;
                    i.events.retain(|event| match event {
                        egui::Event::Key { key: Key::Enter, pressed: true, repeat, modifiers, .. } if modifiers.is_none() => {
                            fresh |= !repeat;
                            false
                        }
                        _ => true,
                    });
                    fresh
                });
            }
            if let Some(Tool::Wire { start, .. }) = &mut self.views.active.schematic.tool {
                if ctx.input_mut(|i| i.consume_key(wire_keys, Key::Space)) {
                    self.views.active.schematic.wire_draft.horizontal_first = !self.views.active.schematic.wire_draft.horizontal_first;
                }
                if ctx.input_mut(|i| i.consume_key(wire_keys, Key::Backspace)) && !self.views.active.schematic.wire_draft.back() {
                    *start = None;
                }
                self.views.active.schematic.wire_draft.finish_requested = ctx.input_mut(|i| i.consume_key(wire_keys, Key::Enter));
            }
            if !hierarchy_hovered
                && self.views.active.schematic.tool.is_none()
                && !self.views.active.schematic.selection.is_empty()
                && self.keymap.consume_schematic_delete(ctx)
            {
                self.delete_selection();
            }
            if !hierarchy_hovered && self.views.active.schematic.tool.is_none() && self.keymap.consume(ctx, keymap::SCHEMATIC_MOVE) {
                self.views.active.schematic.move_requested = true;
            }
            if self.views.active.schematic.tool.is_none() && self.keymap.consume(ctx, keymap::SCHEMATIC_DATASHEET) {
                self.views.active.schematic.datasheet_requested = true;
            }
            // A label preview turns itself on the canvas.
            if !matches!(
                self.views.active.schematic.tool,
                Some(Tool::NetLabel { .. } | Tool::Text { .. } | Tool::Hierarchy { new_label: Some(_), .. })
            ) && (!hierarchy_hovered
                || matches!(self.views.active.schematic.tool, Some(Tool::PlaceSymbol { .. } | Tool::Move { .. } | Tool::Field { .. })))
                && let Some(turn) = self.keymap.consume_schematic_turn(ctx)
            {
                if let Some(Tool::PlaceSymbol { turns, .. }) = &mut self.views.active.schematic.tool {
                    *turns = turn.turns(*turns);
                } else if let Some(Tool::Field { drag, .. }) = &mut self.views.active.schematic.tool {
                    drag.rotation = turn.degrees(drag.rotation);
                } else if let Some(Tool::Move { turns, .. }) = &mut self.views.active.schematic.tool {
                    *turns = turn.turns(*turns);
                } else if self.views.active.schematic.tool.is_none() {
                    self.views.active.schematic.rotate_requested = Some(turn);
                }
            }
            // X/Y reflect the hovered or selected symbol across its center without changing which
            // pins are attached. Placement and move tools own orientation while they are active.
            if !hierarchy_hovered && self.views.active.schematic.tool.is_none() {
                if self.keymap.consume(ctx, keymap::SCHEMATIC_MIRROR_X) {
                    self.views.active.schematic.mirror_requested = Some(pcbcraft_engine::schematic::MirrorAxis::Horizontal);
                } else if self.keymap.consume(ctx, keymap::SCHEMATIC_MIRROR_Y) {
                    self.views.active.schematic.mirror_requested = Some(pcbcraft_engine::schematic::MirrorAxis::Vertical);
                }
            }
            if !hierarchy_hovered && self.views.active.schematic.tool.is_none() && self.keymap.consume(ctx, keymap::SCHEMATIC_EDIT) {
                self.views.active.schematic.edit_requested = true;
            }
            // Shift+N first: an unshifted pattern also matches a shifted key.
            if self.keymap.consume(ctx, keymap::VIEW_GRID_COARSER) {
                self.cycle_grid(false);
            } else if self.keymap.consume(ctx, keymap::VIEW_GRID_FINER) {
                self.cycle_grid(true);
            }
            if self.session.available(PLACE_SYMBOL) && self.keymap.consume(ctx, keymap::SCHEMATIC_ADD_SYMBOL) {
                self.parts.focus_search();
            }
            if self.session.available(CONNECT_PINS) && self.keymap.consume(ctx, keymap::SCHEMATIC_DRAW_WIRE) {
                self.draw_wire_shortcut();
            } else if self.views.active.workspace == Workspace::Schematic
                && !self.views.active.is_simulation()
                && self.session.available(pcbcraft_engine::buses::DRAW)
                && self.keymap.consume(ctx, keymap::SCHEMATIC_DRAW_BUS)
            {
                self.begin_bus();
            }
        }
        // Check Redo before Undo so a shifted Redo chord (Ctrl+Shift+Z) wins over Undo.
        let redo = self.keymap.consume(ctx, keymap::EDIT_REDO);
        if self.keymap.consume(ctx, keymap::EDIT_UNDO) && self.session.available("edit.undo") {
            self.run("edit.undo", &Value::Null);
            self.repaint_editors(ctx);
        }
        if (redo || self.keymap.consume(ctx, keymap::EDIT_REDO)) && self.session.available("edit.redo") {
            self.run("edit.redo", &Value::Null);
            self.repaint_editors(ctx);
        }
        if self.keymap.consume(ctx, keymap::FILE_PREFERENCES) {
            self.open_preferences();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.keymap.consume(ctx, keymap::FILE_COMMAND_SEARCH) {
            self.open_command_search(ctx);
        }
        if self.keymap.consume(ctx, keymap::VIEW_SWITCH_UNITS) {
            self.preferences.units = self.preferences.units.toggled();
        }
        self.project_file_shortcuts(ctx);
    }

    /// Handle desktop File menu shortcuts without granting project canvas or history shortcuts.
    /// Callers check focus and modal input ownership before dispatching.
    fn project_file_shortcuts(&mut self, ctx: &egui::Context) {
        if !IN_BROWSER {
            if !self.files.busy() {
                if self.keymap.consume(ctx, keymap::FILE_OPEN) {
                    self.open_project_file(ctx);
                }
                if self.session.project().is_some() {
                    if self.keymap.consume(ctx, keymap::FILE_SAVE_AS) {
                        self.dialog = Dialog::SaveEncoding;
                    } else if self.keymap.consume(ctx, keymap::FILE_SAVE) {
                        self.save_project_file(None, ctx);
                    }
                }
            }
            if self.keymap.consume(ctx, keymap::FILE_NEW) {
                self.new_project(ctx);
            }
            if self.keymap.consume(ctx, keymap::FILE_QUIT) {
                self.request_project_close(ctx);
            }
        }
    }

    /// Draw the open dialog and retain it until the person finishes or dismisses it.
    fn dialogs(&mut self, ctx: &egui::Context) {
        let preferences_open = match &self.dialog {
            Dialog::Preferences(_) => true,
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::Agent { return_to, .. } => return_to.is_some(),
            _ => false,
        };
        if let Some((kept, seen, shortcuts)) = self.preferences_cancel.take()
            && !preferences_open
        {
            preferences::cancel_replaced(kept, &seen, &mut self.preferences);
            self.keymap.stop_capture();
            self.keymap.custom = shortcuts;
        }
        match std::mem::take(&mut self.dialog) {
            Dialog::NoConnects(inspection) => self.no_connect_dialog(ctx, inspection),
            Dialog::RatingRules(edit) => self.rating_rules_dialog(ctx, edit),
            Dialog::WaiveErc(draft) => self.waive_erc_dialog(ctx, draft),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::KiCadImport(status) => self.kicad_import_dialog(ctx, status),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::EasyEDAImport(status) => self.easyeda_import_dialog(ctx, status),
            Dialog::ComponentTable(table) => self.component_table_dialog(ctx, table),
            Dialog::Variants(table) => self.variants_dialog(ctx, table),
            Dialog::Bom(table) => self.bom_dialog(ctx, table),
            Dialog::Statistics(report) => self.statistics_dialog(ctx, report),
            Dialog::Mass(report) => self.mass_dialog(ctx, report),
            Dialog::FabricationCheck(edit) => self.fabrication_check_dialog(ctx, edit),
            Dialog::DetachBranch(edit) => self.detach_branch_dialog(ctx, *edit),
            Dialog::NativePart(edit) => self.native_part_properties_dialog(ctx, *edit),
            Dialog::AddLibrary(source) => self.add_library_dialog(ctx, source),
            Dialog::ProjectLifecycle(view) => self.project_lifecycle_dialog(ctx, *view),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::AddConnection(flow) => self.add_connection_dialog(ctx, *flow),
            Dialog::DeleteLibrary(draft) => self.delete_library_dialog(ctx, draft),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::DeleteLibraryItem(draft) => self.delete_library_item_dialog(ctx, *draft),
            Dialog::Zone(edit) => self.zone_dialog(ctx, *edit),
            Dialog::CopperPour(pour) => self.copper_pour_dialog(ctx, pour),
            Dialog::ViaNet(edit) => self.via_net_dialog(ctx, *edit),
            Dialog::ViaZoneNet(choice) => self.via_zone_net_menu(ctx, *choice),
            Dialog::None => {}
            Dialog::Arrangement(edit) => self.arrangement_dialog(ctx, edit),
            Dialog::Name { command: id, mut text, mut error, mut focused } => {
                let title = command(id).map_or(id, |c| c.title);
                let prompt = name_prompt(id);
                let (mut submit, mut cancel) = (false, false);
                let closing = shell::dialog(ctx, "name_dialog", title, |ui| {
                    let label = ui.label("Name");
                    let field = ui.add(egui::TextEdit::singleline(&mut text).desired_width(f32::INFINITY)).labelled_by(label.id);
                    if !focused {
                        field.request_focus();
                        focused = true;
                    }
                    submit = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if let Some(error) = &error {
                        ui.label(shell::error(error.as_str()));
                    }
                    ui.horizontal(|ui| {
                        submit |= pcbcraft_chrome::controls::named_button(ui, true, "OK", prompt.ok).clicked();
                        cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", prompt.cancel).clicked();
                    });
                });
                if submit {
                    // A bad name stays in the dialog to fix, so the person sees why.
                    let result = self.session.apply(id, &json!({"name":text}));
                    #[cfg(not(target_arch = "wasm32"))]
                    if id == "project.rename" {
                        diagnostics::rename(0, self.session.revision(), result.is_ok());
                    }
                    match result {
                        Ok(_) => {
                            self.file_notice = None;
                            self.message = None;
                        }
                        Err(e) => {
                            error = Some(e.to_string());
                            self.dialog = Dialog::Name { command: id, text, error, focused };
                        }
                    }
                } else if !(closing || cancel) {
                    self.dialog = Dialog::Name { command: id, text, error, focused };
                }
            }
            Dialog::EditFields(edit) => self.symbol_properties_dialog(ctx, *edit),
            Dialog::LibraryClose(id) => self.library_close_dialog(ctx, id),
            Dialog::LocalFootprint(review) => self.loose_end_dialog(ctx, review),
            Dialog::LibraryReplace(request) => self.library_replace_dialog(ctx, request),
            Dialog::LibraryProperties(id, view) => self.library_properties_dialog(ctx, id, view),
            Dialog::LibraryPublish(draft) => self.library_publish_dialog(ctx, draft),
            Dialog::PartReference(state) => self.part_reference_dialog(ctx, *state),
            Dialog::NewLibrary(draft) => self.new_library_dialog(ctx, draft),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::ModelImport(draft) => self.model_import_dialog(ctx, draft),
            Dialog::PasteOptions(draft) => self.paste_options_dialog(ctx, draft),
            Dialog::BoardPasteOptions(draft) => self.board_paste_options_dialog(ctx, draft),
            Dialog::ExternalPasteOptions(draft) => self.external_paste_options_dialog(ctx, draft),
            Dialog::LibraryArray(draft) => self.library_array_dialog(ctx, draft),
            Dialog::LibraryCourtyard(draft) => self.library_courtyard_dialog(ctx, draft),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::FootprintModel(draft) => self.footprint_model_dialog(ctx, draft),
            Dialog::LibraryLandPattern(draft) => self.library_land_pattern_dialog(ctx, draft),
            Dialog::LibraryPinRemap(draft) => self.library_pin_remap_dialog(ctx, draft),
            Dialog::LibraryPinTable(draft) => self.library_pin_table_dialog(ctx, draft),
            Dialog::LibraryPinList(draft) => self.library_pin_list_dialog(ctx, draft),
            Dialog::LibrarySimulationModel(draft) => self.library_simulation_model_dialog(ctx, draft),
            Dialog::Footprint(edit) => self.footprint_assignment_dialog(ctx, *edit),
            Dialog::BoardUpdate(edit) => self.board_update_dialog(ctx, edit),
            Dialog::BoardRenumber(edit) => self.board_renumber_dialog(ctx, edit),
            Dialog::Annotate(edit) => self.annotation_dialog(ctx, edit),
            Dialog::BoardColor(edit) => self.board_color_dialog(ctx, edit),
            Dialog::BrowseRenderBoard(browse) => self.render_board_dialog(ctx, browse),
            Dialog::RoutingSize(edit) => self.routing_size_dialog(ctx, edit),
            Dialog::Waive(draft) => self.waive_dialog(ctx, draft),
            Dialog::ViewPreset(edit) => self.view_preset_dialog(ctx, edit),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::Versions(edit) => self.versions_dialog(ctx, edit),
            Dialog::OutlineCorners(edit) => self.outline_corners_dialog(ctx, edit),
            Dialog::StraightenTracks(edit) => self.straighten_tracks_dialog(ctx, edit),
            Dialog::Fanout(edit) => self.fanout_dialog(ctx, edit),
            Dialog::SelectMatching(edit) => self.select_matching_dialog(ctx, edit),
            Dialog::Code(edit) => self.code_dialog(ctx, edit),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::Template(edit) => self.template_dialog(ctx, edit),
            Dialog::ArtworkImport(edit) => self.artwork_import_dialog(ctx, edit),
            Dialog::TestPoints(edit) => self.test_points_dialog(ctx, edit),
            Dialog::CopyLayout(edit) => self.copy_layout_dialog(ctx, edit),
            Dialog::OutlinePreview { view, params, loops, replaced } => {
                let (mut submit, mut cancel) = (false, false);
                let closing = shell::dialog(ctx, "outline_preview", "Set Board Outline", |ui| {
                    ui.label(format!("Proposed outline: 1 outer loop, {} cut-outs.", loops.saturating_sub(1)));
                    if replaced == 0 {
                        ui.label("No existing Board Outline to replace.");
                    } else {
                        ui.label(format!("Replaces the existing Board Outline. Graphics removed: {replaced}."));
                    }
                    ui.horizontal(|ui| {
                        submit = pcbcraft_chrome::controls::named_button(ui, true, "Confirm", dialog_target!("outline_preview", "confirm")).clicked();
                        cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", dialog_target!("outline_preview", "cancel")).clicked();
                    });
                });
                if submit {
                    self.run(pcbcraft_engine::SET_OUTLINE_FROM_DRAWINGS, &params);
                } else if !(closing || cancel) {
                    self.dialog = Dialog::OutlinePreview { view, params, loops, replaced };
                }
            }
            Dialog::ArrangeCircle(edit) => self.arrange_circle_dialog(ctx, edit),
            Dialog::FootprintArray(edit) => self.footprint_array_dialog(ctx, edit),
            Dialog::Decoupling(edit) => self.decoupling_dialog(ctx, edit),
            Dialog::BoardSetup(edit) => self.board_setup_dialog(ctx, edit),
            Dialog::OutputSetup(draft) => self.output_setup_dialog(ctx, draft),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::ReplacePackage(replace) => self.replace_package_dialog(ctx, replace),
            Dialog::Dxf(draft) => self.dxf_dialog(ctx, draft),
            Dialog::SchematicPdf(edit) => self.schematic_pdf_dialog(ctx, edit),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::StepExport(edit) => self.step_export_dialog(ctx, edit),
            Dialog::BoardProperties(edit) => self.board_properties_dialog(ctx, edit),
            Dialog::BoardRules(edit) => self.board_rules_dialog(ctx, edit),
            Dialog::Rules(edit) => self.rules_dialog(ctx, edit),
            Dialog::Pairs(edit) => self.pair_dialog(ctx, edit),
            Dialog::MatchingGroups(edit) => self.matching_groups_dialog(ctx, edit),
            Dialog::Sheet(edit) => self.sheet_dialog(ctx, edit),
            Dialog::Hierarchy(edit) => self.hierarchy_dialog(ctx, edit),
            Dialog::SplitSheet(edit) => self.split_sheet_dialog(ctx, edit),
            Dialog::MergeSheet(edit) => self.merge_sheet_dialog(ctx, edit),
            Dialog::WireCleanup(edit) => self.wire_cleanup_dialog(ctx, edit),
            Dialog::NetJoin(review) => self.net_join_dialog(ctx, review),
            Dialog::ReplaceText(edit) => self.replace_text_dialog(ctx, edit),
            Dialog::LabelPins(edit) => self.label_pins_dialog(ctx, edit),
            Dialog::UnitSwap(edit) => self.unit_swap_dialog(ctx, edit),
            Dialog::NetLabel(edit) => self.net_label_dialog(ctx, *edit),
            Dialog::Text(edit) => self.text_dialog(ctx, *edit),
            Dialog::SaveChanges(then) => self.save_changes_dialog(ctx, then),
            Dialog::SaveEncoding => {
                let mut selected = None;
                let mut cancel = false;
                let title = if IN_BROWSER { "Download Project" } else { "Save Project As" };
                let closing = shell::dialog(ctx, "save_encoding", title, |ui| {
                    ui.vertical(|ui| {
                        if !IN_BROWSER && pcbcraft_chrome::controls::named_button(ui, true, "Project folder…", "file:save_as:folder").clicked() {
                            selected = Some(SaveFormat::Folder);
                        }
                        if pcbcraft_chrome::controls::named_button(ui, true, "Packed project (.pc)…", "file:save_as:archive").clicked() {
                            selected = Some(SaveFormat::Archive);
                        }
                        cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", "file:save_as:cancel").clicked();
                    });
                });
                if let Some(encoding) = selected {
                    self.save_project_file(Some(encoding), ctx);
                } else if !(closing || cancel) {
                    self.dialog = Dialog::SaveEncoding;
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::ArchiveFolder { mut trash_source } => {
                if let Some(source) = self.files.archive_source(&self.session) {
                    let mut archive = false;
                    let mut cancel = false;
                    let closing = shell::dialog(ctx, "archive_folder", "Archive Project Folder", |ui| {
                        ui.label("Save the current edits to a compressed .pc and switch to that archive.");
                        ui.label(source.display().to_string());
                        pcbcraft_chrome::controls::named_checkbox(
                            ui,
                            &mut trash_source,
                            "Move original folder to Trash",
                            "file:archive_folder:trash",
                        );
                        ui.horizontal(|ui| {
                            cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", "file:archive_folder:cancel").clicked();
                            archive =
                                pcbcraft_chrome::controls::named_button(ui, true, "Choose archive location…", "file:archive_folder:choose").clicked();
                        });
                    });
                    if archive {
                        self.save_project_file(Some(SaveFormat::ArchiveFolder { trash_source }), ctx);
                    } else if !(closing || cancel) {
                        self.dialog = Dialog::ArchiveFolder { trash_source };
                    }
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::LocalMcp { error, copied } => self.local_mcp_dialog(ctx, error, copied),
            Dialog::Recovery => self.recovery_dialog(ctx),
            Dialog::CommandSearch(search) => self.command_search_dialog(ctx, search),
            Dialog::Preferences(mut window) => {
                window.per_net_loop_removal = self.board_appearance.has_any_remove_loops_override();
                #[cfg(not(target_arch = "wasm32"))]
                let outcome = window.show(
                    ctx,
                    &mut self.preferences,
                    &mut self.keymap,
                    &mut self.library_preferences,
                    self.session.libraries(),
                    &mut self.assistant,
                );
                #[cfg(target_arch = "wasm32")]
                let outcome = window.show(ctx, &mut self.preferences, &mut self.keymap, &mut self.library_preferences, self.session.libraries());
                if std::mem::take(&mut window.import_theme) {
                    self.start_theme_import(ctx, window.session());
                }
                if let Some(request) = window.scheme_file.take() {
                    self.start_canvas_scheme_file(ctx, window.session(), request);
                }
                match outcome {
                    preferences::Outcome::Open => {
                        self.preferences_cancel = Some(window.rollback());
                        self.dialog = Dialog::Preferences(window);
                    }
                    preferences::Outcome::Closed => {
                        if window.return_to_catalog {
                            self.parts.open = true;
                        }
                        ctx.request_repaint();
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    preferences::Outcome::AddAgent(form) => {
                        self.preferences_cancel = Some(window.rollback());
                        self.dialog = Dialog::Agent { form, return_to: Some(window) };
                        ctx.request_repaint();
                    }
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::Agent { mut form, return_to } => {
                self.preferences_cancel = return_to.as_ref().map(|window| window.rollback());
                if self.assistant.agent_dialog(ctx, &mut form) {
                    if let Some(window) = return_to {
                        self.dialog = Dialog::Preferences(window);
                    }
                    ctx.request_repaint();
                } else {
                    self.dialog = Dialog::Agent { form, return_to };
                }
            }
            Dialog::Report(mut draft) => {
                #[cfg(not(target_arch = "wasm32"))]
                draft.diagnostics.set_live(self.live_control.is_some() || self.assistant.connected());
                if issue_report::show(ctx, &mut draft) == issue_report::Outcome::Open {
                    self.dialog = Dialog::Report(draft);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::Updates => {
                if !self.updater.show(ctx) {
                    self.dialog = Dialog::Updates;
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::MenuEntry => {
                let (closed, offer) = self.menu_entry.show(ctx);
                if offer == menu_entry::Offer::Stop {
                    self.preferences.offer_appimage_menu_entry = false;
                }
                if !closed {
                    self.dialog = Dialog::MenuEntry;
                }
            }
            Dialog::About => {
                let mut close = false;
                let mut reporting = false;
                let closing = shell::dialog(ctx, "about_dialog", "About PCBCraft", |ui| {
                    ui.label(format!("PCBCraft {}", display_version()));
                    if let Some(revision) = BUILD_SHA {
                        ui.add(egui::Label::new(egui::RichText::new(format!("Commit {revision}")).monospace()).wrap().selectable(true));
                    }
                    ui.label("Electronics design for people and AI agents working together on the same board.");
                    ui.label(dim("MIT OR Apache-2.0. Third-party notices are in ATTRIBUTION.md."));
                    workspace::ribbon_licenses(ui);
                    pcbcraft_chrome::fonts::licenses(ui);
                    reporting = pcbcraft_chrome::controls::button(ui, "Report an Issue…").clicked();
                    close = pcbcraft_chrome::controls::named_button(ui, true, "Close", dialog_target!("about", "close")).clicked();
                });
                if reporting {
                    self.open_report();
                } else if !(closing || close) {
                    self.dialog = Dialog::About;
                }
            }
        }
    }

    /// Apply the panel style, palette, canvas colour scheme and zoom when they change, and take a
    /// finished theme or colour scheme file into the preferences.
    fn sync_style(&mut self, ctx: &egui::Context) {
        self.poll_theme_import();
        self.poll_canvas_scheme_file();
        self.preferences.panel_style.publish(ctx);
        let dark = self.preferences.is_dark(ctx.system_theme());
        let file = self.preferences.active_theme_file();
        let zoom = self.preferences.zoom();
        if self.applied.is_none() {
            pcbcraft_chrome::install(ctx);
        }
        let same =
            self.applied.as_ref().is_some_and(|(was_dark, was_file, was_zoom)| *was_dark == dark && was_file.as_ref() == file && *was_zoom == zoom);
        if !same {
            theme::apply_theme(ctx, dark, file);
            ctx.set_zoom_factor(zoom);
            self.applied = Some((dark, file.cloned(), zoom));
        }
        // Following resolves to the interface theme's scheme or the base's; `apply` changes
        // nothing when the same scheme is already in use.
        pcbcraft_chrome::canvas_scheme::apply(Some(&self.preferences.resolved_canvas_scheme(dark)));
    }

    /// Open the colour scheme import or export dialog the Preferences window `session` asked for;
    /// one at a time. An export captures the scheme in use now.
    fn start_canvas_scheme_file(&mut self, ctx: &egui::Context, session: u64, request: preferences::SchemeFile) {
        let export = (request == preferences::SchemeFile::Export).then(|| {
            let scheme = self.preferences.resolved_canvas_scheme(pcbcraft_chrome::theme::is_dark());
            (canvas_scheme_files::file_name(&scheme.name), pcbcraft_chrome::canvas_scheme::export(&scheme))
        });
        if let Err(e) = self.canvas_scheme_files.start(ctx, session, export) {
            self.message = Some(format!("Color scheme: {e}"));
        }
    }

    /// Take a finished colour scheme file dialog's result. A picked file is read and used while the
    /// Preferences window that asked for it is open, including while it waits behind the Add Agent
    /// dialog it opened, where Cancel can undo the choice; after that
    /// window closed it is only kept with the saved schemes, and refused if it would replace the
    /// scheme in use or the one an open Preferences window's Cancel puts back. A file accepted
    /// while a Preferences window is open survives its Cancel. A file that does not read is
    /// refused with the reason and changes nothing; a cancelled dialog changes nothing.
    fn poll_canvas_scheme_file(&mut self) {
        let Some((origin, done)) = self.canvas_scheme_files.poll() else { return };
        match done {
            Ok(canvas_scheme_files::Outcome::Imported(text)) => {
                let imported = match self.dialog.preferences_window() {
                    Some(window) => {
                        let imported = if window.session() == origin {
                            self.preferences.import_canvas_scheme(&text)
                        } else {
                            self.preferences.keep_canvas_scheme_file_besides(&text, window.kept_canvas_scheme())
                        };
                        // Cancel in the open window keeps the file and undoes only later edits.
                        if let Ok(id) = &imported {
                            window.keep_scheme_for_cancel(&self.preferences, id);
                            self.preferences_cancel = Some(window.rollback());
                        }
                        imported
                    }
                    None => self.preferences.keep_canvas_scheme_file(&text),
                };
                if let Err(e) = imported {
                    self.message = Some(format!("Color scheme import: {e}"));
                }
            }
            Ok(canvas_scheme_files::Outcome::Exported | canvas_scheme_files::Outcome::Cancelled) => {}
            Err(e) => self.message = Some(format!("Color scheme: {e}")),
        }
    }

    /// Open the theme file picker the Preferences window `session` asked for; one at a time.
    fn start_theme_import(&mut self, ctx: &egui::Context, session: u64) {
        if let Err(e) = self.theme_import.start(ctx, session) {
            self.message = Some(format!("Theme import: {e}"));
        }
    }

    /// Read a picked theme file into the preferences, or say why it was refused. It is used only
    /// while the Preferences window that asked for it is still open, including while it waits
    /// behind the Add Agent dialog it opened; once that window has closed,
    /// even if another has opened since, the file is just kept with the imported themes, and one
    /// that would replace the theme in use, or the one that other window's Cancel puts back, is
    /// refused. A cancelled picker changes nothing.
    fn poll_theme_import(&mut self) {
        match self.theme_import.poll() {
            Some((origin, Ok(Some(text)))) => {
                // While its Preferences window is open the theme is used as a draft that Cancel
                // can undo. After OK or Cancel the file is only kept, so a late picker never
                // changes a theme the person already confirmed or cancelled.
                let imported = match self.dialog.preferences_window() {
                    Some(window) if window.session() == origin => self.preferences.import_theme(&text),
                    Some(window) => self.preferences.keep_theme_besides(&text, window.kept_theme()),
                    None => self.preferences.keep_theme(&text),
                };
                if let Err(e) = imported {
                    self.message = Some(format!("Theme import: {e}"));
                }
            }
            Some((_, Err(e))) => self.message = Some(format!("Theme import: {e}")),
            Some((_, Ok(None))) | None => {}
        }
    }

    /// Require human input to enable a connection or export its credential-bearing configuration.
    /// Synthetic input may still revoke the endpoint or close this dialog.
    #[cfg(not(target_arch = "wasm32"))]
    fn local_mcp_dialog(&mut self, ctx: &egui::Context, mut error: Option<String>, mut copied: bool) {
        let mut close = false;
        let dismissed = shell::dialog(ctx, "local_mcp", "Connect AI assistants", |ui| {
            if let Some(control) = &self.live_control {
                ui.label("Clients with this configuration can inspect and edit this project and control its editor windows.");
                let disable = ui
                    .horizontal(|ui| {
                        if pcbcraft_chrome::controls::enabled_button(
                            ui,
                            pcbcraft_chrome::automation::human_input(ctx),
                            if copied { "Configuration copied" } else { "Copy configuration" },
                        )
                        .clicked()
                            && pcbcraft_chrome::automation::human_input(ctx)
                        {
                            ctx.copy_text(control.client_configuration());
                            copied = true;
                        }
                        pcbcraft_chrome::controls::button(ui, "Disable connection").clicked()
                    })
                    .inner;
                if disable {
                    self.live_control = None;
                    copied = false;
                }
            } else {
                ui.label("Let a local MCP client inspect and edit this project and control its editor windows.");
                if pcbcraft_chrome::controls::enabled_button(ui, pcbcraft_chrome::automation::human_input(ctx), "Enable local connection").clicked()
                    && pcbcraft_chrome::automation::human_input(ctx)
                {
                    match live_control::LiveControl::start(ctx) {
                        Ok(control) => {
                            self.live_control = Some(control);
                            error = None;
                        }
                        Err(reason) => error = Some(format!("Could not start the local connection: {reason}")),
                    }
                }
            }
            if let Some(error) = &error {
                ui.label(shell::error(error.as_str()));
            }
            close = pcbcraft_chrome::controls::named_button(ui, true, "Close", dialog_target!("local_mcp", "close")).clicked();
        });
        if !(close || dismissed) {
            self.dialog = Dialog::LocalMcp { error, copied };
        }
    }

    /// Run at most one live request after completed file jobs, before any window draws. Document
    /// commands advance the same revision used by the canvas and save status, and the status bar
    /// names the edit; window commands change only views, windows and settings. A stopped
    /// listener clears the enabled state and reports why.
    #[cfg(not(target_arch = "wasm32"))]
    fn poll_live_control(&mut self, ctx: &egui::Context) {
        if let Some(request) = self.next_live_request() {
            self.run_live_request(ctx, request);
        }
    }

    /// Run at most one live request on a logic-only pass, when no window paints. A `ui.*`
    /// command needs a painted layout and native focus, so it is answered at once as
    /// `unavailable` with `blocker: window_not_visible` rather than left to expire in the slot.
    #[cfg(not(target_arch = "wasm32"))]
    fn poll_live_control_unpainted(&mut self, ctx: &egui::Context) {
        let Some(request) = self.next_live_request() else { return };
        match live_control::needs_painted_window(request.body()) {
            Some(failure) => request.answer(Err(failure)),
            None => self.run_live_request(ctx, request),
        }
    }

    /// Take the waiting live request, if any. A stopped listener clears the enabled state and
    /// reports why.
    #[cfg(not(target_arch = "wasm32"))]
    fn next_live_request(&mut self) -> Option<live_control::Request> {
        match self.live_control.as_ref().map(live_control::LiveControl::poll)? {
            Ok(request) => request,
            Err(error) => {
                self.live_control = None;
                self.message = Some(error);
                None
            }
        }
    }

    /// Dispatch an authenticated live request, deferring expensive snapshot work before execution.
    /// An edit that leaves a named net unlabelled shows its `net_names_lost` status warning.
    #[cfg(not(target_arch = "wasm32"))]
    fn run_live_request(&mut self, ctx: &egui::Context, request: live_control::Request) {
        self.discard_stale_package_replacement();
        let Some(mut request) = self.handle_check_job(ctx, request, false) else { return };
        if self.defer_design_check(ctx, request.body()) {
            self.start_remote_check(ctx, request, false);
            return;
        }
        if self.defer_fabrication(request.body()) {
            self.start_remote_fabrication(ctx, request, false);
            return;
        }
        if self.defer_copper(request.body()) {
            self.start_remote_copper(ctx, request, false);
            return;
        }
        if self.defer_pair(request.body()) {
            self.start_remote_pair(ctx, request, false);
            return;
        }
        if self.defer_package_completion(request.body()) {
            self.start_remote_package_completion(ctx, request, false);
            return;
        }
        if live_control::is_adoption(request.body()) {
            self.start_remote_adoption(ctx, request, false);
            return;
        }
        if self.defer_netlist_comparison(request.body()) {
            self.start_remote_netlist_comparison(ctx, request, false);
            return;
        }
        let revision = self.session.revision();
        let result = request.dispatch(self, ctx);
        if let Some(live) = &self.live_control {
            self.automation.authorize(live.automation_owner(false, request.generation()));
        }
        if self.session.revision() != revision {
            self.views.sync(&self.session);
            self.discard_stale_package_replacement();
            let title = request.body()["params"]["command"].as_str().and_then(command).map_or("Edit", |command| command.title);
            self.message = None;
            self.file_notice = Some(format!("{title} through MCP"));
            self.note_reply_net_names_lost(result.as_ref().unwrap_or(&Value::Null));
            request.warn(self.session.model_notices());
        }
        self.answer_or_hold(request, result, false);
        self.repaint_editors(ctx);
    }

    /// Drive a complete frame for embedded/test hosts that don't call eframe's logic hook.
    pub fn frame(&mut self, ui: &mut Ui) {
        self.frame_inner(ui, false);
    }

    /// Adopt project file results and handle Close before considering a timed Save, even in
    /// a logic-only native pass. Repaint hosts when adoption or finishing a job changes them.
    fn project_file_tick(&mut self, ctx: &egui::Context) {
        self.handle_close_request(ctx);
        self.poll_render(ctx);
        // The desktop command line's open starts once, before this frame's poll can report it.
        #[cfg(not(target_arch = "wasm32"))]
        self.begin_startup_open(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        let update = if let Some(mut working_folder) = self.fabrication_exports.working_folder_guard() {
            let update = self.files.poll(&mut self.session, ctx);
            *working_folder = self.files.package_excluded_folder().map(std::path::Path::to_owned);
            update
        } else {
            // Defer adopting a completed save/open while a package folder worker is inside its
            // stage-through-commit boundary so the two never cross each other without blocking UI.
            ctx.request_repaint_after(std::time::Duration::from_millis(8));
            None
        };
        #[cfg(target_arch = "wasm32")]
        let update = self.files.poll(&mut self.session, ctx);
        // Validate automatic ZIP reads against the project adopted this tick, even when
        // both workers finish before the same frame and the review pane survives the switch.
        self.poll_manufacturing(ctx);
        // A command-line startup open that failed also prints its error once to the launching
        // terminal, the same line the status bar shows; result-free frames leave the arming
        // intact. Only begin_startup_open arms it, so picker and recents opens never print.
        #[cfg(not(target_arch = "wasm32"))]
        self.report_startup_open(update.as_ref());
        if let Some(update) = update {
            match update {
                update @ (project_files::Update::Opened | project_files::Update::OpenedExample | project_files::Update::Started) => {
                    self.views.bind_opened_project(&self.session);
                    for view in self.views.all_mut() {
                        view.fit_opened_project();
                    }
                    self.home = false;
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.home_open_path = None;
                    }
                    // A report draft is discarded only by its own Close or Escape; its generated
                    // details now describe the opened project.
                    let details = self.report_details();
                    if let Dialog::Report(draft) = &mut self.dialog {
                        draft.refresh_details(details);
                    } else {
                        self.dismiss_unapplied_preferences();
                        self.dialog = Dialog::None;
                    }
                    self.message = None;
                    self.placement_notice = None;
                    // An example copy has no file yet; say how to keep it instead of where it came from.
                    self.file_notice = match update {
                        project_files::Update::OpenedExample => Some(example_projects::notice().to_owned()),
                        // Like New Project, which says nothing either.
                        project_files::Update::Started => None,
                        _ => Some(self.files.open_notice()),
                    };
                }
                project_files::Update::Message(text) => {
                    // On desktop this outcome is a completed save, not a picker cancel.
                    #[cfg(not(target_arch = "wasm32"))]
                    if !self.files.dirty(&self.session) {
                        self.recovery.saved(&self.session, ctx);
                    }
                    self.placement_notice = None;
                    self.file_notice = Some(text);
                }
                #[cfg(not(target_arch = "wasm32"))]
                project_files::Update::Template(project) => {
                    self.placement_notice = None;
                    self.open_template_form(project);
                }
                #[cfg(not(target_arch = "wasm32"))]
                project_files::Update::Imported { report, standalone_board, remember_directories } => {
                    self.placement_notice = None;
                    if let Some(directories) = remember_directories {
                        self.files.model_directories.clone_from(&directories);
                        self.preferences.set_kicad_model_directories(directories);
                    }
                    self.finish_kicad_import(report, standalone_board);
                }
                #[cfg(not(target_arch = "wasm32"))]
                project_files::Update::EasyEDAImported { report } => {
                    self.placement_notice = None;
                    self.finish_easyeda_import(report);
                }
                project_files::Update::Error(error) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    if matches!(self.dialog, Dialog::KiCadImport(kicad_import_ui::Status::Loading)) {
                        self.dialog = Dialog::KiCadImport(kicad_import_ui::Status::Failed(error.clone()));
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    if matches!(self.dialog, Dialog::EasyEDAImport(easyeda_import_ui::Status::Loading)) {
                        self.dialog = Dialog::EasyEDAImport(easyeda_import_ui::Status::Failed(error.clone()));
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    let shown = self.refuse_template(&error);
                    #[cfg(target_arch = "wasm32")]
                    let shown = false;
                    self.message = (!shown).then_some(error);
                }
            }
            self.repaint_editors(ctx);
        }
        // After the project result: a project opened in this tick closes Home first, and the
        // reason for a dropped package is not cleared with the old status.
        self.finish_gerber_viewer(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.clear_idle_import_loading();
        #[cfg(not(target_arch = "wasm32"))]
        self.begin_startup_live_mcp(ctx);
        self.finish_waiting(ctx);
        self.poll_startup_recovery(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.offer_menu_entry();
    }

    /// Offer the AppImage's application menu entry once per run, after any recovery offer and
    /// only when no dialog, project or library file job, or waiting edit is open.
    #[cfg(not(target_arch = "wasm32"))]
    fn offer_menu_entry(&mut self) {
        if self.recovery.settled()
            && !self.close_allowed
            && !self.files.busy()
            && !self.library_sources.busy()
            && !self.library_mutation_busy()
            && !self.library_editors.busy()
            && self.waiting.is_none()
            && matches!(self.dialog, Dialog::None)
            && self.menu_entry.take_startup_offer(self.preferences.offer_appimage_menu_entry)
        {
            self.dialog = Dialog::MenuEntry;
        }
    }

    /// Native timers, admitted background jobs and live requests run without painting, so a
    /// minimized, hidden or fully covered window still answers MCP. UI input and screenshots
    /// need a painted layout and are refused there; see [`Self::poll_live_control_unpainted`].
    #[cfg(not(target_arch = "wasm32"))]
    fn native_project_tick(&mut self, ctx: &egui::Context, now: std::time::Duration) {
        if self.fabrication_exports.package_busy() {
            self.collect_export_completion();
        }
        self.project_file_tick(ctx);
        self.discard_stale_package_replacement();
        self.autosave_tick(ctx, now);
        self.poll_remote_check(ctx);
        self.poll_remote_fabrication(ctx);
        self.poll_remote_copper(ctx);
        self.poll_remote_pair(ctx);
        self.poll_remote_adoption(ctx);
        self.poll_remote_package_completion(ctx);
        self.poll_remote_netlist_comparison(ctx);
        self.poll_remote_screenshots(ctx);
        self.poll_remote_library_waits(ctx);
        // Finish library and zone fill workers a hidden window started, before the next request.
        self.poll_library_sources(ctx);
        self.poll_model_previews(ctx);
        self.poll_zone_fills(ctx);
        self.poll_versions(ctx);
        self.poll_board_comparisons(ctx);
        self.poll_live_control_unpainted(ctx);
        self.assistant.poll_chat_events(ctx);
        self.update_tick(ctx);
    }

    /// Check once per app, then repaint every editor window when the shared result changes.
    #[cfg(not(target_arch = "wasm32"))]
    fn update_tick(&mut self, ctx: &egui::Context) {
        if self.updater.tick(ctx, self.preferences.check_updates_automatically) {
            self.repaint_editors(ctx);
        }
    }

    /// Release a finished export slot before project saves. Queue collisions for a painted pass;
    /// a logic-only tick must not open a modal.
    fn collect_export_completion(&mut self) {
        let completion = self.fabrication_exports.poll();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(board_outputs::Completed { kind: board_outputs::Kind::Step, result }) = &completion {
            let note = self.step_export_note.take();
            if matches!(result, Ok(board_outputs::Outcome::Saved(_))) {
                self.message.take_if(|message| message.starts_with(manufacturing::EXPORT_OPEN_ERROR));
                let saved = format!("Saved {}", board_outputs::Kind::Step.label());
                self.saved_step_notice = Some(match note {
                    Some(note) => format!("{saved}. {note}"),
                    None => saved,
                });
                return;
            }
        }
        match completion {
            #[cfg(not(target_arch = "wasm32"))]
            Some(board_outputs::Completed { kind: kind @ board_outputs::Kind::FabricationPackage, result: Ok(board_outputs::Outcome::Saved(_)) }) => {
                self.package_status = Some(Ok(format!("Saved {}", kind.label())));
            }
            #[cfg(not(target_arch = "wasm32"))]
            Some(board_outputs::Completed { kind: board_outputs::Kind::FabricationPackage, result: Err(error) }) => {
                self.package_status = Some(Err(error));
            }
            Some(board_outputs::Completed { kind, result: Ok(board_outputs::Outcome::Saved(_)) }) => {
                // A later save replaces the previous review status, not unrelated errors.
                self.message.take_if(|message| message.starts_with(manufacturing::EXPORT_OPEN_ERROR));
                self.placement_notice = None;
                self.file_notice = Some(format!("Saved {}", kind.label()));
            }
            #[cfg(not(target_arch = "wasm32"))]
            Some(board_outputs::Completed { kind, result: Ok(board_outputs::Outcome::SavedWithWarning(warning)) }) => {
                self.package_status = Some(Ok(format!("Saved {}. {warning}", kind.label())));
            }
            #[cfg(not(target_arch = "wasm32"))]
            Some(board_outputs::Completed {
                result: Ok(board_outputs::Outcome::PackageExists { view, opening, destination, generation, run, error }),
                ..
            }) => {
                self.pending_package = Some(Box::new(output_setup::ReplacePackage::new(view, opening, destination, generation, *run, error)));
            }
            #[cfg(any(test, target_arch = "wasm32"))]
            Some(board_outputs::Completed { kind, result: Ok(board_outputs::Outcome::DownloadRequested) }) => {
                self.placement_notice = None;
                self.file_notice = Some(format!("Requested {} download; check your browser", kind.label()));
            }
            Some(board_outputs::Completed { result: Ok(board_outputs::Outcome::Cancelled), .. }) | None => {}
            Some(board_outputs::Completed { result: Err(error), .. }) => self.message = Some(error),
        }
    }

    /// Publish folder status after file and live commands have updated their own notices.
    /// Preserve actionable errors verbatim and keep a concurrent project notice visible.
    #[cfg(not(target_arch = "wasm32"))]
    fn present_package_status(&mut self) {
        let Some(status) = self.package_status.take() else { return };
        if status.is_ok() {
            self.message.take_if(|message| message.starts_with(manufacturing::EXPORT_OPEN_ERROR));
        }
        let text = match status {
            Err(error) if self.message.is_none() => {
                self.message = Some(error);
                return;
            }
            Ok(text) | Err(text) => text,
        };
        self.placement_notice = None;
        self.file_notice = Some(match self.file_notice.take() {
            Some(project) => format!("{project} · {text}"),
            None => text,
        });
    }

    /// Process explicit editor actions before timed Save on a painted pass. The framework
    /// path uses the same monotonic clock as logic-only passes; embedded hosts use input time.
    fn frame_inner(&mut self, ui: &mut Ui, _native_framework: bool) {
        let ctx = ui.ctx().clone();
        // The launch splash takes keyboard input before any shortcut dispatch can act on it.
        if let Some(splash) = &mut self.launch_splash {
            splash.take_input(&ctx);
        }
        // Apply source availability before restored readers capture their catalog generation.
        self.sync_library_preferences();
        #[cfg(not(target_arch = "wasm32"))]
        self.update_tick(&ctx);
        self.poll_library_sources(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_model_previews(&ctx);
        let before = self.frame_state();
        self.end_library_pin_highlight();
        self.sync_style(&ctx);
        shell::set_system_window_buttons(&ctx, self.system_window_buttons);
        // The window showing open command search draws it in place of its ribbon control.
        pcbcraft_chrome::controls::set_command_search_window(
            &ctx,
            matches!(self.dialog, Dialog::CommandSearch(_)).then(|| editor_windows::viewport(self.window_dialog_host().unwrap_or(self.views.main))),
        );
        let _language_scope = pcbcraft_chrome::i18n::scope(self.preferences.language);
        self.checkpoint_arrangements();
        self.library_editors.poll();
        self.poll_library_publication(&ctx);
        self.adopt_opened_library(&ctx);
        self.sync_library_bindings();
        self.collect_export_completion();
        self.project_file_tick(&ctx);
        self.views.sync(&self.session);
        self.sync_arrangements(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.finish_step_export_notice();
            self.offer_package_replacement();
            self.library_checks.poll(&self.session.libraries().cache_identity());
            self.poll_remote_check(&ctx);
            self.poll_remote_fabrication(&ctx);
            self.poll_remote_copper(&ctx);
            self.poll_remote_pair(&ctx);
            self.poll_remote_adoption(&ctx);
            self.poll_remote_package_completion(&ctx);
            self.poll_remote_netlist_comparison(&ctx);
            self.poll_remote_screenshots(&ctx);
            self.poll_remote_library_waits(&ctx);
            self.poll_live_control(&ctx);
        }
        self.poll_route_previews();
        #[cfg(not(target_arch = "wasm32"))]
        self.present_package_status();
        if self.views.hosts.contains_key(&editor_layout::HostId::ROOT) {
            self.editor_host_frame(ui, self.integrated_titlebar);
            let loading = self.startup_loading();
            if let Some(splash) = &mut self.launch_splash
                && !splash.show(&ctx, loading)
            {
                self.launch_splash = None;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.root_window_title(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.detached_editor(&ctx);
        self.finish_editor_drag(&ctx);
        self.finish_view_actions(&ctx);
        // Immediate child viewports publish this frame's input only during detached_editor.
        self.open_saved_fabrication_when_ready(&ctx);
        self.repaint_for_saved_fabrication(&ctx);
        self.poll_copper_preparations(&ctx);
        self.poll_zone_fills(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_versions(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_board_comparisons(&ctx);
        for view in self.views.all_mut() {
            // Canvas input runs after the card; use its final selection before publication.
            #[cfg(not(target_arch = "wasm32"))]
            if view.board.reference_check.needs_sync() {
                let board = view.board.target.and_then(|target| self.session.project()?.board_view(target));
                let selection = board.and_then(|board| Self::reference_check_selection(view, board));
                if view.board.reference_check.sync(&self.session, board, selection) {
                    ctx.request_repaint();
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            if view.board.reference_check.poll(&self.session, view.board.target) {
                ctx.request_repaint_after(std::time::Duration::from_millis(8));
            }
            let had_deferred = view.board.drc.has_deferred_frame_hint();
            if view.board.drc.poll(&self.session, view.board.target) {
                ctx.request_repaint_after(std::time::Duration::from_millis(8));
            }
            if had_deferred && !view.board.drc.has_deferred_frame_hint() {
                view.cancel_board_pending_frame();
            }
        }
        if self.views.drop_stale_report_probe(&self.session) {
            self.repaint_editors(&ctx);
        }
        self.finish_arrangement_action(&ctx);
        self.checkpoint_arrangements();
        if let Some(notice) = self.arrangements.notice.take() {
            self.message = Some(notice);
        }
        // An edit that pins a model it could not embed says so once, on every platform.
        if self.session.revision() != self.model_notice_revision {
            self.model_notice_revision = self.session.revision();
            let notices: Vec<&str> = self.session.model_notices().iter().filter_map(|notice| notice["message"].as_str()).collect();
            if !notices.is_empty() {
                self.message = Some(notices.join(" "));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let now =
                if _native_framework { self.autosave.now() } else { std::time::Duration::from_secs_f64(ctx.input(|input| input.time).max(0.0)) };
            self.autosave_tick(&ctx, now);
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.warn_before_leaving();
            let had_notice = self.browser_recovery.notice().is_some();
            // After UI and dialog actions in this frame, so edits, replacements and closes land
            // in browser storage before the frame ends.
            let dirty = self.files.dirty(&self.session);
            let mut repaint = false;
            if let Some(error) = self.browser_recovery.tick(&mut self.session, dirty)
                && self.message.is_none()
            {
                self.message = Some(format!("Could not remove the previous recovery copy: {error}"));
                repaint = true;
            }
            if (!had_notice && self.browser_recovery.notice().is_some()) || repaint {
                self.repaint_editors(&ctx);
            }
            if self.browser_recovery.has_pending_cleanup() {
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
        if self.frame_changed(&before) {
            self.repaint_editors(&ctx);
        }
    }

    /// Draw the same editor in any visible window. Project dialogs, Home and the assistant
    /// belong to the current main host, whose native identity can survive the original window.
    /// Definition and project panes share the same host layout and focus routing. Arrangement forms stay in their initiating host and block edits in every window.
    /// Blocked project actions disable editor controls, while native window interactions remain
    /// enabled above project dialogs and still route Close through the shared lifecycle policy.
    fn editor_host_frame(&mut self, ui: &mut Ui, integrated_titlebar: bool) {
        let ctx = ui.ctx().clone();
        #[cfg(not(target_arch = "wasm32"))]
        let observing = self.automation.observing;
        #[cfg(target_arch = "wasm32")]
        let observing = false;
        #[cfg(not(target_arch = "wasm32"))]
        let painted_dialog = std::mem::discriminant(&self.dialog);
        pcbcraft_chrome::automation::begin(ui.ctx(), observing);
        let workspace = self.editor_host_contents(ui, integrated_titlebar);
        self.paint_frame_rate(ui, workspace);
        // Native host gestures remain outside every workspace's early return,
        // while automation publishes only after the complete host pass.
        if integrated_titlebar {
            shell::resize_window_edges(ui);
        }
        if let Some(icon) = self.views.active.nav_toggle.active_cursor(&ctx) {
            ctx.set_cursor_icon(icon);
        }
        self.editor_drag_cursor(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.automation_painted(ui.ctx(), painted_dialog);
    }

    /// Handle toggleable pointer-motion navigation keys and nav-mode `Escape` across all canvas
    /// workspaces (Schematic, Board, Library Editor, Manufacturing, and 3D Render).
    fn nav_mode_shortcuts(&mut self, ctx: &egui::Context, main: bool) {
        if main && self.home {
            self.views.active.nav_toggle.clear();
            return;
        }
        // Command Search (native only) leaves the modes as they are; any other dialog ends them.
        #[cfg(not(target_arch = "wasm32"))]
        let keeps_modes = matches!(self.dialog, Dialog::None | Dialog::CommandSearch(_));
        #[cfg(target_arch = "wasm32")]
        let keeps_modes = matches!(self.dialog, Dialog::None);
        if !keeps_modes {
            for view in self.views.all_mut() {
                view.nav_toggle.clear();
            }
            return;
        }
        if !matches!(self.dialog, Dialog::None)
            || self.files.busy()
            || self.project_action_pending()
            || self.parts.is_modal()
            || self.views.active.library.is_some()
            || self.views.active.shows_unavailable_document()
            || self.views.active.schematic.text_edit.is_some()
        {
            return;
        }
        if !ctx.input(|input| input.focused) || ctx.egui_wants_keyboard_input() || ctx.text_edit_focused() || egui::Popup::is_any_open(ctx) {
            return;
        }
        if self.views.active.nav_toggle.active.is_some() && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            self.views.active.nav_toggle.clear();
            self.repaint_editors(ctx);
            return;
        }
        let ids = [keymap::VIEW_PAN_MODE, keymap::VIEW_ORBIT_MODE, keymap::VIEW_ZOOM_MODE];
        while let Some((index, repeat)) = ctx.input_mut(|input| self.keymap.consume_any_with_repeat(input, &ids)) {
            if repeat {
                continue;
            }
            let pointer = ctx.input(|input| input.pointer.hover_pos());
            if self.views.active.nav_toggle.active.is_some() || pointer.is_some_and(|pos| self.pointer_can_start_nav_mode(ctx, pos)) {
                self.views.active.nav_toggle.apply_command(nav_mode::TOGGLE_MODES[index].1, None, pointer);
                self.repaint_editors(ctx);
            }
        }
    }

    /// Whether `pos` lies over the focused canvas surface or its bottom navigation bar,
    /// unblocked by floating cards, popups, menus, toolbars, sidebars, or dialogs.
    fn pointer_can_start_nav_mode(&self, ctx: &egui::Context, pos: egui::Pos2) -> bool {
        let host = self.views.hosts.get(&self.views.host);
        let active = &self.views.active;
        let active_pane_rect = host.and_then(|host| host.rects.iter().find(|(id, _)| *id == active.id()).map(|(_, rect)| *rect));
        let over_workspace_card = host.is_some_and(|host| host.workspace_cards.iter().any(|card| card.contains(pos)));
        if host.is_some_and(|host| host.navigation_bars.iter().any(|bar| bar.contains(pos)))
            && active_pane_rect.is_none_or(|pane| pane.contains(pos))
            && ctx.layer_id_at(pos).is_none_or(|layer| layer.order <= egui::Order::Middle)
        {
            // Floating cards can cover a stationary bar and share its Middle layer order.
            return !over_workspace_card;
        }
        let background_layer = ctx.layer_id_at(pos).is_none_or(|layer| layer.order == egui::Order::Background);
        if let Some(render) = &active.render {
            return render.mesh_ready_rect().is_some_and(|canvas| canvas.contains(pos))
                && !render.cards.into_iter().flatten().any(|card| card.is_positive() && card.contains(pos))
                && !over_workspace_card
                && background_layer;
        }
        if let Some(mfg) = &active.manufacturing {
            return mfg.is_opened()
                && mfg.camera.painted_rect().is_some_and(|canvas| canvas.contains(pos))
                && !over_workspace_card
                && background_layer;
        }
        if let Some(doc_id) = active.definition {
            return self
                .library_editors
                .view_camera(doc_id, active.id())
                .and_then(canvas_camera::Camera::painted_rect)
                .is_some_and(|canvas| canvas.contains(pos))
                && !self.library_editors.view_covered_cards(doc_id, active.id()).iter().any(|card| card.contains(pos))
                && !over_workspace_card
                && background_layer;
        }
        if active.library.is_some() || active.unavailable() {
            return false;
        }
        if active.workspace == Workspace::Board && active.board.target.is_none() {
            return false;
        }
        active.camera.painted_rect().is_some_and(|canvas| canvas.contains(pos))
            && !active.canvas_cards.iter().any(|card| card.contains(pos))
            && !over_workspace_card
            && background_layer
    }

    /// Paint the optional bottom-right FPS readout on the main host over the active workspace.
    /// Restricting sampling to the main host avoids double-counting `unstable_dt` when detached
    /// editor windows render in the same frame.
    fn paint_frame_rate(&mut self, ui: &mut Ui, workspace: egui::Rect) {
        if self.views.host != self.views.main {
            return;
        }
        let mut covered = Vec::new();
        let mut nav_bars = Vec::new();
        if !self.home {
            if let Some(host) = self.views.hosts.get(&self.views.host) {
                covered.extend_from_slice(&host.workspace_cards);
                nav_bars.extend_from_slice(&host.navigation_bars);
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let assistant = self.assistant.covered_rect(workspace);
                if assistant.is_positive() {
                    covered.push(assistant);
                }
            }
        }
        let renderer = if self.renderer_label.is_empty() { "CPU" } else { self.renderer_label.as_str() };
        let meta = pcbcraft_chrome::frame_rate::FrameMeta { frame_cpu_ms: self.frame_cpu_ms, renderer };
        let interactive = matches!(self.dialog, Dialog::None) && !self.parts.is_modal();
        ui.add_enabled_ui(interactive, |ui| {
            pcbcraft_chrome::frame_rate::paint(
                ui,
                workspace,
                &covered,
                &nav_bars,
                self.preferences.show_frame_rate,
                &mut self.preferences.frame_rate_details,
                meta,
                &mut self.frame_rate,
            );
        });
    }

    /// Dispatch workspace content without bypassing the common native-host epilogue, returning
    /// the main workspace rectangle above the status bar for host-level overlays.
    fn editor_host_contents(&mut self, ui: &mut Ui, integrated_titlebar: bool) -> egui::Rect {
        let ctx = ui.ctx().clone();
        self.observe_editor_drag(&ctx);
        self.editor_window_geometry(&ctx);
        let main = self.views.host == self.views.main;
        self.editor_window_focus(&ctx);
        self.views.sync(&self.session);
        let focus_after_drop = self.editor_pointer_focus(&ctx);
        self.sync_library_focus();
        self.pending_clipboard_response(&ctx);
        self.nav_mode_shortcuts(&ctx, main);
        if !self.views.is_split()
            && let Some(host) = self.views.hosts.get_mut(&self.views.host)
        {
            host.navigation_bars.clear();
        }
        // Manufacturing and the 3D render return before `shortcuts`, but their ribbon shows Ctrl+K.
        #[cfg(not(target_arch = "wasm32"))]
        if (self.views.active.render.is_some() || self.views.active.manufacturing.is_some())
            && !(main && self.home)
            && matches!(self.dialog, Dialog::None)
            && !self.files.busy()
            && !self.project_action_pending()
            && ctx.input(|input| input.focused)
            && !ctx.egui_wants_keyboard_input()
            && self.keymap.consume_ignoring(&ctx, keymap::FILE_COMMAND_SEARCH, &keymap::inactive_outside_editors())
        {
            self.open_command_search(&ctx);
        }
        if self.views.active.render.is_some() && !(main && self.home) {
            return self.render_frame(ui, integrated_titlebar);
        }
        if self.views.active.manufacturing.is_some() && !(main && self.home) {
            return self.manufacturing_frame(ui, integrated_titlebar);
        }
        if self.views.active.library.is_some() && !(main && self.home) {
            return self.library_workspace_frame(ui, integrated_titlebar);
        }
        if self.views.active.definition.is_some() && !(main && self.home) {
            return self.library_frame(ui, integrated_titlebar);
        }
        let before = self.frame_state();
        let had_dialog = !matches!(self.dialog, Dialog::None);
        let was_home = self.home;
        self.pointer = self.pointer_next.take();
        self.post_placement_shortcut(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        let assistant_keys = main && self.assistant_shortcuts(&ctx, &[]);
        #[cfg(target_arch = "wasm32")]
        let assistant_keys = false;
        if main || (!self.home && !had_dialog) {
            self.shortcuts(&ctx, assistant_keys, self.views.active.id());
        }
        let integrated = std::mem::replace(&mut self.integrated_titlebar, integrated_titlebar);
        let enabled = !self.project_action_pending()
            && (main || (!self.home && !had_dialog))
            && self.window_dialog_host().is_none()
            && self.arrangement_dialog_host().is_none()
            && self.rule_dialog_host().is_none();
        self.app_bar(ui, enabled);
        let overlay_rect = ui
            .add_enabled_ui(enabled, |ui| {
                let (overlay_rect, workspace) = if self.home && main {
                    self.status(ui);
                    let area = ui.available_rect_before_wrap();
                    self.home_page(ui);
                    (area, None)
                } else {
                    let ribbon = self.ribbon(ui);
                    self.views.sync(&self.session);
                    if !matches!(self.dialog, Dialog::None) {
                        self.cancel_dialog_gestures();
                    }
                    if egui::DragAndDrop::payload::<PartDrag>(&ctx).is_some_and(|drag| !self.views.active.accepts(drag.source, &self.session)) {
                        egui::DragAndDrop::clear_payload(&ctx);
                    }
                    self.duplicate_references_notice(ui);
                    self.status(ui);
                    #[cfg(not(target_arch = "wasm32"))]
                    if self.views.active.is_simulation() {
                        self.simulation_waveform_split(ui);
                    }
                    let workspace = ui.available_rect_before_wrap();
                    self.editor_workspace_with_click(ui, workspace, focus_after_drop);
                    self.paint_ribbon_background(ribbon);
                    (workspace, Some(workspace))
                };
                #[cfg(not(target_arch = "wasm32"))]
                if main {
                    let can_edit = workspace.is_some() && matches!(self.dialog, Dialog::None) && !self.files.busy() && !self.project_action_pending();
                    self.host_assistant(&ctx, workspace, can_edit, self.session.project().is_some());
                }
                #[cfg(target_arch = "wasm32")]
                let _ = workspace;
                overlay_rect
            })
            .inner;
        self.integrated_titlebar = integrated;
        let dialog_host = self.dialog_host();
        if self.views.host == dialog_host {
            self.project_dialogs(&ctx);
        } else if (!had_dialog && !matches!(self.dialog, Dialog::None)) || (!was_home && self.home) {
            ctx.send_viewport_cmd_to(editor_windows::viewport(dialog_host), egui::ViewportCommand::Focus);
        }
        self.views.sync(&self.session);
        if ctx.viewport_id() != egui::ViewportId::ROOT && self.pointer != self.pointer_next {
            ctx.request_repaint();
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        if self.frame_changed(&before) {
            self.repaint_editors(&ctx);
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        overlay_rect
    }
}

/// The grid point under the pointer when it is over this canvas and not over a panel floating on
/// it, snapped by the pane's own camera as a click there would be. Call it before drawing the
/// canvas, while `ui` still has the canvas's whole rectangle available.
fn pointer_on_canvas(ui: &Ui, camera: &schematic_canvas::Camera) -> Option<pcbcraft_engine::schematic::Point> {
    let rect = ui.available_rect_before_wrap();
    let pointer = ui.input(|input| input.pointer.hover_pos())?;
    ui.rect_contains_pointer(rect).then(|| camera.snap(pointer, rect))
}

impl eframe::App for PcbApp {
    /// Deliver authenticated synthetic input before egui builds its pointer/keyboard state.
    #[cfg(not(target_arch = "wasm32"))]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.automation_input(ctx, input);
    }
    /// Service project files and timers here only if this integration pass has no UI callback.
    /// A painted pass services timers after explicit actions such as Open have run.
    #[cfg(not(target_arch = "wasm32"))]
    fn logic(&mut self, ctx: &egui::Context, frame: &mut Frame) {
        if frame.is_logic_only() {
            let _pass = diagnostics::ui_pass(ctx);
            let now = self.autosave.now();
            self.native_project_tick(ctx, now);
        }
    }

    /// Draw visible hosts, then release a dismissed native root and
    /// flush changed presentation settings and desktop history without an electrical edit or save.
    fn ui(&mut self, ui: &mut Ui, frame: &mut Frame) {
        #[cfg(not(target_arch = "wasm32"))]
        let _pass = diagnostics::ui_pass(ui.ctx());
        self.frame_cpu_ms = frame.info().cpu_usage.map_or(0.0, |seconds| f64::from(seconds) * 1000.0);
        let before = self.preferences.clone();
        let previous_keymap = self.persisted_keymap().into_owned();
        let previous_libraries = self.library_preferences.clone();
        self.frame_inner(ui, !IN_BROWSER);
        #[cfg(not(target_arch = "wasm32"))]
        if !self.views.hosts.contains_key(&editor_layout::HostId::ROOT) {
            // Release the native surface after the frame; surviving host/window IDs stay put.
            frame.retire_root_window();
        }
        let changed = self.preferences != before
            || *self.persisted_keymap() != previous_keymap
            || self.library_preferences != previous_libraries
            || self.board_appearance.dirty
            || self.routing_presets.dirty
            || self.view_presets.dirty
            || self.outline_corner_memory.dirty;
        #[cfg(not(target_arch = "wasm32"))]
        let changed = self.assistant.take_settings_changed() || changed;
        #[cfg(not(target_arch = "wasm32"))]
        let changed = self.files.recent.take_changed() || changed;
        // eframe's own save runs every 30 seconds, too late if the page reloads right after a change.
        let store_layout =
            self.arrangements.dirty && ui.ctx().input(|input| input.time - self.arrangements.last_flush >= 1.0 || input.pointer.any_released());
        if (changed || store_layout)
            && let Some(storage) = frame.storage_mut()
        {
            self.save(storage);
            storage.flush();
            self.arrangements.dirty = false;
            self.arrangements.last_flush = ui.ctx().input(|input| input.time);
        }
    }

    /// Persist presentation state and desktop history; unsupported arrangement records stay intact.
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string(native_sources::STORAGE_KEY, self.library_sources.storage_text());
        #[cfg(not(target_arch = "wasm32"))]
        self.library_sources.saving_git_sources();
        self.checkpoint_arrangements();
        if let Some(text) = self.arrangements.storage_text() {
            storage.set_string(arrangements::STORAGE_KEY, text);
        }
        storage.set_string(PREFERENCES_KEY, self.preferences.to_text());
        storage.set_string(keymap::STORAGE_KEY, self.persisted_keymap().to_text());
        storage.set_string(placement_filters::STORAGE_KEY, serde_json::to_string(&self.library_preferences).unwrap_or_default());
        if let Some(text) = self.routing_presets.storage_text() {
            storage.set_string(board_presets::STORAGE_KEY, text);
            self.routing_presets.dirty = false;
        }
        if let Some(text) = self.view_presets.storage_text() {
            storage.set_string(board_view_presets::STORAGE_KEY, text);
            self.view_presets.dirty = false;
        }
        if let Some(text) = self.outline_corner_memory.storage_text() {
            storage.set_string(board_outline_corners::STORAGE_KEY, text);
            self.outline_corner_memory.dirty = false;
        }
        if let Some(text) = self.board_appearance.storage_text() {
            storage.set_string(board_appearance::STORAGE_KEY, text);
        }
        if let Some(text) = self.board_appearance.loop_storage_text() {
            storage.set_string(board_appearance::LOOP_STORAGE_KEY, text);
        }
        self.board_appearance.dirty = false;
        #[cfg(not(target_arch = "wasm32"))]
        {
            storage.set_string(RECENT_PROJECTS_KEY, self.files.recent.to_text());
            if let Some(directory) = self.files.open_picker_directory.as_deref().and_then(std::path::Path::to_str) {
                storage.set_string(OPEN_PROJECT_DIRECTORY_KEY, directory.to_owned());
            }
            if let Some(directory) = self.files.template_directory.as_deref().and_then(std::path::Path::to_str) {
                storage.set_string(TEMPLATE_DIRECTORY_KEY, directory.to_owned());
            }
            storage.set_string(ASSISTANT_SETTINGS_KEY, self.assistant.settings_text());
            storage.set_string(ASSISTANT_LAYOUT_KEY, self.assistant.layout_setting());
        }
    }

    /// Always stop recording. An error or framework exit that bypasses the project's close
    /// decision must leave the current recovery entry behind, and so must a close that didn't
    /// wait for a running save or open or saw a later edit: that job ends with the process, or
    /// the later edit was never covered by Close approval, so recovery may hold the only copy.
    #[cfg(not(target_arch = "wasm32"))]
    fn on_exit(&mut self) {
        let approved = self.close_discard_approved();
        self.files.record_pending_exit();
        self.autosave.finish(&mut self.session, approved);
        self.recovery.finish_cleanup();
    }
}

#[cfg(test)]
mod tests;

mod board_net_choice;
mod copy_layout;
