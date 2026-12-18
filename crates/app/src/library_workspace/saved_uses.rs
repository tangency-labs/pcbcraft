//! Native picker and view-local presentation for the shared saved-project query.

use super::{Key, State, controls, menu};
use pcbcraft_engine::library::sources::where_used::MAX_PROJECT_PATHS;
use pcbcraft_storage::where_used::{Outcome, Query, Report};
use std::{
    sync::{Arc, Mutex},
    thread,
};

enum Selection {
    Registered(Vec<String>),
    Pick { folders: bool },
}

/// Freeze the whole workspace list on click; never enumerate the user's directories.
fn registered_paths(entries: &[crate::recent_projects::RecentProject]) -> Vec<String> {
    entries.iter().map(|entry| entry.path.to_string_lossy().into_owned()).collect()
}

impl Selection {
    /// Both modes run on a worker without opening a project in the editor.
    fn search(self, key: Key, cancelled: impl Fn() -> bool) -> Result<Option<Report>, String> {
        match self {
            Self::Registered(paths) => {
                Query::registered(key, paths).and_then(|query| query.search(cancelled)).map(Some).map_err(|error| error.to_string())
            }
            Self::Pick { folders } => pick_and_search(key, folders, cancelled),
        }
    }
}

type WorkerOutcome = Result<Option<Arc<Report>>, String>;
type Answer = Option<WorkerOutcome>;

/// Only one native chooser may be open at a time, even across copied library panes.
static PICKER: Mutex<()> = Mutex::new(());

/// The worker holds a weak result slot; dropping the pane or changing item cancels delivery.
#[derive(Debug)]
enum Search {
    Pending(Arc<Mutex<Answer>>),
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
    /// Detect completion without waiting for a filesystem operation or keeping the window awake.
    /// Dismissing the native chooser clears the request instead of leaving an empty result state.
    fn poll(&mut self) {
        let Some(Search::Pending(slot)) = &self.0 else { return };
        let answer = slot.try_lock().ok().and_then(|answer| answer.clone());
        if let Some(answer) = answer {
            self.0 = match answer {
                Ok(Some(report)) => Some(Search::Complete(Ok(report))),
                Ok(None) => None,
                Err(error) => Some(Search::Complete(Err(error))),
            };
        }
    }

