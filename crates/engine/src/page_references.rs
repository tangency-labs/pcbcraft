//! Page references: where else a signal appears, printed beside its labels and sheet pins.
//!
//! The places are read from the current sheets each time and never stored. Only the choice to
//! show them, with the number listed at one label, is saved with the project. A global label
//! refers to the labels and power symbols of the same name on other sheets; a hierarchical label
//! and its sheet pin refer to each other.

use crate::{
    CommandError, Project, Session, SheetTarget, WireEndpoint,
    hierarchy::PinEdge,
    schematic::{GRID_NM, Point, TextAlign},
    sheets::template::Zone,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};
use uuid::Uuid;

/// Show or hide page references in the project's schematic.
pub const SET: &str = "project.set_page_references";
/// List the labels and sheet pins that refer to other sheets, whether or not they are shown.
pub const LIST: &str = "project.page_references";
/// The fewest and most places one label can list.
pub const LIMITS: std::ops::RangeInclusive<u8> = 1..=20;
/// Places listed at one label unless the project chooses another number.
pub const DEFAULT_LIMIT: u8 = 5;

/// The stored choice to show page references.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Places listed at one label before the rest are counted, within [`LIMITS`].
    pub limit: u8,
}

impl Settings {
    /// Refuse a stored or requested limit outside [`LIMITS`].
    pub(crate) fn validate(self) -> Result<Self, String> {
        if LIMITS.contains(&self.limit) { Ok(self) } else { Err(format!("page references list {} to {} places", LIMITS.start(), LIMITS.end())) }
    }
}

/// One page, and its frame zone when the sheet's frame has zones, where a signal appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    /// Page number, as `@instance.Page` shows it: in Browser order, or in a project PDF the
    /// number of the exported page.
    pub page: usize,
    /// Zone of the sheet's frame that holds the label; none outside the frame or without zones.
    pub zone: Option<Zone>,
    /// The sheet's UUID.
    pub sheet: Uuid,
}

impl std::fmt::Display for Place {
    /// `2/B3`, or `2` without a zone.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.zone {
            Some(zone) => write!(f, "{}/{zone}", self.page),
            None => write!(f, "{}", self.page),
        }
    }
}

impl Place {
    /// The place in command replies: `sheet` and `page` always, `zone` only when there is one.
    fn inspect(&self) -> Value {
        let mut place = json!({"sheet":self.sheet,"page":self.page});
        if let Some(zone) = &self.zone {
            place["zone"] = json!(zone.to_string());
        }
        place
    }
}

/// The places one label lists and how many it leaves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown<'a> {
    /// Places in page order, then zone order.
    pub places: &'a [Place],
    /// Further places that are only counted.
    pub more: usize,
}

impl Shown<'_> {
    /// The text in pieces, each place in a piece of its own with its index in [`Self::places`].
    pub fn pieces(&self) -> Vec<(String, Option<usize>)> {
        let mut pieces = Vec::with_capacity(2 * self.places.len() + 1);
        for (index, place) in self.places.iter().enumerate() {
            pieces.push((if index == 0 { "[" } else { ", " }.to_owned(), None));
            pieces.push((place.to_string(), Some(index)));
        }
        pieces.push((if self.more > 0 { format!(", +{}]", self.more) } else { "]".to_owned() }, None));
        pieces
    }

    /// The text beside the label, such as `[2/B3, 5/D1, +4]`.
    pub fn text(&self) -> String {
        self.pieces().into_iter().map(|(text, _)| text).collect()
    }
}

/// Every label and sheet pin of a project with the places it refers to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct References(BTreeMap<WireEndpoint, Arc<[Place]>>);

