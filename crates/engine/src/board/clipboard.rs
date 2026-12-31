//! Portable board selections with explicit schematic ownership and destination layer mapping.
use super::{
    Footprint,
    arc::ArcTrack,
    assignment::{Assignment, SchematicPackages},
    drawing::{Drawing, Drawings},
    setup::{Layer, LayerPurpose},
    track::{Track, Via},
    view::BoardTarget,
};
use crate::{
    CommandError, Project, Session,
    clipboard::{Fragment, PasteOptions},
    schematic::{Point, WireEndpoint},
    selection::Selection,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};
use uuid::Uuid;

mod connectivity;

/// Circular copper arcs and circular-arc drawing edges share one board envelope.
const ARC_FORMAT: &str = "pcbcraft-clipboard/14";
const NPTH_FORMAT: &str = "pcbcraft-clipboard/7";
const SLOT_FORMAT: &str = "pcbcraft-clipboard/8";
const RATED_CIRCUIT_FORMAT: &str = "pcbcraft-clipboard/9";
const RATED_SLOT_FORMAT: &str = "pcbcraft-clipboard/11";
const FILLED_DRAWING_FORMAT: &str = "pcbcraft-clipboard/12";
const TEXT_DRAWING_FORMAT: &str = "pcbcraft-clipboard/13";
/// Carries any drawing, arcs included, and requires a code; older releases refuse the number.
const CODE_DRAWING_FORMAT: &str = "pcbcraft-clipboard/15";
const SWAP_GROUP_FORMAT: &str = "pcbcraft-clipboard/17";

/// Select the board format for ratings and hole definitions when no copied symbol has swap groups.
fn circuit_format(circuits: &[Circuit]) -> Option<&'static str> {
    use crate::clipboard::HoleContent;
    let rated = circuits.iter().any(|circuit| circuit.fragment.has_rated_parts());
    let holes = circuits.iter().map(|circuit| circuit.fragment.hole_content()).max().unwrap_or(HoleContent::Legacy);
    match (rated, holes) {
        (true, HoleContent::Slot) => Some(RATED_SLOT_FORMAT),
        (true, _) => Some(RATED_CIRCUIT_FORMAT),
        (false, HoleContent::Slot) => Some(SLOT_FORMAT),
        (false, HoleContent::Npth) => Some(NPTH_FORMAT),
        (false, HoleContent::Legacy) => None,
    }
}

/// Arcs and newer embedded-circuit data need different envelopes; never encode a lossy mix.
fn refuse_mixed_arc_clipboard(pinned_format: Option<&'static str>, has_arcs: bool) -> Result<(), CommandError> {
    if has_arcs && pinned_format.is_some() {
        return Err(invalid(
            "combining circular copper arcs with pinned footprint holes or device supply ranges in a board clipboard fragment is not supported",
        ));
    }
    Ok(())
}

/// Keep the released format ladder when no newer embedded dependency is present.
fn legacy_format(assigned: bool, locked: bool, stroked: bool) -> &'static str {
    if assigned {
        "pcbcraft-clipboard/4"
    } else if locked {
        "pcbcraft-clipboard/3"
    } else if stroked {
        "pcbcraft-clipboard/2"
    } else {
        "pcbcraft-clipboard/1"
    }
}

/// Export a board selection without changing the project or system clipboard.
pub const COPY: &str = "pcb.copy";
/// Export and remove physical objects, retaining their logical component identities.
pub const CUT: &str = "pcb.cut";
/// Paste physical objects and explicitly addressed new schematic counterparts in one transaction.
pub const PASTE: &str = "pcb.paste";
/// Delete a mixed physical selection without deleting its logical components.
pub const DELETE: &str = "pcb.delete_items";

/// One bounded physical selection. Part instance correspondence highlights are never editing targets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardSelection {
    #[serde(default)]
    /// Canonical physical placement IDs.
    pub footprints: BTreeSet<String>,
    #[serde(default)]
    /// Board graphic UUIDs.
    pub drawings: BTreeSet<Uuid>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    /// Authored zone UUIDs; selectable and deletable, but not yet portable clipboard content.
    pub zones: BTreeSet<Uuid>,
    #[serde(default)]
    /// Copper track segment UUIDs.
    pub tracks: BTreeSet<Uuid>,
    #[serde(default)]
    /// Through-via UUIDs.
    pub vias: BTreeSet<Uuid>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    /// Circular copper arc UUIDs.
    pub arcs: BTreeSet<Uuid>,
}
impl BoardSelection {
    /// Count selected physical objects independently of their owning components.
    pub fn len(&self) -> usize {
        self.footprints.len() + self.drawings.len() + self.zones.len() + self.tracks.len() + self.vias.len() + self.arcs.len()
    }
    /// Whether the selection contains no physical objects.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Parse canonical bounded arrays, rejecting duplicates rather than silently coalescing them.
    pub fn parse(value: &Value) -> Option<Self> {
        let selection: Self = serde_json::from_value(value.clone()).ok()?;
        for (key, count, limit) in [
            ("footprints", selection.footprints.len(), 4096),
            ("drawings", selection.drawings.len(), 512),
            ("zones", selection.zones.len(), super::zones::MAX_ZONES),
            ("tracks", selection.tracks.len(), super::track::MAX_TRACKS),
            ("vias", selection.vias.len(), super::track::MAX_VIAS),
            ("arcs", selection.arcs.len(), super::arc::MAX_ARCS),
        ] {
            if count > limit || value.get(key).is_some_and(|v| v.as_array().is_none_or(|a| a.len() != count)) {
                return None;
            }
        }
        if selection.footprints.iter().any(|id| crate::schematic::wiring::parse_id(id, "footprint-").is_none()) {
            return None;
        }
        if value
            .get("arcs")
            .and_then(Value::as_array)
            .is_some_and(|ids| ids.iter().any(|id| id.as_str().and_then(super::arc::parse_canonical_id).is_none()))
        {
            return None;
        }
        Some(selection)
    }
}

/// A board paste addresses the sheet and anchor for each copied source circuit explicitly.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchematicDestination {
    /// Existing destination sheet UUID; no sheet is inferred from a name or collection position.
    pub sheet: Uuid,
    /// Anchor for the copied symbols/wiring, independently of their physical board coordinates.
    pub at: Point,
}

/// Options distinguish physical relocation from creating new logical components.
#[derive(Clone, Debug, Default)]
pub struct BoardPasteOptions {
    /// Reuse source components only in their original project when still compatible and unplaced.
    pub reuse_components: bool,
    /// Explicit source-sheet to destination-sheet/anchor mapping for newly created components.
    pub schematic_targets: BTreeMap<Uuid, SchematicDestination>,
    /// Explicit source layer UUID to destination layer UUID mapping; omitted entries resolve only
    /// by an exact compatible identity or one unambiguous purpose/side match.
    pub layers: BTreeMap<Uuid, Uuid>,
    /// Reference and named-net policy; rotation applies to the physical group only.
    pub items: PasteOptions,
}

