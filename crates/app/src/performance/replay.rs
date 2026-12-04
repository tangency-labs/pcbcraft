//! Deterministic input frames through PcbApp, with state assertions to reject missed gestures.
use super::{Artifact, Result, fixture, timed};
use crate::{PcbApp, editor_view::Workspace};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, pos2, vec2};
use pcbcraft_engine::{
    board::{
        setup::{LayerPurpose, Side},
        track::MOVE_TRACKS,
    },
    persistence::{decode_packed, encode_packed},
    schematic::Point,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub(super) const WARMUP: usize = 8;
/// Stable identity for the exact versioned route, reversal, layer, cancellation and edit steps.
pub(super) const STANDARD_TRACE_ID: &str = "route-reverse-layer-cancel-edit-v1";
/// Stable identity for full-capacity boards where adding a track/via must be refused cleanly.
pub(super) const ENVELOPE_TRACE_ID: &str = "route-reverse-capacity-cancel-edit-v1";
pub(super) const SHOVE_TRACE_ID: &str = "route-shove-preview-cancel-commit-v1";
pub(super) const HELD_DRAG_TRACE_ID: &str = "held-track-drag-preview-cancel-commit-v1";
pub(super) const COMMIT_TRACE_ID: &str = "route-contact-commit-history-v1";
/// Pooled UI frame samples from runtime-validated active-route pointer moves that reverse direction.
/// Kept outside the `replay.{id}.*` per-step namespace so no trace step ID can collide with it.
pub(super) const ROUTE_REVERSAL_METRIC: &str = "aggregate.route_reversal.ui";

/// One 60 Hz logical input frame; wall-clock measurements do not sleep to simulate pacing.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Step {
    pub(super) id: String,
    action: Action,
    pub(super) routing_after: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Key { key: ReplayKey, pressed: bool },
    Pointer { at: Point, pressed: Option<bool> },
    SharedEdit,
    Contact { target: bool, pressed: Option<bool> },
    ContactPreview,
    HistoryCheck,
    SelectShove,
    ShovePreview,
    ShoveHistory,
    HeldDragHistory,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReplayKey {
    Route,
    Cancel,
    BackLayer,
    Finish,
}
impl ReplayKey {
    /// Map stable trace vocabulary to production keyboard events.
    fn egui(self) -> Key {
        match self {
            Self::Route => Key::X,
            Self::Cancel => Key::Escape,
            Self::BackLayer => Key::PageDown,
            Self::Finish => Key::Enter,
        }
    }
}
impl Step {
    /// Press/release pairs must not be stretched by GPU readback: a slow adapter could
    /// otherwise turn an ordinary click into a long press. Capture releases and moves.
    pub(super) fn capture_after(&self) -> bool {
        !matches!(
            self.action,
            Action::Key { pressed: true, .. } | Action::Pointer { pressed: Some(true), .. } | Action::Contact { pressed: Some(true), .. }
        )
    }

    /// Short companion trace: connect a saved airwire through real pointer input, then
    /// check exact one-step undo/redo and reopen outside the commit timing boundary.
    pub(super) fn commit() -> Vec<Self> {
        let mut steps = Vec::new();
        for pressed in [true, false] {
            steps.push(Self {
                id: format!("arm.{}", if pressed { "down" } else { "up" }),
                action: Action::Key { key: ReplayKey::Route, pressed },
                routing_after: false,
            });
        }
        for pressed in [true, false] {
            steps.push(Self {
                id: format!("contact.start.{}", if pressed { "down" } else { "up" }),
                action: Action::Contact { target: false, pressed: Some(pressed) },
                routing_after: !pressed,
            });
        }
        steps.push(Self { id: "contact.preview".into(), action: Action::ContactPreview, routing_after: true });
        for pressed in [true, false] {
            steps.push(Self {
                id: format!("contact.commit.{}", if pressed { "down" } else { "up" }),
                action: Action::Contact { target: true, pressed: Some(pressed) },
                routing_after: pressed,
            });
        }
        steps.push(Self { id: "commit.history".into(), action: Action::HistoryCheck, routing_after: false });
        for pressed in [true, false] {
            steps.push(Self {
                id: format!("exit.{}", if pressed { "down" } else { "up" }),
                action: Action::Key { key: ReplayKey::Cancel, pressed },
                routing_after: false,
            });
        }
        steps
    }

    /// Exercise a real shove preview, cancellation and one atomic commit using saved geometry.
    pub(super) fn shove() -> Vec<Self> {
        let start = Point { x_nm: -58_000_000, y_nm: -18_000_000 };
        let target = Point { x_nm: -52_000_000, y_nm: -19_900_000 };
        let mut steps = vec![Self { id: "shove.mode".into(), action: Action::SelectShove, routing_after: false }];
        let key = |steps: &mut Vec<Self>, id: &str, key: ReplayKey, routing_after| {
            for pressed in [true, false] {
                steps.push(Self { id: format!("{id}.{}", if pressed { "down" } else { "up" }), action: Action::Key { key, pressed }, routing_after });
            }
        };
        key(&mut steps, "arm", ReplayKey::Route, false);
        for attempt in ["cancel", "commit"] {
            for pressed in [true, false] {
                steps.push(Self {
                    id: format!("shove.{attempt}.start.{}", if pressed { "down" } else { "up" }),
                    action: Action::Pointer { at: start, pressed: Some(pressed) },
                    routing_after: !pressed,
                });
            }
            steps.push(Self { id: format!("shove.{attempt}.preview"), action: Action::ShovePreview, routing_after: true });
            if attempt == "cancel" {
                key(&mut steps, "cancel", ReplayKey::Cancel, false);
            } else {
                for pressed in [true, false] {
                    steps.push(Self {
                        id: format!("shove.vertex.{}", if pressed { "down" } else { "up" }),
                        action: Action::Pointer { at: target, pressed: Some(pressed) },
                        routing_after: true,
                    });
                }
                key(&mut steps, "shove.finish", ReplayKey::Finish, false);
                steps.push(Self { id: "shove.history".into(), action: Action::ShoveHistory, routing_after: false });
            }
        }
        key(&mut steps, "exit", ReplayKey::Cancel, false);
        steps
    }

    /// Hold a single track, wait for its validated shove, then cancel or release it.
    pub(super) fn held_drag() -> Vec<Self> {
        let pickup = Point { x_nm: -55_000_000, y_nm: -18_000_000 };
        let target = Point { x_nm: -55_000_000, y_nm: -19_900_000 };
        let mut steps = vec![Self { id: "drag.mode".into(), action: Action::SelectShove, routing_after: false }];
        for attempt in ["cancel", "commit"] {
            steps.push(Self {
                id: format!("drag.{attempt}.down"),
                action: Action::Pointer { at: pickup, pressed: Some(true) },
                routing_after: false,
            });
            steps.push(Self { id: format!("drag.{attempt}.preview"), action: Action::Pointer { at: target, pressed: None }, routing_after: false });
            if attempt == "cancel" {
                for pressed in [true, false] {
                    steps.push(Self {
                        id: if pressed { "cancel.down" } else { "cancel.up" }.into(),
                        action: Action::Key { key: ReplayKey::Cancel, pressed },
                        routing_after: false,
                    });
                }
            }
            steps.push(Self { id: format!("drag.{attempt}.up"), action: Action::Pointer { at: target, pressed: Some(false) }, routing_after: false });
        }
        steps.push(Self { id: "drag.history".into(), action: Action::HeldDragHistory, routing_after: false });
        steps
    }

    /// Versioned reversal, layer-transition, cancellation and concurrent-edit authority trace.
    pub(super) fn standard() -> Vec<Self> {
        Self::route_trace("layer")
    }

    /// Versioned full-capacity reversal, refused-transition, cancellation and concurrent-edit trace.
    pub(super) fn envelope() -> Vec<Self> {
        Self::route_trace("capacity")
    }

    /// Shared interactive route/reversal/cancellation/shared-edit trace with an explicit
    /// layer-transition or capacity-refusal step identity.
    fn route_trace(transition: &str) -> Vec<Self> {
        let mut trace = Vec::new();
        let key = |trace: &mut Vec<Self>, id: &str, key: ReplayKey, routing_after: bool| {
            for pressed in [true, false] {
                trace.push(Self { id: format!("{id}.{}", if pressed { "down" } else { "up" }), action: Action::Key { key, pressed }, routing_after });
            }
        };
        let pointer = |trace: &mut Vec<Self>, id: &str, x: i64, pressed: Option<bool>, routing_after: bool| {
            trace.push(Self { id: id.into(), action: Action::Pointer { at: Point { x_nm: x, y_nm: -5_080_000 }, pressed }, routing_after })
        };
        key(&mut trace, "arm", ReplayKey::Route, false);
        pointer(&mut trace, "start.down", 0, Some(true), false);
        pointer(&mut trace, "start.up", 0, Some(false), true);
        for (i, x) in [2_540_000, 5_080_000, 7_620_000, 5_080_000, 2_540_000, 7_620_000].into_iter().enumerate() {
            pointer(&mut trace, &format!("reverse.{i}"), x, None, true);
        }
        key(&mut trace, transition, ReplayKey::BackLayer, true);
        key(&mut trace, "cancel", ReplayKey::Cancel, false);
        // Wait beyond the double-click interval in logical time before starting a new route.
        for i in 0..30 {
            pointer(&mut trace, &format!("idle.{i}"), 0, None, false);
        }
        pointer(&mut trace, "restart.down", 0, Some(true), false);
        pointer(&mut trace, "restart.up", 0, Some(false), true);
        pointer(&mut trace, "pending", 5_080_000, None, true);
        trace.push(Self { id: "shared-edit".into(), action: Action::SharedEdit, routing_after: false });
        key(&mut trace, "exit", ReplayKey::Cancel, false);
        trace
    }
}

/// Paint and tessellate a real editor frame. These CPU boundaries exclude event-loop waits,
/// renderer submission, compositor presentation and physical visibility.
fn frame(app: &mut PcbApp, ctx: &egui::Context, events: Vec<Event>, number: usize, samples: &mut BTreeMap<String, Vec<f64>>, id: &str) -> f64 {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1400.0, 900.0))),
        time: Some(number as f64 / 60.0),
        focused: true,
        events,
        ..Default::default()
    };
    let start = super::clock_ms();
    let mut output = ctx.run_ui(input, |ui| app.frame(ui));
    let ui_ms = super::clock_ms() - start;
    samples.entry(format!("replay.{id}.ui")).or_default().push(ui_ms);
    output.textures_delta.clear();
    timed(samples, &format!("replay.{id}.tessellate"), || std::hint::black_box(ctx.tessellate(output.shapes, output.pixels_per_point)));
    ui_ms
}

