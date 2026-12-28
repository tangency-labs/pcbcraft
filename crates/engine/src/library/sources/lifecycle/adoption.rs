//! Project-owned exact pins and policy, adopted atomically through the shared command path.

use super::{Assertion, Disposition, Key, OnPlace, Policy, Reference};
use crate::{Command, CommandError, Param, ParamKind, Project, Session, persistence::DocumentsEncoder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// Apply a publisher assertion to the open project without updating the definition.
pub const ADOPT: &str = "project.adopt_lifecycle";
/// Inspect offline project lifecycle assessments and policy mappings.
pub const INSPECT: &str = "project.inspect_lifecycle";
/// Read an exact loaded publisher assertion and its content digest.
pub const LOOKUP: &str = "library.lifecycle_assertion";
const MAX_ASSESSMENTS: usize = 128;
const MAX_POLICIES: usize = 32;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const ADDRESS: [Param; 3] = [
    Param { name: "library", required: true, summary: "Publishing library ID", kind: ParamKind::LibrarySource },
    Param { name: "assertion", required: true, summary: "Lifecycle assertion ID", kind: ParamKind::LibrarySource },
    Param { name: "assertion_revision", required: true, summary: "Exact assertion revision", kind: ParamKind::DefinitionRevision },
];
pub(crate) const COMMANDS: [Command; 4] = [
    Command {
        id: ADOPT,
        title: "Adopt lifecycle assertion",
        summary: "Pin an exact publisher assertion and optionally set its scheme's project policy. No library, definition or placement changes.",
        params: &[
            ADDRESS[0],
            ADDRESS[1],
            ADDRESS[2],
            crate::EXPECTED_REVISION,
            Param {
                name: "digest",
                required: true,
                summary: "Exact assertion digest from library.lifecycle_assertion",
                kind: ParamKind::LibraryDigest,
            },
            Param { name: "policy", required: false, summary: "Project policy for the assertion's exact scheme", kind: ParamKind::LifecyclePolicy },
            Param { name: "dry_run", required: false, summary: "Return the proposed change without editing", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: INSPECT,
        title: "Inspect project lifecycle assessments",
        summary: "List exact adopted assertion revisions, policy mappings and dispositions. Works offline without changing the project.",
        params: &[],
    },
    Command {
        id: LOOKUP,
        title: "Inspect lifecycle assertion",
        summary: "Read one exact loaded publisher assertion and its digest. No latest-revision substitution or project change.",
        params: &ADDRESS,
    },
    Command {
        id: super::FINDINGS,
        title: "List lifecycle placement findings",
        summary: "List lifecycle findings for placed parts. Uses adopted project assessments offline and reports severity for each finding.",
        params: &[],
    },
];

/// Bounded project-owned assessments. History shares the immutable payload of each assertion and policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Assessments {
    assertions: BTreeMap<Arc<Key>, Arc<Assertion>>,
    policies: BTreeMap<Arc<Reference>, Arc<Policy>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    #[serde(deserialize_with = "super::arc_objects")]
    assertions: Vec<Arc<Assertion>>,
    #[serde(deserialize_with = "super::arc_objects")]
    policies: Vec<Arc<Policy>>,
}

impl Assessments {
    /// The optional assessment document is only written when a pin exists.
    pub fn is_empty(&self) -> bool {
        self.assertions.is_empty()
    }

    /// Read an exact adopted assertion, without consulting a loaded source or another revision.
    pub fn assertion(&self, key: &Key) -> Option<&Assertion> {
        self.assertions.get(key).map(Arc::as_ref)
    }

    /// Return the adopted disposition, or None for an absent pin, unknown scheme or unknown state.
    pub fn disposition(&self, key: &Key) -> Option<Disposition> {
        let assertion = self.assertion(key)?;
        self.policies.get(&assertion.scheme)?.disposition(&assertion.state)
    }

    /// Resolve severity from the pinned mapping, never from a publisher's state spelling.
    pub(super) fn finding(&self, key: &Key) -> Option<(&Assertion, super::Severity)> {
        let assertion = self.assertion(key)?;
        let state = self.policies.get(&assertion.scheme)?.states.iter().find(|state| state.id == assertion.state)?;
        let severity = match state.disposition {
            Disposition::Draft => super::Severity::Info,
            Disposition::Deprecated | Disposition::Obsolete if state.on_place == OnPlace::Warn => super::Severity::Warning,
            _ => return None,
        };
        Some((assertion, severity))
    }

    /// Avoid scanning placements when none of the adopted revisions can produce a finding.
    pub(super) fn has_findings(&self) -> bool {
        self.assertions.keys().any(|key| self.finding(key).is_some())
    }

    /// An absent assessment or an all-allow policy set needs no component lookup.
    pub(super) fn warns_on_placement(&self) -> bool {
        !self.is_empty() && self.policies.values().any(|policy| policy.states.iter().any(|state| state.on_place == OnPlace::Warn))
    }

    /// Return the adopted assertion and the policy's placement action for its state, or None
    /// for an absent pin, unknown scheme or unmapped state.
    pub fn on_place(&self, key: &Key) -> Option<(&Assertion, OnPlace)> {
        let assertion = self.assertion(key)?;
        Some((assertion, self.policies.get(&assertion.scheme)?.on_place(&assertion.state)?))
    }

    /// Return the persisted payload in stable target and scheme order; no source access is needed.
    fn stored(&self) -> Stored {
        Stored { assertions: self.assertions.values().cloned().collect(), policies: self.policies.values().cloned().collect() }
    }

    /// Serialize attached assertion content and mappings in deterministic key order.
    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        FULL_ENCODE_CALLS.with(|calls| calls.set(calls.get() + 1));
        let mut bytes = serde_json::to_vec_pretty(&self.stored()).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        if bytes.len() > MAX_BYTES {
            return Err("Project lifecycle data exceeds 4 MiB".into());
        }
        Ok(bytes)
    }

    /// Count `(assertions + policies, total policy states)` for per-step work accounting.
    pub(crate) fn work_counts(&self) -> (usize, usize) {
        (self.assertions.len() + self.policies.len(), self.policies.values().map(|policy| policy.states.len()).sum())
    }

    /// Share bounded policy records with the editor without constructing an inspection reply.
    pub fn policies(&self) -> impl Iterator<Item = &Arc<Policy>> {
        self.policies.values()
    }

    /// Count adopted assertions without enumerating them.
    pub fn assessment_count(&self) -> usize {
        self.assertions.len()
    }

    /// Refuse duplicate targets/addresses, orphaned or duplicate policies and unbounded data before adoption.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        Self::decode_inner(bytes, true)
    }

    /// Strictly decode canonical pretty-printed bytes already checked against the 4 MiB writer
    /// bound by `StorageCheck`, avoiding a redundant full re-encode during native reopen checks.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn decode_canonical(bytes: &[u8]) -> Result<Self, String> {
        Self::decode_inner(bytes, false)
    }

    /// Decode and validate `library/lifecycle.json`, refusing oversized inputs, empty or over-limit
    /// counts, invalid or duplicate assertions, orphaned or duplicate policies, and (unless the
    /// caller already verified canonical pretty-printed bytes against `MAX_BYTES`) over-limit
    /// canonical re-encoding.
    fn decode_inner(bytes: &[u8], check_canonical_size: bool) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("Project lifecycle data exceeds 4 MiB".into());
        }
        let super::Object(stored): super::Object<Stored> = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        if !(1..=MAX_ASSESSMENTS).contains(&stored.assertions.len()) || stored.policies.len() > MAX_POLICIES {
            return Err("Invalid project lifecycle assessment or policy count".into());
        }
        let mut result = Self::default();
        let mut addresses = std::collections::BTreeSet::new();
        for assertion in stored.assertions {
            assertion.validate()?;
            if !addresses.insert(assertion.address.clone()) || result.assertions.insert(Arc::new(assertion.target.clone()), assertion).is_some() {
                return Err("Duplicate lifecycle assertion address or target".into());
            }
        }
        for policy in stored.policies {
            policy.validate()?;
            if !result.assertions.values().any(|assertion| assertion.scheme == policy.scheme)
                || result.policies.insert(Arc::new(policy.scheme.clone()), policy).is_some()
            {
                return Err("An adopted lifecycle policy is duplicated or has no pinned assertion".into());
            }
        }
        if check_canonical_size {
            // Check the same bound the writer uses, even when the input was compact.
            result.encode()?;
        }
        Ok(result)
    }

    /// Build a candidate pin and optional mapping. Keep unknown states unknown and fail without touching history.
    fn adopting(&self, assertion: Arc<Assertion>, policy: Option<Policy>) -> Result<Self, String> {
        if self.assertion(&assertion.target).is_none() && self.assertions.len() == MAX_ASSESSMENTS {
            return Err(format!("A project supports up to {MAX_ASSESSMENTS} lifecycle assessments"));
        }
        if self.assertions.values().any(|old| old.address == assertion.address && **old != *assertion) {
            return Err("The same immutable lifecycle assertion address already has different pinned content".into());
        }
        let mut candidate = self.clone();
        let standard = Policy::standard();
        let policy = match policy {
            Some(policy) if policy.scheme != assertion.scheme => return Err("Policy must name the assertion's exact scheme revision".into()),
            Some(policy) => Some(policy),
            None if standard.scheme == assertion.scheme && !self.policies.contains_key(&assertion.scheme) => Some(standard),
            None => None,
        };
        if let Some(policy) = policy {
            policy.validate()?;
            candidate.policies.insert(Arc::new(policy.scheme.clone()), Arc::new(policy));
        }
        if let Some(previous) = candidate.assertions.insert(Arc::new(assertion.target.clone()), assertion)
            && !candidate.assertions.values().any(|pin| pin.scheme == previous.scheme)
        {
            candidate.policies.remove(&previous.scheme);
        }
        if candidate.policies.len() > MAX_POLICIES {
            return Err(format!("A project supports up to {MAX_POLICIES} lifecycle policies"));
        }
        // Character limits do not bound the encoded size; the writer's 4 MiB check
        // (`encode`) refuses an adoption that would exceed it.
        Ok(candidate)
    }
}

