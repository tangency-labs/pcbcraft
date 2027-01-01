//! Authored copper-zone intent on one or more copper layers. Outlines never participate in
//! conductive geometry; each layer is filled independently from the shared outline and settings.
use crate::{
    CommandError, Project, Session,
    nets::{ClassTarget, State},
    schematic::Point,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

pub mod reshape;

/// Create zone intent and promote an eligible net in one transaction.
pub const ADD_ZONE: &str = "pcb.add_zone";
/// Replace the addressed zone properties while retaining its UUID.
pub const SET_ZONE: &str = "pcb.set_zone";
/// Remove a nonempty set of addressed zone outlines atomically.
pub const DELETE_ZONES: &str = "pcb.delete_zones";
/// Independent limits bound authored storage, picking and polygon validation.
pub const MAX_ZONES: usize = 256;
/// Maximum distinct vertices in one implicitly closed polygon.
pub const MAX_POINTS: usize = 256;
/// Board-wide vertex budget, independent of the number of outlines.
pub const MAX_TOTAL_POINTS: usize = 8192;
/// Maximum copper layers on one zone, matching the board setup's copper-layer limit.
pub const MAX_LAYERS: usize = super::setup::MAX_COPPER;
/// Board-wide bound on filled zone layers (the sum of every zone's layer count), so a fill
/// never evaluates more than this many zone outlines across all layers.
pub const MAX_FILLED_LAYERS: usize = 4 * MAX_ZONES;
/// Bound saved island-removal intent to one square metre.
pub const MAX_ISLAND_AREA_NM2: u64 = 1_000_000_000_000_000_000;
/// Maximum inward pullback from the Board Outline for a generated or tied plane zone (100 mm).
pub const MAX_OUTLINE_PULLBACK_NM: i64 = 100_000_000;
/// Maximum polygon edges (each checked against all non-adjacent following edges) validated per
/// resumable work unit.
pub(crate) const ZONE_VALIDATION_EDGES_PER_UNIT: usize = 32;

#[cfg(test)]
thread_local! {
    static ZONE_EDGES_STEPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static OUTLINE_EDGES_CHECKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Return and reset the count of zone outline edges checked by [`ZoneValidationSteps::step`].
#[cfg(test)]
pub(crate) fn take_zone_edges_stepped() -> usize {
    ZONE_EDGES_STEPPED.with(|count| count.replace(0))
}

/// Count actual outline work, including any eager validation outside the stepped path.
#[cfg(test)]
pub(crate) fn take_outline_edges_checked() -> usize {
    OUTLINE_EDGES_CHECKED.with(|count| count.replace(0))
}

/// Future fill connection intent, without generating copper or spokes in this slice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Connection {
    #[default]
    Thermal,
    Solid,
    None,
}

/// Fill settings belong to authored intent even before the fill implementation exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub priority: u16,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "clearance")]
    pub clearance_nm: Option<i64>,
    pub thermal_gap_nm: i64,
    pub spoke_width_nm: i64,
    pub connection: Connection,
    pub min_island_area_nm2: u64,
    /// Remove filled islands that touch no pad, via or track of the zone's net.
    #[serde(default)]
    pub remove_unconnected_islands: bool,
    /// Minimum copper width of the fill in nanometres; 0 (also when absent, and omitted when
    /// saved) keeps every feature. When set, the fill drops necks, slivers and spikes narrower than
    /// this width, and islands with no part at least this wide.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub min_width_nm: i64,
    /// Remove only those unconnected islands whose area is below this many nm². Connected
    /// islands are kept whatever their size. Zero turns the limit off and is omitted when saved.
    /// [`Options::validate`] refuses a nonzero limit together with `remove_unconnected_islands`,
    /// which already removes every unconnected island.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub min_unconnected_island_area_nm2: u64,
    /// Fill with a grid of lines instead of solid copper; omitted when solid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hatch: Option<Hatch>,
}

/// The grid of a hatched fill. Two sets of parallel lines cross at right angles and leave square
/// openings. The zone's edge, every clearance and the zone's own pads keep a solid border one
/// line wide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hatch {
    pub line_width_nm: i64,
    /// Side of one opening.
    pub gap_nm: i64,
    /// Counterclockwise angle of the first set of lines, from 0 up to a quarter turn.
    #[serde(default)]
    pub angle_mdeg: i32,
}
/// Serde omits a disabled minimum width or unconnected-island area limit, so boards that do not
/// use them keep their bytes.
fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}
/// Omission inherits board clearance; explicit stored null is refused.
fn clearance<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<i64>, D::Error> {
    i64::deserialize(de).map(Some)
}
/// Minimum width of a new zone's fill: the built-in minimum track width. Without one, a fill keeps
/// slivers between clearances that nearly touch, which fabrication export refuses.
pub const DEFAULT_MIN_WIDTH_NM: i64 = 150_000;

impl Default for Options {
    fn default() -> Self {
        Self {
            priority: 0,
            clearance_nm: None,
            thermal_gap_nm: 300_000,
            spoke_width_nm: 300_000,
            connection: Connection::Thermal,
            min_island_area_nm2: 0,
            remove_unconnected_islands: false,
            min_width_nm: 0,
            min_unconnected_island_area_nm2: 0,
            hatch: None,
        }
    }
}
impl Options {
    /// The settings of a zone created without any: the defaults with a minimum width of
    /// [`DEFAULT_MIN_WIDTH_NM`]. An absent minimum width in saved or submitted settings is 0.
    pub fn new_zone() -> Self {
        Self { min_width_nm: DEFAULT_MIN_WIDTH_NM, ..Self::default() }
    }

    /// Refuse unbounded/unsupported fill intent before a transaction can publish it. Both island
    /// area limits are bounded by [`MAX_ISLAND_AREA_NM2`], and the unconnected-island area limit
    /// must be zero while `remove_unconnected_islands` removes every unconnected island.
    pub fn validate(&self) -> Result<(), String> {
        let dimension = |n: i64| (super::track::MIN_WIDTH_NM..=super::track::MAX_WIDTH_NM).contains(&n);
        if self.priority > 1000
            || self.clearance_nm.is_some_and(|n| !dimension(n))
            || !dimension(self.thermal_gap_nm)
            || !dimension(self.spoke_width_nm)
            || self.min_island_area_nm2 > MAX_ISLAND_AREA_NM2
            || self.min_unconnected_island_area_nm2 > MAX_ISLAND_AREA_NM2
            || (self.min_width_nm != 0 && !dimension(self.min_width_nm))
        {
            return Err(
                "Zone settings need priority 0–1000, dimensions 10000–10000000 nm, a minimum width of 0 or 10000–10000000 nm, and island area at most 1 m²."
                    .into(),
            );
        }
        if let Some(hatch) = self.hatch {
            if !dimension(hatch.line_width_nm) || !dimension(hatch.gap_nm) || !(0..90_000).contains(&hatch.angle_mdeg) {
                return Err("A hatched fill needs a line width and gap of 10000–10000000 nm and an angle from 0 to under 90 degrees.".into());
            }
            if hatch.line_width_nm < self.min_width_nm {
                return Err("The hatch lines are narrower than the zone's minimum copper width.".into());
            }
        }
        if self.remove_unconnected_islands && self.min_unconnected_island_area_nm2 > 0 {
            return Err("Zone settings remove every unconnected island, so the unconnected island area limit must be 0.".into());
        }
        Ok(())
    }

