//! Standalone reusable schematic blocks. Each saved `.pcblock` document (`pcbcraft-block/1`)
//! carries the native schematic documents and pinned definitions needed offline. Insertion creates
//! independent editable schematic objects with fresh identities and isolated local nets while
//! retaining exposed hierarchical interfaces.
use super::{Fragment, IntentScope, PasteOptions, allocate, hierarchy_objects, invalid, validate_candidate};
use crate::{CommandError, Project, Session, SheetTarget, hierarchy::SheetSymbol, schematic::Point, selection::Selection, sheets::SchematicSheet};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

/// Capture a sheet or selection as a portable `.pcblock` document without editing the project.
pub const CAPTURE: &str = "schematic.capture_block";
/// Preview or insert a `.pcblock` document with fresh identities and isolated local net names.
pub const INSERT: &str = "schematic.insert_block";
/// Versioned envelope format for standalone `.pcblock` files.
pub const FORMAT: &str = "pcbcraft-block/1";
/// File extension for saved reusable schematic blocks.
pub const FILE_EXTENSION: &str = "pcblock";

/// Self-contained versioned `.pcblock` document wrapping native schematic-only project documents.
#[derive(Serialize)]
struct BlockDocument {
    format: String,
    id: Uuid,
    revision: NonZeroU32,
    name: String,
    root_sheet: Uuid,
    anchor: Point,
    documents: BTreeMap<String, String>,
}

/// Reject duplicate document paths rather than silently taking the last entry.
fn unique_documents<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error> {
    struct Documents;
    impl<'de> serde::de::Visitor<'de> for Documents {
        type Value = BTreeMap<String, String>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of unique document paths")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            use serde::de::Error as _;
            let mut documents = BTreeMap::new();
            while let Some((path, text)) = map.next_entry::<String, String>()? {
                if documents.insert(path, text).is_some() {
                    return Err(A::Error::custom("duplicate document path"));
                }
            }
            Ok(documents)
        }
    }
    deserializer.deserialize_map(Documents)
}

impl<'de> Deserialize<'de> for BlockDocument {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(transparent)]
        struct UniqueDocuments(#[serde(deserialize_with = "unique_documents")] BTreeMap<String, String>);

        struct BlockVisitor;
        impl<'de> serde::de::Visitor<'de> for BlockVisitor {
            type Value = BlockDocument;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a .pcblock JSON object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                use serde::de::Error as _;
                let mut format = None;
                let mut id = None;
                let mut revision = None;
                let mut name = None;
                let mut root_sheet = None;
                let mut anchor = None;
                let mut documents = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "format" if format.is_none() => format = Some(map.next_value()?),
                        "id" if id.is_none() => id = Some(map.next_value()?),
                        "revision" if revision.is_none() => revision = Some(map.next_value()?),
                        "name" if name.is_none() => name = Some(map.next_value()?),
                        "root_sheet" if root_sheet.is_none() => root_sheet = Some(map.next_value()?),
                        "anchor" if anchor.is_none() => anchor = Some(map.next_value()?),
                        "documents" if documents.is_none() => documents = Some(map.next_value::<UniqueDocuments>()?.0),
                        _ => return Err(A::Error::custom("unknown or duplicate reusable block field")),
                    }
                }
                Ok(BlockDocument {
                    format: format.ok_or_else(|| A::Error::missing_field("format"))?,
                    id: id.ok_or_else(|| A::Error::missing_field("id"))?,
                    revision: revision.ok_or_else(|| A::Error::missing_field("revision"))?,
                    name: name.ok_or_else(|| A::Error::missing_field("name"))?,
                    root_sheet: root_sheet.ok_or_else(|| A::Error::missing_field("root_sheet"))?,
                    anchor: anchor.ok_or_else(|| A::Error::missing_field("anchor"))?,
                    documents: documents.ok_or_else(|| A::Error::missing_field("documents"))?,
                })
            }
        }
        deserializer.deserialize_map(BlockVisitor)
    }
}

