//! Find and replace text on schematic sheets.
//!
//! [`REPLACE_TEXT`] searches the stored text of net labels, hierarchical labels, text notes and
//! part fields. A hierarchical label is also the pin of its sheet symbol, so renaming one renames
//! both. Every change is listed before it is applied, with the nets that the new names would join
//! or split, and the chosen changes are one undo step.
use super::align::{ConnectivityChange, ConnectivityDiff};
use crate::{
    CommandError, Project, Session, hierarchy, net_labels,
    schematic::{PartInstance, wiring::parse_id},
    sheet_text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Replace text on schematic sheets in one undo step.
pub const REPLACE_TEXT: &str = "schematic.replace_text";
/// Longest text to find or to put in its place, in characters.
pub const MAX_SEARCH_CHARS: usize = 200;
/// Most texts one request changes.
pub const MAX_CHANGES: usize = 4096;
/// Most bytes of old and new text one request changes, which bounds its reply.
const MAX_CHANGED_BYTES: usize = 4 << 20;
/// Most joins, and most splits, one reply lists; the rest are counted.
const MAX_LISTED_NETS: usize = 256;
/// Most net names one join or split lists; the rest are counted.
const MAX_LISTED_NAMES: usize = 32;
/// The field key of a part's Value. Other fields use their stable field IDs.
pub const VALUE: &str = "value";

/// What kind of text an object holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    NetLabels,
    /// Hierarchical labels, which are also the pins of sheet symbols.
    HierarchicalLabels,
    Notes,
    /// Part values and component fields. References have their own annotation commands.
    Fields,
}

impl Kind {
    pub const ALL: [Self; 4] = [Self::NetLabels, Self::HierarchicalLabels, Self::Notes, Self::Fields];
}

/// One text in a project: an object and, for a part, which of its fields.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Address {
    /// `net-label-N`, `label-N`, `text-N` or `component-N`.
    pub id: String,
    /// [`VALUE`] or a field ID. Without it, a part stands for all its fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

/// What to look for, what to put in its place and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Search {
    pub find: String,
    pub replace: String,
    pub kinds: BTreeSet<Kind>,
    pub match_case: bool,
    /// Match only texts that are `find` from end to end.
    pub whole: bool,
    /// Only this sheet; every sheet without it.
    pub sheet: Option<Uuid>,
    /// Only these texts.
    pub items: Option<BTreeSet<Address>>,
}

/// One text the search finds and would change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub address: Address,
    pub kind: Kind,
    /// The sheet holding the text; for a part, the first sheet with one of its units.
    pub sheet: Uuid,
    pub sheet_name: String,
    /// The part's reference and the field's name, for a part field.
    pub field: Option<(String, String)>,
    pub old: String,
    /// The text as it would be stored.
    pub new: String,
    /// Why the object cannot hold the new text.
    pub refusal: Option<String>,
    /// The hierarchical label this net label repeats. It takes that label's new name with it and
    /// cannot be left out on its own.
    pub follows: Option<Address>,
}

impl Match {
    /// The text whose choice decides this one: the label it follows, else itself.
    pub fn chosen_by(&self) -> &Address {
        self.follows.as_ref().unwrap_or(&self.address)
    }
}

/// What applying a set of matches does besides changing their text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Review {
    /// Texts that cannot change, with the reason.
    pub refused: BTreeMap<Address, String>,
    /// Nets that become one, by the new net's name.
    pub joined: Vec<(String, Vec<String>)>,
    /// Nets that come apart, by the old net's name.
    pub split: Vec<(String, Vec<String>)>,
}

/// Describe the searched kinds for command clients.
pub(crate) fn kinds_schema() -> Value {
    json!({"type":"array","minItems":1,"uniqueItems":true,"items":{"type":"string","enum":Kind::ALL}})
}

/// Accept one or more different kinds.
pub(crate) fn validate_kinds(value: &Value) -> Result<(), &'static str> {
    match (value.as_array(), serde_json::from_value::<BTreeSet<Kind>>(value.clone())) {
        (Some(listed), Ok(kinds)) if !kinds.is_empty() && kinds.len() == listed.len() => Ok(()),
        _ => Err("must list different kinds of net_labels, hierarchical_labels, notes and fields"),
    }
}

