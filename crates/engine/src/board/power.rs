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
    track::CopperPresentation,
    view::{BoardView, NetCounterpart},
};
use crate::{
    CommandError, Project, Session,
    nets::{Anchor, ClassTarget, State},
    schematic::Point,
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
/// A calculated v1 report promises load-drop bounds. Cycles cannot make that promise.
const SCENARIO_REPORT_VERSION: u8 = 2;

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
pub(crate) const RISE_EXPONENT: f64 = 0.44;

/// The IPC-2221 cross-sectional-area exponent, with the area in square mils.
pub(crate) const AREA_EXPONENT: f64 = 0.725;

/// Which IPC-2221 constant applies to a copper layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopperClass {
    /// The first or last copper layer of the stackup.
    Outer,
    /// A copper layer between the outer pair.
    Inner,
}

impl CopperClass {
    /// Select the IPC-2221A coefficient for outer or inner copper for both formula directions.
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

/// Validate a scoped net target's project, scope and identity state without reading connectivity.
/// These checks only look up the registry record, so callers may run them before queueing work.
pub(crate) fn net_target_anchor(project: &Project, target: &ClassTarget) -> Result<(Anchor, Option<Uuid>), CommandError> {
    match target {
        ClassTarget::Persistent { project: owner, scope, net } => {
            if *owner != project.id || *scope != project.net_scope() {
                return Err(CommandError::InvalidParams("The net target belongs to a different project or scope.".into()));
            }
            let record = project.net_registry.record(*net).ok_or_else(|| CommandError::NotFound("Unknown net identity.".into()))?;
            if !matches!(record.state, State::Active {}) {
                return Err(CommandError::Unavailable("This net identity is retired or awaiting an explicit identity resolution.".into()));
            }
            Ok((record.primary.clone(), Some(*net)))
        }
        ClassTarget::Derived { anchor } => {
            if anchor.project != project.id || anchor.scope != project.net_scope() {
                return Err(CommandError::InvalidParams("The net target belongs to a different project or scope.".into()));
            }
            Ok((anchor.clone(), None))
        }
    }
}

/// Resolve a net using the correspondence of this snapshot. Batch readers may supply one
/// shared correspondence while preserving the same target validation and intent fallback.
pub(crate) fn resolve_net_membership_using(
    project: &Project,
    target: &ClassTarget,
    counterpart: impl FnOnce(usize) -> NetCounterpart,
) -> Result<(usize, Option<Uuid>), CommandError> {
    let (anchor, persistent) = net_target_anchor(project, target)?;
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

/// A routed segment's geometry kind and arc center when curved.
#[derive(Clone, Copy)]
enum SegmentShape {
    Track,
    Arc { center: Point },
}

/// One routed straight or arc track segment with its resolved copper island and net membership.
#[derive(Clone, Copy)]
struct RoutedSegment {
    id: Uuid,
    layer: Uuid,
    width_nm: i64,
    start: Point,
    end: Point,
    shape: SegmentShape,
    island: usize,
    membership: usize,
}

impl<'a> BoardView<'a> {
    /// Walk the board's routed straight and arc track segments in stored order, yielding each
    /// segment that resolves to a copper island and board net membership. Shared by both the
    /// single-net track-capacity report and the multi-net current-neck scan.
    fn routed_segments<'p>(self, presentation: &'p CopperPresentation) -> impl Iterator<Item = RoutedSegment> + use<'a, 'p> {
        let straight = self.tracks().iter().map(|track| (track.id, track.layer, track.width_nm, track.start, track.end, SegmentShape::Track));
        let curved =
            self.arc_tracks().iter().map(|arc| (arc.id, arc.layer, arc.width_nm, arc.start, arc.end, SegmentShape::Arc { center: arc.center }));
        straight.chain(curved).filter_map(move |(id, layer, width_nm, start, end, shape)| {
            let island = presentation.copper.island_for(&id)?;
            let membership = *presentation.net_memberships.get(island)?.as_ref()?;
            Some(RoutedSegment { id, layer, width_nm, start, end, shape, island, membership })
        })
    }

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
        for segment in self.routed_segments(&presentation).filter(|segment| segment.membership == membership) {
            let (id, layer, width_nm) = (segment.id, segment.layer, segment.width_nm);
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
        let supply = if params.get("source_voltage").is_some() {
            Some((quantity_value(params, "source_voltage", Quantity::Voltage)?, "request"))
        } else {
            persistent.and_then(|id| project.net_dc_volts(id)).map(|volts| (volts, "net_intent"))
        };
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
        let (graph, topology) = voltage_drop::graph::build(view, membership, persistent, rise_k)?;
        let mut islands = Vec::new();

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
        let mut uniform_plating_scenarios_only = false;
        let (status, reason, drop_rows, edge_rows, via_rows, findings) = if let Some((status, reasons)) = unsolved {
            (status, Some(reasons), Vec::new(), Vec::new(), Vec::new(), Vec::new())
        } else {
            let solve_loads: Vec<voltage_drop::Load> =
                load_nodes.iter().zip(&loads).map(|(node, (_, current))| voltage_drop::Load { node: *node, current_a: *current }).collect();
            let pessimistic: Vec<voltage_drop::NetworkEdge> = graph
                .edges
                .iter()
                .map(|edge| voltage_drop::NetworkEdge {
                    from: edge.from,
                    to: edge.to,
                    resistance_ohm: edge.pessimistic_ohm,
                    is_via: edge.kind == voltage_drop::graph::EdgeKind::ViaBarrel,
                })
                .collect();
            let optimistic: Vec<voltage_drop::NetworkEdge> = graph
                .edges
                .iter()
                .map(|edge| voltage_drop::NetworkEdge {
                    from: edge.from,
                    to: edge.to,
                    resistance_ohm: edge.optimistic_ohm,
                    is_via: edge.kind == voltage_drop::graph::EdgeKind::ViaBarrel,
                })
                .collect();
            let solved = voltage_drop::solve_network(graph.node_count, &pessimistic, source_node, &solve_loads).and_then(|pessimistic| {
                voltage_drop::solve_network(graph.node_count, &optimistic, source_node, &solve_loads).map(|optimistic| (pessimistic, optimistic))
            });
            match solved {
                Ok((pessimistic, optimistic)) => {
                    // Only on a tree are path currents independent of the barrel resistances.
                    uniform_plating_scenarios_only = pessimistic.has_cycle;
                    let mut drop_rows = Vec::with_capacity(loads.len());
                    let mut findings = Vec::new();
                    for (index, (pad, current)) in loads.iter().enumerate() {
                        let d_opt = optimistic.load_drops_v[index];
                        let d_pess = pessimistic.load_drops_v[index];
                        let low = d_opt.min(d_pess);
                        let high = d_opt.max(d_pess);
                        if let Some(limit) = max_drop_v
                            && !uniform_plating_scenarios_only
                            && low > limit
                        {
                            findings.push(json!({
                                "kind": "voltage_drop",
                                "message": format!("The optimistic drop of {:.6} V to {pad} exceeds the {limit:.6} V limit.", low),
                                "items": [pad.clone()],
                                "detail": {"drop_v": {"optimistic": low, "pessimistic": high}, "limit_v": limit}
                            }));
                        }
                        let mut row = json!({
                            "target": {"footprint": pad.split(':').next().unwrap_or_default(), "pad": pad.split(':').nth(1).unwrap_or_default()},
                            "current": {"value": format!("{current}"), "unit": "A", "provenance": "request"},
                            "drop_v": {"optimistic": {"value": format!("{low}"), "unit": "V"}, "pessimistic": {"value": format!("{high}"), "unit": "V"}}
                        });
                        if let Some((volts, _)) = supply {
                            row["sink_voltage_v"] = sink_voltage(volts, low, high);
                        }
                        drop_rows.push(row);
                    }
                    let edge_rows: Vec<Value> = graph
                        .edges
                        .iter()
                        .zip(&pessimistic.edge_currents_a)
                        .zip(&optimistic.edge_currents_a)
                        .map(|((edge, thin), thick)| edge_row(edge, *thin, *thick))
                        .collect();
                    let terminals = share_terminals(source_node, &solve_loads);
                    let (via_rows, via_findings) = build_via_current_table(&graph, &pessimistic, &optimistic, rise_k, terminals);
                    findings.extend(via_findings);
                    ("calculated", None, drop_rows, edge_rows, via_rows, findings)
                }
                Err(voltage_drop::FlowError::ParallelPaths) => (
                    "unsupported",
                    Some(vec!["parallel copper paths form a loop without via barrels that the solver cannot split".to_owned()]),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                ),
                Err(voltage_drop::FlowError::DegenerateNetwork) => (
                    "unsupported",
                    Some(vec!["the resistive network is invalid or degenerate; branch currents cannot be determined".to_owned()]),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                ),
                Err(voltage_drop::FlowError::UnreachableLoad) => {
                    islands = topology.disconnected(&source);
                    let reason = "a load pad is not reachable from the source through routed copper";
                    ("unsupported", Some(vec![reason.to_owned()]), Vec::new(), Vec::new(), Vec::new(), Vec::new())
                }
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
        let total_vias = via_rows.len();
        let listed_vias = total_vias.min(MAX_LISTED);
        let vias_omitted = total_vias - listed_vias;

        let mut reply = json!({
            "revision": self.revision(),
            "voltage_drop": {
                "version": if uniform_plating_scenarios_only { SCENARIO_REPORT_VERSION } else { DROP_REPORT_VERSION },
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
                "islands": islands,
                "method": {
                    "name": "dc_network_v1",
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
                        "barrel_formula": "R = rho * h / (pi * t * (d + t))",
                        "capacity_formula": "I = k * temperature_rise^0.44 * area_mil^0.725",
                        "capacity_k_outer": IPC2221_K_OUTER,
                        "plating_range_nm": [voltage_drop::VIA_PLATING_RANGE_NM.0, voltage_drop::VIA_PLATING_RANGE_NM.1],
                        "drill_floor": "d is the finished hole diameter after plating (plating extends outward from d/2 to d/2 + t); any positive finished hole is supported",
                        "annular_rings": "not modeled; both bounds are raised accordingly",
                        "parallel_vias": "solved by exact resistive nodal analysis when non-via copper forms a forest",
                        "sources": [
                            "https://www.poe-pcba.com/blogs-detail/pcb-knowledge-blog/pcb-via-plating-thickness",
                            "https://jlcpcb.com/blog/pcb-plating-thickness",
                            "IPC-2221B figure 6-4 current-capacity chart",
                            "Infineon AN52209 equation 17 (finished hole barrel mean diameter d + t)",
                            "https://a2z.tools/pcb-via-current-calculator"
                        ]
                    },
                    "zones": "ideal equipotential nodes through the fill's contact lists",
                    "contacts": "junctions where centerlines meet split the resistance exactly, including on arcs; width-only overlaps on straight tracks are approximated with a shift bounded by the overlap length, and width-only overlaps on arcs are refused as ambiguous",
                    "not_checked": ["pad and pin barrels"]
                },
                "uniform_plating_scenarios_only": uniform_plating_scenarios_only,
                "loads": drop_rows,
                "edges": edge_rows.into_iter().take(listed_edges).collect::<Vec<_>>(),
                "edge_total": total_edges,
                "edges_omitted": edges_omitted,
                "vias": via_rows.into_iter().take(listed_vias).collect::<Vec<_>>(),
                "via_total": total_vias,
                "vias_omitted": vias_omitted,
                "findings": findings.into_iter().take(listed_findings).collect::<Vec<_>>(),
                "finding_total": total_findings,
                "findings_omitted": findings_omitted
            }
        });
        if let Some((volts, provenance)) = supply {
            reply["voltage_drop"]["source_voltage"] = json!({"value": volts.to_string(), "unit": "V", "provenance": provenance});
        }
        Ok(reply)
    }
}

/// Pair each voltage with its drop endpoint: the smaller drop gives the higher voltage.
fn sink_voltage(source: f64, low_drop: f64, high_drop: f64) -> Value {
    json!({
        "optimistic": {"value": (source - low_drop).to_string(), "unit": "V"},
        "pessimistic": {"value": (source - high_drop).to_string(), "unit": "V"}
    })
}

/// Branch current can increase with thicker plating. Keep voltage and current
/// paired by run, even when the optimistic drop is larger.
fn edge_row(edge: &voltage_drop::graph::GraphEdge, thin: f64, thick: f64) -> Value {
    json!({
        "object": edge.object,
        "kind": match edge.kind {
            voltage_drop::graph::EdgeKind::Track => "track",
            voltage_drop::graph::EdgeKind::Arc => "arc",
            voltage_drop::graph::EdgeKind::ViaBarrel => "via_barrel",
        },
        "current_a": {
            "pessimistic": {"value": thin.to_string(), "unit": "A"},
            "optimistic": {"value": thick.to_string(), "unit": "A"}
        },
        "drop_v": {
            "pessimistic": {"value": (thin * edge.pessimistic_ohm).to_string(), "unit": "V"},
            "optimistic": {"value": (thick * edge.optimistic_ohm).to_string(), "unit": "V"}
        }
    })
}

/// Zero-current probes need a voltage result but cannot divert barrel current.
fn share_terminals(source: usize, loads: &[voltage_drop::Load]) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(source).chain(loads.iter().filter(|load| load.current_a > 0.0).map(|load| load.node))
}

/// Group parallel via barrels by their layer transition between non-via copper
/// components, compute each via's solved current, transition share, barrel
/// ampacity bounds and utilization, sort worst-utilization-first, and emit
/// `via_current` findings for vias exceeding their barrel limit.
fn build_via_current_table(
    graph: &voltage_drop::graph::RoutedGraph,
    pessimistic: &voltage_drop::Flow,
    optimistic: &voltage_drop::Flow,
    rise_k: f64,
    terminals: impl IntoIterator<Item = usize>,
) -> (Vec<Value>, Vec<Value>) {
    // Non-via connected components partition planar copper regions so separate
    // layer transitions between the same copper layers stay in distinct groups.
    let mut comp_parent: Vec<usize> = (0..graph.node_count).collect();
    let find = |parent: &mut [usize], mut x: usize| {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    };
    for edge in &graph.edges {
        if edge.kind == voltage_drop::graph::EdgeKind::ViaBarrel {
            continue;
        }
        let ra = find(&mut comp_parent, edge.from);
        let rb = find(&mut comp_parent, edge.to);
        if ra != rb {
            comp_parent[rb] = ra;
        }
    }

    // A planar component with only the two consecutive barrel ends and no
    // source or positive load cannot take current, even if it contains stub tracks.
    let mut ports = vec![0usize; graph.node_count];
    for node in terminals {
        ports[find(&mut comp_parent, node)] += 1;
    }
    for edge in &graph.edges {
        if edge.kind == voltage_drop::graph::EdgeKind::ViaBarrel {
            ports[find(&mut comp_parent, edge.from)] += 1;
            ports[find(&mut comp_parent, edge.to)] += 1;
        }
    }

    type TransitionKey = (usize, usize, Uuid, Uuid);
    struct GroupTotals {
        vias: BTreeSet<Uuid>,
        pessimistic_a: f64,
        optimistic_a: f64,
    }
    #[derive(Clone, Copy)]
    struct Peak {
        group: TransitionKey,
        from_layer: Uuid,
        to_layer: Uuid,
        amps: f64,
    }
    struct ViaBest {
        thin: Peak,
        thick: Peak,
    }

    let mut groups: BTreeMap<TransitionKey, GroupTotals> = BTreeMap::new();
    let mut per_via: BTreeMap<Uuid, ViaBest> = BTreeMap::new();
    // Graph extraction emits each via's consecutive segments in stack order.
    // Count a series run once for shares, retaining its peak in each solve.
    let mut end = 0;
    while end < graph.edges.len() {
        let start = end;
        let edge = &graph.edges[start];
        end += 1;
        if edge.kind != voltage_drop::graph::EdgeKind::ViaBarrel {
            continue;
        }
        while let Some(next) = graph.edges.get(end)
            && next.kind == edge.kind
            && next.object == edge.object
            && next.from == graph.edges[end - 1].to
            && ports[find(&mut comp_parent, next.from)] == 2
        {
            end += 1;
        }
        let last = &graph.edges[end - 1];
        let Some(to_layer) = last.barrel_to else { continue };
        let ca = find(&mut comp_parent, edge.from);
        let cb = find(&mut comp_parent, last.to);
        let key: TransitionKey = (ca.min(cb), ca.max(cb), edge.layer.min(to_layer), edge.layer.max(to_layer));
        let peak = |flow: &voltage_drop::Flow| flow.edge_currents_a[start..end].iter().copied().fold(0.0, f64::max);
        let i_pess = peak(pessimistic);
        let i_opt = peak(optimistic);
        let totals = groups.entry(key).or_insert_with(|| GroupTotals { vias: BTreeSet::new(), pessimistic_a: 0.0, optimistic_a: 0.0 });
        totals.vias.insert(edge.object);
        totals.pessimistic_a += i_pess;
        totals.optimistic_a += i_opt;

        // Contacts on intermediate layers can move the peak to another segment.
        let thin = Peak { group: key, from_layer: edge.layer, to_layer, amps: i_pess };
        let thick = Peak { amps: i_opt, ..thin };
        let best = per_via.entry(edge.object).or_insert(ViaBest { thin, thick });
        if i_pess > best.thin.amps {
            best.thin = thin;
        }
        if i_opt > best.thick.amps {
            best.thick = thick;
        }
    }

    struct ViaRecord {
        id: Uuid,
        drill_nm: i64,
        from_layer: Uuid,
        to_layer: Uuid,
        parallel_vias: usize,
        optimistic_transition: Option<Value>,
        i_opt: f64,
        i_pess: f64,
        share: Option<(f64, f64)>,
        cap_pess: f64,
        cap_opt: f64,
        u_opt: f64,
        u_pess: f64,
        util_high: f64,
        status: &'static str,
    }

    let mut records = Vec::with_capacity(per_via.len());
    for (id, best) in per_via {
        let Some(&drill_nm) = graph.via_drills_nm.get(&id) else { continue };
        let voltage_drop::BarrelCapacity::Range { pessimistic_a: cap_pess, optimistic_a: cap_opt } =
            voltage_drop::via_barrel_capacity_bounds_a(drill_nm, rise_k)
        else {
            continue;
        };
        let thin = &groups[&best.thin.group];
        let thick = &groups[&best.thick.group];
        let share = if thin.pessimistic_a > 0.0 || thick.optimistic_a > 0.0 {
            let s_opt = if thick.optimistic_a > 0.0 { best.thick.amps / thick.optimistic_a } else { 0.0 };
            let s_pess = if thin.pessimistic_a > 0.0 { best.thin.amps / thin.pessimistic_a } else { 0.0 };
            Some((s_opt, s_pess))
        } else {
            None
        };
        let u_opt = best.thick.amps / cap_opt;
        let u_pess = best.thin.amps / cap_pess;
        let util_low = u_opt.min(u_pess);
        let util_high = u_opt.max(u_pess);
        // On loops, mixed plating can move utilization outside both runs.
        // Report observed overloads without asserting a verdict for the range.
        let status = match pessimistic.has_cycle {
            true if util_low > 1.0 => "over_both_scenarios",
            true if util_high > 1.0 => "over_one_scenario",
            true => "no_observed_overload",
            false if util_low > 1.0 => "exceeded",
            false if util_high > 1.0 => "straddles",
            false => "within",
        };
        records.push(ViaRecord {
            id,
            drill_nm,
            from_layer: best.thin.from_layer,
            to_layer: best.thin.to_layer,
            parallel_vias: thin.vias.len(),
            optimistic_transition: (best.thick.group != best.thin.group).then(|| {
                json!({
                    "from_layer": best.thick.from_layer,
                    "to_layer": best.thick.to_layer,
                    "parallel_vias": thick.vias.len()
                })
            }),
            i_opt: best.thick.amps,
            i_pess: best.thin.amps,
            share,
            cap_pess,
            cap_opt,
            u_opt,
            u_pess,
            util_high,
            status,
        });
    }

    // Sort deterministically by worst utilization descending, then current descending, then via UUID.
    records.sort_by(|left, right| {
        right.util_high.total_cmp(&left.util_high).then_with(|| right.i_pess.total_cmp(&left.i_pess)).then_with(|| left.id.cmp(&right.id))
    });

    let mut via_rows = Vec::with_capacity(records.len());
    let mut findings = Vec::new();
    for rec in records {
        let share_json = match rec.share {
            Some((s_opt, s_pess)) => json!({"optimistic": s_opt, "pessimistic": s_pess}),
            None => Value::Null,
        };
        if rec.util_high > 1.0 {
            let (bound, current, capacity, utilization) = if rec.u_opt > 1.0 {
                ("optimistic", rec.i_opt, rec.cap_opt, rec.u_opt)
            } else {
                ("pessimistic", rec.i_pess, rec.cap_pess, rec.u_pess)
            };
            let scenario = if !pessimistic.has_cycle {
                ""
            } else if rec.u_opt > 1.0 {
                "In the uniform 35 µm scenario, "
            } else {
                "In the uniform 20 µm scenario, "
            };
            let message = format!(
                "{scenario}Via {} carries {current:.3} A ({:.0}% of {bound} {capacity:.3} A barrel limit at {rise_k:.0} K rise).",
                rec.id,
                utilization * 100.0,
            );
            findings.push(json!({
                "kind": "via_current",
                "message": message,
                "items": [rec.id.to_string()],
                "detail": {
                    "status": rec.status,
                    "drill_nm": rec.drill_nm,
                    "from_layer": rec.from_layer,
                    "to_layer": rec.to_layer,
                    "parallel_vias": rec.parallel_vias,
                    "optimistic_transition": rec.optimistic_transition,
                    "current_a": {"optimistic": rec.i_opt, "pessimistic": rec.i_pess},
                    "capacity_a": {"pessimistic": rec.cap_pess, "optimistic": rec.cap_opt},
                    "utilization": {"optimistic": rec.u_opt, "pessimistic": rec.u_pess},
                    "share": share_json
                }
            }));
        }
        via_rows.push(json!({
            "object": rec.id,
            "drill_nm": rec.drill_nm,
            "from_layer": rec.from_layer,
            "to_layer": rec.to_layer,
            "parallel_vias": rec.parallel_vias,
            "optimistic_transition": rec.optimistic_transition,
            "current_a": {
                "optimistic": {"value": format!("{}", rec.i_opt), "unit": "A"},
                "pessimistic": {"value": format!("{}", rec.i_pess), "unit": "A"}
            },
            "share": share_json,
            "capacity_a": {
                "pessimistic": {"value": format!("{}", rec.cap_pess), "unit": "A"},
                "optimistic": {"value": format!("{}", rec.cap_opt), "unit": "A"}
            },
            "utilization": {
                "optimistic": rec.u_opt,
                "pessimistic": rec.u_pess
            },
            "status": rec.status
        }));
    }
    (via_rows, findings)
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