/// Wrap a captured sheet or exposed selected interface in a parent sheet symbol. This gives
/// each insertion its own child and pin identities without changing the interface names.
fn wrap(fragment: &mut Fragment) -> Result<(), CommandError> {
    let project = Arc::make_mut(&mut fragment.project);
    if project.sheets.len() >= crate::sheets::MAX_SHEETS {
        return Err(CommandError::CapExceeded("block exceeds the 64-sheet limit".into()));
    }
    let child = project.sheet_target().id();
    let mut cursor = project.allocation_high_water().checked_add(1).ok_or_else(|| invalid("block exhausts object IDs"))?;
    let mut root = SchematicSheet::empty(crate::fresh_id()?, "Block container".into());
    let name = (0..=project.sheets.len())
        .map(|index| format!("Block container {index}"))
        .find(|name| !project.sheets.iter().any(|sheet| sheet.sheet_name.eq_ignore_ascii_case(name)))
        .ok_or_else(|| invalid("no available block container name"))?;
    root.sheet_name = name;
    if project.has_sheet_occurrences() {
        root.occurrence_id = Some(crate::fresh_id()?);
    }
    let origin = Point { x_nm: 0, y_nm: 0 };
    root.subsheets = Arc::new(vec![SheetSymbol { id: allocate(&mut cursor)?, child, at: origin, size: None }]);
    Arc::make_mut(&mut project.sheets).insert(0, root);
    project.sheet_index = 0;
    project.numeric_id_high_water = Some(cursor - 1);
    fragment.anchor = origin;
    Ok(())
}

/// Capture the selected content or an entire closed sheet subtree without a board owner.
/// Reject partial packages rather than duplicating a subset of their placed units.
fn capture(project: &Project, params: &Value) -> Result<Fragment, CommandError> {
    let mut fragment = if let Some(items) = params.get("items") {
        let items = Selection::parse(items).ok_or_else(|| invalid("invalid block selection"))?;
        let objects = hierarchy_objects(params.get("objects")).ok_or_else(|| invalid("invalid block hierarchy selection"))?;
        Fragment::capture_with_hierarchy(project, &items, &objects, false)?
    } else {
        if params.get("objects").is_some() {
            return Err(invalid("pass items alongside a hierarchy object selection"));
        }
        let descendants = super::hierarchy::descendants(project, &project.subsheets)?;
        let mut sheets = vec![project.sheets[project.sheet_index].clone()];
        sheets.extend(project.sheets.iter().filter(|sheet| descendants.contains(&sheet.sheet_id)).cloned());
        let cursor = project.allocation_high_water().checked_add(1).ok_or_else(|| invalid("block exhausts object IDs"))?;
        Fragment::captured(project, sheets, cursor, false, IntentScope::CapturedParts)?
    };
    if project.units.iter().any(|(unit, _)| fragment.project.components.contains_key(&unit.0) && !fragment.project.units.contains_key(unit)) {
        return Err(invalid("a reusable block must include all placed units of each captured part"));
    }
    if params.get("items").is_none() || !fragment.project.labels.is_empty() {
        wrap(&mut fragment)?;
    }
    Ok(fragment)
}

impl BlockDocument {
    /// Encode the block as bounded UTF-8 `.pcblock` JSON, with no source path or board state.
    fn encode(name: String, mut fragment: Fragment) -> Result<String, CommandError> {
        let id = crate::fresh_id()?;
        let project = Arc::make_mut(&mut fragment.project);
        project.id = id;
        project.name = name.clone();
        project.circuit_use = None;
        for sheet in Arc::make_mut(&mut project.sheets) {
            sheet.occurrence_id = None;
        }
        let documents = crate::persistence::encode_documents(fragment.project.clone())
            .map_err(invalid)?
            .into_iter()
            .map(|(path, bytes)| String::from_utf8(bytes).map(|text| (path, text)).map_err(invalid))
            .collect::<Result<_, _>>()?;
        let block = Self {
            format: FORMAT.into(),
            id,
            revision: NonZeroU32::MIN,
            name,
            root_sheet: fragment.project.sheet_target().id(),
            anchor: fragment.anchor,
            documents,
        };
        let text = serde_json::to_string(&block).map_err(invalid)?;
        if text.len() > super::MAX_BYTES {
            return Err(invalid("block exceeds the 8 MiB limit"));
        }
        Ok(text)
    }

