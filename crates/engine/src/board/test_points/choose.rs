//! Choose test points for nets from the pads and vias the board already has.
//!
//! Each net that asks for more points than it has marked gets the best remaining pad or via on
//! one board face. A candidate is open in the solder mask there, large enough for the probe, clear
//! of parts and of the board edge, and far enough from every other point probed from that face.
//! Marks that exist are kept and count; nothing adds or moves copper.
use super::{Address, Flags, Location, Purpose, Sides, Target, faces::exposed};
use crate::{
    CommandError, Session,
    board::{
        Pad,
        drc::{
            Outline,
            placement::{copper_bounds, courtyard_contours},
        },
        fabrication::aperture_copper_faces,
        geometry::Contour,
        setup::Side,
        view::BoardView,
    },
    schematic::Point,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Mark test points for many nets in one undo step, or preview them with `dry_run`.
pub const CHOOSE_TEST_POINTS: &str = "pcb.choose_test_points";

/// Most test points one request may ask for on each net.
pub const MAX_PER_NET: u64 = 100;
/// Most nets one request can name.
pub const MAX_NETS: usize = 4_096;

/// Most comparisons one request may make: a pad or via against a part, a mark, a chosen point or
/// an edge of the board outline, which counts as [`EDGE_WORK`] of them.
/// The editor previews a request on its own thread and a live client waits for the reply, so the
/// work has to end well inside the two seconds a live client waits. A request at this bound
/// measured a few tenths of a second in a release build.
const MAX_WORK: u64 = 30_000_000;

/// The comparisons one edge of the board outline counts as. A pad or via is measured against
/// every edge of a closed outline, and one such measurement took 40 to 50 times as long as a
/// counted comparison in a release build: 2048 pads against 256 edges took 0.4 s.
const EDGE_WORK: usize = 50;

/// The survey of several nets ran out of work.
const SURVEY_OF_NETS: &str = "Surveying the pads and vias of these nets takes too much work; nothing was marked. Name fewer nets in `nets`; asking for fewer points with `per_net` does not help, because the survey does not depend on it.";
/// The survey of one net ran out of work: no request for this net is smaller.
const SURVEY_OF_ONE_NET: &str = "Surveying the pads and vias of this net takes too much work; nothing was marked. The automatic choice is not available for this net under the current limits, and asking for fewer points with `per_net` does not help. Its pads and vias can still be marked one at a time with `pcb.set_test_point`.";
/// The pick for several nets ran out of work.
const PICK_OF_NETS: &str =
    "Choosing these test points takes too much work; nothing was marked. Name fewer nets in `nets`, or ask for fewer points with `per_net`.";
/// The pick for one net ran out of work.
const PICK_OF_ONE_NET: &str = "Choosing the test points of this net takes too much work; nothing was marked. Ask for fewer points with `per_net`, or mark its pads and vias one at a time with `pcb.set_test_point`.";
/// The first round of a pick of several nets ran out of work, or a pick of one point each:
/// every `per_net` needs that round.
const PICK_FIRST_OF_NETS: &str = "Choosing the first test point of each net takes too much work; nothing was marked. Name fewer nets in `nets`; asking for fewer points with `per_net` does not help, because every request needs that first point.";
/// The first round of a pick of one net ran out of work, or a pick of one point: no request
/// for this net is smaller.
const PICK_FIRST_OF_ONE_NET: &str = "Choosing the first test point of this net takes too much work; nothing was marked. The automatic choice is not available for this net under the current limits, and asking for fewer points with `per_net` does not help, because every request needs that first point. Its pads and vias can still be marked one at a time with `pcb.set_test_point`.";
/// The report is over [`MAX_REPORT_BYTES`].
const REPORT_TOO_LONG: &str = "The report of these test points is too long; nothing was marked. Name fewer nets in `nets`.";

/// What still makes a request smaller after the command refused it for its size. A caller that
/// offers a next step reads this, so that it offers only what the nets the command resolved
/// and the step that ran out allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Remedy {
    /// The request covers several nets, and one for fewer of them takes less work.
    pub fewer_nets: bool,
    /// Fewer points for each net take less work: the pick ran out, not the survey.
    pub fewer_points: bool,
}

