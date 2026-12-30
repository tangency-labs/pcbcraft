//! "Move to New Sheet…" captures the schematic selection with its originating view and
//! revision, shows the engine's split preview for the typed name, and applies the same plan
//! as one undo step. "Merge into Parent Sheet…" shows the engine's merge preview for the
//! active child sheet and folds it back into its parent as one undo step. The engine owns
//! every check; these forms only present its answers.

use crate::{Dialog, PcbApp, ViewInput, editor_view::DocumentTarget};
use pcbcraft_chrome::shell;
use pcbcraft_engine::{
    SheetTarget,
    hierarchy::Direction,
    selection::Selection,
    sheet_split::{MERGE, PREVIEW, PREVIEW_MERGE, SPLIT},
};
use serde::Deserialize;
use serde_json::{Value, json};

/// The parts of the engine's preview the form shows. Unknown fields are ignored.
#[derive(Debug, Default, Deserialize)]
pub(super) struct Plan {
    symbols: Vec<Value>,
    wires: Vec<Value>,
    junctions: Vec<Value>,
    net_labels: Vec<Value>,
    /// Selected wires with neither end moving; they stay on this sheet.
    staying_wires: Vec<Value>,
    /// Selected no-connect markers whose pin or wire end stays on this sheet.
    staying_no_connects: Vec<Value>,
    ports: Vec<PortRow>,
    global_nets: Vec<GlobalRow>,
    split_part_instances: Vec<SplitRow>,
}

/// One proposed hierarchical port.
#[derive(Debug, Deserialize)]
struct PortRow {
    name: String,
    generated: bool,
    direction: Direction,
}

/// A boundary net that keeps connecting by a global or power name.
#[derive(Debug, Deserialize)]
struct GlobalRow {
    name: String,
}

/// A part whose units end up on both sheets.
#[derive(Debug, Deserialize)]
struct SplitRow {
    reference: String,
}

#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    sheet: SheetTarget,
    pub(super) items: Selection,
    name: String,
    /// The engine's answer for `previewed`: its plan, or why it refuses.
    preview: Result<Plan, String>,
    /// The name and revision the preview was made for; a change of either previews again.
    previewed: Option<(String, u64)>,
    error: Option<String>,
    focused: bool,
}

