//! Read-only fixture CSV and JSON export of marked test points for one board and one test purpose,
//! including reusable same-side probe-access checks and revision/digest staleness metadata.

use super::{
    Board, Pad,
    definition::GraphicPurpose,
    fabrication::{Output, file_part},
    origin::{Frame, Resolved},
    test_points::{Flags, Purpose, Sides},
    track,
    update::Baseline,
    user_artwork::{Artwork, LayerRef, TechnicalPurpose},
    view::{BoardView, FootprintView, rectangle_points},
};
use crate::{
    CommandError, Session,
    library_graphics::Geometry,
    schematic::{PinNumber, Point},
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Write,
};
use uuid::Uuid;

/// Export marked test points as CSV and JSON with same-side probe-access checks.
pub const EXPORT_TEST_POINTS: &str = "pcb.export_test_points";

mod plot;
pub use plot::EXPORT_TEST_POINT_PLOT;

// The copper walk runs on the command caller, including the live editor. Limit its
// distinct candidate pairs to at most 256 * 255 / 2 before the island sweep.
const MAX_VIA_REPORT_OBJECTS: usize = 256;
// Synchronous reporting runs on the command caller, including the live editor. Cap total
// marked test points so pad-only and no-baseline via boards stay bounded in time and memory.
const MAX_REPORT_PROBES: usize = 8_192;
// Cap emitted pairwise `probes_too_close` findings so dense clusters or large spacing
// thresholds cannot trigger quadratic O(N^2) findings allocation and JSON serialization.
const MAX_PROBE_SPACING_FINDINGS: usize = 1_000;
// Deterministic work budget across part-outline projection and BVH probe-access queries so
// degenerate overlapping parts or dense point clouds cannot freeze the synchronous caller.
const MAX_PROBE_ACCESS_WORK: usize = 8_000_000;

/// Deterministic step counter bounding synchronous probe-access geometry and BVH work.
#[derive(Clone, Copy, Debug)]
struct WorkBudget {
    remaining: usize,
}

impl WorkBudget {
    /// Start a synchronous work budget with `limit` permitted units.
    fn new(limit: usize) -> Self {
        Self { remaining: limit }
    }

    /// Consume `cost` units of work, failing closed once the synchronous budget is exhausted.
    fn consume(&mut self, cost: usize) -> Result<(), String> {
        self.remaining = self
            .remaining
            .checked_sub(cost)
            .ok_or_else(|| format!("Test-point probe-access checks exceeded the synchronous work budget ({MAX_PROBE_ACCESS_WORK} units)."))?;
        Ok(())
    }
}

/// Default minimum center-to-center spacing between same-side probes, in millimeters (50 mil).
pub const DEFAULT_MIN_PROBE_SPACING_MM: f64 = 1.27;
/// Default minimum clearance between a probe center and a same-side part outline, in millimeters.
pub const DEFAULT_MIN_PART_GAP_MM: f64 = 0.5;
/// Default square cell width for probe density checks, in millimeters.
pub const DEFAULT_DENSITY_CELL_MM: f64 = 10.0;
/// Upper bound accepted for millimeter and density request parameters.
pub const MAX_PARAM_VALUE: f64 = 1_000_000.0;

/// Explicit, configurable limits for same-side probe-access checks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeOptions {
    min_probe_spacing_mm: f64,
    min_probe_spacing_nm: i64,
    min_part_gap_mm: f64,
    min_part_gap_nm: i64,
    allow_under_part: bool,
    max_probes_per_cm2: Option<f64>,
    density_cell_nm: i64,
}

impl Default for ProbeOptions {
    fn default() -> Self {
        Self {
            min_probe_spacing_mm: DEFAULT_MIN_PROBE_SPACING_MM,
            min_probe_spacing_nm: mm_to_nm(DEFAULT_MIN_PROBE_SPACING_MM),
            min_part_gap_mm: DEFAULT_MIN_PART_GAP_MM,
            min_part_gap_nm: mm_to_nm(DEFAULT_MIN_PART_GAP_MM),
            allow_under_part: false,
            max_probes_per_cm2: None,
            density_cell_nm: mm_to_nm(DEFAULT_DENSITY_CELL_MM).max(1),
        }
    }
}

impl ProbeOptions {
    /// Parse optional probe-access parameters with default thresholds.
    pub fn parse(params: &Value) -> Result<Self, CommandError> {
        let min_probe_spacing_mm = parse_non_negative(params, "min_probe_spacing_mm", DEFAULT_MIN_PROBE_SPACING_MM)?;
        let min_part_gap_mm = parse_non_negative(params, "min_part_gap_mm", DEFAULT_MIN_PART_GAP_MM)?;
        let allow_under_part = params.get("allow_under_part").and_then(Value::as_bool).unwrap_or(false);
        let max_probes_per_cm2 = match params.get("max_probes_per_cm2") {
            None | Some(Value::Null) => None,
            Some(value) => Some(parse_positive_value("max_probes_per_cm2", value)?),
        };
        let density_cell_mm = match params.get("density_cell_mm") {
            None | Some(Value::Null) => DEFAULT_DENSITY_CELL_MM,
            Some(value) => parse_positive_value("density_cell_mm", value)?,
        };
        Ok(Self {
            min_probe_spacing_mm,
            min_probe_spacing_nm: mm_to_nm(min_probe_spacing_mm),
            min_part_gap_mm,
            min_part_gap_nm: mm_to_nm(min_part_gap_mm),
            allow_under_part,
            max_probes_per_cm2,
            density_cell_nm: mm_to_nm(density_cell_mm).max(1),
        })
    }

    /// Set the minimum center-to-center spacing between probes on the same side, in millimeters.
    pub fn with_min_probe_spacing_mm(mut self, value: f64) -> Result<Self, CommandError> {
        let valid = validate_non_negative("min_probe_spacing_mm", value)?;
        self.min_probe_spacing_mm = valid;
        self.min_probe_spacing_nm = mm_to_nm(valid);
        Ok(self)
    }

    /// Set the minimum gap from a probe center to another same-side part outline, in millimeters.
    pub fn with_min_part_gap_mm(mut self, value: f64) -> Result<Self, CommandError> {
        let valid = validate_non_negative("min_part_gap_mm", value)?;
        self.min_part_gap_mm = valid;
        self.min_part_gap_nm = mm_to_nm(valid);
        Ok(self)
    }

    /// Set whether probes under a same-side part are allowed (suppresses `probe_under_part` findings).
    pub fn with_allow_under_part(mut self, allow: bool) -> Self {
        self.allow_under_part = allow;
        self
    }

    /// Set or clear the optional maximum probe density per square centimeter.
    pub fn with_max_probes_per_cm2(mut self, value: Option<f64>) -> Result<Self, CommandError> {
        self.max_probes_per_cm2 = value.map(|v| validate_positive("max_probes_per_cm2", v)).transpose()?;
        Ok(self)
    }

    /// Set the square grid cell size in millimeters used for probe density checks.
    pub fn with_density_cell_mm(mut self, value: f64) -> Result<Self, CommandError> {
        let valid = validate_positive("density_cell_mm", value)?;
        self.density_cell_nm = mm_to_nm(valid).max(1);
        Ok(self)
    }

    /// Minimum center-to-center spacing between same-side probes, in millimeters.
    pub fn min_probe_spacing_mm(&self) -> f64 {
        self.min_probe_spacing_mm
    }

    /// Minimum center-to-center spacing between same-side probes, in nanometres.
    pub fn min_probe_spacing_nm(&self) -> i64 {
        self.min_probe_spacing_nm
    }

    /// Minimum clearance from a probe center to another same-side part outline, in millimeters.
    pub fn min_part_gap_mm(&self) -> f64 {
        self.min_part_gap_mm
    }

    /// Minimum clearance from a probe center to another same-side part outline, in nanometres.
    pub fn min_part_gap_nm(&self) -> i64 {
        self.min_part_gap_nm
    }

    /// True when probes inside another same-side part outline are permitted.
    pub fn allow_under_part(&self) -> bool {
        self.allow_under_part
    }

    /// Optional maximum probe density per square centimeter.
    pub fn max_probes_per_cm2(&self) -> Option<f64> {
        self.max_probes_per_cm2
    }

    /// Effective square cell width for probe density checks, in nanometres (at least 1 nm).
    pub fn density_cell_nm(&self) -> i64 {
        self.density_cell_nm
    }

    /// Effective square cell width for probe density checks, in millimeters.
    pub fn density_cell_mm(&self) -> f64 {
        self.density_cell_nm as f64 / 1_000_000.0
    }

    /// Serialize effective probe-access settings into the report header.
    fn inspect(&self) -> Value {
        json!({
            "min_probe_spacing_mm": self.min_probe_spacing_mm,
            "min_part_gap_mm": self.min_part_gap_mm,
            "allow_under_part": self.allow_under_part,
            "max_probes_per_cm2": self.max_probes_per_cm2,
            "density_cell_mm": self.density_cell_mm(),
        })
    }
}

/// Convert a finite millimeter threshold into exact integer nanometers.
fn mm_to_nm(value: f64) -> i64 {
    (value * 1_000_000.0).round() as i64
}