    /// Validate the `.pcblock` envelope and embedded native documents before any placement or ID allocation.
    fn decode(text: &str) -> Result<(Uuid, NonZeroU32, String, Fragment), CommandError> {
        if text.len() > super::MAX_BYTES {
            return Err(invalid("block exceeds the 8 MiB limit"));
        }
        let block: Self = serde_json::from_str(text).map_err(|_| invalid("invalid reusable block document"))?;
        if block.format != FORMAT || block.id.is_nil() || block.root_sheet.is_nil() || !crate::wire::valid_point(&block.anchor) {
            return Err(invalid("unsupported reusable block format or invalid block identity or anchor"));
        }
        if crate::name_param(&json!({"name": block.name}))? != block.name {
            return Err(invalid("block name is not canonical"));
        }
        let documents = block.documents.into_iter().map(|(path, text)| (path, text.into_bytes())).collect();
        let project = crate::persistence::decode_documents(&documents).map_err(invalid)?;
        let root =
            project.for_sheet(SheetTarget { project: project.id(), sheet: block.root_sheet }).ok_or_else(|| invalid("block root sheet is absent"))?;
        if !root.labels.is_empty() {
            return Err(invalid("block interfaces require a containing sheet symbol"));
        }
        if !root.output_recipes.is_empty()
            || !root.assembly_profiles.is_empty()
            || !root.assembly_variants.is_empty()
            || !root.net_classes.definitions.is_empty()
            || !root.parameters.is_empty()
            || !root.lifecycle.is_empty()
            || !root.net_registry.records.is_empty()
            || !root.asset_payloads.is_empty()
            || root.layout_root().is_some_and(|root| root != ".")
        {
            return Err(invalid("reusable block cannot carry board, project metadata, project assets, net registry or lifecycle state"));
        }
        let fragment = Fragment { project: Arc::new(root), anchor: block.anchor, cut_sheets: false };
        fragment.validate_scope(fragment.has_hierarchy())?;
        Ok((block.id, block.revision, block.name, fragment))
    }
}

/// Union-find root lookup with path halving for grouping overlapping same-prefix buses.
fn find_root(parents: &mut [usize], mut index: usize) -> usize {
    while parents[index] != index {
        parents[index] = parents[parents[index]];
        index = parents[index];
    }
    index
}

