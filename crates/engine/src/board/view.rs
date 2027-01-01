//! Immutable, board-addressed presentation and correspondence over the native model.

mod net_counterparts;

pub use super::relations::advisory::PlacementDimension;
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
pub(crate) fn legacy_board_id(project: Uuid) -> Uuid {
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
    /// Tolerance and press-fit of the plated drill or slot, from the footprint definition.
    pub finished_hole: Option<super::finished_hole::FinishedHole>,
    pub through_hole: bool,
    /// Circular plated through-hole pad marked castellated (half-cut at board outline).
    pub castellated: bool,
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

    /// Unite pad-owned outlines with this land in the same coordinate frame. Apertures
    /// still inherit the original land, not the additional copper.
    pub(super) fn copper_union<'a>(&self, outlines: impl Iterator<Item = &'a [Point]>) -> Result<pcbcraft_geometry::planar::Regions, String> {
        use pcbcraft_geometry::planar::Regions;

        let mut material = vec![if let Some(material) = self.analytic_material() {
            material.clone()
        } else {
            self.contour().planar_region(|p| [p.x_nm, p.y_nm], 0).map_err(|e| e.to_string())?
        }];
        for outline in outlines {
            let points: Vec<_> = outline.iter().map(|p| [p.x_nm, p.y_nm]).collect();
            material.push(Regions::polygon(&points).map_err(|e| e.to_string())?);
        }
        Regions::union_all(&material).map_err(|e| e.to_string())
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

    /// Where a track can end on this land: its centre, or the middle of the outline's largest
    /// triangle when a notch or an opening leaves the centre bare. In whole nanometres the middle of
    /// a triangle thinner than that can miss it, and one of its corners is used then. `None` when
    /// none of these points is on the land, or the outline cannot be divided into triangles.
    fn contact_point(&self) -> Option<Point> {
        let polygon = match &self.shape {
            super::definition::PadShape::Polygon { points, .. } => Some(points),
            _ => None,
        };
        // Every plain shape covers its own centre.
        if (polygon.is_none() && self.analytic.is_none()) || self.contains_point(self.center) {
            return Some(self.center);
        }
        let exact = |point: &Point| [point.x_nm as f64, point.y_nm as f64];
        let (vertices, triangles) = if self.analytic.is_some() {
            let mesh = self.analytic_layout_mesh()?;
            (mesh.vertices_nm.clone(), mesh.triangles.clone())
        } else {
            let points = polygon?;
            (points.iter().map(exact).collect(), super::user_artwork::fill_triangles(points).ok()?)
        };
        let corners = triangles.iter().filter_map(|triangle| {
            let [a, b, c] = triangle.map(|index| vertices.get(index as usize).copied());
            Some([a?, b?, c?])
        });
        let area = |[a, b, c]: &[[f64; 2]; 3]| ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
        let largest = corners.max_by(|a, b| area(a).total_cmp(&area(b)))?;
        let middle = [0, 1].map(|axis| largest.iter().map(|corner| corner[axis]).sum::<f64>() / 3.);
        let whole = |[x, y]: [f64; 2]| Point { x_nm: x.round() as i64, y_nm: y.round() as i64 };
        std::iter::once(middle).chain(largest).map(whole).find(|point| self.contains_point(*point))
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

    /// Where a track on `layer` meets this pad: the hole of a through-hole pad, otherwise a point
    /// on the pad's copper there, its centre where that is covered. A plated barrel remains a contact even when the land is omitted.
    /// Returns `None` if the layer has no copper or no usable contact point.
    pub fn contact_on(&self, layer: Uuid) -> Option<Point> {
        if self.through_hole {
            let CopperLayers::Resolved { layers, .. } = self.copper_layers.as_ref()? else { return None };
            layers.contains(&layer).then_some(self.center)
        } else {
            self.copper_land_on(layer)?.contact_point()
        }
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
    /// The vertical space a courtyard claims; the default band for every other graphic.
    pub height: super::definition::HeightBand,
    /// Whether the authored graphic explicitly recorded a height bound, even if it matches the
    /// default band from 0 mm up.
    pub height_explicit: bool,
    /// Triangles of a solid fill as indices into `points`, for filled closed silkscreen artwork;
    /// empty for an outline. A repeated closing point at the end of `points` is never indexed.
    pub triangles: Vec<[u32; 3]>,
    /// The exact circle or arc that `points` samples.
    pub curve: Option<crate::library_graphics::Curve>,
}

/// One disposable board presentation cache shared by history and sheet projections. Changing
/// geometry, component text, project parameters or name replaces its slots, so history cannot retain a cache per revision.
/// A worker holding an older slot can finish independently without publishing into a newer slot.
#[derive(Debug, Default)]
pub(crate) struct GraphicsCache {
    board: Weak<super::Board>,
    components: Weak<BTreeMap<u64, crate::PartInstance>>,
    parameters: Weak<crate::parameters::Parameters>,
    name: String,
    slots: BTreeMap<u64, Arc<OnceLock<FootprintPaths>>>,
}

impl GraphicsCache {
    /// Capture a per-placement slot under the short cache lock; expensive path generation runs
    /// after releasing that lock. Weak keys keep allocation identity without retaining history.
    fn slot(&mut self, project: &Project, id: u64) -> Arc<OnceLock<FootprintPaths>> {
        if self.board.as_ptr() != Arc::as_ptr(&project.board)
            || self.components.as_ptr() != Arc::as_ptr(&project.components)
            || self.parameters.as_ptr() != Arc::as_ptr(&project.parameters)
            || self.name != project.name
        {
            self.board = Arc::downgrade(&project.board);
            self.components = Arc::downgrade(&project.components);
            self.parameters = Arc::downgrade(&project.parameters);
            self.name.clone_from(&project.name);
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
    /// The exact circle or arc that `points` samples.
    pub curve: Option<crate::library_graphics::Curve>,
}

/// Resolve the same bounded placement value for path generation and the artwork byte budget.
fn resolved_artwork_value<'a>(project: &Project, footprint: &super::Footprint, value: &'a str) -> std::borrow::Cow<'a, str> {
    if crate::parameters::needs_resolution(value) {
        let resolved = project.resolve_component_text(None, Some(footprint.component), value);
        if resolved.text.chars().count() <= 128 && !resolved.text.chars().any(char::is_control) {
            return std::borrow::Cow::Owned(resolved.text);
        }
    }
    std::borrow::Cow::Borrowed(value)
}

/// Expand variables for physical artwork while retaining the pinned originals for editing.
/// Values outside the physical text limits keep their authored expression.
#[allow(clippy::type_complexity)]
fn resolved_user_text<'a>(
    project: &Project,
    footprint: &super::Footprint,
    definition: &'a super::definition::FootprintDefinition,
) -> (std::borrow::Cow<'a, [super::user_artwork::Artwork]>, std::borrow::Cow<'a, [super::user_artwork::Field]>) {
    let expand = |raw: &str| {
        let resolved = project.resolve_component_text(None, Some(footprint.component), raw);
        if resolved.text.chars().count() <= 128 && !resolved.text.chars().any(char::is_control) { resolved.text } else { raw.to_owned() }
    };
    let mut artwork = std::borrow::Cow::Borrowed(definition.layer_artwork.as_slice());
    if definition.layer_artwork.iter().any(|item| matches!(item, super::user_artwork::Artwork::Text { text, .. } if matches!(&text.content, super::user_artwork::Content::Literal { value } if crate::parameters::needs_resolution(value)))) {
        artwork = std::borrow::Cow::Owned(definition.layer_artwork.iter()
        .map(|item| {
            let mut item = item.clone();
            if let super::user_artwork::Artwork::Text { text, .. } = &mut item
                && let super::user_artwork::Content::Literal { value } = &mut text.content
                && crate::parameters::needs_resolution(value)
            {
                *value = expand(value);
            }
            item
        })
        .collect());
    }
    let mut fields = std::borrow::Cow::Borrowed(definition.fields.as_slice());
    if definition.fields.iter().any(|field| crate::parameters::needs_resolution(&field.value)) {
        for field in fields.to_mut() {
            if crate::parameters::needs_resolution(&field.value) {
                field.value = expand(&field.value);
            }
        }
    }
    (artwork, fields)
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
            // Compare the parsed value so an uppercase spelling of the same board UUID
            // resolves; any other identity or malformed text stays a refusal.
            Some(id) => match uuid::Uuid::parse_str(id) {
                Ok(parsed) if parsed == default.board => Ok(default),
                _ => Err(crate::CommandError::NotFound("unknown board ID".to_owned())),
            },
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

    /// Read-only view of the project's defined net classes.
    pub fn net_classes(self) -> &'a crate::net_classes::Catalog {
        self.project.net_classes()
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

    /// The stored position of one canonical placement, without resolving its geometry.
    pub(crate) fn footprint_position(self, id: &str) -> Option<crate::schematic::Point> {
        self.placement(id).map(|footprint| footprint.reference_point())
    }

    /// Read the stored lock of a canonical placement without resolving geometry or net membership.
    /// Unknown IDs and noncanonical aliases return `None`.
    pub fn footprint_locked(self, id: &str) -> Option<bool> {
        self.placement(id).map(|footprint| footprint.locked)
    }

    /// Resolve one canonical placement ID, generating geometry only for that placement.
    /// Unknown IDs, other object kinds and noncanonical numeric aliases return `None`.
    pub fn footprint(self, id: &str) -> Option<FootprintView<'a>> {
        self.resolve_footprints(self.placement(id).into_iter(), ProjectionArtwork::All).next()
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
        let value = resolved_artwork_value(self.project, footprint, &value);
        let resolve = user_artwork_layers(self.project, footprint, definition);
        let (artwork, fields) = resolved_user_text(self.project, footprint, definition);
        super::user_artwork::text_bytes(&artwork, &fields, (reference, &value), |layer| resolve(layer).is_some())
    }

    /// Resolve canonical selected IDs in their set order, omitting unknown or unresolved IDs.
    /// The selection shares one accepted-net index instead of rebuilding it per placement.
    pub fn footprints_for_ids<'s>(self, ids: &'s BTreeSet<String>) -> impl Iterator<Item = FootprintView<'a>> + 's
    where
        'a: 's,
    {
        self.resolve_footprints(ids.iter().filter_map(move |id| self.placement(id)), ProjectionArtwork::All)
    }

    /// Resolve placements lazily without assuming starter-definition geometry. Each view
    /// includes the placement's stored `locked` flag, not an edit-permission decision.
    /// Accepted terminal membership is indexed once per traversal from this snapshot.
    pub fn footprints(self) -> impl Iterator<Item = FootprintView<'a>> {
        self.resolve_footprints(self.project.board.footprints().iter(), ProjectionArtwork::All)
    }

    /// Project physical pads, their owned copper artwork, and holes without technical graphics.
    pub(super) fn footprints_for_copper(self) -> impl Iterator<Item = FootprintView<'a>> {
        self.copper_of(self.project.board.footprints().iter())
    }

    /// [`Self::footprints_for_copper`] for some of this board's placements. They share one
    /// accepted-net index, which is not built when there are none.
    pub(crate) fn copper_of<'s>(self, placements: impl Iterator<Item = &'a super::Footprint> + 's) -> impl Iterator<Item = FootprintView<'a>> + 's
    where
        'a: 's,
    {
        self.resolve_footprints(placements, ProjectionArtwork::PadCopper)
    }

    /// Resolve a bounded placement range without constructing skipped footprint graphics.
    /// A resumable job retains its stable range and `index` under one immutable snapshot, so
    /// the accepted terminal index is built on the first batch and reused by the rest; an
    /// index built from another baseline is replaced, never consulted.
    pub(super) fn footprints_batch<'s>(
        self,
        index: &'s mut ProjectionIndex,
        start: usize,
        count: usize,
    ) -> impl Iterator<Item = FootprintView<'a>> + 's
    where
        'a: 's,
    {
        let placements = self.project.board.footprints();
        let baseline = self.project.board.baseline.as_ref().filter(|_| start < placements.len() && count > 0);
        if let Some(baseline) = baseline
            && !index.0.as_ref().is_some_and(|nets| nets.is_for(baseline))
        {
            index.0 = Some(Arc::new(baseline.terminal_nets()));
        }
        let index: &'s ProjectionIndex = index;
        let accepted = baseline.zip(index.0.as_deref()).map(|(baseline, nets)| (&**baseline, AcceptedTerminals::Kept(nets)));
        self.resolve_with(placements.iter().skip(start).take(count), accepted, ProjectionArtwork::All)
    }

    /// Resolve only the placements `keep` accepts, in board order, without constructing
    /// geometry or an accepted-net index for the rest. `keep` sees the authored placement only.
    pub(super) fn footprints_where<'s>(self, mut keep: impl FnMut(&super::Footprint) -> bool + 's) -> impl Iterator<Item = FootprintView<'a>> + 's
    where
        'a: 's,
    {
        self.resolve_footprints(self.project.board.footprints().iter().filter(move |footprint| keep(footprint)), ProjectionArtwork::All)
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
                    resolve_pad_stack_with_artwork(footprint, pad, &layers, ProjectionArtwork::PadCopper)
                        .is_some_and(|stack| stack.copper.into_iter().filter_map(|(_, land)| land).any(|land| bounds_meet(land.contour().bounds())))
                })
            })
        };
        self.resolve_footprints(self.project.board.footprints().iter().filter(meets), ProjectionArtwork::All)
    }

    /// Find a canonical placement without resolving geometry or accepted-net membership.
    pub(crate) fn placement(self, id: &str) -> Option<&'a super::Footprint> {
        let ordinal = crate::schematic::wiring::parse_id(id, "footprint-")?;
        if id != format!("footprint-{ordinal}") {
            return None;
        }
        self.project.board.placement(ordinal)
    }

    /// Resolve only supplied placements against one immutable accepted-net index. Empty or
    /// entirely unknown selections do no index work; missing logical/history records are omitted.
    /// Share one accepted terminal index across all projected placements.
    fn resolve_footprints<'s>(
        self,
        placements: impl Iterator<Item = &'a super::Footprint> + 's,
        artwork: ProjectionArtwork,
    ) -> impl Iterator<Item = FootprintView<'a>> + 's
    where
        'a: 's,
    {
        let mut placements = placements.peekable();
        let accepted = placements
            .peek()
            .and(self.project.board.baseline.as_deref())
            .map(|baseline| (baseline, AcceptedTerminals::Traversal(baseline.terminal_net_index())));
        self.resolve_with(placements, accepted, artwork)
    }

    /// Resolve one placement using a caller-supplied accepted terminal index, avoiding a
    /// synchronous whole-board baseline scan during cooperative edits.
    pub(super) fn resolve_footprint_with_accepted(
        self,
        footprint: &'a super::Footprint,
        accepted: Option<&BTreeMap<(u64, &'a str), usize>>,
    ) -> Option<FootprintView<'a>> {
        let accepted = self.project.board.baseline.as_deref().zip(accepted).map(|(baseline, index)| (baseline, AcceptedTerminals::Borrowed(index)));
        self.resolve_with(std::iter::once(footprint), accepted, ProjectionArtwork::All).next()
    }

    /// Resolve one physical definition pad's copper geometry (including overrides and padstack
    /// layers) without consulting board-wide net indices or generating footprint graphics.
    pub(super) fn resolve_copper_pad(
        self,
        footprint: &super::Footprint,
        definition: &super::definition::FootprintDefinition,
        pad: &super::definition::RectPad,
    ) -> Option<PadView> {
        let number = crate::schematic::PinNumber::new(&pad.number)?;
        let effective = footprint.pad_overrides.get(&pad.number).unwrap_or(pad);
        let center = footprint.point(pad.center);
        Some(self.resolve_pad_view(footprint, Some(definition), (number, center, Some(effective)), (None, None), ProjectionArtwork::PadCopper))
    }

    /// Merge pad-owned copper artwork onto one footprint's resolved copper pads without
    /// generating silkscreen graphics or rebuilding board-wide net indices.
    pub(super) fn attach_footprint_pad_copper(
        self,
        footprint: &super::Footprint,
        definition: &super::definition::FootprintDefinition,
        pads: &mut [PadView],
    ) -> Result<(), String> {
        let Some(reference) = footprint.reference_on(self.project) else { return Ok(()) };
        let value = footprint.display_value(self.project);
        let paths = user_graphics(self.project, footprint, Some(definition), reference, &value, ProjectionArtwork::PadCopper);
        attach_pad_copper_to_pads(reference, pads, &paths)
    }

    /// Resolve one pad's physical copper geometry and derived aperture stack.
    fn resolve_pad_view(
        self,
        footprint: &super::Footprint,
        definition: Option<&super::definition::FootprintDefinition>,
        (pad, center, physical): (crate::schematic::PinNumber, Point, Option<&super::definition::RectPad>),
        (net, net_membership): (Option<String>, Option<usize>),
        artwork: ProjectionArtwork,
    ) -> PadView {
        let copper = physical.map(|p| rectangle_points(footprint, p.center, p.width_nm, p.height_nm, p.rotation));
        let analytic = physical.and_then(|p| p.land().analytic_at(center, footprint.rotation, footprint.bottom));
        let copper_layers = physical.map(|pad| CopperLayers::resolve(self.setup(), pad.copper, footprint.bottom));
        let stack = physical
            .and_then(|physical| {
                let membership = copper_layers.as_ref()?;
                let stack = resolve_pad_stack_with_artwork(footprint, physical, membership, artwork);
                if matches!(artwork, ProjectionArtwork::PadCopper) {
                    return stack;
                }
                let definition = definition?;
                let authored = footprint.library_pad(Some(definition), physical).process;
                let process = authored.unwrap_or_default().inherit(definition.process.unwrap_or_default());
                with_derived_apertures(stack, footprint, physical, membership, process)
            })
            .map(Box::new);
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
            plated_slot: physical.and_then(|p| p.plated_slot).and_then(|slot| slot.resolve(center, footprint.rotation, footprint.bottom)),
            finished_hole: physical.and_then(|p| footprint.library_pad(definition, p).finished_hole),
            through_hole: physical.is_some_and(|p| p.copper == super::definition::CopperBinding::AllCopper),
            castellated: physical.is_some_and(|p| p.castellated),
            net,
            net_membership,
        }
    }

    /// Resolve placements against `accepted`, the baseline and its terminal index, or against
    /// live schematic membership when the board has no accepted baseline.
    fn resolve_with<'s>(
        self,
        placements: impl Iterator<Item = &'a super::Footprint> + 's,
        accepted: Option<(&'s super::update::Baseline, AcceptedTerminals<'s>)>,
        artwork: ProjectionArtwork,
    ) -> impl Iterator<Item = FootprintView<'a>> + 's
    where
        'a: 's,
    {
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
                    Some(super::pad_groups::jumper_sets(&definition.jumper_groups, |pad| index.net(footprint.component, pins.get(pad)?)))
                });
            let live = footprint.schematic_owner().filter(|_| accepted.is_none()).map(|owner| self.project.first_component_terminals(owner));
            #[cfg(test)]
            FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|count| count.set(count.get() + 1));
            let paths = match artwork {
                ProjectionArtwork::All => graphics(self.project, footprint, reference, &value),
                ProjectionArtwork::PadCopper => {
                    FootprintPaths { physical: Vec::new(), user: user_graphics(self.project, footprint, definition, reference, &value, artwork) }
                }
            };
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
                        let graph = || self.project.borrowed_electrical_connectivity();
                        let net_membership = pins
                            .get(pad.as_str())
                            .and_then(|&pin| {
                                if let Some((_, index)) = &accepted {
                                    index.net(footprint.component, pin)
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
                        self.resolve_pad_view(footprint, definition, (pad, center, physical), (net, net_membership), artwork)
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
                reference_appearance: super::reference::Resolved::new(
                    definition,
                    reference,
                    self.silkscreen(),
                    resolved_reference_text(self.project, footprint).as_ref(),
                ),
                pending_removal: footprint.pending_removal(self.project),
                bottom: footprint.bottom,
                locked: footprint.locked,
                pad_copper_error: None,
            };
            placed.pad_copper_error = attach_pad_copper(&mut placed).err();
            Some(placed)
        })
    }

    /// Resolve one placed footprint's 3D model metadata and composed world pose without reading STEP bytes.
    pub fn footprint_model(
        self,
        footprint_id: &str,
        catalog: Option<&crate::library::sources::Catalog>,
    ) -> Option<super::model_pose::ResolvedFootprintModel> {
        let numeric = footprint_id.strip_prefix("footprint-")?.parse::<u64>().ok()?;
        let footprint = self.project.board.footprints().iter().find(|f| f.id == numeric)?;
        Some(super::model_pose::resolve_footprint_model(self.project, footprint, catalog))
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
        placement.x_nm = view.position.x_nm;
        placement.y_nm = view.position.y_nm;
        placement.rotation = view.rotation;
        placement.bottom = view.bottom;
        placement.reference_text = view.reference_text.clone();
        reference_graphics(self.project, &placement, &view.reference, offset)
    }

    /// Project disposable user and technical artwork for a footprint at a preview pose, applying
    /// the board's text readability setting to live reference designators. The view must belong to
    /// this board.
    pub fn user_graphics_preview(self, view: &FootprintView<'_>) -> Vec<UserGraphicView> {
        let Some(id) = crate::schematic::wiring::parse_id(&view.id, "footprint-").filter(|_| view.board == self.target) else { return Vec::new() };
        let placements = self.project.board.footprints();
        let Ok(index) = placements.binary_search_by_key(&id, |footprint| footprint.id) else { return Vec::new() };
        let mut placement = placements[index].clone();
        placement.x_nm = view.position.x_nm;
        placement.y_nm = view.position.y_nm;
        placement.rotation = view.rotation;
        placement.bottom = view.bottom;
        let definition = self.project.board.definition_for(&placement);
        user_graphics(self.project, &placement, definition, &view.reference, &view.value, ProjectionArtwork::All)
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

/// Compile each pad's additional copper with its placed land before it reaches
/// routing, connectivity, clearance or fabrication. Keep original lands for apertures.
fn attach_pad_copper(placed: &mut FootprintView<'_>) -> Result<(), String> {
    attach_pad_copper_to_pads(&placed.reference, &mut placed.pads, &placed.user_graphics)
}

/// Unite pad-owned copper artwork with its owner's land on each layer and keep the original land
/// for apertures. Artwork without a pad owner is ignored. Every owner must be in `pads` and have
/// a land on the artwork's layer, and the union must be valid and form one connected region;
/// otherwise the error names `reference` and the pad. All unions are resolved before the first
/// write, so an error leaves `pads` unchanged.
fn attach_pad_copper_to_pads(reference: &str, pads: &mut [PadView], user_graphics: &[UserGraphicView]) -> Result<(), String> {
    use super::user_artwork::CopperOwner;

    let mut overlays = std::collections::BTreeMap::<_, Vec<_>>::new();
    for path in user_graphics {
        if let Some(CopperOwner::Pad { number }) = &path.copper_owner {
            overlays.entry((number.as_str(), path.layer)).or_default().push(path);
        }
    }
    let mut resolved = Vec::new();
    for ((number, layer), outlines) in overlays {
        let error = |reason: &str| format!("Copper artwork on {reference} pad {number}: {reason}");
        let index = pads.iter().position(|pad| pad.number == number).ok_or_else(|| error("the owner pad is missing."))?;
        let base = pads[index].copper_land_on(layer).ok_or_else(|| error("the owner pad has no land on this copper layer."))?;
        let united = base.copper_union(outlines.into_iter().map(|outline| outline.points.as_slice())).map_err(|e| error(&e))?;
        if united.region_count() != 1 {
            return Err(error("the artwork and pad land must form one connected copper region."));
        }
        let mut copper = base.clone();
        copper.analytic = Some(AnalyticLand::new(united));
        resolved.push((index, layer, base, copper));
    }
    for (index, layer, base, copper) in resolved {
        let stack = pads[index].stack.get_or_insert_with(Default::default);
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

#[derive(Clone, Copy)]
enum ProjectionArtwork {
    All,
    PadCopper,
}

/// Project owned paths to physical layers and retain their source ownership.
/// The pad-copper projection emits only pad-owned outlines without triangles or generated
/// profile paths. The full projection resolves bounded visible text and includes outline paths.
fn user_graphics(
    project: &Project,
    footprint: &super::Footprint,
    definition: Option<&super::definition::FootprintDefinition>,
    reference: &str,
    value: &str,
    artwork: ProjectionArtwork,
) -> Vec<UserGraphicView> {
    let Some(definition) = definition else { return Vec::new() };
    let resolve = user_artwork_layers(project, footprint, definition);
    if matches!(artwork, ProjectionArtwork::PadCopper) {
        use super::user_artwork::{Artwork, CopperOwner, LayerRef, copper_outline};
        return definition
            .layer_artwork
            .iter()
            .filter_map(|item| {
                let Artwork::Shape { layer: layer @ LayerRef::Copper { owner: owner @ CopperOwner::Pad { .. }, .. }, shape } = item else {
                    return None;
                };
                let layer = resolve(layer)?;
                let mut points = copper_outline(shape)?;
                if points.first() == points.last() {
                    points.pop();
                }
                Some(UserGraphicView {
                    curve: None,
                    layer,
                    copper_owner: Some(owner.clone()),
                    points: points.into_iter().map(|point| footprint.point(point)).collect(),
                    closed: true,
                    stroke_nm: 0,
                    triangles: Vec::new(),
                })
            })
            .collect();
    }
    let (artwork, fields) = resolved_user_text(project, footprint, definition);
    let value = resolved_artwork_value(project, footprint, value);
    let readability = super::user_artwork::PlacedReadability {
        footprint_rotation: footprint.rotation,
        bottom: footprint.bottom,
        policy: project.board.silkscreen.unwrap_or_default().text_readability,
    };
    let mut graphics: Vec<_> =
        super::user_artwork::placed_paths(&artwork, &fields, (reference, &value), readability, |layer| resolve(layer).is_some())
            .filter_map(|(local_layer, path)| {
                Some(UserGraphicView {
                    curve: path.curve.map(|curve| crate::library_graphics::Curve { center: footprint.point(curve.center), ..curve }),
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
            curve: None,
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

/// Cache only full artwork projections for identical immutable board/component inputs.
/// Copper-only callers bypass this cache. The short cache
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
        user: user_graphics(project, footprint, project.board.definition_for(footprint), reference, value, ProjectionArtwork::All),
    };
    if let Some(slot) = slot {
        let _ = slot.set(paths.clone());
    }
    paths
}

/// Generate paths only for a cold placement, a changed immutable input, or a poisoned cache.
/// Cached and uncached results use exactly the same physical silkscreen/reference geometry.
///
/// Each view carries the height of its source graphic: an outline rectangle or an artwork
/// path reports its own `height_band()` (the authored minimum/maximum, or the default band
/// from 0 mm up when none is stored) and sets `height_explicit` when either bound was
/// authored, even if it equals the default. Silkscreen paths and the generated reference
/// lettering from [`reference_graphics`] have no authored height, so they always get the
/// default band with `height_explicit` false. A placement whose definition is missing
/// yields no views.
fn build_graphics(project: &Project, footprint: &super::Footprint, reference: &str) -> Vec<GraphicView> {
    let Some(definition) = project.board.definition_for(footprint) else { return Vec::new() };
    let style = project.board.silkscreen.unwrap_or_default();
    let side = if footprint.bottom { super::setup::Side::Back } else { super::setup::Side::Front };
    let mut result: Vec<_> = definition
        .graphics
        .iter()
        .map(|g| GraphicView {
            curve: None,
            purpose: g.purpose,
            side,
            points: rectangle_points(footprint, g.center, g.width_nm, g.height_nm, g.rotation).to_vec(),
            stroke_nm: None,
            closed: true,
            exact: true,
            reference: false,
            height: g.height_band(),
            height_explicit: g.has_height(),
            triangles: Vec::new(),
        })
        .collect();
    for artwork in &definition.artwork {
        for mut points in artwork.graphic.paths() {
            // Triangulated in the local frame: the placement transform keeps vertex order.
            let triangles = artwork.fill_triangles(&points);
            if artwork.graphic.closed()
                && points.first() != points.last()
                && let Some(first) = points.first().copied()
            {
                points.push(first);
            }
            result.push(GraphicView {
                curve: artwork.graphic.curve().map(|curve| crate::library_graphics::Curve { center: footprint.point(curve.center), ..curve }),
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
                height: artwork.height_band(),
                height_explicit: artwork.has_height(),
                triangles,
            });
        }
    }
    result.extend(definition.silkscreen.iter().map(|path| GraphicView {
        curve: None,
        purpose: super::definition::GraphicPurpose::Silkscreen,
        side,
        points: path.points.iter().map(|&point| footprint.point(point)).collect(),
        stroke_nm: Some(style.stroke_width_nm),
        closed: path.closed,
        exact: false,
        reference: false,
        height: Default::default(),
        height_explicit: false,
        triangles: Vec::new(),
    }));
    result.extend(reference_graphics(project, footprint, reference, footprint.reference_offset.unwrap_or(super::DEFAULT_REFERENCE_OFFSET)));
    result
}

/// Resolve the printed override within the reference length limit for both paths and inspection.
fn resolved_reference_text(project: &Project, footprint: &super::Footprint) -> Option<super::reference::Text> {
    let mut appearance = footprint.reference_text.clone();
    if let Some(raw) = appearance.as_mut().and_then(|appearance| appearance.text.as_mut())
        && crate::parameters::needs_resolution(raw)
    {
        let resolved = project.resolve_component_text(None, Some(footprint.component), raw);
        if resolved.text.chars().count() <= 128 && !resolved.text.chars().any(char::is_control) {
            *raw = resolved.text;
        }
    }
    appearance
}

/// Place the complete generated lettering at the automatic anchor plus the library and placement offsets.
///
/// The lettering is generated, never authored, so every path gets the default height band
/// with `height_explicit` false. A placement whose definition is missing yields no paths.
fn reference_graphics(project: &Project, footprint: &super::Footprint, reference: &str, offset: Point) -> Vec<GraphicView> {
    let Some(definition) = project.board.definition_for(footprint) else { return Vec::new() };
    let appearance = resolved_reference_text(project, footprint);
    let style = project.board.silkscreen.unwrap_or_default();
    let stroke_nm = super::reference::Resolved::new(Some(definition), reference, style, appearance.as_ref()).size.stroke_width_nm;
    let side = if footprint.bottom { super::setup::Side::Back } else { super::setup::Side::Front };
    definition
        .reference_paths_placed(
            reference,
            style,
            offset,
            appearance.as_ref(),
            definition.pads.iter().map(|pad| footprint.pad_overrides.get(&pad.number).unwrap_or(pad)),
            footprint.rotation,
            footprint.bottom,
        )
        .into_iter()
        .map(|path| GraphicView {
            curve: None,
            purpose: super::definition::GraphicPurpose::Silkscreen,
            side,
            points: path.into_iter().map(|point| footprint.point(point)).collect(),
            stroke_nm: Some(stroke_nm),
            closed: false,
            exact: false,
            reference: true,
            height: Default::default(),
            height_explicit: false,
            triangles: Vec::new(),
        })
        .collect()
}

/// Resolve a physical pad's complete copper, mask and paste stack.
pub(super) fn resolve_pad_stack(
    footprint: &super::Footprint,
    pad: &super::definition::RectPad,
    membership: &CopperLayers,
) -> Option<ResolvedPadStack> {
    resolve_pad_stack_with_artwork(footprint, pad, membership, ProjectionArtwork::All)
}

/// Resolve explicit per-layer lands. Only the full projection resolves authored mask,
/// paste and window overrides.
fn resolve_pad_stack_with_artwork(
    footprint: &super::Footprint,
    pad: &super::definition::RectPad,
    membership: &CopperLayers,
    artwork: ProjectionArtwork,
) -> Option<ResolvedPadStack> {
    if let Some(stack) = &pad.pad_stack {
        let mut resolved = ResolvedPadStack::default();
        if let CopperLayers::Resolved { layers, .. } = membership {
            resolved.copper.extend(stack.copper.iter().filter_map(|entry| {
                let id = entry.layer.resolve(layers, footprint.bottom)?;
                Some((id, entry.feature.place_on(pad.center, footprint)))
            }));
        }
        if matches!(artwork, ProjectionArtwork::PadCopper) {
            return Some(resolved);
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

/// The accepted terminal index a resumable job keeps between footprint batches, so a bounded
/// projection builds it once per captured snapshot instead of once per batch.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProjectionIndex(Option<Arc<super::update::TerminalNets>>);

/// The accepted terminal index one projection reads: built for this traversal, or kept by a
/// resumable job across batches.
enum AcceptedTerminals<'s> {
    Traversal(BTreeMap<(u64, &'s str), usize>),
    Borrowed(&'s BTreeMap<(u64, &'s str), usize>),
    Kept(&'s super::update::TerminalNets),
}

impl AcceptedTerminals<'_> {
    /// The accepted net index of one component terminal.
    fn net(&self, component: u64, terminal: &str) -> Option<usize> {
        match self {
            Self::Traversal(index) => index.get(&(component, terminal)).copied(),
            Self::Borrowed(index) => index.get(&(component, terminal)).copied(),
            Self::Kept(nets) => nets.get(component, terminal),
        }
    }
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

    /// Batches that keep one index project exactly what one traversal does and build the index
    /// once; an empty batch builds nothing, and an index kept from another baseline is replaced.
    #[test]
    fn footprint_batches_share_one_kept_index() {
        let session = super::super::track::tests::routed_fixture();
        let project = session.snapshot().unwrap();
        let board = project.boards().next().unwrap();
        let whole: Vec<_> = board.footprints().collect();
        assert!(whole.len() > 2);
        let builds = &super::super::update::TERMINAL_NET_INDEX_BUILDS;
        builds.with(|count| count.set(0));
        let mut index = ProjectionIndex::default();
        let batched: Vec<_> = (0..whole.len()).flat_map(|start| board.footprints_batch(&mut index, start, 1).collect::<Vec<_>>()).collect();
        assert_eq!(builds.with(|count| count.get()), 1);
        assert_eq!(batched.len(), whole.len());
        for (actual, expected) in batched.iter().zip(&whole) {
            assert_eq!(actual.id, expected.id);
            assert_eq!(actual.pads, expected.pads);
            assert_eq!(actual.graphics, expected.graphics);
            assert_eq!(actual.reference, expected.reference);
        }
        assert_eq!(board.footprints_batch(&mut index, whole.len(), 32).count(), 0);
        assert_eq!(builds.with(|count| count.get()), 1);
        // An equal baseline in another allocation is another snapshot: its index is rebuilt.
        let mut other = (*project).clone();
        let board_mut = Arc::make_mut(&mut other.board);
        board_mut.baseline = board_mut.baseline.as_deref().cloned().map(Arc::new);
        let other_board = other.boards().next().unwrap();
        assert_eq!(other_board.footprints_batch(&mut index, 0, 1).count(), 1);
        assert_eq!(builds.with(|count| count.get()), 2);
    }

    /// A design check that projects one footprint per step builds the accepted terminal index
    /// as often as one that projects the whole board in a single step, and reports the same (#1173).
    #[test]
    fn batched_projection_builds_the_terminal_index_once() {
        let session = super::super::track::tests::routed_fixture();
        assert!(session.snapshot().unwrap().board.footprints.len() > 2);
        let builds = &super::super::update::TERMINAL_NET_INDEX_BUILDS;
        let run = |budget: usize| {
            let mut job = session.design_check_job(&json!({})).unwrap();
            builds.with(|count| count.set(0));
            for _ in 0..100_000 {
                if job.step(budget) {
                    return (builds.with(|count| count.get()), serde_json::to_value(job.take_report().unwrap()).unwrap());
                }
            }
            panic!("bounded small fixture did not complete");
        };
        let (single, whole) = run(100_000);
        let (batched, report) = run(1);
        assert_eq!(batched, single);
        assert_eq!(report, whole);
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
}
