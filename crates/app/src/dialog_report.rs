//! Names the open editor dialog, and whatever else holds live commands, for MCP clients (#797).
//!
//! `editor.inspect` reports [`DialogReport`] as `dialog`, and live refusals carry a [`Blocker`]
//! in their details, so a client can tell a dialog from a file job or pending project action and
//! close the dialog through named UI input without diffing `ui.handles`.

use serde_json::{Map, Value, json};

use crate::{Dialog, PcbApp, dialog_target, editor_layout::HostId, name_prompt};

/// The open dialog as live clients see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DialogReport {
    /// A stable snake_case name, one per kind of dialog.
    pub(crate) kind: &'static str,
    /// The dialog's heading, when it does not depend on the dialog's private state.
    pub(crate) title: Option<&'static str>,
    /// The editor window (`windows[].id` in `editor.inspect`) that draws the dialog.
    pub(crate) window: u64,
    /// A named UI target the dialog already publishes to cancel or close it without applying
    /// anything. Present only while the dialog is drawn, and only for dialogs with such a target.
    pub(crate) dismiss: Option<&'static str>,
}

impl DialogReport {
    /// The `{kind, title?, window, dismiss?}` object; absent title and dismiss are omitted.
    pub(crate) fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("kind".into(), json!(self.kind));
        if let Some(title) = self.title {
            object.insert("title".into(), json!(title));
        }
        object.insert("window".into(), json!(self.window));
        if let Some(dismiss) = self.dismiss {
            object.insert("dismiss".into(), json!(dismiss));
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
    /// The editor waits on a save decision, or is closing the project.
    ProjectAction,
}

impl Blocker {
    /// The refusal for `command`, naming the blocker and how to clear it.
    pub(crate) fn message(&self, command: &str) -> String {
        match self {
            Self::Dialog(report) => {
                let close = report.dismiss.map_or_else(|| "close it".to_owned(), |handle| format!("close it (`{handle}`)"));
                format!("The {} dialog is open in window {}; {close} or finish it before running `{command}`", report.name(), report.window)
            }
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
            Self::FileOperation => "file_operation",
            Self::ProjectAction => "project_action",
        };
        details.insert("blocker".into(), json!(blocker));
        details
    }
}

/// Kind, title and dismiss target of an open dialog, or `None` when no dialog is open.
/// The match is exhaustive so that a new dialog cannot ship without a stable kind.
fn describe(dialog: &Dialog) -> Option<(&'static str, Option<&'static str>, Option<&'static str>)> {
    Some(match dialog {
        Dialog::None => return None,
        Dialog::NoConnects(_) => ("no_connect_check", Some("No-connect check"), Some(dialog_target!("no_connect_check", "close"))),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::KiCadImport(status) => {
            use crate::kicad_import_ui::Status;
            match status {
                Status::Loading => ("kicad_import", Some("Import"), Some("file:import:kicad:cancel")),
                Status::Failed(_) => ("kicad_import", Some("KiCad Import Failed"), Some("file:import:kicad:close")),
                _ => ("kicad_import", Some("KiCad Import Report"), Some("file:import:kicad:close")),
            }
        }
        Dialog::ComponentTable(_) => ("component_table", Some("Component fields"), None),
        Dialog::AddLibrary(_) => ("add_library", None, None),
        Dialog::DeleteLibrary(_) => ("delete_library", Some("Delete library"), Some(dialog_target!("delete_library", "cancel"))),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::DeleteLibraryItem(_) => ("delete_library_item", Some("Delete part"), None),
        Dialog::NativePart(_) => ("part_selection", Some("Part selection"), Some("native_part_selection:cancel")),
        Dialog::PasteOptions(_) => ("paste_options", Some("Paste Options"), Some(dialog_target!("paste_options", "cancel"))),
        Dialog::BoardPasteOptions(_) => ("board_paste_options", Some("PCB Paste Options"), Some(dialog_target!("board_paste_options", "cancel"))),
        Dialog::ExternalPasteOptions(_) => ("external_paste_options", Some("Paste Text"), Some(dialog_target!("external_paste_options", "cancel"))),
        Dialog::Name { command, .. } => {
            let title = pcbcraft_engine::command(command).map(|command| command.title);
            let prompt = name_prompt(command);
            (prompt.kind, title, Some(prompt.cancel))
        }
        Dialog::Arrangement(_) => ("arrangement", None, None),
        Dialog::Sheet(_) => ("sheet", None, None),
        Dialog::Hierarchy(_) => ("hierarchy", None, None),
        Dialog::SplitSheet(_) => ("split_sheet", Some("Move to New Sheet"), None),
        Dialog::WireCleanup(_) => ("wire_cleanup", Some("Clean Up Wires"), None),
        Dialog::NetLabel(_) => ("net_label", None, None),
        Dialog::Text(_) => ("text", None, None),
        Dialog::Footprint(_) => ("footprint_assignment", Some("Assign Footprint"), Some("footprint_assignment:close")),
        Dialog::BoardUpdate(_) => ("board_update", None, None),
        Dialog::Annotate(_) => ("annotate", Some("Annotate Schematic"), Some("annotation_review:close")),
        Dialog::BoardColor(_) => ("board_color", None, None),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::BrowseRenderBoard(_) => ("render_board", None, None),
        Dialog::Zone(_) => ("zone", Some("New Zone"), Some(dialog_target!("zone", "cancel"))),
        Dialog::CopperPour(_) => ("copper_pour", Some("Pouring copper"), None),
        Dialog::ViaNet(_) => ("via_net", Some("Choose via net"), None),
        Dialog::RoutingSize(_) => ("routing_size", None, None),
        Dialog::BoardSetup(_) => ("board_setup", Some("Board setup"), None),
        Dialog::OutputSetup(_) => ("output_setup", Some("Output Setup"), None),
        Dialog::BoardProperties(_) => ("board_properties", None, None),
        Dialog::BoardRules(_) => ("board_rules", Some("Board Rules"), None),
        Dialog::Rules(_) => ("rules", Some("Rules"), None),
        Dialog::EditFields(_) => ("symbol_properties", None, Some("edit_fields:cancel")),
        Dialog::LibraryClose(id) => (
            "library_close",
            Some(if id.is_some() { "Close library item?" } else { "Unsaved library items" }),
            Some(dialog_target!("library_close", "cancel")),
        ),
        Dialog::LibraryProperties(..) => ("library_properties", Some("Library Properties"), None),
        Dialog::LibraryArray(_) => ("library_array", Some("Create Array"), Some(dialog_target!("library_array", "cancel"))),
        Dialog::LibraryCourtyard(_) => ("library_courtyard", Some("Generate Courtyard"), None),
        Dialog::LibraryPinRemap(_) => ("library_pin_remap", Some("Remap symbol pins"), None),
        Dialog::LibraryPinTable(_) => ("library_pin_table", Some("Pin table preview"), None),
        Dialog::LibraryPinList(_) => ("library_pin_list", Some("Pin table"), Some("library_pin_list:cancel")),
        Dialog::LibraryPublish(_) => ("library_publish", None, None),
        Dialog::PartReference(_) => ("part_reference", None, None),
        Dialog::NewLibrary(_) => ("new_library", Some("New library"), None),
        Dialog::SaveChanges(_) => ("save_changes", None, Some("file:unsaved:cancel")),
        Dialog::SaveEncoding => {
            ("save_as", Some(if crate::IN_BROWSER { "Download Project" } else { "Save Project As" }), Some("file:save_as:cancel"))
        }
        Dialog::Report(_) => ("report_issue", Some("Report an Issue"), Some(dialog_target!("report_issue", "close"))),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::ArchiveFolder { .. } => ("archive_folder", Some("Archive Project Folder"), Some("file:archive_folder:cancel")),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::LocalMcp { .. } => ("local_mcp", Some("Connect AI assistants"), Some(dialog_target!("local_mcp", "close"))),
        Dialog::Preferences(_) => ("preferences", Some("Preferences"), Some("preferences:cancel")),
        #[cfg(not(target_arch = "wasm32"))]
        Dialog::Agent { .. } => ("agent", None, None),
        Dialog::About => ("about", Some("About PCBCraft"), Some(dialog_target!("about", "close"))),
    })
}

impl PcbApp {
    /// The open dialog, or `None` when no dialog is open.
    pub(crate) fn dialog_report(&self) -> Option<DialogReport> {
        let (kind, title, dismiss) = describe(&self.dialog)?;
        Some(DialogReport { kind, title, window: self.dialog_host().0, dismiss })
    }

