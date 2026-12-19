//! Request-local current-capacity evaluation for routed copper, and the pure DC
//! computation behind the voltage-drop analysis.
//!
//! The evaluation uses a supplied IPC-2152 chart or the published IPC-2221 current-capacity
//! relationship for rectangular copper cross-sections. It is pure
//! computation over resolved geometry: the command adapter supplies the
//! addressed net's segment widths, the stackup's finished copper
//! thicknesses and each layer's outer or inner classification, and
//! receives per-segment statuses that report unknown inputs instead of
//! guessing them.

pub(crate) mod chart;

use super::{
    setup::{BoardSetup, ThicknessBasis},
    view::{BoardView, NetCounterpart},
};
use crate::{
    CommandError, Project, Session,
    nets::{ClassTarget, State},
};
use pcbcraft_units::quantity::{Quantity, decimal};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Check one addressed net's routed tracks against a requested current.
pub const TRACK_CAPACITY: &str = "pcb.analyze_track_capacity";

/// Version of the track-capacity report contract, raised when the report shape changes.
pub(crate) const REPORT_VERSION: u8 = 1;

/// Analyze the DC voltage drop of one addressed net from a source pad to load pads.
pub const VOLTAGE_DROP: &str = "pcb.analyze_voltage_drop";

/// Discover one straight track's current net target and candidate role pads.
pub const VOLTAGE_DROP_CONTEXT: &str = "pcb.voltage_drop_context";

/// Version of the voltage-drop report contract.
pub(crate) const DROP_REPORT_VERSION: u8 = 1;

/// Load pads one request may ask about, matching the batch net-target cap.
const MAX_LOADS: usize = 64;

/// Rows listed across segments and findings together, matching the design-check report's
/// deterministic cap. Findings are listed first from half the budget because they are the
/// actionable rows; segments fill the remainder, so the two lists can never exceed the
/// budget together. Totals and omitted counts keep the rest reviewable.
const MAX_LISTED: usize = 1000;

/// The IPC-2221 current-capacity constant for outer copper layers, which
/// shed heat into air.
///
/// The relationship and both constants are published in IPC-2221 (the
/// chart reproduced as figure 6-4 of IPC-2221B) and in independent public
/// derivations such as the smps.us PCB calculator page and the
/// projectslearner.com worked example. IPC-2152 later superseded these
/// charts for conservative sizing; this evaluation does not claim
/// IPC-2152 equivalence and reports its method so callers can see that.
pub(crate) const IPC2221_K_OUTER: f64 = 0.048;

/// The IPC-2221 current-capacity constant for inner copper layers, which
/// are buried between dielectrics and shed heat less readily.
pub(crate) const IPC2221_K_INNER: f64 = 0.024;

/// The IPC-2221 temperature-rise exponent.
const RISE_EXPONENT: f64 = 0.44;

/// The IPC-2221 cross-sectional-area exponent, with the area in square mils.
const AREA_EXPONENT: f64 = 0.725;

/// Which IPC-2221 constant applies to a copper layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopperClass {
    /// The first or last copper layer of the stackup.
    Outer,
    /// A copper layer between the outer pair.
    Inner,
}

impl CopperClass {
    fn coefficient(self) -> f64 {
        match self {
            Self::Outer => IPC2221_K_OUTER,
            Self::Inner => IPC2221_K_INNER,
        }
    }

    /// The stable command-vocabulary name of the class.
    fn as_str(self) -> &'static str {
        match self {
            Self::Outer => "outer",
            Self::Inner => "inner",
        }
    }
}

/// The evaluation outcome for one routed track segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SegmentStatus {
    /// The requested current is within the calculated capacity. A request
    /// exactly equal to the capacity is within it, matching the clearance
    /// convention that an exact match passes.
    Within,
    /// The requested current exceeds the calculated capacity.
    Exceeded,
    /// The layer's copper thickness is unspecified, so no capacity is
    /// calculated. This is a reported unknown, never a pass.
    UnknownThickness,
    /// No chart coverage for the segment's class, thickness or width.
    OutsideChart,
}

impl SegmentStatus {
    /// The stable command-vocabulary name of the status.
    fn as_str(self) -> &'static str {
        match self {
            Self::Within => "within",
            Self::Exceeded => "exceeded",
            Self::UnknownThickness => "unknown_thickness",
            Self::OutsideChart => "outside_chart",
        }
    }
}

/// The evaluated current capacity of one routed track segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SegmentCapacity {
    /// The finished copper thickness the evaluation used, in nanometres,
    /// or `None` when it is unknown.
    pub(crate) thickness_nm: Option<i64>,
    /// The calculated capacity in amperes, or `None` when unknown.
    pub(crate) capacity_a: Option<f64>,
    /// Whether the requested current is within the calculated capacity.
    pub(crate) status: SegmentStatus,
}

