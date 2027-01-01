//! Resumable read-only checker work shared by native workers and browser frame budgets.
use super::*;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::unwrap_used, reason = "opt-in diagnostic fails on invalid fixture setup; preserve the matched measurement source")]
#[path = "release_board_checks.rs"]
mod release_board_checks;
use crate::board::{
    arc::geometry::ArcGeometry,
    pair_index::{PairStep, PairWalk},
    track::{Copper, CopperItems, IslandBuilder, lands_from_footprints},
    view::BoardTarget,
};

pub use super::super::work::{Progress as CheckProgress, Source as CheckSource};

/// Source and violation summary of a finished DRC, including the rule inputs it used.
/// Only [`CheckJob`] constructs one, so downstream output runs cannot mistake a pending
/// or canceled job for a completed pass.
#[derive(Clone, Debug)]
pub struct CompletedCheck {
    source: CheckSource,
    violation_count: usize,
}

impl CompletedCheck {
    /// Source authority of the completed check; compare against a session or captured run.
    pub fn source(&self) -> &CheckSource {
        &self.source
    }

    /// Total DRC violations produced by this finished check.
    pub fn violation_count(&self) -> usize {
        self.violation_count
    }

    /// Whether the live session still matches the board, opening, revision and fill
    /// authority that produced this check.
    pub fn is_current(&self, session: &Session) -> bool {
        self.source.is_current(session)
    }
}

/// Check groups available in the board editor's live monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LiveChecks {
    pub clearance: bool,
    pub outline: bool,
    pub courtyards: bool,
    pub silkscreen: bool,
    pub holes: bool,
}

impl LiveChecks {
    pub const ALL: Self = Self { clearance: true, outline: true, courtyards: true, silkscreen: true, holes: true };

    /// Parse a `live_checks` selection object, defaulting omitted check groups to `false`.
    /// Rejects non-object values, unknown fields, invalid field types, and empty selections
    /// where no check group is enabled.
    pub(crate) fn parse(value: &Value) -> Result<Self, &'static str> {
        const INVALID: &str = "must be an object with at least one known live check enabled";
        let checks: Self = serde_json::from_value(value.clone()).map_err(|_| INVALID)?;
        (value.is_object() && checks.any()).then_some(checks).ok_or(INVALID)
    }

    /// An empty selection should never produce a clean report.
    pub fn any(self) -> bool {
        self.clearance || self.outline || self.courtyards || self.silkscreen || self.holes
    }
}

/// One captured read-only DRC. Dropping it cancels unfinished work without publishing a
/// partial report. Pair-heavy phases yield after a caller-supplied work budget.
pub struct CheckJob {
    source: CheckSource,
    live: Option<LiveChecks>,
    phase: u8,
    lands: Vec<Land>,
    builder: Option<IslandBuilder>,
    arcs: Vec<ArcGeometry>,
    copper: Copper,
    members: Vec<Vec<usize>>,
    geometry: Option<BoardGeometry>,
    outline: Option<Outline>,
    keepouts: Option<Result<CopperKeepouts, String>>,
    class_rules: Option<super::super::class_rules::Context>,
    clearance_walk: Option<PairWalk>,
    cursor: (usize, usize),
    work: usize,
    /// The accepted terminal index, built on the first projection batch and kept for the rest.
    projection: crate::board::view::ProjectionIndex,
    found: Findings,
    courtyards: Vec<super::courtyard::Courtyard>,
    silk: Option<silkscreen::Capture>,
    silk_check: Option<silkscreen::Check>,
    mask_openings: Option<silkscreen::Openings>,
    mask_bridge_check: Option<mask_bridge::Check>,
    completed_violations: Option<usize>,
    /// Footprint drills captured with the footprint batches, when hole spacing is checked.
    holes: Vec<super::holes::Hole>,
    hole_check: Option<super::holes::HoleCheck>,
    parallel_check: Option<super::parallel::ParallelCheck>,
    /// The solder mask sliver pass over the silkscreen check's openings.
    mask_check: Option<super::mask::SliverCheck>,
    report: Option<Report>,
    zone_worker: Option<super::super::fill::FillJob>,
    zone_problems: Option<Vec<super::super::fill::Problem>>,
    zone_fill: Option<std::sync::Arc<super::super::fill::Fill>>,
    /// The matching group measurement of the last phase, kept between its steps.
    matching_check: Option<crate::board::matching_groups::findings::GroupCheck>,
}

