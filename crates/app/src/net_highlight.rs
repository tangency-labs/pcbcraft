//! A read-only net probe shared by the schematic, PCB and live view commands.

use crate::{
    EditorView, ViewId, ViewInput,
    board_appearance::{Appearance, FootprintColors},
    editor_view::DocumentTarget,
    editor_workspace::EditorViews,
    preferences::SelectionFollow,
};
use pcbcraft_engine::{
    Project, Session,
    board::view::{BoardTarget, BoardView, NetCounterpart},
    schematic::{Point, WireEndpoint},
};
use std::{collections::BTreeSet, sync::Arc};

/// An explicit hit from a view in the current editor revision.
#[derive(Clone, Copy, Debug)]
pub(super) enum Source {
    Schematic(WireEndpoint),
    Board(usize),
}

/// A resolved probe expires with its source document or project revision.
#[derive(Debug)]
pub(super) struct Probe {
    source: ViewId,
    target: DocumentTarget,
    revision: u64,
    opening: u64,
    board: Option<BoardTarget>,
    pub(super) name: String,
    pub(super) schematic: Option<Arc<BTreeSet<WireEndpoint>>>,
    pub(super) board_membership: Option<usize>,
    counterpart: NetCounterpart,
}

impl Probe {
    /// Footer copy describes unavailable or pending receiving geometry on the source pane.
    pub(super) fn status(&self) -> String {
        let state = match self.counterpart {
            NetCounterpart::Matched(_) => "",
            NetCounterpart::PendingUpdate => " · Counterpart pending Update PCB",
            NetCounterpart::Unavailable => " · Counterpart unavailable",
        };
        format!("Net {} highlighted{state}", self.name)
    }

    /// Inspect only the projection displayed by the addressed view.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect(&self, id: ViewId, target: DocumentTarget) -> serde_json::Value {
        let counterpart = match self.counterpart {
            NetCounterpart::Matched(_) => "matched",
            NetCounterpart::PendingUpdate => "pending_update",
            NetCounterpart::Unavailable => "unavailable",
        };
        serde_json::json!({
            "name": self.name, "source_view": self.source.0, "source": self.source == id,
            "counterpart": counterpart,
            "board_membership": match target { DocumentTarget::Board(_) => self.board_membership, _ => None },
        })
    }
}

/// Prefer the render pane’s board, reject other auxiliary panes and otherwise use the editor target.
pub(super) fn probe_target(view: &EditorView) -> Option<DocumentTarget> {
    if let Some(render) = &view.render {
        render.target().map(DocumentTarget::Board)
    } else if view.auxiliary() {
        None
    } else {
        view.target()
    }
}

impl EditorViews {
    /// Resolve a net or clear the existing probe. Only the addressed source's view state changes.
    /// A failed or stale action preserves the current probe.
    pub(super) fn set_net_probe(&mut self, id: ViewId, session: &Session, source: Option<Source>, policy: SelectionFollow) -> Result<(), String> {
        let view = self.view(id).filter(|_| self.owner(id).is_some()).ok_or("The source pane is unavailable.")?;
        let target = probe_target(view).filter(|target| target.available(session)).ok_or("The source document is unavailable.")?;
        let Some(source) = source else {
            self.clear_net_probe();
            return Ok(());
        };
        let project = session.project().ok_or("Open a project first.")?;
        let graph = project.borrowed_electrical_connectivity();
        let (board, name, schematic, membership, counterpart) = match (target, source) {
            (DocumentTarget::Sheet(sheet), Source::Schematic(endpoint)) => {
                if view
                    .snapshot(session)
                    .filter(|project| project.sheet_target() == sheet)
                    .and_then(|project| project.endpoint_position(endpoint))
                    .is_none()
                {
                    return Err("The endpoint is unavailable on this sheet.".into());
                }
                let index = graph.net_index_for_endpoint(endpoint).ok_or("No connected net at the source.")?;
                let board = project.boards().next();
                let counterpart = board.map_or(NetCounterpart::Unavailable, |board| {
                    let result = board.net_counterparts().schematic_to_board(index);
                    if let NetCounterpart::Matched(member) = result
                        && !board.footprints().any(|footprint| footprint.pads.iter().any(|pad| pad.net_membership == Some(member)))
                    {
                        return NetCounterpart::Unavailable;
                    }
                    result
                });
                let membership = match counterpart {
                    NetCounterpart::Matched(index) => Some(index),
                    _ => None,
                };
                (board.map(|board| board.target), graph.net_name(index), Some(index), membership, counterpart)
            }
            (DocumentTarget::Board(target), Source::Board(index)) => {
                let board = project.board_view(target).ok_or("The source board is unavailable.")?;
                let name = board.net_membership_name(index).ok_or("The source net is unavailable.")?;
                let counterpart = board.net_counterparts().board_to_schematic(index);
                let schematic = match counterpart {
                    NetCounterpart::Matched(index) => Some(index),
                    _ => None,
                };
                (Some(target), name, schematic, Some(index), counterpart)
            }
            _ => return Err("The net source belongs to a different workspace.".into()),
        };
        self.net_probe = Some(Probe {
            source: id,
            target,
            revision: session.revision(),
            opening: session.history_root_revision(),
            board,
            name,
            schematic: schematic.map(|index| Arc::new(graph.endpoints(index).collect())),
            board_membership: membership,
            counterpart,
        });
        self.schedule_net_follow(id, session, policy);
        Ok(())
    }

