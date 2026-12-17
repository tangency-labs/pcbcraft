//! Inspect the branches at a schematic junction and detach the chosen one. The dialog lists
//! every wire end at the junction, previews what stays connected and what separates, and
//! commits through the same revision-checked command that agents use.
use crate::{Dialog, PcbApp, Selection, ViewInput, editor_view::DocumentTarget, schematic_canvas::LegTarget};
use pcbcraft_chrome::{
    library_workspace::{self, ItemAction, TableEntry},
    shell,
};
use pcbcraft_engine::wire::{Branch, DetachPreview, Heading, JunctionInspection, Side};
use serde_json::{Value, json};

/// One open inspection, tied to the view, opening and revision it was captured at. Choosing a
/// branch only re-reads the preview; only Detach changes the project.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    /// The sheet the junction is on, passed explicitly so a later change of active view cannot
    /// retarget the edit.
    sheet: Option<Value>,
    junction: u64,
    branches: Vec<Branch>,
    /// Index into `branches` of the branch to detach.
    selected: usize,
    /// The engine's preview of detaching the selected branch, from the captured revision.
    preview: Option<DetachPreview>,
    /// Wire whose preview was drawn in the previous pass, before this pass's input.
    drawn: Option<String>,
    /// Why the selected branch has no preview, when the engine refused it.
    error: Option<String>,
    /// Scroll the selected row into view on the next frame.
    reveal: bool,
}

impl Edit {
    /// Keep the captured sheet and revision even when requesting just the branch list.
    fn params(&self, wire: Option<&str>) -> Value {
        let mut params = json!({"junction": format!("junction-{}", self.junction), "expected_revision": self.source.revision});
        if let Some(wire) = wire {
            params["wire"] = json!(wire);
        }
        if let Some(sheet) = &self.sheet {
            params["sheet"] = sheet.clone();
        }
        params
    }

    /// Take a fresh inspection's branches and preview, keeping the selection on `wire`.
    fn absorb(&mut self, inspection: JunctionInspection, wire: &str) {
        self.selected = inspection.branches.iter().position(|branch| branch.wire == wire).unwrap_or(0);
        self.branches = inspection.branches;
        self.preview = inspection.detach;
        self.error = None;
        self.reveal = true;
    }

    /// One table row per branch, named by direction and far end.
    fn rows(&self) -> Vec<TableEntry> {
        self.branches
            .iter()
            .enumerate()
            .map(|(index, branch)| {
                let text = branch_text(branch);
                TableEntry { key: format!("Choose branch {text}"), cells: vec![text], selected: index == self.selected, branch: None, nested: false }
            })
            .collect()
    }
}

/// The row text for a branch, such as "Down to R1 pin 1 (wire-5)".
fn branch_text(branch: &Branch) -> String {
    let heading = match branch.heading {
        Some(Heading::Left) => "Left",
        Some(Heading::Right) => "Right",
        Some(Heading::Up) => "Up",
        Some(Heading::Down) => "Down",
        None => "Branch",
    };
    format!("{heading} to {} ({})", branch.far_label, branch.wire)
}

/// How many pin and label names a preview line spells out before counting the rest. Large nets
/// such as ground can reach hundreds of pins; MCP keeps the full list.
const NAME_LIMIT: usize = 5;

/// A side of the preview as its first pins and labels, with its wire count.
fn describe(side: &Side) -> String {
    let wires = match side.wires.len() {
        1 => "1 wire".to_owned(),
        count => format!("{count} wires"),
    };
    let shown = side.names.iter().take(NAME_LIMIT).map(String::as_str).collect::<Vec<_>>().join(", ");
    match side.names.len().saturating_sub(NAME_LIMIT) {
        _ if side.names.is_empty() => wires,
        0 => format!("{shown} ({wires})"),
        more => format!("{shown} and {more} more ({wires})"),
    }
}