impl Edit {
    /// The live target prefix `sheet_split:<view>:<sheet>` of this form's controls.
    fn scope(&self) -> String {
        format!("sheet_split:{}:{}", self.source.view().0, self.sheet.id())
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// Moving is offered only for a plan the engine accepted for the name now in the field.
    fn can_move(&self) -> bool {
        self.preview.is_ok() && self.previewed.as_ref().is_some_and(|(name, _)| *name == self.name) && !self.name.trim().is_empty()
    }
}

/// "1 symbol", "3 wires": counts in the summary line.
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl PcbApp {
    /// Open the form for the active view's current selection. Nothing changes until Move to Sheet.
    pub(super) fn begin_split_sheet(&mut self) {
        self.begin_split_sheet_with_items(self.views.active.schematic.selection.clone());
    }

    /// Open the split form for the supplied items; a context action can name its own target.
    pub(super) fn begin_split_sheet_with_items(&mut self, items: Selection) {
        if !matches!(self.dialog, Dialog::None) || self.views.active.schematic.tool.is_some() {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else {
            return;
        };
        let Some(project) = self.views.active.snapshot(&self.session) else {
            return;
        };
        // Wires and markers follow what they attach to, so they cannot be moved on their own.
        if items.symbols.is_empty() && items.net_labels.is_empty() {
            return;
        }
        let mut number = project.sheets().len() + 1;
        while project.sheets().any(|sheet| sheet.name.eq_ignore_ascii_case(&format!("Sheet {number}"))) {
            number += 1;
        }
        self.dialog = Dialog::SplitSheet(Box::new(Edit {
            source,
            sheet: project.sheet_target(),
            items,
            name: format!("Sheet {number}"),
            preview: Ok(Plan::default()),
            previewed: None,
            error: None,
            focused: false,
        }));
    }

    /// Ask the engine what the split would do for the typed name, at the current revision.
    fn refresh_split_preview(&mut self, edit: &mut Edit) {
        let key = (edit.name.clone(), self.session.revision());
        if edit.previewed.as_ref() == Some(&key) {
            return;
        }
        if edit.previewed.as_ref().is_some_and(|(name, _)| *name != edit.name) {
            edit.error = None;
        }
        edit.preview = if edit.name.trim().is_empty() {
            Err(String::new())
        } else {
            let params = json!({"items":edit.items,"name":edit.name,"sheet":edit.sheet.id()});
            self.session
                .execute(PREVIEW, &params)
                .map_err(|error| error.to_string())
                .and_then(|result| serde_json::from_value(result["split_preview"].clone()).map_err(|error| error.to_string()))
        };
        edit.previewed = Some(key);
    }

    /// Render the form. Cancel and closing are inert; a stale form closes without edits;
    /// engine refusals stay on screen and the name stays editable. The suggested name opens
    /// focused and selected, so typing replaces it.
    pub(super) fn split_sheet_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        self.refresh_split_preview(&mut edit);
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog(ctx, "split_sheet_dialog", "Move to New Sheet", |ui| {
            let label = ui.label("Name");
            let field = ui.add(egui::TextEdit::singleline(&mut edit.name).desired_width(f32::INFINITY)).labelled_by(label.id);
            pcbcraft_chrome::automation::publish(ui, &field, format!("{scope}:name"));
            if !edit.focused {
                pcbcraft_chrome::controls::focus_and_select_all(ui, &field, &edit.name);
                edit.focused = true;
            }
            submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            // A blocked Enter on an empty name keeps typing in the field.
            if submit && edit.name.trim().is_empty() {
                field.request_focus();
            }
            match &edit.preview {
                Err(reason) if reason.is_empty() => {
                    ui.label("Type a name for the new sheet.");
                }
                Err(reason) => {
                    ui.label(shell::error(reason.as_str()));
                }
                Ok(plan) => {
                    let moved: Vec<_> = [
                        (plan.symbols.len(), "symbol", "symbols"),
                        (plan.wires.len(), "wire", "wires"),
                        (plan.junctions.len(), "junction", "junctions"),
                        (plan.net_labels.len(), "net label", "net labels"),
                    ]
                    .into_iter()
                    .filter(|(n, _, _)| *n > 0)
                    .map(|(n, one, many)| count(n, one, many))
                    .collect();
                    if !moved.is_empty() {
                        ui.label(format!("Moves {} to a new sheet; a sheet symbol takes its place here.", moved.join(", ")));
                    }
                    if !plan.staying_wires.is_empty() {
                        let wires = count(plan.staying_wires.len(), "selected wire stays", "selected wires stay");
                        ui.label(format!("{wires} on this sheet; a wire moves only with an end that moves."));
                    }
                    if !plan.staying_no_connects.is_empty() {
                        let markers = count(plan.staying_no_connects.len(), "selected no-connect marker stays", "selected no-connect markers stay");
                        ui.label(format!("{markers} on this sheet."));
                    }
                    if plan.ports.is_empty() {
                        ui.label("No net crosses the new sheet's edge, so it needs no ports.");
                    } else {
                        ui.strong(format!("Ports ({})", plan.ports.len()));
                        for port in &plan.ports {
                            let note = if port.generated { " (generated name)" } else { "" };
                            ui.label(format!("{} · {}{note}", port.name, crate::hierarchy::direction_name(port.direction)));
                        }
                    }
                    if !plan.global_nets.is_empty() {
                        ui.strong("Connected by name, no port needed");
                        for net in &plan.global_nets {
                            ui.label(net.name.as_str());
                        }
                    }
                    for part in &plan.split_part_instances {
                        ui.label(format!("{} keeps other units on this sheet; its units will be on two sheets.", part.reference));
                    }
                }
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.horizontal(|ui| {
                submit |= pcbcraft_chrome::controls::named_button(ui, edit.can_move(), "Move to Sheet", format!("{scope}:ok")).clicked();
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });
        // A changed name previews again on the next frame.
        if edit.previewed.as_ref().is_some_and(|(name, _)| *name != edit.name) {
            ctx.request_repaint();
        }
        if submit && edit.can_move() {
            if !self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source)) {
                self.message = Some("View or project changed; choose Move to New Sheet again to continue.".into());
                return;
            }
            let params = json!({"items":edit.items,"name":edit.name,"sheet":edit.sheet.id(),"expected_revision":edit.source.revision});
            match self.session.apply(SPLIT, &params) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    self.select(Selection::default());
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                }
                Err(error) => {
                    edit.error = Some(error.to_string());
                    self.dialog = Dialog::SplitSheet(edit);
                }
            }
        } else if !(closing || cancel) {
            self.dialog = Dialog::SplitSheet(edit);
        }
    }

