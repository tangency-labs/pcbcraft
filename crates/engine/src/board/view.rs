//! Immutable, board-addressed presentation and correspondence over the native model.

mod net_counterparts;

pub use net_counterparts::{NetCounterpart, NetCounterparts};

use super::setup::Side;
use crate::{Project, schematic::Point, selection::Selection};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock, Weak},
};
use uuid::Uuid;

#[cfg(test)]
std::thread_local! {
    pub(super) static FOOTPRINT_GEOMETRY_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A board address distinguishes its project and physical board, independently of names,
/// stackup identity and runtime opening. Legacy files have one deterministically addressed board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardTarget {
    pub project: Uuid,
    pub board: Uuid,
}

/// Derive the legacy board identity from a fixed domain and saved project UUID. This compatibility
/// address survives no-op saves without silently migrating files; a future explicit board list
/// must preserve it when migrating. It is not a rule for generating identities of additional boards.
fn legacy_board_id(project: Uuid) -> Uuid {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"pcbcraft:legacy-board:1\0");
    hash.update(project.as_bytes());
    let digest = hash.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    // UUID v8: application-defined identity with the standard variant.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// Resolved board data scoped to an explicitly validated target, independent of the GUI.
#[derive(Clone, Copy)]
pub struct BoardView<'a> {
    project: &'a Project,
    pub target: BoardTarget,
}

/// Physical copper membership resolved by the engine. Unconfigured boards retain their
/// explicit compatibility binding instead of inventing a stackup or layer identities.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CopperLayers {
    Unconfigured { binding: super::definition::CopperBinding },
    Resolved { binding: super::definition::CopperBinding, layers: Vec<Uuid> },
}

impl CopperLayers {
    /// Resolve library copper binding in physical stack order. Mounting-side lands use the
    /// front copper of a top-side placement and the back copper of a bottom-side one;
    /// all-copper lands span the stack.
    pub fn resolve(setup: Option<&super::setup::BoardSetup>, binding: super::definition::CopperBinding, bottom: bool) -> Self {
        use super::{
            definition::CopperBinding,
            setup::{Side, Stratum},
        };
        let Some(setup) = setup else { return Self::Unconfigured { binding } };
        let layers = setup
            .stackup()
            .strata
            .iter()
            .filter_map(|stratum| {
                let Stratum::Copper { layer, .. } = stratum else { return None };
                let side = if bottom { Side::Back } else { Side::Front };
                (binding == CopperBinding::AllCopper || setup.layers().iter().any(|record| record.id == *layer && record.side == Some(side)))
                    .then_some(*layer)
            })
            .collect();
        Self::Resolved { binding, layers }
    }
}

/// A resolved pad in board nanometers. Physical lands carry rotated bounds and contours; legacy markers
/// explicitly retain no shape and cannot be treated as manufactured pad geometry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadView {
    pub number: String,
    pub center: Point,
    /// Land bounding corners in board coordinates; None denotes a legacy center-only marker.
    pub copper: Option<[Point; 4]>,
    /// Authored land width and height before rotation; zero for a legacy marker.
    pub size_nm: (i64, i64),
    /// None denotes a marker with no physical copper. Configured memberships contain layer UUIDs.
    pub copper_layers: Option<CopperLayers>,
    pub shape: super::definition::PadShape,
    pub(crate) analytic: Option<AnalyticLand>,
    pub corner_radius_nm: i64,
    /// Effective overrides, keyed by physical layer and stored sparsely for simple pads.
    pub stack: Option<Box<ResolvedPadStack>>,
    pub(crate) cardinal: bool,
    pub drill_nm: Option<i64>,
    /// Finished plated slot resolved after placement mirroring and rotation.
    pub plated_slot: Option<super::slot::ResolvedPlatedSlot>,
    pub through_hole: bool,
    /// Snapshot-local connectivity label, matching Net Inspector; not a persisted net identity.
    pub net: Option<String>,
    /// Accepted board membership, or whole-project connectivity index on a legacy board.
    pub net_membership: Option<usize>,
}

/// The geometry of one copper land in board coordinates, independent of the hole and terminal.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PadLand {
    pub center: Point,
    pub corners: [Point; 4],
    pub size_nm: (i64, i64),
    pub shape: super::definition::PadShape,
    #[serde(skip)]
    pub(crate) analytic: Option<AnalyticLand>,
    pub corner_radius_nm: i64,
    /// Whether the authored pad turn is individually cardinal before placement.
    #[serde(skip)]
    pub(crate) cardinal: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct AnalyticLand {
    pub(super) regions: std::sync::Arc<pcbcraft_geometry::planar::Regions>,
    layout_mesh: std::sync::Arc<std::sync::OnceLock<Option<pcbcraft_geometry::planar::DisplayMesh>>>,
}

impl PartialEq for AnalyticLand {
    fn eq(&self, other: &Self) -> bool {
        self.regions == other.regions
    }
}

// Every stored profile has been checked for finite coordinates and curve parameters.
impl Eq for AnalyticLand {}

impl AnalyticLand {
    pub(super) fn new(regions: pcbcraft_geometry::planar::Regions) -> Self {
        Self { regions: std::sync::Arc::new(regions), layout_mesh: Default::default() }
    }

    /// Transform the cached profile about its old anchor. Failure to place or transform it invalidates the preview land.
    fn preview_at(&self, from: Point, to: Point, turn: u16, flip: bool) -> Option<Self> {
        let local = self.regions.place_profile([-from.x_nm, -from.y_nm])?;
        let rotation = if flip { 180 - i32::from(turn) } else { -i32::from(turn) };
        let placed = local.transform_profile([to.x_nm, to.y_nm], rotation * 1_000, flip).ok()?;
        Some(Self::new(placed))
    }
}

/// Resolved copper and manufacturing apertures shared by board consumers.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ResolvedPadStack {
    /// An entry without a land explicitly suppresses the shared default on that layer.
    pub copper: Vec<(Uuid, Option<PadLand>)>,
    /// Original copper lands beneath separately authored pad-owned artwork.
    aperture_copper: Vec<(Uuid, PadLand)>,
    /// Index order is front mask, back mask, front paste, back paste.
    apertures: [Option<Option<PadLand>>; 4],
    /// Separate windowed paste openings on the front and back faces. A nonempty face also
    /// stores an explicitly empty single paste aperture so nothing derives one from copper.
    paste_openings: [Vec<PadLand>; 2],
    aperture_error: Option<&'static str>,
}

impl ResolvedPadStack {
    /// Transform disposable geometry for previews and remap copper layers on a flip.
    pub fn transform(&mut self, map: impl Fn(Point) -> Point, layer: impl Fn(Uuid) -> Uuid, turn: u16, flip: bool) {
        let move_land = |land: &mut PadLand| {
            let center = map(land.center);
            land.analytic = land.analytic.as_ref().and_then(|material| material.preview_at(land.center, center, turn, flip));
            land.center = center;
            land.corners = land.corners.map(&map);
            land.shape = land.shape.map_polygon(&map);
        };
        for (id, land) in &mut self.copper {
            *id = layer(*id);
            if let Some(land) = land {
                move_land(land);
            }
        }
        for (id, land) in &mut self.aperture_copper {
            *id = layer(*id);
            move_land(land);
        }
        for land in self.apertures.iter_mut().flatten().flatten().chain(self.paste_openings.iter_mut().flatten()) {
            move_land(land);
        }
        if flip {
            self.apertures.swap(0, 1);
            self.apertures.swap(2, 3);
            self.paste_openings.swap(0, 1);
        }
    }
}

impl PadLand {
    /// Resolve the effective land's physical boundary without including its drill.
    pub fn contour(&self) -> super::geometry::Contour {
        if let Some(AnalyticLand { regions, .. }) = &self.analytic {
            return super::geometry::Contour::from_regions(regions.clone(), self.center);
        }
        if let super::definition::PadShape::Polygon { points, stroke_nm } = &self.shape {
            return super::geometry::Contour::polygon(points.clone(), *stroke_nm);
        }
        super::geometry::Contour::pad(self.center, self.corners, &self.shape, self.corner_radius_nm, self.size_nm)
    }

    /// Placed analytic material, with all openings and curves retained.
    pub fn analytic_material(&self) -> Option<&pcbcraft_geometry::planar::Regions> {
        self.analytic.as_ref().map(|land| land.regions.as_ref())
    }

    /// Lazily tessellate placed analytic copper once for the layout's 500 nm tolerance.
    pub fn analytic_layout_mesh(&self) -> Option<&pcbcraft_geometry::planar::DisplayMesh> {
        let land = self.analytic.as_ref()?;
        land.layout_mesh.get_or_init(|| land.regions.display_mesh(500).ok()).as_ref()
    }

    /// Outward-rounded physical extent for UI culling, zoom and broad-phase picking.
    pub fn bounds_points(&self) -> [Point; 4] {
        let Some([left, top, right, bottom]) = self.analytic_material().and_then(pcbcraft_geometry::planar::Regions::bounds_nm) else {
            return self.corners;
        };
        let [left, top, right, bottom] = [left.floor() as i64, top.floor() as i64, right.ceil() as i64, bottom.ceil() as i64];
        [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x_nm, y_nm)| Point { x_nm, y_nm })
    }

    /// Convex core and rounding radius of this resolved pad land in nanometres.
    pub fn rounded_core(&self) -> (Vec<Point>, f64) {
        let contour = self.contour();
        (contour.vertices().to_vec(), contour.radius)
    }
    /// Test whether a supported board point lies on the outer land.
    pub fn contains_point(&self, point: Point) -> bool {
        crate::wire::valid_point(&point) && self.contour().overlaps_segment(point, point, 0.)
    }
}

impl PadView {
    /// Update disposable projected pad geometry for a footprint pose preview.
    pub fn transform_default_land(&mut self, map: impl Fn(Point) -> Point, turn: u16, flip: bool) {
        let center = map(self.center);
        self.analytic = self.analytic.as_ref().and_then(|material| material.preview_at(self.center, center, turn, flip));
        self.center = center;
        self.copper = self.copper.map(|corners| corners.map(&map));
        self.shape = self.shape.map_polygon(map);
    }

    /// Resolve the copper geometry on one physical layer. An unconfigured board or a
    /// center-only compatibility marker has no layer-addressed land.
    pub fn copper_land_on(&self, layer: Uuid) -> Option<PadLand> {
        let Some(CopperLayers::Resolved { layers, .. }) = &self.copper_layers else { return None };
        if !layers.contains(&layer) {
            return None;
        }
        if let Some((_, land)) = self.copper_overrides().iter().find(|(key, _)| *key == layer) {
            return land.clone();
        }
        self.default_copper_land()
    }

    /// Resolve inherited mask or paste from the pad land before separate copper artwork.
    pub fn aperture_copper_land_on(&self, layer: Uuid) -> Option<PadLand> {
        self.stack
            .as_ref()
            .and_then(|stack| stack.aperture_copper.iter().find(|(id, _)| *id == layer))
            .map(|(_, land)| land.clone())
            .or_else(|| self.copper_land_on(layer))
    }

    /// The existing unqualified land, including on unconfigured boards.
    pub fn default_copper_land(&self) -> Option<PadLand> {
        Some(PadLand {
            center: self.center,
            corners: self.copper?,
            size_nm: self.size_nm,
            shape: self.shape.clone(),
            analytic: self.analytic.clone(),
            corner_radius_nm: self.corner_radius_nm,
            cardinal: self.cardinal,
        })
    }

