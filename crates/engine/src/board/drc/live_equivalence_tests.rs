//! Live-versus-full DRC equivalence harness.
//!
//! Runs `CopperCheck` and `PlacementCheck` together across scripted and randomized board edit
//! sequences. At initialization and after accepted edits or query changes, compare supported
//! live reports with synchronous `check_design_resolved` subsets and check authority freshness.
//! At selected steps, also compare `CheckJob` fingerprints and live-kind findings with synchronous DRC.

use super::{
    CopperCheck, Findings, Kind, MAX_LISTED, Page, PlacementCheck, PlacementReuse, Report, Violation,
    short_tests::{Bridge, bridged_split},
};
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, APPLY_UPDATE, ASSIGN_FOOTPRINT, CONNECT_PINS, CommandError, DELETE_DRAWING, DELETE_FOOTPRINTS, DELETE_TRACKS,
    INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, MOVE_TRACKS, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, PREVIEW_UPDATE, SET_DRAWING,
    SET_FOOTPRINT_TRANSFORM, SET_RULES, SET_SILKSCREEN, SET_TRACK_WIDTH, SET_VIA_NET, SET_VIA_PROTECTION, SET_VIA_SIZE, Session,
    board::{
        arc::{ArcTrack, Direction, SET_ARCS},
        clearance::{Authority, ClearanceQuery},
        setup::{LayerPurpose, Side},
        track::tests::{copper_layers, routed_fixture, view},
        zones::ADD_ZONE,
    },
    net_classes,
    nets::{Anchor, AnchorKind, ClassTarget},
    schematic::Point,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

const MM: i64 = 1_000_000;

/// Findings owned by incremental copper DRC (`CopperCheck`).
const COPPER_KINDS: [Kind; 2] = [Kind::Short, Kind::Clearance];

/// Findings owned by incremental placement DRC (`PlacementCheck`).
const PLACEMENT_KINDS: [Kind; 5] =
    [Kind::CourtyardOverlap, Kind::SilkscreenClearance, Kind::SilkscreenUnavailable, Kind::HoleToHole, Kind::HoleToCopper];

/// All seven finding kinds owned by the live incremental DRC checkers combined.
const LIVE_KINDS: [Kind; 7] = [
    Kind::Short,
    Kind::Clearance,
    Kind::HoleToHole,
    Kind::HoleToCopper,
    Kind::CourtyardOverlap,
    Kind::SilkscreenClearance,
    Kind::SilkscreenUnavailable,
];

fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn try_apply_cmd(session: &mut Session, command: &str, mut params: Value) -> Result<(), CommandError> {
    if !matches!(command, "project.new" | "edit.undo" | "edit.redo") {
        params["expected_revision"] = json!(session.revision());
    }
    session.apply(command, &params).map(|_| ())
}

fn apply_cmd(session: &mut Session, command: &str, params: Value) {
    try_apply_cmd(session, command, params).unwrap();
}

fn capture(session: &Session, rules: &Value) -> ClearanceQuery {
    session.clearance_query_with_rules(view(session).target, rules).unwrap()
}

fn layer_id(session: &Session, purpose: LayerPurpose, side: Side) -> Uuid {
    view(session).layers().into_iter().find(|layer| layer.purpose == purpose && layer.side == Some(side)).unwrap().id
}

/// Drain every page of the synchronous full design check using cursor pagination.
fn full_all_findings(session: &Session, rules: &super::super::rules::Effective) -> (Report, Vec<Violation>) {
    let board_view = view(session);
    let first = board_view.check_design_resolved(rules.clone(), Page::default());
    let mut all = first.violations.clone();
    let mut next = first.next.clone();
    while let Some(cursor) = next {
        let page = Page { offset: 0, after: Some(cursor), limit: MAX_LISTED, fingerprint: Some(first.fingerprint) };
        let report = board_view.check_design_resolved(rules.clone(), page);
        assert_eq!(report.stale, Some(false), "unchanged snapshot must not report stale cursor page");
        assert_eq!(report.fingerprint, first.fingerprint, "continuation page fingerprint must match first page");
        assert_eq!(report.total, first.total, "continuation page total must match first page");
        assert_eq!(report.offset, all.len(), "continuation page offset must match prior finding count");
        all.extend(report.violations);
        next = report.next;
    }
    assert_eq!(all.len(), first.total, "drained full DRC findings must equal reported total");
    (first, all)
}

/// Drain every page of a resumable `CheckJob` using bounded work steps (`budget`).
fn job_all_findings(session: &Session, rules: &Value, budget: usize) -> (Report, Vec<Violation>) {
    let target = view(session).target;
    let run_one = |extra: Option<(&super::Cursor, super::Fingerprint)>| {
        let mut params = rules.clone();
        if let Some(map) = params.as_object_mut() {
            map.insert("board".into(), json!(target.board));
            if let Some((cursor, fingerprint)) = extra {
                map.insert("after".into(), json!(cursor));
                map.insert("fingerprint".into(), json!(fingerprint.to_string()));
            }
        }
        let mut job = session.design_check_job(&params).unwrap();
        let mut steps = 0usize;
        while !job.step(budget) {
            steps += 1;
            assert!(steps < 50_000, "resumable CheckJob failed to converge");
        }
        assert!(job.completed_source().is_some_and(|done| done.is_current(session)));
        job.take_report().unwrap()
    };
    let first = run_one(None);
    let mut all = first.violations.clone();
    let mut next = first.next.clone();
    while let Some(cursor) = next {
        let report = run_one(Some((&cursor, first.fingerprint)));
        assert_eq!(report.stale, Some(false), "resumable continuation page must not be stale");
        assert_eq!(report.fingerprint, first.fingerprint);
        assert_eq!(report.offset, all.len());
        all.extend(report.violations);
        next = report.next;
    }
    assert_eq!(all.len(), first.total);
    (first, all)
}

/// Drain every page of `PlacementCheck` using `report_page` and `next` cursor pagination.
fn placement_all_findings(check: &PlacementCheck) -> Vec<Violation> {
    let first = check.report();
    let mut all = first.violations.clone();
    let mut next = first.next.clone();
    while let Some(cursor) = next {
        let page = Page { offset: 0, after: Some(cursor), limit: MAX_LISTED, fingerprint: Some(first.fingerprint) };
        let report = check.report_page(page).unwrap();
        assert_eq!(report.stale, Some(false), "placement continuation page must not be stale");
        assert_eq!(report.fingerprint, first.fingerprint, "placement continuation fingerprint must match first page");
        assert_eq!(report.total, first.total, "placement continuation total must match first page");
        assert_eq!(report.counts, first.counts, "placement continuation counts must match first page");
        assert_eq!(report.offset, all.len(), "placement continuation offset must match prior finding count");
        all.extend(report.violations);
        next = report.next;
    }
    assert_eq!(all.len(), first.total, "drained placement findings must equal reported total");
    all
}

/// Build the canonical expected first-page `Report` and complete ordered finding list for a
/// subset of `Kind`s from the drained full DRC output.
fn expected_subset(
    session: &Session,
    rules: &super::super::rules::Effective,
    full_first: &Report,
    full_all: &[Violation],
    kinds: &[Kind],
) -> (Report, Vec<Violation>) {
    let mut first_page = Findings::default();
    let mut filtered = Vec::new();
    for finding in full_all.iter().filter(|finding| kinds.contains(&finding.kind)) {
        first_page.push(finding.clone());
        filtered.push(finding.clone());
    }
    let report = first_page.finish(view(session), rules.clone(), full_first.class_rules.clone());
    (report, filtered)
}

/// Replaying sorted full findings gives the right boundary but assigns a new discovery
/// ordinal. Take only that tie-breaker from a separate check of the same family, never
/// from the report under test. Kind, position and items still come from full DRC.
fn restore_discovery_order(expected: &mut Report, boundary: &super::Cursor) {
    let super::Cursor((_, _, _, _, ordinal)) = expected.next.as_mut().unwrap();
    let super::Cursor((_, _, _, _, original)) = boundary;
    *ordinal = *original;
}

/// Compare two ordered violation slices and return a detailed diagnostic on the first difference.
fn compare_violations(label: &str, live: &[Violation], expected: &[Violation]) -> Result<(), String> {
    for (index, (actual, want)) in live.iter().zip(expected).enumerate() {
        if actual != want {
            return Err(format!("{label}: violation[{index}] differs\n  live:     {actual:?}\n  expected: {want:?}"));
        }
    }
    if live.len() != expected.len() {
        return Err(format!(
            "{label}: violation count differs (live={}, expected={})\n  first extra/missing: {:?}",
            live.len(),
            expected.len(),
            if live.len() > expected.len() { &live[expected.len()] } else { &expected[live.len()] }
        ));
    }
    Ok(())
}