    /// Open the merge confirmation form for the active child sheet. Nothing changes until
    /// Merge Sheet is confirmed.
    pub(super) fn begin_merge_sheet(&mut self) {
        if !matches!(self.dialog, Dialog::None) || self.views.active.schematic.tool.is_some() {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else {
            return;
        };
        let Some(project) = self.views.active.snapshot(&self.session) else {
            return;
        };
        let sheet = project.sheet_target();
        let Some(parent) = project.parent_sheet(sheet) else {
            return;
        };
        self.dialog =
            Dialog::MergeSheet(Box::new(MergeEdit { source, sheet, parent, preview: Ok(MergePlan::default()), previewed: None, error: None }));
    }

    /// Ask the engine what merging this child sheet into its parent would move, remove, or
    /// refuse at the current revision.
    fn refresh_merge_preview(&mut self, edit: &mut MergeEdit) {
        let revision = self.session.revision();
        if edit.previewed == Some(revision) {
            return;
        }
        let params = json!({"sheet":edit.sheet.id()});
        edit.preview = self
            .session
            .execute(PREVIEW_MERGE, &params)
            .map_err(|error| error.to_string())
            .and_then(|result| serde_json::from_value(result["merge_preview"].clone()).map_err(|error| error.to_string()));
        edit.previewed = Some(revision);
    }

    /// Render the merge review form. Cancel and closing are inert; a stale form closes
    /// without edits; conflicts and engine refusals keep Merge Sheet disabled. A successful
    /// merge opens the parent in the originating pane in place of the removed child.
    pub(super) fn merge_sheet_dialog(&mut self, ctx: &egui::Context, mut edit: Box<MergeEdit>) {
        self.refresh_merge_preview(&mut edit);
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog(ctx, "merge_sheet_dialog", "Merge into Parent Sheet", |ui| {
            match &edit.preview {
                Err(reason) => {
                    ui.label(shell::error(reason.as_str()));
                }
                Ok(plan) => {
                    let moved: Vec<_> = [
                        (plan.symbols.len(), "symbol", "symbols"),
                        (plan.wires.len(), "wire", "wires"),
                        (plan.junctions.len(), "junction", "junctions"),
                        (plan.net_labels.len(), "net label", "net labels"),
                        (plan.no_connects.len(), "no-connect marker", "no-connect markers"),
                        (plan.texts.len(), "text note", "text notes"),
                        (plan.graphics.len(), "drawing", "drawings"),
                    ]
                    .into_iter()
                    .filter(|(n, _, _)| *n > 0)
                    .map(|(n, one, many)| count(n, one, many))
                    .collect();
                    if moved.is_empty() {
                        ui.label(format!("Removes empty sheet {} and its sheet symbol from {}.", plan.sheet_name, plan.parent_sheet_name));
                    } else {
                        ui.label(format!(
                            "Moves {} from {} into {}; removes the sheet symbol and child sheet.",
                            moved.join(", "),
                            plan.sheet_name,
                            plan.parent_sheet_name
                        ));
                    }
                    if plan.removed_ports.is_empty() {
                        ui.label("No hierarchical ports to remove.");
                    } else {
                        ui.strong(format!("Ports removed ({})", plan.removed_ports.len()));
                        for port in &plan.removed_ports {
                            ui.label(format!("{} · {}", port.name, crate::hierarchy::direction_name(port.direction)));
                        }
                    }
                    if !plan.renamed_nets.is_empty() {
                        ui.strong("Nets reverting to generated names");
                        for row in &plan.renamed_nets {
                            ui.label(format!("{} (named only by removed port)", row.port));
                        }
                    }
                    if plan.offset.x_nm != 0 || plan.offset.y_nm != 0 {
                        ui.label("Child objects will be shifted right of parent objects to avoid overlap.");
                    }
                    if !plan.local_label_conflicts.is_empty() {
                        ui.strong("Sheet-local name conflicts");
                        for conflict in &plan.local_label_conflicts {
                            ui.label(shell::error(format!(
                                "Name \"{}\" would join separate nets on the merged sheet; resolve the naming conflict before merging.",
                                conflict.name
                            )));
                        }
                    }
                    if !plan.designator_clashes.is_empty() {
                        ui.strong("Designator clashes");
                        for clash in &plan.designator_clashes {
                            ui.label(shell::error(format!(
                                "Designator \"{}\" is used by separate parts on parent and child; renumber one before merging.",
                                clash.reference
                            )));
                        }
                    }
                    if !plan.sheet_parameter_conflicts.is_empty() {
                        ui.strong("Sheet parameter conflicts");
                        for conflict in &plan.sheet_parameter_conflicts {
                            ui.label(shell::error(format!(
                                "Notes that show @sheet.{} (typed or through another parameter) read \"{}\" here but would read \"{}\" on {}; set the same value on {} or edit the notes before merging.",
                                conflict.name, conflict.child_value, conflict.parent_value, plan.parent_sheet_name, plan.parent_sheet_name
                            )));
                        }
                    }
                    if !plan.child_buses.is_empty() || !plan.child_bus_entries.is_empty() {
                        let found: Vec<_> = [(plan.child_buses.len(), "bus", "buses"), (plan.child_bus_entries.len(), "bus entry", "bus entries")]
                            .into_iter()
                            .filter(|(n, _, _)| *n > 0)
                            .map(|(n, one, many)| count(n, one, many))
                            .collect();
                        ui.strong("Buses on the child sheet");
                        ui.label(shell::error(format!(
                            "{} has {}, which the merge cannot move; delete them before merging.",
                            plan.sheet_name,
                            found.join(" and ")
                        )));
                    }
                    if let Some(refusal) = &plan.refusal {
                        ui.label(shell::error(refusal.as_str()));
                    }
                }
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            let scope = edit.scope();
            ui.horizontal(|ui| {
                submit |= pcbcraft_chrome::controls::named_button(ui, edit.can_merge(), "Merge Sheet", format!("{scope}:ok")).clicked();
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });
        if submit && edit.can_merge() {
            if !self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source)) {
                self.message = Some("View or project changed; choose Merge into Parent Sheet again to continue.".into());
                return;
            }
            let params = json!({"sheet":edit.sheet.id(),"expected_revision":edit.source.revision});
            match self.session.apply(MERGE, &params) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    if let Some(destination) = self.views.open_document(edit.source.view(), DocumentTarget::Sheet(edit.parent), &self.session) {
                        let previous = self.views.active.id();
                        self.views.bind(destination);
                        self.select(Selection::default());
                        self.views.bind(previous);
                    }
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                }
                Err(error) => {
                    edit.error = Some(error.to_string());
                    self.dialog = Dialog::MergeSheet(edit);
                }
            }
        } else if !(closing || cancel) {
            self.dialog = Dialog::MergeSheet(edit);
        }
    }
}

