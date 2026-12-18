//! Read-only suggestions from current authored net names, never from stored pair names.

use super::{
    Anchor, PairEditSource, State,
    graph::{Graph, GraphBuilder, Network},
    pairs::{text_schema, valid_text},
};
use crate::{CommandError, Session, SheetTarget, WireEndpoint};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Review possible differential relationships without allocating or applying them.
pub const PROPOSE_PAIRS: &str = "nets.propose_pairs";
/// Maximum Unicode scalar count for a literal custom suffix.
pub const MAX_SUFFIX_CHARS: usize = 32;
const DEFAULTS: [(&str, &str); 3] = [("_P", "_N"), ("+", "-"), ("_DP", "_DN")];
/// Bound the whole response; never return a result that silently omits candidate nets.
const MAX_REVIEW_NETS: usize = 4096;

/// Names are used for review only; members are stable persistent UUIDs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairCandidate {
    pub name: String,
    pub positive: Uuid,
    pub negative: Uuid,
    /// Literal positive and negative suffixes, in that order.
    pub pattern: [String; 2],
}

/// Why a suffix-shaped network is not proposed; one result per skipped network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairSkipReason {
    AlreadyPaired,
    NeedsPersistentId,
    AmbiguousMatch,
    InvalidPairName,
    MissingPartner,
    PartnerAlreadyPaired,
    PartnerNeedsPersistentId,
}

/// The matched authored name and identity of a skipped network, if already persistent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedPairNet {
    pub name: String,
    pub net: Option<Uuid>,
    pub anchor: Anchor,
    pub reason: PairSkipReason,
}

/// A complete review list from one project revision, with no apply authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairProposal {
    pub pairs: Vec<PairCandidate>,
    pub skipped: Vec<SkippedPairNet>,
}

/// Suffixes follow the same trimmed, control-free text rules as pair names, bounded to 32 chars.
pub(crate) fn valid_suffix_text(text: &str) -> bool {
    !text.is_empty() && text.trim() == text && text.chars().count() <= MAX_SUFFIX_CHARS && !text.chars().any(char::is_control)
}

/// JSON Schema matching [`valid_suffix_text`] on Unicode code points, whitespace and controls.
pub(crate) fn suffix_schema() -> Value {
    text_schema(MAX_SUFFIX_CHARS)
}