/// Calculate the current capacity of a rectangular copper cross-section
/// under the published IPC-2221 relationship
/// `I = k · ΔT^0.44 · A^0.725`, with the area `A` in square mils.
///
/// `width_nm` and `thickness_nm` must be positive and `rise_k` must be
/// finite and positive. [`evaluate`] guards the dimensions it forwards
/// here; the command adapter validates quantities before evaluation.
pub(crate) fn ipc2221_capacity_a(width_nm: i64, thickness_nm: i64, rise_k: f64, class: CopperClass) -> f64 {
    let mils = pcbcraft_units::NM_PER_MIL as f64;
    let area_mil_sq = width_nm as f64 / mils * (thickness_nm as f64 / mils);
    class.coefficient() * rise_k.powf(RISE_EXPONENT) * area_mil_sq.powf(AREA_EXPONENT)
}

/// Evaluate one routed track segment against a requested current.
///
/// A layer whose finished copper thickness is unspecified evaluates to
/// [`SegmentStatus::UnknownThickness`] with no capacity value. A specified
/// thickness that is not positive would poison the fractional exponents
/// with `NaN`, so it is treated as unknown as well rather than producing a
/// meaningless result; the stackup's own validation refuses such values,
/// making this a defensive guard. `width_nm` is positive by track
/// validation, and `rise_k` and `requested_a` are finite and nonnegative,
/// with `rise_k` positive, because the command adapter rejects invalid
/// quantities before evaluation.
pub(crate) fn evaluate(width_nm: i64, thickness_nm: Option<i64>, rise_k: f64, class: CopperClass, requested_a: f64) -> SegmentCapacity {
    match thickness_nm.filter(|thickness| *thickness > 0) {
        None => SegmentCapacity { thickness_nm: None, capacity_a: None, status: SegmentStatus::UnknownThickness },
        Some(thickness) => {
            let capacity = ipc2221_capacity_a(width_nm, thickness, rise_k, class);
            let status = if requested_a > capacity { SegmentStatus::Exceeded } else { SegmentStatus::Within };
            SegmentCapacity { thickness_nm: Some(thickness), capacity_a: Some(capacity), status }
        }
    }
}

/// The stackup facts a capacity evaluation needs, collected once per query.
struct StackFacts {
    /// Ordered foil is a separate fallback for sizing only, never a finished capacity input.
    base: BTreeMap<Uuid, i64>,
    /// Finished copper thickness with its basis per layer; a layer without
    /// a stratum, or one whose thickness is unspecified, is absent.
    thickness: BTreeMap<Uuid, (i64, Option<ThicknessBasis>)>,
    /// The outer copper layers: the first and last of the physical stack.
    outer: BTreeSet<Uuid>,
}

/// Invert IPC-2221A Figure 6-4, rounding up to a whole nanometre. Reject
/// unrepresentable rules rather than clamping an unsafe result to the track limit.
fn width_min(current_a: f64, rise_k: f64, thickness_nm: i64, class: CopperClass) -> Option<i64> {
    if !current_a.is_finite() || current_a <= 0.0 || !rise_k.is_finite() || rise_k <= 0.0 || thickness_nm <= 0 {
        return None;
    }
    let area = (current_a / (class.coefficient() * rise_k.powf(RISE_EXPONENT))).powf(AREA_EXPONENT.recip());
    let width = (area * (pcbcraft_units::NM_PER_MIL as f64).powi(2) / thickness_nm as f64).ceil();
    if !(1.0..=super::track::MAX_WIDTH_NM as f64 + 1.0).contains(&width) {
        return None;
    }
    // Correct a possible one-nanometre roundoff at exact integer boundaries.
    let width = width as i64;
    let meets = |w| ipc2221_capacity_a(w, thickness_nm, rise_k, class) >= current_a;
    (width.saturating_sub(1).max(1)..=(width + 1).min(super::track::MAX_WIDTH_NM)).find(|&w| meets(w))
}