impl References {
    /// What to print beside the label or pin `end`, listing at most `limit` places; none when its
    /// signal appears on no other sheet.
    pub fn at(&self, end: WireEndpoint, limit: u8) -> Option<Shown<'_>> {
        let places = self.0.get(&end).filter(|places| !places.is_empty())?;
        let listed = places.len().min(usize::from(limit));
        Some(Shown { places: &places[..listed], more: places.len() - listed })
    }

    /// Read the places from the sheets in `pages`, which gives each sheet's page number and lists
    /// a sheet once. Places are listed by page number.
    pub(crate) fn collect(project: &Project, pages: impl IntoIterator<Item = (usize, SheetTarget)>) -> Self {
        let mut named = BTreeMap::<String, Vec<(Option<WireEndpoint>, Place)>>::new();
        let mut ports = BTreeMap::<u64, Place>::new();
        let mut pins = BTreeMap::<u64, Place>::new();
        for (number, target) in pages {
            let Some(sheet) = project.for_sheet(target) else { continue };
            let page = sheet.page();
            let place = |at: Point| Place { page: number, zone: page.and_then(|page| page.zone(at)), sheet: target.id() };
            for label in sheet.net_labels().iter().filter(|label| label.style.global()) {
                let name = sheet.resolved_net_name(&label.name).into_owned();
                named.entry(name).or_default().push((Some(WireEndpoint::NetLabel(label.id)), place(label.at)));
            }
            for (_, name, at) in sheet.power_terminals() {
                named.entry(sheet.resolved_net_name(name).into_owned()).or_default().push((None, place(at)));
            }
            ports.extend(sheet.hierarchical_labels().iter().map(|label| (label.id, place(label.at))));
            for block in sheet.sheet_symbols() {
                pins.extend(sheet.sheet_pins(block).map(|pin| (pin.label.id, place(pin.at))));
            }
        }
        let mut found = BTreeMap::new();
        for group in named.into_values() {
            let mut places: Vec<_> = group.iter().map(|(_, place)| *place).collect();
            places.sort_unstable();
            places.dedup();
            // Labels of one sheet share their list.
            let mut lists = BTreeMap::<Uuid, Arc<[Place]>>::new();
            for (end, own) in group {
                if let Some(end) = end {
                    let list = lists.entry(own.sheet).or_insert_with(|| places.iter().filter(|place| place.sheet != own.sheet).copied().collect());
                    found.insert(end, list.clone());
                }
            }
        }
        for (id, port) in &ports {
            if let Some(pin) = pins.get(id) {
                found.insert(WireEndpoint::Label(*id), [*pin].into());
                found.insert(WireEndpoint::SheetPin(*id), [*port].into());
            }
        }
        Self(found)
    }
}

/// The references last read and the records they were read from, compared by identity.
#[derive(Debug)]
pub(crate) struct Cached {
    sheets: Weak<Vec<crate::sheets::SchematicSheet>>,
    components: Weak<BTreeMap<u64, crate::PartInstance>>,
    parameters: Weak<crate::parameters::Parameters>,
    /// Label names may hold `@project.Name`.
    name: String,
    references: Arc<References>,
}

/// Where text beside a sheet pin starts: outside the sheet symbol and clear of the pin's wire.
/// Returns the offset from the pin, the counterclockwise rotation and the alignment.
pub fn beside_pin(edge: PinEdge) -> (Point, u16, TextAlign) {
    let (along, aside) = (GRID_NM / 2, -GRID_NM / 2);
    let (x_nm, y_nm, degrees, align) = match edge {
        PinEdge::Left => (-along, aside, 0, TextAlign::End),
        PinEdge::Right => (along, aside, 0, TextAlign::Start),
        PinEdge::Top => (aside, -along, 90, TextAlign::Start),
        PinEdge::Bottom => (aside, along, 90, TextAlign::End),
    };
    (Point { x_nm, y_nm }, degrees, align)
}

impl Project {
    /// The choice to show page references; none while they are off.
    pub fn page_reference_settings(&self) -> Option<Settings> {
        self.page_reference_settings
    }

