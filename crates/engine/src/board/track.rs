//! Copper track segments and through vias on configured copper layers, and the copper
//! connectivity they create.
//!
//! A track is one straight segment with an explicit width on one copper layer. A via is a
//! plated hole whose round pad spans every copper layer. Routing a path adds its segments and
//! vias in one undo step. Connectivity is geometric: copper on the same layer connects where it
//! overlaps, and a via joins whatever copper it overlaps on any layer. This is a bounded connectivity aid for the ratsnest and for
//! refusing shorts between nets. It is not a clearance check, DRC or manufacturing validation.
#[cfg(test)]
use super::geometry::{inside, segment_distance};
use super::{
    arc::{ArcTrack, geometry::ArcGeometry},
    clearance::BoundsIndex,
    definition::PadShape,
    geometry::Contour as PadContour,
    pad_groups::{DirectPadTies, allows_direct_pad_tie},
    pair_index::{Bounds as PairBounds, Hit, PairIndex, Search},
    setup::LayerPurpose,
    view::{BoardView, CopperLayers},
};
use crate::{CommandError, Project, Session, schematic::Point};
pub(crate) use net_join::{NetJoin, RouteIndex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Add a routed path of straight track segments, with any vias where it changes layer, in one undo step.
pub const ADD_TRACKS: &str = "pcb.add_tracks";
/// Place one standalone via, for stitching or to start a route, in one undo step. It goes through the
/// whole board unless `span` names the layers of a blind or buried via.
pub const ADD_VIA: &str = "pcb.add_via";
/// Place a linear or circular array of standalone vias in one undo step, all with the same optional
/// `span`.
pub const ADD_VIA_ARRAY: &str = "pcb.add_via_array";
/// Move addressed tracks and vias by one displacement, keeping their sizes and layers.
pub const MOVE_TRACKS: &str = "pcb.move_tracks";
/// Set new ends for addressed track segments at once, keeping their layers and widths.
pub const RESHAPE_TRACKS: &str = "pcb.reshape_tracks";
/// Change the width of addressed track segments.
pub const SET_TRACK_WIDTH: &str = "pcb.set_track_width";
/// Reapply current width rules without moving selected centerlines.
pub const RETRACE_TRACKS: &str = "pcb.retrace_tracks";
/// Change the pad diameter and drill of addressed vias.
pub const SET_VIA_SIZE: &str = "pcb.set_via_size";
/// Set the copper layers that addressed vias run between.
pub const SET_VIA_SPAN: &str = "pcb.set_via_span";
/// Remove addressed track segments and vias without changing footprints or other copper.
pub const DELETE_TRACKS: &str = "pcb.delete_tracks";
mod unroute;
pub use unroute::{UNROUTE_CONNECTION, part::UNROUTE_PART};
pub(crate) use unroute::{pad_address, pad_address_schema};
mod land;
pub(crate) use land::{land_address, land_address_schema, land_on};
mod pad_contacts;
use pad_contacts::PadContacts;
/// Lock or unlock explicitly addressed tracks and vias without changing geometry.
pub const SET_COPPER_LOCKED: &str = "pcb.set_copper_locked";
/// Merge addressed collinear and stacked duplicate track segments in one undo step.
pub const MERGE_TRACKS: &str = "pcb.merge_tracks";
/// Pull-tight gloss addressed track segments in the same homotopy class in one undo step.
pub const GLOSS_TRACKS: &str = "pcb.gloss_tracks";
/// Largest encoded `merge_tracks` report, checked before anything is published. It leaves
/// 1 MiB of the 16 MiB live editor reply limit for the reply wrapper and the revision.
pub const MERGE_REPORT_MAX_BYTES: usize = 15 << 20;
/// Largest encoded `gloss_tracks` report, checked before anything is published. It leaves
/// 1 MiB of the 16 MiB live editor reply limit for the reply wrapper and the revision.
pub const GLOSS_REPORT_MAX_BYTES: usize = 15 << 20;
/// Largest encoded `retrace_tracks` report, checked before anything is published.
pub const RETRACE_REPORT_MAX_BYTES: usize = 1024 * 1024;
/// Most dragged tracks one footprint-move result lists. `count` still reports them all and
/// `truncated` says the list stopped here; read the board back for the rest.
pub const MAX_REPORTED_DRAGGED_TRACKS: usize = 256;

/// The tracks whose ends followed moved pads in one footprint move, as committed, in track-ID
/// order. Produced by the same pass that installs them in the candidate board.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraggedTracks {
    /// The board whose copper was carried, or `None` when the project has no board to carry on.
    pub board: Option<Uuid>,
    /// Every dragged track with its new ends; layer, width and identity are unchanged.
    pub tracks: Vec<Track>,
}

impl DraggedTracks {
    /// The command-result form: `board`, the total `count`, whether the list was `truncated`,
    /// and at most [`MAX_REPORTED_DRAGGED_TRACKS`] `tracks` in the board inspection's track shape.
    pub fn report(&self) -> Value {
        json!({
            "board": self.board,
            "count": self.tracks.len(),
            "truncated": self.tracks.len() > MAX_REPORTED_DRAGGED_TRACKS,
            "tracks": self.tracks.iter().take(MAX_REPORTED_DRAGGED_TRACKS).map(Track::inspect).collect::<Vec<_>>(),
        })
    }
}

mod arrays;
pub(crate) mod chains;
mod design_gate;
pub mod fanout;
mod host_fill;
pub use fanout::{ESCAPE_PADS, FANOUT_PADS};
pub(crate) mod gloss;
mod locks;
mod loops;
mod merge;
mod net_join;
pub mod preparation;
pub(in crate::board) mod profile_connectivity;
#[cfg(test)]
mod profile_connectivity_tests;
pub(in crate::board) mod profile_material;
pub(in crate::board) mod profile_pieces;
pub(crate) mod property;
pub use property::SET_PROPERTY;
mod replace_path;
pub use replace_path::REPLACE_TRACK_PATH;
pub mod meander;
mod straighten;
mod tune;
pub use straighten::STRAIGHTEN_TRACKS;
pub use tune::TUNE_TRACK_LENGTH;
mod widen;
pub(crate) use tune::default_tune_track;
pub use widen::WIDEN_NECKS;
mod tune_pair;
pub use tune_pair::{TUNE_PAIR_LENGTH, coupled_gap_nm, widest_coupled_gap_nm};
mod parallel_fix;
pub use parallel_fix::PROPOSE_PARALLEL_RUN_FIX;
mod pair_route;
pub use pair_route::{
    BoardPair, PAIR_CONVERGE, PairRole, ROUTE_PAIR, SavedPair, SidewaysStep, pair_centerline, pair_for_membership, run_direction, saved_pairs,
    step_ahead, step_ahead_exact,
};
pub(crate) use pair_route::{sideways_steps_schema, validate_sideways_steps};
pub mod bundle_route;
pub use bundle_route::{ROUTE_BUNDLE, bundle_span_nm};
pub mod replacements;
pub(crate) mod retrace;
pub(in crate::board) use profile_connectivity::profile_pad_connections;
/// A directly dragged segment retains its source UUID, layer and width.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ends {
    pub(crate) track: Uuid,
    pub(crate) start: Point,
    pub(crate) end: Point,
    #[serde(default)]
    pub(crate) bends: Vec<Point>,
}

impl Ends {
    /// The exact submitted stroke in source orientation, including its fixed endpoints.
    pub(crate) fn points(&self) -> Vec<Point> {
        std::iter::once(self.start).chain(self.bends.iter().copied()).chain(std::iter::once(self.end)).collect()
    }
}

/// Resolve a drag member or follower in its captured, UUID-sorted copper.
pub(crate) fn drag_source(tracks: &[Track], id: Uuid) -> Result<&Track, CommandError> {
    tracks
        .binary_search_by_key(&id, |track| track.id)
        .map(|index| &tracks[index])
        .map_err(|_| CommandError::InvalidParams("Unknown dragged track.".into()))
}

/// Identify the drag span by its alignment with the original segment, even when one
/// connector has an extra elbow because the pickup is off center.
pub(crate) fn dragged_span(track: &Track, points: &[Point]) -> usize {
    let dx = (track.end.x_nm - track.start.x_nm) as f64;
    let dy = (track.end.y_nm - track.start.y_nm) as f64;
    let score = |leg: &[Point]| {
        let x = (leg[1].x_nm - leg[0].x_nm) as f64;
        let y = (leg[1].y_nm - leg[0].y_nm) as f64;
        let length = x.hypot(y);
        // Quantize angular error below a microradian so nanometre rounding
        // does not prefer a short connector over the span of an oblique track.
        (-((dx * y - dy * x).abs() / (dx.hypot(dy) * length) * 1_000_000.).round(), length)
    };
    points
        .windows(2)
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            let (error_a, length_a) = score(a);
            let (error_b, length_b) = score(b);
            error_a.total_cmp(&error_b).then(length_a.total_cmp(&length_b))
        })
        .map_or(0, |(index, _)| index)
}

pub(crate) use locks::protect_locked;
pub use loops::LoopRemovalReport;
#[cfg(test)]
pub(crate) mod capacity_tests;
#[cfg(test)]
mod gloss_tests;
#[cfg(test)]
mod lock_tests;
#[cfg(test)]
mod loop_tests;
#[cfg(test)]
mod merge_tests;
#[cfg(test)]
mod retrace_tests;

/// The width the PCB route tool starts with, 0.25 mm.
pub const DEFAULT_WIDTH_NM: i64 = 250_000;
/// Narrowest accepted track, 0.01 mm. Manufacturability is a separate, later check.
pub const MIN_WIDTH_NM: i64 = 10_000;
/// Widest accepted track, 10 mm.
pub const MAX_WIDTH_NM: i64 = 10_000_000;
/// Vertices accepted for one routed path.
pub const MAX_PATH_POINTS: usize = 256;

/// Refuse a route above the vertex limit before preparation; geometry is checked separately.
pub fn validate_path_point_count(count: usize) -> Result<(), String> {
    crate::limits::check("path_points", MAX_PATH_POINTS, count)
}
/// Track segments accepted on one board and in a command's track list. Clipboard text and
/// routing work have separate limits; this count does not bound island-check latency.
pub const MAX_TRACKS: usize = 65_536;
/// Vias accepted on one board.
pub const MAX_VIAS: usize = 16_384;
/// The via pad diameter the route tool starts with, 0.6 mm.
pub const DEFAULT_VIA_DIAMETER_NM: i64 = 600_000;
/// The via drill the route tool starts with, 0.3 mm.
pub const DEFAULT_VIA_DRILL_NM: i64 = 300_000;
/// Smallest accepted via drill, 0.05 mm. Manufacturability is a separate, later check.
pub const MIN_VIA_DRILL_NM: i64 = 50_000;
/// Largest accepted via pad diameter, 10 mm.
pub const MAX_VIA_DIAMETER_NM: i64 = 10_000_000;

/// One straight copper segment. Its ends are round, so copper extends `width_nm / 2` past each end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub id: Uuid,
    /// Fixed copper refuses geometry, size and deletion edits until explicitly unlocked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    pub layer: Uuid,
    pub width_nm: i64,
    pub start: Point,
    pub end: Point,
}

impl Track {
    /// Inspection always exposes lock state, including the default false omitted from native files,
    /// and the centerline length from start to end as `length_nm`, rounded to the nanometre.
    /// Neither field is stored.
    pub fn inspect(&self) -> Value {
        let mut value = json!(self);
        value["locked"] = json!(self.locked);
        value["length_nm"] = json!(self.length_nm());
        value
    }

    /// The centerline length from start to end, rounded to the nanometre.
    pub fn length_nm(&self) -> i64 {
        super::power::voltage_drop::graph::track_length_nm(self).round() as i64
    }

    /// Reject nil identities, out-of-range widths or coordinates, and zero-length segments.
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.id.is_nil()
            || self.layer.is_nil()
            || !(MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&self.width_nm)
            || !crate::wire::valid_point(&self.start)
            || !crate::wire::valid_point(&self.end)
            || self.start == self.end
        {
            return Err(format!(
                "a track needs a non-nil identity and layer, a width from {MIN_WIDTH_NM} to {MAX_WIDTH_NM} nm and two distinct bounded ends"
            ));
        }
        Ok(())
    }
}

/// A plated hole with a round pad on every copper layer it runs through: all of the board, or its span.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Via {
    pub id: Uuid,
    /// Authored scoped intent; omission follows contacted copper automatically.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::via_nets::stored_assignment")]
    pub net_assignment: Option<crate::nets::NetAddress>,
    /// Lock intent travels with this via through native save and clipboard copies.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    /// The stitch group this via was placed with, so the group can be removed together.
    /// Omitted for vias outside any group; copies and pastes drop it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "stored_stitch_group")]
    pub stitch_group: Option<Uuid>,
    /// Authored fabrication protection; omission follows the board default. An explicit null is refused.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::via_protection::stored")]
    pub protection: Option<super::via_protection::ViaProtection>,
    /// The copper layers a blind or buried via runs between; omission is a via through the whole board.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::via_span::stored")]
    pub span: Option<super::via_span::ViaSpan>,
    pub at: Point,
    pub diameter_nm: i64,
    pub drill_nm: i64,
    /// Authored face markings; the native board document owns their encoding.
    #[serde(skip)]
    pub test_points: super::test_points::Flags,
}

/// A present stitch group must be a non-nil UUID, not null. An absent field defaults to `None`.
fn stored_stitch_group<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Uuid>, D::Error> {
    let group = Uuid::deserialize(deserializer)?;
    if group.is_nil() {
        return Err(serde::de::Error::custom("a via needs a non-nil stitch group when one is set"));
    }
    Ok(Some(group))
}

impl Via {
    /// Inspect lock state and any authored test-point marks without changing the board.
    pub fn inspect(&self) -> Value {
        let mut value = json!(self);
        value["locked"] = json!(self.locked);
        if !self.test_points.is_empty() {
            value["test_point"] = json!(self.test_points);
        }
        value
    }

    /// Reject nil identities (including a nil net assignment or stitch group), out-of-range
    /// positions, and drills that do not fit inside the pad.
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.id.is_nil()
            || self.net_assignment.is_some_and(|a| a.project.is_nil() || a.scope.id.is_nil() || a.net.is_nil())
            || self.stitch_group.is_some_and(|group| group.is_nil())
            || !crate::wire::valid_point(&self.at)
            || !(MIN_VIA_DRILL_NM..self.diameter_nm).contains(&self.drill_nm)
            || self.diameter_nm > MAX_VIA_DIAMETER_NM
        {
            return Err(format!(
                "a via needs a non-nil identity, a non-nil stitch group when one is set, a bounded position, a diameter up to {MAX_VIA_DIAMETER_NM} nm and a drill from {MIN_VIA_DRILL_NM} nm up to but smaller than its diameter"
            ));
        }
        Ok(())
    }
}

/// Refuse an over-capacity board before inspecting records or deriving geometry.
fn validate_counts(tracks: usize, vias: usize) -> Result<(), String> {
    crate::limits::check("tracks", MAX_TRACKS, tracks)?;
    crate::limits::check("vias", MAX_VIAS, vias)
}

/// Copper-layer identities from the current board setup; empty on an unconfigured board.
fn copper_layer_ids(project: &Project) -> BTreeSet<Uuid> {
    project.board.setup.iter().flat_map(|setup| setup.layers()).filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect()
}

/// The board's copper layers from the top; empty on an unconfigured board.
pub(crate) fn copper_stack(project: &Project) -> Vec<Uuid> {
    project.board.setup.iter().flat_map(|setup| setup.copper_stack()).map(|copper| copper.layer).collect()
}

/// Validate every segment and via of a candidate board, then sort each by ID for diff-stable
/// saves and bulk command lookups. Vias need at least two copper layers to pass between, and
/// their spans are resolved against the board setup.
pub(crate) fn validate(project: &Project, tracks: &mut [Track], vias: &mut [Via]) -> Result<(), String> {
    validate_counts(tracks.len(), vias.len())?;
    let copper = copper_layer_ids(project);
    let mut ids = BTreeSet::new();
    for track in tracks.iter() {
        check_track(track, &copper, &mut ids)?;
    }
    check_via_layers(!vias.is_empty(), &copper)?;
    super::via_span::resolve(&copper_stack(project), vias)?;
    for via in vias.iter() {
        check_via(via, &mut ids)?;
    }
    tracks.sort_by_key(|track| track.id);
    vias.sort_by_key(|via| via.id);
    Ok(())
}

/// Check one segment of a candidate in `validate` order, recording its identity.
fn check_track(track: &Track, copper: &BTreeSet<Uuid>, ids: &mut BTreeSet<Uuid>) -> Result<(), String> {
    track.validate()?;
    if !ids.insert(track.id) {
        return Err("duplicate track identity".into());
    }
    if !copper.contains(&track.layer) {
        return Err("tracks must stay on a copper layer of the board setup".into());
    }
    Ok(())
}

/// Vias pass between copper layers, so a candidate with any needs at least two.
fn check_via_layers(any_vias: bool, copper: &BTreeSet<Uuid>) -> Result<(), String> {
    if any_vias && copper.len() < 2 {
        return Err("vias need at least two copper layers in the board setup".into());
    }
    Ok(())
}