    /// Distinct copper geometries for extent calculations spanning all layers.
    pub fn copper_lands(&self) -> impl Iterator<Item = PadLand> + use<'_> {
        let inherits = match &self.copper_layers {
            Some(CopperLayers::Resolved { layers, .. }) => layers.len() > self.copper_overrides().len(),
            _ => true,
        };
        self.default_copper_land().filter(|_| inherits).into_iter().chain(self.copper_overrides().iter().filter_map(|(_, land)| land.clone()))
    }

    /// Resolved replacements and explicit omissions, independent of the shared copper land.
    pub fn copper_overrides(&self) -> &[(Uuid, Option<PadLand>)] {
        self.stack.as_ref().map_or(&[], |stack| stack.copper.as_slice())
    }

    /// A technical-layer override is independent of copper. None means use the traditional
    /// copper-derived behavior. A present empty aperture suppresses that default.
    pub fn aperture_override(&self, side: Side, paste: bool) -> Option<Option<PadLand>> {
        let index = usize::from(side == Side::Back) + usize::from(paste) * 2;
        self.stack.as_ref()?.apertures[index].clone()
    }

    /// Separate paste openings on one board face, in board coordinates. Empty unless the pad
    /// authors a windowed pattern for that face; [`Self::aperture_override`] then reports an
    /// explicitly empty single paste opening on the same face.
    pub fn paste_openings(&self, side: Side) -> &[PadLand] {
        self.stack.as_ref().map_or(&[], |stack| &stack.paste_openings[usize::from(side == Side::Back)])
    }

    /// Resolve the plotted opening on this mask face, including authored suppression.
    pub(super) fn solder_mask_opening(&self, side: Side, copper_layer: Option<Uuid>) -> Option<PadLand> {
        self.aperture_override(side, false).unwrap_or_else(|| copper_layer.and_then(|layer| self.aperture_copper_land_on(layer)))
    }

    /// A physical process opening could not be derived from this placement.
    pub fn aperture_error(&self) -> Option<&'static str> {
        self.stack.as_ref()?.aperture_error
    }

    /// Return the physical land contour used by connectivity and clearance checks.
    pub fn copper_contour(&self) -> Option<super::geometry::Contour> {
        self.default_copper_land().map(|land| land.contour())
    }

    /// Test actual copper, including rotated round/oval/rounded corners. Legacy markers
    /// have no physical land and are inspected separately by their displayed center.
    /// Queries outside supported board coordinates return false.
    pub fn contains_point(&self, at: Point) -> bool {
        crate::wire::valid_point(&at) && self.copper_contour().is_some_and(|contour| contour.overlaps_segment(at, at, 0.))
    }
}

/// A technical footprint rectangle resolved independently of copper visibility and layer ownership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphicView {
    pub purpose: super::definition::GraphicPurpose,
    /// The board side whose technical layer holds this graphic: the placement's side.
    pub side: super::setup::Side,
    pub points: Vec<Point>,
    pub stroke_nm: Option<i64>,
    pub closed: bool,
    /// The closed points trace straight-edged authored geometry (a rectangle or closed polyline)
    /// up to nearest-nanometer rotation, rather than a polygonized curve, an open path or text.
    /// Area checks may decide exactly only from such paths and must treat others conservatively.
    pub exact: bool,
    /// This path belongs to the generated reference text rather than fixed footprint artwork.
    pub reference: bool,
}

/// One disposable board presentation cache shared by history and sheet projections. Changing
/// either immutable input replaces its slots, so history cannot retain a cache per revision.
/// A worker holding an older slot can finish independently without publishing into a newer slot.
#[derive(Debug, Default)]
pub(crate) struct GraphicsCache {
    board: Weak<super::Board>,
    components: Weak<BTreeMap<u64, crate::PartInstance>>,
    slots: BTreeMap<u64, Arc<OnceLock<FootprintPaths>>>,
}

impl GraphicsCache {
    /// Capture a per-placement slot under the short cache lock; expensive path generation runs
    /// after releasing that lock. Weak keys keep allocation identity without retaining history.
    fn slot(&mut self, project: &Project, id: u64) -> Arc<OnceLock<FootprintPaths>> {
        if self.board.as_ptr() != Arc::as_ptr(&project.board) || self.components.as_ptr() != Arc::as_ptr(&project.components) {
            self.board = Arc::downgrade(&project.board);
            self.components = Arc::downgrade(&project.components);
            self.slots.clear();
        }
        self.slots.entry(id).or_default().clone()
    }
}

/// A placement path on a user layer, a physical surface or Board Outline.
#[derive(Clone, Debug)]
pub struct UserGraphicView {
    pub layer: Uuid,
    pub copper_owner: Option<super::user_artwork::CopperOwner>,
    pub points: Vec<Point>,
    pub closed: bool,
    pub stroke_nm: i64,
    pub triangles: Vec<[u32; 3]>,
}

/// Cached paths for both manufacturing and documentation graphics.
#[derive(Clone, Debug, Default)]
struct FootprintPaths {
    physical: Vec<GraphicView>,
    user: Vec<UserGraphicView>,
}

/// A placement resolved in one addressed board, including its logical component association.
#[derive(Clone, Debug)]
pub struct FootprintView<'a> {
    pub board: BoardTarget,
    pub id: String,
    /// Schematic component address, or empty for a board-only placement.
    pub component: String,
    pub reference: std::borrow::Cow<'a, str>,
    /// Presentation value; typed primary quantities use SI prefixes.
    pub value: std::borrow::Cow<'a, str>,
    pub definition: std::borrow::Cow<'a, str>,
    pub position: Point,
    /// Counterclockwise whole degrees around the footprint origin, from 0 through 359.
    pub rotation: u16,
    pub pads: Vec<PadView>,
    /// Circular through openings in board coordinates, with no copper or net membership.
    pub non_plated_holes: Vec<super::definition::CircularNpth>,
    pub mechanical_slots: Vec<super::slot::ResolvedPlatedSlot>,
    pub graphics: Vec<GraphicView>,
    pub user_graphics: Vec<UserGraphicView>,
    pub(super) pad_copper_error: Option<String>,
    /// Use generated silk rather than an editor-only label. A definition-owned reference
    /// retains this mode while hidden; definitions without one require explicitly enabled local ink.
    pub physical_reference: bool,
    /// Additional local displacement from the library reference default, before rotation or side mirroring.
    pub reference_offset: Point,
    /// Sparse local print overrides, retained independently of the component's reference.
    pub reference_text: Option<super::reference::Text>,
    /// Effective font, words and print dimensions after resolving defaults and local overrides.
    pub reference_appearance: super::reference::Resolved,
    /// The accepted source was removed from the schematic; physical removal is pending.
    pub pending_removal: bool,
    /// Placed on the bottom side, mirrored and on the back layers.
    pub bottom: bool,
    /// Board-local lock intent. This storage foundation does not yet enforce manipulation protection.
    pub locked: bool,
}

impl FootprintView<'_> {
    /// Retain a resolved display snapshot without borrowing its source project.
    pub fn into_owned(self) -> FootprintView<'static> {
        FootprintView {
            reference: self.reference.into_owned().into(),
            value: self.value.into_owned().into(),
            definition: self.definition.into_owned().into(),
            ..self
        }
    }
}

impl Project {
    /// Enumerate available boards in document order. The legacy representation has one board;
    /// callers should retain its target rather than infer identity from list position or name.
    pub fn boards(&self) -> impl Iterator<Item = BoardView<'_>> {
        self.board_target().map(|target| BoardView { project: self, target }).into_iter()
    }

    /// Resolve the sole registered board, retaining legacy compatibility identity on old files.
    /// Schematic-only projects return no target and never synthesize a physical owner.
    pub fn board_target(&self) -> Option<BoardTarget> {
        let board = match &self.board.ownership {
            super::identity::Ownership::Legacy => legacy_board_id(self.id),
            super::identity::Ownership::Explicit(Some(registration)) => registration.id,
            super::identity::Ownership::Explicit(None) => return None,
        };
        Some(BoardTarget { project: self.id, board })
    }

    /// Resolve exactly this board in this project; unknown or foreign targets never fall back.
    pub fn board_view(&self, target: BoardTarget) -> Option<BoardView<'_>> {
        self.boards().find(|board| board.target == target)
    }

    /// Validate an explicit board ID, retaining the legacy single-board default on omission.
    pub fn resolve_board(&self, id: Option<&str>) -> Result<BoardTarget, crate::CommandError> {
        let default = self.board_target().ok_or_else(|| crate::CommandError::Unavailable("no physical board exists; create a board first".into()))?;
        match id {
            None => Ok(default),
            Some(id) if id == default.board.to_string() => Ok(default),
            Some(_) => Err(crate::CommandError::NotFound("unknown board ID".to_owned())),
        }
    }
}

impl<'a> BoardView<'a> {
    /// Existing placements without accepted history need explicit adoption before
    /// reviewed updates. Fresh empty boards and already initialized boards do not.
    pub fn needs_update_initialization(self) -> bool {
        self.project.board.baseline.is_none() && !self.project.board.footprints().is_empty()
    }