    /// Non-blocking advice about valid settings that probably do not do what the user wants.
    /// A thermal zone whose minimum width exceeds its own spoke width draws its spokes at the
    /// minimum width instead, so the fill differs from the authored spoke width. Pad and
    /// footprint spoke-width overrides are not consulted; the fill raises a narrower override
    /// the same way. Valid settings are still accepted; an empty list means nothing to report.
    pub fn warnings(&self) -> Vec<SettingWarning> {
        let mut found = Vec::new();
        if self.connection == Connection::Thermal && self.min_width_nm > self.spoke_width_nm {
            found.push(SettingWarning::MinWidthExceedsSpokeWidth);
        }
        found
    }
}

/// A stable reason code for a zone setting that is valid but probably unintended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingWarning {
    /// The minimum width is larger than the zone's own thermal spoke width, so the fill draws
    /// those spokes at the minimum width; a wider pad or footprint override keeps its width.
    MinWidthExceedsSpokeWidth,
}

impl SettingWarning {
    /// A short, human-readable explanation shown beside the setting and in fill inspection.
    pub fn message(self) -> &'static str {
        match self {
            Self::MinWidthExceedsSpokeWidth => {
                "Minimum copper width is larger than the zone's spoke width, so thermal spokes are drawn at the minimum width."
            }
        }
    }
}

/// Links a plane zone's outer outline to the Board Outline at a fixed inward pullback.
/// While present, any Board Outline edit regenerates this zone's outline in the same undo step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct OutlineTie {
    pub pullback_nm: i64,
}

// Both the command and native record require named fields, never a positional array.
impl<'de> Deserialize<'de> for OutlineTie {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct TieObject;
        impl<'de> serde::de::Visitor<'de> for TieObject {
            type Value = OutlineTie;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an outline_tie object with pullback_nm")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<OutlineTie, A::Error> {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Record {
                    pullback_nm: i64,
                }
                let Record { pullback_nm } = Record::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(OutlineTie { pullback_nm })
            }
        }
        de.deserialize_map(TieObject)
    }
}

impl OutlineTie {
    /// Reject negative or out-of-range pullback distances before publishing or saving.
    pub fn validate(self) -> Result<(), String> {
        if !(0..=MAX_OUTLINE_PULLBACK_NM).contains(&self.pullback_nm) {
            return Err(format!("Outline pullback must be from 0 to {MAX_OUTLINE_PULLBACK_NM} nm."));
        }
        Ok(())
    }
}

/// A closed, implicitly joined simple polygon attached to a persistent net and one or more
/// copper layers. Every layer shares the outline, net and settings and is filled on its own.
///
/// The record is stored with a single `layer` when the zone has one layer, exactly as before
/// multi-layer zones existed, and with a `layers` list only when it has several.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ZoneRecord", into = "ZoneRecord")]
pub struct Zone {
    pub id: Uuid,
    /// Distinct copper layers in ascending UUID order; never empty once validated.
    pub layers: Vec<Uuid>,
    pub net: Uuid,
    pub points: Vec<Point>,
    pub holes: Vec<Vec<Point>>,
    pub options: Options,
    /// When present, keeps this zone's outer outline tied to the Board Outline with `pullback_nm`.
    pub outline_tie: Option<OutlineTie>,
}

/// Stored and inspected form of [`Zone`]. Exactly one of `layer` and `layers` is present;
/// `layers` holds at least two layers, so a one-layer zone has a single encoding.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoneRecord {
    id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "explicit")]
    layer: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "explicit")]
    layers: Option<Vec<Uuid>>,
    net: Uuid,
    points: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    holes: Vec<Vec<Point>>,
    options: Options,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "explicit")]
    outline_tie: Option<OutlineTie>,
}

/// Omission means absent; an explicit null is refused rather than read as an alternate encoding.
fn explicit<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

impl TryFrom<ZoneRecord> for Zone {
    type Error = String;
    /// Refuse a record with both or neither layer fields, or a `layers` list of fewer than two.
    /// Layer order, uniqueness and board membership are checked by zone validation.
    fn try_from(record: ZoneRecord) -> Result<Self, String> {
        let layers = match (record.layer, record.layers) {
            (Some(layer), None) => vec![layer],
            (None, Some(layers)) if layers.len() >= 2 => layers,
            (None, Some(_)) => return Err("A zone layers list needs at least two copper layers; one layer is stored as layer.".into()),
            _ => return Err("A zone needs exactly one of layer or layers.".into()),
        };
        Ok(Self {
            id: record.id,
            layers,
            net: record.net,
            points: record.points,
            holes: record.holes,
            options: record.options,
            outline_tie: record.outline_tie,
        })
    }
}

impl From<Zone> for ZoneRecord {
    /// Write one layer as `layer` and several as `layers`, keeping one-layer zones byte-identical
    /// to records written before multi-layer zones.
    fn from(zone: Zone) -> Self {
        let (layer, layers) = match zone.layers.as_slice() {
            [layer] => (Some(*layer), None),
            _ => (None, Some(zone.layers)),
        };
        Self {
            id: zone.id,
            layer,
            layers,
            net: zone.net,
            points: zone.points,
            holes: zone.holes,
            options: zone.options,
            outline_tie: zone.outline_tie,
        }
    }
}

impl Zone {
    /// Whether the zone is filled on `layer`.
    pub fn on_layer(&self, layer: Uuid) -> bool {
        self.layers.contains(&layer)
    }

    /// Inspection form: the stored record plus a `layers` list that is always present, so
    /// clients can read every zone the same way. A one-layer zone also keeps its `layer` field.
    pub fn inspect(&self) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        value["layers"] = json!(self.layers);
        value
    }

    /// Whether `at` lies in the authored zone, including the outer edge and excluding cutouts
    /// and their edges. The test uses exact integer arithmetic.
    pub fn contains(&self, at: Point) -> bool {
        outline_contains(&self.points, at) && !self.holes.iter().any(|hole| outline_contains(hole, at))
    }
}