/// Report sizing inputs even when a layer lacks usable thickness. No weight-to-thickness conversion.
pub(crate) fn width_estimate(setup: Option<&BoardSetup>, layer: Uuid, current: &str, rise: &str) -> (Option<i64>, Value) {
    let facts = StackFacts::collect(setup);
    let class = facts.class(layer);
    let copper = facts
        .thickness
        .get(&layer)
        .map(|&(nm, basis)| (nm, basis, "finished"))
        .or_else(|| facts.base.get(&layer).map(|&nm| (nm, None, "stated_base")));
    let width = copper.and_then(|(nm, _, _)| width_min(current.parse().ok()?, rise.parse().ok()?, nm, class));
    let status = if copper.is_none() {
        "unknown_thickness"
    } else if width.is_none() {
        "out_of_range"
    } else {
        "unverified"
    };
    (
        width,
        json!({
            "method":"IPC-2221A Figure 6-4", "status":status, "layer":layer, "value_nm":width,
            "constants":{"outer_k":IPC2221_K_OUTER,"inner_k":IPC2221_K_INNER,"rise_exponent":RISE_EXPONENT,"area_exponent":AREA_EXPONENT},
            "current_a":current,"rise_k":rise,"copper_class":copper.map(|_|class.as_str()),
            "thickness_nm":copper.map(|c|c.0),"thickness_basis":copper.and_then(|c|c.1),"thickness_source":copper.map(|c|c.2)
        }),
    )
}

impl StackFacts {
    /// Collect from a board setup; a board without a setup knows nothing,
    /// which leaves every segment at `unknown_thickness`.
    fn collect(setup: Option<&BoardSetup>) -> Self {
        let mut facts = Self { base: BTreeMap::new(), thickness: BTreeMap::new(), outer: BTreeSet::new() };
        let Some(setup) = setup else { return facts };
        let layers: Vec<_> = setup.copper_stack().collect();
        if let (Some(first), Some(last)) = (layers.first(), layers.last()) {
            facts.outer.insert(first.layer);
            facts.outer.insert(last.layer);
        }
        for layer in layers {
            if let Some(base) = layer.base_copper.and_then(|foil| foil.thickness_nm) {
                facts.base.insert(layer.layer, base);
            }
            if let Some(finished) = layer.finished {
                facts.thickness.insert(layer.layer, (finished.thickness_nm, finished.basis));
            }
        }
        facts
    }

    /// The IPC-2221 class of one copper layer. A layer outside the stackup
    /// has no thickness either, so its class never matters.
    fn class(&self, layer: Uuid) -> CopperClass {
        if self.outer.contains(&layer) { CopperClass::Outer } else { CopperClass::Inner }
    }
}

/// The per-segment rows and findings of one net's capacity report.
pub(crate) struct CapacityRows {
    segments: Vec<Value>,
    findings: Vec<Value>,
}

/// Resolve one scoped net target to its board membership and persistent identity.
///
/// Both target kinds resolve through the current schematic connectivity: a persistent
/// identity through its record's primary anchor, a derived chooser anchor directly. A
/// net placed through terminals reconciles through the whole-net counterpart; a net
/// whose board presence is an explicit via assignment has no terminal counterpart, so
/// its intent membership names the same island authority, while a pending update stays
/// a refusal rather than being quietly overridden by an assignment. Derived targets
/// have no registered identity and cannot resolve through an assignment.
pub(crate) fn resolve_net_membership(project: &Project, view: BoardView<'_>, target: &ClassTarget) -> Result<(usize, Option<Uuid>), CommandError> {
    resolve_net_membership_using(project, target, |index| view.net_counterparts().schematic_to_board(index))
}

/// Resolve a net using the correspondence of this snapshot. Batch readers may supply one
/// shared correspondence while preserving the same target validation and intent fallback.
pub(crate) fn resolve_net_membership_using(
    project: &Project,
    target: &ClassTarget,
    counterpart: impl FnOnce(usize) -> NetCounterpart,
) -> Result<(usize, Option<Uuid>), CommandError> {
    let (anchor, persistent) = match target {
        ClassTarget::Persistent { project: owner, scope, net } => {
            if *owner != project.id || *scope != project.net_scope() {
                return Err(CommandError::InvalidParams("The net target belongs to a different project or scope.".into()));
            }
            let record = project.net_registry.record(*net).ok_or_else(|| CommandError::NotFound("Unknown net identity.".into()))?;
            if !matches!(record.state, State::Active {}) {
                return Err(CommandError::Unavailable("This net identity is retired or awaiting an explicit identity resolution.".into()));
            }
            (record.primary.clone(), Some(*net))
        }
        ClassTarget::Derived { anchor } => {
            if anchor.project != project.id || anchor.scope != project.net_scope() {
                return Err(CommandError::InvalidParams("The net target belongs to a different project or scope.".into()));
            }
            (anchor.clone(), None)
        }
    };
    let connectivity = project.borrowed_electrical_connectivity();
    let index = project
        .anchor_endpoint(&anchor)
        .and_then(|endpoint| connectivity.net_index_for_endpoint(endpoint))
        .ok_or_else(|| CommandError::Unavailable("The net's current connectivity is unavailable.".into()))?;
    // A derived anchor on a registered net resolves to that net's registry identity,
    // matching the class-assignment path, so both address forms analyze the same
    // copper under every counterpart branch: zone matching and the via-intent
    // fallback included.
    let persistent = persistent.or_else(|| {
        project
            .net_registry
            .records
            .iter()
            .find(|record| {
                matches!(record.state, State::Active {})
                    && project
                        .anchor_endpoint(&record.primary)
                        .and_then(|endpoint| connectivity.net_index_for_endpoint(endpoint))
                        .is_some_and(|other| other == index)
            })
            .map(|record| record.id)
    });
    match counterpart(index) {
        NetCounterpart::Matched(membership) => Ok((membership, persistent)),
        NetCounterpart::PendingUpdate => Err(CommandError::Unavailable("A board update is pending; review it before analyzing power.".into())),
        NetCounterpart::Unavailable => persistent
            .and_then(|net| project.board_intent_memberships().ids.get(&net).copied())
            .map(|membership| (membership, persistent))
            .ok_or_else(|| CommandError::Unavailable("The net has no board counterpart to analyze.".into())),
    }
}

