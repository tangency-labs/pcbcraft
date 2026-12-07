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
    name_offset: usize,
    limit: usize,
    max_bytes: usize,
}

impl<'a> Request<'a> {
    /// Validate the pattern and paging parameters. A continuation (`offset > 0` or
    /// `name_offset > 0`) must name the revision of the page that produced it so pages never
    /// silently mix two snapshots.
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
        let name_offset = match params.get("name_offset") {
            None => 0,
            Some(value) => value
                .as_u64()
                .filter(|n| *n <= u64::from(u32::MAX))
                .ok_or_else(|| CommandError::InvalidParams("`name_offset` must be a name offset from 0 to 4294967295.".into()))?,
        };
        if (offset > 0 || name_offset > 0) && params.get("expected_revision").is_none() {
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
        Ok(Self {
            pattern,
            offset: usize::try_from(offset).unwrap_or(usize::MAX),
            name_offset: usize::try_from(name_offset).unwrap_or(usize::MAX),
            limit: limit as usize,
            max_bytes: max_bytes as usize,
        })
    }
}

/// Compact JSON byte length of one serialized value.
fn serialized_bytes<T: Serialize + ?Sized>(value: &T) -> Result<usize, CommandError> {
    serde_json::to_vec(value).map(|bytes| bytes.len()).map_err(|error| CommandError::InvalidParams(error.to_string()))
}

/// Compute the exact compact JSON byte length of `reply_with_zero` once its `"bytes":0` field is
/// replaced by that final byte length.
fn exact_serialized_bytes(reply_with_zero: &Value) -> Result<usize, CommandError> {
    let len_with_zero = serialized_bytes(reply_with_zero)?;
    // `"bytes":0` occupies one digit; replacing `0` with `n` changes the length by `digits(n) - 1`.
    let base = len_with_zero - 1;
    let digits = |n: usize| n.checked_ilog10().map_or(1, |power| power as usize + 1);
    let guess = base + digits(base);
    let final_len = base + digits(guess);
    debug_assert_eq!(base + digits(final_len), final_len);
    Ok(final_len)
}

/// One registered net with an authored name that matches the pattern.
#[derive(Debug)]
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
#[derive(Debug)]
struct Unregistered {
    target: ClassTarget,
    names: Vec<String>,
}

/// Serialized page entry for a registered matching net. `name_offset` and `total_names` are
/// omitted when the entry holds every matching name of the net, and included when a many-alias
/// net's matching names span multiple bounded pages.
#[derive(Debug, Serialize)]
struct CandidateEntry<'a> {
    target: &'a ClassTarget,
    names: &'a [String],
    classes: &'a [Uuid],
    #[serde(skip_serializing_if = "Option::is_none")]
    name_offset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_names: Option<usize>,
}

/// Serialized page entry for an unregistered matching net.
#[derive(Debug, Serialize)]
struct UnregisteredEntry<'a> {
    target: &'a ClassTarget,
    names: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    name_offset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_names: Option<usize>,
}

/// Outcome of fitting one net's matching names into the remaining page byte budget.
enum Fit {
    /// Complete net fit (`name_offset == 0` and every matching name included).
    Complete { bytes: usize },
    /// Partial slice of matching names fit (`names[name_offset .. name_offset + count]`).
    Partial { count: usize, bytes: usize },
    /// Net did not fit after earlier entries on this page; defer to the next page.
    Deferred,
}

/// Budget and cursor state for fitting one net's matching names onto the current page.
struct FitBudget {
    name_offset: usize,
    returned: usize,
    comma: usize,
    remaining: usize,
}

