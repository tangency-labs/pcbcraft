//! Review one captured schematic-to-board change set without granting stale approval authority.
use std::collections::{BTreeMap, BTreeSet};

use crate::{Dialog, PcbApp, ViewId, ViewInput, editor_view::DocumentTarget};
use pcbcraft_chrome::{pcb_update as form, shell};
use pcbcraft_engine::schematic::Point;
use pcbcraft_engine::{
    CANCEL_UPDATE, CommandError, PREVIEW_UPDATE, Project,
    board::{
        update::{
            Baseline, Blocker, BoardUpdateDifferences, BoardUpdateResidual, ChangeChoice, ComponentChange, NetOrigin, NetPromotion, NetState,
            Package, TerminalKey,
        },
        view::BoardTarget,
    },
};
use serde_json::json;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Create,
    Initialize,
    Review,
    Applied,
}

/// The originating view/opening and exact opaque plan remain fixed until explicit re-review.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    project: Uuid,
    board: Option<BoardTarget>,
    document: DocumentTarget,
    opening: u64,
    plan: Option<Uuid>,
    phase: Phase,
    stale: bool,
    error: Option<String>,
    place_new_footprints: bool,
    relink_by_designator: bool,
    groups: form::Groups,
    excluded: BTreeSet<u32>,
    limit_draft: String,
    selected_removals: usize,
    confirm_removals: bool,
    selection_needs_review: bool,
    report: Vec<ReportRow>,
    revealed: Option<(usize, Vec<String>)>,
    /// What the comparison after Apply found, or why it is unavailable.
    residual_summary: Option<String>,
    /// Differences left after Apply; `None` before Apply or when the comparison failed.
    remaining: Option<usize>,
    /// Relinks in the current report, before or after Apply: live part ID to the prior ID that
    /// still owns its footprint.
    prior_owners: BTreeMap<u64, u64>,
}

/// Frozen report text and the part instances it describes, independently of approval.
#[derive(Debug)]
struct ReportRow {
    parts: BTreeSet<u64>,
    assignment: Option<u64>,
    message: form::Message,
}

impl ReportRow {
    /// Keep canonical part IDs beside the display string, without parsing labels on a click.
    fn new(kind: form::Kind, text: String, parts: impl IntoIterator<Item = u64>, assignment: Option<(u64, String)>) -> Self {
        let parts: BTreeSet<_> = parts.into_iter().collect();
        Self {
            message: form::Message {
                kind,
                text,
                probe: !parts.is_empty(),
                action: assignment.as_ref().map(|(_, label)| label.clone()),
                choice: None,
            },
            parts,
            assignment: assignment.map(|(id, _)| id),
        }
    }

    /// Attach the engine's preview-local choice without changing the navigation target.
    fn with_choice(mut self, choice: Option<&ChangeChoice>) -> Self {
        self.message.choice = choice.map(|choice| form::Choice { id: choice.id, blocked: choice.blocked_by.is_some() });
        self
    }
}

#[derive(Default)]
enum Action {
    #[default]
    None,
    Create,
    Initialize,
    Review,
    Apply,
    SaveLimit(u32),
    Assign(u64),
    Probe(usize),
    PlaceAll,
}

impl Edit {
    /// Block placement while the chooser is resolving a proposed update; only the accepted
    /// post-Apply list hands parts to placement without bypassing review.
    pub(super) fn allows_placement(&self) -> bool {
        self.phase == Phase::Applied
    }

    /// A changed or invalid draft needs attention even when the editor is collapsed.
    fn limit_is_saved(&self, limit: usize) -> bool {
        self.limit_draft.parse::<u32>().is_ok_and(|value| value as usize == limit)
    }

    /// Only the current selection may use the user's confirmation.
    fn removals_authorized(&self, limit: Option<usize>) -> bool {
        limit.is_some_and(|limit| self.limit_is_saved(limit) && (self.confirm_removals || self.selected_removals <= limit))
    }

    /// Replace the reviewed rows with what still differs after Apply. A failed comparison
    /// must not look like zero differences, or like a failed Apply that could be retried.
    pub(super) fn record_residual(&mut self, residual: Result<BoardUpdateResidual, CommandError>) {
        self.excluded.clear();
        self.confirm_removals = false;
        self.remaining = residual.as_ref().ok().map(|residual| residual.differences().change_count());
        match residual {
            Ok(residual) => {
                let differences = residual.differences();
                let count = differences.change_count();
                self.residual_summary = Some(if count == 1 { "1 remaining difference.".into() } else { format!("{count} remaining differences.") });
                self.prior_owners = relinked_owners(&differences);
                self.report = report_entries(&differences, &[]);
            }
            Err(error) => {
                self.residual_summary = Some(format!("Could not compare the updated PCB: {error}. Choose Review again to retry."));
                self.prior_owners.clear();
                self.report.clear();
            }
        }
    }

    /// Placement closes this dialog, so Apply starts it only when the comparison found nothing
    /// left to list. Otherwise the report stays open and offers Place footprints.
    pub(super) fn starts_placement(&self) -> bool {
        self.place_new_footprints && self.remaining == Some(0)
    }