    /// Access the resolved owner for board-local projections within the engine.
    pub(crate) fn project(self) -> &'a Project {
        self.project
    }
    /// Display name of the addressed board; identity never depends on this label.
    pub fn name(self) -> &'a str {
        match &self.project.board.ownership {
            super::identity::Ownership::Explicit(Some(registration)) => &registration.name,
            _ => "Board",
        }
    }

    /// The addressed physical board's setup, including local layers and material definitions.
    pub fn setup(self) -> Option<&'a super::setup::BoardSetup> {
        self.project.board.setup.as_ref()
    }

    /// Clone an existing setup or build a disposable initial draft with the requested copper
    /// count and retained technical-layer IDs, including the virtual Board Outline's. New IDs may
    /// fail to allocate; no document changes.
    pub fn setup_draft(self, copper_layers: u64) -> Result<super::setup::BoardSetup, crate::CommandError> {
        match self.setup() {
            Some(setup) => Ok(setup.clone()),
            None => super::setup::BoardSetup::initial(self, copper_layers),
        }
    }

    /// The addressed board's authored physical boundary; absent boards have no inferred edge.
    pub fn outline(self) -> Option<super::outline::Outline> {
        self.project.board.outline
    }

    /// Effective physical silkscreen dimensions; an untouched legacy board uses explicit defaults.
    pub fn silkscreen(self) -> super::silkscreen::Settings {
        self.project.board.silkscreen.unwrap_or_default()
    }

    /// Enumerate authored placement IDs in board order without resolving pads, net names or
    /// technical graphics. Pending-removal placements retain their IDs until an authored edit.
    pub fn footprint_ids(self) -> impl ExactSizeIterator<Item = String> + 'a {
        self.project.board.footprints().iter().map(|footprint| format!("footprint-{}", footprint.id))
    }

    /// Read the stored lock of a canonical placement without resolving geometry or net membership.
    /// Unknown IDs and noncanonical aliases return `None`.
    pub fn footprint_locked(self, id: &str) -> Option<bool> {
        self.placement(id).map(|footprint| footprint.locked)
    }

    /// Resolve one canonical placement ID, generating geometry only for that placement.
    /// Unknown IDs, other object kinds and noncanonical numeric aliases return `None`.
    pub fn footprint(self, id: &str) -> Option<FootprintView<'a>> {
        self.resolve_footprints(self.placement(id).into_iter()).next()
    }

    /// Borrow one placement for bounded DRC inspection without resolving accepted nets or
    /// clipped display silkscreen.
    pub fn inspection_footprint(self, id: &str) -> Option<InspectionFootprint<'a>> {
        let footprint = self.placement(id)?;
        let definition = self.project.board.definition_for(footprint);
        Some(InspectionFootprint { project: self.project, footprint, definition })
    }

    /// Return the exact definition pinned by a canonical placement, independently of its schematic assignment.
    pub fn footprint_definition(self, id: &str) -> Option<&'a super::definition::FootprintDefinition> {
        self.project.board.definition_for(self.placement(id)?)
    }

    /// Resolved UTF-8 bytes of artwork text and visible positioned fields on installed layers.
    /// Unknown and unresolved placements contribute zero. This does not project any paths.
    pub fn footprint_artwork_text_bytes(self, id: &str) -> usize {
        let Some(footprint) = self.placement(id) else { return 0 };
        let Some(definition) = self.project.board.definition_for(footprint) else { return 0 };
        if definition.layer_artwork.is_empty() && definition.fields.is_empty() {
            return 0;
        }
        let Some(reference) = footprint.reference_on(self.project) else { return 0 };
        let value = footprint.display_value(self.project);
        let resolve = user_artwork_layers(self.project, footprint, definition);
        super::user_artwork::text_bytes(&definition.layer_artwork, &definition.fields, (reference, &value), |layer| resolve(layer).is_some())
    }

    /// Resolve canonical selected IDs in their set order, omitting unknown or unresolved IDs.
    /// The selection shares one accepted-net index instead of rebuilding it per placement.
    pub fn footprints_for_ids<'s>(self, ids: &'s BTreeSet<String>) -> impl Iterator<Item = FootprintView<'a>> + 's
    where
        'a: 's,
    {
        self.resolve_footprints(ids.iter().filter_map(move |id| self.placement(id)))
    }

    /// Resolve placements lazily without assuming starter-definition geometry. Each view
    /// includes the placement's stored `locked` flag, not an edit-permission decision.
    /// Accepted terminal membership is indexed once per traversal from this snapshot.
    pub fn footprints(self) -> impl Iterator<Item = FootprintView<'a>> {
        self.footprints_range(0, usize::MAX)
    }

    /// Resolve a bounded placement range without constructing skipped footprint graphics.
    /// A resumable checker retains its stable range under one immutable snapshot.
    pub(super) fn footprints_range(self, start: usize, count: usize) -> impl Iterator<Item = FootprintView<'a>> {
        self.resolve_footprints(self.project.board.footprints().iter().skip(start).take(count))
    }

    /// Resolve only placements with a physical pad whose default or layer-specific copper bounds meet `reach`
    /// (`[min_x, min_y, max_x, max_y]` in nm), so a local contact test projects nearby
    /// footprints alone and builds no accepted-net index when none is near.
    /// Include pad-owned artwork in the conservative footprint reach test.
    pub(super) fn footprints_meeting(self, reach: [f64; 4]) -> impl Iterator<Item = FootprintView<'a>> {
        let bounds_meet = move |bounds: [f64; 4]| bounds[0] <= reach[2] && bounds[2] >= reach[0] && bounds[1] <= reach[3] && bounds[3] >= reach[1];
        let meets = move |footprint: &&'a super::Footprint| {
            let definition = self.project.board.definition_for(footprint);
            use super::user_artwork::{Artwork, CopperOwner, LayerRef, copper_outline};
            if definition.is_some_and(|definition| {
                definition.layer_artwork.iter().any(|artwork| {
                    let Artwork::Shape { layer: LayerRef::Copper { owner: CopperOwner::Pad { .. }, .. }, shape } = artwork else { return false };
                    copper_outline(shape).is_some_and(|points| {
                        let points: std::sync::Arc<[_]> = points.into_iter().map(|p| footprint.point(p)).collect();
                        bounds_meet(super::geometry::Contour::polygon(points, 0).bounds())
                    })
                })
            }) {
                return true;
            }
            footprint.projected_pads(definition).any(|(_, _, physical)| {
                physical.is_some_and(|pad| {
                    let default = pad.land().place_on(pad.center, footprint);
                    if bounds_meet(default.contour().bounds()) {
                        return true;
                    }
                    if pad.pad_stack.is_none() && pad.opposite_copper.is_none() {
                        return false;
                    }
                    let layers = CopperLayers::resolve(self.setup(), pad.copper, footprint.bottom);
                    resolve_pad_stack(footprint, pad, &layers)
                        .is_some_and(|stack| stack.copper.into_iter().filter_map(|(_, land)| land).any(|land| bounds_meet(land.contour().bounds())))
                })
            })
        };
        self.resolve_footprints(self.project.board.footprints().iter().filter(meets))
    }

    /// Find a canonical placement without resolving geometry or accepted-net membership.
    pub(super) fn placement(self, id: &str) -> Option<&'a super::Footprint> {
        let ordinal = crate::schematic::wiring::parse_id(id, "footprint-")?;
        if id != format!("footprint-{ordinal}") {
            return None;
        }
        self.project.board.placement(ordinal)
    }

    /// Resolve only supplied placements against one immutable accepted-net index. Empty or
    /// entirely unknown selections do no index work; missing logical/history records are omitted.
    /// Share one accepted terminal index across all projected placements.
    fn resolve_footprints<'s>(self, placements: impl Iterator<Item = &'a super::Footprint> + 's) -> impl Iterator<Item = FootprintView<'a>> + 's
    where
        'a: 's,
    {
        let mut placements = placements.peekable();
        let accepted = placements.peek().and(self.project.board.baseline.as_ref()).map(|baseline| (baseline, baseline.terminal_net_index()));
        placements.filter_map(move |footprint| {
            #[cfg(test)]
            super::PLACEMENT_GEOMETRY_VISITS.set(super::PLACEMENT_GEOMETRY_VISITS.get() + 1);
            let reference = footprint.reference_on(self.project)?;
            let definition = self.project.board.definition_for(footprint);
            let value = footprint.display_value(self.project);
            let pins = footprint.terminals_by_pad();
            let jumpers =
                definition.filter(|definition| !definition.jumper_groups.is_empty() && self.has_accepted_connectivity()).and_then(|definition| {
                    let (_, index) = accepted.as_ref()?;
                    Some(super::pad_groups::jumper_sets(&definition.jumper_groups, |pad| index.get(&(footprint.component, *pins.get(pad)?)).copied()))
                });
            let live = footprint.schematic_owner().filter(|_| accepted.is_none()).map(|owner| self.project.first_component_terminals(owner));
            #[cfg(test)]
            FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|count| count.set(count.get() + 1));
            let paths = graphics(self.project, footprint, reference, &value);
            let mut placed = FootprintView {
                board: self.target,
                id: format!("footprint-{}", footprint.id),
                component: footprint.schematic_owner().map(|owner| format!("component-{owner}")).unwrap_or_default(),
                reference: reference.into(),
                value,
                definition: footprint.definition.as_str().into(),
                position: Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm },
                rotation: footprint.rotation,
                pads: footprint
                    .projected_pads(definition)
                    .map(|(pad, center, physical)| {
                        let copper = physical.map(|p| rectangle_points(footprint, p.center, p.width_nm, p.height_nm, p.rotation));
                        let analytic = physical.and_then(|p| p.land().analytic_at(center, footprint.rotation, footprint.bottom));
                        let copper_layers = physical.map(|pad| CopperLayers::resolve(self.setup(), pad.copper, footprint.bottom));
                        let stack = physical
                            .and_then(|physical| {
                                let membership = copper_layers.as_ref()?;
                                let stack = resolve_pad_stack(footprint, physical, membership);
                                let definition = definition?;
                                let authored = if footprint.pad_overrides.contains_key(&physical.number) {
                                    definition
                                        .pads
                                        .iter()
                                        .find(|candidate| candidate.number == physical.number)
                                        .and_then(|candidate| candidate.process)
                                } else {
                                    physical.process
                                };
                                let process = authored.unwrap_or_default().inherit(definition.process.unwrap_or_default());
                                with_derived_apertures(stack, footprint, physical, membership, process)
                            })
                            .map(Box::new);
                        let graph = || self.project.borrowed_electrical_connectivity();
                        let net_membership = pins
                            .get(pad.as_str())
                            .and_then(|&pin| {
                                if let Some((_, index)) = &accepted {
                                    index.get(&(footprint.component, pin)).copied()
                                } else {
                                    graph().net_index_for(*live.as_ref()?.get(pin)?)
                                }
                            })
                            .or_else(|| jumpers.as_ref()?.iter().find(|set| set.pads.contains(pad.as_str())).map(|set| set.net));
                        let net = net_membership.and_then(|index| {
                            if let Some((baseline, _)) = &accepted { baseline.net_name(index) } else { Some(graph().net_name(index)) }
                        });
                        let local = self.project.board.local_nets.pad(super::Pad { board: None, footprint: footprint.id, number: pad });
                        let (net_membership, net) = local.map_or((net_membership, net), |(member, name)| (Some(member), Some(name.to_owned())));
                        PadView {
                            number: pad.as_str().to_owned(),
                            center,
                            copper,
                            size_nm: physical.map_or((0, 0), |p| (p.width_nm, p.height_nm)),
                            copper_layers,
                            stack,
                            cardinal: physical.is_some_and(|pad| pad.rotation.is_multiple_of(90)),
                            shape: physical.map_or(super::definition::PadShape::Rectangle, |p| {
                                if p.shape.is_polygon() { p.land().place(p.center, &|point| footprint.point(point)).shape } else { p.shape.clone() }
                            }),
                            analytic,
                            corner_radius_nm: physical.map_or(0, |p| p.corner_radius_nm),
                            drill_nm: physical.and_then(|p| p.drill_nm),
                            plated_slot: physical
                                .and_then(|p| p.plated_slot)
                                .and_then(|slot| slot.resolve(center, footprint.rotation, footprint.bottom)),
                            through_hole: physical.is_some_and(|p| p.copper == super::definition::CopperBinding::AllCopper),
                            net,
                            net_membership,
                        }
                    })
                    .collect(),
                non_plated_holes: self.project.board.definition_for(footprint).into_iter().flat_map(|d| footprint.non_plated_holes(d)).collect(),
                mechanical_slots: definition.into_iter().flat_map(|d| footprint.mechanical_slots(d)).map(|(_, slot)| slot).collect(),
                graphics: paths.physical,
                user_graphics: paths.user,
                physical_reference: definition
                    .is_some_and(|d| d.reference.is_some() || footprint.reference_text.as_ref().is_some_and(|text| text.visible == Some(true))),
                reference_offset: footprint.reference_offset.unwrap_or(super::DEFAULT_REFERENCE_OFFSET),
                reference_text: footprint.reference_text.clone(),
                reference_appearance: super::reference::Resolved::new(definition, reference, self.silkscreen(), footprint.reference_text.as_ref()),
                pending_removal: footprint.pending_removal(self.project),
                bottom: footprint.bottom,
                locked: footprint.locked,
                pad_copper_error: None,
            };
            placed.pad_copper_error = attach_pad_copper(&mut placed).err();
            Some(placed)
        })
    }

    /// Inspect the same names used by physical pads and copper, with aliases and typed
    /// membership kept separate from presentation. Accepted history never follows pending edits.
    pub fn inspect_netlist(self) -> serde_json::Value {
        if let Some(baseline) = &self.project.board.baseline {
            serde_json::json!({"basis":"accepted", "source":baseline.source, "names_pending":self.net_names_pending(),
                "nets":baseline.nets.iter().enumerate().map(|(index,net)|serde_json::json!({
                    "name":baseline.net_name(index),"names":net.names,"terminals":net.terminals
                })).collect::<Vec<_>>()})
        } else {
            let mut netlist = self.project.electrical_connectivity().inspect();
            netlist["basis"] = serde_json::json!("schematic");
            netlist["names_pending"] = serde_json::json!(false);
            netlist
        }
    }

    /// Whether current schematic membership or its readable names differ from accepted nets.
    /// This read never accepts an update. Missing sources and split/merged groups stay pending.
    pub fn net_names_pending(self) -> bool {
        let Some(baseline) = &self.project.board.baseline else { return false };
        let graph = self.project.borrowed_electrical_connectivity();
        let current = net_counterparts::projected_terminals(self.project, graph);
        let mut accepted_groups = std::collections::BTreeSet::new();
        for (index, net) in baseline.nets.iter().enumerate() {
            let expected: std::collections::BTreeSet<_> = net.terminals.iter().cloned().collect();
            let Some(first) = net.terminals.first() else { return true };
            let source = self.project.component_terminal(first.component, &first.terminal).and_then(|pin| graph.net_index_for(pin));
            if let Some(source) = source {
                if current[source] != expected || baseline.net_name(index).as_deref() != Some(graph.net_name(source).as_str()) {
                    return true;
                }
                accepted_groups.insert(source);
            } else if net.terminals.len() == 1 {
                let Some(_component) =
                    self.project.components.get(&first.component).filter(|_| self.project.component_is_board_eligible(first.component))
                else {
                    return true;
                };
                if !net.names.is_empty() || baseline.net_name(index).as_deref() != Some("Unconnected") {
                    return true;
                }
            } else {
                return true;
            }
        }
        current.iter().enumerate().any(|(index, terminals)| {
            !accepted_groups.contains(&index) && (terminals.len() >= 2 || !terminals.is_empty() && !graph.net_names(index).is_empty())
        })
    }

    /// Project a disposable reference move through the same silk clipping and transform as export.
    /// The view must belong to this board. Editor-only legacy labels have no physical paths.
    pub fn reference_preview(self, view: &FootprintView<'_>, offset: Point) -> Vec<GraphicView> {
        let Some(id) = crate::schematic::wiring::parse_id(&view.id, "footprint-").filter(|_| view.board == self.target) else { return Vec::new() };
        let placements = self.project.board.footprints();
        let Ok(index) = placements.binary_search_by_key(&id, |footprint| footprint.id) else { return Vec::new() };
        let mut placement = placements[index].clone();
        placement.reference_text = view.reference_text.clone();
        reference_graphics(self.project, &placement, &view.reference, offset)
    }

    /// Project schematic component selection into this board's placement IDs. Wires and missing
    /// assignments produce no match; reference text and matching object ordinals are not links.
    pub fn footprints_for_selection(self, selection: &Selection) -> BTreeSet<String> {
        let components: BTreeSet<_> =
            self.project.all_symbols().filter(|symbol| selection.symbols.contains(&symbol.id())).map(|symbol| symbol.component).collect();
        self.footprints_for_parts(&components)
    }

    /// Project part instance ordinals to actual placements, including placements pending removal.
    /// Proposed or accepted-but-unplaced packages have no physical address to highlight.
    pub fn footprints_for_parts(self, components: &BTreeSet<u64>) -> BTreeSet<String> {
        let board = &self.project.board;
        components
            .iter()
            .filter_map(|part| board.by_component.get(part).and_then(|&index| board.footprints().get(index)))
            .map(|footprint| format!("footprint-{}", footprint.id))
            .collect()
    }

    /// Resolve just the owner of a reported placement, without building graphics or net indexes.
    pub fn footprint_part(self, id: &str) -> Option<u64> {
        self.placement(id)?.schematic_owner()
    }

    /// Look up a placement anchor, without building geometry or accepted-net indexes.
    pub fn footprint_anchor(self, id: &str) -> Option<Point> {
        let footprint = self.placement(id)?;
        Some(Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm })
    }

    /// Resolve selected placements through their shared components and the part/unit index.
    /// Unrelated board placements and schematic symbols are not visited. The result is a
    /// highlight suggestion, not authorization to edit those schematic units.
    pub fn selection_for_footprints(self, footprints: &BTreeSet<String>) -> Selection {
        let placements = self.project.board.footprints();
        let components: BTreeSet<_> = footprints
            .iter()
            .filter_map(|id| crate::schematic::wiring::parse_id(id, "footprint-"))
            .filter_map(|id| placements.binary_search_by_key(&id, |footprint| footprint.id).ok())
            .filter_map(|index| placements[index].schematic_owner())
            .collect();
        let symbols = components
            .into_iter()
            .flat_map(|component| {
                self.project
                    .units
                    .range((component, String::new())..)
                    .take_while(move |((owner, _), _)| *owner == component)
                    .map(|(_, &id)| crate::schematic::symbol_id(id))
            })
            .collect();
        Selection { symbols, ..Selection::default() }
    }

    /// Resume a sheet-ordered scan without revisiting previously inspected symbols.
    pub fn next_sheet_symbol(self, cursor: &mut (usize, usize)) -> Option<(crate::SheetTarget, u64, &'a crate::SymbolPlacement)> {
        loop {
            let sheet = self.project.sheets.get(cursor.0)?;
            if let Some(symbol) = sheet.symbols.get(cursor.1) {
                cursor.1 += 1;
                return Some((crate::SheetTarget { project: self.project.id(), sheet: sheet.sheet_id }, symbol.component, symbol));
            }
            *cursor = (cursor.0 + 1, 0);
        }
    }

    /// Iterate placed units with their sheet in project order, without projecting or cloning
    /// a new project for each sheet. Native editing caps the total at 4,096 symbols; the
    /// document decoder caps each sheet at 4,096 and admits at most 64 sheets.
    pub fn sheet_symbols(self) -> impl Iterator<Item = (crate::SheetTarget, u64, &'a crate::SymbolPlacement)> + 'a {
        self.project.sheets.iter().flat_map(move |sheet| {
            let target = crate::SheetTarget { project: self.project.id(), sheet: sheet.sheet_id };
            sheet.symbols.iter().map(move |unit| (target, unit.component, unit))
        })
    }
}

