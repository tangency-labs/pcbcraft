//! Read-only net-name pattern previews. A pattern only lists candidate nets for review; applying
//! a class to the reviewed nets is an ordinary explicit `nets.set_properties` edit. Nothing
//! pattern-based is saved, and nothing is re-derived when the project is edited or opened.
use super::{Anchor, ClassTarget, Scope, State, graph::Graph};
use crate::{
    CommandError, Project, Session,
    glob::{Glob, validate_pattern},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// List current nets whose authored names match a `*`/`?` pattern, without editing anything.
pub const FIND_CLASS_CANDIDATES: &str = "nets.find_class_candidates";

/// Matched nets per page when `limit` is omitted.
pub const DEFAULT_LIMIT: u64 = crate::board::region::DEFAULT_LIMIT;
/// Largest accepted `limit`.
pub const MAX_LIMIT: u64 = crate::board::region::MAX_LIMIT;
/// Serialized reply bytes per page when `max_bytes` is omitted.
pub const DEFAULT_MAX_BYTES: u64 = crate::board::region::DEFAULT_MAX_BYTES;
/// Largest accepted `max_bytes`.
pub const MAX_MAX_BYTES: u64 = crate::board::region::MAX_MAX_BYTES;
/// Smallest accepted `max_bytes`.
pub const MIN_MAX_BYTES: u64 = crate::board::region::MIN_MAX_BYTES;

/// Parsed and validated page request for [`FIND_CLASS_CANDIDATES`].
struct Request<'a> {
    pattern: &'a str,
    offset: usize,
    limit: usize,
    max_bytes: usize,
}

impl<'a> Request<'a> {
    /// Validate the pattern and paging parameters. A continuation (`offset > 0`) must name the
    /// revision of the page that produced it so pages never silently mix two snapshots.
    fn parse(params: &'a Value) -> Result<Self, CommandError> {
        let pattern = params["pattern"].as_str().ok_or_else(|| CommandError::InvalidParams("`pattern` must be a string.".into()))?;
        validate_pattern(pattern).map_err(CommandError::InvalidParams)?;
        let offset = match params.get("offset") {
            None => 0,
            Some(value) => value
                .as_u64()
                .filter(|n| *n <= u64::from(u32::MAX))
                .ok_or_else(|| CommandError::InvalidParams("`offset` must be a record offset from 0 to 4294967295.".into()))?,
        };
        if offset > 0 && params.get("expected_revision").is_none() {
            return Err(CommandError::InvalidParams("a continuation needs expected_revision from the page that returned its offset".into()));
        }
        let limit = match params.get("limit") {
            None => DEFAULT_LIMIT,
            Some(value) => value
                .as_u64()
                .filter(|n| (1..=MAX_LIMIT).contains(n))
                .ok_or_else(|| CommandError::InvalidParams(format!("`limit` must be a page size from 1 to {MAX_LIMIT} records.")))?,
        };
        let max_bytes = match params.get("max_bytes") {
            None => DEFAULT_MAX_BYTES,
            Some(value) => value.as_u64().filter(|n| (MIN_MAX_BYTES..=MAX_MAX_BYTES).contains(n)).ok_or_else(|| {
                CommandError::InvalidParams(format!("`max_bytes` must be a page byte budget from {MIN_MAX_BYTES} to {MAX_MAX_BYTES}."))
            })?,
        };
        Ok(Self { pattern, offset: usize::try_from(offset).unwrap_or(usize::MAX), limit: limit as usize, max_bytes: max_bytes as usize })
    }
}

/// Compute the exact compact JSON byte length of `reply_with_zero` once its `"bytes":0` field is
/// replaced by that final byte length.
fn exact_serialized_bytes(reply_with_zero: &Value) -> Result<usize, CommandError> {
    let len_with_zero = serde_json::to_vec(reply_with_zero).map_err(|error| CommandError::InvalidParams(error.to_string()))?.len();
    // `"bytes":0` occupies one digit; replacing `0` with `n` changes the length by `digits(n) - 1`.
    let base = len_with_zero - 1;
    let digits = |n: usize| n.checked_ilog10().map_or(1, |power| power as usize + 1);
    let guess = base + digits(base);
    let final_len = base + digits(guess);
    debug_assert_eq!(base + digits(final_len), final_len);
    Ok(final_len)
}

/// One registered net with an authored name that matches the pattern.
#[derive(Debug, Serialize)]
struct Candidate {
    /// Address accepted by `nets.set_properties`.
    target: ClassTarget,
    /// The net's authored names that match, in name order.
    names: Vec<String>,
    /// The net's current complete class set for review.
    classes: Vec<Uuid>,
}

/// A matching meaningful net without a saved identity. An explicit membership edit can
/// promote this target; a preview never does.
#[derive(Debug, Serialize)]
struct Unregistered {
    target: ClassTarget,
    names: Vec<String>,
}

/// Deterministic tie-break key so distinct nets sharing the same authored name across sheets
/// always appear in stable order.
#[derive(Eq, PartialEq, Ord, PartialOrd)]
enum TargetSortKey<'a> {
    Persistent(Uuid, Scope, Uuid),
    Derived(&'a Anchor),
}

/// Project a class target into a deterministic sort key for tie-breaking shared names.
fn target_sort_key(target: &ClassTarget) -> TargetSortKey<'_> {
    match target {
        ClassTarget::Persistent { project, scope, net } => TargetSortKey::Persistent(*project, *scope, *net),
        ClassTarget::Derived { anchor } => TargetSortKey::Derived(anchor),
    }
}