/// Reserve authored names before allocating new ones. Keep a local name when it joins a
/// copied global label, power terminal or hierarchical port by name on the same sheet.
/// Vector bus labels without anchored members isolate their prefix (`D[0..7]` -> `D~1_[0..7]`)
/// together with their same-sheet local member labels (`D0` -> `D~1_0`) so bus grammar and
/// member lookup stay intact across insertions. Buses sharing any member with an anchored bus
/// keep their authored bus and member names while disjoint purely local buses still isolate.
fn isolate_local_names(fragment: &mut Fragment, destination: &Project) {
    let project = Arc::make_mut(&mut fragment.project);
    let mut reserved: HashSet<String> = destination
        .sheets
        .iter()
        .chain(project.sheets.iter())
        .flat_map(|sheet| {
            sheet
                .net_labels
                .iter()
                .flat_map(|label| {
                    let members = (label.style == crate::net_labels::Style::Bus)
                        .then(|| crate::net_labels::bus::members(&label.name).ok())
                        .flatten()
                        .unwrap_or_default();
                    std::iter::once(label.name.clone()).chain(members)
                })
                .chain(sheet.labels.iter().map(|label| label.name.clone()))
        })
        .chain(
            destination
                .components
                .values()
                .chain(project.components.values())
                .filter(|part| part.definition.power_terminal().is_some())
                .map(|part| part.value.clone()),
        )
        .collect();
    let retained: Vec<HashSet<String>> = project
        .sheets
        .iter()
        .map(|sheet| {
            sheet
                .net_labels
                .iter()
                .filter(|label| label.style.global())
                .map(|label| label.name.clone())
                .chain(sheet.labels.iter().map(|label| label.name.clone()))
                .chain(sheet.symbols.iter().filter_map(|symbol| {
                    let number = symbol.definition.power_terminal()?;
                    symbol.unit_definition().pin_index(number)?;
                    project.components.get(&symbol.component).map(|component| component.value().to_owned())
                }))
                .collect()
        })
        .collect();
    let mut next_suffix: HashMap<String, usize> = HashMap::new();
    let mut next_bus_suffix: HashMap<String, usize> = HashMap::new();
    for (sheet, mut anchors) in Arc::make_mut(&mut project.sheets).iter_mut().zip(retained) {
        let mut renamed: HashMap<String, String> = HashMap::new();
        let mut bus_groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, label) in sheet.net_labels.iter().enumerate() {
            if label.style == crate::net_labels::Style::Bus
                && let Some((prefix, _)) = label.name.split_once('[')
            {
                bus_groups.entry(prefix.to_owned()).or_default().push(index);
            }
        }
        let labels = Arc::make_mut(&mut sheet.net_labels);
        for (prefix, indices) in bus_groups {
            let expanded: Vec<Vec<String>> =
                indices.iter().map(|&index| crate::net_labels::bus::members(&labels[index].name).unwrap_or_default()).collect();
            let mut parents: Vec<usize> = (0..indices.len()).collect();
            let mut owner: HashMap<&str, usize> = HashMap::new();
            for (slot, members) in expanded.iter().enumerate() {
                for member in members {
                    if let Some(&first) = owner.get(member.as_str()) {
                        let a = find_root(&mut parents, first);
                        let b = find_root(&mut parents, slot);
                        if a != b {
                            parents[b] = a;
                        }
                    } else {
                        owner.insert(member.as_str(), slot);
                    }
                }
            }
            let mut anchored_roots: HashSet<usize> = HashSet::new();
            for (slot, members) in expanded.iter().enumerate() {
                if members.iter().any(|member| anchors.contains(member)) {
                    anchored_roots.insert(find_root(&mut parents, slot));
                }
            }
            drop(owner);
            let mut local_indices = Vec::new();
            let mut local_members = BTreeSet::new();
            let mut max_range_chars = 0usize;
            for (slot, (&index, members)) in indices.iter().zip(expanded).enumerate() {
                if anchored_roots.contains(&find_root(&mut parents, slot)) {
                    anchors.extend(members);
                } else {
                    max_range_chars = max_range_chars.max(labels[index].name[prefix.len()..].chars().count());
                    local_indices.push(index);
                    local_members.extend(members);
                }
            }
            if local_indices.is_empty() {
                continue;
            }
            let counter = next_bus_suffix.entry(prefix.clone()).or_insert(1);
            let new_prefix = loop {
                // End with `_` so the isolated bus prefix never ends in an ASCII digit.
                let suffix = format!("~{counter}_");
                let limit = crate::MAX_NAME.saturating_sub(max_range_chars + suffix.len());
                let stem: String = prefix.chars().take(limit).collect();
                let candidate = stem + &suffix;
                *counter += 1;
                let bus_names: Vec<String> = local_indices.iter().map(|&i| format!("{candidate}{}", &labels[i].name[prefix.len()..])).collect();
                let member_names: Vec<String> = local_members.iter().map(|member| format!("{candidate}{}", &member[prefix.len()..])).collect();
                if bus_names.iter().chain(member_names.iter()).all(|name| !reserved.contains(name)) {
                    reserved.extend(bus_names);
                    reserved.extend(member_names);
                    break candidate;
                }
            };
            for index in local_indices {
                let range = labels[index].name[prefix.len()..].to_owned();
                labels[index].name = format!("{new_prefix}{range}");
            }
            for member in local_members {
                let target = format!("{new_prefix}{}", &member[prefix.len()..]);
                renamed.insert(member, target);
            }
        }
        for label in labels.iter_mut().filter(|label| label.style == crate::net_labels::Style::Local && !anchors.contains(&label.name)) {
            let name = renamed.entry(label.name.clone()).or_insert_with(|| {
                let counter = next_suffix.entry(label.name.clone()).or_insert(1);
                loop {
                    let suffix = format!("~{counter}");
                    let stem: String = label.name.chars().take(crate::MAX_NAME.saturating_sub(suffix.len())).collect();
                    let candidate = stem + &suffix;
                    *counter += 1;
                    if reserved.insert(candidate.clone()) {
                        break candidate;
                    }
                }
            });
            label.name.clone_from(name);
        }
        sheet.connectivity = Arc::default();
    }
    project.named_graph = Arc::default();
}

/// Runtime authority for a deferred reusable block capture or insertion, independent of view state.
#[derive(Clone, Debug)]
pub struct BlockSource {
    snapshot: Arc<Project>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
    defer_net_reconciliation: bool,
    relation_stage: crate::board::relations::RelationStage,
}

impl BlockSource {
    /// Revision captured when preparation started.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Reject a different session, project reopening, or any edit/Undo/Redo since capture.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && self.defer_net_reconciliation == session.defer_net_reconciliation
            && self.relation_stage == session.relation_stage
            && session.snapshot().is_some_and(|project| Arc::ptr_eq(&project, &self.snapshot))
    }
}