/// Incremental state carried across bounded whole-footprint extent steps so the unclipped
/// reference step needs no second pass over pads or silkscreen.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExtentTracker {
    top_pad: Option<i64>,
    top_line: Option<i64>,
}

/// Bounded, indexed access to one placement's physical pads and whole-footprint framing extents
/// without resolving accepted nets or clipped display silkscreen.
pub struct InspectionFootprint<'a> {
    project: &'a Project,
    footprint: &'a super::Footprint,
    definition: Option<&'a super::definition::FootprintDefinition>,
}

impl<'a> InspectionFootprint<'a> {
    fn effective_pad(&self, index: usize) -> Option<&'a super::definition::RectPad> {
        let pad = self.definition?.pads.get(index)?;
        Some(self.footprint.pad_overrides.get(&pad.number).unwrap_or(pad))
    }

    /// Number of pinned physical lands; legacy center-only markers have no physical lands.
    pub fn pad_count(&self) -> usize {
        self.definition.map_or(0, |definition| definition.pads.len())
    }

    /// Read a stable pad token by definition ordinal before projecting its copper.
    pub fn pad_number(&self, index: usize) -> Option<&str> {
        Some(self.definition?.pads.get(index)?.number.as_str())
    }

    /// Resolve the copper land corner quads that the board view draws for one pad across its
    /// applicable copper layers, including `pad_stack` overrides and `opposite_copper` lands.
    /// Simple pads without overrides or analytic shapes skip stack resolution.
    pub fn pad_land_corners(&self, index: usize) -> Vec<[Point; 4]> {
        let Some(pad) = self.effective_pad(index) else { return Vec::new() };
        let default_corners = || {
            if pad.shape.uses_analytic_material() {
                pad.land().place_on(pad.center, self.footprint).bounds_points()
            } else {
                rectangle_points(self.footprint, pad.center, pad.width_nm, pad.height_nm, pad.rotation)
            }
        };
        if pad.pad_stack.is_none() && pad.opposite_copper.is_none() {
            return vec![default_corners()];
        }
        let copper_layers = CopperLayers::resolve(self.project.board.setup.as_ref(), pad.copper, self.footprint.bottom);
        let stack = resolve_pad_stack(self.footprint, pad, &copper_layers);
        let inherits = match &copper_layers {
            CopperLayers::Resolved { layers, .. } => {
                let overridden = stack.as_ref().map_or(&[][..], |s| s.copper.as_slice());
                layers.iter().any(|id| !overridden.iter().any(|(key, _)| key == id))
            }
            _ => true,
        };
        let mut lands = Vec::new();
        if inherits {
            lands.push(default_corners());
        }
        if let Some(stack) = stack {
            for (_, land) in stack.copper {
                if let Some(land) = land {
                    let corners = land.bounds_points();
                    if !lands.contains(&corners) {
                        lands.push(corners);
                    }
                }
            }
        }
        lands
    }

    /// Number of pinned layer-artwork items for bounded pad-owned copper checks.
    pub fn layer_artwork_count(&self) -> usize {
        self.definition.map_or(0, |definition| definition.layer_artwork.len())
    }

    /// Return the owning pad number and board-space bounds quad when `index` addresses installed
    /// pad-owned copper artwork.
    pub fn pad_copper_artwork(&self, index: usize) -> Option<(&str, [Point; 4])> {
        let definition = self.definition?;
        let super::user_artwork::Artwork::Shape {
            layer: layer @ super::user_artwork::LayerRef::Copper { owner: super::user_artwork::CopperOwner::Pad { number }, .. },
            shape,
        } = definition.layer_artwork.get(index)?
        else {
            return None;
        };
        resolve_user_artwork_layer(self.project, self.footprint, definition, layer)?;
        let corners = match &shape.geometry {
            crate::library_graphics::Geometry::Rectangle { min, max } => [
                self.footprint.point(*min),
                self.footprint.point(Point { x_nm: max.x_nm, y_nm: min.y_nm }),
                self.footprint.point(*max),
                self.footprint.point(Point { x_nm: min.x_nm, y_nm: max.y_nm }),
            ],
            _ => {
                let [min, max] = artwork_bounds(self.footprint, shape, (shape.stroke_nm + 1) / 2)?;
                [min, Point { x_nm: max.x_nm, y_nm: min.y_nm }, max, Point { x_nm: min.x_nm, y_nm: max.y_nm }]
            }
        };
        Some((number.as_str(), corners))
    }

    /// Return the owning pad number and bounds quad when a whole-footprint extent step
    /// addresses installed pad-owned copper artwork.
    pub fn extent_pad_copper_artwork(&self, extent_index: usize) -> Option<(&str, [Point; 4])> {
        let definition = self.definition?;
        let start = definition.pads.len()
            + definition.non_plated_holes.len()
            + definition.mechanical_slots.len()
            + definition.graphics.len()
            + definition.artwork.len();
        self.pad_copper_artwork(extent_index.checked_sub(start)?)
    }

    /// Total number of bounded framing items for whole-placement extent collection.
    pub fn extent_item_count(&self) -> usize {
        if let Some(definition) = self.definition {
            definition.pads.len()
                + definition.non_plated_holes.len()
                + definition.mechanical_slots.len()
                + definition.graphics.len()
                + definition.artwork.len()
                + definition.layer_artwork.len()
                + definition.fields.len()
                + definition.silkscreen.len()
                + definition.outline_cutouts.len()
                + definition.outline_segments.len()
                + 1
        } else if self.footprint.library.is_none() {
            2
        } else {
            0
        }
    }

    /// Project one framing item's board-space `[min, max]` extent without silkscreen clipping.
    /// Steps 0..`pad_count()` correspond to physical pads in definition order.
    pub fn extent_item(&self, index: usize, tracker: &mut ExtentTracker) -> Option<[Point; 2]> {
        let Some(definition) = self.definition else {
            if self.footprint.library.is_none() {
                let x_nm = match index {
                    0 => -super::HALF_PAD_PITCH_NM,
                    1 => super::HALF_PAD_PITCH_NM,
                    _ => return None,
                };
                let center = self.footprint.point(Point { x_nm, y_nm: 0 });
                return Some([center, center]);
            }
            return None;
        };
        if let Some(pad) = self.effective_pad(index) {
            if let Some(land) = pad.mounting_land()
                && let Some(center) = land.center(pad.center)
            {
                let top = center.y_nm - land.geometry.width_nm.max(land.geometry.height_nm) / 2;
                tracker.top_pad = Some(tracker.top_pad.map_or(top, |prev| prev.min(top)));
            }
            let mut bounds = point_bounds(self.pad_land_corners(index).into_iter().flatten(), 0);
            if let Some(drill_nm) = pad.drill_nm {
                bounds = merge_bounds(bounds, point_bounds([self.footprint.point(pad.center)], (drill_nm + 1) / 2));
            }
            if let Some(slot) = pad.plated_slot {
                let at = self.footprint.point(pad.center);
                bounds = merge_bounds(bounds, slot.resolve(at, self.footprint.rotation, self.footprint.bottom).map(|slot| slot.extents()));
            }
            return bounds;
        }
        let index = index - definition.pads.len();
        if let Some(hole) = definition.non_plated_holes.get(index) {
            return point_bounds([self.footprint.point(hole.center)], (hole.diameter_nm + 1) / 2);
        }
        let index = index - definition.non_plated_holes.len();
        if let Some(slot) = definition.mechanical_slots.get(index) {
            let at = self.footprint.point(slot.center);
            return slot.resolve(at, self.footprint.rotation, self.footprint.bottom).map(|slot| slot.extents());
        }
        let index = index - definition.mechanical_slots.len();
        if let Some(graphic) = definition.graphics.get(index) {
            let corners = rectangle_points(self.footprint, graphic.center, graphic.width_nm, graphic.height_nm, graphic.rotation);
            return point_bounds(corners, 0);
        }
        let index = index - definition.graphics.len();
        if let Some(artwork) = definition.artwork.get(index) {
            let half = (artwork.graphic.stroke_nm + 1) / 2;
            return artwork_bounds(self.footprint, &artwork.graphic, half);
        }
        let index = index - definition.artwork.len();
        if let Some(item) = definition.layer_artwork.get(index) {
            resolve_user_artwork_layer(self.project, self.footprint, definition, item.layer())?;
            return match item {
                super::user_artwork::Artwork::Shape { shape, .. } => artwork_bounds(self.footprint, shape, (shape.stroke_nm + 1) / 2),
                super::user_artwork::Artwork::Text { text, .. } => self.user_text_bounds(definition, text),
                super::user_artwork::Artwork::Dimension(note) => {
                    let mut bounds = None;
                    for path in note.paths().ok()? {
                        let half = (path.stroke_nm + 1) / 2;
                        bounds = merge_bounds(bounds, point_bounds(path.points.into_iter().map(|point| self.footprint.point(point)), half));
                    }
                    bounds
                }
            };
        }
        let index = index - definition.layer_artwork.len();
        if let Some(field) = definition.fields.get(index) {
            if !field.visible {
                return None;
            }
            let (layer, text) = field.text()?;
            resolve_user_artwork_layer(self.project, self.footprint, definition, layer)?;
            return self.user_text_bounds(definition, &text);
        }
        let index = index - definition.fields.len();
        if let Some(path) = definition.silkscreen.get(index) {
            let style = self.project.board.silkscreen.unwrap_or_default();
            for point in &path.points {
                let top = point.y_nm - style.stroke_width_nm / 2;
                tracker.top_line = Some(tracker.top_line.map_or(top, |prev| prev.min(top)));
            }
            return point_bounds(path.points.iter().map(|&point| self.footprint.point(point)), (style.stroke_width_nm + 1) / 2);
        }
        let index = index - definition.silkscreen.len();
        if let Some(points) = definition.outline_cutouts.get(index) {
            return point_bounds(points.iter().map(|&point| self.footprint.point(point)), 0);
        }
        let index = index - definition.outline_cutouts.len();
        if let Some(points) = definition.outline_segments.get(index) {
            return point_bounds(points.iter().map(|&point| self.footprint.point(point)), 0);
        }
        let index = index - definition.outline_segments.len();
        if index == 0 {
            return self.unclipped_reference_bounds(definition, *tracker);
        }
        None
    }

    /// Bound one placed user-artwork or positioned-field text item using the ordinary text path
    /// resolver, without invoking silkscreen clipping.
    fn user_text_bounds(&self, definition: &super::definition::FootprintDefinition, text: &super::user_artwork::Text) -> Option<[Point; 2]> {
        let reference = self.footprint.reference_on(self.project);
        let value = self.footprint.display_value(self.project);
        let component = reference.map(|reference| (reference, value.as_ref()));
        let half = (text.style.stroke_nm + 1) / 2;
        point_bounds(text.paths(component, &definition.fields).flat_map(|path| path.points).map(|point| self.footprint.point(point)), half)
    }

    /// Compute the unclipped generated reference extent using the tracked pad/silk top, avoiding
    /// O(segments * pads) silkscreen clipping while enclosing all visible reference strokes.
    fn unclipped_reference_bounds(&self, definition: &super::definition::FootprintDefinition, tracker: ExtentTracker) -> Option<[Point; 2]> {
        let reference = self.footprint.reference_on(self.project)?;
        let style = self.project.board.silkscreen.unwrap_or_default();
        let offset = self.footprint.reference_offset.unwrap_or(super::DEFAULT_REFERENCE_OFFSET);
        let appearance = super::reference::Resolved::new(Some(definition), reference, style, self.footprint.reference_text.as_ref());
        if !appearance.visible || !super::valid_reference_offset(offset) {
            return None;
        }
        let default = definition.reference_offset.unwrap_or(super::DEFAULT_REFERENCE_OFFSET);
        if !super::valid_reference_offset(default) {
            return None;
        }
        let ref_style =
            super::silkscreen::Settings { text_height_nm: appearance.size.height_nm, stroke_width_nm: appearance.size.stroke_width_nm, ..style };
        let lettering = if appearance.font == "pcbcraft-technical-1" { super::silkscreen::lettering } else { super::silkscreen::legacy_lettering };
        let paths = lettering(&appearance.text, 0, ref_style);
        let bottom = paths.iter().flatten().map(|p| p.y_nm).max().unwrap_or(0) + (ref_style.stroke_width_nm + 1) / 2;
        let align = match appearance.align {
            crate::schematic::TextAlign::Start => paths.iter().flatten().map(|p| p.x_nm).min().unwrap_or(0) - ref_style.stroke_width_nm / 2,
            crate::schematic::TextAlign::Middle => 0,
            crate::schematic::TextAlign::End => paths.iter().flatten().map(|p| p.x_nm).max().unwrap_or(0) + (ref_style.stroke_width_nm + 1) / 2,
        };
        let top_pad = tracker.top_pad.unwrap_or(0);
        let top_line = tracker.top_line.unwrap_or(top_pad);
        let y = top_pad.min(top_line) - ref_style.pad_clearance_nm;
        let half = (appearance.size.stroke_width_nm + 1) / 2;
        point_bounds(
            paths.into_iter().flatten().map(|point| {
                let (x, local_y) = super::rotate(point.x_nm - align, point.y_nm - bottom, appearance.rotation);
                self.footprint.point(Point { x_nm: x + default.x_nm + offset.x_nm, y_nm: local_y + default.y_nm + y + offset.y_nm })
            }),
            half,
        )
    }
}

