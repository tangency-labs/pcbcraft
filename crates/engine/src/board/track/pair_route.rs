//! Route both members of a saved differential pair along one centerline in one undo step.
//!
//! The caller gives the pair, its start pads, a centerline at multiples of 45°, the track
//! width and the edge-to-edge gap. [`geometry`] offsets the centerline into the two coupled
//! tracks at a constant pitch and fans each track in from its pad, and out to an optional end
//! pad. At each `layer_changes` vertex both tracks step out at 45° to a through via pair,
//! symmetric about the centerline, and continue on the new layer. This module checks the pads
//! against the pair's nets, checks both members' tracks and vias against each other at the
//! clearance between the pair's nets and against all other copper and the board edge with the
//! clearance rules DRC uses, and builds the candidate the copper job then validates and
//! publishes like any `pcb.add_tracks` route.
use super::*;
use crate::board::{clearance, clearance::ClearanceQuery, route_length, work::Source};
use crate::nets::{ClassTarget, PairState};
use geometry::{Offset, Side};

pub(super) mod geometry;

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
        let (Some(positive), Some(negative)) = (resolve(pair.positive), resolve(pair.negative)) else { continue };
        let found = BoardPair { id: pair.id, name: pair.name.clone(), positive, negative };
        let Some(role) = found.role(membership) else { continue };
        if let PairState::NeedsReview { reason } = &pair.state {
            return Err(format!("Differential pair {} needs review ({reason}); review it in Rules before routing it.", pair.name));
        }
        if positive == negative {
            return Err(format!("The nets of differential pair {} are connected to each other.", pair.name));
        }
        return Ok(Some((found, role)));
    }
    Ok(None)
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
}