/// Check one via of a candidate after every segment, recording its identity.
fn check_via(via: &Via, ids: &mut BTreeSet<Uuid>) -> Result<(), String> {
    via.validate()?;
    if !ids.insert(via.id) {
        return Err("duplicate track or via identity".into());
    }
    Ok(())
}

/// Borrowed slice bundle of all conductive primitives on one board snapshot.
#[derive(Clone, Copy)]
pub(super) struct CopperItems<'a> {
    pub(super) lands: &'a [Land],
    pub(super) tracks: &'a [Track],
    pub(super) vias: &'a [Via],
    pub(super) arcs: &'a [ArcTrack],
}

/// Copper islands for one board snapshot: which pads, tracks, vias and arcs are joined by copper.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Copper {
    /// Island index for each physical pad, keyed by footprint ID and pad number.
    pub pads: BTreeMap<(String, String), usize>,
    /// Island index for each track segment.
    pub tracks: BTreeMap<Uuid, usize>,
    /// Island index for each via.
    pub vias: BTreeMap<Uuid, usize>,
    /// Island index for each circular arc track.
    pub arcs: BTreeMap<Uuid, usize>,
}

impl Copper {
    /// Look up a routed object in any supported copper geometry collection.
    pub fn island_for(&self, id: &Uuid) -> Option<usize> {
        self.tracks.get(id).or_else(|| self.vias.get(id)).or_else(|| self.arcs.get(id)).copied()
    }
}

/// Physical copper and its unambiguous intended nets for one presentation snapshot.
pub struct CopperPresentation {
    pub copper: Copper,
    pub names: BTreeMap<Uuid, String>,
    /// Unambiguous accepted membership per physical copper island, including legacy board indices.
    pub net_memberships: Vec<Option<usize>>,
    /// Active persistent net per physical island. Unresolved or conflicting islands have no ID.
    pub net_ids: Vec<Option<Uuid>>,
    /// Each pad's own accepted persistent net and membership, keyed by footprint ID and pad
    /// number, whatever copper touches it. A pad on a shorted island keeps its logical net here
    /// while its island in `net_ids` stays unidentified. Empty when built without IDs; pads
    /// without an accepted membership or whose membership has no active persistent ID are absent.
    pub pad_nets: BTreeMap<(String, String), (Uuid, usize)>,
    /// Why a routed track, via or arc has no entry in `names` when its island reaches intent
    /// that cannot name one net. Objects in islands that reach no net at all are absent.
    pub net_gaps: BTreeMap<Uuid, NetGap>,
    /// One entry per known membership of each ambiguous group containing tracks or arcs.
    /// Retain the affected nets without assigning the group's copper to any one of them.
    pub(super) routed_gaps: Vec<(usize, NetGap)>,
    /// Intent membership index behind each routed object's entry in `names`, so a caller can
    /// look up the persistent net of the same island without re-resolving it.
    pub routed_members: BTreeMap<Uuid, usize>,
    /// The membership table that indexed `routed_members` when it was the accepted persistent
    /// memberships; `None` when board intent was empty and indices are raw net indices.
    pub(crate) accepted_intent: Option<super::via_nets::Memberships>,
}

/// Why routed copper in a [`CopperPresentation`] has no single resolved display net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetGap {
    /// The island's pads, board assignments or via targets name two or more nets.
    Conflict,
    /// An explicit via assignment on the island targets a net that is not active.
    Unresolved,
}

impl NetGap {
    /// The stable inspection spelling reported as `net_status`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Conflict => "conflict",
            Self::Unresolved => "unresolved",
        }
    }
}

/// Unambiguous net presentation derived from already-resolved copper contacts.
pub(super) struct NetPresentation {
    pub(super) names: BTreeMap<Uuid, String>,
    pub(super) net_memberships: Vec<Option<usize>>,
    pub(super) net_ids: Vec<Option<Uuid>>,
    pub(super) net_gaps: BTreeMap<Uuid, NetGap>,
    pub(super) routed_gaps: Vec<(usize, NetGap)>,
    pub(super) routed_members: BTreeMap<Uuid, usize>,
    pub(super) accepted_intent: Option<super::via_nets::Memberships>,
}

/// Resolved pad geometry and net membership used by connectivity, DRC and footprint edits.
#[derive(Clone)]
pub(crate) struct Land {
    pub(super) key: (String, String),
    pub(super) corners: [Point; 4],
    pub(super) layers: Vec<Uuid>,
    pub(super) net: Option<String>,
    /// The pad's own accepted or board-authored membership, only on real lands. A
    /// barrel-only projection still connects copper but does not name a role pad.
    pub(super) role_membership: Option<usize>,
    pub(super) plated_slot: Option<super::slot::ResolvedPlatedSlot>,
    /// Physical layer group within one electrical pad.
    pub(super) group: usize,
    /// Centre and diameter of the plated round hole through this land.
    pub(super) round_drill: Option<(Point, i64)>,
    pub(super) center: Point,
    shape: PadShape,
    analytic: Option<super::view::AnalyticLand>,
    corner_radius_nm: i64,
    size_nm: (i64, i64),
}

impl Land {
    pub(super) fn validate_material(&self) -> Result<(), String> {
        if self.shape.uses_analytic_material() && self.analytic.is_none() {
            return Err(format!("Compound material for {} pad {} could not be placed in the board coordinate range.", self.key.0, self.key.1));
        }
        Ok(())
    }

    /// Smallest ring of copper around the plated round hole on this land's layer group.
    pub(super) fn circular_ring_nm(&self) -> Option<f64> {
        self.round_drill.map(|(center, drill)| self.contour().boundary_margin_nm(center) - drill as f64 / 2.)
    }

    /// Derive the outer copper contour, which also bounds a pad's contained plated hole.
    /// Routing clearance treats the entire land as occupied, including the enclosed opening.
    pub(super) fn contour(&self) -> PadContour {
        if let Some(super::view::AnalyticLand { regions, .. }) = &self.analytic {
            return PadContour::from_regions(regions.clone(), self.center);
        }
        PadContour::pad(self.center, self.corners, &self.shape, self.corner_radius_nm, self.size_nm)
    }
}

impl<'a> BoardView<'a> {
    /// Authored track segments in stable ID order.
    pub fn tracks(self) -> &'a [Track] {
        &self.project().board.tracks
    }

    /// Authored vias in stable ID order.
    pub fn vias(self) -> &'a [Via] {
        &self.project().board.vias
    }

    /// Group physical pads, tracks, vias and circular arcs into islands joined by overlapping
    /// copper: tracks and arcs on a shared layer, vias on any layer. Legacy center-only markers
    /// and unconfigured pads have no copper and stay isolated. Teardrops return an error.
    pub fn copper(self) -> Result<Copper, String> {
        self.copper_with_workers(super::parallel::default_worker_count())
    }

    /// Resolve copper with at most `workers` native workers (`0` requests available cores, capped at 16).
    /// WebAssembly runs serially and an existing zone fill retains the same authority.
    pub fn copper_with_workers(self, workers: usize) -> Result<Copper, String> {
        self.require_no_teardrops()?;
        if let Some(Ok(fill)) = self.filled_zones() {
            return Ok(fill.copper.clone());
        }
        let lands = lands(self);
        lands.iter().try_for_each(Land::validate_material)?;
        let items = CopperItems { lands: &lands, tracks: self.tracks(), vias: self.vias(), arcs: self.arc_tracks() };
        Ok(build_islands(items, None, workers)?.0)
    }

    /// Where routed copper would go if footprint `id` took the given pose: the tracks whose ends
    /// ride on its pads, with those ends moved as `pcb.set_footprint_transform` would move them.
    /// For previews only; nothing is edited, and an unknown ID carries nothing. Teardrops and an
    /// arc that ends on one of its pads return the error the move itself would give.
    pub fn carried_tracks(self, id: &str, position: Point, rotation: u16, bottom: bool) -> Result<Vec<Track>, String> {
        self.require_no_teardrops()?;
        let moved = BTreeSet::from([id.to_owned()]);
        self.require_no_attached_arcs(&moved)?;
        let Some(number) = crate::schematic::wiring::parse_id(id, "footprint-").filter(|_| !self.tracks().is_empty()) else {
            return Ok(Vec::new());
        };
        let mut next = self.project().clone();
        let board = std::sync::Arc::make_mut(&mut next.board);
        let Ok(index) = board.footprints.binary_search_by_key(&number, |f| f.id) else { return Ok(Vec::new()) };
        let footprint = &mut board.footprints[index];
        (footprint.x_nm, footprint.y_nm, footprint.rotation, footprint.bottom) = (position.x_nm, position.y_nm, rotation, bottom);
        let Some(after) = next.board_view(self.target) else { return Ok(Vec::new()) };
        carry(self, after, &moved).map_err(str::to_owned)
    }

    /// Refuse to move the `moved` footprints (by footprint ID) when a circular track ends on one
    /// of their pads. A straight track stretches to follow its pad, but an arc cannot stretch and
    /// stay a circular arc, so the move would leave it behind. The message names the part. An arc
    /// that only passes over a pad, or ends on a pad of another part, does not count.
    pub fn require_no_attached_arcs(self, moved: &BTreeSet<String>) -> Result<(), String> {
        if self.arc_tracks().is_empty() || moved.is_empty() {
            return Ok(());
        }
        let pads = PadContacts::new(carrying_lands(self, moved));
        let attached = self
            .arc_tracks()
            .iter()
            .find_map(|arc| [arc.start, arc.end].into_iter().find_map(|end| pads.holding(arc.layer, arc.width_nm, end).next()));
        let Some(land) = attached else { return Ok(()) };
        let (id, pad) = &land.key;
        let part = self.footprints().find(|footprint| footprint.id == *id).map_or_else(|| id.clone(), |footprint| super::near::label(&footprint));
        Err(format!(
            "{part} cannot move: a circular track ends on its pad {pad}, and circular tracks cannot follow a part. \
             Replace that circular track with straight tracks or delete it, then move the part."
        ))
    }

    /// Resolve one unambiguous intended net per copper island, including explicit isolated vias
    /// and circular arcs. Conflicting contacts expose no arbitrary display net; physical islands
    /// remain separate. Teardrops return an error rather than incomplete membership.
    pub fn copper_nets(self) -> Result<BTreeMap<Uuid, String>, String> {
        self.copper_with_nets().map(|(_, nets)| nets)
    }

    /// Resolve physical islands and complete authored/contact-derived intent in one contact pass,
    /// including circular arcs. Teardrops return an error before any partial geometry is resolved.
    pub fn copper_with_nets(self) -> Result<(Copper, BTreeMap<Uuid, String>), String> {
        let projected = self.copper_presentation(false)?;
        Ok((projected.copper, projected.names))
    }

    /// Resolve optional persistent colors in the same contact pass as the existing display names,
    /// including circular arcs. When IDs are omitted, no additional registry reconciliation is
    /// performed. Teardrops return an error before any partial geometry is resolved.
    pub fn copper_presentation(self, include_ids: bool) -> Result<CopperPresentation, String> {
        self.copper_presentation_with_fill(include_ids, self.filled_zones().and_then(Result::ok).as_deref())
    }

    /// [`Self::copper_presentation`] without IDs, with islands from `fill` instead of the live
    /// one, for a captured run. `None` takes them from routed copper and pads.
    pub(crate) fn copper_presentation_from(self, fill: Option<&super::fill::Fill>) -> Result<CopperPresentation, String> {
        self.copper_presentation_with_fill(false, fill)
    }

    /// Resolve islands and nets from routed copper and pads alone, ignoring any
    /// filled zone, so the result does not depend on fill state. Display names
    /// only; teardrops return an error.
    pub(crate) fn routed_copper_presentation(self) -> Result<CopperPresentation, String> {
        self.copper_presentation_with_fill(false, None)
    }

    /// Shared presentation pass; takes islands from `fill`, or from routed copper and pads
    /// without one.
    /// Returns an error for unsupported copper just like [`Self::copper_presentation`].
    pub fn copper_presentation_with_fill(self, include_ids: bool, fill: Option<&super::fill::Fill>) -> Result<CopperPresentation, String> {
        self.require_no_teardrops()?;
        let (lands, pad_memberships) = lands_and_pad_memberships(self, include_ids);
        let (tracks, vias, arcs) = (self.tracks(), self.vias(), self.arc_tracks());
        let items = CopperItems { lands: &lands, tracks, vias, arcs };
        let (copper, members) = match fill {
            Some(fill) => (fill.copper.clone(), fill.members.clone()),
            None => islands_with_arcs(items)?,
        };
        let join_pads = vias.iter().any(|v| v.net_assignment.is_some());
        let physical_representatives = join_pads.then(|| members.iter().map(|nodes| nodes.first().copied()).collect::<Vec<_>>());
        let members = if join_pads { with_logical_pad_contacts(&lands, &copper, members, &DirectPadTies::capture(self)) } else { members };
        let NetPresentation { names, net_memberships, net_ids, net_gaps, routed_gaps, routed_members, accepted_intent } =
            self.net_presentation_from_contacts(&lands, &members, include_ids, physical_representatives);
        let pad_nets = accepted_pad_nets(accepted_intent.as_ref().filter(|_| include_ids), pad_memberships);
        Ok(CopperPresentation { copper, names, net_memberships, net_ids, pad_nets, net_gaps, routed_gaps, routed_members, accepted_intent })
    }

    /// Resolve display names, physical island net memberships and optional persistent IDs from
    /// prepared contacts without repeating the geometry traversal.
    pub(super) fn net_presentation_from_contacts(
        self,
        lands: &[Land],
        members: &[Vec<usize>],
        include_ids: bool,
        physical_representatives: Option<Vec<Option<usize>>>,
    ) -> NetPresentation {
        let (tracks, vias, arcs) = (self.tracks(), self.vias(), self.arc_tracks());
        let items = CopperItems { lands, tracks, vias, arcs };
        let intent_is_accepted = include_ids || self.project().board_intent_is_accepted();
        let intent = if include_ids { self.project().accepted_net_memberships() } else { self.project().board_intent_memberships() };
        let (island_net, gaps) = island_memberships(self.project(), items, members, &intent);
        let mut nets = BTreeMap::new();
        let mut net_gaps = BTreeMap::new();
        let mut routed_members = BTreeMap::new();
        let mut routed_gaps = Vec::new();
        for ((nodes, &member), gap) in members.iter().zip(&island_net).zip(gaps) {
            if let Some(IslandGap { reason, memberships }) = gap {
                net_gaps.extend(routed_ids(nodes, items).map(|id| (id, reason)));
                let first_via = lands.len() + tracks.len();
                if nodes.iter().any(|&n| (lands.len()..first_via).contains(&n) || n >= first_via + vias.len()) {
                    routed_gaps.extend(memberships.into_iter().map(|id| (id, reason)));
                }
                continue;
            }
            let Some(member) = member else { continue };
            let name = intent.names.get(&member).cloned().or_else(|| nodes.iter().find_map(|n| lands.get(*n)?.net.clone()));
            let Some(name) = name else { continue };
            for id in routed_ids(nodes, items) {
                nets.insert(id, name.clone());
                routed_members.insert(id, member);
            }
        }
        let net_memberships = if let Some(representatives) = physical_representatives {
            // Contact groups resolve intent across separated pads. Publish that membership at
            // the physical island indices consumed by the renderer and pickers.
            let mut by_node = vec![None; lands.len() + tracks.len() + vias.len() + arcs.len()];
            for (nodes, &membership) in members.iter().zip(&island_net) {
                for &node in nodes {
                    by_node[node] = membership;
                }
            }
            representatives.into_iter().map(|node| node.and_then(|node| by_node[node])).collect()
        } else {
            island_net
        };
        let net_ids = if include_ids {
            let ids: BTreeMap<_, _> = intent.ids.iter().map(|(&id, &member)| (member, id)).collect();
            net_memberships.iter().map(|member| member.and_then(|index| ids.get(&index).copied())).collect()
        } else {
            Vec::new()
        };
        let accepted_intent = intent_is_accepted.then_some(intent);
        NetPresentation { names: nets, net_memberships, net_ids, net_gaps, routed_gaps, routed_members, accepted_intent }
    }

    /// Resolve query memberships from authored copper, including circular arcs and direct pad
    /// contacts. Never read zone fill: caching a completed fill must not change query results.
    /// Fails closed if any circular arc or compound pad fails geometric validation.
    pub(super) fn copper_query_memberships(self, intent: &super::via_nets::Memberships) -> Result<BTreeMap<Uuid, usize>, String> {
        let lands = lands(self);
        lands.iter().try_for_each(Land::validate_material)?;
        let items = CopperItems { lands: &lands, tracks: self.tracks(), vias: self.vias(), arcs: self.arc_tracks() };
        let (copper, members) = islands_with_arcs(items)?;
        let members = with_logical_pad_contacts(items.lands, &copper, members, &DirectPadTies::capture(self));
        let (memberships, _) = island_memberships(self.project(), items, &members, intent);
        Ok(members
            .iter()
            .zip(memberships)
            .filter_map(|(nodes, membership)| membership.map(|membership| (nodes, membership)))
            .flat_map(|(nodes, membership)| routed_ids(nodes, items).map(move |id| (id, membership)))
            .collect())
    }
}

/// Keep the intrinsic identities available when a group cannot have a unique owner.
struct IslandGap {
    reason: NetGap,
    memberships: BTreeSet<usize>,
}