/// Display metadata for one self-contained source circuit, with identity separate from its name.
#[derive(Clone, Debug)]
pub struct Circuit {
    /// Source sheet identity used by the explicit destination map.
    pub source_sheet: Uuid,
    /// Source sheet name for presentation only.
    pub name: String,
    source_page: Option<(usize, usize)>,
    fragment: Fragment,
}
impl Circuit {
    /// Number of copied symbols, wires and labels, including excluded native power annotations.
    pub fn counts(&self) -> (usize, usize, usize) {
        self.fragment.counts()
    }
    /// Bounds of symbol/pin anchors, wire vertices and label anchors, excluding text glyph extents.
    pub fn bounds(&self) -> [Point; 2] {
        let points = self
            .fragment
            .project
            .symbols()
            .iter()
            .flat_map(|s| std::iter::once(s.position).chain(s.pins()))
            .chain(self.fragment.project.wires().iter().flat_map(|w| self.fragment.project.wire_path(w)))
            .chain(self.fragment.project.net_labels().iter().map(|l| l.at));
        let mut bounds = [self.anchor(); 2];
        for point in points {
            bounds[0].x_nm = bounds[0].x_nm.min(point.x_nm);
            bounds[0].y_nm = bounds[0].y_nm.min(point.y_nm);
            bounds[1].x_nm = bounds[1].x_nm.max(point.x_nm);
            bounds[1].y_nm = bounds[1].y_nm.max(point.y_nm);
        }
        bounds
    }
    /// Original schematic anchor used to preserve the circuit's relative geometry.
    pub fn anchor(&self) -> Point {
        self.fragment.anchor()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CircuitEnvelope {
    sheet: Uuid,
    name: String,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_page: Option<(usize, usize)>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    kind: String,
    source_project: Uuid,
    source_board: Uuid,
    cut: bool,
    anchor: Point,
    circuits: Vec<CircuitEnvelope>,
    footprints: Vec<Footprint>,
    layers: Vec<Layer>,
    drawings: Vec<Drawing>,
    tracks: Vec<Track>,
    vias: Vec<Via>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    arcs: Vec<ArcTrack>,
}

/// Immutable, validated clipboard data. No source session, catalog, view or filesystem is retained.
#[derive(Clone, Debug)]
pub struct BoardFragment {
    source_project: Uuid,
    source_board: Uuid,
    cut: bool,
    anchor: Point,
    circuits: Vec<Circuit>,
    footprints: Vec<Footprint>,
    layers: Vec<Layer>,
    drawings: Vec<Drawing>,
    tracks: Vec<Track>,
    vias: Vec<Via>,
    arcs: Vec<ArcTrack>,
}

/// Non-persisted engine result for authored relations omitted from native board clipboard data.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ClipboardNotice {
    RelationsNotCarried { count: usize },
}

/// Native text and its optional advisory; the advisory is never encoded in the fragment.
#[derive(Debug)]
pub(crate) struct ClipboardResult {
    pub(crate) text: String,
    pub(crate) notice: Option<ClipboardNotice>,
}

/// A disposable physical preview caches the logical/package candidate once. Moving its ghost
/// allocates no identities, recomputes no board acceptance and grants no commit authority.
#[derive(Clone, Debug)]
pub struct BoardPastePreview {
    project: Arc<Project>,
    selected: BoardSelection,
    anchor: Point,
}
impl BoardPastePreview {
    /// Identities used only to highlight the transient copied geometry.
    pub fn selection(&self) -> &BoardSelection {
        &self.selected
    }
    /// Move/rotate only copied physical objects in the cached snapshot. Bounds remain checked;
    /// copper short checks and whole-project publication still belong to the paste command.
    pub fn at(&self, at: Point, turns: u8) -> Result<Arc<Project>, CommandError> {
        let mut next = (*self.project).clone();
        let board = Arc::make_mut(&mut next.board);
        for footprint in &mut board.footprints {
            if self.selected.footprints.contains(&format!("footprint-{}", footprint.id)) {
                let point = crate::clipboard::transformed(Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm }, self.anchor, at, turns)?;
                footprint.x_nm = point.x_nm;
                footprint.y_nm = point.y_nm;
                footprint.rotation = (footprint.rotation + u16::from(turns % 4) * 90) % 360;
                if !footprint.valid() {
                    return Err(invalid("pasted footprint exceeds board bounds"));
                }
            }
        }
        if let Some(drawings) = &mut board.drawings {
            for item in &mut drawings.items {
                if self.selected.drawings.contains(&item.id) {
                    transform_drawing(item, self.anchor, at, turns)?;
                }
            }
        }
        for track in &mut board.tracks {
            if self.selected.tracks.contains(&track.id) {
                track.start = crate::clipboard::transformed(track.start, self.anchor, at, turns)?;
                track.end = crate::clipboard::transformed(track.end, self.anchor, at, turns)?;
            }
        }
        for via in &mut board.vias {
            if self.selected.vias.contains(&via.id) {
                via.at = crate::clipboard::transformed(via.at, self.anchor, at, turns)?;
            }
        }
        for arc in &mut board.arcs {
            if self.selected.arcs.contains(&arc.id) {
                *arc = arc.transformed(self.anchor, at, turns)?;
            }
        }
        Ok(Arc::new(next))
    }
}

/// Place a drawing using the same transform for pasted geometry and its preview.
fn transform_drawing(drawing: &mut Drawing, anchor: Point, at: Point, turns: u8) -> Result<(), CommandError> {
    drawing.points = drawing.points.iter().map(|p| crate::clipboard::transformed(*p, anchor, at, turns)).collect::<Result<_, _>>()?;
    for arc in &mut drawing.arcs {
        arc.center = crate::clipboard::transformed(arc.center, anchor, at, turns)?;
    }
    if let Some(text) = &mut drawing.text {
        text.rotation_mdeg = (text.rotation_mdeg + u32::from(turns % 4) * 90_000) % 360_000;
        drawing.validate().map_err(invalid)?;
    }
    if let Some(code) = &mut drawing.code {
        code.rotation_deg = (code.rotation_deg + u16::from(turns % 4) * 90) % 360;
        drawing.validate().map_err(invalid)?;
    }
    Ok(())
}

/// Keep clipboard failures in the shared command error vocabulary.
fn invalid(error: impl ToString) -> CommandError {
    CommandError::InvalidParams(error.to_string())
}

/// Test exact contact with an orthogonal source route, without a screen-space tolerance.
fn on_route(point: Point, route: &[Point]) -> bool {
    route.windows(2).any(|pair| {
        let [a, b] = [pair[0], pair[1]];
        (a.x_nm == b.x_nm && point.x_nm == a.x_nm && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&point.y_nm))
            || (a.y_nm == b.y_nm && point.y_nm == a.y_nm && (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&point.x_nm))
    })
}

/// Retain internal flat wiring between copied components and their named-net boundaries. Prune
/// external terminal/free stubs; retained shared nodes keep topology when capture remaps them.
fn circuit_selection(project: &Project, components: &BTreeSet<u64>) -> Selection {
    let mut selected = Selection {
        symbols: project.symbols().iter().filter(|s| components.contains(&s.component)).map(|s| s.id()).collect(),
        ..Selection::default()
    };
    let mut pins: BTreeSet<_> = project.symbols().iter().filter(|s| components.contains(&s.component)).flat_map(|s| s.terminals()).collect();
    let mut adjacency = BTreeMap::<WireEndpoint, Vec<usize>>::new();
    for (index, wire) in project.wires().iter().enumerate() {
        for end in wire.endpoints() {
            adjacency.entry(end).or_default().push(index);
        }
    }
    let mut reached = BTreeSet::new();
    let mut nodes: BTreeSet<_> = pins.iter().copied().map(WireEndpoint::Terminal).collect();
    let mut queue: VecDeque<_> = nodes.iter().copied().collect();
    while let Some(node) = queue.pop_front() {
        for &index in adjacency.get(&node).into_iter().flatten() {
            if reached.insert(index) {
                for end in project.wires()[index].endpoints() {
                    if nodes.insert(end) {
                        queue.push_back(end);
                    }
                }
            }
        }
    }
    let positions: Vec<_> = pins.iter().filter_map(|pin| project.terminal_position(*pin)).collect();
    for symbol in project
        .symbols()
        .iter()
        .filter(|s| s.definition.power_terminal().is_some() && project.component(s).is_some_and(|c| c.metadata.attributes.exclude_from_board))
    {
        if symbol.terminals().iter().any(|pin| {
            nodes.contains(&WireEndpoint::Terminal(*pin))
                || project.terminal_position(*pin).is_some_and(|point| {
                    positions.contains(&point) || reached.iter().any(|&index| on_route(point, &project.wire_path(&project.wires()[index])))
                })
        }) {
            selected.symbols.insert(symbol.id());
            pins.extend(symbol.terminals());
        }
    }
    // Only contact labels name a boundary; a bus label over a stub neither keeps nor joins it.
    let contacts = || project.net_labels().iter().filter(|label| label.style.contact());
    let protected: BTreeSet<_> =
        reached.iter().copied().filter(|&index| contacts().any(|label| on_route(label.at, &project.wire_path(&project.wires()[index])))).collect();
    let mut degree: BTreeMap<_, _> =
        nodes.iter().map(|node| (*node, adjacency.get(node).into_iter().flatten().filter(|index| reached.contains(index)).count())).collect();
    let keep = |node: WireEndpoint| matches!(node,WireEndpoint::Terminal(pin) if pins.contains(&pin)) || matches!(node, WireEndpoint::NetLabel(_));
    let mut leaves: VecDeque<_> = degree.iter().filter(|(node, n)| **n == 1 && !keep(**node)).map(|(node, _)| *node).collect();
    while let Some(node) = leaves.pop_front() {
        if degree.get(&node) != Some(&1) || keep(node) {
            continue;
        }
        let edge = adjacency.get(&node).into_iter().flatten().copied().find(|i| reached.contains(i));
        let Some(edge) = edge.filter(|i| !protected.contains(i)) else {
            continue;
        };
        reached.remove(&edge);
        for end in project.wires()[edge].endpoints() {
            if let Some(n) = degree.get_mut(&end) {
                *n = n.saturating_sub(1);
                if *n == 1 && !keep(end) {
                    leaves.push_back(end);
                }
            }
        }
    }
    selected.wires = reached.iter().map(|&index| project.wires()[index].id()).collect();
    selected.net_labels = contacts()
        .filter(|label| {
            pins.iter().any(|pin| project.terminal_position(*pin) == Some(label.at))
                || reached.iter().any(|&index| on_route(label.at, &project.wire_path(&project.wires()[index])))
        })
        .map(|label| label.object_id())
        .collect();
    selected
}

