//! Compare the board of a view with an earlier saved copy of the project.
//!
//! The earlier copy is read once, without its writer lock, and kept in memory. A worker compares
//! it with the board as it is now, again after every edit. Neither version is changed.
use crate::{Dialog, PcbApp, editor_view::ViewId};
use egui::{Rect, Ui};
use pcbcraft_chrome::{
    Tokens, automation, controls, menu, properties, shell,
    units::{self, Unit},
    workspace,
};
use pcbcraft_engine::{
    Project, Session,
    board::{
        diff::{self, BoardData, BoardDiff, Change, ObjectChange, ObjectId, ObjectKind, PropertyChange},
        view::{BoardTarget, BoardView},
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
};

mod design;
use design::{Review, Source};
pub(crate) mod marks;
#[cfg(test)]
mod tests;

use marks::{Mark, Tone};

const CARD_WIDTH: f32 = 340.;
const LIST_HEIGHT: f32 = 260.;
/// Kinds in the order they are listed, with the heading of each group.
const GROUPS: [(ObjectKind, &str, &str); 7] = [
    (ObjectKind::Placement, "placement", "Footprints"),
    (ObjectKind::Track, "track", "Tracks"),
    (ObjectKind::Arc, "arc", "Arcs"),
    (ObjectKind::Via, "via", "Vias"),
    (ObjectKind::Zone, "zone", "Zones"),
    (ObjectKind::Drawing, "drawing", "Drawings"),
    (ObjectKind::Teardrop, "teardrop", "Teardrops"),
];

/// What the canvas shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Shown {
    /// The current board with both the earlier and the current place of each change.
    #[default]
    Both,
    /// The earlier board, which cannot be edited.
    Earlier,
    /// The current board with what is new or changed on it.
    Current,
}

impl Shown {
    /// The choices with their stable key and label.
    const ALL: [(Self, &'static str, &'static str); 3] =
        [(Self::Both, "both", "Both versions"), (Self::Earlier, "earlier", "Earlier version"), (Self::Current, "current", "Current version")];

    /// The stable key in the live inspection.
    fn key(self) -> &'static str {
        Self::ALL.into_iter().find(|(shown, ..)| *shown == self).map_or("both", |(_, key, _)| key)
    }
}

/// The copy that the board is compared with.
#[derive(Clone, Debug)]
struct Earlier {
    path: PathBuf,
    project: Arc<Project>,
}

/// One listed change with its place on either version.
#[derive(Debug)]
struct Row {
    change: ObjectChange,
    before: Vec<Mark>,
    after: Vec<Mark>,
}

/// A finished comparison of one revision. `diff` keeps the totals; its rows are in `rows`.
#[derive(Debug)]
pub(crate) struct Report {
    target: BoardTarget,
    revision: u64,
    diff: BoardDiff,
    rows: Vec<Row>,
}

/// One object of the list.
type Key = (ObjectKind, ObjectId);

/// The comparison shown over the canvas. It holds its own report, so the view can be borrowed.
#[derive(Clone, Debug)]
pub(crate) struct Overlay {
    report: Arc<Report>,
    shown: Shown,
    chosen: Option<Key>,
    /// Default pictures use the earlier board's own layer purposes for its marks.
    earlier_hidden: Option<BTreeSet<String>>,
}

impl Overlay {
    /// Both versions, without a selected row, for a single offscreen frame.
    pub(crate) fn picture(before: &Project, after: &Project, target: BoardTarget, layers: Option<&[uuid::Uuid]>) -> Result<Self, String> {
        let mut report = compare(before, after, (target, 0))?;
        // The canvas's hidden layers cannot include layers missing from the current board.
        let earlier_hidden = if let Some(shown) = layers {
            for row in &mut report.rows {
                row.before.retain(|mark| mark.on_layers(shown));
                row.after.retain(|mark| mark.on_layers(shown));
            }
            None
        } else {
            let setup = before.board_view(target).and_then(|board| board.setup());
            Some(setup.into_iter().flat_map(crate::editor_view::default_hidden_layers).collect())
        };
        Ok(Self { report: Arc::new(report), shown: Shown::Both, chosen: None, earlier_hidden })
    }

