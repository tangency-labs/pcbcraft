//! A bounded design rules check over one board snapshot.
//!
//! The check reads the board without editing it. It reports copper clearance between different
//! nets, conflicting intended nets within a copper island, minimum track width, via annular ring,
//! unrouted connections, the board outline (missing, copper outside it or inside a cut-out,
//! copper too close to its edge) and overlapping footprint courtyards, decided from their
//! actual supported shapes. Rule values resolve saved board defaults and bounded request-local
//! overrides through the shared resolver. Results are deterministic, so the same board and rules
//! give the same report. Analytic zone fill shares connectivity and spacing checks.
//! Silkscreen clearance uses the plotted same-side solder-mask openings.
use super::{
    clearance::{BoardGeometry, Object as Item},
    drawing::Drawing,
    footprint_rule_area::{CopperKeepouts, Restriction},
    geometry::{
        ArcEdge, Contour, arc_bounds, arc_horizontal_crossings, arcs_meet, arcs_meet_except, point_on_arc, point_on_segment, segment_meets_arc,
        segment_meets_arc_except,
    },
    track::Land,
    update::TerminalKey,
    view::BoardView,
};
use crate::{CommandError, Session, schematic::Point};
use pcbcraft_geometry::planar::Regions;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Check the addressed board against explicit rules; returns a report and edits nothing.
pub const CHECK_DESIGN: &str = "pcb.check_design";
/// Copper-to-copper clearance between different nets used when none is given, 0.2 mm.
pub const DEFAULT_CLEARANCE_NM: i64 = 200_000;
/// Narrowest track allowed when no minimum is given, 0.15 mm.
pub const DEFAULT_MIN_TRACK_WIDTH_NM: i64 = 150_000;
/// Copper-to-board-edge clearance used when none is given, 0.3 mm.
pub const DEFAULT_EDGE_CLEARANCE_NM: i64 = 300_000;
/// Smallest via annular ring allowed when none is given, 0.1 mm.
pub const DEFAULT_MIN_ANNULAR_RING_NM: i64 = 100_000;
/// Violations listed per report; the counts still cover every finding.
const MAX_LISTED: usize = 1000;

pub use super::relations::advisory::RelationAdvisory;

/// The shared effective board defaults; hard limits and preferences have distinct fields.
pub use super::rules::Values as Rules;

/// What a violation is about. The serialized names are stable for MCP clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// An authored zone refers to a retired or unresolved persistent net.
    ZoneNetUnavailable,
    /// Minimum-area removal detached pads from a filled island.
    ZoneDisconnected,
    /// Current zone geometry could not be calculated or validated completely.
    ZoneFillUnavailable,
    /// Retained zone fill that fabrication export cannot write as Gerber regions.
    ZoneFabrication,
    /// Applicable hard requirements contradict, so the affected checking result is incomplete.
    NetClassConflict,
    /// Saved via intent no longer resolves to one active net on this board.
    ViaNetUnresolved,
    /// Assigned policy could not be captured, so checking cannot establish a complete result.
    UnsupportedNetClasses,
    /// Unsupported or invalid copper prevents complete checking.
    UnsupportedGeometry,
    /// One physical copper island joins copper with distinct intended nets, independently of
    /// the clearance rule, including when the required clearance is zero.
    Short,
    Clearance,
    TrackWidth,
    ViaDiameter,
    ViaDrill,
    AnnularRing,
    Unconnected,
    NoOutline,
    /// Two or more closed Board Outline drawings cross, touch or share an edge, so their
    /// nesting cannot be resolved; they are treated as a union while disjoint contours still
    /// nest by parity.
    AmbiguousOutline,
    OutsideBoard,
    EdgeClearance,
    CourtyardOverlap,
    /// Authored legend infringes a solder-mask opening on the same face.
    SilkscreenClearance,
    /// A mask opening could not be resolved or measured.
    SilkscreenUnavailable,
    RuleArea,
}

/// Intended membership named by a short or unconnected finding. `net` is snapshot-local
/// accepted or logical membership, extended by explicit via-only intent, never a persisted ID.
/// Names are display text only; component-terminal keys identify the involved logical objects
/// (an unrouted connection lists its two endpoint terminals, an assigned via island none).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShortNet {
    /// Index in this checked snapshot's membership projection, never a saved net ID.
    pub net: usize,
    /// Display label for this membership; equal labels do not imply equal nets.
    pub name: String,
    /// Involved logical terminals, sorted and deduplicated by component identity and pin text.
    pub terminals: Vec<TerminalKey>,
}

/// One finding: what, where (a representative point in board nanometers) and which items.
/// Items are footprint IDs (`footprint-N`), pads (`footprint-N:pad`), mechanical
/// openings (`footprint-N:npth:index`, 1-based in the pinned definition), or track/via UUIDs.
/// A copper item or non-plated hole inside a board cut-out also lists the cut-out's Board
/// Outline drawing UUID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Violation {
    pub kind: Kind,
    pub message: String,
    pub at: Point,
    pub items: Vec<String>,
    /// Conflicting memberships for short findings, or the one membership of an unconnected
    /// finding when it resolves; absent from other kinds. Copper item references above and
    /// logical terminals here belong to the checked board snapshot.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<ShortNet>,
}

/// The result of one check. `violations` is capped; `counts` covers every finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub rules: Rules,
    /// Per-property built-in, saved board-rule or request-local provenance.
    pub sources: BTreeMap<String, super::rules::Source>,
    /// Snapshot-local copper addresses refer to deduplicated class/origin/conflict reports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_rules: Option<super::class_rules::Context>,
    pub violations: Vec<Violation>,
    pub counts: BTreeMap<Kind, usize>,
    pub total: usize,
    /// Read-only results from the same checked snapshot. Never included in native counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relations: Option<RelationAdvisory>,
}

/// Count every finding while retaining only the first canonical report page. The sequence
/// breaks equal-key ties in discovery order, matching the synchronous stable sort.
#[derive(Default)]
struct Findings {
    listed: BTreeMap<(Kind, i64, i64, Vec<String>, usize), Violation>,
    counts: BTreeMap<Kind, usize>,
    ambiguous_outlines: std::collections::BTreeSet<Vec<String>>,
    total: usize,
}

impl Findings {
    /// Retain bounded detail without losing totals; board-level outline findings are reported once.
    fn push(&mut self, violation: Violation) {
        if violation.kind == Kind::NoOutline && self.counts.contains_key(&Kind::NoOutline) {
            return;
        }
        if violation.kind == Kind::AmbiguousOutline && !self.ambiguous_outlines.insert(violation.items.clone()) {
            return;
        }
        let key = (violation.kind, violation.at.x_nm, violation.at.y_nm, violation.items.clone(), self.total);
        *self.counts.entry(violation.kind).or_default() += 1;
        self.total += 1;
        if self.listed.len() < MAX_LISTED || self.listed.last_key_value().is_some_and(|(last, _)| key < *last) {
            self.listed.insert(key, violation);
            if self.listed.len() > MAX_LISTED {
                self.listed.pop_last();
            }
        }
    }
    /// Finish either checker with the advisory from its exact board snapshot. Both sections
    /// are bounded independently; the advisory cannot change native findings or authored state.
    fn finish(self, view: BoardView<'_>, effective: super::rules::Effective, class_rules: Option<super::class_rules::Context>) -> Report {
        Report {
            rules: effective.values,
            sources: effective.sources,
            class_rules,
            violations: self.listed.into_values().collect(),
            counts: self.counts,
            total: self.total,
            relations: RelationAdvisory::capture(view.project()),
        }
    }
}