/// Resolve one intended membership and optional gap reason for each supplied group of contact
/// nodes. Missing, conflicting, or unresolved intent yields no membership; names are not identity.
fn island_memberships(
    project: &Project,
    items: CopperItems<'_>,
    members: &[Vec<usize>],
    intent: &super::via_nets::Memberships,
) -> (Vec<Option<usize>>, Vec<Option<IslandGap>>) {
    let intrinsic = super::via_nets::node_membership_with_arcs(project, items, intent);
    members
        .iter()
        .map(|nodes| {
            let unresolved = nodes
                .iter()
                .filter_map(|n| n.checked_sub(items.lands.len() + items.tracks.len()).and_then(|i| items.vias.get(i)))
                .any(|v| v.net_assignment.is_some_and(|a| project.via_net_state(a) != "active"));
            let ids: BTreeSet<_> = nodes.iter().filter_map(|n| intrinsic[*n]).collect();
            // Two named nets outrank an inactive target: the copper is shorted either way.
            let gap = if ids.len() > 1 {
                Some(NetGap::Conflict)
            } else if unresolved {
                Some(NetGap::Unresolved)
            } else {
                None
            };
            let member = if unresolved || ids.len() != 1 { None } else { ids.first().copied() };
            (member, gap.map(|reason| IslandGap { reason, memberships: ids }))
        })
        .unzip()
}

/// Project routed identities from the node order used by the copper builder: lands first,
/// then straight tracks, vias, and arcs. Lands do not produce routed identities.
fn routed_ids<'a>(nodes: &'a [usize], items: CopperItems<'a>) -> impl Iterator<Item = Uuid> + 'a {
    nodes.iter().filter_map(move |node| {
        let index = node.checked_sub(items.lands.len())?;
        items
            .tracks
            .get(index)
            .map(|t| t.id)
            .or_else(|| index.checked_sub(items.tracks.len()).and_then(|i| items.vias.get(i)).map(|v| v.id))
            .or_else(|| index.checked_sub(items.tracks.len() + items.vias.len()).and_then(|i| items.arcs.get(i)).map(|a| a.id))
    })
}

/// Resolve each physical pad's land, layers and net once per snapshot. Markers without
/// physical copper and pads on an unconfigured board are omitted.
pub(super) fn lands(view: BoardView<'_>) -> Vec<Land> {
    lands_from_footprints(view.footprints())
}

/// A projected pad's footprint ID and number with its accepted membership.
type PadMembership = ((String, String), usize);

/// Net side of the presentation: each pad's own accepted persistent net and membership.
///
/// A pad's logical net depends on neither contact nor copper layers, so neither a shorted island
/// nor a board without copper setup can hide it. Returns an empty map without accepted
/// `intent` (presentations built without IDs); pads whose membership has no active persistent ID
/// are omitted.
fn accepted_pad_nets(
    intent: Option<&super::via_nets::Memberships>,
    pad_memberships: Vec<PadMembership>,
) -> BTreeMap<(String, String), (Uuid, usize)> {
    let Some(intent) = intent else { return BTreeMap::new() };
    let ids: BTreeMap<_, _> = intent.ids.iter().map(|(&id, &member)| (member, id)).collect();
    pad_memberships.into_iter().filter_map(|(key, member)| Some((key, (*ids.get(&member)?, member)))).collect()
}

/// Project the footprints once into copper lands and, when `with_memberships` is set, each
/// projected pad's accepted membership keyed by footprint ID and pad number. Memberships come
/// from the pads themselves, so a pad without copper lands (no resolved copper layers) is still
/// listed; pads without a membership are absent. Without `with_memberships` the list is empty.
fn lands_and_pad_memberships(view: BoardView<'_>, with_memberships: bool) -> (Vec<Land>, Vec<PadMembership>) {
    let mut memberships = Vec::new();
    let mut lands = Vec::new();
    for footprint in view.footprints() {
        let id = footprint.id.clone();
        for pad in footprint.pads {
            if with_memberships && let Some(member) = pad.net_membership {
                memberships.push(((id.clone(), pad.number.clone()), member));
            }
            lands.extend(split_lands(&id, pad));
        }
    }
    (lands, memberships)
}

/// Reuse already projected footprints, including bounded checker preparation batches.
pub(super) fn lands_from_footprints<'a>(footprints: impl Iterator<Item = super::view::FootprintView<'a>>) -> Vec<Land> {
    footprints
        .flat_map(|footprint| {
            let id = footprint.id.clone();
            footprint.pads.into_iter().flat_map(move |pad| split_lands(&id, pad))
        })
        .collect()
}

/// Keep one node for ordinary pads and one for each changed layer group. The physical
/// barrel remains a member of the island on layers where the copper land is omitted.
pub(super) fn split_lands(id: &str, pad: super::view::PadView) -> impl Iterator<Item = Land> + use<> {
    let base = pad.default_copper_land();
    let entries = pad.stack.map_or_else(Vec::new, |stack| stack.copper);
    let drill = pad.drill_nm.map(|diameter| (pad.center, diameter));
    let mut layers = match pad.copper_layers {
        Some(CopperLayers::Resolved { layers, .. }) => layers,
        _ => Vec::new(),
    };
    if !entries.is_empty() {
        layers.retain(|id| entries.iter().all(|(layer, _)| layer != id));
    }
    let key = (id.to_owned(), pad.number);
    let net = pad.net;
    let membership = pad.net_membership;
    let center = pad.center;
    let plated_slot = pad.plated_slot;
    let make = move |key, net, role_membership, group, land: super::view::PadLand, layers, round_drill| Land {
        key,
        corners: land.corners,
        layers,
        net,
        role_membership,
        plated_slot,
        group,
        round_drill,
        center: land.center,
        shape: land.shape,
        analytic: land.analytic,
        corner_radius_nm: land.corner_radius_nm,
        size_nm: land.size_nm,
    };
    let secondary_key = (!entries.is_empty()).then(|| key.clone());
    let secondary_net = (!entries.is_empty()).then(|| net.clone()).flatten();
    let primary = base.filter(|_| !layers.is_empty()).map(|land| make(key, net, membership, 0, land, layers, drill));
    primary.into_iter().chain(entries.into_iter().enumerate().filter_map(move |(index, (layer, land))| {
        let key = secondary_key.as_ref()?.clone();
        if let Some(land) = land {
            return Some(make(key, secondary_net.clone(), membership, index + 1, land, vec![layer], drill));
        }
        let (_, diameter) = drill?;
        let barrel =
            super::padstack::LandGeometry { width_nm: diameter, height_nm: diameter, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 }
                .place(center, &|point| point);
        Some(make(key, secondary_net.clone(), None, index + 1, barrel, vec![layer], None))
    }))
}

/// Compare direct contacts against one edited pad while keeping the rest of the copper
/// fixed. A pad may gain or lose geometry groups without changing its electrical identity.
pub(super) fn pad_edit_loses_contact(before: BoardView<'_>, after: BoardView<'_>, id: &str, number: &str) -> bool {
    let groups = |view: BoardView<'_>| {
        view.footprint(id)
            .into_iter()
            .flat_map(|footprint| footprint.pads)
            .filter(|pad| pad.number == number)
            .flat_map(|pad| split_lands(id, pad))
            .collect::<Vec<_>>()
    };
    let old = groups(before);
    let new = groups(after);
    let builder =
        |lands: &[Land]| IslandBuilder::try_with_arcs(CopperItems { lands, tracks: before.tracks(), vias: before.vias(), arcs: before.arc_tracks() });
    let (Ok(old_index), Ok(new_index)) = (builder(&old), builder(&new)) else { return true };
    (0..old_index.shapes.len() - old.len()).any(|other| {
        (0..old.len()).any(|pad| old_index.routed_contact(other + old.len(), pad))
            && !(0..new.len()).any(|pad| new_index.routed_contact(other + new.len(), pad))
    })
}

/// Detect a lost direct contact, even if another route still connects the two objects.
/// This is a geometry-only edit: the pad, track and via indices must be stable across candidates.
pub(super) fn loses_contact(before: BoardView<'_>, after: BoardView<'_>, copper: &BTreeSet<Uuid>, footprints: &BTreeSet<String>) -> bool {
    let old_lands = lands(before);
    let new_lands = lands(after);
    if before.tracks().len() != after.tracks().len()
        || before.vias().len() != after.vias().len()
        || !old_lands.iter().map(|land| &land.key).eq(new_lands.iter().map(|land| &land.key))
    {
        return true;
    }
    let old = IslandBuilder::new(&old_lands, before.tracks(), before.vias());
    let new = IslandBuilder::new(&new_lands, after.tracks(), after.vias());
    let moved: Vec<_> = old_lands
        .iter()
        .map(|land| footprints.contains(&land.key.0))
        .chain(before.tracks().iter().map(|track| copper.contains(&track.id)))
        .chain(before.vias().iter().map(|via| copper.contains(&via.id)))
        .collect();
    let siblings = |index: usize| {
        let Some(land) = new_lands.get(index) else { return index..index + 1 };
        let start = new_lands[..index].iter().rev().take_while(|peer| peer.key == land.key).count();
        let end = new_lands[index + 1..].iter().take_while(|peer| peer.key == land.key).count();
        index - start..index + end + 1
    };
    let lost = |i: usize, j: usize| {
        (moved[i] || moved[j]) && old.routed_contact(i, j) && !siblings(i).any(|a| siblings(j).any(|b| new.routed_contact(a, b)))
    };
    for i in 0..moved.len() {
        if let Some(index) = &old.index {
            let mut search = Search::default();
            index.begin(&mut search, 0.);
            loop {
                match index.next(i, &mut search) {
                    Hit::Candidate(j) if lost(i, j) => return true,
                    Hit::Candidate(_) | Hit::Pending => continue,
                    Hit::Done => break,
                }
            }
        } else if (0..i).any(|j| lost(i, j)) {
            return true;
        }
    }
    false
}

/// Union-find over lands, then tracks, then vias. Returns islands plus each island's member
/// node indices, numbered in that order.
pub(super) fn islands(lands: &[Land], tracks: &[Track], vias: &[Via]) -> (Copper, Vec<Vec<usize>>) {
    islands_with_workers(lands, tracks, vias, super::parallel::default_worker_count())
}

/// Union-find over lands, tracks and vias using at most `workers` native threads; island and
/// member order do not depend on the worker count.
pub(super) fn islands_with_workers(lands: &[Land], tracks: &[Track], vias: &[Via], workers: usize) -> (Copper, Vec<Vec<usize>>) {
    let items = CopperItems { lands, tracks, vias, arcs: &[] };
    build_islands(items, None, workers).unwrap_or_default()
}

/// Union-find over lands, tracks, vias and circular arcs, numbered in that order.
/// Fails closed if any arc fails geometric validation.
pub(super) fn islands_with_arcs(items: CopperItems<'_>) -> Result<(Copper, Vec<Vec<usize>>), String> {
    build_islands(items, None, super::parallel::default_worker_count())
}

/// Union-find using pre-validated [`ArcGeometry`] values so callers that also inspect arc
/// geometry do not convert each arc twice.
pub(super) fn islands_with_arc_geoms(items: CopperItems<'_>, arc_geoms: &[ArcGeometry]) -> (Copper, Vec<Vec<usize>>) {
    islands_with_arc_geoms_with_workers(items, arc_geoms, super::parallel::default_worker_count())
}

/// Resolve pad, track, via and arc copper islands using at most `workers` native threads.
pub(super) fn islands_with_arc_geoms_with_workers(items: CopperItems<'_>, arc_geoms: &[ArcGeometry], workers: usize) -> (Copper, Vec<Vec<usize>>) {
    build_islands_with_geoms(items, arc_geoms, None, workers)
}

/// Join direct pad contacts while keeping intentional cross-net tie edges out of the
/// logical roots. Routed contacts are already in `members` and are never removed.
pub(super) fn with_logical_pad_contacts(lands: &[Land], copper: &Copper, members: Vec<Vec<usize>>, ties: &DirectPadTies) -> Vec<Vec<usize>> {
    with_logical_pad_contacts_with_workers(lands, copper, members, ties, super::parallel::default_worker_count())
}

/// Merges islands through direct pad contacts other than approved tie edges, using the requested
/// worker budget without changing island or member order.
/// `copper` must map each land to its matching index in `members`.
pub(super) fn with_logical_pad_contacts_with_workers(
    lands: &[Land],
    copper: &Copper,
    members: Vec<Vec<usize>>,
    ties: &DirectPadTies,
    workers: usize,
) -> Vec<Vec<usize>> {
    let contours: Vec<_> = lands.iter().map(Land::contour).collect();
    let bounds: Vec<_> = contours.iter().map(PadContour::bounds).collect();
    let mut parent: Vec<usize> = (0..members.len()).collect();
    join_pad_contacts(lands, &contours, &bounds, ties, workers, &mut parent, |i| copper.pads[&lands[i].key]);
    let mut merged = BTreeMap::<usize, Vec<usize>>::new();
    for (island, nodes) in members.into_iter().enumerate() {
        merged.entry(find(&mut parent, island)).or_default().extend(nodes);
    }
    merged
        .into_values()
        .map(|mut nodes| {
            nodes.sort_unstable();
            nodes
        })
        .collect()
}

/// Find an island's canonical root, compressing its path in the local union-find table.
fn find(parent: &mut [usize], mut node: usize) -> usize {
    while parent[node] != node {
        parent[node] = parent[parent[node]];
        node = parent[node];
    }
    node
}

/// Merge two local contact groups, retaining the lower root for deterministic island ordering.
fn join(parent: &mut [usize], a: usize, b: usize) {
    let (a, b) = (find(parent, a), find(parent, b));
    if a != b {
        parent[a.max(b)] = a.min(b);
    }
}