    /// Draw the marks that belong to the version on the canvas, the chosen change last.
    pub(crate) fn paint(&self, painter: &egui::Painter, camera: &crate::canvas_camera::Camera, canvas: Rect, hidden: &BTreeSet<String>) {
        let earlier_hidden = self.earlier_hidden.as_ref().unwrap_or(hidden);
        for last in [false, true] {
            for row in &self.report.rows {
                let chosen = self.chosen == Some((row.change.kind, row.change.id));
                if chosen != last {
                    continue;
                }
                let (before, after) = match row.change.change {
                    Change::Added { .. } => (Tone::Added, Tone::Added),
                    Change::Removed { .. } => (Tone::Removed, Tone::Removed),
                    Change::Changed { .. } => (Tone::Before, Tone::After),
                };
                if self.shown != Shown::Current {
                    row.before.iter().for_each(|mark| marks::paint(painter, camera, canvas, earlier_hidden, mark, before, chosen));
                }
                if self.shown != Shown::Earlier {
                    row.after.iter().for_each(|mark| marks::paint(painter, camera, canvas, hidden, mark, after, chosen));
                }
            }
        }
    }
}

/// The comparison card of one board view with its workers.
#[derive(Debug, Default)]
pub(crate) struct State {
    pub(crate) open: bool,
    pub(crate) rect: Option<Rect>,
    collapsed: bool,
    source: Source,
    reviewing: Option<Receiver<Result<Review, String>>>,
    review: Option<Review>,
    shown: Shown,
    reading: Option<Receiver<Result<Option<Earlier>, String>>>,
    earlier: Option<Earlier>,
    comparing: Option<Receiver<Result<Report, String>>>,
    /// The revision and board of the last comparison that was started.
    compared: Option<(BoardTarget, u64)>,
    report: Option<Arc<Report>>,
    chosen: Option<Key>,
    /// Why the last chosen copy could not be opened. The copy before it stays in use.
    read_error: Option<String>,
    /// Why the copy in use could not be compared.
    error: Option<String>,
}

/// What the card asks its host to do.
enum Action {
    /// Let the person choose another copy.
    Choose,
    /// Show the object in the middle of the canvas.
    Show(Key),
}

impl State {
    /// Keep the worker side alive even if closing the card drops the receiver.
    #[cfg(test)]
    pub(super) fn hold_picker(&mut self, ctx: &egui::Context) -> impl FnOnce() -> bool + use<> {
        let (send, receive) = mpsc::sync_channel(1);
        self.reading = Some(receive);
        self.open = true;
        let picker = crate::native_picker::NativePicker::start(ctx);
        move || {
            drop(picker);
            send.send(Ok(None)).is_ok()
        }
    }

    /// Read a copy on a worker: `path`, or the file the person picks, starting in `directory`.
    /// Refused while another copy is being read. Dismissing the picker keeps the current copy.
    fn read(&mut self, ctx: &egui::Context, path: Option<PathBuf>, directory: Option<PathBuf>) -> Result<(), String> {
        if self.reading.is_some() {
            return Err("Finish opening the other copy first.".into());
        }
        let (send, receive) = mpsc::sync_channel(1);
        let read_copy = if self.source == Source::Saved { pcbcraft_storage::preview_saved } else { pcbcraft_storage::preview };
        let picker = path.is_none().then(|| crate::native_picker::NativePicker::start(ctx));
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("board-compare-read".into())
            .spawn(move || {
                let path = path.or_else(|| pick(directory.as_deref()));
                drop(picker);
                let read = |path: PathBuf| match read_copy(&path) {
                    Ok(project) => Ok(Some(Earlier { path, project })),
                    Err(error) => Err(format!("Could not open {}: {error}", path.display())),
                };
                let _ = send.send(path.map_or(Ok(None), read));
                ctx.request_repaint();
            })
            .map_err(|error| format!("Could not start opening the copy: {error}"))?;
        self.reading = Some(receive);
        self.open = true;
        self.collapsed = false;
        self.read_error = None;
        Ok(())
    }

