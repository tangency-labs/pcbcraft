//! Native picker and view-local presentation for the shared saved-project query.

use super::{Key, State, controls};
use crate::recent_projects::RecentProjects;
use pcbcraft_engine::library::sources::where_used::MAX_PROJECT_PATHS;
use pcbcraft_storage::where_used::{Outcome, Query, Report};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
};

#[derive(Clone, Debug, Default)]
pub(super) struct Scope {
    projects: Vec<String>,
    folders: Vec<String>,
    recent: bool,
    last_search: String,
}

impl Scope {
    fn snapshot_label(&self) -> String {
        let mut sources = Vec::new();
        if !self.projects.is_empty() {
            sources.push("Projects");
        }
        if self.recent {
            sources.push("Recent");
        }
        if !self.folders.is_empty() {
            sources.push("Folders");
        }
        format!("Saved files · {}", sources.join(", "))
    }
}

#[derive(Debug, Clone, Copy)]
enum Pick {
    Files,
    Roots,
    Directories,
}

/// Freeze the desktop history on click; never treat Recent as a complete inventory.
fn registered_paths(entries: &[crate::recent_projects::RecentProject]) -> Vec<String> {
    entries.iter().map(|entry| entry.path.to_string_lossy().into_owned()).collect()
}

enum Action {
    Pick(Pick),
    Search(Query),
}

#[derive(Debug)]
enum Answer {
    Picked(Pick, Vec<String>),
    Report(Arc<Report>),
}

#[derive(Debug, Default)]
struct Worker {
    answer: Mutex<Option<Result<Option<Answer>, String>>>,
    cancelled: AtomicBool,
    done: AtomicUsize,
    total: AtomicUsize,
}

/// Only one native chooser may be open at a time, even across copied library panes.
static PICKER: Mutex<()> = Mutex::new(());

/// The worker holds a weak result slot; dropping the pane or changing item cancels delivery.
#[derive(Debug)]
enum Search {
    Pending(Arc<Worker>),
    Complete(Result<Arc<Report>, String>),
}

/// Disposable UI state is never written to project files, history, settings or Recent Projects.
#[derive(Debug, Default)]
pub(super) struct SavedUses(Option<Search>);

impl Clone for SavedUses {
    /// A fork can display finished results but must not keep the original pane's worker alive.
    fn clone(&self) -> Self {
        match &self.0 {
            Some(Search::Complete(result)) => Self(Some(Search::Complete(result.clone()))),
            Some(Search::Pending(_)) | None => Self::default(),
        }
    }
}

impl SavedUses {
    #[cfg(test)]
    pub(super) fn from_report(report: Report) -> Self {
        Self(Some(Search::Complete(Ok(Arc::new(report)))))
    }

    /// A running search without its thread, and a probe that reads the progress slot as the
    /// worker does: `None` once no pane owns the search, which is how the worker sees cancellation.
    #[cfg(test)]
    pub(super) fn pending(done: usize, total: usize) -> (Self, impl Fn() -> Option<(usize, usize)>) {
        let slot = Arc::new(Worker { done: done.into(), total: total.into(), ..Worker::default() });
        let weak = Arc::downgrade(&slot);
        let progress = move || weak.upgrade().map(|slot| (slot.done.load(Ordering::Relaxed), slot.total.load(Ordering::Relaxed)));
        (Self(Some(Search::Pending(slot))), progress)
    }

