//! Copper connectivity read from the package's own geometry: every copper plot, the board
//! profile and the drill files, without consulting the board model.
//!
//! Each copper layer is the union of its plotted marks, less the non-plated openings drilled or
//! routed through it, clipped to the board the profile encloses. Marks are united in groups whose
//! boxes meet, so the geometry kernel's size limit applies to one such group rather than to the
//! whole layer. A group can hold copper that does not touch, such as long parallel diagonal
//! tracks whose boxes overlap, and is then limited as a whole. Pads and holes are tested only
//! against islands whose boxes meet theirs, and the work of the whole read-back is bounded by
//! [`WORK_BUDGET`]. Its separate islands are the nodes; a plated hole joins every island its
//! barrel meets, on every layer. A pad named by a `.P` attribute lies on every island its marks
//! meet; it does not join them, so two pieces of one pad, or two pads with one name, are
//! connected only through copper or holes. A pad or hole that only touches an island at its
//! boundary does not meet it.

use super::super::{LayerRole, Mark, Package, gerber::trapezoids};
use super::{Gap, GapKind, PadKey, contact::Outline};
use crate::board::{clearance::index::Tree, layer_copper::touching_groups_within};
use crate::schematic::Point;
use pcbcraft_geometry::{
    GeometryError,
    planar::{Operation, Regions},
};
use std::collections::{BTreeMap, BTreeSet};

/// Profile marks allowed while the board region is built from its closed loops.
const PROFILE_BUDGET: usize = 1_000_000;

/// Work units one package's copper read-back may spend before it stops with an
/// `unsupported_geometry` gap, which makes the verdict incomplete. The check cannot be
/// interrupted once it runs, so this bounds it for the desktop worker and for MCP alike.
///
/// A unit is one box search while marks are grouped by their boxes, or one candidate such a
/// search returns, one mark entering one geometry-kernel union attempt (a union refused for its size
/// and retried in halves charges its marks again at each level), one island built, one search of
/// a layer's island index for a pad or hole mark, or one exact contact test between a mark and
/// an island whose boxes meet. The reader admits at most `MAX_MARKS` (1,000,000) marks per
/// package. A pour at that limit, read back as four-edge trapezoids, splits about nine times
/// under the kernel's 8,192-edge union limit, so its unions cost about ten units per mark; the
/// remaining six million units still allow several contact tests for every pad and hole. The
/// shipped examples and the large engine tests spend a few thousand to a few tens of thousands
/// of units.
pub(super) const WORK_BUDGET: usize = 16 * super::super::MAX_MARKS;

/// The work an extraction may still do; see [`WORK_BUDGET`].
struct Work(usize);

/// The work budget ran out before the read-back finished.
struct OverBudget;

impl Work {
    /// Spend `cost` units. Fails, leaving the remainder unchanged, when fewer are left.
    fn charge(&mut self, cost: usize) -> Result<(), OverBudget> {
        self.0 = self.0.checked_sub(cost).ok_or(OverBudget)?;
        Ok(())
    }
}

/// Why a union of copper marks stopped short of a result.
enum Failure {
    Geometry(GeometryError),
    OverBudget,
}

impl From<GeometryError> for Failure {
    fn from(error: GeometryError) -> Self {
        Self::Geometry(error)
    }
}

impl From<OverBudget> for Failure {
    fn from(_: OverBudget) -> Self {
        Self::OverBudget
    }
}

/// The connectivity the package's files describe.
#[derive(Debug)]
pub(crate) struct Extracted {
    /// Each pad name the copper plots use and the connected groups of copper its marks meet,
    /// sorted and distinct. Equal values mean electrical contact through the plotted copper
    /// and plated holes; more than one value means the marks with that name are not all
    /// connected. An empty list means no copper of the pad survived the profile and the
    /// non-plated openings.
    pub pads: BTreeMap<PadKey, Vec<usize>>,
    /// The X2 copper layer numbers the package plots, top first.
    pub copper_layers: Vec<u8>,
    pub plated_holes: usize,
    pub non_plated_holes: usize,
}

/// A disjoint-set forest over islands, holes and pads.
struct Groups(Vec<usize>);

