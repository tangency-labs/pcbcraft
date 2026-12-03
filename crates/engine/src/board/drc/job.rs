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
};

pub use super::super::work::{Progress as CheckProgress, Source as CheckSource};

/// One captured read-only DRC. Dropping it cancels unfinished work without publishing a
/// partial report. Pair-heavy phases yield after a caller-supplied work budget.
pub struct CheckJob {
    source: CheckSource,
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
    found: Findings,
    courtyards: Vec<super::courtyard::Courtyard>,
    silk: Option<silkscreen::Capture>,
    silk_check: Option<silkscreen::Check>,
    report: Option<Report>,
    zone_worker: Option<super::super::fill::FillJob>,
    zone_problems: Option<Vec<super::super::fill::Problem>>,
    zone_fill: Option<std::sync::Arc<super::super::fill::Fill>>,
}

impl Session {
    /// Validate board/rules and capture an immutable checker job without geometry work,
    /// project serialization, authored changes or an undo entry.
    pub fn design_check_job(&self, params: &Value) -> Result<CheckJob, CommandError> {
        self.validate_project_command(CHECK_DESIGN, params)?;
        let (view, effective, page) = self.design_check_inputs(params)?;
        let target = view.target;
        let zone_worker = if view.zones().is_empty() || !view.zone_fill_enabled() { None } else { Some(self.prepare_zone_fill(target, false)?) };
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        Ok(CheckJob {
            source: CheckSource {
                fill_authority: snapshot.fill_authority(),
                snapshot,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target,
                effective,
            },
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
            found: Findings::new(page),
            courtyards: Vec::new(),
            silk: None,
            silk_check: None,
            report: None,
            zone_worker,
            zone_problems: None,
            zone_fill: None,
        })
    }
}

impl CheckJob {
    /// Capture analytic zone checking for an isolated browser worker. Remaining checker
    /// phases continue incrementally after this result, without any foreground kernel call.
    pub fn browser_zone_request(&mut self) -> Option<Result<String, String>> {
        self.zone_worker.as_mut().map(|job| job.worker_request_with_diagnostics(Some(self.source.effective.values)))
    }

    /// Retain validated same-source material and diagnostics before resuming checking. A
    /// calculation refusal becomes an unavailable-zone finding; malformed or stale input fails.
    pub fn accept_browser_zones(&mut self, response: &str) -> Result<(), String> {
        let job = self.zone_worker.as_mut().ok_or("No isolated checker zone work was requested.")?;
        let (fill, problems) = job.accept_worker_diagnostics(response)?;
        self.zone_fill = fill;
        self.zone_problems = Some(problems);
        Ok(())
    }