impl Project {
    /// Match each current meaningful net's authored names (label, port and power names, every
    /// alias of a net that has several). Generated numbers and display names never match.
    fn net_name_candidates(&self, glob: &Glob) -> Result<(Vec<Candidate>, Vec<Unregistered>), CommandError> {
        let graph = Graph::build(self).map_err(CommandError::InvalidParams)?;
        let mut registered = BTreeMap::new();
        for record in self.net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})) {
            if let Some(index) = graph.network(&record.primary) {
                registered.entry(index).or_insert(record);
            }
        }
        let mut candidates = Vec::new();
        let mut unregistered = Vec::new();
        for (index, network) in graph.networks.iter().enumerate().filter(|(_, network)| network.meaningful()) {
            let names: Vec<String> = network.names.iter().filter(|name| glob.matches(name)).cloned().collect();
            if names.is_empty() {
                continue;
            }
            if let Some(record) = registered.get(&index) {
                let classes = record.class_bindings.iter().map(|binding| binding.class).collect::<BTreeSet<_>>().into_iter().collect();
                let target = ClassTarget::Persistent { project: self.id, scope: self.net_scope(), net: record.id };
                candidates.push(Candidate { target, names, classes });
            } else if let Some(anchor) = network.anchors.first() {
                unregistered.push(Unregistered { target: ClassTarget::Derived { anchor: anchor.clone() }, names });
            }
        }
        candidates.sort_by(|a, b| a.names.cmp(&b.names).then_with(|| target_sort_key(&a.target).cmp(&target_sort_key(&b.target))));
        unregistered.sort_by(|a, b| a.names.cmp(&b.names).then_with(|| target_sort_key(&a.target).cmp(&target_sort_key(&b.target))));
        Ok((candidates, unregistered))
    }
}

impl Session {
    /// Return one bounded page of matching nets with the unchanged revision. Matches are ordered
    /// deterministically across `candidates` then `unregistered`; each page holds at most `limit`
    /// matches and fits within `max_bytes` serialized reply bytes, while always returning at least
    /// one match when any remain so pagination makes progress. The query changes no snapshot,
    /// saved bytes, history or dirty state, and keeps no pattern.
    pub(crate) fn find_net_class_candidates(&self, params: &Value) -> Result<Value, CommandError> {
        if let Some(value) = params.get("expected_revision") {
            let expected =
                value.as_u64().ok_or_else(|| CommandError::InvalidParams("`expected_revision` must be a nonnegative integer revision.".into()))?;
            if expected != self.revision() {
                return Err(CommandError::StaleRevision { current: self.revision() });
            }
        }
        let request = Request::parse(params)?;
        let project = self.open_project()?;
        let (all_candidates, all_unregistered) = project.net_name_candidates(&Glob::new(request.pattern))?;
        let total_candidates = all_candidates.len();
        let total_unregistered = all_unregistered.len();
        let total = total_candidates + total_unregistered;
        let start = request.offset.min(total);
        let revision = self.revision();
        let probe = json!({
            "revision": revision,
            "pattern": request.pattern,
            "total": total,
            "total_candidates": total_candidates,
            "total_unregistered": total_unregistered,
            "offset": start,
            "returned": total,
            "bytes": request.max_bytes,
            "next": {"offset": total, "expected_revision": revision},
            "candidates": [],
            "unregistered": [],
        });
        let envelope_bytes = serde_json::to_vec(&probe).map_err(|error| CommandError::InvalidParams(error.to_string()))?.len();
        let records_budget = request.max_bytes.saturating_sub(envelope_bytes);

        let mut page_candidates = Vec::new();
        let mut page_unregistered = Vec::new();
        let mut returned = 0usize;
        let mut used_record_bytes = 0usize;
        let mut stopped_early = false;

        let cand_start = start.min(total_candidates);
        for candidate in &all_candidates[cand_start..] {
            if returned >= request.limit {
                stopped_early = true;
                break;
            }
            let item_bytes = serde_json::to_vec(candidate).map_err(|error| CommandError::InvalidParams(error.to_string()))?.len();
            let cost = item_bytes + usize::from(!page_candidates.is_empty());
            if returned > 0 && used_record_bytes + cost > records_budget {
                stopped_early = true;
                break;
            }
            used_record_bytes += cost;
            page_candidates.push(candidate);
            returned += 1;
        }

        if !stopped_early {
            let unreg_start = start.saturating_sub(total_candidates);
            for item in &all_unregistered[unreg_start..] {
                if returned >= request.limit {
                    break;
                }
                let item_bytes = serde_json::to_vec(item).map_err(|error| CommandError::InvalidParams(error.to_string()))?.len();
                let cost = item_bytes + usize::from(!page_unregistered.is_empty());
                if returned > 0 && used_record_bytes + cost > records_budget {
                    break;
                }
                used_record_bytes += cost;
                page_unregistered.push(item);
                returned += 1;
            }
        }

        let end = start + returned;
        let next = (end < total).then(|| json!({"offset": end, "expected_revision": revision}));
        let mut reply = json!({
            "revision": revision,
            "pattern": request.pattern,
            "total": total,
            "total_candidates": total_candidates,
            "total_unregistered": total_unregistered,
            "offset": start,
            "returned": returned,
            "bytes": 0,
            "next": next,
            "candidates": page_candidates,
            "unregistered": page_unregistered,
        });
        let exact_bytes = exact_serialized_bytes(&reply)?;
        reply["bytes"] = json!(exact_bytes);
        Ok(reply)
    }
}