/// Merge two optional axis-aligned bounding boxes.
fn merge_bounds(a: Option<[Point; 2]>, b: Option<[Point; 2]>) -> Option<[Point; 2]> {
    match (a, b) {
        (Some([amin, amax]), Some([bmin, bmax])) => Some([
            Point { x_nm: amin.x_nm.min(bmin.x_nm), y_nm: amin.y_nm.min(bmin.y_nm) },
            Point { x_nm: amax.x_nm.max(bmax.x_nm), y_nm: amax.y_nm.max(bmax.y_nm) },
        ]),
        (Some(bounds), None) | (None, Some(bounds)) => Some(bounds),
        (None, None) => None,
    }
}

/// Resolve one footprint-local layer reference against the installed board stack.
fn resolve_user_artwork_layer(
    project: &Project,
    footprint: &super::Footprint,
    definition: &super::definition::FootprintDefinition,
    layer: &super::user_artwork::LayerRef,
) -> Option<Uuid> {
    match layer {
        super::user_artwork::LayerRef::User { id } => {
            let user = definition.user_layers.iter().find(|user| user.id == *id && user.visibility == super::user_artwork::Visibility::Board)?;
            super::user_artwork::bound_layer(project, user)
        }
        _ => {
            let installed = project.board.setup.as_ref().map(|setup| setup.layers()).unwrap_or_default();
            layer.sided_layer(installed, footprint.bottom)
        }
    }
}

/// Compute an axis-aligned `[min, max]` board-space box enclosing all points expanded by `inset`.
fn point_bounds(points: impl IntoIterator<Item = Point>, inset: i64) -> Option<[Point; 2]> {
    let mut bounds: Option<[Point; 2]> = None;
    for at in points {
        let lo = Point { x_nm: at.x_nm.saturating_sub(inset), y_nm: at.y_nm.saturating_sub(inset) };
        let hi = Point { x_nm: at.x_nm.saturating_add(inset), y_nm: at.y_nm.saturating_add(inset) };
        let [min, max] = bounds.get_or_insert([lo, hi]);
        min.x_nm = min.x_nm.min(lo.x_nm);
        min.y_nm = min.y_nm.min(lo.y_nm);
        max.x_nm = max.x_nm.max(hi.x_nm);
        max.y_nm = max.y_nm.max(hi.y_nm);
    }
    bounds
}

/// Bound one artwork primitive in board space without invoking silkscreen pad clipping.
fn artwork_bounds(footprint: &super::Footprint, graphic: &crate::library_graphics::Graphic, half: i64) -> Option<[Point; 2]> {
    use crate::library_graphics::Geometry;
    match &graphic.geometry {
        Geometry::Line { from, to } => point_bounds([footprint.point(*from), footprint.point(*to)], half),
        Geometry::Rectangle { min, max } => point_bounds(
            [
                footprint.point(*min),
                footprint.point(Point { x_nm: max.x_nm, y_nm: min.y_nm }),
                footprint.point(*max),
                footprint.point(Point { x_nm: min.x_nm, y_nm: max.y_nm }),
            ],
            half,
        ),
        Geometry::Circle { center, radius_nm } => point_bounds([footprint.point(*center)], radius_nm.saturating_add(half)),
        Geometry::Polyline { points, .. } => point_bounds(points.iter().map(|&point| footprint.point(point)), half),
        Geometry::Arc { .. } | Geometry::Text { .. } => point_bounds(graphic.paths().into_iter().flatten().map(|point| footprint.point(point)), half),
    }
}

/// Compile each pad's additional copper with its placed land before it reaches
/// routing, connectivity, clearance or fabrication. Keep original lands for apertures.
fn attach_pad_copper(placed: &mut FootprintView<'_>) -> Result<(), String> {
    use super::user_artwork::CopperOwner;
    use pcbcraft_geometry::planar::Regions;

    let mut overlays = std::collections::BTreeMap::<_, Vec<_>>::new();
    for path in &placed.user_graphics {
        if let Some(CopperOwner::Pad { number }) = &path.copper_owner {
            overlays.entry((number.as_str(), path.layer)).or_default().push(path);
        }
    }
    let mut resolved = Vec::new();
    for ((number, layer), outlines) in overlays {
        let error = |reason: &str| format!("Copper artwork on {} pad {number}: {reason}", placed.reference);
        let index = placed.pads.iter().position(|pad| pad.number == number).ok_or_else(|| error("the owner pad is missing."))?;
        let base = placed.pads[index].copper_land_on(layer).ok_or_else(|| error("the owner pad has no land on this copper layer."))?;
        let mut material = vec![if let Some(material) = base.analytic_material() {
            material.clone()
        } else {
            base.contour().planar_region(|p| [p.x_nm, p.y_nm], 0).map_err(|e| error(&e.to_string()))?
        }];
        for outline in outlines {
            let points: Vec<_> = outline.points.iter().map(|p| [p.x_nm, p.y_nm]).collect();
            material.push(Regions::polygon(&points).map_err(|e| error(&e.to_string()))?);
        }
        let united = Regions::union_all(&material).map_err(|e| error(&e.to_string()))?;
        if united.region_count() != 1 {
            return Err(error("the artwork and pad land must form one connected copper region."));
        }
        let mut copper = base.clone();
        copper.analytic = Some(AnalyticLand::new(united));
        resolved.push((index, layer, base, copper));
    }
    for (index, layer, base, copper) in resolved {
        let stack = placed.pads[index].stack.get_or_insert_with(Default::default);
        stack.aperture_copper.push((layer, base));
        if let Some((_, land)) = stack.copper.iter_mut().find(|(id, _)| *id == layer) {
            *land = Some(copper);
        } else {
            stack.copper.push((layer, Some(copper)));
        }
    }
    Ok(())
}

/// Resolve board-visible documentation layers and technical sides against the installed stack.
fn user_artwork_layers<'a>(
    project: &'a Project,
    footprint: &super::Footprint,
    definition: &'a super::definition::FootprintDefinition,
) -> impl Fn(&super::user_artwork::LayerRef) -> Option<Uuid> + use<'a> {
    let layers: std::collections::BTreeMap<_, _> = definition
        .user_layers
        .iter()
        .filter(|layer| layer.visibility == super::user_artwork::Visibility::Board)
        .filter_map(|layer| super::user_artwork::bound_layer(project, layer).map(|id| (layer.id.as_str(), id)))
        .collect();
    let installed = project.board.setup.as_ref().map(|setup| setup.layers()).unwrap_or_default();
    let bottom = footprint.bottom;
    move |layer| match layer {
        super::user_artwork::LayerRef::User { id } => layers.get(id.as_str()).copied(),
        _ => layer.sided_layer(installed, bottom),
    }
}