    /// Captured source authority; a host must additionally validate its view/request generation.
    pub fn source(&self) -> &CheckSource {
        &self.source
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
            _ => 1,
        };
        CheckProgress { stage: stage[self.phase as usize], completed: self.work.min(total), total }
    }
    /// Advance at most `budget` pair/outline units, yielding at every stage boundary.
    /// Footprint projection uses ranges of at most 32 placements; remaining preparation/
    /// finalization stages yield at phase boundaries and retain supported model/report bounds.
    /// A zero budget does no work. Completion returns no partial findings; take the report once.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.phase == 11 {
            return true;
        }
        if budget == 0 {
            return false;
        }
        let Some(view) = self.source.snapshot.board_view(self.source.target) else {
            return false;
        };
        let rules = self.source.effective.values;
        match self.phase {
            0 => {
                let footprints: Vec<_> = view.footprints_range(self.work, budget.min(32)).collect();
                self.courtyards.extend(footprints.iter().filter_map(super::courtyard::Courtyard::capture));
                let silk = self.silk.get_or_insert_with(|| silkscreen::Capture::new(view));
                for footprint in &footprints {
                    silk.footprint(view, footprint);
                }
                self.lands.extend(lands_from_footprints(footprints.into_iter()));
                self.work = self.work.saturating_add(budget.min(32));
                if self.work < self.source.snapshot.board.footprints.len() {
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
                        self.report = Some(view.unsupported_geometry(&self.source.effective, self.found.page, message));
                        self.phase = 11;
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
                    self.class_rules = capture_class_rules(view, g, &self.source.effective, &mut self.found);
                    self.clearance_walk = Some(g.clearance_walk(rules.clearance_nm, self.class_rules.as_ref()));
                }
            }
            4 => {
                view.check_dimensions(rules, self.class_rules.as_ref(), &mut self.found);
                if let Some(g) = &self.geometry {
                    view.check_plated_rings(&g.lands, rules, self.class_rules.as_ref(), &mut self.found);
                    if let Some(problems) = self.zone_problems.take() {
                        BoardView::add_zone_problems(problems, &mut self.found);
                    } else {
                        let (fill, problems) = super::super::fill::diagnostics_with_fill(view, g, rules);
                        self.zone_fill = fill;
                        BoardView::add_zone_problems(problems, &mut self.found);
                    }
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
                            && d.clearance_violation
                        {
                            let (a, b) = (&g.items[i], &g.items[j]);
                            let message = super::clearance_message(a, b, d.gap_nm, d.clearance_nm);
                            let mut names = vec![a.name.clone(), b.name.clone()];
                            names.sort();
                            self.found.push(Violation {
                                kind: Kind::Clearance,
                                message,
                                at: super::clearance_marker(a, b),
                                items: names,
                                nets: Vec::new(),
                            });
                        }
                    }
                    if !done {
                        return false;
                    }
                }
                self.clearance_walk = None;
            }
            6 => {
                let copper = self.zone_fill.as_ref().map_or(&self.copper, |fill| &fill.copper);
                if let Ok(r) = view.ratsnest_with_copper(copper) {
                    for l in r.lines {
                        self.found.push(Violation {
                            kind: Kind::Unconnected,
                            message: "Unrouted connection".into(),
                            at: midpoint(l.from.position, l.to.position),
                            items: vec![
                                format!("{}:{}", l.from.footprint, l.from.pad.number.as_str()),
                                format!("{}:{}", l.to.footprint, l.to.pad.number.as_str()),
                            ],
                            nets: Vec::new(),
                        });
                    }
                }
            }
            7 => {
                if let Some(g) = &self.geometry {
                    let end = self.work.saturating_add(budget).min(g.items.len());
                    let outline = self.outline.get_or_insert_with(|| view.outline_edges());
                    BoardView::check_outline(outline, &g.items[self.work..end], rules, self.class_rules.as_ref(), &mut self.found);
                    match self.keepouts.get_or_insert_with(|| CopperKeepouts::new(view)) {
                        Ok(keepouts) => BoardView::check_copper_keepouts(keepouts, &g.items[self.work..end], &mut self.found),
                        Err(message) if self.work == 0 => BoardView::rule_area_error(message.clone(), &mut self.found),
                        Err(_) => {}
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
                    self.silk_check = Some(silk.finish(view, &mut self.found));
                    return false;
                }
                if let Some(silk) = &mut self.silk_check
                    && !silk.step(budget, &mut self.found)
                {
                    return false;
                }
                self.silk_check = None;
            }
            10 => {
                let mut report = std::mem::take(&mut self.found).finish(rules, self.source.effective.sources.clone());
                report.class_rules = self.class_rules.take();
                self.report = Some(report);
            }
            _ => {}
        }
        self.phase += 1;
        self.work = 0;
        self.phase == 11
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
        for params in [json!({"board":board.board}), json!({"board":board.board,"clearance_nm":300_000})] {
            let expected = session.check_design(&params).unwrap();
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
                assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
                assert!(job.take_report().is_none());
                assert!(job.step(1));
                assert!(job.source().is_current(&session));
            }
        }
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(revision, session.revision());
        assert_eq!(bytes, encode_documents(session.snapshot().unwrap()).unwrap());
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
                kind: Kind::Clearance,
                message: format!("{x}"),
                at: Point { x_nm: x, y_nm: 0 },
                items: Vec::new(),
                nets: Vec::new(),
            });
            assert!(findings.listed.len() <= MAX_LISTED);
        }
        let report = findings.finish(Rules::default(), BTreeMap::new());
        assert_eq!(report.total, 10_000);
        assert_eq!(report.counts[&Kind::Clearance], 10_000);
        assert_eq!(report.violations.len(), MAX_LISTED);
        assert_eq!(report.violations[0].at.x_nm, 0);
        assert_eq!(report.violations.last().unwrap().at.x_nm, 999);
        assert_eq!((report.offset, report.limit, report.next_offset), (0, MAX_LISTED, Some(MAX_LISTED)));
    }

    /// Stream `count` findings whose positions repeat, so equal keys fall back to discovery
    /// order, and return the requested page. Messages carry the discovery index.
    fn page_of(count: usize, page: Page) -> Report {
        let mut findings = Findings::new(page);
        for index in (0..count).rev() {
            findings.push(Violation {
                kind: Kind::Clearance,
                message: format!("{index}"),
                at: Point { x_nm: (index % 7) as i64, y_nm: 0 },
                items: Vec::new(),
                nets: Vec::new(),
            });
            assert!(findings.listed.len() <= page.offset + page.limit);
        }
        findings.finish(Rules::default(), BTreeMap::new())
    }

    /// Walking `next_offset` lists every counted finding exactly once in canonical order, past
    /// the first 1,000; each page keeps the full total and counts, and an offset at or past the
    /// end is an empty last page.
    #[test]
    fn findings_pages_partition_the_canonical_order_past_the_listing_cap() {
        for (count, limit) in [(2_500, MAX_LISTED), (2_500, 999), (23, 1), (23, 2), (23, 7)] {
            let mut expected: Vec<usize> = (0..count).rev().collect();
            expected.sort_by_key(|index| index % 7);
            let mut listed = Vec::new();
            let mut offset = Some(0);
            while let Some(at) = offset {
                let report = page_of(count, Page { offset: at, limit });
                assert_eq!((report.total, report.counts[&Kind::Clearance]), (count, count));
                assert_eq!((report.offset, report.limit), (at, limit));
                assert_eq!(report.violations.len(), limit.min(count - at));
                listed.extend(report.violations.iter().map(|violation| violation.message.parse::<usize>().unwrap()));
                offset = report.next_offset;
            }
            assert_eq!(listed, expected, "count={count} limit={limit}");
        }
        for offset in [2_500, 2_501, MAX_PAGE_OFFSET as usize] {
            let report = page_of(2_500, Page { offset, limit: MAX_LISTED });
            assert!(report.violations.is_empty());
            assert_eq!((report.total, report.next_offset), (2_500, None));
        }
    }
}
