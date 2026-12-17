//! Review of Straighten Tracks: the change for each net, with the new routes on the canvas.
//!
//! A background job prepares the edit once. Straighten publishes that prepared edit, so what
//! was reviewed is what is applied; Cancel drops it.

use crate::{
    Dialog, PcbApp, ViewInput,
    board_drc::jobs::{Queue, Request},
};
use egui::{Rect, Stroke};
use pcbcraft_chrome::{
    controls, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    STRAIGHTEN_TRACKS,
    board::track::preparation::{CopperEditJob, PreparedCopperEdit},
    schematic::{GRID_NM, Point},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Maximum height of the per-net table before scrolling.
const NET_LIST_HEIGHT: f32 = 220.0;
/// Shown when the view or project changed after the dialog opened.
const STALE: &str = "View or project changed. Cancel and choose Straighten Tracks again.";

/// One net's change as the dialog lists it.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    net: String,
    length_nm: [i64; 2],
    corners: [u64; 2],
    segments: [u64; 2],
}

/// A prepared edit with what the dialog and the canvas show of it.
struct Review {
    edit: PreparedCopperEdit,
    rows: Vec<Row>,
    notes: Vec<String>,
    /// The new route pieces with their widths and the IDs of their layers.
    route: Vec<([Point; 2], i64, String)>,
}

impl Review {
    /// Read the engine's report of a prepared edit.
    fn new(edit: PreparedCopperEdit) -> Self {
        let report = edit.report().map_or(&Value::Null, |report| &report["straighten_tracks"]);
        let list = |key: &str| report[key].as_array().into_iter().flatten();
        let rows = list("nets")
            .map(|net| Row {
                net: net["name"].as_str().map_or_else(|| "No net".to_owned(), str::to_owned),
                length_nm: ["before", "after"].map(|side| net[side]["length_nm"].as_i64().unwrap_or_default()),
                corners: ["before", "after"].map(|side| net[side]["corners"].as_u64().unwrap_or_default()),
                segments: ["before", "after"].map(|side| net[side]["segments"].as_u64().unwrap_or_default()),
            })
            // The report has every net of the selection; a net without a change is no news.
            .filter(|row| [row.corners, row.segments].iter().any(|[before, after]| before != after) || row.length_nm[0] != row.length_nm[1])
            .collect();
        let notes = list("skipped").filter_map(|skip| Some(skipped_note(skip["reason"].as_str()?, skip["tracks"].as_array()?.len()))).collect();
        let route = list("after")
            .filter_map(|track| {
                let point = |end: &str| serde_json::from_value::<Point>(track[end].clone()).ok();
                Some(([point("start")?, point("end")?], track["width_nm"].as_i64()?, track["layer"].as_str()?.to_owned()))
            })
            .collect();
        Self { rows, notes, route, edit }
    }
}

/// One line on the tracks an engine skip reason left alone.
fn skipped_note(reason: &str, count: usize) -> String {
    let tracks = if count == 1 { "1 track stays".to_owned() } else { format!("{count} tracks stay") };
    let why = match reason {
        "locked" => "locked",
        "differential_pair" => "part of a differential pair",
        "length_matched" => "on a length-matched net",
        "own_zone" => "touching a zone of their own net",
        "divides_zone" => "a shorter path would separate pads or vias that a zone joins",
        "unsupported_route" => "part of a loop, or of a route with too many contacts or too long to check",
        "local_nets" => "their route has segments assigned to different board nets",
        other => other,
    };
    format!("{tracks} unchanged: {why}.")
}

/// Active review bound to one originating view and revision.
pub(super) struct Edit {
    pub(super) source: ViewInput,
    unit: Unit,
    queue: Queue<CopperEditJob>,
    /// `None` while the job runs.
    review: Option<Result<Review, String>>,
}

impl std::fmt::Debug for Edit {
    /// Keep project snapshots out of routine view-state logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Straighten").field("source", &self.source).field("queue", &self.queue).finish_non_exhaustive()
    }
}

impl Edit {
    /// Stable automation target prefix `straighten_tracks:<view>`.
    fn scope(&self) -> String {
        format!("straighten_tracks:{}", self.source.view().0)
    }

    /// The dialog's Cancel target reported by `editor.inspect`.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// Whether there is a prepared change to apply.
    fn can_apply(&self) -> bool {
        matches!(&self.review, Some(Ok(review)) if review.edit.is_effectful())
    }

    /// Whether the prepared edit, once there is one, was made from the project as it is now.
    /// A save can replace the project snapshot without a new revision, so the view still matches
    /// while the engine would refuse to publish the edit as stale. Before the edit is ready
    /// there is nothing to show or apply, so this is `true`.
    pub(super) fn prepared_current(&self, session: &pcbcraft_engine::Session) -> bool {
        match &self.review {
            Some(Ok(review)) => review.edit.source().is_current(session),
            _ => true,
        }
    }

