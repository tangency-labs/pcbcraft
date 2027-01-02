//! Cached catalog discovery and query membership; painting virtualizes the resulting rows.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// All native rows and searchable metadata are captured once per source/filter generation.
#[derive(Debug)]
pub(super) struct Results {
    pub all: Vec<Entry>,
    pub sources: serde_json::Value,
    search: Vec<String>,
    pub duplicates: BTreeSet<String>,
    pub multiple_revisions: BTreeSet<(String, String)>,
    pub library_counts: BTreeMap<String, usize>,
    /// Row counts per category name, or none for Uncategorized: index 0 counts every row, index 1
    /// only the rows that "Has manufacturer parts" keeps.
    category_counts: [BTreeMap<Option<String>, usize>; 2],
    /// Category names of every loaded category record, merged across libraries.
    pub categories: BTreeSet<String>,
    /// Declared package names of every loaded part, then manufacturer names of every loaded
    /// orderable record: the choices of the placement filter's name dropdowns.
    pub names: [Vec<String>; 2],
}
/// The "Has manufacturer parts" rule shared by category counts and results: off, every row is
/// eligible; on, only a row with at least one eligible orderable option.
fn eligible(entry: &Entry, manufacturer_only: bool) -> bool {
    !manufacturer_only || !entry.3.is_empty()
}
/// Loaded package and manufacturer names, each spelling once ignoring case (as the filter
/// matches them) and sorted that way; the first spelling found is shown.
fn loaded_names(catalog: &library::sources::Catalog) -> [Vec<String>; 2] {
    use library::sources::Kind;
    let mut packages = BTreeMap::new();
    for part in catalog.placement_parts("") {
        for package in part.packages.values() {
            packages.entry(package.name.to_lowercase()).or_insert_with(|| package.name.clone());
        }
    }
    let mut manufacturers = BTreeMap::new();
    for record in catalog.search("", Some(Kind::ManufacturerPart)).into_iter().filter_map(|(_, item)| item.manufacturer_part()) {
        manufacturers.entry(record.manufacturer.to_lowercase()).or_insert_with(|| record.manufacturer.clone());
    }
    [packages.into_values().collect(), manufacturers.into_values().collect()]
}
impl PartsBrowser {
    /// Changing criteria discards only disposable choice state, not an authored project.
    pub(crate) fn set_filter(&mut self, filter: library::filter::Filter) {
        if self.filter != filter {
            self.filter = filter;
            self.results = None;
            self.query_results = None;
            self.selected = None;
            self.part = None;
        }
    }
    /// Resolve native choices and source metadata once; idle frames share the exact result object.
    pub(super) fn catalog_results(&mut self, catalog: &library::sources::Catalog) -> Arc<Results> {
        if let Some((identity, rows)) = &self.results
            && Arc::ptr_eq(identity, &catalog.cache_identity())
        {
            return rows.clone();
        }
        // A row lists only the orderable options that meet the active placement filters, so
        // neither search nor an exact MPN can reach an ineligible one.
        let mut all: Vec<_> = entries("", catalog).into_iter().filter(|e| native_parts::matches_filter(e, catalog, &self.filter)).collect();
        for entry in &mut all {
            if let Some(part) = &entry.1 {
                let options = catalog.manufacturers_for(&part.definition.reference());
                entry.3 = options.into_iter().filter(|m| entry.option(m).is_some_and(|choice| self.filter.matches(&choice))).collect();
            }
        }
        let search = all
            .iter()
            .map(|e| {
                let mut text = format!("{} {} {} {}", e.name(), e.0.id, e.0.reference_prefix(), e.0.library);
                if let Some(part) = &e.1 {
                    text.push_str(&format!(" {} {}", part.definition.id, part.definition.library));
                    // Canonical search text: description and keywords only, never link labels or URLs.
                    text.push(' ');
                    text.push_str(&part.definition.search_text());
                    for m in &e.3 {
                        let package = part.definition.packages.get(&m.package).map_or("", |package| package.name.as_str());
                        text.push_str(&format!(" {} {} {} {}", m.mpn, m.manufacturer, m.name, package));
                        for value in m.specifications.values() {
                            text.push(' ');
                            text.push_str(&value.display());
                        }
                    }
                }
                text.to_lowercase()
            })
            .collect();
        let mut names = BTreeMap::<&str, usize>::new();
        let mut seen_parts = BTreeSet::new();
        let mut multiple_revisions = BTreeSet::new();
        let mut library_counts = BTreeMap::<String, usize>::new();
        let mut category_counts = [BTreeMap::<Option<String>, usize>::new(), BTreeMap::new()];
        for entry in &all {
            *names.entry(entry.name()).or_default() += 1;
            if let Some(part) = &entry.1 {
                let definition = &part.definition;
                if !seen_parts.insert((&definition.library, &definition.id)) {
                    multiple_revisions.insert((definition.library.clone(), definition.id.clone()));
                }
            }
            *library_counts.entry(entry.library().to_owned()).or_default() += 1;
            for manufacturer_only in [false, true] {
                if eligible(entry, manufacturer_only) {
                    *category_counts[usize::from(manufacturer_only)].entry(entry.category().map(str::to_owned)).or_default() += 1;
                }
            }
        }
        let duplicates = names.into_iter().filter(|(_, count)| *count > 1).map(|(name, _)| name.to_owned()).collect();
        let categories = catalog
            .search("", Some(library::sources::Kind::Category))
            .into_iter()
            .filter_map(|(_, item)| item.category())
            .map(|c| c.name.clone())
            .collect();
        let names = loaded_names(catalog);
        let rows = Arc::new(Results {
            sources: catalog.inspect(),
            search,
            duplicates,
            multiple_revisions,
            library_counts,
            category_counts,
            categories,
            names,
            all,
        });
        if let Some(key) = &self.selected
            && let Some(part) = &mut self.part
            && let Some(resolved) = rows.all.iter().find(|e| e.key() == *key).and_then(|e| e.1.as_ref())
        {
            part.resolved = resolved.clone();
        }
        self.results = Some((catalog.cache_identity(), rows.clone()));
        self.query_results = None;
        rows
    }
    /// All categories, then every loaded category name with rows sorted by name, then
    /// Uncategorized when it has rows. Counts cover all libraries and count only the rows that
    /// "Has manufacturer parts" keeps, as the results do. An empty category, Uncategorized
    /// included, stays listed with a zero count only while it is the current choice, also after
    /// the last library that defines it is removed.
    pub(super) fn category_rows(&self, rows: &Results) -> Vec<(CategoryFilter, String, usize)> {
        let counts = &rows.category_counts[usize::from(self.manufacturer_only)];
        let mut tree = vec![(CategoryFilter::All, "All categories".to_owned(), counts.values().sum())];
        let mut names: BTreeSet<&String> = rows.categories.iter().collect();
        names.extend(counts.keys().flatten());
        if let CategoryFilter::Named(name) = &self.category {
            names.insert(name);
        }
        for name in names {
            let count = counts.get(&Some(name.clone())).copied().unwrap_or(0);
            let category = CategoryFilter::Named(name.clone());
            if count > 0 || self.category == category {
                tree.push((category, name.clone(), count));
            }
        }
        let uncategorized = counts.get(&None).copied();
        if uncategorized.is_some() || self.category == CategoryFilter::Uncategorized {
            tree.push((CategoryFilter::Uncategorized, "Uncategorized".to_owned(), uncategorized.unwrap_or(0)));
        }
        tree
    }
    /// Query, library, category, "Has manufacturer parts" and sort changes rebuild membership;
    /// scrolling and hovering reuse it.
    pub(super) fn query_results(&mut self, rows: &Results, query: &str) -> Arc<Vec<Entry>> {
        let scope = (query.to_owned(), self.collection.clone(), self.category.clone(), self.manufacturer_only, self.sort);
        if let Some((cached, entries)) = &self.query_results
            && *cached == scope
        {
            return entries.clone();
        }
        let mut matches: Vec<Entry> = rows
            .all
            .iter()
            .zip(&rows.search)
            .filter(|(e, text)| {
                e.in_collection(&self.collection)
                    && self.category.contains(e.category())
                    && eligible(e, self.manufacturer_only)
                    && text.contains(query)
            })
            .map(|(e, _)| e.clone())
            .collect();
        match self.sort {
            Sort::Name => matches.sort_by_cached_key(|e| (e.name().to_lowercase(), e.library().to_owned())),
            // Group a plain symbol with its packaged variants within each library.
            // Group the starter symbols with their packaged variants. Other sources keep catalog order.
            Sort::Library => {
                matches.sort_by_cached_key(|e| (e.library().to_owned(), (e.library() == "basic-components").then(|| e.name().to_lowercase())))
            }
        }
        let matches = Arc::new(matches);
        self.query_results = Some((scope, matches.clone()));
        matches
    }
}