impl Session {
    /// Validate board/rules and capture an immutable checker job without geometry work,
    /// project serialization, authored changes or an undo entry.
    pub fn design_check_job(&self, params: &Value) -> Result<CheckJob, CommandError> {
        self.validate_project_command(CHECK_DESIGN, params)?;
        let (view, effective, page, filter) = self.design_check_inputs(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let fill = self.capture_checker_fill(view, &snapshot);
        let mut job = self.design_check_from_capture(view.target, effective, page, snapshot, fill);
        job.found.filter = filter;
        if let Some(selection) = params.get("live_checks") {
            job.live = Some(LiveChecks::parse(selection).map_err(|error| CommandError::InvalidParams(error.into()))?);
            // Live checks use authored copper only. Never dispatch an isolated zone worker.
            job.zone_worker = None;
            job.zone_fill = None;
        }
        Ok(job)
    }

    /// Run only selected live phases, with the same board, rule, filter and page validation as a full check.
    pub fn live_design_check_job(&self, params: &Value, checks: LiveChecks) -> Result<CheckJob, CommandError> {
        let mut params = params.clone();
        if !params.is_object() && !params.is_null() {
            return Err(CommandError::InvalidParams("expected an object".into()));
        }
        params["live_checks"] = json!(checks);
        self.design_check_job(&params)
    }

    /// Build the report job using the exact suppression decision or slot from capture. `page`
    /// selects which findings the report lists; counts always cover every finding.
    fn design_check_from_capture(
        &self,
        target: BoardTarget,
        effective: super::super::rules::Effective,
        page: Page,
        snapshot: std::sync::Arc<crate::Project>,
        fill: super::super::fill::CheckerFill,
    ) -> CheckJob {
        let found = match snapshot.board_view(target) {
            Some(view) => Findings::with_waivers(page, view),
            None => Findings::new(page),
        };
        CheckJob::start(
            CheckSource {
                fill_authority: fill.authority,
                fill_slot_stamp: fill.stamp,
                snapshot,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target,
                effective,
            },
            found,
            fill.worker,
            fill.ready,
        )
    }
}

impl CheckJob {
    fn start(
        source: CheckSource,
        found: Findings,
        zone_worker: Option<super::super::fill::FillJob>,
        zone_fill: Option<std::sync::Arc<super::super::fill::Fill>>,
    ) -> Self {
        Self {
            source,
            live: None,
            phase: 0,
            lands: Vec::new(),
            builder: None,
            arcs: Vec::new(),
            copper: Copper::default(),
            members: Vec::new(),
            geometry: None,
            outline: None,
            keepouts: None,
            class_rules: None,
            clearance_walk: None,
            cursor: (0, 1),
            work: 0,
            projection: Default::default(),
            found,
            courtyards: Vec::new(),
            silk: None,
            silk_check: None,
            mask_openings: None,
            mask_bridge_check: None,
            completed_violations: None,
            holes: Vec::new(),
            hole_check: None,
            parallel_check: None,
            mask_check: None,
            report: None,
            zone_worker,
            zone_problems: None,
            zone_fill,
            matching_check: None,
        }
    }
}

impl CheckJob {
    /// Build an incremental DRC job for a private immutable snapshot whose zone fill and
    /// diagnostics were already computed (never touching a live session or fill cache).
    pub(in crate::board) fn for_snapshot_with_fill(
        snapshot: std::sync::Arc<crate::Project>,
        target: BoardTarget,
        effective: super::super::rules::Effective,
        fill: Option<std::sync::Arc<super::super::fill::Fill>>,
        zone_problems: Vec<super::super::fill::Problem>,
    ) -> Self {
        let found = match snapshot.board_view(target) {
            Some(view) => Findings::with_waivers(Page::default(), view),
            None => Findings::new(Page::default()),
        };
        Self {
            source: CheckSource {
                fill_authority: snapshot.fill_authority(),
                fill_slot_stamp: None,
                snapshot,
                session: std::sync::Arc::new(()),
                opening: 0,
                revision: 0,
                target,
                effective,
            },
            live: None,
            phase: 0,
            lands: Vec::new(),
            builder: None,
            arcs: Vec::new(),
            copper: Copper::default(),
            members: Vec::new(),
            geometry: None,
            outline: None,
            keepouts: None,
            class_rules: None,
            clearance_walk: None,
            cursor: (0, 1),
            work: 0,
            projection: Default::default(),
            found,
            courtyards: Vec::new(),
            silk: None,
            silk_check: None,
            mask_openings: None,
            mask_bridge_check: None,
            completed_violations: None,
            holes: Vec::new(),
            hole_check: None,
            parallel_check: None,
            mask_check: None,
            report: None,
            zone_worker: None,
            zone_problems: Some(zone_problems),
            zone_fill: fill,
            matching_check: None,
        }
    }

    /// Capture analytic zone checking for an isolated browser worker. Remaining checker
    /// phases continue incrementally after this result, without any foreground kernel call.
    pub fn browser_zone_request(&mut self) -> Option<Result<String, String>> {
        if self.zone_problems.is_some() {
            return None;
        }
        self.zone_worker.as_mut().map(|job| job.worker_request_with_diagnostics(Some(self.source.effective.values)))
    }

    /// Retain validated same-source material and diagnostics before resuming checking. A
    /// calculation refusal becomes an unavailable-zone finding; malformed or stale input fails.
    pub fn accept_browser_zones(&mut self, response: &str) -> Result<(), String> {
        let mut job = self.zone_worker.take().ok_or("No isolated checker zone work was requested.")?;
        let accepted = job.accept_worker_diagnostics(response);
        match accepted {
            Ok((fill, problems)) => {
                self.zone_fill = fill;
                self.zone_problems = Some(problems);
                Ok(())
            }
            Err(error) => {
                self.zone_worker = Some(job);
                Err(error)
            }
        }
    }