impl Remedy {
    /// The remedy of a refusal `pcb.choose_test_points` made for the size of a request, or `None`
    /// for any other error. The command resolves the nets, so a request without `nets` on a
    /// board where one net has two or more pads is a request for one net.
    pub fn of(error: &CommandError) -> Option<Self> {
        let CommandError::CapExceeded(refusal) = error else {
            return None;
        };
        let (fewer_nets, fewer_points) = match refusal.as_str() {
            SURVEY_OF_NETS | PICK_FIRST_OF_NETS | REPORT_TOO_LONG => (true, false),
            SURVEY_OF_ONE_NET | PICK_FIRST_OF_ONE_NET => (false, false),
            PICK_OF_NETS => (true, true),
            PICK_OF_ONE_NET => (false, true),
            _ => return None,
        };
        Some(Self { fewer_nets, fewer_points })
    }
}

/// The step of a request that takes comparisons: the survey of the board, then the pick.
#[derive(Clone, Copy)]
enum Phase {
    /// Sorting the pads and vias of the nets. Its work does not depend on `per_net`.
    Survey,
    /// Choosing among the candidates. Its first round looks for the first point of each net and
    /// is the same for every `per_net`; only the rounds after it grow with `per_net`.
    Pick,
}

/// The comparisons a request may still make. The survey and the pick loop take from it before
/// each scan, so a request that needs more stops there and not after the work is done.
struct Work {
    /// The comparisons left.
    left: Cell<u64>,
    /// What the refusal says when none are left: the advice that can help at this point.
    refusal: Cell<&'static str>,
}

impl Work {
    /// A budget of `steps` comparisons for `phase` of a request that covers `nets` nets with
    /// `per_net` points each. The refusal advises only what makes that phase smaller: fewer nets
    /// when there are several, fewer points only in the pick and only above one, and single
    /// marks when one net alone is too much. The pick starts with `per_net` 1 and widens its
    /// advice with [`Work::advise`] once its first round is done.
    fn new(steps: u64, phase: Phase, nets: usize, per_net: usize) -> Self {
        let work = Self { left: Cell::new(steps), refusal: Cell::new(SURVEY_OF_NETS) };
        work.advise(phase, nets, per_net);
        work
    }

    /// Set the refusal to the advice that helps `phase` of a request for `nets` nets, where
    /// `per_net` is the most points per net that the work still to come depends on.
    fn advise(&self, phase: Phase, nets: usize, per_net: usize) {
        self.refusal.set(match (phase, nets > 1, per_net > 1) {
            (Phase::Survey, true, _) => SURVEY_OF_NETS,
            (Phase::Survey, false, _) => SURVEY_OF_ONE_NET,
            (Phase::Pick, true, true) => PICK_OF_NETS,
            (Phase::Pick, true, false) => PICK_FIRST_OF_NETS,
            (Phase::Pick, false, true) => PICK_OF_ONE_NET,
            (Phase::Pick, false, false) => PICK_FIRST_OF_ONE_NET,
        });
    }

    /// Take the `steps` comparisons of one scan.
    ///
    /// # Errors
    /// `CapExceeded` once the request has none left, with the advice of its phase.
    fn spend(&self, steps: usize) -> Result<(), CommandError> {
        let left = u64::try_from(steps).ok().and_then(|steps| self.left.get().checked_sub(steps));
        self.left.set(left.ok_or_else(|| CommandError::CapExceeded(self.refusal.get().into()))?);
        Ok(())
    }
}

/// The limits and scope of one request.
struct Request {
    purpose: Purpose,
    side: Side,
    per_net: usize,
    /// Smallest distance between the centers of two points probed from the same face.
    spacing_nm: i64,
    /// Smallest probe target: the largest circle round the center that stays on open copper.
    land_nm: i64,
    part_nm: i64,
    edge_nm: i64,
}