/// Compare every semantic field of a live `Report` against the expected subset `Report` from full
/// DRC, returning an actionable error string on any mismatch.
fn compare_reports(label: &str, live: &Report, expected: &Report) -> Result<(), String> {
    if live.rules != expected.rules {
        return Err(format!("{label}: rules differ (live={:?}, expected={:?})", live.rules, expected.rules));
    }
    if live.hole_spacing != expected.hole_spacing {
        return Err(format!("{label}: hole_spacing differs (live={:?}, expected={:?})", live.hole_spacing, expected.hole_spacing));
    }
    if live.solder_mask != expected.solder_mask {
        return Err(format!("{label}: solder_mask differs (live={:?}, expected={:?})", live.solder_mask, expected.solder_mask));
    }
    if live.parallel_runs != expected.parallel_runs {
        return Err(format!("{label}: parallel_runs differ (live={:?}, expected={:?})", live.parallel_runs, expected.parallel_runs));
    }
    if live.sources != expected.sources {
        return Err(format!("{label}: sources differ (live={:?}, expected={:?})", live.sources, expected.sources));
    }
    if live.class_rules != expected.class_rules {
        return Err(format!("{label}: class_rules differ"));
    }
    if live.relations != expected.relations {
        return Err(format!("{label}: relations differ"));
    }
    if live.total != expected.total {
        return Err(format!("{label}: total differs (live={}, expected={})", live.total, expected.total));
    }
    if live.counts != expected.counts {
        return Err(format!("{label}: counts differ (live={:?}, expected={:?})", live.counts, expected.counts));
    }
    if live.fingerprint != expected.fingerprint {
        return Err(format!("{label}: fingerprint differs (live={}, expected={})", live.fingerprint, expected.fingerprint));
    }
    if live.offset != expected.offset || live.limit != expected.limit || live.next_offset != expected.next_offset {
        return Err(format!(
            "{label}: paging differs (live=({}, {}, {:?}), expected=({}, {}, {:?}))",
            live.offset, live.limit, live.next_offset, expected.offset, expected.limit, expected.next_offset
        ));
    }
    if live.stale != expected.stale {
        return Err(format!("{label}: stale differs (live={:?}, expected={:?})", live.stale, expected.stale));
    }
    if live.next != expected.next {
        return Err(format!("{label}: next cursor differs (live={:?}, expected={:?})", live.next, expected.next));
    }
    compare_violations(label, &live.violations, &expected.violations)
}

/// Stateful live-versus-full equivalence harness running `CopperCheck` and `PlacementCheck`
/// alongside full synchronous and resumable DRC across an edit sequence.
struct LiveHarness {
    session: Session,
    rules: Value,
    copper: Option<CopperCheck>,
    placement: PlacementCheck,
    copper_reused_steps: usize,
    placement_reused: PlacementReuse,
    seen: BTreeMap<Kind, BTreeSet<bool>>,
    steps: usize,
    prev_authorities: Option<(Option<Authority>, Authority)>,
}

// Derive support from board contents, not the checker's refusal or authority status.
fn supports_live_copper(session: &Session) -> bool {
    let board = view(session);
    board.zones().is_empty() && board.arc_tracks().is_empty() && board.teardrops().is_empty()
}

fn start_copper(session: &Session, rules: &Value, label: &str) -> Option<CopperCheck> {
    let supported = supports_live_copper(session);
    match CopperCheck::new(capture(session, rules)) {
        Ok(check) if supported => Some(check),
        Ok(_) => panic!("{label}: CopperCheck::new accepted unsupported copper"),
        Err(CommandError::Unavailable(_)) if !supported => None,
        Err(error) => panic!("{label}: unexpected CopperCheck::new error: {error:?}"),
    }
}

impl LiveHarness {
    fn new(session: Session, rules: Value) -> Self {
        let copper = start_copper(&session, &rules, "initial");
        let placement = PlacementCheck::new(capture(&session, &rules)).unwrap();
        let mut harness = Self {
            session,
            rules,
            copper,
            placement,
            copper_reused_steps: 0,
            placement_reused: PlacementReuse::default(),
            seen: BTreeMap::new(),
            steps: 0,
            prev_authorities: None,
        };
        harness.verify("initial", true, None);
        harness
    }

    /// Apply a revision-checked command (or undo/redo), update both live checkers, verify prior
    /// authorities became stale when revision advanced, and compare live against full DRC.
    fn step(&mut self, label: &str, command: &str, params: Value, check_job: bool) {
        let rev_before = self.session.revision();
        apply_cmd(&mut self.session, command, params);
        self.update_and_verify(label, rev_before, check_job);
    }

    /// Apply a command that may be legally refused (for example a random move that would join two
    /// different nets). Refusals must leave the session and both live checkers unchanged; accepted
    /// edits update and verify equivalence normally.
    fn try_step(&mut self, label: &str, command: &str, params: Value, check_job: bool) -> bool {
        let rev_before = self.session.revision();
        let history_before = (self.session.undo.len(), self.session.redo.len());
        let snap_before = self.session.snapshot().unwrap();
        match try_apply_cmd(&mut self.session, command, params) {
            Ok(()) => {
                self.update_and_verify(label, rev_before, check_job);
                true
            }
            Err(_) => {
                assert_eq!(self.session.revision(), rev_before, "{label}: refused command mutated revision");
                assert_eq!((self.session.undo.len(), self.session.redo.len()), history_before, "{label}: refused command mutated history");
                assert!(Arc::ptr_eq(&self.session.snapshot().unwrap(), &snap_before), "{label}: refused command replaced snapshot");
                assert!(self.placement.authority().is_current(&self.session), "{label}: refused command invalidated placement authority");
                false
            }
        }
    }

    /// Change request-local rule overrides at the current revision and verify live == full.
    fn set_query_rules(&mut self, label: &str, rules: Value, check_job: bool) {
        let rev_before = self.session.revision();
        self.rules = rules;
        self.update_and_verify(label, rev_before, check_job);
    }

    fn update_and_verify(&mut self, label: &str, rev_before: u64, check_job: bool) {
        self.steps += 1;
        if self.session.revision() > rev_before
            && let Some((prev_copper, prev_placement)) = &self.prev_authorities
        {
            assert!(!prev_placement.is_current(&self.session), "step {} ({label}): prior placement authority must be stale", self.steps);
            if let Some(prev_copper) = prev_copper {
                assert!(!prev_copper.is_current(&self.session), "step {} ({label}): prior copper authority must be stale", self.steps);
            }
        }

        // Update copper checker (or verify refusal preserves prior report on zones/arcs).
        let mut reuse_boundary = None;
        match &mut self.copper {
            Some(copper) => {
                let supported = supports_live_copper(&self.session);
                let copper_query = capture(&self.session, &self.rules);
                let preview = copper.preview_recheck(&copper_query);
                let prior_report = copper.report().clone();
                let prior_auth = copper.authority().clone();
                match copper.update(copper_query) {
                    Ok(()) => {
                        assert!(supported, "step {} ({label}): copper update accepted unsupported copper", self.steps);
                        if let Some(found) = preview {
                            self.copper_reused_steps += 1;
                            // Reuse emits retained findings before newly checked pairs, unlike a full scan.
                            if found.total > MAX_LISTED {
                                reuse_boundary = Some(super::Cursor(found.listed.last_key_value().unwrap().0.clone()));
                            }
                        }
                    }
                    Err(CommandError::Unavailable(_)) if !supported => {
                        assert_eq!(copper.report(), &prior_report, "step {} ({label}): refused copper update must keep prior report", self.steps);
                        assert_eq!(copper.authority().revision(), prior_auth.revision());
                        assert!(!copper.authority().is_current(&self.session));
                    }
                    Err(error) => panic!("step {} ({label}): unexpected CopperCheck::update error: {error:?}", self.steps),
                }
            }
            None => self.copper = start_copper(&self.session, &self.rules, label),
        }

        // Update placement checker.
        self.placement.update(capture(&self.session, &self.rules)).unwrap();
        let reused = self.placement.reused();
        self.placement_reused = PlacementReuse {
            courtyards: self.placement_reused.courtyards + reused.courtyards,
            inks: self.placement_reused.inks + reused.inks,
            holes: self.placement_reused.holes + reused.holes,
        };

        self.verify(label, check_job, reuse_boundary);
    }