impl Groups {
    /// Add a node in a group of its own and return its index.
    fn node(&mut self) -> usize {
        self.0.push(self.0.len());
        self.0.len() - 1
    }

    /// The representative of `node`'s group, halving the path on the way.
    fn find(&mut self, mut node: usize) -> usize {
        while self.0[node] != node {
            self.0[node] = self.0[self.0[node]];
            node = self.0[node];
        }
        node
    }

    /// Merge the groups of `a` and `b`, keeping the smaller representative.
    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        let (low, high) = (a.min(b), a.max(b));
        self.0[high] = low;
    }
}

/// One island of a copper layer with its envelope, for quick rejection, and its indexed
/// boundary, for exact contact without a Boolean against the whole island.
pub(super) struct Island {
    node: usize,
    material: Regions,
    bounds: [f64; 4],
    pub(super) outline: Outline,
}

impl Island {
    /// The island of `material` as group node `node`, or `None` for empty material. Fails when
    /// the kernel cannot report its boundary as lines and arcs.
    pub(super) fn new(node: usize, material: Regions) -> pcbcraft_geometry::Result<Option<Self>> {
        let Some(bounds) = material.bounds_nm() else { return Ok(None) };
        let outline = Outline::new(&material, bounds)?;
        Ok(Some(Self { node, material, bounds, outline }))
    }

    /// Whether `point` lies in the island's material: the indexed ray test, or the kernel's
    /// classification when the point is near the boundary or the ray is ambiguous. `None` on
    /// the boundary.
    fn inside(&self, point: [i64; 2]) -> pcbcraft_geometry::Result<Option<bool>> {
        match self.outline.inside(point.map(|value| value as f64)) {
            Some(inside) => Ok(Some(inside)),
            None => self.material.contains(point),
        }
    }
}

/// Extract the connected copper groups of every named pad. The caller has already checked that
/// the required files are present. Returns a gap of kind `unsupported_geometry` when the profile
/// is not a set of simple closed loops, two plots claim one copper layer, or the geometry
/// kernel refuses a shape or an operation, such as a group of copper marks whose boxes meet and
/// whose outline is too large for it, or the read-back needs more than [`WORK_BUDGET`]. A named
/// pad whose marks meet no island on any layer has an empty group list.
pub(crate) fn extract(package: &Package) -> Result<Extracted, Gap> {
    extract_within(package, WORK_BUDGET)
}

