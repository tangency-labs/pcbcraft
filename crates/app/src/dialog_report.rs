//! Names the open editor dialog, and whatever else holds live commands, for MCP clients (#797).
//!
//! `editor.inspect` reports [`DialogReport`] as `dialog`, and live refusals carry a [`Blocker`]
//! in their details, so a client can tell a dialog from a file job or pending project action and
//! close the dialog through named UI input without diffing `ui.handles`.

use std::borrow::Cow;

use serde_json::{Map, Value, json};

use crate::{Dialog, PcbApp, dialog_target, name_prompt};

/// The Add library action menu's kind; it has no dismiss target, and Escape closes it.
const ADD_LIBRARY: &str = "add_library";
/// Command search, open over the ribbon; like the Add Library menu it has no target to click.
const COMMAND_SEARCH: &str = "command_search";
/// The via net menu at a Via tool click inside zones of several nets.
const VIA_ZONE_NET: &str = "via_zone_net";

/// The pin remap review's kind and title, shared by the open dialog and its preflight report.
const PIN_REMAP: (&str, Option<&str>) = ("library_pin_remap", Some("Remap symbol pins"));

/// The open dialog as live clients see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DialogReport {
    /// A stable snake_case name, one per kind of dialog.
    pub(crate) kind: &'static str,
    /// The dialog's heading, when it does not depend on the dialog's private state.
    pub(crate) title: Option<&'static str>,
    /// The editor window (`windows[].id` in `editor.inspect`) that draws the dialog.
    pub(crate) window: u64,
    /// A named UI target the dialog publishes to cancel or close it without applying anything.
    /// Dialogs bound to a view, sheet or document name it from that identity, so the target is
    /// unique while the dialog is drawn. The Add library action menu has none, and neither has
    /// a KiCad import while it loads or New from Template while it copies; see `describe`.
    pub(crate) dismiss: Option<Cow<'static, str>>,
    /// While a KiCad import loads, or New from Template makes its copy, the `file.operation.id`
    /// that `file.abandon` takes to stop waiting for it; no click can close the dialog meanwhile.
    pub(crate) abandon: Option<u64>,
    /// A window command that closes the dialog without UI input, for a client whose editor
    /// window lacks the focus `ui.click` needs: the finished KiCad import report has one.
    pub(crate) close_command: Option<&'static str>,
}

impl DialogReport {
    /// The `{kind, title?, window, dismiss?, abandon_operation?, close_command?}` object; absent
    /// fields are omitted.
    pub(crate) fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("kind".into(), json!(self.kind));
        if let Some(title) = self.title {
            object.insert("title".into(), json!(title));
        }
        object.insert("window".into(), json!(self.window));
        if let Some(dismiss) = &self.dismiss {
            object.insert("dismiss".into(), json!(dismiss));
        }
        if let Some(operation) = self.abandon {
            object.insert("abandon_operation".into(), json!(operation));
        }
        if let Some(command) = self.close_command {
            object.insert("close_command".into(), json!(command));
        }
        Value::Object(object)
    }

    /// The dialog as people read it: its title, or its kind with spaces when it has none.
    fn name(&self) -> String {
        self.title.map_or_else(|| self.kind.replace('_', " "), str::to_owned)
    }
}

/// What holds the editor so a live document or window command cannot run now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Blocker {
    /// A dialog is open.
    Dialog(DialogReport),
    /// A save, open or other project file job is running.
    FileOperation,
    /// A reusable block picker or worker, not a project file operation ID.
    BlockOperation,
    /// The editor waits on a save decision, or is closing the project.
    ProjectAction,
}