/// Validate a non-negative finite number within `[0, MAX_PARAM_VALUE]`.
fn validate_non_negative(name: &str, value: f64) -> Result<f64, CommandError> {
    if value.is_finite() && (0.0..=MAX_PARAM_VALUE).contains(&value) {
        Ok(value)
    } else {
        Err(CommandError::InvalidParams(format!("`{name}` must be a finite number between 0 and {MAX_PARAM_VALUE}")))
    }
}

/// Validate a strictly positive finite number within `(0, MAX_PARAM_VALUE]`.
fn validate_positive(name: &str, value: f64) -> Result<f64, CommandError> {
    if value.is_finite() && value > 0.0 && value <= MAX_PARAM_VALUE {
        Ok(value)
    } else {
        Err(CommandError::InvalidParams(format!("`{name}` must be a finite positive number up to {MAX_PARAM_VALUE}")))
    }
}

/// Read an optional non-negative finite number, rejecting out-of-range inputs.
fn parse_non_negative(params: &Value, name: &str, default: f64) -> Result<f64, CommandError> {
    let Some(value) = params.get(name) else {
        return Ok(default);
    };
    let Some(number) = value.as_f64() else {
        return Err(CommandError::InvalidParams(format!("`{name}` must be a finite number between 0 and {MAX_PARAM_VALUE}")));
    };
    validate_non_negative(name, number)
}

/// Read a strictly positive finite number within the supported range.
fn parse_positive_value(name: &str, value: &Value) -> Result<f64, CommandError> {
    let Some(number) = value.as_f64() else {
        return Err(CommandError::InvalidParams(format!("`{name}` must be a finite positive number up to {MAX_PARAM_VALUE}")));
    };
    validate_positive(name, number)
}

#[derive(Clone, Debug)]
enum Shape {
    Circle { center: Point, radius_nm: i64 },
    Polygon { points: Vec<Point>, bounds: [i64; 4] },
    Bounds([i64; 4]),
}

impl Shape {
    /// Axis-aligned bounding box `[min_x, min_y, max_x, max_y]` enclosing this shape.
    fn bounds(&self) -> [i64; 4] {
        match self {
            Self::Circle { center, radius_nm } => [
                center.x_nm.saturating_sub(*radius_nm),
                center.y_nm.saturating_sub(*radius_nm),
                center.x_nm.saturating_add(*radius_nm),
                center.y_nm.saturating_add(*radius_nm),
            ],
            Self::Polygon { bounds, .. } | Self::Bounds(bounds) => *bounds,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutlineKind {
    Courtyard,
    Body,
}

#[derive(Clone, Debug)]
struct PartOutline {
    id: String,
    reference: String,
    bottom: bool,
    kind: OutlineKind,
    bounds: [i64; 4],
    shapes: Vec<Shape>,
}

/// Physical board object backing a marked test point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeTarget {
    /// A marked pad on a placed footprint.
    Pad { footprint: u64, pad: String },
    /// A marked via.
    Via(Uuid),
}

/// One marked test point with its resolved accepted net and same-side probe-access metrics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbePoint {
    /// Physical board object backing this test point.
    pub target: ProbeTarget,
    /// Stable object identifier (`footprint-<id>` for pads, UUID string for vias).
    pub object: String,
    pub(crate) owner_footprint: Option<String>,
    /// Pad label on the owning footprint, or empty for a via.
    pub pad: String,
    /// Footprint reference designator, or empty for a via.
    pub reference: String,
    /// Board face(s) marked for the selected purpose.
    pub sides: Sides,
    /// Center position in board coordinates (integer nanometres, Y down).
    pub board_at: Point,
    /// Center position in the output coordinate frame (integer nanometres, Y up).
    pub at: Point,
    /// Nominal land `(width_nm, height_nm)` for pads or `(diameter_nm, diameter_nm)` for vias.
    pub size_nm: (i64, i64),
    /// Zero-based index into [`ProbeAccess::nets`] when uniquely resolved to an accepted net.
    pub net: Option<usize>,
    /// True when a marked via contacts multiple distinct accepted nets.
    pub ambiguous_via_net: bool,
    /// Reference of a same-side part containing or touching the probe center.
    pub under_part: Option<String>,
    /// Rounded distance in nanometres to the nearest other same-side part outline (`0` when under a part).
    pub nearest_part_gap_nm: Option<i64>,
    /// Rounded distance in nanometres to the nearest other marked probe sharing a board side.
    pub nearest_probe_gap_nm: Option<i64>,
    // Floor, unlike rounding, preserves strict comparisons with any integral nm limit.
    // Nearest non-containing part, even when a containing part sets the displayed gap to zero.
    part_floor_nm: Option<i64>,
    probe_floor_nm: Option<i64>,
}

impl ProbePoint {
    /// True when the probe center lies inside or on another same-side part outline.
    pub fn is_under_part(&self) -> bool {
        self.under_part.is_some()
    }

    /// True when this probe violates the same-side part obstruction or clearance limits in `options`.
    pub fn is_part_obstructed(&self, options: &ProbeOptions) -> bool {
        (self.is_under_part() && !options.allow_under_part) || self.part_floor_nm.is_some_and(|gap| gap < options.min_part_gap_nm)
    }

    /// True when another marked probe sharing a board side is closer than `options.min_probe_spacing_nm`.
    pub fn is_probe_too_close(&self, options: &ProbeOptions) -> bool {
        self.probe_floor_nm.is_some_and(|gap| gap < options.min_probe_spacing_nm)
    }

    /// True when this probe clears both same-side part obstruction/gap and probe-spacing checks.
    pub fn is_accessible(&self, options: &ProbeOptions) -> bool {
        !self.is_part_obstructed(options) && !self.is_probe_too_close(options)
    }
}

/// Reusable same-side probe-access evaluation for one board and one test purpose.
///
/// Shared by [`EXPORT_TEST_POINTS`] and callers such as DRC per-net test-point checks that need
/// per-point probe accessibility without regenerating CSV/JSON files or requiring a placement origin.
#[derive(Clone, Debug)]
pub struct ProbeAccess {
    /// Summary of part outlines used across footprints (`courtyard`, `body`, `mixed`, or `none`).
    pub part_outline: &'static str,
    /// True when additional `probes_too_close` pairs exist beyond the 1,000-pair cap.
    pub probes_too_close_truncated: bool,
    /// Effective probe-access limits used for this evaluation.
    pub options: ProbeOptions,
    /// Accepted net names in baseline order, indexed by [`ProbePoint::net`].
    pub nets: Vec<String>,
    /// Marked test points for the selected purpose with resolved nets and probe-access metrics.
    pub points: Vec<ProbePoint>,
    /// Structured probe-access and via-ambiguity findings for the marked points.
    pub findings: Vec<Value>,
}

impl ProbeAccess {
    /// Return the accepted net name for `point`, if uniquely resolved.
    pub fn net_name(&self, point: &ProbePoint) -> Option<&str> {
        point.net.and_then(|index| self.nets.get(index).map(String::as_str))
    }
}

/// Read-only test-point export carrying header metadata, probe-access results, and file encoders.
#[derive(Clone, Debug)]
pub struct TestPointReport {
    /// Addressed board UUID.
    pub board: Uuid,
    /// Selected test purpose (`assembly` or `fabrication`).
    pub purpose: Purpose,
    /// Resolved coordinate origin used for output coordinates.
    pub origin: Resolved,
    /// Opaque identity of the session opening that collected the report. A later revision
    /// invalidates the report only within this same opening.
    pub opening: String,
    /// Session revision at the time the report was collected.
    pub board_revision: u64,
    /// Canonical SHA-256 digest of board inputs for cross-save staleness checks.
    pub board_digest: String,
    /// Probe-access geometry evaluation and marked points.
    pub access: ProbeAccess,
}

/// The authored faces for this purpose only. `both` still produces one row.
fn marked_sides(flags: Flags, purpose: Purpose) -> Option<Sides> {
    match purpose {
        Purpose::Assembly => flags.assembly,
        Purpose::Fabrication => flags.fabrication,
    }
}

/// Return the stable spelling for a probe's marked face selection.
fn side_name(sides: Sides) -> &'static str {
    match sides {
        Sides::Top => "top",
        Sides::Bottom => "bottom",
        Sides::Both => "both",
    }
}

/// Return the stable spelling for the report's test purpose.
fn purpose_name(purpose: Purpose) -> &'static str {
    match purpose {
        Purpose::Assembly => "assembly",
        Purpose::Fabrication => "fabrication",
    }
}

/// True when a probe face selection includes the top board face.
fn probe_on_top(sides: Sides) -> bool {
    matches!(sides, Sides::Top | Sides::Both)
}

/// True when a probe face selection includes the bottom board face.
fn probe_on_bottom(sides: Sides) -> bool {
    matches!(sides, Sides::Bottom | Sides::Both)
}

#[derive(Clone, Copy)]
enum ViaNet {
    Assigned(usize),
    Ambiguous,
}

