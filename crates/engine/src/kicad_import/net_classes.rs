//! Import a KiCad project's named net classes and the nets assigned to them.
//!
//! KiCad gives a net every class its assignments and patterns name, orders them by priority and
//! takes each value from the first that sets it, falling back to `Default`. Native classes on
//! one net have no order: the largest clearance wins and differing preferred sizes conflict. A
//! net therefore keeps its separate classes only when both readings agree, and otherwise gets
//! one combined class holding the values KiCad uses.
//!
//! The file layout and the rules above come from KiCad 10.0.8, run as a program on boards
//! written for this.

mod patterns;
#[cfg(test)]
mod tests;

use super::{Report, exact_mm};
use crate::board::rules::Values;
use crate::net_classes::{Catalog, Definition, MAX_CLASSES, Property, Rules, validate_name};
use crate::nets::{Anchor, ClassBinding, MAX_RECORDS};
use crate::{CommandError, Project};
use patterns::Pattern;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

/// The class whose values become the board defaults.
const DEFAULT: &str = "Default";

/// The class values with a native counterpart. KiCad's sizes are the ones it routes with, not
/// limits, so they become preferences.
const FIELDS: [(&str, &str, Property); 4] = [
    ("clearance", "clearance", Property::ClearanceNm),
    ("track_width", "track width", Property::PreferredTrackWidthNm),
    ("via_diameter", "via diameter", Property::PreferredViaDiameterNm),
    ("via_drill", "via drill", Property::PreferredViaDrillNm),
];

/// Class values with no native counterpart on a net class.
const UNSUPPORTED: [&str; 5] = ["diff_pair_width", "diff_pair_gap", "diff_pair_via_gap", "microvia_diameter", "microvia_drill"];

/// The most steps one import takes to read the patterns and test the net names against them, so a
/// crafted project file can't hold it. Testing costs [`Pattern::cost`] for each character: five
/// hundred 40-character patterns on 2,000 nets with 12-character names stay below it.
const MAX_STEPS: usize = 1_000_000_000;

/// What reading each name, wildcard or expression of a pattern counts as.
const READ_STEPS: usize = 1_000;

/// The oldest `net_settings` version that orders classes by their `priority`. Earlier files
/// use the order the classes are written in.
const PRIORITY_VERSION: u64 = 4;

/// The last `net_settings` version that lists a class's nets inside the class.
const NET_LIST_VERSION: u64 = 2;

/// One named class as the project file gives it.
struct Class {
    /// Position among the classes of one net: the lowest comes first, then by name.
    rank: i64,
    /// The values the class sets, before the board's limits apply.
    rules: Rules,
}

/// Classes by name, which is how KiCad's assignments refer to them.
type Classes<'a> = BTreeMap<&'a str, Class>;

