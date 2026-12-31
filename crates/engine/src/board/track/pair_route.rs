//! Route both members of a saved differential pair along one centerline in one undo step.
//!
//! The caller gives the pair, its start pads, a centerline at multiples of 45°, the track
//! width and the edge-to-edge gap. [`geometry`] offsets the centerline into the two coupled
//! tracks at a constant pitch and fans each track in from its pad, and out to an optional end
//! pad. At each `layer_changes` vertex both tracks step out at 45° to a through via pair,
//! symmetric about the centerline, and continue on the new layer. With `corner_radius_nm` the
//! bends of the coupled runs become concentric arcs, planned by [`round_corners`], and the steps at
//! pads and vias arcs of their own. A segment marked
//! in `sideways_steps` shifts the route and keeps its direction, see [`sideways`]. This module checks the pads
//! against the pair's nets, checks both members' tracks and vias against each other at the
//! clearance between the pair's nets and against all other copper and the board edge with the
//! clearance rules DRC uses, and builds the candidate the copper job then validates and
//! publishes like any `pcb.add_tracks` route.
use super::*;
use crate::board::{arc::geometry::ArcGeometry, clearance, clearance::ClearanceQuery, round_corners, route_length, work::Source};
use crate::nets::{ClassTarget, PairState};
use geometry::{Offset, Side};
use sideways::Expanded;
pub(super) use sideways::{centre_radius, expand};

pub(super) mod geometry;
mod sideways;
pub use sideways::{SidewaysStep, pair_centerline, run_direction, step_ahead, step_ahead_exact};
pub(crate) use sideways::{schema as sideways_steps_schema, validate as validate_sideways_steps};

/// Route both tracks of a saved differential pair along one centerline, with fan-in from
/// their start pads and optional fan-out to end pads, in one undo step.
pub const ROUTE_PAIR: &str = "pcb.route_pair";

/// Which member of a saved differential pair a board net is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairRole {
    /// The pair's positive net; its pads go in `start_positive` and `end_positive`.
    Positive,
    /// The pair's negative net; its pads go in `start_negative` and `end_negative`.
    Negative,
}

/// A saved differential pair as one board resolves it, for an interactive tool that picks the
/// pair from a pad before it calls [`ROUTE_PAIR`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardPair {
    /// The pair record's UUID, the command's `pair` parameter.
    pub id: Uuid,
    /// The pair's display name.
    pub name: String,
    /// Board net membership index of the positive member, in the index space of
    /// `PadView::net_membership`.
    pub positive: usize,
    /// Board net membership index of the negative member.
    pub negative: usize,
}

impl BoardPair {
    /// The membership of the member other than `role`.
    pub fn partner(&self, role: PairRole) -> usize {
        match role {
            PairRole::Positive => self.negative,
            PairRole::Negative => self.positive,
        }
    }

    /// The role of board net `membership` in this pair, or `None` when it is not a member.
    pub fn role(&self, membership: usize) -> Option<PairRole> {
        if membership == self.positive {
            Some(PairRole::Positive)
        } else if membership == self.negative {
            Some(PairRole::Negative)
        } else {
            None
        }
    }
}

/// Find the saved differential pair with a member on board net `membership`, resolving members
/// as `pcb.route_pair` does. Pairs whose members do not resolve on this board are skipped;
/// `Ok(None)` means no saved pair has a member on that net.
///
/// Errors, with a message for the status bar, when the matching pair awaits review (the command
/// would refuse it) or its two members resolve to the same board net.
pub fn pair_for_membership(view: BoardView<'_>, membership: usize) -> Result<Option<(BoardPair, PairRole)>, String> {
    let project = view.project();
    let resolve = |net: Uuid| {
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        crate::board::power::resolve_net_membership(project, view, &target).ok().map(|(membership, _)| membership)
    };
    for pair in project.differential_pairs() {
        let (positive, negative) = (resolve(pair.positive), resolve(pair.negative));
        if positive != Some(membership) && negative != Some(membership) {
            continue;
        }
        if let PairState::NeedsReview { reason } = &pair.state {
            return Err(format!("Differential pair {} needs review ({reason}); review it in Rules before routing it.", pair.name));
        }
        let (Some(positive), Some(negative)) = (positive, negative) else { continue };
        if positive == negative {
            return Err(format!("The nets of differential pair {} are connected to each other.", pair.name));
        }
        let found = BoardPair { id: pair.id, name: pair.name.clone(), positive, negative };
        let role = if positive == membership { PairRole::Positive } else { PairRole::Negative };
        return Ok(Some((found, role)));
    }
    Ok(None)
}

/// A saved differential pair on one board, and why it awaits review, if it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedPair {
    /// The pair with its nets as this board resolves them.
    pub pair: BoardPair,
    /// The reason for the review, without which the routing commands refuse the pair.
    pub review: Option<String>,
}

/// Every saved pair with a member on one of the board nets `memberships`, in the order they are
/// saved, for a tool that routes many nets at once. Members resolve as for [`pair_for_membership`],
/// but all pairs share one lookup. Pairs whose members do not both resolve on this board, or
/// resolve to the same net, are left out, and so is a pair that shares a net with an earlier one.
pub fn saved_pairs(view: BoardView<'_>, memberships: &[usize]) -> Vec<SavedPair> {
    let project = view.project();
    if project.differential_pairs().is_empty() {
        return Vec::new();
    }
    let counterparts = view.net_counterparts();
    let resolve = |net: Uuid| {
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        let found = crate::board::power::resolve_net_membership_using(project, &target, |index| counterparts.schematic_to_board(index));
        found.ok().map(|(membership, _)| membership)
    };
    let mut found: Vec<SavedPair> = Vec::new();
    for pair in project.differential_pairs() {
        let (Some(positive), Some(negative)) = (resolve(pair.positive), resolve(pair.negative)) else { continue };
        let asked = memberships.contains(&positive) || memberships.contains(&negative);
        let taken = found.iter().any(|other| other.pair.role(positive).is_some() || other.pair.role(negative).is_some());
        if !asked || taken || positive == negative {
            continue;
        }
        let review = match &pair.state {
            PairState::NeedsReview { reason } => Some(reason.clone()),
            PairState::Active {} => None,
        };
        found.push(SavedPair { pair: BoardPair { id: pair.id, name: pair.name.clone(), positive, negative }, review });
    }
    found
}

/// One member of the pair as this route resolves it.
struct Member {
    /// `positive` or `negative`, for refusals and the report.
    role: &'static str,
    /// Persistent net UUID from the pair record.
    net: Uuid,
    /// The net's display name, or its UUID when it has none.
    name: String,
    /// Board net membership index, the index space of clearance-query `intended_nets`.
    membership: usize,
    /// Start pad centre and its `{footprint, pad}` address.
    start: (Point, Value),
    /// End pad centre and address, when end pads were given.
    end: Option<(Point, Value)>,
    /// The copper of the start pad and, when given, the end pad.
    lands: [Option<PadContour>; 2],
}

/// Resolve one pad parameter to its contact on `layer`, its address and its copper. The address
/// must identify copper on that layer with the expected membership. A plated barrel without a
/// layer land uses the contact contour from the clearance query.
fn pad_on_net(
    view: BoardView<'_>,
    query: &ClearanceQuery,
    params: &Value,
    key: &str,
    layer: Uuid,
    (role, membership, net_name): (&str, usize, &str),
) -> Result<(Point, Value, PadContour), CommandError> {
    let input = params.get(key).ok_or_else(|| CommandError::InvalidParams(format!("A {key} pad is required.")))?;
    let (_, at) = land_address(input).ok_or_else(|| {
        CommandError::InvalidParams(format!("The {key} pad needs a footprint and pad number, and may have a point \"at\" on its copper."))
    })?;
    let (footprint_id, number) = (input["footprint"].as_str().unwrap_or_default(), input["pad"].as_str().unwrap_or_default());
    let name = format!("{footprint_id}:{number}");
    let footprint = view
        .footprints()
        .find(|footprint| footprint.id == footprint_id)
        .ok_or_else(|| CommandError::NotFound(format!("{key}: unknown footprint {footprint_id}")))?;
    let reference = if footprint.reference.is_empty() { footprint_id.to_owned() } else { footprint.reference.to_string() };
    let pad = land_on(&footprint, number, at, layer)
        .map_err(|problem| CommandError::InvalidParams(format!("{key}: pad {number} of {reference} {problem}")))?
        .ok_or_else(|| CommandError::NotFound(format!("{key}: {reference} has no pad {number}")))?;
    // Lands that share a number share the object's name too, so the one under the contact is meant.
    let contact = pad.contact_on(layer);
    let object = query
        .objects()
        .iter()
        .filter(|object| object.kind == clearance::ObjectKind::Pad && object.name == name && object.layers.contains(&layer))
        .max_by_key(|object| contact.is_some_and(|at| object.contour.touches(&PadContour::capsule(at, at, 0.))))
        .ok_or_else(|| CommandError::InvalidParams(format!("{key}: pad {number} of {reference} has no copper on the route's layer")))?;
    if object.intended_nets.as_slice() != [membership] {
        let on = object.net.as_deref().map_or_else(|| "no net".to_owned(), |net| format!("net {net}"));
        return Err(CommandError::InvalidParams(format!("{key}: pad {number} of {reference} is on {on}, not the pair's {role} net {net_name}")));
    }
    // The copper of this very pad: another one with the same number has its own outline.
    let at = contact.ok_or_else(|| CommandError::InvalidParams(format!("{key}: pad {number} of {reference} has no copper a track can end on")))?;
    Ok((at, params[key].clone(), pad.copper_land_on(layer).map_or_else(|| object.contour.clone(), |land| land.contour())))
}