    /// Captured source authority; a host must additionally validate its view/request generation.
    pub fn source(&self) -> &CheckSource {
        &self.source
    }
    /// Keep the source and violation summary of a finished check, before or after consuming
    /// its report, without keeping the job or its scratch geometry. Returns `None` until
    /// every checker phase has finished. A filtered report never certifies the whole board
    /// for a fabrication run, even when the filtered total is zero.
    pub fn completed_source(&self) -> Option<CompletedCheck> {
        (self.phase == 15 && self.live.is_none())
            .then_some(self.completed_violations)
            .flatten()
            .map(|violation_count| CompletedCheck { source: self.source.clone(), violation_count })
    }
    /// Stage-local progress, available without waiting on worker completion.
    pub fn progress(&self) -> CheckProgress {
        let stage = [
            "Preparing board",
            "Copper contacts",
            "Pad contacts",
            "Resolving nets",
            "Dimensions and shorts",
            "Copper clearance",
            "Unrouted connections",
            "Board outline",
            "Courtyards",
            "Silkscreen",
            "Solder-mask bridges",
            "Solder mask",
            "Hole spacing",
            "Parallel runs",
            "Finishing report",
            "Complete",
        ];
        let count = self.geometry.as_ref().map_or_else(
            || {
                self.lands.len()
                    + self.source.snapshot.board.tracks.len()
                    + self.source.snapshot.board.vias.len()
                    + self.source.snapshot.board.arcs.len()
            },
            |g| g.items.len(),
        );
        let total = match self.phase {
            0 => self.source.snapshot.board.footprints.len(),
            1 => count.saturating_mul(count.saturating_sub(1)) / 2,
            2 => self.lands.len().saturating_mul(self.lands.len().saturating_sub(1)) / 2,
            5 => count.saturating_mul(count.saturating_sub(1)) / 2,
            7 => count,
            8 => self.courtyards.len().saturating_mul(self.courtyards.len().saturating_sub(1)) / 2,
            10 => self.mask_bridge_check.as_ref().map_or(1, mask_bridge::Check::len),
            11 => self.mask_check.as_ref().map_or(1, super::mask::SliverCheck::len),
            12 => self.hole_check.as_ref().map_or(1, super::holes::HoleCheck::len),
            13 => self.parallel_check.as_ref().map_or(1, super::parallel::ParallelCheck::len),
            14 => self.matching_check.as_ref().map_or(1, crate::board::matching_groups::findings::GroupCheck::len),
            _ => 1,
        };
        let completed = match self.phase {
            10 => self.mask_bridge_check.as_ref().map_or(0, mask_bridge::Check::done),
            11 => self.mask_check.as_ref().map_or(0, super::mask::SliverCheck::done),
            12 => self.hole_check.as_ref().map_or(0, super::holes::HoleCheck::done),
            13 => self.parallel_check.as_ref().map_or(0, super::parallel::ParallelCheck::done),
            14 => self.matching_check.as_ref().map_or(0, crate::board::matching_groups::findings::GroupCheck::done),
            _ => self.work,
        };
        CheckProgress { stage: stage[self.phase as usize], completed: completed.min(total), total }
    }
    /// The checker phase the next step runs, so a test can act between two phases.
    #[cfg(test)]
    pub(crate) fn phase(&self) -> u8 {
        self.phase
    }

