//! Two picked candidates side by side through the engine comparison behind
//! `library.compare_parts`, shared by the Parts Catalog and the Parts Library; nothing here
//! compares values itself, and nothing edits the project.
use super::*;
use pcbcraft_chrome::library_workspace::RowMenuItem;
use pcbcraft_engine::{
    library::{
        filter::Filter,
        parts::{Requirement, Value as Fact},
        sources::{Catalog, Item as Record, Key as Item, Kind, compare_parts},
    },
    part_instances::Selection,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The candidate a selection stands for: its chosen orderable record, else the generic part,
/// with the name the comparison shows for it.
fn candidate(part: &Selection) -> (Item, String) {
    match &part.manufacturer {
        Some(record) => {
            let address = record.reference();
            let item = Item { library: address.library, kind: Kind::ManufacturerPart, id: address.id, revision: address.revision };
            (item, format!("{} · {}", record.manufacturer, record.mpn))
        }
        None => {
            let address = part.resolved.definition.reference();
            let item = Item { library: address.library, kind: Kind::Part, id: address.id, revision: address.revision };
            (item, part.resolved.definition.name.clone())
        }
    }
}

/// A loaded library record as a candidate: an orderable record by its manufacturer and MPN,
/// any other record by its name.
pub(crate) fn record_candidate(record: &Record) -> (Item, String) {
    let name = record.manufacturer_part().map_or_else(|| record.name.clone(), |part| format!("{} · {}", part.manufacturer, part.mpn));
    (record.key.clone(), name)
}

/// A catalog row's generic part as a candidate, or `None` for a symbol-only row.
fn entry_candidate(entry: &Entry) -> Option<(Item, String)> {
    let definition = &entry.1.as_ref()?.definition;
    let address = definition.reference();
    Some((Item { library: address.library, kind: Kind::Part, id: address.id, revision: address.revision }, definition.name.clone()))
}

/// Up to two picked candidates with their shown names, and whether the Comparison tab is the
/// one shown; the pair stays while the results are shown, until Close comparison.
#[derive(Clone, Debug, Default)]
pub(crate) struct Comparison {
    pub(crate) picks: Vec<(Item, String)>,
    pub(crate) shown: bool,
}

impl Comparison {
    /// Whether `item` can still be picked: fewer than two are picked and it is not one of them.
    fn can_add(&self, item: &Item) -> bool {
        self.picks.len() < 2 && !self.picks.iter().any(|(picked, _)| picked == item)
    }

    /// Pick `candidate` when it can be picked; the second pick shows the Comparison tab.
    pub(crate) fn add(&mut self, candidate: (Item, String)) {
        if self.can_add(&candidate.0) {
            self.picks.push(candidate);
            self.shown = self.picks.len() == 2;
        }
    }

    /// The part row context menu: Add to comparison, enabled while `item` can be picked.
    pub(crate) fn menu(&self, item: &Item) -> [RowMenuItem<'static>; 1] {
        [RowMenuItem { key: "compare", label: "Add to comparison", shortcut: "", separated: false, enabled: self.can_add(item), danger: false }]
    }

    /// With two picks, the Results and Comparison tabs (live MCP targets `{scope}:results` and
    /// `{scope}:comparison`). Enter on a focused tab is spent on that tab. Returns whether the
    /// comparison is the tab shown.
    pub(crate) fn tabs(&mut self, ui: &mut Ui, scope: &str) -> bool {
        if self.picks.len() == 2 {
            let tabs = ui.scope(|ui| {
                properties::named_tabs(ui, &mut self.shown, &[(false, "results", "Results"), (true, "comparison", "Comparison")], scope);
            });
            let focused = ui.ctx().memory(|memory| memory.focused()).and_then(|id| ui.ctx().read_response(id));
            if focused.is_some_and(|tab| tabs.response.rect.contains_rect(tab.rect)) {
                ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            }
        }
        self.picks.len() == 2 && self.shown
    }

    /// Show the two picks side by side, judged against the typed requirements and
    /// required-present fields `requirements` gives for the shared category (null when the
    /// categories differ), or the engine's reason when they cannot be compared (a part without a
    /// category, a source no longer loaded). Close comparison (live MCP target `{scope}:close`)
    /// clears the pair; `scope` also names the table.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        scope: &str,
        requirements: impl Fn(&Value) -> (BTreeMap<String, Requirement>, BTreeSet<String>),
    ) {
        let close = pcbcraft_chrome::controls::button(ui, "Close comparison");
        pcbcraft_chrome::automation::publish(ui, &close, format!("{scope}:close"));
        spend_enter(ui, &close);
        let items: Vec<Item> = self.picks.iter().map(|(item, _)| item.clone()).collect();
        let reply = compare_parts(catalog, &items, &BTreeMap::new(), &BTreeSet::new()).and_then(|plain| {
            let (requirements, present) = requirements(&plain["category"]);
            if present.is_empty() { Ok(plain) } else { compare_parts(catalog, &items, &requirements, &present) }
        });
        match reply {
            Err(error) => {
                ui.label(pcbcraft_chrome::shell::error(error));
            }
            Ok(reply) => {
                let rows = rows(&reply);
                let [first, second] = [0, 1].map(|index| self.picks.get(index).map_or("", |(_, name)| name.as_str()));
                let headers = [("Specification", 2.), (first, 2.), (second, 2.), ("Requirement", 1.5), ("Match", 1.)];
                chrome::part_table(ui, scope, &headers, &rows, None, |ui, table, row| {
                    let cells: Vec<&str> = row.iter().map(String::as_str).collect();
                    let accessible = cells.iter().copied().filter(|cell| !cell.is_empty()).collect::<Vec<_>>().join(" · ");
                    chrome::table_row(ui, table, &cells, &accessible, false);
                });
            }
        }
        if close.clicked() {
            *self = Self::default();
        }
    }
}