#[cfg(feature = "copper-test-diagnostics")]
std::thread_local! {
    static SYNCHRONOUS_CONTACT_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Return and reset the current thread's synchronous full contact builds for editor tests.
#[cfg(feature = "copper-test-diagnostics")]
pub fn take_synchronous_contact_builds() -> usize {
    SYNCHRONOUS_CONTACT_BUILDS.with(|count| count.replace(0))
}

/// Build islands from copper contours and arcs. Footprint edit validation also joins direct pad pairs.
fn build_islands(items: CopperItems<'_>, pad_contacts: Option<&DirectPadTies>, workers: usize) -> Result<(Copper, Vec<Vec<usize>>), String> {
    let arc_geoms = items.arcs.iter().map(ArcGeometry::from_track).collect::<Result<Vec<_>, _>>()?;
    Ok(build_islands_with_geoms(items, &arc_geoms, pad_contacts, workers))
}

/// Build islands from pre-validated arc geometries, reusing pad contours when sweeping pad pairs.
fn build_islands_with_geoms(
    items: CopperItems<'_>,
    arc_geoms: &[ArcGeometry],
    pad_contacts: Option<&DirectPadTies>,
    workers: usize,
) -> (Copper, Vec<Vec<usize>>) {
    #[cfg(feature = "copper-test-diagnostics")]
    SYNCHRONOUS_CONTACT_BUILDS.with(|count| count.set(count.get().saturating_add(1)));
    #[cfg(test)]
    WHOLE_BOARD_ISLANDS.set(WHOLE_BOARD_ISLANDS.get() + 1);
    let pad_contours: Vec<_> = items.lands.iter().map(Land::contour).collect();
    let mut builder = IslandBuilder::with_arcs_and_pads(items, &pad_contours, arc_geoms);
    let first = builder.node;
    let total = builder.parent.len() - first;
    let active = super::parallel::effective_workers(workers, total, 256);
    if active > 1
        && let Some(index) = &builder.index
    {
        let forests = contact_forests(active, total, builder.parent.len(), |start, end, parent| {
            let mut search = Search::default();
            for i in first + start..first + end {
                index.begin(&mut search, 0.);
                loop {
                    match index.next(i, &mut search) {
                        Hit::Pending => continue,
                        Hit::Done => break,
                        Hit::Candidate(j) => {
                            if find(parent, i) != find(parent, j) && builder.joins(i, j) {
                                join(parent, i, j);
                            }
                        }
                    }
                }
            }
        });
        merge_contact_forests(&mut builder.parent, forests);
    } else {
        while !builder.step(usize::MAX) {}
    }
    if let Some(ties) = pad_contacts {
        join_pad_contacts(items.lands, &pad_contours, &builder.bounds[..items.lands.len()], ties, workers, &mut builder.parent, |i| i);
    }
    builder.finish_with_arcs(items)
}

// Counts unbounded whole-board island passes on the test thread, so a regression can show that
// an edit adds none.
#[cfg(test)]
thread_local! {
    pub(in crate::board) static WHOLE_BOARD_ISLANDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether a via touches any pad, straight or arc track, or other via on a layer it reaches, by the
/// island builder's own contact tests. One pass over the board's copper without resolving islands; a
/// bounding-box test rejects distant items before any contour is built.
/// Invalid arc geometry is an error, as it is for island building.
pub(super) fn via_touches_copper(view: BoardView<'_>, via: &Via) -> Result<bool, String> {
    let radius = via.diameter_nm as f64 / 2.;
    let shape = CopperShape::Linear(PadContour::capsule(via.at, via.at, radius));
    let reach = shape.bounds();
    let near = |b: [f64; 4]| b[0] <= reach[2] && b[2] >= reach[0] && b[1] <= reach[3] && b[3] >= reach[1];
    let segment = |a: Point, b: Point, half: f64| {
        near([a.x_nm.min(b.x_nm) as f64 - half, a.y_nm.min(b.y_nm) as f64 - half, a.x_nm.max(b.x_nm) as f64 + half, a.y_nm.max(b.y_nm) as f64 + half])
            && CopperShape::Linear(PadContour::capsule(a, b, half)).touches(&shape)
    };
    if view.tracks().iter().any(|t| via.reaches(t.layer) && segment(t.start, t.end, t.width_nm as f64 / 2.))
        || view.vias().iter().any(|v| v.id != via.id && v.shares_layer(via) && segment(v.at, v.at, v.diameter_nm as f64 / 2.))
        || lands_from_footprints(view.footprints_meeting(reach))
            .iter()
            .filter(|land| land.layers.iter().any(|&layer| via.reaches(layer)))
            .map(Land::contour)
            .any(|contour| near(contour.bounds()) && CopperShape::Linear(contour).touches(&shape))
    {
        return Ok(true);
    }
    for arc in view.arc_tracks().iter().filter(|arc| via.reaches(arc.layer)) {
        let arc = CopperShape::Arc(ArcGeometry::from_track(arc)?);
        if near(arc.bounds()) && arc.touches(&shape) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether two non-arc copper contours touch: the narrow phase island building applies
/// to every pad, straight track and via pair. Pad lands come from [`Land::contour`];
/// straight tracks and vias are round-ended capsules of half their width or diameter.
/// Tangency counts as contact; a failed analytic-material query does not. Consumers
/// that must agree with copper connectivity call this instead of their own test.
pub(super) fn linear_copper_touches(a: &PadContour, b: &PadContour) -> bool {
    a.touches(b)
}

/// The round copper disc of radius `radius_nm` at `at`: a via pad, or the end cap of a
/// track or arc, as island building models it.
pub(super) fn round_end(at: Point, radius_nm: f64) -> PadContour {
    PadContour::capsule(at, at, radius_nm)
}

/// Copper contact primitive for island building: a linear pad/track/via contour or an arc.
enum CopperShape {
    Linear(PadContour),
    Arc(ArcGeometry),
}

impl CopperShape {
    /// Exact contact test shared across pads, straight tracks, vias and circular arcs.
    fn touches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Linear(a), Self::Linear(b)) => linear_copper_touches(a, b),
            (Self::Arc(a), Self::Linear(b)) | (Self::Linear(b), Self::Arc(a)) => {
                if b.resolved_regions().is_some() {
                    PadContour::from_arc(*a).touches(b)
                } else {
                    a.touches_contour(b)
                }
            }
            (Self::Arc(a), Self::Arc(b)) => a.touches_arc(b),
        }
    }

    /// Axis-aligned bounding box for quick rejection before narrow-phase contact checks.
    fn bounds(&self) -> [f64; 4] {
        match self {
            Self::Linear(c) => c.bounds(),
            Self::Arc(a) => a.bounds(),
        }
    }

    /// Four-axis bounds for the broad-phase spatial index.
    fn pair_bounds(&self) -> PairBounds {
        match self {
            Self::Linear(c) => PairBounds::from_contour(c),
            Self::Arc(a) => PairBounds::from_arc(a),
        }
    }
}

/// Build linear revision-comparison islands, including direct pad contact, using
/// the same exact contact predicate as routed islands. The count measures unordered
/// bounds overlaps before the contact test; dense envelopes can still be expensive.
pub(super) fn comparison_islands(lands: &[Land], tracks: &[Track], vias: &[Via], ties: &DirectPadTies) -> (Vec<Vec<usize>>, usize) {
    // This traversal supplies its own candidates; skip building the pair index.
    let mut builder = IslandBuilder::linear(lands, tracks, vias, |_| true);
    let index = BoundsIndex::new(builder.bounds.clone());
    let mut candidates = 0;
    for (i, envelope) in builder.bounds.iter().copied().enumerate() {
        for j in index.candidates(envelope, 0.).into_iter().take_while(|&j| j < i) {
            candidates += 1;
            // Only direct pad contacts can be intentional ties, never a routed bridge.
            if let (Some(a), Some(b)) = (lands.get(i), lands.get(j))
                && allows_direct_pad_tie(ties.member(&a.key), ties.member(&b.key))
            {
                continue;
            }
            if builder.routed_contact(i, j) {
                join(&mut builder.parent, i, j);
            }
        }
    }
    (builder.finish(lands, tracks, vias).1, candidates)
}

/// Copper items (pads, tracks, vias and arcs together) below which island contact phases enumerate
/// neighbors directly instead of building a bounds index. Retains the original small-board
/// threshold for contact preparation.
pub(super) const PAIRWISE_BELOW: usize = 128;

/// Whether island contact phases enumerate lower-numbered neighbors directly for `items`
/// copper items instead of using a bounds index. Both paths apply the same layer and contact tests.
fn compares_every_pair(items: usize) -> bool {
    items < PAIRWISE_BELOW
}

/// Resumable pair enumeration for the existing copper-island predicates. Small boards enumerate
/// lower-numbered neighbors directly; larger ones traverse a four-axis bounds tree. A step
/// charges every visited branch and leaf, not just emitted pairs. Overlap in all projections
/// can still require visiting every eligible pair.
/// Pad-to-pad contacts stay separate from legacy clearance islands.
pub(super) struct IslandBuilder {
    parent: Vec<usize>,
    shapes: Vec<CopperShape>,
    bounds: Vec<[f64; 4]>,
    /// `Some(layers)` for single/multi-layer items (pads, tracks, arcs); `None` for through vias.
    layers: Vec<Option<Vec<Uuid>>>,
    /// None when lower-numbered neighbors are enumerated directly.
    index: Option<PairIndex>,
    search: Search,
    /// The node being joined to its lower-numbered neighbors.
    node: usize,
    /// That node's remaining neighbors to test.
    nearby: Nearby,
    /// Intentional pad edges to omit when a resumable logical contact pass is requested.
    direct_pad_ties: Vec<Option<(usize, usize)>>,
    #[cfg(test)]
    pub(super) walk_work: WalkWork,
}

/// Work in the current contact phase, excluding index construction and output grouping.
#[cfg(test)]
#[derive(Default)]
pub(super) struct WalkWork {
    pub(super) units: usize,
    pub(super) candidates: usize,
    pub(super) contacts: usize,
}

/// The lower-numbered nodes still to test against the current node.
enum Nearby {
    /// Not looked up yet.
    Lookup,
    /// An active search. When enumerating directly, this is the exclusive upper bound of
    /// the remaining neighbors. Indexed builders resume their separate traversal cursor.
    Active(usize),
}

impl IslandBuilder {
    /// Capture bounded linear primitive contours once, without evaluating any contact pairs.
    pub(super) fn new(lands: &[Land], tracks: &[Track], vias: &[Via]) -> Self {
        Self::linear(lands, tracks, vias, compares_every_pair)
    }

    /// Capture linear copper once for normal traversal or a caller-supplied candidate index.
    fn linear(lands: &[Land], tracks: &[Track], vias: &[Via], pairwise: impl FnOnce(usize) -> bool) -> Self {
        let shapes: Vec<_> = lands
            .iter()
            .map(|l| CopperShape::Linear(l.contour()))
            .chain(tracks.iter().map(|t| CopperShape::Linear(PadContour::capsule(t.start, t.end, t.width_nm as f64 / 2.))))
            .chain(vias.iter().map(|v| CopperShape::Linear(round_end(v.at, v.diameter_nm as f64 / 2.))))
            .collect();
        let bounds: Vec<_> = shapes.iter().map(CopperShape::bounds).collect();
        let layers: Vec<_> = lands
            .iter()
            .map(|l| Some(l.layers.clone()))
            .chain(tracks.iter().map(|t| Some(vec![t.layer])))
            .chain(vias.iter().map(Via::span_layers))
            .collect();
        let pairwise = pairwise(shapes.len());
        Self::with_path(lands.len(), shapes, bounds, layers, pairwise).join_plated_lands(lands)
    }

    /// Capture bounded pad, track, via and circular-arc primitives once, failing closed on any
    /// invalid arc geometry.
    pub(super) fn try_with_arcs(items: CopperItems<'_>) -> Result<Self, String> {
        let pad_contours: Vec<_> = items.lands.iter().map(Land::contour).collect();
        let arc_geoms = items.arcs.iter().map(ArcGeometry::from_track).collect::<Result<Vec<_>, _>>()?;
        Ok(Self::with_arcs_and_pads(items, &pad_contours, &arc_geoms))
    }

    /// Capture the mixed shapes using the same validated arc geometry as clearance.
    pub(super) fn with_arc_geometries(items: CopperItems<'_>, arcs: &[ArcGeometry]) -> Self {
        let pads: Vec<_> = items.lands.iter().map(Land::contour).collect();
        Self::with_arcs_and_pads(items, &pads, arcs)
    }

    /// Capture primitives reusing precomputed pad contours and validated arc geometries.
    fn with_arcs_and_pads(items: CopperItems<'_>, pad_contours: &[PadContour], arc_geoms: &[ArcGeometry]) -> Self {
        let shapes: Vec<_> = pad_contours
            .iter()
            .cloned()
            .map(CopperShape::Linear)
            .chain(items.tracks.iter().map(|t| CopperShape::Linear(PadContour::capsule(t.start, t.end, t.width_nm as f64 / 2.))))
            .chain(items.vias.iter().map(|v| CopperShape::Linear(round_end(v.at, v.diameter_nm as f64 / 2.))))
            .chain(arc_geoms.iter().copied().map(CopperShape::Arc))
            .collect();
        let bounds: Vec<_> = shapes.iter().map(CopperShape::bounds).collect();
        let layers: Vec<_> = items
            .lands
            .iter()
            .map(|l| Some(l.layers.clone()))
            .chain(items.tracks.iter().map(|t| Some(vec![t.layer])))
            .chain(items.vias.iter().map(Via::span_layers))
            .chain(items.arcs.iter().map(|a| Some(vec![a.layer])))
            .collect();
        let pairwise = compares_every_pair(shapes.len());
        Self::with_path(items.lands.len(), shapes, bounds, layers, pairwise).join_plated_lands(items.lands)
    }

    /// The separate copper groups of one pad share one plated barrel. Keep their root
    /// common before testing geometric contact against other copper.
    fn join_plated_lands(mut self, lands: &[Land]) -> Self {
        for (index, pair) in lands.windows(2).enumerate() {
            if pair[0].key == pair[1].key {
                join(&mut self.parent, index, index + 1);
            }
        }
        self
    }

    /// Build on the chosen path; tests compare both paths on the same board.
    fn with_path(lands: usize, shapes: Vec<CopperShape>, bounds: Vec<[f64; 4]>, layers: Vec<Option<Vec<Uuid>>>, pairwise: bool) -> Self {
        let index = (!pairwise).then(|| PairIndex::from_bounds(shapes.iter().map(CopperShape::pair_bounds).collect()));
        Self {
            parent: (0..shapes.len()).collect(),
            shapes,
            bounds,
            layers,
            index,
            search: Search::default(),
            node: lands,
            nearby: Nearby::Lookup,
            direct_pad_ties: Vec::new(),
            #[cfg(test)]
            walk_work: WalkWork::default(),
        }
    }

    /// Finish native contact enumeration, reusing the same contour bounds, index and roots
    /// for the optional direct pad pass instead of enumerating all pairs with X overlap.
    /// With `pad_contacts`, direct pad pairs are joined except intentional edges of verified
    /// placed net ties, as in the copper short checks. The caller still decides which groups
    /// to check before publishing any edit.
    pub(super) fn complete(lands: &[Land], tracks: &[Track], vias: &[Via], pad_contacts: Option<&DirectPadTies>) -> Self {
        let mut builder = Self::new(lands, tracks, vias);
        builder.finish_with_pads(lands, pad_contacts);
        builder
    }

    /// Finish mixed-geometry contact enumeration (pads, straight tracks, vias and circular arcs),
    /// with optional direct pad contacts. Fails closed on invalid arc geometry.
    pub(super) fn complete_with_arcs(items: CopperItems<'_>, pad_contacts: Option<&DirectPadTies>) -> Result<Self, String> {
        let mut builder = Self::try_with_arcs(items)?;
        builder.finish_with_pads(items.lands, pad_contacts);
        Ok(builder)
    }

    /// Run the routed contact walk and optional direct pad pass to completion.
    fn finish_with_pads(&mut self, lands: &[Land], pad_contacts: Option<&DirectPadTies>) {
        while !self.step(usize::MAX) {}
        if let Some(ties) = pad_contacts {
            self.begin_pad_contacts();
            self.install_direct_pad_ties(lands, ties);
            while !self.step_pads(lands.len(), usize::MAX) {}
        }
    }

    /// The same builder forced onto one path, to check that both give the same islands.
    #[cfg(test)]
    pub(super) fn on_path(self, pairwise: bool) -> Self {
        let node = self.node;
        let mut builder = Self::with_path(0, self.shapes, self.bounds, self.layers, pairwise);
        (builder.parent, builder.node) = (self.parent, node);
        builder.direct_pad_ties = self.direct_pad_ties;
        builder
    }

    /// Install a captured tie policy for the logical pad pass. `lands` must use this
    /// builder's original pad order. Non-pad contacts never consult the policy.
    pub(super) fn with_direct_pad_ties(mut self, lands: &[Land], ties: &DirectPadTies) -> Self {
        self.install_direct_pad_ties(lands, ties);
        self
    }

    /// Install the tie policy on a builder whose routed pass is reused for the pad pass.
    /// An empty policy leaves ordinary boards without a per-land map.
    pub(super) fn install_direct_pad_ties(&mut self, lands: &[Land], ties: &DirectPadTies) {
        if !ties.is_empty() {
            self.direct_pad_ties = lands.iter().map(|land| ties.member(&land.key)).collect();
        }
    }

    /// Resume direct pad contacts from legacy roots, preserving the separate clearance map.
    pub(super) fn pad_contacts(lands: &[Land], tracks: &[Track], vias: &[Via], members: &[Vec<usize>]) -> Self {
        Self::new(lands, tracks, vias).resume_pad_contacts(members)
    }

    /// Restore routed roots, including arc nodes, for the direct pad pass.
    pub(super) fn resume_pad_contacts(mut self, members: &[Vec<usize>]) -> Self {
        for nodes in members {
            if let Some(first) = nodes.first() {
                for &node in nodes {
                    self.parent[node] = *first;
                }
            }
        }
        self.begin_pad_contacts();
        self
    }

    /// Begin direct pad contacts on the existing roots and index after the track/via pass,
    /// starting a separate walk at node zero. The next lookup resets the reusable cursor.
    pub(super) fn begin_pad_contacts(&mut self) {
        self.node = 0;
        self.nearby = Nearby::Lookup;
        #[cfg(test)]
        {
            self.walk_work = WalkWork::default();
        }
    }

    /// Evaluate at most `budget` work units of direct pad pairs, without rechecking routed
    /// contacts. Only pads, the first `pads` nodes, are joined. For linear pad contours,
    /// `overlaps` (used by the native pad sweep) and `touches` are the same closed-contact test.
    pub(super) fn step_pads(&mut self, pads: usize, budget: usize) -> bool {
        self.advance(pads, budget)
    }

    /// Evaluate at most `budget` work units. Vias span the configured copper stack, as in
    /// ordinary connectivity. A zero budget does no work and never claims completion early.
    pub(super) fn step(&mut self, budget: usize) -> bool {
        self.advance(self.parent.len(), budget)
    }

    /// Advance the authored/contact projection with its existing pad-tie and tangency rules.
    fn advance(&mut self, end: usize, budget: usize) -> bool {
        match self.advance_with(end, budget, 0.0, |builder, i, j| {
            Ok::<_, std::convert::Infallible>(
                builder.routed_contact(i, j)
                    && (i >= builder.direct_pad_ties.len() || !allows_direct_pad_tie(builder.direct_pad_ties[i], builder.direct_pad_ties[j])),
            )
        }) {
            Ok(done) => done,
            Err(never) => match never {},
        }
    }

    /// Enumerate each lower-numbered candidate once and join only contacts admitted by the caller.
    /// A refusal aborts this disposable build rather than exposing the partly joined roots.
    fn advance_with<E>(
        &mut self,
        end: usize,
        budget: usize,
        margin: f64,
        mut contact: impl FnMut(&Self, usize, usize) -> Result<bool, E>,
    ) -> Result<bool, E> {
        for _ in 0..budget {
            let i = self.node;
            if i >= end {
                return Ok(true);
            }
            // In tests count the same work envelope as the scheduler's budget: lookup,
            // every visited branch/leaf (including pruned visits), and end-of-source steps.
            #[cfg(test)]
            {
                self.walk_work.units += 1;
            }
            let next = match (&mut self.nearby, &self.index) {
                (Nearby::Lookup, index) => {
                    if let Some(index) = index {
                        index.begin(&mut self.search, margin);
                    }
                    self.nearby = Nearby::Active(i);
                    continue;
                }
                (Nearby::Active(below), None) => below.checked_sub(1).inspect(|&j| *below = j),
                (Nearby::Active(_), Some(index)) => match index.next(i, &mut self.search) {
                    Hit::Pending => continue,
                    Hit::Candidate(candidate) => Some(candidate),
                    Hit::Done => None,
                },
            };
            let Some(j) = next else {
                self.node += 1;
                self.nearby = Nearby::Lookup;
                continue;
            };
            #[cfg(test)]
            {
                self.walk_work.candidates += 1;
            }
            if contact(self, i, j)? {
                join(&mut self.parent, i, j);
                #[cfg(test)]
                {
                    self.walk_work.contacts += 1;
                }
            }
        }
        Ok(self.node >= end)
    }

    /// Whether one candidate pair joins: routed contact, except an approved direct pad tie edge.
    /// Shared by the serial step and the parallel sweep so both decide every pair identically.
    fn joins(&self, i: usize, j: usize) -> bool {
        self.routed_contact(i, j) && (i >= self.direct_pad_ties.len() || !allows_direct_pad_tie(self.direct_pad_ties[i], self.direct_pad_ties[j]))
    }

    /// Test one pair in node order (`i > j`). A via without a span has copper on every layer. The
    /// caller selects whether to enumerate pad-only pairs apart from the routed walk.
    fn routed_contact(&self, i: usize, j: usize) -> bool {
        let layers = shares_layer(self.layers.get(i).and_then(Option::as_ref), self.layers.get(j).and_then(Option::as_ref));
        let (a, b) = (self.bounds[i], self.bounds[j]);
        layers && a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3] && self.shapes[i].touches(&self.shapes[j])
    }

    /// Start contact traversal at the first pad so direct pad contacts count, using the same index
    /// and contact rules as ordinary copper while letting callers advance in bounded budgets.
    pub(super) fn for_fabrication(lands: &[Land], tracks: &[Track], vias: &[Via]) -> Self {
        let mut builder = Self::new(lands, tracks, vias);
        builder.node = 0;
        builder
    }

    /// Finalize union-find roots after [`Self::step`] returns `true`.
    pub(super) fn finish_roots(mut self) -> Vec<usize> {
        (0..self.parent.len()).map(|i| find(&mut self.parent, i)).collect()
    }

    /// Group completed roots without consuming the builder or allocating identity maps.
    pub(super) fn members(&mut self) -> Vec<Vec<usize>> {
        let parent = &mut self.parent;
        let mut roots = BTreeMap::new();
        let mut members: Vec<Vec<usize>> = Vec::new();
        for node in 0..parent.len() {
            let root = find(parent, node);
            let next = roots.len();
            let island = *roots.entry(root).or_insert(next);
            if island == members.len() {
                members.push(Vec::new());
            }
            members[island].push(node);
        }
        members
    }

    /// Consume the builder and return canonical island groups without identity maps.
    pub(super) fn finish_members(mut self) -> Vec<Vec<usize>> {
        self.members()
    }

    /// Populate pad/track/via island identity maps from already grouped members.
    pub(super) fn copper_from_members(lands: &[Land], tracks: &[Track], vias: &[Via], members: &[Vec<usize>]) -> Copper {
        let mut copper = Copper::default();
        for (island, nodes) in members.iter().enumerate() {
            for &node in nodes {
                if let Some(land) = lands.get(node) {
                    copper.pads.insert(land.key.clone(), island);
                } else if let Some(track) = tracks.get(node - lands.len()) {
                    copper.tracks.insert(track.id, island);
                } else if let Some(via) = vias.get(node - lands.len() - tracks.len()) {
                    copper.vias.insert(via.id, island);
                }
            }
        }
        copper
    }

    /// Canonicalize completed roots to the existing pad/track/via identity maps.
    pub(super) fn finish(self, lands: &[Land], tracks: &[Track], vias: &[Via]) -> (Copper, Vec<Vec<usize>>) {
        self.finish_with_arcs(CopperItems { lands, tracks, vias, arcs: &[] })
    }

    /// Canonicalize completed roots to pad/track/via/arc identity maps.
    pub(super) fn finish_with_arcs(mut self, items: CopperItems<'_>) -> (Copper, Vec<Vec<usize>>) {
        let parent = &mut self.parent;
        let mut roots = BTreeMap::new();
        let mut members: Vec<Vec<usize>> = Vec::new();
        let mut copper = Copper::default();
        let (lands, tracks, vias, arcs) = (items.lands, items.tracks, items.vias, items.arcs);
        for node in 0..parent.len() {
            let root = find(parent, node);
            let next = roots.len();
            let island = *roots.entry(root).or_insert(next);
            if island == members.len() {
                members.push(Vec::new());
            }
            members[island].push(node);
            if let Some(land) = lands.get(node) {
                copper.pads.insert(land.key.clone(), island);
            } else if let Some(track) = tracks.get(node - lands.len()) {
                copper.tracks.insert(track.id, island);
            } else if let Some(via) = vias.get(node - lands.len() - tracks.len()) {
                copper.vias.insert(via.id, island);
            } else if let Some(arc) = arcs.get(node - lands.len() - tracks.len() - vias.len()) {
                copper.arcs.insert(arc.id, island);
            }
        }
        (copper, members)
    }
}