/// [`extract`] with `budget` work units in place of [`WORK_BUDGET`]. Islands are indexed by
/// their boxes, so a pad or hole mark is tested only against islands whose boxes meet its own.
/// When the work runs out, returns an `unsupported_geometry` gap saying so; within the budget the
/// result does not depend on it.
pub(super) fn extract_within(package: &Package, budget: usize) -> Result<Extracted, Gap> {
    let unsupported = |message: String| Gap { kind: GapKind::UnsupportedGeometry, message };
    let geometry = |error: GeometryError| unsupported(format!("The copper geometry could not be evaluated: {error}"));
    let over = |_: OverBudget| {
        unsupported(format!(
            "The copper needs more work than the check allows ({budget} units of boxes grouped, marks united, islands built and contacts tested), so its connectivity was not evaluated."
        ))
    };
    let failed = |failure: Failure| match failure {
        Failure::Geometry(error) => geometry(error),
        Failure::OverBudget => over(OverBudget),
    };
    let mut work = Work(budget);
    let board = board_region(package)?;
    let mut cuts = Vec::new();
    let mut non_plated_holes = 0;
    for layer in package.layers.iter().filter(|layer| layer.role == LayerRole::NonPlatedDrill) {
        for mark in &layer.marks {
            cuts.extend(region(mark).map_err(geometry)?);
            non_plated_holes += 1;
        }
    }
    let cut = if cuts.is_empty() { None } else { Some(Regions::union_all(&cuts).map_err(geometry)?) };

    let mut copper: Vec<_> = package.layers.iter().filter(|layer| layer.copper.is_some()).collect();
    copper.sort_by_key(|layer| layer.copper);
    let copper_layers: Vec<u8> = copper.iter().filter_map(|layer| layer.copper).collect();
    if copper_layers.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(unsupported("Two copper plots claim the same copper layer number.".into()));
    }

    let mut groups = Groups(Vec::new());
    let mut layers = Vec::with_capacity(copper.len());
    let mut pads = BTreeMap::<PadKey, Vec<usize>>::new();
    for layer in &copper {
        let shapes = layer.marks.iter().map(region).collect::<Result<Vec<_>, _>>().map_err(geometry)?;
        let pieces: Vec<(&Regions, [f64; 4])> = shapes.iter().flatten().filter_map(|shape| shape.bounds_nm().map(|bounds| (shape, bounds))).collect();
        let bounds: Vec<[f64; 4]> = pieces.iter().map(|(_, bounds)| *bounds).collect();
        let mut islands = Vec::new();
        // Groups whose boxes do not meet share no copper, so each is united, cut and clipped on
        // its own and yields islands of its own.
        // Grouping is charged too: many mutually overlapping boxes cost a search each.
        let grouped = touching_groups_within(&bounds, &mut |cost| work.charge(cost).is_ok());
        for group in grouped.ok_or(Failure::OverBudget).map_err(failed)? {
            let mut members: Vec<_> = group.iter().map(|&index| pieces[index]).collect();
            let envelope = envelope(&members);
            let mut material = united(&mut members, &mut work).map_err(failed)?;
            if let Some(cut) = &cut
                && !material.is_empty()
                && cut.may_intersect_box(envelope).map_err(geometry)?
            {
                material = material.boolean(cut, Operation::Difference).map_err(geometry)?;
            }
            if !material.is_empty() && !board.covers_box(envelope).map_err(geometry)? {
                material = material.boolean(&board, Operation::Intersection).map_err(geometry)?;
            }
            for material in material.islands() {
                work.charge(1).map_err(over)?;
                let node = groups.node();
                islands.extend(Island::new(node, material).map_err(geometry)?);
            }
        }
        let index = Tree::new(islands.iter().map(|island| island.bounds).collect());
        // A pad lies on each island its marks meet, without joining them. A layer where its
        // marks meet none, because clipping or a non-plated opening removed them, adds no copper;
        // a pad with no copper left on any layer keeps no group and is reported missing.
        for pad in &layer.pads {
            if pad.pin.is_empty() {
                continue;
            }
            let mut met = Vec::new();
            for at in pad.marks.clone() {
                let (Some(mark), Some(Some(shape))) = (layer.marks.get(at), shapes.get(at)) else { continue };
                let candidates = index.candidates(mark_box(mark), 0.);
                work.charge(candidates.len().saturating_add(1)).map_err(over)?;
                for island in candidates.into_iter().filter_map(|candidate| islands.get(candidate)) {
                    if touches(island, mark, shape).map_err(geometry)? {
                        met.push(island.node);
                    }
                }
            }
            pads.entry((pad.reference.clone(), pad.pin.clone())).or_default().extend(met);
        }
        layers.push((layer.copper, islands, index));
    }

    let mut plated_holes = 0;
    for layer in package.layers.iter().filter(|layer| layer.role == LayerRole::PlatedDrill) {
        for mark in &layer.marks {
            plated_holes += 1;
            let Some(hole) = region(mark).map_err(geometry)? else { continue };
            let node = groups.node();
            // A blind or buried via joins only the copper layers its file names.
            let reached =
                |copper: &Option<u8>| layer.drilled.is_none_or(|[first, last]| copper.is_some_and(|number| (first..=last).contains(&number)));
            for (_, islands, index) in layers.iter().filter(|(copper, ..)| reached(copper)) {
                let candidates = index.candidates(mark_box(mark), 0.);
                work.charge(candidates.len().saturating_add(1)).map_err(over)?;
                for island in candidates.into_iter().filter_map(|candidate| islands.get(candidate)) {
                    if touches(island, mark, &hole).map_err(geometry)? {
                        groups.join(node, island.node);
                    }
                }
            }
        }
    }
    let pads = pads
        .into_iter()
        .map(|(key, nodes)| {
            let mut roots: Vec<usize> = nodes.into_iter().map(|node| groups.find(node)).collect();
            roots.sort_unstable();
            roots.dedup();
            (key, roots)
        })
        .collect();
    Ok(Extracted { pads, copper_layers, plated_holes, non_plated_holes })
}