    /// Keep a probe across focus changes and pane moves while its snapshot and source still exist.
    pub(super) fn net_probe_current(&self, session: &Session) -> bool {
        self.net_probe.as_ref().is_some_and(|probe| {
            probe.revision == session.revision()
                && probe.opening == session.history_root_revision()
                && self.owner(probe.source).is_some()
                && self.view(probe.source).is_some_and(|view| probe_target(view) == Some(probe.target))
        })
    }

    /// Return a probe only for panes displaying one of its endpoints.
    pub(super) fn net_probe_for(&self, id: ViewId, session: &Session) -> Option<&Probe> {
        let probe = self.net_probe.as_ref().filter(|_| self.net_probe_current(session))?;
        let view = self.view(id)?;
        match probe_target(view)? {
            DocumentTarget::Sheet(sheet) => {
                let project = view.snapshot(session)?;
                (project.sheet_target() == sheet
                    && probe.schematic.as_ref().is_some_and(|members| members.iter().any(|&end| project.endpoint_position(end).is_some())))
                .then_some(probe)
            }
            DocumentTarget::Board(board) => (probe.board == Some(board) && probe.board_membership.is_some()).then_some(probe),
            DocumentTarget::BoardWorkspace(_) => None,
        }
    }
}

impl crate::PcbApp {
    /// Replace only the addressed pane's selection, keeping pad inspection separate from
    /// destructive footprint edits. Refuse rather than silently dropping locked copper.
    pub(super) fn select_connectivity(&mut self, id: ViewId, target: pcbcraft_engine::board::connectivity_selection::Target) -> Result<(), String> {
        use pcbcraft_engine::board::correspondence::{PadTarget, Source};
        if !self.straight_track_view_idle(id) {
            return Err("Return to an idle PCB Layout pane before selecting connectivity.".into());
        }
        let view = self.views.view_mut(id).ok_or("The source pane is unavailable.")?;
        let board = view.board.target.and_then(|target| self.session.project()?.board_view(target)).ok_or("Board unavailable.")?;
        let mut selection = board.resolve_connectivity(target)?;
        // The next canvas frame prunes hidden or excluded edit targets. Never publish a
        // transient full selection that would silently become a partial one on repaint.
        let items = &mut selection.items;
        let hidden = |layer: &uuid::Uuid| view.board.hidden_layers.contains(&layer.to_string());
        if !view.filters.retain_board(board, items).is_empty()
            || (!view.filters.tracks && !items.arcs.is_empty())
            || board.tracks().iter().any(|track| items.tracks.contains(&track.id) && hidden(&track.layer))
            || board.arc_tracks().iter().any(|arc| items.arcs.contains(&arc.id) && hidden(&arc.layer))
            || board.zones().iter().any(|zone| items.zones.contains(&zone.id) && zone.layers.iter().all(hidden))
            || (!items.vias.is_empty()
                && !board.layers().iter().any(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper && !hidden(&layer.id)))
        {
            return Err("Show the target's copper layers and enable its edit selection filters first.".into());
        }
        if selection.pads.len() > crate::inspection_selection::MAX_TARGETS {
            return Err("This selection exceeds the 256-pad inspection limit. Use pcb.resolve_connectivity for the complete set.".into());
        }
        let count = selection.pads.len();
        let sources = selection.pads.into_iter().map(|pad| Source::Pad(PadTarget { board: board.target, pad }));
        let pads = crate::inspection_selection::shown_among(view, &self.session, sources);
        if count != 0 && (!view.filters.pads || pads.len() != count) {
            return Err("Enable the Pads selection filter and show the target's pad layers first.".into());
        }
        let copper = crate::board_clipboard::copper(items);
        view.board.selection.clear();
        view.board.reference = Default::default();
        view.board.drawing.select(None);
        view.board.zones.select_many(selection.items.zones);
        view.board.tracks.selected = copper;
        view.inspection = pads;
        self.views.inspection_changed(id, &self.session, self.preferences.selection_follow);
        Ok(())
    }
}