    /// Changed chooser or project inputs invalidate a successful update result. Preserve the
    /// explicit creation/adoption steps, which capture their inputs when the user accepts them.
    pub(super) fn invalidate_review(&mut self) {
        if self.phase == Phase::Applied {
            self.phase = Phase::Review;
        }
        self.plan = None;
        self.confirm_removals = false;
        self.prior_owners.clear();
    }
}

impl PcbApp {
    /// Open a review from a real project pane. Opening alone changes no authored state;
    /// board creation and compatibility adoption each require their own explicit action.
    pub(super) fn begin_board_update(&mut self, view: ViewId) -> Result<(), String> {
        if self.home || self.files.busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Err("Finish the current dialog or project operation before updating the PCB.".into());
        }
        if self.views.owner(view).is_none() {
            return Err("The source pane is unavailable.".into());
        }
        let editor = self.views.view(view).ok_or("The source pane is unavailable.")?;
        let source = editor.input(&self.session).ok_or("Open a schematic or PCB project pane first.")?;
        let document = editor.target().ok_or("The source document is unavailable.")?;
        let project = self.session.project().ok_or("No project is open.")?;
        let mut edit = Edit {
            source,
            project: project.id(),
            board: project.board_target(),
            document,
            opening: self.session.history_root_revision(),
            plan: None,
            phase: update_phase(project),
            stale: false,
            error: None,
            place_new_footprints: true,
            relink_by_designator: false,
            groups: form::Groups::default(),
            excluded: BTreeSet::new(),
            limit_draft: String::new(),
            selected_removals: 0,
            confirm_removals: false,
            selection_needs_review: false,
            report: Vec::new(),
            revealed: None,
            residual_summary: None,
            remaining: None,
            prior_owners: BTreeMap::new(),
        };
        if edit.phase == Phase::Review {
            edit.error = self.review_board_update(&mut edit).err();
        }
        self.dialog = Dialog::BoardUpdate(Box::new(edit));
        Ok(())
    }

    /// Keep re-review within the same opening, board and originating document; an equal
    /// persisted project ID after reopen is insufficient to revive approval authority.
    fn board_update_context(&self, edit: &Edit) -> bool {
        self.session.history_root_revision() == edit.opening
            && self.views.owner(edit.source.view()).is_some()
            && self.session.project().is_some_and(|project| project.id() == edit.project && project.board_target() == edit.board)
            && self.views.view(edit.source.view()).is_some_and(|view| view.target() == Some(edit.document) && view.input(&self.session).is_some())
    }

    /// Freeze a fresh engine-owned plan only after explicit opening or re-review. Another
    /// client's same-revision preview never becomes this dialog's plan automatically.
    fn review_board_update(&mut self, edit: &mut Edit) -> Result<(), String> {
        if !self.board_update_context(edit) {
            return Err("The project or source pane changed. Close this review and open Update PCB again.".into());
        }
        let board = edit.board.ok_or("Create a board before reviewing changes.")?;
        let source = self.views.view(edit.source.view()).and_then(|view| view.input(&self.session)).ok_or("The source pane is unavailable.")?;
        self.session
            .apply(PREVIEW_UPDATE, &json!({"board":board.board,"expected_revision":source.revision,"relink_by_designator":edit.relink_by_designator}))
            .map_err(|error| error.to_string())?;
        let preview = self.session.cached_board_update().ok_or("The update preview is unavailable. Review again.")?;
        edit.plan = Some(preview.plan_token);
        edit.source = source;
        edit.excluded.clear();
        edit.limit_draft = preview.removal_safety.limit.to_string();
        edit.selected_removals = preview.removal_safety.parts.len();
        edit.confirm_removals = false;
        edit.selection_needs_review = false;
        edit.revealed = None;
        edit.residual_summary = None;
        edit.remaining = None;
        edit.prior_owners = relinked_owners(&preview.differences());
        edit.report = report_entries(&preview.differences(), preview.change_choices);
        if edit.report.is_empty() {
            edit.report.push(ReportRow::new(form::Kind::Info, "PCB is up to date.".into(), [], None));
        }
        edit.phase = Phase::Review;
        Ok(())
    }

    /// Cancel only this dialog's capability. A replaced or stale token is harmless and cannot
    /// revoke a newer client's preview; no document edit or undo entry is created.
    fn cancel_board_update_review(&mut self, edit: &mut Edit) {
        if let Some(plan) = edit.plan.take() {
            let _ = self.session.apply(CANCEL_UPDATE, &json!({"plan_token":plan}));
        }
    }

    /// Return from package/placement work to the captured update context. Package changes need
    /// a new explicit review; the post-Apply list can refresh without approving anything else.
    pub(super) fn resume_board_update(&mut self, mut edit: Box<Edit>) {
        if !self.board_update_context(&edit) {
            self.cancel_board_update_review(&mut edit);
            self.message = Some("The project or source pane changed. Open Update PCB again to continue.".into());
            return;
        }
        edit.plan = None;
        edit.confirm_removals = false;
        edit.error = None;
        if let Some(source) = self.views.view(edit.source.view()).and_then(|view| view.input(&self.session)) {
            edit.source = source;
        }
        if edit.phase == Phase::Review {
            // A chooser may replace the plan. Never interpret old IDs in its successor
            // or let an implicit refresh re-enable a choice the user deferred.
            edit.selection_needs_review = !edit.excluded.is_empty();
            if !edit.selection_needs_review {
                edit.error = self.review_board_update(&mut edit).err();
            }
        }
        self.dialog = Dialog::BoardUpdate(edit);
    }

    /// Show complete old/new component and connection groups, keeping authoring behind the
    /// shared engine commands. Stale context, no-op plans and plans with no unblocked checked
    /// choices cannot enable Apply.
    pub(super) fn board_update_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let context = self.board_update_context(&edit);
        let source_current = self.views.view(edit.source.view()).and_then(|view| view.input(&self.session)) == Some(edit.source);
        let preview = self.session.cached_board_update().filter(|preview| Some(preview.plan_token) == edit.plan);
        let current_plan = context && source_current && preview.is_some();
        let can_apply = |excluded: &BTreeSet<u32>| {
            current_plan
                && preview
                    .as_ref()
                    .is_some_and(|preview| preview.change_choices.iter().any(|choice| choice.blocked_by.is_none() && !excluded.contains(&choice.id)))
        };
        let removal_limit = preview.as_ref().filter(|_| current_plan).map(|preview| preview.removal_safety.limit);
        let stale = !context || !source_current || (edit.phase == Phase::Review && !current_plan);
        if stale != edit.stale {
            edit.stale = stale;
            // External edits/previews can change this centered modal's height without an
            // authored revision. Settle its new geometry before the next pointer gesture.
            self.repaint_editors(ctx);
        }
        let project = self.session.snapshot();
        let mut action = Action::None;
        let mut selection_changed = false;
        let missing_legacy_package = project.as_ref().is_some_and(|project| {
            let choices = Baseline::current_choices(project);
            project.components().any(|component| {
                component_number(&component.id()).is_some_and(|id| project.component_is_board_eligible(id) && !choices.contains_key(&id))
            })
        });
        let (primary, enabled) = match edit.phase {
            Phase::Create => ("Create board", context && source_current),
            Phase::Initialize => ("Use current state", context && source_current && !missing_legacy_package),
            _ => ("Update PCB", can_apply(&edit.excluded) && edit.removals_authorized(removal_limit)),
        };
        let has_report = matches!(edit.phase, Phase::Review | Phase::Applied) && context;
        let report_scope = edit.plan.map_or_else(
            || "board_update:report".to_owned(),
            |plan| format!("board_update:report:{:016x}", egui::Id::unique(("board_update_report", plan)).value()),
        );
        let response = form::form(ctx, primary, enabled, has_report, |ui| {
            if !context {
                ui.label("The project or source pane changed. Close this review and open Update PCB again.");
            } else {
                let t = pcbcraft_chrome::Tokens::get();
                let scope = edit
                    .board
                    .and_then(|target| project.as_ref().and_then(|project| project.board_view(target)))
                    .map_or_else(|| "From all schematic sheets".to_owned(), |board| format!("{} · from all schematic sheets", board.name()));
                ui.label(egui::RichText::new(scope).color(t.form_dim));
                ui.add_space(t.space_4);
                match edit.phase {
                    Phase::Create => {
                        ui.label("Create a PCB for this schematic.");
                    }
                    Phase::Initialize => {
                        ui.label("Existing footprints have no recorded accepted state. Choosing “Use current state” records today's schematic, footprint choices and connections as its starting point; earlier accepted history is unavailable.");
                        if let Some(project) = project.as_ref() {
                            let choices = Baseline::current_choices(project);
                            for component in project.components() {
                                if let Some(id) = component_number(&component.id())
                                    && project.component_is_board_eligible(id)
                                    && !choices.contains_key(&id)
                                {
                                    let label = format!("Assign footprint to {}", component.reference());
                                    if pcbcraft_chrome::controls::named_button(ui, true, label, format!("board_update:component:{id}:assign"))
                                        .clicked()
                                    {
                                        action = Action::Assign(id);
                                    }
                                }
                            }
                        }
                    }
                    Phase::Review => {
                        if pcbcraft_chrome::controls::checkbox(ui, &mut edit.relink_by_designator, "Relink by designator").changed() {
                            action = Action::Review;
                        }
                        ui.label("For lost IDs only. Changing this option starts a fresh review and resets unchecked choices.");
                        if let Some(preview) = preview.as_ref().filter(|_| current_plan) {
                            form::options(ui, &mut edit.place_new_footprints);
                            let safety = preview.removal_safety;
                            pcbcraft_chrome::controls::named_collapsing(
                                ui,
                                "removal_limit",
                                &format!("Removal limit: {}", safety.limit),
                                false,
                                None,
                                "board_update:removal_limit".to_owned(),
                                |ui| {
                                    let label = ui.label("Parts allowed without confirmation (10 by default). Saving starts a new review.");
                                    let field = pcbcraft_chrome::controls::text(ui, &mut edit.limit_draft).labelled_by(label.id);
                                    pcbcraft_chrome::automation::publish(ui, &field, "board_update:limit_value");
                                    if let Ok(limit) = edit.limit_draft.parse::<u32>() {
                                        if pcbcraft_chrome::controls::named_button(
                                            ui,
                                            limit as usize != safety.limit,
                                            "Save removal limit",
                                            "board_update:save_limit",
                                        )
                                        .clicked()
                                        {
                                            action = Action::SaveLimit(limit);
                                        }
                                    } else {
                                        ui.label("Enter a whole number from 0 to 4294967295.");
                                    }
                                },
                            );
                            if !edit.limit_is_saved(safety.limit) {
                                ui.label(format!("Unsaved limit. Open Removal limit to save a new value or re-enter {}.", safety.limit));
                            }
                            if edit.selected_removals > safety.limit {
                                ui.label(format!(
                                    "This update would remove {} of {} accepted parts (limit {}). Uncheck removals or confirm to continue.",
                                    edit.selected_removals, safety.accepted_parts, safety.limit
                                ));
                                egui::ScrollArea::vertical().id_salt(("removal_parts", &report_scope)).max_height(72.0).show(ui, |ui| {
                                    for part in safety.selected_parts(&edit.excluded) {
                                        ui.label(format!("{} ({})", part.reference, part.part_id));
                                    }
                                });
                                pcbcraft_chrome::controls::checkbox(ui, &mut edit.confirm_removals, "Confirm part removals");
                            }
                            let unplaced = project.as_ref().map_or(0, |p| ready_to_place(p).len());
                            let show_empty = preview.changes.is_noop();
                            selection_changed = draw_report(ui, &mut edit, &mut action, show_empty || unplaced > 0, true, &report_scope);
                            if selection_changed {
                                edit.selected_removals = safety.selected_parts(&edit.excluded).count();
                                edit.confirm_removals = false;
                            }
                            draw_unplaced(ui, unplaced, &mut action, show_empty);
                        } else if edit.selection_needs_review {
                            ui.label("Previous unchecked choices cannot carry over. Review again and reselect changes before applying.");
                        } else {
                            ui.label("The design, footprint choices or review changed. Review again before applying.");
                        }
                    }
                    Phase::Applied => {
                        ui.add_enabled_ui(false, |ui| form::options(ui, &mut edit.place_new_footprints));
                        let unplaced = project.as_ref().filter(|_| source_current).map_or(0, |project| ready_to_place(project).len());
                        ui.label(if edit.place_new_footprints && unplaced > 0 {
                            "PCB updated. Review this report, then choose Place footprints."
                        } else {
                            "PCB updated."
                        });
                        ui.horizontal_wrapped(|ui| {
                            if let Some(summary) = &edit.residual_summary {
                                ui.strong(summary);
                                if edit.report.is_empty()
                                    && pcbcraft_chrome::controls::named_button(ui, true, "Copy report", format!("{report_scope}:copy")).clicked()
                                {
                                    ui.ctx().copy_text(summary.clone());
                                }
                            }
                            if source_current
                                && pcbcraft_chrome::controls::named_button(ui, true, "Review again", "board_update:review_again").clicked()
                            {
                                action = Action::Review;
                            }
                        });
                        if !edit.report.is_empty() {
                            draw_report(ui, &mut edit, &mut action, true, source_current, &report_scope);
                        }
                        if source_current {
                            draw_unplaced(ui, unplaced, &mut action, true);
                        } else {
                            ui.label("The design changed after this update. Review again before continuing.");
                        }
                    }
                }
                if (!source_current || (edit.phase == Phase::Review && !current_plan))
                    && pcbcraft_chrome::controls::named_button(ui, true, "Review again", "board_update:review_again").clicked()
                {
                    action = Action::Review;
                }
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error));
            }
        });
        if response.primary && !matches!(action, Action::Review) {
            action = match edit.phase {
                Phase::Create => Action::Create,
                Phase::Initialize => Action::Initialize,
                _ => Action::Apply,
            };
        }
        if response.close {
            self.cancel_board_update_review(&mut edit);
            self.repaint_editors(ctx);
            return;
        }
        if !context || matches!(action, Action::None) {
            self.dialog = Dialog::BoardUpdate(edit);
            return;
        }
        if let Action::Probe(index) = action {
            if (current_plan || (edit.phase == Phase::Applied && source_current))
                && let (Some(board), Some(row)) = (edit.board, edit.report.get(index))
            {
                let differences = preview.as_ref().map(|preview| preview.differences());
                let relinks = &edit.prior_owners;
                let board_parts = board_parts_for(&row.parts, relinks);
                edit.revealed = project.as_deref().map(|p| (index, affected_parts(p, board, &row.parts, relinks, differences)));
                self.views.probe_update_parts(edit.source.view(), board, &row.parts, &board_parts, &self.session);
                self.repaint_editors(ctx);
            }
            self.dialog = Dialog::BoardUpdate(edit);
            return;
        }
        let result = match action {
            Action::Create if source_current => self
                .session
                .apply("pcb.create_board", &json!({"expected_revision":edit.source.revision}))
                .map_err(|error| error.to_string())
                .and_then(|_| {
                    self.views.sync(&self.session);
                    edit.board = self.session.project().and_then(|project| project.board_target());
                    edit.document = self.views.view(edit.source.view()).and_then(|view| view.target()).ok_or("The source pane is unavailable.")?;
                    edit.phase = Phase::Review;
                    self.review_board_update(&mut edit)
                }),
            Action::Initialize if source_current => self
                .session
                .apply(
                    pcbcraft_engine::board::update::INITIALIZE_BASELINE,
                    &json!({"board":edit.board.map(|board|board.board),"expected_revision":edit.source.revision}),
                )
                .map_err(|error| error.to_string())
                .and_then(|_| {
                    edit.phase = Phase::Review;
                    self.review_board_update(&mut edit)
                }),
            Action::SaveLimit(limit) if current_plan => self
                .session
                .apply(
                    pcbcraft_engine::SET_REMOVAL_LIMIT,
                    &json!({"board":edit.board.map(|board|board.board),"expected_revision":edit.source.revision,"limit":limit}),
                )
                .map_err(|error| error.to_string())
                .and_then(|_| {
                    self.views.sync(&self.session);
                    self.review_board_update(&mut edit)
                }),
            Action::Review => {
                edit.groups = form::Groups::default();
                self.cancel_board_update_review(&mut edit);
                edit.phase = self.session.project().map_or(Phase::Review, update_phase);
                if let Some(source) = self.views.view(edit.source.view()).and_then(|view| view.input(&self.session)) {
                    edit.source = source;
                }
                if edit.phase == Phase::Review { self.review_board_update(&mut edit) } else { Ok(()) }
            }
            Action::Apply if can_apply(&edit.excluded) && !selection_changed && edit.removals_authorized(removal_limit) => self
                .session
                .apply_board_update_with_report(
                    &json!({"board":edit.board.map(|board|board.board),"plan_token":edit.plan,"expected_revision":edit.source.revision,
                        "exclude_changes":edit.excluded,"confirm_removals":edit.confirm_removals}),
                )
                .map_err(|error| error.to_string())
                .map(|residual| {
                    edit.plan = None;
                    edit.revealed = None;
                    edit.phase = Phase::Applied;
                    edit.record_residual(residual);
                    self.views.sync(&self.session);
                    if let Some(source) = self.views.view(edit.source.view()).and_then(|view| view.input(&self.session)) {
                        edit.source = source;
                    }
                }),
            Action::PlaceAll => {
                self.cancel_board_update_review(&mut edit);
                match self.begin_updated_footprints(&edit, ctx) {
                    Ok(true) => {}
                    Ok(false) => self.dialog = Dialog::BoardUpdate(edit),
                    Err(error) => {
                        edit.error = Some(error);
                        self.dialog = Dialog::BoardUpdate(edit);
                    }
                }
                self.repaint_editors(ctx);
                return;
            }
            Action::Assign(component) => {
                self.cancel_board_update_review(&mut edit);
                let previous = self.views.active.id();
                self.views.bind(edit.source.view());
                self.begin_footprint_assignment(Some(format!("component-{component}")));
                self.views.bind(previous);
                let review_slot = match &mut self.dialog {
                    Dialog::Footprint(chooser) => Some(&mut chooser.update_review),
                    Dialog::NativePart(chooser) => Some(&mut chooser.update_review),
                    _ => None,
                };
                if let Some(slot) = review_slot {
                    *slot = Some(edit);
                    self.repaint_editors(ctx);
                    return;
                }
                Err("The footprint chooser is unavailable. Reopen Update PCB to continue.".into())
            }
            _ => Ok(()),
        };
        self.views.sync(&self.session);
        self.repaint_editors(ctx);
        edit.error = result.err();
        // Keep remaining differences, or why they are unknown, visible instead of starting placement.
        if matches!(action, Action::Apply) && edit.phase == Phase::Applied && edit.error.is_none() && edit.starts_placement() {
            match self.begin_updated_footprints(&edit, ctx) {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => edit.error = Some(error),
            }
        }
        self.dialog = Dialog::BoardUpdate(edit);
    }

    /// Switch only the originating pane after successful acceptance and capture the remaining
    /// accepted assignments for a disposable group placement. Cancelling placement retains them.
    /// Returns false, without switching panes, when no accepted footprint is ready to place.
    fn begin_updated_footprints(&mut self, edit: &Edit, ctx: &egui::Context) -> Result<bool, String> {
        let project = self.session.project().ok_or("No project is open.")?;
        let components = ready_to_place(project);
        if components.is_empty() {
            return Ok(false);
        }
        let board = edit.board.ok_or("The board is unavailable.")?;
        let (candidate, origin) = self.group_preview(board.board, &components)?;
        let owner = self.views.owner(edit.source.view()).ok_or("The source pane is unavailable.")?;
        let host = self.views.host;
        self.bind_editor_host(owner);
        self.activate_editor(ctx, edit.source.view());
        let view = self.views.view_mut(edit.source.view()).ok_or("The source pane is unavailable.")?;
        view.open_document(DocumentTarget::Board(board), &self.session);
        let source = view.input(&self.session).ok_or("The source pane is unavailable.")?;
        view.board.placement =
            Some(crate::board_canvas::Placement { source, components, candidate, handoff: true, origin, position: origin, rotation: 0 });
        self.message = None;
        self.bind_editor_host(host);
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(owner), egui::ViewportCommand::Focus);
        Ok(true)
    }
}