/// How far a track of `half_width_nm` leaving the pad copper `land` from `at` along the unit
/// direction `d` runs before its round end is off the pad for good, to within a nanometre; never
/// less than that. On a pad with a notch that is past the last arm in the way. A next segment that
/// starts there does not touch the pad, so only one way leads out of it.
fn reach(land: &PadContour, at: Point, d: geometry::Vector, half_width_nm: f64) -> f64 {
    let gap = |length: f64| {
        let tip = Point { x_nm: at.x_nm + (d.0 * length).round() as i64, y_nm: at.y_nm + (d.1 * length).round() as i64 };
        land.gap(&PadContour::capsule(tip, tip, half_width_nm))
    };
    let bounds = land.bounds();
    let extent = (bounds[2] - bounds[0]).hypot(bounds[3] - bounds[1]) + half_width_nm + 2.;
    // Come back from beyond the pad: the end cannot touch it within its distance to it. The
    // smallest step bounds the walk along an edge that the track only just clears; it is shorter than
    // the track's end is wide, so no arm is passed over.
    let (mut inside, mut past) = (extent, extent);
    while inside > 0. {
        let clear = gap(inside);
        if clear <= 0. {
            break;
        }
        past = inside;
        inside = (inside - clear.max((extent / 1_000.).min(half_width_nm).max(1.))).max(0.);
    }
    while past - inside > 1. {
        let middle = (inside + past) / 2.;
        if gap(middle) > 0. {
            past = middle;
        } else {
            inside = middle;
        }
    }
    past
}

/// [`geometry::escape`] from the pad copper `land`. `None` also when the step onto the track's line
/// would run over another arm of a pad that is not convex, so the caller takes the plain fan there.
fn way_out(
    land: Option<&PadContour>,
    (pad, reach_nm): (Point, f64),
    join: Point,
    onward: geometry::Vector,
    half_width_nm: f64,
) -> Option<Vec<Point>> {
    geometry::escape(pad, reach_nm, join, onward).filter(|points| stays_off(land, points, half_width_nm))
}

/// Whether a track along `points`, once it has left the pad copper `land` on its first leg, stays
/// off every other arm of it. Always true for a convex pad, which has none.
fn stays_off(land: Option<&PadContour>, points: &[Point], half_width_nm: f64) -> bool {
    let notched = land.filter(|land| land.rounded_core().is_none());
    !notched.is_some_and(|land| points.windows(2).skip(1).any(|leg| land.overlaps_segment(leg[0], leg[1], half_width_nm)))
}

/// An explicit pad escape must finish parallel to the coupled run. In automatic mode,
/// check copper before preferring this escape to the ordinary fans.
fn escape_fits(
    points: &[Point],
    onward: geometry::Vector,
    converge: Option<&str>,
    clear: impl Fn(&[Point]) -> Result<bool, CommandError>,
) -> Result<bool, CommandError> {
    match converge {
        Some("pads") => {
            Ok(points.len() < 2 || geometry::dot(geometry::direction(points[points.len() - 2], points[points.len() - 1]), onward) > 1. - 1e-9)
        }
        _ => clear(points),
    }
}

/// Concatenate polyline pieces, dropping a point equal to the one before it.
pub(super) fn join(pieces: &[&[Point]]) -> Vec<Point> {
    let mut points: Vec<Point> = Vec::new();
    for point in pieces.iter().flat_map(|piece| piece.iter()) {
        if points.last() != Some(point) {
            points.push(*point);
        }
    }
    points
}

/// `track` without its legs shorter than `least_nm` at the ends `(start, end)` names, keeping
/// at least one leg; the fan at that end then joins the first longer leg's end. A track of
/// fewer than three points comes back unchanged.
fn without_stubs(track: &[Point], (start, end): (bool, bool), least_nm: f64) -> Vec<Point> {
    if track.len() < 3 {
        return track.to_vec();
    }
    let (mut first, mut last) = (0, track.len() - 1);
    while start && last - first > 1 && geometry::distance(track[first], track[first + 1]) < least_nm {
        first += 1;
    }
    while end && last - first > 1 && geometry::distance(track[last - 1], track[last]) < least_nm {
        last -= 1;
    }
    track[first..=last].to_vec()
}

/// Where a fan may converge, as `start_converge` and `end_converge` name it: next to the pads, or
/// next to the coupled run.
pub const PAIR_CONVERGE: [&str; 2] = ["pads", "pair"];

/// The track a fan reaches: `onward` is the unit direction from `join` into the coupled track.
/// With `converge` given (`"pads"` or `"pair"`), the way that takes its 45° leg there, when the
/// fan has two legs; the later checks then name anything in its way. A two-leg fan without that
/// way is refused, and a straight fan, where the choice has no effect, is kept. Without, the way that
/// converges next to the pads when `clear` accepts it, then the other, else the first that
/// [`geometry::fans`] offers. Refuse a fan that would turn back by more than 90°, naming `key`:
/// the pad parameter, or the via pair the track leaves or reaches.
fn fan_for(
    key: &str,
    (pad, converge): (Point, Option<&str>),
    join: Point,
    onward: geometry::Vector,
    clear: impl Fn(&[Point]) -> Result<bool, CommandError>,
) -> Result<Vec<Point>, CommandError> {
    // The board editor shows these refusals too, so the parameter reads as words there.
    let named = key.replace('_', " ");
    let mut ways = geometry::fans(pad, join, onward);
    if let Some(converge) = converge
        && let Some(index) = ways.iter().position(|way| geometry::converges_at_pad(way, onward) == (converge == "pads"))
    {
        return Ok(ways.swap_remove(index));
    }
    if let Some(converge) = converge
        && ways.iter().any(|way| way.len() > 2)
    {
        let place = if converge == "pads" { "next to the pads" } else { "next to the coupled run" };
        return Err(CommandError::InvalidParams(format!(
            "{named}: the fan cannot converge {place} here, because that way would turn back; choose the other convergence or move the join"
        )));
    }
    let mut order: Vec<usize> = (0..ways.len()).collect();
    order.sort_by_key(|index| !geometry::converges_at_pad(&ways[*index], onward));
    for index in order {
        if ways.len() == 1 || clear(&ways[index])? {
            return Ok(ways.swap_remove(index));
        }
    }
    ways.into_iter().next().ok_or_else(|| {
        CommandError::InvalidParams(format!(
            "{named}: the pad or via lies behind the pair's end of the centerline, so its fan-in would turn back; start or end the centerline farther from it"
        ))
    })
}