/// Whether two objects can touch on some copper layer: layered objects need a common layer,
/// and a via through the whole board (`None`) reaches any object that has a layer.
fn shares_layer(a: Option<&Vec<Uuid>>, b: Option<&Vec<Uuid>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.iter().any(|layer| b.contains(layer)),
        (None, Some(b)) | (Some(b), None) => !b.is_empty(),
        (None, None) => true,
    }
}

/// Test a routed pair by its layers, `None` for copper on all of them, its bounds and its shapes.
fn routed_contact(layers: &[Option<Vec<Uuid>>], bounds: &[[f64; 4]], contours: &[PadContour], i: usize, j: usize) -> bool {
    let shares_layer = shares_layer(layers[i].as_ref(), layers[j].as_ref());
    let (a, b) = (bounds[i], bounds[j]);
    shares_layer && a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3] && contours[i].touches(&contours[j])
}

/// Retain one union-find slot per node per worker, never the accepted contact pairs.
/// The union of the worker forests has the same components as the union of their contacts.
fn contact_forests(workers: usize, total: usize, nodes: usize, run: impl Fn(usize, usize, &mut [usize]) + Sync) -> Vec<Vec<usize>> {
    super::parallel::fold_workers(workers, total, 64, |start, end, local: &mut Option<Vec<usize>>| {
        run(start, end, local.get_or_insert_with(|| (0..nodes).collect()));
    })
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
/// Checks that dense contacts use bounded parent storage and preserve serial connectivity.
fn dense_contact_forest_storage_is_bounded_and_matches_serial() {
    const NODES: usize = 512;
    const WORKERS: usize = 2;
    let dense = |start, end, parent: &mut [usize]| {
        for i in start..end {
            for j in 0..i {
                join(parent, i, j);
            }
        }
    };
    let forests = contact_forests(WORKERS, NODES, NODES, dense);
    let slots: usize = forests.iter().map(Vec::capacity).sum();
    assert!((NODES..=NODES * WORKERS).contains(&slots));
    assert!(slots < NODES * (NODES - 1) / 2);
    let mut parallel: Vec<_> = (0..NODES).collect();
    merge_contact_forests(&mut parallel, forests);
    let mut serial: Vec<_> = (0..NODES).collect();
    dense(0, NODES, &mut serial);
    for i in 0..NODES {
        assert_eq!(find(&mut parallel, i), find(&mut serial, i));
    }
    assert_eq!(find(&mut parallel, NODES - 1), 0);
}

/// Replays each worker's parent links; those links preserve every connected component without retaining redundant contact pairs.
fn merge_contact_forests(parent: &mut [usize], forests: Vec<Vec<usize>>) {
    for forest in forests {
        for (i, root) in forest.into_iter().enumerate() {
            if i != root {
                join(parent, i, root);
            }
        }
    }
}

const PAD_CONTACTS_PER_WORKER: usize = 256;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
/// Exercises the parallel pad sweep and checks that only the touching pair is joined.
fn direct_pad_contacts_take_parallel_path_and_merge_expected_pair() {
    let layer = Uuid::from_u128(1);
    let lands: Vec<_> = (0..2 * PAD_CONTACTS_PER_WORKER)
        .map(|i| {
            let x = i.saturating_sub(1) as i64 * 10_000;
            let at = |dx, y_nm| Point { x_nm: x + dx, y_nm };
            Land {
                key: (format!("footprint-{i}"), "1".into()),
                group: 0,
                round_drill: None,
                corners: [at(-500, -500), at(500, -500), at(500, 500), at(-500, 500)],
                layers: vec![layer],
                net: None,
                role_membership: None,
                plated_slot: None,
                center: at(0, 0),
                shape: PadShape::Rectangle,
                analytic: None,
                corner_radius_nm: 0,
                size_nm: (1000, 1000),
            }
        })
        .collect();
    let (copper, members) = islands_with_workers(&lands, &[], &[], 1);
    assert_ne!(copper.pads[&lands[0].key], copper.pads[&lands[1].key]);
    let ties = DirectPadTies::default();
    let serial = with_logical_pad_contacts_with_workers(&lands, &copper, members.clone(), &ties, 1);
    let parallel = with_logical_pad_contacts_with_workers(&lands, &copper, members, &ties, 2);
    assert_eq!(PAD_CONTACT_WORKERS.with(std::cell::Cell::get), 2);
    assert_eq!(parallel, serial);
    assert_eq!(parallel[0], vec![0, 1]);
    assert_eq!(parallel.len(), lands.len() - 1);
}

/// Join overlapping copper lands while preserving the caller's existing islands. Contacts
/// between two members of one approved direct pad tie are omitted, as in the serial sweep.
fn join_pad_contacts(
    lands: &[Land],
    contours: &[PadContour],
    bounds: &[[f64; 4]],
    ties: &DirectPadTies,
    workers: usize,
    parent: &mut [usize],
    node: impl Fn(usize) -> usize + Sync,
) {
    let mut order: Vec<_> = (0..lands.len()).collect();
    order.sort_by(|&a, &b| bounds[a][0].total_cmp(&bounds[b][0]));
    let check_ties = !ties.is_empty();
    let run = |start, end, parent: &mut [usize]| {
        sweep_pad_contacts(lands, contours, bounds, &order, start..end, |i, j| {
            if !check_ties || !allows_direct_pad_tie(ties.member(&lands[i].key), ties.member(&lands[j].key)) {
                join(parent, node(i), node(j));
            }
        });
    };
    let active = super::parallel::effective_workers(workers, order.len(), PAD_CONTACTS_PER_WORKER);
    #[cfg(test)]
    PAD_CONTACT_WORKERS.with(|actual| actual.set(active));
    if active > 1 {
        let forests = contact_forests(active, order.len(), parent.len(), run);
        merge_contact_forests(parent, forests);
    } else {
        run(0, order.len(), parent);
    }
}

#[cfg(test)]
thread_local! {
    pub(in crate::board) static PAD_CONTACT_WORKERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Visits contacts with the first pad in `range` of the left-sorted `order` and the second later in `order`, even beyond `range`.
fn sweep_pad_contacts(
    lands: &[Land],
    contours: &[PadContour],
    bounds: &[[f64; 4]],
    order: &[usize],
    range: std::ops::Range<usize>,
    mut visit: impl FnMut(usize, usize),
) {
    for position in range {
        let i = order[position];
        let [_, top, right, bottom] = bounds[i];
        for &j in &order[position + 1..] {
            let [left, other_top, _, other_bottom] = bounds[j];
            if left > right {
                break;
            }
            if top <= other_bottom
                && other_top <= bottom
                && lands[i].layers.iter().any(|layer| lands[j].layers.contains(layer))
                && contours[i].overlaps(&contours[j])
            {
                visit(i, j);
            }
        }
    }
}

/// Name the first two distinct nets joined by an island that contains one of the `added`
/// tracks or vias, if any. Islands without new copper are ignored so pre-existing shorts
/// do not block unrelated routes.
#[cfg(test)]
fn short(project: &Project, added: &BTreeSet<Uuid>) -> Option<(String, String)> {
    short_for_copper_edit(project, added, &BTreeSet::new()).unwrap().map(|join| join.nets)
}

/// Skip bridge validation on ordinary boards and boards with only unused tie definitions.
pub(super) fn has_placed_net_ties(project: &Project) -> bool {
    let board = &project.board;
    board.definitions.values().any(|definition| !definition.net_ties.is_empty())
        && board.footprints().iter().any(|footprint| board.definition_for(footprint).is_some_and(|definition| !definition.net_ties.is_empty()))
}

/// Reject an unauthorized candidate bridge contact if the edit changed either endpoint
/// or changed the ordinary connectivity that had previously allowed the contact.
pub(super) fn validate_tie_contacts(
    before: &Project,
    target: super::view::BoardTarget,
    geometry: &super::clearance::BoardGeometry,
    changed_copper: &BTreeSet<Uuid>,
    changed_footprints: &BTreeSet<String>,
) -> Result<(), CommandError> {
    let contacts = geometry.unauthorized_tie_contacts();
    if contacts.is_empty() {
        return Ok(());
    }
    let changed = |name: &str| {
        Uuid::parse_str(name).is_ok_and(|id| changed_copper.contains(&id))
            || name.split_once(':').is_some_and(|(footprint, _)| changed_footprints.contains(footprint))
    };
    let error = |(bridge, other)| CommandError::InvalidParams(format!("Copper {other} makes an unauthorized contact with net tie {bridge}."));
    if let Some(pair) = contacts.iter().copied().find(|(bridge, other)| changed(bridge) || changed(other)) {
        return Err(error(pair));
    }
    let source_view = before.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let source = super::clearance::BoardGeometry::try_with_arcs(source_view).map_err(CommandError::InvalidParams)?;
    if let Some(pair) = contacts.difference(&source.unauthorized_tie_contacts()).next() {
        return Err(error(*pair));
    }
    Ok(())
}

/// Check the islands touching edited tracks, vias, circular arcs or footprint lands for shorts,
/// returning the first two nets joined and where, for the refusal.
/// Footprint edits use pad contours and include direct pad contacts on a shared layer.
/// Unrelated pre-existing islands remain outside the check. Fails closed if any circular arc
/// fails geometric validation.
pub(crate) fn short_for_copper_edit(project: &Project, added: &BTreeSet<Uuid>, footprints: &BTreeSet<String>) -> Result<Option<NetJoin>, String> {
    short_for_edit(project, added, footprints, None)
}

/// Check footprint `footprint` for shorts after an edit of its pad `number` alone. The whole
/// footprint stays in the validation scope; only that pad is named as edited in the refusal.
pub(crate) fn short_for_pad_edit(project: &Project, footprint: &str, number: &str) -> Result<Option<NetJoin>, String> {
    short_for_edit(project, &BTreeSet::new(), &BTreeSet::from([footprint.to_owned()]), Some(number))
}

/// [`short_for_copper_edit`], naming only pad `pad` of the edited footprints as edited when given.
fn short_for_edit(project: &Project, added: &BTreeSet<Uuid>, footprints: &BTreeSet<String>, pad: Option<&str>) -> Result<Option<NetJoin>, String> {
    let Some(target) = project.board_target() else {
        return Ok(None);
    };
    let Some(view) = project.board_view(target) else {
        return Ok(None);
    };
    let lands = lands(view);
    let items = CopperItems { lands: &lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
    let ties = (!footprints.is_empty() || items.vias.iter().any(|v| v.net_assignment.is_some())).then(|| DirectPadTies::capture(view));
    let (_, members) = build_islands(items, ties.as_ref(), super::parallel::default_worker_count())?;
    Ok(short_from_members(project, items, &members, added, footprints, pad, ties.as_ref(), &RouteIndex::new()))
}

/// Apply the short policy to completed contact groups across pads, tracks, vias and circular
/// arcs, without recomputing islands. Of the shorted islands holding edited copper, the one
/// whose located join comes first along `route` is kept (see [`NetJoin::first_reported`]), so
/// an island that was already shorted does not hide the edit's own contact; when none can be
/// located, the first one names its first two nets. `pad` narrows the edited lands of
/// `footprints` to that pad number for the refusal. `pad_ties` is the direct pad policy the
/// groups were built with, `None` when they include no direct pad contacts.
#[allow(clippy::too_many_arguments)] // the edit's scope, tie policy and route order each narrow the check
fn short_from_members(
    project: &Project,
    items: CopperItems<'_>,
    members: &[Vec<usize>],
    added: &BTreeSet<Uuid>,
    footprints: &BTreeSet<String>,
    pad: Option<&str>,
    pad_ties: Option<&DirectPadTies>,
    route: &RouteIndex,
) -> Option<NetJoin> {
    let (lands, tracks, vias, arcs) = (items.lands, items.tracks, items.vias, items.arcs);
    let is_added = |node: usize| {
        if let Some(land) = lands.get(node) {
            return footprints.contains(&land.key.0);
        }
        let index = node.checked_sub(lands.len());
        let track = index.and_then(|index| tracks.get(index)).map(|track| track.id);
        let via = index.and_then(|index| index.checked_sub(tracks.len())).and_then(|index| vias.get(index)).map(|via| via.id);
        let arc = index.and_then(|index| index.checked_sub(tracks.len() + vias.len())).and_then(|index| arcs.get(index)).map(|arc| arc.id);
        track.or(via).or(arc).is_some_and(|id| added.contains(&id))
    };
    let intent = project.board_intent_memberships();
    let intrinsic = super::via_nets::node_membership_with_arcs(project, items, &intent);
    let shorted = members.iter().filter(|island| island.iter().any(|node| is_added(*node))).filter_map(|island| {
        let mut nets = island.iter().filter_map(|node| intrinsic[*node]);
        let first = nets.next()?;
        let second = nets.find(|net| *net != first)?;
        // Each net's first land name in the island, in one pass.
        let mut land_names = BTreeMap::new();
        for &node in island {
            if let (Some(id), Some(net)) = (intrinsic[node], lands.get(node).and_then(|land| land.net.as_ref())) {
                land_names.entry(id).or_insert(net);
            }
        }
        let name = |id: usize| intent.names.get(&id).or_else(|| land_names.get(&id).copied()).cloned().unwrap_or_else(|| format!("net {}", id + 1));
        let names = island.iter().filter_map(|node| intrinsic[*node]).collect::<BTreeSet<_>>().into_iter().map(|id| (id, name(id))).collect();
        let is_edited = |node: usize| is_added(node) && pad.is_none_or(|pad| lands.get(node).is_none_or(|land| land.key.1 == pad));
        Some(NetJoin::locate((name(first), name(second)), names, items, island, is_edited, &intrinsic, pad_ties))
    });
    NetJoin::first_reported(shorted, route)
}

/// Name two different intrinsic nets on the same already-selected physical island.
pub(super) fn intrinsic_short(
    island: &[usize],
    lands: &[Land],
    intent: &super::via_nets::Memberships,
    net: impl Fn(usize) -> Option<usize>,
) -> Option<(String, String)> {
    let mut nets = island.iter().filter_map(|&node| net(node));
    let first = nets.next()?;
    let second = nets.find(|net| *net != first)?;
    let name = |id| {
        intent
            .names
            .get(&id)
            .cloned()
            .or_else(|| island.iter().find_map(|&n| (net(n) == Some(id)).then(|| lands.get(n)?.net.clone()).flatten()))
            .unwrap_or_else(|| format!("net {}", id + 1))
    };
    Some((name(first), name(second)))
}

/// Map `point` from one placement of a pad land to another, keeping its place relative to the
/// land. The land's first corner and its two edges from there form the frame, so translation,
/// rotation and mirroring all carry over.
fn reframe(point: Point, from: &[Point; 4], to: &[Point; 4]) -> Point {
    let axes = |c: &[Point; 4]| {
        let o = (c[0].x_nm as f64, c[0].y_nm as f64);
        (o, (c[1].x_nm as f64 - o.0, c[1].y_nm as f64 - o.1), (c[3].x_nm as f64 - o.0, c[3].y_nm as f64 - o.1))
    };
    let ((ox, oy), (ux, uy), (vx, vy)) = axes(from);
    let det = ux * vy - uy * vx;
    if det == 0. {
        return point;
    }
    let (dx, dy) = (point.x_nm as f64 - ox, point.y_nm as f64 - oy);
    let (u, v) = ((dx * vy - dy * vx) / det, (ux * dy - uy * dx) / det);
    let ((ox, oy), (ux, uy), (vx, vy)) = axes(to);
    Point { x_nm: (ox + u * ux + v * vx).round() as i64, y_nm: (oy + u * uy + v * vy).round() as i64 }
}

/// One moved pad entry indexed for fast layer-and-bounds carrier lookup.
struct CarryPad {
    order: usize,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    from: [Point; 4],
    to: Option<[Point; 4]>,
    /// The pad centre before and after the edit: an end exactly on the old centre lands exactly
    /// on the new one rather than on a frame of rounded corners.
    centers: (Point, Option<Point>),
    changed_contour: Option<PadContour>,
    contour: PadContour,
}

/// Per-layer X-sorted moved pads with prefix `max_x` for bounded carrier lookup.
struct LayerCarryPads {
    pads: Vec<CarryPad>,
    prefix_max_x: Vec<f64>,
}

/// Spatial index over moved pads preserving exact first-match (`old.iter().find`) semantics.
struct CarryIndex {
    by_layer: BTreeMap<Uuid, LayerCarryPads>,
}

impl CarryIndex {
    /// Group moved pad contours by copper layer and sort by `min_x` for fast overlap pruning.
    fn new(old: Vec<(Land, PadContour)>, new: &BTreeMap<((String, String), usize), Land>) -> Self {
        let mut grouped: BTreeMap<Uuid, Vec<CarryPad>> = BTreeMap::new();
        for (order, (land, contour)) in old.into_iter().enumerate() {
            let [min_x, min_y, max_x, max_y] = contour.bounds();
            let peers = new.range((land.key.clone(), 0)..=(land.key.clone(), usize::MAX));
            for layer in &land.layers {
                let destination = peers.clone().map(|(_, moved)| moved).find(|moved| moved.layers.contains(layer));
                grouped.entry(*layer).or_default().push(CarryPad {
                    order,
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                    from: land.corners,
                    to: destination.map(|moved| moved.corners),
                    centers: (land.center, destination.map(|moved| moved.center)),
                    changed_contour: destination.filter(|moved| moved.group != land.group).map(Land::contour),
                    contour: contour.clone(),
                });
            }
        }
        let by_layer = grouped
            .into_iter()
            .map(|(layer, mut pads)| {
                pads.sort_by(|a, b| a.min_x.total_cmp(&b.min_x).then_with(|| a.order.cmp(&b.order)));
                let mut prefix_max_x = Vec::with_capacity(pads.len());
                let mut running_max = f64::NEG_INFINITY;
                for pad in &pads {
                    running_max = running_max.max(pad.max_x);
                    prefix_max_x.push(running_max);
                }
                (layer, LayerCarryPads { pads, prefix_max_x })
            })
            .collect();
        Self { by_layer }
    }

    fn is_empty(&self) -> bool {
        self.by_layer.is_empty()
    }

    /// Resolve a track endpoint against the first matching moved pad on its layer. An end exactly
    /// on the pad centre moves to the new centre; any other end keeps its place relative to the
    /// pad, through its corners.
    fn follow(&self, track: &Track, end: Point) -> Result<Point, &'static str> {
        let Some(layer_pads) = self.by_layer.get(&track.layer) else { return Ok(end) };
        let radius = track.width_nm as f64 / 2.;
        let x = end.x_nm as f64;
        let y = end.y_nm as f64;
        let upper = layer_pads.pads.partition_point(|pad| pad.min_x <= x + radius + 1.);
        let mut best: Option<(usize, &CarryPad)> = None;
        for index in (0..upper).rev() {
            if layer_pads.prefix_max_x[index] < x - radius - 1. {
                break;
            }
            let pad = &layer_pads.pads[index];
            if pad.max_x < x - radius - 1. || pad.max_y < y - radius - 1. || pad.min_y > y + radius + 1. {
                continue;
            }
            if best.is_some_and(|(best_order, _)| pad.order >= best_order) {
                continue;
            }
            if pad.contour.overlaps_segment(end, end, radius) {
                best = Some((pad.order, pad));
            }
        }
        let Some((_, pad)) = best else { return Ok(end) };
        let at = match (pad.centers, pad.to) {
            ((from, Some(to)), _) if end == from => to,
            (_, Some(to)) => reframe(end, &pad.from, &to),
            (_, None) => end,
        };
        if pad.changed_contour.as_ref().is_some_and(|contour| !contour.overlaps_segment(at, at, radius)) {
            return Err("this flip would disconnect an attached track from its pad");
        }
        Ok(at)
    }
}

/// Resumable attached-track pass for prepared footprint-pitch edits. Yields between bounded
/// footprint-indexing and track-scanning batches so worker cancellation takes effect promptly.
pub(super) struct CarryPass {
    candidate: Project,
    moved: BTreeSet<String>,
    target: super::view::BoardTarget,
    footprint_next: usize,
    /// Accepted terminal indexes of the board before and after the edit, built on the first
    /// projection batch and kept for the rest.
    old_projection: super::view::ProjectionIndex,
    new_projection: super::view::ProjectionIndex,
    old_lands: Vec<(Land, PadContour)>,
    new_lands: BTreeMap<((String, String), usize), Land>,
    index: Option<CarryIndex>,
    track_next: usize,
    carried: Vec<Track>,
    added: BTreeSet<Uuid>,
}

impl CarryPass {
    pub(super) fn new(candidate: Project, moved: BTreeSet<String>, target: super::view::BoardTarget) -> Self {
        Self {
            candidate,
            moved,
            target,
            footprint_next: 0,
            old_projection: Default::default(),
            new_projection: Default::default(),
            old_lands: Vec::new(),
            new_lands: BTreeMap::new(),
            index: None,
            track_next: 0,
            carried: Vec::new(),
            added: BTreeSet::new(),
        }
    }

    pub(super) fn completed(&self) -> usize {
        self.footprint_next.saturating_add(self.track_next)
    }

    pub(super) fn total(&self, before: &Project) -> usize {
        before.board.footprints.len().saturating_add(before.board.tracks.len()).max(1)
    }

    /// Advance at most `budget` units of pad projection or track scanning, returning `true` once
    /// all attached tracks have been validated and collected.
    pub(super) fn step(&mut self, before: &Project, budget: usize) -> Result<bool, CommandError> {
        let (Some(old_view), Some(new_view)) = (before.board_view(self.target), self.candidate.board_view(self.target)) else {
            return Ok(true);
        };
        if self.index.is_none() {
            let total_footprints = before.board.footprints.len();
            let count = budget.min(32);
            let moved = &self.moved;
            self.old_lands.extend(
                lands_from_footprints(old_view.footprints_batch(&mut self.old_projection, self.footprint_next, count))
                    .into_iter()
                    .filter(|land| moved.contains(&land.key.0))
                    .map(|land| {
                        let contour = land.contour();
                        (land, contour)
                    }),
            );
            for land in lands_from_footprints(new_view.footprints_batch(&mut self.new_projection, self.footprint_next, count))
                .into_iter()
                .filter(|land| moved.contains(&land.key.0))
            {
                self.new_lands.insert((land.key.clone(), land.group), land);
            }
            self.footprint_next = self.footprint_next.saturating_add(count).min(total_footprints);
            if self.footprint_next < total_footprints {
                return Ok(false);
            }
            let index = CarryIndex::new(std::mem::take(&mut self.old_lands), &self.new_lands);
            self.new_lands.clear();
            if index.is_empty() {
                return Ok(true);
            }
            self.index = Some(index);
            return Ok(false);
        }
        let Some(index) = &self.index else {
            return Ok(true);
        };
        let tracks = old_view.tracks();
        let end_index = self.track_next.saturating_add(budget).min(tracks.len());
        for track in &tracks[self.track_next..end_index] {
            let start = index.follow(track, track.start).map_err(|reason| CommandError::InvalidParams(reason.into()))?;
            let end = index.follow(track, track.end).map_err(|reason| CommandError::InvalidParams(reason.into()))?;
            if (start, end) != (track.start, track.end) {
                let moved_track = Track { start, end, ..track.clone() };
                moved_track.validate().map_err(|_| CommandError::InvalidParams("this move would collapse or overextend an attached track".into()))?;
                self.added.insert(moved_track.id);
                self.carried.push(moved_track);
            }
        }
        self.track_next = end_index;
        Ok(self.track_next >= tracks.len())
    }

    /// Install all validated carried tracks into the private placement candidate in exact order.
    pub(super) fn finish(mut self) -> (Project, BTreeSet<String>, BTreeSet<Uuid>) {
        if !self.carried.is_empty() {
            let tracks = &mut std::sync::Arc::make_mut(&mut self.candidate.board).tracks;
            for track in self.carried {
                if let Ok(index) = tracks.binary_search_by_key(&track.id, |t| t.id) {
                    tracks[index] = track;
                }
            }
        }
        (self.candidate, self.moved, self.added)
    }
}

/// Tracks whose ends ride on pads of the `moved` footprints, by footprint ID, between `before`
/// and `after` (the same board before and after those footprints moved). Each end that
/// overlapped one of their pads on the track's layer keeps its place on that pad; the rest of
/// the track stretches. An end whose pad no longer reaches the track's layer, such as an SMD
/// pad flipped to the other side, stays where it was. Only tracks that change are returned.
pub(super) fn carry(before: BoardView<'_>, after: BoardView<'_>, moved: &BTreeSet<String>) -> Result<Vec<Track>, &'static str> {
    let old = carrying_lands(before, moved);
    if old.is_empty() {
        return Ok(Vec::new());
    }
    let new: BTreeMap<_, _> =
        lands(after).into_iter().filter(|land| moved.contains(&land.key.0)).map(|land| ((land.key.clone(), land.group), land)).collect();
    let index = CarryIndex::new(old, &new);
    let mut carried = Vec::new();
    for track in before.tracks() {
        let start = index.follow(track, track.start)?;
        let end = index.follow(track, track.end)?;
        if (start, end) != (track.start, track.end) {
            carried.push(Track { start, end, ..track.clone() });
        }
    }
    Ok(carried)
}

/// Capture moved pad contours once for contact-preserving footprint/group translation.
fn carrying_lands(view: BoardView<'_>, moved: &BTreeSet<String>) -> Vec<(Land, PadContour)> {
    lands(view)
        .into_iter()
        .filter(|land| moved.contains(&land.key.0))
        .map(|land| {
            let contour = land.contour();
            (land, contour)
        })
        .collect()
}

/// The pads of the `moved` footprints that each track end lies on, by footprint and pad name.
/// Tracks that touch none are left out.
pub(super) fn touched_pads(view: BoardView<'_>, moved: &BTreeSet<String>) -> BTreeMap<Uuid, [BTreeSet<(String, String)>; 2]> {
    if view.tracks().is_empty() || moved.is_empty() {
        return BTreeMap::new();
    }
    let pads = PadContacts::new(carrying_lands(view, moved));
    let at = |track: &Track, end: Point| pads.holding(track.layer, track.width_nm, end).map(|land| land.key.clone()).collect::<BTreeSet<_>>();
    let ends = |track: &Track| [at(track, track.start), at(track, track.end)];
    view.tracks().iter().map(|track| (track.id, ends(track))).filter(|(_, ends)| ends.iter().any(|pads| !pads.is_empty())).collect()
}

/// Capture which track ends follow selected pads, outside pointer-motion frames.
/// No tracks or no selected footprints means no pad geometry is needed.
pub(super) fn carried_ends(view: BoardView<'_>, moved: &BTreeSet<String>) -> BTreeMap<Uuid, (bool, bool)> {
    if view.tracks().is_empty() || moved.is_empty() {
        return BTreeMap::new();
    }
    let old = PadContacts::new(carrying_lands(view, moved));
    view.tracks()
        .iter()
        .filter_map(|track| {
            let held = |end| old.holding(track.layer, track.width_nm, end).next().is_some();
            let ends = (held(track.start), held(track.end));
            (ends.0 || ends.1).then_some((track.id, ends))
        })
        .collect()
}

/// Bring routed copper along with the `moved` footprints (by footprint ID) of `next`, which
/// differs from `before` only in their placements; see [`carry`]. Refuses the edit when a
/// circular track ends on a moved pad, when a carried track would collapse or leave the
/// coordinate range, or when the moved pads or the carried tracks would join two nets, also
/// through a circular track. On success returns the tracks it installed, which is what the
/// footprint-move commands report to their callers.
pub(super) fn carry_copper(before: &Project, next: &mut Project, moved: &BTreeSet<String>) -> Result<DraggedTracks, CommandError> {
    if let Some(view) = before.board_target().and_then(|target| before.board_view(target)) {
        view.require_no_attached_arcs(moved).map_err(CommandError::InvalidParams)?;
    }
    let dragged = install_carried_tracks(before, next, moved)?;
    let added: BTreeSet<Uuid> = dragged.tracks.iter().map(|track| track.id).collect();
    if let Some(join) = short_for_copper_edit(next, &added, moved).map_err(CommandError::InvalidParams)? {
        return Err(join.refuse(|a, b| format!("this move would connect nets {a} and {b}"), &RouteIndex::new()));
    }
    Ok(dragged)
}

/// Leave routed copper where it is while the `moved` footprints (by footprint ID) of `next` move
/// away from it. Refuses the edit when a moved pad would join two nets, as [`carry_copper`] does.
/// Circular tracks may end on a moved pad, since nothing has to follow it. No track is dragged.
pub(super) fn leave_copper(next: &Project, moved: &BTreeSet<String>) -> Result<DraggedTracks, CommandError> {
    if let Some(join) = short_for_copper_edit(next, &BTreeSet::new(), moved).map_err(CommandError::InvalidParams)? {
        return Err(join.refuse(|a, b| format!("this move would connect nets {a} and {b}"), &RouteIndex::new()));
    }
    Ok(DraggedTracks { board: next.board_target().map(|target| target.board), tracks: Vec::new() })
}

/// The most track ends a footprint move without dragging lists; more are only counted.
pub const MAX_REPORTED_DETACHED_ENDS: usize = 256;

/// The track and circular track ends that touched a pad of the `moved` footprints in `before` and
/// no longer do in `after`, as `detached_tracks` reports them: the `track`, which `end`, its
/// position `at`, and the `footprint` and `pad` it left. Ordered by track, end and pad, and cut
/// after [`MAX_REPORTED_DETACHED_ENDS`] entries with the full `count`.
pub(super) fn detached_report(before: BoardView<'_>, after: BoardView<'_>, moved: &BTreeSet<String>) -> Value {
    let (old, new) = (PadContacts::new(carrying_lands(before, moved)), PadContacts::new(carrying_lands(after, moved)));
    let straight = before.tracks().iter().map(|track| (track.id, track.layer, track.width_nm, [track.start, track.end]));
    let circular = before.arc_tracks().iter().map(|arc| (arc.id, arc.layer, arc.width_nm, [arc.start, arc.end]));
    let mut detached = BTreeSet::new();
    for (id, layer, width_nm, ends) in straight.chain(circular) {
        for (index, at) in ends.into_iter().enumerate() {
            let pads = |contacts: &PadContacts| contacts.holding(layer, width_nm, at).map(|land| land.key.clone()).collect::<BTreeSet<_>>();
            let held = pads(&old);
            if !held.is_empty() {
                detached.extend(held.difference(&pads(&new)).map(|(footprint, pad)| (id, index, (at.x_nm, at.y_nm), footprint.clone(), pad.clone())));
            }
        }
    }
    let ends: Vec<_> = detached
        .iter()
        .take(MAX_REPORTED_DETACHED_ENDS)
        .map(|(track, index, (x_nm, y_nm), footprint, pad)| {
            let end = if *index == 0 { "start" } else { "end" };
            json!({"track":track,"end":end,"at":{"x_nm":x_nm,"y_nm":y_nm},"footprint":footprint,"pad":pad})
        })
        .collect();
    json!({"board":before.target.board,"count":detached.len(),"truncated":detached.len() > ends.len(),"ends":ends})
}

/// Update attached track ends in a private placement candidate before validating its contacts.
/// Returns the installed tracks; without a board view nothing is carried and the list is empty.
/// Circular tracks stay where they are, so the caller first refuses a moved part that holds one
/// (see [`BoardView::require_no_attached_arcs`]).
pub(super) fn install_carried_tracks(before: &Project, next: &mut Project, moved: &BTreeSet<String>) -> Result<DraggedTracks, CommandError> {
    let Some(target) = before.board_target() else { return Ok(DraggedTracks::default()) };
    let none = DraggedTracks { board: Some(target.board), tracks: Vec::new() };
    let (Some(old), Some(new)) = (before.board_view(target), next.board_view(target)) else { return Ok(none) };
    let carried = carry(old, new, moved).map_err(|reason| CommandError::InvalidParams(reason.into()))?;
    for track in &carried {
        track.validate().map_err(|_| CommandError::InvalidParams("this move would collapse or overextend an attached track".into()))?;
    }
    if !carried.is_empty() {
        let tracks = &mut std::sync::Arc::make_mut(&mut next.board).tracks;
        for track in &carried {
            if let Ok(index) = tracks.binary_search_by_key(&track.id, |t| t.id) {
                tracks[index] = track.clone();
            }
        }
    }
    Ok(DraggedTracks { tracks: carried, ..none })
}

/// Parse a JSON value into a typed parameter, reporting serde's message as invalid input.
fn param<T: serde::de::DeserializeOwned>(params: &Value, name: &str) -> Result<T, CommandError> {
    serde_json::from_value(params[name].clone()).map_err(|error| CommandError::InvalidParams(format!("{name}: {error}")))
}

/// A route's switch to another copper layer through a via at one of its interior vertices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerChange {
    /// Index into the route's `points` of the vertex where the via sits, after the first.
    pub at: usize,
    /// The copper layer the route continues on after the via.
    pub layer: Uuid,
}