/// Bound the synchronous copper walk before it allocates geometry. Count all physical
/// pads (even on unconfigured layers) and at least one slot per placement for projection.
fn check_via_workload(board: &Board) -> Result<(), String> {
    let too_large =
        || format!("Test-point reports with marked vias support at most {MAX_VIA_REPORT_OBJECTS} copper objects (pads, tracks and vias).");
    let mut remaining = MAX_VIA_REPORT_OBJECTS.checked_sub(board.tracks.len() + board.vias.len()).ok_or_else(too_large)?;
    for footprint in board.footprints() {
        let count = board.definition_for(footprint).map_or(1, |definition| definition.pads.len().max(1));
        remaining = remaining.checked_sub(count).ok_or_else(too_large)?;
    }
    Ok(())
}

/// Resolve copper islands only when needed for marked vias. Compare accepted net indices,
/// not labels: a short must not resolve to whichever named pad happens to come first.
fn via_nets(view: BoardView<'_>, pad_net: impl Fn(Pad) -> Option<usize>) -> Result<BTreeMap<Uuid, ViaNet>, String> {
    let lands = track::lands(view);
    // Layer overrides can split one physical pad into several nodes in the sweep.
    if lands.len() + view.tracks().len() + view.vias().len() > MAX_VIA_REPORT_OBJECTS {
        return Err(format!("Via resolution supports at most {MAX_VIA_REPORT_OBJECTS} projected lands, tracks and vias combined."));
    }
    let (copper, members) = track::islands(&lands, view.tracks(), view.vias());
    let via_start = lands.len() + view.tracks().len();
    let nets: Vec<_> = lands.iter().map(|land| Pad::parse(&land.key.0, &land.key.1).and_then(&pad_net)).collect();
    let mut result = BTreeMap::new();
    for island in track::with_logical_pad_contacts(&lands, &copper, members, &super::pad_groups::DirectPadTies::capture(view)) {
        let mut assigned = island.iter().filter_map(|&node| nets.get(node).copied().flatten());
        let Some(first) = assigned.next() else { continue };
        let net = if assigned.any(|other| other != first) { ViaNet::Ambiguous } else { ViaNet::Assigned(first) };
        for via in island.into_iter().filter_map(|node| view.vias().get(node.checked_sub(via_start)?)) {
            result.insert(via.id, net);
        }
    }
    Ok(result)
}

/// Read authored shapes before presentation tessellates circles or mixes layer shapes with
/// annotations. Open paths can be separate edges of one outline, even across artwork stores.
fn outline_shapes(view: BoardView<'_>, id: &str, purpose: GraphicPurpose, budget: &mut WorkBudget) -> Result<Vec<Shape>, String> {
    let placement = view.placement(id).ok_or("Missing probe-access placement")?;
    let Some(def) = view.project().board.definition_for(placement) else { return Ok(Vec::new()) };
    let mut shapes = Vec::new();
    let mut open_bounds = None;
    let mut add_path = |shapes: &mut Vec<Shape>, mut points: Vec<Point>, closed: bool| -> Result<(), String> {
        budget.consume(points.len().max(1))?;
        if closed {
            while points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            if points.len() >= 3
                && let Some(bounds) = points_bounds(&points)
            {
                shapes.push(Shape::Polygon { points, bounds });
                return Ok(());
            }
        }
        if let Some(bounds) = points_bounds(&points) {
            open_bounds = Some(open_bounds.map_or(bounds, |existing| union_bounds(existing, bounds)));
        }
        Ok(())
    };
    for rect in def.graphics.iter().filter(|g| g.purpose == purpose) {
        let corners = rectangle_points(placement, rect.center, rect.width_nm, rect.height_nm, rect.rotation);
        add_path(&mut shapes, corners.to_vec(), true)?;
    }
    let technical = def.layer_artwork.iter().filter_map(|item| match item {
        Artwork::Shape { layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, .. }, shape }
            if purpose == GraphicPurpose::Fabrication =>
        {
            Some(shape)
        }
        _ => None,
    });
    let physical = def.artwork.iter().filter(|a| a.purpose == purpose).map(|a| &a.graphic);
    for graphic in physical.chain(technical) {
        if let Geometry::Circle { center, radius_nm } = graphic.geometry {
            shapes.push(Shape::Circle { center: placement.point(center), radius_nm });
        } else if !matches!(graphic.geometry, Geometry::Text { .. }) {
            for path in graphic.paths() {
                add_path(&mut shapes, path.into_iter().map(|p| placement.point(p)).collect(), graphic.closed())?;
            }
        }
    }
    if purpose == GraphicPurpose::Silkscreen {
        for path in &def.silkscreen {
            add_path(&mut shapes, path.points.iter().map(|&p| placement.point(p)).collect(), path.closed)?;
        }
    }
    shapes.extend(open_bounds.map(Shape::Bounds));
    Ok(shapes)
}

/// Enclose both axis-aligned bounds in one rectangle.
fn union_bounds(a: [i64; 4], b: [i64; 4]) -> [i64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// Compute `[min_x, min_y, max_x, max_y]` for a non-empty point slice.
fn points_bounds(points: &[Point]) -> Option<[i64; 4]> {
    let first = *points.first()?;
    let mut bounds = [first.x_nm, first.y_nm, first.x_nm, first.y_nm];
    for point in &points[1..] {
        bounds[0] = bounds[0].min(point.x_nm);
        bounds[1] = bounds[1].min(point.y_nm);
        bounds[2] = bounds[2].max(point.x_nm);
        bounds[3] = bounds[3].max(point.y_nm);
    }
    Some(bounds)
}

/// Capture each footprint's courtyard outline when present, otherwise fall back to its body
/// (fabrication graphics, non-reference silkscreen, or pad envelope), charging projection work
/// to `budget` before and during footprint resolution.
fn capture_part_outlines(view: BoardView<'_>, budget: &mut WorkBudget) -> Result<(Vec<PartOutline>, &'static str), String> {
    let board = &view.project().board;
    for footprint in board.footprints() {
        let def_cost = board.definition_for(footprint).map_or(1, |def| {
            def.pads
                .len()
                .saturating_mul(4)
                .saturating_add(def.graphics.len())
                .saturating_add(def.artwork.len())
                .saturating_add(def.layer_artwork.len())
                .saturating_add(def.silkscreen.len())
                .max(1)
        });
        budget.consume(def_cost)?;
    }
    let mut outlines = Vec::new();
    let mut used_courtyard = false;
    let mut used_body = false;
    for footprint in view.footprints_for_copper() {
        let courtyard = outline_shapes(view, &footprint.id, GraphicPurpose::Courtyard, budget)?;
        let (kind, shapes) = if !courtyard.is_empty() {
            used_courtyard = true;
            (OutlineKind::Courtyard, courtyard)
        } else {
            let body = body_shapes(view, &footprint, budget)?;
            if body.is_empty() {
                continue;
            }
            used_body = true;
            (OutlineKind::Body, body)
        };
        let Some(bounds) = shapes.iter().map(Shape::bounds).reduce(union_bounds) else {
            continue;
        };
        outlines.push(PartOutline { id: footprint.id, reference: footprint.reference.into_owned(), bottom: footprint.bottom, kind, bounds, shapes });
    }
    let summary = match (used_courtyard, used_body) {
        (true, false) => "courtyard",
        (false, true) => "body",
        (true, true) => "mixed",
        (false, false) => "none",
    };
    Ok((outlines, summary))
}

/// Fallback body shapes when a footprint has no courtyard graphic.
fn body_shapes(view: BoardView<'_>, footprint: &FootprintView<'_>, budget: &mut WorkBudget) -> Result<Vec<Shape>, String> {
    let fab = outline_shapes(view, &footprint.id, GraphicPurpose::Fabrication, budget)?;
    if !fab.is_empty() {
        return Ok(fab);
    }
    let silk = outline_shapes(view, &footprint.id, GraphicPurpose::Silkscreen, budget)?;
    if !silk.is_empty() {
        return Ok(silk);
    }
    let mut bounds: Option<[i64; 4]> = None;
    for pad in &footprint.pads {
        budget.consume(1)?;
        let pad_bounds = if let Some(corners) = pad.copper {
            let min_x = corners.iter().map(|c| c.x_nm).min().unwrap_or(pad.center.x_nm);
            let min_y = corners.iter().map(|c| c.y_nm).min().unwrap_or(pad.center.y_nm);
            let max_x = corners.iter().map(|c| c.x_nm).max().unwrap_or(pad.center.x_nm);
            let max_y = corners.iter().map(|c| c.y_nm).max().unwrap_or(pad.center.y_nm);
            [min_x, min_y, max_x, max_y]
        } else {
            let half_w = pad.size_nm.0 / 2;
            let half_h = pad.size_nm.1 / 2;
            [
                pad.center.x_nm.saturating_sub(half_w),
                pad.center.y_nm.saturating_sub(half_h),
                pad.center.x_nm.saturating_add(half_w),
                pad.center.y_nm.saturating_add(half_h),
            ]
        };
        bounds = Some(bounds.map_or(pad_bounds, |existing| union_bounds(existing, pad_bounds)));
    }
    Ok(bounds.into_iter().map(Shape::Bounds).collect())
}

/// True when `p` lies on the closed segment `a..=b`, decided with exact integer arithmetic.
fn point_on_segment(p: Point, a: Point, b: Point) -> bool {
    let abx = i128::from(b.x_nm) - i128::from(a.x_nm);
    let aby = i128::from(b.y_nm) - i128::from(a.y_nm);
    let apx = i128::from(p.x_nm) - i128::from(a.x_nm);
    let apy = i128::from(p.y_nm) - i128::from(a.y_nm);
    if abx * apy - aby * apx != 0 {
        return false;
    }
    let min_x = a.x_nm.min(b.x_nm);
    let max_x = a.x_nm.max(b.x_nm);
    let min_y = a.y_nm.min(b.y_nm);
    let max_y = a.y_nm.max(b.y_nm);
    p.x_nm >= min_x && p.x_nm <= max_x && p.y_nm >= min_y && p.y_nm <= max_y
}

/// Exact point-in-polygon check (boundary inclusive) via integer edge test and ray casting.
fn point_in_polygon(p: Point, poly: &[Point]) -> bool {
    let mut inside = false;
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if point_on_segment(p, a, b) {
            return true;
        }
        let cond = (a.y_nm > p.y_nm) != (b.y_nm > p.y_nm);
        if cond {
            let num = (i128::from(b.x_nm) - i128::from(a.x_nm)) * (i128::from(p.y_nm) - i128::from(a.y_nm));
            let den = i128::from(b.y_nm) - i128::from(a.y_nm);
            let px_minus_ax = i128::from(p.x_nm) - i128::from(a.x_nm);
            let crosses = if den > 0 { px_minus_ax * den < num } else { px_minus_ax * den > num };
            if crosses {
                inside = !inside;
            }
        }
    }
    inside
}