/// The parts of the engine's merge preview the form shows. Unknown fields are ignored.
#[derive(Debug, Default, Deserialize)]
struct MergePlan {
    sheet_name: String,
    parent_sheet_name: String,
    can_merge: bool,
    symbols: Vec<Value>,
    wires: Vec<Value>,
    junctions: Vec<Value>,
    net_labels: Vec<Value>,
    #[serde(default)]
    no_connects: Vec<Value>,
    #[serde(default)]
    texts: Vec<Value>,
    #[serde(default)]
    graphics: Vec<Value>,
    removed_ports: Vec<RemovedPortRow>,
    #[serde(default)]
    renamed_nets: Vec<RenamedNetRow>,
    #[serde(default)]
    offset: OffsetRow,
    local_label_conflicts: Vec<ConflictRow>,
    designator_clashes: Vec<ClashRow>,
    #[serde(default)]
    sheet_parameter_conflicts: Vec<SheetParameterRow>,
    #[serde(default)]
    child_buses: Vec<Value>,
    #[serde(default)]
    child_bus_entries: Vec<Value>,
    #[serde(default)]
    refusal: Option<String>,
}

/// One sheet parameter whose `@sheet` references in moved notes would change value.
#[derive(Debug, Deserialize)]
struct SheetParameterRow {
    name: String,
    child_value: String,
    parent_value: String,
}

/// One net whose only name came from a removed port.
#[derive(Debug, Deserialize)]
struct RenamedNetRow {
    port: String,
}

/// Grid-aligned placement offset for merged child objects.
#[derive(Debug, Default, Deserialize)]
struct OffsetRow {
    x_nm: i64,
    y_nm: i64,
}

/// One hierarchical port removed by the merge.
#[derive(Debug, Deserialize)]
struct RemovedPortRow {
    name: String,
    direction: Direction,
}

/// One sheet-local name that would join separate nets on merge.
#[derive(Debug, Deserialize)]
struct ConflictRow {
    name: String,
}

/// One designator clash blocking the merge.
#[derive(Debug, Deserialize)]
struct ClashRow {
    reference: String,
}

#[derive(Debug)]
pub(super) struct MergeEdit {
    pub(super) source: ViewInput,
    sheet: SheetTarget,
    parent: SheetTarget,
    preview: Result<MergePlan, String>,
    previewed: Option<u64>,
    pub(super) error: Option<String>,
}

impl MergeEdit {
    /// The live target prefix `merge_sheet:<view>:<sheet>` of this form's controls.
    fn scope(&self) -> String {
        format!("merge_sheet:{}:{}", self.source.view().0, self.sheet.id())
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    fn can_merge(&self) -> bool {
        self.preview.as_ref().is_ok_and(|plan| plan.can_merge)
    }
}