/// Report every unrouted ratsnest edge, each with the accepted net it belongs to. A net's
/// display name is resolved once per check and reused for all its edges: an older baseline
/// without stored names falls back to a scan of the net's terminals, which must not repeat
/// for each of a large net's N-1 edges.
fn push_unrouted(baseline: Option<&super::update::Baseline>, lines: &[super::ratsnest::Airwire], found: &mut Findings) {
    let mut names: BTreeMap<usize, Option<String>> = BTreeMap::new();
    for line in lines {
        let name = names.entry(line.net).or_insert_with(|| baseline.and_then(|baseline| baseline.net_name(line.net))).clone();
        found.push(unrouted(name, line));
    }
}

/// Report one unrouted ratsnest edge with the accepted net it belongs to: the edge's net
/// index and the `name` already resolved for it. Both endpoint terminals are listed, sorted
/// and deduplicated. Without a name the message stays "Unrouted connection" and the name is
/// empty.
fn unrouted(name: Option<String>, line: &super::ratsnest::Airwire) -> Violation {
    let mut terminals: Vec<_> = [&line.from, &line.to]
        .into_iter()
        .map(|end| TerminalKey { component: end.terminal.component, terminal: end.terminal.terminal.clone() })
        .collect();
    terminals.sort();
    terminals.dedup();
    Violation {
        kind: Kind::Unconnected,
        message: name.as_ref().map_or_else(|| "Unrouted connection".into(), |name| format!("Unrouted connection on net {name}")),
        at: midpoint(line.from.position, line.to.position),
        items: vec![
            format!("{}:{}", line.from.footprint, line.from.pad.number.as_str()),
            format!("{}:{}", line.to.footprint, line.to.pad.number.as_str()),
        ],
        nets: vec![ShortNet { net: line.net, name: name.unwrap_or_default(), terminals }],
    }
}