impl BoardView<'_> {
    /// Evaluate every routed track segment of one board net membership against a
    /// requested current.
    ///
    /// Straight and arc tracks are both evaluated, since capacity depends only on
    /// the cross-section. Segments follow the board's stored track order. Vias,
    /// pads and zone copper are not checked and the method block names that. A
    /// board whose copper presentation is unavailable, such as one carrying
    /// teardrops, refuses with that reason instead of guessing.
    fn track_capacity(
        self,
        membership: usize,
        current_a: f64,
        rise_k: f64,
        chart: Option<(&chart::Chart<'_>, &str)>,
    ) -> Result<CapacityRows, CommandError> {
        let presentation = self.copper_presentation(false).map_err(CommandError::Unavailable)?;
        let facts = StackFacts::collect(self.project().board_setup());
        let mut rows = CapacityRows { segments: Vec::new(), findings: Vec::new() };
        let straight = self.tracks().iter().map(|track| (track.id, track.layer, track.width_nm));
        let curved = self.arc_tracks().iter().map(|arc| (arc.id, arc.layer, arc.width_nm));
        for (id, layer, width_nm) in straight.chain(curved) {
            let Some(island) = presentation.copper.island_for(&id) else { continue };
            if presentation.net_memberships.get(island) != Some(&Some(membership)) {
                continue;
            }
            let (thickness, basis) = facts.thickness.get(&layer).copied().unzip();
            let class = facts.class(layer);
            // The default IPC-2221 branch keeps its original output exactly: the
            // finding message prints the requested current and a four-decimal
            // capacity. Only the opt-in chart branch has its own wording.
            let (status, capacity, thickness_nm, message) = if let Some((table, requested)) = chart {
                let capacity = thickness.and_then(|nm| table.lookup(class, nm, width_nm));
                let status = match capacity {
                    None if thickness.is_none() => SegmentStatus::UnknownThickness,
                    None => SegmentStatus::OutsideChart,
                    Some(limit) if chart::greater(requested, limit) => SegmentStatus::Exceeded,
                    Some(_) => SegmentStatus::Within,
                };
                let message = capacity
                    .map(|limit| format!("Requested {requested} A exceeds the {limit} A user-supplied IPC-2152 chart capacity of a routed track."));
                (status, capacity.map(str::to_owned), thickness, message)
            } else {
                let evaluated = evaluate(width_nm, thickness, rise_k, class, current_a);
                let message = evaluated
                    .capacity_a
                    .map(|capacity| format!("Requested {} A exceeds the {:.4} A IPC-2221 capacity of a routed track.", current_a, capacity));
                (evaluated.status, evaluated.capacity_a.map(|capacity| format!("{capacity}")), evaluated.thickness_nm, message)
            };
            if let (SegmentStatus::Exceeded, Some(limit), Some(message)) = (status, &capacity, message) {
                rows.findings.push(json!({
                    "kind": "track_capacity",
                    "message": message,
                    "items": [id.to_string()],
                    "detail": {"capacity": {"value": limit, "unit": "A"}, "layer_class": class.as_str()},
                }));
            }
            rows.segments.push(json!({
                "id": id,
                "layer": layer,
                "layer_class": class.as_str(),
                "width_nm": width_nm,
                "thickness_nm": thickness_nm,
                "thickness_basis": basis,
                "capacity": capacity.map(|value| json!({"value": value, "unit": "A"})),
                "status": status.as_str(),
            }));
        }
        Ok(rows)
    }
}