    /// Take finished work and start the next comparison when the board has changed since the last
    /// one. At most one comparison runs at a time; a result for an older revision stays on screen
    /// until the next one is ready. Returns whether finished work changed what the card shows.
    fn poll(&mut self, ctx: &egui::Context, session: &Session, target: Option<BoardTarget>, files: &crate::project_files::ProjectFiles) -> bool {
        let mut finished = false;
        if let Some(result) = take(&mut self.reading, "Opening the copy stopped before it finished.") {
            finished = true;
            match result {
                Ok(Some(earlier)) => {
                    self.earlier = Some(earlier);
                    self.review = None;
                    self.reviewing = None;
                    self.error = None;
                    self.report = None;
                    self.compared = None;
                    self.chosen = None;
                }
                Ok(None) => {}
                Err(error) => self.read_error = Some(error),
            }
        }
        if self.open && self.source != Source::Board {
            return self.poll_design(ctx, session, target, files) || finished;
        }
        if let Some(result) = take(&mut self.comparing, "The comparison stopped before it finished.") {
            finished = true;
            match result {
                // A comparison with a copy that was replaced meanwhile has no `compared` entry.
                Ok(report) if self.open && self.compared == Some((report.target, report.revision)) => {
                    self.error = None;
                    self.report = Some(Arc::new(report));
                }
                Ok(_) => {}
                Err(error) => {
                    self.error = Some(error);
                    self.report = None;
                }
            }
        }
        let (true, None, Some(earlier), Some(target), Some(current)) = (self.open, &self.comparing, &self.earlier, target, session.snapshot()) else {
            return finished;
        };
        let wanted = (target, session.revision());
        if self.compared == Some(wanted) {
            return finished;
        }
        self.compared = Some(wanted);
        let before = earlier.project.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        let started = std::thread::Builder::new().name("board-compare".into()).spawn(move || {
            let _ = send.send(compare(&before, &current, wanted));
            ctx.request_repaint();
        });
        match started {
            Ok(_) => self.comparing = Some(receive),
            Err(error) => {
                self.error = Some(format!("Could not start the comparison: {error}"));
                finished = true;
            }
        }
        finished
    }

    /// Discard stale results before displaying them. Switching sources drops the receiver.
    fn poll_design(
        &mut self,
        ctx: &egui::Context,
        session: &Session,
        target: Option<BoardTarget>,
        files: &crate::project_files::ProjectFiles,
    ) -> bool {
        let (Some(target), Some(current)) = (target, session.snapshot()) else { return false };
        let wanted = (target, session.revision());
        if let Some(result) = take(&mut self.reviewing, "The comparison stopped before it finished.")
            && self.compared == Some(wanted)
        {
            match result {
                Ok(review) => self.review = Some(review),
                Err(message) => self.error = Some(message),
            }
            return true;
        }
        if self.reviewing.is_some() || self.compared == Some(wanted) {
            return false;
        }
        let saved = match self.source {
            Source::Saved => {
                let Some(earlier) = &self.earlier else { return false };
                Some(earlier.project.clone())
            }
            Source::Outstanding => None,
            Source::Board => return false,
        };
        self.review = None;
        self.error = None;
        self.compared = Some(wanted);
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        let original = files.design_upgrade();
        match std::thread::Builder::new().name("design-compare".into()).spawn(move || {
            let _ = send.send(Review::build(&current, saved.as_deref(), target, original.as_deref()));
            ctx.request_repaint();
        }) {
            Ok(_) => self.reviewing = Some(receive),
            Err(error) => self.error = Some(format!("Could not start the comparison: {error}")),
        }
        true
    }

    /// Show the current board again, for a tool that works on it.
    pub(crate) fn leave_earlier(&mut self) {
        if self.shown == Shown::Earlier {
            self.shown = Shown::Current;
        }
    }

    /// Close the card and forget the copy. A worker that still runs ends on its own, and its
    /// result goes nowhere.
    pub(crate) fn close(&mut self) {
        *self = Self::default();
    }

    /// Earlier remains selected while a replacement comparison has no report to draw.
    pub(crate) fn earlier_selected(&self) -> bool {
        self.open && self.shown == Shown::Earlier
    }

    /// Whether the canvas shows the earlier board in place of the current one. Editing waits
    /// for that view to end.
    pub(crate) fn shows_earlier(&self) -> bool {
        self.earlier_selected() && self.report.is_some()
    }

    /// The marks for a canvas that shows `target`.
    pub(crate) fn overlay(&self, target: BoardTarget) -> Option<Overlay> {
        let report = self.report.as_ref().filter(|report| self.open && report.target == target)?;
        Some(Overlay { report: report.clone(), shown: self.shown, chosen: self.chosen, earlier_hidden: None })
    }