impl BoardFragment {
    /// Capture selected physical objects plus their exact placed packages and closed logical
    /// component scope. Circuit fragments retain source sheet identities; no flattening is implicit.
    /// Selections containing zones or a blind or buried via, and boards with unsupported copper, are
    /// refused in full.
    /// Cut also refuses marked test points and vias with their own protection, which no board
    /// clipboard format carries; Copy drops via protection instead. Likewise Cut refuses vias in a
    /// stitch group, whose membership no clipboard format carries; Copy leaves the group behind.
    pub fn capture(project: &Project, selection: &BoardSelection, cut: bool) -> Result<Self, CommandError> {
        if !selection.zones.is_empty() {
            return Err(invalid("Zone clipboard copying is not supported yet. Deselect zones before copying or cutting."));
        }
        let target = project.resolve_board(None)?;
        let view = project.board_view(target).ok_or_else(|| invalid("board unavailable"))?;
        view.require_no_teardrops().map_err(CommandError::Unavailable)?;
        let footprints: Vec<_> =
            project.board.footprints().iter().filter(|f| selection.footprints.contains(&format!("footprint-{}", f.id))).cloned().collect();
        let drawings: Vec<_> = view.drawings().into_iter().filter(|d| selection.drawings.contains(&d.id)).collect();
        let tracks: Vec<_> = view.tracks().iter().filter(|t| selection.tracks.contains(&t.id)).cloned().collect();
        let mut vias: Vec<_> = view.vias().iter().filter(|v| selection.vias.contains(&v.id)).cloned().collect();
        let arcs: Vec<_> = view.arc_tracks().iter().filter(|a| selection.arcs.contains(&a.id)).cloned().collect();
        if selection.is_empty()
            || footprints.len() != selection.footprints.len()
            || drawings.len() != selection.drawings.len()
            || tracks.len() != selection.tracks.len()
            || vias.len() != selection.vias.len()
            || arcs.len() != selection.arcs.len()
        {
            return Err(invalid("copy needs existing selected board objects"));
        }
        super::via_span::require_through(&vias, "Board copy").map_err(CommandError::Unavailable)?;
        if cut && (footprints.iter().any(|footprint| !footprint.test_points.is_empty()) || vias.iter().any(|via| !via.test_points.is_empty())) {
            return Err(invalid("Cut would discard test-point marks. Use Move to relocate marked objects."));
        }
        if cut && vias.iter().any(|via| via.protection.is_some()) {
            return Err(invalid("Cut would discard via protection. Use Move to relocate protected vias."));
        }
        if cut && vias.iter().any(|via| via.stitch_group.is_some()) {
            return Err(invalid("Cut would discard stitch-group membership. Use Move to relocate grouped vias."));
        }
        // No board clipboard format carries stitch groups or via protection yet: copies start
        // outside any group and follow the destination's board default rather than writing fields
        // older readers would refuse.
        for via in &mut vias {
            via.stitch_group = None;
            via.protection = None;
        }
        let components: BTreeSet<_> = footprints.iter().filter_map(Footprint::schematic_owner).collect();
        if footprints.iter().any(|footprint| footprint.schematic_owner().is_none()) {
            return Err(invalid("board-only footprints are not yet supported by board Copy or Cut; use Move to relocate them"));
        }
        if components.iter().any(|id| !project.component_is_board_eligible(*id)) {
            return Err(invalid("a copied footprint must have a live board-eligible schematic component"));
        }
        let mut circuits = Vec::new();
        let page_order = std::cell::LazyCell::new(|| project.page_order());
        for sheet in project.sheets() {
            let projection = project.for_sheet(sheet.target).ok_or_else(|| invalid("source sheet unavailable"))?;
            let items = circuit_selection(&projection, &components);
            if items.symbols.is_empty() {
                continue;
            }
            let mut fragment = Fragment::capture(&projection, &items)?;
            let mut packages = SchematicPackages::default();
            for footprint in footprints.iter().filter(|f| fragment.project.components.contains_key(&f.component)) {
                let definition = &fragment.project.components[&footprint.component].definition;
                if !project.board.mapping_valid(footprint, definition) {
                    return Err(invalid("copied footprint no longer matches its schematic terminals; review its package first"));
                }
                if let Some(key) = footprint.key() {
                    packages.definitions.insert(
                        key.clone(),
                        project.board.definitions.get(&key).ok_or_else(|| invalid("missing copied footprint definition"))?.clone(),
                    );
                    packages.assignments.insert(
                        footprint.component,
                        Assignment {
                            unconnected_pads: footprint.unconnected_pads.clone(),
                            component: footprint.component,
                            library: key.0,
                            definition: key.1,
                            definition_revision: key.2,
                            mapping: footprint.mapping.clone().ok_or_else(|| invalid("missing copied pad map"))?,
                        },
                    );
                }
            }
            Arc::make_mut(&mut fragment.project).schematic_packages = Arc::new(packages);
            let source_page = connectivity::expression_names(&fragment.project)
                .next()
                .and_then(|_| page_order.iter().position(|page| *page == sheet.target))
                .map(|index| (index + 1, page_order.len()))
                .filter(|page| *page != (1, 1));
            circuits.push(Circuit { source_sheet: sheet.target.id(), name: sheet.name.into(), source_page, fragment });
        }
        connectivity::validate(project, &circuits, &components)?;
        let used: BTreeSet<_> = drawings.iter().map(|d| d.layer).chain(tracks.iter().map(|t| t.layer)).chain(arcs.iter().map(|a| a.layer)).collect();
        let layers = view.layers().into_iter().filter(|l| used.contains(&l.id)).collect();
        let anchor = footprints
            .first()
            .map(|f| Point { x_nm: f.x_nm, y_nm: f.y_nm })
            .or_else(|| drawings.first().and_then(|d| d.points.first().copied()))
            .or_else(|| tracks.first().map(|t| t.start))
            .or_else(|| vias.first().map(|v| v.at))
            .or_else(|| arcs.first().map(|a| a.start))
            .ok_or_else(|| invalid("nothing to copy"))?;
        let result = Self {
            source_project: project.id(),
            source_board: target.board,
            cut,
            anchor,
            circuits,
            footprints,
            layers,
            drawings,
            tracks,
            vias,
            arcs,
        };
        Self::from_text(&result.to_text()?)
    }