impl PcbApp {
    /// The group preview the cursor then moves, with the anchor it was laid out at: the board
    /// origin, or, when the group laid out there would cross the board coordinate range, the
    /// anchor that centres it on the origin, so a large group can still be moved to where it
    /// fits. The commit checks the anchor the cursor chooses. If the centred group doesn't fit
    /// either, the origin's refusal is returned.
    fn group_preview(&self, board: Uuid, components: &[String]) -> Result<(std::sync::Arc<Project>, Point), String> {
        let at = |anchor: Point| json!({"board":board,"components":components,"x_nm":anchor.x_nm,"y_nm":anchor.y_nm,"expected_revision":self.session.revision()});
        let origin = Point { x_nm: 0, y_nm: 0 };
        let refusal = match self.session.preview_footprint_placement(&at(origin)) {
            Ok(candidate) => return Ok((candidate, origin)),
            Err(refusal) => refusal.to_string(),
        };
        let centred = self.session.centred_group_anchor(&at(origin)).map_err(|_| refusal.clone())?;
        if centred == origin {
            return Err(refusal);
        }
        self.session.preview_footprint_placement(&at(centred)).map(|candidate| (candidate, centred)).map_err(|_| refusal)
    }
}

/// Select only the workflow phase required by current physical ownership and compatibility state.
fn update_phase(project: &Project) -> Phase {
    match project.board_target().and_then(|target| project.board_view(target)) {
        None => Phase::Create,
        Some(board) if board.needs_update_initialization() => Phase::Initialize,
        Some(_) => Phase::Review,
    }
}