    /// The card's content for `inspect_editor`: `null` while closed, otherwise the copy, what the
    /// canvas shows, any error, and the report of `file.compare_board` with at most
    /// [`diff::MAX_REPORTED_CHANGES`] rows.
    pub(crate) fn inspect(&self) -> Value {
        if !self.open {
            return Value::Null;
        }
        let comparison = self.report.as_ref().map(|report| {
            let rows = report.rows.iter().take(diff::MAX_REPORTED_CHANGES).map(|row| &row.change).collect::<Vec<_>>();
            json!({"revision": report.revision, "counts": report.diff.counts, "truncated": report.rows.len() > rows.len(),
                "changes": rows, "also_changed": report.diff.also_changed})
        });
        json!({
            "path": self.earlier.as_ref().map(|earlier| earlier.path.display().to_string()),
            "shown": self.shown.key(),
            "source": self.source.key(),
            "busy": self.reading.is_some() || self.comparing.is_some() || self.reviewing.is_some(),
            "error": self.read_error.as_ref().or(self.error.as_ref()),
            "comparison": comparison.or_else(|| self.review.as_ref().zip(self.compared).map(|(review, (_, revision))| review.inspect(revision))),
        })
    }

    /// Draw the card in `area` and return what it asks for.
    fn show(&mut self, ui: &Ui, area: Rect, board: BoardView<'_>, revision: u64, unit: Unit) -> Option<Action> {
        let mut action = None;
        let mut close = false;
        let id = ui.scope_id().with("board_compare");
        let (rect, collapse, header_close) =
            workspace::named_floating_card_width(ui, id, "Compare", area, self.collapsed, true, CARD_WIDTH, "board_compare:collapse", |ui| {
                properties::inspector_body(ui);
                let mut source = self.source;
                if self.reading.is_none()
                    && menu::named_choice(ui, "Source", &mut source, &Source::ALL, "board_compare:source")
                    && source != self.source
                {
                    *self = Self { open: true, source, ..Self::default() };
                    ui.ctx().request_repaint();
                }
                if let Some(earlier) = &self.earlier {
                    ui.add(egui::Label::new(shell::dim(format!("Copy: {}", short_path(&earlier.path)))).truncate())
                        .on_hover_text(earlier.path.display().to_string());
                }
                ui.horizontal_wrapped(|ui| {
                    let label = if self.earlier.is_some() { "Choose another copy…" } else { "Choose a copy…" };
                    if self.source != Source::Outstanding
                        && controls::named_button(ui, self.reading.is_none(), label, "board_compare:choose").clicked()
                    {
                        action = Some(Action::Choose);
                    }
                    close = controls::named_button(ui, true, "Close", "board_compare:close").clicked();
                });
                for error in self.read_error.iter().chain(&self.error) {
                    ui.add(egui::Label::new(shell::error(error)).wrap());
                }
                if self.reading.is_some() {
                    ui.label(shell::dim("Opening the copy…"));
                    return;
                }
                if self.source != Source::Board {
                    if self.reviewing.is_some() || self.compared.is_some_and(|(_, rev)| rev != revision) {
                        ui.label(shell::dim("Comparing…"));
                    } else if let Some(review) = &mut self.review {
                        review.show(ui);
                        return;
                    }
                }
                ui.add(egui::Label::new(shell::dim(diff::design::MEASUREMENT_LIMIT)).wrap());
                let Some(report) = self.report.clone() else {
                    if self.comparing.is_some() {
                        ui.label(shell::dim("Comparing…"));
                    }
                    return;
                };
                ui.horizontal(|ui| {
                    ui.label("Show");
                    menu::named_choice(ui, "Show on the canvas", &mut self.shown, &Shown::ALL, "board_compare:shown");
                });
                if report.revision != revision {
                    ui.label(shell::dim("Comparing…"));
                }
                if self.shown == Shown::Earlier
                    && self
                        .earlier
                        .as_ref()
                        .and_then(|earlier| earlier.project.board_view(report.target))
                        .is_some_and(|board| !board.teardrops().is_empty())
                {
                    ui.add(egui::Label::new("The earlier version has teardrops, which are not drawn.").wrap());
                }
                if report.diff.is_empty() {
                    ui.label("The two boards are the same.");
                    return;
                }
                if let Some(key) = self.list(ui, &report, board) {
                    action = Some(Action::Show(key));
                }
                if !report.diff.also_changed.is_empty() {
                    properties::section(ui, "Also changed");
                    let names: Vec<_> = report.diff.also_changed.iter().map(|data| data_name(*data)).collect();
                    ui.add(egui::Label::new(names.join(", ")).wrap());
                }
                let chosen = report.rows.iter().find(|row| Some((row.change.kind, row.change.id)) == self.chosen);
                if let Some(row) = chosen {
                    details(ui, &row.change, board, unit);
                }
            });
        self.rect = Some(rect);
        if collapse {
            self.collapsed = !self.collapsed;
        }
        if close || header_close {
            self.close();
            return None;
        }
        if let Some(Action::Show(key)) = action {
            self.chosen = Some(key);
        }
        action
    }