/// Decode the request's canonical base-unit spelling. Normalization is a separate command.
fn canonical_input(input: &Value, quantity: Quantity) -> Result<&str, &'static str> {
    let value = input.get("value").and_then(Value::as_str).filter(|value| decimal(value)).ok_or(
        "needs a canonical decimal string for `value` (no exponent, leading plus, redundant leading zeros or trailing fractional zeros). Use `library.parse_quantity` to normalize, then copy only `value` and `unit`.",
    )?;
    if input.get("unit").and_then(Value::as_str) != Some(quantity.unit()) {
        return Err(
            "needs the exact base `unit` shown in the command schema. Use `library.parse_quantity` to convert compatible units, then copy only `value` and `unit`.",
        );
    }
    Ok(value)
}

/// Decode a canonical base-unit parameter and convert it to a finite solver input.
fn quantity_value(params: &Value, name: &str, quantity: Quantity) -> Result<f64, CommandError> {
    let value = canonical_input(&params[name], quantity).map_err(|reason| CommandError::InvalidParams(format!("`{name}` {reason}")))?;
    value
        .parse::<f64>()
        .ok()
        .filter(|parsed| parsed.is_finite())
        .ok_or_else(|| CommandError::InvalidParams(format!("The {name} quantity is out of range.")))
}

/// Advertise the canonical spelling with an example, without changing the accepted schema.
fn quantity_schema(quantity: Quantity, example: &str) -> Value {
    let unit = quantity.unit();
    json!({"type":"object","additionalProperties":false,"required":["value","unit"],"properties":{
        "value":{
            "type":"string","maxLength":38,
            "description":format!("Exact canonical decimal string in {unit}: no exponent, leading plus, redundant leading zeros or trailing fractional zeros. Zero is written as \"0\". Use `library.parse_quantity` to normalize a quantity, then copy only `value` and `unit`."),
        },
        "unit":{"const":unit}
    },"examples":[{"value":example,"unit":unit}]})
}

/// Validate the requested-current parameter shape independently of a project.
pub(crate) fn validate_current(value: &Value) -> Result<(), &'static str> {
    canonical_input(value, Quantity::Current).map(|_| ())
}

/// Validate the temperature-rise parameter shape independently of a project.
pub(crate) fn validate_temperature(value: &Value) -> Result<(), &'static str> {
    canonical_input(value, Quantity::Temperature).map(|_| ())
}

/// Describe the requested-current parameter for the command catalog.
pub(crate) fn current_schema() -> Value {
    quantity_schema(Quantity::Current, "0.3")
}

/// Describe the temperature-rise parameter for the command catalog.
pub(crate) fn temperature_schema() -> Value {
    quantity_schema(Quantity::Temperature, "10")
}

/// Describe the load-pad list for the command catalog.
pub(crate) fn loads_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_LOADS,"items":{
    "type":"object","additionalProperties":false,"required":["target","current"],"properties":{
        "target":crate::board::track::pad_address_schema(),
        "current":current_schema()
    }}})
}

/// Validate the load-pad list shape independently of a project.
pub(crate) fn validate_loads(value: &Value) -> Result<(), &'static str> {
    let loads = value.as_array().filter(|loads| (1..=MAX_LOADS).contains(&loads.len())).ok_or("requires 1 to 64 load pads with currents")?;
    for load in loads {
        if crate::board::track::pad_address(load.get("target").unwrap_or(&Value::Null)).is_none() {
            return Err("each load needs a footprint and pad number");
        }
        validate_current(&load["current"]).map_err(|_| {
            "requires each load's `current` as a canonical decimal string in A (e.g. `0.3`, not `0.300`). Use `library.parse_quantity` with `quantity` set to `current`, then copy only `value` and `unit`."
        })?;
    }
    Ok(())
}

/// Describe the optional drop limit for the command catalog.
pub(crate) fn drop_limit_schema() -> Value {
    quantity_schema(Quantity::Voltage, "0.02")
}

/// Validate the optional drop limit shape independently of a project.
pub(crate) fn validate_drop_limit(value: &Value) -> Result<(), &'static str> {
    canonical_input(value, Quantity::Voltage).map(|_| ())
}