/// Parse a canonical component address returned by the engine, never a displayed reference.
fn component_number(component: &str) -> Option<u64> {
    component.strip_prefix("component-")?.parse().ok()
}

/// Resolve review labels from the captured input so removed parts keep their original annotation.
fn component_label(preview: &BoardUpdateDifferences<'_>, component: u64) -> String {
    preview.component(component).map_or_else(|| "Part".into(), |part| part.reference.clone())
}

/// Keep package identity and revision visible without exposing runtime capabilities or source hashes.
fn package_label(package: Option<&Package>) -> String {
    package.map_or_else(
        || "Unassigned".into(),
        |package| format!("{} / {} · r{}", package.library.as_deref().unwrap_or("Legacy marker"), package.definition, package.revision),
    )
}

/// Show terminal mappings and explicit unconnected pads in both current and previous review summaries.
fn mapping_label(package: Option<&Package>) -> String {
    package.map_or_else(
        || "Unassigned".into(),
        |package| {
            let mut pairs: Vec<_> = package.mapping.iter().map(|(terminal, pad)| (terminal.as_str(), pad)).collect();
            pairs.sort_by(|(a, _), (b, _)| pcbcraft_engine::authoring::natural_cmp(a, b));
            let mut entries: Vec<_> = pairs.into_iter().map(|(terminal, pad)| format!("Pin {terminal} → pad {pad}")).collect();
            if !package.unconnected_pads.is_empty() {
                let mut unconnected: Vec<&str> = package.unconnected_pads.iter().map(String::as_str).collect();
                unconnected.sort_by(|a, b| pcbcraft_engine::authoring::natural_cmp(a, b));
                entries.push(format!("unconnected pads {}", unconnected.join(", ")));
            }
            entries.join(", ")
        },
    )
}