/// Parse the catalog-validated inputs without substituting a revision or source registration.
fn address(params: &Value) -> Result<Reference, CommandError> {
    let fail = CommandError::InvalidParams;
    Ok(Reference {
        library: params["library"].as_str().ok_or_else(|| fail("Missing publishing library".into()))?.into(),
        id: params["assertion"].as_str().ok_or_else(|| fail("Missing lifecycle assertion ID".into()))?.into(),
        revision: params["assertion_revision"]
            .as_u64()
            .and_then(|r| u32::try_from(r).ok())
            .ok_or_else(|| fail("Invalid assertion revision".into()))?,
    })
}

#[cfg(test)]
std::thread_local! {
    pub(super) static FULL_ENCODE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Incremental canonical pretty encoder and strict reader for each exact record of `Stored`.
/// Its fixed envelope is the `Stored` object (two arrays); global uniqueness, policy ownership
/// and count invariants are enforced by `adopting` before any record is written.
pub(super) struct StorageCheck {
    bytes: Vec<u8>,
    assertions: std::vec::IntoIter<Arc<Assertion>>,
    policies: std::vec::IntoIter<Arc<Policy>>,
    phase: u8,
    first: bool,
}

impl StorageCheck {
    /// Capture immutable record handles without serializing any record.
    pub(super) fn new(assessments: &Assessments) -> Self {
        let Stored { assertions, policies } = assessments.stored();
        Self { bytes: b"{\n  \"assertions\": [".to_vec(), assertions: assertions.into_iter(), policies: policies.into_iter(), phase: 0, first: true }
    }

    /// Append a structural delimiter while enforcing the 4 MiB native lifecycle byte limit.
    fn append(&mut self, suffix: &[u8]) -> Result<(), String> {
        if self.bytes.len().saturating_add(suffix.len()) > MAX_BYTES {
            return Err("Project lifecycle data exceeds 4 MiB".into());
        }
        self.bytes.extend_from_slice(suffix);
        Ok(())
    }

    /// Check one exact record and append its canonical pretty bytes nested at array depth 2.
    fn record<T: Serialize + for<'a> Deserialize<'a> + PartialEq>(&mut self, row: &T, count: usize, work: &mut (usize, usize)) -> Result<(), String> {
        let encoded = serde_json::to_vec_pretty(row).map_err(|error| error.to_string())?;
        // A later round-trip or size rejection does not undo serialization work.
        *work = (1, count);
        let super::Object(decoded): super::Object<T> = serde_json::from_slice(&encoded).map_err(|error| error.to_string())?;
        if &decoded != row {
            return Err("A lifecycle record did not round trip".into());
        }
        let newlines = encoded.iter().filter(|&&byte| byte == b'\n').count();
        let added = usize::from(!self.first) + 5 + encoded.len() + 4 * newlines;
        if self.bytes.len().saturating_add(added) > MAX_BYTES {
            return Err("Project lifecycle data exceeds 4 MiB".into());
        }
        self.bytes.reserve(added);
        if !self.first {
            self.bytes.push(b',');
        }
        self.bytes.extend_from_slice(b"\n    ");
        for (index, line) in encoded.split(|&byte| byte == b'\n').enumerate() {
            if index > 0 {
                self.bytes.extend_from_slice(b"\n    ");
            }
            self.bytes.extend_from_slice(line);
        }
        self.first = false;
        Ok(())
    }

    /// Encode at most one record, reporting work even on error. Return bytes after both arrays.
    pub(super) fn step(&mut self, work: &mut (usize, usize)) -> Result<Option<Vec<u8>>, String> {
        match self.phase {
            0 => {
                if let Some(row) = self.assertions.next() {
                    self.record(row.as_ref(), 0, work)?;
                } else {
                    let suffix: &[u8] = if self.first { b"],\n  \"policies\": [" } else { b"\n  ],\n  \"policies\": [" };
                    self.append(suffix)?;
                    self.phase = 1;
                    self.first = true;
                }
            }
            1 => {
                if let Some(row) = self.policies.next() {
                    self.record(row.as_ref(), row.states.len(), work)?;
                } else {
                    let suffix: &[u8] = if self.first { b"]\n}\n" } else { b"\n  ]\n}\n" };
                    self.append(suffix)?;
                    self.phase = 2;
                    return Ok(Some(std::mem::take(&mut self.bytes)));
                }
            }
            _ => {}
        }
        Ok(None)
    }
}

/// A detached metadata-only adoption run in two phases: first `StorageCheck` validates and
/// encodes at most one lifecycle record (assertion or policy) per step into canonical bytes,
/// then `DocumentsEncoder` advances up to 256 project-encoder units per step reusing those
/// pre-encoded lifecycle bytes to check aggregate project limits (and, on native completion,
/// decodes the encoded folder). Dropping the job or its result never edits the project.
pub struct AdoptionJob {
    result: Option<PreparedAdoption>,
    storage: Option<StorageCheck>,
    next: Option<Arc<Project>>,
    documents: Option<DocumentsEncoder>,
    lifecycle_work: (usize, usize),
}

/// A validated adoption, usable only once and bound to its originating session and snapshot.
#[derive(Debug)]
pub struct PreparedAdoption {
    identity: Arc<()>,
    source: Arc<Project>,
    revision: u64,
    assertion: Arc<Assertion>,
    params: Value,
    report: Value,
    candidate: Option<Arc<Project>>,
}

impl std::fmt::Debug for AdoptionJob {
    /// Do not format the captured project or candidate as part of editor diagnostics.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdoptionJob").field("validating", &(self.storage.is_some() || self.documents.is_some())).finish_non_exhaustive()
    }
}