/// Order by the integer threshold bucket, then display value, distinguishing contact
/// from positive gaps below half a nanometre. No decision uses the display value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Gap {
    floor: i64,
    rounded: i64,
    positive: bool,
}

impl Gap {
    const MAX: Self = Self { floor: i64::MAX, rounded: i64::MAX, positive: true };

    fn radial(squared: i128, radius: i64) -> Self {
        let root = squared.isqrt();
        let radius = i128::from(radius);
        if squared <= radius * radius {
            return Self::default();
        }
        let floor = root - radius;
        let rounded = floor + i128::from(squared > root * root + root);
        Self { floor: floor.min(i128::from(i64::MAX)) as i64, rounded: rounded.min(i128::from(i64::MAX)) as i64, positive: true }
    }
}

/// High and low halves of a product, for long segments whose squared cross
/// product exceeds u128. Each partial product is at most (2^64 - 1)^2.
fn wide_product(a: u128, b: u128) -> (u128, u128) {
    let mask = u128::from(u64::MAX);
    let (ah, al) = (a >> 64, a & mask);
    let (bh, bl) = (b >> 64, b & mask);
    let low = al * bl;
    let middle = (low >> 64) + ((ah * bl) & mask) + ((al * bh) & mask);
    let high = ah * bh + ((ah * bl) >> 64) + ((al * bh) >> 64) + (middle >> 64);
    (high, (middle << 64) | (low & mask))
}

/// Floor of twice the perpendicular distance. The low bit selects rounding
/// up for display, while shifting right gives the exact whole-nm floor.
fn segment_half_nm(twice_cross: u128, length_sq: u128) -> u64 {
    if let Some(square) = twice_cross.checked_mul(twice_cross) {
        return (square / length_sq).isqrt() as u64;
    }
    let square = wide_product(twice_cross, twice_cross);
    let mut result = 0_u64;
    for bit in (0..64).rev() {
        let candidate = result | (1 << bit);
        if wide_product(u128::from(candidate).pow(2), length_sq) <= square {
            result = candidate;
        }
    }
    result
}

fn point_to_segment_nm(p: Point, a: Point, b: Point) -> Gap {
    let abx = i128::from(b.x_nm) - i128::from(a.x_nm);
    let aby = i128::from(b.y_nm) - i128::from(a.y_nm);
    let apx = i128::from(p.x_nm) - i128::from(a.x_nm);
    let apy = i128::from(p.y_nm) - i128::from(a.y_nm);
    let length_sq = abx * abx + aby * aby;
    let projection = apx * abx + apy * aby;
    if projection <= 0 {
        return Gap::radial(point_distance_sq(p, a), 0);
    }
    if projection >= length_sq {
        return Gap::radial(point_distance_sq(p, b), 0);
    }
    let cross = (apx * aby - apy * abx).unsigned_abs();
    let half_nm = segment_half_nm(2 * cross, length_sq as u128);
    let floor = (half_nm / 2) as i64;
    Gap { floor, rounded: floor.saturating_add((half_nm % 2) as i64), positive: cross != 0 }
}