impl Blocker {
    /// The refusal for `command`, naming the blocker and how to clear it: the dialog's dismiss
    /// target, `file.abandon` with the operation ID for a loading import or a template copy, or
    /// Escape for the Add library menu, the via net menu and command search, which have no target
    /// to click.
    pub(crate) fn message(&self, command: &str) -> String {
        match self {
            Self::Dialog(report) if report.kind == ADD_LIBRARY => format!(
                "The Add Library menu is open in window {window}. Press Escape to close the Add Library menu (`ui.key` in window {window}) before running `{command}`",
                window = report.window
            ),
            Self::Dialog(report) if report.kind == VIA_ZONE_NET => format!(
                "The via net menu is open in window {window}. Press Escape to close it (`ui.key` in window {window}) before running `{command}`",
                window = report.window
            ),
            Self::Dialog(report) if report.kind == COMMAND_SEARCH => format!(
                "Command search is open in window {window}. Press Escape to close it (`ui.key` in window {window}) before running `{command}`",
                window = report.window
            ),
            Self::Dialog(DialogReport { kind: "kicad_import", dismiss: None, abandon: Some(operation), window, .. }) => format!(
                "A KiCad import is loading in window {window}; stop waiting for it with `file.abandon` and `operation` {operation}, or let it finish, before running `{command}`"
            ),
            Self::Dialog(DialogReport { kind: "easyeda_import", dismiss: None, abandon: Some(operation), window, .. }) => format!(
                "An EasyEDA import is loading in window {window}; stop waiting for it with `file.abandon` and `operation` {operation}, or let it finish, before running `{command}`"
            ),
            Self::Dialog(report @ DialogReport { dismiss: None, abandon: Some(operation), .. }) => format!(
                "The {} dialog in window {} is waiting for a file operation; stop waiting for it with `file.abandon` and `operation` {operation}, or let it finish, before running `{command}`",
                report.name(),
                report.window
            ),
            Self::Dialog(report) => {
                let close = match (report.dismiss.as_deref(), report.close_command) {
                    (Some(handle), Some(command)) => format!("close it (`{handle}`, or `{command}` without window focus)"),
                    (Some(handle), None) => format!("close it (`{handle}`)"),
                    (None, _) => "close it".to_owned(),
                };
                format!("The {} dialog is open in window {}; {close} or finish it before running `{command}`", report.name(), report.window)
            }
            Self::BlockOperation => format!(
                "A reusable block file operation is running; finish or cancel the picker, or wait for the worker to finish, before running `{command}`"
            ),
            Self::FileOperation => format!(
                "A file operation is running in the editor; wait for it to finish, or release it with `file.abandon`, before running `{command}`"
            ),
            Self::ProjectAction => {
                format!("The editor is waiting on a save decision or closing the project; finish that in the editor before running `{command}`")
            }
        }
    }

    /// Machine-readable details: `blocker` is `dialog`, `file_operation` or `project_action`, and
    /// a dialog adds `dialog` with the same object `editor.inspect` reports.
    pub(crate) fn details(&self) -> Map<String, Value> {
        let mut details = Map::new();
        let blocker = match self {
            Self::Dialog(report) => {
                details.insert("dialog".into(), report.to_json());
                "dialog"
            }
            Self::FileOperation | Self::BlockOperation => "file_operation",
            Self::ProjectAction => "project_action",
        };
        details.insert("blocker".into(), json!(blocker));
        details
    }
}