    /// The changes grouped by kind. Returns the clicked one.
    fn list(&self, ui: &mut Ui, report: &Report, board: BoardView<'_>) -> Option<Key> {
        let mut clicked = None;
        egui::ScrollArea::vertical().id_salt("board_compare_changes").max_height(LIST_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
            for (kind, key, title) in GROUPS {
                // Rows are in ID order, so a group is gathered from the whole list.
                let rows: Vec<&Row> = report.rows.iter().filter(|row| row.change.kind == kind).collect();
                if rows.is_empty() {
                    continue;
                }
                let title = format!("{title} ({})", rows.len());
                controls::named_collapsing(ui, ("board_compare", key), &title, true, None, format!("board_compare:group:{key}"), |ui| {
                    let height = ui.text_style_height(&egui::TextStyle::Button) + 2. * ui.spacing().button_padding.y;
                    let full = height + ui.spacing().item_spacing.y;
                    // Only the rows on screen are laid out; the rest keep their height.
                    let top = ui.cursor().top();
                    let clip = ui.clip_rect();
                    let first = (((clip.top() - top) / full).floor().max(0.) as usize).min(rows.len());
                    let last = (((clip.bottom() - top) / full).ceil().max(0.) as usize).clamp(first, rows.len());
                    ui.add_space(first as f32 * full);
                    for row in &rows[first..last] {
                        let id = (row.change.kind, row.change.id);
                        let text = format!("{} · {}", object_name(&row.change, board), change_name(&row.change));
                        let size = egui::vec2(ui.available_width(), height);
                        let left = egui::Layout::top_down_justified(egui::Align::Min);
                        let button = egui::Button::selectable(self.chosen == Some(id), text).truncate();
                        let response = ui.allocate_ui_with_layout(size, left, |ui| ui.add(button)).inner;
                        automation::publish(ui, &response, format!("board_compare:change:{key}:{}", row.change.id));
                        if response.clicked() {
                            clicked = Some(id);
                        }
                    }
                    ui.add_space((rows.len() - last) as f32 * full);
                });
            }
        });
        clicked
    }
}

/// The file with its folder, which tells apart two copies of a project with the same file name.
fn short_path(path: &Path) -> String {
    let name = |path: &Path| path.file_name().map(|name| name.to_string_lossy().into_owned());
    match (path.parent().and_then(name), name(path)) {
        (Some(folder), Some(file)) => Path::new(&folder).join(file).display().to_string(),
        _ => path.display().to_string(),
    }
}

/// Take a finished result out of `slot`. A worker that ended without one gives `lost`.
fn take<T>(slot: &mut Option<Receiver<Result<T, String>>>, lost: &str) -> Option<Result<T, String>> {
    let result = match slot.as_ref()?.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Disconnected) => Err(lost.to_owned()),
    };
    *slot = None;
    Some(result)
}

/// Let the person choose a project entry file or a packed archive.
#[cfg(not(test))]
fn pick(directory: Option<&Path>) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().set_title("Choose an earlier copy of this project").add_filter("PCBCraft project", &["pc", "json", "zip"]);
    match directory.filter(|directory| directory.is_dir()) {
        Some(directory) => dialog.set_directory(directory),
        None => dialog,
    }
    .pick_file()
}

/// Tests give a path and never open a system dialog.
#[cfg(test)]
fn pick(_directory: Option<&Path>) -> Option<PathBuf> {
    None
}

/// Compare the versions and find the place of every change on both.
fn compare(before: &Project, after: &Project, (target, revision): (BoardTarget, u64)) -> Result<Report, String> {
    let mut diff = diff::compare_all(before, after, target).map_err(|error| match error {
        diff::BoardDiffError::MissingBeforeBoard => "That project does not have this board. Choose an earlier copy of the open project.".to_owned(),
        error => error.to_string(),
    })?;
    let changes = std::mem::take(&mut diff.changes);
    let wanted: BTreeSet<Key> = changes.iter().map(|change| (change.kind, change.id)).collect();
    let places = |project: &Project| project.board_view(target).map(|view| marks::collect(view, &wanted)).unwrap_or_default();
    let (mut before, mut after): (BTreeMap<_, _>, BTreeMap<_, _>) = (places(before), places(after));
    let rows = changes
        .into_iter()
        .map(|change| {
            let key = (change.kind, change.id);
            Row { before: before.remove(&key).unwrap_or_default(), after: after.remove(&key).unwrap_or_default(), change }
        })
        .collect();
    Ok(Report { target, revision, diff, rows })
}