/// Parse an optional list of unique existing IDs; absent means none.
pub(super) fn ids(params: &Value, name: &str, existing: impl Fn(&Uuid) -> bool) -> Result<BTreeSet<Uuid>, CommandError> {
    if params.get(name).is_none() {
        return Ok(BTreeSet::new());
    }
    let ids: Vec<Uuid> = param(params, name)?;
    let unique: BTreeSet<_> = ids.iter().copied().collect();
    if unique.len() != ids.len() || !ids.iter().all(existing) {
        return Err(CommandError::InvalidParams(format!("{name} must be unique IDs of existing board items")));
    }
    Ok(unique)
}

impl Session {
    /// Add one routed path, place standalone vias, move, reshape or resize addressed tracks and
    /// vias, or delete them, atomically. Reshaping sets explicit ends and refuses a segment whose
    /// ends would meet. A standalone via may not sit exactly on another via. Moved
    /// and resized items count as new copper for the short check, so an edit that makes them
    /// touch another net's copper is refused whole. A no-op edit leaves history unchanged. A path of N distinct
    /// consecutive points becomes N-1 segments with one width, starting on `layer`. Each layer
    /// change places one via at a vertex after the first, in strictly increasing order, and later
    /// segments continue on its layer; a change at the last vertex ends the route on a via. The whole candidate is validated first: unknown layers or IDs,
    /// invalid geometry or via sizes, copper that would join two different nets, and added
    /// tracks or vias inside a footprint rule area that forbids them leave the
    /// board, revision and undo history unchanged. Omitted creation dimensions use the shared
    /// board preferences; explicit dimensions remain authored geometry checked by DRC.
    /// Returns the identities `pcb.add_tracks` and `pcb.add_via` created, or `None` for other
    /// commands and edits that published nothing.
    pub(crate) fn edit_tracks(&mut self, command: &str, params: &Value) -> Result<Option<CreatedCopper>, CommandError> {
        let mut job = self.prepare_copper_edit(command, params)?;
        while !job.step(usize::MAX) {}
        let mut prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("copper preparation returned no result".into()))?;
        let created = prepared.take_created();
        self.commit_copper_edit(prepared)?;
        Ok(created)
    }

    /// Run `pcb.add_tracks` through the shared copper-preparation pipeline and return its
    /// loop-removal diff (and revision), plus the created track and via IDs when published.
    /// On a dry run, nothing changes and undo is untouched; a route with a corner radius still
    /// lists its `reduced_corners`.
    pub(crate) fn add_tracks_with_report(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.copper_edit_with_loop_report(ADD_TRACKS, params)
    }

    /// Run `pcb.reshape_tracks` through the shared copper-preparation pipeline and return its
    /// loop-removal diff (and revision).
    pub(crate) fn reshape_tracks_with_report(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.copper_edit_with_loop_report(RESHAPE_TRACKS, params)
    }

    /// Drain a loop-removal copper edit job, commit it, and return its `loop_removal` diff
    /// (plus any created copper IDs when published).
    fn copper_edit_with_loop_report(&mut self, command: &str, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(command, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("copper preparation returned no result".into()))?;
        let board = prepared.source().target().board;
        let dry_run = prepared.dry_run();
        let report = prepared.loop_removal().map(|report| report.report(board, dry_run));
        let created = prepared.created_report();
        self.commit_copper_edit(prepared)?;
        let mut reply = match report {
            Some(report) => json!({"revision": self.revision(), "loop_removal": report}),
            None => json!({"revision": self.revision()}),
        };
        if let (Some(created), Some(fields)) = (created, reply.as_object_mut()) {
            fields.extend(created);
        }
        Ok(reply)
    }
}

