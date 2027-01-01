//! The fabrication check window from Analyze > Reports in PCB Layout. It compares the board with
//! fabrication profiles opened from files, lists one result per limit and jumps to the places
//! that go past one. The check is the engine's `pcb.check_capability`; nothing is edited.
mod file;

use crate::{Dialog, PcbApp, editor_view::ViewId};
use pcbcraft_chrome::{
    Tokens, controls,
    library_workspace::{self as tables, ItemAction, TableEntry},
    properties, shell,
    units::{self, Unit},
    workspace::{RibbonTool, ToolIcon},
};
use pcbcraft_engine::{
    Project,
    board::{
        drc::capability::{CHECK_CAPABILITY, CapabilityReport, Finding, Limit, Row, Verdict, Wanted},
        fabrication_profile::FabricationProfile,
        view::BoardTarget,
    },
};
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};

/// The tool's description, which is also its accessible name.
pub(super) const DESCRIPTION: &str = "Check the board against a fabricator's limits";
/// Most profiles open at once.
const MAX_PROFILES: usize = 8;
/// Most places the window lists; the table draws every row it is given.
const MAX_ROWS: usize = 200;

/// Where one profile's check stands.
#[derive(Debug)]
enum Check {
    /// Not finished; its worker may have started.
    Waiting,
    Done(Box<CapabilityReport>),
    Failed(String),
}

#[derive(Debug)]
struct Opened {
    profile: Arc<FabricationProfile>,
    check: Check,
}

/// The one check on its worker. The app keeps it until the worker ends, also when its profile or
/// the window is closed, so that a second check never runs beside it.
#[derive(Debug)]
pub(super) struct Run {
    /// The window opening that started it.
    opening: Arc<()>,
    profile: Arc<FabricationProfile>,
    receive: Receiver<CapabilityReport>,
}

/// The open window. It is modal, so the project cannot change under its results.
#[derive(Debug)]
pub(super) struct Edit {
    /// The board view the window opened from. It draws in that view's window, and places are
    /// shown in that view.
    pub(super) view: ViewId,
    board: BoardTarget,
    project: Arc<Project>,
    /// Tells this opening from others: pours can change in between without a new project.
    opening: Arc<()>,
    profiles: Vec<Opened>,
    shown: usize,
    /// The limit whose places are listed; all of them without one.
    limit: Option<Limit>,
    picker: Option<Receiver<file::Picked>>,
    error: Option<String>,
}

impl Edit {
    /// Show `profile` and check it, in place of an open one with the same identity.
    fn add(&mut self, profile: Arc<FabricationProfile>) {
        let opened = Opened { profile, check: Check::Waiting };
        let same = self.profiles.iter().position(|other| other.profile.id == opened.profile.id);
        if let Some(index) = same {
            self.profiles[index] = opened;
            self.shown = index;
        } else if self.profiles.len() >= MAX_PROFILES {
            self.error = Some(format!("Up to {MAX_PROFILES} profiles can be open. Close one first."));
            return;
        } else {
            self.profiles.push(opened);
            self.shown = self.profiles.len() - 1;
        }
        self.limit = None;
    }