/// Describe the listed texts for command clients.
pub(crate) fn items_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_CHANGES,"items":{"type":"object","additionalProperties":false,"required":["id"],"properties":{
        "id":{"type":"string","pattern":"^(net-label|label|text|component)-[1-9][0-9]*$"},
        "field":{"type":"string","minLength":1,"maxLength":64}
    }}})
}

/// Accept 1 to [`MAX_CHANGES`] addresses; only a part takes a `field`.
pub(crate) fn validate_items(value: &Value) -> Result<(), &'static str> {
    let valid = |item: &Value| {
        serde_json::from_value::<Address>(item.clone()).is_ok_and(|address| match address.object() {
            Some((Kind::Fields, _)) => true,
            Some(_) => address.field.is_none(),
            None => false,
        })
    };
    match value.as_array() {
        Some(items) if (1..=MAX_CHANGES).contains(&items.len()) && items.iter().all(valid) => Ok(()),
        _ => Err("must list texts as {id}, or {id, field} for a part field"),
    }
}

/// Describe the searched and the new text for command clients.
pub(crate) fn text_schema(empty: bool) -> Value {
    json!({"type":"string","minLength":usize::from(!empty),"maxLength":MAX_SEARCH_CHARS})
}

/// Accept one line of at most [`MAX_SEARCH_CHARS`] characters, empty only where `empty` allows it.
pub(crate) fn validate_text(value: &Value, empty: bool) -> Result<(), &'static str> {
    const _: () = assert!(MAX_SEARCH_CHARS == 200);
    match value.as_str() {
        Some(text) if (empty || !text.is_empty()) && valid_text(text) => Ok(()),
        _ if empty => Err("must be one line of at most 200 characters"),
        _ => Err("must be one line of 1 to 200 characters"),
    }
}

/// Whether a search can look for `text` or put it in place: one line within the length limit.
fn valid_text(text: &str) -> bool {
    text.chars().count() <= MAX_SEARCH_CHARS && !text.chars().any(char::is_control)
}

impl Address {
    fn new(id: String) -> Self {
        Self { id, field: None }
    }

    /// The addressed kind and the object's number, or `None` for another spelling.
    fn object(&self) -> Option<(Kind, u64)> {
        let prefixes = [("net-label-", Kind::NetLabels), ("label-", Kind::HierarchicalLabels), ("text-", Kind::Notes), ("component-", Kind::Fields)];
        prefixes.into_iter().find_map(|(prefix, kind)| parse_id(&self.id, prefix).map(|id| (kind, id)))
    }
}

impl Search {
    /// Read validated command parameters. Case must match unless `match_case` is false.
    fn from_params(params: &Value) -> Result<Self, CommandError> {
        let invalid = |name: &str| CommandError::InvalidParams(format!("invalid `{name}`"));
        let text = |name: &str| params[name].as_str().map(str::to_owned).ok_or_else(|| invalid(name));
        let flag = |name: &str, default| params.get(name).and_then(Value::as_bool).unwrap_or(default);
        let listed = |name: &'static str| params.get(name).cloned();
        Ok(Self {
            find: text("find")?,
            replace: text("replace")?,
            kinds: match listed("kinds") {
                Some(kinds) => serde_json::from_value(kinds).map_err(|_| invalid("kinds"))?,
                None => Kind::ALL.into(),
            },
            match_case: flag("match_case", true),
            whole: flag("whole", false),
            sheet: match params.get("sheet").and_then(Value::as_str) {
                Some(sheet) => Some(Uuid::parse_str(sheet).map_err(|_| invalid("sheet"))?),
                None => None,
            },
            items: listed("items").map(|items| serde_json::from_value(items).map_err(|_| invalid("items"))).transpose()?,
        })
    }

    /// The length in bytes of a match at the start of `text`. Without `match_case`, characters
    /// are compared by their lower-case forms, and a match ends between two characters.
    fn match_length(&self, text: &str) -> Option<usize> {
        if self.match_case {
            return text.starts_with(&self.find).then_some(self.find.len());
        }
        let mut wanted = self.find.chars().flat_map(char::to_lowercase).peekable();
        for (index, found) in text.char_indices() {
            for lower in found.to_lowercase() {
                if wanted.next() != Some(lower) {
                    return None;
                }
            }
            if wanted.peek().is_none() {
                return Some(index + found.len_utf8());
            }
        }
        None
    }