/// The first other copper, or board edge, that a track along `points` would come within
/// clearance of, described for a refusal; `None` when the way is clear. The edge clearance is
/// the net class's when one applies to the copper a segment joins, as DRC resolves it.
fn obstacle(
    (view, query, outline): (BoardView<'_>, &ClearanceQuery, &crate::board::drc::Outline),
    rules: crate::board::rules::Values,
    (layer, membership, radius): (Uuid, usize, f64),
    points: &[Point],
) -> Result<Option<String>, CommandError> {
    for pair in points.windows(2) {
        let contour = PadContour::capsule(pair[0], pair[1], radius);
        let probe = query.probe_membership(&contour, &[layer], &[membership], None)?;
        let edge_clearance = probe.probe_rules.as_ref().map_or(rules, |applied| applied.hard_values(rules)).edge_clearance_nm;
        if let Some(decision) = super::tune::blocking(query, &probe.decisions, &[membership]) {
            let object = &query.objects()[decision.second];
            return Ok(Some(format!(
                "would {}, inside the {} nm clearance; route the centerline around it",
                super::tune::approach(decision.gap_nm, &super::tune::describe(view, object)),
                decision.clearance_nm
            )));
        }
        if !outline.allows_copper(&contour, edge_clearance) {
            return Ok(Some(format!("would leave the board or come within the {edge_clearance} nm edge clearance")));
        }
    }
    Ok(None)
}

/// The `pcb.measure_routes` result for one member net on the candidate board: the net's
/// routed length with and without via barrels and, with end pads, the pad-to-pad path status
/// and length with and without barrels. A measurement the candidate cannot make is reported as
/// `{"error": …}` rather than refusing the route.
fn measured(candidate: &Project, board: Uuid, target: &Value, member: &Member) -> Value {
    let mut query = json!({"board": board, "target": target});
    if let Some((_, end)) = &member.end {
        // The query addresses pads by number alone, without the point that names one land.
        let pad = |address: &Value| json!({"footprint": address["footprint"], "pad": address["pad"]});
        query["from"] = pad(&member.start.1);
        query["to"] = pad(end);
    }
    match route_length::measure_routes(candidate, &query) {
        Ok(report) => {
            let path = &report["path"];
            json!({
                "net_length_nm": report["totals"]["length_nm"],
                "net_with_vias_nm": report["totals"]["with_vias_nm"],
                "path": if path.is_null() {
                    Value::Null
                } else {
                    json!({"status": path["status"], "length_nm": path["length_nm"], "with_vias_nm": path["with_vias_nm"], "reasons": path["reasons"]})
                },
            })
        }
        Err(error) => json!({"error": error.to_string()}),
    }
}

/// One run of the pair on one copper layer: from the start pads or a via pair to the next via
/// pair, the end pads or the centerline's free end.
struct Section {
    layer: Uuid,
    /// The index in the request's centerline of each point of the run, for refusals that name one.
    vertices: Vec<usize>,
    /// The run's ends and turns (see [`geometry::turning_points`]), trimmed clear of the via pairs
    /// at its ends.
    centerline: Vec<Point>,
    /// The via pair the run starts from; `None` at the start pads.
    from_via: Option<usize>,
    /// The via pair the run ends at; `None` at the end pads or the free end.
    to_via: Option<usize>,
    /// Whether the run lies reversed after a via pair where the route turned straight back, so a
    /// member's track takes the other offset side in it.
    flipped: bool,
}

impl Section {
    /// The offset side of this run that a member on `side` of the first run takes: the other one
    /// in a run reversed at a via pair.
    fn side(&self, side: Side) -> Side {
        if self.flipped { side.other() } else { side }
    }
}

/// The side of the negative pad that the positive pad lies on, looking along `d`. `None` when
/// the two pads do not clearly sit side by side across `d`: less than `min_nm` apart sideways,
/// or farther apart along `d` than across it, where the fans need not cross either way.
fn lane_order(positive: Point, negative: Point, d: geometry::Vector, min_nm: f64) -> Option<Side> {
    let step = ((positive.x_nm - negative.x_nm) as f64, (positive.y_nm - negative.y_nm) as f64);
    let (across, along) = (geometry::dot(step, geometry::left_normal(d)), geometry::dot(step, d));
    if across.abs() < min_nm || across.abs() < along.abs() {
        return None;
    }
    Some(if across > 0. { Side::Left } else { Side::Right })
}

/// Refuse end pads in the opposite lane order to the start pads, where the two tracks would have
/// to cross. The start pads fix the positive track's side of the first run; through the sections
/// (reversed after a via pair that turns straight back, see [`Section::side`]) that gives its side
/// of the last run, which the end pads must match. Passes when end pads are not given, when
/// either pad pair is not clearly side by side (see [`lane_order`]), or when the orders agree.
/// `members` is positive then negative.
fn check_lane_order(members: &[Member], sections: &[Section], min_nm: f64) -> Result<(), CommandError> {
    let ([positive, negative], Some(first), Some(last)) = (members, sections.first(), sections.last()) else {
        return Ok(());
    };
    let (Some((positive_end, _)), Some((negative_end, _))) = (&positive.end, &negative.end) else {
        return Ok(());
    };
    let (start_line, end_line) = (&first.centerline, &last.centerline);
    let (Some(&[a, b]), Some(&[c, d])) = (start_line.first_chunk::<2>(), end_line.last_chunk::<2>()) else {
        return Ok(());
    };
    let start = lane_order(positive.start.0, negative.start.0, geometry::direction(a, b), min_nm);
    let end = lane_order(*positive_end, *negative_end, geometry::direction(c, d), min_nm);
    let (Some(start), Some(end)) = (start, end) else {
        return Ok(());
    };
    let arriving = last.side(start);
    if arriving == end {
        return Ok(());
    }
    Err(CommandError::InvalidParams(format!(
        "the end pads are in the opposite lane order to the start pads: looking along the route, the {} track ({}) arrives on the {} of the {} track ({}), but its end pad lies on the {} of the {} end pad, so the two tracks would have to cross. Moving the centerline cannot fix this; check that end_positive and end_negative name the right pads, route to the pads at the other end of the pair, or leave out the end pads and add the crossover by hand, with a via on one track",
        positive.role,
        positive.name,
        arriving.name(),
        negative.role,
        negative.name,
        end.name(),
        negative.role
    )))
}

/// One via pair where the route changes copper layer.
struct ViaPair {
    /// The centerline vertex it sits at.
    at: usize,
    /// The layer the route arrives on.
    from: Uuid,
    /// The layer the route continues on.
    to: Uuid,
    /// The first and last copper layer the via spans, in stackup order.
    span: (Uuid, Uuid),
    /// Via centres, positive member then negative.
    centers: [Point; 2],
    /// The barrel length between `from` and `to` from the stackup, as `pcb.measure_routes`
    /// counts it; `None` when a stratum between them has no thickness.
    barrel_nm: Option<i64>,
}

/// The board's copper layers in stackup order, top first: the span of a through via.
fn copper_stack(view: BoardView<'_>) -> Vec<Uuid> {
    view.setup().map_or_else(Vec::new, |setup| {
        setup
            .stackup()
            .strata
            .iter()
            .filter_map(|stratum| match stratum {
                crate::board::setup::Stratum::Copper { layer, .. } => Some(*layer),
                _ => None,
            })
            .collect()
    })
}

/// The span of the via that takes the route from `from` to `to` at layer change `number`
/// (zero-based), as the first and last copper layer of `stack`. The board models through vias
/// only, and they span every copper layer, so any two distinct copper layers are spanned.
/// Refused, naming the change and its layers, when the board has fewer than two copper layers
/// (no via technology can change layers), when no via spans `to` because it is not one of the
/// board's copper layers, or when `to` is the layer the route is already on.
fn through_span(stack: &[Uuid], view: BoardView<'_>, number: usize, from: Uuid, to: Uuid) -> Result<(Uuid, Uuid), String> {
    let name = |id: Uuid| {
        view.setup()
            .and_then(|setup| setup.layers().iter().find(|record| record.id == id))
            .map_or_else(|| id.to_string(), |record| record.name.clone())
    };
    let change = number + 1;
    let (Some(&first), Some(&last)) = (stack.first(), stack.last()) else {
        return Err(format!("layer change {change}: the board has no copper layers, so no via can change layers"));
    };
    if stack.len() < 2 {
        return Err(format!("layer change {change}: the board has one copper layer, so no via technology can change layers"));
    }
    if !stack.contains(&to) {
        return Err(format!(
            "layer change {change}: no via spans {} to {}; the board's through vias span its copper layers only",
            name(from),
            name(to)
        ));
    }
    if to == from {
        return Err(format!("layer change {change} must move to a copper layer other than {}", name(from)));
    }
    Ok((first, last))
}

/// The pad and drill diameters of the pair's vias. Both explicit `via_diameter_nm` and
/// `via_drill_nm` are used as given, like any authored via size that DRC checks. When either is
/// omitted, the net-class via sizes at each start pad on `layer` complete it, checking a given
/// one against the class limits; when both members have class dimensions, the size is one that both
/// classes allow. Without class dimensions, omitted sizes are the board's `preferred` sizes.
fn via_sizes(view: BoardView<'_>, params: &Value, preferred: (i64, i64), layer: Uuid, starts: [Point; 2]) -> Result<(i64, i64), CommandError> {
    let explicit = |name: &str| params.get(name).map(|_| param::<i64>(params, name)).transpose();
    let (diameter, drill) = (explicit("via_diameter_nm")?, explicit("via_drill_nm")?);
    if let (Some(diameter), Some(drill)) = (diameter, drill) {
        return Ok((diameter, drill));
    }
    let mut policies = Vec::with_capacity(starts.len());
    for at in starts {
        policies.extend(view.route_rules_at(at, Some(layer))?.filter(|policy| policy.has_dimensions()));
    }
    let sizes = crate::board::class_rules::Applied::shared_via_sizes(&policies, diameter, drill)?;
    Ok(sizes.unwrap_or((diameter.unwrap_or(preferred.0), drill.unwrap_or(preferred.1))))
}

/// How much further from the centerline each member runs when its bends are rounded. An arc's centre
/// and ends are whole nanometres, so it can lie up to about 1.5 nm nearer its partner than planned;
/// without this, a pair whose gap equals its clearance could never be rounded.
const ARC_ROUNDING_NM: f64 = 3.;

/// One member's planned copper: one polyline per section, the coupled-run and fan lengths.
struct Planned {
    /// `(layer, polyline)` per section, in path order; consecutive polylines share a via centre.
    sections: Vec<(Uuid, Vec<Point>)>,
    /// The whole path, through the via centres. Rounded corners are still sharp here.
    points: Vec<Point>,
    coupled_nm: f64,
    fan_in_nm: f64,
    fan_out_nm: f64,
}

/// The bends both members make together: for each interior vertex of the coupled runs, the segment
/// that arrives there in either member's path, counted over all its sections. `run` gives a
/// member's coupled run in a section.
fn shared_bends<'a>(planned: &[Planned], run: impl Fn(usize, usize) -> &'a Vec<Point>) -> Vec<[usize; 2]> {
    let mut bends = Vec::new();
    let mut before = [0; 2];
    let sections = planned.first().map_or(0, |plan| plan.sections.len());
    for section in 0..sections {
        for vertex in 1..run(section, 0).len().saturating_sub(1) {
            let arriving = |member: usize| {
                let corner = run(section, member)[vertex];
                let index = planned[member].sections[section].1.iter().position(|point| *point == corner)?;
                Some(before[member] + index.checked_sub(1)?)
            };
            if let (Some(a), Some(b)) = (arriving(0), arriving(1)) {
                bends.push([a, b]);
            }
        }
        for (before, plan) in before.iter_mut().zip(planned) {
            *before += plan.sections[section].1.len() - 1;
        }
    }
    bends
}