    /// Compare live incremental results against synchronous full DRC (and optionally `CheckJob`),
    /// asserting read-only session invariance across all checks.
    fn verify(&mut self, label: &str, check_job: bool, reuse_boundary: Option<super::Cursor>) {
        let step_tag = format!("step {} ({label})", self.steps);
        let rev_before = self.session.revision();
        let history_before = (self.session.undo.len(), self.session.redo.len());
        let snap_before = self.session.snapshot().unwrap();

        assert!(self.placement.authority().is_current(&self.session), "{step_tag}: placement authority must be current");
        assert_eq!(self.placement.authority().revision(), rev_before, "{step_tag}: placement revision mismatch");

        let effective = self.placement.authority().rules().clone();
        let (full_first, full_all) = full_all_findings(&self.session, &effective);

        // 1. Placement live check vs full DRC (default page + all cursor pages).
        let (mut expected_placement_page, expected_placement_all) =
            expected_subset(&self.session, &effective, &full_first, &full_all, &PLACEMENT_KINDS);
        if expected_placement_page.next.is_some() {
            let fresh = PlacementCheck::new(capture(&self.session, &self.rules)).unwrap();
            restore_discovery_order(&mut expected_placement_page, fresh.report().next.as_ref().unwrap());
        }
        compare_reports(&format!("{step_tag} placement"), self.placement.report(), &expected_placement_page).unwrap();
        let placement_all = placement_all_findings(&self.placement);
        compare_violations(&format!("{step_tag} placement all pages"), &placement_all, &expected_placement_all).unwrap();

        // 2. A supported board must have a current copper report to compare with full DRC.
        let copper_current = self.copper.as_ref().filter(|copper| copper.authority().is_current(&self.session));
        assert_eq!(copper_current.is_some(), supports_live_copper(&self.session), "{step_tag}: unexpected copper availability");
        if let Some(copper) = copper_current {
            assert_eq!(copper.authority().revision(), rev_before, "{step_tag}: copper revision mismatch");
            let (mut expected_copper_page, _) = expected_subset(&self.session, &effective, &full_first, &full_all, &COPPER_KINDS);
            if expected_copper_page.next.is_some() {
                let boundary = reuse_boundary.unwrap_or_else(|| {
                    let fresh = CopperCheck::new(capture(&self.session, &self.rules)).unwrap();
                    fresh.report().next.clone().unwrap()
                });
                restore_discovery_order(&mut expected_copper_page, &boundary);
            }
            compare_reports(&format!("{step_tag} copper"), copper.report(), &expected_copper_page).unwrap();

            // 3. Combined live findings across all 7 live kinds vs full DRC.
            let (expected_live_page, expected_live_all) = expected_subset(&self.session, &effective, &full_first, &full_all, &LIVE_KINDS);
            let mut combined_counts = BTreeMap::new();
            for (&kind, &count) in copper.report().counts.iter().chain(&self.placement.report().counts) {
                *combined_counts.entry(kind).or_default() += count;
            }
            assert_eq!(combined_counts, expected_live_page.counts, "{step_tag}: combined live counts differ from full DRC");
            assert_eq!(
                copper.report().total + self.placement.report().total,
                expected_live_page.total,
                "{step_tag}: combined live total differs from full DRC"
            );
            if copper.report().total == copper.report().violations.len() {
                let mut combined =
                    Findings::new(Page { offset: 0, after: None, limit: (copper.report().total + placement_all.len()).max(1), fingerprint: None });
                for violation in copper.report().violations.iter().chain(&placement_all) {
                    combined.push(violation.clone());
                }
                let combined_report = combined.finish(view(&self.session), effective.clone(), full_first.class_rules.clone());
                assert_eq!(
                    combined_report.fingerprint, expected_live_page.fingerprint,
                    "{step_tag}: combined live fingerprint differs from full DRC"
                );
                compare_violations(&format!("{step_tag} combined live"), &combined_report.violations, &expected_live_all).unwrap();
            }
        }

        // 4. Optional cross-check against resumable CheckJob (budget = 16).
        if check_job {
            let (job_first, job_all) = job_all_findings(&self.session, &self.rules, 16);
            assert_eq!(job_first.fingerprint, full_first.fingerprint, "{step_tag}: CheckJob fingerprint differs from sync full");
            let (_, job_live_all) = expected_subset(&self.session, &effective, &job_first, &job_all, &LIVE_KINDS);
            let (_, sync_live_all) = expected_subset(&self.session, &effective, &full_first, &full_all, &LIVE_KINDS);
            compare_violations(&format!("{step_tag} CheckJob vs sync full live kinds"), &job_live_all, &sync_live_all).unwrap();
        }

        // 5. Record observed presence/absence for each live kind.
        for kind in PLACEMENT_KINDS {
            self.seen.entry(kind).or_default().insert(self.placement.report().counts.get(&kind).is_some_and(|&n| n > 0));
        }
        if let Some(copper) = copper_current {
            for kind in COPPER_KINDS {
                self.seen.entry(kind).or_default().insert(copper.report().counts.get(&kind).is_some_and(|&n| n > 0));
            }
        }

        // 6. Verify checking was strictly read-only.
        assert_eq!(self.session.revision(), rev_before, "{step_tag}: DRC check mutated revision");
        assert_eq!((self.session.undo.len(), self.session.redo.len()), history_before, "{step_tag}: DRC check mutated history");
        assert!(Arc::ptr_eq(&self.session.snapshot().unwrap(), &snap_before), "{step_tag}: DRC check replaced snapshot");

        self.prev_authorities = Some((self.copper.as_ref().map(|c| c.authority().clone()), self.placement.authority().clone()));
    }
}

/// Add a schematic resistor, assign `part`, optionally sync the update baseline, place the
/// footprint at `(x_nm, y_nm)`, and return its footprint ID.
fn add_part(session: &mut Session, part: &str, x_nm: i64, y_nm: i64, update_baseline: bool) -> String {
    let board = session.project().unwrap().board_target().unwrap().board;
    let schematic_x = session.project().unwrap().symbols().len() as i64 * 20 * MM;
    let before_components: BTreeSet<_> = session.project().unwrap().symbols().iter().map(|s| s.component).collect();
    apply_cmd(session, PLACE_RESISTOR, json!({"x_nm": schematic_x, "y_nm": 0}));
    let component = session.project().unwrap().symbols().iter().map(|s| s.component).find(|id| !before_components.contains(id)).unwrap();
    let component = format!("component-{component}");
    let definition = session.project().unwrap().footprint_catalog().into_iter().find(|item| item.id == part).unwrap();
    apply_cmd(
        session,
        ASSIGN_FOOTPRINT,
        json!({"board": board, "component": component, "library": definition.library, "definition": definition.id,
            "definition_revision": definition.revision, "mapping": {"1": "1", "2": "2"}}),
    );
    if update_baseline {
        apply_cmd(session, PREVIEW_UPDATE, json!({"board": board}));
        let token = session.cached_board_update().unwrap().plan_token;
        apply_cmd(session, APPLY_UPDATE, json!({"board": board, "plan_token": token}));
    }
    let before_footprints: BTreeSet<_> = view(session).footprints().map(|f| f.id).collect();
    apply_cmd(session, PLACE_ASSIGNED_FOOTPRINT, json!({"board": board, "component": component, "x_nm": x_nm, "y_nm": y_nm}));
    view(session).footprints().map(|f| f.id).find(|id| !before_footprints.contains(id)).unwrap()
}

/// Build a 2-layer board with a closed Board Outline, three through-hole headers, three 0805
/// resistors, schematic nets with an accepted baseline, and open space for tracks, vias and art.
fn rich_board_fixture(copper_layers_count: u8) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    apply_cmd(&mut session, INITIALIZE_BOARD_SETUP, json!({"board": board, "copper_layers": copper_layers_count}));
    let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply_cmd(
        &mut session,
        ADD_DRAWING,
        json!({"layer": outline_layer, "closed": true, "points": [
            {"x_nm": -20 * MM, "y_nm": -20 * MM},
            {"x_nm": 80 * MM, "y_nm": -20 * MM},
            {"x_nm": 80 * MM, "y_nm": 40 * MM},
            {"x_nm": -20 * MM, "y_nm": 40 * MM}
        ]}),
    );
    let parts = ["header-1x02-254", "resistor-0805", "header-1x02-254", "resistor-0805", "header-1x02-254", "resistor-0805"];
    for (index, part) in parts.iter().enumerate() {
        add_part(&mut session, part, index as i64 * 10 * MM, 0, false);
    }
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    apply_cmd(&mut session, CONNECT_PINS, json!({"from": {"symbol": symbols[0], "terminal": "1"}, "to": {"symbol": symbols[2], "terminal": "1"}}));
    apply_cmd(&mut session, CONNECT_PINS, json!({"from": {"symbol": symbols[0], "terminal": "2"}, "to": {"symbol": symbols[4], "terminal": "2"}}));
    apply_cmd(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board": board}));
    session
}

fn add_via_id(harness: &mut LiveHarness, label: &str, x_nm: i64, y_nm: i64, diameter_nm: i64, drill_nm: i64, check_job: bool) -> Uuid {
    let before: BTreeSet<_> = view(&harness.session).vias().iter().map(|v| v.id).collect();
    harness.step(label, ADD_VIA, json!({"at": point(x_nm, y_nm), "via_diameter_nm": diameter_nm, "via_drill_nm": drill_nm}), check_job);
    view(&harness.session).vias().iter().map(|v| v.id).find(|id| !before.contains(id)).unwrap()
}