    /// Adopt finished work without waiting, and start the next check once the worker in `run` has
    /// ended. A result for a closed profile or an earlier opening is dropped.
    fn poll(&mut self, ctx: &egui::Context, run: &mut Option<Run>) {
        if let Some(receive) = &self.picker {
            match receive.try_recv() {
                Ok(picked) => {
                    self.picker = None;
                    match picked {
                        Ok(Some(profile)) => self.add(Arc::new(*profile)),
                        Ok(None) => {}
                        Err(error) => self.error = Some(error),
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.picker = None;
                    self.error = Some("Opening the profile stopped before it finished.".into());
                }
            }
        }
        if let Some(current) = run {
            let check = match current.receive.try_recv() {
                Ok(report) => Check::Done(Box::new(report)),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Check::Failed("The check stopped before it finished.".into()),
            };
            if Arc::ptr_eq(&current.opening, &self.opening)
                && let Some(opened) = self.profiles.iter_mut().find(|opened| Arc::ptr_eq(&opened.profile, &current.profile))
            {
                opened.check = check;
            }
            *run = None;
        }
        if let Some(opened) = self.profiles.iter_mut().find(|opened| matches!(opened.check, Check::Waiting)) {
            match start(ctx, &self.opening, (&self.project, self.board), &opened.profile) {
                Ok(started) => *run = Some(started),
                Err(error) => opened.check = Check::Failed(error),
            }
        }
    }
}

/// Check the captured project on a worker, which keeps its own hold on it and never blocks a
/// closed window. The browser has no threads and checks at once.
fn start(
    ctx: &egui::Context,
    opening: &Arc<()>,
    (project, board): (&Arc<Project>, BoardTarget),
    profile: &Arc<FabricationProfile>,
) -> Result<Run, String> {
    let (send, receive) = mpsc::sync_channel(1);
    let started = Run { opening: opening.clone(), profile: profile.clone(), receive };
    let (ctx, project, profile) = (ctx.clone(), project.clone(), profile.clone());
    let run = move || {
        if let Some(view) = project.board_view(board) {
            let _ = send.send(view.check_capability(&profile));
        }
        drop((send, project));
        ctx.request_repaint();
    };
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::Builder::new().name("fabrication-profile-check".into()).spawn(run).map_err(|error| format!("The check could not start: {error}"))?;
    #[cfg(target_arch = "wasm32")]
    run();
    Ok(started)
}

/// A count of places in words.
fn places(count: usize) -> String {
    if count == 1 { "1 place".into() } else { format!("{count} places") }
}

/// One profile's outcome in a few words, for the profile choice.
fn outcome(check: &Check) -> String {
    match check {
        Check::Waiting => "checking".into(),
        Check::Failed(_) => "not checked".into(),
        Check::Done(report) => match report.passed {
            Some(true) => "fits".into(),
            Some(false) => format!("{} outside its limits", places(report.total)),
            None => "not fully checked".into(),
        },
    }
}

/// What the profile states, with lengths in `unit`.
fn allowed(value: Option<&Wanted>, unit: Unit) -> String {
    match value {
        Some(Wanted::Length(nm)) => units::label(*nm, unit),
        Some(Wanted::Ratio(ratio)) => format!("{ratio}:1"),
        Some(Wanted::Supported(true)) => "Yes".into(),
        Some(Wanted::Supported(false)) => "No".into(),
        Some(Wanted::Count(count)) => count.to_string(),
        None => "–".into(),
    }
}

/// One limit's result column.
fn result(verdict: &Verdict) -> String {
    match verdict {
        Verdict::Passed => "Passed".into(),
        Verdict::Failed { count } => places(*count),
        Verdict::Incomplete { count: 0, .. } => "Incomplete".into(),
        Verdict::Incomplete { count, .. } => format!("{}, incomplete", places(*count)),
        Verdict::NotChecked => "Not checked".into(),
    }
}

/// The report's rows with the limits the profile states first.
fn ordered(report: &CapabilityReport) -> Vec<&Row> {
    let (stated, left_out): (Vec<_>, Vec<_>) = report.rows.iter().partition(|row| row.value.is_some());
    stated.into_iter().chain(left_out).collect()
}

/// What the list leaves out when the report counts more places than the list has rows.
fn left_out(total: usize, listed: usize) -> Option<String> {
    match listed {
        0 if total > 0 => Some(format!("{} not listed: the report's list is full of places past other limits.", places(total))),
        _ if total > listed => Some(format!("The first {listed} of {total} places are listed.")),
        _ => None,
    }
}

/// A table row with these cells.
fn entry(cells: Vec<String>, selected: bool) -> TableEntry {
    TableEntry { key: cells.join(": "), cells, selected, branch: None, nested: false }
}

/// What the user asked of a drawn report.
#[derive(Default)]
struct Asked {
    limit: Option<Option<Limit>>,
    show: Option<usize>,
}

/// Draw one report: the results per limit, why a chosen one is incomplete, and the places.
fn report(ui: &mut egui::Ui, report: &CapabilityReport, limit: Option<Limit>, height: f32, unit: Unit) -> Asked {
    let mut asked = Asked::default();
    let half = egui::vec2(ui.available_width(), height / 2.);
    let rows = ordered(report);
    let entries: Vec<_> = rows
        .iter()
        .map(|row| entry(vec![row.limit.label().into(), allowed(row.value.as_ref(), unit), result(&row.verdict)], limit == Some(row.limit)))
        .collect();
    let handles: Vec<_> = (0..rows.len()).map(|index| format!("dialog:fabrication_check:limit:{index}")).collect();
    ui.allocate_ui_with_layout(half, egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.push_id("limits", |ui| {
            tables::table_with_reveal(ui, &["Limit", "Allowed", "Result"], &entries, false, &handles, |action| {
                if let ItemAction::Select(index) = action
                    && let Some(row) = rows.get(index)
                {
                    asked.limit = Some(Some(row.limit).filter(|picked| limit != Some(*picked)));
                }
            });
        });
    });
    if let Some(Verdict::Incomplete { reason, .. }) = rows.iter().find(|row| Some(row.limit) == limit).map(|row| &row.verdict) {
        ui.label(reason);
    }
    let found: Vec<_> = report.findings.iter().enumerate().filter(|(_, finding)| limit.is_none_or(|limit| finding.limit == limit)).collect();
    let total: usize = match limit {
        None => report.total,
        Some(limit) => report
            .rows
            .iter()
            .filter(|row| row.limit == limit)
            .map(|row| match row.verdict {
                Verdict::Failed { count } | Verdict::Incomplete { count, .. } => count,
                _ => 0,
            })
            .sum(),
    };
    if found.is_empty() {
        if let Some(note) = left_out(total, 0) {
            ui.label(note);
        }
        return asked;
    }
    let position = |finding: &Finding| {
        finding.at.map_or_else(|| "Whole board".into(), |at| format!("{}, {}", units::label(at.x_nm, unit), units::label(at.y_nm, unit)))
    };
    let listed: Vec<_> = found.iter().take(MAX_ROWS).map(|(_, finding)| entry(vec![finding.message.clone(), position(finding)], false)).collect();
    let handles: Vec<_> = (0..listed.len()).map(|index| format!("dialog:fabrication_check:place:{index}")).collect();
    ui.allocate_ui_with_layout(half, egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.push_id("places", |ui| {
            tables::table_with_reveal(ui, &["Found", "Position"], &listed, false, &handles, |action| {
                if let ItemAction::Select(index) = action {
                    asked.show = found.get(index).map(|(index, _)| *index);
                }
            });
        });
    });
    if let Some(note) = left_out(total, listed.len()) {
        ui.label(note);
    }
    asked
}