impl Request {
    /// Read the parameters the command catalog has already validated.
    fn parse(params: &Value) -> Result<Self, CommandError> {
        let purpose = serde_json::from_value(params["purpose"].clone()).map_err(|error| CommandError::InvalidParams(format!("purpose: {error}")))?;
        let side = match params["side"].as_str() {
            Some("top") => Side::Front,
            Some("bottom") => Side::Back,
            _ => return Err(CommandError::InvalidParams("side must be top or bottom".into())),
        };
        let length = |name: &str| params[name].as_i64().unwrap_or(0);
        Ok(Self {
            purpose,
            side,
            per_net: params["per_net"].as_u64().unwrap_or(1).min(MAX_PER_NET) as usize,
            spacing_nm: length("spacing_nm"),
            land_nm: length("land_nm"),
            part_nm: length("part_clearance_nm"),
            edge_nm: length("edge_clearance_nm"),
        })
    }

    /// The faces marked for this purpose.
    fn marked(&self, flags: Flags) -> Option<Sides> {
        match self.purpose {
            Purpose::Assembly => flags.assembly,
            Purpose::Fabrication => flags.fabrication,
        }
    }

    /// `flags` with this request's face added for its purpose; a mark on the other face stays.
    fn add(&self, mut flags: Flags) -> Flags {
        let face = if self.side == Side::Back { Sides::Bottom } else { Sides::Top };
        let slot = match self.purpose {
            Purpose::Assembly => &mut flags.assembly,
            Purpose::Fabrication => &mut flags.fabrication,
        };
        *slot = Some(match *slot {
            Some(other) if other != face => Sides::Both,
            _ => face,
        });
        flags
    }
}

/// Whether a mark covers the board face `side`.
fn covers(sides: Sides, side: Side) -> bool {
    match sides {
        Sides::Top => side == Side::Front,
        Sides::Bottom => side == Side::Back,
        Sides::Both => true,
    }
}

/// Why a pad or via of a net cannot be its next test point. The order is the order of the
/// checks; each object reports the first one it fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    /// Solder mask covers it, or it has no copper on this face.
    Covered,
    /// Several lands carry this pad number, and a mark names the number.
    SharedNumber,
    /// The open land is smaller than the probe needs.
    LandTooSmall,
    /// Its own part is on this face.
    UnderOwnPart,
    /// Another part on this face is too close.
    NearPart,
    /// Too close to the board edge, or outside the board.
    NearEdge,
    /// Too close to another test point on this face.
    NearTestPoint,
}

/// What makes a candidate better than another, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// The only pad of its footprint: a test pad.
    TestPad,
    ThroughHole,
    Via,
    SurfacePad,
}

/// One pad or via that may be marked.
struct Candidate {
    target: Target,
    at: Point,
    rank: Rank,
    land_nm: i64,
}

/// One net's marks, candidates and refused objects.
#[derive(Default)]
struct Net {
    /// Marks that a probe reaches, on either face.
    kept: usize,
    candidates: Vec<Candidate>,
    refused: BTreeMap<Reason, usize>,
}

/// A point this request adds: the net's membership and the candidate's index on that net.
#[derive(Clone, Copy)]
struct Pick {
    net: usize,
    candidate: usize,
}

/// Copper standing on the probed face that a probe must keep clear of.
struct Part {
    footprint: String,
    bounds: [f64; 4],
    contours: Vec<Contour>,
}

/// What a candidate is measured against.
struct Limits<'a> {
    request: &'a Request,
    parts: Vec<Part>,
    outline: Outline,
    /// The comparisons one scan of `outline` takes; none when it answers without a scan.
    outline_work: usize,
}

/// The largest circle round `center` inside every contour, as a diameter in nanometers.
fn open_circle(center: Point, contours: &[&Contour]) -> i64 {
    let margin = contours.iter().map(|contour| contour.boundary_margin_nm(center)).fold(f64::INFINITY, f64::min);
    if margin.is_finite() { (2. * margin).round() as i64 } else { 0 }
}

/// Whether two probe centers are closer than `spacing_nm`.
fn too_close(a: Point, b: Point, spacing_nm: i64) -> bool {
    let (dx, dy) = (i128::from(a.x_nm) - i128::from(b.x_nm), i128::from(a.y_nm) - i128::from(b.y_nm));
    dx * dx + dy * dy < i128::from(spacing_nm) * i128::from(spacing_nm)
}

/// The board as one request sees it: every net's candidates and the points already probed.
struct Survey {
    nets: BTreeMap<usize, Net>,
    /// Centers marked for this purpose on the requested face, on any net.
    occupied: Vec<Point>,
}