impl Session {
    /// Read one addressed net's routed-track current capacity without changing
    /// revision, history or saved bytes. The result remains available when MCP
    /// suppresses ordinary project inspection.
    pub(crate) fn track_capacity_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let target = ClassTarget::parse(params.get("target").ok_or_else(|| CommandError::InvalidParams("A scoped net target is required.".into()))?)?;
        let (membership, _) = resolve_net_membership(project, view, &target)?;
        let current_a = quantity_value(params, "current", Quantity::Current)?;
        if current_a < 0. {
            return Err(CommandError::InvalidParams("The requested current cannot be negative.".into()));
        }
        let rise_k = quantity_value(params, "temperature_rise", Quantity::Temperature)?;
        if rise_k <= 0. {
            return Err(CommandError::InvalidParams("The allowed temperature rise must be positive.".into()));
        }
        let name = view.net_membership_name(membership);
        let chart = params.get("method").map(chart::parse).transpose().map_err(|reason| CommandError::InvalidParams(reason.into()))?.flatten();
        if chart.as_ref().is_some_and(|table| table.rise != params["temperature_rise"]["value"]) {
            return Err(CommandError::InvalidParams("The supplied chart rise_k must match temperature_rise exactly.".into()));
        }
        let requested = canonical_input(&params["current"], Quantity::Current).map_err(|reason| CommandError::InvalidParams(reason.into()))?;
        let rows = view.track_capacity(membership, current_a, rise_k, chart.as_ref().map(|table| (table, requested)))?;
        // Findings are the actionable rows, so they are listed first from half the shared
        // budget and segments fill the remainder; both totals and omitted counts are
        // reported so a truncated net stays reviewable within the reply limit.
        let total_segments = rows.segments.len();
        let total_findings = rows.findings.len();
        let listed_findings = total_findings.min(MAX_LISTED / 2);
        let listed_segments = total_segments.min(MAX_LISTED - listed_findings);
        let segments_omitted = total_segments - listed_segments;
        let findings_omitted = total_findings - listed_findings;
        let segments = rows.segments;
        let findings = rows.findings;
        let mut report = json!({
            "revision": self.revision(),
            "track_capacity": {
                "version": REPORT_VERSION,
                "board": board,
                "net": {"target": params["target"], "name": name},
                "requested_current": {"value": params["current"]["value"], "unit": "A", "provenance": "request"},
                "temperature_rise": {"value": params["temperature_rise"]["value"], "unit": "K", "provenance": "request"},
                "method": {
                    "name": "ipc2221_v1",
                    "formula": "I = k * temperature_rise^0.44 * area_mil^0.725",
                    "constants": {"outer_k": IPC2221_K_OUTER, "inner_k": IPC2221_K_INNER},
                    "sources": [
                        "IPC-2221B figure 6-4 current-capacity chart",
                        "https://www.smps.us/pcb-calculator.html",
                        "https://projectslearner.com/pcb-design/trace-width-current-ipc2221"
                    ],
                    "not_checked": ["vias", "pads", "zones"],
                    "assumption": "every segment is checked against the full requested current; branch currents are not resolved"
                },
                "segments": segments.into_iter().take(listed_segments).collect::<Vec<_>>(),
                "segment_total": total_segments,
                "segments_omitted": segments_omitted,
                "findings": findings.into_iter().take(listed_findings).collect::<Vec<_>>(),
                "finding_total": total_findings,
                "findings_omitted": findings_omitted
            }
        });
        if let Some(table) = chart {
            report["track_capacity"]["method"] = json!({
                "name":"ipc2152_v1", "sources":[table.source], "provenance":"user_supplied",
                "lookup":"exact rise, class and finished thickness; narrower bounding width without extrapolation",
                "not_checked":["vias","pads","zones"],
                "assumption":"full requested current per segment; chart applicability and thermal performance are not verified"
            });
        }
        Ok(report)
    }
}

impl Session {
    /// Read one addressed net's DC voltage drop from a source pad to load pads
    /// without changing revision, history or saved bytes. The result remains
    /// available when MCP suppresses ordinary project inspection.
    ///
    /// The request is a hypothesis: source and load currents carry `request`
    /// provenance. Unknown inputs, parallel copper and unreachable loads are
    /// explicit statuses with reasons, never guesses.
    pub(crate) fn voltage_drop_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let target = ClassTarget::parse(params.get("target").ok_or_else(|| CommandError::InvalidParams("A scoped net target is required.".into()))?)?;
        let (membership, persistent) = resolve_net_membership(project, view, &target)?;
        let source = pad_name(params, "source")?;
        let rise_k = quantity_value(params, "temperature_rise", Quantity::Temperature)?;
        if rise_k <= 0. {
            return Err(CommandError::InvalidParams("The allowed temperature rise must be positive.".into()));
        }
        let max_drop_v = match params.get("max_drop") {
            Some(_) => {
                let limit = quantity_value(params, "max_drop", Quantity::Voltage)?;
                if limit <= 0. {
                    return Err(CommandError::InvalidParams("The drop limit must be positive.".into()));
                }
                Some(limit)
            }
            None => None,
        };
        let load_values = params
            .get("loads")
            .and_then(Value::as_array)
            .filter(|loads| (1..=MAX_LOADS).contains(&loads.len()))
            .ok_or_else(|| CommandError::InvalidParams(format!("Choose 1 to {MAX_LOADS} load pads with currents.")))?;
        let mut loads = Vec::with_capacity(load_values.len());
        for value in load_values {
            if value.as_object().is_none_or(|row| row.len() != 2) {
                return Err(CommandError::InvalidParams("Each load needs exactly a target and a current.".into()));
            }
            let name = pad_name(value, "target")?;
            let current = quantity_value(value, "current", Quantity::Current)?;
            if current < 0. {
                return Err(CommandError::InvalidParams("A load current cannot be negative.".into()));
            }
            loads.push((name, current));
        }
        let name = view.net_membership_name(membership);
        let graph = voltage_drop::graph::build(view, membership, persistent, rise_k)?;