/// The union of `parts`, each a shape and its envelope in board nanometres. When the geometry
/// kernel refuses the whole batch for its size, such as a pour read back as thousands of
/// trapezoids, the batch is split in two at the median centre along the longer side of its
/// envelope, each half is united the same way, and the halves are joined (see [`join`]). If the
/// kernel cannot join the halves for any reason but size, the batch is split once more across
/// the other side, which puts the seam between the halves elsewhere. A result too large for the
/// kernel, and any other refusal, is returned as the error. Each attempt charges its parts to
/// `work`, and running out stops with [`Failure::OverBudget`]. Reorders `parts`.
fn united(parts: &mut [(&Regions, [f64; 4])], work: &mut Work) -> Result<Regions, Failure> {
    work.charge(parts.len())?;
    if let [(only, _)] = parts {
        return Ok((*only).clone());
    }
    let inputs: Vec<Regions> = parts.iter().map(|(shape, _)| (*shape).clone()).collect();
    match Regions::union_all(&inputs) {
        Err(error) if error.is_size_limit() && parts.len() > 1 => {}
        result => return Ok(result?),
    }
    let envelope = envelope(parts);
    let longer = usize::from(envelope[3] - envelope[1] > envelope[2] - envelope[0]);
    match halves(parts, longer, work)? {
        Err(error) if !error.is_size_limit() => Ok(halves(parts, 1 - longer, work)??),
        joined => Ok(joined?),
    }
}

/// Split `parts` at the median centre along `axis` (0 for x, 1 for y) and unite each half with
/// [`united`], charging `work`. The outer error is a half that could not be united or the work
/// running out; the inner result is the [`join`] of the two halves.
fn halves(parts: &mut [(&Regions, [f64; 4])], axis: usize, work: &mut Work) -> Result<pcbcraft_geometry::Result<Regions>, Failure> {
    let middle = parts.len() / 2;
    parts.select_nth_unstable_by(middle, |(_, a), (_, b)| (a[axis] + a[axis + 2]).total_cmp(&(b[axis] + b[axis + 2])));
    let (low, high) = parts.split_at_mut(middle);
    let pair = [united(low, work)?, united(high, work)?];
    Ok(join(&pair))
}

/// Join two united halves. A batch union is tried first, since it falls back to a second kernel
/// method when its first one fails; when the two outlines together are more than it may take,
/// one Boolean joins them, which the kernel limits by its result rather than by its inputs.
fn join(pair: &[Regions; 2]) -> pcbcraft_geometry::Result<Regions> {
    match Regions::union_all(pair) {
        Err(error) if error.is_size_limit() => pair[0].boolean(&pair[1], Operation::Union),
        result => result,
    }
}

/// The smallest box holding every envelope of `parts`; inverted infinities when it is empty.
fn envelope(parts: &[(&Regions, [f64; 4])]) -> [f64; 4] {
    parts.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |e, (_, b)| {
        [e[0].min(b[0]), e[1].min(b[1]), e[2].max(b[2]), e[3].max(b[3])]
    })
}

/// The envelope of `mark` in board nanometres, `[min_x, min_y, max_x, max_y]`.
fn mark_box(mark: &Mark) -> [f64; 4] {
    let [low, high] = mark.bounds();
    [low.x_nm as f64, low.y_nm as f64, high.x_nm as f64, high.y_nm as f64]
}