    pub(super) fn scope_label<'a>(&self, scope: &'a Scope, live: bool) -> &'a str {
        if self.0.is_some() && !scope.last_search.is_empty() {
            &scope.last_search
        } else if live {
            "Current project · Live"
        } else {
            "No open project · Search in saved files"
        }
    }

    /// Detect completion without waiting for a filesystem operation or keeping the window awake.
    /// Dismissing the native chooser clears the request instead of leaving an empty result state.
    fn poll(&mut self, scope: &mut Scope, recent: &mut RecentProjects) {
        let Some(Search::Pending(slot)) = &self.0 else { return };
        let answer = slot.answer.try_lock().ok().and_then(|mut answer| answer.take());
        if let Some(answer) = answer {
            self.0 = match answer {
                Ok(Some(Answer::Report(report))) => Some(Search::Complete(Ok(report))),
                Ok(Some(Answer::Picked(kind, paths))) => {
                    if slot.cancelled.load(Ordering::Relaxed) {
                        None
                    } else {
                        match validate_picked_paths(paths) {
                            Ok(paths) => {
                                match kind {
                                    Pick::Directories => {
                                        recent.remember_search_folders(&paths);
                                        scope.folders = paths;
                                    }
                                    Pick::Files | Pick::Roots => scope.projects = paths,
                                }
                                None
                            }
                            Err(error) => Some(Search::Complete(Err(error))),
                        }
                    }
                }
                Ok(None) => None,
                Err(error) => Some(Search::Complete(Err(error))),
            };
        }
    }

    /// Pick one explicit set for this query. A dismissed native dialog starts no read; a pane
    /// that no longer owns the request drops its result and stops before the next project file.
    fn start(&mut self, ctx: &egui::Context, action: Action) {
        let slot = Arc::new(Worker::default());
        let weak = Arc::downgrade(&slot);
        let ctx = ctx.clone();
        let started = thread::Builder::new().name("pcbcraft-pick-saved-projects".into()).spawn(move || {
            let cancelled = || weak.upgrade().is_none_or(|slot| slot.cancelled.load(Ordering::Relaxed));
            let result = match action {
                Action::Pick(kind) => pick(kind, cancelled),
                Action::Search(query) => query
                    .search_with_progress(cancelled, |done, total| {
                        if let Some(slot) = weak.upgrade() {
                            slot.total.store(total, Ordering::Relaxed);
                            slot.done.store(done, Ordering::Relaxed);
                            ctx.request_repaint();
                        }
                    })
                    .map(|report| Some(Answer::Report(Arc::new(report))))
                    .map_err(|error| error.to_string()),
            };
            if let Some(slot) = weak.upgrade()
                && let Ok(mut answer) = slot.answer.lock()
            {
                *answer = Some(result);
            }
            ctx.request_repaint();
        });
        self.0 = Some(match started {
            Ok(_) => Search::Pending(slot),
            Err(error) => Search::Complete(Err(format!("Could not start project selection: {error}"))),
        });
    }
}

/// Validate an explicit picked set as a whole so an unsupported path is refused visibly
/// instead of silently disappearing and leaving a clean subset to run as Complete.
fn validate_picked_paths(paths: Vec<String>) -> Result<Vec<String>, String> {
    let mut accepted = Vec::with_capacity(paths.len());
    for path in paths {
        pcbcraft_storage::where_used::validate_path(&path)?;
        if !accepted.contains(&path) {
            accepted.push(path);
        }
    }
    Ok(accepted)
}