    /// Advance at most `budget` pair/outline units, yielding at every stage boundary.
    /// Footprint projection uses ranges of at most 32 placements; remaining preparation/
    /// finalization stages yield at phase boundaries and retain supported model/report bounds.
    /// Zone diagnostics consume material from this check's captured slot, or the isolated
    /// worker on web. Matching group copper is prepared in its own step, and then each step
    /// measures a bounded batch of members. A zero budget does no work; take only a complete
    /// report, once.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.phase == 15 {
            return true;
        }
        if budget == 0 {
            return false;
        }
        let Some(view) = self.source.snapshot.board_view(self.source.target) else {
            return false;
        };
        let rules = self.source.effective.values;
        let full = self.live.is_none();
        let checks = self.live.unwrap_or(LiveChecks::ALL);
        let copper = checks.clearance || checks.outline;
        // Exact-net filters resolve finding addresses against the copper membership.
        let indexed = self.found.filter.as_ref().is_some_and(|filter| !filter.nets.is_empty());
        let geometry = copper || checks.holes || indexed;
        match self.phase {
            0 => {
                let footprints: Vec<_> = view.footprints_batch(&mut self.projection, self.work, budget.min(32)).collect();
                if checks.courtyards {
                    self.courtyards.extend(footprints.iter().filter_map(super::courtyard::Courtyard::capture));
                }
                if checks.silkscreen {
                    let silk = self.silk.get_or_insert_with(|| silkscreen::Capture::new(view));
                    for footprint in &footprints {
                        silk.footprint(view, footprint);
                    }
                }
                if checks.holes {
                    self.holes.extend(footprints.iter().flat_map(super::holes::footprint_holes));
                }
                if geometry {
                    self.lands.extend(lands_from_footprints(footprints.into_iter()));
                }
                self.work = self.work.saturating_add(budget.min(32));
                if self.work < self.source.snapshot.board.footprints.len() {
                    return false;
                }
                if !geometry {
                    self.phase = 8;
                    self.work = 0;
                    return false;
                }
                let arcs = self
                    .lands
                    .iter()
                    .try_for_each(Land::validate_material)
                    .and_then(|()| view.arc_tracks().iter().map(ArcGeometry::from_track).collect::<Result<Vec<_>, _>>());
                match arcs {
                    Ok(arcs) => self.arcs = arcs,
                    Err(message) => {
                        let report = view.unsupported_geometry(&self.source.effective, self.found.page.clone(), self.found.filter.take(), message);
                        self.completed_violations = (!report.review.filter.active()).then_some(report.total);
                        self.report = Some(report);
                        self.phase = 15;
                        return true;
                    }
                }
                let items = CopperItems { lands: &self.lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
                self.builder = Some(if self.arcs.is_empty() {
                    IslandBuilder::new(items.lands, items.tracks, items.vias)
                } else {
                    IslandBuilder::with_arc_geometries(items, &self.arcs)
                });
            }
            1 => {
                if !self.builder.as_mut().is_some_and(|b| b.step(budget)) {
                    self.work = self.work.saturating_add(budget);
                    return false;
                }
                if let Some(builder) = self.builder.take() {
                    let items = CopperItems { lands: &self.lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
                    (self.copper, self.members) = builder.finish_with_arcs(items);
                    let builder = if self.arcs.is_empty() {
                        IslandBuilder::pad_contacts(items.lands, items.tracks, items.vias, &self.members)
                    } else {
                        IslandBuilder::with_arc_geometries(items, &self.arcs).resume_pad_contacts(&self.members)
                    };
                    let ties = crate::board::pad_groups::DirectPadTies::capture(view);
                    self.builder = Some(builder.with_direct_pad_ties(items.lands, &ties));
                }
            }
            2 => {
                if !self.builder.as_mut().is_some_and(|b| b.step_pads(self.lands.len(), budget)) {
                    self.work = self.work.saturating_add(budget);
                    return false;
                }
                if let Some(builder) = self.builder.take() {
                    let items = CopperItems { lands: &self.lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
                    let (_, merged) = builder.finish_with_arcs(items);
                    self.geometry = Some(BoardGeometry::project_contacts(
                        view,
                        std::mem::take(&mut self.lands),
                        self.copper.clone(),
                        std::mem::take(&mut self.members),
                        merged,
                        std::mem::take(&mut self.arcs),
                    ));
                }
            }
            3 => {
                if let Some(g) = &self.geometry {
                    if !self.found.prepare(view, g, budget) {
                        return false;
                    }
                    if copper {
                        self.class_rules = capture_class_rules(view, g, &self.source.effective, self.live, &mut self.found);
                    }
                    if checks.clearance {
                        self.clearance_walk = Some(g.clearance_walk(rules.clearance_nm, self.class_rules.as_ref()));
                    }
                }
            }
            4 if full => {
                view.check_dimensions(rules, self.class_rules.as_ref(), &mut self.found);
                if let Some(g) = &self.geometry {
                    view.check_plated_rings(&g.lands, rules, self.class_rules.as_ref(), &mut self.found);
                    let problems = if let Some(problems) = self.zone_problems.take() {
                        // An isolated browser worker has supplied both diagnostics and material.
                        problems
                    } else if let Some(mut job) = self.zone_worker.take() {
                        // Native work can compute into its captured slot, never reclaim the live
                        // slot from a newer snapshot. Diagnostics share that exact material.
                        job.step(budget);
                        match job.take_result() {
                            Ok(Some(fill)) => {
                                let problems = super::super::fill::diagnostics_for_fill(view, g, rules, &fill);
                                self.zone_fill = Some(fill);
                                problems
                            }
                            Ok(None) => super::super::fill::unavailable(view, "Copper fill changed during design check.".into()),
                            Err(message) => super::super::fill::unavailable(view, message),
                        }
                    } else {
                        // No job was captured for empty or explicitly unfilled boards.
                        super::super::fill::unavailable(view, "Copper pours are removed. Use Pour copper to fill zones.".into())
                    };
                    if self.found.resolving() {
                        self.zone_problems = Some(problems.clone());
                    }
                    BoardView::add_zone_problems(problems, &mut self.found);
                    let members = self.zone_fill.as_ref().map_or(&g.members, |fill| &fill.members);
                    view.check_shorts(&g.lands, members, &g.items, &mut self.found);
                }
            }
            5 => {
                if let (Some(g), Some(walk)) = (&self.geometry, &mut self.clearance_walk) {
                    let mut done = false;
                    for _ in 0..budget {
                        let (i, j) = match walk.step() {
                            PairStep::Pending => continue,
                            PairStep::Pair(i, j) => (i, j),
                            PairStep::Done => {
                                done = true;
                                break;
                            }
                        };
                        self.work += 1;
                        if let Some(d) = g.clearance_decision(i, j, rules.clearance_nm, self.class_rules.as_ref())
                            && let Some(finding) = clearance_finding(g, d)
                        {
                            self.found.push(finding);
                        }
                    }
                    if !done {
                        return false;
                    }
                }
                self.clearance_walk = None;
            }
            6 if full => {
                let copper = self.zone_fill.as_ref().map_or(&self.copper, |fill| &fill.copper);
                super::push_unrouted(view, view.ratsnest_with_copper(copper), &mut self.found);
            }
            7 if checks.outline => {
                if let Some(g) = &self.geometry {
                    let end = self.work.saturating_add(budget).min(g.items.len());
                    let outline = self.outline.get_or_insert_with(|| view.outline_edges());
                    BoardView::check_outline(outline, g, self.work..end, rules, self.class_rules.as_ref(), &mut self.found);
                    if full {
                        match self.keepouts.get_or_insert_with(|| CopperKeepouts::new(view)) {
                            Ok(keepouts) => BoardView::check_copper_keepouts(keepouts, g, self.work..end, &mut self.found),
                            Err(message) if self.work == 0 => BoardView::rule_area_error(message.clone(), &mut self.found),
                            Err(_) => {}
                        }
                    }
                    self.work = end;
                    if end < g.items.len() {
                        return false;
                    }
                    self.outline = None;
                }
                self.cursor = (0, 1);
            }
            8 => {
                for _ in 0..budget {
                    let (i, j) = self.cursor;
                    if i >= self.courtyards.len() {
                        break;
                    }
                    if j == i + 1
                        && let Some(Ok(keepouts)) = &self.keepouts
                    {
                        self.courtyards[i].check_rule_areas(view, keepouts, &mut self.found);
                    }
                    if j >= self.courtyards.len() {
                        self.cursor = (i + 1, i + 2);
                        continue;
                    }
                    self.cursor.1 += 1;
                    self.work += 1;
                    if let Some(violation) = self.courtyards[i].overlap(&self.courtyards[j]) {
                        self.found.push(violation);
                    }
                }
                if self.cursor.0 < self.courtyards.len() {
                    return false;
                }
            }
            9 => {
                if let Some(silk) = self.silk.take() {
                    self.silk_check = Some(silk.finish(view, view.silkscreen().pad_clearance_nm, &mut self.found));
                    return false;
                }
                if let Some(silk) = &mut self.silk_check
                    && !silk.step(budget, &mut self.found)
                {
                    return false;
                }
                if let Some(silk) = self.silk_check.take() {
                    self.mask_openings = Some(silk.into_openings());
                }
            }
            10 if full => {
                if let Some(g) = &self.geometry {
                    let fill = self.zone_fill.as_deref();
                    if let Some(openings) = self.mask_openings.take() {
                        self.mask_bridge_check = Some(mask_bridge::Check::new(view, openings, g, fill, &mut self.found));
                        return false;
                    }
                    if let Some(check) = &mut self.mask_bridge_check
                        && !check.step(view, g, fill, budget, &mut self.found)
                    {
                        return false;
                    }
                }
                if let Some(check) = self.mask_bridge_check.take() {
                    self.mask_check = Some(super::mask::SliverCheck::new(check.into_openings(), &self.source.effective.solder_mask));
                } else if let Some(openings) = self.mask_openings.take() {
                    self.mask_check = Some(super::mask::SliverCheck::new(openings, &self.source.effective.solder_mask));
                }
            }
            11 if full => {
                if let Some(check) = &mut self.mask_check
                    && !check.step(budget, &mut self.found)
                {
                    return false;
                }
                self.mask_check = None;
            }
            12 if checks.holes => {
                if let Some(g) = &self.geometry {
                    let holes = std::mem::take(&mut self.holes);
                    let check =
                        self.hole_check.get_or_insert_with(|| super::holes::HoleCheck::new(view, g, holes, &self.source.effective.hole_spacing));
                    if !check.step(g, budget, &mut self.found) {
                        return false;
                    }
                }
                self.hole_check = None;
            }
            13 if full => {
                if let Some(g) = &self.geometry {
                    let rules = &self.source.effective.parallel_runs;
                    let check =
                        self.parallel_check.get_or_insert_with(|| super::parallel::ParallelCheck::new(view, g, self.class_rules.as_ref(), rules));
                    if !check.step(view, g, budget, &mut self.found) {
                        return false;
                    }
                }
                self.parallel_check = None;
            }
            14 => {
                if full && self.matching_check.is_none() {
                    view.decoupling_violations().into_iter().for_each(|finding| self.found.push(finding));
                    // The captured fill, or its absence, as every earlier phase read it.
                    self.matching_check = view.matching_group_check(self.zone_fill.clone());
                }
                // Members are measured a bounded batch per step; see GroupCheck::step.
                if let Some(check) = &mut self.matching_check
                    && !check.step(view, budget)
                {
                    return false;
                }
                if let Some(check) = self.matching_check.take() {
                    BoardView::push_matching_group_findings(&check.finish(view), &mut self.found);
                }
                if let Some(page) = self.found.replay() {
                    // Reuse the exact captured material and diagnostics. The second pass
                    // remains cancellable and consumes the same step budgets as the first.
                    let mut found = Findings::with_waivers(page, view);
                    found.filter = self.found.filter.take();
                    let mut replay = Self::start(self.source.clone(), found, None, self.zone_fill.take());
                    replay.live = self.live;
                    replay.zone_problems = self.zone_problems.take();
                    *self = replay;
                    return false;
                }
                self.found.partial = !full;
                let report = std::mem::take(&mut self.found).finish(view, self.source.effective.clone(), self.class_rules.take());
                self.completed_violations = (!report.review.filter.active()).then_some(report.total);
                self.report = Some(report);
            }
            _ => {}
        }
        self.phase = match self.phase {
            3 if !full && checks.clearance => 5,
            3 | 5 if !full && checks.outline => 7,
            3 | 5 | 7 if !full && checks.courtyards => 8,
            3 | 5 | 7 | 8 if !full && checks.silkscreen => 9,
            3 | 5 | 7 | 8 | 9 if !full && checks.holes => 12,
            3 | 5 | 7 | 8 | 9 | 12 if !full => 14,
            phase => phase + 1,
        };
        self.work = 0;
        self.phase == 15
    }
    /// Consume a complete report once; pending and canceled work never masquerades as a pass.
    pub fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        board::track::tests::{routed_fixture, view},
        persistence::encode_documents,
    };
    use std::sync::Arc;

    /// Live reports cannot authorize a full check, and unselected phases do not emit findings.
    #[test]
    fn live_design_runs_selected_phases_and_rejects_empty_selection() {
        let session = routed_fixture();
        let params = json!({"board":view(&session).target.board});
        let revision = session.revision();
        let none = LiveChecks::default();
        assert!(session.live_design_check_job(&params, none).is_err());
        for bits in 1..32 {
            let checks = LiveChecks {
                clearance: bits & 1 != 0,
                outline: bits & 2 != 0,
                courtyards: bits & 4 != 0,
                silkscreen: bits & 8 != 0,
                holes: bits & 16 != 0,
            };
            let mut job = session.live_design_check_job(&params, checks).unwrap();
            assert!(job.browser_zone_request().is_none());
            assert!((0..1000).any(|_| job.step(1)));
            assert!(job.completed_source().is_none());
            let report = job.take_report().unwrap();
            assert_eq!(report.counts.contains_key(&Kind::NoOutline), checks.outline);
            assert!(report.counts.keys().all(|kind| match kind {
                Kind::NoOutline => checks.outline,
                Kind::Clearance => checks.clearance,
                Kind::CourtyardOverlap => checks.courtyards,
                Kind::SilkscreenClearance | Kind::SilkscreenUnavailable => checks.silkscreen,
                Kind::HoleToHole | Kind::HoleToCopper => checks.holes,
                _ => false,
            }));
            assert_eq!(session.revision(), revision);
        }
    }

    /// The second pass of a recovered cursor keeps the live selection instead of widening to a full check.
    #[test]
    fn live_design_replay_keeps_the_selected_checks() {
        let session = routed_fixture();
        let mut job = session.live_design_check_job(&json!({}), LiveChecks { outline: true, ..Default::default() }).unwrap();
        job.found.resolved = Some(Cursor((Kind::ZoneNetUnavailable, 0, 0, Vec::new(), 0)));
        assert!((0..10_000).any(|_| job.step(1)));
        assert!(job.completed_source().is_none());
        let report = job.take_report().unwrap();
        assert!(report.review.partial());
        assert_eq!(report.counts.keys().copied().collect::<Vec<_>>(), [Kind::NoOutline]);
    }

    /// Every batch size agrees with the complete checker, including request-local provenance.
    /// Pending work and report consumption leave the source bytes and undo revision intact.
    #[test]
    fn resumable_check_agrees_with_complete_reference_and_preserves_source() {
        let mut session = routed_fixture();
        super::super::tests::outline(&mut session);
        let board = view(&session).target;
        let before = session.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        // Field names, order and option omission of the native typed envelope,
        // including page fields but no relation advisory or opt-in review fields.
        #[derive(Serialize)]
        struct NativeEnvelope<'a> {
            #[serde(serialize_with = "crate::board::rules::serialize_resolved")]
            rules: Rules,
            sources: &'a BTreeMap<String, crate::board::rules::Source>,
            #[serde(skip_serializing_if = "Option::is_none")]
            class_rules: Option<&'a crate::board::class_rules::Context>,
            violations: &'a [Violation],
            counts: &'a BTreeMap<Kind, usize>,
            total: usize,
            offset: usize,
            limit: usize,
            next_offset: Option<usize>,
            next: Option<&'a Cursor>,
            fingerprint: Fingerprint,
            #[serde(skip_serializing_if = "Option::is_none")]
            stale: Option<bool>,
        }
        for params in [json!({"board":board.board}), json!({"board":board.board,"clearance_nm":300_000})] {
            let expected = session.check_design(&params).unwrap();
            let envelope = session.execute(CHECK_DESIGN, &params).unwrap();
            for budget in [1, 7, 256, 4096] {
                let mut job = session.design_check_job(&params).unwrap();
                assert!(!job.step(0));
                assert!(job.take_report().is_none());
                let mut steps = 0;
                while !job.step(budget) {
                    steps += 1;
                    assert!(steps < 100_000);
                    assert!(job.take_report().is_none());
                }
                let report = job.take_report().unwrap();
                let native = NativeEnvelope {
                    rules: report.rules,
                    sources: &report.sources,
                    class_rules: report.class_rules.as_ref(),
                    violations: &report.violations,
                    counts: &report.counts,
                    total: report.total,
                    offset: report.offset,
                    limit: report.limit,
                    next_offset: report.next_offset,
                    next: report.next.as_ref(),
                    fingerprint: report.fingerprint,
                    stale: report.stale,
                };
                assert!(report.relations.is_none());
                assert_eq!(serde_json::to_vec(&report).unwrap(), serde_json::to_vec(&native).unwrap());
                assert_eq!(serde_json::to_vec(&json!(&native)).unwrap(), serde_json::to_vec(&expected).unwrap(), "budget={budget}");
                assert_eq!(serde_json::to_vec(&json!({"revision":revision,"design_check":&native})).unwrap(), serde_json::to_vec(&envelope).unwrap());
                assert!(job.take_report().is_none());
                assert!(job.step(1));
                assert!(job.source().is_current(&session));
            }
        }
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(revision, session.revision());
        assert_eq!(bytes, encode_documents(session.snapshot().unwrap()).unwrap());
    }

