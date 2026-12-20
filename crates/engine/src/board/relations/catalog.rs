//! Pure reference resolution and measurement over one immutable native board.

use super::{Corner, Definition, Kind, Point, Reference, Relation, Side, State, Witness};
use crate::board::{
    Board, Footprint,
    definition::{CopperBinding, GraphicPurpose, GraphicRect, PadShape, RectPad},
    padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack},
    view::{CopperLayers, rectangle_points},
};
use crate::{Project, schematic::PinNumber};
use serde::Serialize;
use std::cell::OnceCell;

/// Operation-local resolver tied to one exact immutable snapshot. Cache even an unavailable
/// native datum, and do not project it at all unless a pick needs it.
pub(super) struct Resolver<'a> {
    project: &'a Project,
    datum: OnceCell<Option<Point>>,
}

impl<'a> Resolver<'a> {
    pub(super) fn new(project: &'a Project) -> Self {
        Self { project, datum: OnceCell::new() }
    }

    /// Resolve the native placement origin once, never from a saved relation witness.
    fn datum(&self) -> Option<Point> {
        *self.datum.get_or_init(|| {
            #[cfg(test)]
            super::probes::hit(super::probes::Op::NativeDatum);
            let view = self.project.board_view(self.project.board_target()?)?;
            view.placement_origin().ok().map(|origin| origin.at)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Axis {
    X,
    Y,
}

/// A live measure: a signed projection on a board axis, an aligned point distance, or a signed
/// distance across a slanted edge, rounded to whole nanometres (see `perpendicular`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Measure<Distance = f64> {
    Projection { axis: Axis, signed_nm: i64, witnesses: [Witness; 2] },
    Aligned { distance_nm: Distance, witnesses: [Witness; 2] },
    Perpendicular { signed_nm: i64, witnesses: [Witness; 2] },
}

impl Definition {
    /// Read a placement's exact physical definition key, retaining the native legacy marker case.
    fn of(fp: &Footprint) -> Self {
        Self { library: fp.library.clone(), id: fp.definition.clone(), revision: fp.definition_revision }
    }

    /// Match a pinned placement without loading a different revision by name or index.
    fn matches(&self, fp: &Footprint) -> bool {
        self.library == fp.library && self.id == fp.definition && self.revision == fp.definition_revision
    }
}

/// Look up the native counter ID; neither a component ID nor a pad name can replace it.
pub(super) fn footprint(board: &Board, id: u64) -> Option<&Footprint> {
    let footprints = board.footprints();
    footprints.binary_search_by_key(&id, |fp| fp.id).ok().map(|i| &footprints[i])
}

/// Resolve the effective pad record for this placement: a board-local override when present,
/// otherwise the currently pinned immutable native definition's pad.
fn pad<'a>(board: &'a Board, fp: &'a Footprint, number: &str) -> Option<&'a RectPad> {
    let default = board.definition_pad(fp, number)?;
    Some(fp.pad_overrides.get(number).unwrap_or(default))
}

/// Resolve the sole unambiguous physical copper land for layer-unqualified pad features.
/// Mask/paste-only stacks keep the base land. An omitted copper layer (inner or outer) does not
/// prevent a corner or edge pick when every present land has the same geometry and offset;
/// present lands that differ, or no present land at all, prevent the pick.
fn pad_land(board: &Board, fp: &Footprint, p: &RectPad) -> Option<(Point, LandGeometry)> {
    let base = p.land();
    if p.opposite_copper.as_deref().is_some_and(|opposite| opposite != &base) {
        return None;
    }
    let Some(stack) = p.pad_stack.as_deref().filter(|stack| !stack.copper.is_empty()) else {
        return Some((p.center, base));
    };
    let default = OffsetLand { geometry: base, offset: Point { x_nm: 0, y_nm: 0 } };
    let land = match p.copper {
        CopperBinding::ComponentSide => p.mounting_land()?,
        CopperBinding::AllCopper => {
            let CopperLayers::Resolved { layers, .. } = CopperLayers::resolve(board.setup.as_ref(), p.copper, fp.bottom) else {
                return None;
            };
            let mut unique: Option<&OffsetLand> = None;
            for &layer in &layers {
                let feature = stack.copper.iter().find(|entry| entry.layer.resolve(&layers, fp.bottom) == Some(layer)).map(|entry| &entry.feature);
                let layer_land = match feature {
                    Some(LayerFeature::Omitted) => continue,
                    Some(LayerFeature::Shape { land }) => land,
                    None => &default,
                };
                if unique.is_some_and(|prev| prev != layer_land) {
                    return None;
                }
                unique = Some(layer_land);
            }
            unique?.clone()
        }
    };
    Some((land.center(p.center)?, land.geometry))
}

/// A courtyard edge needs a sole graphic rectangle and no courtyard artwork, at any whole-degree turn.
fn courtyard<'a>(board: &'a Board, fp: &Footprint) -> Option<(usize, &'a GraphicRect)> {
    let def = board.definition_for(fp)?;
    if def.artwork.iter().any(|a| a.purpose == GraphicPurpose::Courtyard) {
        return None;
    }
    let mut rects = def.graphics.iter().enumerate().filter(|(_, rect)| rect.purpose == GraphicPurpose::Courtyard);
    let (index, rect) = rects.next()?;
    rects.next().is_none().then_some((index, rect))
}

/// The shortest flat a turned pad offers as an edge. The parallel test tolerates 4 nm of rounding
/// per unit of length, so a flat under a micrometre could pass for the edge of a pad turned one
/// degree more or less.
const MIN_SLANTED_FLAT_NM: i64 = 1_000;

/// Select the pad-local side and trim its endpoints by the corner radius along the side, to the
/// finite straight flat. Axis sides trim exactly; slanted sides round the trimmed ends to whole
/// nanometres. A side no longer than both radii has no flat: that is decided on the unturned
/// `width` and `height`, never on the rounded length of a turned side. Whether a side is turned
/// is read from its untrimmed ends, since a short flat can round to ends on one axis.
fn segment(corners: [Point; 4], side: Side, radius: i64, (width, height): (i64, i64)) -> Option<Witness> {
    let (a, b) = match side {
        Side::Left => (corners[0], corners[3]),
        Side::Right => (corners[1], corners[2]),
        Side::Top => (corners[0], corners[1]),
        Side::Bottom => (corners[3], corners[2]),
    };
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let length = dx.hypot(dy);
    let local = match side {
        Side::Left | Side::Right => height,
        Side::Top | Side::Bottom => width,
    };
    if local <= 2 * radius || length == 0. {
        return None;
    }
    let (x, y) = ((dx * radius as f64 / length).round() as i64, (dy * radius as f64 / length).round() as i64);
    let (a, b) = (Point { x_nm: a.x_nm + x, y_nm: a.y_nm + y }, Point { x_nm: b.x_nm - x, y_nm: b.y_nm - y });
    let turned = dx != 0. && dy != 0.;
    (a != b && !(turned && local - 2 * radius < MIN_SLANTED_FLAT_NM)).then_some(Witness::Segment { a, b })
}

/// Project the one effective land once; catalog enumeration and individual picks share eligibility.
struct PadOutline {
    corners: [Point; 4],
    size: (i64, i64),
    rectangle: bool,
    edge_radius: i64,
}

impl PadOutline {
    fn of(board: &Board, fp: &Footprint, pad: &RectPad) -> Option<Self> {
        let (center, land) = pad_land(board, fp, pad)?;
        let rectangle = land.shape == PadShape::Rectangle;
        if !rectangle && land.shape != PadShape::RoundedRectangle {
            return None;
        }
        Some(Self {
            corners: rectangle_points(fp, center, land.width_nm, land.height_nm, land.rotation),
            size: (land.width_nm, land.height_nm),
            rectangle,
            edge_radius: land.corner_radius_nm,
        })
    }

    fn corner(&self, corner: Corner) -> Option<Witness> {
        let i = match corner {
            Corner::Ll => 3,
            Corner::Lr => 2,
            Corner::Ur => 1,
            Corner::Ul => 0,
        };
        self.rectangle.then_some(Witness::Point { at: self.corners[i] })
    }

    fn edge(&self, side: Side) -> Option<Witness> {
        segment(self.corners, side, self.edge_radius, self.size)
    }
}

/// Resolve strictly on the live snapshot, without any saved witness or fallback search.
pub(super) fn resolve(resolver: &Resolver<'_>, reference: &Reference) -> Option<Witness> {
    let Some((id, key)) = reference.footprint() else {
        return resolver.datum().map(|at| Witness::Point { at });
    };
    let board = &resolver.project.board;
    let fp = footprint(board, id)?;
    if !key.matches(fp) {
        return None;
    }
    match reference {
        Reference::Origin { .. } => Some(Witness::Point { at: Point { x_nm: fp.x_nm, y_nm: fp.y_nm } }),
        Reference::PadCenter { pad, .. } => Some(Witness::Point { at: fp.pad_position(PinNumber::new(pad)?, board)? }),
        Reference::PadCorner { pad: number, corner, .. } => PadOutline::of(board, fp, pad(board, fp, number)?)?.corner(*corner),
        Reference::PadEdge { pad: number, side, .. } => PadOutline::of(board, fp, pad(board, fp, number)?)?.edge(*side),
        Reference::CourtyardEdge { rect, side, .. } => {
            let (index, graphic) = courtyard(board, fp)?;
            if *rect != index {
                return None;
            }
            segment(
                rectangle_points(fp, graphic.center, graphic.width_nm, graphic.height_nm, graphic.rotation),
                *side,
                0,
                (graphic.width_nm, graphic.height_nm),
            )
        }
        Reference::BoardOrigin {} => None,
    }
}

/// Enumerate in native pad order, carrying each projected center and effective land through all its picks.
pub(super) fn features(project: &Project, fp: &Footprint) -> Vec<(Reference, Witness)> {
    let id = fp.id;
    let def = Definition::of(fp);
    let board = &project.board;
    let mut features = vec![(Reference::Origin { fp: id, def: def.clone() }, Witness::Point { at: Point { x_nm: fp.x_nm, y_nm: fp.y_nm } })];
    let sides = [Side::Left, Side::Right, Side::Top, Side::Bottom];
    for (number, at, physical) in fp.projected_pads(board.definition_for(fp)) {
        #[cfg(test)]
        super::probes::hit(super::probes::Op::CatalogPad);
        let pad = number.as_str();
        features.push((Reference::PadCenter { fp: id, pad: pad.into(), def: def.clone() }, Witness::Point { at }));
        let Some(outline) = physical.and_then(|p| PadOutline::of(board, fp, p)) else { continue };
        for corner in [Corner::Ll, Corner::Lr, Corner::Ur, Corner::Ul] {
            if let Some(w) = outline.corner(corner) {
                features.push((Reference::PadCorner { fp: id, pad: pad.into(), def: def.clone(), corner }, w));
            }
        }
        for side in sides {
            if let Some(w) = outline.edge(side) {
                features.push((Reference::PadEdge { fp: id, pad: pad.into(), def: def.clone(), side }, w));
            }
        }
    }
    if let Some((rect, graphic)) = courtyard(board, fp) {
        let corners = rectangle_points(fp, graphic.center, graphic.width_nm, graphic.height_nm, graphic.rotation);
        for side in sides {
            if let Some(w) = segment(corners, side, 0, (graphic.width_nm, graphic.height_nm)) {
                features.push((Reference::CourtyardEdge { fp: id, def: def.clone(), rect, side }, w));
            }
        }
    }
    features
}

/// Return the measurement axis perpendicular to an axis-aligned segment witness,
/// or `None` for points, slanted edges, and zero-length segments.
fn edge_axis(w: Witness) -> Option<Axis> {
    match w {
        Witness::Segment { a, b } if a.x_nm == b.x_nm && a.y_nm != b.y_nm => Some(Axis::X),
        Witness::Segment { a, b } if a.y_nm == b.y_nm && a.x_nm != b.x_nm => Some(Axis::Y),
        _ => None,
    }
}

/// Whether two edge witnesses are parallel: axis edges exactly, slanted edges within the
/// rounding of their whole-nanometre ends. An axis edge is never parallel to a slanted one.
pub(super) fn parallel(first: Witness, second: Witness) -> bool {
    match (first, second, edge_axis(first), edge_axis(second)) {
        (_, _, Some(a), Some(b)) => a == b,
        (Witness::Segment { a: a0, b: b0 }, Witness::Segment { a: a1, b: b1 }, None, None) => {
            let (x0, y0) = ((b0.x_nm - a0.x_nm) as f64, (b0.y_nm - a0.y_nm) as f64);
            let (x1, y1) = ((b1.x_nm - a1.x_nm) as f64, (b1.y_nm - a1.y_nm) as f64);
            // shortcut: each end rounds by under a nanometre, so 4 nm per unit of length covers it;
            // whole-degree turns keep non-parallel edges of real lands far outside this bound.
            (x0 * y1 - y0 * x1).abs() <= 4. * (x0.hypot(y0) + x1.hypot(y1))
        }
        _ => false,
    }
}

/// Measure across a slanted edge: second pick minus first along the edge's unit normal, rounded
/// to whole nanometres. Of the two normals, the one with a positive x + y is used (on a tie, the
/// one with a positive y), so the sign follows the axis rule of a near-vertical edge (+x) and a
/// near-horizontal one (+y). An edge at 45 degrees within the rounding of its ends is a tie, so
/// one nanometre of end rounding never reverses the sign. An edge pick contributes its first end;
/// for parallel edges any point of the second edge gives the same distance.
fn perpendicular(edge: Witness, witnesses: [Witness; 2]) -> Option<Measure> {
    let Witness::Segment { a, b } = edge else { return None };
    let (dx, dy) = (b.x_nm - a.x_nm, b.y_nm - a.y_nm);
    // shortcut: the ends round by under a nanometre each, so a 4 nm slack covers the corners and the
    // trimmed ends; whole-degree turns keep any other edge of a real land far outside it.
    let sign = if (dy - dx).abs() > 4 { (dy - dx).signum() } else { -dx.signum() };
    let length = (dx as f64).hypot(dy as f64);
    if sign == 0 || length == 0. {
        return None;
    }
    let (nx, ny) = ((sign * dy) as f64 / length, (-sign * dx) as f64 / length);
    let [first, second] = witnesses.map(|w| match w {
        Witness::Point { at } | Witness::Segment { a: at, .. } => at,
    });
    let signed = (second.x_nm - first.x_nm) as f64 * nx + (second.y_nm - first.y_nm) as f64 * ny;
    Some(Measure::Perpendicular { signed_nm: signed.round() as i64, witnesses })
}

impl Witness {
    /// Points project directly; for a parallel edge either endpoint gives its constant coordinate.
    fn on_axis(self, axis: Axis) -> i64 {
        let (Self::Point { at } | Self::Segment { a: at, .. }) = self;
        match axis {
            Axis::X => at.x_nm,
            Axis::Y => at.y_nm,
        }
    }
}

/// Measure on native board axes, always second pick minus first; winding plays no role.
/// Callers must go through this live-resolution entry; saved witnesses are not accepted.
pub(super) fn measure(resolver: &Resolver<'_>, kind: Kind, refs: &[Reference; 2]) -> Option<Measure> {
    measure_posed(resolver, kind, refs, |_, witness| witness)
}

/// [`measure`] after `pose` maps each resolved witness, for a display-only pose of the board; the
/// edge checks and the value all use the mapped geometry.
pub(super) fn measure_posed(
    resolver: &Resolver<'_>,
    kind: Kind,
    refs: &[Reference; 2],
    pose: impl Fn(&Reference, Witness) -> Witness,
) -> Option<Measure> {
    if !kind.accepts(refs) {
        return None;
    }
    let witnesses = [pose(&refs[0], resolve(resolver, &refs[0])?), pose(&refs[1], resolve(resolver, &refs[1])?)];
    let axis = match kind {
        Kind::Horizontal | Kind::AlignV => Axis::X,
        Kind::Vertical | Kind::AlignH => Axis::Y,
        Kind::PointEdge => {
            let edge = if matches!(witnesses[0], Witness::Segment { .. }) { witnesses[0] } else { witnesses[1] };
            match edge_axis(edge) {
                Some(axis) => axis,
                None => return perpendicular(edge, witnesses),
            }
        }
        Kind::Gap if !parallel(witnesses[0], witnesses[1]) => return None,
        Kind::Gap => match edge_axis(witnesses[0]) {
            Some(axis) => axis,
            None => return perpendicular(witnesses[0], witnesses),
        },
        Kind::Aligned => {
            let [Witness::Point { at: a }, Witness::Point { at: b }] = witnesses else { return None };
            return Some(Measure::Aligned { distance_nm: ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64), witnesses });
        }
    };
    Some(Measure::Projection { axis, signed_nm: witnesses[1].on_axis(axis) - witnesses[0].on_axis(axis), witnesses })
}

/// Read a live row without falling back to stored display geometry, including if suppressed.
pub(super) fn live_measure(resolver: &Resolver<'_>, row: &Relation) -> Option<Measure> {
    matches!(row.state, State::Ok {}).then(|| measure(resolver, row.kind, &row.refs)).flatten()
}

impl Measure {
    /// Adapt the bounded aligned distance to a JSON number so typed reports retain `Eq`.
    /// The native projection stays integral; `None` preserves JSON's null for nonfinite floats
    /// (not attainable from valid coordinates).
    pub(super) fn for_report(self) -> Measure<Option<serde_json::Number>> {
        match self {
            Self::Projection { axis, signed_nm, witnesses } => Measure::Projection { axis, signed_nm, witnesses },
            Self::Aligned { distance_nm, witnesses } => Measure::Aligned { distance_nm: serde_json::Number::from_f64(distance_nm), witnesses },
            Self::Perpendicular { signed_nm, witnesses } => Measure::Perpendicular { signed_nm, witnesses },
        }
    }

