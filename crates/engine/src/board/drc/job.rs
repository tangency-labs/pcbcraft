//! Resumable read-only checker work shared by native workers and browser frame budgets.
use super::*;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::unwrap_used, reason = "opt-in diagnostic fails on invalid fixture setup; preserve the matched measurement source")]
#[path = "release_board_checks.rs"]
mod release_board_checks;
use crate::board::{
    pair_index::{PairStep, PairWalk},
    track::{Copper, IslandBuilder, lands_from_footprints},
};

pub use super::super::work::{Progress as CheckProgress, Source as CheckSource};

/// One captured read-only DRC. Dropping it cancels unfinished work without publishing a
/// partial report. Pair-heavy phases yield after a caller-supplied work budget.
pub struct CheckJob {
    source: CheckSource,
    phase: u8,
    lands: Vec<Land>,
    builder: Option<IslandBuilder>,
    copper: Copper,
    members: Vec<Vec<usize>>,
    geometry: Option<BoardGeometry>,
    class_rules: Option<super::super::class_rules::Context>,
    clearance_walk: Option<PairWalk>,
    cursor: (usize, usize),
    work: usize,
    found: Findings,
    courtyards: Vec<super::courtyard::Courtyard>,
    report: Option<Report>,
    browser_filter_params: Option<Value>,
    browser_filter_source: Option<String>,
    zone_worker: Option<super::super::fill::FillJob>,
    zone_problems: Option<Vec<super::super::fill::Problem>>,
    zone_fill: Option<std::sync::Arc<super::super::fill::Fill>>,
}

impl Session {
    /// Validate board/rules and capture an immutable checker job without geometry work,
    /// project serialization, authored changes or an undo entry.
    pub fn design_check_job(&self, params: &Value) -> Result<CheckJob, CommandError> {
        self.validate_project_command(CHECK_DESIGN, params)?;
        let (view, effective, filter) = self.design_check_inputs(params)?;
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
            copper: Copper::default(),
            members: Vec::new(),
            geometry: None,
            class_rules: None,
            clearance_walk: None,
            cursor: (0, 1),
            work: 0,
            browser_filter_params: filter.net.as_ref().map(|_| params.clone()),
            found: Findings { filter, ..Findings::default() },
            courtyards: Vec::new(),
            report: None,
            browser_filter_source: None,
            zone_worker,
            zone_problems: None,
            zone_fill: None,
        })
    }
}

impl CheckJob {
    /// Exact-net browser checks keep their graph and transient address index in the isolated worker.
    pub fn browser_isolated_filter(&self) -> bool {
        self.found.filter.net.is_some()
    }

    /// Start the same-build report transport, keeping the original publication authority locally.
    pub fn browser_filter_request(&mut self) -> Result<String, String> {
        let params = self.browser_filter_params.as_ref().ok_or("No exact-net check was requested.")?;
        let (payload, identity) = super::worker::request(&self.source, params)?;
        self.browser_filter_source = Some(identity);
        Ok(payload)
    }