/// What identifies the object to a person: a designator, or the kind with its layer.
fn object_name(change: &ObjectChange, board: BoardView<'_>) -> String {
    if let Some(reference) = &change.reference {
        return reference.clone();
    }
    let kind = match change.kind {
        ObjectKind::Placement => return change.id.to_string(),
        ObjectKind::Track => "Track",
        ObjectKind::Arc => "Arc",
        ObjectKind::Via => "Via",
        ObjectKind::Zone => "Zone",
        ObjectKind::Drawing => "Drawing",
        ObjectKind::Teardrop => "Teardrop",
    };
    let id = match change.id {
        ObjectId::Uuid(id) => id,
        ObjectId::Placement(_) => return kind.into(),
    };
    let layer = match &change.change {
        Change::Added { after: record } | Change::Removed { before: record } => record.get("layer").and_then(Value::as_str).map(str::to_owned),
        Change::Changed { .. } => match change.kind {
            ObjectKind::Track => board.tracks().iter().find(|track| track.id == id).map(|track| track.layer.to_string()),
            ObjectKind::Arc => board.arc_tracks().iter().find(|arc| arc.id == id).map(|arc| arc.layer.to_string()),
            _ => None,
        },
    };
    layer.and_then(|layer| layer_name(board, &layer)).map_or_else(|| kind.into(), |layer| format!("{kind} on {layer}"))
}

/// What happened to the object, in a word or two.
fn change_name(change: &ObjectChange) -> String {
    let properties = match &change.change {
        Change::Added { .. } => return "added".into(),
        Change::Removed { .. } => return "removed".into(),
        Change::Changed { properties } => properties,
    };
    if change.kind != ObjectKind::Placement {
        return "changed".into();
    }
    let has = |names: &[&str]| names.iter().any(|name| properties.contains_key(*name));
    let words: Vec<&str> = [
        (has(&["component"]), "other part"),
        (has(&["library", "definition", "definition_revision"]), "other footprint"),
        (has(&["x_nm", "y_nm"]), "moved"),
        (has(&["bottom"]), "flipped"),
        (has(&["rotation"]), "turned"),
    ]
    .into_iter()
    .filter_map(|(happened, word)| happened.then_some(word))
    .collect();
    if words.is_empty() { "changed".into() } else { words.join(", ") }
}

/// The name of other board data that differs.
fn data_name(data: BoardData) -> &'static str {
    match data {
        BoardData::Setup => "layers and stackup",
        BoardData::Rules => "design rules",
        BoardData::MatchingGroups => "length-matching groups",
        BoardData::Waivers => "waived findings",
        BoardData::PourKeepouts => "pour keepouts",
        BoardData::ViaProtection => "via protection",
        BoardData::SilkscreenStyle => "silkscreen style",
        BoardData::PlacementOrigin => "placement origin",
        BoardData::PlacementDimensions => "placement dimensions",
        BoardData::ReferenceIntent => "reference planes",
        BoardData::AssemblyProfiles => "assembly profiles",
        BoardData::BoardNets => "board-only nets",
        BoardData::AcceptedConnections => "connections taken from the schematic",
        BoardData::RemovalLimit => "Update PCB removal limit",
        BoardData::PackageChoices => "package choices",
        BoardData::FootprintDefinitions => "contents of a library footprint",
        BoardData::DrawingLayers => "drawing layers",
        BoardData::BoardName => "board name",
    }
}