    /// The places every label and sheet pin of this snapshot refers to, shown or not. The result
    /// is kept until a sheet, part or parameter changes.
    pub fn page_references(&self) -> Arc<References> {
        let mut cached = self.page_references.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = cached.as_ref()
            && std::ptr::eq(cached.sheets.as_ptr(), Arc::as_ptr(&self.sheets))
            && std::ptr::eq(cached.components.as_ptr(), Arc::as_ptr(&self.components))
            && std::ptr::eq(cached.parameters.as_ptr(), Arc::as_ptr(&self.parameters))
            && cached.name == self.name
        {
            return cached.references.clone();
        }
        let references = Arc::new(References::collect(self, (1..).zip(self.page_order())));
        *cached = Some(Cached {
            sheets: Arc::downgrade(&self.sheets),
            components: Arc::downgrade(&self.components),
            parameters: Arc::downgrade(&self.parameters),
            name: self.name.clone(),
            references: references.clone(),
        });
        references
    }
}

impl Session {
    /// Show page references, with an optional new limit, or hide them, as one undo step. Nothing
    /// is drawn or connected differently apart from the added text. Choosing the current state
    /// changes nothing.
    pub(crate) fn set_page_references(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let limit = params.get("limit").and_then(Value::as_u64).and_then(|limit| u8::try_from(limit).ok());
        let settings = if params["show"].as_bool() == Some(true) {
            let limit = limit.or(project.page_reference_settings.map(|settings| settings.limit)).unwrap_or(DEFAULT_LIMIT);
            Some(Settings { limit }.validate().map_err(CommandError::InvalidParams)?)
        } else if limit.is_some() {
            return Err(CommandError::InvalidParams("`limit` applies only while page references are shown".into()));
        } else {
            None
        };
        if project.page_reference_settings == settings {
            return Ok(());
        }
        let mut candidate = project.clone();
        if settings.is_some() {
            if candidate.layout.is_none() {
                candidate = candidate.with_board_folders(".").map_err(CommandError::InvalidParams)?;
            }
            if !candidate.has_sheet_occurrences() {
                candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
            }
        }
        candidate.page_reference_settings = settings;
        candidate.sheet_index = 0;
        self.change(candidate)
    }

    /// Answer [`LIST`]: the setting, and each global label, hierarchical label and sheet pin whose
    /// signal appears on another sheet, with up to the project's limit of places and a count of
    /// the rest. An optional `sheet` keeps that sheet's labels.
    pub(crate) fn page_references_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let only = params.get("sheet").map(|sheet| project.resolve_sheet(sheet.as_str())).transpose()?;
        let settings = project.page_reference_settings();
        let limit = settings.map_or(DEFAULT_LIMIT, |settings| settings.limit);
        let references = project.page_references();
        let mut labels = Vec::new();
        for target in project.page_order().into_iter().filter(|target| only.is_none_or(|only| only == *target)) {
            let Some(sheet) = project.for_sheet(target) else { continue };
            let mut list = |end: WireEndpoint, kind: &str, name: &str| {
                if let Some(shown) = references.at(end, limit) {
                    let places: Vec<_> = shown.places.iter().map(Place::inspect).collect();
                    labels.push(json!({"sheet":target.id(),"kind":kind,"endpoint":end.inspect(),"name":name,"places":places,"more":shown.more}));
                }
            };
            for label in sheet.net_labels().iter().filter(|label| label.style.global()) {
                list(WireEndpoint::NetLabel(label.id), "global_label", &sheet.resolved_net_name(&label.name));
            }
            for label in sheet.hierarchical_labels() {
                list(WireEndpoint::Label(label.id), "hierarchical_label", &sheet.resolved_net_name(&label.name));
            }
            for block in sheet.sheet_symbols() {
                for pin in sheet.sheet_pins(block) {
                    list(WireEndpoint::SheetPin(pin.label.id), "sheet_pin", &sheet.resolved_sheet_pin_name(block, &pin.label.name));
                }
            }
        }
        Ok(json!({"revision":self.revision(),"page_references":{"shown":settings.is_some(),"limit":limit,"labels":labels}}))
    }
}

#[cfg(test)]
mod tests;