/// Enumerate the real wire spans and point-like endpoints on the addressed sheet.
pub(super) fn schematic_segments<'a>(project: &'a Project, members: &'a BTreeSet<WireEndpoint>) -> impl Iterator<Item = [Point; 2]> + 'a {
    let wires = project.wires().iter().filter(|wire| members.contains(&wire.endpoints()[0])).flat_map(|wire| {
        let points = project.wire_path(wire);
        (1..points.len()).map(move |i| [points[i - 1], points[i]])
    });
    wires.chain(members.iter().filter_map(|&end| project.endpoint_position(end).map(|at| [at; 2])))
}

/// Follow visible board pads, tracks, arcs, vias and zones using the same membership and layer visibility
/// as the canvas. An unresolved copper calculation still permits visible pad anchors.
pub(super) fn reveal_board(view: &mut EditorView, board: BoardView<'_>, member: usize, source: ViewInput, appearance: &Appearance) {
    let connectivity = view.board.copper_connectivity(board, Some(source), !board.zones().is_empty()).ok();
    let belongs = |id| connectivity.as_ref().is_some_and(|data| data.copper_membership(id) == Some(member));
    let colors = FootprintColors::new(appearance, board, view.board.active_layer.as_deref(), &view.board.hidden_layers);
    let pads = board
        .footprints()
        .flat_map(|footprint| footprint.pads)
        .filter(|pad| pad.net_membership == Some(member))
        .filter_map(|pad| crate::board_canvas::visible_pad_land(&pad, &colors).map(|(land, _)| [land.center; 2]));
    let tracks = board
        .tracks()
        .iter()
        .filter(|track| belongs(&track.id) && !view.board.hidden_layers.contains(&track.layer.to_string()))
        .map(|track| [track.start, track.end]);
    let vias = board.vias().iter().filter(|via| belongs(&via.id)).map(|via| [via.at; 2]);
    // Test visibility and nearest points along the sweep, not across its endpoint chord.
    let tolerance = 0.25 * pcbcraft_engine::schematic::GRID_NM as f64 / f64::from(view.camera.unit_step());
    let arcs = board
        .arc_tracks()
        .iter()
        .filter(|arc| belongs(&arc.id) && !view.board.hidden_layers.contains(&arc.layer.to_string()))
        .filter_map(|arc| pcbcraft_engine::board::arc::geometry::ArcGeometry::from_track(arc).ok())
        .flat_map(|arc| {
            let points = arc.display_points(tolerance);
            (1..points.len()).map(move |i| [points[i - 1], points[i]])
        });
    let zones = board
        .zones()
        .iter()
        .filter(|zone| {
            connectivity.as_ref().and_then(|data| data.zone_nets.get(&zone.net)) == Some(&member)
                && zone.layers.iter().any(|layer| !view.board.hidden_layers.contains(&layer.to_string()))
        })
        .flat_map(|zone| zone.points.iter().zip(zone.points.iter().cycle().skip(1)).map(|(&a, &b)| [a, b]));
    view.camera.reveal_net_segments(pads.chain(tracks).chain(arcs).chain(vias).chain(zones));
}

