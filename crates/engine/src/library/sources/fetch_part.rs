//! A host fetch stages immutable Git sources off-thread. Only the catalog can be committed.
use super::*;

// Reviews survive disconnects to guard against a changed provider on reconnect. Bound
// the total across all roots, counting shared dependencies once per retained closure.
const MAX_REVIEW_RECORDS: usize = 8192;
const BASIC_COMPONENTS_SOURCE: &str = "bundled-basic-components";
pub(super) type ReviewedPart = BTreeMap<Key, ReviewedRecord>;

/// Exact reviewed dependency identity captured when accepting a Git part fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReviewedRecord {
    pub(super) source_id: String,
    pub(super) git: GitOrigin,
    pub(super) file: String,
    pub(super) digest: sha2::digest::Output<Sha256>,
}

/// Fingerprint the complete reviewed closure so placement tokens bind every dependency and commit.
pub(super) fn closure_digest(reviewed: &ReviewedPart) -> String {
    let entries: Vec<_> =
        reviewed.iter().map(|(key, record)| json!([key, &record.source_id, &record.git, &record.file, format!("{:x}", record.digest)])).collect();
    format!("{:x}", Sha256::digest(Value::Array(entries).to_string().as_bytes()))
}

impl NativeSource {
    /// History that cannot be regenerated from the current Git tree alone.
    pub fn retained_git_history(&self) -> Option<GitHistory> {
        let items: BTreeSet<_> = self.items.iter().map(|item| &item.key).collect();
        let assertions: BTreeSet<_> = self.assertions.iter().map(|(_, assertion)| &assertion.address).collect();
        let mut retained = self.git_history.clone();
        retained.items.retain(|(key, _)| !items.contains(key));
        retained.assertions.retain(|(address, _)| !assertions.contains(address));
        (!retained.items.is_empty() || !retained.assertions.is_empty()).then_some(retained)
    }
}

/// Catalog ownership captured before the first host read.
#[derive(Debug)]
pub struct PartFetch(Arc<Catalog>);

/// Validated candidate, never visible to placement until accepted by the same session.
#[derive(Debug)]
pub struct PartPreview {
    base: Arc<Catalog>,
    candidate: Arc<Catalog>,
    selected: BTreeSet<String>,
    ambiguous: BTreeSet<Key>,
    parts: Vec<Key>,
}

impl Session {
    /// No project snapshot or filesystem access is needed for a fetch.
    pub fn begin_part_fetch(&self) -> PartFetch {
        PartFetch(self.libraries.clone())
    }

    /// Publish one complete catalog, leaving the open project and its pins untouched.
    pub fn accept_part_fetch(&mut self, mut preview: PartPreview, part: &Key) -> Result<(), String> {
        if !Arc::ptr_eq(&self.libraries, &preview.base) {
            return Err("Library sources changed; fetch the part again".into());
        }
        let (closure, _) = preview.closure(part)?;
        let limit = MAX_REVIEW_RECORDS;
        #[cfg(test)]
        let limit = self.libraries.review_record_limit.unwrap_or(limit);
        let retained: usize = self.libraries.fetched_parts.iter().filter(|(key, _)| *key != part).map(|(_, records)| records.len()).sum();
        if retained + closure.len() > limit {
            return Err(format!("This session can review at most {limit} dependency records. Restart to begin a new review session."));
        }
        let catalog = Arc::make_mut(&mut preview.candidate);
        catalog.fetched_parts.insert(part.clone(), Arc::new(closure));
        catalog.resolved_parts.insert(part.clone(), OnceLock::new());
        catalog.inspection = OnceLock::new();
        catalog.cache_identity = Arc::new(());
        catalog.generation = catalog.generation.wrapping_add(1);
        self.libraries = preview.candidate;
        Ok(())
    }
}

impl Catalog {
    /// Placement candidates include the usual latest definitions plus explicitly reviewed
    /// older revisions. Omit stale reviews even from package filters. As with ordinary search,
    /// callers must resolve a candidate before placing it.
    pub fn placement_parts(&self, query: &str) -> Vec<Arc<PartDefinition>> {
        let mut items: Vec<_> = self.search(query, Some(Kind::Part)).into_iter().map(|(_, item)| item).collect();
        if !self.fetched_parts.is_empty() {
            let shown: BTreeSet<_> = items.iter().copied().map(|item| &item.key).collect();
            let query = query.trim().to_lowercase();
            for key in self.fetched_parts.keys() {
                if !shown.contains(key)
                    && self.index.contains_key(key)
                    && let Ok(item) = self.item(key)
                    && item.matches(&query)
                {
                    items.push(item);
                }
            }
        }
        items
            .into_iter()
            .filter_map(|item| {
                let part = item.part()?;
                (!self.fetched_parts.contains_key(&item.key) || self.resolve_part(&part.reference()).is_ok()).then_some(part)
            })
            .collect()
    }
}