/// Exact squared Euclidean distance in nanometers^2 from `p` to an axis-aligned box (`0` inside/on edge).
fn aabb_dist_sq(p: Point, [min_x, min_y, max_x, max_y]: [i64; 4]) -> i128 {
    let dx = if p.x_nm < min_x {
        i128::from(min_x) - i128::from(p.x_nm)
    } else if p.x_nm > max_x {
        i128::from(p.x_nm) - i128::from(max_x)
    } else {
        0
    };
    let dy = if p.y_nm < min_y {
        i128::from(min_y) - i128::from(p.y_nm)
    } else if p.y_nm > max_y {
        i128::from(p.y_nm) - i128::from(max_y)
    } else {
        0
    };
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

/// Largest integer squared distance whose rounded square root can still be `<= max_nm`.
/// Since `(k + 0.5)^2 = k^2 + k + 0.25`, any integer `s > k^2 + k` satisfies `round(sqrt(s)) >= k + 1`.
fn max_dist_sq_for_rounded(max_nm: i64) -> i128 {
    if max_nm < 0 {
        return -1;
    }
    let k = i128::from(max_nm);
    k.saturating_mul(k).saturating_add(k)
}

/// Distance in nanometers from `p` to a shape; returns `0` when `p` lies inside or on the boundary.
fn distance_to_shape_nm(p: Point, shape: &Shape, budget: &mut WorkBudget) -> Result<Gap, String> {
    match shape {
        Shape::Circle { center, radius_nm } => {
            budget.consume(1)?;
            Ok(Gap::radial(point_distance_sq(p, *center), *radius_nm))
        }
        Shape::Polygon { points, bounds } => {
            budget.consume(points.len().max(1))?;
            if aabb_dist_sq(p, *bounds) == 0 && point_in_polygon(p, points) {
                return Ok(Gap::default());
            }
            let n = points.len();
            Ok((0..n).map(|i| point_to_segment_nm(p, points[i], points[(i + 1) % n])).min().unwrap_or(Gap::MAX))
        }
        Shape::Bounds(bounds) => {
            budget.consume(1)?;
            Ok(Gap::radial(aabb_dist_sq(p, *bounds), 0))
        }
    }
}

/// Minimum distance in nanometers from `p` to any shape of `part` (`0` means under the part),
/// pruning shapes whose bounding box cannot match or beat `max_dist_nm`.
fn distance_to_part_nm(p: Point, part: &PartOutline, max_dist_nm: Option<i64>, budget: &mut WorkBudget) -> Result<Gap, String> {
    let mut best = Gap::MAX;
    let mut limit_nm = max_dist_nm;
    for shape in &part.shapes {
        if let Some(limit) = limit_nm
            && aabb_dist_sq(p, shape.bounds()) > max_dist_sq_for_rounded(limit)
        {
            budget.consume(1)?;
            continue;
        }
        let dist = distance_to_shape_nm(p, shape, budget)?;
        if dist < best {
            best = dist;
            limit_nm = Some(limit_nm.map_or(dist.rounded, |current| current.min(dist.rounded)));
            if !best.positive {
                break;
            }
        }
    }
    Ok(best)
}

fn point_distance_sq(a: Point, b: Point) -> i128 {
    aabb_dist_sq(a, [b.x_nm, b.y_nm, b.x_nm, b.y_nm])
}

#[cfg(test)]
std::thread_local! {
    static BVH_NODE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static BVH_ITEM_EVALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

const BVH_LEAF_SIZE: usize = 8;

/// Axis-aligned bounding-volume hierarchy over 2D boxes or points for O(log N) nearest and range queries.
struct Bvh {
    nodes: Vec<BvhNode>,
    order: Vec<usize>,
}

struct BvhNode {
    bounds: [i64; 4],
    min_item_index: usize,
    max_item_index: usize,
    kind: BvhNodeKind,
}

enum BvhNodeKind {
    Leaf { start: usize, len: usize },
    Branch { left: usize, right: usize },
}

impl Bvh {
    /// Build a deterministic median-split BVH over `indices` using their axis-aligned bounds.
    fn build(mut indices: Vec<usize>, bounds_of: impl Fn(usize) -> [i64; 4], budget: &mut WorkBudget) -> Result<Self, String> {
        if indices.is_empty() {
            return Ok(Self { nodes: Vec::new(), order: indices });
        }
        let mut nodes = Vec::with_capacity((indices.len() / BVH_LEAF_SIZE).saturating_mul(2).max(1));
        Self::build_node(&mut nodes, &mut indices, 0, &bounds_of, budget)?;
        Ok(Self { nodes, order: indices })
    }

    /// Recursively partition `slice` along its longest axis into a balanced BVH subtree.
    fn build_node(
        nodes: &mut Vec<BvhNode>,
        slice: &mut [usize],
        offset: usize,
        bounds_of: &impl Fn(usize) -> [i64; 4],
        budget: &mut WorkBudget,
    ) -> Result<usize, String> {
        budget.consume(slice.len())?;
        let mut bounds = bounds_of(slice[0]);
        let mut min_item_index = slice[0];
        let mut max_item_index = slice[0];
        for &item in &slice[1..] {
            bounds = union_bounds(bounds, bounds_of(item));
            min_item_index = min_item_index.min(item);
            max_item_index = max_item_index.max(item);
        }
        let node_idx = nodes.len();
        if slice.len() <= BVH_LEAF_SIZE {
            nodes.push(BvhNode { bounds, min_item_index, max_item_index, kind: BvhNodeKind::Leaf { start: offset, len: slice.len() } });
            return Ok(node_idx);
        }
        let span_x = i128::from(bounds[2]) - i128::from(bounds[0]);
        let span_y = i128::from(bounds[3]) - i128::from(bounds[1]);
        let split_x = span_x >= span_y;
        let mid = slice.len() / 2;
        slice.select_nth_unstable_by_key(mid, |&item| {
            let b = bounds_of(item);
            let center = if split_x { i128::from(b[0]) + i128::from(b[2]) } else { i128::from(b[1]) + i128::from(b[3]) };
            (center, item)
        });
        nodes.push(BvhNode { bounds, min_item_index, max_item_index, kind: BvhNodeKind::Branch { left: 0, right: 0 } });
        let (left_slice, right_slice) = slice.split_at_mut(mid);
        let left = Self::build_node(nodes, left_slice, offset, bounds_of, budget)?;
        let right = Self::build_node(nodes, right_slice, offset + mid, bounds_of, budget)?;
        nodes[node_idx].kind = BvhNodeKind::Branch { left, right };
        Ok(node_idx)
    }

    /// Find the minimum `(distance_nm, item_index)` across all items accepted by `eval`,
    /// matching linear-scan tie breaking (smallest `item_index` on equal distance).
    fn nearest(
        &self,
        p: Point,
        best: &mut Option<(Gap, usize)>,
        stack: &mut Vec<usize>,
        budget: &mut WorkBudget,
        mut eval: impl FnMut(usize, Option<(Gap, usize)>, &mut WorkBudget) -> Result<Option<Gap>, String>,
    ) -> Result<(), String> {
        if self.nodes.is_empty() {
            return Ok(());
        }
        stack.clear();
        stack.push(0);
        while let Some(node_idx) = stack.pop() {
            budget.consume(1)?;
            #[cfg(test)]
            BVH_NODE_VISITS.with(|count| count.set(count.get() + 1));
            let node = &self.nodes[node_idx];
            let node_dist_sq = aabb_dist_sq(p, node.bounds);
            if let Some((best_dist, _)) = *best
                && node_dist_sq > max_dist_sq_for_rounded(best_dist.rounded)
            {
                continue;
            }
            match node.kind {
                BvhNodeKind::Leaf { start, len } => {
                    for &item in &self.order[start..start + len] {
                        budget.consume(1)?;
                        #[cfg(test)]
                        BVH_ITEM_EVALS.with(|count| count.set(count.get() + 1));
                        if let Some(dist) = eval(item, *best, budget)?
                            && best.is_none_or(|(best_dist, best_idx)| (dist, item) < (best_dist, best_idx))
                        {
                            *best = Some((dist, item));
                        }
                    }
                }
                BvhNodeKind::Branch { left, right } => {
                    let left_d = aabb_dist_sq(p, self.nodes[left].bounds);
                    let right_d = aabb_dist_sq(p, self.nodes[right].bounds);
                    // Push farther child first so the closer child is popped and explored first.
                    if (left_d, self.nodes[left].min_item_index) <= (right_d, self.nodes[right].min_item_index) {
                        stack.push(right);
                        stack.push(left);
                    } else {
                        stack.push(left);
                        stack.push(right);
                    }
                }
            }
        }
        Ok(())
    }

    /// Find the minimum distance to any accepted item, returning early as soon as `0` is reached.
    fn nearest_distance(
        &self,
        p: Point,
        best: &mut Option<i128>,
        stack: &mut Vec<usize>,
        budget: &mut WorkBudget,
        mut eval: impl FnMut(usize) -> Option<i128>,
    ) -> Result<(), String> {
        if self.nodes.is_empty() || *best == Some(0) {
            return Ok(());
        }
        stack.clear();
        stack.push(0);
        while let Some(node_idx) = stack.pop() {
            if *best == Some(0) {
                break;
            }
            budget.consume(1)?;
            #[cfg(test)]
            BVH_NODE_VISITS.with(|count| count.set(count.get() + 1));
            let node = &self.nodes[node_idx];
            let node_dist_sq = aabb_dist_sq(p, node.bounds);
            if let Some(best_dist) = *best
                && node_dist_sq > best_dist
            {
                continue;
            }
            match node.kind {
                BvhNodeKind::Leaf { start, len } => {
                    for &item in &self.order[start..start + len] {
                        budget.consume(1)?;
                        #[cfg(test)]
                        BVH_ITEM_EVALS.with(|count| count.set(count.get() + 1));
                        if let Some(dist) = eval(item) {
                            *best = Some(best.map_or(dist, |current| current.min(dist)));
                            if *best == Some(0) {
                                break;
                            }
                        }
                    }
                }
                BvhNodeKind::Branch { left, right } => {
                    let left_d = aabb_dist_sq(p, self.nodes[left].bounds);
                    let right_d = aabb_dist_sq(p, self.nodes[right].bounds);
                    if left_d <= right_d {
                        stack.push(right);
                        stack.push(left);
                    } else {
                        stack.push(left);
                        stack.push(right);
                    }
                }
            }
        }
        Ok(())
    }

    /// Visit every item with index `> min_index` whose bounding box lies within `max_dist_sq` of `p`.
    fn within_dist_sq_after(
        &self,
        p: Point,
        max_dist_sq: i128,
        min_index: usize,
        stack: &mut Vec<usize>,
        budget: &mut WorkBudget,
        mut visit: impl FnMut(usize),
    ) -> Result<(), String> {
        if self.nodes.is_empty() || max_dist_sq < 0 {
            return Ok(());
        }
        stack.clear();
        stack.push(0);
        while let Some(node_idx) = stack.pop() {
            budget.consume(1)?;
            #[cfg(test)]
            BVH_NODE_VISITS.with(|count| count.set(count.get() + 1));
            let node = &self.nodes[node_idx];
            if node.max_item_index <= min_index || aabb_dist_sq(p, node.bounds) > max_dist_sq {
                continue;
            }
            match node.kind {
                BvhNodeKind::Leaf { start, len } => {
                    for &item in &self.order[start..start + len] {
                        budget.consume(1)?;
                        #[cfg(test)]
                        BVH_ITEM_EVALS.with(|count| count.set(count.get() + 1));
                        if item > min_index {
                            visit(item);
                        }
                    }
                }
                BvhNodeKind::Branch { left, right } => {
                    stack.push(right);
                    stack.push(left);
                }
            }
        }
        Ok(())
    }
}

/// Stream serialized board inputs into a hash without buffering another board-sized copy.
struct DigestWriter(Sha256);

impl Write for DigestWriter {
    /// Consume all bytes; the in-memory hash cannot perform partial writes.
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    /// There are no buffered writes to flush.
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl DigestWriter {
    /// Frame each tagged record as a compact JSON array followed by a newline.
    fn record(&mut self, tag: &str, value: impl Serialize) -> serde_json::Result<()> {
        serde_json::to_writer(&mut *self, &(tag, value))?;
        self.0.update(b"\n");
        Ok(())
    }
}

/// Hash stable board inputs, including exact pinned geometry and accepted terminal membership.
/// No session revision or pending schematic connectivity enters the cross-save digest.
fn board_content_digest(view: BoardView<'_>, origin: Option<Resolved>) -> serde_json::Result<String> {
    let project = view.project();
    let board = &project.board;
    let mut hash = DigestWriter(Sha256::new());
    hash.0.update(b"pcbcraft-test-point-board/2\n");
    hash.record("board", (view.target.board, origin, view.setup(), view.silkscreen()))?;
    let mut definitions = BTreeSet::new();
    for footprint in board.footprints() {
        let reference = footprint.reference_on(project);
        // Native placement and via serializers omit marks, so record them explicitly.
        hash.record("footprint", (footprint, &footprint.test_points, reference))?;
        if let Some(definition) = board.definition_for(footprint)
            && definitions.insert((&definition.library, &definition.id, definition.revision))
        {
            hash.record("definition", definition)?;
        }
    }
    for via in view.vias() {
        hash.record("via", (via, via.test_points))?;
    }
    hash.record("tracks", view.tracks())?;
    hash.record("arcs", &board.arcs)?;
    hash.record("teardrops", &board.teardrops)?;
    hash.record("accepted", board.baseline.as_deref().map(|baseline| (&baseline.components, &baseline.nets)))?;
    Ok(format!("{:x}", hash.0.finalize()))
}

/// Explain a failed digest instead of emitting a partial hash of the board inputs.
fn digest_error(error: serde_json::Error) -> String {
    format!("Cannot hash test-point board inputs: {error}")
}

/// Evaluate marked test points, accepted net assignments, and same-side probe-access geometry
/// for one board and test purpose without writing, allocating design IDs, or treating pending
/// schematic edits as accepted net assignments.
pub fn evaluate_probe_access(view: BoardView<'_>, purpose: Purpose, frame: Frame, options: ProbeOptions) -> Result<ProbeAccess, String> {
    let project = view.project();
    let board = &project.board;
    let baseline = board.baseline.as_deref();
    if baseline.is_none() && !board.footprints().is_empty() {
        return Err("Initialize the board's accepted baseline before exporting test points; its accepted nets are unknown.".into());
    }
    let membership = baseline.map(Baseline::terminal_net_index).unwrap_or_default();
    // Like the board projection, an unmapped pad inside an internal jumper takes the one accepted
    // net proven for its connected jumper set. Both maps hold accepted baseline indices only;
    // board-local net memberships never enter this lookup.
    let jumpers = super::pad_groups::accepted_jumpers(view);
    let pad_net = |pad: Pad| {
        board
            .component_pin_for(pad)
            .and_then(|pin| membership.get(&pin).copied())
            .or_else(|| jumpers.get(&pad.footprint)?.iter().find(|set| set.pads.contains(pad.number.as_str())).map(|set| set.net))
    };
    let mut points = Vec::new();
    let mut findings = Vec::new();
    let mut budget = WorkBudget::new(MAX_PROBE_ACCESS_WORK);
    let too_many_probes = || format!("Test-point reports support at most {MAX_REPORT_PROBES} marked test points.");
    for footprint in board.footprints().iter().filter(|footprint| !footprint.test_points.is_empty()) {
        budget.consume(footprint.test_points.len())?;
        if !footprint.test_points.values().any(|flags| marked_sides(*flags, purpose).is_some()) {
            continue;
        }
        let object = format!("footprint-{}", footprint.id);
        let def_pads = board.definition_for(footprint).map_or(0, |def| def.pads.len());
        budget.consume(def_pads)?;
        let pad_map: HashMap<&str, _> = board
            .definition_for(footprint)
            .map(|def| {
                def.pads.iter().map(|land| (land.number.as_str(), footprint.pad_overrides.get(land.number.as_str()).unwrap_or(land))).collect()
            })
            .unwrap_or_default();
        let reference = footprint.reference_on(project).unwrap_or_default();
        for (pad, flags) in &footprint.test_points {
            let Some(sides) = marked_sides(*flags, purpose) else { continue };
            if points.len() >= MAX_REPORT_PROBES {
                return Err(too_many_probes());
            }
            let number = PinNumber::new(pad).ok_or("Invalid marked pad number")?;
            let land = pad_map.get(pad.as_str()).copied().ok_or("Cannot resolve the marked pad's land")?;
            let board_at = footprint.point(land.center);
            points.push(ProbePoint {
                target: ProbeTarget::Pad { footprint: footprint.id, pad: pad.clone() },
                object: object.clone(),
                owner_footprint: Some(object.clone()),
                pad: pad.clone(),
                reference: reference.into(),
                sides,
                board_at,
                at: frame.to_output(board_at),
                size_nm: (land.width_nm, land.height_nm),
                net: pad_net(Pad { board: Some(view.target.board), footprint: footprint.id, number }),
                ambiguous_via_net: false,
                under_part: None,
                nearest_part_gap_nm: None,
                nearest_probe_gap_nm: None,
                part_floor_nm: None,
                probe_floor_nm: None,
            });
        }
    }
    let vias = view.vias().iter().filter_map(|via| Some((via, marked_sides(via.test_points, purpose)?)));
    let via_nets = if baseline.is_some() && vias.clone().next().is_some() {
        // Circular copper has no supported contour yet; a straight-only walk could miss its joins.
        view.require_linear_copper()?;
        check_via_workload(board)?;
        via_nets(view, pad_net)?
    } else {
        BTreeMap::new()
    };
    for (via, sides) in vias {
        if points.len() >= MAX_REPORT_PROBES {
            return Err(too_many_probes());
        }
        let object = via.id.to_string();
        let (net, ambiguous_via_net) = match via_nets.get(&via.id) {
            Some(ViaNet::Assigned(net)) => (Some(*net), false),
            Some(ViaNet::Ambiguous) => {
                findings.push(json!({"kind":"ambiguous_via_net","object":object}));
                (None, true)
            }
            None => (None, false),
        };
        points.push(ProbePoint {
            target: ProbeTarget::Via(via.id),
            object,
            owner_footprint: None,
            pad: String::new(),
            reference: String::new(),
            sides,
            board_at: via.at,
            at: frame.to_output(via.at),
            size_nm: (via.diameter_nm, via.diameter_nm),
            net,
            ambiguous_via_net,
            under_part: None,
            nearest_part_gap_nm: None,
            nearest_probe_gap_nm: None,
            part_floor_nm: None,
            probe_floor_nm: None,
        });
    }
    let nets: Vec<_> = baseline
        .into_iter()
        .flat_map(|baseline| (0..baseline.nets.len()).map(move |index| baseline.net_name(index).ok_or("Cannot resolve an accepted net")))
        .collect::<Result<_, _>>()?;
    if points.iter().filter_map(|point| point.net).any(|index| nets.get(index).is_none()) {
        return Err("Cannot resolve an accepted net".into());
    }

    let (parts, part_outline) = capture_part_outlines(view, &mut budget)?;
    evaluate_part_clearance(&mut points, &parts, &options, &mut findings, &mut budget)?;
    let probes_too_close_truncated = evaluate_probe_spacing(&mut points, &options, &mut findings, &mut budget)?;
    evaluate_probe_density(&points, &options, &mut findings, &mut budget)?;

    Ok(ProbeAccess { part_outline, probes_too_close_truncated, options, nets, points, findings })
}

impl TestPointReport {
    /// Collect the full read-only test-point report for one board, purpose, session opening and revision.
    pub fn collect(view: BoardView<'_>, purpose: Purpose, opening: String, board_revision: u64, options: ProbeOptions) -> Result<Self, String> {
        let board = &view.project().board;
        if board.baseline.is_none() && !board.footprints().is_empty() {
            return Err("Initialize the board's accepted baseline before exporting test points; its accepted nets are unknown.".into());
        }
        let origin = view.placement_origin()?;
        let access = evaluate_probe_access(view, purpose, origin.frame(), options)?;
        let board_digest = board_content_digest(view, Some(origin)).map_err(digest_error)?;
        Ok(Self { board: view.target.board, purpose, origin, opening, board_revision, board_digest, access })
    }

    /// Build the structured report header carried in both the JSON output and command reply.
    pub fn header(&self, stale: bool) -> Value {
        json!({
            "board": self.board,
            "purpose": purpose_name(self.purpose),
            "units": "mm",
            "origin": self.origin,
            "opening": self.opening,
            "board_revision": self.board_revision,
            "board_digest": self.board_digest,
            "part_outline": self.access.part_outline,
            "stale": stale,
            "probes_too_close_truncated": self.access.probes_too_close_truncated,
            "parameters": self.access.options.inspect(),
        })
    }

    /// Serialize each marked test point once into CSV and a structured JSON report.
    pub fn files(&self, points: String, json_name: String, raw_csv: bool) -> [Output; 2] {
        let mut contents = String::from(
            "net_index,net,kind,object,reference,pad,side,x_mm,y_mm,width_mm,height_mm,under_part,nearest_part_gap_mm,nearest_probe_gap_mm\r\n",
        );
        let mut json_rows = Vec::with_capacity(self.access.points.len());
        for row in &self.access.points {
            let (index, name) = row
                .net
                .and_then(|index| Some(((index + 1).to_string(), self.access.nets.get(index)?.as_str())))
                .unwrap_or_else(|| (String::new(), ""));
            let kind = match row.target {
                ProbeTarget::Pad { .. } => "pad",
                ProbeTarget::Via(_) => "via",
            };
            let side = side_name(row.sides);
            let under_part = row.under_part.as_deref().unwrap_or("");
            let part_gap = row.nearest_part_gap_nm.map(mm).unwrap_or_default();
            let probe_gap = row.nearest_probe_gap_nm.map(mm).unwrap_or_default();
            csv_row(
                &mut contents,
                &[
                    &index,
                    &csv_text(name, raw_csv),
                    kind,
                    &row.object,
                    &csv_text(&row.reference, raw_csv),
                    &csv_text(&row.pad, raw_csv),
                    side,
                    &mm(row.at.x_nm),
                    &mm(row.at.y_nm),
                    &mm(row.size_nm.0),
                    &mm(row.size_nm.1),
                    &csv_text(under_part, raw_csv),
                    &part_gap,
                    &probe_gap,
                ],
            );
            json_rows.push(json!({
                "net_index": row.net.map(|i| i + 1),
                "net": self.access.net_name(row),
                "kind": kind,
                "object": row.object,
                "reference": row.reference,
                "pad": row.pad,
                "side": side,
                "x_mm": mm(row.at.x_nm),
                "y_mm": mm(row.at.y_nm),
                "width_mm": mm(row.size_nm.0),
                "height_mm": mm(row.size_nm.1),
                "under_part": row.under_part,
                "nearest_part_gap_mm": row.nearest_part_gap_nm.map(mm),
                "nearest_probe_gap_mm": row.nearest_probe_gap_nm.map(mm),
            }));
        }
        let json_doc = json!({
            "header": self.header(false),
            "test_points": json_rows,
            "findings": self.access.findings,
        });
        let json_text = serde_json::to_string_pretty(&json_doc).unwrap_or_else(|_| "{}".into());
        [Output { name: points, contents }, Output { name: json_name, contents: json_text }]
    }
}

/// Compare each probe against other footprints on the same board side using per-side 2D BVHs,
/// recording `under_part`, `nearest_part_gap_nm`, and `probe_under_part` / `probe_too_close_to_part` findings.
fn evaluate_part_clearance(
    rows: &mut [ProbePoint],
    parts: &[PartOutline],
    options: &ProbeOptions,
    findings: &mut Vec<Value>,
    budget: &mut WorkBudget,
) -> Result<(), String> {
    if rows.is_empty() || parts.is_empty() {
        return Ok(());
    }
    let top_indices: Vec<usize> = (0..parts.len()).filter(|&i| !parts[i].bottom).collect();
    let bottom_indices: Vec<usize> = (0..parts.len()).filter(|&i| parts[i].bottom).collect();
    let top_bvh = Bvh::build(top_indices, |i| parts[i].bounds, budget)?;
    let bottom_bvh = Bvh::build(bottom_indices, |i| parts[i].bounds, budget)?;
    let mut stack = Vec::new();
    for row in rows {
        let mut best: Option<(Gap, usize)> = None;
        let owner = row.owner_footprint.as_deref();
        let point = row.board_at;
        // A containing part must not prune the search for a different part's clearance.
        let mut containing: Option<usize> = None;
        let mut eval_part = |part_idx: usize, current_best: Option<(Gap, usize)>, budget: &mut WorkBudget| -> Result<Option<Gap>, String> {
            let part = &parts[part_idx];
            if owner == Some(part.id.as_str()) {
                return Ok(None);
            }
            let limit_nm = current_best.map(|(best_dist, _)| best_dist.rounded);
            if let Some(best_dist) = limit_nm
                && aabb_dist_sq(point, part.bounds) > max_dist_sq_for_rounded(best_dist)
            {
                return Ok(None);
            }
            let gap = distance_to_part_nm(point, part, limit_nm, budget)?;
            if gap.positive {
                Ok(Some(gap))
            } else {
                containing = Some(containing.map_or(part_idx, |idx| idx.min(part_idx)));
                Ok(None)
            }
        };
        if probe_on_top(row.sides) {
            top_bvh.nearest(point, &mut best, &mut stack, budget, &mut eval_part)?;
        }
        if probe_on_bottom(row.sides) {
            bottom_bvh.nearest(point, &mut best, &mut stack, budget, &mut eval_part)?;
        }
        row.part_floor_nm = best.map(|(gap, _)| gap.floor);
        let outline_name = |part: &PartOutline| match part.kind {
            OutlineKind::Courtyard => "courtyard",
            OutlineKind::Body => "body",
        };
        if let Some(idx) = containing {
            let part = &parts[idx];
            row.under_part = Some(part.reference.clone());
            row.nearest_part_gap_nm = Some(0);
            if !options.allow_under_part {
                findings.push(json!({
                    "kind": "probe_under_part",
                    "object": row.object,
                    "pad": row.pad,
                    "part": part.reference,
                    "part_outline": outline_name(part),
                    "side": side_name(row.sides),
                    "x_mm": mm(row.at.x_nm),
                    "y_mm": mm(row.at.y_nm),
                }));
                continue;
            }
        }
        if let Some((gap, idx)) = best {
            let part = &parts[idx];
            row.nearest_part_gap_nm.get_or_insert(gap.rounded);
            if row.is_part_obstructed(options) {
                findings.push(json!({
                    "kind": "probe_too_close_to_part",
                    "object": row.object,
                    "pad": row.pad,
                    "part": part.reference,
                    "part_outline": outline_name(part),
                    "side": side_name(row.sides),
                    "x_mm": mm(row.at.x_nm),
                    "y_mm": mm(row.at.y_nm),
                    "gap_mm": mm(gap.rounded),
                    "min_part_gap_mm": mm(options.min_part_gap_nm),
                }));
            }
        }
    }
    Ok(())
}

/// Compare every pair of probes sharing a board side using per-side 2D BVHs, updating
/// `nearest_probe_gap_nm` and emitting up to [`MAX_PROBE_SPACING_FINDINGS`] `probes_too_close`
/// findings in deterministic `(i, j)` order. Returns `true` when additional violating pairs exist.
fn evaluate_probe_spacing(
    rows: &mut [ProbePoint],
    options: &ProbeOptions,
    findings: &mut Vec<Value>,
    budget: &mut WorkBudget,
) -> Result<bool, String> {
    if rows.len() < 2 {
        return Ok(false);
    }
    let point_bounds = |i: usize| {
        let p = rows[i].board_at;
        [p.x_nm, p.y_nm, p.x_nm, p.y_nm]
    };
    let top_indices: Vec<usize> = (0..rows.len()).filter(|&i| probe_on_top(rows[i].sides)).collect();
    let bottom_indices: Vec<usize> = (0..rows.len()).filter(|&i| probe_on_bottom(rows[i].sides)).collect();
    let top_bvh = Bvh::build(top_indices, point_bounds, budget)?;
    let bottom_bvh = Bvh::build(bottom_indices, point_bounds, budget)?;

    let mut stack = Vec::new();
    let mut nearest_gaps: Vec<Option<i128>> = vec![None; rows.len()];
    let close_limit_sq = i128::from(options.min_probe_spacing_nm).pow(2) - 1;
    let mut close_neighbors = Vec::new();
    let mut spacing_findings = 0usize;
    let mut truncated = false;

    for i in 0..rows.len() {
        let p = rows[i].board_at;
        let on_top = probe_on_top(rows[i].sides);
        let on_bottom = probe_on_bottom(rows[i].sides);

        let mut best = None;
        if on_top {
            top_bvh.nearest_distance(p, &mut best, &mut stack, budget, |j| (j != i).then(|| point_distance_sq(p, rows[j].board_at)))?;
        }
        if on_bottom {
            bottom_bvh.nearest_distance(p, &mut best, &mut stack, budget, |j| (j != i).then(|| point_distance_sq(p, rows[j].board_at)))?;
        }
        nearest_gaps[i] = best;

        if close_limit_sq >= 0 && !truncated {
            close_neighbors.clear();
            if on_top {
                top_bvh.within_dist_sq_after(p, close_limit_sq, i, &mut stack, budget, |j| close_neighbors.push(j))?;
            }
            if on_bottom {
                bottom_bvh.within_dist_sq_after(p, close_limit_sq, i, &mut stack, budget, |j| close_neighbors.push(j))?;
            }
            close_neighbors.sort_unstable();
            close_neighbors.dedup();
            for &j in &close_neighbors {
                budget.consume(1)?;
                let squared = point_distance_sq(p, rows[j].board_at);
                if squared <= close_limit_sq {
                    if spacing_findings >= MAX_PROBE_SPACING_FINDINGS {
                        truncated = true;
                        break;
                    }
                    spacing_findings += 1;
                    let mid_x = ((i128::from(rows[i].at.x_nm) + i128::from(rows[j].at.x_nm)) / 2) as i64;
                    let mid_y = ((i128::from(rows[i].at.y_nm) + i128::from(rows[j].at.y_nm)) / 2) as i64;
                    findings.push(json!({
                        "kind": "probes_too_close",
                        "first": {
                            "object": rows[i].object,
                            "pad": rows[i].pad,
                            "side": side_name(rows[i].sides),
                            "x_mm": mm(rows[i].at.x_nm),
                            "y_mm": mm(rows[i].at.y_nm),
                        },
                        "second": {
                            "object": rows[j].object,
                            "pad": rows[j].pad,
                            "side": side_name(rows[j].sides),
                            "x_mm": mm(rows[j].at.x_nm),
                            "y_mm": mm(rows[j].at.y_nm),
                        },
                        "x_mm": mm(mid_x),
                        "y_mm": mm(mid_y),
                        "distance_mm": mm(Gap::radial(squared, 0).rounded),
                        "min_probe_spacing_mm": mm(options.min_probe_spacing_nm),
                    }));
                }
            }
        }
    }

    for (row, gap) in rows.iter_mut().zip(nearest_gaps) {
        let gap = gap.map(|squared| Gap::radial(squared, 0));
        row.nearest_probe_gap_nm = gap.map(|g| g.rounded);
        row.probe_floor_nm = gap.map(|g| g.floor);
    }
    Ok(truncated)
}

/// Bucket probes per board face into square cells of `density_cell_mm` and emit one
/// `density_exceeded` finding per cell exceeding `max_probes_per_cm2 * cell_area_cm2`.
fn evaluate_probe_density(rows: &[ProbePoint], options: &ProbeOptions, findings: &mut Vec<Value>, budget: &mut WorkBudget) -> Result<(), String> {
    let Some(max_per_cm2) = options.max_probes_per_cm2 else {
        return Ok(());
    };
    budget.consume(rows.len())?;
    let cell_nm = options.density_cell_nm;
    let cell_area_cm2 = (cell_nm as f64 / 10_000_000.0).powi(2);
    let cell_limit = max_per_cm2 * cell_area_cm2;
    let mut buckets: BTreeMap<(&'static str, i64, i64), usize> = BTreeMap::new();
    for row in rows {
        let cx = row.at.x_nm.div_euclid(cell_nm);
        let cy = row.at.y_nm.div_euclid(cell_nm);
        match row.sides {
            Sides::Top => *buckets.entry(("top", cx, cy)).or_insert(0) += 1,
            Sides::Bottom => *buckets.entry(("bottom", cx, cy)).or_insert(0) += 1,
            Sides::Both => {
                *buckets.entry(("top", cx, cy)).or_insert(0) += 1;
                *buckets.entry(("bottom", cx, cy)).or_insert(0) += 1;
            }
        }
    }
    for ((face, cx, cy), count) in buckets {
        if (count as f64) > cell_limit + 1e-12 {
            let origin_x_nm = cx.saturating_mul(cell_nm);
            let origin_y_nm = cy.saturating_mul(cell_nm);
            findings.push(json!({
                "kind": "density_exceeded",
                "side": face,
                "x_mm": mm(origin_x_nm),
                "y_mm": mm(origin_y_nm),
                "cell_origin": {"x_mm": mm(origin_x_nm), "y_mm": mm(origin_y_nm)},
                "cell_mm": mm(cell_nm),
                "count": count,
                "limit": cell_limit,
                "max_probes_per_cm2": max_per_cm2,
            }));
        }
    }
    Ok(())
}

/// Find the header of a standalone report, the inner reply, or a full command result.
fn report_header(report: &mut Value) -> Result<&mut serde_json::Map<String, Value>, CommandError> {
    let header = if report.get("header").is_some() {
        report.get_mut("header")
    } else {
        report.get_mut("test_points").and_then(|reply| reply.get_mut("header"))
    };
    header.and_then(Value::as_object_mut).ok_or_else(|| CommandError::InvalidParams("expected a test-point report header object".into()))
}

/// Convert exact integer nanometers to fixed six-place millimeters without floating-point rounding or negative zero.
fn mm(nm: i64) -> String {
    let magnitude = nm.unsigned_abs();
    let sign = if nm < 0 { "-" } else { "" };
    format!("{sign}{}.{:06}", magnitude / 1_000_000, magnitude % 1_000_000)
}

/// Prefix formula-like authored text before CSV quoting, unless exact interchange was requested.
/// Leave generated numeric fields, including negative coordinates, outside this text transform.
fn csv_text(value: &str, raw_csv: bool) -> Cow<'_, str> {
    let prefix = value.trim_start_matches(|ch: char| ch.is_whitespace() || ch.is_control() || ch == '\u{feff}');
    if !raw_csv && (value.starts_with(['\t', '\r', '\n']) || prefix.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])) {
        Cow::Owned(format!("'{value}"))
    } else {
        Cow::Borrowed(value)
    }
}

/// Preserve field spelling with CSV quoting and doubled quotes. Use CRLF record separators.
fn csv_row(output: &mut String, fields: &[&str]) {
    for (index, field) in fields.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        if field.contains([',', '"', '\r', '\n']) {
            output.push('"');
            output.push_str(&field.replace('"', "\"\""));
            output.push('"');
        } else {
            output.push_str(field);
        }
    }
    output.push_str("\r\n");
}

