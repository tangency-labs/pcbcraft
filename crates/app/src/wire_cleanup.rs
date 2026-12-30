//! "Clean Up Wires…" captures the selected schematic wires with their originating view and
//! revision, shows the engine's cleanup plan as before and after drawings with its bend and
//! crossing counts, and applies the same plan as one undo step. The engine owns the routing
//! and every check; this form only presents its answers.

use crate::{Dialog, PcbApp, ViewInput, schematic_canvas::Thumbnail};
use pcbcraft_chrome::shell;
use pcbcraft_engine::{
    SheetTarget,
    schematic::Point,
    selection::Selection,
    wire::cleanup::{CLEAN_UP, Cleanup},
};
use serde_json::json;

/// Height of each of the two drawings.
const DRAWING_HEIGHT: f32 = 200.0;

/// Shown in place of Clean Up once the review no longer matches its view or revision.
const STALE: &str = "View or project changed. Cancel, then choose Clean Up Wires again.";

/// The engine's plan with a drawing of the sheet before and after it.
#[derive(Debug)]
struct Review {
    cleanup: Cleanup,
    selected: usize,
    /// `None` when the sheet is too large to draw; the counts are still shown.
    before: Option<Thumbnail>,
    after: Option<Thumbnail>,
}

#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    sheet: SheetTarget,
    items: Selection,
    /// The engine's answer at `previewed`: its plan, or why it refuses.
    preview: Result<Review, String>,
    /// The revision the preview was made for; a newer revision previews again.
    previewed: Option<u64>,
    error: Option<String>,
}