    /// A peer repour between the cache decision and construction of the report job must not
    /// give a suppressed DRC check the new pour's authority. No timing or thread scheduling.
    #[test]
    fn suppressed_capture_cannot_borrow_peer_repours_authority() {
        use crate::board::{
            fill::{REFILL_ZONES, UNFILL_ZONES, tests::fixture},
            zones::Connection,
        };

        let mut checker = fixture(Connection::Solid, 0);
        let snapshot = checker.snapshot().unwrap();
        let bytes = encode_documents(snapshot.clone()).unwrap();
        let board = view(&checker).target;
        let params = json!({"board":board.board});
        let revision = checker.revision();
        let opening = checker.history_root_revision();
        let mut peer = Session::default();
        peer.open_snapshot(snapshot.clone());
        assert!(Arc::ptr_eq(&snapshot, &peer.snapshot().unwrap()));
        checker.execute(UNFILL_ZONES, &params).unwrap();
        let mut stable = checker.design_check_job(&params).unwrap();
        assert!(stable.browser_zone_request().is_none());
        while !stable.step(7) {}
        assert!(stable.source().is_current(&checker));
        let suppressed = stable.take_report().unwrap();
        assert!(suppressed.counts[&Kind::ZoneFillUnavailable] > 0);
        let before = view(&checker).ratsnest().unwrap().lines.len();

        let (board_view, effective, page, _) = checker.design_check_inputs(&params).unwrap();
        let captured = checker.capture_checker_fill(board_view, &snapshot);
        assert!(captured.worker.is_none() && captured.ready.is_none() && captured.stamp.is_none());
        assert_eq!(peer.execute(REFILL_ZONES, &params).unwrap()["zone_fill"]["result"]["state"], "ready");
        let (generation, fill) = view(&checker).completed_zone_fill().unwrap();
        let mut obsolete = checker.design_check_from_capture(board, effective, page, snapshot.clone(), captured);
        assert!(!obsolete.source().is_current(&checker), "a suppressed observation must not borrow the new pour's authority");
        while !obsolete.step(7) {}
        assert_eq!(json!(obsolete.take_report().unwrap()), json!(suppressed));
        assert!(!obsolete.source().is_current(&checker));
        let (current_generation, current_fill) = view(&checker).completed_zone_fill().unwrap();
        assert_eq!(current_generation, generation);
        assert!(Arc::ptr_eq(&current_fill, &fill));
        assert_eq!(checker.revision(), revision);
        assert_eq!(checker.history_root_revision(), opening);
        assert!(view(&checker).ratsnest().unwrap().lines.len() < before);

        let mut next = checker.design_check_job(&params).unwrap();
        while !next.step(7) {}
        assert!(next.source().is_current(&checker));
        let restored = next.take_report().unwrap();
        assert!(!restored.counts.contains_key(&Kind::ZoneFillUnavailable));
        assert_eq!(json!(restored), checker.check_design(&params).unwrap());
        peer.execute(UNFILL_ZONES, &params).unwrap();
        assert!(!next.source().is_current(&checker), "peer unfill revokes enabled job authority");
        assert_eq!(encode_documents(checker.snapshot().unwrap()).unwrap(), bytes);
    }

