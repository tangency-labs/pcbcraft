//! Read-only pre-route checks reporting conditions that prevent or impede routing.
//!
//! All checks consume the shared rule resolver (`board::class_rules`) and resolved pad contours
//! (`board::geometry::Contour`), never reading class files directly. Checking never mutates the
//! board, leaves undo untouched and never blocks routing commands.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    class_rules::NetRules,
    geometry::Contour,
    view::{BoardTarget, BoardView, CopperLayers},
};
use crate::{
    CommandError, Session,
    schematic::{MAX_CENTER_NM, Point},
};

mod enclosure;

#[cfg(test)]
mod tests;

/// Read-only command returning the pre-route check catalogue report without editing the board.
pub const PREROUTE_CHECK: &str = "pcb.preroute_check";

/// Checks in the pre-route catalogue that require unlanded rule-model extensions.
pub const BLOCKED_CHECKS: &[&str] = &[
    "net.width_exceeds_layer_max (per-layer maximum track width rules are not yet supported)",
    "Local convex pad enclosures only; nonconvex or analytic lands, traces, via obstacles and global pathfinding are not checked",
    "pad.layer_enclosed: multi-layer via escapes inside a barrier (including between differing per-layer barriers) are not checked for legality; a warning does not establish via feasibility",
];

/// Finding severity reported by `pcb.preroute_check`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

/// Per-severity totals for a [`PrerouteReport`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeverityCounts {
    pub error: usize,
    pub warning: usize,
    pub info: usize,
    pub total: usize,
}

impl SeverityCounts {
    /// Count one finding into its severity bucket and the total.
    fn record(&mut self, severity: Severity) {
        match severity {
            Severity::Error => self.error += 1,
            Severity::Warning => self.warning += 1,
            Severity::Info => self.info += 1,
        }
        self.total += 1;
    }
}

/// One pre-route finding aligned with future finding-schema fields (rule id, severity, object ids,
/// measured/required nanometres).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub rule_id: String,
    pub severity: Severity,
    pub object_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearance_nm: Option<i64>,
    pub message: String,
}

/// Complete read-only report returned by `pcb.preroute_check` and `pcbcraft-cli preroute-check`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrerouteReport {
    pub board: BoardTarget,
    pub revision: u64,
    pub counts: SeverityCounts,
    pub findings: Vec<Finding>,
    pub truncated: bool,
    pub blocked_checks: Vec<String>,
}

impl PrerouteReport {
    /// True when the report contains zero findings across all severities.
    pub fn is_clean(&self) -> bool {
        self.counts.total == 0
    }

    /// Encode this report as pretty-printed JSON for CLI and diagnostic callers.
    pub fn to_json_pretty(&self) -> Result<String, CommandError> {
        serde_json::to_string_pretty(self).map_err(|error| CommandError::Unavailable(format!("failed to serialize preroute report: {error}")))
    }
}

/// Resolved pad geometry and effective class dimensions used during reachability and grid checks.
struct CheckedPad {
    object_id: String,
    center: Point,
    lands: Vec<(Uuid, Contour)>,
    net: Option<String>,
    membership: Option<usize>,
    width_nm: i64,
    clearance_nm: i64,
    min_via_nm: i64,
}

const MAX_LISTED: usize = 1000;
const MAX_LANDS: usize = 32_768;

fn barrel_contour(pad: &super::view::PadView) -> Option<Contour> {
    if let Some(slot) = pad.plated_slot {
        return Some(slot.contour());
    }
    let drill = pad.drill_nm.filter(|&drill| drill > 0)?;
    Some(Contour::capsule(pad.center, pad.center, drill as f64 / 2.))
}

fn resolved_lands(pad: &super::view::PadView) -> Vec<(Uuid, Contour)> {
    let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { return Vec::new() };
    let barrel = barrel_contour(pad);
    layers
        .iter()
        .filter_map(|&layer| pad.copper_land_on(layer).map(|land| land.contour()).or_else(|| barrel.clone()).map(|contour| (layer, contour)))
        .collect()
}

fn collect_checked_pads(view: BoardView<'_>) -> Result<Vec<CheckedPad>, CommandError> {
    let effective = view.effective_rules();
    let net_rules = NetRules::new(view, effective.clone())?;
    let mut pads = Vec::new();
    let mut remaining = MAX_LANDS;
    for footprint in view.footprints() {
        if let Some(reason) = footprint.pad_copper_error {
            return Err(CommandError::Unavailable(reason));
        }
        for pad in footprint.pads {
            if pad.copper_layers.is_none() {
                continue; // Legacy centre-only marker, not a physical pad.
            }
            let lands = resolved_lands(&pad);
            // A physical centre without configured copper still takes one slot for the grid check.
            remaining = remaining
                .checked_sub(lands.len().max(1))
                .ok_or_else(|| CommandError::Unavailable(format!("pre-route check exceeds {MAX_LANDS} copper lands or unconfigured pads")))?;
            let applied = match (&net_rules, pad.net_membership) {
                (Some(resolver), Some(member)) => resolver.resolve(view.project(), &[member])?,
                _ => None,
            };
            let hard = applied.map_or(effective.values, |policy| policy.hard_values(effective.values));
            pads.push(CheckedPad {
                object_id: format!("{}:{}", footprint.id, pad.number),
                center: pad.center,
                lands,
                net: pad.net,
                membership: pad.net_membership,
                width_nm: hard.min_track_width_nm.max(super::track::MIN_WIDTH_NM),
                clearance_nm: hard.clearance_nm,
                min_via_nm: hard.min_via_diameter_nm.max(hard.min_via_drill_nm + (2 * hard.min_annular_ring_nm).max(1)),
            });
        }
    }
    Ok(pads)
}

