//! Length tuning of one straight track segment by a meander, applied through
//! [`super::REPLACE_TRACK_PATH`] so the change is one undo step.
//!
//! The geometry comes from [`super::meander::plan`]. This module resolves the request (a
//! length to add, or a target routed length measured as `pcb.measure_routes` measures it),
//! takes the default spacing from the clearance rule, refuses a meander whose bumps would come
//! within clearance of other copper or the board edge, and reports the result.
use super::meander::{self, Layout, Side, Spec};
use super::*;
use crate::{
    board::{clearance, route_length},
    nets::ClassTarget,
};

/// Replace one straight segment with a meander that adds a length or reaches a target
/// routed length, in one undo step.
pub const TUNE_TRACK_LENGTH: &str = "pcb.tune_track_length";

/// The routed length a target refers to, before tuning.
struct Measured {
    /// `net` for the whole net's routed length, `path` for the routed length between two pads.
    scope: &'static str,
    length_nm: i64,
    target_nm: i64,
}

/// Whether a meander segment lies on the original segment's centerline, within 1 nm. Such
/// segments are copper the board already had, so only the bumps are checked.
fn on_line(start: Point, end: Point, pair: &[Point]) -> bool {
    let (dx, dy) = ((end.x_nm - start.x_nm) as f64, (end.y_nm - start.y_nm) as f64);
    let length = dx.hypot(dy);
    pair.iter().all(|p| (((p.x_nm - start.x_nm) as f64 * dy - (p.y_nm - start.y_nm) as f64 * dx) / length).abs() <= 1.)
}

/// The default gap between parallel legs of one meander: the clearance rule between the
/// track's net and itself, or three track widths when that is larger, since legs one
/// clearance apart couple and shorten the effective delay. Returns the gap and which rule set
/// it (`clearance_rule` or `three_widths`); a tie reports the clearance rule.
fn default_spacing(clearance_nm: i64, width_nm: i64) -> (i64, &'static str) {
    if 3 * width_nm > clearance_nm { (3 * width_nm, "three_widths") } else { (clearance_nm, "clearance_rule") }
}

/// Name a clearance-query object for a refusal by kind and net: `track <uuid>`, `via <uuid>`,
/// `pad 3 of U2` (the footprint's reference, or its ID when the reference is empty or the
/// footprint is not found), or the query's own name for other copper such as a net-tie bridge
/// or a non-plated opening. Copper with a resolved net adds `(net GND)`; other copper adds
/// `(no net)`, and mechanical openings add nothing.
pub(super) fn describe(view: BoardView<'_>, object: &clearance::Object) -> String {
    let what = match object.kind {
        clearance::ObjectKind::Track => format!("track {}", object.name),
        clearance::ObjectKind::Via => format!("via {}", object.name),
        clearance::ObjectKind::Pad => {
            let (footprint, pad) = object.name.split_once(':').unwrap_or((&object.name, ""));
            let reference = view.footprints().find(|f| f.id == footprint).map(|f| f.reference.to_string()).filter(|r| !r.is_empty());
            format!("pad {pad} of {}", reference.as_deref().unwrap_or(footprint))
        }
        clearance::ObjectKind::Other if object.mechanical => return format!("opening {}", object.name),
        clearance::ObjectKind::Other => format!("copper {}", object.name),
    };
    match &object.net {
        Some(net) => format!("{what} (net {net})"),
        None => format!("{what} (no net)"),
    }
}

/// Phrase how close a bump comes to `what`: `overlap <what>` when the copper meets or
/// crosses it (gap at or below zero), otherwise `come <gap> nm from <what>` with the real
/// edge-to-edge gap rounded to whole nanometres.
pub(super) fn approach(gap_nm: f64, what: &str) -> String {
    if gap_nm <= 0. { format!("overlap {what}") } else { format!("come {gap_nm:.0} nm from {what}") }
}

/// A planned tune: the `pcb.replace_track_path` parameters that apply it, and the
/// `tune_track_length` report without the nested replacement report.
pub(crate) struct TunePlan {
    pub(crate) replace: Value,
    pub(crate) report: Value,
}