/// Create the native classes in `project` and, when its board is imported, assign them.
///
/// `nets` maps each KiCad net name on the board to a pad of that net; `None` means there is no
/// board, so the classes are created and the assignments reported. Call it once the board's
/// default rules and copper are final. `zones` holds a pad of each net a copper zone still has to
/// be saved on: when the project can't hold those nets and the assigned ones, the assignments are
/// left out. IDs depend on the project and the class name, so other edits to the source keep them
/// (#1110). Whatever can't be carried over is named in `report`, and never fails the import.
pub(super) fn import(
    project: &mut Project,
    settings: &Value,
    nets: Option<&BTreeMap<&str, Anchor>>,
    zones: BTreeSet<Anchor>,
    report: &mut Report,
) -> Result<(), CommandError> {
    let settings = &settings["net_settings"];
    let board = project.board_target().and_then(|target| project.board_view(target)).map(|view| view.effective_rules().values);
    let limits = board.as_ref();
    let classes = read_classes(settings, board.as_ref(), report);
    if classes.is_empty() {
        return Ok(());
    }
    let mut definitions = Vec::with_capacity(classes.len());
    let mut ids = BTreeMap::new();
    for (&name, class) in &classes {
        let id = class_id(project, &[name])?;
        ids.insert(name, id);
        let rules = within_limits(&class.rules, limits);
        if class.rules.keys().any(|property| !rules.contains_key(property)) {
            report.note(&format!("KiCad net class {name:?}: via size left out, as no via the board allows has room for its drill"));
        }
        definitions.push(definition(id, name.to_owned(), rules));
    }
    let mut candidate = crate::nets::promotion_project(project)?;
    let mut bindings = BTreeMap::new();
    if let Some(nets) = nets {
        let assigned = assignments(settings, &classes, nets, MAX_STEPS, report);
        let nets = saved_nets(&mut candidate, nets, assigned, zones, MAX_RECORDS, report);
        let mut combined = BTreeMap::new();
        for (net, names) in nets {
            let ordered = in_priority_order(&names, &classes);
            let bound: Vec<Uuid> = if agrees(&ordered, limits) {
                names.iter().filter_map(|name| ids.get(name).copied()).collect()
            } else if let Some(&id) = combined.get(&names) {
                vec![id]
            } else if definitions.len() < MAX_CLASSES {
                let ordered_names: Vec<_> = ordered.iter().map(|(name, _)| *name).collect();
                let id = class_id(project, &ordered_names)?;
                let title = super::symbols::clip(&ordered_names.join(" + "), 200).unwrap_or_else(|| "Combined".into());
                report.note(&format!("nets in several KiCad net classes given one combined class {title:?} with the values KiCad uses"));
                definitions.push(definition(id, title, within_limits(&effective(&ordered), limits)));
                combined.insert(names, id);
                vec![id]
            } else {
                report.note(&format!(
                    "net in several KiCad net classes keeps them separate, because a project holds at most {MAX_CLASSES}: the largest clearance applies and their routing sizes can conflict"
                ));
                names.iter().filter_map(|name| ids.get(name).copied()).collect()
            };
            bindings.insert(net, bound);
        }
    } else if has_assignments(settings) {
        report.note("KiCad net class assignments left out: they name the nets of a board, and the project has no imported board");
    }
    definitions.sort_by_key(|class| class.id);
    let mut catalog = Catalog { definitions, ..Catalog::default() };
    catalog.format = catalog.content_format().into();
    catalog.validate().map_err(CommandError::InvalidParams)?;
    candidate.net_classes = Arc::new(catalog);
    if !bindings.is_empty() {
        let count = bindings.len();
        let previous = candidate.net_registry.clone();
        let mut registry = (*previous).clone();
        for record in Arc::make_mut(&mut registry.records) {
            if let Some(classes) = bindings.remove(&record.id) {
                record.class_bindings = classes.into_iter().map(|class| ClassBinding { class, origin: record.id }).collect();
                record.class_bindings.sort();
            }
        }
        candidate.net_registry = Arc::new(registry);
        if let Err(reason) = candidate.net_registry.validate(&candidate) {
            report.add(&format!("KiCad net class assignments left out: {reason}"), count);
            candidate.net_registry = previous;
        }
    }
    *project = candidate;
    Ok(())
}

/// A first revision of a class with only dimensional rules.
fn definition(id: Uuid, name: String, rules: Rules) -> Definition {
    Definition { id, revision: 1, name, rules, authored_intent: Default::default(), clearance_to: Default::default(), thermal: Default::default() }
}

/// The ID of the class made from the KiCad classes `names`, in the order that decides its values.
fn class_id(project: &Project, names: &[&str]) -> Result<Uuid, CommandError> {
    let id = project.id();
    let mut seed: Vec<&[u8]> = [b"kicad-net-class".as_slice(), id.as_bytes()].into();
    seed.extend(names.iter().map(|name| name.as_bytes()));
    let _ids = crate::id_entropy::SeededScope::new(&seed);
    crate::fresh_id()
}

/// A source text as the report quotes it, cut to the native name limit.
fn shown(text: &str) -> String {
    text.chars().take(200).collect()
}