    /// Reopening the identical document or editing/undoing cannot revive old report authority.
    #[test]
    fn source_authority_expires_across_session_reopen_edits_and_undo() {
        let mut s = routed_fixture();
        let p = s.snapshot().unwrap();
        let job = s.design_check_job(&json!({})).unwrap();
        let mut other = Session::default();
        other.open_snapshot(p.clone());
        assert!(!job.source().is_current(&other));
        s.apply(crate::SET_RULES, &json!({"board":p.board_target().unwrap().board,"rules":Rules{min_track_width_nm:200_000,..Rules::default()},"expected_revision":s.revision()})).unwrap();
        assert!(!job.source().is_current(&s));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert!(!job.source().is_current(&s));
        let job = s.design_check_job(&json!({})).unwrap();
        s.open_snapshot(p);
        assert!(!job.source().is_current(&s));
    }

    /// Existing short fixtures cover direct pads, tracks and vias with zero/equal clearances.
    #[test]
    fn resumable_short_findings_agree_for_all_contact_paths() {
        use super::super::short_tests::{Bridge, bridged_split};
        for bridge in [Bridge::Pads, Bridge::Track, Bridge::Vias] {
            let s = bridged_split(bridge);
            for clearance in [0, 200_000] {
                let params = json!({"clearance_nm":clearance});
                let expected = s.check_design(&params).unwrap();
                let mut job = s.design_check_job(&params).unwrap();
                while !job.step(3) {}
                assert_eq!(json!(job.take_report().unwrap()), expected);
            }
        }
    }