/// Track contiguous active-route pointer moves in the screen coordinates delivered to egui.
/// Emit their UI frame samples only when the pointer reverses direction.
#[derive(Default)]
struct RouteReversalTracker {
    prev_point: Option<Pos2>,
    prev_delta: Option<Vec2>,
    reversed: bool,
    ui_samples: Vec<f64>,
}

impl RouteReversalTracker {
    fn flush(&mut self, samples: &mut BTreeMap<String, Vec<f64>>) {
        if self.reversed && !self.ui_samples.is_empty() {
            samples.entry(ROUTE_REVERSAL_METRIC.into()).or_default().append(&mut self.ui_samples);
        } else {
            self.ui_samples.clear();
        }
        self.prev_point = None;
        self.prev_delta = None;
        self.reversed = false;
    }

    fn observe(
        &mut self,
        was_routing: bool,
        now_routing: bool,
        pointer: Option<(Pos2, Option<bool>)>,
        ui_ms: f64,
        samples: &mut BTreeMap<String, Vec<f64>>,
    ) {
        match (was_routing, now_routing, pointer) {
            (false, true, Some((position, _))) => {
                self.flush(samples);
                self.prev_point = Some(position);
            }
            (true, true, Some((position, None))) => {
                if let Some(prev) = self.prev_point {
                    let delta = position - prev;
                    if delta != Vec2::ZERO {
                        if let Some(previous) = self.prev_delta
                            && delta.dot(previous) < 0.0
                        {
                            self.reversed = true;
                        }
                        self.prev_delta = Some(delta);
                        self.ui_samples.push(ui_ms);
                    }
                }
                self.prev_point = Some(position);
            }
            _ => self.flush(samples),
        }
    }
}

