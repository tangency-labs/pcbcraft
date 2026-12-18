//! Numeric-radius single arcs, shared by the canvas and revision-checked command worker.
use super::{
    arc::{ArcTrack, Direction},
    clearance::ClearanceQuery,
    geometry::Contour,
    work::Source,
};
use crate::{CommandError, Session, schematic::Point};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// Add one clearance-checked circular arc at an explicit copper-centerline radius.
pub const ROUTE_RADIUS: &str = "pcb.route_radius";

/// Pure geometric input. `tangent` defines the outgoing direction from `start`; `toward`
/// selects an endpoint on the circle, rather than silently changing its requested radius.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub start: Point,
    pub tangent: Point,
    pub toward: Point,
    pub radius_nm: i64,
    pub clockwise: bool,
    pub layer: Uuid,
    pub width_nm: i64,
}

/// Format a finite nanometre value without trailing `.0` when it is an exact integer.
fn format_nm(value: f64) -> String {
    if value.fract() == 0. { format!("{value:.0}") } else { format!("{value:.1}") }
}

/// Convert a finite nanometre value to JSON as an exact integer when possible.
fn nm_json(value: f64) -> Value {
    if value.fract() == 0. && value >= i64::MIN as f64 && value <= i64::MAX as f64 { json!(value as i64) } else { json!(value) }
}

/// Refuse an integer centerline radius below half the track width, where the arc's copper
/// would overlap itself.
pub(crate) fn check_integer_radius(width_nm: i64, radius_nm: i64) -> Result<(), CommandError> {
    if 2 * i128::from(radius_nm) < i128::from(width_nm) {
        let min_radius_nm = ((i128::from(width_nm) + 1) / 2) as i64;
        return Err(CommandError::RadiusTooSmall {
            message: format!(
                "Radius route blocked: requested radius {radius_nm} nm is less than half the {width_nm} nm track width; use at least {min_radius_nm} nm."
            ),
            details: json!({
                "reason": "radius_too_small",
                "width_nm": width_nm,
                "radius_nm": radius_nm,
                "min_radius_nm": min_radius_nm,
            }),
        });
    }
    Ok(())
}

/// Refuse a continuous centerline radius below half the track width, where the arc's copper
/// would overlap itself.
pub fn check_centerline_radius(width_nm: i64, radius_nm: f64) -> Result<(), CommandError> {
    if radius_nm.is_finite() && 2. * radius_nm < width_nm as f64 {
        let min_radius_nm = width_nm as f64 / 2.;
        return Err(CommandError::RadiusTooSmall {
            message: format!(
                "Radius route blocked: centerline radius {} nm is less than half the {width_nm} nm track width; use at least {} nm.",
                format_nm(radius_nm),
                format_nm(min_radius_nm),
            ),
            details: json!({
                "reason": "radius_too_small",
                "width_nm": width_nm,
                "radius_nm": nm_json(radius_nm),
                "min_radius_nm": nm_json(min_radius_nm),
            }),
        });
    }
    Ok(())
}

/// Construct native integer-nanometre copper. Center rounding changes the entered radius by
/// at most 1 nm. Choose the nearest bounded endpoint satisfying the native 1 nm radial
/// tolerance. Equal endpoints/full turns and undefined tangent/end directions are refused.
pub fn geometry(spec: Spec, id: Uuid) -> Result<ArcTrack, CommandError> {
    let invalid = |text: &str| CommandError::InvalidParams(text.into());
    if !(1..=crate::schematic::MAX_CENTER_NM).contains(&spec.radius_nm)
        || ![spec.start, spec.tangent, spec.toward].iter().all(crate::wire::valid_point)
    {
        return Err(invalid("Radius routing needs a positive bounded radius and bounded points."));
    }
    if !(super::track::MIN_WIDTH_NM..=super::track::MAX_WIDTH_NM).contains(&spec.width_nm) {
        return Err(invalid("Track width is outside the supported range."));
    }
    check_integer_radius(spec.width_nm, spec.radius_nm)?;
    let dx = (spec.tangent.x_nm - spec.start.x_nm) as f64;
    let dy = (spec.tangent.y_nm - spec.start.y_nm) as f64;
    let length = dx.hypot(dy);
    if length == 0. {
        return Err(invalid("Choose an outgoing tangent distinct from the arc start."));
    }
    let side = if spec.clockwise { 1. } else { -1. };
    let center = Point {
        x_nm: (spec.start.x_nm as f64 - side * dy / length * spec.radius_nm as f64).round() as i64,
        y_nm: (spec.start.y_nm as f64 + side * dx / length * spec.radius_nm as f64).round() as i64,
    };
    if !crate::wire::valid_point(&center) {
        return Err(invalid("The requested radius places the circle center outside coordinate bounds."));
    }
    let ex = (spec.toward.x_nm - center.x_nm) as f64;
    let ey = (spec.toward.y_nm - center.y_nm) as f64;
    let distance = ex.hypot(ey);
    if distance == 0. {
        return Err(invalid("Choose an endpoint away from the circle center."));
    }
    let radius = ((spec.start.x_nm - center.x_nm) as f64).hypot((spec.start.y_nm - center.y_nm) as f64);
    let exact = (center.x_nm as f64 + ex / distance * radius, center.y_nm as f64 + ey / distance * radius);
    let mut arc = ArcTrack {
        id,
        layer: spec.layer,
        width_nm: spec.width_nm,
        center,
        start: spec.start,
        end: Point { x_nm: exact.0.round() as i64, y_nm: exact.1.round() as i64 },
        direction: if spec.clockwise { Direction::Clockwise } else { Direction::Counterclockwise },
    };
    // Do not turn a zero/full sweep into a tiny nonzero arc by searching neighboring pixels.
    if arc.end == arc.start {
        return Err(invalid("Full-circle and zero-length routes are unsupported; choose a distinct endpoint."));
    }
    let rounded = arc.end;
    let mut best: Option<(f64, Point)> = None;
    for x in -1..=1 {
        for y in -1..=1 {
            arc.end = Point { x_nm: rounded.x_nm + x, y_nm: rounded.y_nm + y };
            if arc.validate().is_ok() {
                let error = (arc.end.x_nm as f64 - exact.0).hypot(arc.end.y_nm as f64 - exact.1);
                if best.is_none_or(|(old, _)| error < old) {
                    best = Some((error, arc.end));
                }
            }
        }
    }
    arc.end = best.ok_or_else(|| invalid("The requested arc cannot be represented within native precision."))?.1;
    Ok(arc)
}