    /// Pick one explicit set for this query. A dismissed native dialog starts no read; a pane
    /// that no longer owns the request drops its result and stops before the next project file.
    fn start(&mut self, ctx: &egui::Context, key: Key, selection: Selection) {
        let slot = Arc::new(Mutex::new(None));
        let weak = Arc::downgrade(&slot);
        let ctx = ctx.clone();
        let started = thread::Builder::new().name("pcbcraft-pick-saved-projects".into()).spawn(move || {
            let result = selection.search(key, || weak.strong_count() == 0).map(|report| report.map(Arc::new));
            if let Some(slot) = weak.upgrade()
                && let Ok(mut answer) = slot.lock()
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

/// A canceled dialog has no report; no loading path runs without the person's explicit choice.
fn pick_and_search(key: Key, folders: bool, cancelled: impl Fn() -> bool) -> Result<Option<Report>, String> {
    let paths = {
        let _picker = PICKER.try_lock().map_err(|_| "A saved-project picker is already open")?;
        if cancelled() {
            return Ok(None);
        }
        let dialog = rfd::FileDialog::new().set_title(format!("Select up to {MAX_PROJECT_PATHS} saved projects"));
        if folders { dialog.pick_folders() } else { dialog.add_filter("PCBCraft project", &["pc", "zip", "json"]).pick_files() }
    };
    let Some(paths) = paths else { return Ok(None) };
    let paths = paths
        .into_iter()
        .map(|path| path.into_os_string().into_string().map_err(|_| "Project paths must be UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    Query::new(key, paths).and_then(|query| query.search(cancelled)).map(Some).map_err(|error| error.to_string())
}

/// Present saved project queries independently of the open-project where-used report. Only ordinary
/// human input may open a native file chooser; external clients supply paths to MCP instead.
pub(super) fn show(ui: &mut egui::Ui, state: &mut State, key: &Key, recent: &[crate::recent_projects::RecentProject]) {
    let saved = &mut state.saved_where_used;
    saved.poll();
    let pending = matches!(&saved.0, Some(Search::Pending(_)));
    let human = pcbcraft_chrome::automation::human_input(ui.ctx());
    let response = controls::enabled_button(ui, human && !pending, "Where used in saved projects…");
    egui::Popup::menu(&response).frame(menu::frame()).show(|ui| {
        if menu::MenuItem::new("Count uses in all Recent Projects").enabled(!recent.is_empty() && !pending && human).show(ui)
            && pcbcraft_chrome::automation::human_input(ui.ctx())
        {
            saved.start(ui.ctx(), key.clone(), Selection::Registered(registered_paths(recent)));
        }
        for (label, folders) in [("Choose project files…", false), ("Choose project folders…", true)] {
            if menu::MenuItem::new(label).enabled(!pending && human).show(ui) && pcbcraft_chrome::automation::human_input(ui.ctx()) {
                saved.start(ui.ctx(), key.clone(), Selection::Pick { folders });
            }
        }
    });
    if saved.0.is_some() && controls::small_button(ui, if pending { "Cancel saved-project search" } else { "Clear saved-project results" }).clicked()
    {
        saved.0 = None;
        return;
    }
    match &saved.0 {
        Some(Search::Pending(_)) => {
            ui.label("Selecting or reading saved projects…");
        }
        Some(Search::Complete(Err(error))) => {
            ui.label(crate::shell::error(error.as_str()));
        }
        Some(Search::Complete(Ok(report))) => show_report(ui, report),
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
fn show_report(ui: &mut egui::Ui, report: &Report) {
    ui.label(format!("Instances in saved projects: {}", report.instance_count));
    for (index, input) in report.inputs.iter().enumerate() {
        ui.push_id(index, |ui| match &input.outcome {
            Outcome::Searched { name, instance_count, instances, .. } => {
                let heading = project_heading(name, *instance_count);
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
                    let height = ui.text_style_height(&egui::TextStyle::Body);
                    egui::ScrollArea::vertical().id_salt("saved_uses_instances").max_height(144.).show_rows(
                        ui,
                        height,
                        instances.len(),
                        |ui, range| {
                            for row in &instances[range] {
                                let label = super::project::use_label(row);
                                ui.add(egui::Label::new(&label).truncate()).on_hover_text(label);
                            }
                        },
                    );
                });
            }
            Outcome::Unreadable { reason } => {
                ui.label(crate::shell::error(reason.as_str()));
            }
            Outcome::Duplicate { searched_input } => {
                ui.label(format!("Already searched as selection {}", searched_input + 1));
            }
        });
        ui.add(egui::Label::new(&input.path).truncate()).on_hover_text(&input.path);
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
        let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(width, 600.)).build_ui_state(
            move |ui, state: &mut State| {
                show(ui, state, &key, &[]);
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

    /// A fork stays idle and cannot prevent cancellation when the owning pane closes.
    #[test]
    fn fork_does_not_retain_pending_saved_search() {
        let slot = Arc::new(Mutex::new(None));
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
        let slot = Arc::new(Mutex::new(Some(Ok(None))));
        let h = harness(SavedUses(Some(Search::Pending(slot))), 260.);
        assert!(h.state().saved_where_used.0.is_none());
        assert!(h.query_by_label("Clear saved-project results").is_none());
        assert!(h.query_by_label("Cancel saved-project search").is_none());
    }

    /// Worker errors render the message with a Clear action that resets to the idle state.
    #[test]
    fn saved_uses_error_shows_message_and_clear_resets_state() {
        let slot = Arc::new(Mutex::new(Some(Err("A saved-project picker is already open".into()))));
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
    fn saved_uses_report_renders_singular_plural_unreadable_duplicate_and_truncates_narrow_header() {
        let long_name = "Very Long Synthetic Saved Project Name For Narrow Library Preview";
        let report = Arc::new(Report {
            item: sample_key(),
            instance_count: 3,
            inputs: vec![
                Input {
                    path: "/synthetic/long-project.pc".into(),
                    outcome: Outcome::Searched {
                        project: "00000000-0000-0000-0000-000000000001".into(),
                        name: long_name.into(),
                        instance_count: 1,
                        instances: vec![sample_instance("R1")],
                    },
                },
                Input {
                    path: "/synthetic/alpha.pc".into(),
                    outcome: Outcome::Searched {
                        project: "00000000-0000-0000-0000-000000000002".into(),
                        name: "Alpha".into(),
                        instance_count: 2,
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
        let singular = format!("{long_name} · 1 instance");
        assert!(h.query_by_label(&format!("{long_name} · 1 instances")).is_none());
        let heading = h.get_by_label(&singular);
        assert!(heading.rect().right() <= width, "heading overflowed narrow preview: {:?}", heading.rect());
        h.get_by_label("Alpha · 2 instances");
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
