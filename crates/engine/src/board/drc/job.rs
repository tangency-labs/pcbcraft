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
    class_rules: Option<super::super::class_rules::Context>,
    clearance_walk: Option<PairWalk>,
    cursor: (usize, usize),
    work: usize,
    found: Findings,
    courtyards: Vec<super::courtyard::Courtyard>,
    finalizer: Option<ReportFinalizer>,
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
        let (view, effective) = self.design_check_inputs(params)?;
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
            class_rules: None,
            clearance_walk: None,
            cursor: (0, 1),
            work: 0,
            found: Findings::default(),
            courtyards: Vec::new(),
            finalizer: None,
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
        let (completed, total) = if self.phase == 9 {
            self.finalizer.as_ref().map_or((0, self.found.listed.len()), |f| (f.row, f.report.violations.len()))
        } else {
            (self.work.min(total), total)
        };
        CheckProgress { stage: stage[self.phase as usize], completed, total }
    }
    /// Advance at most `budget` pair, outline or report-provenance units, yielding at stage boundaries.
    /// Footprint projection uses ranges of at most 32 placements; other preparation stages
    /// yield at phase boundaries and retain supported model bounds.
    /// A zero budget does no work. Completion returns no partial findings; take the report once.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.phase == 10 {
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
                let arcs = view.arc_tracks().iter().map(ArcGeometry::from_track).collect::<Result<Vec<_>, _>>();
                match arcs {
                    Ok(arcs) => self.arcs = arcs,
                    Err(message) => {
                        self.report = Some(view.unsupported_geometry(&self.source.effective, message));
                        self.phase = 10;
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
                    self.builder = Some(if self.arcs.is_empty() {
                        IslandBuilder::pad_contacts(items.lands, items.tracks, items.vias, &self.members)
                    } else {
                        IslandBuilder::with_arc_geometries(items, &self.arcs).resume_pad_contacts(&self.members)
                    });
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
                        BoardView::add_zone_problems(problems, rules, &mut self.found);
                    } else {
                        let (fill, problems) = super::super::fill::diagnostics_with_fill(view, g, rules);
                        self.zone_fill = fill;
                        BoardView::add_zone_problems(problems, rules, &mut self.found);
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
                            self.found.push(Violation::new(Kind::Clearance, message, super::clearance_marker(a, b), names).with_values(
                                RuleId::ClearanceNm,
                                metadata::gap_nm(d.gap_nm),
                                d.clearance_nm,
                            ));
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
                        self.found.push(Violation::new(
                            Kind::Unconnected,
                            "Unrouted connection".into(),
                            midpoint(l.from.position, l.to.position),
                            vec![
                                format!("{}:{}", l.from.footprint, l.from.pad.number.as_str()),
                                format!("{}:{}", l.to.footprint, l.to.pad.number.as_str()),
                            ],
                        ));
                    }
                }
            }
            7 => {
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
            8 => {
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
            9 => {
                let finalizer = self.finalizer.get_or_insert_with(|| {
                    std::mem::take(&mut self.found).finalize(rules, self.source.effective.sources.clone(), self.class_rules.take())
                });
                if !finalizer.step(budget) {
                    return false;
                }
                self.report = self.finalizer.take().map(|f| f.report);
            }
            _ => {}
        }
        self.phase += 1;
        self.work = 0;
        self.phase == 10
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

    /// One large grouped row yields on item and policy work, not merely between rows.
    /// Dropping a pending job cancels it; a full run only publishes once and in sorted order.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn grouped_finding_provenance_yields_and_cancels_before_publication() {
        use crate::board::class_rules::{Applied, Context};
        const COUNT: usize = 65_536;
        let session = routed_fixture();
        let make_job = || {
            let mut job = session.design_check_job(&json!({})).unwrap();
            // Isolate finalization from geometry: one already-retained grouped conflict and
            // two distinct policy references encountered in reverse order, both repeated.
            job.phase = 9;
            let items: Vec<_> = (0..COUNT).map(|n| Uuid::from_u128(n as u128 + 1).to_string()).collect();
            let objects = items.iter().enumerate().filter(|(n, _)| n % 3 != 2).map(|(n, item)| (item.clone(), 1 - n % 3)).collect();
            let policies = (1..=2_u128)
                .map(|n| Applied {
                    nets: Vec::new(),
                    bindings: Vec::new(),
                    resolution: crate::net_classes::Resolution {
                        classes: vec![Uuid::from_u128(n)],
                        board: None,
                        values: BTreeMap::new(),
                        contributions: BTreeMap::new(),
                        conflicts: Vec::new(),
                    },
                })
                .collect();
            job.class_rules = Some(Context { objects, policies, ..Context::default() });
            job.found.push(Violation::new(Kind::NetClassConflict, "grouped copper".into(), Point { x_nm: 0, y_nm: 0 }, items));
            job
        };
        let mut canceled = make_job();
        let start = std::time::Instant::now();
        assert!(!canceled.step(1));
        assert_eq!(canceled.finalizer.as_ref().unwrap().item, 1);
        assert!(!canceled.step(0));
        assert_eq!(canceled.finalizer.as_ref().unwrap().item, 1);
        assert!(canceled.take_report().is_none());
        drop(canceled);
        eprintln!("{COUNT} item addresses; one provenance unit and cancel/drop: {:?}", start.elapsed());

        let mut job = make_job();
        let start = std::time::Instant::now();
        for visited in (256..=COUNT).step_by(256) {
            assert!(!job.step(256));
            assert_eq!(job.finalizer.as_ref().unwrap().item, visited);
            assert!(job.take_report().is_none());
        }
        assert_eq!(job.progress().completed, 0);
        for expected in [vec![0], vec![0, 1]] {
            assert!(!job.step(1));
            assert_eq!(job.finalizer.as_ref().unwrap().report.violations[0].rule_source.class_policies, expected);
            assert!(job.take_report().is_none());
        }
        assert!(job.step(1));
        let report = job.take_report().unwrap();
        assert_eq!(report.total, 1);
        assert_eq!(report.violations[0].items.len(), COUNT);
        assert_eq!(report.violations[0].rule_source.class_policies, [0, 1]);
        assert_eq!(report.violations[0].rule_source.baseline, None);
        assert!(job.take_report().is_none());
        assert!(job.source().is_current(&session));
        eprintln!("{COUNT} item lookups, 2 policy emissions, 1 row close in {:?}", start.elapsed());
    }

    /// A high-finding workload retains exactly the canonical first page and complete counts.
    #[test]
    fn findings_retention_is_bounded_and_canonically_ordered() {
        let mut findings = Findings::default();
        for x in (0..10_000).rev() {
            findings.push(Violation::new(Kind::Clearance, format!("{x}"), Point { x_nm: x, y_nm: 0 }, Vec::new()).with_values(
                RuleId::ClearanceNm,
                x,
                200_000,
            ));
            assert!(findings.listed.len() <= MAX_LISTED);
        }
        let report = findings.finish(Rules::default(), BTreeMap::new(), None);
        assert_eq!(report.total, 10_000);
        assert_eq!(report.counts[&Kind::Clearance], 10_000);
        assert_eq!(report.violations.len(), MAX_LISTED);
        assert_eq!(report.violations[0].at.x_nm, 0);
        assert_eq!(report.violations.last().unwrap().at.x_nm, 999);
    }
}
