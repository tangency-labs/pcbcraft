//! Read-only pre-route checks reporting conditions that prevent or impede routing.
//!
//! All checks consume the shared rule resolver (`board::class_rules`) and resolved pad contours
//! (`board::geometry::Contour`), never reading class files directly. Checking never mutates the
//! board, leaves undo untouched and never blocks routing commands.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    class_rules::NetRules,
    geometry::Contour,
    view::{BoardTarget, BoardView, CopperLayers},
};
use crate::{CommandError, Session, net_classes, schematic::Point};

#[cfg(test)]
mod tests;

/// Read-only command returning the pre-route check catalogue report without editing the board.
pub const PREROUTE_CHECK: &str = "pcb.preroute_check";

/// Checks in the OP-5237 catalogue currently blocked on unlanded per-layer width limits (`rules-09`).
pub const BLOCKED_CHECKS: &[&str] = &["net.width_exceeds_layer_max (blocked on unlanded rules-09 per-layer maximum width)"];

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
    contour: Contour,
    bounds: [f64; 4],
    layers: Vec<Uuid>,
    net: Option<String>,
    width_nm: i64,
    clearance_nm: i64,
}

/// Test whether two layer lists share at least one copper layer.
fn layers_overlap(left: &[Uuid], right: &[Uuid]) -> bool {
    left.iter().any(|layer| right.contains(layer))
}

/// Collect physical pads with their resolved contours and shared-resolver `(width_nm, clearance_nm)`.
fn collect_checked_pads(view: BoardView<'_>) -> Result<Vec<CheckedPad>, CommandError> {
    let project = view.project();
    let effective = view.effective_rules();
    let net_rules = NetRules::new(view, effective.clone())?;
    let accepted = project.board.baseline.as_ref().map(|baseline| baseline.terminal_net_index());
    let graph = accepted.is_none().then(|| project.electrical_connectivity());

    let mut pad_memberships: BTreeMap<(String, String), usize> = BTreeMap::new();
    for footprint in project.board.footprints() {
        let fp_id = format!("footprint-{}", footprint.id);
        for (pad_number, pin) in footprint.terminals_by_pad() {
            let membership = if let Some(accepted) = &accepted {
                accepted.get(&(footprint.component, pin)).copied()
            } else {
                project.component_terminal(footprint.component, pin).and_then(|terminal| graph.as_ref()?.net_index_for(terminal))
            };
            if let Some(member) = membership {
                pad_memberships.insert((fp_id.clone(), pad_number.to_owned()), member);
            }
        }
    }

    let mut pads = Vec::new();
    for footprint in view.footprints() {
        for pad in footprint.pads {
            // Unconfigured boards have no physical layer UUIDs to compare.
            let (Some(corners), Some(CopperLayers::Resolved { layers, .. })) = (pad.copper, pad.copper_layers) else {
                continue;
            };
            if layers.is_empty() {
                continue;
            }
            let applied = match (&net_rules, pad_memberships.get(&(footprint.id.clone(), pad.number.clone()))) {
                (Some(resolver), Some(&member)) => resolver.resolve(project, &[member])?,
                _ => None,
            };
            let (width_nm, clearance_nm) = match applied {
                Some(policy) => {
                    let hard = policy.hard_values(effective.values);
                    let width = policy.track_width(None).unwrap_or_else(|_| hard.min_track_width_nm.max(effective.values.preferred_track_width_nm));
                    let clearance = policy.clearance_nm().unwrap_or(hard.clearance_nm);
                    (width, clearance)
                }
                None => (effective.values.preferred_track_width_nm, effective.values.clearance_nm),
            };
            let contour = Contour::pad(pad.center, corners, pad.shape, pad.corner_radius_nm, pad.size_nm);
            let bounds = contour.bounds();
            pads.push(CheckedPad {
                object_id: format!("{}:{}", footprint.id, pad.number),
                center: pad.center,
                contour,
                bounds,
                layers,
                net: pad.net,
                width_nm,
                clearance_nm,
            });
        }
    }
    Ok(pads)
}