/// One candidate's value cell: the readable value, or Unknown when it is missing, followed by
/// the requirement finding when the field has a requirement.
fn value_text(value: &Value, result: &Value) -> String {
    let text = serde_json::from_value::<Fact>(value.clone()).map_or_else(|_| "Unknown".to_owned(), |value| value.display());
    match result.as_str() {
        Some("pass") => format!("{text} (meets)"),
        Some("fail") => format!("{text} (fails)"),
        _ => text,
    }
}

/// Enter that presses a focused comparison button is spent on that button, so the catalog's own
/// Enter confirmation in the same frame does not also place the selected part.
fn spend_enter(ui: &Ui, button: &egui::Response) {
    if button.has_focus() {
        ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    }
}

/// A finding or suitability word as the table shows it.
fn finding_word(finding: &Value) -> String {
    match finding.as_str() {
        Some("pass") => "Meets",
        Some("fail") => "Fails",
        _ => "Unknown",
    }
    .to_owned()
}

/// Table rows of a comparison reply: one per category field (name, both values, requirement,
/// match), then the packages and, when requirements apply, each candidate's suitability. A
/// presence-only requirement reads "Present", as in the placement filter. A field only one
/// candidate's category defines shows "—" on the other side and no match.
fn rows(reply: &Value) -> Vec<[String; 5]> {
    let mut rows: Vec<[String; 5]> = reply["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            // A judged row without a typed requirement only requires the value to be present.
            let requirement = match serde_json::from_value::<Requirement>(row["requirement"].clone()) {
                Ok(requirement) => crate::native_part_properties::requirement_text(&requirement),
                Err(_) if !row["results"].is_null() => "Present".to_owned(),
                Err(_) => String::new(),
            };
            let defined = [0, 1].map(|index| row["defined"][index] != false);
            let same = match row["same"].as_bool() {
                Some(true) => "Same",
                Some(false) => "Different",
                None if defined == [true, true] => "Unknown",
                None => "",
            };
            let value = |index: usize| if defined[index] { value_text(&row["values"][index], &row["results"][index]) } else { "—".to_owned() };
            [row["name"].as_str().unwrap_or_default().to_owned(), value(0), value(1), requirement, same.to_owned()]
        })
        .collect();
    let candidates = &reply["candidates"];
    let packages = |index: usize| {
        let names: Vec<&str> =
            candidates[index]["packages"].as_array().into_iter().flatten().filter_map(|package| package["name"].as_str()).collect();
        if names.is_empty() { "None".to_owned() } else { names.join(", ") }
    };
    rows.push(["Package".into(), packages(0), packages(1), String::new(), String::new()]);
    if !candidates[0]["suitability"].is_null() {
        let [first, second] = [0, 1].map(|index| finding_word(&candidates[index]["suitability"]));
        rows.push(["Suitability".into(), first, second, String::new(), String::new()]);
    }
    rows
}

/// The placement filter's typed requirements and required-present fields when it is on and
/// scoped to the compared `category`; every filter parameter requires its value to be present.
/// Another category, or none shared, contributes none.
fn filter_requirements(filter: &Filter, category: &Value) -> (BTreeMap<String, Requirement>, BTreeSet<String>) {
    match &filter.category {
        Some(scope) if filter.enabled && serde_json::json!(scope.reference()) == *category => {
            let parameters = &filter.parameters;
            (
                parameters.iter().filter_map(|parameter| Some((parameter.field.clone(), parameter.requirement.clone()?))).collect(),
                parameters.iter().map(|parameter| parameter.field.clone()).collect(),
            )
        }
        _ => Default::default(),
    }
}

impl PartsBrowser {
    /// "Add to comparison" pins the selected part, or its chosen orderable option, as a
    /// candidate; the second pick opens the Comparison tab beside the parts list.
    pub(super) fn compare_control(&mut self, ui: &mut Ui) {
        let Some(part) = &self.part else {
            return;
        };
        let candidate = candidate(part);
        let enabled = self.compare.can_add(&candidate.0);
        let response = pcbcraft_chrome::controls::enabled_button(ui, enabled, "Add to comparison");
        pcbcraft_chrome::automation::publish(ui, &response, "catalog:compare:add");
        spend_enter(ui, &response);
        if response.clicked() {
            self.compare.add(candidate);
        }
        if let [(_, first)] = self.compare.picks.as_slice() {
            ui.label(pcbcraft_chrome::shell::dim(format!("Compare with {first}")));
        }
    }

    /// The context menu of a catalog row with a generic part offers Add to comparison for that
    /// part (live MCP target `catalog:{row handle}:menu:compare`); symbol-only rows have none.
    pub(super) fn row_menu(&mut self, ui: &Ui, entry: &Entry, response: &egui::Response) {
        let Some(candidate) = entry_candidate(entry) else {
            return;
        };
        let menu = self.compare.menu(&candidate.0);
        if pcbcraft_chrome::library_workspace::row_context_menu(ui, response, "catalog", &entry.key().automation_handle(), &menu).is_some() {
            self.compare.add(candidate);
        }
    }

    /// The Comparison tab of the catalog, judged against the placement filter.
    pub(super) fn comparison(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let filter = &self.filter;
        self.compare.show(ui, catalog, "catalog:compare", |category| filter_requirements(filter, category));
    }
}