    /// What holds live commands: an open dialog (unless `dialog_exempt`, for a command that acts
    /// on that dialog), then a running file job, then a pending project action.
    pub(crate) fn editor_blocker(&self, dialog_exempt: bool) -> Option<Blocker> {
        if !dialog_exempt && let Some(report) = self.dialog_report() {
            return Some(Blocker::Dialog(report));
        }
        if self.files.busy() {
            Some(Blocker::FileOperation)
        } else if self.project_action_pending() {
            Some(Blocker::ProjectAction)
        } else {
            None
        }
    }

    /// The window that draws the open dialog: its owning view's or initiating window when the
    /// dialog has one, as the editor frames route it, otherwise the main window.
    fn dialog_host(&self) -> HostId {
        let owned = self
            .arrangement_dialog_host()
            .or_else(|| self.rule_dialog_host())
            .or_else(|| match &self.dialog {
                Dialog::BoardProperties(edit) => self.views.owner(edit.source.view()),
                _ => None,
            })
            .or_else(|| self.copper_pour_host())
            .or_else(|| self.paste_options_host())
            .or_else(|| self.board_paste_options_host())
            .or_else(|| self.external_paste_options_host());
        #[cfg(not(target_arch = "wasm32"))]
        let owned = owned.or_else(|| self.render_browse_host());
        owned.or_else(|| self.report_dialog_host()).unwrap_or(self.views.main)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kinds are snake_case and name one kind of dialog each; titles and handles are not blank,
    /// and scoped `dialog:` dismiss targets carry the dialog's kind.
    #[test]
    fn dialog_kinds_are_stable_snake_case_and_distinct() {
        let dialogs = [
            Dialog::About,
            Dialog::SaveEncoding,
            Dialog::LibraryClose(None),
            Dialog::LibraryClose(Some(1)),
            Dialog::Name { command: "project.rename", text: String::new(), error: None, focused: false },
            Dialog::Name { command: "other.command", text: String::new(), error: None, focused: false },
        ];
        let mut kinds = Vec::new();
        for dialog in &dialogs {
            let (kind, title, dismiss) = describe(dialog).expect("an open dialog");
            assert!(!kind.is_empty() && kind.split('_').all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase())), "{kind}");
            assert!(title.is_none_or(|title| !title.trim().is_empty()), "{kind}");
            assert!(dismiss.is_none_or(|handle| !handle.trim().is_empty()), "{kind}");
            // A `dialog:` target names the dialog it closes by its kind.
            assert!(dismiss.is_none_or(|handle| !handle.starts_with("dialog:") || handle.starts_with(&format!("dialog:{kind}:"))), "{kind}");
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        assert_eq!(kinds, ["about", "save_as", "library_close", "rename_project", "name"]);
        assert!(describe(&Dialog::None).is_none());
        let (_, title, dismiss) = describe(&dialogs[4]).unwrap();
        assert_eq!(title, Some("Rename Project"));
        assert_eq!(dismiss, Some("dialog:rename_project:cancel"));
        assert_eq!(describe(&dialogs[5]).unwrap().2, Some("dialog:name:cancel"));
        assert_eq!(describe(&Dialog::About).unwrap().2, Some("dialog:about:close"));
    }

    /// Each blocker names itself in `details.blocker`; a dialog also carries its report.
    #[test]
    fn blockers_name_their_kind_in_details() {
        let report = DialogReport { kind: "rename_project", title: Some("Rename Project"), window: 0, dismiss: None };
        let dialog = Blocker::Dialog(report.clone());
        assert_eq!(dialog.details()["blocker"], "dialog");
        assert_eq!(dialog.details()["dialog"], json!({"kind": "rename_project", "title": "Rename Project", "window": 0}));
        assert_eq!(
            dialog.message("project.rename"),
            "The Rename Project dialog is open in window 0; close it or finish it before running `project.rename`"
        );
        let dismissable = Blocker::Dialog(DialogReport { dismiss: Some("preferences:cancel"), ..report });
        assert!(dismissable.message("view.fit").contains("close it (`preferences:cancel`)"));
        assert_eq!(Blocker::FileOperation.details(), Map::from_iter([("blocker".to_owned(), json!("file_operation"))]));
        assert_eq!(Blocker::ProjectAction.details()["blocker"], "project_action");
        assert!(Blocker::FileOperation.message("view.fit").ends_with("before running `view.fit`"));
    }
}