/// Check `pad.unreachable` using IPC-2221B Table 6-1 style spacing `gap >= width + 2 * clearance`.
/// Same-net neighbouring pads never block each other.
fn check_unreachable_pads(pads: &[CheckedPad], findings: &mut Vec<Finding>) {
    for (i, pad) in pads.iter().enumerate() {
        let mut worst: Option<(i64, i64, i64, &str)> = None;
        for (j, other) in pads.iter().enumerate() {
            if i == j || !layers_overlap(&pad.layers, &other.layers) {
                continue;
            }
            if pad.net.is_some() && pad.net == other.net {
                continue;
            }
            let pair_clearance = net_classes::pair_clearance(pad.clearance_nm, other.clearance_nm);
            let required_nm = pad.width_nm.saturating_add(pair_clearance.saturating_mul(2));
            let expand = required_nm as f64;
            if pad.bounds[0] > other.bounds[2] + expand
                || other.bounds[0] > pad.bounds[2] + expand
                || pad.bounds[1] > other.bounds[3] + expand
                || other.bounds[1] > pad.bounds[3] + expand
            {
                continue;
            }
            let gap_nm = pad.contour.gap(&other.contour).floor().max(0.0) as i64;
            if gap_nm < required_nm {
                let replace = worst.is_none_or(|(best_gap, _, _, _)| gap_nm < best_gap);
                if replace {
                    worst = Some((gap_nm, required_nm, pair_clearance, other.object_id.as_str()));
                }
            }
        }
        if let Some((measured_nm, required_nm, pair_clearance, blocker)) = worst {
            findings.push(Finding {
                rule_id: "pad.unreachable".to_owned(),
                severity: Severity::Error,
                object_ids: vec![pad.object_id.clone(), blocker.to_owned()],
                net: pad.net.clone(),
                measured_nm: Some(measured_nm),
                required_nm: Some(required_nm),
                width_nm: Some(pad.width_nm),
                clearance_nm: Some(pair_clearance),
                message: format!(
                    "Pad {} needs {} nm (width {} nm + 2 x clearance {} nm) to escape past {}, but only {} nm is available.",
                    pad.object_id, required_nm, pad.width_nm, pair_clearance, blocker, measured_nm
                ),
            });
        }
    }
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
    if grid_nm.is_some_and(|grid| grid <= 0) {
        return Err(CommandError::InvalidParams("grid_nm must be a positive integer in nanometers".into()));
    }
    let mut findings = Vec::new();
    let outline = view.outline_edges();
    if outline.polygons.is_empty() {
        findings.push(Finding {
            rule_id: "board.no_outline".to_owned(),
            severity: Severity::Error,
            object_ids: vec![format!("board-{}", view.target.board)],
            net: None,
            measured_nm: Some(0),
            required_nm: Some(1),
            width_nm: None,
            clearance_nm: None,
            message: "Board has no closed Board Outline or routing keep-in.".to_owned(),
        });
    }

    let pads = collect_checked_pads(view)?;
    check_unreachable_pads(&pads, &mut findings);
    if let Some(grid) = grid_nm {
        check_off_grid_pads(&pads, grid, &mut findings);
    }

    // Sort deterministically by severity, rule id, and object ids.
    findings.sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.rule_id.cmp(&b.rule_id)).then_with(|| a.object_ids.cmp(&b.object_ids)));
    let mut counts = SeverityCounts::default();
    for finding in &findings {
        counts.record(finding.severity);
    }

    Ok(PrerouteReport {
        board: view.target,
        revision,
        counts,
        findings,
        blocked_checks: BLOCKED_CHECKS.iter().map(|entry| (*entry).to_owned()).collect(),
    })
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
        let parsed: CommandParams = serde_json::from_value(params.clone())
            .map_err(|error| CommandError::InvalidParams(format!("invalid preroute check parameters: {error}")))?;
        let report = self.preroute_check(parsed.board.as_deref(), parsed.expected_revision, parsed.grid_nm)?;
        Ok(json!({
            "revision": self.revision(),
            "preroute_check": report,
        }))
    }
}