    /// Accept a complete isolated report for this exact request, never resume a foreground check.
    pub fn accept_browser_filter(&mut self, response: &str) -> Result<Report, String> {
        let expected = self.browser_filter_source.take();
        super::worker::accept(&self.source, expected.as_deref(), response)
    }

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
            "Indexing report filter",
            "Resolving design rules",
            "Dimensions and shorts",
            "Copper clearance",
            "Unrouted connections",
            "Board outline",
            "Courtyards",
            "Finishing report",
            "Complete",
        ];
        let count = self
            .geometry
            .as_ref()
            .map_or_else(|| self.lands.len() + self.source.snapshot.board.tracks.len() + self.source.snapshot.board.vias.len(), |g| g.items.len());
        let total = match self.phase {
            0 => self.source.snapshot.board.footprints.len(),
            1 => count.saturating_mul(count.saturating_sub(1)) / 2,
            2 => self.lands.len().saturating_mul(self.lands.len().saturating_sub(1)) / 2,
            3 => self
                .geometry
                .as_ref()
                .zip(self.source.snapshot.board_view(self.source.target))
                .map_or(0, |(g, view)| self.found.filter.rows(g, view.zones())),
            6 => count.saturating_mul(count.saturating_sub(1)) / 2,
            8 => count,
            9 => self.courtyards.len().saturating_mul(self.courtyards.len().saturating_sub(1)) / 2,
            _ => 1,
        };
        let completed = if self.phase == 3 { self.found.filter.row } else { self.work };
        CheckProgress { stage: stage[self.phase as usize], completed: completed.min(total), total }
    }
    /// Advance at most `budget` filter/pair/outline units, yielding at every stage boundary.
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
                self.lands.extend(lands_from_footprints(footprints.into_iter()));
                self.work = self.work.saturating_add(budget.min(32));
                if self.work < self.source.snapshot.board.footprints.len() {
                    return false;
                }
                self.builder = Some(IslandBuilder::new(&self.lands, view.tracks(), view.vias()));
            }
            1 => {
                if !self.builder.as_mut().is_some_and(|b| b.step(budget)) {
                    self.work = self.work.saturating_add(budget);
                    return false;
                }
                if let Some(builder) = self.builder.take() {
                    (self.copper, self.members) = builder.finish(&self.lands, view.tracks(), view.vias());
                }
                self.builder = Some(IslandBuilder::pad_contacts(&self.lands, view.tracks(), view.vias(), &self.members));
            }
            2 => {
                if !self.builder.as_mut().is_some_and(|b| b.step_pads(self.lands.len(), budget)) {
                    self.work = self.work.saturating_add(budget);
                    return false;
                }
                if let Some(builder) = self.builder.take() {
                    let (_, merged) = builder.finish(&self.lands, view.tracks(), view.vias());
                    self.geometry = Some(BoardGeometry::from_contacts(
                        view,
                        std::mem::take(&mut self.lands),
                        self.copper.clone(),
                        std::mem::take(&mut self.members),
                        merged,
                    ));
                }
            }
            3 => {
                if let Some(g) = &self.geometry
                    && !self.found.filter.prepare(view, g, budget)
                {
                    return false;
                }
            }
            4 => {
                if let Some(g) = &self.geometry {
                    self.class_rules = capture_class_rules(view, g, &self.source.effective, &mut self.found);
                    self.clearance_walk = Some(g.clearance_walk(rules.clearance_nm, self.class_rules.as_ref()));
                }
            }
            5 => {
                view.check_dimensions(rules, self.class_rules.as_ref(), &mut self.found);
                if let Some(g) = &self.geometry {
                    view.check_slot_rings(&g.lands, rules, self.class_rules.as_ref(), &mut self.found);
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
            6 => {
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
                            self.found.push(Violation { kind: Kind::Clearance, message, at: midpoint(a.at, b.at), items: names, nets: Vec::new() });
                        }
                    }
                    if !done {
                        return false;
                    }
                }
                self.clearance_walk = None;
            }
            7 => {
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
            8 => {
                if let Some(g) = &self.geometry {
                    let end = self.work.saturating_add(budget).min(g.items.len());
                    view.check_outline(&g.items[self.work..end], rules, self.class_rules.as_ref(), &mut self.found);
                    self.work = end;
                    if end < g.items.len() {
                        return false;
                    }
                    // Empty boards still check authored outlines.
                    if g.items.is_empty() {
                        view.check_outline(&[], rules, self.class_rules.as_ref(), &mut self.found);
                    }
                }
                self.cursor = (0, 1);
            }
            9 => {
                for _ in 0..budget {
                    let (i, j) = self.cursor;
                    if i >= self.courtyards.len() {
                        break;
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

    /// Exercise the job's actual filter phase in isolation, so unrelated copper algorithms
    /// cannot hide a single unbounded index batch. Include a wide conflicting membership row.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn report_filter_preparation_honors_the_budget_and_can_be_dropped() {
        use crate::board::{clearance::ObjectKind, geometry::Contour};
        use std::time::Instant;
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        let at = Point { x_nm: 0, y_nm: 0 };
        for count in [10_000usize, 65_536] {
            let mut job = s.design_check_job(&json!({"net":"N1"})).unwrap();
            job.phase = 3;
            let mut geometry = BoardGeometry::new(view(&s));
            geometry.intent.names.insert(0, "OTHER".into());
            geometry.intent.names.insert(1, "N1".into());
            geometry.items.extend((0..count).map(|index| Item {
                name: Uuid::from_u128(index as u128 + 1).to_string(),
                kind: ObjectKind::Track,
                contour: Contour::capsule(at, at, 100_000.),
                layers: Vec::new(),
                island: 0,
                intended_nets: vec![1],
                net: None,
                mechanical: false,
                at,
            }));
            // Force the first row to spend 513 operations before advancing.
            geometry.items[0].intended_nets = (0..513).map(|index| if index == 512 { 1 } else { 0 }).collect();
            job.geometry = Some(geometry);
            assert!(!job.step(1));
            assert_eq!(job.found.filter.membership, 1);
            assert!(job.take_report().is_none());
            // Cancel during indexing. Reuse only the synthetic input, not the job's cursor/index.
            let geometry = job.geometry.take();
            drop(job);
            let mut job = s.design_check_job(&json!({"net":"N1"})).unwrap();
            job.geometry = geometry;
            job.phase = 3;
            let start = Instant::now();
            let mut longest = std::time::Duration::ZERO;
            let mut batches = 0;
            while job.phase == 3 {
                let start_batch = Instant::now();
                assert!(!job.step(256));
                longest = longest.max(start_batch.elapsed());
                batches += 1;
                let filter = &job.found.filter;
                let consumed = if filter.row == 0 { filter.membership } else { filter.row + 512 };
                assert_eq!(consumed, (batches * 256).min(count + 512));
                assert!(job.take_report().is_none());
                assert!(batches <= (count + 512).div_ceil(256));
            }
            assert_eq!(batches, (count + 512).div_ceil(256));
            assert_eq!(job.found.filter.net_items.len(), count);
            eprintln!("DRC filter: {count} tracks / {batches} batches; total {:?}, max batch {longest:?}", start.elapsed());
            assert!(job.browser_isolated_filter(), "browser must not own this populated index");
            // Exercise both index disposal paths in the worker-side engine. Keep other DRC
            // phases out of this isolate: they are covered by the real board parity tests.
            if count == 10_000 {
                job.phase = 10;
                assert!(!job.step(0));
                assert!(job.step(256));
                assert!(job.found.filter.net_items.is_empty());
                assert_eq!(job.take_report().unwrap().total, 0);
            } else {
                assert!(job.take_report().is_none());
            }
            drop(job);
            let mut fresh = s.design_check_job(&json!({"kind":"no_outline"})).unwrap();
            assert!((0..200).any(|_| fresh.step(256)));
            assert_eq!(fresh.take_report().unwrap().total, 0);
        }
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
    }
}