impl PcbApp {
    /// Open on the clicked wire even when its split is refused. A stale menu or a junction
    /// that cannot be inspected reports the error instead of opening a different choice.
    pub(super) fn begin_detach_branch(&mut self, leg: &LegTarget) {
        let Some((junction, _)) = leg.junction else { return };
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else { return };
        if source.revision != leg.revision {
            self.message = Some("The project changed; right-click the wire again to detach a branch.".into());
            return;
        }
        let sheet = match self.views.active.target() {
            Some(DocumentTarget::Sheet(sheet)) => Some(json!(sheet.id())),
            _ => None,
        };
        let mut edit = Edit { source, sheet, junction, branches: Vec::new(), selected: 0, preview: None, drawn: None, error: None, reveal: true };
        match self.session.inspect_junction(&edit.params(Some(&leg.wire))) {
            Ok(inspection) => edit.absorb(inspection, &leg.wire),
            Err(refusal) => match self.session.inspect_junction(&edit.params(None)) {
                Ok(inspection) if inspection.branches.iter().any(|branch| branch.wire == leg.wire) => {
                    edit.absorb(inspection, &leg.wire);
                    edit.error = Some(refusal.to_string());
                }
                Ok(_) => {
                    self.message = Some(refusal.to_string());
                    return;
                }
                Err(error) => {
                    self.message = Some(error.to_string());
                    return;
                }
            },
        }
        self.message = None;
        self.mark_branch(&edit);
        self.dialog = Dialog::DetachBranch(Box::new(edit));
    }

    /// Mark the end only for a valid preview. Selecting the whole wire on refusal clears
    /// the previous leg's mark while keeping the canvas selection in sync with the list.
    fn mark_branch(&mut self, edit: &Edit) {
        if self.views.active.id() != edit.source.view() {
            return;
        }
        let Some(wire) = edit.branches.get(edit.selected).map(|branch| branch.wire.clone()) else { return };
        if edit.preview.is_none() {
            self.select(Selection::one_wire(wire));
            return;
        }
        let leg = self
            .views
            .active
            .snapshot(&self.session)
            .and_then(|project| LegTarget::at_junction(&project, &wire, edit.junction, edit.source.revision));
        if let Some(leg) = leg {
            self.select_leg(leg);
        }
    }

    /// Drop the dialog's free-end mark on its originating view, keeping the chosen wire selected.
    fn unmark_branch(&mut self, edit: &Edit) {
        if let Some(view) = self.views.view_mut(edit.source.view())
            && view.schematic.selected_leg.as_ref().is_some_and(|leg| leg.detaching)
        {
            view.schematic.selected_leg = None;
        }
    }

    /// Close prompts and Assistant settings can displace the inspector without running its form again.
    pub(super) fn dismiss_detach_branch(&mut self, ctx: &egui::Context) {
        if matches!(self.dialog, Dialog::DetachBranch(_))
            && let Dialog::DetachBranch(edit) = std::mem::replace(&mut self.dialog, Dialog::None)
        {
            self.unmark_branch(&edit);
            self.repaint_editors(ctx);
        }
    }

    /// Re-read the preview for another branch at the captured revision. A refusal keeps the
    /// choice visible with its reason and leaves Detach disabled.
    fn choose_branch(&self, edit: &mut Edit, index: usize) {
        let Some(wire) = edit.branches.get(index).map(|branch| branch.wire.clone()) else { return };
        match self.session.inspect_junction(&edit.params(Some(&wire))) {
            Ok(inspection) => edit.absorb(inspection, &wire),
            Err(error) => {
                edit.selected = index;
                edit.preview = None;
                edit.error = Some(error.to_string());
                edit.reveal = true;
            }
        }
    }