    /// Decode untrusted bounded text, using native schematic codecs and the existing physical
    /// geometry validators before any destination is addressed or any identity is allocated.
    /// Refuse footprint lock intent, via stitch groups and via spans, which are not part of the
    /// clipboard format.
    pub fn from_text(text: &str) -> Result<Self, CommandError> {
        if text.len() > crate::clipboard::MAX_BYTES {
            return Err(invalid("clipboard exceeds the 8 MiB limit"));
        }
        let envelope: Envelope =
            serde_json::from_str(text).map_err(|_| invalid("Clipboard does not contain a supported PCBcraft board fragment."))?;
        if envelope.footprints.iter().any(|footprint| footprint.locked) {
            return Err(invalid("footprint locks are not supported by the board clipboard format"));
        }
        if envelope.vias.iter().any(|via| via.stitch_group.is_some()) {
            return Err(invalid("via stitch groups are not supported by the board clipboard format"));
        }
        let assigned = envelope.vias.iter().any(|v| v.net_assignment.is_some());
        let locked = envelope.tracks.iter().any(|track| track.locked) || envelope.vias.iter().any(|via| via.locked);
        let legacy = legacy_format(assigned, locked, envelope.drawings.iter().any(|drawing| drawing.stroke_nm.is_some()));
        let has_drawing_arcs = envelope.drawings.iter().any(|drawing| !drawing.arcs.is_empty());
        let filled = envelope.drawings.iter().any(|drawing| drawing.filled);
        let has_arcs = !envelope.arcs.is_empty();
        let code = envelope.drawings.iter().any(|drawing| drawing.code.is_some());
        let code_format = envelope.format == CODE_DRAWING_FORMAT;
        let grouped_format = envelope.format == SWAP_GROUP_FORMAT;
        // All three carry arcs, text and fills without requiring them.
        let arc_format = envelope.format == ARC_FORMAT || code_format || grouped_format;
        let curved = has_arcs || has_drawing_arcs;
        let text = envelope.drawings.iter().any(|drawing| drawing.text.is_some());
        if (!grouped_format && code != code_format)
            || (has_drawing_arcs && !arc_format)
            || (!curved && text) != (envelope.format == TEXT_DRAWING_FORMAT) && !arc_format
            || (!curved && !text && filled) != (envelope.format == FILLED_DRAWING_FORMAT) && !arc_format
            || (!matches!(
                envelope.format.as_str(),
                ARC_FORMAT
                    | CODE_DRAWING_FORMAT
                    | TEXT_DRAWING_FORMAT
                    | FILLED_DRAWING_FORMAT
                    | NPTH_FORMAT
                    | SLOT_FORMAT
                    | RATED_CIRCUIT_FORMAT
                    | RATED_SLOT_FORMAT
                    | SWAP_GROUP_FORMAT
            ) && envelope.format != legacy)
            || envelope.kind != "board"
            || envelope.source_project.is_nil()
            || envelope.source_board.is_nil()
            || !crate::wire::valid_point(&envelope.anchor)
        {
            return Err(invalid("unsupported board clipboard format or source address"));
        }
        if envelope.circuits.len() > crate::sheets::MAX_SHEETS
            || envelope.footprints.len() > 4096
            || envelope.layers.len() > 128
            || envelope.drawings.len() > 512
            || envelope.tracks.len() > super::track::MAX_TRACKS
            || envelope.vias.len() > super::track::MAX_VIAS
            || envelope.arcs.len() > super::arc::MAX_ARCS
        {
            return Err(invalid("board clipboard resource limit exceeded"));
        }
        let mut circuits = Vec::new();
        let mut sheets = BTreeSet::new();
        let mut components = BTreeMap::new();
        let mut numeric = BTreeSet::new();
        for circuit in envelope.circuits {
            let fragment = Fragment::from_text(&circuit.text)?;
            if fragment.has_hierarchy() {
                return Err(invalid("board circuit fragments must be flat"));
            }
            if circuit.sheet != fragment.project.sheet_target().id()
                || fragment.project.id() != envelope.source_project
                || !sheets.insert(circuit.sheet)
                || circuit.source_page.is_some_and(|(page, total)| page == 0 || page > total || total > crate::sheets::MAX_SHEETS)
                || circuit.name.trim() != circuit.name
                || circuit.name.is_empty()
                || circuit.name.chars().count() > 200
                || circuit.name.chars().any(char::is_control)
            {
                return Err(invalid("invalid or duplicate source circuit"));
            }
            for component in fragment.project.components.values() {
                if components.insert(component.ordinal, component.clone()).is_some() {
                    return Err(invalid("component occurs in two clipboard circuits"));
                }
            }
            circuits.push(Circuit { source_sheet: circuit.sheet, name: circuit.name, source_page: circuit.source_page, fragment });
        }
        let has_swap = circuits.iter().any(|circuit| circuit.fragment.has_swap_groups());
        if grouped_format != has_swap {
            return Err(invalid("board clipboard swap-group format must match its copied circuits"));
        }
        let pinned_format = circuit_format(&circuits);
        refuse_mixed_arc_clipboard(pinned_format, has_arcs)?;
        if !arc_format && !text && !filled && envelope.format != pinned_format.unwrap_or(legacy) {
            return Err(invalid("board clipboard format does not match its pinned footprint holes or device supply ranges"));
        }
        if !grouped_format && !code_format && arc_format != curved {
            return Err(invalid("board clipboard format does not match its circular copper arcs or curved drawings"));
        }
        let mut owners = BTreeSet::new();
        for footprint in &envelope.footprints {
            if footprint.id == 0
                || footprint.id > crate::MAX_OBJECT_ID
                || !numeric.insert(footprint.id)
                || !owners.insert(footprint.component)
                || !footprint.valid()
            {
                return Err(invalid("invalid or duplicate copied footprint"));
            }
            let component = components.get(&footprint.component).ok_or_else(|| invalid("footprint has no copied schematic counterpart"))?;
            if let Some(key) = footprint.key() {
                let assignment = circuits
                    .iter()
                    .find_map(|c| c.fragment.project.schematic_packages.assignments.get(&footprint.component))
                    .ok_or_else(|| invalid("missing copied package assignment"))?;
                if assignment.key() != key || Some(&assignment.mapping) != footprint.mapping.as_ref() {
                    return Err(invalid("copied placement and package assignment differ"));
                }
            } else if !component.definition.fits_two_pad_footprint() {
                return Err(invalid("invalid copied legacy marker"));
            }
        }
        if components.values().any(|component| {
            !owners.contains(&component.ordinal)
                && !(component.definition.power_terminal().is_some() && component.metadata.attributes.exclude_from_board)
        }) {
            return Err(invalid("clipboard has unrelated logical components"));
        }
        for circuit in &circuits {
            let expected = circuit_selection(&circuit.fragment.project, &owners);
            let actual = Selection {
                symbols: circuit.fragment.project.symbols().iter().map(|s| s.id()).collect(),
                wires: circuit.fragment.project.wires().iter().map(|w| w.id()).collect(),
                net_labels: circuit.fragment.project.net_labels().iter().map(|l| l.object_id()).collect(),
                ..Default::default()
            };
            if expected != actual {
                return Err(invalid("copied circuit contains objects outside the selected footprint scope"));
            }
        }
        let mut layers = BTreeMap::new();
        let mut uuids = BTreeSet::new();
        for layer in &envelope.layers {
            if layer.id.is_nil()
                || layers.insert(layer.id, layer).is_some()
                || layer.name.trim() != layer.name
                || layer.name.is_empty()
                || layer.name.chars().count() > 80
                || layer.name.chars().any(char::is_control)
                || (layer.purpose == LayerPurpose::Outline && layer.side.is_some())
            {
                return Err(invalid("invalid or duplicate clipboard layer"));
            }
        }
        super::drawing::validate_limits(&envelope.drawings).map_err(invalid)?;
        let mut used = BTreeSet::new();
        for drawing in &envelope.drawings {
            drawing.validate().map_err(invalid)?;
            if !uuids.insert(drawing.id) || !layers.get(&drawing.layer).is_some_and(|l| drawing.accepts_layer(l.purpose)) {
                return Err(invalid("invalid copied drawing layer/identity"));
            }
            used.insert(drawing.layer);
        }
        for track in &envelope.tracks {
            track.validate().map_err(invalid)?;
            if !uuids.insert(track.id) || !layers.get(&track.layer).is_some_and(|l| l.purpose == LayerPurpose::Copper) {
                return Err(invalid("invalid copied track layer/identity"));
            }
            used.insert(track.layer);
        }
        for via in &envelope.vias {
            via.validate().map_err(invalid)?;
            if via.protection.is_some() {
                return Err(invalid("via protection is not supported by the board clipboard format"));
            }
            if via.span.is_some() {
                return Err(invalid("blind and buried vias are not supported by the board clipboard format"));
            }
            if !uuids.insert(via.id) {
                return Err(invalid("duplicate copied via"));
            }
        }
        for arc in &envelope.arcs {
            arc.validate().map_err(invalid)?;
            if !uuids.insert(arc.id) || !layers.get(&arc.layer).is_some_and(|l| l.purpose == LayerPurpose::Copper) {
                return Err(invalid("invalid copied arc layer/identity"));
            }
            used.insert(arc.layer);
        }
        if used.len() != layers.len()
            || envelope.footprints.is_empty()
                && envelope.drawings.is_empty()
                && envelope.tracks.is_empty()
                && envelope.vias.is_empty()
                && envelope.arcs.is_empty()
        {
            return Err(invalid("empty board fragment or unused source layers"));
        }
        Ok(Self {
            source_project: envelope.source_project,
            source_board: envelope.source_board,
            cut: envelope.cut,
            anchor: envelope.anchor,
            circuits,
            footprints: envelope.footprints,
            layers: envelope.layers,
            drawings: envelope.drawings,
            tracks: envelope.tracks,
            vias: envelope.vias,
            arcs: envelope.arcs,
        })
    }