impl Survey {
    /// Sort every pad and via on a net in `wanted` into marks, candidates and refusals. Marks on
    /// every net are collected as occupied, and every part stays an obstacle. Each candidate
    /// takes comparisons from `work` as [`Net::offer`] measures it.
    ///
    /// # Errors
    /// `Unavailable` when the net of routed copper cannot be resolved, and `CapExceeded` when
    /// `work` runs out.
    fn capture(view: BoardView<'_>, request: &Request, wanted: &BTreeMap<usize, String>, work: &Work) -> Result<Self, CommandError> {
        let faces = view.setup().map_or([None; 2], aperture_copper_faces);
        let layer = faces[usize::from(request.side == Side::Back)];
        let probed = |side: Side| faces[usize::from(side == Side::Back)];
        let outline = view.outline_edges();
        let outline_work = outline.copper_scan_edges().saturating_mul(EDGE_WORK);
        let limits = Limits { request, parts: request.parts(view), outline, outline_work };
        let mut survey = Self { nets: BTreeMap::new(), occupied: Vec::new() };
        for footprint in view.footprints() {
            let Some(placement) = view.placement(&footprint.id) else { continue };
            let mut lands = BTreeMap::<&str, usize>::new();
            for pad in &footprint.pads {
                *lands.entry(&pad.number).or_default() += 1;
            }
            let mut counted = BTreeSet::new();
            for pad in &footprint.pads {
                let mark = placement.test_points.get(pad.number.as_str()).and_then(|flags| request.marked(*flags));
                if mark.is_some_and(|sides| covers(sides, request.side)) {
                    survey.occupied.push(pad.center);
                }
                let (Some(membership), Some(target)) = (pad.net_membership, Pad::parse(&footprint.id, &pad.number)) else { continue };
                if !wanted.contains_key(&membership) {
                    continue;
                }
                let net = survey.nets.entry(membership).or_default();
                let open = |side: Side| pad.solder_mask_opening(side, probed(side));
                // A kept mark counts only where its copper is exposed. The request's land, spacing
                // and clearance limits are not applied to it.
                if let Some(sides) = mark
                    && [Side::Front, Side::Back].into_iter().any(|side| covers(sides, side) && exposed(pad, side, probed(side)))
                {
                    if counted.insert(pad.number.as_str()) {
                        net.kept += 1;
                    }
                    continue;
                }
                let copper = layer.and_then(|layer| pad.copper_land_on(layer));
                let (Some(opening), Some(copper)) = (open(request.side), copper) else {
                    net.refuse(Reason::Covered);
                    continue;
                };
                if lands.get(pad.number.as_str()).is_some_and(|count| *count > 1) {
                    net.refuse(Reason::SharedNumber);
                    continue;
                }
                let (opening, copper) = (opening.contour(), copper.contour());
                let single = footprint.pads.len() == 1;
                let own = request.purpose == Purpose::Assembly && !single && footprint.bottom == (request.side == Side::Back);
                let rank = match (single, pad.through_hole) {
                    (true, _) => Rank::TestPad,
                    (false, true) => Rank::ThroughHole,
                    (false, false) => Rank::SurfacePad,
                };
                let land_nm = open_circle(pad.center, &[&opening, &copper]);
                let candidate = Candidate { target: Target::Pad(target), at: pad.center, rank, land_nm };
                net.offer(candidate, own, &copper, Some(&footprint.id), &limits, work)?;
            }
        }
        let members = view.copper_query_memberships(&view.project().board_intent_memberships()).map_err(CommandError::Unavailable)?;
        for via in view.vias() {
            let mark = request.marked(via.test_points);
            if mark.is_some_and(|sides| covers(sides, request.side)) {
                survey.occupied.push(via.at);
            }
            // A via on copper that reaches no pad belongs to no net a fixture could test, and a
            // via of a net outside the request has no entry.
            let Some(net) = members.get(&via.id).and_then(|member| survey.nets.get_mut(member)) else { continue };
            let open = |side: Side| {
                view.via_on_face(via, side == Side::Back)
                    && view.via_protection(via).is_some_and(|protection| protection.opens_mask(side == Side::Back))
            };
            if mark.is_some_and(|sides| [Side::Front, Side::Back].into_iter().any(|side| covers(sides, side) && open(side))) {
                net.kept += 1;
                continue;
            }
            if !open(request.side) {
                net.refuse(Reason::Covered);
                continue;
            }
            let candidate = Candidate { target: Target::Via(via.id), at: via.at, rank: Rank::Via, land_nm: via.diameter_nm };
            let copper = Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.);
            net.offer(candidate, false, &copper, None, &limits, work)?;
        }
        for net in survey.nets.values_mut() {
            net.candidates.sort_by_key(|candidate| (candidate.rank, -candidate.land_nm, candidate.at.y_nm, candidate.at.x_nm));
        }
        Ok(survey)
    }

    /// The candidate a pick stands for.
    fn candidate(&self, pick: Pick) -> Option<&Candidate> {
        self.nets.get(&pick.net)?.candidates.get(pick.candidate)
    }

    /// The picks within the spacing of `at`, as positions in `picks`.
    fn neighbours(&self, picks: &[Pick], at: Point, spacing_nm: i64) -> Vec<usize> {
        let close = |pick: &Pick| self.candidate(*pick).is_some_and(|other| too_close(other.at, at, spacing_nm));
        picks.iter().enumerate().filter(|(_, pick)| close(pick)).map(|(index, _)| index).collect()
    }

    /// Pick points until every net in `wanted` has `per_net`, as far as the spacing allows. Every
    /// net gets its first point before any gets a second, and nets with few candidates go first.
    /// A net blocked only by one pick moves that pick to another candidate of its own net. The
    /// place it leaves can serve a net that went without, so those are tried again after a move.
    ///
    /// # Errors
    /// `CapExceeded` when `work` runs out before the last point is found.
    fn pick(&self, wanted: &[usize], request: &Request, work: &Work) -> Result<Vec<Pick>, CommandError> {
        let mut order: Vec<(usize, &Net)> = wanted.iter().filter_map(|id| Some((*id, self.nets.get(id)?))).collect();
        order.sort_by_key(|(id, net)| (net.candidates.len(), *id));
        let mut picks: Vec<Pick> = Vec::new();
        let mut moved = false;
        let mut reached: BTreeMap<usize, usize> = order.iter().map(|(id, net)| (*id, net.kept)).collect();
        for round in 0..request.per_net {
            // The first round looks for the first point of each net: every `per_net` needs it.
            work.advise(Phase::Pick, wanted.len(), if round == 0 { 1 } else { request.per_net });
            for (id, _) in &order {
                // The count stays below the round once a net runs out, so it is not searched again.
                let Some(count) = reached.get_mut(id).filter(|count| **count == round) else { continue };
                if let Some(displaced) = self.serve(&mut picks, *id, request.spacing_nm, work)? {
                    *count += 1;
                    moved |= displaced;
                }
            }
        }
        // The rounds after the first took work that a lower `per_net` leaves for the passes below.
        work.advise(Phase::Pick, wanted.len(), request.per_net);
        // Only a move opens a place. Each further pass needs a point from the one before, so this ends.
        while std::mem::take(&mut moved) {
            for (id, _) in &order {
                let Some(count) = reached.get_mut(id).filter(|count| **count < request.per_net) else { continue };
                if self.serve(&mut picks, *id, request.spacing_nm, work)?.is_some() {
                    *count += 1;
                    // The net may lack more points, so it gets another pass.
                    moved = true;
                }
            }
        }
        Ok(picks)
    }

    /// Add a point for `net`, moving one pick out of its way when no candidate is free. Returns
    /// whether a pick moved, or `None` when the net cannot get a point.
    ///
    /// # Errors
    /// `CapExceeded` when `work` runs out.
    fn serve(&self, picks: &mut Vec<Pick>, net: usize, spacing_nm: i64, work: &Work) -> Result<Option<bool>, CommandError> {
        if let Some(candidate) = self.free(picks, net, spacing_nm, work)? {
            picks.push(Pick { net, candidate });
            return Ok(Some(false));
        }
        let Some((blocker, moved, candidate)) = self.make_room(picks, net, spacing_nm, work)? else { return Ok(None) };
        let Some(blocking) = picks.get_mut(blocker) else { return Ok(None) };
        blocking.candidate = moved;
        picks.push(Pick { net, candidate });
        Ok(Some(true))
    }

    /// The comparisons one candidate takes: every mark and every pick, and one for itself.
    fn scan(&self, picks: &[Pick]) -> usize {
        self.occupied.len() + picks.len() + 1
    }

    /// The best candidate of `net` that keeps the spacing to every mark and pick.
    ///
    /// # Errors
    /// `CapExceeded` when `work` runs out.
    fn free(&self, picks: &[Pick], net: usize, spacing_nm: i64, work: &Work) -> Result<Option<usize>, CommandError> {
        let Some(found) = self.nets.get(&net) else { return Ok(None) };
        // One pass finds the net's own picks, so a candidate that is taken costs no scan.
        work.spend(picks.len() + 1)?;
        let taken: BTreeSet<usize> = picks.iter().filter(|pick| pick.net == net).map(|pick| pick.candidate).collect();
        for (index, candidate) in found.candidates.iter().enumerate() {
            if taken.contains(&index) {
                continue;
            }
            work.spend(self.scan(picks))?;
            if self.clear_of_marks(Pick { net, candidate: index }, spacing_nm) && self.neighbours(picks, candidate.at, spacing_nm).is_empty() {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    /// Whether a candidate keeps the spacing to the points marked before this request.
    fn clear_of_marks(&self, pick: Pick, spacing_nm: i64) -> bool {
        self.candidate(pick).is_some_and(|candidate| !self.occupied.iter().any(|at| too_close(*at, candidate.at, spacing_nm)))
    }

    /// Find a candidate of `net` blocked by one pick that can move out of the way: the pick's
    /// position in `picks`, its new candidate, and the candidate of `net` this frees.
    ///
    /// # Errors
    /// `CapExceeded` when `work` runs out.
    fn make_room(&self, picks: &[Pick], net: usize, spacing_nm: i64, work: &Work) -> Result<Option<(usize, usize, usize)>, CommandError> {
        let Some(found) = self.nets.get(&net) else { return Ok(None) };
        for (index, candidate) in found.candidates.iter().enumerate() {
            work.spend(self.scan(picks))?;
            let wanted = Pick { net, candidate: index };
            let &[blocker] = self.neighbours(picks, candidate.at, spacing_nm).as_slice() else { continue };
            let Some(blocking) = picks.get(blocker).copied() else { continue };
            if blocking.net == net || !self.clear_of_marks(wanted, spacing_nm) {
                continue;
            }
            let mut others = picks.to_vec();
            let Some(place) = others.get_mut(blocker) else { continue };
            *place = wanted;
            if let Some(moved) = self.free(&others, blocking.net, spacing_nm, work)? {
                return Ok(Some((blocker, moved, index)));
            }
        }
        Ok(None)
    }
}

impl Net {
    /// Count an object that cannot be a test point.
    fn refuse(&mut self, reason: Reason) {
        *self.refused.entry(reason).or_default() += 1;
    }

    /// Add a candidate, or count why it fails the request's limits. `own` is set for a pad whose
    /// part covers the probed face; `footprint` is the part its pad belongs to. The candidate
    /// takes one comparison from `work`, one per part only when it is measured against them, and
    /// the work of the outline scan only when no part refuses it first.
    ///
    /// # Errors
    /// `CapExceeded` when `work` runs out.
    fn offer(
        &mut self,
        candidate: Candidate,
        own: bool,
        copper: &Contour,
        footprint: Option<&str>,
        limits: &Limits<'_>,
        work: &Work,
    ) -> Result<(), CommandError> {
        work.spend(1)?;
        let reason = if candidate.land_nm < limits.request.land_nm {
            Reason::LandTooSmall
        } else if own {
            Reason::UnderOwnPart
        } else {
            // The scan may stop at the first part in the way, so this charge is an upper bound.
            work.spend(limits.parts.len())?;
            if limits.parts.iter().any(|part| Some(part.footprint.as_str()) != footprint && part.blocks(copper, limits.request.part_nm)) {
                Reason::NearPart
            } else {
                // Every edge of a closed outline is measured, so the scan is paid for before it runs.
                work.spend(limits.outline_work)?;
                if limits.outline.allows_copper(copper, limits.request.edge_nm) {
                    self.candidates.push(candidate);
                    return Ok(());
                }
                Reason::NearEdge
            }
        };
        self.refuse(reason);
        Ok(())
    }
}

impl Part {
    /// Whether `copper` lies under this part or closer to it than `clearance_nm`.
    fn blocks(&self, copper: &Contour, clearance_nm: i64) -> bool {
        let reach = clearance_nm as f64;
        let [left, top, right, bottom] = copper.bounds();
        let [x, y, x2, y2] = self.bounds;
        left - reach <= x2
            && x <= right + reach
            && top - reach <= y2
            && y <= bottom + reach
            && self.contours.iter().any(|contour| {
                // Containment measures as zero, so contact counts as under the part.
                let gap = contour.gap(copper);
                gap <= 0. || gap < reach
            })
    }
}

impl Request {
    /// The parts on the probed face of an assembled board: their courtyards, or the bounds of
    /// their pads without one. A bare board has none.
    fn parts(&self, view: BoardView<'_>) -> Vec<Part> {
        if self.purpose == Purpose::Fabrication {
            return Vec::new();
        }
        view.footprints()
            .filter(|footprint| footprint.bottom == (self.side == Side::Back))
            .filter_map(|footprint| {
                let mut contours = courtyard_contours(&footprint);
                if contours.is_empty() {
                    let [x, y, x2, y2] = copper_bounds(&footprint)?;
                    let corners = [(x, y), (x2, y), (x2, y2), (x, y2)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
                    contours.push(Contour::quadrilateral(corners));
                }
                let bounds = contours.iter().map(Contour::bounds).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
                Some(Part { footprint: footprint.id, bounds, contours })
            })
            .collect()
    }
}

/// Largest report in bytes. A live reply holds 16 MiB, and the report must fit with room to spare.
const MAX_REPORT_BYTES: usize = 8 * 1024 * 1024;

/// Refuse a report longer than `limit` bytes, so that no marks are made that the client never
/// hears about.
///
/// # Errors
/// `CapExceeded`, with the advice to name fewer nets.
fn check_size(report: &Value, limit: usize) -> Result<(), CommandError> {
    if report.to_string().len() > limit {
        return Err(CommandError::CapExceeded(REPORT_TOO_LONG.into()));
    }
    Ok(())
}

/// The address a client uses for a chosen pad or via.
fn address(target: Target) -> Address {
    match target {
        Target::Pad(pad) => Address::Pad { footprint: format!("footprint-{}", pad.footprint), pad: pad.number.as_str().into() },
        Target::Via(via) => Address::Via { via },
    }
}

/// The nets a request covers, with their names: those named in `nets`, or every net with two or
/// more pads. A net with a single pad connects nothing, so it is only covered by name. A caller
/// that offers a narrower request compares two of these.
///
/// # Errors
/// `InvalidParams` naming the first requested name that no placed pad carries.
pub fn covered(view: BoardView<'_>, params: &Value) -> Result<BTreeMap<usize, String>, CommandError> {
    let mut pads = BTreeMap::<usize, (String, usize)>::new();
    for pad in view.footprints().flat_map(|footprint| footprint.pads) {
        if let (Some(member), Some(name)) = (pad.net_membership, pad.net) {
            pads.entry(member).or_insert((name, 0)).1 += 1;
        }
    }
    let Some(names) = params["nets"].as_array() else {
        return Ok(pads.into_iter().filter(|(_, (_, count))| *count > 1).map(|(member, (name, _))| (member, name)).collect());
    };
    let names: BTreeSet<&str> = names.iter().filter_map(Value::as_str).collect();
    let known: BTreeSet<&str> = pads.values().map(|(name, _)| name.as_str()).collect();
    if let Some(unknown) = names.difference(&known).next() {
        return Err(CommandError::InvalidParams(format!("no placed pad is on a net named {unknown}")));
    }
    Ok(pads.into_iter().filter(|(_, (name, _))| names.contains(name.as_str())).map(|(member, (name, _))| (member, name)).collect())
}

impl Session {
    /// Mark test points for the requested nets on one face, in one undo step, and report them.
    ///
    /// Marks the request needs are added to the ones that exist; none is removed. The report
    /// lists the added points and each net that stays below `per_net`, with the number of its
    /// pads and vias refused for each reason. `dry_run` reports the same without an edit, and a
    /// request that adds nothing leaves the revision and history unchanged.
    ///
    /// # Errors
    /// A stale revision, an unknown board or net name, a board without a layer setup, copper whose
    /// net cannot be resolved, a choice that needs more than [`MAX_WORK`] comparisons, and a report
    /// over [`MAX_REPORT_BYTES`] are refused before anything changes.
    pub(crate) fn choose_test_points(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.choose_test_points_within(params, MAX_WORK)
    }

    /// [`Self::choose_test_points`] with at most `max_work` comparisons.
    ///
    /// # Errors
    /// The same refusals; `CapExceeded` when the survey or the choice needs more comparisons.
    fn choose_test_points_within(&mut self, params: &Value, max_work: u64) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        if view.setup().is_none() {
            return Err(CommandError::Unavailable("Set up the board's layers before choosing test points.".into()));
        }
        let request = Request::parse(params)?;
        let names = covered(view, params)?;
        let work = Work::new(max_work, Phase::Survey, names.len(), request.per_net);
        let survey = Survey::capture(view, &request, &names, &work)?;
        let wanted: Vec<usize> = names.keys().copied().collect();
        // The pick goes on with what the survey left, under its own advice.
        let work = Work::new(work.left.get(), Phase::Pick, names.len(), request.per_net);
        let picks = survey.pick(&wanted, &request, &work)?;
        let report = report(&survey, &picks, &names, &request);
        check_size(&report, MAX_REPORT_BYTES)?;

        let dry_run = params["dry_run"].as_bool() == Some(true);
        if !dry_run && !picks.is_empty() {
            let mut next = project.clone();
            let board = Arc::make_mut(&mut next.board);
            for candidate in picks.iter().filter_map(|pick| survey.candidate(*pick)) {
                let location = Location::resolve(board, candidate.target)
                    .ok_or_else(|| CommandError::Unavailable("a chosen pad or via is no longer on the board".into()))?;
                let flags = request.add(location.flags(board));
                location.set(board, flags);
            }
            self.change(next)?;
        }
        let mut reply = json!({"revision":self.revision(),"test_points":report});
        if dry_run {
            reply["dry_run"] = Value::Bool(true);
        }
        Ok(reply)
    }
}

/// Describe the added points in net-name order, the kept and added points of each net that has
/// any, and the nets left short with the reasons.
fn report(survey: &Survey, picks: &[Pick], names: &BTreeMap<usize, String>, request: &Request) -> Value {
    let mut nets: Vec<(&String, usize)> = names.iter().map(|(member, name)| (name, *member)).collect();
    nets.sort();
    let (mut added, mut marked, mut short, mut kept) = (Vec::new(), Vec::new(), Vec::new(), 0);
    for (name, member) in nets {
        let Some(net) = survey.nets.get(&member) else { continue };
        let chosen: Vec<&Candidate> = picks.iter().filter(|pick| pick.net == member).filter_map(|pick| survey.candidate(*pick)).collect();
        kept += net.kept;
        let has = net.kept + chosen.len();
        if has > 0 {
            marked.push(json!({"net":name,"kept":net.kept,"added":chosen.len()}));
        }
        if has < request.per_net {
            let mut refused = net.refused.clone();
            let crowded = net.candidates.len() - chosen.len();
            if crowded > 0 {
                refused.insert(Reason::NearTestPoint, crowded);
            }
            let refused: Vec<Value> = refused.into_iter().map(|(reason, count)| json!({"reason":reason,"count":count})).collect();
            short.push(json!({"net":name,"has":has,"refused":refused}));
        }
        added.extend(
            chosen.into_iter().map(|candidate| json!({"net":name,"target":address(candidate.target),"at":candidate.at,"land_nm":candidate.land_nm})),
        );
    }
    json!({"nets":names.len(),"per_net":request.per_net,"kept":kept,"added":added,"marked":marked,"short":short})
}

#[cfg(test)]
mod tests;