/// Project owned paths to physical layers and retain their source ownership.
fn user_graphics(
    project: &Project,
    footprint: &super::Footprint,
    definition: Option<&super::definition::FootprintDefinition>,
    reference: &str,
    value: &str,
) -> Vec<UserGraphicView> {
    let Some(definition) = definition else { return Vec::new() };
    let resolve = user_artwork_layers(project, footprint, definition);
    let mut graphics: Vec<_> =
        super::user_artwork::paths(&definition.layer_artwork, &definition.fields, Some((reference, value)), |layer| resolve(layer).is_some())
            .filter_map(|(local_layer, path)| {
                Some(UserGraphicView {
                    layer: resolve(local_layer)?,
                    copper_owner: match local_layer {
                        super::user_artwork::LayerRef::Copper { owner, .. } => Some(owner.clone()),
                        _ => None,
                    },
                    points: path.points.into_iter().map(|point| footprint.point(point)).collect(),
                    closed: path.closed,
                    stroke_nm: path.stroke_nm,
                    triangles: path.triangles,
                })
            })
            .collect();
    if (!definition.outline_cutouts.is_empty() || !definition.outline_segments.is_empty())
        && let Some(layer) =
            project.boards().next().and_then(|board| board.layers().into_iter().find(|layer| layer.purpose == super::setup::LayerPurpose::Outline))
    {
        let paths = definition.outline_cutouts.iter().map(|ring| (ring, true)).chain(definition.outline_segments.iter().map(|line| (line, false)));
        graphics.extend(paths.map(|(points, closed)| UserGraphicView {
            layer: layer.id,
            copper_owner: None,
            points: points.iter().map(|&point| footprint.point(point)).collect(),
            closed,
            stroke_nm: 0,
            triangles: Vec::new(),
        }));
    }
    graphics
}

/// Reuse saved technical paths for identical immutable board/component inputs. The short cache
/// lock only captures a slot; generation and cloning happen outside it. Contention or poisoning
/// falls back to uncached geometry. Cold readers may duplicate work instead of waiting for
/// another worker's geometry generation, without changing the pinned definition.
fn graphics(project: &Project, footprint: &super::Footprint, reference: &str, value: &str) -> FootprintPaths {
    let slot = project.board_graphics.try_lock().ok().map(|mut cache| cache.slot(project, footprint.id));
    if let Some(cached) = slot.as_ref().and_then(|slot| slot.get()) {
        return cached.clone();
    }
    let paths = FootprintPaths {
        physical: build_graphics(project, footprint, reference),
        user: user_graphics(project, footprint, project.board.definition_for(footprint), reference, value),
    };
    if let Some(slot) = slot {
        let _ = slot.set(paths.clone());
    }
    paths
}

/// Generate paths only for a cold placement, a changed immutable input, or a poisoned cache.
/// Cached and uncached results use exactly the same physical silkscreen/reference geometry.
fn build_graphics(project: &Project, footprint: &super::Footprint, reference: &str) -> Vec<GraphicView> {
    let Some(definition) = project.board.definition_for(footprint) else { return Vec::new() };
    let style = project.board.silkscreen.unwrap_or_default();
    let side = if footprint.bottom { super::setup::Side::Back } else { super::setup::Side::Front };
    let mut result: Vec<_> = definition
        .graphics
        .iter()
        .map(|g| GraphicView {
            purpose: g.purpose,
            side,
            points: rectangle_points(footprint, g.center, g.width_nm, g.height_nm, g.rotation).to_vec(),
            stroke_nm: None,
            closed: true,
            exact: true,
            reference: false,
        })
        .collect();
    for artwork in &definition.artwork {
        for mut points in artwork.graphic.paths() {
            if artwork.graphic.closed()
                && points.first() != points.last()
                && let Some(first) = points.first().copied()
            {
                points.push(first);
            }
            result.push(GraphicView {
                purpose: artwork.purpose,
                side,
                points: points.into_iter().map(|p| footprint.point(p)).collect(),
                stroke_nm: Some(artwork.graphic.stroke_nm),
                closed: artwork.graphic.closed(),
                exact: matches!(
                    artwork.graphic.geometry,
                    crate::library_graphics::Geometry::Rectangle { .. } | crate::library_graphics::Geometry::Polyline { closed: true, .. }
                ),
                reference: false,
            });
        }
    }
    result.extend(definition.silkscreen.iter().map(|path| GraphicView {
        purpose: super::definition::GraphicPurpose::Silkscreen,
        side,
        points: path.points.iter().map(|&point| footprint.point(point)).collect(),
        stroke_nm: Some(style.stroke_width_nm),
        closed: path.closed,
        exact: false,
        reference: false,
    }));
    result.extend(reference_graphics(project, footprint, reference, footprint.reference_offset.unwrap_or(super::DEFAULT_REFERENCE_OFFSET)));
    result
}

/// Place the complete generated lettering at the automatic anchor plus the library and placement offsets.
fn reference_graphics(project: &Project, footprint: &super::Footprint, reference: &str, offset: Point) -> Vec<GraphicView> {
    let Some(definition) = project.board.definition_for(footprint) else { return Vec::new() };
    let style = project.board.silkscreen.unwrap_or_default();
    let stroke_nm = super::reference::Resolved::new(Some(definition), reference, style, footprint.reference_text.as_ref()).size.stroke_width_nm;
    let side = if footprint.bottom { super::setup::Side::Back } else { super::setup::Side::Front };
    definition
        .reference_paths_with(
            reference,
            style,
            offset,
            footprint.reference_text.as_ref(),
            definition.pads.iter().map(|pad| footprint.pad_overrides.get(&pad.number).unwrap_or(pad)),
        )
        .into_iter()
        .map(|path| GraphicView {
            purpose: super::definition::GraphicPurpose::Silkscreen,
            side,
            points: path.into_iter().map(|point| footprint.point(point)).collect(),
            stroke_nm: Some(stroke_nm),
            closed: false,
            exact: false,
            reference: true,
        })
        .collect()
}

/// Resolve both legacy and general stacks into the same physical-layer representation.
/// Resolve explicit per-layer lands and aperture overrides in the installed board stack.
pub(super) fn resolve_pad_stack(
    footprint: &super::Footprint,
    pad: &super::definition::RectPad,
    membership: &CopperLayers,
) -> Option<ResolvedPadStack> {
    if let Some(stack) = &pad.pad_stack {
        let mut resolved = ResolvedPadStack::default();
        if let CopperLayers::Resolved { layers, .. } = membership {
            resolved.copper.extend(stack.copper.iter().filter_map(|entry| {
                let id = entry.layer.resolve(layers, footprint.bottom)?;
                Some((id, entry.feature.place_on(pad.center, footprint)))
            }));
        }
        resolved.apertures = [&stack.mounting_mask, &stack.opposite_mask, &stack.mounting_paste, &stack.opposite_paste]
            .map(|feature| feature.as_ref().map(|feature| feature.place_on(pad.center, footprint)));
        for (index, mounting) in [true, false].into_iter().enumerate() {
            let openings = stack.paste_openings(mounting);
            if !openings.is_empty() {
                resolved.apertures[2 + index] = Some(None);
                resolved.paste_openings[index] = openings.iter().filter_map(|land| land.place_on(pad.center, footprint)).collect();
            }
        }
        if footprint.bottom {
            resolved.apertures.swap(0, 1);
            resolved.apertures.swap(2, 3);
            resolved.paste_openings.swap(0, 1);
        }
        return Some(resolved);
    }
    let (layer, land) = opposite_land(footprint, pad, membership)?;
    Some(ResolvedPadStack { copper: vec![(layer, Some(land))], ..ResolvedPadStack::default() })
}

/// Derive apertures from inherited clearances while keeping explicit shapes and omissions.
fn with_derived_apertures(
    stack: Option<ResolvedPadStack>,
    footprint: &super::Footprint,
    pad: &super::definition::RectPad,
    membership: &CopperLayers,
    process: super::pad_process::Process,
) -> Option<ResolvedPadStack> {
    let CopperLayers::Resolved { layers, .. } = membership else { return stack };
    if !process.offsets_apertures() {
        return stack;
    }
    let mut stack = stack;
    for (index, (back, paste)) in [(false, false), (true, false), (false, true), (true, true)].into_iter().enumerate() {
        let mounting = back == footprint.bottom;
        if !mounting && layers.len() < 2 {
            continue;
        }
        match process.derived_aperture(pad, mounting, paste) {
            Ok(Some(land)) => {
                stack.get_or_insert_with(ResolvedPadStack::default).apertures[index] =
                    Some(land.and_then(|land| land.place_on(pad.center, footprint)));
            }
            Ok(None) => {}
            Err(message) => {
                stack.get_or_insert_with(ResolvedPadStack::default).aperture_error = Some(message);
                break;
            }
        }
    }
    stack
}

/// Resolve the opposite face by physical order, using the same placement transform as the default land.
pub(super) fn opposite_land(footprint: &super::Footprint, pad: &super::definition::RectPad, layers: &CopperLayers) -> Option<(Uuid, PadLand)> {
    let land = pad.opposite_copper.as_ref()?;
    let CopperLayers::Resolved { layers, .. } = layers else { return None };
    let layer = if footprint.bottom { layers.first() } else { layers.last() }?;
    Some((*layer, land.place_on(pad.center, footprint)))
}

