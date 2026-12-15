//! Round the bends of tracks that run side by side, before they are on a board. Every shared bend
//! becomes one arc per track about the same centre, so the tracks keep their distances through it.

use super::{Corner, MIN_REMAINING_NM, Planned, Radius, Remainders, check_radius, dot, norm, plan_arc, rounded, shorten, vector};
use crate::{
    CommandError,
    board::{arc::ArcTrack, track::Track},
    schematic::Point,
};

/// One of the tracks that run side by side.
pub(in crate::board) struct Lane {
    /// Its segments in path order.
    pub(in crate::board) tracks: Vec<Track>,
    /// The segment that arrives at each bend that all lanes make together, in the same order for
    /// every lane. The next segment leaves the bend.
    pub(in crate::board) shared: Vec<usize>,
}

/// A lane with its bends rounded.
#[derive(Clone, Debug, Default)]
pub(in crate::board) struct RoundedLane {
    /// What is left of the segments.
    pub(in crate::board) tracks: Vec<Track>,
    /// The arcs: first those of the shared bends, then those of the lane's own.
    pub(in crate::board) arcs: Vec<ArcTrack>,
    /// The sharp corner that each arc replaces.
    pub(in crate::board) corners: Vec<Point>,
    /// How much shorter the shared bends make the lane.
    pub(in crate::board) shared_saved_nm: f64,
    /// How much shorter each bend of its own makes the lane, with the segment that arrives there,
    /// and what is left of a segment that only its own bends used up, with that segment.
    pub(in crate::board) own_saved_nm: Vec<(usize, f64)>,
}

/// Round the bends of `lanes`. At a shared bend the innermost lane gets `radius_nm` and each other
/// lane as much more as it lies further out. With `own`, a bend that one lane makes by itself gets
/// `radius_nm` too, or the largest radius that fits there; it stays sharp where not even half the
/// track width fits. `name` words a segment of a lane for a refusal.
///
/// # Errors
/// The first shared bend where the radius is below half a track width, does not fit the segments
/// of a lane, or gives an arc too short to export.
pub(in crate::board) fn round_lanes(
    lanes: &[Lane],
    radius_nm: i64,
    own: bool,
    name: impl Fn(usize, &Track) -> String,
) -> Result<Vec<RoundedLane>, CommandError> {
    let mut planned: Vec<Vec<Planned>> = lanes.iter().map(|_| Vec::new()).collect();
    for bend in 0..lanes.iter().map(|lane| lane.shared.len()).min().unwrap_or(0) {
        let corners: Vec<Corner> = lanes.iter().filter_map(|lane| corner(&lane.tracks, lane.shared[bend])).collect();
        // Only a bend that runs straight on is no corner, and then it is none for any lane.
        let Some(first) = corners.first().filter(|_| corners.len() == lanes.len()) else { continue };
        let inward = |corner: &Corner| dot(vector(first.at, corner.at), first.inward());
        let Some(inner) = corners.iter().max_by(|a, b| inward(a).total_cmp(&inward(b))) else { continue };
        for (plans, corner) in planned.iter_mut().zip(&corners) {
            let further_out = norm(vector(corner.at, inner.at)) * (corner.deflection() / 2.).cos();
            let radius = radius_nm as f64 + further_out;
            check_radius(corner.width_nm, radius, Some(corner.at))?;
            let centre = corner.centre(radius);
            plans.push(plan_arc(corner, centre, rounded(centre), (radius, further_out), crate::fresh_id()?)?);
        }
    }
    lanes
        .iter()
        .zip(planned)
        .enumerate()
        .map(|(index, (lane, mut plans))| {
            let shared = plans.len();
            if own {
                plans.extend(own_bends(lane, &plans, radius_nm)?);
            }
            let (tracks, dropped) = shorten(&lane.tracks, &plans, Radius::Nm(radius_nm), Remainders::JoinLaneArcs, |track| name(index, track))?;
            let saved = |plan: &Planned| plan.replaced_nm - plan.arc.length_nm().unwrap_or_default() as f64;
            // What was left of a segment the arcs used up belongs with the bends that used it: the
            // shared run when a shared bend took part of it, else the track's own bend on that side.
            let by_shared = |index: usize| plans[..shared].iter().any(|plan| plan.corner.incoming.0 == index || plan.corner.outgoing.0 == index);
            let (run_rest, own_rest): (Vec<_>, Vec<_>) = dropped.into_iter().partition(|(index, _)| by_shared(*index));
            Ok(RoundedLane {
                tracks,
                corners: plans.iter().map(|plan| plan.corner.at).collect(),
                shared_saved_nm: plans[..shared].iter().map(saved).sum::<f64>() + run_rest.iter().map(|(_, nm)| nm).sum::<f64>(),
                own_saved_nm: plans[shared..].iter().map(|plan| (plan.corner.incoming.0, saved(plan))).chain(own_rest).collect(),
                arcs: plans.into_iter().map(|plan| plan.arc).collect(),
            })
        })
        .collect()
}

/// The corner where segment `arriving` meets the next one, or `None` where they run straight on
/// or double back.
fn corner(tracks: &[Track], arriving: usize) -> Option<Corner> {
    let (incoming, outgoing) = (tracks.get(arriving)?, tracks.get(arriving + 1)?);
    Corner::new(incoming.end, incoming.layer, incoming.width_nm, (arriving, incoming.start), (arriving + 1, outgoing.end)).ok()
}

/// Plan the bends that `lane` makes by itself in the room that the arcs of its `shared` bends
/// leave. Two of them on one segment get an even part of it, and the first and the last segment
/// keep half a track width, so the track leaves its pad straight. A bend without room is left out.
fn own_bends(lane: &Lane, shared: &[Planned], radius_nm: i64) -> Result<Vec<Planned>, CommandError> {
    let tracks = &lane.tracks;
    let mut room: Vec<f64> = tracks.iter().map(|track| norm(vector(track.start, track.end)) - MIN_REMAINING_NM).collect();
    for plan in shared {
        room[plan.corner.incoming.0] -= plan.consumed.0;
        room[plan.corner.outgoing.0] -= plan.consumed.1;
    }
    if let Some(last) = tracks.len().checked_sub(1) {
        for end in [0, last] {
            room[end] -= tracks[end].width_nm as f64 / 2.;
        }
    }
    let corners: Vec<Corner> = (0..tracks.len().saturating_sub(1))
        .filter(|arriving| !lane.shared.contains(arriving))
        .filter_map(|arriving| corner(tracks, arriving))
        .collect();
    let mut sharing = vec![0.; tracks.len()];
    for corner in &corners {
        sharing[corner.incoming.0] += 1.;
        sharing[corner.outgoing.0] += 1.;
    }
    let mut plans = Vec::new();
    for corner in corners {
        let part = |segment: usize| room[segment] / sharing[segment];
        let fits = part(corner.incoming.0).min(part(corner.outgoing.0)) / (corner.deflection() / 2.).tan();
        let radius = (radius_nm as f64).min(fits.floor());
        if check_radius(corner.width_nm, radius, Some(corner.at)).is_err() {
            continue;
        }
        let centre = corner.centre(radius);
        // A bend that turns too little for an arc of this radius takes none.
        plans.extend(plan_arc(&corner, centre, rounded(centre), (radius, 0.), crate::fresh_id()?).ok());
    }
    Ok(plans)
}