/// Count crossings of a ray toward +x, including points on the outline itself.
fn outline_contains(points: &[Point], at: Point) -> bool {
    let mut inside = false;
    for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)) {
        let side = orient(a, b, at);
        if side == 0 && (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&at.x_nm) && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&at.y_nm) {
            return true;
        }
        if (a.y_nm > at.y_nm) != (b.y_nm > at.y_nm) && ((b.y_nm > a.y_nm && side > 0) || (b.y_nm < a.y_nm && side < 0)) {
            inside = !inside;
        }
    }
    inside
}

/// A board-local rule area that excludes derived zone copper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PourKeepout {
    pub name: String,
    pub layers: Vec<Uuid>,
    pub points: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holes: Vec<Vec<Point>>,
}

pub(crate) const MAX_POUR_KEEPOUTS: usize = 64;

/// Validate persisted rule areas before refill or writing a board document.
pub(crate) fn validate_pour_keepouts(project: &Project) -> Result<(), String> {
    let mut checks = PourKeepoutSteps::default();
    while !checks.step(project)? {}
    Ok(())
}

/// Advance through authored rule areas without validating the entire board in one Save or edit step.
#[derive(Default)]
pub(crate) struct PourKeepoutSteps {
    area: usize,
    ring: usize,
    edge: usize,
    twice_area: i128,
    points: usize,
    copper: Option<BTreeSet<Uuid>>,
}

impl PourKeepoutSteps {
    /// Check at most one edge batch, or verify the planar topology of one area whose rings passed.
    pub(crate) fn step(&mut self, project: &Project) -> Result<bool, String> {
        let keepouts = &project.board.pour_keepouts;
        let Some(area) = keepouts.get(self.area) else { return Ok(true) };
        if keepouts.len() > MAX_POUR_KEEPOUTS {
            return Err("Copper pour keepout resource limit exceeded.".into());
        }
        if self.ring == 0 && self.edge == 0 {
            let setup = project.board.setup.as_ref().ok_or("Copper pour keepouts require a board setup.")?;
            let copper = self.copper.get_or_insert_with(|| setup.copper_stack().map(|layer| layer.layer).collect());
            if area.name.len() > 512
                || area.name.trim().is_empty()
                || area.layers.is_empty()
                || area.layers.len() > copper.len()
                || area.layers.iter().copied().collect::<BTreeSet<_>>().len() != area.layers.len()
                || area.layers.iter().any(|layer| !copper.contains(layer))
            {
                return Err("A copper pour keepout needs a bounded name and distinct copper layers.".into());
            }
            if area.holes.len() > MAX_POINTS / 3 || area.holes.iter().fold(area.points.len(), |n, h| n.saturating_add(h.len())) > MAX_POINTS {
                return Err("A zone's exterior and holes may contain up to 256 vertices in total.".into());
            }
            self.points += area.points.len() + area.holes.iter().map(Vec::len).sum::<usize>();
            if self.points > MAX_TOTAL_POINTS {
                return Err("Copper pour keepout resource limit exceeded.".into());
            }
        }
        let ring = if self.ring == 0 { Some(&area.points) } else { area.holes.get(self.ring - 1) };
        if let Some(ring) = ring {
            if self.edge == 0 {
                validate_outline_vertices(ring)?;
            }
            let end = (self.edge + ZONE_VALIDATION_EDGES_PER_UNIT).min(ring.len());
            validate_outline_edges(ring, self.edge, end, &mut self.twice_area)?;
            self.edge = end;
            if end == ring.len() {
                nonzero_area(self.twice_area)?;
                self.edge = 0;
                self.twice_area = 0;
                self.ring += 1;
            }
            return Ok(false);
        }
        validate_holes_topology(&area.points, &area.holes)?;
        self.area += 1;
        self.ring = 0;
        Ok(self.area == keepouts.len())
    }
}

/// Integer orientation avoids floating-point tolerance and overflow at coordinate limits.
fn orient(a: Point, b: Point, c: Point) -> i128 {
    (b.x_nm as i128 - a.x_nm as i128) * (c.y_nm as i128 - a.y_nm as i128) - (b.y_nm as i128 - a.y_nm as i128) * (c.x_nm as i128 - a.x_nm as i128)
}
/// Closed segments intersect on crossings, collinear overlap or endpoint touches.
fn intersects(a: Point, b: Point, c: Point, d: Point) -> bool {
    let inside = |p: Point, x: Point, y: Point| {
        (x.x_nm.min(y.x_nm)..=x.x_nm.max(y.x_nm)).contains(&p.x_nm) && (x.y_nm.min(y.y_nm)..=x.y_nm.max(y.y_nm)).contains(&p.y_nm)
    };
    let (ac, ad, ca, cb) = (orient(a, b, c), orient(a, b, d), orient(c, d, a), orient(c, d, b));
    (ac == 0 && inside(c, a, b))
        || (ad == 0 && inside(d, a, b))
        || (ca == 0 && inside(a, c, d))
        || (cb == 0 && inside(b, c, d))
        || (ac.signum() != ad.signum() && ca.signum() != cb.signum())
}
/// Verify that an outline has 3–256 distinct in-bounds vertices before checking edges.
fn validate_outline_vertices(points: &[Point]) -> Result<(), String> {
    if !(3..=MAX_POINTS).contains(&points.len())
        || points.iter().any(|p| !crate::wire::valid_point(p))
        || points.iter().map(|p| (p.x_nm, p.y_nm)).collect::<BTreeSet<_>>().len() != points.len()
    {
        return Err("A zone needs 3–256 distinct bounded vertices; closure is implicit.".into());
    }
    Ok(())
}
/// Check outline edges `start..end` against all non-adjacent following edges while accumulating
/// twice the signed polygon area.
fn validate_outline_edges(points: &[Point], start: usize, end: usize, area: &mut i128) -> Result<(), String> {
    #[cfg(test)]
    OUTLINE_EDGES_CHECKED.with(|count| count.set(count.get() + (end - start)));
    let count = points.len();
    for i in start..end {
        let (a, b) = (points[i], points[(i + 1) % count]);
        *area += a.x_nm as i128 * b.y_nm as i128 - b.x_nm as i128 * a.y_nm as i128;
        for j in i + 1..count {
            if j == i + 1 || (i == 0 && j == count - 1) {
                continue;
            }
            if intersects(a, b, points[j], points[(j + 1) % count]) {
                return Err("Zone outlines cannot intersect or touch themselves.".into());
            }
        }
    }
    Ok(())
}
/// Smallest area, in square nanometres, that a new or changed zone outline or hole may enclose.
/// The planar kernel cannot build a face from a loop only a few nanometres across, and one such
/// zone would make the whole board's fill unavailable. Stored rings below it still open, so the
/// board can be repaired; [`refuse_small_rings`] checks an edit.
pub const MIN_AREA_NM2: i128 = 1_000_000;