/// Plan the pair route against the copper job's captured snapshot and build its candidate:
/// both full tracks (fan-in, coupled runs, fan-out) added at `width_nm`, starting on `layer`
/// and switching layer through a via pair at each `layer_changes` vertex, with the
/// `route_pair` report. Nothing is published here; the copper job validates the candidate's
/// contacts and nets and publishes it, or drops it for a `dry_run`.
///
/// A via pair sits at its centerline vertex, one via per member, symmetric about the
/// centerline and perpendicular to it: each track steps out at 45° by `spread`, so the vias are
/// at least a via diameter plus the clearance between the nets apart, centre to centre, and the
/// next run steps back in at 45° either straight ahead or straight back on the new layer.
/// On reversal the tracks keep their physical sides, reversing their order relative to travel.
///
/// Each track leaves its pad straight along the centerline until it is off the pad, then steps onto its
/// coupled line at 45° (see [`geometry::escape`]). Where the centerline starts or ends between the
/// pads, the coupled run is shortened for that as far as its segment has room.
///
/// With `corner_radius_nm`, every bend of the coupled runs becomes an arc on both tracks about one
/// centre, with that radius on the inner track. Where a track steps from its pad or via onto its
/// line, its corners become arcs of that radius too, or of the largest that fits there (see
/// [`geometry::rounded_escape`] and [`geometry::via_bend_radius`]). Where not even half the track
/// width fits, or a pad is joined in another way, they stay sharp.
///
/// Refused, with the board unchanged, when: the pair is unknown or awaiting review; the layer
/// is not a copper layer; `width_nm` is below the board minimum; `gap_nm` is zero or below the
/// clearance between the pair's nets; only one end pad is given; a pad is missing, has no
/// copper on its layer (`layer` at the start, the last change's layer at the end), or is not on
/// its member's net; the end pads lie in the opposite lane order to the start pads, so the
/// tracks would cross (see [`check_lane_order`]); the centerline is malformed (see [`geometry::check_turns`]) or a bend
/// is too tight for the pitch; a layer change is misplaced, goes to a layer no via spans (see
/// [`through_span`]), turns off the arrival axis, or has too little straight centerline
/// either side for its via pitch; a change at the last point is combined with end pads; a fan
/// would turn back; the corner radius is below half the track width, also on a route without bends, or a bend has no
/// room for it, or the board has teardrops, which arcs do not support yet; the drills of two via
/// pairs in a row overlap or are closer than the board's hole spacing;
/// the two members' tracks and vias come within their clearance of each other;
/// or any track or via would come within clearance of other copper or the board edge (the net
/// class's edge clearance when one applies, as DRC resolves it), the obstacle named.
pub(super) fn candidate(source: &Source, params: &Value) -> Result<CandidateEdit, CommandError> {
    candidate_with_via_bends(source, params, true, true)
}