/// A canceled dialog has no report; no loading path runs without the person's explicit choice.
fn pick(kind: Pick, cancelled: impl Fn() -> bool) -> Result<Option<Answer>, String> {
    let paths = {
        let _picker = PICKER.try_lock().map_err(|_| "A saved-project picker is already open")?;
        if cancelled() {
            return Ok(None);
        }
        let dialog = rfd::FileDialog::new().set_title(match kind {
            Pick::Directories => "Choose folders containing projects",
            Pick::Files | Pick::Roots => "Choose saved projects",
        });
        match kind {
            Pick::Files => dialog.add_filter("PCBCraft project", &["pc", "zip", "json"]).pick_files(),
            _ => dialog.pick_folders(),
        }
    };
    let Some(paths) = paths else { return Ok(None) };
    if paths.len() > MAX_PROJECT_PATHS {
        return Err(format!("Select up to {MAX_PROJECT_PATHS} paths"));
    }
    let paths = paths
        .into_iter()
        .map(|path| path.into_os_string().into_string().map_err(|_| "Project paths must be UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(Answer::Picked(kind, paths)))
}

/// Present saved project queries independently of the open-project where-used report. Only ordinary
/// human input may open a native file chooser; external clients supply paths to MCP instead.
pub(super) fn show(ui: &mut egui::Ui, state: &mut State, key: &Key, recent: &mut RecentProjects) {
    let saved = &mut state.saved_where_used;
    let scope = &mut state.search_scope;
    saved.poll(scope, recent);
    scope.folders.retain(|path| recent.search_folders().contains(path));
    let pending = matches!(&saved.0, Some(Search::Pending(_)));
    let human = pcbcraft_chrome::automation::human_input(ui.ctx());
    ui.collapsing("Search in", |ui| {
        ui.add_enabled_ui(human && !pending, |ui| {
            for (label, kind) in
                [("Choose project files…", Pick::Files), ("Choose project roots…", Pick::Roots), ("Remember folders…", Pick::Directories)]
            {
                if controls::small_button(ui, label).clicked() && human {
                    scope.last_search.clear();
                    saved.start(ui.ctx(), Action::Pick(kind));
                }
            }
            scope.projects.retain(|path| {
                let mut selected = true;
                ui.checkbox(&mut selected, path.as_str());
                selected
            });
            ui.checkbox(&mut scope.recent, "Recent (up to 12)");
            for path in recent.search_folders() {
                let mut selected = scope.folders.contains(path);
                if ui.checkbox(&mut selected, path.as_str()).changed() {
                    if selected {
                        scope.folders.push(path.clone());
                    } else {
                        scope.folders.retain(|old| old != path);
                    }
                }
            }
            if !recent.search_folders().is_empty() && controls::small_button(ui, "Forget folders").clicked() && human {
                recent.forget_search_folders();
                scope.folders.clear();
            }
            let selected = !scope.projects.is_empty() || !scope.folders.is_empty() || (scope.recent && !recent.entries().is_empty());
            if controls::enabled_button(ui, selected, "Search saved projects").clicked() && human {
                scope.last_search = scope.snapshot_label();
                let paths = if scope.recent { registered_paths(recent.entries()) } else { vec![] };
                match Query::desktop(key.clone(), scope.projects.clone(), paths, scope.folders.clone()) {
                    Ok(query) => saved.start(ui.ctx(), Action::Search(query.with_all_revisions(state.all_revisions))),
                    Err(error) => saved.0 = Some(Search::Complete(Err(error.to_string()))),
                }
            }
        });
    });
    if matches!(saved.0, Some(Search::Complete(_))) && controls::small_button(ui, "Clear saved-project results").clicked() {
        saved.0 = None;
        return;
    }
    match &saved.0 {
        Some(Search::Pending(slot)) => {
            let done = slot.done.load(Ordering::Relaxed);
            let total = slot.total.load(Ordering::Relaxed);
            if total == 0 {
                ui.label("Selecting saved projects…");
            } else {
                ui.label(format!("Processed {done} of {total} inputs"));
            }
            if slot.cancelled.load(Ordering::Relaxed) {
                ui.label("Cancelling…");
            } else if controls::small_button(ui, "Cancel saved-project search").clicked() {
                slot.cancelled.store(true, Ordering::Relaxed);
            }
        }
        Some(Search::Complete(Err(error))) => {
            ui.label(crate::shell::error(error.as_str()));
        }
        Some(Search::Complete(Ok(report))) => show_report(ui, report, &state.uses_filter),
        None => {}
    }
}

/// Keep singular and plural counts grammatical in the saved-project header.
fn project_heading(name: &str, instance_count: usize) -> String {
    let unit = if instance_count == 1 { "instance" } else { "instances" };
    format!("{name} · {instance_count} {unit}")
}

/// Keep one visible summary for every input, including empty and unreadable projects. Expand
/// the searched project to see exact references and board names, as in the open-project query.
fn show_report(ui: &mut egui::Ui, report: &Report, filter: &str) {
    let filter = filter.trim().to_lowercase();
    let (mut read, mut affected, mut board_count, mut unavailable) = (0, 0, 0, 0);
    for input in &report.inputs {
        match &input.outcome {
            Outcome::Searched { boards, instance_count, .. } => {
                read += 1;
                affected += usize::from(*instance_count != 0);
                board_count += boards.iter().filter(|board| board.id.is_some()).count();
            }
            Outcome::Skipped { .. } | Outcome::Unreadable { .. } => unavailable += 1,
            Outcome::Directory { .. } | Outcome::Duplicate { .. } => {}
        }
    }
    ui.label(format!("Saved files · {read} read · {unavailable} unavailable or skipped"));
    ui.label(format!("{affected} affected projects · {board_count} boards"));
    if report.cancelled {
        ui.label("Cancelled · partial results");
    } else if report.incomplete {
        ui.label("Incomplete · partial results");
    } else {
        ui.label("Complete");
    }
    if !filter.is_empty() {
        ui.label("Filtered view · counts are scan totals");
    }
    ui.label(format!("Instances in saved projects: {}", report.instance_count));
    for (index, input) in report.inputs.iter().enumerate() {
        let mut needle = filter.as_str();
        if let Outcome::Searched { name, instances, .. } = &input.outcome {
            if needle.is_empty() || name.to_lowercase().contains(needle) || input.path.to_lowercase().contains(needle) {
                needle = "";
            } else if !instances.iter().any(|row| matches_row(row, needle)) {
                continue;
            }
        }
        ui.push_id((index, &input.path), |ui| match &input.outcome {
            Outcome::Searched { name, instance_count, instances, boards, .. } => {
                let mut heading = project_heading(name, *instance_count);
                if let [board] = boards.as_slice() {
                    heading = format!("{name} · {}", board_heading(board));
                }
                if instances.is_empty() {
                    ui.add(egui::Label::new(&heading).truncate()).on_hover_text(heading);
                    return;
                }
                let id = ui.make_persistent_id("saved_uses_project");
                let mut header = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
                let response = ui
                    .horizontal(|ui| {
                        let toggle = header.show_toggle_button(ui, egui::collapsing_header::paint_default_icon);
                        let label = ui
                            .add(egui::Label::new(&heading).selectable(false).truncate().show_tooltip_when_elided(false).sense(egui::Sense::click()))
                            .on_hover_text(&heading);
                        if label.clicked() {
                            header.toggle(ui);
                        }
                        toggle.union(label)
                    })
                    .inner;
                header.show_body_indented(&response, ui, |ui| {
                    for board in boards {
                        if !board.revisions.iter().flat_map(|revision| &revision.indices).any(|&i| matches_row(&instances[i], needle)) {
                            continue;
                        }
                        let contents = |ui: &mut egui::Ui| show_board(ui, board, instances, needle);
                        if boards.len() == 1 {
                            contents(ui);
                        } else {
                            egui::CollapsingHeader::new(board_heading(board)).id_salt(&board.id).show(ui, contents);
                        }
                    }
                });
            }
            Outcome::Directory { candidates } => {
                ui.label(format!("Folder · {candidates} candidates"));
            }
            Outcome::Skipped { reason } => {
                ui.label(format!("Skipped: {reason}"));
            }
            Outcome::Unreadable { reason } => {
                ui.label("Unreadable");
                ui.label(crate::shell::error(reason.as_str()));
            }
            Outcome::Duplicate { searched_input } => {
                ui.label(format!("Already searched as selection {}", searched_input + 1));
            }
        });
        ui.add(egui::Label::new(&input.path).truncate()).on_hover_text(&input.path);
    }
}

fn matches_row(row: &pcbcraft_engine::library::sources::where_used::Instance, needle: &str) -> bool {
    needle.is_empty()
        || row.reference.as_deref().unwrap_or(&row.part_instance).to_lowercase().contains(needle)
        || row.board.as_ref().is_some_and(|board| board.name.to_lowercase().contains(needle))
}

fn board_heading(board: &pcbcraft_storage::where_used::BoardGroup) -> String {
    let mut name = board.name.clone();
    if let [revision] = board.revisions.as_slice() {
        name.push_str(&format!(" · r{}", revision.revision));
    }
    project_heading(&name, board.instance_count)
}

fn show_board(
    ui: &mut egui::Ui,
    board: &pcbcraft_storage::where_used::BoardGroup,
    instances: &[pcbcraft_engine::library::sources::where_used::Instance],
    needle: &str,
) {
    for revision in &board.revisions {
        let indices: Vec<_> = revision.indices.iter().copied().filter(|&i| matches_row(&instances[i], needle)).collect();
        if indices.is_empty() {
            continue;
        }
        let contents = |ui: &mut egui::Ui| {
            let height = ui.text_style_height(&egui::TextStyle::Body);
            egui::ScrollArea::vertical().id_salt("saved_uses_instances").max_height(144.).show_rows(ui, height, indices.len(), |ui, range| {
                for &index in &indices[range] {
                    let label = super::project::use_label(&instances[index]);
                    ui.add(egui::Label::new(&label).truncate()).on_hover_text(label);
                }
            });
        };
        if board.revisions.len() == 1 {
            contents(ui);
        } else {
            ui.collapsing(project_heading(&format!("Revision {}", revision.revision), revision.instance_count), contents);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::library::sources::{Kind, where_used::Instance};
    use pcbcraft_storage::where_used::Input;

    fn sample_key() -> Key {
        Key { kind: Kind::Footprint, library: "basic-components".into(), id: "resistor-0402".into(), revision: 4 }
    }

    fn sample_instance(reference: &str) -> Instance {
        Instance {
            definition_revision: 4,
            part_instance: format!("part-{reference}"),
            reference: Some(reference.into()),
            part: None,
            assigned: false,
            assignment_excluded: false,
            board: None,
        }
    }

    fn harness(saved: SavedUses, width: f32) -> Harness<'static, State> {
        let state = State { saved_where_used: saved, ..State::default() };
        let key = sample_key();
        let mut recent = RecentProjects::default();
        let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(width, 600.)).build_ui_state(
            move |ui, state: &mut State| {
                show(ui, state, &key, &mut recent);
            },
            state,
        );
        h.run();
        h
    }

    /// Snapshot the whole workspace history, not just the explicit picker's first eight paths.
    #[test]
    fn registered_selection_preserves_every_recent_project_in_order() {
        let mut recent = crate::recent_projects::RecentProjects::default();
        let dir = tempfile::tempdir().unwrap();
        for index in 0..pcbcraft_storage::where_used::MAX_REGISTERED_PROJECTS {
            recent.remember("Saved", dir.path().join(format!("{index}.pc")));
        }
        let paths = registered_paths(recent.entries());
        assert_eq!(paths.len(), pcbcraft_storage::where_used::MAX_REGISTERED_PROJECTS);
        assert!(paths.len() > MAX_PROJECT_PATHS);
        for (path, entry) in paths.iter().zip(recent.entries()) {
            assert_eq!(std::path::Path::new(path), entry.path);
        }
    }

    /// Restore remembered folders separately from Recent and require an explicit new selection.
    #[test]
    fn saved_uses_remembers_directories_without_registering_or_auto_selecting_them() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec![dir.path().to_str().unwrap().to_owned()];
        let slot = Arc::new(Worker { answer: Mutex::new(Some(Ok(Some(Answer::Picked(Pick::Directories, paths.clone()))))), ..Default::default() });
        let mut owner = SavedUses(Some(Search::Pending(slot)));
        let mut recent = RecentProjects::default();
        let mut scope = Scope::default();
        owner.poll(&mut scope, &mut recent);
        assert_eq!(scope.folders, paths);
        assert!(recent.take_changed());
        let mut restored = RecentProjects::default();
        restored.restore_search_folders(&serde_json::to_string(recent.search_folders()).unwrap());
        assert_eq!(restored.search_folders(), paths);
        assert!(restored.entries().is_empty());
        assert!(Scope::default().folders.is_empty());
        restored.forget_search_folders();
        assert!(restored.search_folders().is_empty());
    }

    /// A mixed valid/unsupported folder or file pick is refused visibly as a whole instead of
    /// silently dropping the unsupported path and leaving a clean subset to run as Complete.
    #[test]
    fn saved_uses_rejects_mixed_valid_and_unsupported_picks_visibly() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing").to_str().unwrap().to_owned();
        let valid = dir.path().join("valid").to_str().unwrap().to_owned();
        let with_tab = format!("{}/bad\tfolder", dir.path().to_str().unwrap());

        for kind in [Pick::Directories, Pick::Files, Pick::Roots] {
            let mut recent = RecentProjects::default();
            recent.remember_search_folders(std::slice::from_ref(&existing));
            let mut state = State::default();
            state.search_scope.folders = vec![existing.clone()];
            state.search_scope.projects = vec![existing.clone()];
            let slot = Arc::new(Worker {
                answer: Mutex::new(Some(Ok(Some(Answer::Picked(kind, vec![valid.clone(), with_tab.clone()]))))),
                ..Default::default()
            });
            state.saved_where_used = SavedUses(Some(Search::Pending(slot)));

            let key = sample_key();
            let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(320., 600.)).build_ui_state(
                move |ui, (state, recent): &mut (State, RecentProjects)| {
                    show(ui, state, &key, recent);
                },
                (state, recent),
            );
            h.run();
            assert!(
                matches!(&h.state().0.saved_where_used.0, Some(Search::Complete(Err(msg))) if msg.contains("control characters")),
                "{:?}",
                h.state().0.saved_where_used.0
            );
            h.get_by_label("Clear saved-project results");
            // Neither the valid half nor the invalid path replaced the existing selection.
            assert_eq!(h.state().0.search_scope.folders, vec![existing.clone()]);
            assert_eq!(h.state().0.search_scope.projects, vec![existing.clone()]);
            assert_eq!(h.state().1.search_folders(), std::slice::from_ref(&existing));
            assert!(!h.state().0.search_scope.folders.contains(&valid));
        }
    }

    /// A fork stays idle and cannot prevent cancellation when the owning pane closes.
    #[test]
    fn fork_does_not_retain_pending_saved_search() {
        let slot = Arc::new(Worker::default());
        let worker = Arc::downgrade(&slot);
        let owner = SavedUses(Some(Search::Pending(slot)));
        let fork = owner.clone();
        assert_eq!(worker.strong_count(), 1);
        drop(owner);
        assert_eq!(worker.strong_count(), 0);
        assert!(fork.0.is_none());
    }

    /// Dismissing the native chooser clears pending state so no empty Clear button remains.
    #[test]
    fn saved_uses_dismissed_picker_clears_state_and_hides_clear_button() {
        let slot = Arc::new(Worker { answer: Mutex::new(Some(Ok(None))), ..Default::default() });
        let h = harness(SavedUses(Some(Search::Pending(slot))), 260.);
        assert!(h.state().saved_where_used.0.is_none());
        assert!(h.query_by_label("Clear saved-project results").is_none());
        assert!(h.query_by_label("Cancel saved-project search").is_none());
    }

    /// Worker errors render the message with a Clear action that resets to the idle state.
    #[test]
    fn saved_uses_error_shows_message_and_clear_resets_state() {
        let slot = Arc::new(Worker { answer: Mutex::new(Some(Err("A saved-project picker is already open".into()))), ..Default::default() });
        let mut h = harness(SavedUses(Some(Search::Pending(slot))), 260.);
        h.get_by_label("A saved-project picker is already open");
        h.get_by_label("Clear saved-project results").click();
        h.run();
        assert!(h.state().saved_where_used.0.is_none());
        assert!(h.query_by_label("A saved-project picker is already open").is_none());
        assert!(h.query_by_label("Clear saved-project results").is_none());
    }

    /// Saved-project reports use grammatical counts, stay within narrow preview columns,
    /// expand to show instances, and render unreadable and duplicate rows cleanly.
    #[test]
    fn saved_uses_filter_keeps_scan_totals_failures_and_open_branches() {
        use pcbcraft_engine::library::sources::where_used::BoardUse;
        let mut inputs: Vec<_> = (0..120)
            .map(|i| {
                let mut row = sample_instance(&format!("U{i}"));
                row.board =
                    Some(BoardUse { id: uuid::Uuid::nil(), name: format!("Board {i}"), footprint: Some(format!("fp{i}")), pending_removal: false });
                let instances = vec![row];
                Input {
                    path: format!("/saved/{i}.pc"),
                    outcome: Outcome::Searched {
                        project: i.to_string(),
                        name: format!("Controller {i}"),
                        instance_count: 1,
                        boards: pcbcraft_storage::where_used::group_instances(&instances),
                        instances,
                    },
                }
            })
            .collect();
        inputs.insert(0, Input { path: "/missing.pc".into(), outcome: Outcome::Unreadable { reason: "Missing project".into() } });
        let report = Arc::new(Report { item: sample_key(), all_revisions: true, incomplete: true, cancelled: false, instance_count: 120, inputs });
        let mut h = harness(SavedUses(Some(Search::Complete(Ok(report.clone())))), 480.);
        let heading = "Controller 0 · Board 0 · r4 · 1 instance";
        h.get_by_label(heading).click();
        h.run();
        h.get_by_label("U0 · Board 0");
        for filter in ["controller 119", "BOARD 119", "u119", "no matches", ""] {
            h.state_mut().uses_filter = filter.into();
            h.run();
            h.get_by_label("120 affected projects · 120 boards");
            h.get_by_label("Instances in saved projects: 120");
            h.get_by_label("Incomplete · partial results");
            h.get_by_label("Missing project");
            if !filter.is_empty() {
                assert!(h.query_by_label(heading).is_none());
                assert_eq!(h.query_by_label("Controller 119 · Board 119 · r4 · 1 instance").is_some(), filter != "no matches");
            }
            assert!(matches!(&h.state().saved_where_used.0, Some(Search::Complete(Ok(active))) if Arc::ptr_eq(active, &report)));
        }
        h.get_by_label("U0 · Board 0");
    }

    #[test]
    fn saved_uses_report_renders_singular_plural_unreadable_duplicate_and_truncates_narrow_header() {
        let long_name = "Very Long Synthetic Saved Project Name For Narrow Library Preview";
        let report = Arc::new(Report {
            item: sample_key(),
            all_revisions: true,
            incomplete: true,
            cancelled: false,
            instance_count: 3,
            inputs: vec![
                Input {
                    path: "/synthetic/long-project.pc".into(),
                    outcome: Outcome::Searched {
                        project: "00000000-0000-0000-0000-000000000001".into(),
                        name: long_name.into(),
                        instance_count: 1,
                        boards: pcbcraft_storage::where_used::group_instances(&[sample_instance("R1")]),
                        instances: vec![sample_instance("R1")],
                    },
                },
                Input {
                    path: "/synthetic/alpha.pc".into(),
                    outcome: Outcome::Searched {
                        project: "00000000-0000-0000-0000-000000000002".into(),
                        name: "Alpha".into(),
                        instance_count: 2,
                        boards: pcbcraft_storage::where_used::group_instances(&[sample_instance("R2"), sample_instance("R3")]),
                        instances: vec![sample_instance("R2"), sample_instance("R3")],
                    },
                },
                Input { path: "/synthetic/broken.pc".into(), outcome: Outcome::Unreadable { reason: "Project is not readable".into() } },
                Input { path: "/synthetic/duplicate.pc".into(), outcome: Outcome::Duplicate { searched_input: 0 } },
            ],
        });
        let width = 220.;
        let mut h = harness(SavedUses(Some(Search::Complete(Ok(report)))), width);
        h.get_by_label("Instances in saved projects: 3");
        let singular = format!("{long_name} · Schematic only · r4 · 1 instance");
        assert!(h.query_by_label(&format!("{long_name} · 1 instances")).is_none());
        let heading = h.get_by_label(&singular);
        assert!(heading.rect().right() <= width, "heading overflowed narrow preview: {:?}", heading.rect());
        h.get_by_label("Alpha · Schematic only · r4 · 2 instances");
        h.get_by_label("Project is not readable");
        h.get_by_label("Already searched as selection 1");
        h.get_by_label("/synthetic/long-project.pc");
        assert!(h.query_by_label("R1 · Schematic only").is_none());

        h.get_by_label(&singular).click();
        h.run();
        h.get_by_label("R1 · Schematic only");

        h.get_by_label("Clear saved-project results").click();
        h.run();
        assert!(h.state().saved_where_used.0.is_none());
        assert!(h.query_by_label("Instances in saved projects: 3").is_none());
    }
}