impl AdoptionJob {
    /// Lifecycle `(records, policy_states)` serialized during the most recent `step` call:
    /// at most `(1, 64)` during `StorageCheck` and `(0, 0)` during `DocumentsEncoder` and
    /// native completion (which validates the encoded folder without re-encoding lifecycle bytes).
    pub fn last_step_lifecycle_work(&self) -> (usize, usize) {
        self.lifecycle_work
    }

    #[cfg(test)]
    pub(super) fn in_documents_phase(&self) -> bool {
        self.storage.is_none() && self.documents.is_some()
    }

    /// A codec error permanently retires the candidate, even if a caller retries `step`.
    pub fn step(&mut self) -> Result<Option<PreparedAdoption>, CommandError> {
        self.lifecycle_work = (0, 0);
        match self.check_batch() {
            Ok(true) => Ok(self.result.take()),
            Ok(false) => Ok(None),
            Err(error) => {
                self.storage = None;
                self.next = None;
                self.documents = None;
                self.result = None;
                Err(CommandError::InvalidParams(error))
            }
        }
    }

    /// Validate and canonically encode one lifecycle record per step, then advance the shared
    /// native writer in batches of up to 256 encoder units reusing those pre-encoded lifecycle
    /// bytes so aggregate project byte and document counts are checked without re-serializing the
    /// lifecycle document. On native this runs on the adoption worker, including the final
    /// independent reopen check (which parses and validates the already-canonical lifecycle bytes
    /// without calling `Assessments::encode`). The browser advances the same phases incrementally
    /// without synchronously decoding unchanged documents.
    fn check_batch(&mut self) -> Result<bool, String> {
        if let Some(storage) = &mut self.storage {
            if let Some(lifecycle_bytes) = storage.step(&mut self.lifecycle_work)? {
                self.storage = None;
                if let Some(next) = self.next.take() {
                    self.documents = Some(DocumentsEncoder::with_preencoded_lifecycle(next, lifecycle_bytes));
                }
            }
            return Ok(false);
        }
        if let Some(encoder) = &mut self.documents {
            let (before_records, before_states) = encoder.lifecycle_encode_work();
            let encoded = encoder.step(256)?;
            let (after_records, after_states) = encoder.lifecycle_encode_work();
            self.lifecycle_work = (after_records - before_records, after_states - before_states);
            let Some(_encoded) = encoded else { return Ok(false) };
            #[cfg(not(target_arch = "wasm32"))]
            {
                let reopened = crate::persistence::decode_documents_with_canonical_lifecycle(&_encoded)?;
                if reopened.lifecycle() != encoder.project().lifecycle() {
                    return Err("Reopened project lifecycle data did not match the adopted candidate".into());
                }
            }
            self.documents = None;
        }
        Ok(true)
    }
}