/// Physical contacts and publication baseline, captured only for contact-dependent traces.
struct Contacts {
    points: [Point; 2],
    airwires: usize,
    original_tracks: std::collections::BTreeSet<uuid::Uuid>,
}

/// Whether an engine message is the documented board track/via capacity refusal.
fn is_capacity_refusal(message: &str) -> bool {
    message.contains("at most") && (message.contains("track segments") || message.contains("vias"))
}

/// Shared trace driver for CPU replay and actual native/browser windows. Every input
/// has the same production state assertions, regardless of the rendering integration.
pub(super) struct Driver {
    original: Vec<u8>,
    revision: u64,
    edits: u64,
    track: uuid::Uuid,
    top: String,
    contacts: Option<Contacts>,
    refusal: Option<String>,
}

impl Driver {
    /// Restore canonical bytes and the addressed board, without restoring user preferences.
    /// Resolve airwires only for contact-dependent actions; other traces need no connection.
    pub(super) fn prepare(artifact: &Artifact) -> Result<(PcbApp, Self)> {
        let mut app = PcbApp::default();
        app.session.open_snapshot(decode_packed(&artifact.project)?.project);
        app.views.active.bind_opened_project(&app.session);
        app.views.active.switch(Workspace::Board, &app.session);
        let source = app.session.snapshot().ok_or("missing replay project")?;
        let board = source.board_view(artifact.board).ok_or("missing replay board")?;
        let top = board
            .setup()
            .and_then(|s| s.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)))
            .ok_or("missing copper")?
            .id
            .to_string();
        let track = board.tracks().first().ok_or("missing replay track")?.id.to_owned();
        app.views.active.board.active_layer = Some(top.clone());
        app.views.active.filters_open = false;
        app.views.active.camera.center_on(if matches!(artifact.trace_id.as_str(), SHOVE_TRACE_ID | HELD_DRAG_TRACE_ID) {
            Point { x_nm: -55_000_000, y_nm: -20_000_000 }
        } else {
            Point { x_nm: 10_160_000, y_nm: 0 }
        });
        if artifact.trace_id == HELD_DRAG_TRACE_ID {
            app.views.active.camera.set_snap_nm(100_000);
        }
        let contacts =
            if artifact.trace.iter().any(|step| matches!(step.action, Action::Contact { .. } | Action::ContactPreview | Action::HistoryCheck)) {
                let lines = board.ratsnest()?.lines;
                // Legacy center-only pad markers are not conductive copper. Choose the first saved
                // airwire with physical copper at both ends, without consulting solve results.
                let physical: Vec<_> = board.footprints().flat_map(|f| f.pads).filter(|p| p.copper.is_some()).map(|p| p.center).collect();
                let first = lines
                    .iter()
                    .find(|line| physical.contains(&line.from.position) && physical.contains(&line.to.position))
                    .ok_or("missing supported replay connection")?;
                Some(Contacts {
                    points: [first.from.position, first.to.position],
                    airwires: lines.len(),
                    original_tracks: board.tracks().iter().map(|track| track.id).collect(),
                })
            } else {
                None
            };
        let original = encode_packed(source)?;
        let revision = app.session.revision();
        Ok((app, Self { original, revision, edits: 0, track, top, contacts, refusal: None }))
    }

    /// Translate one addressed trace action; shared edits use the revision-checked command path.
    pub(super) fn input(
        &mut self,
        app: &mut PcbApp,
        artifact: &Artifact,
        index: usize,
        samples: &mut BTreeMap<String, Vec<f64>>,
    ) -> Result<Vec<Event>> {
        let step = artifact.trace.get(index).ok_or("trace index outside artifact")?;
        let mut events = Vec::new();
        match &step.action {
            Action::Key { key, pressed } => {
                if matches!(key, ReplayKey::Finish) && *pressed {
                    self.edits += 1;
                }
                events.push(Event::Key { key: key.egui(), physical_key: None, pressed: *pressed, repeat: false, modifiers: Modifiers::NONE })
            }
            Action::Pointer { at, pressed } => {
                if step.id == "drag.commit.up" {
                    self.edits += 1;
                }
                events = Self::pointer(app, *at, *pressed)?;
            }
            Action::Contact { target, pressed } => {
                let contacts = self.contacts.as_ref().ok_or("contact input has no captured connection")?;
                events = Self::pointer(app, contacts.points[usize::from(*target)], *pressed)?;
                if *target && *pressed == Some(false) {
                    self.edits += 1;
                }
            }
            Action::ContactPreview => {
                let [from, to] = self.contacts.as_ref().ok_or("contact preview has no captured connection")?.points;
                events = Self::pointer(app, Point { x_nm: (from.x_nm + to.x_nm) / 2, y_nm: (from.y_nm + to.y_nm) / 2 - 1_270_000 }, None)?;
            }
            Action::HistoryCheck => {
                let contacts = self.contacts.as_ref().ok_or("contact history has no captured connection")?;
                let source = app.session.snapshot().ok_or("missing committed project")?;
                let board = source.board_view(artifact.board).ok_or("missing committed board")?;
                let added: std::collections::BTreeSet<_> =
                    board.tracks().iter().filter(|t| !contacts.original_tracks.contains(&t.id)).map(|t| t.id.to_string()).collect();
                if added.is_empty() || board.ratsnest()?.lines.len() >= contacts.airwires {
                    return Err("commit did not connect the saved airwire".into());
                }
                let report = board.check_design(board.effective_rules().values);
                if report.violations.iter().any(|v| {
                    matches!(
                        v.kind,
                        pcbcraft_engine::board::drc::Kind::Clearance
                            | pcbcraft_engine::board::drc::Kind::Short
                            | pcbcraft_engine::board::drc::Kind::TrackWidth
                            | pcbcraft_engine::board::drc::Kind::EdgeClearance
                            | pcbcraft_engine::board::drc::Kind::OutsideBoard
                    ) && v.items.iter().any(|id| added.contains(id))
                }) {
                    return Err("committed route fails full physical DRC".into());
                }
                let committed = encode_packed(source)?;
                if encode_packed(decode_packed(&committed)?.project)? != committed {
                    return Err("committed route did not reopen exactly".into());
                }
                app.session.apply("edit.undo", &json!({})).map_err(|e| e.to_string())?;
                if encode_packed(app.session.snapshot().ok_or("missing undo project")?)? != self.original {
                    return Err("one undo did not restore the original project".into());
                }
                app.session.apply("edit.redo", &json!({})).map_err(|e| e.to_string())?;
                if encode_packed(app.session.snapshot().ok_or("missing redo project")?)? != committed {
                    return Err("redo did not restore committed bytes".into());
                }
                self.edits += 2;
            }
            Action::SelectShove => {
                if !app.views.active.board.tracks.select_mode(pcbcraft_engine::board::route::Mode::Shove) {
                    return Err("could not select shove mode".into());
                }
                app.views.active.board.tracks.drag_policy = crate::board_tracks::DragPolicy::Route(pcbcraft_engine::board::route::Mode::Shove);
            }
            Action::ShovePreview => events = Self::pointer(app, Point { x_nm: -52_000_000, y_nm: -19_900_000 }, None)?,
            Action::ShoveHistory => {
                super::shove::verify_replay(&mut app.session, &self.original, artifact.board)?;
                self.edits += 2;
            }
            Action::HeldDragHistory => {
                super::shove::verify_held_drag_replay(&mut app.session, &self.original, artifact.board)?;
                self.edits += 2;
            }
            Action::SharedEdit => {
                if !app.views.active.board.tracks.routing() {
                    return Err("shared edit needs a pending route".into());
                }
                timed(samples, "replay.shared-edit.command", || {
                    fixture::apply(
                        &mut app.session,
                        MOVE_TRACKS,
                        json!({"board":artifact.board.board,"tracks":[self.track],"dx_nm":0,"dy_nm":100_000}),
                    )
                })?;
                self.edits += 1;
            }
        }
        Ok(events)
    }

    /// Resolve a board point through the real canvas, refusing clipped diagnostic input.
    fn pointer(app: &PcbApp, at: Point, pressed: Option<bool>) -> Result<Vec<Event>> {
        let rect = app.views.active.camera.performance_rect.ok_or("board canvas was not painted")?;
        let pos = app.views.active.camera.screen(at, rect);
        if !rect.contains(pos) {
            return Err("trace point is outside canvas".into());
        }
        let mut events = vec![Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        Ok(events)
    }

    /// Reserve exactly one shared edit for delivery through the actual native MCP transport.
    /// The normal frame path owns execution and revision invalidation while the client waits.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn remote_request(&mut self, app: &PcbApp, artifact: &Artifact, index: usize) -> Result<Option<serde_json::Value>> {
        let step = artifact.trace.get(index).ok_or("trace index outside artifact")?;
        if !matches!(step.action, Action::SharedEdit) {
            return Ok(None);
        }
        if !app.views.active.board.tracks.routing() {
            return Err("remote edit needs a pending route".into());
        }
        self.edits += 1;
        Ok(Some(json!({"method":"engine.execute","params":{"command":MOVE_TRACKS,"inspect":false,
            "params":{"board":artifact.board.board,"tracks":[self.track],"dx_nm":0,"dy_nm":100_000,"expected_revision":app.session.revision()}}})))
    }

    /// Wait for validated layer/preview results and committed revision in their respective
    /// trace steps. Other actions assert state on the first accepted pass.
    pub(super) fn pending(&self, app: &PcbApp, artifact: &Artifact, index: usize) -> bool {
        match artifact.trace.get(index).map(|step| step.id.as_str()) {
            Some("layer.down" | "layer.up" | "capacity.down" | "capacity.up") => app.views.active.board.tracks.committing(),
            Some("shove.cancel.preview" | "shove.commit.preview") => {
                app.message.is_none() && app.views.active.board.tracks.preparation_status().as_deref() != Some("Route prepared")
            }
            Some("drag.cancel.preview" | "drag.commit.preview") => app.message.is_none() && !app.views.active.board.tracks.held_drag_previewed(),
            Some("shove.vertex.up") => app.message.is_none() && app.views.active.board.tracks.committing(),
            Some("shove.finish.down" | "shove.finish.up") => app.message.is_none() && app.session.revision() < self.revision + self.edits,
            Some("contact.preview") => {
                app.message.is_none() && app.views.active.board.tracks.preparation_status().as_deref() != Some("Route prepared")
            }
            Some("contact.commit.up" | "drag.commit.up") => app.message.is_none() && app.session.revision() < self.revision + self.edits,
            _ => false,
        }
    }

    /// Drive a pending validation/publication step until settled or bounded out.
    /// No input is repeated, and the normal final layer/cancellation assertions still apply.
    fn settle(
        &self,
        app: &mut PcbApp,
        ctx: &egui::Context,
        artifact: &Artifact,
        index: usize,
        frame_id: &mut usize,
        samples: &mut BTreeMap<String, Vec<f64>>,
    ) -> Result<()> {
        let id = &artifact.trace.get(index).ok_or("trace index outside artifact")?.id;
        if !matches!(
            id.as_str(),
            "layer.down"
                | "layer.up"
                | "capacity.down"
                | "capacity.up"
                | "contact.preview"
                | "contact.commit.up"
                | "shove.cancel.preview"
                | "shove.commit.preview"
                | "shove.vertex.up"
                | "shove.finish.down"
                | "shove.finish.up"
                | "drag.cancel.preview"
                | "drag.commit.preview"
                | "drag.commit.up"
        ) {
            return Ok(());
        }
        #[cfg(not(test))]
        let started = super::clock_ms();
        let mut settling = BTreeMap::new();
        for _ in 0..10_000 {
            if !self.pending(app, artifact, index) {
                break;
            }
            #[cfg(not(test))]
            if super::clock_ms() - started > 30_000. {
                return Err("route validation did not settle within thirty seconds".into());
            }
            #[cfg(test)]
            if app.views.active.board.tracks.route_queue_busy() {
                app.poll_route_previews();
                app.poll_copper_preparations(ctx);
                continue;
            }
            frame(app, ctx, Vec::new(), *frame_id, &mut settling, &format!("settle.{id}"));
            *frame_id += 1;
            #[cfg(all(not(target_arch = "wasm32"), not(test)))]
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        if self.pending(app, artifact, index) {
            return Err("route validation exceeded its frame bound".into());
        }
        for suffix in ["ui", "tessellate"] {
            let key = format!("replay.settle.{id}.{suffix}");
            let total = settling.remove(&key).map_or(0., |values| values.into_iter().sum());
            samples.entry(key).or_default().push(total);
        }
        Ok(())
    }

    /// Reject missed routing input, ineffective layer changes and cancellation that authors data.
    pub(super) fn verify(&mut self, app: &PcbApp, artifact: &Artifact, index: usize) -> Result<()> {
        let step = artifact.trace.get(index).ok_or("trace index outside artifact")?;
        if app.views.active.board.tracks.routing() != step.routing_after {
            return Err(format!("{}: route state mismatch (input may have missed canvas)", step.id));
        }
        if matches!(step.id.as_str(), "capacity.down" | "capacity.up") {
            if app.views.active.board.active_layer.as_deref() != Some(self.top.as_str()) {
                return Err("capacity refusal unexpectedly changed the route layer".into());
            }
            let Some(message) = app.message.as_deref() else {
                return Err(format!("{}: expected capacity refusal message", step.id));
            };
            if !is_capacity_refusal(message) {
                return Err(format!("{}: unexpected refusal: {message}", step.id));
            }
            if let Some(previous) = self.refusal.as_deref() {
                if previous != message {
                    return Err(format!("{}: refusal changed from {previous} to {message}", step.id));
                }
            } else {
                self.refusal = Some(message.to_owned());
            }
        } else {
            if let Some(message) = app.message.as_deref()
                && self.refusal.as_deref() != Some(message)
            {
                return Err(format!("{}: {message}", step.id));
            }
            if matches!(step.id.as_str(), "layer.down" | "layer.up") && app.views.active.board.active_layer.as_deref() == Some(&self.top) {
                return Err("layer key did not change the route layer".into());
            }
        }
        if matches!(step.id.as_str(), "shove.cancel.preview" | "shove.commit.preview" | "drag.cancel.preview" | "drag.commit.preview")
            && (app.views.active.board.tracks.displacement_preview() == 0
                || app.views.active.board.tracks.preparation_status().as_deref() != Some("Route prepared"))
        {
            return Err("shove preview did not displace and validate its original track".into());
        }
        if step.id == "shove.finish.up" && app.session.revision() != self.revision + self.edits {
            return Err("shove did not publish exactly once".into());
        }
        if step.id == "contact.preview" && app.views.active.board.tracks.preparation_status().as_deref() != Some("Route prepared") {
            return Err("preview did not finish validated preparation".into());
        }
        if matches!(step.id.as_str(), "contact.commit.up" | "drag.commit.up") && app.session.revision() != self.revision + self.edits {
            return Err("route did not publish exactly one revision".into());
        }
        if matches!(step.id.as_str(), "cancel.up" | "drag.cancel.up")
            && encode_packed(app.session.snapshot().ok_or("missing project after cancel")?)? != self.original
        {
            return Err("cancel published authored changes".into());
        }
        Ok(())
    }

    /// Require exactly the trace's shared edits and no stranded route at completion.
    pub(super) fn finish(&self, app: &PcbApp) -> Result<()> {
        if app.session.revision() != self.revision + self.edits || app.views.active.board.tracks.busy() {
            return Err("replay ended with unexpected edits or an active tool".into());
        }
        Ok(())
    }
}