/// Resolve one pad parameter to its contact on `layer` and its address. The address must name
/// one land with copper on that layer and the expected net membership.
fn pad_on_net(
    view: BoardView<'_>,
    query: &ClearanceQuery,
    params: &Value,
    key: &str,
    layer: Uuid,
    (role, membership, net_name): (&str, usize, &str),
) -> Result<(Point, Value), CommandError> {
    let name = crate::board::power::pad_name(params, key)?;
    let (footprint_id, number) = name.split_once(':').unwrap_or((&name, ""));
    let footprint = view
        .footprints()
        .find(|footprint| footprint.id == footprint_id)
        .ok_or_else(|| CommandError::NotFound(format!("{key}: unknown footprint {footprint_id}")))?;
    let reference = if footprint.reference.is_empty() { footprint_id.to_owned() } else { footprint.reference.to_string() };
    let mut lands = footprint.pads.iter().filter(|pad| pad.number == number);
    let pad = lands.next().ok_or_else(|| CommandError::NotFound(format!("{key}: {reference} has no pad {number}")))?;
    if lands.next().is_some() {
        return Err(CommandError::InvalidParams(format!(
            "{key}: pad {number} of {reference} has multiple lands. Pair routing requires a pad number with one land."
        )));
    }
    let object = query
        .objects()
        .iter()
        .find(|object| object.kind == clearance::ObjectKind::Pad && object.name == name && object.layers.contains(&layer))
        .ok_or_else(|| CommandError::InvalidParams(format!("{key}: pad {number} of {reference} has no copper on the route's layer")))?;
    if object.intended_nets.as_slice() != [membership] {
        let on = object.net.as_deref().map_or_else(|| "no net".to_owned(), |net| format!("net {net}"));
        return Err(CommandError::InvalidParams(format!("{key}: pad {number} of {reference} is on {on}, not the pair's {role} net {net_name}")));
    }
    let at = pad
        .contact_on(layer)
        .ok_or_else(|| CommandError::InvalidParams(format!("{key}: pad {number} of {reference} has no copper a track can end on")))?;
    Ok((at, params[key].clone()))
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
    let mut ways = geometry::fans(pad, join, onward);
    if let Some(converge) = converge
        && let Some(index) = ways.iter().position(|way| geometry::converges_at_pad(way) == (converge == "pads"))
    {
        return Ok(ways.swap_remove(index));
    }
    if let Some(converge) = converge
        && ways.iter().any(|way| way.len() > 2)
    {
        let place = if converge == "pads" { "next to the pads" } else { "next to the coupled run" };
        return Err(CommandError::InvalidParams(format!(
            "{key}: the fan cannot converge {place} here, because that way would turn back; choose the other convergence or move the join"
        )));
    }
    let mut order: Vec<usize> = (0..ways.len()).collect();
    order.sort_by_key(|index| !geometry::converges_at_pad(&ways[*index]));
    for index in order {
        if ways.len() == 1 || clear(&ways[index])? {
            return Ok(ways.swap_remove(index));
        }
    }
    ways.into_iter().next().ok_or_else(|| {
        CommandError::InvalidParams(format!(
            "{key}: the pad or via lies behind the pair's end of the centerline, so its fan-in would turn back; start or end the centerline farther from it"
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
        if let Some(decision) = probe.decisions.iter().find(|decision| decision.conflicting_nets || decision.clearance_violation) {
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
        query["from"] = member.start.1.clone();
        query["to"] = end.clone();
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
    /// Index of the run's first centerline vertex, for refusals that name a segment.
    first: usize,
    /// The run's centerline, trimmed clear of the via pairs at its ends.
    centerline: Vec<Point>,
    /// The via pair the run starts from; `None` at the start pads.
    from_via: Option<usize>,
    /// The via pair the run ends at; `None` at the end pads or the free end.
    to_via: Option<usize>,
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
/// one against the class limits (the larger of the two members' sizes when both have class
/// dimensions); without class dimensions, omitted sizes are the board's `preferred` sizes.
fn via_sizes(view: BoardView<'_>, params: &Value, preferred: (i64, i64), layer: Uuid, starts: [Point; 2]) -> Result<(i64, i64), CommandError> {
    let explicit = |name: &str| params.get(name).map(|_| param::<i64>(params, name)).transpose();
    let (diameter, drill) = (explicit("via_diameter_nm")?, explicit("via_drill_nm")?);
    if let (Some(diameter), Some(drill)) = (diameter, drill) {
        return Ok((diameter, drill));
    }
    let mut sizes: Option<(i64, i64)> = None;
    for at in starts {
        if let Some(policy) = view.route_rules_at(at, Some(layer))?.filter(|policy| policy.has_dimensions()) {
            let (class_diameter, class_drill) = policy.via_sizes(diameter, drill)?;
            sizes = Some(sizes.map_or((class_diameter, class_drill), |(d, r)| (d.max(class_diameter), r.max(class_drill))));
        }
    }
    Ok(sizes.unwrap_or((diameter.unwrap_or(preferred.0), drill.unwrap_or(preferred.1))))
}

/// One member's planned copper: one polyline per section, the coupled-run and fan lengths.
struct Planned {
    /// `(layer, polyline)` per section, in path order; consecutive polylines share a via centre.
    sections: Vec<(Uuid, Vec<Point>)>,
    /// The whole path, through the via centres.
    points: Vec<Point>,
    coupled_nm: f64,
    fan_in_nm: f64,
    fan_out_nm: f64,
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
/// next run starts `spread` beyond the vertex with the tracks stepping back in at 45°.
///
/// Refused, with the board unchanged, when: the pair is unknown or awaiting review; the layer
/// is not a copper layer; `width_nm` is below the board minimum; `gap_nm` is zero or below the
/// clearance between the pair's nets; only one end pad is given; a pad is missing, has no
/// copper on its layer (`layer` at the start, the last change's layer at the end), or is not on
/// its member's net; the centerline is malformed (see [`geometry::check_centerline`]) or a bend
/// is too tight for the pitch; a layer change is misplaced, goes to a layer no via spans (see
/// [`through_span`]), sits where the centerline turns, or has too little straight centerline
/// either side for its via pitch; a change at the last point is combined with end pads; a fan
/// would turn back; the two members' tracks and vias come within their clearance of each other;
/// or any track or via would come within clearance of other copper or the board edge (the net
/// class's edge clearance when one applies, as DRC resolves it), the obstacle named.
pub(super) fn candidate(source: &Source, params: &Value) -> Result<CandidateEdit, CommandError> {
    let project = source.snapshot.as_ref();
    let view = project.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let pair_id: Uuid = param(params, "pair")?;
    let layer: Uuid = param(params, "layer")?;
    let width_nm: i64 = param(params, "width_nm")?;
    let gap_nm: i64 = param(params, "gap_nm")?;
    let centerline: Vec<Point> = param(params, "centerline")?;
    let changes: Vec<LayerChange> = if params.get("layer_changes").is_some() { param(params, "layer_changes")? } else { Vec::new() };
    let dry_run = params["dry_run"].as_bool() == Some(true);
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
    geometry::check_centerline(&centerline).map_err(CommandError::InvalidParams)?;

    // Layer changes: at increasing vertices after the first, each to another copper layer a
    // via spans, where the centerline runs straight on (or at its last point).
    let stack = copper_stack(view);
    let last = centerline.len() - 1;
    let (mut previous, mut current) = (0, layer);
    let mut spans = Vec::with_capacity(changes.len());
    for (number, change) in changes.iter().enumerate() {
        if change.at <= previous || change.at > last {
            return Err(CommandError::InvalidParams(misplaced_layer_change(number, change.at, previous, centerline.len())));
        }
        spans.push(through_span(&stack, view, number, current, change.layer).map_err(CommandError::InvalidParams)?);
        if change.at < last && !geometry::runs_straight(centerline[change.at - 1], centerline[change.at], centerline[change.at + 1]) {
            return Err(CommandError::InvalidParams(format!(
                "layer change {} at centerline point {}: the centerline turns there, and a via pair needs it to run straight on through the vias; place the change on a straight run and turn after it",
                number + 1,
                change.at
            )));
        }
        (previous, current) = (change.at, change.layer);
    }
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
        let start = pad_on_net(view, &query, params, &format!("start_{role}"), layer, (role, membership, &name))?;
        let end_key = format!("end_{role}");
        let end = params.get(&end_key).map(|_| pad_on_net(view, &query, params, &end_key, end_layer, (role, membership, &name))).transpose()?;
        members.push(Member { role, net, name, membership, start, end });
    }

    // Via sizes, and how far each track steps out to its via so that the vias are at least a
    // via diameter plus the clearance between the nets apart, centre to centre.
    let pitch_nm = gap_nm + width_nm;
    let (via_diameter_nm, via_drill_nm) = if changes.is_empty() {
        (0, 0)
    } else {
        via_sizes(view, params, (rules.preferred_via_diameter_nm, rules.preferred_via_drill_nm), layer, [members[0].start.0, members[1].start.0])?
    };
    let spread_nm = if changes.is_empty() { 0 } else { ((via_diameter_nm + between - pitch_nm) as f64 / 2.).ceil().max(0.) as i64 };

    // The sections between via pairs, each trimmed by `spread` at a via pair so its tracks can
    // step out to the vias and back in at 45°.
    let mut sections = Vec::with_capacity(changes.len() + 1);
    let starts: Vec<(usize, Option<usize>)> =
        std::iter::once((0, None)).chain(changes.iter().enumerate().map(|(index, change)| (change.at, Some(index)))).collect();
    let mut section_layer = layer;
    for (index, &(first, from_via)) in starts.iter().enumerate() {
        if let Some(via) = from_via {
            section_layer = changes[via].layer;
        }
        if first == last {
            break; // A change at the last point ends the route on its via pair.
        }
        let (end, to_via) = starts.get(index + 1).map_or((last, None), |&(at, via)| (at, via));
        let original = &centerline[first..=end];
        let segments = original.len() - 1;
        for segment in if segments == 1 { vec![0] } else { vec![0, segments - 1] } {
            let trims = i64::from(segment == 0 && from_via.is_some()) + i64::from(segment == segments - 1 && to_via.is_some());
            let length = geometry::distance(original[segment], original[segment + 1]);
            if trims > 0 && length < (trims * spread_nm + 6) as f64 {
                let at = if segment == 0 && from_via.is_some() { first } else { end };
                return Err(CommandError::InvalidParams(format!(
                    "the via pair at centerline point {at} needs {spread_nm} nm of straight centerline on each side to step the tracks out to its {} nm via pitch (a {via_diameter_nm} nm via plus the {between} nm clearance), but segment {} is only {} nm; lengthen the segment, use smaller vias or widen the gap",
                    pitch_nm + 2 * spread_nm,
                    first + segment,
                    length.round() as i64
                )));
            }
        }
        let mut trimmed = original.to_vec();
        if from_via.is_some() {
            trimmed[0] = geometry::along(trimmed[0], geometry::direction(trimmed[0], trimmed[1]), spread_nm);
        }
        if to_via.is_some() {
            trimmed[segments] = geometry::along(trimmed[segments], geometry::direction(trimmed[segments], trimmed[segments - 1]), spread_nm);
        }
        sections.push(Section { layer: section_layer, first, centerline: trimmed, from_via, to_via });
    }

    // Offset both sides of every section; a bend too tight on either side refuses the pair.
    let half_pitch = pitch_nm as f64 / 2.;
    let offset = |section: &Section, side: Side| match geometry::offset(&section.centerline, side, half_pitch) {
        Offset::Track(points) => Ok(points),
        Offset::TooTight { segment, length_nm, needed_nm } => {
            let segment = section.first + segment;
            Err(CommandError::InvalidParams(format!(
                "the bend at centerline segment {segment} (points {segment} and {}) is too tight for a {pitch_nm} nm pitch: the segment is {length_nm} nm and needs at least {needed_nm} nm; lengthen it or reduce width_nm or gap_nm",
                segment + 1,
            )))
        }
    };
    let mut runs: Vec<[Vec<Point>; 2]> = Vec::with_capacity(sections.len());
    for section in &sections {
        runs.push([offset(section, Side::Left)?, offset(section, Side::Right)?]);
    }
    let run = |index: usize, side: Side| &runs[index][usize::from(side == Side::Right)];
    // The positive track takes the side that keeps its pad fans shortest.
    let (first_run, last_run) = (0, runs.len() - 1);
    let cost = |positive: Side| {
        let ends = |member: &Member, side: Side| {
            let (start, finish) = (run(first_run, side), run(last_run, side));
            geometry::distance(member.start.0, start[0]) + member.end.as_ref().map_or(0., |(at, _)| geometry::distance(*at, finish[finish.len() - 1]))
        };
        ends(&members[0], positive) + ends(&members[1], positive.other())
    };
    let positive_side = if cost(Side::Right) < cost(Side::Left) { Side::Right } else { Side::Left };
    let sides = [positive_side, positive_side.other()];

    // Via pairs: each member's via steps out from its track's end before the pair.
    let stackup = crate::board::power::voltage_drop::graph::StackupFacts::collect(project);
    let mut via_pairs = Vec::with_capacity(changes.len());
    for (index, (change, span)) in changes.iter().zip(&spans).enumerate() {
        let arriving = sections.iter().position(|section| section.to_via == Some(index)).unwrap_or(sections.len() - 1);
        let d = geometry::direction(centerline[change.at - 1], centerline[change.at]);
        let center = |side: Side| {
            let track = run(arriving, side);
            geometry::via_at(track[track.len() - 1], d, side, spread_nm)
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
    let via_key = |via: usize| format!("the via pair at centerline point {}", via_pairs[via].at);

    // Full tracks: fan-in from a pad or via, coupled run, fan-out to a via or pad. Where a fan's
    // diagonal next to the pad would come too close to other copper, such as the partner's pad, it
    // leaves the pad straight and converges next to the coupled run instead.
    let outline = view.outline_edges();
    let mut planned = Vec::with_capacity(2);
    for (member_index, (member, side)) in members.iter().zip(sides).enumerate() {
        let mut plan = Planned { sections: Vec::with_capacity(sections.len()), points: Vec::new(), coupled_nm: 0., fan_in_nm: 0., fan_out_nm: 0. };
        for (index, section) in sections.iter().enumerate() {
            let coupled = run(index, side);
            let tail = coupled.len() - 1;
            let clear = |points: &[Point]| {
                Ok(obstacle((view, &query, &outline), rules, (section.layer, member.membership, width_nm as f64 / 2.), points)?.is_none())
            };
            let fan_in = match section.from_via {
                Some(via) => fan_for(
                    &via_key(via),
                    (via_pairs[via].centers[member_index], None),
                    coupled[0],
                    geometry::direction(coupled[0], coupled[1]),
                    clear,
                )?,
                None => fan_for(
                    &format!("start_{}", member.role),
                    (member.start.0, params["start_converge"].as_str()),
                    coupled[0],
                    geometry::direction(coupled[0], coupled[1]),
                    clear,
                )?,
            };
            let fan_out = match (section.to_via, &member.end) {
                (Some(via), _) => {
                    let mut out = fan_for(
                        &via_key(via),
                        (via_pairs[via].centers[member_index], None),
                        coupled[tail],
                        geometry::direction(coupled[tail], coupled[tail - 1]),
                        clear,
                    )?;
                    out.reverse();
                    out
                }
                (None, Some((at, _))) => {
                    let mut out = fan_for(
                        &format!("end_{}", member.role),
                        (*at, params["end_converge"].as_str()),
                        coupled[tail],
                        geometry::direction(coupled[tail], coupled[tail - 1]),
                        clear,
                    )?;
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

    // Each member's copper: track capsules on their section's layer, and vias on every copper
    // layer (`None`).
    let radius = width_nm as f64 / 2.;
    let via_radius = via_diameter_nm as f64 / 2.;
    let copper = |index: usize| -> Vec<(PadContour, Option<Uuid>)> {
        let tracks = planned[index]
            .sections
            .iter()
            .flat_map(|(layer, points)| points.windows(2).map(move |pair| (PadContour::capsule(pair[0], pair[1], radius), Some(*layer))));
        let vias = via_pairs.iter().map(|via| (PadContour::capsule(via.centers[index], via.centers[index], via_radius), None));
        tracks.chain(vias).collect()
    };
    let (positive_copper, negative_copper) = (copper(0), copper(1));

    // The two members against each other, at the clearance between the pair's nets.
    for (a, a_layer) in &positive_copper {
        for (b, b_layer) in &negative_copper {
            if a_layer.is_some() && b_layer.is_some() && a_layer != b_layer {
                continue;
            }
            let gap = a.gap(b);
            if gap + 1e-3 < between as f64 {
                let at = a.gap_midpoint(b);
                let how = if gap <= 0. { "touch".to_owned() } else { format!("come {gap:.0} nm apart") };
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
            for decision in probe.decisions {
                if decision.conflicting_nets || decision.clearance_violation {
                    let object = &query.objects()[decision.second];
                    return Err(CommandError::InvalidParams(format!(
                        "the {} {kind} would {}, inside the {} nm clearance; route the centerline around it",
                        member.role,
                        super::tune::approach(decision.gap_nm, &super::tune::describe(view, object)),
                        decision.clearance_nm
                    )));
                }
            }
            if !outline.allows_copper(contour, edge_clearance) {
                return Err(CommandError::InvalidParams(format!(
                    "the {} {kind} would leave the board or come within the {edge_clearance} nm edge clearance",
                    member.role
                )));
            }
        }
    }
    check_new_drills(view, &members, &via_pairs, via_drill_nm, source.effective.hole_spacing.hole_to_hole_nm)?;
    drop(query);

    // The candidate: both members' tracks in path order, positive first, then the vias.
    let mut board_tracks = project.board.tracks.clone();
    let mut vias = project.board.vias.clone();
    let new_tracks: usize = planned.iter().flat_map(|plan| &plan.sections).map(|(_, points)| points.len() - 1).sum();
    validate_counts(board_tracks.len() + new_tracks, vias.len() + 2 * via_pairs.len()).map_err(CommandError::InvalidParams)?;
    let mut added = BTreeSet::new();
    let mut ids: [Vec<Uuid>; 2] = Default::default();
    let mut via_ids: [Vec<Uuid>; 2] = Default::default();
    for (plan, ids) in planned.iter().zip(&mut ids) {
        for (section_layer, points) in &plan.sections {
            for pair in points.windows(2) {
                let id = crate::fresh_id()?;
                added.insert(id);
                ids.push(id);
                board_tracks.push(Track { id, locked: false, layer: *section_layer, width_nm, start: pair[0], end: pair[1] });
            }
        }
    }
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

    // Coupled gap, measured edge to edge between matching coupled segments of every section.
    let coupled_gaps: Vec<f64> = (0..runs.len())
        .flat_map(|index| {
            run(index, sides[0])
                .windows(2)
                .zip(run(index, sides[1]).windows(2))
                .map(|(a, b)| PadContour::capsule(a[0], a[1], radius).gap(&PadContour::capsule(b[0], b[1], radius)))
                .collect::<Vec<_>>()
        })
        .collect();
    let barrel_nm = via_pairs.iter().try_fold(0_i64, |total, via| via.barrel_nm.map(|barrel| total + barrel));
    let board = source.target.board;
    let report_member = |index: usize, target: &Value| {
        let member = &members[index];
        let plan = &planned[index];
        let length_nm = geometry::path_length(&plan.points).round() as i64;
        json!({
            "net": member.net,
            "name": member.name,
            "start": member.start.1,
            "end": member.end.as_ref().map(|(_, address)| address.clone()),
            "points": plan.points,
            "sections": plan.sections.iter().map(|(layer, points)| json!({"layer": layer, "points": points})).collect::<Vec<_>>(),
            "length_nm": length_nm,
            "barrel_nm": barrel_nm,
            "with_vias_nm": barrel_nm.map(|barrels| length_nm + barrels),
            "coupled_nm": plan.coupled_nm.round() as i64,
            "fan_in_nm": {
                "start": plan.fan_in_nm.round() as i64,
                "end": member.end.as_ref().map(|_| plan.fan_out_nm.round() as i64),
            },
            "track_ids": if dry_run { Vec::new() } else { ids[index].clone() },
            "via_ids": if dry_run { Vec::new() } else { via_ids[index].clone() },
            "routed": measured(&next, board, target, member),
        })
    };
    let positive = report_member(0, &positive_target);
    let negative = report_member(1, &negative_target);
    // Skew counts via barrels as pcb.measure_routes does, when the stackup gives their length.
    let total = |member: &Value| member["with_vias_nm"].as_i64().or_else(|| member["length_nm"].as_i64()).unwrap_or_default();
    let skew = total(&positive) - total(&negative);
    let via_rows: Vec<Value> = via_pairs
        .iter()
        .enumerate()
        .map(|(index, via)| {
            let id = |member: usize| if dry_run { Value::Null } else { json!(via_ids[member][index]) };
            json!({
                "at": via.at,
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
    /// `revision` and `route_pair` with both tracks' points and per-layer sections, coupled and
    /// fan-in lengths, lengths with via barrels, the via pairs, each net's routed length as
    /// `pcb.measure_routes` measures it on the routed board, and the new track and via IDs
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
                let how = if gap <= 0. { "overlap or touch".to_owned() } else { format!("come {gap:.0} nm from") };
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

#[cfg(test)]
pub(super) mod tests;