/// The half-open horizontal ray test shared by eager and stepped outline containment.
fn ray_crosses(point: Point, a: Point, b: Point) -> bool {
    let (x, y) = (point.x_nm as f64, point.y_nm as f64);
    let (ax, ay, bx, by) = (a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
    (ay > y) != (by > y) && x < ax + (y - ay) * (bx - ax) / (by - ay)
}

/// Half-open ray casting for a closed outline. Straight-only contours keep the legacy fill
/// convention. For a contour with arcs, exact boundary points are outside the fill.
fn in_contour(point: Point, contour: &OutlineContour) -> bool {
    if point.x_nm < contour.bounds[0] || point.x_nm > contour.bounds[2] || point.y_nm < contour.bounds[1] || point.y_nm > contour.bounds[3] {
        return false;
    }
    let mut crossings = 0usize;
    for edge in &contour.edges {
        match *edge {
            ContourEdge::Line(a, b) => {
                if contour.curved {
                    if point_on_segment(point, a, b) {
                        return false;
                    }
                    // Use the exact sign of X_intersection - X_query, not a rounded
                    // intersection coordinate. Keep the historical straight-only path below.
                    let dx = i128::from(b.x_nm - a.x_nm);
                    let dy = i128::from(b.y_nm - a.y_nm);
                    let px = i128::from(point.x_nm - a.x_nm);
                    let py = i128::from(point.y_nm - a.y_nm);
                    if (a.y_nm > point.y_nm) != (b.y_nm > point.y_nm) && (dx * py - dy * px).signum() == dy.signum() {
                        crossings += 1;
                    }
                } else if ray_crosses(point, a, b) {
                    crossings += 1;
                }
            }
            ContourEdge::Arc(arc) => {
                if point_on_arc(point, arc) {
                    return false;
                }
                crossings += arc_horizontal_crossings(point, arc);
            }
        }
    }
    crossings % 2 == 1
}

/// The midpoint of two points, as a violation marker.
fn midpoint(a: Point, b: Point) -> Point {
    Point { x_nm: a.x_nm / 2 + b.x_nm / 2, y_nm: a.y_nm / 2 + b.y_nm / 2 }
}

/// Mark a clearance finding in the gap itself, halfway between the nearest copper of the two
/// objects, or at the sweep midpoint for circular copper. Canonical name order breaks ties.
fn clearance_marker(a: &Item, b: &Item) -> Point {
    let (first, second) = if a.name <= b.name { (a, b) } else { (b, a) };
    first.contour.gap_midpoint(&second.contour)
}

/// Keep the existing copper diagnostics and identify mechanical openings in both DRC paths.
fn clearance_message(a: &Item, b: &Item, distance: f64, clearance_nm: i64) -> String {
    if a.mechanical || b.mechanical {
        return if distance <= 0. {
            "Non-plated hole touches copper".into()
        } else {
            format!("Non-plated hole to copper clearance {} is below the {} rule", mm(distance), mm(clearance_nm as f64))
        };
    }
    let nets = match (&a.net, &b.net) {
        (Some(x), Some(y)) => format!(" between nets {x} and {y}"),
        _ => String::new(),
    };
    if distance <= 0. {
        format!("Copper touches{nets}")
    } else {
        format!("Clearance {} is below the {} rule{nets}", mm(distance), mm(clearance_nm as f64))
    }
}

/// Format a length for messages in millimeters, independent of the viewer's display units.
fn mm(nm: f64) -> String {
    format!("{:.3} mm", nm / 1_000_000.)
}

/// Capture exact per-object authority once for either checker. Unavailable policy becomes an
/// explicit incomplete finding; only contradictions in dimensions the checker uses block it.
fn capture_class_rules(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    effective: &super::rules::Effective,
    found: &mut Findings,
) -> Option<super::class_rules::Context> {
    let captured =
        super::class_rules::NetRules::new(view, effective.clone()).and_then(|rules| rules.map(|rules| rules.capture(view, geometry)).transpose());
    let context = match captured {
        Ok(Some(context)) if !context.policies.is_empty() => context,
        Ok(_) => return None,
        Err(error) => {
            found.push(Violation {
                kind: Kind::UnsupportedNetClasses,
                message: error.to_string(),
                at: Point { x_nm: 0, y_nm: 0 },
                items: Vec::new(),
                nets: Vec::new(),
            });
            return None;
        }
    };
    if context
        .policies
        .iter()
        .all(|policy| policy.resolution.conflicts.iter().all(|conflict| conflict.properties.iter().any(|property| property.is_preference())))
    {
        return Some(context);
    }
    use crate::net_classes::Property::*;
    let tracks: std::collections::BTreeSet<_> =
        view.tracks().iter().map(|track| track.id).chain(view.arc_tracks().iter().map(|arc| arc.id)).map(|id| id.to_string()).collect();
    let vias: std::collections::BTreeSet<_> = view.vias().iter().map(|via| via.id.to_string()).collect();
    let mut conflicts = BTreeMap::<(usize, String), Vec<String>>::new();
    for (name, &index) in &context.objects {
        let mut needed = vec![ClearanceNm, EdgeClearanceNm];
        if tracks.contains(name) {
            needed.push(MinTrackWidthNm);
        }
        if vias.contains(name) {
            needed.extend([MinViaDiameterNm, MaxViaDiameterNm, MinViaDrillNm, MaxViaDrillNm, MinAnnularRingNm]);
        }
        if let Err(error) = context.policies[index].require(&needed) {
            conflicts.entry((index, error.to_string())).or_default().push(name.clone());
        }
    }
    for ((_, message), items) in conflicts {
        let at = geometry.items.iter().find(|item| items.contains(&item.name)).map_or(Point { x_nm: 0, y_nm: 0 }, |item| item.at);
        found.push(Violation { kind: Kind::NetClassConflict, message, at, items, nets: Vec::new() });
    }
    Some(context)
}

impl BoardView<'_> {
    /// Native and isolated browser zone diagnostics share the same stable finding mapping.
    fn add_zone_problems(problems: Vec<super::fill::Problem>, found: &mut Findings) {
        use super::fill::ProblemKind;
        for problem in problems {
            let kind = match problem.kind {
                ProblemKind::NetUnavailable => Kind::ZoneNetUnavailable,
                ProblemKind::RemovedIslandPads => Kind::ZoneDisconnected,
                ProblemKind::Unavailable => Kind::ZoneFillUnavailable,
                ProblemKind::Clearance => Kind::Clearance,
                ProblemKind::BoardEdge => Kind::EdgeClearance,
                ProblemKind::Fabrication => Kind::ZoneFabrication,
            };
            let mut items = vec![problem.zone.to_string()];
            items.extend(problem.items);
            found.push(Violation { kind, message: problem.message, at: problem.at, items, nets: Vec::new() });
        }
    }

    /// Check this board against `rules` and return every finding, sorted by kind and position.
    pub fn check_design(self, rules: Rules) -> Report {
        let mut effective = self.effective_rules();
        let supplied = json!(rules);
        let base = json!(effective.values);
        for name in super::rules::LIMIT_FIELDS.iter().chain(super::rules::PREFERENCE_FIELDS) {
            if supplied[*name] != base[*name] {
                effective.sources.insert((*name).into(), super::rules::Source::Request);
            }
        }
        effective.values = rules;
        self.check_design_resolved(effective)
    }

    /// Report an unavailable check without publishing partial findings.
    fn unsupported_geometry(self, effective: &super::rules::Effective, message: String) -> Report {
        let mut found = Findings::default();
        found.push(Violation {
            kind: Kind::UnsupportedGeometry,
            message,
            at: Point { x_nm: 0, y_nm: 0 },
            items: self
                .arc_tracks()
                .iter()
                .map(|arc| arc.id.to_string())
                .chain(self.teardrops().iter().map(|record| record.id.to_string()))
                .collect(),
            nets: Vec::new(),
        });
        found.finish(self, effective.clone(), None)
    }

    /// Sync and incremental checks retain identical request provenance and object policy.
    fn check_design_resolved(self, effective: super::rules::Effective) -> Report {
        let rules = effective.values;
        let mut found = Findings::default();
        let geometry = match self
            .require_post_machining_support()
            .and_then(|()| self.require_pad_group_drc_support())
            .and_then(|()| self.require_no_teardrops())
            .and_then(|()| BoardGeometry::try_with_arcs(self))
        {
            Ok(geometry) => geometry,
            Err(message) => return self.unsupported_geometry(&effective, message),
        };
        let class_rules = capture_class_rules(self, &geometry, &effective, &mut found);
        let items = &geometry.items;
        let (fill, problems) = super::fill::diagnostics_with_fill(self, &geometry, rules);
        Self::add_zone_problems(problems, &mut found);
        self.check_dimensions(rules, class_rules.as_ref(), &mut found);
        self.check_plated_rings(&geometry.lands, rules, class_rules.as_ref(), &mut found);

        let members = fill.as_ref().map_or(&geometry.members, |fill| &fill.members);
        self.check_shorts(&geometry.lands, members, items, &mut found);

        // Physical island short diagnostics remain independent of the strict clearance rule.
        for decision in geometry.clearance_pairs(rules.clearance_nm, class_rules.as_ref()) {
            if !decision.clearance_violation {
                continue;
            }
            if let Some(i) = decision.first {
                let (a, b) = (&items[i], &items[decision.second]);
                let message = clearance_message(a, b, decision.gap_nm, decision.clearance_nm);
                let mut names = vec![a.name.clone(), b.name.clone()];
                names.sort();
                found.push(Violation { kind: Kind::Clearance, message, at: clearance_marker(a, b), items: names, nets: Vec::new() });
            }
        }

        if let Ok(ratsnest) = self.ratsnest() {
            let baseline = self.project().board.baseline.as_deref();
            push_unrouted(baseline, &ratsnest.lines, &mut found);
        }

        let keepouts = CopperKeepouts::new(self);
        match &keepouts {
            Ok(keepouts) => Self::check_copper_keepouts(keepouts, items, &mut found),
            Err(message) => Self::rule_area_error(message.clone(), &mut found),
        }
        Self::check_outline(&self.outline_edges(), items, rules, class_rules.as_ref(), &mut found);
        self.check_courtyards(keepouts.as_ref().ok(), &mut found);
        let mut silk = silkscreen::Capture::new(self);
        for footprint in self.footprints() {
            silk.footprint(self, &footprint);
        }
        let mut silk = silk.finish(self, &mut found);
        while !silk.step(4096, &mut found) {}

        found.finish(self, effective, class_rules)
    }

    fn check_copper_keepouts(keepouts: &CopperKeepouts, items: &[Item], found: &mut Findings) {
        for item in items {
            let Some(restriction) = Restriction::for_copper(item.kind) else { continue };
            for hit in keepouts.matches(&item.contour, &item.layers, restriction, None) {
                match hit {
                    Ok((owner, name)) => found.push(Violation {
                        kind: Kind::RuleArea,
                        message: format!("Restricted copper overlaps {name}."),
                        at: item.at,
                        items: vec![owner.into(), item.name.clone()],
                        nets: Vec::new(),
                    }),
                    Err(message) => Self::rule_area_error(message, found),
                }
            }
        }
    }

    fn rule_area_error(message: String, found: &mut Findings) {
        found.push(Violation { kind: Kind::UnsupportedGeometry, message, at: Point { x_nm: 0, y_nm: 0 }, items: Vec::new(), nets: Vec::new() });
    }

    /// Check authored track/via dimensions without preparing connectivity or changing state.
    fn check_dimensions(self, rules: Rules, context: Option<&super::class_rules::Context>, found: &mut Findings) {
        let tracks = self.tracks().iter().map(|track| (track.id, track.width_nm, midpoint(track.start, track.end)));
        let arcs = self.arc_tracks().iter().map(|arc| (arc.id, arc.width_nm, arc.start));
        for (id, width, at) in tracks.chain(arcs) {
            let rules = context.map_or(rules, |context| context.limits_for(&id.to_string(), rules));
            if width < rules.min_track_width_nm {
                found.push(Violation {
                    kind: Kind::TrackWidth,
                    message: format!("Track is {} wide, below the {} minimum", mm(width as f64), mm(rules.min_track_width_nm as f64)),
                    at,
                    items: vec![id.to_string()],
                    nets: Vec::new(),
                });
            }
        }
        for via in self.vias() {
            let rules = context.map_or(rules, |context| context.limits_for(&via.id.to_string(), rules));
            for (kind, value, min, max, name) in [
                (Kind::ViaDiameter, via.diameter_nm, rules.min_via_diameter_nm, rules.max_via_diameter_nm, "Via diameter"),
                (Kind::ViaDrill, via.drill_nm, rules.min_via_drill_nm, rules.max_via_drill_nm, "Via drill"),
            ] {
                if !(min..=max).contains(&value) {
                    found.push(Violation {
                        kind,
                        message: format!("{name} is {}, outside {} to {}", mm(value as f64), mm(min as f64), mm(max as f64)),
                        at: via.at,
                        items: vec![via.id.to_string()],
                        nets: Vec::new(),
                    });
                }
            }
            let ring = (via.diameter_nm - via.drill_nm) / 2;
            if ring < rules.min_annular_ring_nm {
                found.push(Violation {
                    kind: Kind::AnnularRing,
                    message: format!("Via annular ring is {}, below the {} minimum", mm(ring as f64), mm(rules.min_annular_ring_nm as f64)),
                    at: via.at,
                    items: vec![via.id.to_string()],
                    nets: Vec::new(),
                });
            }
        }
    }

    /// Report slot and layer-specific pad ring minima on the resolved copper geometry.
    fn check_plated_rings(self, lands: &[Land], rules: Rules, context: Option<&super::class_rules::Context>, found: &mut Findings) {
        if let Ok(mouths) = self.plated_recess_mouths() {
            for mouth in mouths {
                let key = format!("{}:{}", mouth.id, mouth.pad);
                let minimum = context.map_or(rules, |context| context.limits_for(&key, rules)).min_annular_ring_nm;
                if mouth.ring_nm < minimum as f64 {
                    found.push(Violation {
                        kind: Kind::AnnularRing,
                        message: format!("Plated recess annular ring is {}, below the {} minimum", mm(mouth.ring_nm), mm(minimum as f64)),
                        at: mouth.center,
                        items: vec![key],
                        nets: Vec::new(),
                    });
                }
            }
        }
        for land in lands {
            let (kind, ring) = if let Some(slot) = land.plated_slot {
                ("Plated slot", slot.annular_ring_nm(&land.contour()))
            } else if let Some(ring) = land.circular_ring_nm() {
                ("Plated pad", ring)
            } else {
                continue;
            };
            let key = format!("{}:{}", land.key.0, land.key.1);
            let minimum = context.map_or(rules, |context| context.limits_for(&key, rules)).min_annular_ring_nm;
            if ring < minimum as f64 {
                found.push(Violation {
                    kind: Kind::AnnularRing,
                    message: format!("{kind} annular ring is {}, below the {} minimum", mm(ring), mm(minimum as f64)),
                    at: land.center,
                    items: vec![key],
                    nets: Vec::new(),
                });
            }
        }
    }

    /// Detect physical copper shorts across pads, straight tracks, vias and circular arcs.
    /// Reports one [`Kind::Short`] violation per copper island that joins distinct intended nets,
    /// including direct pad contacts and arcs touching foreign copper. Listed violations are
    /// capped at [`MAX_LISTED`] (1,000); `report.total > report.violations.len()` indicates
    /// truncation. The report carries the board's effective defaults and their sources, but
    /// physical shorts do not consult class-specific rules, so `class_rules` is absent. Does not
    /// run clearance, dimension, outline or courtyard DRC checks; refuses teardrop boards.
    /// Requires a complete unbroken conductor projection.
    pub fn copper_shorts(self) -> Result<Report, String> {
        self.require_pad_group_support()?;
        self.require_no_teardrops()?;
        if self.project().board.definitions.values().any(|definition| definition.non_plated_holes.iter().any(|hole| !hole.machining.is_empty()))
            && self.machined_recesses_for(Some(false)).next().is_some()
        {
            return Err("Copper shorts cannot resolve non-plated post-machined holes.".into());
        }
        self.require_post_machining_support()?;
        let lands = super::track::lands(self);
        lands.iter().try_for_each(Land::validate_material)?;
        let (tracks, vias, arcs) = (self.tracks(), self.vias(), self.arc_tracks());
        let arc_geoms = arcs.iter().map(super::arc::geometry::ArcGeometry::from_track).collect::<Result<Vec<_>, _>>()?;
        let items = super::track::CopperItems { lands: &lands, tracks, vias, arcs };
        let (copper, members) = super::track::islands_with_arc_geoms(items, &arc_geoms);
        let members = super::track::with_logical_pad_contacts(&lands, &copper, members, &super::pad_groups::DirectPadTies::capture(self));
        let mut found = Findings::default();
        self.collect_shorts(
            items,
            &members,
            &self.project().board_intent_memberships(),
            |node| {
                if let Some(land) = lands.get(node) {
                    (format!("{}:{}", land.key.0, land.key.1), land.center)
                } else if let Some(track) = tracks.get(node - lands.len()) {
                    (track.id.to_string(), midpoint(track.start, track.end))
                } else if let Some(via) = vias.get(node - lands.len() - tracks.len()) {
                    (via.id.to_string(), via.at)
                } else if let Some((arc, geom)) =
                    node.checked_sub(lands.len() + tracks.len() + vias.len()).and_then(|i| Some((arcs.get(i)?, arc_geoms.get(i)?)))
                {
                    (arc.id.to_string(), geom.midpoint())
                } else {
                    (String::new(), Point { x_nm: 0, y_nm: 0 })
                }
            },
            &mut found,
        );
        Ok(found.finish(self, self.effective_rules(), None))
    }

    /// Report one short per physical island containing pads from distinct intended nets.
    /// Resolve terminal-to-pad mappings against accepted history when present, including retained
    /// removals; otherwise use the project-wide graph. All indices and lookups stay snapshot-local.
    /// Every involved copper item and mapped terminal is retained, in canonical identity order.
    /// An assigned via island without a pad reports the via's intended membership in `nets`
    /// and names it in the message; the memberships are captured once and shared with
    /// [`Self::collect_shorts`].
    fn check_shorts(self, lands: &[Land], members: &[Vec<usize>], items: &[Item], found: &mut Findings) {
        let project = self.project();
        let intent = project.board_intent_memberships();
        let baseline = project.board.baseline.as_ref();
        let names = crate::nets::NetNames::new(project);
        for via in self.vias() {
            if let Some(address) = via.net_assignment.filter(|a| project.via_net_state(*a) != "active") {
                found.push(Violation {
                    kind: Kind::ViaNetUnresolved,
                    message: format!(
                        "Via net assignment is {}; review or clear its target.",
                        match project.via_net_state(address) {
                            "foreign" => "foreign".into(),
                            _ => names.inactive_detail(address.net),
                        }
                    ),
                    at: via.at,
                    items: vec![via.id.to_string()],
                    nets: Vec::new(),
                });
            }
        }
        for island in members {
            let assigned = island
                .iter()
                .filter_map(|n| n.checked_sub(lands.len() + self.tracks().len()))
                .filter_map(|i| self.vias().get(i))
                .find(|v| v.net_assignment.is_some_and(|a| project.via_net_state(a) == "active"));
            if let Some(via) = assigned
                && !island.iter().any(|n| *n < lands.len())
            {
                let net = via.net_assignment.and_then(|address| intent.ids.get(&address.net).copied());
                let name = net.and_then(|net| intent.names.get(&net).cloned().or_else(|| baseline.and_then(|baseline| baseline.net_name(net))));
                let message = match &name {
                    Some(name) => format!("Assigned via island on net {name} has no physical pad connection."),
                    None => "Assigned via island has no physical pad connection.".into(),
                };
                found.push(Violation {
                    kind: Kind::Unconnected,
                    message,
                    at: via.at,
                    items: island.iter().map(|n| items[*n].name.clone()).collect(),
                    nets: net.map(|net| ShortNet { net, name: name.unwrap_or_default(), terminals: Vec::new() }).into_iter().collect(),
                });
            }
        }
        let copper = super::track::CopperItems { lands, tracks: self.tracks(), vias: self.vias(), arcs: self.arc_tracks() };
        self.collect_shorts(copper, members, &intent, |node| (items[node].name.clone(), items[node].at), found);
    }

    /// Shared island short detection used by both [`Self::copper_shorts`] and DRC. `intent` is
    /// the snapshot's `board_intent_memberships`, captured once by the caller.
    fn collect_shorts(
        self,
        items: super::track::CopperItems<'_>,
        members: &[Vec<usize>],
        intent: &super::via_nets::Memberships,
        item_info: impl Fn(usize) -> (String, Point),
        found: &mut Findings,
    ) {
        let project = self.project();
        let baseline = project.board.baseline.as_ref();
        let graph = baseline.is_none().then(|| project.electrical_connectivity());
        let intrinsic = super::via_nets::node_membership_with_arcs(project, items, intent);
        let memberships: Vec<_> = items
            .lands
            .iter()
            .map(|land| {
                let pad = super::Pad::parse(&land.key.0, &land.key.1)?;
                let (component, terminal) = project.board.component_pin_for(pad)?;
                Some(TerminalKey { component, terminal: terminal.to_owned() })
            })
            .collect();
        for island in members {
            let mut nets = BTreeMap::<usize, Vec<TerminalKey>>::new();
            for &node in island {
                if let Some(net) = intrinsic[node] {
                    let terminals = nets.entry(net).or_default();
                    if let Some(Some(terminal)) = memberships.get(node) {
                        terminals.push(terminal.clone());
                    }
                }
            }
            if nets.len() < 2 {
                continue;
            }
            let nets: Vec<_> = nets
                .into_iter()
                .map(|(net, mut terminals)| {
                    terminals.sort();
                    terminals.dedup();
                    let name = intent
                        .names
                        .get(&net)
                        .cloned()
                        .or_else(|| baseline.and_then(|baseline| baseline.net_name(net)))
                        .or_else(|| graph.as_ref().map(|graph| graph.net_name(net)));
                    ShortNet { net, name: name.unwrap_or_default(), terminals }
                })
                .collect();
            let names: Vec<_> = nets.iter().map(|net| format!("{} (net {})", net.name, net.net + 1)).collect();
            let at = island.first().map(|&node| item_info(node).1);
            let mut names_of_items: Vec<_> = island.iter().map(|&node| item_info(node).0).collect();
            names_of_items.sort();
            if let Some(at) = at {
                found.push(Violation {
                    kind: Kind::Short,
                    message: format!("Copper island connects intended nets {}", names.join(", ")),
                    at,
                    items: names_of_items,
                    nets,
                });
            }
        }
    }

    /// Require a closed Board Outline, every copper item on the board, and copper at least the
    /// edge clearance from every outline segment. Closed contours whose boundaries meet are
    /// grouped into one union component and reported as `ambiguous_outline`, while disjoint
    /// contours continue to nest by even-odd parity so a cut-out away from an overlap stays a
    /// cut-out and names its drawing. Penetration remains a finding at zero required clearance.
    /// Open outline paths still count as edges.
    fn check_outline(outline: &Outline, items: &[Item], rules: Rules, context: Option<&super::class_rules::Context>, found: &mut Findings) {
        let Outline { drawn, polygons, ambiguous, edges, .. } = outline;
        if let Some((at, ids, message)) = &outline.cutout_error {
            found.push(Violation {
                kind: Kind::AmbiguousOutline,
                message: message.clone(),
                at: *at,
                items: ids.iter().map(Uuid::to_string).collect(),
                nets: Vec::new(),
            });
        }
        if polygons.is_empty() {
            if !items.is_empty() || *drawn {
                found.push(Violation {
                    kind: Kind::NoOutline,
                    message: "The board has no closed Board Outline".into(),
                    at: Point { x_nm: 0, y_nm: 0 },
                    items: Vec::new(),
                    nets: Vec::new(),
                });
            }
            return;
        }
        for (at, drawings) in ambiguous {
            found.push(Violation {
                kind: Kind::AmbiguousOutline,
                message: "Closed Board Outline drawings meet; their nesting is ambiguous and they are treated as one union".into(),
                at: *at,
                items: drawings.iter().map(Uuid::to_string).collect(),
                nets: Vec::new(),
            });
        }
        for item in items {
            let subject = if item.mechanical { "Non-plated hole" } else { "Copper" };
            let rules = context.map_or(rules, |context| context.limits_for(&item.name, rules));
            if let Some((at, around)) = outline.off_board(&item.contour) {
                let mut names = vec![item.name.clone()];
                let message = if around.is_empty() {
                    format!("{subject} lies outside the Board Outline")
                } else {
                    names.extend(outline.blocking_edge(&item.contour, true).map(|(drawing, _, _)| drawing.to_string()));
                    format!("{subject} lies inside a board cut-out")
                };
                found.push(Violation { kind: Kind::OutsideBoard, message, at, items: names, nets: Vec::new() });
                continue;
            }
            let (distance, crosses) = edge_gap(edges, &item.contour);
            let required = rules.edge_clearance_nm as f64;
            let below = if item.contour.arc_geometry().is_some() {
                distance < required - super::arc::geometry::CONTACT_TOLERANCE_NM
            } else {
                distance < required
            };
            if crosses || below {
                found.push(Violation {
                    kind: Kind::EdgeClearance,
                    message: if crosses {
                        format!("{subject} crosses the Board Outline")
                    } else {
                        format!("{subject} is {} from the board edge, below the {} rule", mm(distance.max(0.)), mm(rules.edge_clearance_nm as f64))
                    },
                    at: edge_marker(edges, &item.contour).unwrap_or(item.at),
                    items: vec![item.name.clone()],
                    nets: Vec::new(),
                });
            }
        }
    }

    /// Report same-side footprints whose courtyard interiors overlap, through the checker shared
    /// with the resumable job. Touching courtyards pass; unsupported geometry is compared by its
    /// bounds and reported as conservative. Pairs follow placement order.
    fn check_courtyards(self, keepouts: Option<&CopperKeepouts>, found: &mut Findings) {
        let courtyards: Vec<_> = self.footprints().filter_map(|footprint| courtyard::Courtyard::capture(&footprint)).collect();
        for (i, a) in courtyards.iter().enumerate() {
            if let Some(keepouts) = keepouts {
                a.check_rule_areas(self, keepouts, found);
            }
            for b in &courtyards[i + 1..] {
                if let Some(violation) = a.overlap(b) {
                    found.push(violation);
                }
            }
        }
    }
}

