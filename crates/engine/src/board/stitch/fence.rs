//! Via fencing along a routed track chain or differential pair.
//!
//! Places one or two rows of ordinary grouped vias on a caller-chosen shielding net along a
//! selected track chain (straight segments and/or circular arcs) or active differential pair
//! at exact offset and pitch. Every surviving batch is verified by the shared incremental
//! design check (with zone fill on zoned boards) so placed vias never join different nets,
//! violate clearances, or introduce board-level regressions.
use super::{
    fence_path::{Leg, align_pair_legs, resolve_chain, row, validate_pair_sites},
    verify::{BrowserChannel, MAX_STITCH_PITCH_NM, MAX_STITCH_SITES, Prepared, check_cancel, compute_fill_and_diagnostics, optional, verify_vias},
};
use crate::{
    CommandError, Project, Session,
    board::{
        fill::{Fill, diagnostics_for_fill_incremental},
        track::Via,
        via_nets::persistent_net_ids,
        view::{BoardTarget, BoardView},
        work::yield_unit,
    },
    nets::PairState,
    schematic::Point,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{Arc, atomic::AtomicBool},
};
use uuid::Uuid;

/// Place one or two rows of shielding vias along a routed track chain or differential pair.
pub const FENCE_ROUTE: &str = "pcb.fence_route";
/// The largest fence offset accepted, in nanometers.
pub const MAX_FENCE_OFFSET_NM: i64 = MAX_STITCH_PITCH_NM;

/// Which side(s) of the route receive a via row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FenceSides {
    Both,
    Left,
    Right,
}