    /// The new route pieces on layers the pane shows.
    pub(super) fn visible<'a>(&'a self, hidden_layers: &'a BTreeSet<String>) -> impl Iterator<Item = ([Point; 2], i64)> + 'a {
        let pieces = self.review.iter().flatten().flat_map(|review| &review.route);
        pieces.filter(|(.., layer)| !hidden_layers.contains(layer)).map(|&(ends, width_nm, _)| (ends, width_nm))
    }

    /// Paint the new routes on visible layers over the board in their real width.
    pub(super) fn paint_canvas(&self, painter: &egui::Painter, rect: Rect, camera: &crate::canvas_camera::Camera, hidden_layers: &BTreeSet<String>) {
        let color = pcbcraft_chrome::Tokens::get().accent;
        for (ends, width_nm) in self.visible(hidden_layers) {
            let ends = ends.map(|point| camera.screen(point, rect));
            let width = (width_nm as f32 * camera.unit_step() / GRID_NM as f32).max(2.);
            painter.line_segment(ends, Stroke::new(width, color));
            for end in ends {
                painter.circle_filled(end, width / 2., color);
            }
        }
    }
}

impl PcbApp {
    /// Open the review for the focused view's selected tracks and prepare the edit on a worker.
    /// A request the engine refuses outright appears in the status bar instead.
    pub(super) fn begin_straighten_tracks(&mut self) {
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        let Some(source) = self.views.active.control_input(&self.session) else { return };
        let Some(target) = self.views.active.board.target else { return };
        let tracks: Vec<_> = self.selected_track_ids().collect();
        if tracks.is_empty() {
            return;
        }
        let params = json!({"board": target.board, "tracks": tracks, "expected_revision": self.session.revision()});
        match self.session.prepare_copper_edit_owned(STRAIGHTEN_TRACKS, params) {
            Ok(job) => {
                let mut queue = Queue::default();
                queue.submit(Request { id: 0, job });
                self.message = None;
                self.dialog = Dialog::StraightenTracks(Box::new(Edit { source, unit: self.preferences.units, queue, review: None }));
            }
            Err(error) => self.message = Some(error.to_string()),
        }
    }

    /// Render the review and publish the prepared edit. Cancel and closing stop the job and
    /// change nothing. Once the originating view or the project changes, only Cancel remains.
    pub(super) fn straighten_tracks_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        if let Some(completion) = edit.queue.poll() {
            edit.review = Some(match completion.report {
                Ok(Some(Ok(prepared))) => Ok(Review::new(prepared)),
                Ok(Some(Err(error))) => Err(error.to_string()),
                Ok(None) => Err("Straightening was canceled.".into()),
                Err(message) => Err(message),
            });
            self.repaint_editors(ctx);
        }
        // Both the view and the project the edit was prepared from must still be the ones shown.
        let current = self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source))
            && edit.prepared_current(&self.session);
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog_width(ctx, "straighten_tracks_dialog", "Straighten Tracks", 520.0, |ui| {
            match &edit.review {
                None => {
                    ui.label("Looking for shorter routes…");
                    let fraction = edit.queue.progress().map_or(0., |progress| progress.completed as f32 / progress.total.max(1) as f32);
                    controls::progress(ui, "straighten_tracks", fraction);
                }
                Some(Err(reason)) => {
                    ui.label(shell::error(reason.as_str()));
                }
                Some(Ok(review)) => {
                    if review.rows.is_empty() {
                        ui.label("The selected tracks cannot be made shorter or simpler where they are.");
                    } else {
                        net_table(ui, &review.rows, edit.unit);
                    }
                    for note in &review.notes {
                        ui.label(note);
                    }
                }
            }
            if !current {
                ui.label(shell::error(STALE));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                submit = controls::named_button(ui, current && edit.can_apply(), "Straighten", format!("{scope}:ok")).clicked();
                cancel = controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });
        if cancel || closing {
            edit.queue.cancel();
            self.repaint_editors(ctx);
            return;
        }
        if submit
            && current
            && edit.can_apply()
            && let Some(Ok(review)) = edit.review.take()
        {
            match self.session.commit_copper_edit(review.edit) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                    return;
                }
                Err(error) => edit.review = Some(Err(error.to_string())),
            }
        }
        if edit.queue.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(8));
        }
        self.dialog = Dialog::StraightenTracks(edit);
    }
}

/// The length and corner change of each net, in the board's display unit.
fn net_table(ui: &mut egui::Ui, rows: &[Row], unit: Unit) {
    egui::ScrollArea::vertical().id_salt("straighten_tracks_nets").max_height(NET_LIST_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
        egui::Grid::new("straighten_tracks_grid").num_columns(4).striped(true).spacing([24.0, 4.0]).show(ui, |ui| {
            ui.strong("Net");
            ui.strong("Length");
            ui.strong("Corners");
            ui.strong("Segments");
            ui.end_row();
            for row in rows {
                ui.label(&row.net);
                let [before, after] = row.length_nm.map(|length| units::label(length, unit));
                ui.label(format!("{before} → {after}"));
                for [before, after] in [row.corners, row.segments] {
                    ui.label(format!("{before} → {after}"));
                }
                ui.end_row();
            }
        });
    });
}