/// One edge of a closed Board Outline contour: either a straight segment or a true circular arc.
#[derive(Clone, Copy)]
enum ContourEdge {
    Line(Point, Point),
    Arc(ArcEdge),
}

impl ContourEdge {
    /// First endpoint of this edge.
    fn start(self) -> Point {
        match self {
            Self::Line(a, _) => a,
            Self::Arc(arc) => arc.start,
        }
    }

    /// Closed integer bounds `[min x, min y, max x, max y]` of this edge.
    fn bounds(self) -> [i64; 4] {
        match self {
            Self::Line(a, b) => [a.x_nm.min(b.x_nm), a.y_nm.min(b.y_nm), a.x_nm.max(b.x_nm), a.y_nm.max(b.y_nm)],
            Self::Arc(arc) => arc_bounds(arc),
        }
    }
}

/// One closed Board Outline contour of straight and circular-arc edges with cached bounds.
pub(super) struct OutlineContour {
    edges: Vec<ContourEdge>,
    bounds: [i64; 4],
    curved: bool,
}

#[cfg(test)]
impl OutlineContour {
    /// Build a straight-edged closed outline contour and its bounding box for DRC tests.
    fn straight(points: &[Point]) -> Self {
        let mut edges = Vec::with_capacity(points.len());
        let mut bounds = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
        for (&start, &end) in points.iter().zip(points.iter().cycle().skip(1)) {
            let edge = ContourEdge::Line(start, end);
            let eb = edge.bounds();
            bounds = [bounds[0].min(eb[0]), bounds[1].min(eb[1]), bounds[2].max(eb[2]), bounds[3].max(eb[3])];
            edges.push(edge);
        }
        Self { edges, bounds, curved: false }
    }
}