/// Project typed changes and blockers into navigable report rows. Only a current preview
/// has `choices`; the comparison after Apply passes none.
/// Each override conflict names the specific placed pad to reset.
fn report_entries(preview: &BoardUpdateDifferences<'_>, choices: &[ChangeChoice]) -> Vec<ReportRow> {
    let mut rows = Vec::new();
    let mut choices = choices.iter();
    let mut missing = BTreeSet::new();
    for blocker in &preview.changes.blockers {
        match blocker {
            Blocker::MissingPackage { component } => {
                let label = component_label(preview, *component);
                missing.insert(*component);
                rows.push(ReportRow::new(
                    form::Kind::Error,
                    format!("{label}: no footprint assigned."),
                    [*component],
                    Some((*component, format!("Assign footprint to {label}"))),
                ));
            }
            Blocker::PadOverrideConflict { component, footprint, pads } => {
                let label = component_label(preview, *component);
                rows.extend(pads.iter().map(|pad| {
                    ReportRow::new(
                        form::Kind::Error,
                        format!("Reset the board-local override on {label} (footprint-{footprint}) pad {pad} in Pad Properties."),
                        [*component],
                        None,
                    )
                }));
            }
        }
    }
    for change in &preview.changes.components {
        // Choices follow engine order, including additions folded into their assignment error.
        let choice = choices.next();
        if let ComponentChange::Added { component } = change
            && missing.contains(component)
        {
            continue;
        }
        let (id, verb) = match change {
            ComponentChange::Added { component } => (*component, "Add footprint"),
            ComponentChange::Removed { component } => (*component, "Remove footprint"),
            ComponentChange::Relinked { component, .. } => (*component, "Relink footprint for"),
            ComponentChange::Definition { component } => (*component, "Update symbol definition for"),
            ComponentChange::Package { component } => (*component, "Replace footprint for"),
            ComponentChange::Mapping { component } => (*component, "Update pin mapping for"),
        };
        let label = component_label(preview, id);
        let old = preview.accepted_component(id);
        let new = preview.proposed_component(id);
        let package = new.or(old).and_then(|part| part.package.as_ref());
        rows.push(ReportRow::new(form::Kind::Action, format!("{verb} {label}: {}.", package_label(package)), [id], None).with_choice(choice));
        if matches!(change, ComponentChange::Removed { .. }) {
            rows.push(ReportRow::new(form::Kind::Warning, format!("{label} is proposed for removal from the PCB."), [id], None));
        } else {
            let mapping = new.and_then(|part| part.package.as_ref());
            if mapping.is_some() {
                rows.push(ReportRow::new(form::Kind::Info, format!("{label} pin mapping: {}.", mapping_label(mapping)), [id], None));
            }
            if let Some(old) = old {
                rows.push(ReportRow::new(
                    form::Kind::Info,
                    format!(
                        "Previous footprint for {label}: {}. Previous mapping: {}.",
                        package_label(old.package.as_ref()),
                        mapping_label(old.package.as_ref())
                    ),
                    [id],
                    None,
                ));
            }
            if matches!(change, ComponentChange::Definition { .. }) {
                let symbol =
                    |part: &pcbcraft_engine::board::update::PartInstanceState| format!("{} / {} · r{}", part.library, part.definition, part.revision);
                rows.push(ReportRow::new(
                    form::Kind::Info,
                    format!("{label} symbol: {} → {}.", old.map_or_else(|| "None".into(), symbol), new.map_or_else(|| "None".into(), symbol)),
                    [id],
                    None,
                ));
            }
        }
    }
    for (nets, verb) in [(&preview.changes.removed_nets, "Remove previous connections"), (&preview.changes.added_nets, "Update connections")] {
        for net in nets {
            rows.push(
                ReportRow::new(
                    form::Kind::Info,
                    format!("{verb} — {}.", net_label(preview, net)),
                    net.terminals.iter().map(|terminal| terminal.component),
                    None,
                )
                .with_choice(choices.next()),
            );
        }
    }
    for net in &preview.changes.promoted_nets {
        rows.push(
            ReportRow::new(form::Kind::Action, promotion_label(preview, net), net.terminals.iter().map(|terminal| terminal.component), None)
                .with_choice(choices.next()),
        );
    }
    rows
}