/// Refuse a ring whose accumulated twice-signed area, from [`validate_outline_edges`], is zero.
fn nonzero_area(twice_area: i128) -> Result<(), String> {
    if twice_area == 0 { Err("A zone must enclose a nonzero area.".into()) } else { Ok(()) }
}

/// Refuse a ring whose accumulated twice-signed area, from [`validate_outline_edges`], is zero or
/// encloses less than [`MIN_AREA_NM2`].
fn enclosed_area(twice_area: i128) -> Result<(), String> {
    nonzero_area(twice_area)?;
    if twice_area.abs() < 2 * MIN_AREA_NM2 {
        Err("A zone outline must enclose at least 1 µm²; this one is too small to fill.".into())
    } else {
        Ok(())
    }
}

/// Twice the signed area of a closed ring of bounded vertices.
fn twice_signed_area(ring: &[Point]) -> i128 {
    (0..ring.len())
        .map(|i| (ring[i], ring[(i + 1) % ring.len()]))
        .map(|(a, b)| i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm))
        .sum()
}

/// Refuse an edit that gives a zone an outline or hole smaller than [`MIN_AREA_NM2`]. A ring
/// that `before` already holds is left alone, whichever zone holds it now: a board saved
/// without the minimum takes other edits and can be repaired zone by zone.
///
/// # Errors
///
/// Names the zone and the ring rule.
pub(crate) fn refuse_small_rings(before: &super::Board, after: &super::Board) -> Result<(), String> {
    for zone in &after.zones {
        for ring in std::iter::once(&zone.points).chain(&zone.holes) {
            if let Err(why) = enclosed_area(twice_signed_area(ring))
                && !before.zones.iter().any(|earlier| earlier.points == *ring || earlier.holes.contains(ring))
            {
                return Err(format!("Zone {}: {why}", zone.id));
            }
        }
    }
    Ok(())
}

/// Remove the holes that leave out less than [`MIN_AREA_NM2`], and return how many there were.
/// Import uses this so that a negligible hole cannot cost the whole area around it. A hole
/// counts by its own area when it is a simple polygon, else by its bounding box, so a larger
/// invalid hole stays and is refused.
pub(crate) fn drop_negligible_holes(holes: &mut Vec<Vec<Point>>) -> usize {
    let extent = |values: &mut dyn Iterator<Item = i64>| {
        values
            .fold(None, |range: Option<(i64, i64)>, value| Some(range.map_or((value, value), |(low, high)| (low.min(value), high.max(value)))))
            .map_or(0, |(low, high)| i128::from(high) - i128::from(low))
    };
    let before = holes.len();
    holes.retain(|ring| {
        let area = if validate_simple_polygon(ring).is_ok() {
            twice_signed_area(ring).abs() / 2
        } else {
            extent(&mut ring.iter().map(|point| point.x_nm)) * extent(&mut ring.iter().map(|point| point.y_nm))
        };
        area >= MIN_AREA_NM2
    });
    before - holes.len()
}

/// Require at least three distinct bounded vertices, an area of at least [`MIN_AREA_NM2`] and no
/// crossing/touching edges: a zone outline, hole or other copper-area ring.
pub fn validate_outline(points: &[Point]) -> Result<(), String> {
    validate_outline_vertices(points)?;
    let mut area = 0i128;
    validate_outline_edges(points, 0, points.len(), &mut area)?;
    enclosed_area(area)
}
/// Require a simple polygon with at least three distinct bounded vertices, nonzero area and no
/// crossing/touching edges, without the zone minimum area; for drawn outlines such as component
/// outlines in fabrication output.
pub fn validate_simple_polygon(points: &[Point]) -> Result<(), String> {
    validate_outline_vertices(points)?;
    let mut area = 0i128;
    validate_outline_edges(points, 0, points.len(), &mut area)?;
    nonzero_area(area)
}
/// Total authored vertices across a zone's exterior outline and any enclosed holes.
fn zone_point_count(zone: &Zone) -> usize {
    zone.holes.iter().fold(zone.points.len(), |total, ring| total.saturating_add(ring.len()))
}
/// Verify that pre-validated hole rings lie strictly inside the pre-validated exterior, stay
/// disjoint, and do not enclose one another, returning the corresponding planar material.
fn validate_holes_topology(points: &[Point], holes: &[Vec<Point>]) -> Result<pcbcraft_geometry::planar::Regions, String> {
    use pcbcraft_geometry::{
        planar::Regions,
        substrate::{BoardPoint, OutlinePath, planar_outline},
    };
    let outer = Regions::polygon(&points.iter().map(|p| [p.x_nm, p.y_nm]).collect::<Vec<_>>()).map_err(|e| e.to_string())?;
    if holes.is_empty() {
        return Ok(outer);
    }
    for hole in holes {
        let start = hole[0];
        if outer.contains([start.x_nm, start.y_nm]).map_err(|e| e.to_string())? != Some(true) {
            return Err(if crosses(points, hole) { HOLES_CROSS } else { "Zone holes must be strictly inside the exterior." }.into());
        }
    }
    let paths = std::iter::once(points)
        .chain(holes.iter().map(Vec::as_slice))
        .map(|ring| OutlinePath { points: ring.iter().map(|p| BoardPoint([p.x_nm, p.y_nm])).collect(), closed: true })
        .collect::<Vec<_>>();
    let material = planar_outline(&paths).map_err(|error| hole_refusal(points, holes, error))?;
    let boundaries = material.boundaries().map_err(|e| e.to_string())?;
    if boundaries.len() != 1 || boundaries[0].holes.len() != holes.len() {
        return Err("Zone holes must be separate and cannot enclose one another.".into());
    }
    Ok(material)
}
/// Validate a new exterior and its holes, with the minimum area, and build their planar material.
pub(crate) fn material(points: &[Point], holes: &[Vec<Point>]) -> Result<pcbcraft_geometry::planar::Regions, String> {
    ring_material(points, holes, validate_outline)
}

/// Build the planar material of stored rings, or of rings projected from authored ones such as a
/// placed footprint's rule area. A stored ring may predate [`MIN_AREA_NM2`], and placement rounds
/// vertices to whole nanometres, which can take a ring slightly below it, so only the
/// simple-polygon and topology rules apply here.
pub(crate) fn projected_material(points: &[Point], holes: &[Vec<Point>]) -> Result<pcbcraft_geometry::planar::Regions, String> {
    ring_material(points, holes, validate_simple_polygon)
}