/// Whether the project assigns any net to a class.
fn has_assignments(settings: &Value) -> bool {
    settings["netclass_assignments"].as_object().is_some_and(|items| !items.is_empty())
        || settings["netclass_patterns"].as_array().is_some_and(|items| !items.is_empty())
        || version(settings) <= NET_LIST_VERSION
            && class_entries(settings).any(|(_, entry)| entry["nets"].as_array().is_some_and(|nets| !nets.is_empty()))
}

/// Every written class but `Default`, with its name.
fn class_entries(settings: &Value) -> impl Iterator<Item = (&str, &Value)> {
    settings["classes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| Some((entry["name"].as_str()?, entry)))
        .filter(|(name, _)| *name != DEFAULT)
}

/// The `net_settings` format version. A file that gives none is read as the current one.
fn version(settings: &Value) -> u64 {
    settings["meta"]["version"].as_u64().unwrap_or(PRIORITY_VERSION)
}

/// Read the named classes, reporting each class or value the native catalog can't hold and each
/// clearance the native `board` default overrides. The last of two classes with one name counts.
fn read_classes<'a>(settings: &'a Value, board: Option<&Values>, report: &mut Report) -> Classes<'a> {
    let written_order = version(settings) < PRIORITY_VERSION;
    let mut classes = Classes::new();
    let mut unsupported = 0;
    let last: BTreeMap<_, _> = class_entries(settings).enumerate().map(|(index, (name, entry))| (name, (index, entry))).collect();
    for (name, (index, entry)) in last {
        if let Err(reason) = validate_name(name) {
            report.note(&format!("KiCad net class {:?} left out: {reason}", shown(name)));
            continue;
        }
        if classes.len() == MAX_CLASSES {
            report.note(&format!("KiCad net class {name:?} left out: a project holds at most {MAX_CLASSES} classes"));
            continue;
        }
        let mut rules = Rules::new();
        for (field, label, property) in FIELDS {
            if entry[field].is_null() {
                continue;
            }
            let (min, max) = property.range();
            match entry[field].as_f64().map(|mm| (mm * 1_000_000.).round()).filter(|nm| (min as f64..=max as f64).contains(nm)) {
                Some(nm) => {
                    rules.insert(property, nm as i64);
                }
                None => report.note(&format!("KiCad net class {name:?}: {label} outside native limits left out")),
            }
        }
        if let (Some(&own), Some(board)) = (rules.get(&Property::ClearanceNm), board)
            && own < board.clearance_nm
        {
            report.note(&format!(
                "KiCad net class {name:?}: its {} mm clearance is below the board default, so its nets keep {} mm",
                exact_mm(own),
                exact_mm(board.clearance_nm)
            ));
        }
        if UNSUPPORTED.iter().any(|field| !entry[*field].is_null()) {
            unsupported += 1;
        }
        // KiCad 10 ranks a class without a priority as -1.
        let rank = if written_order { index as i64 } else { entry["priority"].as_i64().unwrap_or(-1) };
        classes.insert(name, Class { rank, rules });
    }
    report.add("KiCad net class differential-pair and microvia sizes left out", unsupported);
    classes
}