/// A custom pattern replaces the defaults. Reject overlapping suffixes so each spelling has
/// at most one polarity; matching is exact and case-sensitive.
fn custom_pattern(params: &Value) -> Result<Option<(String, String)>, CommandError> {
    match (params["positive_suffix"].as_str(), params["negative_suffix"].as_str()) {
        (None, None) => Ok(None),
        (Some(p), Some(n)) if valid_suffix_text(p) && valid_suffix_text(n) && !p.ends_with(n) && !n.ends_with(p) => {
            Ok(Some((p.to_owned(), n.to_owned())))
        }
        _ => Err(CommandError::InvalidParams(
            "Use two non-overlapping suffixes of 1–32 characters, without surrounding whitespace or controls.".into(),
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Namespace {
    Global,
    Local(Uuid),
}

type ScopedNames = BTreeSet<(Namespace, String)>;
type BucketKey = (Namespace, usize, String);

#[derive(Clone)]
struct Hit {
    name: String,
    stem: String,
    pattern: usize,
    side: usize,
}

#[derive(Default)]
struct Match {
    first: Option<Hit>,
    partner: Option<usize>,
    ambiguous: bool,
}

enum ReviewStep {
    Scan { net_index: usize, count: usize },
    ResolveBuckets,
    Emit { net_index: usize, proposal: PairProposal },
}

/// Incremental matching state shared by synchronous headless queries and bounded UI/live workers.
struct ReviewState {
    patterns: Vec<(String, String)>,
    buckets: BTreeMap<BucketKey, [Vec<usize>; 2]>,
    matches: Vec<Match>,
    step: ReviewStep,
}

impl ReviewState {
    /// Validate parallel network/name/id row lengths and initialize default or custom suffixes.
    fn new(network_count: usize, names_len: usize, ids_len: usize, custom: Option<&(String, String)>) -> Result<Self, CommandError> {
        if names_len != network_count || ids_len != network_count {
            return Err(CommandError::Unavailable("Pair review rows are inconsistent; no suggestions were made.".into()));
        }
        let patterns = match custom {
            Some((p, n)) => vec![(p.clone(), n.clone())],
            None => DEFAULTS.iter().map(|&(p, n)| (p.to_owned(), n.to_owned())).collect(),
        };
        let matches = (0..network_count).map(|_| Match::default()).collect();
        Ok(Self { patterns, buckets: BTreeMap::new(), matches, step: ReviewStep::Scan { net_index: 0, count: 0 } })
    }

    /// Advance at most `budget` units (one network scan, one bucket resolution, or one emitted row).
    fn step(
        &mut self,
        networks: &[Network],
        names: &[ScopedNames],
        ids: &[Option<Uuid>],
        owned: &BTreeSet<Uuid>,
        budget: usize,
    ) -> Result<Option<PairProposal>, CommandError> {
        for _ in 0..budget {
            match &mut self.step {
                ReviewStep::Scan { net_index, count } => {
                    let Some(scoped) = names.get(*net_index) else {
                        self.step = ReviewStep::ResolveBuckets;
                        continue;
                    };
                    let Some(found) = self.matches.get_mut(*net_index) else {
                        return Err(CommandError::Unavailable("Pair review rows are inconsistent; no suggestions were made.".into()));
                    };
                    for (namespace, name) in scoped {
                        for (pattern, (positive, negative)) in self.patterns.iter().enumerate() {
                            for (side, suffix) in [positive.as_str(), negative.as_str()].into_iter().enumerate() {
                                let Some(stem) = name.strip_suffix(suffix) else { continue };
                                if let Some(first) = &found.first {
                                    // Same-spelling declarations across global and local scopes (or
                                    // hierarchical ports bridging sheets) can share one candidate;
                                    // keep every scope until partners are resolved.
                                    found.ambiguous |= first.name != name.as_str() || first.pattern != pattern || first.side != side;
                                } else {
                                    if *count == MAX_REVIEW_NETS {
                                        return Err(CommandError::CapExceeded(
                                            "Pair review exceeds 4096 matching nets; use a narrower suffix pattern.".into(),
                                        ));
                                    }
                                    *count += 1;
                                    found.first = Some(Hit { name: name.clone(), stem: stem.to_owned(), pattern, side });
                                }
                                if let Some(members) = self.buckets.entry((*namespace, pattern, stem.to_owned())).or_default().get_mut(side) {
                                    members.push(*net_index);
                                }
                            }
                        }
                    }
                    *net_index += 1;
                }
                ReviewStep::ResolveBuckets => {
                    // Count distinct electrically resolved partners, not declarations. A crowded
                    // side (`same.len() > 1`) is ambiguous even without an opposite partner, so
                    // multi-scope networks cannot hide a local collision behind a global match.
                    let Some((_, [positive, negative])) = self.buckets.pop_first() else {
                        self.step = ReviewStep::Emit { net_index: 0, proposal: PairProposal { pairs: Vec::new(), skipped: Vec::new() } };
                        continue;
                    };
                    for (same, opposite) in [(&positive, &negative), (&negative, &positive)] {
                        if same.len() > 1 {
                            for &index in same {
                                if let Some(found) = self.matches.get_mut(index) {
                                    found.ambiguous = true;
                                }
                            }
                        }
                        if opposite.is_empty() {
                            continue;
                        }
                        for &index in same {
                            let Some(found) = self.matches.get_mut(index) else { continue };
                            match opposite.as_slice() {
                                [partner] if same.len() == 1 && found.partner.is_none_or(|prior| prior == *partner) => found.partner = Some(*partner),
                                _ => found.ambiguous = true,
                            }
                        }
                    }
                }
                ReviewStep::Emit { net_index, proposal } => {
                    let Some(found) = self.matches.get(*net_index) else {
                        proposal
                            .pairs
                            .sort_by(|a, b| (&a.name, &a.pattern, a.positive, a.negative).cmp(&(&b.name, &b.pattern, b.positive, b.negative)));
                        proposal.skipped.sort_by(|a, b| (&a.name, &a.anchor).cmp(&(&b.name, &b.anchor)));
                        return Ok(Some(std::mem::replace(proposal, PairProposal { pairs: Vec::new(), skipped: Vec::new() })));
                    };
                    let index = *net_index;
                    *net_index += 1;
                    let Some(hit) = &found.first else { continue };
                    let id = ids.get(index).copied().flatten();
                    // A partner index outside the rows is treated as ambiguous: never suggest it.
                    let partner_ambiguous = |partner: usize| partner == index || self.matches.get(partner).is_none_or(|other| other.ambiguous);
                    let partner_id = |partner: usize| ids.get(partner).copied().flatten();
                    let reason = match (id, found.partner) {
                        (Some(id), _) if owned.contains(&id) => PairSkipReason::AlreadyPaired,
                        (None, _) => PairSkipReason::NeedsPersistentId,
                        _ if found.ambiguous => PairSkipReason::AmbiguousMatch,
                        (Some(_), Some(partner)) if partner_ambiguous(partner) => PairSkipReason::AmbiguousMatch,
                        _ if !valid_text(&hit.stem) => PairSkipReason::InvalidPairName,
                        (_, None) => PairSkipReason::MissingPartner,
                        (Some(_), Some(partner)) if partner_id(partner).is_none() => PairSkipReason::PartnerNeedsPersistentId,
                        (Some(_), Some(partner)) if partner_id(partner).is_some_and(|id| owned.contains(&id)) => PairSkipReason::PartnerAlreadyPaired,
                        (Some(id), Some(partner)) => {
                            if hit.side == 0
                                && let Some(negative) = partner_id(partner)
                                && let Some((p, n)) = self.patterns.get(hit.pattern)
                            {
                                proposal.pairs.push(PairCandidate {
                                    name: hit.stem.clone(),
                                    positive: id,
                                    negative,
                                    pattern: [p.clone(), n.clone()],
                                });
                            }
                            continue;
                        }
                    };
                    if let Some(anchor) = networks.get(index).and_then(|network| network.anchors.first()) {
                        proposal.skipped.push(SkippedPairNet { name: hit.name.clone(), net: id, anchor: anchor.clone(), reason });
                    }
                }
            }
        }
        Ok(None)
    }
}

enum ProposalPhase {
    BuildGraph {
        builder: GraphBuilder,
    },
    CollectIds {
        graph: Graph,
        ids: Vec<Option<Uuid>>,
        owned: BTreeSet<Uuid>,
        record_index: usize,
        pair_index: usize,
    },
    CollectNames {
        graph: Graph,
        ids: Vec<Option<Uuid>>,
        owned: BTreeSet<Uuid>,
        names: Vec<ScopedNames>,
        sheet_index: usize,
        substep: u8,
        item_index: usize,
    },
    Review {
        graph: Graph,
        ids: Vec<Option<Uuid>>,
        owned: BTreeSet<Uuid>,
        names: Vec<ScopedNames>,
        state: ReviewState,
    },
}

/// Prepare a read-only differential pair review list on an immutable snapshot.
/// Native hosts run this on a worker thread; single-threaded hosts step bounded batches.
pub struct PairProposalJob {
    source: PairEditSource,
    custom: Option<(String, String)>,
    phase: Option<ProposalPhase>,
    result: Option<Result<PairProposal, CommandError>>,
    visited: usize,
}

impl PairProposalJob {
    /// Snapshot authority to check while the job is pending, before discarding stale work.
    pub fn source(&self) -> &PairEditSource {
        &self.source
    }

    /// Units of incremental graph, name-collection and matching work completed so far.
    pub fn work_done(&self) -> usize {
        self.visited
    }

    /// Whether the job has reached a terminal result or refusal.
    pub fn is_done(&self) -> bool {
        self.phase.is_none()
    }

    /// Advance at most `budget` incremental units. A zero budget performs no work.
    /// No session, history or editor state is accessed.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.phase.is_none() || budget == 0 {
            return self.phase.is_none();
        }
        match self.advance(budget) {
            Ok(Some(proposal)) => {
                self.phase = None;
                self.result = Some(Ok(proposal));
            }
            Ok(None) => {}
            Err(error) => {
                self.phase = None;
                self.result = Some(Err(error));
            }
        }
        self.phase.is_none()
    }

    /// Take the terminal review list or typed refusal once; a pending job returns `Ok(None)`.
    ///
    /// # Errors
    /// Capacity limits or invalid project state surface as typed engine errors.
    pub fn take_result(&mut self) -> Result<Option<PairProposal>, CommandError> {
        self.result.take().transpose()
    }

    /// Step across phases without exceeding `budget` units in one call.
    fn advance(&mut self, budget: usize) -> Result<Option<PairProposal>, CommandError> {
        let mut remaining = budget;
        let project = self.source.project();
        while remaining > 0 {
            let Some(phase) = self.phase.take() else { return Ok(None) };
            match phase {
                ProposalPhase::BuildGraph { mut builder } => {
                    let mut built = None;
                    while remaining > 0 {
                        remaining -= 1;
                        self.visited += 1;
                        if let Some(graph) = builder.step(project).map_err(CommandError::InvalidParams)? {
                            built = Some(graph);
                            break;
                        }
                    }
                    if let Some(graph) = built {
                        let ids = vec![None; graph.networks.len()];
                        self.phase = Some(ProposalPhase::CollectIds { graph, ids, owned: BTreeSet::new(), record_index: 0, pair_index: 0 });
                    } else {
                        self.phase = Some(ProposalPhase::BuildGraph { builder });
                    }
                }
                ProposalPhase::CollectIds { graph, mut ids, mut owned, mut record_index, mut pair_index } => {
                    let mut finished = false;
                    while remaining > 0 {
                        remaining -= 1;
                        self.visited += 1;
                        if let Some(record) = project.net_registry.records.get(record_index) {
                            if matches!(record.state, State::Active {})
                                && let Some(slot) = graph.network(&record.primary).and_then(|index| ids.get_mut(index))
                            {
                                *slot = Some(record.id);
                            }
                            record_index += 1;
                        } else if let Some(pair) = project.net_registry.pairs.get(pair_index) {
                            owned.insert(pair.positive);
                            owned.insert(pair.negative);
                            pair_index += 1;
                        } else {
                            finished = true;
                            break;
                        }
                    }
                    if finished {
                        let names = vec![ScopedNames::new(); graph.networks.len()];
                        self.phase = Some(ProposalPhase::CollectNames { graph, ids, owned, names, sheet_index: 0, substep: 0, item_index: 0 });
                    } else {
                        self.phase = Some(ProposalPhase::CollectIds { graph, ids, owned, record_index, pair_index });
                    }
                }
                ProposalPhase::CollectNames { graph, ids, owned, mut names, mut sheet_index, mut substep, mut item_index } => {
                    let mut finished = false;
                    let mut declaring = crate::Project::clone(project);
                    while remaining > 0 {
                        remaining -= 1;
                        self.visited += 1;
                        let Some(sheet) = project.sheets.get(sheet_index) else {
                            finished = true;
                            break;
                        };
                        let target = SheetTarget { project: project.id, sheet: sheet.sheet_id };
                        declaring.sheet_index = sheet_index;
                        let local = Namespace::Local(project.occurrence_id(sheet));
                        let mut add = |endpoint, namespace, name: &str| {
                            if let Some(found) = graph.endpoint_network(target, endpoint).and_then(|index| names.get_mut(index)) {
                                found.insert((namespace, declaring.resolved_net_name(name).into_owned()));
                            }
                        };
                        match substep {
                            0 => {
                                if let Some(label) = sheet.net_labels.get(item_index) {
                                    if label.style.contact() {
                                        let namespace = if label.style.global() { Namespace::Global } else { local };
                                        add(WireEndpoint::NetLabel(label.id), namespace, &label.name);
                                    }
                                    item_index += 1;
                                } else {
                                    item_index = 0;
                                    substep = 1;
                                }
                            }
                            1 => {
                                if let Some(port) = sheet.labels.get(item_index) {
                                    add(WireEndpoint::Label(port.id), local, &port.name);
                                    item_index += 1;
                                } else {
                                    item_index = 0;
                                    substep = 2;
                                }
                            }
                            2 => {
                                if let Some(symbol) = sheet.symbols.get(item_index) {
                                    if let Some(number) = symbol.definition.power_terminal()
                                        && let Some(index) = symbol.unit_definition().pin_index(number)
                                        && let Some(&terminal) = symbol.terminals().get(index)
                                        && let Some(component) = project.component(symbol)
                                    {
                                        add(WireEndpoint::Terminal(terminal), Namespace::Global, component.value());
                                    }
                                    item_index += 1;
                                } else {
                                    item_index = 0;
                                    substep = 0;
                                    sheet_index += 1;
                                }
                            }
                            _ => return Err(CommandError::Unavailable("Invalid pair review name-collection state.".into())),
                        }
                    }
                    if finished {
                        let state = ReviewState::new(graph.networks.len(), names.len(), ids.len(), self.custom.as_ref())?;
                        self.phase = Some(ProposalPhase::Review { graph, ids, owned, names, state });
                    } else {
                        self.phase = Some(ProposalPhase::CollectNames { graph, ids, owned, names, sheet_index, substep, item_index });
                    }
                }
                ProposalPhase::Review { graph, ids, owned, names, mut state } => {
                    let units = remaining;
                    remaining = 0;
                    self.visited += units;
                    if let Some(proposal) = state.step(&graph.networks, &names, &ids, &owned, units)? {
                        return Ok(Some(proposal));
                    }
                    self.phase = Some(ProposalPhase::Review { graph, ids, owned, names, state });
                }
            }
        }
        Ok(None)
    }

    /// Run to completion for synchronous headless MCP queries.
    fn finish(mut self) -> Result<PairProposal, CommandError> {
        while !self.step(256) {}
        self.take_result()?.ok_or_else(|| CommandError::Unavailable("Pair review ended without a result.".into()))
    }
}

impl Session {
    /// Validate admission and capture the immutable snapshot for deferred pair suggestion review.
    /// Does not walk the project graph, promote any derived net, or mutate history.
    ///
    /// # Errors
    /// A stale revision, unavailable project or malformed suffix parameters reject admission.
    pub fn prepare_pair_proposal(&self, params: &Value) -> Result<PairProposalJob, CommandError> {
        self.authorize_command(PROPOSE_PAIRS)?;
        self.refuse_stale(PROPOSE_PAIRS, params)?;
        self.validate_project_command(PROPOSE_PAIRS, params)?;
        self.check_revision(params)?;
        let custom = custom_pattern(params)?;
        let source = PairEditSource::capture(self)?;
        Ok(PairProposalJob { source, custom, phase: Some(ProposalPhase::BuildGraph { builder: GraphBuilder::default() }), result: None, visited: 0 })
    }

    /// Read the exact revision's whole-project name graph, mapping active names back to UUIDs.
    /// This never promotes a derived net, fills a preview cache, or publishes history.
    pub(crate) fn propose_pairs(&self, params: &Value) -> Result<Value, CommandError> {
        let proposal = self.prepare_pair_proposal(params)?.finish()?;
        Ok(json!({"revision":self.revision(), "pair_proposal":proposal}))
    }
}

/// Helper used by unit tests to exercise the exact incremental matching state machine.
#[cfg(test)]
fn review(
    networks: &[Network],
    names: &[ScopedNames],
    ids: &[Option<Uuid>],
    owned: &BTreeSet<Uuid>,
    custom: Option<(&str, &str)>,
) -> Result<PairProposal, CommandError> {
    let custom = custom.map(|(p, n)| (p.to_owned(), n.to_owned()));
    let mut state = ReviewState::new(networks.len(), names.len(), ids.len(), custom.as_ref())?;
    loop {
        if let Some(proposal) = state.step(networks, names, ids, owned, 16)? {
            return Ok(proposal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nets::{AnchorKind, Scope, ScopeKind};

    /// Give matching logic synthetic graph rows with distinct logical anchors.
    fn named_network(object: u64, names: &[&str]) -> Network {
        let project = Uuid::from_u128(1);
        Network {
            anchors: BTreeSet::from([Anchor {
                kind: AnchorKind::Label,
                project,
                scope: Scope { kind: ScopeKind::Schematic, id: project },
                occurrence: Uuid::from_u128(2),
                object,
                terminal: String::new(),
            }]),
            names: names.iter().map(|&name| name.to_owned()).collect(),
        }
    }

    /// Never choose among competing aliases, and never promote a derived candidate or
    /// propose another pair with a net already in a saved relationship.
    #[test]
    fn reports_ambiguous_owned_and_derived_candidates() {
        let rows = [
            named_network(1, &["A_P", "B_P"]),
            named_network(2, &["A_N"]),
            named_network(3, &["B_N"]),
            named_network(4, &["C_P"]),
            named_network(5, &["C_N"]),
            named_network(6, &["D_P"]),
            named_network(7, &["D_N"]),
            named_network(8, &["_P"]),
        ];
        let ids = [
            Some(Uuid::from_u128(3)),
            Some(Uuid::from_u128(4)),
            Some(Uuid::from_u128(5)),
            Some(Uuid::from_u128(6)),
            None,
            Some(Uuid::from_u128(8)),
            Some(Uuid::from_u128(9)),
            Some(Uuid::from_u128(10)),
        ];
        let names: Vec<ScopedNames> = rows.iter().map(|row| row.names.iter().map(|name| (Namespace::Global, name.clone())).collect()).collect();
        let report = review(&rows, &names, &ids, &BTreeSet::from([Uuid::from_u128(8)]), None).unwrap();
        assert!(report.pairs.is_empty());
        use PairSkipReason::*;
        let reasons: BTreeMap<_, _> = report.skipped.iter().map(|row| (row.name.as_str(), row.reason)).collect();
        assert_eq!(
            reasons,
            BTreeMap::from([
                ("A_P", AmbiguousMatch),
                ("A_N", AmbiguousMatch),
                ("B_N", AmbiguousMatch),
                ("C_N", NeedsPersistentId),
                ("C_P", PartnerNeedsPersistentId),
                ("D_P", AlreadyPaired),
                ("D_N", PartnerAlreadyPaired),
                ("_P", InvalidPairName),
            ])
        );
    }

    /// The same two electrical nets declared in both scopes or bridging two hierarchical sheets
    /// with identical spellings produce one candidate pair, never a false ambiguity.
    #[test]
    fn equivalent_scoped_edges_yield_one_pair() {
        let rows = [named_network(1, &["A_P"]), named_network(2, &["A_N"])];
        let local_a = Namespace::Local(Uuid::from_u128(2));
        let local_b = Namespace::Local(Uuid::from_u128(3));
        let ids = [Some(Uuid::from_u128(4)), Some(Uuid::from_u128(5))];
        for scopes in [[Namespace::Global, local_a], [local_a, local_b]] {
            let names = ["A_P", "A_N"].map(|name| BTreeSet::from([(scopes[0], name.into()), (scopes[1], name.into())]));
            let report = review(&rows, &names, &ids, &BTreeSet::new(), None).unwrap();
            assert!(report.skipped.is_empty());
            assert_eq!(report.pairs.len(), 1);
            assert_eq!(Some(report.pairs[0].positive), ids[0]);
            assert_eq!(Some(report.pairs[0].negative), ids[1]);
        }
    }

    #[test]
    fn partner_ambiguity_precedes_empty_stem() {
        let ids = [Some(Uuid::from_u128(1)), Some(Uuid::from_u128(2))];
        for (negative, expected) in [(vec!["_N", "ALT_N"], PairSkipReason::AmbiguousMatch), (vec!["_N"], PairSkipReason::InvalidPairName)] {
            let rows = [named_network(1, &["_P"]), named_network(2, &negative)];
            let names: Vec<ScopedNames> = rows.iter().map(|row| row.names.iter().map(|name| (Namespace::Global, name.clone())).collect()).collect();
            let report = review(&rows, &names, &ids, &BTreeSet::new(), None).unwrap();
            assert!(report.pairs.is_empty());
            assert_eq!(report.skipped.len(), 2);
            assert!(report.skipped.iter().all(|row| row.reason == expected));
        }
    }

    /// Ambiguity takes precedence over an empty/invalid stem regardless of ASCII sort order,
    /// and a local collision marks a multi-scope net ambiguous even with no opposite partner.
    #[test]
    fn ambiguity_is_order_independent_and_catches_unpaired_local_collisions() {
        let rows = [named_network(1, &["_P", "a_P"]), named_network(2, &["A_P", "_P"])];
        let names = [
            BTreeSet::from([(Namespace::Global, "_P".into()), (Namespace::Global, "a_P".into())]),
            BTreeSet::from([(Namespace::Global, "A_P".into()), (Namespace::Global, "_P".into())]),
        ];
        let ids = [Some(Uuid::from_u128(3)), Some(Uuid::from_u128(4))];
        let report = review(&rows, &names, &ids, &BTreeSet::new(), None).unwrap();
        assert!(report.pairs.is_empty());
        assert_eq!(report.skipped.len(), 2);
        assert!(report.skipped.iter().all(|row| row.reason == PairSkipReason::AmbiguousMatch));

        let local = Namespace::Local(Uuid::from_u128(9));
        let rows = [named_network(1, &["DUP_P"]), named_network(2, &["DUP_P"])];
        let names = [BTreeSet::from([(Namespace::Global, "DUP_P".into()), (local, "DUP_P".into())]), BTreeSet::from([(local, "DUP_P".into())])];
        let report = review(&rows, &names, &ids, &BTreeSet::new(), None).unwrap();
        assert!(report.pairs.is_empty());
        assert_eq!(report.skipped.len(), 2);
        assert!(report.skipped.iter().all(|row| row.reason == PairSkipReason::AmbiguousMatch));
    }

    /// The last complete list is accepted; an additional matching net is refused, not omitted.
    #[test]
    fn review_net_limit_does_not_truncate() {
        let rows: Vec<_> = (0..=MAX_REVIEW_NETS).map(|i| named_network(i as u64 + 1, &["A_P"])).collect();
        let ids = vec![None; rows.len()];
        let names = vec![BTreeSet::from([(Namespace::Global, "A_P".into())]); rows.len()];
        let limit = ..MAX_REVIEW_NETS;
        let at_limit = review(&rows[limit], &names[limit], &ids[limit], &BTreeSet::new(), None).unwrap();
        assert_eq!(at_limit.skipped.len(), MAX_REVIEW_NETS);
        let excess = review(&rows, &names, &ids, &BTreeSet::new(), None).unwrap_err();
        assert_eq!(excess.code().as_str(), "cap_exceeded");
    }

    /// Parallel rows of different lengths are refused before matching, never indexed past
    /// their end; one short `names` or one short `ids` slice each yields `unavailable`.
    #[test]
    fn mismatched_review_rows_are_refused_without_panicking() {
        let rows = [named_network(1, &["A_P"]), named_network(2, &["A_N"])];
        let names: [ScopedNames; 2] = ["A_P", "A_N"].map(|name| BTreeSet::from([(Namespace::Global, name.into())]));
        let ids = [Some(Uuid::from_u128(3)), Some(Uuid::from_u128(4))];
        assert_eq!(review(&rows, &names, &ids, &BTreeSet::new(), None).map(|report| report.pairs.len()), Ok(1));
        for (names, ids) in [(&names[..1], &ids[..]), (&names[..], &ids[..1]), (&names[..], &ids[..0])] {
            let error = review(&rows, names, ids, &BTreeSet::new(), None).unwrap_err();
            assert_eq!(error.code().as_str(), "unavailable");
        }
        let error = review(&rows[..1], &names, &ids, &BTreeSet::new(), None).unwrap_err();
        assert_eq!(error.code().as_str(), "unavailable");
    }

    /// Stems at the pair-name limit are proposed; longer stems are skipped as `invalid_pair_name`.
    #[test]
    fn stem_length_limit_matches_pair_name_validation() {
        let stem_200 = "S".repeat(crate::nets::MAX_PAIR_NAME_CHARS);
        let stem_201 = "T".repeat(crate::nets::MAX_PAIR_NAME_CHARS + 1);
        let raw = [format!("{stem_200}_P"), format!("{stem_200}_N"), format!("{stem_201}_P"), format!("{stem_201}_N")];
        let rows: Vec<_> = raw.iter().enumerate().map(|(i, name)| named_network(i as u64 + 1, &[name.as_str()])).collect();
        let names: Vec<ScopedNames> = raw.iter().map(|name| BTreeSet::from([(Namespace::Global, name.clone())])).collect();
        let ids: Vec<_> = (0..4).map(|i| Some(Uuid::from_u128(10 + i))).collect();
        let report = review(&rows, &names, &ids, &BTreeSet::new(), None).unwrap();
        assert_eq!(report.pairs.len(), 1);
        assert_eq!(report.pairs[0].name, stem_200);
        assert_eq!(report.skipped.len(), 2);
        assert!(report.skipped.iter().all(|row| row.reason == PairSkipReason::InvalidPairName));
    }
}