/// Fit as many matching names of one net as stay within `budget.remaining` (including any
/// leading array comma). When `budget.returned > 0` and the full net does not fit, defer it so
/// nets that fit whole on a fresh page are not split. When `budget.returned == 0` (or continuing
/// from `budget.name_offset > 0`), emit the longest prefix of `names[budget.name_offset..]` that
/// fits strictly within `budget.remaining`.
fn fit_net_names(
    names: &[String],
    budget: FitBudget,
    complete_shell_bytes: impl FnOnce() -> Result<usize, CommandError>,
    partial_shell_bytes: impl FnOnce() -> Result<usize, CommandError>,
) -> Result<Fit, CommandError> {
    if budget.name_offset == 0 {
        let mut total_bytes = complete_shell_bytes()? + budget.comma;
        if total_bytes <= budget.remaining {
            let mut fits_whole = true;
            for (index, name) in names.iter().enumerate() {
                let cost = serialized_bytes(name)? + usize::from(index > 0);
                if total_bytes + cost > budget.remaining {
                    fits_whole = false;
                    break;
                }
                total_bytes += cost;
            }
            if fits_whole {
                return Ok(Fit::Complete { bytes: total_bytes });
            }
        }
        if budget.returned > 0 {
            return Ok(Fit::Deferred);
        }
    }
    let mut used = partial_shell_bytes()? + budget.comma;
    let mut count = 0usize;
    for name in &names[budget.name_offset..] {
        let cost = serialized_bytes(name)? + usize::from(count > 0);
        if used + cost > budget.remaining {
            break;
        }
        used += cost;
        count += 1;
    }
    if count == 0 {
        return Err(CommandError::CapExceeded("a single matching net entry exceeds the requested `max_bytes` budget".into()));
    }
    Ok(Fit::Partial { count, bytes: used })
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
    /// entries and strictly fits within `max_bytes` compact JSON reply bytes. When a single net's
    /// matching `names` array would exceed the page budget, its names are split across pages with
    /// `name_offset`, `total_names`, and a revision-pinned `next.name_offset` continuation so
    /// every valid page stays within `max_bytes` while retrieving every matching name. The query
    /// changes no snapshot, saved bytes, history or dirty state, and keeps no pattern.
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
        if request.name_offset > 0 {
            let first_names_len = if request.offset < total_candidates {
                Some(all_candidates[request.offset].names.len())
            } else if request.offset < total {
                Some(all_unregistered[request.offset - total_candidates].names.len())
            } else {
                None
            };
            if first_names_len.is_none_or(|len| request.name_offset >= len) {
                return Err(CommandError::InvalidParams("`name_offset` is outside the matching names of the net at `offset`.".into()));
            }
        }
        let start = request.offset.min(total);
        let revision = self.revision();
        let max_name_count = all_candidates
            .iter()
            .map(|item| item.names.len())
            .chain(all_unregistered.iter().map(|item| item.names.len()))
            .max()
            .unwrap_or(0);
        let probe = json!({
            "revision": revision,
            "pattern": request.pattern,
            "total": total,
            "total_candidates": total_candidates,
            "total_unregistered": total_unregistered,
            "offset": start,
            "returned": total,
            "bytes": request.max_bytes,
            "next": {"offset": total, "name_offset": max_name_count, "expected_revision": revision},
            "candidates": [],
            "unregistered": [],
        });
        let envelope_bytes = serialized_bytes(&probe)?;
        let records_budget = request.max_bytes.saturating_sub(envelope_bytes);

        let mut page_candidates = Vec::new();
        let mut page_unregistered = Vec::new();
        let mut returned = 0usize;
        let mut used_record_bytes = 0usize;
        let mut next_offset = start;
        let mut next_name_offset = 0usize;
        let mut cur_name_offset = request.name_offset;
        let mut stopped_early = false;

        let cand_start = start.min(total_candidates);
        for (rel_index, candidate) in all_candidates[cand_start..].iter().enumerate() {
            let net_index = cand_start + rel_index;
            if returned >= request.limit {
                next_offset = net_index;
                next_name_offset = 0;
                stopped_early = true;
                break;
            }
            let comma = usize::from(!page_candidates.is_empty());
            let remaining = records_budget.saturating_sub(used_record_bytes);
            let fit = fit_net_names(
                &candidate.names,
                FitBudget { name_offset: cur_name_offset, returned, comma, remaining },
                || {
                    serialized_bytes(&CandidateEntry {
                        target: &candidate.target,
                        names: &[],
                        classes: &candidate.classes,
                        name_offset: None,
                        total_names: None,
                    })
                },
                || {
                    serialized_bytes(&CandidateEntry {
                        target: &candidate.target,
                        names: &[],
                        classes: &candidate.classes,
                        name_offset: Some(cur_name_offset),
                        total_names: Some(candidate.names.len()),
                    })
                },
            )?;
            match fit {
                Fit::Complete { bytes } => {
                    used_record_bytes += bytes;
                    page_candidates.push(CandidateEntry {
                        target: &candidate.target,
                        names: &candidate.names,
                        classes: &candidate.classes,
                        name_offset: None,
                        total_names: None,
                    });
                    returned += 1;
                    next_offset = net_index + 1;
                    next_name_offset = 0;
                    cur_name_offset = 0;
                }
                Fit::Partial { count, bytes } => {
                    used_record_bytes += bytes;
                    page_candidates.push(CandidateEntry {
                        target: &candidate.target,
                        names: &candidate.names[cur_name_offset..cur_name_offset + count],
                        classes: &candidate.classes,
                        name_offset: Some(cur_name_offset),
                        total_names: Some(candidate.names.len()),
                    });
                    returned += 1;
                    if cur_name_offset + count < candidate.names.len() {
                        next_offset = net_index;
                        next_name_offset = cur_name_offset + count;
                        stopped_early = true;
                        break;
                    }
                    next_offset = net_index + 1;
                    next_name_offset = 0;
                    cur_name_offset = 0;
                }
                Fit::Deferred => {
                    next_offset = net_index;
                    next_name_offset = 0;
                    stopped_early = true;
                    break;
                }
            }
        }

        if !stopped_early {
            let unreg_start = start.saturating_sub(total_candidates);
            for (rel_index, item) in all_unregistered[unreg_start..].iter().enumerate() {
                let net_index = total_candidates + unreg_start + rel_index;
                if returned >= request.limit {
                    next_offset = net_index;
                    next_name_offset = 0;
                    break;
                }
                let comma = usize::from(!page_unregistered.is_empty());
                let remaining = records_budget.saturating_sub(used_record_bytes);
                let fit = fit_net_names(
                    &item.names,
                    FitBudget { name_offset: cur_name_offset, returned, comma, remaining },
                    || serialized_bytes(&UnregisteredEntry { target: &item.target, names: &[], name_offset: None, total_names: None }),
                    || {
                        serialized_bytes(&UnregisteredEntry {
                            target: &item.target,
                            names: &[],
                            name_offset: Some(cur_name_offset),
                            total_names: Some(item.names.len()),
                        })
                    },
                )?;
                match fit {
                    Fit::Complete { bytes } => {
                        used_record_bytes += bytes;
                        page_unregistered.push(UnregisteredEntry {
                            target: &item.target,
                            names: &item.names,
                            name_offset: None,
                            total_names: None,
                        });
                        returned += 1;
                        next_offset = net_index + 1;
                        next_name_offset = 0;
                        cur_name_offset = 0;
                    }
                    Fit::Partial { count, bytes } => {
                        used_record_bytes += bytes;
                        page_unregistered.push(UnregisteredEntry {
                            target: &item.target,
                            names: &item.names[cur_name_offset..cur_name_offset + count],
                            name_offset: Some(cur_name_offset),
                            total_names: Some(item.names.len()),
                        });
                        returned += 1;
                        if cur_name_offset + count < item.names.len() {
                            next_offset = net_index;
                            next_name_offset = cur_name_offset + count;
                            break;
                        }
                        next_offset = net_index + 1;
                        next_name_offset = 0;
                        cur_name_offset = 0;
                    }
                    Fit::Deferred => {
                        next_offset = net_index;
                        next_name_offset = 0;
                        break;
                    }
                }
            }
        }

        let next = (next_offset < total).then(|| {
            if next_name_offset > 0 {
                json!({"offset": next_offset, "name_offset": next_name_offset, "expected_revision": revision})
            } else {
                json!({"offset": next_offset, "expected_revision": revision})
            }
        });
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
        debug_assert!(exact_bytes <= request.max_bytes, "reply length {exact_bytes} exceeded max_bytes {}", request.max_bytes);
        reply["bytes"] = json!(exact_bytes);
        Ok(reply)
    }
}