/// Map each part with an unapplied relink to the prior part ID that still owns its footprint.
fn relinked_owners(preview: &BoardUpdateDifferences<'_>) -> BTreeMap<u64, u64> {
    preview
        .changes
        .components
        .iter()
        .filter_map(|change| match *change {
            ComponentChange::Relinked { previous_part_instance, component } => Some((component, previous_part_instance)),
            _ => None,
        })
        .collect()
}

/// Resolve the current physical owner IDs on the board for a set of report part IDs.
fn board_parts_for(parts: &BTreeSet<u64>, relinks: &BTreeMap<u64, u64>) -> BTreeSet<u64> {
    parts.iter().map(|part| relinks.get(part).copied().unwrap_or(*part)).collect()
}

/// Resolve locations only on a reveal gesture. The modal covers the centered canvas,
/// so show each affected unit and its current physical placement in the review too.
fn affected_parts(
    project: &Project,
    board: BoardTarget,
    parts: &BTreeSet<u64>,
    relinks: &BTreeMap<u64, u64>,
    preview: Option<BoardUpdateDifferences<'_>>,
) -> Vec<String> {
    let Some(view) = project.board_view(board) else { return Vec::new() };
    let sheets: std::collections::HashMap<_, _> = project.sheets().map(|sheet| (sheet.target, sheet.name)).collect();
    let coords = |at: pcbcraft_engine::schematic::Point| format!("X {:.2}  Y {:.2} mm", at.x_nm as f64 / 1e6, at.y_nm as f64 / 1e6);
    let board_parts = board_parts_for(parts, relinks);
    let mut placements = BTreeMap::new();
    for id in view.footprints_for_parts(&board_parts) {
        if let (Some(part), Some(at)) = (view.footprint_part(&id), view.footprint_anchor(&id)) {
            placements.insert(part, format!("PCB  {}", coords(at)));
        }
    }
    let location = |part: &u64| {
        let owner = relinks.get(part).unwrap_or(part);
        placements.get(owner).map_or("Not placed on PCB", String::as_str)
    };
    let mut lines = Vec::new();
    let mut missing = parts.clone();
    for (sheet, part, unit) in view.sheet_symbols().filter(|(_, part, _)| parts.contains(part)) {
        missing.remove(&part);
        let name = sheets.get(&sheet).copied().unwrap_or("Schematic");
        lines.push(format!("{}   ·   {name}  {}   ·   {}", project.reference(unit), coords(unit.position), location(&part)));
    }
    for part in missing {
        let reference = preview.and_then(|p| p.component(part)).map_or_else(|| format!("component-{part}"), |p| p.reference.clone());
        lines.push(format!("{reference}   ·   Removed from schematic   ·   {}", location(&part)));
    }
    lines
}