    /// `text` with every match replaced from left to right, or `None` when nothing changes.
    fn replaced(&self, text: &str) -> Option<String> {
        if self.find.is_empty() {
            return None;
        }
        if self.whole {
            return (self.match_length(text) == Some(text.len()) && self.replace != text).then(|| self.replace.clone());
        }
        let (mut rest, mut new) = (text, String::with_capacity(text.len()));
        while let Some(next) = rest.chars().next() {
            let taken = match self.match_length(rest) {
                Some(length) => {
                    new.push_str(&self.replace);
                    length
                }
                None => {
                    new.push(next);
                    next.len_utf8()
                }
            };
            rest = &rest[taken..];
        }
        (new != text).then_some(new)
    }

    /// Whether the search covers this text, given its object alone for anything but a part.
    fn covers(&self, address: &Address) -> bool {
        self.items.as_ref().is_none_or(|items| items.contains(address) || items.contains(&Address::new(address.id.clone())))
    }
}

/// Net labels and hierarchical pins both need a valid declaration when
/// replacing a bus name. Retain the attempted text for the dry-run report.
fn replacement_name(name: String, bus: bool) -> Result<String, (String, String)> {
    let invalid_bus = || bus.then(|| net_labels::bus::members(&name).err()).flatten();
    match name_refusal(&name).or_else(invalid_bus) {
        Some(refusal) => Err((name, refusal)),
        None => Ok(name),
    }
}

/// Why a label cannot take `name`, if it cannot.
fn name_refusal(name: &str) -> Option<String> {
    hierarchy::check_label_name(name)
        .is_err()
        .then(|| "A net name needs 1–200 characters, without spaces at its ends or control characters.".to_owned())
}

/// `part` with the text of one field replaced, as `part.set_fields` stores it: a typed Value is
/// parsed and stored in its usual form.
fn with_field(part: &PartInstance, field: &str, text: &str) -> Result<PartInstance, String> {
    let mut part = part.clone();
    if field == VALUE {
        crate::part_instances::fields::typed_value(&mut part, text)?;
    } else if let Some(field) = part.metadata.fields.get_mut(field) {
        text.clone_into(&mut field.value);
        part.metadata.validate()?;
    }
    Ok(part)
}

/// The text of one field of `part`.
fn field_text<'a>(part: &'a PartInstance, field: &str) -> Option<&'a str> {
    if field == VALUE { Some(&part.value) } else { part.metadata.fields.get(field).map(|field| field.value.as_str()) }
}