/// Check the vertex budget and each ring with `ring`, then the holes' topology, and build the
/// planar material.
fn ring_material(
    points: &[Point],
    holes: &[Vec<Point>],
    ring: fn(&[Point]) -> Result<(), String>,
) -> Result<pcbcraft_geometry::planar::Regions, String> {
    if holes.iter().fold(points.len(), |total, ring| total.saturating_add(ring.len())) > MAX_POINTS {
        return Err("A zone's exterior and holes may contain up to 256 vertices in total.".into());
    }
    ring(points)?;
    for hole in holes {
        ring(hole)?;
    }
    validate_holes_topology(points, holes)
}

/// Check whether one ordinary addition fits the board's authored zone, point and zone-layer
/// budgets. This is useful before allocating the native UUID in a reviewed creation workflow;
/// the limits are the same ones commit validation enforces, so a board one entry below a
/// limit still admits the addition and a board at the limit refuses before any allocation.
pub(super) fn validate_addition_capacity(existing: &[Zone], points: usize, layers: usize) -> Result<(), String> {
    let count = existing.iter().fold(points, |total, zone| total + point_count(zone));
    let filled: usize = existing.iter().map(|zone| zone.layers.len()).sum();
    if existing.len() >= MAX_ZONES || count > MAX_TOTAL_POINTS || layers > MAX_LAYERS || filled + layers > MAX_FILLED_LAYERS {
        return Err("Zone resource limit exceeded.".into());
    }
    Ok(())
}

/// Count every authored vertex, including the hole rings.
fn point_count(zone: &Zone) -> usize {
    zone.points.len() + zone.holes.iter().map(Vec::len).sum::<usize>()
}

/// The refusal for zone holes that cross or touch each other or the zone edge.
const HOLES_CROSS: &str = "Zone holes cannot cross or touch each other or the zone edge.";

/// Whether an edge of `hole` crosses or touches an edge of the exterior `points`, so a hole
/// that starts outside the zone is told apart from one lying wholly outside it. Only used on
/// the refusal path, so it compares every pair of edges.
fn crosses(points: &[Point], hole: &[Point]) -> bool {
    let (outer, inner) = (edges(points), edges(hole));
    outer.iter().any(|&(a, b)| inner.iter().any(|&(c, d)| intersects(a, b, c, d)))
}

/// The closed edges of a ring, from each vertex to the next.
fn edges(ring: &[Point]) -> Vec<(Point, Point)> {
    (0..ring.len()).map(|i| (ring[i], ring[(i + 1) % ring.len()])).collect()
}

/// Word a planar-outline refusal for zone holes. Each ring was validated on its own before
/// assembly, so when two rings cross or touch, that is the reason given; any other failure,
/// such as a hole whose area is too small for the geometry kernel to orient, keeps the
/// geometry reason without its code. Only runs on the refusal path, so it compares every pair
/// of edges of different rings.
fn hole_refusal(points: &[Point], holes: &[Vec<Point>], error: pcbcraft_geometry::GeometryError) -> String {
    let rings: Vec<&[Point]> = std::iter::once(points).chain(holes.iter().map(Vec::as_slice)).collect();
    let crossing = (0..rings.len()).any(|i| (i + 1..rings.len()).any(|j| crosses(rings[i], rings[j])));
    if error.code() == pcbcraft_geometry::ErrorCode::InvalidParams && crossing {
        HOLES_CROSS.into()
    } else {
        format!("Zone holes could not be built: {}", error.message())
    }
}

/// Validate all authored records against this physical board; inactive net identities remain inspectable.
pub(crate) fn validate(project: &Project) -> Result<(), String> {
    let mut check = ZoneValidation::default();
    check.check_count(project)?;
    for zone in &project.board.zones {
        check.row(project, zone)?;
    }
    Ok(())
}

/// Retain cross-row zone resource and identity checks between native writer batches.
#[derive(Default)]
pub(crate) struct ZoneValidation {
    points: usize,
    layers: usize,
    ids: BTreeSet<Uuid>,
}

impl ZoneValidation {
    /// Reject excessive zone counts before visiting any polygon.
    pub(crate) fn check_count(&self, project: &Project) -> Result<(), String> {
        if project.board.zones.len() > MAX_ZONES {
            return Err("Zone resource limit exceeded.".into());
        }
        Ok(())
    }

    /// Check one zone's electrical owner, shape and cumulative point contribution.
    pub(crate) fn row(&mut self, project: &Project, z: &Zone) -> Result<(), String> {
        self.owner(project, z)?;
        if z.holes.is_empty() { validate_simple_polygon(&z.points) } else { projected_material(&z.points, &z.holes).map(|_| ()) }
    }

    /// Check one zone's cumulative point and layer contribution, identity, net, copper layers
    /// (nonempty, distinct, ascending and all copper on this board) and options,
    /// leaving its outline and holes to [`validate_simple_polygon`], [`projected_material`] or [`ZoneValidationSteps`].
    fn owner(&mut self, project: &Project, z: &Zone) -> Result<(), String> {
        self.points = self.points.saturating_add(zone_point_count(z));
        if self.points > MAX_TOTAL_POINTS {
            return Err("Zone resource limit exceeded.".into());
        }
        if z.id.is_nil() || !self.ids.insert(z.id) || !project.net_registry.has_canonical_record(z.net) {
            return Err("Zone has a duplicate/nil identity or unregistered net.".into());
        }
        self.layers = self.layers.saturating_add(z.layers.len());
        if z.layers.len() > MAX_LAYERS || self.layers > MAX_FILLED_LAYERS {
            return Err("Zone resource limit exceeded.".into());
        }
        if z.layers.is_empty() || !z.layers.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err("Zone needs distinct copper layers in ascending UUID order.".into());
        }
        let copper = |layer: Uuid| {
            project.board.setup.as_ref().is_some_and(|s| s.layers().iter().any(|l| l.id == layer && l.purpose == super::setup::LayerPurpose::Copper))
        };
        if !z.layers.iter().all(|layer| copper(*layer)) {
            return Err("Zone needs a copper layer on its board.".into());
        }
        if let Some(tie) = z.outline_tie {
            tie.validate()?;
            if !z.holes.is_empty() {
                return Err("A zone tied to the Board Outline cannot carry authored holes.".into());
            }
        }
        z.options.validate()
    }
}