impl OutlineContour {
    fn empty(capacity: usize, curved: bool) -> Self {
        Self { edges: Vec::with_capacity(capacity), bounds: [i64::MAX, i64::MAX, i64::MIN, i64::MIN], curved }
    }

    fn push(&mut self, edge: ContourEdge) {
        let eb = edge.bounds();
        self.bounds = [self.bounds[0].min(eb[0]), self.bounds[1].min(eb[1]), self.bounds[2].max(eb[2]), self.bounds[3].max(eb[3])];
        self.edges.push(edge);
    }

    /// Build a contour from the same directed drawing edges DRC measures, keeping its bounds.
    fn from_edges(edges: impl Iterator<Item = (Point, Point, Option<ArcEdge>)>, curved: bool) -> Self {
        let mut contour = Self::empty(0, curved);
        for (start, end, arc) in edges {
            contour.push(arc.map_or(ContourEdge::Line(start, end), ContourEdge::Arc));
        }
        contour
    }
}

/// Resolve each authored edge, including the closing edge when present.
fn drawing_edges(drawing: &Drawing) -> impl Iterator<Item = (Point, Point, Option<ArcEdge>)> + '_ {
    let points = &drawing.points;
    let count = if drawing.closed { points.len() } else { points.len().saturating_sub(1) };
    (0..count).map(|i| {
        let start = points[i];
        let end = points[(i + 1) % points.len()];
        let arc = drawing.arcs.iter().find(|arc| arc.edge == i).map(|arc| ArcEdge { center: arc.center, start, end, direction: arc.direction });
        (start, end, arc)
    })
}