/// Track and via identities created by `pcb.add_tracks` or `pcb.add_via`, in creation order.
/// Route segments follow the given path and layer-change vias follow their vertices. New legs
/// that a submitted `replacements` plan splits from shoved tracks are kept apart from the
/// route's own segments, in replacement order and then leg order; the leg that keeps a replaced
/// track's ID is not new and is not listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CreatedCopper {
    command: &'static str,
    tracks: Vec<Uuid>,
    vias: Vec<Uuid>,
    replacement_tracks: Vec<Uuid>,
    /// What a requested corner radius did to the route.
    corners: Option<super::round_corners::route::RouteCorners>,
}

impl CreatedCopper {
    /// Reply fields for the creating command: `track_ids`, `via_ids` and
    /// `replacement_track_ids` (each possibly empty) for a route, or `via_id` for a standalone
    /// via. A route with a corner radius adds `arc_ids` and `reduced_corners`, the corners that
    /// got a smaller radius than the requested one, 0 for a sharp one.
    pub(crate) fn report(&self) -> serde_json::Map<String, Value> {
        let mut fields = serde_json::Map::new();
        if self.command == ADD_VIA {
            if let Some(via) = self.vias.first() {
                fields.insert("via_id".into(), json!(via));
            }
        } else {
            fields.insert("track_ids".into(), json!(self.tracks));
            fields.insert("via_ids".into(), json!(self.vias));
            fields.insert("replacement_track_ids".into(), json!(self.replacement_tracks));
            if let Some(corners) = &self.corners {
                fields.insert("arc_ids".into(), json!(corners.arcs.iter().map(|(arc, _)| arc).collect::<Vec<_>>()));
            }
            if let Some(reduced) = self.reduced_corners() {
                fields.insert("reduced_corners".into(), reduced);
            }
        }
        fields
    }

    /// The `reduced_corners` of the reply, or `None` for a route without a corner radius.
    fn reduced_corners(&self) -> Option<Value> {
        let corners = self.corners.as_ref()?;
        Some(corners.reduced.iter().map(|(vertex, at, radius_nm)| json!({"vertex": vertex, "at": at, "radius_nm": radius_nm})).collect())
    }
}

/// Private geometry candidate plus the exact identities the later validators must examine.
struct CandidateEdit {
    candidate: Option<Project>,
    added: BTreeSet<Uuid>,
    displaced: BTreeSet<Uuid>,
    /// Where each added track and via sits on a requested `pcb.add_tracks` route.
    route: RouteIndex,
    replacements: Option<BTreeMap<Uuid, Uuid>>,
    /// The first new track's width, the guard for a fixed-prefix neck-down's contacts.
    first_segment_width_nm: Option<i64>,
    /// The command's own reply, for commands that answer with one instead of the inspection.
    report: Option<Value>,
    /// A path replacement's contact check, run later in the copper job's budgeted phases.
    contact_check: Option<replace_path::ContactCheck>,
    /// Ordered identities of new tracks and vias, for creating commands that changed the board.
    created: Option<CreatedCopper>,
}

/// Count-checked route input, still without sizes or allocated board item identities.
struct RouteAddition {
    layer: Uuid,
    points: Vec<Point>,
    changes: Vec<LayerChange>,
    segment_widths_nm: Option<Vec<i64>>,
}

/// Normalize an integer-valued JSON number in the native track-width range. JSON Schema's
/// `integer` includes representations such as `200000.0`.
pub(crate) fn segment_width(value: &Value) -> Option<i64> {
    let width = value.as_f64()?;
    (width.fract() == 0. && (MIN_WIDTH_NM as f64..=MAX_WIDTH_NM as f64).contains(&width)).then_some(width as i64)
}

/// JSON Schema has no array-length reference. Enumerate native path lengths under the
/// caller's optional-width guard; uniform submissions retain the original path schema.
pub(crate) fn segment_width_arity_schema() -> Value {
    let lengths: Vec<_> = (2..=MAX_PATH_POINTS)
        .map(|points| {
            json!({"properties": {
                "points": {"minItems": points, "maxItems": points},
                "segment_widths_nm": {"minItems": points - 1, "maxItems": points - 1},
            }})
        })
        .collect();
    json!({"anyOf": lengths})
}

/// Explain why layer change `number` (zero-based) at vertex `at` is misplaced on a route of `count`
/// points whose previous change is at `previous` (0 when it is the first), so a lone change at
/// the first vertex is not read as a list-order fault (#868). The usable vertices run from
/// `previous + 1` to `count - 1`; when that range is empty, the message says no vertex is left
/// instead of naming an empty range. Changes after this one must stay after it.
fn misplaced_layer_change(number: usize, at: usize, previous: usize, count: usize) -> String {
    let first = previous + 1;
    let last = count - 1;
    let place = if first > last {
        format!(
            "no vertex is left after the previous change at vertex {previous} of the {count} points; remove or move an earlier change, or add points"
        )
    } else {
        format!("each change must be at a vertex from {first} to {last} of the {count} points, after any earlier change")
    };
    let start = if at == 0 { " A via cannot sit on the first vertex: set the starting layer with `layer`." } else { "" };
    format!("layer change {} is at vertex {at}; {place}. Later changes must stay after it.{start}", number + 1)
}

/// Parse a route's ordered points and layer changes, counting even a final-vertex via
/// and any compound replacement growth before defaults or source geometry are queried.
fn route_addition(project: &Project, params: &Value, extra_tracks: usize) -> Result<RouteAddition, CommandError> {
    let layer = param(params, "layer")?;
    let points: Vec<Point> = param(params, "points")?;
    validate_path_point_count(points.len()).map_err(CommandError::InvalidParams)?;
    if points.len() < 2 || points.windows(2).any(|pair| matches!(pair, [from, to] if from == to)) {
        return Err(CommandError::InvalidParams(format!("a route needs 2 to {MAX_PATH_POINTS} points with distinct neighbors")));
    }
    let changes: Vec<LayerChange> = if params.get("layer_changes").is_some() { param(params, "layer_changes")? } else { Vec::new() };
    let copper = copper_layer_ids(project);
    if !copper.contains(&layer) {
        return Err(CommandError::InvalidParams("tracks must stay on a copper layer of the board setup".into()));
    }
    let (mut previous, mut current) = (0, layer);
    for (number, change) in changes.iter().enumerate() {
        if change.at <= previous || change.at >= points.len() {
            return Err(CommandError::InvalidParams(misplaced_layer_change(number, change.at, previous, points.len())));
        }
        if !copper.contains(&change.layer) {
            return Err(CommandError::InvalidParams("a layer change must move to a copper layer of the board setup".into()));
        }
        if change.layer == current {
            return Err(CommandError::InvalidParams("a layer change must move to a different copper layer".into()));
        }
        (previous, current) = (change.at, change.layer);
    }
    let segment_widths_nm = params
        .get("segment_widths_nm")
        .map(|value| {
            value
                .as_array()
                .and_then(|widths| widths.iter().map(segment_width).collect::<Option<Vec<_>>>())
                .ok_or_else(|| CommandError::InvalidParams("Invalid segment widths.".into()))
        })
        .transpose()?;
    if let Some(widths) = &segment_widths_nm {
        if widths.len() != points.len() - 1 {
            return Err(CommandError::InvalidParams("Give one segment width per consecutive point pair.".into()));
        }
        let min = project.board.rules.as_ref().map_or_else(super::rules::Values::default, |rules| rules.values).min_track_width_nm;
        if widths.iter().any(|&width| width < min) {
            return Err(CommandError::InvalidParams("Segment widths cannot weaken the board minimum.".into()));
        }
    }
    validate_counts(
        project.board.tracks.len().saturating_add(points.len() - 1).saturating_add(extra_tracks),
        project.board.vias.len() + changes.len(),
    )
    .map_err(CommandError::InvalidParams)?;
    Ok(RouteAddition { layer, points, changes, segment_widths_nm })
}