impl FenceSides {
    pub(crate) fn parse(value: Option<&Value>) -> Result<Self, CommandError> {
        match value.and_then(Value::as_str) {
            None | Some("both") => Ok(Self::Both),
            Some("left") => Ok(Self::Left),
            Some("right") => Ok(Self::Right),
            _ => Err(CommandError::InvalidParams("sides must be both, left or right".into())),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// Parse a non-empty list of unique non-nil track/arc UUIDs.
fn parse_segment_ids(params: &Value, field: &str) -> Result<Vec<Uuid>, CommandError> {
    let ids: Vec<Uuid> = serde_json::from_value(params[field].clone()).map_err(|error| CommandError::InvalidParams(format!("{field}: {error}")))?;
    let unique: BTreeSet<Uuid> = ids.iter().copied().collect();
    if ids.is_empty() || ids.len() > super::fence_path::MAX_FENCE_LEGS || unique.len() != ids.len() || unique.iter().any(Uuid::is_nil) {
        return Err(CommandError::InvalidParams(format!(
            "{field} must list 1 to {} unique non-nil track or arc UUIDs",
            super::fence_path::MAX_FENCE_LEGS
        )));
    }
    Ok(ids)
}

enum Mode {
    Track { tracks: Vec<Uuid> },
    Pair { pair: Uuid, positive_tracks: Vec<Uuid>, negative_tracks: Vec<Uuid> },
}

enum ResolvedMode<'a> {
    Track {
        tracks: &'a [Uuid],
        legs: Vec<Leg>,
    },
    Pair {
        positive: Uuid,
        negative: Uuid,
        positive_tracks: &'a [Uuid],
        negative_tracks: &'a [Uuid],
        positive_legs: Vec<Leg>,
        negative_legs: Vec<Leg>,
    },
}

#[derive(Clone, Copy)]
struct FenceLayout {
    sides: FenceSides,
    offset_nm: i64,
    pitch_nm: i64,
}

/// Resolve routed copper net identities against `baseline_fill` (handles straight tracks,
/// circular arcs, and tracks connected through copper zone pours identically on cold/warm caches)
/// and sample the candidate fence sites.
async fn plan_sites(
    view: BoardView<'_>,
    resolved: ResolvedMode<'_>,
    shield_net: Uuid,
    layout: FenceLayout,
    baseline_fill: Option<&Fill>,
    canceled: &AtomicBool,
) -> Result<Vec<Point>, CommandError> {
    check_cancel(canceled)?;
    {
        let working_arc = view.project();
        let presentation = view.copper_presentation_with_fill(false, baseline_fill).map_err(CommandError::Unavailable)?;
        let net_ids = persistent_net_ids(working_arc, presentation.accepted_intent.as_ref());
        let shield_member = match &presentation.accepted_intent {
            Some(intent) => intent.ids.get(&shield_net).copied(),
            None => working_arc.accepted_net_memberships().ids.get(&shield_net).copied(),
        };
        let segment_net_id = |id: Uuid| -> Option<Uuid> {
            let name = presentation.names.get(&id)?;
            presentation.routed_members.get(&id).and_then(|member| net_ids.get(member)).filter(|(_, n)| n == name).map(|(nid, _)| *nid)
        };
        match &resolved {
            ResolvedMode::Track { tracks, .. } => {
                let mut common_member: Option<Option<usize>> = None;
                for &id in *tracks {
                    if let Some(gap) = presentation.net_gaps.get(&id) {
                        return Err(CommandError::InvalidParams(format!("cannot fence track {id}: net status is {gap:?}")));
                    }
                    let member = presentation.routed_members.get(&id).copied();
                    if let Some(expected) = common_member {
                        if member != expected {
                            return Err(CommandError::InvalidParams("all fenced tracks must belong to one net".into()));
                        }
                    } else {
                        common_member = Some(member);
                    }
                    if segment_net_id(id) == Some(shield_net) || (shield_member.is_some() && member == shield_member) {
                        return Err(CommandError::InvalidParams("fence vias must use a shielding net different from the fenced track".into()));
                    }
                }
            }
            ResolvedMode::Pair { positive, negative, positive_tracks, negative_tracks, .. } => {
                for &id in *positive_tracks {
                    if presentation.net_gaps.contains_key(&id) || segment_net_id(id) != Some(*positive) {
                        return Err(CommandError::InvalidParams(format!(
                            "track or arc {id} in positive_tracks does not resolve to the differential pair's positive net"
                        )));
                    }
                }
                for &id in *negative_tracks {
                    if presentation.net_gaps.contains_key(&id) || segment_net_id(id) != Some(*negative) {
                        return Err(CommandError::InvalidParams(format!(
                            "track or arc {id} in negative_tracks does not resolve to the differential pair's negative net"
                        )));
                    }
                }
            }
        }
    }

    let FenceLayout { sides, offset_nm, pitch_nm } = layout;
    let offset = offset_nm as f64;
    match resolved {
        ResolvedMode::Track { legs, .. } => {
            let row_specs: Vec<(&[Leg], f64)> = match sides {
                FenceSides::Both => vec![(&legs, -offset), (&legs, offset)],
                FenceSides::Left => vec![(&legs, -offset)],
                FenceSides::Right => vec![(&legs, offset)],
            };
            sample_rows(&row_specs, pitch_nm)
        }
        ResolvedMode::Pair { positive_legs, negative_legs, .. } => {
            let (aligned_negative, (pos_sign, neg_sign)) = align_pair_legs(&positive_legs, &negative_legs, canceled).await?;
            check_cancel(canceled)?;
            let sites = {
                let mut row_specs: Vec<(&[Leg], f64)> = Vec::with_capacity(2);
                match sides {
                    FenceSides::Both => {
                        row_specs.push((&positive_legs, pos_sign * offset));
                        row_specs.push((&aligned_negative, neg_sign * offset));
                    }
                    FenceSides::Left => {
                        if pos_sign < 0.0 {
                            row_specs.push((&positive_legs, pos_sign * offset));
                        } else {
                            row_specs.push((&aligned_negative, neg_sign * offset));
                        }
                    }
                    FenceSides::Right => {
                        if pos_sign > 0.0 {
                            row_specs.push((&positive_legs, pos_sign * offset));
                        } else {
                            row_specs.push((&aligned_negative, neg_sign * offset));
                        }
                    }
                }
                sample_rows(&row_specs, pitch_nm)?
            };
            yield_unit().await;
            validate_pair_sites(&positive_legs, &aligned_negative, &sites, canceled).await?;
            Ok(sites)
        }
    }
}

fn parse_mode(params: &Value) -> Result<Mode, CommandError> {
    let has_tracks = params.get("tracks").is_some();
    let has_pair = params.get("pair").is_some();
    let has_pos = params.get("positive_tracks").is_some();
    let has_neg = params.get("negative_tracks").is_some();
    match (has_tracks, has_pair, has_pos, has_neg) {
        (true, false, false, false) => Ok(Mode::Track { tracks: parse_segment_ids(params, "tracks")? }),
        (false, true, true, true) => {
            let pair = params["pair"]
                .as_str()
                .and_then(|text| Uuid::parse_str(text).ok())
                .filter(|id| !id.is_nil())
                .ok_or_else(|| CommandError::InvalidParams("pair must be a non-nil UUID".into()))?;
            let positive_tracks = parse_segment_ids(params, "positive_tracks")?;
            let negative_tracks = parse_segment_ids(params, "negative_tracks")?;
            let pos_set: BTreeSet<Uuid> = positive_tracks.iter().copied().collect();
            if negative_tracks.iter().any(|id| pos_set.contains(id)) {
                return Err(CommandError::InvalidParams("positive_tracks and negative_tracks must be disjoint".into()));
            }
            Ok(Mode::Pair { pair, positive_tracks, negative_tracks })
        }
        _ => Err(CommandError::InvalidParams("give either tracks, or pair with positive_tracks and negative_tracks".into())),
    }
}

/// Collect unique candidate sites across the selected row offsets while enforcing the site cap.
fn sample_rows(rows: &[(&[Leg], f64)], pitch_nm: i64) -> Result<Vec<Point>, CommandError> {
    let mut sites = Vec::new();
    let mut seen = BTreeSet::new();
    for &(legs, offset) in rows {
        let remaining = MAX_STITCH_SITES.saturating_sub(sites.len());
        if remaining == 0 {
            return Err(CommandError::CapExceeded("too many via fence sites; increase the pitch or shorten the path".into()));
        }
        let sampled = row(legs, offset, pitch_nm, remaining)?;
        for at in sampled {
            if seen.insert((at.x_nm, at.y_nm)) {
                sites.push(at);
            }
        }
    }
    Ok(sites)
}

impl Session {
    /// Place a via fence along a routed track chain or differential pair in one undo step,
    /// or report the planned sites without editing when `dry_run` is true.
    pub(crate) fn fence_route(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(FENCE_ROUTE, params)?.with_browser_fill(false);
        while !job.step(128) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Fence planning returned no candidate".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Fence planning returned no report".into()))
    }
}