fn add_track_ids(harness: &mut LiveHarness, label: &str, layer: Uuid, width_nm: i64, points: &[[i64; 2]], check_job: bool) -> Vec<Uuid> {
    let before: BTreeSet<_> = view(&harness.session).tracks().iter().map(|t| t.id).collect();
    let pts: Vec<_> = points.iter().map(|&[x_nm, y_nm]| point(x_nm, y_nm)).collect();
    harness.step(label, ADD_TRACKS, json!({"layer": layer, "width_nm": width_nm, "points": pts}), check_job);
    view(&harness.session).tracks().iter().map(|t| t.id).filter(|id| !before.contains(id)).collect()
}

fn add_drawing_id(harness: &mut LiveHarness, label: &str, layer: Uuid, points: &[[i64; 2]], check_job: bool) -> Uuid {
    let before: BTreeSet<_> = view(&harness.session).drawings().iter().map(|d| d.id).collect();
    let pts: Vec<_> = points.iter().map(|&[x_nm, y_nm]| point(x_nm, y_nm)).collect();
    harness.step(label, ADD_DRAWING, json!({"layer": layer, "points": pts, "closed": false, "stroke_nm": 100_000}), check_job);
    view(&harness.session).drawings().iter().map(|d| d.id).find(|id| !before.contains(id)).unwrap()
}