/// The board's Board Outline drawings: closed contours that bound the board, and every
/// edge, closed or open, that copper must keep its edge clearance from. Closed contours whose
/// boundaries cross, touch or share an edge are grouped into one union component, while each
/// disjoint closed contour forms its own component. A point is on the board when it lies
/// inside an odd number of components: an outer contour (or union of meeting outer contours)
/// is board, a disjoint contour nested inside it is a cut-out, and one nested inside a
/// cut-out is board again, as for the 3D board substrate. Each multi-contour component is
/// recorded in `ambiguous` so DRC reports that nesting among those meeting drawings could not
/// be resolved.
#[derive(Default)]
pub(super) struct Outline {
    /// Whether any outline drawing exists, even one that is not closed.
    pub(super) drawn: bool,
    pub(super) polygons: Vec<OutlineContour>,
    /// The drawing of each closed contour, in the order of `polygons`.
    drawings: Vec<Uuid>,
    /// Connected component index of each closed contour under boundary meeting.
    component: Vec<usize>,
    /// Number of connected components in `component`.
    component_count: usize,
    /// Multi-contour components whose boundaries meet: marker point and sorted drawing UUIDs.
    ambiguous: Vec<(Point, Vec<Uuid>)>,
    pub(super) edges: Vec<OutlineEdge>,
    cutout_error: Option<(Point, Vec<Uuid>, String)>,
}

pub(super) struct OutlineEdge {
    drawing: Uuid,
    closed: bool,
    start: Point,
    end: Point,
    arc: Option<ArcEdge>,
}

impl OutlineEdge {
    /// Measure the shared gap to this straight or circular-arc edge and distinguish interior
    /// penetration from boundary contact.
    fn measure(&self, contour: &Contour) -> (f64, bool) {
        if let Some(arc) = self.arc {
            let gap = contour.gap_to_arc(arc);
            let crosses = gap < 0. || (gap == 0. && contour.penetrates_arc(arc));
            (gap, crosses)
        } else {
            let gap = contour.gap(&Contour::capsule(self.start, self.end, 0.));
            let crosses = gap < 0. || (gap == 0. && contour.penetrates_segment(self.start, self.end));
            (gap, crosses)
        }
    }
}