/// The chosen object's old and new values. An added or removed object shows its one side.
fn details(ui: &mut Ui, change: &ObjectChange, board: BoardView<'_>, unit: Unit) {
    let rows: BTreeMap<&str, PropertyChange> = match &change.change {
        Change::Added { after } => {
            after.iter().map(|(name, value)| (name.as_str(), PropertyChange { before: None, after: Some(value.clone()) })).collect()
        }
        Change::Removed { before } => {
            before.iter().map(|(name, value)| (name.as_str(), PropertyChange { before: Some(value.clone()), after: None })).collect()
        }
        Change::Changed { properties } => properties.iter().map(|(name, value)| (name.as_str(), value.clone())).collect(),
    };
    properties::section(ui, &object_name(change, board));
    egui::ScrollArea::vertical().id_salt("board_compare_values").max_height(LIST_HEIGHT / 2.).auto_shrink([false, true]).show(ui, |ui| {
        let width = (ui.available_width() - 2. * Tokens::get().space_12) / 3.;
        egui::Grid::new("board_compare_grid").num_columns(3).striped(true).min_col_width(width).max_col_width(width).show(ui, |ui| {
            ui.label("");
            ui.strong("Earlier");
            ui.strong("Current");
            ui.end_row();
            for (name, value) in rows {
                let text = |value: &Option<Value>| value.as_ref().map_or_else(|| "–".into(), |value| value_text(name, value, board, unit));
                let (before, mut after) = (text(&value.before), text(&value.after));
                if before == after {
                    // Two lists of the same length, for example.
                    after.push_str(", changed");
                }
                ui.add(egui::Label::new(property_name(name)).wrap());
                ui.add(egui::Label::new(before).wrap());
                ui.add(egui::Label::new(after).wrap());
                ui.end_row();
            }
        });
    });
}