    /// Show the chosen branch's preview. Changing branches with Up or Down takes precedence
    /// over Enter in the same pass. Only a preview drawn in a prior pass can be confirmed;
    /// Esc or Cancel closes without editing. A closed source view or stale project disables Detach.
    pub(super) fn detach_branch_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        // Focused widgets see Enter as a click, so discard repeats before drawing the form.
        ctx.input_mut(|input| {
            input.events.retain(|event| !matches!(event, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: true, .. }));
        });
        let source = self.views.view(edit.source.view());
        let current = source.is_some_and(|view| view.accepts(edit.source, &self.session));
        let rows = edit.rows();
        let last = edit.branches.len().saturating_sub(1);
        let (mut picked, mut enter) = (None, false);
        let reviewed = edit.preview.as_ref().is_some_and(|preview| edit.drawn.as_ref() == Some(&preview.wire));
        edit.drawn = None;
        let action = pcbcraft_chrome::catalog::property_form_enabled(
            ctx,
            "detach_junction_branch",
            "Detach Branch",
            560.,
            "Detach",
            current && edit.preview.is_some(),
            |ui| {
                if source.is_none() {
                    ui.label(shell::error("The source view closed. Cancel and reopen Detach Branch from a schematic view."));
                } else if !current {
                    ui.label(shell::error("The project changed. Reopen to inspect current branches."));
                }
                ui.label(format!("{} wire ends meet at this junction. Choose the branch to detach.", edit.branches.len()));
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                    picked = Some((edit.selected + 1).min(last));
                }
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                    picked = Some(edit.selected.saturating_sub(1));
                }
                // Enter can click the old focused row before egui moves focus at the end of the pass.
                let changing_branch = picked.is_some_and(|index| index != edit.selected);
                let table_focused = library_workspace::table_with_reveal(ui, &["Branch"], &rows, std::mem::take(&mut edit.reveal), &[], |action| {
                    if !changing_branch && let ItemAction::Select(index) = action {
                        picked = Some(index);
                    }
                });
                if let Some(error) = &edit.error {
                    ui.label(shell::error(error.clone()));
                }
                if let Some(preview) = &edit.preview {
                    ui.label(format!("Stays connected at the junction: {}", describe(&preview.stays)));
                    if preview.still_connected {
                        ui.label("This branch still reaches the junction through another route.");
                    } else {
                        ui.label(format!("Separates with this branch: {}", describe(&preview.separates)));
                    }
                    edit.drawn = Some(preview.wire.clone());
                }
                // Enter detaches unless a dialog chrome button (header Close or footer Cancel/Detach)
                // has focus: then Enter presses that button, so Enter on a focused Cancel cancels.
                // The field form swallows Enter before it draws its footer, so hand a focused modal
                // chrome button the Space press it also answers. Checking focus via table widgets
                // and the modal layer avoids depending on a previous-frame button rectangle when
                // the preview grows.
                let chrome_focused = !table_focused
                    && ui
                        .ctx()
                        .memory(|memory| memory.focused())
                        .and_then(|id| ui.ctx().read_response(id))
                        .is_some_and(|response| response.layer_id == ui.layer_id());
                if chrome_focused {
                    ui.input_mut(|i| {
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                            i.events.push(egui::Event::Key {
                                key: egui::Key::Space,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers: egui::Modifiers::NONE,
                            });
                        }
                    });
                } else {
                    enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                }
            },
        );
        if action.close {
            self.unmark_branch(&edit);
            self.repaint_editors(ctx);
            return;
        }
        if current
            && let Some(index) = picked
            && index != edit.selected
        {
            self.choose_branch(&mut edit, index);
            self.mark_branch(&edit);
            self.repaint_editors(ctx);
        } else if (action.primary || enter)
            && reviewed
            && current
            && let Some(preview) = &edit.preview
        {
            let params = edit.params(Some(&preview.wire));
            self.run(pcbcraft_engine::DETACH_JUNCTION_BRANCH, &params);
            if self.message.is_none() {
                self.select(Selection::default());
                self.repaint_editors(ctx);
                return;
            }
        }
        self.dialog = Dialog::DetachBranch(Box::new(edit));
    }
}

#[cfg(test)]
mod tests;