/// Whether two closed bounds share at least one point.
fn bounds_meet(a: [i64; 4], b: [i64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// Whether two straight or circular-arc contour edges touch, cross or overlap.
fn contour_edges_meet(u: ContourEdge, v: ContourEdge) -> bool {
    bounds_meet(u.bounds(), v.bounds())
        && match (u, v) {
            (ContourEdge::Line(p, q), ContourEdge::Line(r, s)) => courtyard::segments_meet(p, q, r, s),
            (ContourEdge::Line(p, q), ContourEdge::Arc(arc)) | (ContourEdge::Arc(arc), ContourEdge::Line(p, q)) => segment_meets_arc(p, q, arc),
            (ContourEdge::Arc(x), ContourEdge::Arc(y)) => arcs_meet(x, y),
        }
}

/// Whether two closed contours cross, touch or share any boundary point. Only edges that reach
/// the other contour's bounds are compared, so contours far apart, or a small cut-out well
/// inside the outer contour, cost little.
fn contours_meet(a: &OutlineContour, b: &OutlineContour) -> bool {
    if !bounds_meet(a.bounds, b.bounds) {
        return false;
    }
    let b_edges: Vec<_> = b.edges.iter().copied().filter(|edge| bounds_meet(edge.bounds(), a.bounds)).collect();
    a.edges.iter().copied().filter(|edge| bounds_meet(edge.bounds(), b.bounds)).any(|u| b_edges.iter().any(|&v| contour_edges_meet(u, v)))
}

/// Check for extra contact between edges, allowing only their intended shared vertices.
fn extra_contact(u: ContourEdge, v: ContourEdge, shared: &[Point]) -> bool {
    if !bounds_meet(u.bounds(), v.bounds()) {
        return false;
    }
    match (u, v) {
        (ContourEdge::Line(a, b), ContourEdge::Line(c, d)) => {
            if shared.is_empty() {
                courtyard::segments_meet(a, b, c, d)
            } else {
                // Two straight segments meeting at their endpoints can only have extra
                // contact if they overlap, in which case a non-shared endpoint lies on both.
                [(a, c, d), (b, c, d), (c, a, b), (d, a, b)].into_iter().any(|(p, x, y)| !shared.contains(&p) && point_on_segment(p, x, y))
            }
        }
        (ContourEdge::Line(a, b), ContourEdge::Arc(arc)) | (ContourEdge::Arc(arc), ContourEdge::Line(a, b)) => {
            segment_meets_arc_except(a, b, arc, shared)
        }
        (ContourEdge::Arc(a), ContourEdge::Arc(b)) if shared.is_empty() => arcs_meet(a, b),
        (ContourEdge::Arc(a), ContourEdge::Arc(b)) => arcs_meet_except(a, b, shared),
    }
}

/// Validate an explicit replacement without changing DRC's treatment of existing drawings.
/// Input rings are already structurally validated. Require one simple outer contour;
/// every other simple contour must be strictly inside it, and outside every other cut-out.
/// With disjoint boundaries, testing any vertex suffices to decide containment.
pub(super) fn validate_selected_outline(drawings: &[Drawing]) -> Result<(), String> {
    // Use the same exact line/arc ray predicate even for all-line input. This does not
    // change the legacy DRC convention on existing drawings.
    let contours: Vec<_> = drawings.iter().map(|d| OutlineContour::from_edges(drawing_edges(d), true)).collect();
    let mut depth = vec![0; contours.len()];
    for (i, contour) in contours.iter().enumerate() {
        let count = contour.edges.len();
        for (j, &a) in contour.edges.iter().enumerate() {
            for (k, &b) in contour.edges.iter().enumerate().skip(j + 1) {
                let mut shared = [a.start(); 2];
                let mut n = 0;
                if j == 0 && k + 1 == count {
                    n = 1;
                }
                if k == j + 1 {
                    shared[n] = b.start();
                    n += 1;
                }
                if extra_contact(a, b, &shared[..n]) {
                    return Err(format!("outline loop {} crosses or overlaps itself at edges {} and {}", i + 1, j + 1, k + 1));
                }
            }
        }
        for (j, other) in contours.iter().enumerate().take(i) {
            if contours_meet(contour, other) {
                return Err(format!("outline loops {} and {} cross, touch or overlap", j + 1, i + 1));
            }
            depth[i] += usize::from(in_contour(drawings[i].points[0], other));
            depth[j] += usize::from(in_contour(drawings[j].points[0], contour));
        }
    }
    if depth.iter().filter(|&&level| level == 0).count() != 1 {
        return Err("the selected graphics must form exactly one outer outline".into());
    }
    if depth.iter().any(|&level| level > 1) {
        return Err("an outline cut-out cannot enclose another cut-out".into());
    }
    Ok(())
}

/// The copper's smallest distance to any outline edge, and whether an edge enters its interior.
/// A contained edge can have gap zero even though it enters a pad's copper.
pub(super) fn edge_gap(edges: &[OutlineEdge], contour: &Contour) -> (f64, bool) {
    edges.iter().fold((f64::INFINITY, false), |(best, crosses), edge| {
        let (gap, penetrates) = edge.measure(contour);
        (best.min(gap), crosses || penetrates)
    })
}

/// Mark an edge finding between the copper and the edge that decides it: a crossing edge
/// before a merely near one, then the smallest gap, then drawing order. `None` without edges.
fn edge_marker(edges: &[OutlineEdge], contour: &Contour) -> Option<Point> {
    let (edge, _) = edges
        .iter()
        .map(|edge| (edge, edge.measure(contour)))
        .min_by(|(_, (a_gap, a_crosses)), (_, (b_gap, b_crosses))| b_crosses.cmp(a_crosses).then_with(|| a_gap.total_cmp(b_gap)))?;
    Some(contour.gap_midpoint(&Contour::capsule(edge.start, edge.end, 0.)))
}

/// Use the authored endpoints to locate off-board arc copper. Edge distances separately
/// catch any part of the sweep crossing the outline between those anchors.
fn outline_anchors(contour: &Contour) -> impl Iterator<Item = Point> + '_ {
    let arc = contour.arc_geometry();
    let vertices = if arc.is_none() { contour.vertices() } else { &[] };
    vertices.iter().copied().chain(arc.into_iter().flat_map(|arc| [arc.start_point(), arc.end_point()]))
}

impl Outline {
    /// Closed outlines constrain copper placement and enforce the effective edge clearance.
    pub(super) fn allows_copper(&self, contour: &Contour, clearance_nm: i64) -> bool {
        if self.cutout_error.is_some() {
            return false;
        }
        if self.polygons.is_empty() {
            return true;
        }
        let (gap, crosses) = edge_gap(&self.edges, contour);
        !crosses && gap >= clearance_nm as f64 && self.contains(contour)
    }

    /// Group closed outline contours whose boundaries meet, as used by the board containment test.
    pub(super) fn closed_components(&self) -> Vec<Vec<&OutlineContour>> {
        let mut components = vec![Vec::new(); self.component_count];
        for (polygon, &component) in self.polygons.iter().zip(&self.component) {
            components[component].push(polygon);
        }
        components
    }

    /// Resolve closed material and enclosed voids using the same even-odd rule as copper checks.
    pub(super) fn closed_material(&self) -> Result<(Regions, Regions), String> {
        use pcbcraft_geometry::planar::Operation;
        if let Some((_, _, error)) = &self.cutout_error {
            return Err(error.clone());
        }
        if self.polygons.iter().any(|polygon| polygon.curved) {
            return Err("Zone fill does not support curved Board Outline drawings, including cut-outs.".into());
        }
        let polygon_region = |polygon: &OutlineContour| {
            let vertices: Vec<[i64; 2]> = polygon.edges.iter().map(|edge| [edge.start().x_nm, edge.start().y_nm]).collect();
            Regions::polygon(&vertices)
        };
        let components = self.closed_components();
        if components.len() < 2 {
            let parts = components.into_iter().flatten().map(polygon_region).collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
            return Ok((Regions::union_all(&parts).map_err(|error| error.to_string())?, Regions::default()));
        }
        let component_regions = components
            .into_iter()
            .map(|component| {
                let regions = component.into_iter().map(polygon_region).collect::<Result<Vec<_>, _>>()?;
                Regions::union_all(&regions)
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let mut nested = Vec::with_capacity(component_regions.len());
        for (index, polygon) in component_regions.iter().enumerate() {
            let mut depth = 0;
            for (other, around) in component_regions.iter().enumerate() {
                if other != index && polygon.boolean(around, Operation::Difference).map_err(|error| error.to_string())?.is_empty() {
                    depth += 1;
                }
            }
            nested.push((depth, polygon));
        }
        if nested.iter().all(|(depth, _)| depth % 2 == 0) {
            return Ok((Regions::union_all(&component_regions).map_err(|error| error.to_string())?, Regions::default()));
        }
        // Shallowest first, so each drawing adds board or removes it inside the ones around it.
        nested.sort_by_key(|(depth, _)| *depth);
        let mut board = Regions::union_all(&[]).map_err(|error| error.to_string())?;
        for (depth, polygon) in &nested {
            let operation = if depth % 2 == 0 { Operation::Union } else { Operation::Difference };
            board = board.boolean(polygon, operation).map_err(|error| error.to_string())?;
        }
        let holes = Regions::union_all(&component_regions)
            .map_err(|error| error.to_string())?
            .boolean(&board, Operation::Difference)
            .map_err(|error| error.to_string())?;
        Ok((board, holes))
    }

    /// Whether every core anchor of the copper lies on the board. A point is on the board when
    /// it lies inside an odd number of boundary-meeting components, so a disjoint contour
    /// nested inside the board stays a cut-out even when other contours overlap each other.
    pub(super) fn contains(&self, contour: &Contour) -> bool {
        self.cutout_error.is_none() && outline_anchors(contour).all(|point| self.on_board(point))
    }

    /// Even-odd parity of the boundary-meeting components containing `point`.
    fn on_board(&self, point: Point) -> bool {
        let mut seen = vec![false; self.component_count];
        let mut around = 0usize;
        for (polygon, &comp) in self.polygons.iter().zip(&self.component) {
            if !seen[comp] && in_contour(point, polygon) {
                seen[comp] = true;
                around += 1;
            }
        }
        around % 2 == 1
    }

    /// A marker point of copper that is off the board, and the closed drawings around the
    /// copper's first off-board core anchor, or `None` when every anchor is on the board. The
    /// list is empty when that anchor lies outside every closed contour; otherwise it lies inside
    /// a cut-out of the listed drawings. The marker is the first off-board anchor that is not on
    /// an outline edge, so copper starting on the outline is marked where it is outside; when
    /// every off-board anchor touches an edge, it is the first one.
    pub(super) fn off_board(&self, contour: &Contour) -> Option<(Point, Vec<Uuid>)> {
        let mut off = outline_anchors(contour).filter(|point| !self.on_board(*point));
        let point = off.next()?;
        let on_edge =
            |p: Point| self.edges.iter().any(|edge| edge.arc.map_or_else(|| point_on_segment(p, edge.start, edge.end), |arc| point_on_arc(p, arc)));
        let marker = std::iter::once(point).chain(off).find(|p| !on_edge(*p)).unwrap_or(point);
        let around =
            self.polygons.iter().zip(&self.drawings).filter(|(contour, _)| in_contour(point, contour)).map(|(_, drawing)| *drawing).collect();
        Some((marker, around))
    }

    /// The innermost closed drawing enclosing the copper's first off-board anchor when that
    /// anchor lies inside a cut-out, or `None` when every anchor is on the board or the first
    /// off-board anchor lies outside every closed contour. Nesting depth counts distinct
    /// enclosing components so meeting outer contours do not outrank a nested cut-out.
    fn innermost_cut_out(&self, contour: &Contour) -> Option<Uuid> {
        let point = outline_anchors(contour).find(|point| !self.on_board(*point))?;
        let enclosing: Vec<(usize, &OutlineContour, Uuid)> = self
            .polygons
            .iter()
            .zip(&self.drawings)
            .zip(&self.component)
            .filter(|((polygon, _), _)| in_contour(point, polygon))
            .map(|((polygon, drawing), &comp)| (comp, polygon, *drawing))
            .collect();
        enclosing
            .iter()
            .map(|&(comp, poly, drawing)| {
                let mut seen = vec![false; self.component_count];
                let mut depth = 0usize;
                for &(other_comp, outer, _) in &enclosing {
                    if other_comp != comp && !seen[other_comp] && poly.edges.first().is_some_and(|edge| in_contour(edge.start(), outer)) {
                        seen[other_comp] = true;
                        depth += 1;
                    }
                }
                (depth, drawing)
            })
            .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)))
            .map(|(_, drawing)| drawing)
    }

    /// Address the blocking drawing and the gap measured to its edge. For off-board copper use
    /// the nearest closed path (open paths cannot enclose copper); inside a cut-out restrict
    /// candidate edges to the innermost closed contour enclosing the off-board anchor, so copper
    /// that crosses both the cut-out and an outer contour still names the cut-out. Otherwise
    /// prefer crossing edges over merely near or touching ones. Break distance ties by drawing
    /// UUID.
    pub(super) fn blocking_edge(&self, contour: &Contour, outside: bool) -> Option<(Uuid, f64, bool)> {
        let target = if outside { self.innermost_cut_out(contour) } else { None };
        self.edges
            .iter()
            .filter(|edge| !outside || edge.closed)
            .filter(|edge| target.is_none_or(|drawing| edge.drawing == drawing))
            .map(|edge| {
                let (gap, crosses) = edge.measure(contour);
                (edge.drawing, gap, crosses)
            })
            .min_by(|a, b| edge_order(outside, a, b))
    }
}