/// Address a probe by objects from project inspection. Indices are scoped to the source
/// sheet and the required editor revision.
#[cfg(not(target_arch = "wasm32"))]
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Wire { wire: String },
    Net { index: usize },
    Pad { footprint: String, pad: String },
    Copper { id: uuid::Uuid },
    Clear,
}

#[cfg(not(target_arch = "wasm32"))]
impl Request {
    /// Describe the supported source addresses for the live command.
    pub(super) fn schema() -> serde_json::Value {
        use serde_json::json;

        json!({"oneOf":[
            {"type":"object","properties":{"kind":{"const":"wire"},"wire":{"type":"string","maxLength":64}},"required":["kind","wire"],"additionalProperties":false},
            {"type":"object","properties":{"kind":{"const":"net"},"index":{"type":"integer","minimum":0,"maximum":u32::MAX}},"required":["kind","index"],"additionalProperties":false},
            {"type":"object","properties":{"kind":{"const":"pad"},"footprint":{"type":"string","maxLength":64},"pad":{"type":"string","maxLength":64}},"required":["kind","footprint","pad"],"additionalProperties":false},
            {"type":"object","properties":{"kind":{"const":"copper"},"id":{"type":"string","format":"uuid"}},"required":["kind","id"],"additionalProperties":false},
            {"type":"object","properties":{"kind":{"const":"clear"}},"required":["kind"],"additionalProperties":false}
        ]})
    }

    /// Validate bounded wire and pad identifiers before resolving membership.
    pub(super) fn parse(value: &serde_json::Value) -> Result<Self, String> {
        let request: Self = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        let bounded = |id: &str| !id.is_empty() && id.len() <= 64;
        let valid = match &request {
            Self::Wire { wire } => bounded(wire),
            Self::Net { index } => u32::try_from(*index).is_ok(),
            Self::Pad { footprint, pad } => bounded(footprint) && bounded(pad),
            Self::Copper { .. } | Self::Clear => true,
        };
        valid.then_some(request).ok_or_else(|| "Invalid net highlight target.".into())
    }

    /// Resolve an object in the addressed pane using the same membership as its canvas.
    pub(super) fn resolve(self, view: &crate::EditorView, session: &Session) -> Result<Option<Source>, String> {
        if matches!(self, Self::Clear) {
            return Ok(None);
        }
        let project = session.project().ok_or("Open a project first.")?;
        let target = probe_target(view).ok_or("The source document is unavailable.")?;
        let source = match (self, target) {
            (Self::Wire { wire }, DocumentTarget::Sheet(_)) => {
                let sheet = view.snapshot(session).ok_or("The source sheet is unavailable.")?;
                let wire = sheet.wires().iter().find(|candidate| candidate.id() == wire).ok_or("Unknown wire in this pane.")?;
                Source::Schematic(wire.endpoints()[0])
            }
            (Self::Net { index }, DocumentTarget::Sheet(_)) => {
                let sheet = view.snapshot(session).ok_or("The source sheet is unavailable.")?;
                Source::Schematic(sheet.connectivity().endpoints(index).next().ok_or("Unknown net in this sheet.")?)
            }
            (Self::Pad { footprint, pad }, DocumentTarget::Board(target)) => {
                let board = project.board_view(target).ok_or("The source board is unavailable.")?;
                let placement = board.footprint(&footprint).ok_or("Unknown footprint in this pane.")?;
                let pad = placement.pads.iter().find(|candidate| candidate.number == pad).ok_or("Unknown pad in this pane.")?;
                Source::Board(pad.net_membership.ok_or("No connected net at the source pad.")?)
            }
            (Self::Copper { id }, DocumentTarget::Board(target)) => {
                let board = project.board_view(target).ok_or("The source board is unavailable.")?;
                let zone_net = board.copper_target_zone_net(id)?;
                let copper = board.copper_presentation(zone_net.is_some())?;
                if let Some(net) = zone_net {
                    return Ok(Some(Source::Board(copper.zone_membership(net).ok_or("No active zone net.")?)));
                }
                let index = copper.copper.island_for(&id).ok_or("Unknown copper in this pane.")?;
                Source::Board(copper.net_memberships.get(index).copied().flatten().ok_or("No unambiguous net at the source copper.")?)
            }
            _ => return Err("The net source belongs to a different workspace.".into()),
        };
        Ok(Some(source))
    }
}