        // Resolve the pads against the graph before solving; the status branches below
        // share one report frame so every outcome stays inspectable.
        let source_node = graph.pads.get(&source).copied();
        let load_nodes: Option<Vec<usize>> = loads.iter().map(|(pad, _)| graph.pads.get(pad).copied()).collect();
        // Off-net pads are refused before any status: an unknown analysis of pads
        // that are not on the net would be a confusing success.
        let (Some(source_node), Some(load_nodes)) = (source_node, load_nodes) else {
            return Err(CommandError::NotFound("A source or load pad is not on the addressed net.".into()));
        };
        // Model refusals outrank missing facts: a refused analysis is unsupported
        // whatever else is unknown, and every reason in the fired bucket is named.
        let unsolved = if !graph.refusals.is_empty() {
            Some(("unsupported", graph.refusals.clone()))
        } else if !graph.reasons.is_empty() {
            Some(("unknown", graph.reasons.clone()))
        } else {
            None
        };
        let (status, reason, drop_rows, edge_rows, findings) = if let Some((status, reasons)) = unsolved {
            (status, Some(reasons), Vec::new(), Vec::new(), Vec::new())
        } else {
            let solve_loads: Vec<voltage_drop::Load> =
                load_nodes.iter().zip(&loads).map(|(node, (_, current))| voltage_drop::Load { node: *node, current_a: *current }).collect();
            let pessimistic: Vec<voltage_drop::ResistiveEdge> = graph
                .edges
                .iter()
                .map(|edge| voltage_drop::ResistiveEdge { from: edge.from, to: edge.to, resistance_ohm: edge.pessimistic_ohm })
                .collect();
            let optimistic: Vec<voltage_drop::ResistiveEdge> = graph
                .edges
                .iter()
                .map(|edge| voltage_drop::ResistiveEdge { from: edge.from, to: edge.to, resistance_ohm: edge.optimistic_ohm })
                .collect();
            let solved = voltage_drop::accumulate(graph.node_count, &pessimistic, source_node, &solve_loads).and_then(|pessimistic| {
                voltage_drop::accumulate(graph.node_count, &optimistic, source_node, &solve_loads).map(|optimistic| (pessimistic, optimistic))
            });
            match solved {
                Ok((pessimistic, optimistic)) => {
                    let mut drop_rows = Vec::with_capacity(loads.len());
                    let mut findings = Vec::new();
                    for (index, (pad, current)) in loads.iter().enumerate() {
                        let low = optimistic.load_drops_v[index];
                        let high = pessimistic.load_drops_v[index];
                        if let Some(limit) = max_drop_v
                            && low > limit
                        {
                            findings.push(json!({
                                "kind": "voltage_drop",
                                "message": format!("The optimistic drop of {:.6} V to {pad} exceeds the {limit:.6} V limit.", low),
                                "items": [pad.clone()],
                                "detail": {"drop_v": {"optimistic": low, "pessimistic": high}, "limit_v": limit}
                            }));
                        }
                        drop_rows.push(json!({
                            "target": {"footprint": pad.split(':').next().unwrap_or_default(), "pad": pad.split(':').nth(1).unwrap_or_default()},
                            "current": {"value": format!("{current}"), "unit": "A", "provenance": "request"},
                            "drop_v": {"optimistic": {"value": format!("{low}"), "unit": "V"}, "pessimistic": {"value": format!("{high}"), "unit": "V"}}
                        }));
                    }
                    let edge_rows: Vec<Value> = graph
                        .edges
                        .iter()
                        .zip(&pessimistic.edge_currents_a)
                        .zip(&optimistic.edge_currents_a)
                        .map(|((edge, high), low)| {
                            // Each edge's own voltage contribution under the matching
                            // plating bound, so the biggest drop segment is directly
                            // readable without re-deriving resistances.
                            json!({
                                "object": edge.object,
                                "kind": match edge.kind {
                                    voltage_drop::graph::EdgeKind::Track => "track",
                                    voltage_drop::graph::EdgeKind::Arc => "arc",
                                    voltage_drop::graph::EdgeKind::ViaBarrel => "via_barrel",
                                },
                                "current_a": {
                                    "pessimistic": {"value": format!("{high}"), "unit": "A"},
                                    "optimistic": {"value": format!("{low}"), "unit": "A"}
                                },
                                "drop_v": {
                                    "pessimistic": {"value": format!("{}", high * edge.pessimistic_ohm), "unit": "V"},
                                    "optimistic": {"value": format!("{}", low * edge.optimistic_ohm), "unit": "V"}
                                }
                            })
                        })
                        .collect();
                    ("calculated", None, drop_rows, edge_rows, findings)
                }
                Err(voltage_drop::FlowError::ParallelPaths) => (
                    "unsupported",
                    Some(vec!["parallel copper paths share current and a tree cannot split it".to_owned()]),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                ),
                Err(voltage_drop::FlowError::UnreachableLoad) => (
                    "unsupported",
                    Some(vec!["a load pad is not reachable from the source through routed copper".to_owned()]),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                ),
            }
        };