/// Parse the public input without allocating copper identities or changing authored state.
fn spec(params: &Value) -> Result<Spec, CommandError> {
    let parse = |key: &str| params.get(key).cloned().ok_or_else(|| CommandError::InvalidParams(format!("Missing {key}.")));
    Ok(Spec {
        start: serde_json::from_value(parse("start")?).map_err(|e| CommandError::InvalidParams(e.to_string()))?,
        tangent: serde_json::from_value(parse("tangent")?).map_err(|e| CommandError::InvalidParams(e.to_string()))?,
        toward: serde_json::from_value(parse("toward")?).map_err(|e| CommandError::InvalidParams(e.to_string()))?,
        layer: serde_json::from_value(parse("layer")?).map_err(|e| CommandError::InvalidParams(e.to_string()))?,
        radius_nm: params["radius_nm"].as_i64().ok_or_else(|| CommandError::InvalidParams("Invalid radius.".into()))?,
        width_nm: params["width_nm"].as_i64().ok_or_else(|| CommandError::InvalidParams("Invalid width.".into()))?,
        clockwise: params["clockwise"].as_bool().unwrap_or(true),
    })
}

/// Check represented copper against the captured query, then append it to an unpublished
/// candidate. Shared mixed-copper contact, class and transaction checks run afterward.
pub(super) fn candidate(source: &Source, query: &ClearanceQuery, params: &Value) -> Result<(crate::Project, ArcTrack, Value), CommandError> {
    let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let guided = params.get("guide").is_some();
    let (mut arc, mut leads, endpoints, mut report) = if guided {
        let (circle, spec) = super::circular_guide::request(view, params)?;
        let plan = if params.get("clockwise").is_some() {
            super::circular_guide::plan(&circle, &spec)
        } else {
            super::circular_guide::plan_best(&circle, &spec)
        }?;
        let report = json!({"guide_route":{"guide":circle,"arc":plan.arc,"tracks":plan.leads,"radius_nm":plan.radius_nm,
            "clearance_nm":plan.clearance_nm,"dry_run":params["dry_run"].as_bool().unwrap_or(false)}});
        (plan.arc, plan.leads, [spec.from, spec.to], report)
    } else {
        let spec = spec(params)?;
        let arc = geometry(spec, crate::fresh_id()?)?;
        let report = json!({"radius_route":{"arc":arc,"radius_nm":spec.radius_nm,"length_nm":arc.length_nm(),"dry_run":params["dry_run"].as_bool().unwrap_or(false)}});
        (arc.clone(), Vec::new(), [arc.start, arc.end], report)
    };
    arc.id = crate::fresh_id()?;
    for lead in &mut leads {
        lead.id = crate::fresh_id()?;
    }
    view.require_no_teardrops().map_err(CommandError::Unavailable)?;
    if !view.layers().iter().any(|l| l.id == arc.layer && l.purpose == super::setup::LayerPurpose::Copper) {
        return Err(CommandError::InvalidParams("Circular routes need a copper layer of their board.".into()));
    }
    // Compound routes defer obstacle and class checks to the final candidate, but the board
    // minimum applies to every arc even when no net class exists at its endpoints.
    if arc.width_nm < source.effective.values.min_track_width_nm {
        return Err(CommandError::InvalidParams("Track width cannot weaken the board minimum.".into()));
    }
    let contours = std::iter::once(Contour::circular(&arc)?)
        .chain(leads.iter().map(|t| Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.)))
        .collect::<Vec<_>>();
    let endpoints = endpoints.map(|p| Contour::capsule(p, p, 0.));
    // Resolve pickup/landing intent once for the entire connected path. The middle arc
    // must inherit the same class clearance and minimum width as its tangent leads.
    let mut intended = std::collections::BTreeSet::new();
    let compound = params.get("prefix").is_some();
    for endpoint in endpoints.iter().filter(|_| !compound) {
        for index in query.candidates(endpoint, &[arc.layer])? {
            let object = &query.objects()[index];
            if !object.mechanical && endpoint.touches(&object.contour) {
                intended.extend(object.intended_nets.iter().copied());
            }
        }
    }
    let intended = intended.into_iter().collect::<Vec<_>>();
    let mut gap: Option<f64> = None;
    for contour in contours.iter().filter(|_| !compound) {
        let results = query.probe_membership(contour, &[arc.layer], &intended, None)?;
        if let Some(rule) = &results.probe_rules {
            rule.track_width(Some(arc.width_nm))?;
        } else if arc.width_nm < source.effective.values.min_track_width_nm {
            return Err(CommandError::InvalidParams("Track width cannot weaken the board minimum.".into()));
        }
        if let Some(d) = results.decisions.iter().find(|d| {
            let object = &query.objects()[d.second];
            // Explicit pickup/landing on unassigned copper is a physical connection, not proof
            // that every unassigned object shares its net. Other unknown copper stays an obstacle.
            let endpoint_contact = !object.mechanical && endpoints.iter().any(|point| contour.touches(point) && point.touches(&object.contour));
            d.conflicting_nets || d.clearance_violation && !(endpoint_contact && object.intended_nets.is_empty()) || d.touches && !endpoint_contact
        }) {
            return Err(CommandError::InvalidParams(format!(
                "Radius route blocked by {}: gap {:.0} nm, required clearance {} nm.",
                query.objects()[d.second].name,
                d.gap_nm,
                d.clearance_nm
            )));
        }
        let edge_clearance_nm = results
            .probe_rules
            .as_ref()
            .map(|policy| policy.value(crate::net_classes::Property::EdgeClearanceNm))
            .transpose()?
            .unwrap_or(source.effective.values.edge_clearance_nm);
        let edges = view.outline_edges();
        if !edges.allows_copper(contour, edge_clearance_nm) {
            return Err(CommandError::InvalidParams("The requested arc violates board-edge clearance.".into()));
        }
        if guided
            && report["guide_route"]["guide"]["material_inside"].is_boolean()
            && report["guide_route"]["clearance_nm"].as_f64().unwrap_or(-1.) + 1. < edge_clearance_nm as f64
        {
            return Err(CommandError::InvalidParams("Guide clearance cannot weaken the applicable board-edge minimum.".into()));
        }
        let local = results.decisions.iter().map(|d| d.gap_nm).filter(|g| *g > 0.).min_by(f64::total_cmp);
        if let Some(local) = local {
            gap = Some(gap.map_or(local, |old| old.min(local)));
        }
    }
    if guided
        && report["guide_route"]["guide"]["material_inside"].is_boolean()
        && report["guide_route"]["clearance_nm"].as_f64().unwrap_or(-1.) + 1. < source.effective.values.edge_clearance_nm as f64
    {
        return Err(CommandError::InvalidParams("Guide clearance cannot weaken the board-edge minimum.".into()));
    }
    let mut next = (*source.snapshot).clone();
    Arc::make_mut(&mut next.board).arcs.push(arc.clone());
    Arc::make_mut(&mut next.board).arcs.sort_by_key(|a| a.id);
    Arc::make_mut(&mut next.board).tracks.extend(leads.clone());
    let project = next.clone();
    let data = Arc::make_mut(&mut next.board);
    super::track::validate(&project, &mut data.tracks, &mut data.vias).map_err(CommandError::InvalidParams)?;
    super::arc::validate(&next, &next.board.arcs).map_err(CommandError::InvalidParams)?;
    let next_view = next.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    super::footprint_rule_area::refuse_added_copper(next_view, &std::iter::once(arc.id).chain(leads.iter().map(|t| t.id)).collect())?;
    let payload = if guided { "guide_route" } else { "radius_route" };
    report[payload]["arc"] = json!(arc);
    if guided {
        report[payload]["tracks"] = json!(leads);
    }
    report[payload]["nearest_gap_nm"] = json!(gap);
    Ok((next, arc, report))
}

impl Session {
    /// Drain the same cancelable copper preparation used by live GUI/MCP and publish at most
    /// one validated Undo step. Dry runs return the proposed arc without publishing.
    pub(crate) fn route_radius(&mut self, command: &'static str, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(command, params)?;
        while !job.step(usize::MAX) {}
        let edit = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Radius routing returned no result.".into()))?;
        self.commit_copper_edit_with_report(edit)?.1.ok_or_else(|| CommandError::Unavailable("Radius routing returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