    /// A high-finding workload retains exactly the canonical first page and complete counts.
    #[test]
    fn findings_retention_is_bounded_and_canonically_ordered() {
        let mut findings = Findings::default();
        for x in (0..10_000).rev() {
            findings.push(Violation {
                origin: Default::default(),
                kind: Kind::Clearance,
                message: format!("{x}"),
                at: Point { x_nm: x, y_nm: 0 },
                items: Vec::new(),
                clearance: None,
                nets: Vec::new(),
                measure: None,
            });
            assert!(findings.listed.len() <= MAX_LISTED);
        }
        let s = routed_fixture();
        let view = view(&s);
        let report = findings.finish(view, view.effective_rules(), None);
        assert_eq!(report.total, 10_000);
        assert_eq!(report.counts[&Kind::Clearance], 10_000);
        assert_eq!(report.violations.len(), MAX_LISTED);
        assert_eq!(report.violations[0].at.x_nm, 0);
        assert_eq!(report.violations.last().unwrap().at.x_nm, 999);
        assert_eq!((report.offset, report.limit, report.next_offset), (0, MAX_LISTED, Some(MAX_LISTED)));
    }

    /// Stream `count` findings whose positions repeat, so equal keys fall back to discovery
    /// order, and return the requested page. Messages carry the discovery index. Retained detail
    /// never exceeds the page's own bound, and a cursor page never retains more than `limit`.
    fn page_of(view: BoardView<'_>, count: usize, page: Page) -> Report {
        let bound = if page.after.is_some() { page.limit } else { page.offset + page.limit };
        assert!(bound <= MAX_RETAINED);
        let mut findings = Findings::new(page);
        for index in (0..count).rev() {
            findings.push(Violation {
                origin: Default::default(),
                kind: Kind::Clearance,
                message: format!("{index}"),
                at: Point { x_nm: (index % 7) as i64, y_nm: 0 },
                items: Vec::new(),
                clearance: None,
                nets: Vec::new(),
                measure: None,
            });
            assert!(findings.listed.len() <= bound);
        }
        findings.finish(view, view.effective_rules(), None)
    }

