//! Review and apply board-ordered schematic reference renumbering in a separate modal.
use crate::{Dialog, PcbApp, ViewId, ViewInput};
use egui::{Context, Ui};
use pcbcraft_chrome::{Tokens, automation, controls, shell};
use pcbcraft_engine::{APPLY_REFERENCE_RENAME, PREVIEW_REFERENCE_RENUMBER, SessionScope, board::view::BoardTarget};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
struct SymbolRef {
    sheet: String,
    symbol: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ChangeRow {
    before: String,
    after: String,
    part_instance: String,
    footprint: String,
    symbols: Vec<SymbolRef>,
}

#[derive(Debug, Clone)]
struct Preview {
    revision: u64,
    token: String,
    changes: Vec<ChangeRow>,
}

/// One open batch renumbering review. The engine owns the proposal and token; closing or
/// cancelling discards the preview without changing authored data.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    project: Uuid,
    board: BoardTarget,
    opening: u64,
    instance: u64,
    preview: Option<Preview>,
    error: Option<String>,
    stale: bool,
}

impl Edit {
    /// Stable automation target prefix for this preview dialog's controls.
    fn scope(&self) -> String {
        format!("board_renumber:{}", self.source.view().0)
    }

    /// The Cancel button target reported as this dialog's dismiss handle.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }
}

/// Parse the typed change rows and review token from a `pcb.preview_reference_renumber` reply.
fn parse_preview(reply: &Value) -> Option<Preview> {
    let revision = reply["revision"].as_u64()?;
    let preview = &reply["back_annotation_preview"];
    let token = preview["token"].as_str()?.to_owned();
    let rows = preview["changes"].as_array()?;
    let mut changes = Vec::with_capacity(rows.len());
    for row in rows {
        let before = row["before"].as_str()?.to_owned();
        let after = row["after"].as_str()?.to_owned();
        let part_instance = row["part_instance"].as_str()?.to_owned();
        let footprint = row["footprint"].as_str()?.to_owned();
        let symbols = row["symbols"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| Some(SymbolRef { sheet: item["sheet"].as_str()?.to_owned(), symbol: item["symbol"].as_str()?.to_owned() }))
            .collect();
        changes.push(ChangeRow { before, after, part_instance, footprint, symbols });
    }
    Some(Preview { revision, token, changes })
}

/// A pending Earlier report can replace the canvas without changing the view input or revision.
pub(super) fn source_available(view: &crate::editor_view::EditorView) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        view.workspace != crate::Workspace::Board || !view.board.compare.earlier_selected()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = view;
        true
    }
}

