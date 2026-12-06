//! Cached catalog discovery and query membership; painting virtualizes the resulting rows.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// One results presentation: its rows, searchable text and navigation counts.
#[derive(Debug)]
pub(super) struct List {
    pub all: Vec<Entry>,
    search: Vec<String>,
    pub duplicates: BTreeSet<String>,
    pub library_counts: BTreeMap<String, usize>,
    category_counts: BTreeMap<Option<String>, usize>,
}
/// All native rows and searchable metadata are captured once per source/filter generation.
#[derive(Debug)]
pub(super) struct Results {
    pub generic: List,
    pub orderable: List,
    pub sources: serde_json::Value,
    /// Category names of every loaded category record, merged across libraries.
    pub categories: BTreeSet<String>,
}
impl Results {
    /// Whether any manufacturer part passes the current placement filters.
    pub(super) fn has_manufacturer_parts(&self) -> bool {
        self.orderable.all.iter().any(|e| e.3.is_some())
    }
    /// The rows of one presentation.
    pub(super) fn list(&self, mode: RowsMode) -> &List {
        match mode {
            RowsMode::Manufacturer => &self.orderable,
            RowsMode::Generic => &self.generic,
        }
    }
}
impl List {
    /// Index rows by label, library and category; `text` gives each row's search text.
    fn new(all: Vec<Entry>, text: impl Fn(&Entry) -> String) -> Self {
        let search = all.iter().map(|e| text(e).to_lowercase()).collect();
        let mut names = BTreeMap::<&str, usize>::new();
        let mut library_counts = BTreeMap::<String, usize>::new();
        let mut category_counts = BTreeMap::<Option<String>, usize>::new();
        for entry in &all {
            *names.entry(entry.label()).or_default() += 1;
            *library_counts.entry(entry.library().to_owned()).or_default() += 1;
            *category_counts.entry(entry.category().map(str::to_owned)).or_default() += 1;
        }
        let duplicates = names.into_iter().filter(|(_, count)| *count > 1).map(|(name, _)| name.to_owned()).collect();
        Self { all, search, duplicates, library_counts, category_counts }
    }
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
        let all: Vec<_> = entries("", catalog);
        let generic_text = |e: &Entry| {
            let mut text = format!("{} {} {} {}", e.name(), e.0.id, e.0.reference_prefix(), e.0.library);
            if let Some(part) = &e.1 {
                text.push_str(&format!(" {} {}", part.definition.id, part.definition.library));
                // Canonical search text: description and keywords only, never link labels or URLs.
                text.push(' ');
                text.push_str(&part.definition.search_text());
                for m in catalog.manufacturers_for(&part.definition.reference()) {
                    let candidate = pcbcraft_engine::part_instances::Selection {
                        resolved: part.clone(),
                        package: Some(m.package.clone()),
                        manufacturer: Some(m.clone()),
                        requirements: Default::default(),
                    };
                    if self.filter.matches(&candidate) {
                        text.push_str(&format!(" {} {}", m.manufacturer, m.mpn));
                    }
                }
            }
            text
        };
        // An MPN row matches its own record and the generic part's names and description; a row
        // without an MPN also matches the value and package cells it shows.
        let orderable_text = |e: &Entry| {
            let Some(m) = &e.3 else {
                return format!("{} {} {}", generic_text(e), e.default_value(), e.package());
            };
            let mut text = format!("{} {} {} {} {} {}", m.mpn, m.manufacturer, e.default_value(), e.package(), e.description(), e.name());
            for value in m.specifications.values() {
                text.push(' ');
                text.push_str(&value.display());
            }
            if let Some(part) = &e.1 {
                text.push_str(&format!(" {} {} {}", part.definition.id, part.definition.library, part.definition.search_text()));
            }
            text
        };
        let orderable = native_parts::orderable_entries(&all, catalog);
        let keep = |rows: Vec<Entry>| -> Vec<Entry> { rows.into_iter().filter(|e| native_parts::matches_filter(e, catalog, &self.filter)).collect() };
        let categories = catalog
            .search("", Some(library::sources::Kind::Category))
            .into_iter()
            .filter_map(|(_, item)| item.category())
            .map(|c| c.name.clone())
            .collect();
        let rows = Arc::new(Results {
            generic: List::new(keep(all), generic_text),
            orderable: List::new(keep(orderable), orderable_text),
            sources: catalog.inspect(),
            categories,
        });
        self.results = Some((catalog.cache_identity(), rows.clone()));
        self.query_results = None;
        rows
    }
    /// The chosen presentation, else Manufacturer parts when any listed row has an MPN.
    pub(super) fn rows_mode(&self, rows: &Results) -> RowsMode {
        self.rows.unwrap_or(if rows.has_manufacturer_parts() { RowsMode::Manufacturer } else { RowsMode::Generic })
    }
    /// All categories, then every loaded category name with rows sorted by name, then
    /// Uncategorized when it has rows. Counts cover the current presentation across all
    /// libraries; an empty category, Uncategorized included, stays listed only while it is the
    /// current choice.
    pub(super) fn category_rows(&self, rows: &Results) -> Vec<(CategoryFilter, String, usize)> {
        let list = rows.list(self.rows_mode(rows));
        let mut tree = vec![(CategoryFilter::All, "All categories".to_owned(), list.all.len())];
        let mut names: BTreeSet<&String> = rows.categories.iter().collect();
        names.extend(list.category_counts.keys().flatten());
        for name in names {
            let count = list.category_counts.get(&Some(name.clone())).copied().unwrap_or(0);
            let category = CategoryFilter::Named(name.clone());
            if count > 0 || self.category == category {
                tree.push((category, name.clone(), count));
            }
        }
        let uncategorized = list.category_counts.get(&None).copied();
        if uncategorized.is_some() || self.category == CategoryFilter::Uncategorized {
            tree.push((CategoryFilter::Uncategorized, "Uncategorized".to_owned(), uncategorized.unwrap_or(0)));
        }
        tree
    }
    /// Query, presentation, library and category changes rebuild membership; scrolling and
    /// hovering reuse it.
    pub(super) fn query_results(&mut self, rows: &Results, query: &str) -> Arc<Vec<Entry>> {
        let mode = self.rows_mode(rows);
        let scope = (query.to_owned(), mode, self.collection.clone(), self.category.clone());
        if let Some((cached, entries)) = &self.query_results
            && *cached == scope
        {
            return entries.clone();
        }
        let list = rows.list(mode);
        let matches: Arc<Vec<Entry>> = Arc::new(
            list.all
                .iter()
                .zip(&list.search)
                .filter(|(e, text)| e.in_collection(&self.collection) && self.category.contains(e.category()) && text.contains(query))
                .map(|(e, _)| e.clone())
                .collect(),
        );
        self.query_results = Some((scope, matches.clone()));
        matches
    }
}