/// Measure the length a `target_length_nm` request refers to in `project`: the routed length
/// between `from` and `to` when both are given, otherwise the whole net's. The track must be part
/// of that net and, for a path, of the measured path, joined to other copper only at its two
/// ends so that the whole segment is on the path. A path that is not `measured`
/// (ambiguous, not connected, unsupported) is refused with its reasons.
fn tuning_baseline(project: &Project, params: &Value, track: Uuid) -> Result<Measured, CommandError> {
    let target_nm: i64 = param(params, "target_length_nm")?;
    let target = params.get("target").ok_or_else(|| CommandError::InvalidParams("target_length_nm needs a scoped net `target`".into()))?;
    let mut query = json!({"target": target});
    for key in ["board", "from", "to"] {
        if let Some(value) = params.get(key) {
            query[key] = value.clone();
        }
    }
    let view = project
        .board_view(project.resolve_board(params.get("board").and_then(Value::as_str))?)
        .ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let pieces = route_length::net_pieces(project, view, &ClassTarget::parse(target)?, track)?;
    if pieces == 0 {
        return Err(CommandError::InvalidParams(format!("track {track} is not routed copper of the target net")));
    }
    let report = &route_length::measure_routes(project, &query)?;
    if report["path"].is_null() {
        let length_nm = report["totals"]["length_nm"].as_i64().unwrap_or_default();
        return Ok(Measured { scope: "net", length_nm, target_nm });
    }
    let path = &report["path"];
    if path["status"] != "measured" {
        return Err(CommandError::InvalidParams(format!(
            "the pad-to-pad length is {}: {}",
            path["status"].as_str().unwrap_or("unknown"),
            path["reasons"].as_array().map(|r| r.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ")).unwrap_or_default()
        )));
    }
    let listed = path["objects"].as_array().is_some_and(|objects| objects.iter().any(|object| object == &json!(track)));
    if !listed {
        let truncated = path["object_total"].as_u64() > path["objects"].as_array().map(|objects| objects.len() as u64);
        return Err(CommandError::InvalidParams(if truncated {
            format!("the measured path lists too many objects to confirm that track {track} is on it")
        } else {
            format!("track {track} is not on the routed path between the two pads")
        }));
    }
    // A segment that other copper meets partway along can be only partly on the path, and a
    // bump on the other part would not lengthen it.
    if pieces > 1 {
        return Err(CommandError::InvalidParams(format!(
            "other copper meets track {track} partway along, so the pad-to-pad path may use only part of it; tune a segment joined only at its ends"
        )));
    }
    Ok(Measured { scope: "path", length_nm: path["length_nm"].as_i64().unwrap_or_default(), target_nm })
}

/// Plan one tune against the snapshot a copper job captured, on the job's worker: resolve the
/// length to add, plan the meander and check its bumps against other copper and the board
/// edge. Returns the replacement that applies it and the report; see
/// [`Session::tune_track_length`] for the refusals. Nothing is published here.
pub(crate) fn plan(source: &crate::board::work::Source, params: &Value) -> Result<TunePlan, CommandError> {
    let id: Uuid = param(params, "track")?;
    let (add, target) = match (params.get("add_length_nm"), params.get("target_length_nm")) {
        (Some(_), None) => (param::<i64>(params, "add_length_nm")?, None),
        (None, Some(_)) => {
            let measured = tuning_baseline(&source.snapshot, params, id)?;
            if measured.target_nm <= measured.length_nm {
                return Err(CommandError::InvalidParams(format!(
                    "the {} is already {} nm, at or above the {} nm target; a meander only adds length",
                    if measured.scope == "net" { "net's routed length" } else { "pad-to-pad length" },
                    measured.length_nm,
                    measured.target_nm
                )));
            }
            (measured.target_nm - measured.length_nm, Some(measured))
        }
        _ => return Err(CommandError::InvalidParams("give exactly one of add_length_nm and target_length_nm".into())),
    };
    if params.get("target_length_nm").is_none() && ["target", "from", "to"].iter().any(|key| params.get(*key).is_some()) {
        return Err(CommandError::InvalidParams("target, from and to describe a target_length_nm measurement".into()));
    }
    let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let track = view
        .tracks()
        .binary_search_by_key(&id, |t| t.id)
        .map(|i| view.tracks()[i].clone())
        .map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
    if track.locked {
        return Err(locks::locked("Track", id));
    }
    let query = clearance::ClearanceQuery::for_source(source)?;
    let name = id.to_string();
    let index = query
        .objects()
        .iter()
        .position(|object| object.name == name)
        .ok_or_else(|| CommandError::Unavailable(format!("track {id} has no copper in the clearance query")))?;
    let nets = query.objects()[index].intended_nets.clone();
    let (spacing, spacing_from) = match params.get("spacing_nm") {
        Some(_) => (param::<i64>(params, "spacing_nm")?, "spacing_nm"),
        None => default_spacing(query.membership_clearance(&nets, &nets), track.width_nm),
    };
    let side: Side = params.get("side").map(|_| param(params, "side")).transpose()?.unwrap_or_default();
    let layout: Layout = params.get("layout").map(|_| param(params, "layout")).transpose()?.unwrap_or_default();
    let plan = meander::plan(&Spec {
        start: track.start,
        end: track.end,
        width_nm: track.width_nm,
        spacing_nm: spacing,
        chamfer_nm: params.get("chamfer_nm").map(|_| param(params, "chamfer_nm")).transpose()?,
        amplitude_min_nm: params.get("amplitude_min_nm").map(|_| param(params, "amplitude_min_nm")).transpose()?,
        amplitude_max_nm: param(params, "amplitude_max_nm")?,
        from_nm: params.get("from_nm").map(|_| param(params, "from_nm")).transpose()?,
        to_nm: params.get("to_nm").map(|_| param(params, "to_nm")).transpose()?,
        side,
        layout,
        add_nm: add,
        max_points: MAX_PATH_POINTS,
    })
    .map_err(CommandError::InvalidParams)?;

    // Copper the segment already touches (its end pads, a via) may stay touching it.
    let source = &query.objects()[index];
    let touching: BTreeSet<usize> =
        query.probe(&source.contour, &source.layers, Some(index))?.decisions.iter().filter(|d| d.touches).map(|d| d.second).collect();
    let outline = view.outline_edges();
    let edge_clearance = query.authority().rules().values.edge_clearance_nm;
    for pair in plan.points.windows(2).filter(|pair| !on_line(track.start, track.end, pair)) {
        let contour = PadContour::capsule(pair[0], pair[1], track.width_nm as f64 / 2.);
        for decision in query.probe(&contour, &[track.layer], Some(index))?.decisions {
            let object = &query.objects()[decision.second];
            if decision.conflicting_nets || decision.clearance_violation {
                return Err(CommandError::InvalidParams(format!(
                    "the meander would {}, inside the {} nm clearance; lower amplitude_max_nm, change side, set from_nm and to_nm or tune another segment",
                    approach(decision.gap_nm, &describe(view, object)),
                    decision.clearance_nm
                )));
            }
        }
        // Same-net copper is searched out to the spacing, which can exceed the clearance
        // the probe above reaches. Only copper sharing the track's one net counts: two
        // pieces of unassigned copper are not the same net.
        for other in query.candidates_within(&contour, &[track.layer], spacing as f64)? {
            let object = &query.objects()[other];
            if other == index || touching.contains(&other) || nets.len() != 1 || object.intended_nets != nets {
                continue;
            }
            let gap = contour.gap(&object.contour);
            if gap < spacing as f64 {
                return Err(CommandError::InvalidParams(format!(
                    "the meander would {}, inside the {spacing} nm spacing",
                    approach(gap, &format!("same-net {}", describe(view, object)))
                )));
            }
        }
        if !outline.allows_copper(&contour, edge_clearance) {
            return Err(CommandError::InvalidParams(format!(
                "the meander would leave the board or come within the {edge_clearance} nm edge clearance"
            )));
        }
    }
    drop(query);

    let dry_run = params["dry_run"].as_bool() == Some(true);
    let mut replace = json!({"tracks": [id], "points": plan.points, "dry_run": dry_run});
    for key in ["board", "expected_revision"] {
        if let Some(value) = params.get(key) {
            replace[key] = value.clone();
        }
    }
    let added = plan.added_nm;
    let length = target.map(|measured| {
        let after = measured.length_nm as f64 + added;
        json!({"scope": measured.scope, "before_nm": measured.length_nm, "target_nm": measured.target_nm,
                "after_nm": after.round() as i64, "error_nm": (after - measured.target_nm as f64).round() as i64})
    });
    let report = json!({
        "dry_run": dry_run,
        "track": id,
        "side": side,
        "layout": layout,
        "bumps": plan.bumps,
        "amplitude_nm": {"min": plan.amplitude_nm.0, "max": plan.amplitude_nm.1},
        "pitch_nm": plan.pitch_nm,
        "chamfer_nm": plan.chamfer_nm,
        "spacing_nm": spacing,
        "spacing_from": spacing_from,
        "segment": {"start": track.start, "end": track.end},
        "segment_length_nm": track.length_nm(),
        "from_nm": params.get("from_nm").cloned().unwrap_or(json!(0)),
        "to_nm": params.get("to_nm").cloned().unwrap_or(json!(track.length_nm())),
        "requested_added_nm": add,
        "added_nm": added.round() as i64,
        "error_nm": (added - add as f64).round() as i64,
        "length": length,
    });
    Ok(TunePlan { replace, report })
}

/// Wrap a finished replacement report (`{"replace_track_path": …}`) of a planned tune in the
/// tune's reply envelope, `{"tune_track_length": {…, "replace_track_path": …}}`.
pub(crate) fn wrap_report(mut tune: Value, replaced: Option<Value>) -> Value {
    tune["replace_track_path"] = replaced.map_or(Value::Null, |mut replaced| replaced["replace_track_path"].take());
    json!({"tune_track_length": tune})
}

impl Session {
    /// Exactly one of `add_length_nm` and `target_length_nm` is required; a target at or below
    /// the current length is refused. `spacing_nm` defaults to [`default_spacing`]; `layout`
    /// defaults to spread. A bump that would come within the pair clearance of
    /// another net's copper, within `spacing_nm` of same-net copper the segment did not already
    /// touch, or within the edge clearance of the board outline is refused and the object named.
    /// Every refusal leaves board, revision and history unchanged; `dry_run` plans and checks
    /// the same way and publishes nothing. The reply carries `revision` and
    /// `tune_track_length` with the plan, the length added and the error, and the nested
    /// `replace_track_path` report.
    ///
    /// Planning and the replacement both run as one copper job ([`plan`] first, then the
    /// replacement against the same snapshot), the job the live editor runs on its worker;
    /// this drains it and publishes through the same guarded commit.
    pub(crate) fn tune_track_length(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(TUNE_TRACK_LENGTH, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Length tuning returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Length tuning returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