enum PreparedOutcome {
    Captured(Value),
    Preview(Value),
    Insert { candidate: Arc<Project>, highest: u64, next_revision: u64 },
}

/// Engine-validated reusable block result ready for reply-size checks and atomic publication.
pub struct PreparedBlock {
    source: BlockSource,
    command: &'static str,
    params: Value,
    outcome: PreparedOutcome,
}

impl PreparedBlock {
    /// Snapshot authority validated during preparation.
    pub fn source(&self) -> &BlockSource {
        &self.source
    }

    /// Engine command ID that produced this prepared result.
    pub fn command(&self) -> &'static str {
        self.command
    }

    /// Whether committing this preparation will publish a new snapshot and Undo step.
    pub fn is_effectful(&self) -> bool {
        matches!(self.outcome, PreparedOutcome::Insert { .. })
    }

    /// Exact JSON reply this preparation produces if accepted, allowing live hosts to check
    /// the complete wire frame against `MAX_REPLY_BYTES` before committing.
    pub fn reply(&self, session: &Session, inspect: bool) -> Value {
        match &self.outcome {
            PreparedOutcome::Captured(report) | PreparedOutcome::Preview(report) => report.clone(),
            PreparedOutcome::Insert { candidate, next_revision, .. } => {
                if inspect {
                    session.inspect_candidate(candidate, *next_revision)
                } else {
                    json!({"revision": next_revision})
                }
            }
        }
    }
}

enum BlockWork {
    Capture { name: String, sheet: SheetTarget },
    Insert { sheet: SheetTarget, text: String, at: Point, next_id: u64, dry_run: bool },
}

/// Immutable-snapshot reusable block work that runs off the editor thread without mutating
/// session state. Dropping or cancelling it leaves the project and history untouched.
pub struct BlockJob {
    source: BlockSource,
    command: &'static str,
    params: Value,
    work: BlockWork,
}

impl BlockJob {
    /// Captured snapshot authority for staleness checks while work is in flight.
    pub fn source(&self) -> &BlockSource {
        &self.source
    }

    /// Engine command ID being prepared.
    pub fn command(&self) -> &'static str {
        self.command
    }

    /// Run preparation to completion synchronously.
    pub fn finish(self) -> Result<PreparedBlock, CommandError> {
        match self.run_inner(None)? {
            Some(prepared) => Ok(prepared),
            None => Err(CommandError::Unavailable("reusable block operation canceled".into())),
        }
    }

    /// Run preparation off the editor thread, stopping cooperatively if `cancelled` is set.
    pub fn run_cancellable(self, cancelled: &AtomicBool) -> Result<Option<PreparedBlock>, CommandError> {
        self.run_inner(Some(cancelled))
    }

    /// Execute capture or insertion preparation with optional cooperative cancellation between stages.
    fn run_inner(self, cancelled: Option<&AtomicBool>) -> Result<Option<PreparedBlock>, CommandError> {
        let is_cancelled = || cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed));
        if is_cancelled() {
            return Ok(None);
        }
        let outcome = match self.work {
            BlockWork::Capture { name, sheet } => {
                let project = self.source.snapshot.for_sheet(sheet).ok_or_else(|| invalid("missing source sheet"))?;
                let fragment = capture(&project, &self.params)?;
                if is_cancelled() {
                    return Ok(None);
                }
                let text = BlockDocument::encode(name, fragment)?;
                if is_cancelled() {
                    return Ok(None);
                }
                BlockDocument::decode(&text)?;
                PreparedOutcome::Captured(json!({"revision": self.source.revision, "block": text}))
            }
            BlockWork::Insert { sheet, text, at, next_id, dry_run } => {
                let destination = self.source.snapshot.for_sheet(sheet).ok_or_else(|| invalid("missing destination sheet"))?;
                let (id, version, name, mut fragment) = BlockDocument::decode(&text)?;
                if is_cancelled() {
                    return Ok(None);
                }
                isolate_local_names(&mut fragment, &destination);
                if is_cancelled() {
                    return Ok(None);
                }
                let (next, _) = fragment.placed(&destination, at, next_id, &PasteOptions::default())?;
                if is_cancelled() {
                    return Ok(None);
                }
                let mut next = if fragment.has_hierarchy() { next } else { validate_candidate(next)? };
                next.sheet_index = 0;
                if is_cancelled() {
                    return Ok(None);
                }
                let (next, highest) = Session::prepare_change_from_snapshot(
                    Some(&self.source.snapshot),
                    self.source.revision,
                    self.source.defer_net_reconciliation,
                    self.source.relation_stage,
                    next,
                    Project::reconcile_nets,
                    |disclosure| disclosure.require_no_decisions(),
                )?;
                if is_cancelled() {
                    return Ok(None);
                }
                if dry_run {
                    let preview = build_preview(&destination, &next, self.source.revision, id, version, name);
                    PreparedOutcome::Preview(preview)
                } else {
                    let next_revision = (self.source.revision + 1).max(highest);
                    PreparedOutcome::Insert { candidate: Arc::new(next), highest, next_revision }
                }
            }
        };
        Ok(Some(PreparedBlock { source: self.source, command: self.command, params: self.params, outcome }))
    }
}