impl Project {
    /// Every text `search` would change, in sheet order and by kind within a sheet. A search of
    /// one sheet includes the pins of its sheet symbols, which are the hierarchical labels of the
    /// child sheets. A net label that an import repeated from a found hierarchical label is listed
    /// as following it, whatever the search covers. Refuses texts the command does not take, a
    /// listed text that does not exist, an unknown sheet and more changes than one step takes.
    pub fn text_matches(&self, search: &Search) -> Result<Vec<Match>, CommandError> {
        for (name, text) in [("Find", &search.find), ("Replace with", &search.replace)] {
            if !valid_text(text) {
                return Err(CommandError::InvalidParams(format!("{name} takes one line of at most {MAX_SEARCH_CHARS} characters.")));
            }
        }
        if let Some(sheet) = search.sheet
            && !self.sheets.iter().any(|known| known.sheet_id == sheet)
        {
            return Err(CommandError::NotFound("unknown sheet ID".into()));
        }
        self.check_addresses(search.items.iter().flatten())?;
        let too_many = || CommandError::CapExceeded("more text matches than one step can change; narrow the search".into());
        // Child sheets whose labels are pins on the searched sheet.
        let shown: BTreeSet<_> = self
            .sheets
            .iter()
            .filter(|sheet| search.sheet == Some(sheet.sheet_id))
            .flat_map(|sheet| sheet.subsheets.iter().map(|block| block.child))
            .collect();
        let mut matches: Vec<Match> = Vec::new();
        let mut parts = BTreeSet::new();
        let mut bytes = 0_usize;
        for sheet in self.sheets.iter() {
            let here = search.sheet.is_none_or(|only| only == sheet.sheet_id);
            let first = matches.len();
            let mut add = |kind, address: Address, field, old: &str, store: &dyn Fn(String) -> Result<String, (String, String)>| {
                let searched = here || kind == Kind::HierarchicalLabels && shown.contains(&sheet.sheet_id);
                if !searched || !search.kinds.contains(&kind) || !search.covers(&address) {
                    return Ok(());
                }
                let Some(new) = search.replaced(old) else { return Ok(()) };
                let (new, refusal) = match store(new) {
                    Ok(new) if new == old => return Ok(()),
                    Ok(new) => (new, None),
                    Err((new, refusal)) => (new, Some(refusal)),
                };
                bytes = bytes.saturating_add(old.len()).saturating_add(new.len());
                if matches.len() == MAX_CHANGES || bytes > MAX_CHANGED_BYTES {
                    return Err(too_many());
                }
                let (sheet, sheet_name) = (sheet.sheet_id, sheet.sheet_name.clone());
                matches.push(Match { address, kind, sheet, sheet_name, field, old: old.to_owned(), new, refusal, follows: None });
                Ok(())
            };
            for label in sheet.net_labels.iter() {
                add(Kind::NetLabels, Address::new(label.object_id()), None, &label.name, &|name| {
                    replacement_name(name, label.style == net_labels::Style::Bus)
                })?;
            }
            for label in sheet.labels.iter() {
                add(Kind::HierarchicalLabels, Address::new(format!("label-{}", label.id)), None, &label.name, &|name| {
                    replacement_name(name, label.bus)
                })?;
            }
            for note in sheet.texts.iter() {
                add(Kind::Notes, Address::new(note.object_id()), None, &note.text, &|text| {
                    let text = sheet_text::normalize(&text);
                    match sheet_text::check_text(&text) {
                        Ok(()) => Ok(text),
                        Err(refusal) => Err((text, refusal)),
                    }
                })?;
            }
            for symbol in sheet.symbols.iter() {
                // A part counts once, on the first searched sheet that holds one of its units.
                if !here || !parts.insert(symbol.component) {
                    continue;
                }
                let Some(part) = self.components.get(&symbol.component) else { continue };
                let names =
                    std::iter::once((VALUE, "Value")).chain(part.metadata.fields.iter().map(|(id, field)| (id.as_str(), field.name.as_str())));
                for (field, name) in names {
                    let address = Address { id: part.id(), field: Some(field.to_owned()) };
                    let described = Some((part.reference.clone(), name.to_owned()));
                    add(
                        Kind::Fields,
                        address,
                        described,
                        field_text(part, field).unwrap_or_default(),
                        &|text| match with_field(part, field, &text) {
                            Ok(part) => Ok(field_text(&part, field).unwrap_or_default().to_owned()),
                            Err(refusal) => Err((text, refusal)),
                        },
                    )?;
                }
            }
            if matches.len() == first || sheet.labels.iter().all(|label| label.imported_aliases.is_empty()) {
                continue;
            }
            let listed: BTreeMap<_, _> = (first..).zip(&matches[first..]).map(|(index, found)| (found.address.clone(), index)).collect();
            let repeated: BTreeMap<_, _> =
                sheet.net_labels.iter().filter(|label| label.style == net_labels::Style::Local).map(|label| (label.id, label)).collect();
            for (label, alias) in sheet.labels.iter().flat_map(|label| label.imported_aliases.iter().map(move |alias| (label, alias))) {
                let leader = Address::new(format!("label-{}", label.id));
                let (Some(&found), Some(net)) = (listed.get(&leader), repeated.get(alias).filter(|net| net.name == label.name)) else { continue };
                let address = Address::new(net.object_id());
                let place = listed.get(&address).copied();
                let follower = Match { address, kind: Kind::NetLabels, follows: Some(leader), ..matches[found].clone() };
                if let Some(index) = place {
                    matches[index] = follower;
                    continue;
                }
                bytes = bytes.saturating_add(follower.old.len()).saturating_add(follower.new.len());
                if matches.len() == MAX_CHANGES || bytes > MAX_CHANGED_BYTES {
                    return Err(too_many());
                }
                matches.push(follower);
            }
        }
        Ok(matches)
    }