/// Warm fonts/layout, then replay the versioned trace through the real editor CPU path.
pub(super) fn run(artifact: &Artifact, samples: &mut BTreeMap<String, Vec<f64>>) -> Result<()> {
    let (mut app, mut driver) = Driver::prepare(artifact)?;
    let ctx = egui::Context::default();
    pcbcraft_chrome::install(&ctx);
    let mut warmup = BTreeMap::new();
    for i in 0..WARMUP {
        frame(&mut app, &ctx, Vec::new(), i, &mut warmup, "warmup");
    }
    let mut frame_id = WARMUP;
    let mut reversal = RouteReversalTracker::default();
    for (index, step) in artifact.trace.iter().enumerate() {
        let was_routing = app.views.active.board.tracks.routing();
        let events = driver.input(&mut app, artifact, index, samples)?;
        let pointer = match (&step.action, events.first()) {
            (Action::Pointer { pressed, .. }, Some(Event::PointerMoved(position))) => Some((*position, *pressed)),
            _ => None,
        };
        let ui_ms = frame(&mut app, &ctx, events, frame_id, samples, &step.id);
        frame_id += 1;
        driver.settle(&mut app, &ctx, artifact, index, &mut frame_id, samples)?;
        driver.verify(&app, artifact, index)?;
        reversal.observe(was_routing, app.views.active.board.tracks.routing(), pointer, ui_ms, samples);
    }
    reversal.flush(samples);
    driver.finish(&app)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// No-contact replays need only front copper and an editable track. The fixture's
    /// native bytes come from commands; contact traces still reject its absent airwires.
    #[test]
    fn review408_noncontact_traces_do_not_require_airwires() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        fixture::apply(&mut session, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"board":target.board,"copper_layers":2})).unwrap();
        let layer = session
            .project()
            .unwrap()
            .board_view(target)
            .unwrap()
            .layers()
            .into_iter()
            .find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front))
            .unwrap()
            .id;
        fixture::apply(
            &mut session,
            pcbcraft_engine::ADD_TRACKS,
            json!({"board":target.board,"layer":layer,"width_nm":250000,"points":[{"x_nm":50000000,"y_nm":0},{"x_nm":51000000,"y_nm":0}]}),
        )
        .unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        assert_eq!(board.ratsnest().unwrap_err(), "board has no accepted connectivity");
        let mut artifact = super::super::load_artifact(include_str!("../../../../tools/performance/fixtures/reference-v1.json")).unwrap();
        artifact.board = target;
        artifact.project = encode_packed(session.snapshot().unwrap()).unwrap();
        artifact.project_sha256 = super::super::digest(&artifact.project);
        run(&artifact, &mut BTreeMap::new()).unwrap();
        artifact.trace_id = "custom-idle-v1".into();
        artifact.trace = vec![Step {
            id: "idle".into(),
            action: Action::Pointer { at: Point { x_nm: 0, y_nm: -5_080_000 }, pressed: None },
            routing_after: false,
        }];
        run(&artifact, &mut BTreeMap::new()).unwrap();
        artifact.trace = Step::commit();
        assert_eq!(Driver::prepare(&artifact).err().as_deref(), Some("board has no accepted connectivity"));
    }

    /// Real renderers can take longer than a click threshold between passes. Deliver paired
    /// press/release events together and still require route, layer, cancel and shared-edit checks.
    #[test]
    fn atomic_input_pairs_keep_route_and_commit_traces_correct() {
        for commit in [false, true] {
            let mut artifact = super::super::load_artifact(&super::super::generate("reference-v1", "test").unwrap()).unwrap();
            if commit {
                artifact.trace_id = COMMIT_TRACE_ID.into();
                artifact.trace = Step::commit();
            }
            let (mut app, mut driver) = Driver::prepare(&artifact).unwrap();
            let ctx = egui::Context::default();
            ctx.options_mut(|options| options.max_passes = std::num::NonZeroUsize::MIN);
            pcbcraft_chrome::install(&ctx);
            let mut samples = BTreeMap::new();
            for i in 0..WARMUP {
                frame(&mut app, &ctx, Vec::new(), i, &mut samples, "warmup");
            }
            let mut index = 0;
            let mut frame_id = WARMUP;
            while index < artifact.trace.len() {
                let mut events = driver.input(&mut app, &artifact, index, &mut samples).unwrap();
                if !artifact.trace[index].capture_after() {
                    index += 1;
                    events.extend(driver.input(&mut app, &artifact, index, &mut samples).unwrap());
                }
                frame(&mut app, &ctx, events, frame_id, &mut samples, &artifact.trace[index].id);
                frame_id += 1;
                driver.settle(&mut app, &ctx, &artifact, index, &mut frame_id, &mut samples).unwrap();
                driver.verify(&app, &artifact, index).unwrap();
                index += 1;
            }
            driver.finish(&app).unwrap();
        }
    }

    /// Full-capacity `envelope-v1` boards must refuse the mid-route layer transition cleanly
    /// while preserving cancellation and shared-edit authority. Conversely, the standard trace
    /// must fail on `envelope-v1`, and the envelope trace must fail on below-capacity boards.
    #[test]
    fn envelope_capacity_trace_verifies_refusal_and_rejects_mismatched_boards() {
        let mut envelope = super::super::load_artifact(&super::super::generate("envelope-v1", "test").unwrap()).unwrap();
        assert_eq!(envelope.trace_id, ENVELOPE_TRACE_ID);
        let mut samples = BTreeMap::new();
        run(&envelope, &mut samples).unwrap();
        for key in ["replay.capacity.down.ui", "replay.cancel.up.ui", "replay.shared-edit.command"] {
            assert!(samples.contains_key(key), "missing {key}");
        }

        envelope.trace_id = STANDARD_TRACE_ID.into();
        envelope.trace = Step::standard();
        let err = run(&envelope, &mut BTreeMap::new()).unwrap_err();
        assert!(err.contains("at most"), "expected capacity refusal on standard trace, got: {err}");

        let mut reference = super::super::load_artifact(&super::super::generate("reference-v1", "test").unwrap()).unwrap();
        reference.trace_id = ENVELOPE_TRACE_ID.into();
        reference.trace = Step::envelope();
        assert!(run(&reference, &mut BTreeMap::new()).is_err());
    }

    /// Repeating a pointer position during an active route must not record a route-reversal
    /// sample, even when the segment later reverses.
    #[test]
    fn route_reversal_tracker_excludes_stationary_pointer_frames() {
        let mut tracker = RouteReversalTracker::default();
        let mut samples = BTreeMap::new();
        let start = Some((pos2(0.0, 0.0), Some(false)));
        let move_to = |x| Some((pos2(x, 0.0), None));

        // Start route, repeat start position, move forward, repeat mid-segment, move forward,
        // reverse, repeat after reversal, then cancel.
        tracker.observe(false, true, start, 1.0, &mut samples);
        tracker.observe(true, true, move_to(0.0), 2.0, &mut samples);
        tracker.observe(true, true, move_to(20.0), 3.0, &mut samples);
        tracker.observe(true, true, move_to(20.0), 4.0, &mut samples);
        tracker.observe(true, true, move_to(40.0), 5.0, &mut samples);
        tracker.observe(true, true, move_to(20.0), 6.0, &mut samples);
        tracker.observe(true, true, move_to(20.0), 7.0, &mut samples);
        tracker.observe(true, false, None, 8.0, &mut samples);

        assert_eq!(samples.get(ROUTE_REVERSAL_METRIC).map(Vec::as_slice), Some([3.0, 5.0, 6.0].as_slice()));

        // A route with only stationary pointer frames never records any routing sample.
        tracker.observe(false, true, start, 9.0, &mut samples);
        tracker.observe(true, true, move_to(0.0), 10.0, &mut samples);
        tracker.observe(true, false, None, 11.0, &mut samples);

        assert_eq!(samples.get(ROUTE_REVERSAL_METRIC).map(Vec::as_slice), Some([3.0, 5.0, 6.0].as_slice()));
    }

    #[test]
    fn routing_budget_excludes_moves_that_project_to_the_same_position() {
        let mut artifact = super::super::load_artifact(&super::super::generate("reference-v1", "test").unwrap()).unwrap();
        artifact.trace_id = "custom-stationary-pointer-v1".into();
        artifact.trace.retain(|step| matches!(step.id.split_once('.'), Some(("arm" | "start" | "reverse" | "cancel" | "exit", _))));

        // At this coordinate the camera projects both adjacent nanometre values to the same point.
        const START_X: i64 = 20_320_000;
        assert_eq!(START_X as f32, (START_X + 1) as f32);
        let mut positions = [START_X + 1, START_X].into_iter().cycle();
        for step in &mut artifact.trace {
            match &mut step.action {
                Action::Pointer { at, pressed: None } => at.x_nm = positions.next().unwrap(),
                Action::Pointer { at, .. } => at.x_nm = START_X,
                _ => {}
            }
        }

        let mut samples = BTreeMap::new();
        run(&artifact, &mut samples).unwrap();
        assert!(!samples.contains_key(ROUTE_REVERSAL_METRIC));
    }
}