/// Work units required to validate one polygon ring: at least one unit, plus one per
/// [`ZONE_VALIDATION_EDGES_PER_UNIT`] outline edges.
fn ring_validation_units(points: &[Point]) -> usize {
    points.len().div_ceil(ZONE_VALIDATION_EDGES_PER_UNIT).max(1)
}
/// Work units required to validate one zone: batched exterior edges, plus batched hole edges
/// and one hole-topology check when holes are present.
fn zone_validation_units(zone: &Zone) -> usize {
    let exterior = ring_validation_units(&zone.points);
    if zone.holes.is_empty() {
        return exterior;
    }
    zone.holes.iter().fold(exterior, |acc, hole| acc.saturating_add(ring_validation_units(hole))).saturating_add(1)
}
/// Resumable validator for a board's authored copper zones.
///
/// Enforces the board-wide zone and total-vertex limits once at startup, then applies the
/// [`ZoneValidation`] row checks to each zone and validates its exterior and hole outlines in
/// bounded batches of at most [`ZONE_VALIDATION_EDGES_PER_UNIT`] polygon edges per work unit,
/// followed by hole containment and planar topology when holes are present. Dropping the validator
/// mid-run cancels cleanly with no side effects.
pub(crate) struct ZoneValidationSteps {
    checked_limits: bool,
    zone_cursor: usize,
    ring_cursor: usize,
    edge_cursor: usize,
    area: i128,
    rows: ZoneValidation,
}
#[cfg(test)]
thread_local! {
    /// Walks of every zone by [`ZoneValidationSteps::total`] on this test thread.
    pub(crate) static ZONE_TOTAL_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
impl ZoneValidationSteps {
    /// Start before checking board-wide limits and the first zone.
    pub(crate) fn new() -> Self {
        Self { checked_limits: false, zone_cursor: 0, ring_cursor: 0, edge_cursor: 0, area: 0, rows: ZoneValidation::default() }
    }
    /// Work units required to validate every zone on the board (zero when no zones exist).
    pub(crate) fn total(project: &Project) -> usize {
        #[cfg(test)]
        ZONE_TOTAL_WALKS.set(ZONE_TOTAL_WALKS.get() + 1);
        project.board.zones.iter().fold(0usize, |acc, zone| acc.saturating_add(zone_validation_units(zone)))
    }
    /// Advance at most `budget` zone-validation units, decrementing it by the units completed.
    /// Returns `Ok(true)` once every zone on the board has passed validation.
    pub(crate) fn step(&mut self, project: &Project, budget: &mut usize) -> Result<bool, String> {
        let zones = &project.board.zones;
        if zones.is_empty() {
            return Ok(true);
        }
        if !self.checked_limits {
            if *budget == 0 {
                return Ok(false);
            }
            self.rows.check_count(project)?;
            if zones.iter().fold(0usize, |acc, z| acc.saturating_add(zone_point_count(z))) > MAX_TOTAL_POINTS {
                return Err("Zone resource limit exceeded.".into());
            }
            self.checked_limits = true;
        }
        while self.zone_cursor < zones.len() {
            if *budget == 0 {
                return Ok(false);
            }
            let z = &zones[self.zone_cursor];
            if self.ring_cursor == 0 {
                if self.edge_cursor == 0 {
                    self.rows.owner(project, z)?;
                    if !z.holes.is_empty() && zone_point_count(z) > MAX_POINTS {
                        return Err("A zone's exterior and holes may contain up to 256 vertices in total.".into());
                    }
                    validate_outline_vertices(&z.points)?;
                    self.area = 0;
                }
                let end = self.edge_cursor.saturating_add(ZONE_VALIDATION_EDGES_PER_UNIT).min(z.points.len());
                #[cfg(test)]
                ZONE_EDGES_STEPPED.with(|count| count.set(count.get() + end.saturating_sub(self.edge_cursor)));
                validate_outline_edges(&z.points, self.edge_cursor, end, &mut self.area)?;
                *budget -= 1;
                self.edge_cursor = end;
                if self.edge_cursor == z.points.len() {
                    nonzero_area(self.area)?;
                    self.edge_cursor = 0;
                    self.area = 0;
                    if z.holes.is_empty() {
                        self.zone_cursor += 1;
                    } else {
                        self.ring_cursor = 1;
                    }
                }
            } else if let Some(hole) = z.holes.get(self.ring_cursor - 1) {
                if self.edge_cursor == 0 {
                    validate_outline_vertices(hole)?;
                    self.area = 0;
                }
                let end = self.edge_cursor.saturating_add(ZONE_VALIDATION_EDGES_PER_UNIT).min(hole.len());
                #[cfg(test)]
                ZONE_EDGES_STEPPED.with(|count| count.set(count.get() + end.saturating_sub(self.edge_cursor)));
                validate_outline_edges(hole, self.edge_cursor, end, &mut self.area)?;
                *budget -= 1;
                self.edge_cursor = end;
                if self.edge_cursor == hole.len() {
                    nonzero_area(self.area)?;
                    self.ring_cursor += 1;
                    self.edge_cursor = 0;
                    self.area = 0;
                }
            } else {
                validate_holes_topology(&z.points, &z.holes)?;
                *budget -= 1;
                self.zone_cursor += 1;
                self.ring_cursor = 0;
                self.edge_cursor = 0;
                self.area = 0;
            }
        }
        Ok(true)
    }
}
impl Project {
    /// Report a zone net's registry state. The edit that retires a net moves its zones to a
    /// unique recorded successor (see `Project::reconcile_nets`); ambiguous, removed and older
    /// historical identities stay on the zone and are reported here rather than guessed.
    pub fn zone_net_state(&self, net: Uuid) -> &'static str {
        let records = &self.net_registry.records;
        let state = records.binary_search_by_key(&net, |record| record.id).ok().map(|index| &records[index].state);
        match state {
            Some(State::Active {}) => "active",
            Some(State::Ambiguous { .. }) => "ambiguous",
            Some(State::Retired { .. }) => "retired",
            None => "missing",
        }
    }
    /// Inspect authored outlines plus current identity status; inspection never promotes nets.
    /// `effective_thermal` reports the connection, thermal gap and spoke width pads without
    /// their own override receive, with the zone or net class each comes from.
    pub fn inspect_zones(&self) -> Value {
        json!(
            self.board
                .zones
                .iter()
                .map(|zone| {
                    let mut value = zone.inspect();
                    value["net_state"] = json!(self.zone_net_state(zone.net));
                    value["effective_thermal"] = self.zone_thermal(zone).map_or(Value::Null, |thermal| json!(thermal));
                    value
                })
                .collect::<Vec<_>>()
        )
    }
}
impl<'a> super::view::BoardView<'a> {
    /// Borrow stored outlines; no fill, copper membership or derived netlist is added.
    pub fn zones(self) -> &'a [Zone] {
        &self.project().board.zones
    }
    /// Borrow the board's authored exclusions for derived copper pours.
    pub fn pour_keepouts(self) -> &'a [PourKeepout] {
        &self.project().board.pour_keepouts
    }
    /// Inspect the board-owned current net choices without allocating identities.
    pub fn inspect_zone_nets(self) -> Result<Value, String> {
        self.project().inspect_net_registry()
    }
    /// Report unresolved identity status for the addressed board's zone inspector.
    pub fn zone_net_state(self, net: Uuid) -> &'static str {
        self.project().zone_net_state(net)
    }
    /// The zone's effective connection, thermal gap and spoke width after its net's class
    /// thermal settings, with the source of each; errors as [`crate::Project::zone_thermal`].
    pub fn zone_thermal(self, zone: &Zone) -> Result<super::class_thermal::ZoneThermal, crate::CommandError> {
        self.project().zone_thermal(zone)
    }
    /// The display name of net class `id`, or `None` when the catalog has no such class.
    pub fn net_class_name(self, id: Uuid) -> Option<&'a str> {
        self.project().net_classes().get(id).map(|class| class.name.as_str())
    }

    /// Every net class of the project with its name, in ID order.
    pub fn net_class_names(self) -> impl Iterator<Item = (Uuid, &'a str)> {
        self.project().net_classes().definitions.iter().map(|class| (class.id, class.name.as_str()))
    }
}
/// Authored ordinary zone inputs with the owner already resolved, before UUID allocation.
pub(super) struct ZoneDraft {
    pub layers: Vec<Uuid>,
    pub net: Uuid,
    pub points: Vec<Point>,
    pub holes: Vec<Vec<Point>>,
    pub options: Options,
    pub outline_tie: Option<OutlineTie>,
}