/// Distance from `coord` to the nearest multiple of positive `grid_nm`.
fn grid_offset(coord: i64, grid_nm: i64) -> i64 {
    let rem = coord.rem_euclid(grid_nm);
    rem.min(grid_nm - rem)
}

/// Check `pad.off_grid` when a positive routing grid is explicitly supplied.
fn check_off_grid_pads(pads: &[CheckedPad], grid_nm: i64, findings: &mut Vec<Finding>) {
    for pad in pads {
        let offset = grid_offset(pad.center.x_nm, grid_nm).max(grid_offset(pad.center.y_nm, grid_nm));
        if offset > 0 {
            findings.push(Finding {
                rule_id: "pad.off_grid".to_owned(),
                severity: Severity::Info,
                object_ids: vec![pad.object_id.clone()],
                net: pad.net.clone(),
                measured_nm: Some(offset),
                required_nm: Some(grid_nm),
                width_nm: None,
                clearance_nm: None,
                message: format!("Pad {} center is {} nm off the {} nm routing grid.", pad.object_id, offset, grid_nm),
            });
        }
    }
}

/// Evaluate all enabled pre-route checks on a single immutable board view.
pub fn evaluate_preroute(view: BoardView<'_>, revision: u64, grid_nm: Option<i64>) -> Result<PrerouteReport, CommandError> {
    if grid_nm.is_some_and(|grid| !(1..=MAX_CENTER_NM).contains(&grid)) {
        return Err(CommandError::InvalidParams(format!("grid_nm must be from 1 to {MAX_CENTER_NM} nanometers")));
    }
    let mut findings = Vec::new();
    let outline = view.outline_edges();
    if outline.polygons.is_empty() {
        findings.push(Finding {
            rule_id: "board.no_outline".to_owned(),
            severity: Severity::Error,
            object_ids: vec![format!("board-{}", view.target.board)],
            net: None,
            measured_nm: None,
            required_nm: None,
            width_nm: None,
            clearance_nm: None,
            message: "Board has no closed Board Outline or routing keep-in.".to_owned(),
        });
    }

    let mut pads = collect_checked_pads(view)?;
    if let Some(grid) = grid_nm {
        check_off_grid_pads(&pads, grid, &mut findings);
    }
    pads.retain(|pad| !pad.lands.is_empty());
    let copper_layers = view.layers().iter().filter(|layer| layer.purpose == super::setup::LayerPurpose::Copper).count();
    enclosure::check(&pads, copper_layers, &mut findings)?;

    Ok(finish_report(view.target, revision, findings))
}

fn finish_report(board: BoardTarget, revision: u64, mut findings: Vec<Finding>) -> PrerouteReport {
    // Sort deterministically by severity, rule id, and object ids.
    findings.sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.rule_id.cmp(&b.rule_id)).then_with(|| a.object_ids.cmp(&b.object_ids)));
    let mut counts = SeverityCounts::default();
    for finding in &findings {
        counts.record(finding.severity);
    }

    findings.truncate(MAX_LISTED);
    PrerouteReport {
        truncated: counts.total > findings.len(),
        board,
        revision,
        counts,
        findings,
        blocked_checks: BLOCKED_CHECKS.iter().map(|entry| (*entry).to_owned()).collect(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandParams {
    #[serde(default)]
    board: Option<String>,
    #[serde(default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    grid_nm: Option<i64>,
}

impl Session {
    /// Run all enabled pre-route checks on the addressed board without modifying state or history.
    pub fn preroute_check(&self, board: Option<&str>, expected_revision: Option<u64>, grid_nm: Option<i64>) -> Result<PrerouteReport, CommandError> {
        if let Some(expected) = expected_revision
            && expected != self.revision()
        {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        let project = self.open_project()?;
        let target = project.resolve_board(board)?;
        let view = project.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        evaluate_preroute(view, self.revision(), grid_nm)
    }

    /// Execute read-only `pcb.preroute_check` command for engine and MCP callers.
    pub(crate) fn board_preroute_check(&self, params: &Value) -> Result<Value, CommandError> {
        let params = if params.is_null() { json!({}) } else { params.clone() };
        let parsed: CommandParams =
            serde_json::from_value(params).map_err(|error| CommandError::InvalidParams(format!("invalid preroute check parameters: {error}")))?;
        let report = self.preroute_check(parsed.board.as_deref(), parsed.expected_revision, parsed.grid_nm)?;
        Ok(json!({
            "revision": self.revision(),
            "preroute_check": report,
        }))
    }
}