impl PcbApp {
    /// Open the separate renumbering preview from `view`. Opening runs only the read-only
    /// engine preview and changes no revision, history, file or selection.
    pub(super) fn begin_board_renumber(&mut self, view: ViewId) -> Result<(), String> {
        if self.home || self.files.busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Err("Finish the current dialog or project operation before renumbering.".into());
        }
        if self.views.owner(view).is_none() {
            return Err("The source pane is unavailable.".into());
        }
        let editor = self.views.view(view).ok_or("The source pane is unavailable.")?;
        if !source_available(editor) {
            return Err("Show the current board before renumbering by position.".into());
        }
        let source = editor.input(&self.session).ok_or("Open a schematic or PCB project pane first.")?;
        let project = self.session.project().ok_or("No project is open.")?;
        let board = project.board_target().ok_or("Create a board before renumbering by position.")?;
        let mut edit = Edit {
            source,
            project: project.id(),
            board,
            opening: self.session.history_root_revision(),
            instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
            preview: None,
            error: None,
            stale: false,
        };
        self.preview_board_renumber(&mut edit);
        self.dialog = Dialog::BoardRenumber(Box::new(edit));
        Ok(())
    }

    /// Whether the dialog still addresses the same project opening, board and source pane.
    fn board_renumber_context(&self, edit: &Edit) -> bool {
        self.session.history_root_revision() == edit.opening
            && self.views.owner(edit.source.view()).is_some()
            && self.session.project().is_some_and(|project| project.id() == edit.project && project.board_target() == Some(edit.board))
            && self.views.view(edit.source.view()).is_some_and(|view| source_available(view) && view.input(&self.session).is_some())
    }

    /// Fetch a fresh position-ordered renumbering preview against the source pane's revision.
    fn preview_board_renumber(&mut self, edit: &mut Edit) {
        edit.preview = None;
        edit.error = None;
        let Some(source) = self.views.view(edit.source.view()).and_then(|view| view.input(&self.session)) else {
            edit.error = Some("The source pane is unavailable.".into());
            return;
        };
        edit.source = source;
        let result = self.session.execute(PREVIEW_REFERENCE_RENUMBER, &json!({"board": edit.board.board, "expected_revision": source.revision}));
        match result {
            Ok(reply) => {
                edit.preview = parse_preview(&reply);
                if edit.preview.is_none() {
                    edit.error = Some("The renumbering preview could not be read. Preview again.".into());
                }
            }
            Err(error) => edit.error = Some(error.to_string()),
        }
    }

    /// Show the separate renumbering preview with aligned Before/After columns, collapsible
    /// internal ID details, and Apply and Cancel together in the footer.
    pub(super) fn board_renumber_dialog(&mut self, ctx: &Context, mut edit: Box<Edit>) {
        let context = self.board_renumber_context(&edit);
        let read_only = self.session.scope() == SessionScope::ReadOnly;
        let revision = self.session.revision();
        let source_current = context && self.views.view(edit.source.view()).and_then(|view| view.input(&self.session)) == Some(edit.source);
        let current_preview = source_current && edit.preview.as_ref().is_some_and(|preview| preview.revision == revision);
        let stale = context && !source_current;
        if stale != edit.stale {
            edit.stale = stale;
            self.repaint_editors(ctx);
        }
        let can_apply =
            current_preview && !read_only && !self.files.busy() && edit.preview.as_ref().is_some_and(|preview| !preview.changes.is_empty());
        let scope = edit.scope();
        let mut apply = false;
        let mut cancel = false;
        let mut again = false;
        let closing = shell::form_dialog_width(
            ctx,
            "board_renumber_dialog",
            "Renumber by Position",
            520.0,
            &mut edit,
            |ui, edit| {
                if !context {
                    ui.label(shell::error("The project or source pane changed. Reopen the preview from a schematic or the current board."));
                    return;
                }
                if stale {
                    ui.horizontal(|ui| {
                        again = controls::named_button(ui, true, "Preview again", format!("{scope}:preview_again")).clicked();
                        ui.label(shell::error("The design changed after this preview. Preview again before applying."));
                    });
                }
                if let Some(preview) = &edit.preview {
                    draw_preview(ui, preview, edit.instance, &scope);
                } else if let Some(error) = &edit.error {
                    ui.add(egui::Label::new(shell::error(error)).wrap());
                    if !stale {
                        ui.add_space(Tokens::get().space_4);
                        again = controls::named_button(ui, true, "Preview again", format!("{scope}:preview_again")).clicked();
                    }
                }
            },
            |ui, edit| {
                if context && edit.preview.is_some() {
                    if let Some(error) = &edit.error {
                        ui.label(shell::error(error));
                    } else if read_only {
                        ui.label(shell::dim("This session is read-only. You can preview renumbering but not apply it."));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let apply_button = ui.add_enabled(can_apply, controls::action("Apply", true));
                    let cancel_button = ui.add(controls::action("Cancel", false));
                    automation::publish(ui, &apply_button, format!("{scope}:apply"));
                    automation::publish(ui, &cancel_button, edit.dismiss_target());
                    apply = apply_button.clicked();
                    cancel = cancel_button.clicked();
                });
            },
        );
        if closing || cancel {
            self.repaint_editors(ctx);
            return;
        }
        if context && again {
            self.preview_board_renumber(&mut edit);
            self.repaint_editors(ctx);
            self.dialog = Dialog::BoardRenumber(edit);
            return;
        }
        if apply
            && can_apply
            && let Some(preview) = &edit.preview
        {
            self.run(APPLY_REFERENCE_RENAME, &json!({"board": edit.board.board, "token": preview.token, "expected_revision": edit.source.revision}));
            edit.error = self.message.take();
            self.repaint_editors(ctx);
            if edit.error.is_none() {
                return;
            }
        }
        self.dialog = Dialog::BoardRenumber(edit);
    }
}

/// Show one row per proposed reference change in aligned Before and After columns, with
/// internal component, footprint, sheet and symbol IDs collapsed under Details.
fn draw_preview(ui: &mut Ui, preview: &Preview, instance: u64, scope: &str) {
    let t = Tokens::get();
    let summary = match preview.changes.len() {
        0 => "No references need to change.".to_owned(),
        1 => "1 reference change".to_owned(),
        count => format!("{count} reference changes"),
    };
    ui.strong(summary);
    if preview.changes.is_empty() {
        return;
    }
    ui.add_space(t.space_4);
    egui::Grid::new(("board_renumber_changes", instance)).num_columns(2).striped(true).min_col_width(140.0).spacing([24.0, 4.0]).show(ui, |ui| {
        ui.strong("Before");
        ui.strong("After");
        ui.end_row();
        for row in &preview.changes {
            ui.label(&row.before);
            ui.label(&row.after);
            ui.end_row();
        }
    });
    ui.add_space(t.space_8);
    controls::named_collapsing(ui, ("board_renumber_details", instance), "Details", false, None, format!("{scope}:details"), |ui| {
        for (index, row) in preview.changes.iter().enumerate() {
            if index > 0 {
                ui.add_space(t.space_6);
            }
            ui.strong(format!("{} → {}", row.before, row.after));
            ui.add(egui::Label::new(shell::dim(format!("{} · {}", row.part_instance, row.footprint))).wrap());
            for symbol in &row.symbols {
                ui.add(egui::Label::new(shell::dim(format!("{} · {}", symbol.sheet, symbol.symbol))).wrap());
            }
        }
    });
}