/// Resolve rectangle corners from immutable local geometry, preserving exact odd dimensions
/// before rotation. Pad and graphic orientation share the placement's transform.
pub(super) fn rectangle_points(footprint: &super::Footprint, center: Point, width: i64, height: i64, rotation: u16) -> [Point; 4] {
    let left = -width / 2;
    let top = -height / 2;
    [(left, top), (left + width, top), (left + width, top + height), (left, top + height)].map(|(x, y)| {
        let (x, y) = super::rotate(x, y, rotation);
        footprint.point(Point { x_nm: center.x_nm + x, y_nm: center.y_nm + y })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Session,
        persistence::{decode_documents, encode_documents},
    };
    use serde_json::json;

    /// A selection shares one baseline index while preserving resolved geometry, pad-net
    /// labels and the filtered count. Empty/unknown selections must not prepare an index.
    #[test]
    fn selected_footprints_share_one_index_and_keep_the_resolved_count() {
        let session = super::super::track::tests::routed_fixture();
        let project = session.snapshot().unwrap();
        let bytes = encode_documents(project.clone()).unwrap();
        let board = project.boards().next().unwrap();
        let placed: Vec<_> = board.footprint_ids().collect();
        let ids = BTreeSet::from([placed[0].clone(), placed[2].clone(), "footprint-999999".into(), "footprint-0003".into(), "symbol-2".into()]);
        let expected: Vec<_> = ids.iter().filter_map(|id| board.footprint(id)).collect();
        let builds = &super::super::update::TERMINAL_NET_INDEX_BUILDS;
        builds.with(|count| count.set(0));
        let selected: Vec<_> = board.footprints_for_ids(&ids).collect();
        assert_eq!(builds.with(|count| count.get()), 1);
        assert_eq!(selected.len(), 2);
        assert!(selected.len() < ids.len());
        for (actual, expected) in selected.iter().zip(expected) {
            assert_eq!(actual.id, expected.id);
            assert_eq!(actual.pads, expected.pads);
            assert_eq!(actual.graphics, expected.graphics);
            assert_eq!(actual.reference, expected.reference);
            assert_eq!(actual.value, expected.value);
            assert_eq!(actual.reference_appearance, expected.reference_appearance);
        }
        for ids in [BTreeSet::new(), BTreeSet::from(["footprint-999999".into(), "symbol-2".into()])] {
            builds.with(|count| count.set(0));
            assert_eq!(board.footprints_for_ids(&ids).count(), 0);
            assert_eq!(builds.with(|count| count.get()), 0);
        }
        assert_eq!(encode_documents(project).unwrap(), bytes);
    }

    /// Compare warm presentation against the uncached generator and prove that cache reads do
    /// not change serialized documents, including after another history snapshot used the cache.
    fn check_graphics(project: Arc<Project>) {
        let bytes = encode_documents(project.clone()).unwrap();
        let board = project.boards().next().unwrap();
        for footprint in board.footprints() {
            let ordinal = crate::schematic::wiring::parse_id(&footprint.id, "footprint-").unwrap();
            let raw = project.board.footprints().iter().find(|f| f.id == ordinal).unwrap();
            assert_eq!(footprint.graphics, build_graphics(&project, raw, &footprint.reference));
        }
        assert_eq!(encode_documents(project).unwrap(), bytes);
    }

    /// ID enumeration must avoid geometry, and a direct lookup must only warm its addressed slot.
    #[test]
    fn placement_identity_queries_do_not_resolve_unrequested_geometry() {
        let session = super::super::track::tests::routed_fixture();
        let project = session.snapshot().unwrap();
        project.board_graphics.lock().unwrap().slots.clear();
        let board = project.boards().next().unwrap();
        let ids: Vec<_> = board.footprint_ids().collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(board.footprint_ids().len(), ids.len());
        assert!(project.board_graphics.lock().unwrap().slots.is_empty());
        for bad in ["footprint-0", "footprint-999999", "symbol-2", "footprint-0003"] {
            assert!(board.footprint(bad).is_none());
        }
        assert!(project.board_graphics.lock().unwrap().slots.is_empty());
        let selected = board.footprint(ids.last().unwrap()).unwrap();
        assert_eq!(project.board_graphics.lock().unwrap().slots.len(), 1);
        assert_eq!(selected.id, *ids.last().unwrap());
        let all: Vec<_> = board.footprints().collect();
        let expected = all.last().unwrap();
        assert_eq!(selected.pads, expected.pads);
        assert_eq!(selected.graphics, expected.graphics);
    }

    /// Reference edits, pose changes, physical ink settings, deletion and history cannot reuse
    /// another immutable input's paths. Unpublished candidates obey the same identity check.
    #[test]
    fn technical_graphics_cache_tracks_inputs_and_history_without_accumulating_revisions() {
        let mut session = super::super::track::tests::routed_fixture();
        let original = session.snapshot().unwrap();
        check_graphics(original.clone());
        let board = original.boards().next().unwrap();
        let first = board.footprints().next().unwrap();
        let id = first.id.clone();
        let symbol = original.symbols()[0].id();
        let commands = [
            (crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R12345","value":"10k"})),
            (
                crate::SET_FOOTPRINT_TRANSFORM,
                json!({"footprint":id,"x_nm":first.position.x_nm+20_000_000,"y_nm":first.position.y_nm,"rotation":90,"side":"back"}),
            ),
            (crate::SET_FOOTPRINT_REFERENCE_TEXT, json!({"footprint":id,"appearance":{"visible":false}})),
            (crate::SET_SILKSCREEN, json!({"settings":{"text_height_nm":1_500_000,"stroke_width_nm":150_000,"pad_clearance_nm":300_000}})),
            (crate::DELETE_FOOTPRINTS, json!({"footprints":[id]})),
        ];
        for (command, mut params) in commands {
            params["expected_revision"] = json!(session.revision());
            session.apply(command, &params).unwrap();
            let current = session.snapshot().unwrap();
            check_graphics(current.clone());
            assert_eq!(current.board_graphics.lock().unwrap().slots.len(), current.board.footprints().len());
            check_graphics(original.clone());
            check_graphics(current);
        }
        for _ in 0..5 {
            session.apply("edit.undo", &json!({})).unwrap();
            check_graphics(session.snapshot().unwrap());
        }
        for _ in 0..5 {
            session.apply("edit.redo", &json!({})).unwrap();
            check_graphics(session.snapshot().unwrap());
        }
        let mut preview = Project::clone(&original);
        Arc::make_mut(&mut preview.board).silkscreen = Some(super::super::silkscreen::Settings { text_height_nm: 2_000_000, ..Default::default() });
        check_graphics(Arc::new(preview));
        check_graphics(original);
    }

    /// Old in-flight work retains its own immutable slot after replacement; publishing its
    /// paths cannot overwrite the currently addressed input's cache entry.
    #[test]
    fn an_old_graphics_slot_cannot_publish_into_a_replacement() {
        let session = super::super::track::tests::routed_fixture();
        let project = session.snapshot().unwrap();
        let ordinal = project.board.footprints()[0].id;
        let old = project.board_graphics.lock().unwrap().slot(&project, ordinal);
        let mut candidate = Project::clone(&project);
        Arc::make_mut(&mut candidate.board).silkscreen = Some(super::super::silkscreen::Settings { text_height_nm: 2_000_000, ..Default::default() });
        let new = project.board_graphics.lock().unwrap().slot(&candidate, ordinal);
        assert!(!Arc::ptr_eq(&old, &new));
        old.get_or_init(FootprintPaths::default);
        assert!(new.get().is_none());
        check_graphics(Arc::new(candidate));
    }

    /// A failed cache owner cannot prevent ordinary board rendering or change authored bytes.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn poisoned_graphics_cache_falls_back_to_uncached_paths() {
        let session = super::super::track::tests::routed_fixture();
        let project = session.snapshot().unwrap();
        let cache = project.board_graphics.clone();
        assert!(
            std::thread::spawn(move || {
                let _guard = cache.lock().unwrap();
                panic!("exercise disposable cache poisoning");
            })
            .join()
            .is_err()
        );
        check_graphics(project);
    }

    /// A busy cache cannot block a reader behind another editor or background job.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_contended_graphics_cache_does_not_block_board_reads() {
        let session = super::super::track::tests::routed_fixture();
        let project = session.snapshot().unwrap();
        let guard = project.board_graphics.lock().unwrap();
        let reader = project.clone();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            check_graphics(reader);
            send.send(()).unwrap();
        });
        let result = receive.recv_timeout(std::time::Duration::from_secs(2));
        drop(guard);
        worker.join().unwrap();
        result.unwrap();
    }

    /// Lock the published compatibility derivation so a refactor cannot silently change addresses.
    #[test]
    fn legacy_board_identity_has_a_fixed_compatibility_value() {
        assert_eq!(legacy_board_id(Uuid::from_u128(1)).to_string(), "f42e536f-9ed5-8fdc-bcec-20fab0ad35a9");
    }

    /// Board IDs survive rename, ordinary edits and no-op round trips; scoped views and pads
    /// cannot resolve the same object ordinal in another project.
    #[test]
    fn board_addresses_and_correspondence_survive_edits_and_storage() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true,})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":1})).unwrap();
        let selected = Selection::one_symbol("symbol-2".into());
        assert!(session.project().unwrap().board_view(target).unwrap().footprints_for_selection(&selected).is_empty());
        session.apply(crate::PLACE_FOOTPRINT, &json!({"board":target.board,"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":20_000_000,"y_nm":0,"expected_revision":2})).unwrap();
        session.apply("project.rename", &json!({"name":"Renamed"})).unwrap();
        session.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","reference":"R20","value":"22k","expected_revision":4})).unwrap();
        let snapshot = session.snapshot().unwrap();
        let bytes = encode_documents(snapshot.clone()).unwrap();
        let restored = decode_documents(&bytes).unwrap();
        assert_eq!(restored.board_target(), Some(target));
        assert_eq!(encode_documents(restored.clone()).unwrap(), bytes);
        let board = restored.board_view(target).unwrap();
        let ids = board.footprints_for_selection(&selected);
        assert_eq!(ids, BTreeSet::from(["footprint-3".into()]));
        assert_eq!(board.selection_for_footprints(&ids), selected);
        assert_eq!(board.footprints().next().unwrap().reference, "R20");
        assert_eq!(board.footprints().next().unwrap().board, target);
        let pad = restored.pad_for_terminal(restored.symbols()[0].terminals()[0]).unwrap();
        assert_eq!(pad.inspect()["board"], target.board.to_string());
        let before = session.inspect();
        for (command, params) in [
            (crate::PLACE_FOOTPRINT, json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":0,"y_nm":0})),
            (crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2})),
            (crate::SET_BOARD_SETUP, json!({"setup":{}})),
        ] {
            let mut params = params;
            params["board"] = json!("00000000-0000-0000-0000-000000000001");
            params["expected_revision"] = json!(session.revision());
            assert!(session.apply(command, &params).unwrap_err().to_string().contains("unknown board"));
            assert_eq!(session.inspect(), before);
        }
        session.apply("project.new", &json!({"create_board":true,})).unwrap();
        let other = session.project().unwrap();
        assert_ne!(other.board_target(), Some(target));
        assert!(other.board_view(target).is_none());
        assert!(other.terminal_for_pad(pad).is_none());
        assert!(other.pad_position(pad).is_none());
    }
    /// Copper UUID membership comes from the stackup, survives catalog rename/reorder, and never
    /// upgrades a legacy marker or invents setup while projecting unconfigured physical pads.
    #[test]
    fn physical_pad_layers_resolve_in_the_core_without_changing_storage() {
        use super::super::{
            definition::CopperBinding,
            setup::{LayerPurpose, Side, Stratum},
        };
        use crate::{INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL, SET_BOARD_SETUP};
        for configured in [false, true] {
            let mut session = Session::default();
            session.apply("project.new", &json!({"create_board":true,})).unwrap();
            if configured {
                session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":session.revision()})).unwrap();
            }
            for (index, definition) in ["resistor-0402", "header-1x02-254"].into_iter().enumerate() {
                session
                    .apply(
                        PLACE_SYMBOL,
                        &json!({"definition":"resistor","x_nm":index as i64*20000000,"y_nm":0,"expected_revision":session.revision()}),
                    )
                    .unwrap();
                let symbol = session.project().unwrap().symbols().last().unwrap().id();
                session.apply(PLACE_FOOTPRINT,&json!({"symbol":symbol,"definition":definition,"mapping":{"1":"1","2":"2"},"x_nm":index as i64*20000000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
            }
            let before = encode_documents(session.snapshot().unwrap()).unwrap();
            let board = session.project().unwrap().boards().next().unwrap();
            let all: Vec<_> = board
                .setup()
                .into_iter()
                .flat_map(|setup| &setup.stackup().strata)
                .filter_map(|stratum| if let Stratum::Copper { layer, .. } = stratum { Some(*layer) } else { None })
                .collect();
            let front = board
                .setup()
                .and_then(|setup| setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)))
                .map(|layer| layer.id);
            for footprint in board.footprints() {
                let binding = if footprint.definition == "resistor-0402" { CopperBinding::ComponentSide } else { CopperBinding::AllCopper };
                for pad in footprint.pads {
                    if configured {
                        let expected = if binding == CopperBinding::AllCopper { all.clone() } else { vec![front.unwrap()] };
                        assert_eq!(pad.copper_layers, Some(CopperLayers::Resolved { binding, layers: expected.clone() }));
                        for layer in &all {
                            let land = pad.copper_land_on(*layer);
                            assert_eq!(land.is_some(), expected.contains(layer));
                            if let Some(land) = land {
                                assert_eq!(Some(land.corners), pad.copper);
                                assert_eq!(land.center, pad.center);
                                assert_eq!(land.shape, pad.shape);
                                assert_eq!(land.size_nm, pad.size_nm);
                            }
                        }
                    } else {
                        assert_eq!(pad.copper_layers, Some(CopperLayers::Unconfigured { binding }));
                        assert!(pad.copper_land_on(Uuid::nil()).is_none());
                    }
                }
            }
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
            if configured {
                let expected: Vec<_> = board.footprints().flat_map(|footprint| footprint.pads.into_iter().map(|pad| pad.copper_layers)).collect();
                let mut setup = serde_json::to_value(board.setup().unwrap()).unwrap();
                setup["layers"].as_array_mut().unwrap().reverse();
                for layer in setup["layers"].as_array_mut().unwrap() {
                    layer["name"] = json!(format!("Renamed {}", layer["name"].as_str().unwrap()));
                }
                session.apply(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":session.revision()})).unwrap();
                let actual: Vec<_> = session
                    .project()
                    .unwrap()
                    .boards()
                    .next()
                    .unwrap()
                    .footprints()
                    .flat_map(|footprint| footprint.pads.into_iter().map(|pad| pad.copper_layers))
                    .collect();
                assert_eq!(actual, expected);
                assert!(session.inspect()["project"]["board"]["footprints"][0]["pins"][0]["copper_layers"]["layers"].is_array());
            }
        }
    }

    /// Whole-placement inspection framing steps boundedly over pads, holes, graphics, artwork,
    /// silkscreen and unclipped reference text without triggering silkscreen pad clipping or
    /// full footprint resolution on a cold graphics cache.
    #[test]
    fn inspection_footprint_bounds_avoid_silkscreen_clipping_and_full_resolution() {
        use super::super::definition::{
            Artwork, CircularNpth, CopperBinding, FootprintDefinition, GraphicPurpose, GraphicRect, PadShape, RectPad, SilkPath, Source,
        };
        use crate::library_graphics::{Fill, Geometry, Graphic};

        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(crate::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let symbol = session.project().unwrap().symbols()[0].id();
        session
            .apply(
                crate::PLACE_FOOTPRINT,
                &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":10_000_000,"y_nm":20_000_000,"expected_revision":session.revision()}),
            )
            .unwrap();
        let mut project = Project::clone(&session.snapshot().unwrap());
        let fp_key = project.board.footprints()[0].key().unwrap();
        let pads: Vec<_> = (0..1024)
            .map(|i| RectPad {
                number: format!("{}", i + 1),
                center: Point { x_nm: (i % 32) as i64 * 1_000_000, y_nm: (i / 32) as i64 * 1_000_000 },
                width_nm: 400_000,
                height_nm: 400_000,
                rotation: 0,
                shape: PadShape::Rectangle,
                copper: CopperBinding::ComponentSide,
                corner_radius_nm: 0,
                drill_nm: None,
                plated_slot: None,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
            })
            .collect();
        let non_plated_holes: Vec<_> = (0..128)
            .map(|i| CircularNpth { center: Point { x_nm: -5_000_000, y_nm: i as i64 * 500_000 }, diameter_nm: 1_000_000, machining: Vec::new() })
            .collect();
        let graphics: Vec<_> = (0..64)
            .map(|i| GraphicRect {
                purpose: GraphicPurpose::Courtyard,
                center: Point { x_nm: 40_000_000, y_nm: i as i64 * 500_000 },
                width_nm: 2_000_000,
                height_nm: 500_000,
                rotation: 0,
            })
            .collect();
        let artwork: Vec<_> = (0..256)
            .map(|i| Artwork {
                purpose: if i % 2 == 0 { GraphicPurpose::Silkscreen } else { GraphicPurpose::Fabrication },
                graphic: Graphic {
                    stroke_nm: 150_000,
                    fill: Fill::None,
                    geometry: Geometry::Line {
                        from: Point { x_nm: -10_000_000, y_nm: i as i64 * 100_000 },
                        to: Point { x_nm: 50_000_000, y_nm: i as i64 * 100_000 },
                    },
                },
            })
            .collect();
        let silkscreen: Vec<_> = (0..64)
            .map(|i| SilkPath { points: (0..64).map(|k| Point { x_nm: k as i64 * 500_000, y_nm: i as i64 * 500_000 }).collect(), closed: true })
            .collect();
        let max_def = FootprintDefinition {
            format: super::super::definition::CURRENT_FORMAT.into(),
            library: fp_key.0.clone(),
            id: fp_key.1.clone(),
            revision: fp_key.2,
            name: "Max BGA".into(),
            license: "CC0-1.0".into(),
            source: Source { kind: "generated".into(), reference: "test".into(), locator: "test".into() },
            pads,
            non_plated_holes,
            mechanical_slots: Vec::new(),
            user_layers: Vec::new(),
            layer_artwork: Vec::new(),
            fields: Vec::new(),
            process: None,
            net_ties: Vec::new(),
            jumper_groups: Vec::new(),
            rule_areas: Vec::new(),
            assets: Vec::new(),
            imported_body_models: Vec::new(),
            reference_images: Vec::new(),
            outline_cutouts: Vec::new(),
            outline_segments: Vec::new(),
            graphics,
            artwork,
            silkscreen,
            reference: Some("U1".into()),
            reference_offset: None,
            orientation: None,
        };
        Arc::make_mut(&mut project.board).definitions.insert(fp_key, Arc::new(max_def));
        project.board_graphics.lock().unwrap().slots.clear();
        let project = Arc::new(project);
        let board = project.boards().next().unwrap();
        let id = board.footprint_ids().next().unwrap();

        super::super::silkscreen::CLIPPED_CALLS.with(|c| c.set(0));
        FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|c| c.set(0));
        super::super::PLACEMENT_GEOMETRY_VISITS.set(0);

        let fp = board.inspection_footprint(&id).unwrap();
        assert_eq!(fp.pad_count(), 1024);
        assert_eq!(fp.extent_item_count(), 1024 + 128 + 64 + 256 + 64 + 1);
        let mut tracker = ExtentTracker::default();
        let mut total_bounds: Option<[Point; 2]> = None;
        for i in 0..fp.extent_item_count() {
            if let Some([lo, hi]) = fp.extent_item(i, &mut tracker) {
                let [min, max] = total_bounds.get_or_insert([lo, hi]);
                min.x_nm = min.x_nm.min(lo.x_nm);
                min.y_nm = min.y_nm.min(lo.y_nm);
                max.x_nm = max.x_nm.max(hi.x_nm);
                max.y_nm = max.y_nm.max(hi.y_nm);
            }
        }
        assert_eq!(super::super::silkscreen::CLIPPED_CALLS.with(|c| c.get()), 0);
        assert_eq!(FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|c| c.get()), 0);
        assert_eq!(super::super::PLACEMENT_GEOMETRY_VISITS.get(), 0);
        assert!(project.board_graphics.lock().unwrap().slots.is_empty());
        let [min, max] = total_bounds.unwrap();
        // Placement origin is (10mm, 20mm); artwork reaches local x=-10mm..50mm (+/-75um stroke),
        // NPTH reaches local y=63.5mm (+500um radius), graphics reach local x=41mm.
        let origin_x = 10_000_000;
        let origin_y = 20_000_000;
        assert!(min.x_nm <= origin_x - 10_000_000 - 75_000);
        assert!(max.x_nm >= origin_x + 50_000_000 + 75_000);
        assert!(max.y_nm >= origin_y + 127 * 500_000 + 500_000);
    }

    /// Whole-footprint inspection bounds include installed `layer_artwork` (shapes, text,
    /// dimensions) and visible positioned fields while ignoring hidden fields, `FootprintOnly`
    /// layers and unbound user layers — without invoking silkscreen clipping or full resolution.
    #[test]
    fn inspection_footprint_bounds_include_installed_layer_artwork_and_visible_fields() {
        use super::super::user_artwork::{
            Artwork, Content, Dimension, DimensionNote, Field, FieldRole, Layer, LayerRef, LocalSide, TechnicalPurpose, Text, TextStyle, Visibility,
        };
        use crate::library_graphics::{Fill, Geometry, Graphic};

        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(crate::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let symbol = session.project().unwrap().symbols()[0].id();
        let revision = session.revision();
        session
            .apply(
                crate::PLACE_FOOTPRINT,
                &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":revision}),
            )
            .unwrap();
        session
            .apply(
                crate::INITIALIZE_BOARD_SETUP,
                &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}),
            )
            .unwrap();
        // Add one board-side User layer named "Assembly Notes" so the footprint's Board-visible
        // user layer binds to it, while "Unbound Notes" stays unbound.
        let mut setup = serde_json::to_value(session.project().unwrap().board.setup.as_ref().unwrap()).unwrap();
        let user_id = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_cafe);
        setup["layers"].as_array_mut().unwrap().push(json!({
            "id": user_id,
            "name": "Assembly Notes",
            "purpose": "user"
        }));
        session
            .apply(
                crate::SET_BOARD_SETUP,
                &json!({"setup":setup,"resolve_existing_footprints":true,"expected_revision":session.revision()}),
            )
            .unwrap();

        let mut project = Project::clone(&session.snapshot().unwrap());
        let fp_key = project.board.footprints()[0].key().unwrap();
        let mut def = (**project.board.definitions.get(&fp_key).unwrap()).clone();
        let style = TextStyle {
            height_nm: 1_000_000,
            width_nm: 800_000,
            stroke_nm: 150_000,
            rotation_mdeg: 0,
            horizontal: None,
            vertical: None,
            mirrored: false,
        };
        def.user_layers = vec![
            Layer { id: "u_bound".into(), name: "Assembly Notes".into(), visibility: Visibility::Board },
            Layer { id: "u_private".into(), name: "Assembly Notes".into(), visibility: Visibility::FootprintOnly },
            Layer { id: "u_unbound".into(), name: "Unbound Notes".into(), visibility: Visibility::Board },
        ];
        def.layer_artwork = vec![
            Artwork::Shape {
                layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting },
                shape: Graphic {
                    stroke_nm: 200_000,
                    fill: Fill::None,
                    geometry: Geometry::Line { from: Point { x_nm: -25_000_000, y_nm: 0 }, to: Point { x_nm: -20_000_000, y_nm: 0 } },
                },
            },
            Artwork::Text {
                layer: LayerRef::User { id: "u_bound".into() },
                text: Text { at: Point { x_nm: 30_000_000, y_nm: 0 }, style, content: Content::Literal { value: "NOTE".into() } },
            },
            Artwork::Dimension(Box::new(DimensionNote {
                layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting },
                dimension: Dimension::Aligned {
                    from: Point { x_nm: 0, y_nm: -15_000_000 },
                    to: Point { x_nm: 5_000_000, y_nm: -15_000_000 },
                    offset_nm: -3_000_000,
                },
                style: Some(style),
                units: None,
                precision: None,
                prefix: None,
                suffix: None,
                override_text: None,
                label_at: None,
            })),
            // Private and unbound user layers must NOT expand bounds.
            Artwork::Shape {
                layer: LayerRef::User { id: "u_private".into() },
                shape: Graphic {
                    stroke_nm: 100_000,
                    fill: Fill::None,
                    geometry: Geometry::Line { from: Point { x_nm: -200_000_000, y_nm: 0 }, to: Point { x_nm: -190_000_000, y_nm: 0 } },
                },
            },
            Artwork::Shape {
                layer: LayerRef::User { id: "u_unbound".into() },
                shape: Graphic {
                    stroke_nm: 100_000,
                    fill: Fill::None,
                    geometry: Geometry::Line { from: Point { x_nm: 0, y_nm: 200_000_000 }, to: Point { x_nm: 5_000_000, y_nm: 200_000_000 } },
                },
            },
        ];
        def.fields = vec![
            Field {
                id: "f_val".into(),
                name: "Value".into(),
                value: "10k".into(),
                visible: true,
                role: FieldRole::Value,
                layer: Some(LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting }),
                at: Some(Point { x_nm: 0, y_nm: 22_000_000 }),
                style: Some(style),
            },
            Field {
                id: "f_hidden".into(),
                name: "Hidden".into(),
                value: "SECRET".into(),
                visible: false,
                role: FieldRole::Custom,
                layer: Some(LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting }),
                at: Some(Point { x_nm: 200_000_000, y_nm: 0 }),
                style: Some(style),
            },
        ];
        Arc::make_mut(&mut project.board).definitions.insert(fp_key, Arc::new(def));
        project.board_graphics.lock().unwrap().slots.clear();
        let project = Arc::new(project);
        let board = project.boards().next().unwrap();
        let id = board.footprint_ids().next().unwrap();

        super::super::silkscreen::CLIPPED_CALLS.with(|c| c.set(0));
        FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|c| c.set(0));
        super::super::PLACEMENT_GEOMETRY_VISITS.set(0);

        let fp = board.inspection_footprint(&id).unwrap();
        let mut tracker = ExtentTracker::default();
        let mut total_bounds: Option<[Point; 2]> = None;
        for i in 0..fp.extent_item_count() {
            if let Some([lo, hi]) = fp.extent_item(i, &mut tracker) {
                let [min, max] = total_bounds.get_or_insert([lo, hi]);
                min.x_nm = min.x_nm.min(lo.x_nm);
                min.y_nm = min.y_nm.min(lo.y_nm);
                max.x_nm = max.x_nm.max(hi.x_nm);
                max.y_nm = max.y_nm.max(hi.y_nm);
            }
        }
        assert_eq!(super::super::silkscreen::CLIPPED_CALLS.with(|c| c.get()), 0);
        assert_eq!(FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|c| c.get()), 0);
        assert_eq!(super::super::PLACEMENT_GEOMETRY_VISITS.get(), 0);
        let [min, max] = total_bounds.unwrap();
        assert!(min.x_nm <= -25_100_000, "fabrication shape should expand min.x: {min:?}");
        assert!(max.x_nm >= 30_000_000, "bound user-layer text should expand max.x: {max:?}");
        assert!(min.y_nm <= -18_000_000, "fabrication dimension should expand min.y: {min:?}");
        assert!(max.y_nm >= 22_000_000, "visible positioned field should expand max.y: {max:?}");
        assert!(min.x_nm > -100_000_000, "FootprintOnly layer artwork must not expand min.x: {min:?}");
        assert!(max.x_nm < 100_000_000, "hidden field must not expand max.x: {max:?}");
        assert!(max.y_nm < 100_000_000, "unbound user-layer artwork must not expand max.y: {max:?}");
    }
}