    /// Refuse an address that names no object, or no field of its part.
    fn check_addresses<'a>(&self, addresses: impl Iterator<Item = &'a Address>) -> Result<(), CommandError> {
        let mut addresses = addresses.peekable();
        if addresses.peek().is_none() {
            return Ok(());
        }
        let mut known = BTreeSet::new();
        for sheet in self.sheets.iter() {
            known.extend(sheet.net_labels.iter().map(|label| (Kind::NetLabels, label.id)));
            known.extend(sheet.labels.iter().map(|label| (Kind::HierarchicalLabels, label.id)));
            known.extend(sheet.texts.iter().map(|note| (Kind::Notes, note.id)));
            known.extend(sheet.symbols.iter().map(|symbol| (Kind::Fields, symbol.component)));
        }
        for address in addresses {
            let found = address.object().filter(|object| known.contains(object)).is_some_and(|(_, id)| match &address.field {
                Some(field) => self.components.get(&id).is_some_and(|part| field_text(part, field).is_some()),
                None => true,
            });
            if !found {
                let field = address.field.as_ref().map(|field| format!(" field {field}")).unwrap_or_default();
                return Err(CommandError::NotFound(format!("no text {}{field} on the sheets", address.id)));
            }
        }
        Ok(())
    }

    /// What applying `matches` would do: which of them cannot change, also because two
    /// hierarchical labels of a sheet would get one name, and the nets that the others join or
    /// split across the whole project.
    pub fn review_replacements(&self, matches: &[Match]) -> Review {
        let mut refused: BTreeMap<_, _> = matches.iter().filter_map(|found| Some((found.address.clone(), found.refusal.clone()?))).collect();
        self.refuse_shared_names(matches, &mut refused);
        let accepted: Vec<_> = matches.iter().filter(|found| !refused.contains_key(found.chosen_by())).collect();
        let mut review = Review { refused, ..Review::default() };
        // Notes and component fields carry no names; only a power symbol's Value does.
        if accepted.iter().all(|found| found.kind == Kind::Notes || found.address.field.as_deref().is_some_and(|field| field != VALUE)) {
            return review;
        }
        let Ok(after) = self.with_replacements(&accepted) else { return review };
        for change in ConnectivityDiff::named(self, &after).changes() {
            match change {
                ConnectivityChange::Joined { net, from } => review.joined.push((net.to_owned(), from.names().map(str::to_owned).collect())),
                ConnectivityChange::Split { net, into } => review.split.push((net.to_owned(), into.names().map(str::to_owned).collect())),
                ConnectivityChange::Renamed { .. } => {}
            }
        }
        review
    }

    /// Check final electrical names and visible pin names separately, as the
    /// hierarchy validator does. A caption survives changes to the declaration.
    fn refuse_shared_names(&self, matches: &[Match], refused: &mut BTreeMap<Address, String>) {
        let renamed: BTreeMap<_, _> = matches
            .iter()
            .filter(|found| found.kind == Kind::HierarchicalLabels && found.refusal.is_none())
            .filter_map(|found| Some((parse_id(&found.address.id, "label-")?, found)))
            .collect();
        if renamed.is_empty() {
            return;
        }
        for sheet in self.sheets.iter() {
            let mut named = BTreeMap::<&str, Vec<u64>>::new();
            let mut visible = BTreeMap::<&str, Vec<u64>>::new();
            for label in sheet.labels.iter() {
                let name = renamed.get(&label.id).map_or(label.name.as_str(), |found| found.new.as_str());
                named.entry(name).or_default().push(label.id);
                visible.entry(label.bus_caption.as_deref().unwrap_or(name)).or_default().push(label.id);
            }
            for (name, labels) in named.iter().chain(&visible).filter(|(_, labels)| labels.len() > 1) {
                for found in labels.iter().filter_map(|id| renamed.get(id)) {
                    refused.insert(found.address.clone(), format!("Two hierarchical labels on {} would be named {name}.", sheet.sheet_name));
                }
            }
        }
    }

    /// A copy with exactly the new texts of `matches` in place and its nets not yet computed. The
    /// net labels that follow a hierarchical label are matches of their own. Refuses a field text
    /// that its part cannot hold.
    fn with_replacements(&self, matches: &[&Match]) -> Result<Self, CommandError> {
        let mut names = BTreeMap::new();
        let mut next = self.clone();
        for found in matches {
            let Some((kind, id)) = found.address.object() else { continue };
            if kind != Kind::Fields {
                names.insert((kind, id), found.new.as_str());
                continue;
            }
            let Some(field) = &found.address.field else { continue };
            if let Some(part) = Arc::make_mut(&mut next.components).get_mut(&id) {
                *part = with_field(part, field, &found.new).map_err(|error| CommandError::InvalidParams(format!("{}: {error}", found.address.id)))?;
            }
        }
        for index in 0..self.sheets.len() {
            let sheet = &self.sheets[index];
            let target = &mut Arc::make_mut(&mut next.sheets)[index];
            if sheet.net_labels.iter().any(|label| names.contains_key(&(Kind::NetLabels, label.id))) {
                for label in Arc::make_mut(&mut target.net_labels) {
                    if let Some(name) = names.get(&(Kind::NetLabels, label.id)) {
                        (*name).clone_into(&mut label.name);
                    }
                }
            }
            if sheet.labels.iter().any(|label| names.contains_key(&(Kind::HierarchicalLabels, label.id))) {
                for label in Arc::make_mut(&mut target.labels) {
                    if let Some(name) = names.get(&(Kind::HierarchicalLabels, label.id)) {
                        (*name).clone_into(&mut label.name);
                    }
                }
            }
            if sheet.texts.iter().any(|note| names.contains_key(&(Kind::Notes, note.id))) {
                for note in Arc::make_mut(&mut target.texts) {
                    if let Some(text) = names.get(&(Kind::Notes, note.id)) {
                        (*text).clone_into(&mut note.text);
                    }
                }
            }
            target.connectivity = Arc::default();
        }
        next.named_graph = Arc::default();
        Ok(next)
    }
}

