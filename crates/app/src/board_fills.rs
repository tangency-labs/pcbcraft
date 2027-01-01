//! View-owned fill scheduling and display of the engine's immutable analytic result.
use crate::{
    Dialog,
    board_drc::jobs::{Queue, Request},
    canvas_camera::Camera,
    editor_layout::HostId,
    editor_view::ViewId,
};
use pcbcraft_engine::{
    CommandError, Session,
    board::{
        fill::FillJob,
        view::{BoardTarget, BoardView},
        work::Source,
    },
    schematic::Point,
};
use std::collections::BTreeSet;

mod warnings;
use warnings::Pattern;
pub(super) use warnings::legend;
#[cfg(test)]
pub(crate) use warnings::{LEGEND_BG, legend_rect};

/// PCB and 3D panes share the board's existing fill owner and worker.
fn fill_target(view: &crate::editor_view::EditorView) -> Option<BoardTarget> {
    if let Some(render) = &view.render {
        return render.target();
    }
    view.board.target
}

/// A modal belongs to the exact manual request and the view that submitted it.
#[derive(Clone, Copy, Debug)]
pub(super) struct PourDialog {
    view: ViewId,
    target: BoardTarget,
    generation: u64,
    started_at: Option<f64>,
    completed: usize,
    total: usize,
}

/// One owner per board schedules work; all views read the shared source-keyed engine slot.
#[derive(Default)]
pub(super) struct State {
    queue: Queue<FillJob>,
    requested: Option<Source>,
    generation: u64,
    pub(super) notice: Option<String>,
    #[cfg(test)]
    pub(super) pause_queue: bool,
}
impl std::fmt::Debug for State {
    /// Keep snapshots and derived meshes out of routine view-state logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZoneFills").field("queue", &self.queue).field("generation", &self.generation).finish()
    }
}
impl State {
    /// Revoke this owner's current and pending work after explicit removal, without joining.
    fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.requested = None;
        self.notice = None;
        self.queue.cancel();
    }

    /// Queue a previously validated shared command without starting engine work in the UI.
    fn submit_job(&mut self, job: FillJob) {
        self.requested = Some(job.source().clone());
        self.generation = self.generation.wrapping_add(1);
        self.notice = None;
        self.queue.submit(Request { id: self.generation, job });
    }
    /// Show active work or a current calculation failure in the existing board status surface.
    pub(super) fn status(&self) -> Option<&str> {
        if self.requested.is_none() {
            None
        } else if self.queue.busy() {
            Some("Filling copper zones")
        } else {
            self.notice.as_deref()
        }
    }
    /// Capture through the same engine preparation API used by explicit/headless refill.
    fn submit(&mut self, session: &Session, target: BoardTarget, refresh: bool) -> Result<(), String> {
        let job = session.prepare_zone_fill(target, refresh).map_err(|e| e.to_string())?;
        self.submit_job(job);
        Ok(())
    }

    /// Revoke obsolete work immediately and expose only a complete result with current source
    /// authority. Capacity failures may retry; geometry failures wait for an edit or explicit refill.
    fn poll(&mut self, session: &Session, target: Option<BoardTarget>, zones: bool, schedule: bool) -> (bool, bool) {
        let obsolete = self.requested.as_ref().is_some_and(|source| Some(source.target()) != target || !source.is_current(session));
        if (!zones || target.is_none() || obsolete) && self.requested.take().is_some() {
            self.queue.cancel();
        }
        if schedule
            && zones
            && self.requested.is_none()
            && let Some(target) = target
        {
            self.notice = self.submit(session, target, false).err();
        }
        #[cfg(test)]
        if self.pause_queue {
            return (self.queue.busy(), false);
        }
        let mut completed = false;
        if let Some(completion) = self.queue.poll()
            && completion.id == self.generation
            && Some(completion.source.target()) == target
            && completion.source.is_current(session)
        {
            // Canvas painting precedes this poll. Completion needs one more frame even when
            // the queue becomes idle and authored revision did not change.
            completed = true;
            let retryable = completion.retryable();
            self.notice = completion.report.err();
            if !retryable && let Some(error) = &self.notice {
                session.fail_zone_fill(&completion.source, error.clone());
            }
            if retryable {
                self.requested = None;
            }
        }
        (self.queue.busy() || (schedule && zones && target.is_some() && self.requested.is_none()), completed)
    }
}
impl crate::PcbApp {
    /// Remove pours through the shared engine command and immediately retire every view's
    /// in-flight work for that board. Other layers, zone outlines and authored history stay intact.
    pub(crate) fn queue_zone_unfill(&mut self, ctx: &egui::Context, params: &serde_json::Value) -> Result<serde_json::Value, CommandError> {
        let result = self.session.execute(pcbcraft_engine::UNFILL_ZONES, params)?;
        let target = self
            .session
            .project()
            .ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?
            .resolve_board(params.get("board").and_then(serde_json::Value::as_str))?;
        for view in self.views.all_mut().filter(|view| fill_target(view) == Some(target)) {
            view.board.fills.cancel();
        }
        self.repaint_editors(ctx);
        Ok(result)
    }