/// Retry a blocked rounded via approach once with sharp via transitions. All coupled bends,
/// pad escapes and clearance checks still apply to the second candidate.
fn candidate_with_via_bends(source: &Source, params: &Value, round_vias: bool, round_pads: bool) -> Result<CandidateEdit, CommandError> {
    let project = source.snapshot.as_ref();
    let view = project.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let pair_id: Uuid = param(params, "pair")?;
    let layer: Uuid = param(params, "layer")?;
    let width_nm: i64 = param(params, "width_nm")?;
    let gap_nm: i64 = param(params, "gap_nm")?;
    let asked: Vec<Point> = param(params, "centerline")?;
    let steps: Vec<SidewaysStep> = if params.get("sideways_steps").is_some() { param(params, "sideways_steps")? } else { Vec::new() };
    let mut changes: Vec<LayerChange> = if params.get("layer_changes").is_some() { param(params, "layer_changes")? } else { Vec::new() };
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let corner_radius_nm = params.get("corner_radius_nm").and_then(Value::as_i64);
    if corner_radius_nm.is_some() && !project.board.teardrops.is_empty() {
        return Err(CommandError::Unavailable(crate::board::teardrop::UNSUPPORTED.into()));
    }
    if params.get("end_positive").is_some() != params.get("end_negative").is_some() {
        return Err(CommandError::InvalidParams("give both end_positive and end_negative, or neither".into()));
    }
    let pair = project
        .differential_pairs()
        .binary_search_by_key(&pair_id, |pair| pair.id)
        .map(|index| project.differential_pairs()[index].clone())
        .map_err(|_| CommandError::NotFound(format!("unknown differential pair {pair_id}")))?;
    if let PairState::NeedsReview { reason } = &pair.state {
        return Err(CommandError::InvalidParams(format!("pair {} needs review ({reason}); review it before routing", pair.name)));
    }
    if !copper_layer_ids(project).contains(&layer) {
        return Err(CommandError::InvalidParams("layer must be a copper layer of the board setup".into()));
    }
    let rules = source.effective.values;
    if width_nm < rules.min_track_width_nm {
        return Err(CommandError::InvalidParams(format!(
            "width_nm {width_nm} is below the board's {} nm minimum track width",
            rules.min_track_width_nm
        )));
    }
    if gap_nm <= 0 {
        return Err(CommandError::InvalidParams("gap_nm must be above zero; the two tracks may not touch".into()));
    }
    if let Some(radius_nm) = corner_radius_nm {
        round_corners::check_radius(width_nm, radius_nm as f64, None)?;
    }
    geometry::check_segments(&asked, |segment| steps.iter().any(|step| step.at == segment)).map_err(CommandError::InvalidParams)?;
    // From here on the centerline has the bends of its sideways steps; `numbers` gives the point of
    // the request that messages and the report name.
    let Expanded { points: centerline, numbers } =
        sideways::expand(&asked, &steps, sideways::centre_radius(gap_nm + width_nm, corner_radius_nm.unwrap_or(0)))
            .map_err(CommandError::InvalidParams)?;
    // Layer changes: at increasing vertices after the first, each to another copper layer a
    // via spans, where the centerline runs straight on or straight back (or at its last point).
    let stack = copper_stack(view);
    let last = centerline.len() - 1;
    let (mut previous, mut current) = (0, layer);
    let mut spans = Vec::with_capacity(changes.len());
    for (number, change) in changes.iter_mut().enumerate() {
        let asked_at = change.at;
        if asked_at >= asked.len() || asked_at <= numbers[previous] {
            return Err(CommandError::InvalidParams(misplaced_layer_change(number, asked_at, numbers[previous], asked.len())));
        }
        // The point itself comes before the bends of a step that starts there.
        change.at = numbers.partition_point(|number| *number < asked_at);
        spans.push(through_span(&stack, view, number, current, change.layer).map_err(CommandError::InvalidParams)?);
        let (before, via, after) = (centerline[change.at - 1], centerline[change.at], centerline.get(change.at + 1).copied());
        if after.is_some_and(|after| !geometry::runs_straight(before, via, after) && !geometry::turns_back(before, via, after)) {
            return Err(CommandError::InvalidParams(format!(
                "layer change {} at centerline point {}: the centerline turns there, and a via pair needs it to run straight on or straight back through the vias; place the change on a straight run and turn after it",
                number + 1,
                asked_at
            )));
        }
        (previous, current) = (change.at, change.layer);
    }
    let vias: Vec<_> = changes.iter().map(|change| change.at).collect();
    let layers: Vec<_> = std::iter::once(layer).chain(changes.iter().map(|change| change.layer)).collect();
    geometry::check_turns(&centerline, &numbers, &vias, &layers).map_err(CommandError::InvalidParams)?;
    let end_layer = current;
    if changes.last().is_some_and(|change| change.at == last) && params.get("end_positive").is_some() {
        return Err(CommandError::InvalidParams(
            "a layer change at the centerline's last point ends both tracks on its via pair, so they cannot also fan out to end pads; add a centerline point after the change".into(),
        ));
    }

    let query = ClearanceQuery::for_source(source)?;
    let resolve = |role: &'static str, net: Uuid| -> Result<(usize, String, Value), CommandError> {
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        let (membership, _) = crate::board::power::resolve_net_membership(project, view, &target)?;
        let name = view.net_membership_name(membership).unwrap_or_else(|| net.to_string());
        let target = serde_json::to_value(&target).map_err(|error| CommandError::Unavailable(format!("{role} net target: {error}")))?;
        Ok((membership, name, target))
    };
    let (positive_membership, positive_name, positive_target) = resolve("positive", pair.positive)?;
    let (negative_membership, negative_name, negative_target) = resolve("negative", pair.negative)?;
    if positive_membership == negative_membership {
        return Err(CommandError::InvalidParams(format!("the pair's nets {positive_name} and {negative_name} are connected to each other")));
    }
    let between = query.membership_clearance(&[positive_membership], &[negative_membership]);
    if gap_nm < between {
        return Err(CommandError::InvalidParams(format!(
            "gap_nm {gap_nm} is below the {between} nm clearance between {positive_name} and {negative_name}; widen the gap or relax the rule"
        )));
    }
    let mut members = Vec::with_capacity(2);
    for (role, net, membership, name) in
        [("positive", pair.positive, positive_membership, positive_name), ("negative", pair.negative, negative_membership, negative_name)]
    {
        let (at, address, land) = pad_on_net(view, &query, params, &format!("start_{role}"), layer, (role, membership, &name))?;
        let end_key = format!("end_{role}");
        let end = params.get(&end_key).map(|_| pad_on_net(view, &query, params, &end_key, end_layer, (role, membership, &name))).transpose()?;
        let (end, end_land) = end.map(|(at, address, land)| ((at, address), land)).unzip();
        members.push(Member { role, net, name, membership, start: (at, address), end, lands: [Some(land), end_land] });
    }

    // Via sizes, and how far each track steps out to its via so that the vias are at least a
    // via diameter plus the clearance between the nets apart, centre to centre, and their drills at
    // least the board's hole spacing.
    let pitch_nm = gap_nm + width_nm;
    let (via_diameter_nm, via_drill_nm) = if changes.is_empty() {
        (0, 0)
    } else {
        via_sizes(view, params, (rules.preferred_via_diameter_nm, rules.preferred_via_drill_nm), layer, [members[0].start.0, members[1].start.0])?
    };
    let drill_pitch_nm = via_drill_nm + source.effective.hole_spacing.hole_to_hole_nm.unwrap_or(0);
    let via_pitch_nm = (via_diameter_nm + between).max(drill_pitch_nm);
    let spread_nm = if changes.is_empty() { 0 } else { ((via_pitch_nm - pitch_nm) as f64 / 2.).ceil().max(0.) as i64 };

    // The sections between via pairs, each trimmed by `spread` at a via pair so its tracks can
    // step out to the vias and back in at 45°.
    let mut sections = Vec::with_capacity(changes.len() + 1);
    let starts: Vec<(usize, Option<usize>)> =
        std::iter::once((0, None)).chain(changes.iter().enumerate().map(|(index, change)| (change.at, Some(index)))).collect();
    let (mut section_layer, mut flipped) = (layer, false);
    for (index, &(first, from_via)) in starts.iter().enumerate() {
        if let Some(via) = from_via {
            section_layer = changes[via].layer;
            // Turning straight back, each track leaves its via on the same side of it as it came,
            // which is the other side of the reversed line.
            let at = changes[via].at;
            flipped ^= at < last && geometry::turns_back(centerline[at - 1], centerline[at], centerline[at + 1]);
        }
        if first == last {
            break; // A change at the last point ends the route on its via pair.
        }
        let (end, to_via) = starts.get(index + 1).map_or((last, None), |&(at, via)| (at, via));
        let vertices: Vec<usize> = geometry::turning_points(&centerline[first..=end]).into_iter().map(|at| first + at).collect();
        let original: Vec<Point> = vertices.iter().map(|&at| centerline[at]).collect();
        let segments = original.len() - 1;
        for segment in if segments == 1 { vec![0] } else { vec![0, segments - 1] } {
            let trims = i64::from(segment == 0 && from_via.is_some()) + i64::from(segment == segments - 1 && to_via.is_some());
            let length = geometry::distance(original[segment], original[segment + 1]);
            if trims > 0 && length < (trims * spread_nm + 6) as f64 {
                let at = numbers[if segment == 0 && from_via.is_some() { first } else { end }];
                return Err(CommandError::InvalidParams(format!(
                    "the via pair at centerline point {at} needs {spread_nm} nm of straight centerline on each side to step the tracks out to its {} nm via pitch ({via_diameter_nm} nm vias, {between} nm clearance, {drill_pitch_nm} nm between drill centres), but segment {} is only {} nm; lengthen the segment, use smaller vias or widen the gap",
                    pitch_nm + 2 * spread_nm,
                    numbers[vertices[segment]],
                    length.round() as i64
                )));
            }
        }
        let mut trimmed = original;
        if from_via.is_some() {
            trimmed[0] = geometry::along(trimmed[0], geometry::direction(trimmed[0], trimmed[1]), spread_nm);
        }
        if to_via.is_some() {
            trimmed[segments] = geometry::along(trimmed[segments], geometry::direction(trimmed[segments], trimmed[segments - 1]), spread_nm);
        }
        sections.push(Section { layer: section_layer, vertices, centerline: trimmed, from_via, to_via, flipped });
    }
    check_lane_order(&members, &sections, width_nm as f64)?;

    // Offset both sides of every section; a bend too tight on either side refuses the pair.
    let half_pitch = pitch_nm as f64 / 2. + if corner_radius_nm.is_some() { ARC_ROUNDING_NM } else { 0. };
    let offset = |section: &Section, side: Side| match geometry::offset(&section.centerline, side, half_pitch) {
        Offset::Track(points) => Ok(points),
        Offset::TooTight { segment, length_nm, needed_nm } => {
            let (segment, next) = (numbers[section.vertices[segment]], numbers[section.vertices[segment + 1]]);
            Err(CommandError::InvalidParams(format!(
                "the bend at centerline segment {segment} (points {segment} and {next}) is too tight for a {pitch_nm} nm pitch: the segment is {length_nm} nm and needs at least {needed_nm} nm; lengthen it or reduce width_nm or gap_nm"
            )))
        }
    };
    let mut runs: Vec<[Vec<Point>; 2]> = Vec::with_capacity(sections.len());
    for section in &sections {
        runs.push([offset(section, Side::Left)?, offset(section, Side::Right)?]);
    }
    // The positive track takes the side that keeps its pad fans shortest.
    let (first_run, last_run) = (0, runs.len() - 1);
    let cost = |positive: Side| {
        let ends = |member: &Member, side: Side| {
            let row = |index: usize| usize::from(sections[index].side(side) == Side::Right);
            let (start, finish) = (&runs[first_run][row(first_run)], &runs[last_run][row(last_run)]);
            geometry::distance(member.start.0, start[0]) + member.end.as_ref().map_or(0., |(at, _)| geometry::distance(*at, finish[finish.len() - 1]))
        };
        ends(&members[0], positive) + ends(&members[1], positive.other())
    };
    let positive_side = if cost(Side::Right) < cost(Side::Left) { Side::Right } else { Side::Left };
    let sides = [positive_side, positive_side.other()];

    // Each track leaves its pad straight along the centerline until it is off the pad and steps
    // onto its coupled line at 45° from there. Where the centerline starts or ends too near the pads for
    // that, the coupled run starts later or ends earlier, as far as its segment has room.
    // `reaches` holds both members' straight lengths at the start and at the end.
    let half_width_nm = width_nm as f64 / 2.;
    let mut reaches = [[0.; 2]; 2];
    let mut moves = [0.; 2];
    let ends = [(first_run, true), (last_run, false)];
    for (end, &(index, starting)) in ends.iter().enumerate() {
        let line = &sections[index].centerline;
        let d = if starting { geometry::direction(line[0], line[1]) } else { geometry::direction(line[line.len() - 1], line[line.len() - 2]) };
        for (member, side) in members.iter().zip(sides).enumerate().map(|(row, (member, side))| ((row, member), side)) {
            let (row, member) = member;
            let pad = if starting { Some(member.start.0) } else { member.end.as_ref().map(|(at, _)| *at) };
            let (Some(pad), Some(land)) = (pad, &member.lands[end]) else { continue };
            let track = &runs[index][usize::from(sections[index].side(side) == Side::Right)];
            let (ahead, beside) = geometry::ahead_and_beside(pad, if starting { track[0] } else { track[track.len() - 1] }, d);
            reaches[end][row] = reach(land, pad, d, half_width_nm);
            let step = corner_radius_nm.map_or(beside, |radius| geometry::step_ahead(beside, radius as f64) as f64);
            // Offset and grid rounding move a point by up to 2 nm.
            moves[end] = f64::max(moves[end], reaches[end][row] + step - ahead + 2.);
        }
    }
    let room = |index: usize, starting: bool| {
        let line = &sections[index].centerline;
        let last = line.len() - 1;
        let (a, b) = if starting { (0, 1) } else { (last, last - 1) };
        let bend = match if starting { (last > 1).then_some(2) } else { last.checked_sub(2) } {
            Some(c) => geometry::bend_room(line[a], line[b], line[c], half_pitch, corner_radius_nm.unwrap_or(0) as f64),
            None => 0.,
        };
        // What is left must stay a track after rounding.
        geometry::distance(line[a], line[b]) - bend - 10.
    };
    moves = if first_run == last_run && sections[first_run].centerline.len() == 2 {
        geometry::share(room(first_run, true), moves)
    } else {
        [moves[0].min(room(first_run, true).max(0.)), moves[1].min(room(last_run, false).max(0.))]
    };
    for (&(index, starting), length) in ends.iter().zip(moves) {
        if length >= 1. {
            let line = &mut sections[index].centerline;
            let (a, b) = if starting { (0, 1) } else { (line.len() - 1, line.len() - 2) };
            line[a] = geometry::along(line[a], geometry::direction(line[a], line[b]), length.floor() as i64);
        }
    }
    for index in [first_run, last_run] {
        runs[index] = [offset(&sections[index], Side::Left)?, offset(&sections[index], Side::Right)?];
    }
    // A member's coupled track in each section, on its side there (see [`Section::side`]).
    let run = |index: usize, side: Side| &runs[index][usize::from(sections[index].side(side) == Side::Right)];

    // Via pairs: each member's via steps out from its track's end before the pair.
    let stackup = crate::board::power::voltage_drop::graph::StackupFacts::collect(project);
    let mut via_pairs = Vec::with_capacity(changes.len());
    for (index, (change, span)) in changes.iter().zip(&spans).enumerate() {
        let arriving = sections.iter().position(|section| section.to_via == Some(index)).unwrap_or(sections.len() - 1);
        let d = geometry::direction(centerline[change.at - 1], centerline[change.at]);
        let center = |side: Side| {
            let track = run(arriving, side);
            geometry::via_at(track[track.len() - 1], d, sections[arriving].side(side), spread_nm)
        };
        let from = if index == 0 { layer } else { changes[index - 1].layer };
        via_pairs.push(ViaPair {
            at: change.at,
            from,
            to: change.layer,
            span: *span,
            centers: [center(sides[0]), center(sides[1])],
            barrel_nm: stackup.distance(from, change.layer),
        });
    }
    check_new_drills(view, &members, &via_pairs, via_drill_nm, source.effective.hole_spacing.hole_to_hole_nm)?;
    let via_key = |via: usize| format!("the via pair at centerline point {}", numbers[via_pairs[via].at]);
    // A later via pair can come back to any earlier one, so all of them are compared.
    for (index, first) in via_pairs.iter().enumerate() {
        for second in &via_pairs[index + 1..] {
            let between_drills = first.centers.iter().flat_map(|a| second.centers.iter().map(|b| geometry::distance(*a, *b)));
            let apart = between_drills.fold(f64::INFINITY, f64::min);
            if apart < drill_pitch_nm as f64 {
                return Err(CommandError::InvalidParams(format!(
                    "the via pairs at centerline points {} and {} are {apart:.0} nm apart, so their {via_drill_nm} nm drills would overlap or come too close; place them at least {drill_pitch_nm} nm apart",
                    numbers[first.at], numbers[second.at]
                )));
            }
        }
    }

    // Full tracks: fan-in from a pad or via, coupled run, fan-out to a via or pad. `steps_aside` are
    // the bends each track makes by itself there, as `(member, section, corner, radius, end)`,
    // with the end pads' index in `reaches` for the fans at pads.
    let least_radius_nm = (width_nm + 1) / 2;
    // The way between a pad and the track's end `at` next to it, with the bends to round. A
    // convergence of `pair` skips the ways that step out just past the pad. Without a named
    // convergence, a step out past the pad that `clear` rejects gives way to the fans, which try
    // the other convergence; a named one is kept, and the later checks name what is in its way.
    let way = |land: &Option<PadContour>,
               at: Point,
               reach_nm: f64,
               coupled_end: Point,
               onward: geometry::Vector,
               (key, converge): (&str, Option<&str>),
               clear: &dyn Fn(&[Point]) -> Result<bool, CommandError>|
     -> Result<Way, CommandError> {
        // Asked to converge next to the pair, the track skips the step just past the pad.
        let near = converge != Some("pair");
        let rounded = corner_radius_nm
            .filter(|_| near && (round_pads || converge.is_some()))
            .and_then(|radius| geometry::rounded_escape(at, reach_nm, coupled_end, onward, radius, least_radius_nm))
            .filter(|(points, _)| stays_off(land.as_ref(), points, half_width_nm));
        // The rounded copper is checked, not its sharp corners: an arc keeps farther from copper
        // outside a corner than the corner does.
        if let Some((points, radius)) = rounded
            && escape_fits(&points, onward, converge, |sharp: &[Point]| clear(&geometry::rounded_path(sharp, radius)))?
        {
            let bends = points[1..points.len() - 1].iter().map(|corner| (*corner, radius)).collect();
            return Ok((points, bends));
        }
        if let Some(points) = near.then(|| way_out(land.as_ref(), (at, reach_nm), coupled_end, onward, half_width_nm)).flatten()
            && escape_fits(&points, onward, converge, clear)?
        {
            return Ok((points, Vec::new()));
        }
        fan_for(key, (at, converge), coupled_end, onward, clear).map(|points| (points, Vec::new()))
    };
    // Rounding a diagonal trim and a via centre independently can leave a one-nanometre
    // stub. Use the direct leg between the actual endpoints, still subject to clearance checks.
    let via_leg = |mut fan: Vec<Point>| {
        if let [via, corner, end] = fan[..]
            && (geometry::distance(via, corner) <= 1.5 || geometry::distance(corner, end) <= 1.5)
        {
            fan.remove(1);
        }
        fan
    };
    // The radius for the bend between a section's end and a via, whose leg is `fan`.
    let via_bend = |section: &Section, fan: &[Point], starting: bool| {
        if !round_vias {
            return None;
        }
        let &[via, track_end] = fan else { return None };
        let line = &section.centerline;
        let last = line.len() - 1;
        let run = if last == 1 {
            // A free end needs no tangent budget.
            let free_end = starting && section.to_via.is_none() && members[0].end.is_none();
            geometry::distance(line[0], line[1]) / if free_end { 1. } else { 2. }
        } else {
            let (a, b, c) = if starting { (0, 1, 2) } else { (last, last - 1, last - 2) };
            geometry::distance(line[a], line[b]) - geometry::bend_room(line[a], line[b], line[c], half_pitch, corner_radius_nm? as f64)
        };
        geometry::via_bend_radius(geometry::distance(via, track_end), run, corner_radius_nm?, least_radius_nm).map(|radius| (track_end, radius))
    };
    let mut steps_aside: Vec<(usize, usize, Point, i64, Option<usize>)> = Vec::new();
    // A fan whose diagonal next to the pad would come too close to other copper, such as the
    // partner's pad, leaves the pad straight and converges next to the coupled run instead.
    let outline = view.outline_edges();
    let mut planned = Vec::with_capacity(2);
    for (member_index, (member, side)) in members.iter().zip(sides).enumerate() {
        let mut plan = Planned { sections: Vec::with_capacity(sections.len()), points: Vec::new(), coupled_nm: 0., fan_in_nm: 0., fan_out_nm: 0. };
        for (index, section) in sections.iter().enumerate() {
            // Moving the coupled start or end for a pad's fan can leave a leg of a few nanometres
            // before the next bend. The fan joins the run past it, so the turn-back check sees the
            // run's real direction and no stub hides a corner sharper than 90°.
            let at_pads = (index == 0 && section.from_via.is_none(), section.to_via.is_none() && member.end.is_some());
            let coupled = &without_stubs(run(index, side), at_pads, width_nm as f64);
            let tail = coupled.len() - 1;
            let clear = |points: &[Point]| {
                Ok(obstacle((view, &query, &outline), rules, (section.layer, member.membership, width_nm as f64 / 2.), points)?.is_none())
            };
            let fan_in = match section.from_via {
                Some(via) => {
                    let fan = via_leg(fan_for(
                        &via_key(via),
                        (via_pairs[via].centers[member_index], None),
                        coupled[0],
                        geometry::direction(coupled[0], coupled[1]),
                        clear,
                    )?);
                    steps_aside.extend(via_bend(section, &fan, true).map(|(corner, radius)| (member_index, index, corner, radius, None)));
                    fan
                }
                None => {
                    let onward = geometry::direction(coupled[0], coupled[1]);
                    let (points, bends) = way(
                        &member.lands[0],
                        member.start.0,
                        reaches[0][member_index],
                        coupled[0],
                        onward,
                        (&format!("start_{}", member.role), params["start_converge"].as_str()),
                        &clear,
                    )?;
                    steps_aside.extend(bends.into_iter().map(|(corner, radius)| (member_index, index, corner, radius, Some(0))));
                    points
                }
            };
            let fan_out = match (section.to_via, &member.end) {
                (Some(via), _) => {
                    let mut out = via_leg(fan_for(
                        &via_key(via),
                        (via_pairs[via].centers[member_index], None),
                        coupled[tail],
                        geometry::direction(coupled[tail], coupled[tail - 1]),
                        clear,
                    )?);
                    steps_aside.extend(via_bend(section, &out, false).map(|(corner, radius)| (member_index, index, corner, radius, None)));
                    out.reverse();
                    out
                }
                (None, Some((at, _))) => {
                    let onward = geometry::direction(coupled[tail], coupled[tail - 1]);
                    let (mut out, bends) = way(
                        &member.lands[1],
                        *at,
                        reaches[1][member_index],
                        coupled[tail],
                        onward,
                        (&format!("end_{}", member.role), params["end_converge"].as_str()),
                        &clear,
                    )?;
                    steps_aside.extend(bends.into_iter().map(|(corner, radius)| (member_index, index, corner, radius, Some(1))));
                    out.reverse();
                    plan.fan_out_nm = geometry::path_length(&out);
                    out
                }
                (None, None) => vec![coupled[tail]],
            };
            if index == 0 {
                plan.fan_in_nm = geometry::path_length(&fan_in);
            }
            plan.coupled_nm += geometry::path_length(coupled);
            plan.sections.push((section.layer, join(&[fan_in.as_slice(), coupled.as_slice(), fan_out.as_slice()])));
        }
        let pieces: Vec<&[Point]> = plan.sections.iter().map(|(_, points)| points.as_slice()).collect();
        plan.points = join(&pieces);
        planned.push(plan);
    }

    // Each member's segments in path order, with the shared bends rounded when asked for.
    let mut sharp: [Vec<Track>; 2] = Default::default();
    for (plan, tracks) in planned.iter().zip(&mut sharp) {
        for (section_layer, points) in &plan.sections {
            for pair in points.windows(2) {
                tracks.push(Track { id: crate::fresh_id()?, locked: false, layer: *section_layer, width_nm, start: pair[0], end: pair[1] });
            }
        }
    }
    // The bends each track makes by itself, and the pad end each one belongs to.
    let (own, own_ends): (Vec<_>, Vec<_>) = steps_aside
        .iter()
        .filter_map(|&(member, section, corner, radius_nm, end)| {
            let sections = &planned[member].sections;
            let before: usize = sections[..section].iter().map(|(_, points)| points.len() - 1).sum();
            let arriving = sections[section].1.iter().position(|point| *point == corner)?.checked_sub(1)?;
            Some((round_corners::OwnBend { member, arriving: before + arriving, radius_nm }, end))
        })
        .unzip();
    let rounded = match corner_radius_nm {
        Some(corner_radius_nm) => {
            let bends = shared_bends(&planned, |section, member| run(section, sides[member]));
            round_corners::round_pair(sharp, &bends, &own, corner_radius_nm, |member, track| {
                let (from, to) = (track.start, track.end);
                format!("the {} track from ({}, {}) to ({}, {})", members[member].role, from.x_nm, from.y_nm, to.x_nm, to.y_nm)
            })?
        }
        None => round_corners::RoundedPair { tracks: sharp, ..Default::default() },
    };

    // What the arcs of a member's own bends save: at its start pad, at its end pad and in all.
    let own_saved_nm = |index: usize| {
        let mut saved = [0.; 3];
        for ((_, end), nm) in own.iter().zip(&own_ends).zip(&rounded.own_saved_nm).filter(|((bend, _), _)| bend.member == index) {
            saved[2] += nm;
            if let Some(end) = *end {
                saved[end] += nm;
            }
        }
        saved
    };

    // Each member's copper: tracks and arcs on their layer, and vias on every copper layer
    // (`None`).
    let radius = width_nm as f64 / 2.;
    let via_radius = via_diameter_nm as f64 / 2.;
    let curve = |arc: &crate::board::arc::ArcTrack| ArcGeometry::from_track(arc).map(PadContour::from_arc).map_err(CommandError::InvalidParams);
    let copper = |index: usize| -> Result<Vec<(PadContour, Option<Uuid>)>, CommandError> {
        let mut copper: Vec<_> =
            rounded.tracks[index].iter().map(|track| (PadContour::capsule(track.start, track.end, radius), Some(track.layer))).collect();
        for arc in &rounded.arcs[index] {
            copper.push((curve(arc)?, Some(arc.layer)));
        }
        copper.extend(via_pairs.iter().map(|via| (PadContour::capsule(via.centers[index], via.centers[index], via_radius), None)));
        Ok(copper)
    };
    let (positive_copper, negative_copper) = (copper(0)?, copper(1)?);

    let check_clearance = || -> Result<(), CommandError> {
        // The two members against each other, at the clearance between the pair's nets.
        for (a, a_layer) in &positive_copper {
            for (b, b_layer) in &negative_copper {
                if a_layer.is_some() && b_layer.is_some() && a_layer != b_layer {
                    continue;
                }
                let gap = a.gap(b);
                if gap + 1e-3 < between as f64 {
                    let at = a.gap_midpoint(b);
                    let how = if gap <= 0. { "touch".to_owned() } else { format!("come {} nm apart", crate::board::gap_text::whole_nm(gap)) };
                    let what = if a_layer.is_none() || b_layer.is_none() { "copper (a via is involved)" } else { "tracks" };
                    return Err(CommandError::InvalidParams(format!(
                        "the positive and negative {what} would {how} near ({}, {}), inside the {between} nm clearance between them; move the centerline's ends, the pads' approach or the via pair",
                        at.x_nm, at.y_nm
                    )));
                }
            }
        }

        // Every track and via against all other copper and the board edge, as DRC checks them: the
        // edge clearance is the net class's when one applies to the copper the item joins.
        for (member, items) in members.iter().zip([&positive_copper, &negative_copper]) {
            for (contour, item_layer) in items {
                let layers = item_layer.map_or_else(|| stack.clone(), |layer| vec![layer]);
                let probe = query.probe_membership(contour, &layers, &[member.membership], None)?;
                let edge_clearance = probe.probe_rules.as_ref().map_or(rules, |applied| applied.hard_values(rules)).edge_clearance_nm;
                let kind = if item_layer.is_some() { "track" } else { "via" };
                if let Some(decision) = super::tune::blocking(&query, &probe.decisions, &[member.membership]) {
                    let object = &query.objects()[decision.second];
                    return Err(CommandError::InvalidParams(format!(
                        "the {} {kind} would {}, inside the {} nm clearance; route the centerline around it",
                        member.role,
                        super::tune::approach(decision.gap_nm, &super::tune::describe(view, object)),
                        decision.clearance_nm
                    )));
                }
                if !outline.allows_copper(contour, edge_clearance) {
                    return Err(CommandError::InvalidParams(format!(
                        "the {} {kind} would leave the board or come within the {edge_clearance} nm edge clearance",
                        member.role
                    )));
                }
            }
        }
        Ok(())
    };
    if let Err(error) = check_clearance() {
        if round_vias && own_ends.contains(&None) && matches!(error, CommandError::InvalidParams(_)) {
            return candidate_with_via_bends(source, params, false, round_pads);
        }
        if round_pads && own_ends.iter().any(Option::is_some) && matches!(error, CommandError::InvalidParams(_)) {
            return candidate_with_via_bends(source, params, round_vias, false);
        }
        return Err(error);
    }
    // The barrel length in use of each via. Like `pcb.measure_routes`, it runs between the outermost
    // layers where the via has contact: the layers it joins, and those of any pad, via, track or arc
    // it meets, on the board or in this route. The checks above refuse copper of any other net there.
    let used_barrel = |member: usize, (index, via): (usize, &ViaPair)| {
        let land = PadContour::capsule(via.centers[member], via.centers[member], via_radius);
        let met: Vec<_> = query
            .objects()
            .iter()
            .filter(|object| !object.mechanical && object.kind != clearance::ObjectKind::Other && object.contour.touches(&land))
            .collect();
        let own = [&positive_copper, &negative_copper][member];
        // The route's vias, in order, have no layer: they reach every layer. This one is passed over.
        let other_vias = own.iter().filter(|(_, at)| at.is_none()).enumerate().filter(|(at, _)| *at != index).map(|(_, via)| via);
        let met_own: Vec<_> =
            own.iter().filter(|(_, at)| at.is_some()).chain(other_vias).filter(|(contour, _)| contour.touches(&land)).map(|(_, at)| *at).collect();
        // At the route's end nothing goes on from the via on the layer it changes to.
        let joined = |layer: &Uuid| *layer == via.from || (*layer == via.to && via.at != last);
        let contact = |layer: &&Uuid| {
            joined(layer) || met_own.iter().any(|at| at.is_none_or(|at| at == **layer)) || met.iter().any(|object| object.layers.contains(*layer))
        };
        stackup.distance(*stack.iter().find(contact)?, *stack.iter().rfind(contact)?)
    };
    let barrels_nm = [0, 1].map(|member| via_pairs.iter().enumerate().try_fold(0_i64, |total, via| Some(total + used_barrel(member, via)?)));
    drop(query);

    // The candidate: both members' tracks in path order, positive first, then the arcs and vias.
    let mut board_tracks = project.board.tracks.clone();
    let mut board_arcs = project.board.arcs.clone();
    let mut vias = project.board.vias.clone();
    let new_tracks: usize = rounded.tracks.iter().map(Vec::len).sum();
    validate_counts(board_tracks.len() + new_tracks, vias.len() + 2 * via_pairs.len()).map_err(CommandError::InvalidParams)?;
    let ids = [0, 1].map(|member: usize| rounded.tracks[member].iter().map(|track| track.id).collect::<Vec<_>>());
    let arc_ids = [0, 1].map(|member: usize| rounded.arcs[member].iter().map(|arc| arc.id).collect::<Vec<_>>());
    let mut added: BTreeSet<Uuid> = ids.iter().chain(&arc_ids).flatten().copied().collect();
    let mut via_ids: [Vec<Uuid>; 2] = Default::default();
    board_tracks.extend(rounded.tracks.iter().flatten().cloned());
    board_arcs.extend(rounded.arcs.iter().flatten().cloned());
    board_arcs.sort_by_key(|arc| arc.id);
    for (index, ids) in via_ids.iter_mut().enumerate() {
        for via in &via_pairs {
            let id = crate::fresh_id()?;
            added.insert(id);
            ids.push(id);
            vias.push(Via {
                id,
                net_assignment: None,
                locked: false,
                protection: None,
                span: None,
                at: via.centers[index],
                diameter_nm: via_diameter_nm,
                drill_nm: via_drill_nm,
                test_points: Default::default(),
                stitch_group: None,
            });
        }
    }
    validate(project, &mut board_tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let mut next = project.clone();
    let board_mut = std::sync::Arc::make_mut(&mut next.board);
    board_mut.tracks = board_tracks;
    board_mut.vias = vias;
    board_mut.arcs = board_arcs;
    crate::board::arc::validate(&next, &next.board.arcs).map_err(CommandError::InvalidParams)?;

    // Coupled gap, measured edge to edge between matching coupled segments of every section, and
    // between the two arcs of every rounded bend.
    let mut coupled_gaps: Vec<f64> = (0..runs.len())
        .flat_map(|index| {
            run(index, sides[0])
                .windows(2)
                .zip(run(index, sides[1]).windows(2))
                .map(|(a, b)| PadContour::capsule(a[0], a[1], radius).gap(&PadContour::capsule(b[0], b[1], radius)))
                .collect::<Vec<_>>()
        })
        .collect();
    for (a, b) in rounded.arcs[0].iter().zip(&rounded.arcs[1]).take(rounded.shared) {
        coupled_gaps.push(curve(a)?.gap(&curve(b)?));
    }
    let board = source.target.board;
    let report_member = |index: usize, target: &Value| {
        let member = &members[index];
        let plan = &planned[index];
        let saved_nm = rounded.saved_nm[index];
        let [start_saved_nm, end_saved_nm, own_saved_nm] = own_saved_nm(index);
        let length_nm = (geometry::path_length(&plan.points) - saved_nm).round() as i64;
        let barrel_nm = barrels_nm[index];
        json!({
            "net": member.net,
            "name": member.name,
            "start": member.start.1,
            "end": member.end.as_ref().map(|(_, address)| address.clone()),
            "points": plan.points,
            "sections": plan.sections.iter().map(|(layer, points)| json!({"layer": layer, "points": points})).collect::<Vec<_>>(),
            "arcs": rounded.arcs[index].iter().zip(&rounded.corners[index]).map(|(arc, corner)| json!({
                "corner": corner, "layer": arc.layer, "center": arc.center, "start": arc.start, "end": arc.end, "direction": arc.direction,
            })).collect::<Vec<_>>(),
            "length_nm": length_nm,
            "barrel_nm": barrel_nm,
            "with_vias_nm": barrel_nm.map(|barrels| length_nm + barrels),
            "coupled_nm": (plan.coupled_nm - (saved_nm - own_saved_nm)).round() as i64,
            "fan_in_nm": {
                "start": (plan.fan_in_nm - start_saved_nm).round() as i64,
                "end": member.end.as_ref().map(|_| (plan.fan_out_nm - end_saved_nm).round() as i64),
            },
            "track_ids": if dry_run { Vec::new() } else { ids[index].clone() },
            "arc_ids": if dry_run { Vec::new() } else { arc_ids[index].clone() },
            "via_ids": if dry_run { Vec::new() } else { via_ids[index].clone() },
            "routed": measured(&next, board, target, member),
        })
    };
    let positive = report_member(0, &positive_target);
    let negative = report_member(1, &negative_target);
    // Use the same length basis for both members when a stackup distance is unknown.
    let skew = match (positive["with_vias_nm"].as_i64(), negative["with_vias_nm"].as_i64()) {
        (Some(positive), Some(negative)) => positive - negative,
        _ => positive["length_nm"].as_i64().unwrap_or_default() - negative["length_nm"].as_i64().unwrap_or_default(),
    };
    let via_rows: Vec<Value> = via_pairs
        .iter()
        .enumerate()
        .map(|(index, via)| {
            let id = |member: usize| if dry_run { Value::Null } else { json!(via_ids[member][index]) };
            json!({
                "at": numbers[via.at],
                "from_layer": via.from,
                "to_layer": via.to,
                "span": {"kind": "through", "from": via.span.0, "to": via.span.1},
                "pitch_nm": geometry::distance(via.centers[0], via.centers[1]).round() as i64,
                "barrel_nm": via.barrel_nm,
                "positive": {"at": via.centers[0], "id": id(0)},
                "negative": {"at": via.centers[1], "id": id(1)},
            })
        })
        .collect();
    let report = json!({"route_pair": {
        "dry_run": dry_run,
        "board": board,
        "pair": pair.id,
        "name": pair.name,
        "layer": layer,
        "end_layer": end_layer,
        "width_nm": width_nm,
        "gap_nm": gap_nm,
        "pitch_nm": pitch_nm,
        "corner_radius_nm": corner_radius_nm,
        "clearance_nm": between,
        "positive_side": positive_side.name(),
        "coupled": {
            "centerline_nm": geometry::path_length(&centerline).round() as i64,
            "gap_nm": {
                "min": coupled_gaps.iter().copied().reduce(f64::min).map(|gap| gap.round() as i64),
                "max": coupled_gaps.iter().copied().reduce(f64::max).map(|gap| gap.round() as i64),
            },
        },
        "via_diameter_nm": (!via_pairs.is_empty()).then_some(via_diameter_nm),
        "via_drill_nm": (!via_pairs.is_empty()).then_some(via_drill_nm),
        "vias": via_rows,
        "positive": positive,
        "negative": negative,
        "skew_nm": skew,
    }});
    Ok(CandidateEdit {
        candidate: Some(next),
        added,
        displaced: Default::default(),
        route: RouteIndex::new(),
        replacements: None,
        report: Some(report),
        first_segment_width_nm: None,
        contact_check: None,
        created: None,
    })
}