/// Return an unpublished candidate and its fragment-to-source mapping. A reshape row with
/// bends leaves the original segment in place until `changes` supplies its replacement path.
/// Mark replacement legs and moved vias as `added` for validation. Only neighboring
/// fragments and moved vias are `displaced` and protected from cleanup; fragments of
/// directly reshaped sources belong to the replacement path. Retarget a teardrop
/// when its via stays on a replacement leg that received a new ID.
/// Refuse inevitable count overflow before resolving source-contact defaults (which may
/// build connectivity) or allocating identities.
/// Preparation validates final membership and explicit hard limits before publication.
fn edit_candidate(project: &Project, command: &str, params: &Value, changes: Option<&replacements::Changes>) -> Result<CandidateEdit, CommandError> {
    let replacement_growth = changes.map_or(0, |changes| {
        changes.tracks.iter().fold(0usize, |total, replacement| total.saturating_add(replacement.points.len().saturating_sub(2)))
    });
    let route = (command == ADD_TRACKS).then(|| route_addition(project, params, replacement_growth)).transpose()?;
    let via_at = if command == ADD_VIA {
        let at: Point = param(params, "at")?;
        if !crate::wire::valid_point(&at) {
            return Err(CommandError::InvalidParams("the via position is out of range".into()));
        }
        validate_counts(project.board.tracks.len().saturating_add(replacement_growth), project.board.vias.len() + 1)
            .map_err(CommandError::InvalidParams)?;
        if project.board.vias.iter().any(|via| via.at == at) {
            return Err(CommandError::InvalidParams("a via already sits at this position".into()));
        }
        Some(at)
    } else {
        if route.is_none() && replacement_growth > 0 {
            validate_counts(project.board.tracks.len().saturating_add(replacement_growth), project.board.vias.len())
                .map_err(CommandError::InvalidParams)?;
        }
        None
    };
    let promoted = if command == ADD_VIA && params.get("target").is_some() { Some(project.with_via_target(&params["target"])?) } else { None };
    let original = project;
    let project = promoted.as_ref().map_or(project, |(p, _)| p);
    let effective = project.board.rules.as_ref().map_or_else(super::rules::Values::default, |rules| rules.values);
    let needs_defaults = match command {
        ADD_TRACKS => {
            (params.get("width_nm").is_none() && params.get("segment_widths_nm").is_none())
                || (params.get("layer_changes").and_then(Value::as_array).is_some_and(|changes| !changes.is_empty())
                    && (params.get("via_diameter_nm").is_none() || params.get("via_drill_nm").is_none()))
        }
        ADD_VIA => params.get("via_diameter_nm").is_none() || params.get("via_drill_nm").is_none(),
        _ => false,
    };
    // Explicit GUI/pointer dimensions need no source-geometry lookup. The completed candidate
    // still validates their actual classified membership before publication.
    let policy = if needs_defaults {
        let view = project
            .board_view(project.resolve_board(params.get("board").and_then(Value::as_str))?)
            .ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let (at, layer) = if let Some(route) = &route {
            (route.points[0], Some(route.layer))
        } else {
            (via_at.ok_or_else(|| CommandError::InvalidParams("A via needs a position.".into()))?, None)
        };
        if let Some((_, address)) = &promoted {
            let resolved = project.resolve_net_assignment(*address)?;
            Some(super::class_rules::Applied { nets: vec![*address], bindings: resolved.bindings, resolution: resolved.resolution })
                .filter(|p| p.has_dimensions())
        } else {
            if !view.teardrops().is_empty() {
                return Err(CommandError::Unavailable(super::teardrop::EXPLICIT_DIMENSIONS.into()));
            }
            let found = if command == ADD_VIA {
                view.via_rules_at(at, super::via_span::param(project, params)?.as_ref())?
            } else {
                view.route_rules_at(at, layer)?
            };
            found.filter(|policy| policy.has_dimensions())
        }
    } else {
        None
    };
    let mut tracks = project.board.tracks.clone();
    let mut vias = project.board.vias.clone();
    let mut added = BTreeSet::new();
    let mut report = None;
    let mut fragments = None;
    let mut contact_check = None;
    let mut bent_drags = BTreeSet::new();
    let mut reshaped_sources = BTreeSet::new();
    let mut first_segment_width_nm = None;
    let mut created = matches!(command, ADD_TRACKS | ADD_VIA)
        .then(|| CreatedCopper { command: if command == ADD_VIA { ADD_VIA } else { ADD_TRACKS }, ..CreatedCopper::default() });
    let mut route_index = RouteIndex::new();
    if let Some(RouteAddition { mut layer, points, changes, segment_widths_nm }) = route {
        let widths = if let Some(widths) = segment_widths_nm {
            widths
        } else {
            let explicit_width = params.get("width_nm").map(|_| param(params, "width_nm")).transpose()?;
            let width = match &policy {
                Some(policy) => policy.track_width(explicit_width)?,
                None => explicit_width.unwrap_or(effective.preferred_track_width_nm),
            };
            vec![width; points.len() - 1]
        };
        first_segment_width_nm = widths.first().copied();
        let size = |name| -> Result<i64, CommandError> {
            if params.get(name).is_none() {
                Ok(match name {
                    "via_diameter_nm" => effective.preferred_via_diameter_nm,
                    _ => effective.preferred_via_drill_nm,
                })
            } else {
                param(params, name)
            }
        };
        let (diameter_nm, drill_nm) = if let Some(policy) = &policy
            && !changes.is_empty()
        {
            policy.via_sizes(
                params.get("via_diameter_nm").map(|_| param(params, "via_diameter_nm")).transpose()?,
                params.get("via_drill_nm").map(|_| param(params, "via_drill_nm")).transpose()?,
            )?
        } else {
            (size("via_diameter_nm")?, size("via_drill_nm")?)
        };
        let mut changes = changes.iter().peekable();
        for (index, (pair, width_nm)) in points.windows(2).zip(widths).enumerate() {
            if let Some(change) = changes.next_if(|change| change.at == index) {
                layer = change.layer;
                let id = crate::fresh_id()?;
                added.insert(id);
                created.iter_mut().for_each(|c| c.vias.push(id));
                route_index.insert(id, ("vertex", index));
                vias.push(Via {
                    id,
                    net_assignment: None,
                    locked: false,
                    stitch_group: None,
                    protection: None,
                    span: None,
                    at: pair[0],
                    diameter_nm,
                    drill_nm,
                    test_points: Default::default(),
                });
            }
            let id = crate::fresh_id()?;
            added.insert(id);
            created.iter_mut().for_each(|c| c.tracks.push(id));
            route_index.insert(id, ("segment", index));
            tracks.push(Track { id, locked: false, layer, width_nm, start: pair[0], end: pair[1] });
        }
        // A change at the final vertex ends the route on a via, ready to continue on that layer.
        if let Some(change) = changes.next() {
            let id = crate::fresh_id()?;
            added.insert(id);
            created.iter_mut().for_each(|c| c.vias.push(id));
            route_index.insert(id, ("vertex", change.at));
            vias.push(Via {
                id,
                net_assignment: None,
                locked: false,
                stitch_group: None,
                protection: None,
                span: None,
                at: points[change.at],
                diameter_nm,
                drill_nm,
                test_points: Default::default(),
            });
        }
    } else if let Some(at) = via_at {
        let id = crate::fresh_id()?;
        added.insert(id);
        created.iter_mut().for_each(|c| c.vias.push(id));
        let explicit_diameter = params.get("via_diameter_nm").map(|_| param(params, "via_diameter_nm")).transpose()?;
        let explicit_drill = params.get("via_drill_nm").map(|_| param(params, "via_drill_nm")).transpose()?;
        let (diameter_nm, drill_nm) = match &policy {
            Some(policy) => policy.via_sizes(explicit_diameter, explicit_drill)?,
            None => (explicit_diameter.unwrap_or(effective.preferred_via_diameter_nm), explicit_drill.unwrap_or(effective.preferred_via_drill_nm)),
        };
        vias.push(Via {
            id,
            net_assignment: promoted.as_ref().map(|(_, a)| *a),
            locked: false,
            stitch_group: None,
            protection: None,
            span: super::via_span::param(project, params)?,
            at,
            diameter_nm,
            drill_nm,
            test_points: Default::default(),
        });
    } else if command == ADD_VIA_ARRAY {
        arrays::add(params, super::via_span::param(project, params)?, &mut vias, &mut added)?;
    } else if command == super::via_nets::SET_VIA_NET {
        let changed = ids(params, "vias", |id| vias.binary_search_by_key(id, |v| v.id).is_ok())?;
        if changed.is_empty()
            || (params.get("target").is_some() && params.get("automatic").is_some())
            || params.get("target").is_some() == (params.get("automatic") == Some(&json!(true)))
        {
            return Err(CommandError::InvalidParams("Choose a target or automatic:true for existing vias.".into()));
        }
        let (next, assignment) = if let Some(target) = params.get("target") {
            let (next, address) = project.with_via_target(target)?;
            (next, Some(address))
        } else {
            (project.clone(), None)
        };
        let mut assigned = BTreeSet::new();
        for via in vias.iter_mut().filter(|v| changed.contains(&v.id) && v.net_assignment != assignment) {
            via.net_assignment = assignment;
            assigned.insert(via.id);
        }
        if assigned.is_empty() {
            return Ok(CandidateEdit {
                candidate: None,
                added: assigned,
                displaced: BTreeSet::new(),
                route: RouteIndex::new(),
                replacements: None,
                report: None,
                first_segment_width_nm: None,
                contact_check: None,
                created: None,
            });
        }
        let mut next = next;
        std::sync::Arc::make_mut(&mut next.board).vias = vias;
        protect_locked(original, &next)?;
        return Ok(CandidateEdit {
            candidate: Some(next),
            added: assigned,
            displaced: BTreeSet::new(),
            route: RouteIndex::new(),
            replacements: None,
            report: None,
            first_segment_width_nm: None,
            contact_check: None,
            created: None,
        });
    } else if command == MOVE_TRACKS {
        let moved_tracks = ids(params, "tracks", |id| tracks.binary_search_by_key(id, |track| track.id).is_ok())?;
        let moved_vias = ids(params, "vias", |id| vias.binary_search_by_key(id, |via| via.id).is_ok())?;
        let (dx, dy): (i64, i64) = (param(params, "dx_nm")?, param(params, "dy_nm")?);
        if moved_tracks.is_empty() && moved_vias.is_empty() {
            return Err(CommandError::InvalidParams("name at least one track or via to move".into()));
        }
        let shift = |point: Point| Point { x_nm: point.x_nm.saturating_add(dx), y_nm: point.y_nm.saturating_add(dy) };
        for track in tracks.iter_mut().filter(|track| moved_tracks.contains(&track.id)) {
            (track.start, track.end) = (shift(track.start), shift(track.end));
        }
        for via in vias.iter_mut().filter(|via| moved_vias.contains(&via.id)) {
            via.at = shift(via.at);
        }
        added.extend(moved_tracks.into_iter().chain(moved_vias));
    } else if command == RESHAPE_TRACKS {
        let ends: Vec<Ends> = param(params, "tracks")?;
        let unique: BTreeSet<_> = ends.iter().map(|ends| ends.track).collect();
        if ends.is_empty() || unique.len() != ends.len() {
            return Err(CommandError::InvalidParams("name each track to reshape once".into()));
        }
        let positions: BTreeMap<Uuid, usize> = tracks.iter().enumerate().map(|(position, track)| (track.id, position)).collect();
        for ends in &ends {
            let &position = positions.get(&ends.track).ok_or_else(|| CommandError::NotFound("unknown track".into()))?;
            if !ends.bends.is_empty() {
                if changes.is_none() {
                    return Err(CommandError::InvalidParams("Track bends require a connected drag mode.".into()));
                }
                // The replacement owns this whole stroke. Keep the source direction
                // available when choosing which resulting leg keeps its identity.
                bent_drags.insert(ends.track);
            } else {
                (tracks[position].start, tracks[position].end) = (ends.start, ends.end);
            }
        }
        reshaped_sources.extend(unique.iter().copied());
        added.extend(unique);
    } else if command == REPLACE_TRACK_PATH {
        let replaced = replace_path::replace(project, &mut tracks, params, &mut added)?;
        report = Some(replaced.report);
        fragments = replaced.origins;
        contact_check = Some(replaced.contacts);
    } else if command == SET_TRACK_WIDTH {
        let changed = ids(params, "tracks", |id| tracks.binary_search_by_key(id, |track| track.id).is_ok())?;
        if changed.is_empty() {
            return Err(CommandError::InvalidParams("name at least one track".into()));
        }
        let width_nm: i64 = param(params, "width_nm")?;
        for track in tracks.iter_mut().filter(|track| changed.contains(&track.id)) {
            track.width_nm = width_nm;
        }
        added.extend(changed);
    } else if command == SET_PROPERTY {
        report = Some(property::set(project, &mut tracks, &mut vias, params, &mut added)?);
    } else if command == SET_VIA_SIZE {
        let changed = ids(params, "vias", |id| vias.binary_search_by_key(id, |via| via.id).is_ok())?;
        if changed.is_empty() {
            return Err(CommandError::InvalidParams("name at least one via".into()));
        }
        let (diameter_nm, drill_nm): (i64, i64) = (param(params, "via_diameter_nm")?, param(params, "via_drill_nm")?);
        for via in vias.iter_mut().filter(|via| changed.contains(&via.id)) {
            (via.diameter_nm, via.drill_nm) = (diameter_nm, drill_nm);
        }
        added.extend(changed);
    } else if command == SET_VIA_SPAN {
        let changed = ids(params, "vias", |id| vias.binary_search_by_key(id, |via| via.id).is_ok())?;
        if changed.is_empty() {
            return Err(CommandError::InvalidParams("name at least one via".into()));
        }
        let span = super::via_span::param(project, params)?;
        for via in vias.iter_mut().filter(|via| changed.contains(&via.id)) {
            via.span = span.clone();
        }
        added.extend(changed);
    } else {
        let gone_tracks = ids(params, "tracks", |id| tracks.binary_search_by_key(id, |track| track.id).is_ok())?;
        let gone_vias = ids(params, "vias", |id| vias.binary_search_by_key(id, |via| via.id).is_ok())?;
        if gone_tracks.is_empty() && gone_vias.is_empty() {
            return Err(CommandError::InvalidParams("name at least one track or via to delete".into()));
        }
        tracks.retain(|track| !gone_tracks.contains(&track.id));
        vias.retain(|via| !gone_vias.contains(&via.id));
    }
    let mut displaced = BTreeSet::new();
    let replacements = if let Some(changes) = changes {
        for movement in &changes.vias {
            let index = project
                .board
                .vias
                .binary_search_by_key(&movement.via, |v| v.id)
                .map_err(|_| CommandError::InvalidParams("Unknown source via.".into()))?;
            if vias[index].locked || vias[index].at == movement.at {
                return Err(CommandError::InvalidParams("A via displacement must move an unlocked source via.".into()));
            }
            vias[index].at = movement.at;
            added.insert(movement.via);
            displaced.insert(movement.via);
        }
        let mut fresh = Vec::new();
        let origins = replacements::apply(&mut tracks, &changes.tracks, &bent_drags, &mut added, &mut fresh)?;
        displaced.extend(origins.iter().filter(|(_, origin)| !reshaped_sources.contains(origin)).map(|(&id, _)| id));
        if let Some(created) = &mut created {
            created.replacement_tracks = fresh;
        }
        Some(origins)
    } else {
        None
    };
    validate(project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    if tracks == project.board.tracks && vias == project.board.vias {
        return Ok(CandidateEdit {
            candidate: None,
            added,
            displaced,
            route: route_index,
            replacements,
            report,
            first_segment_width_nm,
            contact_check,
            created: None,
        });
    }
    let mut next = project.clone();
    let board = std::sync::Arc::make_mut(&mut next.board);
    board.tracks = tracks;
    board.vias = vias;
    if let Some(origins) = replacements.as_ref() {
        retarget_replacement_teardrops(board, origins);
    }
    if let Some(origins) = replacements.as_ref().or(fragments.as_ref())
        && let Some(nets) = board.local_nets.with_track_fragments(origins)
    {
        board.local_nets = std::sync::Arc::new(nets);
    }
    if command == ADD_VIA
        && promoted.is_none()
        && let Some(&via) = added.first()
        && let Some(address) = super::via_nets::inherit_zone_net(&mut next, via)?
        && needs_defaults
    {
        size_from_zone_net(&mut next, via, address, params)?;
    }
    protect_locked(project, &next)?;
    Ok(CandidateEdit {
        candidate: Some(next),
        added,
        displaced,
        route: route_index,
        replacements,
        report,
        first_segment_width_nm,
        contact_check,
        created,
    })
}

/// Keep each authored teardrop on a replaced track attached to the replacement leg that still
/// ends at its via's center when the original track ID stayed on another leg.
fn retarget_replacement_teardrops(board: &mut crate::board::Board, origins: &BTreeMap<Uuid, Uuid>) {
    if board.teardrops.is_empty() || origins.is_empty() {
        return;
    }
    let mut by_origin: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    for (&fragment, &original) in origins {
        if fragment != original {
            by_origin.entry(original).or_default().push(fragment);
        }
    }
    if by_origin.is_empty() {
        return;
    }
    for td in &mut board.teardrops {
        let Some(fragments) = by_origin.get(&td.track) else {
            continue;
        };
        let Ok(via_index) = board.vias.binary_search_by_key(&td.via, |via| via.id) else {
            continue;
        };
        let at = board.vias[via_index].at;
        let current_ends_at_via = board
            .tracks
            .binary_search_by_key(&td.track, |track| track.id)
            .ok()
            .is_some_and(|i| board.tracks[i].start == at || board.tracks[i].end == at);
        if current_ends_at_via {
            continue;
        }
        if let Some(&leg) = fragments.iter().find(|&&id| {
            board.tracks.binary_search_by_key(&id, |track| track.id).ok().is_some_and(|i| board.tracks[i].start == at || board.tracks[i].end == at)
        }) {
            td.track = leg;
        }
    }
}

/// Give a via that took a zone's net the default dimensions of that net's class policy, as an
/// explicit target for the same net would. Dimensions the caller gave are checked against the
/// policy rather than replaced; without class dimensions the board defaults stay.
fn size_from_zone_net(next: &mut Project, via: Uuid, address: crate::nets::NetAddress, params: &Value) -> Result<(), CommandError> {
    let resolved = next.resolve_net_assignment(address)?;
    let Some(policy) = Some(super::class_rules::Applied { nets: vec![address], bindings: resolved.bindings, resolution: resolved.resolution })
        .filter(|policy| policy.has_dimensions())
    else {
        return Ok(());
    };
    let explicit = |name| params.get(name).map(|_| param(params, name)).transpose();
    let (diameter_nm, drill_nm) = policy.via_sizes(explicit("via_diameter_nm")?, explicit("via_drill_nm")?)?;
    let board = std::sync::Arc::make_mut(&mut next.board);
    if let Some(placed) = board.vias.iter_mut().find(|v| v.id == via) {
        (placed.diameter_nm, placed.drill_nm) = (diameter_nm, drill_nm);
    }
    let (mut tracks, mut vias) = (board.tracks.clone(), board.vias.clone());
    validate(next, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)
}

/// Describe a route's layer changes for command clients.
pub(crate) fn layer_changes_schema() -> Value {
    json!({"type":"array","maxItems":MAX_PATH_POINTS - 1,"items":{"type":"object","properties":{
        "at":{"type":"integer","minimum":1,"maximum":MAX_PATH_POINTS - 1},
        "layer":{"type":"string","format":"uuid"}
    },"required":["at","layer"],"additionalProperties":false}})
}

/// Describe a routed path's vertices for command clients.
pub(crate) fn path_schema() -> Value {
    let mut schema = super::drawing::geometry_schema(super::drawing::MAX_POINTS);
    schema["maxItems"] = json!(MAX_PATH_POINTS);
    schema
}

#[cfg(test)]
pub(crate) mod tests;