impl Match {
    /// One row of the reply's `changes`.
    fn report(&self, refusal: Option<&String>) -> Value {
        let mut row = json!({"id":self.address.id,"kind":self.kind,"sheet":self.sheet,"sheet_name":self.sheet_name,"old":self.old,"new":self.new});
        if let (Some(id), Some((reference, name))) = (&self.address.field, &self.field) {
            row["field"] = json!(id);
            row["field_name"] = json!(name);
            row["reference"] = json!(reference);
        }
        if let Some(label) = &self.follows {
            row["follows"] = json!(label.id);
        }
        if let Some(refusal) = refusal {
            row["refusal"] = json!(refusal);
        }
        row
    }
}

/// Joined or split nets with their total, each naming at most [`MAX_LISTED_NAMES`] nets.
fn nets_report(nets: &[(String, Vec<String>)], list: &str) -> Value {
    let rows: Vec<_> = nets
        .iter()
        .take(MAX_LISTED_NETS)
        .map(|(net, names)| {
            let mut row = json!({"net":net,"count":names.len()});
            row[list] = json!(&names[..names.len().min(MAX_LISTED_NAMES)]);
            row
        })
        .collect();
    json!({"count":nets.len(),"nets":rows})
}

impl Session {
    /// Replace the found texts in one undo step, or list what would change with `dry_run`. One
    /// text that cannot change refuses the whole edit; a dry run lists it with its `refusal`
    /// instead. The candidate passes the checks and the native encoder of a commit first, so a
    /// refusal leaves project, revision and history unchanged. A search that finds nothing
    /// changes nothing. The reply has the changes and the joined and split nets under
    /// `text_replacement`.
    pub(crate) fn replace_text(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.authorize_command(REPLACE_TEXT)?;
        self.refuse_stale(REPLACE_TEXT, params)?;
        self.validate_project_command(REPLACE_TEXT, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let matches = project.text_matches(&Search::from_params(params)?)?;
        let review = project.review_replacements(&matches);
        let dry_run = params["dry_run"].as_bool() == Some(true);
        let refused = matches.iter().find_map(|found| Some((found, review.refused.get(&found.address)?)));
        if let Some((found, refusal)) = refused
            && !dry_run
        {
            return Err(CommandError::InvalidParams(format!("{}: {refusal}", found.address.id)));
        }
        if refused.is_none() && !matches.is_empty() {
            let candidate = project.with_replacements(&matches.iter().collect::<Vec<_>>())?;
            candidate.validate_hierarchy().map_err(CommandError::InvalidParams)?;
            let prepared = self.prepare_change(candidate)?;
            crate::persistence::encode_documents(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
            if !dry_run {
                self.publish(prepared);
                self.report_committed(REPLACE_TEXT, params);
            }
        }
        let changes: Vec<_> = matches.iter().map(|found| found.report(review.refused.get(&found.address))).collect();
        let mut reply = json!({"revision":self.revision,"text_replacement":{"changes":changes,
            "joined":nets_report(&review.joined, "from"),"split":nets_report(&review.split, "into")}});
        if dry_run {
            reply["dry_run"] = json!(true);
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests;