impl Session {
    /// Route both tracks of a saved differential pair along one centerline; see [`candidate`]
    /// for the inputs and refusals. Every refusal leaves board, revision and history unchanged;
    /// `dry_run` plans and validates the same way and publishes nothing. The reply carries
    /// `revision` and `route_pair` with both tracks' points and per-layer sections, the arcs of
    /// rounded corners, coupled and fan-in lengths, lengths with via barrels, the via pairs, each net's routed length as
    /// `pcb.measure_routes` measures it on the routed board, and the new track, arc and via IDs
    /// (empty on a dry run).
    ///
    /// Planning and validation run as one copper job, the job the live editor runs on its
    /// worker; this drains it and publishes through the same guarded commit, in one undo step.
    pub(crate) fn route_pair(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(ROUTE_PAIR, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Pair routing returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Pair routing returned no report.".into()))
    }
}

/// Keep the pair's new via drills out of every existing hole and out of each other, measured
/// drill edge to drill edge: they may not touch, and keep `hole_to_hole_nm` when the board
/// sets it. Same-net copper may overlap, so the copper checks do not catch a drill placed in or
/// beside a drill of its own net.
///
/// # Errors
///
/// [`CommandError::InvalidParams`] naming the new via and the hole it would reach.
fn check_new_drills(
    view: BoardView<'_>,
    members: &[Member],
    via_pairs: &[ViaPair],
    via_drill_nm: i64,
    hole_to_hole_nm: Option<i64>,
) -> Result<(), CommandError> {
    if via_pairs.is_empty() {
        return Ok(());
    }
    let limit = hole_to_hole_nm.unwrap_or(0);
    let radius = via_drill_nm as f64 / 2.;
    let new: Vec<(String, Point, PadContour)> = via_pairs
        .iter()
        .flat_map(|via| members.iter().zip(via.centers).map(|(member, at)| (member.role.to_string(), at, PadContour::capsule(at, at, radius))))
        .collect();
    let existing = crate::board::drc::drilled_holes(view);
    for (index, (role, at, drill)) in new.iter().enumerate() {
        let earlier = new[..index].iter().map(|(role, at, contour)| (format!("the new {role} via drill at ({}, {})", at.x_nm, at.y_nm), contour));
        for (name, contour) in existing.iter().map(|(name, contour)| (format!("hole {name}"), contour)).chain(earlier) {
            let gap = drill.gap(contour);
            if gap <= 0. || gap < limit as f64 {
                let how = if gap <= 0. { "overlap or touch".to_owned() } else { format!("come {} nm from", crate::board::gap_text::whole_nm(gap)) };
                let rule = if limit > 0 { format!(", inside the {limit} nm hole-to-hole rule") } else { String::new() };
                return Err(CommandError::InvalidParams(format!(
                    "the new {role} via drill at ({}, {}) would {how} {name}{rule}; move the via pair",
                    at.x_nm, at.y_nm
                )));
            }
        }
    }
    Ok(())
}

/// A track's way between a pad and the coupled run: its points, and the bends to round with
/// their radii in nanometres.
type Way = (Vec<Point>, Vec<(Point, i64)>);

#[cfg(test)]
pub(super) mod tests;