    /// Remove all derived pours on the focused board, retaining selectable authored outlines.
    pub(super) fn unfill_zones(&mut self, ctx: &egui::Context) {
        if let Some(target) = self.views.active.board.target {
            self.message = self.queue_zone_unfill(ctx, &serde_json::json!({"board":target.board})).err().map(|error| error.to_string());
        }
    }

    /// Live and GUI refill share engine validation/preparation while the view owns scheduling.
    fn submit_zone_refill(&mut self, params: &serde_json::Value) -> Result<PourDialog, CommandError> {
        let target = self
            .session
            .project()
            .ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?
            .resolve_board(params.get("board").and_then(serde_json::Value::as_str))?;
        let view = self
            .views
            .all_mut()
            .find(|v| fill_target(v) == Some(target))
            .ok_or_else(|| CommandError::Unavailable("Open the addressed board before refilling its zones.".into()))?;
        let job = self.session.prepare_zone_refill(params)?;
        let total = job.progress().total;
        view.board.fills.submit_job(job);
        Ok(PourDialog { view: view.id(), target, generation: view.board.fills.generation, started_at: None, completed: 0, total })
    }

    /// Queue a live refill on the addressed board view, the job the ribbon's Pour Copper submits,
    /// and return its pending fill status; a missing project or board view is refused.
    pub(crate) fn queue_zone_refill(&mut self, ctx: &egui::Context, params: &serde_json::Value) -> Result<serde_json::Value, CommandError> {
        let pour = self.submit_zone_refill(params)?;
        self.repaint_editors(ctx);
        self.session.zone_fill_status(pour.target)
    }
    /// Replace only derived fill; native files, undo and project dirty state remain unchanged.
    pub(super) fn refill_zones(&mut self, ctx: &egui::Context) {
        if let Some(target) = self.views.active.board.target {
            self.message = match self.submit_zone_refill(&serde_json::json!({"board":target.board})) {
                Ok(pour) => {
                    self.dialog = Dialog::CopperPour(pour);
                    self.repaint_editors(ctx);
                    None
                }
                Err(error) => Some(error.to_string()),
            };
        }
    }

    pub(super) fn copper_pour_host(&self) -> Option<HostId> {
        let Dialog::CopperPour(pour) = self.dialog else { return None };
        self.views.owner(pour.view)
    }