/// Whether `shape`, the material of `mark`, shares area with `island`. A shared boundary alone
/// is not contact.
///
/// Disjoint envelopes disprove contact. A stroke (a hole, a round pad or a track) is decided
/// from the island's indexed boundary: a boundary piece nearer than its radius proves contact,
/// and with none the stroke's core is wholly inside or outside. For other marks, an envelope
/// that no boundary piece meets is wholly inside or outside; a probe point of the mark inside
/// the island proves contact; otherwise the exact intersection decides.
pub(super) fn touches(island: &Island, mark: &Mark, shape: &Regions) -> pcbcraft_geometry::Result<bool> {
    let [low, high] = mark.bounds();
    let envelope = mark_box(mark);
    if envelope[0] > island.bounds[2] || envelope[2] < island.bounds[0] || envelope[1] > island.bounds[3] || envelope[3] < island.bounds[1] {
        return Ok(false);
    }
    if let Mark::Stroke { ends: [a, b], diameter_nm } = mark
        && let Some(near) = island.outline.stroke_near([a, b].map(|p| [p.x_nm as f64, p.y_nm as f64]), *diameter_nm as f64 / 2.)
    {
        if near {
            return Ok(true);
        }
        if let Some(inside) = island.inside([a.x_nm, a.y_nm])? {
            return Ok(inside);
        }
    }
    if !island.outline.meets_box(envelope)
        && let Some(inside) = island.inside([(low.x_nm + high.x_nm) / 2, (low.y_nm + high.y_nm) / 2])?
    {
        return Ok(inside);
    }
    if let Some(point) = probe(mark)
        && island.inside(point)? == Some(true)
    {
        return Ok(true);
    }
    if !island.material.may_intersect_box(envelope)? {
        return Ok(false);
    }
    Ok(!island.material.boolean(shape, Operation::Intersection)?.is_empty())
}

/// A point inside a mark's material: a stroke's start, a strip's middle, a rectangle's centre or
/// the vertex mean of a convex polygon. `None` for any other polygon, whose vertex mean may lie
/// outside it. Only used to prove contact quickly.
fn probe(mark: &Mark) -> Option<[i64; 2]> {
    match mark {
        Mark::Stroke { ends: [a, _], .. } => Some([a.x_nm, a.y_nm]),
        Mark::Strip { ends: [a, b], .. } => Some([(a.x_nm + b.x_nm) / 2, (a.y_nm + b.y_nm) / 2]),
        Mark::Rectangle { center, .. } => Some([center.x_nm, center.y_nm]),
        Mark::Polygon(points) => {
            let points = distinct(&points.iter().map(|p| [p.x_nm, p.y_nm]).collect::<Vec<_>>());
            if !convex(&points) {
                return None;
            }
            let count = points.len() as i64;
            let (x, y) = points.iter().fold((0_i64, 0_i64), |(x, y), p| (x + p[0], y + p[1]));
            Some([x / count, y / count])
        }
    }
}

/// The vertices without consecutive repeats or a closing copy of the first.
fn distinct(points: &[[i64; 2]]) -> Vec<[i64; 2]> {
    let mut points = points.to_vec();
    points.dedup();
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    points
}

/// Whether distinct vertices bound a convex polygon with area: every turn has the same sense,
/// straight runs aside, and the outline turns once, so its x and its y directions each reverse
/// exactly twice. The second condition refuses self-crossing stars, whose turns agree.
fn convex(points: &[[i64; 2]]) -> bool {
    let count = points.len();
    if count < 3 {
        return false;
    }
    let mut sense = 0;
    for index in 0..count {
        let [a, b, c] = [points[index], points[(index + 1) % count], points[(index + 2) % count]];
        let turn = i128::from(b[0] - a[0]) * i128::from(c[1] - b[1]) - i128::from(b[1] - a[1]) * i128::from(c[0] - b[0]);
        match (sense, turn.signum()) {
            (_, 0) => {}
            (0, turn) => sense = turn,
            (sense, turn) if sense != turn => return false,
            _ => {}
        }
    }
    let reversals = |axis: usize| {
        let signs: Vec<i64> =
            points.iter().zip(points.iter().cycle().skip(1)).map(|(a, b)| (b[axis] - a[axis]).signum()).filter(|sign| *sign != 0).collect();
        signs.iter().zip(signs.iter().cycle().skip(1)).filter(|(a, b)| a != b).count()
    };
    sense != 0 && reversals(0) == 2 && reversals(1) == 2
}