    /// Encode exact packages, geometry and circuit fragments without source files or board setup.
    /// Refuse footprint lock intent rather than lose it under a released clipboard envelope.
    pub fn to_text(&self) -> Result<String, CommandError> {
        if self.footprints.iter().any(|footprint| footprint.locked) {
            return Err(invalid("footprint locks are not supported by the board clipboard format"));
        }
        let pinned_format = circuit_format(&self.circuits);
        let has_arcs = !self.arcs.is_empty();
        refuse_mixed_arc_clipboard(pinned_format, has_arcs)?;
        let filled = self.drawings.iter().any(|drawing| drawing.filled);
        let circuits = self
            .circuits
            .iter()
            .map(|c| Ok(CircuitEnvelope { sheet: c.source_sheet, name: c.name.clone(), text: c.fragment.to_text()?, source_page: c.source_page }))
            .collect::<Result<_, CommandError>>()?;
        let text = serde_json::to_string(&Envelope {
            format: if self.circuits.iter().any(|circuit| circuit.fragment.has_swap_groups()) {
                SWAP_GROUP_FORMAT
            } else if self.drawings.iter().any(|drawing| drawing.code.is_some()) {
                CODE_DRAWING_FORMAT
            } else if has_arcs || self.drawings.iter().any(|drawing| !drawing.arcs.is_empty()) {
                ARC_FORMAT
            } else if self.drawings.iter().any(|drawing| drawing.text.is_some()) {
                TEXT_DRAWING_FORMAT
            } else if filled {
                FILLED_DRAWING_FORMAT
            } else {
                pinned_format.unwrap_or_else(|| {
                    legacy_format(
                        self.vias.iter().any(|via| via.net_assignment.is_some()),
                        self.tracks.iter().any(|track| track.locked) || self.vias.iter().any(|via| via.locked),
                        self.drawings.iter().any(|drawing| drawing.stroke_nm.is_some()),
                    )
                })
            }
            .into(),
            kind: "board".into(),
            source_project: self.source_project,
            source_board: self.source_board,
            cut: self.cut,
            anchor: self.anchor,
            circuits,
            footprints: self.footprints.clone(),
            layers: self.layers.clone(),
            drawings: self.drawings.clone(),
            tracks: self.tracks.clone(),
            vias: self.vias.clone(),
            arcs: self.arcs.clone(),
        })
        .map_err(invalid)?;
        if text.len() > crate::clipboard::MAX_BYTES {
            return Err(invalid("clipboard exceeds the 8 MiB limit"));
        }
        Ok(text)
    }
    /// Source project identity qualifies component reuse independently of paths or names.
    pub fn source_project(&self) -> Uuid {
        self.source_project
    }
    /// Original physical anchor for Paste at Original Position.
    pub fn anchor(&self) -> Point {
        self.anchor
    }
    /// Counts of copied footprints, drawings, tracks and through vias for a paste review.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        (self.footprints.len(), self.drawings.len(), self.tracks.len(), self.vias.len())
    }
    /// Number of copied circular copper arcs in this fragment.
    pub fn arc_count(&self) -> usize {
        self.arcs.len()
    }
    /// Copied circular copper arcs in this fragment.
    pub fn arcs(&self) -> &[ArcTrack] {
        &self.arcs
    }
    /// Source circuits require explicit schematic destinations when duplicating components.
    pub fn circuits(&self) -> &[Circuit] {
        &self.circuits
    }
    /// Source layer identities and roles; names are presentation metadata only.
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }
    /// Whether this cut originated in the current project; compatibility/unplaced checks still run.
    pub fn can_reuse_in(&self, project: &Project) -> bool {
        self.cut && self.source_project == project.id() && project.board_target().is_some_and(|b| b.board == self.source_board)
    }

    /// Default to compatible exact identities or an unambiguous purpose/side match. Explicit
    /// mappings preserve purpose but may change copper side; ambiguous inner layers require a
    /// choice. Layer names never determine identity.
    pub fn layer_mapping(&self, project: &Project, explicit: &BTreeMap<Uuid, Uuid>) -> Result<BTreeMap<Uuid, Uuid>, CommandError> {
        let view = project.board_view(project.resolve_board(None)?).ok_or_else(|| invalid("board unavailable"))?;
        let destination = view.layers();
        if explicit.keys().any(|id| !self.layers.iter().any(|l| l.id == *id)) {
            return Err(invalid("layer mapping contains an unknown source layer"));
        }
        let mut result = BTreeMap::new();
        for source in &self.layers {
            let compatible = |layer: &&Layer| layer.purpose == source.purpose && layer.side == source.side;
            let target = if let Some(id) = explicit.get(&source.id) {
                destination.iter().find(|l| l.id == *id && l.purpose == source.purpose)
            } else if let Some(same) = destination.iter().find(|l| l.id == source.id).filter(compatible) {
                Some(same)
            } else {
                let mut matches = destination.iter().filter(compatible);
                let first = matches.next();
                if matches.next().is_some() { None } else { first }
            };
            let target = target.ok_or_else(|| invalid(format!("Choose a compatible destination for layer {}", source.name)))?;
            result.insert(source.id, target.id);
        }
        Ok(result)
    }

    /// Build the complete physical/logical candidate without changing either session. New
    /// counterparts use explicit sheet targets; reuse preserves the existing logical components.
    ///
    /// Duplicated circuits land on their destination sheets as `schematic.paste` does: copied pins
    /// that touch pins already there connect to them, and a landing that would join two
    /// established nets, also through the separate units of one part, fails with
    /// [`CommandError::JoinsNets`] listing the merges.
    pub fn placed(
        &self,
        destination: &Project,
        at: Point,
        first_id: u64,
        options: &BoardPasteOptions,
    ) -> Result<(Project, BoardSelection), CommandError> {
        self.build(destination, at, first_id, options, true)
    }

    /// Prepare logical counterparts/package acceptance once for a disposable cursor ghost.
    /// Copper overlap is checked by the authoritative commit, not while the ghost crosses a route.
    /// The schematic landing is checked as in [`Self::placed`], so a ghost whose circuit would
    /// join two established nets fails with [`CommandError::JoinsNets`].
    pub fn preview(&self, destination: &Project, first_id: u64, options: &BoardPasteOptions) -> Result<BoardPastePreview, CommandError> {
        let mut options = options.clone();
        options.items.quarter_turns = 0;
        let (project, selected) = self.build(destination, self.anchor, first_id, &options, false)?;
        Ok(BoardPastePreview { project: Arc::new(project), selected, anchor: self.anchor })
    }

    /// Construct one complete candidate, optionally deferring the expensive copper check for a
    /// preview. Preview snapshots cannot be submitted as project mutations by a caller.
    /// Pasted vias are placed outside any stitch group (`stitch_group` is cleared on each copy).
    /// Each copied circuit's schematic copy lands with the default landing rules, so this fails
    /// with [`CommandError::JoinsNets`] when touching pins would join two established nets.
    fn build(
        &self,
        destination: &Project,
        at: Point,
        first_id: u64,
        options: &BoardPasteOptions,
        check_copper: bool,
    ) -> Result<(Project, BoardSelection), CommandError> {
        let target = destination.resolve_board(None)?;
        destination.board_view(target).ok_or_else(|| invalid("board unavailable"))?.require_no_teardrops().map_err(CommandError::Unavailable)?;
        let mapping = self.layer_mapping(destination, &options.layers)?;
        let mut next = destination.clone();
        let mut components = BTreeMap::new();
        let mut cursor = first_id.max(destination.allocation_high_water().saturating_add(1));
        if options.reuse_components {
            if self.source_project != destination.id() || self.source_board != target.board {
                return Err(invalid("source components can only be reused on their original project and board"));
            }
            if !options.schematic_targets.is_empty() || !options.items.net_name_suffix.is_empty() {
                return Err(invalid("component reuse cannot change schematic targets or net names"));
            }
            for source in &self.footprints {
                let component = destination
                    .components
                    .get(&source.component)
                    .ok_or_else(|| invalid("a source component no longer exists; duplicate the fragment instead"))?;
                if !destination.component_is_board_eligible(source.component)
                    || destination.board.by_component.contains_key(&source.component)
                    || !destination.board.mapping_valid(source, &component.definition)
                {
                    return Err(invalid("source components must be compatible, board-eligible and unplaced; choose duplication to create new parts"));
                }
                if let Some(assignment) = destination.board.assignments.get(&source.component)
                    && (source.key() != Some(assignment.key()) || source.mapping.as_ref() != Some(&assignment.mapping))
                {
                    return Err(invalid("source component package intent changed; review the PCB update first"));
                }
                components.insert(source.component, source.component);
            }
        } else if !self.footprints.is_empty() {
            if options.schematic_targets.len() != self.circuits.len()
                || self.circuits.iter().any(|c| !options.schematic_targets.contains_key(&c.source_sheet))
            {
                return Err(invalid("choose a destination sheet and schematic anchor for every copied circuit"));
            }
            if let Some(accepted) = &destination.board.baseline {
                let current =
                    super::update::Baseline::proposed(destination, &super::update::Baseline::current_choices(destination), accepted.source.clone())
                        .map_err(invalid)?;
                if !super::update::preview(accepted, &current).map_err(invalid)?.is_noop() {
                    return Err(invalid("Review the destination's pending PCB update before duplicating footprints."));
                }
            }
            for circuit in &self.circuits {
                let placement = &options.schematic_targets[&circuit.source_sheet];
                let sheet = next.resolve_sheet(Some(&placement.sheet.to_string()))?;
                let projection = next.for_sheet(sheet).ok_or_else(|| invalid("destination sheet unavailable"))?;
                let mut policy = options.items.clone();
                policy.quarter_turns = 0;
                let before = projection.symbols().len();
                let (candidate, _) = circuit.fragment.placed(&projection, placement.at, cursor, &policy)?;
                // Pins landing on pins already on the sheet connect, and joining two nets is
                // refused with the merges listed, exactly as `schematic.paste` does by default.
                let candidate = candidate.landed(&projection, crate::wire::Landing::default())?;
                for (source, copy) in circuit.fragment.project.symbols().iter().zip(&candidate.symbols()[before..]) {
                    components.insert(source.component, copy.component);
                }
                cursor = candidate.allocation_high_water().checked_add(1).ok_or_else(|| invalid("clipboard exhausts object IDs"))?;
                next = candidate;
            }
            for circuit in &self.circuits {
                let placement = &options.schematic_targets[&circuit.source_sheet];
                let sheet = next.resolve_sheet(Some(&placement.sheet.to_string()))?;
                let projection = next.for_sheet(sheet).ok_or_else(|| invalid("destination sheet unavailable"))?;
                let fragment = &circuit.fragment.project;
                connectivity::validate_names(fragment, fragment, circuit.source_page, &projection, None, &options.items.net_name_suffix)?;
            }
            next.sheet_index = 0;
            if let Some(accepted) = destination.board.baseline.as_ref() {
                if self.footprints.iter().any(|f| f.library.is_none()) {
                    return Err(invalid("assign physical native packages before duplicating legacy markers into an accepted board"));
                }
                // Pasted labels and wires may join or split nets; reconcile as publication does.
                next.reconcile_nets(Some(destination))?;
                let source = super::update::capture_source(&next)?;
                let proposed = super::update::Baseline::proposed(&next, &super::update::Baseline::current_choices(&next), source).map_err(invalid)?;
                next = super::update::apply_candidate(&next, accepted, &proposed).map_err(invalid)?.0;
            }
        } else if !options.schematic_targets.is_empty() {
            return Err(invalid("geometry-only paste does not have schematic destinations"));
        }
        let mut selected = BoardSelection::default();
        for source in &self.footprints {
            let mut copy = source.clone();
            copy.id = crate::clipboard::allocate(&mut cursor)?;
            copy.component = components[&source.component];
            copy.test_points.clear();
            let point = crate::clipboard::transformed(Point { x_nm: source.x_nm, y_nm: source.y_nm }, self.anchor, at, options.items.quarter_turns)?;
            copy.x_nm = point.x_nm;
            copy.y_nm = point.y_nm;
            copy.rotation = (copy.rotation + u16::from(options.items.quarter_turns % 4) * 90) % 360;
            selected.footprints.insert(format!("footprint-{}", copy.id));
            Arc::make_mut(&mut next.board).append(copy).map_err(invalid)?;
        }
        if !self.drawings.is_empty() {
            let view = next.board_view(target).ok_or_else(|| invalid("destination board unavailable"))?;
            let mut data = next.board.drawings.clone().unwrap_or_else(|| Drawings {
                layers: view
                    .layers()
                    .into_iter()
                    .filter(|l| {
                        view.drawings().iter().any(|d| d.layer == l.id) && !view.setup().is_some_and(|s| s.layers().iter().any(|x| x.id == l.id))
                    })
                    .collect(),
                items: view.drawings(),
            });
            for source in &self.drawings {
                let layer = mapping[&source.layer];
                if !view.setup().is_some_and(|s| s.layers().iter().any(|l| l.id == layer)) && !data.layers.iter().any(|l| l.id == layer) {
                    data.layers
                        .push(view.layers().into_iter().find(|l| l.id == layer).ok_or_else(|| invalid("destination outline layer unavailable"))?);
                }
                let mut copy = source.clone();
                copy.id = crate::fresh_id()?;
                copy.layer = layer;
                transform_drawing(&mut copy, self.anchor, at, options.items.quarter_turns)?;
                selected.drawings.insert(copy.id);
                data.items.push(copy);
            }
            data.validate(&next).map_err(invalid)?;
            let board = Arc::make_mut(&mut next.board);
            board.outline = None;
            board.drawings = Some(data);
        }
        for source in &self.tracks {
            let mut copy = source.clone();
            copy.id = crate::fresh_id()?;
            copy.layer = mapping[&source.layer];
            copy.start = crate::clipboard::transformed(source.start, self.anchor, at, options.items.quarter_turns)?;
            copy.end = crate::clipboard::transformed(source.end, self.anchor, at, options.items.quarter_turns)?;
            selected.tracks.insert(copy.id);
            Arc::make_mut(&mut next.board).tracks.push(copy);
        }
        for source in &self.vias {
            if let Some(address) = source.net_assignment
                && (self.source_project != next.id
                    || self.source_board != target.board
                    || address.project != next.id
                    || address.scope != next.net_scope())
            {
                return Err(invalid(
                    "Explicit via assignments require a resolved same-board destination; clear or remap the assignment before copying across projects.",
                ));
            }
            let mut copy = source.clone();
            copy.id = crate::fresh_id()?;
            copy.test_points = Default::default();
            copy.stitch_group = None;
            copy.at = crate::clipboard::transformed(source.at, self.anchor, at, options.items.quarter_turns)?;
            selected.vias.insert(copy.id);
            Arc::make_mut(&mut next.board).vias.push(copy);
        }
        for source in &self.arcs {
            let mut copy = source.transformed(self.anchor, at, options.items.quarter_turns)?;
            copy.id = crate::fresh_id()?;
            copy.layer = mapping[&source.layer];
            selected.arcs.insert(copy.id);
            Arc::make_mut(&mut next.board).arcs.push(copy);
        }
        if !self.arcs.is_empty() {
            Arc::make_mut(&mut next.board).arcs.sort_by_key(|a| a.id);
        }
        let mut tracks = next.board.tracks.clone();
        let mut vias = next.board.vias.clone();
        super::track::validate(&next, &mut tracks, &mut vias).map_err(invalid)?;
        super::arc::validate(&next, &next.board.arcs).map_err(invalid)?;
        {
            let board = Arc::make_mut(&mut next.board);
            board.tracks = tracks;
            board.vias = vias;
        }
        let added = selected.tracks.union(&selected.vias).chain(&selected.arcs).copied().collect();
        if check_copper && let Some(join) = super::track::short_for_copper_edit(&next, &added, &selected.footprints).map_err(invalid)? {
            return Err(join.refuse(|a, b| format!("pasted copper would connect nets {a} and {b}"), &Default::default()));
        }
        if !self.footprints.is_empty() {
            next.numeric_id_high_water = Some(next.allocation_high_water().max(cursor.saturating_sub(1)));
        }
        Ok((next, selected))
    }

    /// Place `slots.len()` array copies of the captured footprints onto `destination` in one
    /// candidate transaction, reusing [`Fragment::placed`] for every schematic counterpart so
    /// each copy receives a fresh stable footprint ID, a fresh schematic component and symbol,
    /// and a renumbered reference designator following the existing paste rules.
    pub(super) fn place_footprint_copies(
        &self,
        destination: &Project,
        first_id: u64,
        slots: &[Vec<CopyPlacement>],
    ) -> Result<(Project, Vec<PlacedCopy>), CommandError> {
        let target = destination.resolve_board(None)?;
        destination.board_view(target).ok_or_else(|| invalid("board unavailable"))?.require_no_teardrops().map_err(CommandError::Unavailable)?;
        if let Some(accepted) = &destination.board.baseline {
            let current =
                super::update::Baseline::proposed(destination, &super::update::Baseline::current_choices(destination), accepted.source.clone())
                    .map_err(invalid)?;
            if !super::update::preview(accepted, &current).map_err(invalid)?.is_noop() {
                return Err(invalid("Review the destination's pending PCB update before duplicating footprints."));
            }
            if self.footprints.iter().any(|f| f.library.is_none()) {
                return Err(invalid("assign physical native packages before duplicating legacy markers into an accepted board"));
            }
        }

        let mut next = destination.clone();
        let mut cursor = first_id.max(destination.allocation_high_water().saturating_add(1));

        // Precompute non-overlapping schematic placement anchors for each circuit's copies.
        let mut circuit_anchors = Vec::with_capacity(self.circuits.len());
        for circuit in &self.circuits {
            let sheet = next.resolve_sheet(Some(&circuit.source_sheet.to_string()))?;
            let projection = next.for_sheet(sheet).ok_or_else(|| invalid("destination sheet unavailable"))?;
            let anchors = plan_schematic_anchors(&projection, &circuit.fragment, slots.len())?;
            circuit_anchors.push(anchors);
        }

        let policy = PasteOptions { preserve_references: false, net_name_suffix: String::new(), quarter_turns: 0, reuse_sheets: false };
        let mut slot_components = Vec::with_capacity(slots.len());
        let slot_anchors: Vec<Vec<Point>> =
            (0..slots.len()).map(|slot_index| circuit_anchors.iter().map(|anchors| anchors[slot_index]).collect()).collect();
        for anchors in &slot_anchors {
            let mut components = BTreeMap::new();
            for (circuit, &at) in self.circuits.iter().zip(anchors) {
                let sheet = next.resolve_sheet(Some(&circuit.source_sheet.to_string()))?;
                let projection = next.for_sheet(sheet).ok_or_else(|| invalid("destination sheet unavailable"))?;
                let before = projection.symbols().len();
                let (candidate, _) = circuit.fragment.placed(&projection, at, cursor, &policy)?;
                for (source, copy) in circuit.fragment.project.symbols().iter().zip(&candidate.symbols()[before..]) {
                    components.insert(source.component, copy.component);
                }
                cursor = candidate.allocation_high_water().checked_add(1).ok_or_else(|| invalid("footprint array exhausts object IDs"))?;
                next = candidate;
            }
            slot_components.push(components);
        }

        for circuit in &self.circuits {
            let sheet = next.resolve_sheet(Some(&circuit.source_sheet.to_string()))?;
            let projection = next.for_sheet(sheet).ok_or_else(|| invalid("destination sheet unavailable"))?;
            let fragment = &circuit.fragment.project;
            connectivity::validate_names(fragment, fragment, circuit.source_page, &projection, None, "")?;
        }
        next.sheet_index = 0;

        if let Some(accepted) = destination.board.baseline.as_ref() {
            next.reconcile_nets(Some(destination))?;
            let source = super::update::capture_source(&next)?;
            let proposed = super::update::Baseline::proposed(&next, &super::update::Baseline::current_choices(&next), source).map_err(invalid)?;
            next = super::update::apply_candidate(&next, accepted, &proposed).map_err(invalid)?.0;
        }
        cursor = cursor.max(next.allocation_high_water().saturating_add(1));

        let sources: BTreeMap<u64, &Footprint> = self.footprints.iter().map(|f| (f.id, f)).collect();
        let mut placed = Vec::with_capacity(slots.iter().map(Vec::len).sum());
        let mut added_footprints = BTreeSet::new();
        for (slot, components) in slots.iter().zip(&slot_components) {
            for item in slot {
                let source = sources
                    .get(&item.source_footprint)
                    .ok_or_else(|| invalid(format!("missing captured source footprint-{}", item.source_footprint)))?;
                let component = *components
                    .get(&source.component)
                    .ok_or_else(|| invalid(format!("missing schematic counterpart for footprint-{}", source.id)))?;
                let mut copy = (*source).clone();
                copy.id = crate::clipboard::allocate(&mut cursor)?;
                copy.component = component;
                copy.locked = false;
                copy.test_points.clear();
                copy.x_nm = item.at.x_nm;
                copy.y_nm = item.at.y_nm;
                copy.rotation = item.rotation % 360;
                let reference = next.components.get(&component).map(|part| part.reference().to_owned()).unwrap_or_default();
                added_footprints.insert(format!("footprint-{}", copy.id));
                placed.push(PlacedCopy {
                    footprint: copy.id,
                    component,
                    reference,
                    source_footprint: source.id,
                    at: item.at,
                    rotation: copy.rotation,
                    bottom: copy.bottom,
                });
                Arc::make_mut(&mut next.board).append(copy).map_err(invalid)?;
            }
        }

        if let Some(join) = super::track::short_for_copper_edit(&next, &BTreeSet::new(), &added_footprints).map_err(invalid)? {
            return Err(join.refuse(|a, b| format!("arrayed footprint copper would connect nets {a} and {b}"), &Default::default()));
        }
        if !placed.is_empty() {
            next.numeric_id_high_water = Some(next.allocation_high_water().max(cursor.saturating_sub(1)));
        }
        Ok((next, placed))
    }
}