impl Edit {
    /// The live target prefix `wire_cleanup:<view>:<sheet>` of this form's controls.
    fn scope(&self) -> String {
        format!("wire_cleanup:{}:{}", self.source.view().0, self.sheet.id())
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// Cleaning up is offered only for a plan that redraws at least one wire.
    fn can_clean_up(&self) -> bool {
        self.preview.as_ref().is_ok_and(|review| !review.cleanup.wires.is_empty())
    }
}

/// Whether the selection is one the cleanup commands accept: wires and nothing else.
pub(super) fn selects_only_wires(items: &Selection) -> bool {
    !items.wires.is_empty() && items.len() == items.wires.len()
}

/// Name the net labels drawn as diamonds, for readers who cannot point at one: the first
/// few names, then how many more.
pub(super) fn marker_legend(names: &[&str]) -> String {
    /// Names listed before the rest is only counted.
    const LISTED: usize = 8;
    let listed = names.iter().take(LISTED).copied().collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(LISTED) {
        0 => format!("Diamonds mark net labels: {listed}."),
        more => format!("Diamonds mark net labels: {listed} and {more} more."),
    }
}

/// Name the selected locked wires cleanup leaves as drawn: the first few IDs, then how many
/// more. `None` when no locked wire was selected.
pub(super) fn skipped_note(ids: &[u64]) -> Option<String> {
    /// IDs listed before the rest is only counted.
    const LISTED: usize = 8;
    let listed = ids.iter().take(LISTED).map(|ordinal| format!("wire-{ordinal}")).collect::<Vec<_>>().join(", ");
    let noun = if ids.len() == 1 { "locked wire" } else { "locked wires" };
    match ids.len().saturating_sub(LISTED) {
        _ if ids.is_empty() => None,
        0 => Some(format!("Skipped {} {noun}: {listed}.", ids.len())),
        more => Some(format!("Skipped {} {noun}: {listed} and {more} more.", ids.len())),
    }
}

/// "1 wire", "3 wires": counts in the summary line.
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl PcbApp {
    /// Open the review for the active view's selected wires. Nothing changes until Clean Up.
    pub(super) fn begin_wire_cleanup(&mut self) {
        self.begin_wire_cleanup_with_items(self.views.active.schematic.selection.clone());
    }

    /// Open the review for the supplied wires; a context action can name its own target. A
    /// selection with anything but wires, an open form or an active tool opens nothing.
    pub(super) fn begin_wire_cleanup_with_items(&mut self, items: Selection) {
        if !matches!(self.dialog, Dialog::None) || self.views.active.schematic.tool.is_some() || !selects_only_wires(&items) {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else {
            return;
        };
        let Some(project) = self.views.active.snapshot(&self.session) else {
            return;
        };
        self.dialog = Dialog::WireCleanup(Box::new(Edit {
            source,
            sheet: project.sheet_target(),
            items,
            preview: Err(String::new()),
            previewed: None,
            error: None,
        }));
    }

    /// Ask the engine what the cleanup would do at the current revision and prepare both
    /// drawings once. The plan comes from the same function as the MCP preview command.
    fn refresh_wire_cleanup(&mut self, edit: &mut Edit) {
        let revision = self.session.revision();
        if edit.previewed == Some(revision) {
            return;
        }
        edit.previewed = Some(revision);
        let project = self.session.project().and_then(|project| project.for_sheet(edit.sheet));
        edit.preview = match project {
            None => Err("This sheet no longer exists.".into()),
            Some(project) => project
                .wire_cleanup(&edit.items)
                .and_then(|cleanup| Ok((project.with_wire_cleanup(&cleanup)?, cleanup)))
                .map_err(|error| error.to_string())
                .map(|(cleaned, cleanup)| Review {
                    selected: edit.items.wires.len(),
                    before: Thumbnail::new(&project),
                    after: Thumbnail::new(&cleaned),
                    cleanup,
                }),
        };
    }

    /// Render the review. Cancel and closing are inert; engine refusals stay on screen. Once
    /// the originating view or the project revision changes, the review keeps the plan it was
    /// opened with, says so and offers only Cancel: the plan shown is the plan applied.
    pub(super) fn wire_cleanup_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source));
        if current {
            self.refresh_wire_cleanup(&mut edit);
        }
        let paper = self.preferences.paper();
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog_width(ctx, "wire_cleanup_dialog", "Clean Up Wires", 560.0, |ui| {
            match &edit.preview {
                Err(reason) => {
                    ui.label(shell::error(reason.as_str()));
                }
                Ok(review) if review.cleanup.wires.is_empty() => {
                    ui.label("Cleanup found no better route for the selected wires.");
                    if let Some(note) = skipped_note(&review.cleanup.skipped_locked) {
                        ui.label(note);
                    }
                }
                Ok(review) => {
                    let (before, after) = (review.cleanup.before, review.cleanup.after);
                    ui.label(format!(
                        "Redraws {} of {}. Endpoints, junctions and other wires stay as they are.",
                        count(review.cleanup.wires.len(), "wire", "wires"),
                        count(review.selected, "selected wire", "selected wires")
                    ));
                    if let Some(note) = skipped_note(&review.cleanup.skipped_locked) {
                        ui.label(note);
                    }
                    ui.label(format!("Bends: {} → {}", before.bends, after.bends));
                    ui.label(format!("Crossings: {} → {}", before.crossings, after.crossings));
                    let focus: Vec<Point> = review.cleanup.wires.iter().flat_map(|wire| wire.before.iter().chain(&wire.after).copied()).collect();
                    let routes = |after: bool| -> Vec<Vec<Point>> {
                        review.cleanup.wires.iter().map(|wire| if after { wire.after.clone() } else { wire.before.clone() }).collect()
                    };
                    let mut marked = Vec::new();
                    ui.columns(2, |columns| {
                        for (column, (caption, drawing, routes)) in
                            columns.iter_mut().zip([("Before", &review.before, routes(false)), ("After", &review.after, routes(true))])
                        {
                            column.strong(caption);
                            let (rect, response) =
                                column.allocate_exact_size(egui::vec2(column.available_width(), DRAWING_HEIGHT), egui::Sense::hover());
                            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, format!("{caption} drawing")));
                            match drawing {
                                Some(drawing) => {
                                    drawing.paint_focused(column.painter(), rect, paper, &focus, &routes);
                                    // Labels never move, so both drawings mark the same ones.
                                    marked = drawing.marked_net_labels(rect, &focus);
                                    // A label drawn as a marker is named on hover.
                                    if let Some(name) = response.hover_pos().and_then(|pointer| drawing.net_label_near(rect, &focus, pointer)) {
                                        response.on_hover_text_at_pointer(format!("Net label {name}"));
                                    }
                                }
                                None => {
                                    column.put(rect, egui::Label::new("This sheet is too large to draw here."));
                                }
                            }
                        }
                    });
                    if !marked.is_empty() {
                        ui.label(marker_legend(&marked));
                    }
                }
            }
            if !current {
                ui.label(shell::error(STALE));
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.horizontal(|ui| {
                submit = pcbcraft_chrome::controls::named_button(ui, current && edit.can_clean_up(), "Clean Up", format!("{scope}:ok")).clicked();
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });
        if submit && current && edit.can_clean_up() {
            let params = json!({"items":edit.items,"sheet":edit.sheet.id(),"expected_revision":edit.source.revision});
            match self.session.apply(CLEAN_UP, &params) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    // A clicked wire is selected through a leg of the old revision, which the
                    // sync drops together with the selection; the cleaned wires stay selected.
                    if let Some(view) = self.views.view_mut(edit.source.view()) {
                        view.schematic.selection = edit.items.clone();
                    }
                    self.message = None;
                    self.file_notice = None;
                    self.placement_notice = None;
                    self.repaint_editors(ctx);
                }
                Err(error) => {
                    edit.error = Some(error.to_string());
                    self.dialog = Dialog::WireCleanup(edit);
                }
            }
        } else if !(closing || cancel) {
            self.dialog = Dialog::WireCleanup(edit);
        }
    }
}