/// A dialog's stable kind, optional title and optional dismiss target.
type Description = (&'static str, Option<&'static str>, Option<Cow<'static, str>>);

/// Kind, title and dismiss target of an open dialog, or `None` when no dialog is open.
/// The match is exhaustive so that a new dialog cannot ship without a stable kind.
///
/// Every dialog reports a dismiss target except `add_library`, `via_zone_net` and
/// `command_search`: two anchored menus with no Cancel row and the search expanded from the
/// ribbon, which Escape (`ui.key`) or a click outside closes. A loading KiCad import
/// has none either: UI input waits for the file job, so its report carries the operation ID
/// that `file.abandon` takes instead. Some targets do more
/// than close: `copper_pour` cancels the running pour (derived fill only, no project edit),
/// `board_color` and `agent` return to the Rules or Preferences dialog they were opened from,
/// and `library_pin_table` names Discard while its discard question replaces the footer.
/// Package replacement reports Cancel for the originating view, not the destructive action.
fn describe(dialog: &Dialog) -> Option<Description> {
    Some(match dialog {
        Dialog::None => return None,
        Dialog::WaiveErc(_) => ("waive_erc_finding", Some("Waive Finding"), fixed(dialog_target!("waive_erc_finding", "cancel"))),
        Dialog::RatingRules(edit) => ("rating_rules", Some("Voltage Ratings"), owned(edit.dismiss_target())),
        Dialog::NoConnects(_) => ("no_connect_check", Some("Electrical rules check"), fixed(dialog_target!("no_connect_check", "close"))),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::KiCadImport(status) => {
            use crate::kicad_import_ui::Status;
            match status {
                // The worker holds UI input, so `file.abandon` stops it instead; see `dialog_report`.
                Status::Options { .. } => ("kicad_import", Some("Import KiCad"), fixed("file:import:kicad:cancel")),
                Status::Loading => ("kicad_import", Some("Import"), None),
                Status::Failed(_) => ("kicad_import", Some("KiCad Import Failed"), fixed("file:import:kicad:close")),
                _ => ("kicad_import", Some("KiCad Import Report"), fixed("file:import:kicad:close")),
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::EasyEDAImport(status) => {
            use crate::easyeda_import_ui::Status;
            match status {
                Status::Loading => ("easyeda_import", Some("Import"), None),
                Status::Failed(_) => ("easyeda_import", Some("EasyEDA Import Failed"), fixed("file:import:easyeda:close")),
                _ => ("easyeda_import", Some("EasyEDA Import Report"), fixed("file:import:easyeda:close")),
            }
        }
        Dialog::ComponentTable(_) => ("component_table", Some("Component fields"), fixed(dialog_target!("component_table", "close"))),
        Dialog::Variants(_) => ("variants", Some("Assembly variants"), fixed(dialog_target!("variants", "close"))),
        Dialog::Bom(_) => ("bom", Some("Bill of materials"), fixed(dialog_target!("bom", "close"))),
        Dialog::Statistics(_) => ("statistics", Some("Board statistics"), fixed(dialog_target!("statistics", "close"))),
        Dialog::Mass(_) => ("mass", Some("Board mass"), fixed(dialog_target!("mass", "close"))),
        Dialog::FabricationCheck(_) => ("fabrication_check", Some("Fabrication check"), fixed(dialog_target!("fabrication_check", "close"))),
        Dialog::AddLibrary(_) => (ADD_LIBRARY, None, None),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::AddConnection(_) => ("add_connection", Some("Add connection"), fixed(dialog_target!("add_connection", "cancel"))),
        Dialog::ViaZoneNet(_) => (VIA_ZONE_NET, None, None),
        Dialog::CommandSearch(_) => (COMMAND_SEARCH, Some("Search commands"), None),
        Dialog::DeleteLibrary(_) => ("delete_library", Some("Delete library"), fixed(dialog_target!("delete_library", "cancel"))),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::DeleteLibraryItem(draft) if draft.command() == "app.library_delete_symbol" => {
            ("delete_library_item", Some("Delete symbol"), fixed("delete_library_symbol:cancel"))
        }
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::DeleteLibraryItem(draft) if draft.command() == "app.library_delete_footprint" => {
            ("delete_library_item", Some("Delete footprint"), fixed("delete_library_footprint:cancel"))
        }
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::DeleteLibraryItem(_) => ("delete_library_item", Some("Delete part"), fixed("delete_library_part:cancel")),
        Dialog::NativePart(_) => ("part_selection", Some("Part selection"), fixed("native_part_selection:cancel")),
        Dialog::PasteOptions(_) => ("paste_options", Some("Paste Options"), fixed(dialog_target!("paste_options", "cancel"))),
        Dialog::BoardPasteOptions(_) => ("board_paste_options", Some("PCB Paste Options"), fixed(dialog_target!("board_paste_options", "cancel"))),
        Dialog::ExternalPasteOptions(_) => ("external_paste_options", Some("Paste Text"), fixed(dialog_target!("external_paste_options", "cancel"))),
        Dialog::Name { command, .. } => {
            let title = pcbcraft_engine::command(command).map(|command| command.title);
            let prompt = name_prompt(command);
            (prompt.kind, title, fixed(prompt.cancel))
        }
        Dialog::Arrangement(_) => ("arrangement", None, fixed(pcbcraft_chrome::arrangements::DISMISS)),
        Dialog::Sheet(edit) => ("sheet", None, owned(edit.dismiss_target())),
        Dialog::Hierarchy(edit) => ("hierarchy", None, owned(edit.dismiss_target())),
        Dialog::SplitSheet(edit) => ("split_sheet", Some("Move to New Sheet"), owned(edit.dismiss_target())),
        Dialog::MergeSheet(edit) => ("merge_sheet", Some("Merge into Parent Sheet"), owned(edit.dismiss_target())),
        Dialog::NetJoin(review) => ("net_join", Some("Join Nets?"), owned(review.dismiss_target())),
        Dialog::WireCleanup(edit) => ("wire_cleanup", Some("Clean Up Wires"), owned(edit.dismiss_target())),
        Dialog::SaveBlock(draft) => ("save_block", Some("Save as Block"), owned(draft.dismiss_target())),
        Dialog::InsertBlock(draft) => ("insert_block", Some("Insert Block"), owned(draft.dismiss_target())),
        Dialog::ReplaceText(edit) => ("replace_text", Some("Find and Replace"), owned(edit.dismiss_target())),
        Dialog::LabelPins(edit) => ("label_pins", Some("Label Pins"), owned(edit.dismiss_target())),
        Dialog::UnitSwap(edit) => ("unit_swap", Some("Swap Unit"), owned(edit.dismiss_target())),
        Dialog::NetLabel(_) => ("net_label", None, fixed("net_label_properties:cancel")),
        Dialog::Text(_) => ("text", None, fixed("sheet_text_properties:cancel")),
        Dialog::Footprint(_) => ("footprint_assignment", Some("Assign Footprint"), fixed("footprint_assignment:close")),
        Dialog::BoardUpdate(_) => ("board_update", None, fixed("board_update:close")),
        Dialog::BoardRenumber(edit) => ("board_renumber", Some("Renumber by Position"), owned(edit.dismiss_target())),
        Dialog::Annotate(_) => ("annotate", Some("Annotate Schematic"), fixed("annotation_review:close")),
        Dialog::BoardColor(edit) => ("board_color", None, owned(edit.dismiss_target())),
        Dialog::BrowseRenderBoard(_) => ("render_board", None, fixed("browse_render_board:cancel")),
        Dialog::Zone(_) => ("zone", Some("New Zone"), fixed(dialog_target!("zone", "cancel"))),
        Dialog::CopperPour(_) => ("copper_pour", Some("Pouring copper"), fixed(dialog_target!("copper_pour", "cancel"))),
        Dialog::ViaNet(_) => ("via_net", Some("Choose via net"), fixed("via_net_picker:cancel")),
        Dialog::Waive(_) => ("waive_finding", Some("Waive Finding"), fixed(dialog_target!("waive_finding", "cancel"))),
        Dialog::DetachBranch(_) => ("detach_junction_branch", Some("Detach Branch"), fixed("detach_junction_branch:cancel")),
        Dialog::RoutingSize(edit) => ("routing_size", None, owned(edit.dismiss_target())),
        Dialog::ViewPreset(edit) => ("view_preset", None, owned(edit.dismiss_target())),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::Template(_) => ("project_template", Some("New from Template"), fixed(crate::project_template::DISMISS)),
        Dialog::Code(_) => ("board_code", Some("New QR Code"), fixed(dialog_target!("board_code", "cancel"))),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::Versions(_) => ("versions", Some("Version History"), fixed(crate::project_versions::CLOSE)),
        Dialog::OutlineCorners(edit) => ("outline_corners", Some(edit.title()), owned(edit.dismiss_target())),
        Dialog::StraightenTracks(edit) => ("straighten_tracks", Some("Straighten Tracks"), owned(edit.dismiss_target())),
        Dialog::Decoupling(edit) => ("decoupling", Some("Decoupling"), owned(edit.dismiss_target())),
        Dialog::Fanout(edit) => ("fanout", Some("Fan out to planes"), owned(edit.dismiss_target())),
        Dialog::ArrangeCircle(edit) => ("arrange_circle", Some("Arrange on Circle"), owned(edit.dismiss_target())),
        Dialog::FootprintArray(edit) => ("footprint_array", Some("Place Footprint Array"), owned(edit.dismiss_target())),
        Dialog::SelectMatching(edit) => ("select_matching", Some("Select Matching"), owned(edit.dismiss_target())),
        Dialog::ArtworkImport(edit) => ("artwork_import", Some("Import Artwork"), owned(edit.dismiss_target())),
        Dialog::TestPoints(edit) => ("test_points", Some("Choose Test Points"), owned(edit.dismiss_target())),
        Dialog::CopyLayout(edit) => ("copy_layout", Some("Copy Layout to Matching Blocks"), owned(edit.dismiss_target())),
        Dialog::OutlinePreview { .. } => ("outline_preview", Some("Set Board Outline"), fixed(dialog_target!("outline_preview", "cancel"))),
        Dialog::BoardSetup(_) => ("board_setup", Some("Board setup"), fixed(dialog_target!("board_setup", "cancel"))),
        Dialog::SchematicPdf(_) => ("schematic_pdf", Some("Export Schematic PDF"), fixed(dialog_target!("schematic_pdf", "cancel"))),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::StepExport(_) => ("step_export", Some("Export STEP"), fixed(dialog_target!("step_export", "cancel"))),
        Dialog::OutputSetup(draft) => ("output_setup", Some("Output Setup"), owned(draft.dismiss_target())),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::ReplacePackage(replace) => ("replace_package", Some("Replace fabrication package"), owned(replace.dismiss_target())),
        Dialog::Dxf(draft) => ("export_dxf", Some("Export DXF"), owned(draft.dismiss_target())),
        Dialog::BoardProperties(edit) => ("board_properties", None, owned(edit.dismiss_target())),
        Dialog::BoardRules(_) => ("board_rules", Some("Board Rules"), fixed(dialog_target!("board_rules", "cancel"))),
        Dialog::Rules(_) => ("rules", Some("Rules"), fixed(dialog_target!("rules", "cancel"))),
        Dialog::Pairs(_) => ("differential_pairs", Some("Differential pairs"), fixed(dialog_target!("differential_pairs", "cancel"))),
        Dialog::MatchingGroups(_) => ("matching_groups", Some("Matching groups"), fixed(dialog_target!("matching_groups", "cancel"))),
        Dialog::EditFields(_) => ("symbol_properties", None, fixed("edit_fields:cancel")),
        Dialog::LocalFootprint(_) => ("local_footprint", Some("Review loose ends"), fixed(dialog_target!("local_footprint", "cancel"))),
        Dialog::LibraryClose(id) => (
            "library_close",
            Some(if id.is_some() { "Close library item?" } else { "Unsaved library items" }),
            fixed(dialog_target!("library_close", "cancel")),
        ),
        Dialog::LibraryReplace(_) => ("library_replace", Some("Unpublished changes"), fixed(dialog_target!("library_replace", "cancel"))),
        Dialog::LibraryProperties(_, view) => {
            ("library_properties", Some("Library Properties"), owned(format!("definition_properties:{}:close", view.0)))
        }
        Dialog::LibraryArray(_) => ("library_array", Some("Create Array"), fixed(dialog_target!("library_array", "cancel"))),
        Dialog::LibraryCourtyard(draft) => ("library_courtyard", Some("Generate Courtyard"), owned(draft.dismiss_target())),
        Dialog::LibraryPinRemap(draft) => (PIN_REMAP.0, PIN_REMAP.1, owned(draft.dismiss_target())),
        Dialog::LibraryPinTable(draft) => ("library_pin_table", Some("Pin table preview"), owned(draft.dismiss_target())),
        Dialog::LibraryPinList(_) => ("library_pin_list", Some("Pin table"), fixed("library_pin_list:cancel")),
        Dialog::LibrarySimulationModel(_) => ("library_simulation_model", Some("Simulation model"), fixed("library_simulation_model:cancel")),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::FootprintModel(_) => ("footprint_model", Some("Footprint 3D model"), owned("footprint_model:cancel".to_owned())),
        Dialog::LibraryLandPattern(draft) => ("library_land_pattern", Some("Check land pattern deviation"), owned(draft.dismiss_target())),
        Dialog::LibraryPublish(_) => ("library_publish", None, fixed("library_publish:cancel")),
        Dialog::PartReference(_) => ("part_reference", None, fixed("part_reference_picker:cancel")),
        Dialog::NewLibrary(_) => ("new_library", Some("New library"), fixed("new_native_library:cancel")),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::ModelImport(_) => ("model_import", Some("Import 3D model"), fixed("model_import:cancel")),
        Dialog::SaveChanges(_) => ("save_changes", None, fixed("file:unsaved:cancel")),
        Dialog::Recovery => ("recovery", Some("Recover unsaved work"), fixed("startup_recovery:keep")),
        Dialog::SaveEncoding => {
            ("save_as", Some(if crate::IN_BROWSER { "Download Project" } else { "Save Project As" }), fixed("file:save_as:cancel"))
        }
        Dialog::Report(_) => ("report_issue", Some("Report an Issue"), fixed(dialog_target!("report_issue", "close"))),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::ArchiveFolder { .. } => ("archive_folder", Some("Archive Project Folder"), fixed("file:archive_folder:cancel")),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::LocalMcp { .. } => ("local_mcp", Some("Connect AI assistants"), fixed(dialog_target!("local_mcp", "close"))),
        Dialog::Preferences(_) => ("preferences", Some("Preferences"), fixed("preferences:cancel")),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::Agent { .. } => ("agent", None, fixed(dialog_target!("agent", "cancel"))),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::Updates => ("updates", Some(crate::desktop_update::TITLE), fixed(crate::desktop_update::CLOSE)),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::MenuEntry => ("menu_entry", Some(crate::menu_entry::TITLE), fixed(crate::menu_entry::CLOSE)),
        Dialog::About => ("about", Some("About PCBCraft"), fixed(dialog_target!("about", "close"))),
    })
}

/// A dismiss target that does not depend on the dialog's state.
fn fixed(target: &'static str) -> Option<Cow<'static, str>> {
    Some(Cow::Borrowed(target))
}

/// A dismiss target named from the dialog's view, sheet or document.
fn owned(target: String) -> Option<Cow<'static, str>> {
    Some(Cow::Owned(target))
}

impl PcbApp {
    /// The open dialog, or `None` when no dialog is open.
    /// A part draft of the `library_publish` dialog is drawn by the part publishing form, whose
    /// Cancel is `part_publish:cancel`; `describe` cannot tell it apart without the open documents.
    pub(crate) fn dialog_report(&self) -> Option<DialogReport> {
        let (kind, title, mut dismiss) = describe(&self.dialog)?;
        if let Dialog::LibraryPublish(draft) = &self.dialog
            && self.library_editors.parts.contains_key(&draft.document)
        {
            dismiss = fixed("part_publish:cancel");
        }
        if matches!(self.dialog, Dialog::Recovery) && self.recovery.confirming_discard() {
            dismiss = fixed("startup_recovery:confirm_back");
        }
        // While New from Template copies, its Cancel is disabled and closing is refused, so the
        // running job is what a client can release instead.
        #[cfg(not(target_arch = "wasm32"))]
        let copying = matches!(&self.dialog, Dialog::Template(edit) if edit.creating()) && self.files.busy();
        #[cfg(not(target_arch = "wasm32"))]
        if copying {
            dismiss = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let abandon = (copying
            || matches!(
                self.dialog,
                Dialog::KiCadImport(crate::kicad_import_ui::Status::Loading) | Dialog::EasyEDAImport(crate::easyeda_import_ui::Status::Loading)
            ))
        .then(|| self.files.abandonable_operation())
        .flatten();
        #[cfg(target_arch = "wasm32")]
        let abandon = None;
        #[cfg(not(target_arch = "wasm32"))]
        let close_command = match self.dialog {
            Dialog::KiCadImport(crate::kicad_import_ui::Status::Imported(_) | crate::kicad_import_ui::Status::Failed(_)) => {
                Some(crate::kicad_import_ui::CLOSE_REPORT)
            }
            Dialog::EasyEDAImport(crate::easyeda_import_ui::Status::Imported(_) | crate::easyeda_import_ui::Status::Failed(_)) => {
                Some(crate::easyeda_import_ui::CLOSE_REPORT)
            }
            _ => None,
        };
        #[cfg(target_arch = "wasm32")]
        let close_command = None;
        Some(DialogReport { kind, title, window: self.dialog_host().0, dismiss, abandon, close_command })
    }

    /// Report the pin remap review that will open in the main window after preflight passes,
    /// with the same document-scoped Cancel target the open dialog publishes.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn pin_remap_dialog_report(&self, document: u64) -> DialogReport {
        let (kind, title) = PIN_REMAP;
        let dismiss = owned(crate::library_editors::remap::dismiss_target(document));
        DialogReport { kind, title, window: self.views.main.0, dismiss, abandon: None, close_command: None }
    }

    /// What holds live commands: an open dialog (unless `dialog_exempt`, for a command that acts
    /// on that dialog), then a running file job, then a pending project action.
    pub(crate) fn editor_blocker(&self, dialog_exempt: bool) -> Option<Blocker> {
        if !dialog_exempt && let Some(report) = self.dialog_report() {
            return Some(Blocker::Dialog(report));
        }
        if self.reusable_block_files.busy() {
            Some(Blocker::BlockOperation)
        } else if self.files.busy() {
            Some(Blocker::FileOperation)
        } else if self.project_action_pending() {
            Some(Blocker::ProjectAction)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How a dialog's dismiss target is verified.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Checked {
        /// Not a dialog: `describe` reports nothing.
        NotOpen,
        /// The Add library action menu or command search, which have no Cancel row; Escape or a
        /// click outside closes them.
        Menu,
        /// A KiCad import while it loads: UI input waits for the file job, so `file.abandon`
        /// with the reported operation ID stops it instead of a click.
        FileJob,
        /// Constructed in `every_constructible_dialog_reports_a_dismiss_target`.
        Constructed,
        /// Opened and dismissed by `ui_automation::tests::each_opened_dialog_reports_a_unique_dismiss_target_that_closes_it_without_edits`.
        Harness,
        /// Needs a selection, file job, library document or pane the tests do not set up; its
        /// `describe` arm names the target its form publishes, read side by side in review.
        Source,
    }

    /// Where each dialog's dismiss target is checked. The match has no wildcard, so a new
    /// `Dialog` variant fails to compile here until its dismiss target is accounted for.
    fn checked(dialog: &Dialog) -> Checked {
        match dialog {
            Dialog::None => Checked::NotOpen,
            Dialog::AddLibrary(_) | Dialog::ViaZoneNet(_) => Checked::Menu,
            Dialog::CommandSearch(_) => Checked::Menu,
            Dialog::About
            | Dialog::SaveEncoding
            | Dialog::Name { .. }
            | Dialog::LibraryClose(_)
            | Dialog::LibraryReplace(_)
            | Dialog::LibraryProperties(..)
            | Dialog::SaveChanges(_)
            | Dialog::NewLibrary(_)
            | Dialog::Report(_)
            | Dialog::Recovery => Checked::Constructed,
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::KiCadImport(crate::kicad_import_ui::Status::Loading) | Dialog::EasyEDAImport(crate::easyeda_import_ui::Status::Loading) => {
                Checked::FileJob
            }
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::KiCadImport(_)
            | Dialog::EasyEDAImport(_)
            | Dialog::AddConnection(_)
            | Dialog::ArchiveFolder { .. }
            | Dialog::LocalMcp { .. }
            | Dialog::Updates
            | Dialog::MenuEntry => Checked::Constructed,
            Dialog::Preferences(_)
            | Dialog::ComponentTable(_)
            | Dialog::Variants(_)
            | Dialog::Bom(_)
            | Dialog::Statistics(_)
            | Dialog::Mass(_)
            | Dialog::FabricationCheck(_)
            | Dialog::NoConnects(_)
            | Dialog::RatingRules(_)
            | Dialog::WaiveErc(_)
            | Dialog::Sheet(_)
            | Dialog::Text(_)
            | Dialog::NetLabel(_)
            | Dialog::Rules(_)
            | Dialog::BoardRules(_)
            | Dialog::Pairs(_)
            | Dialog::MatchingGroups(_)
            | Dialog::Annotate(_)
            | Dialog::BoardUpdate(_)
            | Dialog::BoardRenumber(_)
            | Dialog::BoardSetup(_) => Checked::Harness,
            Dialog::DeleteLibrary(_)
            | Dialog::NativePart(_)
            | Dialog::PasteOptions(_)
            | Dialog::BoardPasteOptions(_)
            | Dialog::ExternalPasteOptions(_)
            | Dialog::Arrangement(_)
            | Dialog::Hierarchy(_)
            | Dialog::SplitSheet(_)
            | Dialog::MergeSheet(_)
            | Dialog::WireCleanup(_)
            | Dialog::NetJoin(_)
            | Dialog::SaveBlock(_)
            | Dialog::InsertBlock(_)
            | Dialog::ReplaceText(_)
            | Dialog::DetachBranch(_)
            | Dialog::LabelPins(_)
            | Dialog::UnitSwap(_)
            | Dialog::Footprint(_)
            | Dialog::BoardColor(_)
            | Dialog::Zone(_)
            | Dialog::CopperPour(_)
            | Dialog::ViaNet(_)
            | Dialog::RoutingSize(_)
            | Dialog::Waive(_)
            | Dialog::ViewPreset(_)
            | Dialog::Versions(_)
            | Dialog::OutlineCorners(_)
            | Dialog::StraightenTracks(_)
            | Dialog::Fanout(_)
            | Dialog::SelectMatching(_)
            | Dialog::Code(_)
            | Dialog::ArtworkImport(_)
            | Dialog::TestPoints(_)
            | Dialog::CopyLayout(_)
            | Dialog::OutlinePreview { .. }
            | Dialog::ArrangeCircle(_)
            | Dialog::FootprintArray(_)
            | Dialog::Decoupling(_)
            | Dialog::OutputSetup(_)
            | Dialog::Dxf(_)
            | Dialog::SchematicPdf(_)
            | Dialog::BoardProperties(_)
            | Dialog::EditFields(_)
            | Dialog::LibraryArray(_)
            | Dialog::LibraryCourtyard(_)
            | Dialog::LocalFootprint(_)
            | Dialog::LibraryPinRemap(_)
            | Dialog::LibraryPinTable(_)
            | Dialog::LibraryPinList(_)
            | Dialog::LibrarySimulationModel(_)
            | Dialog::LibraryLandPattern(_)
            | Dialog::LibraryPublish(_)
            | Dialog::PartReference(_) => Checked::Source,
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::DeleteLibraryItem(_)
            | Dialog::Template(_)
            | Dialog::BrowseRenderBoard(_)
            | Dialog::Agent { .. }
            | Dialog::FootprintModel(_)
            | Dialog::StepExport(_)
            | Dialog::ModelImport(_)
            | Dialog::ReplacePackage(_) => Checked::Source,
        }
    }

    /// Every dialog the test can build without an app reports a non-blank snake_case kind, a
    /// non-blank title when it has one, and a dismiss target; scoped `dialog:` targets carry the
    /// dialog's kind. Only the Add library menu and command search have no target.
    #[test]
    fn every_constructible_dialog_reports_a_dismiss_target() {
        let mut dialogs = vec![
            Dialog::About,
            Dialog::SaveEncoding,
            Dialog::LibraryClose(None),
            Dialog::LibraryClose(Some(1)),
            Dialog::Name { command: "project.rename", text: String::new(), error: None, focused: false },
            Dialog::Name { command: "other.command", text: String::new(), error: None, focused: false },
            Dialog::LibraryProperties(1, crate::ViewId(3)),
            Dialog::SaveChanges(crate::unsaved::Then::Close),
            Dialog::NewLibrary(Default::default()),
            Dialog::Report(Box::default()),
            Dialog::LibraryReplace(crate::library_editors::placed::Replacement::for_test()),
        ];
        dialogs.push(Dialog::Updates);
        #[cfg(not(target_arch = "wasm32"))]
        dialogs.push(Dialog::MenuEntry);
        #[cfg(not(target_arch = "wasm32"))]
        dialogs.extend([
            Dialog::KiCadImport(crate::kicad_import_ui::Status::Failed("Unreadable file".into())),
            Dialog::AddConnection(Box::new(crate::native_sources::connection::Flow::choose_provider())),
            Dialog::Recovery,
            Dialog::ArchiveFolder { trash_source: false },
            Dialog::LocalMcp { error: None, copied: false },
        ]);
        let mut kinds = Vec::new();
        for dialog in &dialogs {
            assert_eq!(checked(dialog), Checked::Constructed, "{dialog:?}");
            let (kind, title, dismiss) = describe(dialog).expect("an open dialog");
            assert!(!kind.is_empty() && kind.split('_').all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase())), "{kind}");
            assert!(title.is_none_or(|title| !title.trim().is_empty()), "{kind}");
            let dismiss = dismiss.unwrap_or_else(|| panic!("{kind} reports no dismiss target"));
            assert!(!dismiss.trim().is_empty(), "{kind}");
            // A `dialog:` target names the dialog it closes by its kind.
            assert!(!dismiss.starts_with("dialog:") || dismiss.starts_with(&format!("dialog:{kind}:")), "{kind}: {dismiss}");
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        let shared = [
            "about",
            "save_as",
            "library_close",
            "rename_project",
            "name",
            "library_properties",
            "save_changes",
            "new_library",
            "report_issue",
            "library_replace",
        ];
        assert_eq!(kinds[..shared.len()], shared);
        assert!(describe(&Dialog::None).is_none());
        assert_eq!(checked(&Dialog::None), Checked::NotOpen);
        let menu = Dialog::AddLibrary(None);
        assert_eq!(checked(&menu), Checked::Menu);
        assert_eq!(describe(&menu), Some(("add_library", None, None)));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let loading = Dialog::KiCadImport(crate::kicad_import_ui::Status::Loading);
            assert_eq!(checked(&loading), Checked::FileJob);
            assert_eq!(describe(&loading), Some(("kicad_import", Some("Import"), None)));
        }
        let (_, title, dismiss) = describe(&dialogs[4]).unwrap();
        assert_eq!(title, Some("Rename Project"));
        assert_eq!(dismiss.as_deref(), Some("dialog:rename_project:cancel"));
        assert_eq!(describe(&dialogs[5]).unwrap().2.as_deref(), Some("dialog:name:cancel"));
        assert_eq!(describe(&Dialog::About).unwrap().2.as_deref(), Some("dialog:about:close"));
        // A target named from the dialog's state follows it.
        assert_eq!(describe(&dialogs[6]).unwrap().2.as_deref(), Some("definition_properties:3:close"));
    }

    /// Each blocker names itself in `details.blocker`; a dialog also carries its report.
    #[test]
    fn blockers_name_their_kind_in_details() {
        let report =
            DialogReport { kind: "rename_project", title: Some("Rename Project"), window: 0, dismiss: None, abandon: None, close_command: None };
        let dialog = Blocker::Dialog(report.clone());
        assert_eq!(dialog.details()["blocker"], "dialog");
        assert_eq!(dialog.details()["dialog"], json!({"kind": "rename_project", "title": "Rename Project", "window": 0}));
        assert_eq!(
            dialog.message("project.rename"),
            "The Rename Project dialog is open in window 0; close it or finish it before running `project.rename`"
        );
        let dismissable = Blocker::Dialog(DialogReport { dismiss: Some("preferences:cancel".into()), ..report });
        assert!(dismissable.message("view.fit").contains("close it (`preferences:cancel`)"));
        let loading = Blocker::Dialog(DialogReport {
            kind: "kicad_import",
            title: Some("Import"),
            window: 2,
            dismiss: None,
            abandon: Some(7),
            close_command: None,
        });
        assert_eq!(loading.details()["dialog"], json!({"kind": "kicad_import", "title": "Import", "window": 2, "abandon_operation": 7}));
        assert_eq!(
            loading.message("view.fit"),
            "A KiCad import is loading in window 2; stop waiting for it with `file.abandon` and `operation` 7, or let it finish, before running `view.fit`"
        );
        // A template copy names its own dialog, not a KiCad import.
        let copying = Blocker::Dialog(DialogReport {
            kind: "project_template",
            title: Some("New from Template"),
            window: 0,
            dismiss: None,
            abandon: Some(9),
            close_command: None,
        });
        assert_eq!(
            copying.details()["dialog"],
            json!({"kind": "project_template", "title": "New from Template", "window": 0, "abandon_operation": 9})
        );
        assert_eq!(
            copying.message("view.fit"),
            "The New from Template dialog in window 0 is waiting for a file operation; stop waiting for it with `file.abandon` and `operation` 9, or let it finish, before running `view.fit`"
        );
        let report = Blocker::Dialog(DialogReport {
            kind: "kicad_import",
            title: Some("KiCad Import Report"),
            window: 0,
            dismiss: Some("file:import:kicad:close".into()),
            abandon: None,
            close_command: Some(crate::kicad_import_ui::CLOSE_REPORT),
        });
        assert_eq!(report.details()["dialog"]["close_command"], "file.close_import_report");
        assert_eq!(
            report.message("view.fit"),
            "The KiCad Import Report dialog is open in window 0; close it (`file:import:kicad:close`, or `file.close_import_report` without window focus) or finish it before running `view.fit`"
        );
        assert_eq!(Blocker::FileOperation.details(), Map::from_iter([("blocker".to_owned(), json!("file_operation"))]));
        assert_eq!(Blocker::ProjectAction.details()["blocker"], "project_action");
        assert!(Blocker::FileOperation.message("view.fit").ends_with("before running `view.fit`"));
    }
}