/// One planned copy of a source footprint inside an array slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CopyPlacement {
    pub(super) source_footprint: u64,
    pub(super) at: Point,
    pub(super) rotation: u16,
}

/// One placed footprint copy with its newly created schematic counterpart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlacedCopy {
    pub(super) footprint: u64,
    pub(super) component: u64,
    pub(super) reference: String,
    pub(super) source_footprint: u64,
    pub(super) at: Point,
    pub(super) rotation: u16,
    pub(super) bottom: bool,
}

const ARRAY_SCHEMATIC_GRID_NM: i64 = 2_540_000;
const ARRAY_SCHEMATIC_MARGIN_NM: i64 = 12_700_000;
const ARRAY_SCHEMATIC_MIN_CELL_NM: i64 = 25_400_000;

fn snap_grid_floor_i128(value: i128) -> i128 {
    let grid = ARRAY_SCHEMATIC_GRID_NM as i128;
    value.div_euclid(grid) * grid
}

fn snap_grid_ceil_i128(value: i128) -> i128 {
    let grid = ARRAY_SCHEMATIC_GRID_NM as i128;
    let rem = value.rem_euclid(grid);
    if rem == 0 { value } else { value + (grid - rem) }
}

/// Bounding box `[min_x, min_y, max_x, max_y]` of all authored geometry on `project`'s active
/// sheet, including symbol body drawings, symbol terminal positions, wires, junctions, labels,
/// sheet-symbol extents and pins, texts, graphics, buses, and bus entries.
fn sheet_content_bounds(project: &Project) -> Option<[i64; 4]> {
    let mut bounds: Option<[i64; 4]> = None;
    let mut include = |point: Point| {
        bounds = Some(match bounds {
            None => [point.x_nm, point.y_nm, point.x_nm, point.y_nm],
            Some([min_x, min_y, max_x, max_y]) => [min_x.min(point.x_nm), min_y.min(point.y_nm), max_x.max(point.x_nm), max_y.max(point.y_nm)],
        });
    };
    for symbol in project.symbols() {
        include(symbol.position);
        let [lo, hi] = crate::schematic::fields::field_body_bounds(symbol);
        include(Point { x_nm: symbol.position.x_nm.saturating_add(lo.x_nm), y_nm: symbol.position.y_nm.saturating_add(lo.y_nm) });
        include(Point { x_nm: symbol.position.x_nm.saturating_add(hi.x_nm), y_nm: symbol.position.y_nm.saturating_add(hi.y_nm) });
        if let Some(extent) = crate::schematic::overlaps::symbol_extent(symbol) {
            include(extent.min);
            include(extent.max);
        }
        for terminal in symbol.terminals() {
            if let Some(point) = project.terminal_position(terminal) {
                include(point);
            }
        }
    }
    for wire in project.wires() {
        for endpoint in wire.endpoints() {
            if let Some(point) = project.endpoint_position(endpoint) {
                include(point);
            }
        }
        if let Some(bends) = &wire.bends {
            for &point in bends {
                include(point);
            }
        }
    }
    for (_, point) in project.junctions() {
        include(point);
    }
    for label in project.net_labels() {
        include(label.at);
    }
    for label in project.hierarchical_labels() {
        include(label.at);
    }
    for block in project.sheet_symbols() {
        include(block.at);
        let size = project.sheet_symbol_size(block);
        include(Point { x_nm: block.at.x_nm.saturating_add(size.x_nm), y_nm: block.at.y_nm.saturating_add(size.y_nm) });
        for pin in project.sheet_pins(block) {
            include(pin.at);
        }
    }
    for text in project.texts() {
        include(text.at);
        // Use the rendered line paths so blank-line spacing, alignment and quarter turns
        // agree with the note on this sheet, including resolved parameter values.
        for line in text.resolved(project).graphics() {
            let radius = (line.stroke_nm + 1) / 2;
            for point in line.paths().into_iter().flatten() {
                include(Point { x_nm: point.x_nm.saturating_sub(radius), y_nm: point.y_nm.saturating_sub(radius) });
                include(Point { x_nm: point.x_nm.saturating_add(radius), y_nm: point.y_nm.saturating_add(radius) });
            }
        }
    }
    for graphic in project.graphics() {
        for point in graphic.shape.points() {
            include(point);
        }
    }
    for bus in project.buses() {
        for &point in &bus.points {
            include(point);
        }
    }
    for entry in project.bus_entries() {
        include(entry.at);
        include(entry.wire_end());
    }
    bounds
}