/// Summarize the references, net labels, ports, sheets, texts and object counts an insertion adds.
fn build_preview(destination: &Project, next: &Project, revision: u64, id: Uuid, version: NonZeroU32, name: String) -> Value {
    let references: Vec<_> =
        next.components.iter().filter(|(key, _)| !destination.components.contains_key(key)).map(|(_, part)| part.reference()).collect();
    let originals: HashMap<Uuid, &SchematicSheet> = destination.sheets.iter().map(|sheet| (sheet.sheet_id, sheet)).collect();
    let mut labels = Vec::new();
    let mut ports = Vec::new();
    let mut sheets = Vec::new();
    let mut texts = Vec::new();
    let mut symbols_added = 0usize;
    let mut wires_added = 0usize;
    let mut junctions_added = 0usize;
    for sheet in next.sheets.iter() {
        let original = originals.get(&sheet.sheet_id).copied();
        if original.is_none() {
            sheets.push(&sheet.sheet_name);
        }
        let old_symbols = original.map_or(0, |original| original.symbols.len());
        symbols_added += sheet.symbols.len().saturating_sub(old_symbols);
        let old_wires = original.map_or(0, |original| original.wires.len());
        wires_added += sheet.wires.len().saturating_sub(old_wires);
        let old_junctions = original.map_or(0, |original| original.junctions.len());
        junctions_added += sheet.junctions.len().saturating_sub(old_junctions);
        let old_labels = original.map_or(0, |original| original.net_labels.len());
        labels.extend(
            sheet.net_labels.iter().skip(old_labels).map(|label| json!({"sheet": sheet.sheet_name, "name": label.name, "style": label.style})),
        );
        let old_ports = original.map_or(0, |original| original.labels.len());
        ports.extend(
            sheet.labels.iter().skip(old_ports).map(|label| json!({"sheet": sheet.sheet_name, "name": label.name, "direction": label.direction})),
        );
        let old_texts = original.map_or(0, |original| original.texts.len());
        texts.extend(sheet.texts.iter().skip(old_texts).map(|note| json!({"sheet": sheet.sheet_name, "text": note.text})));
    }
    json!({
        "revision": revision,
        "block_preview": {
            "id": id,
            "revision": version,
            "name": name,
            "references": references,
            "labels": labels,
            "ports": ports,
            "sheets": sheets,
            "texts": texts,
            "counts": {
                "symbols": symbols_added,
                "wires": wires_added,
                "junctions": junctions_added,
                "net_labels": labels.len(),
                "ports": ports.len(),
                "sheets": sheets.len(),
                "texts": texts.len(),
            },
        },
    })
}

impl Session {
    /// Capture the current snapshot authority so GUI workflows can reject project reopens,
    /// edits, Undo/Redo or session changes across asynchronous file picks and dialog drafts.
    pub fn block_source_current(&self) -> Option<BlockSource> {
        self.snapshot().map(|snapshot| self.block_source(snapshot))
    }

    /// Capture the session identity, history root and snapshot needed to validate deferred work.
    fn block_source(&self, snapshot: Arc<Project>) -> BlockSource {
        BlockSource {
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            defer_net_reconciliation: self.defer_net_reconciliation,
            relation_stage: self.relation_stage,
        }
    }