    /// The canonical discovery indices of `count` streamed findings.
    fn canonical(count: usize) -> Vec<usize> {
        let mut expected: Vec<usize> = (0..count).rev().collect();
        expected.sort_by_key(|index| index % 7);
        expected
    }

    /// Walking `next` cursors lists every counted finding exactly once in canonical order, well
    /// past what an offset page may retain, while each page retains at most `limit` findings;
    /// the reported offsets agree with the positions listed. Walking `next_offset` partitions
    /// the order too while it stays within the offset bound. Each page keeps the full total and
    /// counts, and a page at or past the end is an empty last page.
    #[test]
    fn findings_pages_partition_the_canonical_order_past_the_listing_cap() {
        let s = routed_fixture();
        let view = view(&s);
        for (count, limit) in [(MAX_RETAINED * 2 + 500, MAX_LISTED), (2_500, 999), (23, 1), (23, 2), (23, 7)] {
            let mut listed = Vec::new();
            let mut after = None;
            loop {
                let report = page_of(view, count, Page { after: after.take(), limit, ..Page::default() });
                assert_eq!((report.total, report.counts[&Kind::Clearance]), (count, count));
                assert_eq!((report.offset, report.limit), (listed.len(), limit));
                assert_eq!(report.violations.len(), limit.min(count - listed.len()));
                listed.extend(report.violations.iter().map(|violation| violation.message.parse::<usize>().unwrap()));
                assert_eq!(report.next_offset, (listed.len() < count).then_some(listed.len()));
                let Some(next) = report.next else { break };
                after = Some(Cursor::parse(json!(next).as_str().unwrap()).unwrap());
            }
            assert_eq!(listed, canonical(count), "count={count} limit={limit}");
        }
        for (count, limit) in [(2_500, MAX_LISTED), (23, 7)] {
            let mut listed = Vec::new();
            let mut offset = Some(0);
            while let Some(at) = offset {
                let report = page_of(view, count, Page { offset: at, limit, ..Page::default() });
                assert_eq!((report.offset, report.limit, report.total), (at, limit, count));
                listed.extend(report.violations.iter().map(|violation| violation.message.parse::<usize>().unwrap()));
                offset = report.next_offset;
            }
            assert_eq!(listed, canonical(count), "count={count} limit={limit}");
        }
        for offset in [2_500, 2_501, MAX_PAGE_OFFSET as usize] {
            let report = page_of(view, 2_500, Page { offset, ..Page::default() });
            assert!(report.violations.is_empty());
            assert_eq!((report.total, report.next_offset, report.next), (2_500, None, None));
        }
    }

    /// A late page and a page past the end retain at most `limit` findings however many
    /// precede them: the cursor of the second-to-last finding lists only the last one, and the
    /// last finding's cursor lists nothing while still counting every finding.
    #[test]
    fn late_cursor_pages_retain_only_their_limit() {
        let s = routed_fixture();
        let view = view(&s);
        let count = MAX_RETAINED * 3;
        let order = canonical(count);
        let key = |position: usize| {
            let index = order[position];
            Cursor((Kind::Clearance, (index % 7) as i64, 0, Vec::new(), count - 1 - index))
        };
        let late = page_of(view, count, Page { after: Some(key(count - 2)), limit: MAX_LISTED, ..Page::default() });
        assert_eq!(late.violations.iter().map(|violation| violation.message.parse::<usize>().unwrap()).collect::<Vec<_>>(), [order[count - 1]]);
        assert_eq!((late.offset, late.total, late.next_offset, late.next), (count - 1, count, None, None));
        let past = page_of(view, count, Page { after: Some(key(count - 1)), limit: MAX_LISTED, ..Page::default() });
        assert!(past.violations.is_empty());
        assert_eq!((past.offset, past.total, past.counts[&Kind::Clearance], past.next), (count, count, count, None));
    }
}