impl PartFetch {
    /// Stage all chosen providers together so mutually dependent snapshots can validate.
    pub fn preview(self, providers: BTreeMap<String, Arc<NativeSource>>) -> Result<PartPreview, String> {
        let mut candidate = self.0.clone();
        let mut parts = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut ambiguous = BTreeSet::new();
        for (id, source) in &providers {
            let origin = source.git.as_ref().ok_or("Choose a Git connection")?;
            if candidate.has_available_source(id) {
                if candidate.sources[id].git.as_ref() != Some(origin) {
                    return Err(format!("A different live source occupies {id}; reconnect and retry"));
                }
            } else {
                Arc::make_mut(&mut candidate).install_inner(id, source.clone()).map_err(|e| e.to_string())?;
            }
            for item in &source.items {
                if !seen.insert(&item.key) {
                    ambiguous.insert(item.key.clone());
                }
                if item.key.kind == Kind::Part {
                    parts.insert(item.key.clone());
                }
            }
        }
        self.0.check_git_consumers("", &candidate).map_err(|e| e.to_string())?;
        for id in providers.keys() {
            candidate.validate_git(&candidate.sources[id]).map_err(|e| format!("{id}: {e}"))?;
        }
        if parts.is_empty() {
            return Err("Choose a connection containing a native part".into());
        }
        Ok(PartPreview { base: self.0, candidate, selected: providers.into_keys().collect(), ambiguous, parts: parts.into_iter().collect() })
    }
}

impl PartPreview {
    /// Exact generic parts in the selected connections, including older revisions.
    pub fn parts(&self) -> &[Key] {
        &self.parts
    }

    /// Match exact native addresses, never descriptive links. The winning source must
    /// also be the one placement will use for provenance, even for identical copies.
    pub fn records(&self, part: &Key) -> Result<Vec<String>, String> {
        Ok(self.closure(part)?.1)
    }

    /// Name the built-in library switch that controls a bundled catalog source.
    /// The hidden `bundled-starter` compatibility source is toggled with Basic components.
    fn builtin_provider_name(&self, id: &str) -> Option<&str> {
        if !self.candidate.builtin.contains(id) {
            return None;
        }
        let source_id = if id == crate::library::compatibility::SOURCE { BASIC_COMPONENTS_SOURCE } else { id };
        Some(self.candidate.sources.get(source_id).map(|source| source.name.as_str()).filter(|name| !name.is_empty()).unwrap_or(source_id))
    }

    /// Review and acceptance require a placeable symbol and one selected provider with
    /// valid Git provenance per record. Reject missing, ambiguous, unselected, or
    /// built-in-shadowed dependencies (directing users to disable the conflicting
    /// built-in provider) even for unselected packages, and return the reviewed
    /// records and display rows.
    fn closure(&self, part: &Key) -> Result<(ReviewedPart, Vec<String>), String> {
        if self.parts.binary_search(part).is_err() {
            return Err(format!("Not a fetched part: {}", part.describe()));
        }
        let definition = self.candidate.item(part)?.part().ok_or("Expected a part")?;
        let resolved = self.candidate.validate_part(definition.clone())?;
        // This action offers schematic placement, not the general Parts Library browser.
        resolved.schematic_symbol()?;
        let mut keys = BTreeSet::from([part.clone()]);
        let mut add = |kind, r: &Reference| {
            keys.insert(Key { library: r.library.clone(), kind, id: r.id.clone(), revision: r.revision });
        };
        // Migration can rewrite legacy symbol and footprint addresses. Review both
        // the authored records and the providers placement will actually use.
        let normalized = (!Arc::ptr_eq(&definition, &resolved.definition)).then_some(&resolved.definition);
        for part in std::iter::once(&definition).chain(normalized) {
            if let Some(symbol) = &part.symbol {
                add(Kind::Symbol, symbol);
            }
            for package in part.packages.values() {
                add(Kind::Footprint, &package.footprint);
                if let Some(model) = package.model.as_ref().and_then(|m| m.definition()) {
                    add(Kind::Model, model);
                }
            }
        }
        if let Some(binding) = resolved.symbol.as_ref().and_then(|symbol| symbol.category.as_ref()) {
            let category = self.candidate.category(&binding.definition)?;
            binding.validate_category(&category)?;
            add(Kind::Category, &binding.definition);
        }
        if let Some(category) = &definition.category {
            add(Kind::Category, &category.definition);
        }
        let mut reviewed = BTreeMap::new();
        let mut rows = Vec::new();
        for key in keys {
            let item = self.candidate.item(&key)?;
            let (id, _) = &self.candidate.index[&key];
            let name = key.describe();
            if self.ambiguous.contains(&key) {
                return Err(format!("Ambiguous connections for {name}; choose just one provider"));
            }
            if !self.selected.contains(id) {
                if let Some(builtin) = self.builtin_provider_name(id) {
                    let note = if id == BASIC_COMPONENTS_SOURCE || id == crate::library::compatibility::SOURCE {
                        " (which also disables the legacy starter compatibility source)"
                    } else {
                        ""
                    };
                    return Err(format!(
                        "Built-in {builtin} supplies {name} (catalog source {id}); disable the built-in {builtin} provider in Preferences → Libraries{note} and retry"
                    ));
                }
                return Err(format!("Select the connection for {name} (catalog source {id})"));
            }
            let git = self.candidate.sources[id].git.as_ref().ok_or("Expected Git provenance")?;
            if !git.valid() {
                return Err(format!("Invalid Git provenance for {name}"));
            }
            let digest = *item.digest_bytes();
            reviewed.insert(key, ReviewedRecord { source_id: id.clone(), git: git.clone(), file: item.file.clone(), digest });
            rows.push(format!("{name} · {id} @ {} · {} · {}", git.commit, item.file, item.digest()));
        }
        for (id, package) in &resolved.definition.packages {
            rows.push(format!("Package {id}: {}/{} r{}", package.footprint.library, package.footprint.id, package.footprint.revision));
        }
        Ok((reviewed, rows))
    }
}