/// Plan `count` deterministic, grid-aligned, non-overlapping schematic paste anchors on `sheet`
/// for copies of `fragment`, staying strictly disjoint from existing sheet content and inside
/// `[-MAX_CENTER_NM, MAX_CENTER_NM]`.
fn plan_schematic_anchors(sheet: &Project, fragment: &Fragment, count: usize) -> Result<Vec<Point>, CommandError> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let anchor = fragment.anchor();
    let [fmin_x, fmin_y, fmax_x, fmax_y] = sheet_content_bounds(&fragment.project).unwrap_or([anchor.x_nm, anchor.y_nm, anchor.x_nm, anchor.y_nm]);
    let sheet_bounds = sheet_content_bounds(sheet);
    let margin = ARRAY_SCHEMATIC_MARGIN_NM as i128;
    let min_cell = ARRAY_SCHEMATIC_MIN_CELL_NM as i128;
    let frag_w = (fmax_x as i128 - fmin_x as i128).max(0);
    let frag_h = (fmax_y as i128 - fmin_y as i128).max(0);
    let cell_w = snap_grid_ceil_i128(frag_w + margin).max(min_cell);
    let cell_h = snap_grid_ceil_i128(frag_h + margin).max(min_cell);
    let rel_min_x = fmin_x as i128 - anchor.x_nm as i128;
    let rel_max_x = fmax_x as i128 - anchor.x_nm as i128;
    let rel_min_y = fmin_y as i128 - anchor.y_nm as i128;
    let rel_max_y = fmax_y as i128 - anchor.y_nm as i128;
    let offset_x = snap_grid_ceil_i128((-rel_min_x).max(0));
    let offset_y = snap_grid_ceil_i128((-rel_min_y).max(0));
    let cols = ((count as f64).sqrt().ceil() as usize).clamp(1, 16);
    let rows = count.div_ceil(cols);
    let last_col = (cols - 1) as i128;
    let last_row = (rows - 1) as i128;
    let max_copy_x_off = last_col * cell_w + offset_x + rel_max_x;
    let max_copy_y_off = last_row * cell_h + offset_y + rel_max_y;
    let limit = crate::schematic::MAX_CENTER_NM as i128;

    let candidates: Vec<(i128, i128)> = match sheet_bounds {
        Some([smin_x, smin_y, smax_x, smax_y]) => {
            let (smin_x, smin_y, smax_x, smax_y) = (smin_x as i128, smin_y as i128, smax_x as i128, smax_y as i128);
            let clamp_start_x = |preferred: i128| {
                let max_start = snap_grid_floor_i128(limit - max_copy_x_off);
                let min_start = snap_grid_ceil_i128(-limit - (offset_x + rel_min_x));
                preferred.min(max_start).max(min_start)
            };
            let clamp_start_y = |preferred: i128| {
                let max_start = snap_grid_floor_i128(limit - max_copy_y_off);
                let min_start = snap_grid_ceil_i128(-limit - (offset_y + rel_min_y));
                preferred.min(max_start).max(min_start)
            };
            vec![
                // Below existing sheet content.
                (clamp_start_x(snap_grid_floor_i128(smin_x)), snap_grid_ceil_i128(smax_y + margin)),
                // Right of existing sheet content.
                (snap_grid_ceil_i128(smax_x + margin), clamp_start_y(snap_grid_floor_i128(smin_y))),
                // Above existing sheet content.
                (clamp_start_x(snap_grid_floor_i128(smin_x)), snap_grid_floor_i128(smin_y - margin - max_copy_y_off)),
                // Left of existing sheet content.
                (snap_grid_floor_i128(smin_x - margin - max_copy_x_off), clamp_start_y(snap_grid_floor_i128(smin_y))),
            ]
        }
        None => vec![(snap_grid_floor_i128(-max_copy_x_off / 2), snap_grid_floor_i128(-max_copy_y_off / 2))],
    };

    for (start_x, start_y) in candidates {
        let mut points = Vec::with_capacity(count);
        let mut fits = true;
        let mut placed_bounds: Option<[i128; 4]> = None;
        for index in 0..count {
            let col = (index % cols) as i128;
            let row = (index / cols) as i128;
            let ax = start_x + col * cell_w + offset_x;
            let ay = start_y + row * cell_h + offset_y;
            let min_x = ax + rel_min_x;
            let max_x = ax + rel_max_x;
            let min_y = ay + rel_min_y;
            let max_y = ay + rel_max_y;
            if ax.abs() > limit || ay.abs() > limit || min_x < -limit || max_x > limit || min_y < -limit || max_y > limit {
                fits = false;
                break;
            }
            placed_bounds = Some(match placed_bounds {
                None => [min_x, min_y, max_x, max_y],
                Some([bx0, by0, bx1, by1]) => [bx0.min(min_x), by0.min(min_y), bx1.max(max_x), by1.max(max_y)],
            });
            points.push(Point { x_nm: ax as i64, y_nm: ay as i64 });
        }
        if !fits {
            continue;
        }
        if let (Some([smin_x, smin_y, smax_x, smax_y]), Some([pmin_x, pmin_y, pmax_x, pmax_y])) = (sheet_bounds, placed_bounds) {
            let separated = pmin_y >= smax_y as i128 + margin
                || pmax_y <= smin_y as i128 - margin
                || pmin_x >= smax_x as i128 + margin
                || pmax_x <= smin_x as i128 - margin;
            if !separated {
                continue;
            }
        }
        return Ok(points);
    }
    Err(invalid("Not enough room on the schematic sheet to place all array copies."))
}