/// Keep navigation, checkbox state, explicit assignment and clipboard export separate from plan
/// authority; report any change to checked rows.
fn draw_report(ui: &mut egui::Ui, edit: &mut Edit, action: &mut Action, trailing_actions: bool, current: bool, scope: &str) -> bool {
    let rows = &edit.report;
    let messages: Vec<_> = rows.iter().map(|row| &row.message).collect();
    let selection = form::Selection {
        excluded: &mut edit.excluded,
        editable: current && edit.phase == Phase::Review,
        revealed: edit.revealed.as_ref().filter(|_| current).map(|(index, lines)| (*index, lines.as_slice())),
    };
    let selected = form::report(ui, &messages, &mut edit.groups, trailing_actions, current, Some(selection), scope);
    if let Some(component) = selected.row.and_then(|index| rows.get(index)).and_then(|row| row.assignment) {
        *action = Action::Assign(component);
    } else if let Some(index) = selected.probe {
        *action = Action::Probe(index);
    }
    if selected.copy {
        let lines = edit.residual_summary.as_deref().into_iter().chain(rows.iter().map(|row| row.message.text.as_str()));
        ui.ctx().copy_text(lines.collect::<Vec<_>>().join("\n"));
    }
    selected.selection_changed
}

/// Display terminal membership in a captured connection group using board annotations.
fn net_label(preview: &BoardUpdateDifferences<'_>, net: &NetState) -> String {
    let name = net.display_name.clone().unwrap_or_else(|| if net.names.is_empty() { "Unresolved net".into() } else { net.names.join(", ") });
    format!("{name}: {}", terminals_label(preview, &net.terminals))
}