impl BoardView<'_> {
    /// Collect Board Outline drawings shared by DRC and route planning. Open paths contribute
    /// edges only; closed drawings contribute a contour and their closing edge, preserving
    /// true circular-arc edges without chord approximation.
    pub(super) fn outline_edges(self) -> Outline {
        let mut outline = self.authored_outline();
        let owned: Vec<_> = self.footprint_outline().collect();
        let cutout_error = self
            .resolve_profile(&mut outline, &owned)
            .err()
            .map(|error| (owned[0].points[0], owned.iter().map(|drawing| drawing.id).collect(), error));
        let mut polygons = Vec::new();
        let mut drawings = Vec::new();
        let mut edges = Vec::new();
        for drawing in &outline {
            let as_edge = |(start, end, arc)| OutlineEdge { drawing: drawing.id, closed: drawing.closed, start, end, arc };
            if drawing.closed {
                let path = drawing_edges(drawing).inspect(|&edge| edges.push(as_edge(edge)));
                polygons.push(OutlineContour::from_edges(path, !drawing.arcs.is_empty()));
                drawings.push(drawing.id);
            } else {
                edges.extend(drawing_edges(drawing).map(as_edge));
            }
        }
        let mut component = vec![usize::MAX; polygons.len()];
        let mut component_count = 0usize;
        let mut ambiguous = Vec::new();
        for start in 0..polygons.len() {
            if component[start] != usize::MAX {
                continue;
            }
            component[start] = component_count;
            let mut stack = vec![start];
            let mut members = Vec::new();
            while let Some(i) = stack.pop() {
                members.push(i);
                for (j, other) in polygons.iter().enumerate() {
                    if component[j] == usize::MAX && contours_meet(&polygons[i], other) {
                        component[j] = component_count;
                        stack.push(j);
                    }
                }
            }
            if members.len() > 1 {
                let mut pairs: Vec<(Uuid, Point)> = members
                    .into_iter()
                    .map(|idx| (drawings[idx], polygons[idx].edges.first().map(|edge| edge.start()).unwrap_or(Point { x_nm: 0, y_nm: 0 })))
                    .collect();
                pairs.sort_by_key(|(id, _)| *id);
                if let Some(&(_, at)) = pairs.first() {
                    let ids: Vec<Uuid> = pairs.into_iter().map(|(id, _)| id).collect();
                    ambiguous.push((at, ids));
                }
            }
            component_count += 1;
        }
        ambiguous.sort_by(|a, b| a.1.cmp(&b.1));
        Outline { drawn: !outline.is_empty(), polygons, drawings, component, component_count, ambiguous, edges, cutout_error }
    }
}

impl Session {
    /// Validate the board address and rules, then report findings without editing anything.
    pub fn check_design(&self, params: &Value) -> Result<Value, CommandError> {
        let (view, effective) = self.design_check_inputs(params)?;
        Ok(json!(view.check_design_resolved(effective)))
    }

    /// Refuse a design check's bad board address or rules without running the check, so the
    /// shared command path validates once and only the response builds the report.
    pub(crate) fn validate_design_check(&self, params: &Value) -> Result<(), CommandError> {
        self.design_check_inputs(params).map(drop)
    }

    /// The board view and rule overrides a design check reads, with the check's errors.
    fn design_check_inputs(&self, params: &Value) -> Result<(BoardView<'_>, super::rules::Effective), CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        view.require_post_machining_support().map_err(CommandError::Unavailable)?;
        view.require_pad_group_drc_support().map_err(CommandError::Unavailable)?;
        view.require_no_teardrops().map_err(CommandError::Unavailable)?;
        let mut overrides = params.clone();
        if overrides.is_null() {
            overrides = json!({});
        }
        if let Some(fields) = overrides.as_object_mut() {
            fields.remove("board");
        }
        Ok((view, view.resolve_rules(&overrides)?))
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
pub(crate) mod contour_tests;

#[cfg(test)]
pub(crate) mod short_tests;

mod courtyard;
mod silkscreen;
/// Crossings take precedence on the board; outside, attribute by distance, then drawing ID.
fn edge_order(outside: bool, a: &(Uuid, f64, bool), b: &(Uuid, f64, bool)) -> std::cmp::Ordering {
    let crossing_priority = if outside { std::cmp::Ordering::Equal } else { b.2.cmp(&a.2) };
    crossing_priority.then_with(|| a.1.total_cmp(&b.1)).then_with(|| a.0.cmp(&b.0))
}

mod move_edge;
#[cfg(test)]
pub(super) use move_edge::EDGE_VISITS;
pub(super) use move_edge::MoveEdge;
mod move_outline;
pub(super) use move_outline::MoveOutline;
#[cfg(test)]
pub(super) use move_outline::{RELEASED as MOVE_OUTLINE_RELEASED, STEPS as MOVE_OUTLINE_STEPS};

mod job;
pub use job::{CheckJob, CheckProgress, CheckSource};

pub mod dirty;
pub use dirty::{ChangeKind, DirtyRegion, EditDelta, ObjectChange, RegionFootprint};