/// The material of one plotted mark, or `None` for a mark with no area, such as a collapsed
/// region. A stroke with equal ends is a circle; otherwise it is a capsule with round caps. A
/// strip is a rectangle with square ends, its corners rounded to whole nanometres no farther from
/// the ends than half its width (see [`strip_offset`]).
fn region(mark: &Mark) -> pcbcraft_geometry::Result<Option<Regions>> {
    let xy = |p: &Point| [p.x_nm, p.y_nm];
    match mark {
        Mark::Stroke { ends: [a, b], diameter_nm } if a == b => Regions::circle(xy(a), *diameter_nm).map(Some),
        Mark::Stroke { ends: [a, b], diameter_nm } => Regions::rounded_core(&[xy(a), xy(b)], *diameter_nm as f64 / 2.).map(Some),
        Mark::Strip { ends: [a, b], width_nm } => {
            let [nx, ny] = strip_offset(*a, *b, *width_nm);
            polygon(&[[a.x_nm + nx, a.y_nm + ny], [b.x_nm + nx, b.y_nm + ny], [b.x_nm - nx, b.y_nm - ny], [a.x_nm - nx, a.y_nm - ny]])
        }
        Mark::Rectangle { center, size_nm } => Regions::centered_rectangle(*size_nm)?.place_profile(xy(center)).map(Some).ok_or_else(|| {
            pcbcraft_geometry::GeometryError::new(pcbcraft_geometry::ErrorCode::InvalidParams, "rectangle lies outside the supported range")
        }),
        Mark::Polygon(points) => polygon(&points.iter().map(xy).collect::<Vec<_>>()),
    }
}

/// The whole-nanometre offset from a strip's centre line to its left side: the perpendicular of
/// length `width_nm / 2`, rounded to the nearest nanometre and then, if that made it longer than
/// half the width, shortened one nanometre at a time along its larger component until it is not.
/// A strip so narrow that shortening would leave no offset at all keeps the rounded offset; if
/// that is zero too, as for a 1 nm diagonal strip, it takes one nanometre along the larger
/// component of the perpendicular. A positive width therefore never collapses to absent copper.
/// The ends must differ.
///
/// The strip's corners therefore never lie outside the circles of the same width centred on its
/// ends. Rounded-rectangle and stroked polygon pads draw exactly those circles at the strip ends,
/// so a corner rounded outward pokes a fraction of a nanometre past its circle, leaving a stub
/// edge and a gap between the strip side and the circle that are both below the geometry
/// tolerance. The layer union can then split the pad from a track it plainly overlaps. A corner
/// on or inside the circle gives an exact tangency or a clean crossing instead.
pub(super) fn strip_offset(a: Point, b: Point, width_nm: i64) -> [i64; 2] {
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let scale = width_nm as f64 / 2. / dx.hypot(dy);
    let rounded = [(-dy * scale).round() as i64, (dx * scale).round() as i64];
    let mut offset = rounded;
    let limit = i128::from(width_nm).pow(2);
    // Rounding lengthens the offset by under a nanometre, so this runs at most a few times and
    // stops by the zero offset at the latest.
    while 4 * (i128::from(offset[0]).pow(2) + i128::from(offset[1]).pow(2)) > limit {
        let larger = usize::from(offset[1].abs() > offset[0].abs());
        offset[larger] -= offset[larger].signum();
    }
    if offset != [0, 0] {
        return offset;
    }
    if rounded != [0, 0] || width_nm <= 0 {
        return rounded;
    }
    let perpendicular = [-dy, dx];
    let larger = usize::from(perpendicular[1].abs() >= perpendicular[0].abs());
    let mut unit = [0, 0];
    unit[larger] = perpendicular[larger].signum() as i64;
    unit
}

/// A polygon from distinct vertices, or `None` when repeated or collinear vertices leave no area.
fn polygon(points: &[[i64; 2]]) -> pcbcraft_geometry::Result<Option<Regions>> {
    let points = distinct(points);
    let doubled_area: i128 = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| i128::from(a[0]) * i128::from(b[1]) - i128::from(b[0]) * i128::from(a[1]))
        .sum();
    if points.len() < 3 || doubled_area == 0 {
        return Ok(None);
    }
    Regions::polygon(&points).map(Some)
}