    /// The native resolver's geometry, in pick order, for a live label or future lost display.
    pub(super) fn witnesses(self) -> [Witness; 2] {
        match self {
            Self::Projection { witnesses, .. } | Self::Aligned { witnesses, .. } | Self::Perpendicular { witnesses, .. } => witnesses,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct PadBinding<T> {
    terminal: Option<T>,
    explicitly_unconnected: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct PadBindingChange {
    old: PadBinding<String>,
    new: PadBinding<String>,
}

/// Use the native pad-to-terminal mapping, retaining the distinction between an
/// explicitly unconnected land and one without a resolved terminal.
fn pad_binding(fp: &Footprint, pin: PinNumber) -> PadBinding<&str> {
    PadBinding {
        terminal: fp.component_pin(pin).map(|(_, terminal)| terminal),
        explicitly_unconnected: fp.unconnected_pads.iter().any(|p| p == pin.as_str()),
    }
}

/// A repeated address can mean something different on the same placement and
/// exact definition. Disclose only that binding delta; the caller still checks
/// that the feature and its ordered pair are available on the final candidate.
pub(super) fn same_address_pad_binding_change(previous: &Project, final_resolver: &Resolver<'_>, reference: &Reference) -> Option<PadBindingChange> {
    let (id, key) = reference.footprint()?;
    let pin = PinNumber::new(reference.pad()?)?;
    let before = footprint(&previous.board, id)?;
    let after = footprint(&final_resolver.project.board, id)?;
    if before.component != after.component || !key.matches(before) || !key.matches(after) {
        return None;
    }
    let old = pad_binding(before, pin);
    let new = pad_binding(after, pin);
    let own = |binding: PadBinding<&str>| PadBinding {
        terminal: binding.terminal.map(str::to_owned),
        explicitly_unconnected: binding.explicitly_unconnected,
    };
    (old != new).then(|| PadBindingChange { old: own(old), new: own(new) })
}

/// Normalize legacy opposite-face and per-layer padstack fields so equivalent copper/aperture
/// definitions compare equal regardless of copper override ordering or legacy encoding.
fn normalized_pad_stack(pad: &RectPad) -> Option<PadStack> {
    if let Some(stack) = pad.pad_stack.as_deref() {
        let mut normalized = stack.clone();
        normalized.copper.sort_by_key(|entry| entry.layer);
        return Some(normalized);
    }
    pad.opposite_copper.as_deref().cloned().map(|geometry| PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Opposite,
            feature: LayerFeature::Shape { land: OffsetLand { geometry, offset: Point { x_nm: 0, y_nm: 0 } } },
        }],
        ..PadStack::default()
    })
}

/// Compare physical land semantics across definition revisions, independently of
/// position and rotation. The caller separately checks terminal binding.
fn same_land(previous: &Project, candidate: &Project, a: &Footprint, b: &Footprint, number: &str) -> bool {
    let old = pad(&previous.board, a, number);
    let new = pad(&candidate.board, b, number);
    match (old, new) {
        (Some(p), Some(q)) => {
            let layers = |project: &Project, copper: CopperBinding, bottom| CopperLayers::resolve(project.board.setup.as_ref(), copper, bottom);
            (&p.shape, p.width_nm, p.height_nm, p.corner_radius_nm, p.copper, p.drill_nm, p.plated_slot)
                == (&q.shape, q.width_nm, q.height_nm, q.corner_radius_nm, q.copper, q.drill_nm, q.plated_slot)
                && normalized_pad_stack(p) == normalized_pad_stack(q)
                && layers(previous, p.copper, a.bottom) == layers(candidate, q.copper, b.bottom)
        }
        (None, None) => a.library.is_none() && b.library.is_none(),
        _ => false,
    }
}

/// On a pin revision transition only, propose the same offered feature on the same placement.
/// An unchanged exact revision still permits native transforms, including bottom-side changes.
pub(super) fn correspondence(previous: &Project, final_resolver: &Resolver<'_>, old: &Reference) -> Option<Reference> {
    let Some((id, key)) = old.footprint() else { return resolve(final_resolver, old).map(|_| old.clone()) };
    let candidate = final_resolver.project;
    let after = footprint(&candidate.board, id)?;
    let before = footprint(&previous.board, id)?;
    if !key.matches(before) || before.component != after.component {
        return None;
    }
    // Even with an unchanged definition, a package-map change can repurpose a land.
    if let Some(number) = old.pad() {
        let pin = PinNumber::new(number)?;
        if pad_binding(before, pin) != pad_binding(after, pin) {
            return None;
        }
    }
    if key.matches(after) {
        return resolve(final_resolver, old).map(|_| old.clone());
    }
    if old.pad().is_some_and(|number| !same_land(previous, candidate, before, after, number)) {
        return None;
    }
    let mut next = old.clone();
    match &mut next {
        Reference::Origin { def, .. } | Reference::PadCenter { def, .. } | Reference::PadCorner { def, .. } | Reference::PadEdge { def, .. } => {
            *def = Definition::of(after);
        }
        Reference::CourtyardEdge { rect, def, .. } => {
            let (index, _) = courtyard(&candidate.board, after)?;
            if *rect != index || courtyard(&previous.board, before)?.0 != index {
                return None;
            }
            *def = Definition::of(after);
        }
        Reference::BoardOrigin {} => return None,
    }
    resolve(final_resolver, &next).map(|_| next)
}