    /// Show only this request's progress and keep elapsed time advancing during kernel work.
    pub(super) fn copper_pour_dialog(&mut self, ctx: &egui::Context, mut pour: PourDialog) {
        let running = self.views.view(pour.view).map(|view| &view.board.fills).filter(|state| {
            state.generation == pour.generation
                && state.queue.busy()
                && state.requested.as_ref().is_some_and(|source| source.target() == pour.target && source.is_current(&self.session))
        });
        let Some(running) = running else { return };
        if let Some(progress) = running.queue.progress_for(pour.generation) {
            pour.completed = progress.completed;
        }
        let now = ctx.input(|input| input.time);
        let elapsed = (now - *pour.started_at.get_or_insert(now)).max(0.0) as u64;
        let fraction = pour.completed as f32 / pour.total.max(1) as f32;
        let mut cancel = false;
        let dismissed = pcbcraft_chrome::shell::dialog(ctx, "copper_pour", "Pouring copper", |ui| {
            ui.label(format!("{} of {} zones · {}:{:02} elapsed", pour.completed, pour.total, elapsed / 60, elapsed % 60));
            pcbcraft_chrome::controls::progress(ui, "copper_pour", fraction);
            cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", crate::dialog_target!("copper_pour", "cancel")).clicked();
        });
        if cancel || dismissed {
            self.cancel_copper_pour(ctx, pour.target);
        } else {
            self.dialog = Dialog::CopperPour(pour);
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
    }

    /// Revoke the current fill slot as well as the queued job. Otherwise a late worker
    /// or the automatic scheduler could publish a pour after the dialog has dismissed.
    pub(super) fn cancel_copper_pour(&mut self, ctx: &egui::Context, target: BoardTarget) {
        match self.queue_zone_unfill(ctx, &serde_json::json!({"board":target.board})) {
            Ok(_) => self.file_notice = Some("Copper pour canceled".into()),
            Err(error) => self.message = Some(error.to_string()),
        }
    }

    /// Automatic repours leave the canvas usable. Offer the same cancellation from
    /// the status bar even when a peer pane owns the work.
    pub(super) fn cancelable_pour(&mut self) -> Option<BoardTarget> {
        let target = fill_target(&self.views.active)?;
        self.views
            .all_mut()
            .any(|view| {
                let fills = &view.board.fills;
                fills.queue.busy() && fills.requested.as_ref().is_some_and(|source| source.target() == target && source.is_current(&self.session))
            })
            .then_some(target)
    }

    /// Automatic refill follows committed source changes, not pointer previews. Per-board
    /// deduplication limits new submissions; every view still drains its owned queue.
    pub(super) fn poll_zone_fills(&mut self, ctx: &egui::Context) {
        let mut owners = std::collections::BTreeMap::new();
        for view in self.views.all_mut() {
            if let Some(target) = fill_target(view)
                && view.board.fills.requested.as_ref().is_some_and(|source| source.target() == target && source.is_current(&self.session))
            {
                owners.entry(target).or_insert(view.id());
            }
        }
        let mut completed = false;
        for view in self.views.all_mut() {
            let target = fill_target(view);
            let schedule = target.is_some_and(|t| *owners.entry(t).or_insert(view.id()) == view.id());
            let zones = target.and_then(|t| self.session.project()?.board_view(t)).is_some_and(|v| !v.zones().is_empty() && v.zone_fill_enabled());
            let (busy, published) = view.board.fills.poll(&self.session, target, zones, schedule);
            completed |= published;
            if busy {
                ctx.request_repaint_after(std::time::Duration::from_millis(if view.board.fills.queue.busy() { 8 } else { 250 }));
            }
        }
        if completed {
            self.repaint_editors(ctx);
        }
    }
}

/// What the Pour Inspector temporarily emphasizes on the 2D canvas.
#[derive(Clone, Copy, Debug)]
pub(super) enum Highlight<'a> {
    /// Whole `(zone, layer)` pour highlight from the pour table.
    Pour(uuid::Uuid, uuid::Uuid),
    /// Single retained copper patch within its exact completed fill result.
    Island { identity: &'a pcbcraft_engine::board::fill::FillIdentity, zone: uuid::Uuid, layer: uuid::Uuid, zone_index: usize, island_index: usize },
}

/// Screen-space bounding rectangle covering a focused island's projected copper bounds, its
/// highlight halo stroke, and its optional verified copper-point marker on `canvas`.
pub(crate) fn island_painted_rect(
    camera: &Camera,
    canvas: egui::Rect,
    bounds_nm: [f64; 4],
    location: Option<Point>,
    screen_edges: &[[egui::Pos2; 2]],
) -> Option<egui::Rect> {
    let mut copper = egui::Rect::NOTHING;
    let [left, top, right, bottom] = bounds_nm;
    if left.is_finite() && top.is_finite() && right.is_finite() && bottom.is_finite() {
        let a = camera.screen(Point { x_nm: left.floor() as i64, y_nm: top.floor() as i64 }, canvas);
        let b = camera.screen(Point { x_nm: right.ceil() as i64, y_nm: bottom.ceil() as i64 }, canvas);
        copper = copper.union(egui::Rect::from_two_pos(a, b));
    }
    for &[a, b] in screen_edges {
        copper = copper.union(egui::Rect::from_two_pos(a, b));
    }
    let mut painted = if copper.is_finite() { copper.expand(pcbcraft_chrome::board::ISLAND_HIGHLIGHT_EDGE_PAD) } else { egui::Rect::NOTHING };
    if let Some(location) = location {
        let at = camera.screen(location, canvas);
        painted = painted.union(egui::Rect::from_center_size(at, egui::Vec2::splat(2.0 * pcbcraft_chrome::board::ISLAND_HIGHLIGHT_MARKER_RADIUS)));
    }
    painted.is_finite().then_some(painted)
}

/// Extract the exact boundary edges (outer contour and hole contours) of one triangulated
/// retained copper patch in board nanometres. Edges belonging to a single triangle lie on the
/// patch boundary; shared interior triangle edges cancel out.
pub(crate) fn island_boundary_edges(mesh: &pcbcraft_geometry::planar::DisplayMesh) -> Vec<[[f64; 2]; 2]> {
    let mut counts: std::collections::HashMap<(u32, u32), u32> = std::collections::HashMap::with_capacity(mesh.triangles.len() * 2);
    let len = mesh.vertices_nm.len() as u32;
    for &[a, b, c] in &mesh.triangles {
        if a >= len || b >= len || c >= len {
            continue;
        }
        for (u, v) in [(a, b), (b, c), (c, a)] {
            let key = if u < v { (u, v) } else { (v, u) };
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    let mut edges = Vec::new();
    for ((u, v), count) in counts {
        if count == 1 {
            edges.push([mesh.vertices_nm[u as usize], mesh.vertices_nm[v as usize]]);
        }
    }
    edges
}

/// One fill paint pass relative to the view's active layer. With `on_active` it covers only
/// zones on `active`; otherwise only the others, which is every zone when the view has no active
/// layer. With `dim_inactive` and an active layer, the zones off it are dimmed like other
/// inactive copper. When `highlighted` names a pour or single retained island from the Pour
/// Inspector, only that target is emphasized (and drawn even if its layer is hidden) while other
/// visible fills step back.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pass<'a> {
    pub(super) active: Option<uuid::Uuid>,
    pub(super) on_active: bool,
    pub(super) dim_inactive: bool,
    pub(super) highlighted: Option<Highlight<'a>>,
}

/// Paint only a ready fill of this exact source. Mesher triangles carry no electrical
/// authority; non-highlighted zones on hidden copper layers do not leak fill into the visible
/// canvas, while an explicitly highlighted pour or patch from the Pour Inspector is temporarily
/// shown over the hidden-layer filter.
///
/// The canvas calls this once per side of the active layer so active copper is painted last;
/// see [`Pass`] for which zones each call paints and when they are dimmed.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    p: &egui::Painter,
    rect: egui::Rect,
    camera: &Camera,
    view: BoardView<'_>,
    hidden: &BTreeSet<String>,
    appearance: &crate::board_appearance::Appearance,
    palette: Option<&std::collections::BTreeMap<uuid::Uuid, egui::Color32>>,
    pass: Pass<'_>,
    focus: Option<crate::board_appearance::CopperFocus<'_>>,
) -> BTreeSet<Pattern> {
    let mut patterns = BTreeSet::new();
    let Pass { active, on_active, dim_inactive, highlighted } = pass;
    let Some((live_identity, fill)) = view.completed_zone_fill_identity() else { return patterns };
    let active_highlight = match highlighted {
        Some(Highlight::Island { identity, zone, layer, zone_index, island_index })
            if *identity == live_identity
                && fill.zones.get(zone_index).is_some_and(|z| z.id == zone && z.layer == layer && island_index < z.islands.len()) =>
        {
            Some(Highlight::Island { identity, zone, layer, zone_index, island_index })
        }
        Some(Highlight::Pour(zone, layer)) => Some(Highlight::Pour(zone, layer)),
        _ => None,
    };
    let layers = view.layers();
    for (z, zone) in fill.zones.iter().enumerate() {
        let on = Some(zone.layer) == active;
        if on != on_active {
            continue;
        }
        let zone_hidden = hidden.contains(&zone.layer.to_string());
        let zone_has_highlight = match active_highlight {
            Some(Highlight::Pour(id, layer)) => id == zone.id && layer == zone.layer,
            Some(Highlight::Island { zone_index, .. }) => zone_index == z,
            None => false,
        };
        if zone_hidden && !zone_has_highlight {
            continue;
        }
        let Some(layer) = layers.iter().find(|l| l.id == zone.layer) else { continue };
        let base = palette.and_then(|palette| palette.get(&zone.net)).copied().unwrap_or_else(|| appearance.color(view, layer));
        let inactive = dim_inactive && !on && active.is_some();
        for (i, island) in zone.islands.iter().enumerate() {
            let is_highlighted = match active_highlight {
                Some(Highlight::Pour(id, layer)) => id == zone.id && layer == zone.layer,
                Some(Highlight::Island { zone_index, island_index, .. }) => zone_index == z && island_index == i,
                None => false,
            };
            if zone_hidden && !is_highlighted {
                continue;
            }
            let color = match (active_highlight, focus) {
                (Some(_), _) if is_highlighted => pcbcraft_chrome::board::copper_emphasis(base, Some(true)).gamma_multiply(0.58),
                (Some(_), _) => pcbcraft_chrome::board::copper_emphasis(base.gamma_multiply(0.32), Some(false)),
                (None, Some(focus)) => {
                    let ink = pcbcraft_chrome::board::copper_emphasis(base, inactive.then_some(false));
                    pcbcraft_chrome::board::copper_emphasis(ink, Some(focus.contains_zone(zone.net))).gamma_multiply(0.32)
                }
                (None, None) => pcbcraft_chrome::board::copper_emphasis(base.gamma_multiply(0.32), inactive.then_some(false)),
            };
            let dimmed = active_highlight.map_or(inactive, |_| !is_highlighted);
            let warning_ink = pcbcraft_chrome::board::copper_emphasis(egui::Color32::WHITE, dimmed.then_some(false))
                .gamma_multiply(if is_highlighted { 0.90 } else { 0.66 });
            let mut mesh = egui::Mesh::default();
            mesh.vertices = island
                .mesh
                .vertices_nm
                .iter()
                .map(|at| egui::epaint::Vertex {
                    pos: camera.screen(Point { x_nm: at[0].round() as i64, y_nm: at[1].round() as i64 }, rect),
                    uv: egui::epaint::WHITE_UV,
                    color,
                })
                .collect();
            mesh.indices = island.mesh.triangles.iter().flatten().copied().collect();
            let status = fill.island_connectivity(z, i).map_or(pcbcraft_engine::board::fill::IslandStatus::Unknown, |info| info.status);
            if let Some(pattern) = Pattern::for_status(status) {
                p.add(egui::Shape::mesh(mesh.clone()));
                pattern.paint(p, mesh, camera.mirrored(), warning_ink);
                patterns.insert(pattern);
            } else {
                p.add(egui::Shape::mesh(mesh));
            }
        }
    }
    patterns
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    /// Changing which pane is first must not strand the previous owner's ready result or failure.
    #[test]
    fn switching_active_view_drains_every_owned_fill_queue() {
        for failure in [false, true] {
            let mut h = crate::tests::fill_harness();
            let ctx = egui::Context::default();
            let app = h.state_mut();
            let original = app.views.active.id();
            app.split_editors(&ctx, true);
            let peer = app.views.all_mut().find(|v| v.id() != original).unwrap().id();
            let target = app.views.view(original).unwrap().board.target.unwrap();
            app.views.view_mut(peer).unwrap().board.target = Some(target);
            if failure {
                let drawings: Vec<_> = app.session.project().unwrap().board_view(target).unwrap().drawings().iter().map(|d| d.id).collect();
                for drawing in drawings {
                    app.session
                        .apply(pcbcraft_engine::DELETE_DRAWING, &json!({"drawing":drawing,"expected_revision":app.session.revision()}))
                        .unwrap();
                }
            }
            let job = app.session.prepare_zone_fill(target, true).unwrap();
            app.views.view_mut(original).unwrap().board.fills.submit_job(job);
            app.views.bind(peer);
            let before = app.views.view(original).unwrap().board.fills.queue.completed;
            for _ in 0..32 {
                app.poll_zone_fills(&ctx);
                if !app.views.view(original).unwrap().board.fills.queue.busy() {
                    break;
                }
            }
            let old = &app.views.view(original).unwrap().board.fills;
            assert!(!old.queue.busy(), "non-first owner remains pending");
            assert!(old.queue.completed > before);
            assert_eq!(old.notice.is_some(), failure);
            let peer_fills = &mut app.views.view_mut(peer).unwrap().board.fills;
            assert_eq!(peer_fills.queue.completed, 0, "focus changes must not duplicate current-source work");
            assert!(!peer_fills.poll(&app.session, Some(target), true, false).0, "an idle peer must not request another frame");
        }
    }
}