/// The board the profile encloses: its closed loops under the even-odd rule, so a loop inside
/// the board is a cut-out and a loop inside a cut-out is board again. Every distinct profile
/// edge must meet exactly two others at its ends. Profile edges are straight strokes; a stroke
/// with equal ends adds no edge, and a flash of any other shape, a strip or a region is
/// unsupported, because the check cannot tell which of its edges is the outline. Loops whose
/// edges cross or touch, and a loop that encloses no area, are unsupported too.
fn board_region(package: &Package) -> Result<Regions, Gap> {
    let unsupported = |message: &str| Gap { kind: GapKind::UnsupportedGeometry, message: message.into() };
    let geometry = |error: pcbcraft_geometry::GeometryError| Gap {
        kind: GapKind::UnsupportedGeometry,
        message: format!("The board profile could not be evaluated: {error}"),
    };
    let mut edges = BTreeSet::new();
    for mark in package.layers.iter().filter(|layer| layer.role == LayerRole::Profile).flat_map(|layer| &layer.marks) {
        match mark {
            Mark::Stroke { ends: [a, b], .. } if a != b => {
                let mut edge = [(a.x_nm, a.y_nm), (b.x_nm, b.y_nm)];
                edge.sort_unstable();
                edges.insert(edge);
            }
            Mark::Stroke { .. } => {}
            Mark::Strip { .. } | Mark::Rectangle { .. } | Mark::Polygon(_) => {
                return Err(unsupported(
                    "The board profile contains a flash, strip or region rather than outline strokes, so the board's extent is unknown.",
                ));
            }
        }
    }
    let mut neighbours = BTreeMap::<(i64, i64), Vec<(i64, i64)>>::new();
    for [a, b] in &edges {
        neighbours.entry(*a).or_default().push(*b);
        neighbours.entry(*b).or_default().push(*a);
    }
    if neighbours.is_empty() || neighbours.values().any(|next| next.len() != 2) {
        return Err(unsupported("The board profile is not a set of separate closed loops, so the board's extent is unknown."));
    }
    let mut loops = Vec::new();
    let mut visited = BTreeSet::new();
    for &start in neighbours.keys() {
        if visited.contains(&start) {
            continue;
        }
        // Every vertex has two neighbours, so walking away from where we came from returns to
        // the start after visiting each vertex of the loop once.
        let at = |(x_nm, y_nm): (i64, i64)| Point { x_nm, y_nm };
        visited.insert(start);
        let mut contour = vec![at(start)];
        let (mut previous, mut current) = (start, neighbours[&start][0]);
        while current != start {
            if !visited.insert(current) {
                return Err(unsupported("The board profile loops cross or share a corner, so the board's extent is unknown."));
            }
            contour.push(at(current));
            let pair = &neighbours[&current];
            let next = if pair[0] == previous { pair[1] } else { pair[0] };
            (previous, current) = (current, next);
        }
        contour.push(at(start));
        loops.push(contour);
    }
    match loops_meet(&loops, PROFILE_BUDGET) {
        Some(false) => {}
        Some(true) => return Err(unsupported("The board profile loops cross or touch, so the board's extent is unknown.")),
        None => return Err(unsupported("The board profile has too many overlapping loops to check.")),
    }
    // Larger loops first, so each loop's parent material is already in place.
    let area = |contour: &Vec<Point>| -> i128 {
        contour
            .windows(2)
            .map(|pair| i128::from(pair[0].x_nm) * i128::from(pair[1].y_nm) - i128::from(pair[1].x_nm) * i128::from(pair[0].y_nm))
            .sum::<i128>()
            .abs()
    };
    loops.sort_by_key(|contour| std::cmp::Reverse(area(contour)));
    let mut board = Regions::default();
    for contour in &loops {
        let mut marks = Vec::new();
        let mut budget = PROFILE_BUDGET;
        trapezoids(std::slice::from_ref(contour), &mut marks, &mut budget).map_err(|error| unsupported(error.as_str()))?;
        let pieces = marks.iter().map(region).collect::<Result<Vec<_>, _>>().map_err(geometry)?.into_iter().flatten().collect::<Vec<_>>();
        if pieces.is_empty() {
            return Err(unsupported("A board profile loop encloses no area, so the board's extent is unknown."));
        }
        let filled = Regions::union_all(&pieces).map_err(geometry)?;
        if board.is_empty() {
            board = filled;
            continue;
        }
        let first = contour[0];
        board = match board.contains([first.x_nm, first.y_nm]).map_err(geometry)? {
            Some(true) => board.boolean(&filled, Operation::Difference),
            Some(false) => board.boolean(&filled, Operation::Union),
            None => return Err(unsupported("Board profile loops touch, so the board's extent is unknown.")),
        }
        .map_err(geometry)?;
    }
    Ok(board)
}