        // Edge rows and findings share one listing budget, findings first, with totals
        // and omitted counts, matching the capacity report's truncation contract.
        let total_edges = edge_rows.len();
        let total_findings = findings.len();
        let listed_findings = total_findings.min(MAX_LISTED / 2);
        let listed_edges = total_edges.min(MAX_LISTED - listed_findings);
        let edges_omitted = total_edges - listed_edges;
        let findings_omitted = total_findings - listed_findings;

        Ok(json!({
            "revision": self.revision(),
            "voltage_drop": {
                "version": DROP_REPORT_VERSION,
                "board": board,
                "net": {"target": params["target"], "name": name},
                "source": params["source"],
                "temperature_rise": {"value": params["temperature_rise"]["value"], "unit": "K", "provenance": "request"},
                "max_drop": match params.get("max_drop") {
                    Some(limit) => json!({"value": limit["value"], "unit": "V", "provenance": "request"}),
                    None => Value::Null,
                },
                "status": status,
                "reasons": reason.unwrap_or_default(),
                "method": {
                    "name": "dc_tree_v1",
                    "resistivity": {
                        "rho_20c_ohm_m": format!("{}", voltage_drop::COPPER_RHO_20C_OHM_M),
                        "alpha_per_k": "0.00393",
                        "model": "linear in the requested rise",
                        "sources": [
                            "NBS Circular 31, standard annealed copper",
                            "https://www.smps.us/pcb-calculator.html",
                            "https://a2z.tools/pcb-via-current-calculator"
                        ]
                    },
                    "via": {
                        "barrel_formula": "R = rho * h / (pi * t * (d - t))",
                        "plating_range_nm": [voltage_drop::VIA_PLATING_RANGE_NM.0, voltage_drop::VIA_PLATING_RANGE_NM.1],
                        "drill_floor": "drills at or below twice the plating ceiling report an unsupported barrel",
                        "annular_rings": "not modeled; both bounds are raised accordingly",
                        "sources": [
                            "https://www.poe-pcba.com/blogs-detail/pcb-knowledge-blog/pcb-via-plating-thickness",
                            "https://jlcpcb.com/blog/pcb-plating-thickness"
                        ]
                    },
                    "zones": "ideal equipotential nodes through the fill's contact lists",
                    "contacts": "junctions where centerlines meet split the resistance exactly, including on arcs; width-only overlaps on straight tracks are approximated with a shift bounded by the overlap length, and width-only overlaps on arcs are refused as ambiguous",
                    "not_checked": ["pad and pin barrels"]
                },
                "loads": drop_rows,
                "edges": edge_rows.into_iter().take(listed_edges).collect::<Vec<_>>(),
                "edge_total": total_edges,
                "edges_omitted": edges_omitted,
                "findings": findings.into_iter().take(listed_findings).collect::<Vec<_>>(),
                "finding_total": total_findings,
                "findings_omitted": findings_omitted
            }
        }))
    }
}

/// Parse one `{footprint, pad}` parameter into its geometry pad name.
pub(crate) fn pad_name(params: &Value, name: &str) -> Result<String, CommandError> {
    let input = params.get(name).ok_or_else(|| CommandError::InvalidParams(format!("A {name} pad is required.")))?;
    if crate::board::track::pad_address(input).is_none() {
        return Err(CommandError::InvalidParams(format!("The {name} pad needs a footprint and pad number.")));
    }
    Ok(format!("{}:{}", input["footprint"].as_str().unwrap_or_default(), input["pad"].as_str().unwrap_or_default()))
}

mod context;
mod necks;
pub(crate) mod voltage_drop;

pub use necks::CURRENT_NECKS;

#[cfg(test)]
pub(crate) mod tests;