impl Session {
    /// Read the addressed physical selection only at the requested session revision.
    fn board_clipboard_selection(&self, params: &Value) -> Result<(&Project, BoardTarget, BoardSelection), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let selection = BoardSelection::parse(&params["items"]).ok_or_else(|| invalid("invalid board selection"))?;
        Ok((project, target, selection))
    }
    /// Export a revision-bound, explicitly addressed physical selection without an edit.
    pub(crate) fn copy_board(&self, params: &Value) -> Result<ClipboardResult, CommandError> {
        crate::check_params(crate::command(COPY).ok_or_else(|| invalid("copy command unavailable"))?, params)?;
        let (project, _, selection) = self.board_clipboard_selection(params)?;
        Self::board_clipboard_result(project, &selection, false)
    }
    /// Encode and check the clipboard text before deleting anything, even for callers that only
    /// ask for the revision. Report the single edit only after the deletion is adopted.
    pub(crate) fn cut_board(&mut self, params: &Value) -> Result<ClipboardResult, CommandError> {
        self.validate_project_command(CUT, params)?;
        let (project, target, selection) = self.board_clipboard_selection(params)?;
        let result = Self::board_clipboard_result(project, &selection, true)?;
        self.publish_board_deletion(target, selection)?;
        self.report_committed(CUT, params);
        Ok(result)
    }
    /// Report only omitted rows relevant to this validated fragment; do not add a format field.
    fn board_clipboard_result(project: &Project, selection: &BoardSelection, cut: bool) -> Result<ClipboardResult, CommandError> {
        let fragment = BoardFragment::capture(project, selection, cut)?;
        let notice = project.board.relations.as_ref().and_then(|rows| {
            let carries_outline = project.board.placement_origin.as_ref().is_some_and(|o| o.anchor == super::origin::Anchor::OutlineLowerLeft)
                && fragment.layers.iter().any(|l| l.purpose == LayerPurpose::Outline && fragment.drawings.iter().any(|d| d.layer == l.id));
            let count = rows.omitted_by_copy(&selection.footprints, carries_outline);
            (count != 0).then_some(ClipboardNotice::RelationsNotCarried { count })
        });
        Ok(ClipboardResult { text: fragment.to_text()?, notice })
    }
    /// Remove a selection without producing clipboard text or applying the clipboard byte limit.
    pub(crate) fn delete_board_items(&mut self, params: &Value) -> Result<(), CommandError> {
        let (_, target, selection) = self.board_clipboard_selection(params)?;
        self.publish_board_deletion(target, selection)
    }
    /// Remove a nonempty physical selection atomically, leaving its logical components and
    /// accepted package history available for relocation. Inner command histories stay private.
    fn publish_board_deletion(&mut self, target: BoardTarget, selection: BoardSelection) -> Result<(), CommandError> {
        if selection.is_empty() {
            return Err(invalid("select physical objects to delete"));
        }
        let project = self.open_project()?;
        project.board_view(target).ok_or_else(|| invalid("board unavailable"))?.require_no_teardrops().map_err(CommandError::Unavailable)?;
        if project.board.arcs.iter().filter(|a| selection.arcs.contains(&a.id)).count() != selection.arcs.len() {
            return Err(invalid("select existing arcs to delete"));
        }
        let remaining_arcs: Vec<_> = project.board.arcs.iter().filter(|a| !selection.arcs.contains(&a.id)).cloned().collect();
        let has_other = !selection.footprints.is_empty()
            || !selection.tracks.is_empty()
            || !selection.vias.is_empty()
            || !selection.drawings.is_empty()
            || !selection.zones.is_empty();
        let mut next = if has_other {
            let transaction_project = if project.board.arcs.is_empty() {
                self.snapshot()
            } else {
                let mut scratch = project.clone();
                Arc::make_mut(&mut scratch.board).arcs.clear();
                Some(Arc::new(scratch))
            };
            let mut transaction = Self {
                libraries: self.libraries.clone(),
                project: transaction_project,
                revision: self.revision,
                history_root_revision: self.history_root_revision,
                relation_stage: super::relations::RelationStage::Raw,
                ..Self::default()
            };
            if !selection.footprints.is_empty() {
                transaction.apply(
                    crate::DELETE_FOOTPRINTS,
                    &json!({"board":target.board,"footprints":selection.footprints,"expected_revision":transaction.revision()}),
                )?;
            }
            if !selection.tracks.is_empty() || !selection.vias.is_empty() {
                let mut args = json!({"board":target.board,"expected_revision":transaction.revision()});
                if !selection.tracks.is_empty() {
                    args["tracks"] = json!(selection.tracks);
                }
                if !selection.vias.is_empty() {
                    args["vias"] = json!(selection.vias);
                }
                transaction.apply(crate::DELETE_TRACKS, &args)?;
            }
            for drawing in selection.drawings {
                transaction
                    .apply(crate::DELETE_DRAWING, &json!({"board":target.board,"drawing":drawing,"expected_revision":transaction.revision()}))?;
            }
            if !selection.zones.is_empty() {
                transaction.apply(
                    super::zones::DELETE_ZONES,
                    &json!({"board":target.board,"zones":selection.zones,"expected_revision":transaction.revision()}),
                )?;
            }
            transaction.open_project()?.clone()
        } else {
            project.clone()
        };
        if !remaining_arcs.is_empty() || !next.board.arcs.is_empty() {
            Arc::make_mut(&mut next.board).arcs = remaining_arcs;
        }
        if !project.board.arcs.is_empty() && !project.board.local_nets.is_empty() {
            let local_nets =
                project.board.local_nets.without_deleted_objects(&next.board).map(Arc::new).unwrap_or_else(|| project.board.local_nets.clone());
            if next.board.local_nets != local_nets {
                Arc::make_mut(&mut next.board).local_nets = local_nets;
            }
        }
        super::arc::validate(&next, &next.board.arcs).map_err(invalid)?;
        let next = crate::clipboard::validate_candidate(next)?;
        self.change(next)
    }
    /// Revalidate a complete paste at the captured revision and publish one electrical/history
    /// transaction. No unrelated pending board update can be accepted by duplication.
    pub(crate) fn paste_board(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let fragment = BoardFragment::from_text(params["text"].as_str().unwrap_or_default())?;
        let options = BoardPasteOptions {
            reuse_components: params["reuse_components"].as_bool().unwrap_or(false),
            schematic_targets: params
                .get("schematic_targets")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()
                .map_err(invalid)?
                .unwrap_or_default(),
            layers: params.get("layers").map(|v| serde_json::from_value(v.clone())).transpose().map_err(invalid)?.unwrap_or_default(),
            items: PasteOptions {
                preserve_references: params["references"].as_str() == Some("preserve"),
                net_name_suffix: params["net_name_suffix"].as_str().unwrap_or_default().into(),
                quarter_turns: (params["rotation"].as_u64().unwrap_or(0) / 90) as u8,
                reuse_sheets: false,
            },
        };
        let at = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
        let (next, _) = fragment.placed(project, at, self.next_object_id()?, &options)?;
        let next = crate::clipboard::validate_candidate(next)?;
        self.change(next)
    }
}

#[cfg(test)]
mod tests;