impl Session {
    /// Check authority and pin the exact inspected assertion before scheduling any storage work.
    pub fn prepare_lifecycle_adoption(&self, params: Value) -> Result<AdoptionJob, CommandError> {
        self.authorize_command(ADOPT)?;
        crate::check_params(&COMMANDS[0], &params)?;
        self.check_revision(&params)?;
        let fail = CommandError::InvalidParams;
        let assertion = self.libraries().lifecycle_assertion(&address(&params)?).map_err(fail)?.clone();
        if params["digest"].as_str() != Some(assertion.digest().map_err(fail)?.as_str()) {
            return Err(fail("Lifecycle assertion content changed; inspect the exact revision and retry".into()));
        }
        self.libraries().item(&assertion.target).map_err(fail)?;
        let policy = params.get("policy").map(|value| Policy::from_value(value.clone())).transpose().map_err(fail)?;
        let old = self.project.clone().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let candidate = old.lifecycle.adopting(assertion.clone(), policy).map_err(fail)?;
        let changed = candidate != *old.lifecycle;
        let policy_changed = candidate.policies != old.lifecycle.policies;
        let dry_run = params["dry_run"] == true;
        let report = json!({"target":assertion.target,"before":old.lifecycle.assertion(&assertion.target).map(|old| &old.address),
            "after":assertion.address,"disposition_before":old.lifecycle.disposition(&assertion.target),
            "disposition_after":candidate.disposition(&assertion.target),"changed":changed,"policy_changed":policy_changed,"dry_run":dry_run});
        // The lifecycle document is independent of electrical preparation, but native storage
        // also has aggregate limits. Check the complete encoding before either Apply or Preview.
        let storage = changed.then(|| StorageCheck::new(&candidate));
        let next = changed.then(|| Arc::new(Project { lifecycle: Arc::new(candidate), ..Project::clone(&old) }));
        let candidate = if dry_run { None } else { next.clone() };
        Ok(AdoptionJob {
            result: Some(PreparedAdoption {
                identity: self.clearance_identity.clone(),
                source: old,
                revision: self.revision(),
                assertion,
                params,
                report,
                candidate,
            }),
            storage,
            next,
            documents: None,
            lifecycle_work: (0, 0),
        })
    }