/// The classes each net of the board belongs to, by KiCad net name. Patterns that would take the
/// work past `limit` steps cover only the names they spell out. Their classes are named in
/// `report`, and so is every pattern that isn't fully read.
fn assignments<'a>(
    settings: &'a Value,
    classes: &Classes<'a>,
    nets: &BTreeMap<&'a str, Anchor>,
    limit: usize,
    report: &mut Report,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut assigned = BTreeMap::<&str, BTreeSet<&str>>::new();
    let known = |name: &str| classes.get_key_value(name).map(|(&name, _)| name);
    let mut assign = |net: &str, class: &'a str| {
        if let Some((&net, _)) = nets.get_key_value(net) {
            assigned.entry(net).or_default().insert(class);
        }
    };
    for (net, value) in settings["netclass_assignments"].as_object().into_iter().flatten() {
        // One class was written as plain text before a net could have several.
        let listed = value.as_array().into_iter().flatten().chain(value.is_string().then_some(value));
        for class in listed.filter_map(Value::as_str).filter_map(known) {
            assign(net.as_str(), class);
        }
    }
    if version(settings) <= NET_LIST_VERSION {
        for (class, entry) in class_entries(settings) {
            let Some(class) = known(class) else { continue };
            for net in entry["nets"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                assign(net, class);
            }
        }
    }
    let characters: usize = nets.keys().map(|net| net.chars().count() + 1).sum();
    let mut steps = 0usize;
    for entry in settings["netclass_patterns"].as_array().into_iter().flatten() {
        let (Some(class), Some(text)) = (entry["netclass"].as_str().and_then(known), entry["pattern"].as_str()) else { continue };
        let too_many = format!("KiCad net class {class:?}: patterns left out because the project has too many to compare with its nets");
        if steps > limit && !Pattern::is_plain(text) {
            report.note(&too_many);
            continue;
        }
        let pattern = Pattern::read(text);
        steps = steps.saturating_add(pattern.size().saturating_mul(READ_STEPS));
        for name in &pattern.names {
            assign(name, class);
        }
        if pattern.cost() > 0 {
            let tested = steps.saturating_add(pattern.cost().saturating_mul(characters));
            if tested > limit {
                // A smaller pattern after this one may still fit.
                report.note(&too_many);
            } else {
                steps = tested;
                for &net in nets.keys().filter(|net| pattern.covers(net)) {
                    assign(net, class);
                }
            }
        }
        // A net found another way says nothing about the nets the unread part covers.
        if pattern.unread {
            report.note(&format!(
                "KiCad net class {class:?}: pattern {:?} uses an expression the import can't read, so nets may be missing from the class",
                shown(text)
            ));
        }
    }
    assigned
}

/// Whether `project` can hold at most `limit` saved nets once those of `anchors` are saved. Only a
/// project that may not is tried out, because several anchors can share one net.
fn has_room(project: &Project, anchors: BTreeSet<Anchor>, limit: usize) -> bool {
    if project.net_registry.records.len() + anchors.len() <= limit {
        return true;
    }
    let mut trial = project.clone();
    trial.promote_imported_net_anchors(anchors).is_ok() && trial.net_registry.records.len() <= limit
}

/// Give every assigned net a saved identity in `project` and return the classes by that
/// identity. A lone pad on an unnamed net has none and is counted in `report`. When these and the
/// nets in `zones` come to more than the `limit` a project holds, `report` says why and no net is
/// returned.
fn saved_nets<'a>(
    project: &mut Project,
    nets: &BTreeMap<&'a str, Anchor>,
    assigned: BTreeMap<&'a str, BTreeSet<&'a str>>,
    zones: BTreeSet<Anchor>,
    limit: usize,
    report: &mut Report,
) -> BTreeMap<Uuid, BTreeSet<&'a str>> {
    let anchors: BTreeSet<_> = assigned.keys().filter_map(|net| nets.get(net).cloned()).collect();
    if anchors.is_empty() {
        return BTreeMap::new();
    }
    if !has_room(project, zones.into_iter().chain(anchors.iter().cloned()).collect(), limit) {
        report.add(
            &format!(
                "KiCad net class assignments left out: with the nets of the copper zones they need more than the {limit} saved nets a project holds"
            ),
            assigned.len(),
        );
        return BTreeMap::new();
    }
    let saved = match project.promote_imported_net_anchors(anchors) {
        Ok(saved) => saved,
        Err(error) => {
            report.add(&format!("KiCad net class assignments left out: {error}"), assigned.len());
            return BTreeMap::new();
        }
    };
    let mut result = BTreeMap::<Uuid, BTreeSet<&str>>::new();
    let mut lone = 0;
    for (net, classes) in assigned {
        match nets.get(net).and_then(|anchor| saved.get(anchor)) {
            Some(&id) => result.entry(id).or_default().extend(classes),
            None => lone += 1,
        }
    }
    report.add("KiCad net class left out on a net with a single unnamed pad", lone);
    result
}