/// Whether an edge of one closed loop shares any point with an edge of another. Loops that
/// cross along edge interiors share no vertex, so the vertex walk cannot see them. Loops are
/// swept in order of their envelopes' left edge, so only loops whose envelopes overlap are
/// compared, and only their edges inside the other's envelope. Each envelope and edge pair
/// tested is charged to `budget` ([`PROFILE_BUDGET`] for a package); `None` means the budget
/// ran out before an answer. Each loop repeats its first point at its end.
pub(super) fn loops_meet(loops: &[Vec<Point>], budget: usize) -> Option<bool> {
    let bounds = |points: &[Point]| {
        points.iter().fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |b, p| [b[0].min(p.x_nm), b[1].min(p.y_nm), b[2].max(p.x_nm), b[3].max(p.y_nm)])
    };
    let overlaps = |a: [i64; 4], b: [i64; 4]| a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3];
    let envelopes: Vec<[i64; 4]> = loops.iter().map(|contour| bounds(contour.as_slice())).collect();
    let near = |contour: &[Point], envelope: [i64; 4]| -> Vec<[Point; 2]> {
        contour.windows(2).filter(|edge| overlaps(bounds(edge), envelope)).map(|edge| [edge[0], edge[1]]).collect()
    };
    let mut order: Vec<usize> = (0..loops.len()).collect();
    order.sort_unstable_by_key(|&index| envelopes[index][0]);
    let mut budget = budget;
    let mut charge = |cost: usize| {
        budget = budget.checked_sub(cost)?;
        Some(())
    };
    for (position, &index) in order.iter().enumerate() {
        // Later loops start at or right of this one; once one starts past its right edge, all do.
        for &other in order[position + 1..].iter().take_while(|&&other| envelopes[other][0] <= envelopes[index][2]) {
            charge(1)?;
            if !overlaps(envelopes[index], envelopes[other]) {
                continue;
            }
            let (edges, others) = (near(loops[index].as_slice(), envelopes[other]), near(loops[other].as_slice(), envelopes[index]));
            // Saturating, so a cost past `usize` on 32-bit targets still exceeds the budget.
            charge(loops[index].len().saturating_add(loops[other].len()).saturating_add(edges.len().saturating_mul(others.len())))?;
            if edges.iter().any(|edge| others.iter().any(|candidate| segments_meet(*edge, *candidate))) {
                return Some(true);
            }
        }
    }
    Some(false)
}

/// Whether the closed segments `[a, b]` and `[c, d]` share any point, including an end on the
/// other segment or a collinear overlap. Exact in integer nanometres.
fn segments_meet([a, b]: [Point; 2], [c, d]: [Point; 2]) -> bool {
    let turn = |o: Point, p: Point, q: Point| {
        (i128::from(p.x_nm - o.x_nm) * i128::from(q.y_nm - o.y_nm) - i128::from(p.y_nm - o.y_nm) * i128::from(q.x_nm - o.x_nm)).signum()
    };
    let within = |p: Point, q: Point, r: Point| {
        p.x_nm.min(q.x_nm) <= r.x_nm && r.x_nm <= p.x_nm.max(q.x_nm) && p.y_nm.min(q.y_nm) <= r.y_nm && r.y_nm <= p.y_nm.max(q.y_nm)
    };
    let (d1, d2, d3, d4) = (turn(c, d, a), turn(c, d, b), turn(a, b, c), turn(a, b, d));
    if d1 * d2 < 0 && d3 * d4 < 0 {
        return true;
    }
    (d1 == 0 && within(c, d, a)) || (d2 == 0 && within(c, d, b)) || (d3 == 0 && within(a, b, c)) || (d4 == 0 && within(a, b, d))
}