impl Session {
    /// Append one zone to the same-session candidate and publish once. Callers have already
    /// checked the board and revision, and may have promoted a net in `next` without publishing.
    pub(super) fn add_zone_to_candidate(&mut self, mut next: Project, draft: ZoneDraft) -> Result<Uuid, CommandError> {
        let id = crate::fresh_id()?;
        let ZoneDraft { layers, net, points, holes, options, outline_tie } = draft;
        let zones = &mut Arc::make_mut(&mut next.board).zones;
        zones.push(Zone { id, layers, net, points, holes, options, outline_tie });
        zones.sort_by_key(|zone| zone.id);
        validate(&next).map_err(CommandError::InvalidParams)?;
        self.change(next)?;
        Ok(id)
    }

    /// Add/edit/delete zone intent atomically. Net promotion shares the creation transaction;
    /// malformed paths, foreign owners, stale requests and resource limits publish nothing.
    /// Returns the new zone's ID when `pcb.add_zone` published one, otherwise `None`.
    pub(crate) fn edit_zone(&mut self, command: &str, params: &Value) -> Result<Option<Uuid>, CommandError> {
        let mut created = None;
        self.check_revision(params)?;
        let original = self.open_project()?;
        let target = original.resolve_board(params["board"].as_str())?;
        let mut next = original.clone();
        if command == DELETE_ZONES {
            let ids: Vec<Uuid> = serde_json::from_value(params["zones"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
            let unique: BTreeSet<_> = ids.iter().copied().collect();
            if ids.is_empty()
                || ids.len() > MAX_ZONES
                || unique.len() != ids.len()
                || unique.iter().any(|id| !next.board.zones.iter().any(|z| z.id == *id))
            {
                return Err(CommandError::InvalidParams("Select distinct existing zone IDs.".into()));
            }
            Arc::make_mut(&mut next.board).zones.retain(|z| !unique.contains(&z.id));
        } else {
            if params.get("net").is_some() && params.get("target").is_some() {
                return Err(CommandError::InvalidParams("Choose net or target, not both.".into()));
            }
            let net = if let Some(target) = params.get("target") {
                let (candidate, id) = next.with_promoted_net(&ClassTarget::parse(target)?)?;
                next = candidate;
                Some(id)
            } else {
                params
                    .get("net")
                    .map(|v| serde_json::from_value::<Uuid>(v.clone()).map_err(|e| CommandError::InvalidParams(e.to_string())))
                    .transpose()?
            };
            if command == ADD_ZONE {
                let z = Zone {
                    id: crate::fresh_id()?,
                    layers: layer_params(params)?
                        .ok_or_else(|| CommandError::InvalidParams("Choose a copper layer or layers for the zone.".into()))?,
                    net: net.ok_or_else(|| CommandError::InvalidParams("Choose a registered net or a current derived target.".into()))?,
                    points: serde_json::from_value(params["points"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?,
                    holes: params
                        .get("holes")
                        .map(|v| serde_json::from_value(v.clone()))
                        .transpose()
                        .map_err(|e| CommandError::InvalidParams(e.to_string()))?
                        .unwrap_or_default(),
                    options: params
                        .get("options")
                        .map(|v| serde_json::from_value(v.clone()))
                        .transpose()
                        .map_err(|e| CommandError::InvalidParams(e.to_string()))?
                        .unwrap_or_else(Options::new_zone),
                    outline_tie: None,
                };
                require_hatch_width(&next, params["board"].as_str(), z.options.hatch)?;
                created = Some(self.add_zone_to_candidate(
                    next,
                    ZoneDraft { layers: z.layers, net: z.net, points: z.points, holes: z.holes, options: z.options, outline_tie: None },
                )?);
                return Ok(created);
            } else {
                let id: Uuid = serde_json::from_value(params["zone"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
                let requested_tie: Option<Option<OutlineTie>> = match params.get("outline_tie") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(value) => {
                        let tie: OutlineTie =
                            serde_json::from_value(value.clone()).map_err(|e| CommandError::InvalidParams(format!("Invalid outline_tie: {e}")))?;
                        tie.validate().map_err(CommandError::InvalidParams)?;
                        Some(Some(tie))
                    }
                };
                let parsed_points: Option<Vec<Point>> = params
                    .get("points")
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()
                    .map_err(|e| CommandError::InvalidParams(e.to_string()))?;
                let parsed_holes: Option<Vec<Vec<Point>>> = params
                    .get("holes")
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()
                    .map_err(|e| CommandError::InvalidParams(e.to_string()))?;
                let existing = original.board.zones.iter().find(|z| z.id == id).ok_or_else(|| CommandError::InvalidParams("Unknown zone.".into()))?;
                let next_tie = requested_tie.unwrap_or(existing.outline_tie);
                let tied_points = if let Some(tie) = next_tie {
                    if requested_tie.is_some() && (parsed_points.is_some() || parsed_holes.is_some()) {
                        return Err(CommandError::InvalidParams("Cannot supply custom points or holes while setting a Board Outline tie.".into()));
                    }
                    if parsed_points.as_ref().is_some_and(|pts| pts != &existing.points)
                        || parsed_holes.as_ref().is_some_and(|holes| holes != &existing.holes)
                    {
                        return Err(CommandError::InvalidParams(format!(
                            "Zone {id} is tied to the Board Outline. Break the outline tie in Properties before editing its outline or holes."
                        )));
                    }
                    if !existing.holes.is_empty() {
                        return Err(CommandError::InvalidParams("Remove authored holes before tying a zone to the Board Outline.".into()));
                    }
                    if existing.outline_tie != Some(tie) {
                        let view = original.board_view(target).ok_or_else(|| CommandError::InvalidParams("Unknown board.".into()))?;
                        Some(super::plane_zone::outline_polygon_for_pullback(view, tie.pullback_nm).map_err(CommandError::InvalidParams)?)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let zones = &mut Arc::make_mut(&mut next.board).zones;
                let zone = zones.iter_mut().find(|z| z.id == id).ok_or_else(|| CommandError::InvalidParams("Unknown zone.".into()))?;
                if let Some(net) = net {
                    zone.net = net;
                }
                if let Some(layers) = layer_params(params)? {
                    zone.layers = layers;
                }
                if let Some(points) = tied_points {
                    zone.points = points;
                } else {
                    if let Some(points) = parsed_points {
                        zone.points = points;
                    }
                    if let Some(holes) = parsed_holes {
                        zone.holes = holes;
                    }
                }
                zone.outline_tie = next_tie;
                if let Some(v) = params.get("options") {
                    let before = zone.options.hatch;
                    zone.options = serde_json::from_value(v.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
                    // Imported lines may be narrower; other settings of such a zone stay editable.
                    if zone.options.hatch != before {
                        require_hatch_width(original, params["board"].as_str(), zone.options.hatch)?;
                    }
                }
                zones.sort_by_key(|z| z.id);
            }
        }
        validate(&next).map_err(CommandError::InvalidParams)?;
        if next.board != original.board || next.net_registry != original.net_registry {
            self.change(next)?;
            return Ok(created);
        }
        Ok(None)
    }
}

/// Read a zone command's `layer` or `layers`: `None` when neither is given. Both together,
/// an empty or oversized list and a repeated layer are refused; the result is in ascending
/// UUID order, the stored order. Board membership is checked by zone validation.
fn layer_params(params: &Value) -> Result<Option<Vec<Uuid>>, CommandError> {
    let invalid = |e: serde_json::Error| CommandError::InvalidParams(e.to_string());
    match (params.get("layer"), params.get("layers")) {
        (Some(_), Some(_)) => Err(CommandError::InvalidParams("Choose layer or layers, not both.".into())),
        (Some(layer), None) => Ok(Some(vec![serde_json::from_value(layer.clone()).map_err(invalid)?])),
        (None, Some(layers)) => {
            let layers: Vec<Uuid> = serde_json::from_value(layers.clone()).map_err(invalid)?;
            let distinct: BTreeSet<_> = layers.iter().copied().collect();
            if layers.is_empty() || layers.len() > MAX_LAYERS || distinct.len() != layers.len() {
                return Err(CommandError::InvalidParams("Choose 1–64 distinct copper layers for the zone.".into()));
            }
            Ok(Some(distinct.into_iter().collect()))
        }
        (None, None) => Ok(None),
    }
}

/// The `oneOf` that `pcb.add_zone` publishes: exactly one of `layer` or `layers`. Both match
/// two alternatives and neither matches none, as [`layer_params`] and creation refuse them.
pub(crate) fn add_layer_selector() -> Value {
    json!([{"required":["layer"]}, {"required":["layers"]}])
}

/// The `not` that `pcb.set_zone` publishes: never `layer` and `layers` together. Neither keeps
/// the zone's current layers.
pub(crate) fn set_layer_selector() -> Value {
    json!({"required":["layer","layers"]})
}

/// Refuse hatch lines narrower than the narrowest track the rules of `board` (or of the only
/// board, when `None`) allow. A solid fill always passes.
///
/// # Errors
/// An unknown board, or hatch lines below the board's minimum track width.
pub(super) fn require_hatch_width(project: &Project, board: Option<&str>, hatch: Option<Hatch>) -> Result<(), CommandError> {
    let target = project.resolve_board(board)?;
    let Some(view) = project.board_view(target) else { return Ok(()) };
    let minimum = view.effective_rules().values.min_track_width_nm;
    match hatch {
        Some(hatch) if hatch.line_width_nm < minimum => Err(CommandError::InvalidParams(format!(
            "Hatch lines of {} mm are narrower than the board's minimum track width of {} mm.",
            hatch.line_width_nm as f64 / 1e6,
            minimum as f64 / 1e6
        ))),
        _ => Ok(()),
    }
}

/// Shared command schema for complete settings; runtime validation enforces the same bounds.
pub(crate) fn options_schema() -> Value {
    let dimension = json!({"type":"integer","minimum":super::track::MIN_WIDTH_NM,"maximum":super::track::MAX_WIDTH_NM});
    let hatch = json!({"type":"object","additionalProperties":false,"required":["line_width_nm","gap_nm"],"description":"Fill with crossing lines instead of solid copper","properties":{"line_width_nm":dimension,"gap_nm":dimension,"angle_mdeg":{"type":"integer","minimum":0,"maximum":89_999}}});
    json!({"type":"object","additionalProperties":false,"required":["priority","thermal_gap_nm","spoke_width_nm","connection","min_island_area_nm2"],"properties":{"priority":{"type":"integer","minimum":0,"maximum":1000},"clearance_nm":dimension,"thermal_gap_nm":dimension,"spoke_width_nm":dimension,"connection":{"enum":["thermal","solid","none"]},"min_island_area_nm2":{"type":"integer","minimum":0,"maximum":MAX_ISLAND_AREA_NM2},"remove_unconnected_islands":{"type":"boolean"},"min_width_nm":{"anyOf":[{"const":0},dimension]},"min_unconnected_island_area_nm2":{"type":"integer","minimum":0,"maximum":MAX_ISLAND_AREA_NM2},"hatch":hatch}})
}

/// Shared schema for non-negative Board Outline pullback distances in nanometres.
pub(crate) fn pullback_schema() -> Value {
    json!({"type":"integer","minimum":0,"maximum":MAX_OUTLINE_PULLBACK_NM})
}

/// Shared schema for setting or breaking a zone's Board Outline tie in `pcb.set_zone`.
pub(crate) fn outline_tie_schema() -> Value {
    json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,"required":["pullback_nm"],"properties":{"pullback_nm":pullback_schema()}}]})
}

#[cfg(test)]
mod tests;