    /// Publish one validated candidate only if the exact snapshot and inspected source still match.
    /// A preview, no-op, stale snapshot or changed source cannot add a history step.
    pub fn commit_lifecycle_adoption(&mut self, mut prepared: PreparedAdoption) -> Result<Value, CommandError> {
        self.authorize_command(ADOPT)?;
        if prepared.revision != self.revision()
            || !Arc::ptr_eq(&prepared.identity, &self.clearance_identity)
            || self.project.as_ref().is_none_or(|project| !Arc::ptr_eq(&prepared.source, project))
        {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        let fail = CommandError::InvalidParams;
        let current = self.libraries().lifecycle_assertion(&prepared.assertion.address).map_err(fail)?;
        // The captured content was digest-checked at admission. Equal immutable contents
        // guarantee the same digest even if an unrelated library registration changed.
        if !Arc::ptr_eq(current, &prepared.assertion) && current != &prepared.assertion {
            return Err(fail("Lifecycle assertion content changed; inspect the exact revision and retry".into()));
        }
        self.libraries().item(&current.target).map_err(fail)?;
        if let Some(candidate) = prepared.candidate {
            // No object IDs or non-lifecycle fields changed; the source already owns its watermark.
            self.publish_change(candidate, prepared.revision);
            self.report_committed(ADOPT, &prepared.params);
        }
        prepared.report["revision"] = json!(self.revision());
        Ok(prepared.report)
    }

    /// Drive the same checked transaction synchronously for command clients without an editor.
    pub(crate) fn adopt_lifecycle(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_lifecycle_adoption(params.clone())?;
        loop {
            if let Some(prepared) = job.step()? {
                return self.commit_lifecycle_adoption(prepared);
            }
        }
    }

    /// Report adopted publisher content and the project mapping without requiring live sources.
    pub(crate) fn inspect_lifecycle(&self, params: &Value) -> Result<Value, CommandError> {
        crate::check_params(&COMMANDS[1], params)?;
        let project = self.open_project()?;
        let assessments = project
            .lifecycle
            .assertions
            .values()
            .map(|assertion| json!({"assertion":assertion,"disposition":project.lifecycle.disposition(&assertion.target)}))
            .collect::<Vec<_>>();
        Ok(json!({"project":project.id(),"revision":self.revision(),"assessments":assessments,"policies":project.lifecycle.stored().policies}))
    }

    /// Query the exact assertion, returning its full immutable content and selection digest.
    pub(crate) fn lookup_lifecycle(&self, params: &Value) -> Result<Value, CommandError> {
        let assertion = self.libraries().lifecycle_assertion(&address(params)?).map_err(CommandError::InvalidParams)?;
        Ok(json!({"assertion":assertion,"digest":assertion.digest().map_err(CommandError::InvalidParams)?}))
    }
}