/// Most filesystems limit one path component to 255 bytes.
const MAX_FILE_NAME_BYTES: usize = 255;
/// The longest suffix of a returned file name; every prefix leaves room for it.
const LONGEST_FILE_SUFFIX: &str = "-test-points-raw.csv";
/// Hexadecimal digits of the full-name hash that a shortened prefix carries.
const FILE_NAME_HASH_DIGITS: usize = 8;

/// Build the `project-board-purpose` prefix shared by both returned files. Long names are
/// shortened so even the longest suffix fits one 255-byte path component; a shortened prefix
/// adds a hash of the full sanitized names so different long names keep different files.
/// [`file_part`] output is ASCII, so byte lengths and slice boundaries are character boundaries.
fn file_prefix(project: &str, board: &str, label: &str) -> String {
    let (project, board) = (file_part(project), file_part(board));
    let budget = MAX_FILE_NAME_BYTES - LONGEST_FILE_SUFFIX.len() - label.len() - 2;
    if project.len() + board.len() <= budget {
        return format!("{project}-{board}-{label}");
    }
    let hash = format!("{:x}", Sha256::digest(format!("{project}\0{board}")));
    let budget = budget - FILE_NAME_HASH_DIGITS - 1;
    let half = budget / 2;
    let (keep_project, keep_board) = if project.len() <= half {
        (project.len(), budget - project.len())
    } else if board.len() <= budget - half {
        (budget - board.len(), board.len())
    } else {
        (half, budget - half)
    };
    format!("{}-{}-{}-{label}", &project[..keep_project], &board[..keep_board], &hash[..FILE_NAME_HASH_DIGITS])
}