/// Self-test: prove the equivalence comparator rejects every class of discrepancy between live
/// and full reports (missing/extra/altered finding, point, message, items, nets, counts, total,
/// fingerprint, rules, provenance, and pagination metadata).
#[test]
fn comparator_fails_on_every_kind_of_difference() {
    let session = rich_board_fixture(2);
    let rules = json!({"hole_to_hole_nm": MM, "hole_to_copper_nm": MM / 2});
    let check = PlacementCheck::new(capture(&session, &rules)).unwrap();
    let mut base = check.report().clone();
    let sample = Violation {
        origin: Default::default(),
        kind: Kind::CourtyardOverlap,
        message: "Courtyards overlap".into(),
        at: point(1_000_000, 2_000_000),
        items: vec!["footprint-1".into(), "footprint-2".into()],
        clearance: None,
        nets: Vec::new(),
        measure: None,
    };
    base.violations.push(sample.clone());
    base.counts.insert(Kind::CourtyardOverlap, 1);
    base.total = 1;
    assert!(compare_reports("identical", &base, &base).is_ok());

    type Case = (&'static str, fn(&mut Report));
    let cases: [Case; 16] = [
        ("missing violation", |r| r.violations.clear()),
        ("extra violation", |r| {
            r.violations.push(Violation {
                origin: Default::default(),
                kind: Kind::HoleToHole,
                message: "extra".into(),
                at: point(0, 0),
                items: vec!["v1".into()],
                clearance: None,
                nets: Vec::new(),
                measure: None,
            });
        }),
        ("shifted point", |r| r.violations[0].at.x_nm += 1),
        ("changed message", |r| r.violations[0].message.push('!')),
        ("changed items", |r| r.violations[0].items.push("footprint-3".into())),
        ("changed nets", |r| {
            r.violations[0].nets.push(super::ShortNet { net: 0, name: "N1".into(), terminals: Vec::new(), pads: Vec::new(), network: None });
        }),
        ("changed kind", |r| r.violations[0].kind = Kind::Clearance),
        ("changed counts", |r| {
            r.counts.insert(Kind::CourtyardOverlap, 2);
        }),
        ("changed total", |r| r.total = 2),
        ("changed fingerprint", |r| r.fingerprint = super::Fingerprint::parse("0123456789abcdef0123456789abcdef").unwrap()),
        ("changed rules", |r| r.rules.clearance_nm += 1),
        ("changed hole_spacing", |r| r.hole_spacing.hole_to_hole_nm = Some(2 * MM)),
        ("changed sources", |r| r.sources.clear()),
        ("changed stale", |r| r.stale = Some(true)),
        ("changed offset", |r| r.offset = 1),
        ("changed next_offset", |r| r.next_offset = Some(1)),
    ];
    for (name, mutate) in cases {
        let mut altered = base.clone();
        mutate(&mut altered);
        let err = compare_reports(name, &altered, &base).expect_err(&format!("comparator must reject {name}"));
        assert!(err.contains(name), "diagnostic should name the check: {err}");
    }
}

#[test]
fn live_selection_matches_placement_and_command_before_paging() {
    let mut session = rich_board_fixture(2);
    let silk = layer_id(&session, LayerPurpose::Silkscreen, Side::Front);
    let part = view(&session).footprints().nth(1).unwrap().id;
    let pad = view(&session).footprints().next().unwrap().pads[0].center;
    apply_cmd(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":part,"x_nm":500_000,"y_nm":1_500_000,"rotation":0,"side":"front"}));
    apply_cmd(&mut session, ADD_DRAWING, json!({"layer":silk,"points":[pad,point(pad.x_nm,pad.y_nm+200_000)],"closed":false,"stroke_nm":100_000}));
    let rules = json!({"hole_to_hole_nm":3 * MM,"hole_to_copper_nm":MM});
    let expected = placement_all_findings(&PlacementCheck::new(capture(&session, &rules)).unwrap());
    for kind in [Kind::SilkscreenClearance, Kind::CourtyardOverlap, Kind::HoleToHole] {
        assert!(expected.iter().any(|v| v.kind == kind), "missing {kind:?}");
    }
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    for silkscreen in [true, false] {
        let checks = super::LiveChecks { silkscreen, holes: true, courtyards: true, ..Default::default() };
        let selected: Vec<_> =
            expected.iter().filter(|v| silkscreen || !matches!(v.kind, Kind::SilkscreenClearance | Kind::SilkscreenUnavailable)).collect();
        for limit in [1, MAX_LISTED] {
            let mut params = rules.clone();
            params["limit"] = json!(limit);
            let mut job = session.live_design_check_job(&params, checks).unwrap();
            assert!((0..50_000).any(|_| job.step(1)));
            let report = job.take_report().unwrap();
            assert_eq!(report.total, selected.len());
            assert_eq!(json!(report.violations), json!(selected.iter().take(limit).collect::<Vec<_>>()));
            params["live_checks"] = json!(checks);
            let response = session.execute(crate::CHECK_DESIGN, &params).unwrap();
            assert_eq!(response["design_check"], json!(report));
            assert_eq!(response["revision"], json!(revision));
        }
    }
    // Review filters select the same findings whether or not the other groups ran, even when no
    // selected group needs the copper that resolves net names.
    let geometry = super::super::clearance::BoardGeometry::new(view(&session));
    let names: BTreeSet<_> = geometry.items.iter().filter_map(|item| item.net.clone()).collect();
    assert!(!names.is_empty());
    let mut matched = 0;
    for (group, kinds) in [
        ("holes", json!(["hole_to_hole", "hole_to_copper"])),
        ("silkscreen", json!(["silkscreen_clearance", "silkscreen_unavailable"])),
        ("courtyards", json!(["courtyard_overlap"])),
    ] {
        for nets in [json!([]), json!(names), json!(["THIS_NET_DOES_NOT_EXIST"])] {
            let mut params = rules.clone();
            params["kinds"] = kinds.clone();
            params["nets"] = nets;
            let full = session.check_design(&params).unwrap();
            params["live_checks"] = json!({(group):true});
            let live = session.check_design(&params).unwrap();
            for field in ["filter", "violations", "counts", "total", "fingerprint"] {
                assert_eq!(live[field], full[field], "{group} {field}");
            }
            matched += usize::from(params["nets"] == json!(names) && live["total"] != 0);
        }
    }
    assert!(matched > 0, "a net filter must match at least one live finding");
    for invalid in [json!({}), json!({"holes":false}), json!({"silk":true}), json!({"outline":1}), json!([true])] {
        assert!(session.execute(crate::CHECK_DESIGN, &json!({"live_checks":invalid})).is_err());
    }
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Scripted multi-family edit sequence exercising copper clearance, courtyard overlaps,
/// silkscreen clearance, hole-to-hole, and hole-to-copper together across moves, rotations,
/// flips, drawings, via protection, via net assignments, schematic updates, board rules,
/// request-local overrides, and undo/redo.
#[test]
fn scripted_edit_sequence_matches_full_drc_across_all_live_kinds() {
    let session = rich_board_fixture(2);
    let board = session.project().unwrap().board_target().unwrap().board;
    let rules = json!({"clearance_nm": 200_000, "hole_to_hole_nm": MM, "hole_to_copper_nm": MM});
    let mut harness = LiveHarness::new(session, rules.clone());

    let front = copper_layers(&harness.session)[0];
    let front_silk = layer_id(&harness.session, LayerPurpose::Silkscreen, Side::Front);
    let front_mask = layer_id(&harness.session, LayerPurpose::Mask, Side::Front);
    let fp0 = view(&harness.session).footprints().next().unwrap().id;
    let fp1 = view(&harness.session).footprints().nth(1).unwrap().id;
    let h0_pad1 = view(&harness.session).footprints().next().unwrap().pads[0].center;
    let h0_pad2 = view(&harness.session).footprints().next().unwrap().pads[1].center;
    let h0_pad1_net = view(&harness.session).footprints().next().unwrap().pads[0].net.clone().unwrap();

    // 1. Courtyard overlap: move fp1 onto fp0's courtyard, rotate, flip to back (clears overlap), restore.
    harness.step(
        "courtyard overlap",
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint": fp1, "x_nm": 500_000, "y_nm": 1_500_000, "rotation": 0, "side": "front"}),
        true,
    );
    assert!(harness.placement.report().counts.get(&Kind::CourtyardOverlap).is_some_and(|&n| n > 0));
    harness.step(
        "courtyard rotate",
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint": fp1, "x_nm": 500_000, "y_nm": 1_500_000, "rotation": 90, "side": "front"}),
        false,
    );
    harness.step(
        "courtyard flip back",
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint": fp1, "x_nm": 500_000, "y_nm": 1_500_000, "rotation": 90, "side": "back"}),
        false,
    );
    assert_eq!(harness.placement.report().counts.get(&Kind::CourtyardOverlap), None);
    harness.step(
        "courtyard restore",
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint": fp1, "x_nm": 10 * MM, "y_nm": 0, "rotation": 0, "side": "front"}),
        false,
    );

    // 2. Silkscreen + mask drawings + via protection toggling mask openings near silkscreen.
    let silk_d = add_drawing_id(
        &mut harness,
        "add silk drawing near pad",
        front_silk,
        &[[h0_pad1.x_nm, h0_pad1.y_nm - 200_000], [h0_pad1.x_nm, h0_pad1.y_nm + 200_000]],
        false,
    );
    assert!(harness.placement.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    harness.step(
        "move silk drawing to open space",
        SET_DRAWING,
        json!({"drawing": silk_d, "points": [point(30 * MM, 15 * MM), point(32 * MM, 15 * MM)], "closed": false, "stroke_nm": 100_000}),
        false,
    );
    assert_eq!(harness.placement.report().counts.get(&Kind::SilkscreenClearance), None);

    let via_silk = add_via_id(&mut harness, "add via under silk drawing", 31 * MM, 15 * MM, 800_000, 300_000, false);
    harness.step("via open mask hits silk", SET_VIA_PROTECTION, json!({"board": board, "vias": [via_silk], "protection": "open"}), true);
    assert!(harness.placement.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    harness.step(
        "via tented top clears front silk",
        SET_VIA_PROTECTION,
        json!({"board": board, "vias": [via_silk], "protection": "tented_top"}),
        false,
    );
    assert_eq!(harness.placement.report().counts.get(&Kind::SilkscreenClearance), None);
    harness.step(
        "via tented bottom opens front mask",
        SET_VIA_PROTECTION,
        json!({"board": board, "vias": [via_silk], "protection": "tented_bottom"}),
        false,
    );
    assert!(harness.placement.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    harness.step("via fully tented clears silk", SET_VIA_PROTECTION, json!({"board": board, "vias": [via_silk], "protection": "tented"}), false);
    assert_eq!(harness.placement.report().counts.get(&Kind::SilkscreenClearance), None);

    let mask_d = add_drawing_id(&mut harness, "add mask drawing across silk", front_mask, &[[30 * MM, 15 * MM], [32 * MM, 15 * MM]], false);
    assert!(harness.placement.report().counts.get(&Kind::SilkscreenClearance).is_some_and(|&n| n > 0));
    harness.step("delete mask drawing", DELETE_DRAWING, json!({"drawing": mask_d}), false);
    harness.step("delete silk drawing", DELETE_DRAWING, json!({"drawing": silk_d}), false);
    harness.step("delete silk test via", DELETE_TRACKS, json!({"vias": [via_silk]}), false);

    // 3. Straight tracks + copper clearance + track width resize + undo/redo.
    // Route pad1 (left) higher than pad2 (right) so the two trunks do not cross.
    let t_net1 = add_track_ids(
        &mut harness,
        "route net1 trunk",
        front,
        250_000,
        &[[h0_pad1.x_nm, h0_pad1.y_nm], [h0_pad1.x_nm, 14 * MM], [12 * MM, 14 * MM]],
        false,
    );
    let t_net2 = add_track_ids(
        &mut harness,
        "route net2 trunk",
        front,
        250_000,
        &[[h0_pad2.x_nm, h0_pad2.y_nm], [h0_pad2.x_nm, 12 * MM], [12 * MM, 12 * MM]],
        false,
    );
    let t_probe = add_track_ids(&mut harness, "add clearance track", front, 250_000, &[[6 * MM, 12_350_000], [10 * MM, 12_350_000]], true);
    assert!(harness.copper.as_ref().unwrap().report().counts.get(&Kind::Clearance).is_some_and(|&n| n > 0));
    harness.step("move clearance track clear", MOVE_TRACKS, json!({"tracks": t_probe, "dx_nm": 0, "dy_nm": 650_000}), false);
    harness.step("widen clearance track", SET_TRACK_WIDTH, json!({"tracks": t_probe, "width_nm": 600_000}), false);
    harness.step("undo track widen", "edit.undo", json!({}), false);
    harness.step("redo track widen", "edit.redo", json!({}), false);
    harness.step("delete clearance track", DELETE_TRACKS, json!({"tracks": t_probe}), false);
    harness.step("delete net trunks", DELETE_TRACKS, json!({"tracks": t_net1.into_iter().chain(t_net2).collect::<Vec<_>>()}), false);

    // 4. Holes: via add near pad (HoleToHole + HoleToCopper), resize drill, assign net, delete.
    let v_hole = add_via_id(&mut harness, "add via near h0 pad1", h0_pad1.x_nm, h0_pad1.y_nm - 1_400_000, 600_000, 300_000, true);
    assert!(harness.placement.report().counts.get(&Kind::HoleToHole).is_some_and(|&n| n > 0));
    assert!(harness.placement.report().counts.get(&Kind::HoleToCopper).is_some_and(|&n| n > 0));
    harness.step("resize via drill", SET_VIA_SIZE, json!({"vias": [v_hole], "via_diameter_nm": 700_000, "via_drill_nm": 450_000}), false);

    let nets = harness.session.project().unwrap().inspect_net_registry().unwrap()["nets"].as_array().unwrap().clone();
    let same_net =
        nets.iter().find(|r| r["name"].as_str() == Some(h0_pad1_net.as_str())).map(|r| json!({"kind": "derived", "anchor": r["anchor"]})).unwrap();
    let other_net =
        nets.iter().find(|r| r["name"].as_str() != Some(h0_pad1_net.as_str())).map(|r| json!({"kind": "derived", "anchor": r["anchor"]})).unwrap();
    harness.step("assign via to same net", SET_VIA_NET, json!({"vias": [v_hole], "target": same_net}), false);
    harness.step("assign via to other net", SET_VIA_NET, json!({"vias": [v_hole], "target": other_net}), false);
    harness.step("return via to automatic net", SET_VIA_NET, json!({"vias": [v_hole], "automatic": true}), false);
    harness.step("move via to open space", MOVE_TRACKS, json!({"vias": [v_hole], "dx_nm": 0, "dy_nm": -8 * MM}), false);
    harness.step("delete hole via", DELETE_TRACKS, json!({"vias": [v_hole]}), false);

    // 5. Footprint add + schematic connectivity update + footprint delete.
    let rev_before_add = harness.session.revision();
    let added = add_part(&mut harness.session, "resistor-0805", 500_000, 1_500_000, true);
    harness.update_and_verify("add new placed footprint", rev_before_add, false);
    assert!(harness.placement.report().counts.get(&Kind::CourtyardOverlap).is_some_and(|&n| n > 0));
    harness.step("delete added footprint", DELETE_FOOTPRINTS, json!({"footprints": [added]}), false);

    // 6. Board rules (`SET_RULES`, `SET_SILKSCREEN`, zero limits) and request-local rule overrides.
    harness.set_query_rules("clear overrides before board rule edits", json!({}), false);
    let saved_defaults = view(&harness.session).effective_rules().values;
    let mut tighter = saved_defaults;
    tighter.clearance_nm = 500_000;
    harness.step(
        "save tighter board rules",
        SET_RULES,
        json!({"board": board, "rules": tighter, "hole_spacing": {"hole_to_hole_nm": 3 * MM, "hole_to_copper_nm": 2 * MM}}),
        true,
    );
    let mut zero_rules = saved_defaults;
    zero_rules.clearance_nm = 0;
    harness.step(
        "save zero clearance and hole spacing",
        SET_RULES,
        json!({"board": board, "rules": zero_rules, "hole_spacing": {"hole_to_hole_nm": 0, "hole_to_copper_nm": 0}}),
        false,
    );
    harness.set_query_rules(
        "tighten via request-local rule overrides",
        json!({"clearance_nm": 400_000, "hole_to_hole_nm": 2 * MM, "hole_to_copper_nm": 2 * MM}),
        false,
    );
    harness.set_query_rules("clear request-local overrides", json!({}), false);
    harness.step(
        "increase silkscreen pad clearance",
        SET_SILKSCREEN,
        json!({"settings": {"text_height_nm": 1_000_000, "stroke_width_nm": 150_000, "pad_clearance_nm": 2 * MM}}),
        false,
    );
    harness.step("undo silkscreen clearance", "edit.undo", json!({}), false);
    harness.step("undo zero rules", "edit.undo", json!({}), false);
    harness.step("undo tighter board rules", "edit.undo", json!({}), true);
    harness.set_query_rules("restore query rules", rules, false);

    // Move fp0 slightly to prove clean reuse on final geometry edit as well.
    harness.step("nudge fp0", SET_FOOTPRINT_TRANSFORM, json!({"footprint": fp0, "x_nm": 200_000, "y_nm": 0, "rotation": 0, "side": "front"}), false);

    for kind in [Kind::Clearance, Kind::CourtyardOverlap, Kind::SilkscreenClearance, Kind::HoleToHole, Kind::HoleToCopper] {
        assert_eq!(
            harness.seen.get(&kind),
            Some(&BTreeSet::from([false, true])),
            "{kind:?} must be observed both absent and present: {:?}",
            harness.seen
        );
    }
    assert!(harness.copper_reused_steps > 0, "CopperCheck must take its incremental reuse path during copper edits");
    assert!(
        harness.placement_reused.courtyards > 0 && harness.placement_reused.inks > 0 && harness.placement_reused.holes > 0,
        "PlacementCheck must reuse courtyards, inks and holes: {:?}",
        harness.placement_reused
    );
}

/// Multi-net copper shorts (both via-bridged and track-bridged) match full DRC and `CheckJob`
/// across remote island splits, undo/redo, and concurrent placement edits.
#[test]
fn short_bridge_split_and_undo_redo_match_full_drc() {
    let rules = json!({"clearance_nm": 200_000, "hole_to_hole_nm": MM, "hole_to_copper_nm": MM});

    // 1. Via-bridged short: delete bridge via to split island, undo, redo.
    let mut via_harness = LiveHarness::new(bridged_split(Bridge::Vias), rules.clone());
    assert!(via_harness.copper.as_ref().unwrap().report().counts.get(&Kind::Short).is_some_and(|&n| n > 0));
    let bridge_via = view(&via_harness.session).vias()[0].id;
    via_harness.step("split via short", DELETE_TRACKS, json!({"vias": [bridge_via]}), true);
    assert_eq!(via_harness.copper.as_ref().unwrap().report().counts.get(&Kind::Short), None);
    via_harness.step("undo restores via short", "edit.undo", json!({}), true);
    assert!(via_harness.copper.as_ref().unwrap().report().counts.get(&Kind::Short).is_some_and(|&n| n > 0));
    via_harness.step("redo splits via short", "edit.redo", json!({}), false);
    assert_eq!(via_harness.copper.as_ref().unwrap().report().counts.get(&Kind::Short), None);
    assert_eq!(via_harness.seen.get(&Kind::Short), Some(&BTreeSet::from([false, true])));
    assert!(via_harness.copper_reused_steps > 0, "via short split/undo/redo must reuse CopperCheck");

    // 2. Track-bridged short: delete bridge track segment, undo, redo.
    let mut track_harness = LiveHarness::new(bridged_split(Bridge::Track), rules);
    let short_finding = track_harness.copper.as_ref().unwrap().report().violations.iter().find(|f| f.kind == Kind::Short).unwrap().clone();
    let bridge_tracks: Vec<_> =
        view(&track_harness.session).tracks().iter().filter(|track| short_finding.items.contains(&track.id.to_string())).map(|t| t.id).collect();
    assert!(!bridge_tracks.is_empty());
    track_harness.step("split track short", DELETE_TRACKS, json!({"tracks": bridge_tracks}), true);
    assert_eq!(track_harness.copper.as_ref().unwrap().report().counts.get(&Kind::Short), None);
    track_harness.step("undo restores track short", "edit.undo", json!({}), false);
    assert!(track_harness.copper.as_ref().unwrap().report().counts.get(&Kind::Short).is_some_and(|&n| n > 0));
    track_harness.step("redo splits track short", "edit.redo", json!({}), false);
    assert_eq!(track_harness.copper.as_ref().unwrap().report().counts.get(&Kind::Short), None);
    assert_eq!(track_harness.seen.get(&Kind::Short), Some(&BTreeSet::from([false, true])));
}

/// Deterministic pseudorandom mixed-edit sequence interleaving footprint transforms, track and
/// via moves/resizes, via protection changes, silkscreen/mask drawing edits, and undo/redo,
/// checking live == full after every accepted step and read-only invariance on refused edits.
#[test]
fn randomized_mixed_edit_sequence_matches_full_drc_every_step() {
    let session = rich_board_fixture(2);
    let board = session.project().unwrap().board_target().unwrap().board;
    let rules = json!({"clearance_nm": 250_000, "hole_to_hole_nm": MM, "hole_to_copper_nm": MM});
    let mut harness = LiveHarness::new(session, rules);

    let front = copper_layers(&harness.session)[0];
    let back = copper_layers(&harness.session)[1];
    let front_silk = layer_id(&harness.session, LayerPurpose::Silkscreen, Side::Front);
    let front_mask = layer_id(&harness.session, LayerPurpose::Mask, Side::Front);

    let t1 = add_track_ids(&mut harness, "seed track 1", front, 250_000, &[[0, 4 * MM], [12 * MM, 4 * MM]], false)[0];
    let t2 = add_track_ids(&mut harness, "seed track 2", front, 250_000, &[[0, 5 * MM], [12 * MM, 5 * MM]], false)[0];
    let t3 = add_track_ids(&mut harness, "seed track 3", back, 250_000, &[[2 * MM, -4 * MM], [14 * MM, -4 * MM]], false)[0];
    let v1 = add_via_id(&mut harness, "seed via 1", 4 * MM, 4 * MM, 600_000, 300_000, false);
    let v2 = add_via_id(&mut harness, "seed via 2", 4 * MM, 5 * MM, 600_000, 300_000, false);
    let silk_d = add_drawing_id(&mut harness, "seed silk drawing", front_silk, &[[4 * MM, 4 * MM], [6 * MM, 4 * MM]], false);
    let mask_d = add_drawing_id(&mut harness, "seed mask drawing", front_mask, &[[4 * MM, 4 * MM], [6 * MM, 4 * MM]], false);

    let footprints: Vec<String> = view(&harness.session).footprints().map(|f| f.id).collect();
    let tracks = [t1, t2, t3];
    let vias = [v1, v2];
    let protections = ["open", "tented", "tented_top", "tented_bottom"];

    let mut seed = 0x9e37_79b9_u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 8
    };

    let mut accepted = 0_usize;
    for step in 0..120 {
        let action = next() % 12;
        let check_job = step % 30 == 29;
        let ok = match action {
            // Move/rotate/flip a footprint inside a crowded 16 x 8 mm box.
            0..=3 => {
                let fp = &footprints[next() as usize % footprints.len()];
                let x = i64::from(next() % 33) * MM / 2;
                let y = i64::from(next() % 17) * MM / 2 - 4 * MM;
                let rot = [0, 90, 180, 270, 45][next() as usize % 5];
                let side = if next() % 5 == 0 { "back" } else { "front" };
                harness.try_step(
                    &format!("rand[{step}] footprint {fp}"),
                    SET_FOOTPRINT_TRANSFORM,
                    json!({"footprint": fp, "x_nm": x, "y_nm": y, "rotation": rot, "side": side}),
                    check_job,
                )
            }
            // Move a track.
            4..=6 => {
                let track = tracks[next() as usize % tracks.len()];
                if view(&harness.session).tracks().iter().any(|t| t.id == track) {
                    let dx = (i64::from(next() % 7) - 3) * 300_000;
                    let dy = (i64::from(next() % 7) - 3) * 300_000;
                    if dx != 0 || dy != 0 {
                        harness.try_step(
                            &format!("rand[{step}] move track"),
                            MOVE_TRACKS,
                            json!({"tracks": [track], "dx_nm": dx, "dy_nm": dy}),
                            check_job,
                        )
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            // Move or resize a via, or toggle its solder-mask protection.
            7..=8 => {
                let via = vias[next() as usize % vias.len()];
                if view(&harness.session).vias().iter().any(|v| v.id == via) {
                    if next() % 3 == 0 {
                        let prot = protections[next() as usize % protections.len()];
                        harness.try_step(
                            &format!("rand[{step}] via protection {prot}"),
                            SET_VIA_PROTECTION,
                            json!({"board": board, "vias": [via], "protection": prot}),
                            check_job,
                        )
                    } else if next() % 2 == 0 {
                        let drill = 250_000 + i64::from(next() % 4) * 50_000;
                        let diam = drill + 300_000 + i64::from(next() % 3) * 50_000;
                        harness.try_step(
                            &format!("rand[{step}] resize via"),
                            SET_VIA_SIZE,
                            json!({"vias": [via], "via_diameter_nm": diam, "via_drill_nm": drill}),
                            check_job,
                        )
                    } else {
                        let dx = (i64::from(next() % 9) - 4) * 400_000;
                        let dy = (i64::from(next() % 9) - 4) * 400_000;
                        if dx != 0 || dy != 0 {
                            harness.try_step(
                                &format!("rand[{step}] move via"),
                                MOVE_TRACKS,
                                json!({"vias": [via], "dx_nm": dx, "dy_nm": dy}),
                                check_job,
                            )
                        } else {
                            false
                        }
                    }
                } else {
                    false
                }
            }
            // Move silkscreen or mask drawing.
            9..=10 => {
                let drawing = if next() % 2 == 0 { silk_d } else { mask_d };
                let x = i64::from(next() % 20) * MM;
                let y = i64::from(next() % 11) * MM - 5 * MM;
                harness.try_step(
                    &format!("rand[{step}] move drawing"),
                    SET_DRAWING,
                    json!({"drawing": drawing, "points": [point(x, y), point(x + 2 * MM, y)], "closed": false, "stroke_nm": 100_000}),
                    check_job,
                )
            }
            // Undo or redo when available.
            _ => {
                if next() % 2 == 0 && !harness.session.undo.is_empty() {
                    harness.try_step(&format!("rand[{step}] undo"), "edit.undo", json!({}), check_job)
                } else if !harness.session.redo.is_empty() {
                    harness.try_step(&format!("rand[{step}] redo"), "edit.redo", json!({}), check_job)
                } else {
                    false
                }
            }
        };
        if ok {
            accepted += 1;
        }
    }
    assert!(accepted >= 60, "randomized sequence should apply at least 60 accepted edits, got {accepted}");

    for kind in [Kind::CourtyardOverlap, Kind::SilkscreenClearance, Kind::HoleToHole, Kind::HoleToCopper] {
        assert_eq!(
            harness.seen.get(&kind),
            Some(&BTreeSet::from([false, true])),
            "{kind:?} should appear and clear in randomized sequence: {:?}",
            harness.seen
        );
    }
    assert!(harness.copper_reused_steps > 0, "randomized sequence must exercise CopperCheck reuse");
    assert!(
        harness.placement_reused.courtyards > 0 && harness.placement_reused.inks > 0 && harness.placement_reused.holes > 0,
        "randomized sequence must exercise PlacementCheck reuse: {:?}",
        harness.placement_reused
    );
}

/// Uninitialized board setup produces `Kind::SilkscreenUnavailable`; initializing setup clears
/// it and undo/redo across the setup transition matches full DRC at every step.
#[test]
fn silkscreen_unavailable_and_setup_transition_match_full_drc() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    let fp = add_part(&mut session, "resistor-0805", 0, 0, false);

    let mut harness = LiveHarness::new(session, json!({}));
    assert!(harness.placement.report().counts.get(&Kind::SilkscreenUnavailable).is_some_and(|&n| n > 0));
    harness.step(
        "move footprint before setup",
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint": fp, "x_nm": 4 * MM, "y_nm": 0, "rotation": 90, "side": "front"}),
        false,
    );
    harness.step("initialize setup", INITIALIZE_BOARD_SETUP, json!({"board": board, "copper_layers": 2, "resolve_existing_footprints": true}), true);
    assert_eq!(harness.placement.report().counts.get(&Kind::SilkscreenUnavailable), None);
    harness.step("undo setup restores unavailable", "edit.undo", json!({}), false);
    assert!(harness.placement.report().counts.get(&Kind::SilkscreenUnavailable).is_some_and(|&n| n > 0));
    harness.step("redo setup clears unavailable", "edit.redo", json!({}), true);
    assert_eq!(harness.placement.report().counts.get(&Kind::SilkscreenUnavailable), None);
    assert_eq!(harness.seen.get(&Kind::SilkscreenUnavailable), Some(&BTreeSet::from([false, true])));
}

/// Four-layer board with inner-layer copper interacting with through-hole drills and per-net
/// class rules: inner-layer tracks trigger `HoleToCopper` and inner-layer `Clearance`, net-class
/// rule edits update live checks cleanly, and unaffected courtyards/silkscreen stay reused.
#[test]
fn four_layer_inner_copper_and_net_classes_match_full_drc() {
    let session = rich_board_fixture(4);
    let layers: Vec<_> = view(&session).setup().unwrap().copper_stack().map(|facts| facts.layer).collect();
    assert_eq!(layers.len(), 4);
    let inner = layers[1];
    let rules = json!({"clearance_nm": 200_000, "hole_to_hole_nm": MM, "hole_to_copper_nm": MM});
    let mut harness = LiveHarness::new(session, rules);

    let h0_pad1 = view(&harness.session).footprints().next().unwrap().pads[0].center;
    let t_inner = add_track_ids(
        &mut harness,
        "add inner track near through-hole",
        inner,
        250_000,
        &[[h0_pad1.x_nm, h0_pad1.y_nm + 1_200_000], [h0_pad1.x_nm + 6 * MM, h0_pad1.y_nm + 1_200_000]],
        true,
    );
    assert!(harness.placement.report().counts.get(&Kind::HoleToCopper).is_some_and(|&n| n > 0));
    assert!(harness.placement.reused().courtyards > 0 && harness.placement.reused().inks > 0);

    let t_inner_2 = add_track_ids(
        &mut harness,
        "add second inner track violating clearance",
        inner,
        250_000,
        &[[h0_pad1.x_nm, h0_pad1.y_nm + 1_550_000], [h0_pad1.x_nm + 6 * MM, h0_pad1.y_nm + 1_550_000]],
        false,
    );
    assert!(harness.copper.as_ref().unwrap().report().counts.get(&Kind::Clearance).is_some_and(|&n| n > 0));
    harness.step("move second inner track away", MOVE_TRACKS, json!({"tracks": t_inner_2, "dx_nm": 0, "dy_nm": 2 * MM}), false);

    // Create a net class with a stricter clearance, assign it to component 0 pin 1, then update it.
    let before_classes: BTreeSet<_> = harness.session.project().unwrap().net_classes().definitions.iter().map(|c| c.id).collect();
    harness.step("create Power net class", net_classes::CREATE, json!({"name": "Power", "rules": {"clearance_nm": 600_000}}), false);
    let power = harness.session.project().unwrap().net_classes().definitions.iter().find(|c| !before_classes.contains(&c.id)).unwrap().id;
    let project = harness.session.project().unwrap();
    let comp0 = *project.components.keys().next().unwrap();
    let anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: comp0,
        terminal: "1".into(),
    };
    harness.step(
        "assign Power class to net 1",
        crate::nets::SET_CLASSES,
        json!({"target": ClassTarget::Derived { anchor }, "classes": [power]}),
        true,
    );
    harness.step(
        "update Power class clearance",
        net_classes::UPDATE,
        json!({"class": power, "name": "Power", "rules": {"clearance_nm": 900_000}}),
        true,
    );
    harness.step("move inner track clear of pad", MOVE_TRACKS, json!({"tracks": t_inner, "dx_nm": 0, "dy_nm": 5 * MM}), false);
    harness.step("undo inner track move", "edit.undo", json!({}), false);
}

/// Adding a zone or circular arc causes `CopperCheck` to refuse without corrupting its prior
/// report while `PlacementCheck` continues updating incrementally (including arc `HoleToCopper`),
/// and removing the zone/arc restores full combined live equivalence.
#[test]
fn zones_and_circular_arcs_keep_placement_live_and_preserve_copper_on_refusal() {
    let session = rich_board_fixture(2);
    let board = session.project().unwrap().board_target().unwrap().board;
    let front = copper_layers(&session)[0];
    let rules = json!({"clearance_nm": 200_000, "hole_to_hole_nm": MM, "hole_to_copper_nm": MM});
    let mut harness = LiveHarness::new(session, rules);

    let registry = harness.session.project().unwrap().inspect_net_registry().unwrap();
    let anchor = registry["nets"][0]["anchor"].clone();
    let fp1 = view(&harness.session).footprints().nth(1).unwrap().id;
    let h0_pad1 = view(&harness.session).footprints().next().unwrap().pads[0].center;

    // 1. Add a copper zone: CopperCheck refuses and keeps its prior report; PlacementCheck stays live.
    harness.step(
        "add copper zone",
        ADD_ZONE,
        json!({"board": board, "target": {"kind": "derived", "anchor": anchor}, "layer": front, "points": [
            point(40 * MM, 10 * MM), point(50 * MM, 10 * MM), point(50 * MM, 20 * MM), point(40 * MM, 20 * MM)
        ]}),
        false,
    );
    assert!(!harness.copper.as_ref().unwrap().authority().is_current(&harness.session));
    harness.step(
        "move footprint while zone present",
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint": fp1, "x_nm": 500_000, "y_nm": 0, "rotation": 0, "side": "front"}),
        true,
    );
    assert!(harness.placement.report().counts.get(&Kind::CourtyardOverlap).is_some_and(|&n| n > 0));
    harness.step(
        "restore footprint while zone present",
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint": fp1, "x_nm": 10 * MM, "y_nm": 0, "rotation": 0, "side": "front"}),
        false,
    );
    harness.step("undo restore", "edit.undo", json!({}), false);
    harness.step("undo move", "edit.undo", json!({}), false);
    harness.step("undo zone restores copper live", "edit.undo", json!({}), true);
    assert!(harness.copper.as_ref().unwrap().authority().is_current(&harness.session));

    // 2. Add a circular arc track near h0_pad1 (arc HoleToCopper): CopperCheck refuses, PlacementCheck matches full!
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c_0004),
        layer: front,
        width_nm: 250_000,
        center: point(h0_pad1.x_nm, h0_pad1.y_nm + 5 * MM),
        start: point(h0_pad1.x_nm + 3_700_000, h0_pad1.y_nm + 5 * MM),
        end: point(h0_pad1.x_nm, h0_pad1.y_nm + 1_300_000),
        direction: Direction::Clockwise,
    };
    harness.step("add circular arc near through-hole", SET_ARCS, json!({"board": board, "arcs": [arc]}), true);
    assert!(!harness.copper.as_ref().unwrap().authority().is_current(&harness.session));
    assert!(harness.placement.report().counts.get(&Kind::HoleToCopper).is_some_and(|&n| n > 0));
    harness.step(
        "move footprint while arc present",
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint": fp1, "x_nm": 500_000, "y_nm": 0, "rotation": 0, "side": "front"}),
        false,
    );
    harness.step("remove circular arc restores copper live", SET_ARCS, json!({"board": board, "arcs": []}), true);
    assert!(harness.copper.as_ref().unwrap().authority().is_current(&harness.session));
}

/// When findings exceed `MAX_LISTED` (1,000) for both copper clearance and placement hole spacing,
/// live pagination (`PlacementCheck::report_page`), first-page totals/fingerprints, and recovery
/// across edits that cross below 1,000 match full DRC drained across all pages.
#[test]
fn over_cap_multi_page_live_results_match_full_drc_across_edits() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    apply_cmd(&mut session, INITIALIZE_BOARD_SETUP, json!({"board": board, "copper_layers": 2}));

    // 47 vias in a compact cluster produce 47 * 46 / 2 = 1,081 pairs (> MAX_LISTED = 1,000)
    // for both copper clearance and hole-to-hole spacing.
    let mut vias = Vec::with_capacity(47);
    for index in 0..47_i64 {
        let x = (index % 8) * 500_000;
        let y = (index / 8) * 500_000;
        let before: BTreeSet<_> = view(&session).vias().iter().map(|v| v.id).collect();
        apply_cmd(&mut session, ADD_VIA, json!({"at": point(x, y), "via_diameter_nm": 400_000, "via_drill_nm": 200_000}));
        vias.push(view(&session).vias().iter().map(|v| v.id).find(|id| !before.contains(id)).unwrap());
    }
    let rules = json!({"clearance_nm": 5 * MM, "hole_to_hole_nm": 5 * MM});
    let mut harness = LiveHarness::new(session, rules);
    assert_eq!(harness.copper.as_ref().unwrap().report().total, 1_081);
    assert_eq!(harness.copper.as_ref().unwrap().report().violations.len(), MAX_LISTED);
    assert_eq!(harness.placement.report().total, 1_081);
    assert_eq!(harness.placement.report().violations.len(), MAX_LISTED);
    // A present cursor can still point one finding too early. Change only that key.
    let first = harness.placement.report();
    let shorter = harness.placement.report_page(Page { limit: MAX_LISTED - 1, ..Page::default() }).unwrap();
    assert!(first.next.is_some() && shorter.next.is_some());
    assert_ne!(first.next, shorter.next);
    let mut altered = first.clone();
    altered.next = shorter.next;
    let err = compare_reports("wrong continuation", &altered, first).expect_err("must reject a different cursor key");
    assert!(err.contains("next cursor differs"), "{err}");

    // Edit while above cap (delete 1 via -> 46 * 45 / 2 = 1,035, still > 1,000).
    harness.step("delete one via above cap", DELETE_TRACKS, json!({"vias": [vias[46]]}), false);
    assert_eq!(harness.copper.as_ref().unwrap().report().total, 1_035);
    assert_eq!(harness.placement.report().total, 1_035);

    // Delete 3 more vias -> 43 * 42 / 2 = 903 (< MAX_LISTED), recovering full unpaginated listing.
    harness.step("delete three vias below cap", DELETE_TRACKS, json!({"vias": &vias[43..46]}), true);
    assert_eq!(harness.copper.as_ref().unwrap().report().total, 903);
    assert_eq!(harness.copper.as_ref().unwrap().report().violations.len(), 903);
    assert_eq!(harness.placement.report().total, 903);
    assert_eq!(harness.placement.report().violations.len(), 903);
    assert!(harness.placement.report().next.is_none());

    // Undo back above 1,000 and verify pagination equivalence still holds.
    harness.step("undo back above cap", "edit.undo", json!({}), false);
    assert_eq!(harness.copper.as_ref().unwrap().report().total, 1_035);
    assert_eq!(harness.placement.report().total, 1_035);
}

/// Cross-check live equivalence against tiny-budget resumable `CheckJob` stepping, and verify
/// foreign-session, stale-revision, and projection updates are refused by both live checkers
/// without altering their cached reports or authorities.
#[test]
fn resumable_check_job_and_refusals_preserve_live_equivalence() {
    let session = routed_fixture();
    let target = view(&session).target;
    let rules = json!({"clearance_nm": 200_000, "hole_to_hole_nm": MM, "hole_to_copper_nm": MM});
    let mut harness = LiveHarness::new(session, rules.clone());

    let front = copper_layers(&harness.session)[0];
    let via = add_via_id(&mut harness, "add via on routed fixture", 82 * MM, 80 * MM, 600_000, 300_000, true);
    let track = add_track_ids(&mut harness, "add track near via", front, 250_000, &[[80 * MM, 80_500_000], [84 * MM, 80_500_000]], true);
    let old_query_copper = capture(&harness.session, &rules);
    let old_query_placement = capture(&harness.session, &rules);
    harness.step("move track", MOVE_TRACKS, json!({"tracks": track, "dx_nm": 0, "dy_nm": 400_000}), true);

    // Check tiny-budget CheckJob (budget = 5) matches live findings identically.
    let effective = harness.placement.authority().rules().clone();
    let (job_first, job_all) = job_all_findings(&harness.session, &rules, 5);
    let (expected_copper, _) = expected_subset(&harness.session, &effective, &job_first, &job_all, &COPPER_KINDS);
    let (expected_placement, _) = expected_subset(&harness.session, &effective, &job_first, &job_all, &PLACEMENT_KINDS);
    compare_reports("tiny-budget job copper", harness.copper.as_ref().unwrap().report(), &expected_copper).unwrap();
    compare_reports("tiny-budget job placement", harness.placement.report(), &expected_placement).unwrap();

    // Refused updates (older revision, foreign session, disposable projection) keep reports intact.
    let saved_copper = harness.copper.as_ref().unwrap().report().clone();
    let saved_placement = harness.placement.report().clone();
    assert!(harness.copper.as_mut().unwrap().update(old_query_copper).is_err());
    assert!(harness.placement.update(old_query_placement).is_err());

    let foreign = routed_fixture();
    assert!(harness.copper.as_mut().unwrap().update(capture(&foreign, &rules)).is_err());
    assert!(harness.placement.update(capture(&foreign, &rules)).is_err());

    let proj_copper = capture(&harness.session, &rules).with_objects(Vec::new()).unwrap();
    let proj_placement = capture(&harness.session, &rules).with_objects(Vec::new()).unwrap();
    assert!(harness.copper.as_mut().unwrap().update(proj_copper).is_err());
    assert!(harness.placement.update(proj_placement).is_err());

    assert_eq!(harness.copper.as_ref().unwrap().report(), &saved_copper);
    assert_eq!(harness.placement.report(), &saved_placement);
    assert!(harness.copper.as_ref().unwrap().authority().is_current(&harness.session));
    assert!(harness.placement.authority().is_current(&harness.session));
    assert_eq!(view(&harness.session).target, target);

    // Final edit + undo after refusals still match full DRC and CheckJob.
    harness.step("delete via after refusals", DELETE_TRACKS, json!({"vias": [via]}), true);
    harness.step("undo via delete", "edit.undo", json!({}), true);
}