impl PcbApp {
    /// The ribbon tool, available while the active view shows a board.
    pub(super) fn fabrication_check_tool(&self) -> RibbonTool<'static> {
        RibbonTool {
            icon: ToolIcon::Factory,
            label: "Fab Check",
            description: DESCRIPTION,
            shortcut: "",
            enabled: self.views.active.board.target.is_some() && self.session.available(CHECK_CAPABILITY),
            active: false,
            menu_check: None,
        }
    }

    /// Open the window for the active board and check it against the profiles used before in
    /// this run of the app.
    pub(super) fn open_fabrication_check(&mut self) {
        let (Some(board), Some(project)) = (self.views.active.board.target, self.session.snapshot()) else { return };
        let profiles = self.fabrication_profiles.iter().map(|profile| Opened { profile: profile.clone(), check: Check::Waiting }).collect();
        let view = self.views.active.id();
        self.dialog = Dialog::FabricationCheck(Box::new(Edit {
            view,
            board,
            project,
            opening: Arc::default(),
            profiles,
            shown: 0,
            limit: None,
            picker: None,
            error: None,
        }));
    }

    /// Draw the window. A click on a place closes it and frames the objects there in the view
    /// the window opened from. A check that still runs then is left to finish.
    pub(super) fn fabrication_check_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        edit.poll(ctx, &mut self.fabrication_run);
        let unit = self.preferences.units;
        let (mut asked, mut open, mut remove, mut close) = (Asked::default(), false, false, false);
        let body = |ui: &mut egui::Ui, edit: &mut Box<Edit>| {
            let t = Tokens::get();
            let reserved = t.control_height * 6. + t.space_16 * 6.;
            let height = (ctx.content_rect().height() - reserved).clamp(t.control_height * 8., t.control_height * 20.);
            if edit.profiles.is_empty() {
                ui.label("Open a fabrication profile to see which of its limits this board goes past. The board's own rules are not used.");
            } else {
                let names: Vec<_> = edit.profiles.iter().map(|opened| format!("{} ({})", opened.profile.name, outcome(&opened.check))).collect();
                let keys: Vec<_> = (0..names.len()).map(|index| index.to_string()).collect();
                let options: Vec<_> = keys.iter().map(String::as_str).zip(names).collect();
                let mut shown = edit.shown.to_string();
                let handle = crate::dialog_target!("fabrication_check", "profile");
                properties::named_choice(ui, "Profile", "fabrication_check_profile", &mut shown, &options, handle);
                if let Some(index) = shown.parse().ok().filter(|index| *index != edit.shown) {
                    (edit.shown, edit.limit) = (index, None);
                }
            }
            match edit.profiles.get(edit.shown).map(|opened| &opened.check) {
                Some(Check::Waiting) => {
                    ui.label("Checking the board…");
                }
                Some(Check::Failed(error)) => {
                    ui.label(error);
                }
                Some(Check::Done(done)) => asked = report(ui, done, edit.limit, height, unit),
                None => {}
            }
            if let Some(error) = &edit.error {
                controls::warning(ui, "fabrication_check_error", error);
            }
        };
        let closing = shell::form_dialog_width(ctx, "fabrication_check", "Fabrication check", 680., &mut edit, body, |ui, edit| {
            controls::footer_row(ui, |ui| {
                let handle = crate::dialog_target!("fabrication_check", "open");
                open = controls::footer_action(ui, edit.picker.is_none(), "Open profile…", true, handle).clicked();
                if !edit.profiles.is_empty() {
                    let handle = crate::dialog_target!("fabrication_check", "remove");
                    remove = controls::footer_action(ui, true, "Close profile", false, handle).clicked();
                }
                close = controls::footer_action(ui, true, "Close", false, crate::dialog_target!("fabrication_check", "close")).clicked();
            });
        });
        if let Some(limit) = asked.limit {
            edit.limit = limit;
        }
        if open {
            edit.error = None;
            let directory = self.files.project_directory(&self.session).map(std::path::Path::to_owned);
            match file::pick(ctx, directory) {
                Ok(receive) => edit.picker = Some(receive),
                Err(error) => edit.error = Some(error),
            }
        }
        if remove && edit.shown < edit.profiles.len() {
            edit.profiles.remove(edit.shown);
            (edit.shown, edit.limit, edit.error) = (edit.shown.saturating_sub(1), None, None);
        }
        self.fabrication_profiles = edit.profiles.iter().map(|opened| opened.profile.clone()).collect();
        let shown = asked.show.is_some_and(|index| self.show_fabrication_finding(&edit, index));
        if !(shown || close || closing) {
            self.dialog = Dialog::FabricationCheck(edit);
        }
    }

    /// Select and frame the objects of a listed place in the view the window opened from.
    /// Returns whether the finding has a place and that view is still open.
    fn show_fabrication_finding(&mut self, edit: &Edit, index: usize) -> bool {
        let Some(Check::Done(report)) = edit.profiles.get(edit.shown).map(|opened| &opened.check) else { return false };
        let Some((at, items)) = report.findings.get(index).and_then(|finding| Some((finding.at?, &finding.items))) else { return false };
        if self.views.view(edit.view).is_none() {
            return false;
        }
        let drawn = self.views.active.id();
        self.views.bind(edit.view);
        self.focus_reported_items(at, edit.board, items);
        self.views.bind(drawn);
        true
    }

    /// Open `profile` in the window as if it had been chosen from a file.
    #[cfg(test)]
    pub(super) fn adopt_fabrication_profile(&mut self, profile: FabricationProfile) {
        if let Dialog::FabricationCheck(edit) = &mut self.dialog {
            edit.add(Arc::new(profile));
        }
    }

    /// The shown profile's outcome, as the profile choice words it.
    #[cfg(test)]
    pub(super) fn fabrication_check_outcome(&self) -> Option<String> {
        let Dialog::FabricationCheck(edit) = &self.dialog else { return None };
        edit.profiles.get(edit.shown).map(|opened| outcome(&opened.check))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values and results read as words in the display unit.
    #[test]
    fn limits_and_results_are_worded() {
        assert_eq!(allowed(Some(&Wanted::Length(127_000)), Unit::Mil), "5 mil");
        assert_eq!(allowed(Some(&Wanted::Ratio("8".into())), Unit::Mm), "8:1");
        assert_eq!(allowed(Some(&Wanted::Supported(false)), Unit::Mm), "No");
        assert_eq!(allowed(None, Unit::Mm), "–");
        assert_eq!(result(&Verdict::Failed { count: 1 }), "1 place");
        assert_eq!(result(&Verdict::Incomplete { count: 0, reason: String::new() }), "Incomplete");
        assert_eq!(result(&Verdict::Incomplete { count: 3, reason: String::new() }), "3 places, incomplete");
        assert_eq!(result(&Verdict::NotChecked), "Not checked");
        assert_eq!(left_out(0, 0), None);
        assert_eq!(left_out(3, 3), None);
        assert_eq!(left_out(1_000, 200).unwrap(), "The first 200 of 1000 places are listed.");
        assert_eq!(left_out(1, 0).unwrap(), "1 place not listed: the report's list is full of places past other limits.");
    }

    /// A running check keeps the next one waiting after its profile is closed, its late result is
    /// dropped, and a result for a profile that is still open is shown.
    #[test]
    fn one_check_runs_at_a_time() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
        let project = session.snapshot().unwrap();
        let board = project.board_target().unwrap();
        let profile = |id: u128| {
            let document = serde_json::json!({"format":"pcbcraft-fabrication-profile/1","id":uuid::Uuid::from_u128(id),"revision":1,"name":"Limits",
                "version_date":"2026-12-13","provenance":{"document":"Synthetic"},"units":{"length":"nm","ratio":"1"},"constraints":{}});
            Arc::new(FabricationProfile::decode(&serde_json::to_vec(&document).unwrap()).unwrap())
        };
        let report = |profile: &FabricationProfile| project.board_view(board).unwrap().check_capability(profile);
        let mut edit = Edit {
            view: ViewId::default(),
            board,
            project: project.clone(),
            opening: Arc::default(),
            profiles: Vec::new(),
            shown: 0,
            limit: None,
            picker: None,
            error: None,
        };
        let running = |opening: &Arc<()>, profile: &Arc<FabricationProfile>| {
            let (send, receive) = mpsc::sync_channel(1);
            (send, Some(Run { opening: opening.clone(), profile: profile.clone(), receive }))
        };
        let ctx = egui::Context::default();
        let (closed, open) = (profile(1), profile(2));
        let (send, mut run) = running(&edit.opening, &closed);
        edit.add(open.clone());
        edit.poll(&ctx, &mut run);
        assert!(Arc::ptr_eq(&run.as_ref().unwrap().profile, &closed), "the closed profile's worker still has the slot");
        send.send(report(&closed)).unwrap();
        edit.poll(&ctx, &mut run);
        assert!(Arc::ptr_eq(&run.as_ref().unwrap().profile, &open), "the next check starts");
        assert!(matches!(edit.profiles[0].check, Check::Waiting), "the late result is dropped");

        let (send, mut run) = running(&Arc::default(), &open);
        send.send(report(&open)).unwrap();
        edit.poll(&ctx, &mut run);
        assert!(run.is_some() && matches!(edit.profiles[0].check, Check::Waiting), "an earlier opening's result is dropped and the check runs again");

        let (send, mut run) = running(&edit.opening, &open);
        send.send(report(&open)).unwrap();
        edit.poll(&ctx, &mut run);
        assert!(run.is_none() && matches!(edit.profiles[0].check, Check::Done(_)));
    }
}