/// A stored property's name as a person reads it.
fn property_name(name: &str) -> String {
    match name {
        "x_nm" => return "X".into(),
        "y_nm" => return "Y".into(),
        "at" => return "Position".into(),
        "bottom" => return "On the bottom".into(),
        "definition" => return "Footprint".into(),
        "definition_revision" => return "Footprint revision".into(),
        _ => {}
    }
    let words = name.trim_end_matches("_nm").replace('_', " ");
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// One stored value in the display unit, with layers by name. Lists and nested settings show
/// how much they hold.
fn value_text(name: &str, value: &Value, board: BoardView<'_>, unit: Unit) -> String {
    let count = |count: usize, one: &str, many: &str| format!("{count} {}", if count == 1 { one } else { many });
    match value {
        Value::Null => "–".into(),
        Value::Bool(value) => if *value { "Yes" } else { "No" }.into(),
        Value::Number(number) => match number.as_i64() {
            Some(nm) if name.ends_with("_nm") => units::label(nm, unit),
            _ if name == "rotation" => format!("{number}°"),
            _ => number.to_string(),
        },
        Value::String(text) if name == "layer" => layer_name(board, text).unwrap_or_else(|| text.clone()),
        Value::String(text) => text.clone(),
        Value::Array(layers) if name == "layers" => {
            let name = |layer: &Value| layer.as_str().and_then(|layer| layer_name(board, layer)).unwrap_or_else(|| "a layer that is gone".into());
            layers.iter().map(name).collect::<Vec<_>>().join(", ")
        }
        Value::Array(items) if name == "points" => count(items.len(), "point", "points"),
        Value::Array(items) => count(items.len(), "item", "items"),
        Value::Object(fields) => match (fields.get("x_nm").and_then(Value::as_i64), fields.get("y_nm").and_then(Value::as_i64)) {
            (Some(x), Some(y)) if fields.len() == 2 => format!("{}, {}", units::label(x, unit), units::label(y, unit)),
            _ => count(fields.len(), "setting", "settings"),
        },
    }
}

/// The current board's name for a layer ID.
fn layer_name(board: BoardView<'_>, id: &str) -> Option<String> {
    board.layers().into_iter().find(|layer| layer.id.to_string() == id).map(|layer| layer.name)
}

impl PcbApp {
    /// Open the comparison card of a board view. A first call with `path: None` opens the card
    /// without starting a picker so a comparison source can be chosen; subsequent no-path calls
    /// open the copy picker unless Outstanding is selected, and an explicit `path` switches to
    /// board revision comparison and reads that copy. Refused without a board in that view,
    /// during a project operation or behind a dialog.
    pub(super) fn compare_board(&mut self, ctx: &egui::Context, id: ViewId, path: Option<PathBuf>) -> Result<(), String> {
        if self.home || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Err("Finish the current project operation before comparing boards.".into());
        }
        let directory = self.files.project_directory(&self.session).and_then(Path::parent).map(Path::to_owned);
        let has_board = self.session.project().is_some_and(|project| project.board_target().is_some());
        let view = self
            .views
            .view_mut(id)
            .filter(|view| has_board && view.workspace == crate::editor_view::Workspace::Board && !view.auxiliary())
            .ok_or("Open the board in this view first.")?;
        if path.is_some() && view.board.compare.source != Source::Board {
            view.board.compare.close();
        }
        if path.is_none() && !view.board.compare.open {
            view.board.compare.open = true;
        } else if view.board.compare.source != Source::Outstanding {
            view.board.compare.read(ctx, path, directory)?;
        }
        // The other check cards take the same place.
        view.board.drc.cancel();
        view.board.drc.open = false;
        view.board.reference_check.close();
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Take finished comparisons of every pane, and draw them in the next frame. A hidden window
    /// does this too, so a live client can read the result.
    pub(super) fn poll_board_comparisons(&mut self, ctx: &egui::Context) {
        for view in self.views.all_mut() {
            if view.board.compare.poll(ctx, &self.session, view.board.target, &self.files) {
                ctx.request_repaint();
            }
        }
    }

    /// Draw the card of the active board view. Returns the bounds to bring into view, in the
    /// camera's canvas-relative coordinates, when a change was clicked. The earlier version is
    /// not shown while a tool is at work on the current board; the message says so.
    pub(super) fn compare_card(&mut self, ui: &Ui, area: Rect) -> Option<Rect> {
        let revision = self.session.revision();
        let view = &mut self.views.active;
        let board = self.session.project().zip(view.board.target).and_then(|(project, target)| project.board_view(target))?;
        let shown = view.board.compare.shown;
        let action = view.board.compare.show(ui, area, board, revision, self.preferences.units);
        if shown != Shown::Earlier && view.board.compare.shown == Shown::Earlier && crate::board_clipboard::editing(&view.board) {
            view.board.compare.shown = shown;
            self.message = Some("Finish or cancel the current tool before showing the earlier version.".into());
        }
        match action? {
            Action::Choose => {
                let id = view.id();
                self.message = self.compare_board(ui.ctx(), id, None).err();
                None
            }
            Action::Show(key) => {
                let earlier = view.board.compare.earlier.as_ref().and_then(|earlier| earlier.project.board_view(board.target));
                let bounds = [Some(board), earlier]
                    .into_iter()
                    .flatten()
                    .map(|board| view.camera.board_finding_bounds(board, &[address(key, board)]))
                    .fold(Rect::NOTHING, Rect::union);
                bounds.is_finite().then_some(bounds)
            }
        }
    }

    /// Draw the earlier board in place of the current one, with the pane's camera and layers.
    /// Pan and zoom work; nothing can be selected or edited. Returns whether the pane was drawn.
    pub(super) fn earlier_board_canvas(&mut self, ui: &mut Ui, id: ViewId, navigation_enabled: bool, label: &str) -> bool {
        let navigation = self.group_pan_navigation();
        let nav_mode_enabled = navigation_enabled && self.views.active.id() == id;
        let Some(view) = self.views.view_mut(id) else { return false };
        if !view.board.compare.shows_earlier() {
            return false;
        }
        let Some((earlier, target)) = view.board.compare.earlier.clone().zip(view.board.target) else { return false };
        let Some(board) = earlier.project.board_view(target) else { return false };
        let mut state = crate::editor_view::BoardState {
            target: Some(target),
            active_layer: view.board.active_layer.clone(),
            hidden_layers: view.board.hidden_layers.clone(),
            ratsnest_nets: view.board.ratsnest_nets.clone(),
            ..Default::default()
        };
        let overlays = crate::board_canvas::Overlays { compare: view.board.compare.overlay(target), read_only: true, ..Default::default() };
        let widget = view.widget_id();
        ui.push_id(widget, |ui| {
            shell::canvas(ui, |ui| {
                crate::board_canvas::show(
                    ui,
                    board,
                    &mut view.camera,
                    &mut state,
                    None,
                    &Default::default(),
                    None,
                    view.filters,
                    &self.board_appearance,
                    false,
                    navigation_enabled,
                    &mut view.nav_toggle,
                    nav_mode_enabled,
                    navigation,
                    self.preferences.routing,
                    self.preferences.grid_opacity(true),
                    self.preferences.board_grid_style,
                    label,
                    &[],
                    overlays,
                    self.preferences.units,
                    &self.keymap,
                    None,
                    None,
                    false,
                )
            })
        });
        true
    }
}

/// The address that the camera frames. A teardrop has no extent of its own, so its via stands in.
fn address((kind, id): Key, board: BoardView<'_>) -> String {
    let via = match (kind, id) {
        (ObjectKind::Teardrop, ObjectId::Uuid(id)) => board.teardrops().iter().find(|record| record.id == id).map(|record| record.via.to_string()),
        _ => None,
    };
    via.unwrap_or_else(|| id.to_string())
}
