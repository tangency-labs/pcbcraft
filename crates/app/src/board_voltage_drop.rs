//! View-local DC voltage-drop trial. The card owns input and presentation, while the shared
//! engine queries own net identity, eligible pads and all electrical calculation.
use crate::{PcbApp, ViewId, board_clipboard::editable_straight_track, editor_view::DocumentTarget};
use egui::{Rect, Ui};
use pcbcraft_chrome::{controls, properties, shell, workspace};
use pcbcraft_engine::{
    Session,
    board::{
        power::VOLTAGE_DROP,
        view::{BoardTarget, BoardView},
    },
    library::parts::Quantity,
    nets::ClassTarget,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const CONTEXT: &str = "pcb.voltage_drop_context";
const MAX_LOADS: usize = 64;
const PAGE: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct PadAddress {
    footprint: String,
    pad: String,
}

impl PadAddress {
    /// Scope named choices and fields to the exact footprint and pad, not the displayed label.
    fn key(&self) -> String {
        json!([self.footprint, self.pad]).to_string()
    }
}

#[derive(Debug, Deserialize)]
struct Pad {
    target: PadAddress,
    reference: String,
    component: Option<String>,
    terminal: Option<String>,
}

impl Pad {
    /// Always make the selected terminal readable; include placement identity for ambiguous labels.
    fn label(&self, candidates: &[Pad]) -> String {
        if self.reference.is_empty()
            || candidates.iter().any(|pad| self.target != pad.target && self.reference == pad.reference && self.target.pad == pad.target.pad)
        {
            return format!("{} · pad {} ({})", self.reference, self.target.pad, self.target.footprint);
        }
        format!("{} · pad {}", self.reference, self.target.pad)
    }

    /// Cosmetic annotation changes do not invalidate a trial, but terminal/placement changes do.
    fn same_binding(&self, other: &Self) -> bool {
        self.target == other.target && self.component == other.component && self.terminal == other.terminal
    }
}

#[derive(Debug, Deserialize)]
struct Net {
    target: ClassTarget,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Preparation {
    revision: u64,
    voltage_drop_context: Context,
}

#[derive(Debug, Deserialize)]
struct Context {
    board: BoardTarget,
    track: Uuid,
    net: Net,
    pads: Vec<Pad>,
}

impl Context {
    /// Trial roles survive a different seed track or label only on the same scoped net and
    /// accepted pad bindings. Preparation orders candidates by address before comparison.
    fn same_binding(&self, other: &Self) -> bool {
        self.board == other.board
            && self.net.target == other.net.target
            && self.pads.len() == other.pads.len()
            && self.pads.iter().zip(&other.pads).all(|(left, right)| left.same_binding(right))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Opening {
    board: BoardTarget,
    root: u64,
}

impl Opening {
    /// The same UUIDs may be present in a subsequent opening; reports must not follow them there.
    fn of(app: &PcbApp, view: ViewId) -> Option<Self> {
        let view = app.views.view(view)?;
        view.input(&app.session)?;
        let DocumentTarget::Board(board) = view.target()? else { return None };
        Some(Self { board, root: app.session.history_root_revision() })
    }

    /// Capture the context through the same public command used by the agent, with explicit board.
    fn prepare(self, session: &mut Session, track: Uuid) -> Result<Preparation, String> {
        let value = session.execute(CONTEXT, &json!({"board":self.board.board,"track":track})).map_err(|error| error.to_string())?;
        let mut prepared: Preparation = serde_json::from_value(value).map_err(|error| format!("Invalid voltage-drop context: {error}"))?;
        if prepared.revision != session.revision()
            || prepared.voltage_drop_context.board != self.board
            || prepared.voltage_drop_context.track != track
        {
            return Err("The voltage-drop context belongs to a different board snapshot.".into());
        }
        prepared.voltage_drop_context.pads.sort_unstable_by(|left, right| left.target.cmp(&right.target));
        Ok(prepared)
    }
}

#[derive(Debug)]
struct Load {
    pad: PadAddress,
    current: String,
}

#[derive(Debug)]
struct Draft {
    opening: Opening,
    prepared: Preparation,
    source: Option<PadAddress>,
    loads: Vec<Load>,
    rise: String,
    supply: String,
    budget: String,
}

impl Draft {
    /// A positive temperature-rise trial is visible and editable; never choose a pad or current.
    fn new(opening: Opening, prepared: Preparation) -> Self {
        Self { opening, prepared, source: None, loads: vec![], rise: "10 K".into(), supply: String::new(), budget: String::new() }
    }

    /// After an edit re-check the full accepted pad binding and net against the original seed.
    /// Changes to widths alone preserve the draft; a remap/split never silently reuses the loads.
    fn refresh(&mut self, session: &mut Session) -> Result<(), String> {
        if self.prepared.revision == session.revision() {
            return Ok(());
        }
        let before = &self.prepared.voltage_drop_context;
        let after = self.opening.prepare(session, before.track)?;
        if !before.same_binding(&after.voltage_drop_context) {
            return Err("The net or its pad assignments changed. Use the selected track to review the source and loads again.".into());
        }
        self.prepared = after;
        Ok(())
    }

    /// Canonical quantity strings go to the solver without parsing and reformatting through floats.
    fn request(&self) -> Result<Value, String> {
        let Some(source) = &self.source else {
            return Err("Choose a source pad.".into());
        };
        let context = &self.prepared.voltage_drop_context;
        if self.loads.is_empty() || self.loads.len() > MAX_LOADS {
            return Err(format!("Choose 1 to {MAX_LOADS} load pads."));
        }
        let mut seen = std::collections::BTreeSet::from([source]);
        let mut loads = Vec::with_capacity(self.loads.len());
        for load in &self.loads {
            if !seen.insert(&load.pad) {
                return Err("The source and each load must use a different pad.".into());
            }
            let label = format!("{} current", self.pad_label(&load.pad));
            loads.push(json!({"target":load.pad,"current":input(Quantity::Current, &load.current, &label, false)?}));
        }
        let mut params = json!({
            "board":self.opening.board.board, "target":context.net.target, "source":source,
            "loads":loads, "temperature_rise":input(Quantity::Temperature, &self.rise, "Trial rise", true)?,
        });
        if !self.supply.trim().is_empty() {
            let supply = Quantity::Voltage.parse(&self.supply).map_err(|error| format!("Source voltage: {error}"))?;
            params["source_voltage"] = json!({"value": supply.value(), "unit": supply.unit()});
        }
        if !self.budget.trim().is_empty() {
            params["max_drop"] = input(Quantity::Voltage, &self.budget, "Drop limit", true)?;
        }
        Ok(params)
    }

    /// Find the readable label for a pad from this board's accepted snapshot, not by name lookup.
    fn pad_label(&self, address: &PadAddress) -> String {
        let pads = &self.prepared.voltage_drop_context.pads;
        pads.binary_search_by(|pad| pad.target.cmp(address))
            .map_or_else(|_| format!("{} · pad {}", address.footprint, address.pad), |index| pads[index].label(pads))
    }
}

/// Validate display text with the shared canonical SI parser, then apply the command's sign rule.
fn input(kind: Quantity, text: &str, label: &str, positive: bool) -> Result<Value, String> {
    let value = kind.parse(text).map_err(|error| format!("{label}: {error}"))?;
    if value.value().starts_with('-') || positive && value.value() == "0" {
        return Err(format!("{label} must be {}.", if positive { "positive" } else { "nonnegative" }));
    }
    Ok(json!({"value":value.value(),"unit":value.unit()}))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Range {
    low: f64,
    high: f64,
}

#[derive(Debug, Deserialize)]
struct Volts {
    value: String,
    unit: String,
}

impl Volts {
    /// A malformed, negative, or nonfinite solver quantity cannot appear as a measured result.
    fn value(&self) -> Option<f64> {
        self.signed().filter(|number| *number >= 0.)
    }

    /// A negative rail or a drop exceeding the supply can give a negative pin voltage.
    fn signed(&self) -> Option<f64> {
        let number: f64 = self.value.parse().ok()?;
        (self.unit == "V" && number.is_finite()).then_some(number)
    }
}

#[derive(Debug, Deserialize)]
struct DropBounds {
    optimistic: Volts,
    pessimistic: Volts,
}

impl DropBounds {
    fn sink_range(self) -> Result<Range, String> {
        let low = self.pessimistic.signed().ok_or("Invalid pessimistic sink voltage.")?;
        let high = self.optimistic.signed().ok_or("Invalid optimistic sink voltage.")?;
        if high < low {
            return Err("The analysis returned reversed sink voltages.".into());
        }
        Ok(Range { low, high })
    }

    fn runs(self) -> Result<(f64, f64), String> {
        let thick = self.optimistic.value().ok_or("Invalid optimistic voltage drop.")?;
        let thin = self.pessimistic.value().ok_or("Invalid pessimistic voltage drop.")?;
        Ok((thick, thin))
    }

    /// Load endpoints, unlike branch contributions, arrive in ascending order.
    fn range(self) -> Result<Range, String> {
        let (low, high) = self.runs()?;
        if high < low {
            return Err("The analysis returned reversed voltage bounds.".into());
        }
        Ok(Range { low, high })
    }
}

impl Range {
    /// A crossing interval is inconclusive, even when the solver issued no over-budget finding.
    fn assessment(self, limit: Option<f64>, scenarios_only: bool) -> &'static str {
        match limit {
            Some(_) if scenarios_only => "Mixed plating not evaluated · no budget verdict",
            Some(limit) if self.low > limit => "Above limit",
            Some(limit) if self.high <= limit => "Within trial limit",
            Some(_) => "Straddles limit",
            None => "",
        }
    }

    /// Show both endpoints unless they are exactly the same; no absent measurement becomes zero.
    fn label(self) -> String {
        if self.low == self.high { voltage(self.low) } else { format!("{} – {}", voltage(self.low), voltage(self.high)) }
    }
}

/// Keep sub-millivolt estimates readable while leaving enough significant figures for comparison.
fn voltage(value: f64) -> String {
    if value < 0. {
        return format!("-{}", voltage(-value));
    }
    if value == 0. {
        return "0 V".into();
    }
    if value < 0.000_001 {
        return format!("{:.3} nV", value * 1.0e9);
    }
    if value < 0.001 {
        return format!("{:.3} µV", value * 1.0e6);
    }
    if value < 1. {
        return format!("{:.3} mV", value * 1.0e3);
    }
    format!("{value:.3} V")
}

/// Format current estimates consistently with voltage drops.
fn current(value: f64) -> String {
    if value == 0. {
        return "0 A".into();
    }
    if value < 0.001 {
        return format!("{:.3} µA", value * 1.0e6);
    }
    if value < 1. {
        return format!("{:.3} mA", value * 1.0e3);
    }
    format!("{value:.3} A")
}

fn current_range_label(low: f64, high: f64) -> String {
    if (high - low).abs() <= 1e-9 { current(low) } else { format!("{} – {}", current(low), current(high)) }
}

fn percent_range_label(low: f64, high: f64) -> String {
    if (high - low).abs() <= 1e-4 { format!("{:.1}%", high * 100.) } else { format!("{:.1}% – {:.1}%", low * 100., high * 100.) }
}

#[derive(Debug, Deserialize)]
struct Amps {
    value: String,
    unit: String,
}

impl Amps {
    fn value(&self) -> Option<f64> {
        let number: f64 = self.value.parse().ok()?;
        (self.unit == "A" && number.is_finite() && number >= 0.).then_some(number)
    }
}

#[derive(Debug, Deserialize)]
struct CurrentBounds {
    optimistic: Amps,
    pessimistic: Amps,
}

impl CurrentBounds {
    /// Both plating runs carry valid currents; in unequal parallel via arrays
    /// one via's current can shift slightly either way between plating bounds.
    fn ordered(self) -> Result<(f64, f64), String> {
        let a = self.optimistic.value().ok_or("Invalid optimistic via current.")?;
        let b = self.pessimistic.value().ok_or("Invalid pessimistic via current.")?;
        Ok((a.min(b), a.max(b)))
    }
}

#[derive(Debug, Deserialize)]
struct CapacityBounds {
    pessimistic: Amps,
    optimistic: Amps,
}

impl CapacityBounds {
    fn range(self) -> Result<Range, String> {
        let low = self.pessimistic.value().ok_or("Invalid pessimistic via capacity.")?;
        let high = self.optimistic.value().ok_or("Invalid optimistic via capacity.")?;
        if high < low {
            return Err("The analysis returned reversed via capacity bounds.".into());
        }
        Ok(Range { low, high })
    }
}

#[derive(Debug, Deserialize)]
struct FloatBounds {
    optimistic: f64,
    pessimistic: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ViaStatus {
    Within,
    Straddles,
    Exceeded,
    NoObservedOverload,
    OverOneScenario,
    OverBothScenarios,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ViaSort {
    #[default]
    Utilization,
    Current,
}

impl ViaSort {
    fn label(self, omitted: usize) -> &'static str {
        match (self, omitted) {
            (Self::Utilization, 0) => "Sort: Utilization",
            (Self::Current, 0) => "Sort: Current",
            (Self::Utilization, _) => "Sort listed vias: Utilization",
            (Self::Current, _) => "Sort listed vias: Current",
        }
    }
}

#[derive(Debug, Deserialize)]
struct PeakTransition {
    parallel_vias: usize,
}

#[derive(Debug, Deserialize)]
struct ViaWire {
    object: Uuid,
    drill_nm: i64,
    parallel_vias: usize,
    optimistic_transition: Option<PeakTransition>,
    current_a: CurrentBounds,
    share: Option<FloatBounds>,
    capacity_a: CapacityBounds,
    utilization: FloatBounds,
    status: ViaStatus,
}

#[derive(Clone, Debug)]
struct ViaRow {
    object: Uuid,
    drill_nm: i64,
    current_low_a: f64,
    current_high_a: f64,
    share_label: String,
    capacity_a: Range,
    util_low: f64,
    util_high: f64,
    status: ViaStatus,
}

impl ViaRow {
    fn parse(wire: ViaWire) -> Result<Self, String> {
        let (current_low_a, current_high_a) = wire.current_a.ordered()?;
        let capacity_a = wire.capacity_a.range()?;
        let FloatBounds { optimistic, pessimistic } = wire.utilization;
        if !optimistic.is_finite() || !pessimistic.is_finite() || optimistic < 0. || pessimistic < 0. {
            return Err("Invalid via utilization bounds.".into());
        }
        let (util_low, util_high) = (optimistic.min(pessimistic), optimistic.max(pessimistic));
        let share_label = match wire.share {
            Some(share) => {
                if !share.optimistic.is_finite() || !share.pessimistic.is_finite() || share.optimistic < 0. || share.pessimistic < 0. {
                    return Err("Invalid via share bounds.".into());
                }
                let FloatBounds { optimistic, pessimistic } = share;
                if let Some(other) = wire.optimistic_transition {
                    format!(
                        " · thin {:.0}% of {} · thick {:.0}% of {}",
                        pessimistic * 100.,
                        wire.parallel_vias,
                        optimistic * 100.,
                        other.parallel_vias
                    )
                } else if wire.parallel_vias > 1 {
                    format!(" · {} of {}", percent_range_label(optimistic.min(pessimistic), optimistic.max(pessimistic)), wire.parallel_vias)
                } else {
                    String::new()
                }
            }
            None => String::new(),
        };
        Ok(Self {
            object: wire.object,
            drill_nm: wire.drill_nm,
            current_low_a,
            current_high_a,
            share_label,
            capacity_a,
            util_low,
            util_high,
            status: wire.status,
        })
    }
}

fn sorted_vias(vias: &[ViaRow], sort: ViaSort) -> Vec<&ViaRow> {
    let mut rows: Vec<&ViaRow> = vias.iter().collect();
    match sort {
        ViaSort::Utilization => rows.sort_by(|left, right| {
            right
                .util_high
                .total_cmp(&left.util_high)
                .then_with(|| right.current_high_a.total_cmp(&left.current_high_a))
                .then_with(|| left.object.cmp(&right.object))
        }),
        ViaSort::Current => rows.sort_by(|left, right| {
            right
                .current_high_a
                .total_cmp(&left.current_high_a)
                .then_with(|| right.util_high.total_cmp(&left.util_high))
                .then_with(|| left.object.cmp(&right.object))
        }),
    }
    rows
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Track,
    Arc,
    ViaBarrel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Calculated,
    Unknown,
    Unsupported,
}

#[derive(Debug, Deserialize)]
struct LoadWire {
    target: PadAddress,
    drop_v: DropBounds,
    sink_voltage_v: Option<DropBounds>,
}

#[derive(Debug)]
struct LoadRow {
    pad: PadAddress,
    drop: Range,
    sink: Option<Range>,
}

#[derive(Debug, Deserialize)]
struct EdgeWire {
    kind: Kind,
    object: Uuid,
    drop_v: DropBounds,
}

#[derive(Debug, Deserialize)]
struct Island {
    pins: Vec<String>,
    objects: Vec<Uuid>,
    fills: Vec<(Uuid, Uuid, usize)>,
}

/// Match the numbered legend to the board without changing selection or layer colors.
fn island_color(index: usize) -> egui::Color32 {
    egui::ecolor::Hsva::new((0.9 + index as f32 * 0.618_034).fract(), 0.8, 1., 1.).into()
}

#[derive(Debug, Deserialize)]
struct WireReport {
    #[serde(default)]
    islands: Vec<Island>,
    version: u8,
    board: BoardTarget,
    net: Net,
    source: PadAddress,
    status: Status,
    reasons: Vec<String>,
    max_drop: Option<Volts>,
    #[serde(default)]
    uniform_plating_scenarios_only: bool,
    loads: Vec<LoadWire>,
    edges: Vec<EdgeWire>,
    edges_omitted: usize,
    #[serde(default)]
    vias: Vec<ViaWire>,
    #[serde(default)]
    vias_omitted: usize,
}

#[derive(Debug, Deserialize)]
struct Answer {
    revision: u64,
    voltage_drop: WireReport,
}

#[derive(Debug)]
struct ObjectRow {
    kind: Kind,
    object: Uuid,
    total: Option<Range>,
}

#[derive(Debug)]
struct Report {
    islands: Vec<Island>,
    revision: u64,
    status: Status,
    reasons: Vec<String>,
    budget: Option<f64>,
    uniform_plating_scenarios_only: bool,
    loads: Vec<LoadRow>,
    vias: Vec<ViaRow>,
    vias_omitted: usize,
    objects: Vec<ObjectRow>,
    edges_omitted: usize,
}

impl Report {
    /// Validate the returned identity and role order before any result can navigate the board.
    fn parse(value: Value, draft: &Draft) -> Result<Self, String> {
        let Answer { revision, voltage_drop: report } =
            serde_json::from_value(value).map_err(|error| format!("Invalid voltage-drop report: {error}"))?;
        if report.version != 1
            || report.board != draft.opening.board
            || revision != draft.prepared.revision
            || report.net.target != draft.prepared.voltage_drop_context.net.target
            || Some(&report.source) != draft.source.as_ref()
            || (report.status == Status::Calculated
                && (report.loads.len() != draft.loads.len() || !report.loads.iter().zip(&draft.loads).all(|(row, load)| row.target == load.pad)))
        {
            return Err("The voltage-drop result does not match this trial.".into());
        }
        let budget = report.max_drop.as_ref().map(|value| value.value().ok_or("Invalid reported drop limit.")).transpose()?;
        let loads = report
            .loads
            .into_iter()
            .map(|row| {
                let sink = row.sink_voltage_v.map(DropBounds::sink_range).transpose()?;
                Ok(LoadRow { pad: row.target, drop: row.drop_v.range()?, sink })
            })
            .collect::<Result<_, String>>()?;
        let vias = report.vias.into_iter().map(ViaRow::parse).collect::<Result<Vec<_>, String>>()?;
        let objects = object_rows(report.edges, report.edges_omitted != 0)?;
        Ok(Self {
            revision,
            status: report.status,
            islands: report.islands,
            reasons: report.reasons,
            budget,
            uniform_plating_scenarios_only: report.uniform_plating_scenarios_only,
            loads,
            vias,
            vias_omitted: report.vias_omitted,
            objects,
            edges_omitted: report.edges_omitted,
        })
    }
}

/// A physical object may appear on several graph edges. Sum only complete reports, and never
/// claim that the sum predicts improvement for any one load. Incomplete reports are not ranked.
fn object_rows(edges: Vec<EdgeWire>, truncated: bool) -> Result<Vec<ObjectRow>, String> {
    let mut groups = BTreeMap::new();
    for edge in edges {
        let (thick, thin) = edge.drop_v.runs()?;
        let (total_thick, total_thin) = groups.entry((edge.kind, edge.object)).or_insert((0., 0.));
        *total_thick += thick;
        *total_thin += thin;
    }
    let mut rows: Vec<_> = groups
        .into_iter()
        .map(|((kind, object), (thick, thin))| {
            let range = Range { low: thick.min(thin), high: thick.max(thin) };
            ObjectRow { kind, object, total: (!truncated).then_some(range) }
        })
        .collect();
    if !truncated {
        rows.sort_by(|left, right| {
            let pessimistic = |row: &ObjectRow| row.total.map_or(0., |total| total.high);
            pessimistic(right).total_cmp(&pessimistic(left))
        });
    }
    Ok(rows)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choose {
    Source,
    Load,
}

#[derive(Debug, Default)]
struct Picker {
    role: Option<Choose>,
    query: String,
    page: usize,
}

/// One disposable card and trial per board view, outside arrangements and project history.
#[derive(Debug)]
pub(super) struct Card {
    pub(super) open: bool,
    collapsed: bool,
    conditions: bool,
    draft: Option<Draft>,
    report: Option<Report>,
    notice: Option<String>,
    picker: Picker,
    object_page: usize,
    via_page: usize,
    via_sort: ViaSort,
}

impl Default for Card {
    /// New views have no captured board, manual inputs, or stale report.
    fn default() -> Self {
        Self {
            open: false,
            collapsed: false,
            conditions: true,
            draft: None,
            report: None,
            notice: None,
            picker: Picker::default(),
            object_page: 0,
            via_page: 0,
            via_sort: ViaSort::Utilization,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
enum Action {
    #[default]
    None,
    Rebind,
    Run,
    Locate(Uuid, u64),
}

/// Current immutable board data and local selection controls used while painting result rows.
#[derive(Clone, Copy)]
struct TrackRows<'a> {
    board: BoardView<'a>,
    hidden_layers: &'a BTreeSet<String>,
    tracks_enabled: bool,
    idle: bool,
}

impl TrackRows<'_> {
    /// Check only the displayed track's UUID and view filters; dispatch independently rechecks.
    fn locate_availability(self, track: Uuid, current: bool) -> Result<(), &'static str> {
        if !current {
            return Err("Run again before locating an out-of-date result.");
        }
        if !self.idle {
            return Err("Finish or cancel the current editor operation before locating a track.");
        }
        editable_straight_track(self.board, self.hidden_layers, self.tracks_enabled, track).map(|_| ())
    }
}

impl Card {
    /// Never project a previous opening's or revision's connectivity onto live copper.
    fn current_islands(&self, board: BoardTarget, root: u64, revision: u64) -> &[Island] {
        if self.open
            && self.draft.as_ref().is_some_and(|draft| draft.opening == Opening { board, root })
            && let Some(report) = &self.report
            && report.status == Status::Unsupported
            && report.revision == revision
        {
            &report.islands
        } else {
            &[]
        }
    }

    /// Draw on the owning Layout pane only, using its camera and visibility filters.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_islands(
        &self,
        p: &egui::Painter,
        rect: Rect,
        camera: &crate::canvas_camera::Camera,
        board: BoardView<'_>,
        hidden: &BTreeSet<String>,
        root: u64,
        revision: u64,
    ) {
        let islands = self.current_islands(board.target, root, revision);
        if islands.is_empty() {
            return;
        }
        let mut objects = BTreeMap::new();
        let mut pins = BTreeMap::new();
        let mut owners = BTreeSet::new();
        let mut fills = BTreeMap::new();
        for (index, island) in islands.iter().enumerate() {
            let color = island_color(index);
            objects.extend(island.objects.iter().map(|id| (*id, color)));
            fills.extend(island.fills.iter().map(|key| (*key, color)));
            for pin in &island.pins {
                if let Some((owner, number)) = pin.split_once(':') {
                    owners.insert(owner.to_owned());
                    pins.insert((owner, number), color);
                }
            }
        }
        if !fills.is_empty()
            && let Some(Ok(fill)) = board.filled_zones()
        {
            for zone in &fill.zones {
                if hidden.contains(&zone.layer.to_string()) {
                    continue;
                }
                for (index, island) in zone.islands.iter().enumerate() {
                    if let Some(color) = fills.get(&(zone.id, zone.layer, index)) {
                        crate::board_fills::paint_island(p, rect, camera, island, color.gamma_multiply(0.45));
                    }
                }
            }
        }
        for track in board.tracks() {
            if let Some(&color) = objects.get(&track.id)
                && !hidden.contains(&track.layer.to_string())
            {
                p.line_segment([camera.screen(track.start, rect), camera.screen(track.end, rect)], (4., color));
            }
        }
        let mut labels = pcbcraft_chrome::board::TrackLabels::new(p.clone());
        for arc in board.arc_tracks() {
            if let Some(&color) = objects.get(&arc.id)
                && !hidden.contains(&arc.layer.to_string())
            {
                crate::board_tracks::paint_arc(p, camera, rect, arc, color, &mut labels);
            }
        }
        if board
            .layers()
            .iter()
            .any(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper && !hidden.contains(&layer.id.to_string()))
        {
            for via in board.vias() {
                if let Some(&color) = objects.get(&via.id) {
                    p.circle_stroke(camera.screen(via.at, rect), 6., (3., color));
                }
            }
        }
        for footprint in board.footprints_for_ids(&owners) {
            for pad in &footprint.pads {
                if let Some(&color) = pins.get(&(footprint.id.as_str(), pad.number.as_str()))
                    && crate::board_canvas::pad_visible(pad, board, hidden)
                {
                    p.circle_stroke(camera.screen(pad.center, rect), 10., (3., color));
                }
            }
        }
    }

    /// Discard the whole trial when its physical board or opening changes.
    fn retain(&mut self, opening: Opening) {
        if self.draft.as_ref().is_some_and(|draft| draft.opening != opening) {
            *self = Self::default();
        }
    }

    /// Capture an explicitly selected seed. Preserve inputs on the same net and accepted pads,
    /// and retain its report only while it still describes the current revision.
    fn bind(&mut self, opening: Opening, session: &mut Session, track: Uuid) {
        let prepared = match opening.prepare(session, track) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.notice = Some(error);
                return;
            }
        };
        if let Some(draft) = &mut self.draft
            && draft.opening == opening
            && draft.prepared.voltage_drop_context.same_binding(&prepared.voltage_drop_context)
        {
            if self.report.as_ref().is_some_and(|report| report.revision != prepared.revision) {
                self.report = None;
                self.object_page = 0;
                self.via_page = 0;
            }
            draft.prepared = prepared;
            self.notice = None;
        } else {
            *self = Self { open: true, draft: Some(Draft::new(opening, prepared)), ..Self::default() };
        }
    }

    /// Discard an obsolete row before validating a new run; never navigate results of a failed run.
    fn run(&mut self, session: &mut Session) {
        self.report = None;
        self.notice = None;
        self.object_page = 0;
        self.via_page = 0;
        let Some(draft) = &mut self.draft else { return };
        let run = (|| {
            let request = draft.request()?;
            draft.refresh(session)?;
            let value = session.execute(VOLTAGE_DROP, &request).map_err(|error| error.to_string())?;
            Report::parse(value, draft)
        })();
        match run {
            Ok(report) => {
                self.conditions = report.status != Status::Calculated;
                self.report = Some(report);
            }
            Err(error) => self.notice = Some(error),
        }
    }

    /// Close or hide details without renaming the draft; only a change to conditions clears results.
    fn show(&mut self, ui: &Ui, area: Rect, view: ViewId, revision: u64, tracks: TrackRows<'_>, selection: Option<Uuid>) -> (Rect, Action) {
        if !self.open {
            return (Rect::NOTHING, Action::None);
        }
        let mut action = Action::None;
        let mut close = false;
        let scope = format!("voltage_drop:{}", view.0);
        let (rect, collapse) = workspace::named_floating_card(
            ui,
            ui.scope_id().with(("voltage_drop", view.0)),
            "Voltage Drop",
            area,
            self.collapsed,
            &format!("{scope}:collapse"),
            |ui| {
                properties::inspector_body(ui);
                let run = if self.report.is_some() { "Run again" } else { "Run" };
                ui.horizontal(|ui| {
                    if self.draft.is_some() && controls::named_button(ui, tracks.idle, run, format!("{scope}:run")).clicked() {
                        action = Action::Run;
                    }
                    close = controls::named_button(ui, true, "Close", format!("{scope}:close")).clicked();
                });
                if let Some(notice) = &self.notice {
                    ui.label(shell::error(notice));
                }
                let change = self.draft.is_some();
                if controls::named_button(
                    ui,
                    tracks.idle && selection.is_some(),
                    if change { "Change trial from selection" } else { "Start trial from selection" },
                    format!("{scope}:rebind"),
                )
                .on_hover_text("Keep conditions if the selected track is on the same net and the pad assignments are unchanged.")
                .clicked()
                {
                    action = Action::Rebind;
                }
                let Some(draft) = &mut self.draft else {
                    ui.label("Select one unlocked straight track to start a trial.");
                    return;
                };
                ui.strong(draft.prepared.voltage_drop_context.net.name.as_deref().unwrap_or("Unnamed net"));
                if !self.conditions
                    && let Some(source) = &draft.source
                {
                    ui.label(shell::dim(format!("Source: {} · trial rise {}", draft.pad_label(source), draft.rise)));
                } else {
                    ui.label(shell::dim(format!("{} load(s) · trial rise {}", draft.loads.len(), draft.rise)));
                }
                if controls::named_button(
                    ui,
                    true,
                    if self.conditions { "Hide conditions" } else { "Edit conditions" },
                    format!("{scope}:conditions"),
                )
                .clicked()
                {
                    self.conditions = !self.conditions;
                }
                if self.conditions && fields(ui, draft, &mut self.picker, &scope) {
                    self.report = None;
                    self.notice = None;
                    self.object_page = 0;
                    self.via_page = 0;
                    action = Action::None;
                }
                if let Some(report) = &self.report {
                    let current = report.revision == revision;
                    if !current {
                        ui.label(shell::dim("Board changed. Run again to refresh these results."));
                    }
                    if let Some(id) = results(ui, draft, report, &mut self.object_page, &mut self.via_page, &mut self.via_sort, &scope, |id| {
                        tracks.locate_availability(id, current)
                    }) {
                        action = Action::Locate(id, revision);
                    }
                }
            },
        );
        if close {
            self.open = false;
            self.picker = Picker::default();
            return (Rect::NOTHING, Action::None);
        }
        if collapse {
            self.collapsed = !self.collapsed;
        }
        (rect, action)
    }
}

/// Leave one accepted pad outside the load list for a source, even before it is chosen.
fn can_add_load(draft: &Draft) -> bool {
    draft.loads.len() < MAX_LOADS && draft.loads.len() + 1 < draft.prepared.voltage_drop_context.pads.len()
}

/// Compose editable conditions and the bounded pad chooser with named toolkit controls.
fn fields(ui: &mut Ui, draft: &mut Draft, picker: &mut Picker, scope: &str) -> bool {
    let mut changed = false;
    let source = draft.source.as_ref().map_or_else(|| "Choose source…".into(), |source| format!("Source: {}", draft.pad_label(source)));
    let pads = &draft.prepared.voltage_drop_context.pads;
    if pads.len() < 2 {
        ui.label("This net needs at least two accepted copper pads.");
    }
    if controls::named_button(ui, !pads.is_empty(), source, format!("{scope}:source")).clicked() {
        *picker = Picker { role: Some(Choose::Source), ..Picker::default() };
    }
    let mut remove = None;
    let labels: Vec<_> = draft.loads.iter().map(|load| draft.pad_label(&load.pad)).collect();
    for (load, label) in draft.loads.iter_mut().zip(labels) {
        let handle = format!("{scope}:load:{}", load.pad.key());
        ui.label(label);
        changed |= properties::named_text(ui, "Current (A)", &mut load.current, format!("{handle}:current")).changed();
        if controls::named_button(ui, true, "Remove load", format!("{handle}:remove")).clicked() {
            remove = Some(load.pad.clone());
        }
    }
    if let Some(remove) = remove {
        draft.loads.retain(|load| load.pad != remove);
        changed = true;
    }
    if controls::named_button(ui, can_add_load(draft), "Add load…", format!("{scope}:add_load"))
        .on_disabled_hover_text("Each trial needs a separate pad for its source and supports up to 64 loads.")
        .clicked()
    {
        *picker = Picker { role: Some(Choose::Load), ..Picker::default() };
    }
    if picker.role == Some(Choose::Load) && !can_add_load(draft) {
        *picker = Picker::default();
    }
    if let Some(role) = picker.role
        && let Some(address) = choose_pad(ui, draft, picker, role, scope)
    {
        match role {
            Choose::Source => draft.source = Some(address),
            Choose::Load => draft.loads.push(Load { pad: address, current: String::new() }),
        }
        *picker = Picker::default();
        changed = true;
    }
    changed |= properties::named_text(ui, "Trial rise (K)", &mut draft.rise, format!("{scope}:rise")).changed();
    changed |= properties::named_text(ui, "Source (V)", &mut draft.supply, format!("{scope}:supply")).changed();
    ui.label(shell::dim("Blank uses the net's DC working voltage, if set."));
    changed |= properties::named_text(ui, "Limit (V)", &mut draft.budget, format!("{scope}:budget")).changed();
    ui.label(shell::dim("Enter a trial current for each chosen load (for example, 300 mA). Trial rise is an assumption, not a prediction. The drop limit is optional."));
    changed
}

/// Search the captured names/pad addresses and show at most one page of exact pad choices.
fn choose_pad(ui: &mut Ui, draft: &Draft, picker: &mut Picker, role: Choose, scope: &str) -> Option<PadAddress> {
    let scope = format!(
        "{scope}:pick:{}",
        match role {
            Choose::Source => "source",
            Choose::Load => "load",
        }
    );
    ui.separator();
    ui.label(match role {
        Choose::Source => "Source pad",
        Choose::Load => "Load pad",
    });
    let pads = &draft.prepared.voltage_drop_context.pads;
    if pads.len() > PAGE && properties::named_text(ui, "Find pad", &mut picker.query, format!("{scope}:search")).changed() {
        picker.page = 0;
    }
    let query = picker.query.trim().to_lowercase();
    let candidates: Vec<_> = pads
        .iter()
        .filter(|pad| {
            (role == Choose::Source || draft.source.as_ref() != Some(&pad.target))
                && !draft.loads.iter().any(|load| load.pad == pad.target)
                && (query.is_empty() || format!("{} {} {}", pad.reference, pad.target.pad, pad.target.footprint).to_lowercase().contains(&query))
        })
        .collect();
    pager(ui, &mut picker.page, candidates.len(), &scope);
    for pad in candidates.into_iter().skip(picker.page * PAGE).take(PAGE) {
        if controls::named_button(ui, true, pad.label(pads), format!("{scope}:{}", pad.target.key())).clicked() {
            return Some(pad.target.clone());
        }
    }
    if controls::named_button(ui, true, "Cancel pad choice", format!("{scope}:cancel")).clicked() {
        *picker = Picker::default();
    }
    ui.separator();
    None
}

/// Keep the clipped card navigable for larger boards without silently dropping pad or result rows.
fn pager(ui: &mut Ui, page: &mut usize, count: usize, scope: &str) {
    let pages = count.div_ceil(PAGE).max(1);
    *page = (*page).min(pages - 1);
    if pages == 1 {
        return;
    }
    ui.horizontal(|ui| {
        if controls::named_button(ui, *page > 0, "Previous", format!("{scope}:previous")).clicked() {
            *page -= 1;
        }
        ui.label(format!("{}/{}", *page + 1, pages));
        if controls::named_button(ui, *page + 1 < pages, "Next", format!("{scope}:next")).clicked() {
            *page += 1;
        }
    });
}

/// Read the load estimates before via and object rows, and never use finding count as a pass verdict.
#[allow(clippy::too_many_arguments)]
fn results(
    ui: &mut Ui,
    draft: &Draft,
    report: &Report,
    page: &mut usize,
    via_page: &mut usize,
    via_sort: &mut ViaSort,
    scope: &str,
    locate_availability: impl Fn(Uuid) -> Result<(), &'static str>,
) -> Option<Uuid> {
    ui.separator();
    if report.status != Status::Calculated {
        ui.strong(match report.status {
            Status::Unknown => "Unknown",
            _ => "Unsupported",
        });
        for reason in &report.reasons {
            ui.label(reason);
        }
        if !report.islands.is_empty() {
            ui.strong(format!("Disconnected islands: {}", report.islands.len()));
            pager(ui, page, report.islands.len(), scope);
            for (index, island) in report.islands.iter().enumerate().skip(*page * PAGE).take(PAGE) {
                let label = format!("Island {} · {} pin(s) · {} object(s)", index + 1, island.pins.len(), island.objects.len());
                ui.colored_label(island_color(index), label).on_hover_ui(|ui| {
                    for pin in &island.pins {
                        if let Some((footprint, pad)) = pin.split_once(':') {
                            ui.label(draft.pad_label(&PadAddress { footprint: footprint.into(), pad: pad.into() }));
                        }
                    }
                });
            }
        }
        return None;
    }
    ui.strong("Load drop");
    if report.uniform_plating_scenarios_only {
        ui.label(shell::dim("Uniform 20 µm and 35 µm plating scenarios, shown low to high · not bounds"));
    }
    match report.budget {
        Some(_) => ui.label(shell::dim(format!("Trial drop limit: {}", draft.budget.trim()))),
        None => ui.label(shell::dim("No drop limit set.")),
    };
    for (row, load) in report.loads.iter().zip(&draft.loads) {
        let current = Quantity::Current.parse(&load.current).map_or_else(|_| load.current.clone(), |value| value.display());
        let sink = row.sink.map_or_else(String::new, |range| format!(" · Pin: {}", range.label()));
        ui.label(format!("{} · {}: {}{sink}", draft.pad_label(&row.pad), current, row.drop.label()));
        let assessment = row.drop.assessment(report.budget, report.uniform_plating_scenarios_only);
        if !assessment.is_empty() {
            ui.label(shell::dim(assessment));
        }
    }
    if !report.vias.is_empty() {
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Via current");
            let sort_label = via_sort.label(report.vias_omitted);
            if controls::named_button(ui, true, sort_label, format!("{scope}:vias:sort")).clicked() {
                *via_sort = match *via_sort {
                    ViaSort::Utilization => ViaSort::Current,
                    ViaSort::Current => ViaSort::Utilization,
                };
                *via_page = 0;
            }
        });
        let exceeded = report.vias.iter().filter(|row| row.status == ViaStatus::Exceeded).count();
        let straddles = report.vias.iter().filter(|row| row.status == ViaStatus::Straddles).count();
        let listed = report.vias.len();
        if report.uniform_plating_scenarios_only {
            ui.label(shell::dim(format!("{listed} listed via(s) · current, share and utilization are scenarios, not bounds")));
            ui.label(shell::dim("Uniform 20 µm and 35 µm plating only · mixed plating not evaluated"));
        } else if exceeded > 0 {
            ui.label(shell::error(format!("{listed} listed via(s) · {exceeded} over barrel limit")));
        } else if straddles > 0 {
            ui.label(shell::dim(format!("{listed} listed via(s) · {straddles} straddle plating limit")));
        } else {
            ui.label(shell::dim(format!("{listed} listed via(s) · within barrel limits")));
        }
        if report.vias_omitted > 0 {
            ui.label(shell::dim(format!("{} vias not listed.", report.vias_omitted)));
        }
        let ordered = sorted_vias(&report.vias, *via_sort);
        let via_scope = format!("{scope}:vias");
        pager(ui, via_page, ordered.len(), &via_scope);
        for row in ordered.into_iter().skip(*via_page * PAGE).take(PAGE) {
            let identity = row.object.simple().to_string();
            let drill = format!("{:.2} mm", row.drill_nm as f64 / 1_000_000.);
            let cur = current_range_label(row.current_low_a, row.current_high_a);
            ui.label(format!("Via {} ({drill}) · {cur}{}", &identity[..8], row.share_label));
            let limit = current_range_label(row.capacity_a.low, row.capacity_a.high);
            let util = percent_range_label(row.util_low, row.util_high);
            let detail = format!("Limit {limit} · {util}");
            match row.status {
                ViaStatus::Exceeded => ui.label(shell::error(format!("{detail} · Over limit"))),
                ViaStatus::Straddles => ui.label(shell::dim(format!("{detail} · Straddles limit"))),
                ViaStatus::Within => ui.label(shell::dim(format!("{detail} · Within limit"))),
                ViaStatus::NoObservedOverload => ui.label(shell::dim(format!("{detail} · No overload in either scenario"))),
                ViaStatus::OverOneScenario => ui.label(shell::error(format!("{detail} · Over limit in one scenario"))),
                ViaStatus::OverBothScenarios => ui.label(shell::error(format!("{detail} · Over limit in both scenarios"))),
            };
        }
    }
    ui.label(shell::dim(
        "Single-source DC network · assumed temperature rise · vias use two plating scenarios · excludes pad and pin barrels. Run DRC separately.",
    ));
    if report.objects.is_empty() {
        return None;
    }
    ui.strong("Copper objects");
    if report.edges_omitted == 0 {
        ui.label(shell::dim("Edge drops summed per object, not a single load's path."));
    } else {
        ui.label(shell::dim(format!("{} solver edges not listed. Object totals and ranking are unavailable.", report.edges_omitted)));
    }
    let scope = format!("{scope}:objects");
    pager(ui, page, report.objects.len(), &scope);
    for row in report.objects.iter().skip(*page * PAGE).take(PAGE) {
        let id = row.object;
        let identity = id.simple().to_string();
        let kind = match row.kind {
            Kind::Track => "Track",
            Kind::Arc => "Arc",
            Kind::ViaBarrel => "Via",
        };
        let title = row.total.map_or_else(|| format!("{kind} {}", &identity[..8]), |total| format!("{kind} {} · {}", &identity[..8], total.label()));
        if row.kind == Kind::Track {
            let availability = locate_availability(id);
            let response = controls::named_button(ui, availability.is_ok(), title, format!("{scope}:locate:{}:{id}", report.revision));
            let response = match availability {
                Ok(()) => response.on_hover_text("Select this line in the layout to inspect its Width"),
                Err(reason) => response.on_disabled_hover_text(reason),
            };
            if response.clicked() {
                return Some(id);
            }
        } else {
            ui.label(title);
        }
    }
    None
}

impl PcbApp {
    /// Ribbon actions address the view currently named by the host, not whichever board happens
    /// to be first. Reopening a card reveals its draft; switching its seed is explicit.
    pub(super) fn begin_voltage_drop(&mut self, id: ViewId) {
        let Some(opening) = Opening::of(self, id) else { return };
        if !self.straight_track_view_idle(id) {
            return;
        }
        let selected = self.voltage_drop_seed(id, opening);
        let Some(view) = self.views.view_mut(id) else { return };
        let card = &mut view.board.voltage_drop;
        card.retain(opening);
        card.open = true;
        card.collapsed = false;
        if card.draft.is_none()
            && let Some(track) = selected
        {
            card.bind(opening, &mut self.session, track);
        }
    }

    /// A selection is a seed only on explicit request; none of these reads resolves copper geometry.
    fn voltage_drop_seed(&self, id: ViewId, opening: Opening) -> Option<Uuid> {
        let view = self.views.view(id)?;
        let board = self.session.project()?.board_view(opening.board)?;
        crate::board_clipboard::selected_straight_track(view, board)
    }

    /// Render and dispatch a trial under its captured view. Board navigation goes through the
    /// same validated selection path as the live semantic locate command.
    pub(super) fn voltage_drop_card(&mut self, ui: &Ui, area: Rect, id: ViewId) -> Rect {
        let Some(opening) = Opening::of(self, id) else { return Rect::NOTHING };
        let idle = self.straight_track_view_idle(id);
        let Some(board) = self.session.project().and_then(|project| project.board_view(opening.board)) else { return Rect::NOTHING };
        let revision = self.session.revision();
        let Some(view) = self.views.view_mut(id) else { return Rect::NOTHING };
        let selected = crate::board_clipboard::selected_straight_track(view, board);
        let tracks = TrackRows { board, hidden_layers: &view.board.hidden_layers, tracks_enabled: view.filters.tracks, idle };
        let card = &mut view.board.voltage_drop;
        card.retain(opening);
        let (rect, action) = card.show(ui, area, id, revision, tracks, selected);
        match action {
            Action::None => {}
            Action::Rebind if idle => {
                if let Some(track) = selected {
                    card.bind(opening, &mut self.session, track);
                }
            }
            Action::Run if idle => card.run(&mut self.session),
            Action::Locate(track, revision) if idle => {
                let result = self.locate_straight_track(id, opening.board, track, opening.root, revision);
                if let Some(view) = self.views.view_mut(id) {
                    view.board.voltage_drop.notice = result.err();
                }
                self.repaint_editors(ui.ctx());
            }
            _ => {}
        }
        rect
    }
}

#[cfg(test)]
mod tests;
