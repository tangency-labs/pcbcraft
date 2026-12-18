//! Resolve authored expressions once per sheet and snapshot. Literal-only designs never
//! build the cross-reference or Browser page indexes.
use super::{Meter, observe};
use crate::{Project, SheetTarget, schematic::PartInstance};
use std::{borrow::Cow, collections::BTreeMap};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Expressions<'a> {
    references: BTreeMap<&'a str, Option<&'a PartInstance>>,
    pages: BTreeMap<Uuid, usize>,
    resolved: BTreeMap<(Uuid, &'a str), Cow<'a, str>>,
}

impl<'a> Expressions<'a> {
    async fn index(&mut self, project: &'a Project, meter: &Meter) {
        for part in project.components.values() {
            meter.visit().await;
            let part = observe(part);
            #[cfg(test)]
            crate::parameters::REFERENCE_SCANS.set(crate::parameters::REFERENCE_SCANS.get() + 1);
            self.references.entry(part.reference()).and_modify(|unique| *unique = None).or_insert(Some(part));
        }
        // Match page_order: first parent in project order, then depth first in sheet
        // order (not block placement order). The traversal stack and links have at most
        // MAX_SHEETS entries on validated projects; charge even these small scans.
        let mut parents = BTreeMap::new();
        for sheet in project.sheets.iter() {
            meter.visit().await;
            let sheet = observe(sheet);
            for block in sheet.subsheets.iter() {
                meter.visit().await;
                parents.entry(observe(block).child).or_insert(sheet.sheet_id);
            }
        }
        let mut children = BTreeMap::<Uuid, Vec<Uuid>>::new();
        let mut roots = Vec::new();
        for sheet in project.sheets.iter() {
            meter.visit().await;
            let id = observe(sheet).sheet_id;
            if let Some(&parent) = parents.get(&id) {
                children.entry(parent).or_default().push(id);
            } else {
                roots.push(id);
            }
        }
        for root in roots.into_iter().chain(project.sheets.iter().map(|sheet| sheet.sheet_id)) {
            let mut stack = vec![root];
            while let Some(id) = stack.pop() {
                meter.visit().await;
                if self.pages.contains_key(&observe(id)) {
                    continue;
                }
                self.pages.insert(id, self.pages.len() + 1);
                if let Some(group) = children.get(&id) {
                    for &child in group.iter().rev() {
                        meter.visit().await;
                        stack.push(observe(child));
                    }
                }
            }
        }
    }

    pub(super) async fn resolve(&mut self, project: &'a Project, sheet: SheetTarget, name: &'a str, meter: &Meter) -> Cow<'a, str> {
        if !name.contains("${") {
            return Cow::Borrowed(name);
        }
        if self.pages.is_empty() {
            self.index(project, meter).await;
        }
        self.resolved
            .entry((sheet.sheet, name))
            .or_insert_with(|| {
                let resolved = project.resolve_indexed_text(sheet, name, self.pages[&sheet.sheet], &self.references);
                Project::validated_net_name(name, resolved)
            })
            .clone()
    }

    pub(super) fn get<'b>(&self, sheet: SheetTarget, name: &'b str) -> Cow<'b, str> {
        if name.contains("${") { Cow::Owned(self.resolved[&(sheet.sheet, name)].to_string()) } else { Cow::Borrowed(name) }
    }

    pub(super) fn retire_one(&mut self) -> bool {
        self.resolved.pop_first().is_some() || self.references.pop_first().is_some() || self.pages.pop_first().is_some()
    }
}