/// Plan and incrementally DRC-verify fence vias against a captured board snapshot.
///
/// Boards with fewer than two copper layers, such as single-copper metal-base boards, are
/// refused with [`CommandError::InvalidParams`] for both apply and `dry_run`.
pub(super) async fn prepare(
    project: Arc<Project>,
    target: BoardTarget,
    params: &Value,
    canceled: Arc<AtomicBool>,
    browser: Option<BrowserChannel>,
) -> Prepared {
    check_cancel(&canceled)?;
    let mode = parse_mode(params)?;
    let sides = FenceSides::parse(params.get("sides"))?;
    let group = params["group"]
        .as_str()
        .and_then(|text| Uuid::parse_str(text).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams("group must be a non-nil UUID".into()))?;

    let (mut working_project, shield_address) = project.with_via_target(&params["target"])?;
    // Preserve live fill cache on the working clone for baseline reuse; trials isolate separately.
    working_project.board_fill = project.board_fill.clone();
    let working_arc = Arc::new(working_project);
    let view = working_arc.board_view(target).ok_or_else(|| CommandError::NotFound("board is unavailable".into()))?;
    super::super::track::require_via_layers(&working_arc).map_err(CommandError::InvalidParams)?;

    let effective = view.effective_rules();
    let values = effective.values;
    let diameter_nm = optional(params, "via_diameter_nm")?.unwrap_or(values.preferred_via_diameter_nm);
    let drill_nm = optional(params, "via_drill_nm")?.unwrap_or(values.preferred_via_drill_nm);
    if drill_nm <= 0 || drill_nm >= diameter_nm {
        return Err(CommandError::InvalidParams("the via drill must be positive and smaller than its diameter".into()));
    }
    let offset_nm = optional(params, "offset_nm")?.ok_or_else(|| CommandError::InvalidParams("offset_nm is required".into()))?;
    if offset_nm <= 0 || offset_nm > MAX_FENCE_OFFSET_NM {
        return Err(CommandError::InvalidParams(format!("offset_nm must be from 1 to {MAX_FENCE_OFFSET_NM} nanometers")));
    }
    let pitch_nm = optional(params, "pitch_nm")?.ok_or_else(|| CommandError::InvalidParams("pitch_nm is required".into()))?;
    if pitch_nm <= diameter_nm || pitch_nm > MAX_STITCH_PITCH_NM {
        return Err(CommandError::InvalidParams(format!(
            "pitch_nm must exceed the via diameter so fence vias stay apart, up to {MAX_STITCH_PITCH_NM}"
        )));
    }
    if !working_arc.board.zones.is_empty() && !view.zone_fill_enabled() {
        return Err(CommandError::Unavailable("Pour copper before placing a via fence on a board with zones".into()));
    }
    view.require_no_teardrops().map_err(CommandError::Unavailable)?;

    // Validate cheap structural inputs before obtaining the baseline zone fill.
    let resolved = match &mode {
        Mode::Track { tracks } => {
            let legs = resolve_chain(&working_arc.board.tracks, &working_arc.board.arcs, tracks)?;
            ResolvedMode::Track { tracks, legs }
        }
        Mode::Pair { pair: pair_id, positive_tracks, negative_tracks } => {
            let pairs = working_arc.differential_pairs();
            let pair = pairs
                .binary_search_by_key(pair_id, |entry| entry.id)
                .ok()
                .map(|index| &pairs[index])
                .ok_or_else(|| CommandError::NotFound(format!("unknown differential pair {pair_id}")))?;
            if !matches!(pair.state, PairState::Active {}) {
                return Err(CommandError::InvalidParams("differential pair is not active; resolve it before fencing".into()));
            }
            if pair.positive == shield_address.net || pair.negative == shield_address.net {
                return Err(CommandError::InvalidParams("fence vias must use a shielding net different from the differential pair".into()));
            }
            let positive_legs = resolve_chain(&working_arc.board.tracks, &working_arc.board.arcs, positive_tracks)?;
            let negative_legs = resolve_chain(&working_arc.board.tracks, &working_arc.board.arcs, negative_tracks)?;
            ResolvedMode::Pair { positive: pair.positive, negative: pair.negative, positive_tracks, negative_tracks, positive_legs, negative_legs }
        }
    };

    // Obtain baseline fill if the board has zones (zoneless boards skip planar fill altogether).
    let (baseline_fill, baseline_problems) = if working_arc.board.zones.is_empty() {
        (None, Vec::new())
    } else {
        match view.filled_zones() {
            Some(Ok(fill)) => {
                let problems = diagnostics_for_fill_incremental(view, &fill, &canceled)
                    .await
                    .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
                (Some(fill), problems)
            }
            Some(Err(msg)) => return Err(CommandError::Unavailable(format!("cannot verify stitching vias: zone fill is unavailable: {msg}"))),
            None => {
                let (fill, problems) = compute_fill_and_diagnostics(&working_arc, target, values, &canceled, browser.as_ref()).await?;
                if fill.is_none() {
                    let detail = problems.first().map(|p| p.message.as_str()).unwrap_or("zone fill is unavailable");
                    return Err(CommandError::Unavailable(format!("cannot verify stitching vias: {detail}")));
                }
                (fill, problems)
            }
        }
    };

    let layout = FenceLayout { sides, offset_nm, pitch_nm };
    let sites = plan_sites(view, resolved, shield_address.net, layout, baseline_fill.as_deref(), &canceled).await?;

    let occupied: BTreeSet<_> = working_arc.board.vias.iter().map(|via| (via.at.x_nm, via.at.y_nm)).collect();
    let free: Vec<_> = sites.iter().copied().filter(|at| !occupied.contains(&(at.x_nm, at.y_nm))).collect();
    if working_arc.board.vias.len() + free.len() > super::super::track::MAX_VIAS {
        return Err(CommandError::CapExceeded(format!("a board can hold at most {} vias", super::super::track::MAX_VIAS)));
    }

    let mut candidates = Vec::with_capacity(free.len());
    for at in free {
        let id = crate::fresh_id()?;
        candidates.push(Via {
            id,
            net_assignment: Some(shield_address),
            locked: false,
            stitch_group: Some(group),
            protection: None,
            at,
            diameter_nm,
            drill_nm,
            span: None,
            test_points: Default::default(),
        });
    }

    let (mut next, placed, skipped) =
        verify_vias(&working_arc, target, &effective, baseline_fill, baseline_problems, candidates, &canceled, browser.as_ref()).await?;

    let dry_run = params["dry_run"].as_bool().unwrap_or(false);
    // Keep the live session's shared fill cache and memo when committing (only trials are isolated).
    next.board_fill = project.board_fill.clone();

    let skipped_json: Vec<_> = skipped.iter().map(|(at, rule)| json!({"at": at, "rule": rule})).collect();
    // Trial IDs identify vias during DRC, but only committed vias have public IDs.
    let vias_json: Vec<_> = placed.iter().map(|via| if dry_run { json!({"at": via.at}) } else { json!({"id": via.id, "at": via.at}) }).collect();
    // A derived shield can acquire its first UUID in the private working registry. Only a
    // nonempty apply publishes that promotion; previews and no-ops report existing nets only.
    let publishes = !dry_run && !placed.is_empty();
    let net = (publishes || project.net_registry.record(shield_address.net).is_some()).then_some(shield_address.net);
    let mut report = json!({
        "board": target.board,
        "dry_run": dry_run,
        "group": group,
        "net": net,
        "sides": sides.as_str(),
        "offset_nm": offset_nm,
        "pitch_nm": pitch_nm,
        "sites": sites.len(),
        "occupied": sites.len() - placed.len() - skipped.len(),
        "placed": placed.len(),
        "vias": vias_json,
        "skipped": skipped_json,
    });
    match mode {
        Mode::Track { tracks } => {
            report["tracks"] = json!(tracks);
        }
        Mode::Pair { pair, positive_tracks, negative_tracks } => {
            report["pair"] = json!(pair);
            report["positive_tracks"] = json!(positive_tracks);
            report["negative_tracks"] = json!(negative_tracks);
        }
    }
    // CopperEditJob validates the candidate (including document size) before dropping a preview.
    Ok(((!placed.is_empty()).then_some(next), json!({"fence": report})))
}

#[cfg(test)]
mod tests;