/// The classes `names`, first to last as KiCad reads their values.
fn in_priority_order<'a, 'c>(names: &BTreeSet<&'a str>, classes: &'c Classes<'a>) -> Vec<(&'a str, &'c Class)> {
    let mut ordered: Vec<_> = names.iter().filter_map(|name| Some((*name, classes.get(name)?))).collect();
    // The names are already sorted, and the sort keeps that order within one rank.
    ordered.sort_by_key(|(_, class)| class.rank);
    ordered
}

/// The values KiCad uses for a net in `ordered` classes: each from the first class that sets it.
fn effective(ordered: &[(&str, &Class)]) -> Rules {
    let mut rules = Rules::new();
    for (_, class) in ordered {
        for (&property, &value) in &class.rules {
            rules.entry(property).or_insert(value);
        }
    }
    rules
}

/// Whether giving a net all of `ordered` as separate native classes means what KiCad means.
fn agrees(ordered: &[(&str, &Class)], limits: Option<&Values>) -> bool {
    let mut together = Rules::new();
    for (_, class) in ordered {
        for (property, value) in within_limits(&class.rules, limits) {
            let previous = together.insert(property, value);
            match previous {
                Some(previous) if property == Property::ClearanceNm => {
                    together.insert(property, value.max(previous));
                }
                Some(previous) if previous != value => return false,
                _ => {}
            }
        }
    }
    let mut wanted = within_limits(&effective(ordered), limits);
    // Clearances below the board default make no difference.
    for rules in [&mut together, &mut wanted] {
        if let Some(clearance) = rules.get_mut(&Property::ClearanceNm) {
            *clearance = (*clearance).max(limits.map_or(0, |limits| limits.clearance_nm));
        }
    }
    together == wanted
}

/// Raise preferred sizes to the board's minimums, as the board defaults are, and complete the via
/// pair when the board's own preferred size no longer fits the class's. A drill too large for any
/// via the board allows leaves the via sizes to the board. The clearance stays as written, since
/// the board default applies beside it. Without a board, sizes stay as written too, except that a
/// via is kept larger than its own drill.
fn within_limits(rules: &Rules, limits: Option<&Values>) -> Rules {
    let mut native = rules.clone();
    let Some(limits) = limits else {
        if let (Some(&drill), Some(diameter)) = (rules.get(&Property::PreferredViaDrillNm), native.get_mut(&Property::PreferredViaDiameterNm)) {
            *diameter = (*diameter).max(drill + 1);
        }
        return native;
    };
    if let Some(width) = native.get_mut(&Property::PreferredTrackWidthNm) {
        *width = (*width).max(limits.min_track_width_nm);
    }
    let own_diameter = rules.get(&Property::PreferredViaDiameterNm).copied();
    let own_drill = rules.get(&Property::PreferredViaDrillNm).copied();
    if own_diameter.is_some() || own_drill.is_some() {
        let drill = own_drill.unwrap_or(limits.preferred_via_drill_nm).max(limits.min_via_drill_nm);
        let diameter = own_diameter
            .unwrap_or(limits.preferred_via_diameter_nm)
            .max(limits.min_via_diameter_nm)
            .max(drill + (2 * limits.min_annular_ring_nm).max(1));
        if diameter > Property::PreferredViaDiameterNm.range().1 {
            native.remove(&Property::PreferredViaDrillNm);
            native.remove(&Property::PreferredViaDiameterNm);
            return native;
        }
        if own_drill.is_some() {
            native.insert(Property::PreferredViaDrillNm, drill);
        }
        if own_diameter.is_some() || diameter != limits.preferred_via_diameter_nm {
            native.insert(Property::PreferredViaDiameterNm, diameter);
        }
    }
    native
}