/// True for a lowercase or uppercase 64-digit hexadecimal SHA-256 rendering.
fn is_sha256_hex(text: &&str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl Session {
    /// Identify this session's current opening without exposing its salt. Numeric revisions
    /// can coincide in sessions that opened the same file independently.
    fn test_point_report_opening(&self, salt: &Uuid) -> String {
        let mut digest = Sha256::new();
        digest.update(b"pcbcraft:test-point-opening:1\0");
        digest.update(salt.as_bytes());
        digest.update(self.history_root_revision().to_le_bytes());
        format!("{:x}", digest.finalize())
    }

    /// Resolve the same board, report rows and file prefix for the text and PDF exports.
    fn collect_test_points(&self, params: &Value) -> Result<(BoardView<'_>, TestPointReport, String), CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let purpose: Purpose = serde_json::from_value(params.get("purpose").cloned().unwrap_or_default())
            .map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let options = ProbeOptions::parse(params)?;
        let salt = match self.test_point_report_identity.get() {
            Some(existing) => existing,
            None => {
                let fresh = crate::fresh_id()?;
                self.test_point_report_identity.get_or_init(|| fresh)
            }
        };
        let opening = self.test_point_report_opening(salt);
        let report = TestPointReport::collect(view, purpose, opening, self.revision, options).map_err(CommandError::Unavailable)?;
        let prefix = file_prefix(&project.name, view.name(), purpose_name(purpose));
        Ok((view, report, prefix))
    }

    /// Produce the board-scoped command result; a dry run computes the same findings, header
    /// and file names without encoding file contents. Neither mode writes to disk.
    pub(crate) fn test_point_report(&self, params: &Value, include_contents: bool) -> Result<Value, CommandError> {
        let (_, report, prefix) = self.collect_test_points(params)?;
        let raw_csv = params.get("raw_csv").and_then(Value::as_bool) == Some(true);
        let suffix = if raw_csv { "-raw.csv" } else { ".csv" };
        let points = format!("{prefix}-test-points{suffix}");
        let json_name = format!("{prefix}-test-points.json");
        let files = if include_contents && params.get("dry_run").and_then(Value::as_bool) != Some(true) {
            json!(report.files(points, json_name, raw_csv))
        } else {
            json!([{"name":points},{"name":json_name}])
        };
        Ok(json!({
            "board": report.board,
            "origin": report.origin,
            "units": "mm",
            "header": report.header(false),
            "files": files,
            "findings": report.access.findings,
        }))
    }

    /// Check a saved JSON report or command reply and update its `header.stale` flag. Within
    /// the opening that exported it, any later revision makes the report stale. Across openings,
    /// including other sessions and reopenings of the same file, only a changed board digest does,
    /// so revisions this session spent on other projects never stale an unchanged board.
    /// Reject reports without valid staleness metadata. Hex digits are compared without regard
    /// to case, so an uppercase digest or opening is checked like its lowercase form.
    pub fn check_test_point_report_staleness(&self, board: Option<&str>, report: &mut Value) -> Result<bool, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(board)?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let header = report_header(report)?;
        let revision = header
            .get("board_revision")
            .and_then(Value::as_u64)
            .ok_or_else(|| CommandError::InvalidParams("expected a test-point report board_revision".into()))?;
        let recorded = header
            .get("board_digest")
            .and_then(Value::as_str)
            .filter(is_sha256_hex)
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| CommandError::InvalidParams("expected a test-point report SHA-256 board_digest".into()))?;
        let opening = header
            .get("opening")
            .and_then(Value::as_str)
            .filter(is_sha256_hex)
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| CommandError::InvalidParams("expected a test-point report opening".into()))?;
        // A session that has not exported a report has no salt, so no report is from this opening.
        let same_opening = self.test_point_report_identity.get().is_some_and(|salt| opening == self.test_point_report_opening(salt));
        // If the origin is no longer resolvable, None cannot match a previously exported report.
        let stale = (same_opening && revision < self.revision)
            || recorded
                != board_content_digest(view, view.placement_origin().ok()).map_err(|error| CommandError::Unavailable(digest_error(error)))?;
        header.insert("stale".into(), json!(stale));
        Ok(stale)
    }
}

#[cfg(test)]
mod tests;