    /// Validate parameters and revision synchronously, capturing an immutable snapshot job whose
    /// `.pcblock` encoding and round-trip validation run off the editor thread.
    pub fn prepare_capture_block(&self, params: &Value) -> Result<BlockJob, CommandError> {
        self.authorize_command(CAPTURE)?;
        self.refuse_stale(CAPTURE, params)?;
        self.validate_project_command(CAPTURE, params)?;
        self.check_revision(params)?;
        let name = crate::name_param(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let sheet = snapshot.resolve_sheet(params["sheet"].as_str())?;
        if snapshot.for_sheet(sheet).is_none() {
            return Err(invalid("missing source sheet"));
        }
        Ok(BlockJob { source: self.block_source(snapshot), command: CAPTURE, params: params.clone(), work: BlockWork::Capture { name, sheet } })
    }

    /// Validate parameters and revision synchronously, capturing an immutable snapshot job whose
    /// `.pcblock` decoding, net isolation, placement and validation run off the editor thread.
    pub fn prepare_insert_block(&self, params: &Value) -> Result<BlockJob, CommandError> {
        self.authorize_command(INSERT)?;
        self.refuse_stale(INSERT, params)?;
        self.validate_project_command(INSERT, params)?;
        self.check_revision(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let sheet = snapshot.resolve_sheet(params["sheet"].as_str())?;
        if snapshot.for_sheet(sheet).is_none() {
            return Err(invalid("missing destination sheet"));
        }
        let text = params["text"].as_str().ok_or_else(|| invalid("block text is required"))?.to_owned();
        let at = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
        let next_id = self.next_object_id()?;
        let dry_run = params["dry_run"].as_bool() == Some(true);
        Ok(BlockJob {
            source: self.block_source(snapshot),
            command: INSERT,
            params: params.clone(),
            work: BlockWork::Insert { sheet, text, at, next_id, dry_run },
        })
    }

    /// Adopt a prepared reusable block result atomically after rechecking session scope and
    /// snapshot currency. A stale or unauthorized session returns an error without mutating state.
    pub fn commit_block(&mut self, prepared: PreparedBlock, inspect: bool) -> Result<Value, CommandError> {
        self.authorize_command(prepared.command)?;
        if !prepared.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        match prepared.outcome {
            PreparedOutcome::Captured(report) | PreparedOutcome::Preview(report) => Ok(report),
            PreparedOutcome::Insert { candidate, highest, .. } => {
                let candidate = self.retain_allocation_watermark(candidate);
                self.publish_change(candidate, highest);
                self.report_committed(INSERT, &prepared.params);
                Ok(if inspect { self.inspect() } else { json!({"revision": self.revision()}) })
            }
        }
    }

    /// Return a saveable `.pcblock` document without changing the source snapshot or writing a path.
    pub(crate) fn capture_block(&self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let name = crate::name_param(params)?;
        let project = self.open_project()?;
        let project = project.for_sheet(project.resolve_sheet(params["sheet"].as_str())?).ok_or_else(|| invalid("missing source sheet"))?;
        let text = BlockDocument::encode(name, capture(&project, params)?)?;
        BlockDocument::decode(&text)?;
        Ok(json!({"revision": self.revision(), "block": text}))
    }

    /// Plan a validated disposable insertion on the addressed sheet. Neither preview nor a failed
    /// insertion consumes object IDs, history, or the saved `.pcblock` document.
    pub(crate) fn block_candidate(&self, params: &Value) -> Result<(crate::board::relations::Prepared, Value), CommandError> {
        self.check_revision(params)?;
        let destination = self.open_project()?;
        let destination =
            destination.for_sheet(destination.resolve_sheet(params["sheet"].as_str())?).ok_or_else(|| invalid("missing destination sheet"))?;
        let (id, version, name, mut fragment) = BlockDocument::decode(params["text"].as_str().ok_or_else(|| invalid("block text is required"))?)?;
        isolate_local_names(&mut fragment, &destination);
        let at = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
        let (next, _) = fragment.placed(&destination, at, self.next_object_id()?, &PasteOptions::default())?;
        let mut next = if fragment.has_hierarchy() { next } else { validate_candidate(next)? };
        next.sheet_index = 0;
        let prepared = self.prepare_change(next)?;
        let preview = build_preview(&destination, &prepared.snapshot, self.revision(), id, version, name);
        Ok((prepared, preview))
    }
}

#[cfg(test)]
mod tests;