/// `R1.1, R2.2` for the terminals of one net.
fn terminals_label(preview: &BoardUpdateDifferences<'_>, terminals: &[TerminalKey]) -> String {
    terminals.iter().map(|terminal| format!("{}.{}", component_label(preview, terminal.component), terminal.terminal)).collect::<Vec<_>>().join(", ")
}

/// A net whose older record gets its current name, and for a single pin of unknown origin what
/// Apply records about it.
fn promotion_label(preview: &BoardUpdateDifferences<'_>, net: &NetPromotion) -> String {
    let terminals = terminals_label(preview, &net.terminals);
    let mut text = if net.from == net.to {
        format!("Net {} — {terminals}.", net.to)
    } else {
        format!("Rename net {} → {} — {terminals}.", net.from, net.to)
    };
    match net.records_origin {
        Some(NetOrigin::Schematic) => text.push_str(" The board did not record whether this pin was connected in the schematic. It is now."),
        Some(NetOrigin::PadOnly) => text.push_str(" The board did not record whether this pin was connected in the schematic. It is not now."),
        None => {}
    }
    text
}

/// Unplaced board-eligible components already accepted in the board baseline.
fn ready_to_place(project: &Project) -> Vec<String> {
    project
        .footprint_assignments()
        .into_iter()
        .filter(|assignment| assignment["placed"] == false && assignment["pending_update"] == false && assignment["pending_removal"] != true)
        .filter_map(|assignment| assignment["component"].as_str().map(str::to_owned))
        .filter(|id| component_number(id).is_some_and(|id| project.component_is_board_eligible(id)))
        .collect()
}

/// New accepted packages remain unplaced; each action enters the existing explicit placement tool.
fn draw_unplaced(ui: &mut egui::Ui, unplaced: usize, action: &mut Action, show_empty: bool) {
    if unplaced == 0 {
        if show_empty {
            ui.label("No unplaced footprints.");
        }
        return;
    }
    ui.label(if unplaced == 1 { "1 footprint ready to place".into() } else { format!("{unplaced} footprints ready to place") });
    if pcbcraft_chrome::controls::named_button(ui, true, "Place footprints", "board_update:place_footprints").clicked() {
        *action = Action::PlaceAll;
    }
}
