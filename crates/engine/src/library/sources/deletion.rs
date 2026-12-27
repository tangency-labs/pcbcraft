//! Read-only removal plans describe exact revision groups and known library dependencies.
use super::*;

/// One source-local item identity includes every published revision, never its dependencies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemRemoval {
    pub library: String,
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub revisions: BTreeSet<u32>,
    pub files: Vec<String>,
    pub fingerprints: Vec<Value>,
}
impl ItemRemoval {
    /// Exact references remain kind-specific; display names and file names never imply ownership.
    pub fn includes(&self, kind: Kind, reference: &Reference) -> bool {
        kind == self.kind && reference.library == self.library && reference.id == self.id && self.revisions.contains(&reference.revision)
    }
    /// Whether `item` is a native record that would break if this removal went ahead: an
    /// orderable record using a removed part, or a generic part using a removed symbol or,
    /// through one of its packages, a removed footprint.
    fn dependent(&self, item: &Item) -> bool {
        match self.kind {
            // Like parts: only a reference to a revision that this removal deletes blocks it.
            Kind::Symbol => item.part().is_some_and(|part| part.symbol.as_ref().is_some_and(|symbol| self.includes(Kind::Symbol, symbol))),
            // One package using a deleted revision is enough. As for symbols, a revision that
            // only another library holds is not deleted, so a package using it does not block.
            Kind::Footprint => {
                item.part().is_some_and(|part| part.packages.values().any(|package| self.includes(Kind::Footprint, &package.footprint)))
            }
            _ => item.manufacturer_part().is_some_and(|record| self.includes(Kind::Part, &record.part)),
        }
    }
    /// The noun the confirmation and refusal texts use for this removal.
    pub fn noun(&self) -> &'static str {
        match self.kind {
            Kind::Symbol => "symbol",
            Kind::Footprint => "footprint",
            _ => "part",
        }
    }
}
impl NativeSource {
    /// Plan deletion of all revisions of a symbol, footprint or generic/orderable part in this
    /// source. Only the record files are removed; library-relative footprint assets stay, since
    /// other footprints may share them. Categories and models are refused. Unknown, malformed or
    /// locally referenced records fail without changing the source snapshot.
    pub fn item_removal(&self, key: &Key) -> Result<ItemRemoval, String> {
        if !matches!(key.kind, Kind::Symbol | Kind::Footprint | Kind::Part | Kind::ManufacturerPart) {
            return Err("Delete supports symbols, footprints and generic or orderable part records.".into());
        }
        if !self.problems.is_empty() {
            return Err("Resolve library diagnostics before deleting a library item.".into());
        }
        let selected = self.items.iter().find(|item| item.key == *key).ok_or("The selected revision is unavailable in this library folder.")?;
        let items: Vec<_> =
            self.items.iter().filter(|item| item.key.kind == key.kind && item.key.library == key.library && item.key.id == key.id).collect();
        let plan = ItemRemoval {
            library: key.library.clone(),
            id: key.id.clone(),
            kind: key.kind,
            name: selected.name.clone(),
            revisions: items.iter().map(|item| item.key.revision).collect(),
            files: items.iter().map(|item| item.file.clone()).collect(),
            fingerprints: items.iter().map(|item| item.inspect()).collect(),
        };
        check_dependents(&plan, self.items.iter())?;
        Ok(plan)
    }
}
impl Catalog {
    /// A registration owns the operation even when identical records are available elsewhere.
    /// Known dependencies in every loaded source block removal rather than silently breaking it.
    pub fn item_removal(&self, source: &str, key: &Key) -> Result<ItemRemoval, String> {
        if self.builtin.contains(source) {
            return Err("Built-in library records cannot be deleted.".into());
        }
        let plan = self.sources.get(source).ok_or("The library source is unavailable.")?.item_removal(key)?;
        self.check_item_removal(&plan)?;
        Ok(plan)
    }
    /// Recheck known library relationships immediately before confirming a captured plan.
    pub fn check_item_removal(&self, plan: &ItemRemoval) -> Result<(), String> {
        check_dependents(plan, self.sources.values().flat_map(|source| source.items.iter()))
    }
}
/// Report a bounded list of named blockers; no dependent record is implicitly cascaded. The
/// text names what uses the item: orderable records for a part, parts for a symbol or footprint.
fn check_dependents<'a>(plan: &ItemRemoval, items: impl Iterator<Item = &'a Item>) -> Result<(), String> {
    let mut names = BTreeSet::new();
    for item in items.filter(|item| plan.dependent(item)) {
        names.insert(format!("{} ({}/{} r{})", item.name, item.key.library, item.key.id, item.key.revision));
        if names.len() >= 8 {
            break;
        }
    }
    if names.is_empty() {
        Ok(())
    } else if plan.kind == Kind::Symbol {
        Err(format!(
            "This symbol is referenced by parts in loaded libraries: {}. Delete those parts first; every published revision of a part keeps its symbol.",
            names.into_iter().collect::<Vec<_>>().join(", ")
        ))
    } else if plan.kind == Kind::Footprint {
        Err(format!(
            "This footprint is used by part packages in loaded libraries: {}. Delete those parts first; every published revision of a part keeps its packages.",
            names.into_iter().collect::<Vec<_>>().join(", ")
        ))
    } else {
        Err(format!(
            "This part is referenced by orderable records: {}. Delete or revise those records first.",
            names.into_iter().collect::<Vec<_>>().join(", ")
        ))
    }
}
