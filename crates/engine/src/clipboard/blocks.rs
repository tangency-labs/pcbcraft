//! Standalone reusable schematic blocks. Each saved `.pcblock` document (`pcbcraft-block/1`)
//! carries the native schematic documents and pinned definitions needed offline. Insertion creates
//! independent editable schematic objects with fresh identities and isolated local nets while
//! retaining exposed hierarchical interfaces.
use super::{Fragment, IntentScope, PasteOptions, allocate, hierarchy::unique_sheet_name, hierarchy_objects, invalid, validate_candidate};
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
    source_pages: SourcePages,
    documents: BTreeMap<String, String>,
}

/// Keep the original page bindings attached to a standalone fragment, not to
/// the general clipboard or to sheets in the destination project.
struct CapturedBlock {
    fragment: Fragment,
    source_pages: SourcePages,
}

/// Reject duplicate document paths rather than silently taking the last entry.
fn unique_documents<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error> {
    struct Documents;
    impl<'de> serde::de::Visitor<'de> for Documents {
        type Value = BTreeMap<String, String>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of unique document paths")
        }

        /// Read a JSON object mapping document path strings to document text strings into a
        /// `BTreeMap`. Returns a deserialization error if any entry fails to deserialize or if a
        /// document path appears more than once (`"duplicate document path"`).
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

            /// Read the `.pcblock` envelope JSON object, accepting exactly the eight fields
            /// `"format"`, `"id"`, `"revision"`, `"name"`, `"root_sheet"`, `"anchor"`, `"source_pages"`, and
            /// `"documents"` (each once, with `"documents"` checked for duplicate paths).
            /// Returns a deserialization error if any key or value fails to deserialize, if a
            /// field is unknown or duplicated (`"unknown or duplicate reusable block field"`), or
            /// if any of the eight required fields is absent.
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                use serde::de::Error as _;
                let mut format = None;
                let mut id = None;
                let mut revision = None;
                let mut name = None;
                let mut root_sheet = None;
                let mut anchor = None;
                let mut source_pages = None;
                let mut documents = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "format" if format.is_none() => format = Some(map.next_value()?),
                        "id" if id.is_none() => id = Some(map.next_value()?),
                        "revision" if revision.is_none() => revision = Some(map.next_value()?),
                        "name" if name.is_none() => name = Some(map.next_value()?),
                        "root_sheet" if root_sheet.is_none() => root_sheet = Some(map.next_value()?),
                        "anchor" if anchor.is_none() => anchor = Some(map.next_value()?),
                        "source_pages" if source_pages.is_none() => source_pages = Some(map.next_value()?),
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
                    source_pages: source_pages.ok_or_else(|| A::Error::missing_field("source_pages"))?,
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
    // The remapper visits the addressed root first, then remaining sheets in storage
    // order. Preserve that part/reference order even for a non-first envelope root.
    let sheets = Arc::make_mut(&mut project.sheets);
    sheets[..=project.sheet_index].rotate_right(1);
    sheets.insert(0, root);
    project.sheet_index = 0;
    project.numeric_id_high_water = Some(cursor - 1);
    fragment.anchor = origin;
    Ok(())
}

/// Keep asset-backed models and their transforms, omitting path-only models because a
/// native body model needs at least one reference. Never edit the source definition.
fn strip_model_paths(definition: &mut Arc<crate::board::definition::FootprintDefinition>) {
    if definition.imported_body_models.iter().any(|model| model.source_path.is_some()) {
        Arc::make_mut(definition).imported_body_models.retain_mut(|model| {
            model.source_path = None;
            model.asset.is_some()
        });
    }
}

/// Visit both package assignments and native part variants on the disposable block copy.
fn block_footprints_mut(project: &mut Project) -> impl Iterator<Item = &mut Arc<crate::board::definition::FootprintDefinition>> {
    let assigned = Arc::make_mut(&mut project.schematic_packages).definitions.values_mut();
    let variants = Arc::make_mut(&mut project.components)
        .values_mut()
        .filter_map(|part| part.part.as_mut())
        .flat_map(|selection| Arc::make_mut(&mut selection.resolved).footprints.values_mut());
    assigned.chain(variants)
}

/// Reuse local provenance only when removing it reproduces the decoded footprint exactly.
/// A different portable definition under the same pinned key is still a conflict.
fn reuse_pinned_footprints(fragment: &mut Fragment, destination: &Project) -> Result<(), CommandError> {
    // Native storage pins every package, even unselected alternatives of a substitute.
    let parts = destination.components.values().filter_map(|part| part.part.as_ref());
    let substitutes = destination.assembly_variants.iter().flat_map(|variant| variant.substitutions.values());
    let variants = parts.chain(substitutes).flat_map(|part| part.resolved.footprints.values());
    let pinned: BTreeMap<_, _> = destination
        .schematic_packages
        .definitions
        .values()
        .chain(destination.board.definitions.values())
        .chain(variants)
        .map(|definition| (definition.key(), definition))
        .collect();
    for incoming in block_footprints_mut(Arc::make_mut(&mut fragment.project)) {
        if let Some(&existing) = pinned.get(&incoming.key()) {
            let mut portable = existing.clone();
            strip_model_paths(&mut portable);
            if portable != *incoming {
                return Err(invalid("copied footprint conflicts with a pinned definition of the same identity/revision"));
            }
            *incoming = existing.clone();
        }
    }
    Ok(())
}

/// A block cannot supply packaged assets, even when the native codec permits missing STEP bytes.
fn check_block_assets(fragment: &Fragment) -> Result<(), CommandError> {
    if fragment
        .retained_footprints()
        .any(|definition| definition.assets.iter().any(|asset| asset.storage == crate::board::footprint_assets::Storage::Packaged))
    {
        return Err(invalid("Reusable blocks cannot carry packaged footprint assets. Keep them in the project archive."));
    }
    Ok(())
}

/// Narrow a schematic capture to portable content without changing ordinary Copy.
fn block_scope(fragment: &mut Fragment) -> Result<(), CommandError> {
    check_block_assets(fragment)?;
    let project = Arc::make_mut(&mut fragment.project);
    project.design_rules = Arc::default();
    project.schematic_directives = Arc::default();
    project.net_classes = Arc::default();
    project.parameters = Arc::default();
    project.assembly_profiles = Arc::default();
    project.lifecycle = Arc::default();
    project.output_recipes = Arc::default();
    project.assembly_variants = Arc::default();
    project.model_storage = Arc::default();
    project.simulation_setups = Arc::default();
    project.prefer_compact_part_groups = false;
    project.asset_payloads = Arc::default();
    project.layout = None;
    project.upgraded_from = None;
    block_footprints_mut(project).for_each(strip_model_paths);
    Ok(())
}

/// Capture the selected content or an entire closed sheet subtree without a board owner.
/// Reject partial packages rather than duplicating a subset of their placed units, and a
/// selection holding buses or bus entries that would stay on the block's flat root.
fn capture(project: &Project, params: &Value) -> Result<CapturedBlock, CommandError> {
    let mut fragment = if let Some(items) = params.get("items") {
        let items = Selection::parse(items).ok_or_else(|| invalid("invalid block selection"))?;
        let objects = hierarchy_objects(params.get("objects")).ok_or_else(|| invalid("invalid block hierarchy selection"))?;
        let mut selected = Fragment::capture_with_hierarchy(project, &items, &objects, false)?;
        // Hierarchical Copy starts with an empty root. Even without an exposed
        // port, a root global can refer to a net on a selected child via Title.
        retain_selection_context(project, Arc::make_mut(&mut selected.project));
        selected
    } else {
        if params.get("objects").is_some() {
            return Err(invalid("pass items alongside a hierarchy object selection"));
        }
        let descendants = super::hierarchy::descendants(project, &project.subsheets)?;
        let mut sheets = vec![project.sheets[project.sheet_index].clone()];
        sheets.extend(project.sheets.iter().filter(|sheet| descendants.contains(&sheet.sheet_id)).cloned());
        let cursor = project.allocation_high_water().checked_add(1).ok_or_else(|| invalid("block exhausts object IDs"))?;
        let origin = (!project.buses.is_empty() || !project.bus_entries.is_empty()).then_some(Point { x_nm: 0, y_nm: 0 });
        Fragment::captured(project, sheets, cursor, false, IntentScope::CapturedParts, origin)?
    };
    block_scope(&mut fragment)?;
    if project.units.iter().any(|(unit, _)| fragment.project.components.contains_key(&unit.0) && !fragment.project.units.contains_key(unit)) {
        return Err(invalid("a reusable block must include all placed units of each captured part"));
    }
    let wrapped = params.get("items").is_none() || !fragment.project.labels.is_empty();
    if wrapped {
        wrap(&mut fragment)?;
    } else if !fragment.project.buses.is_empty() || !fragment.project.bus_entries.is_empty() {
        // An unwrapped block's root is pasted flat, and a stored root may not hold bus drawings.
        return Err(invalid("A block captured from a selection cannot hold buses or bus entries; capture the whole sheet instead"));
    }
    let source_pages = check_capture_groups(project, &fragment.project, wrapped)?;
    Ok(CapturedBlock { fragment, source_pages })
}

impl BlockDocument {
    /// Encode the block as bounded UTF-8 `.pcblock` JSON, with no source path or board state.
    fn encode(name: String, block: CapturedBlock) -> Result<String, CommandError> {
        let CapturedBlock { mut fragment, source_pages } = block;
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
            source_pages,
            documents,
        };
        let text = serde_json::to_string(&block).map_err(invalid)?;
        if text.len() > super::MAX_BYTES {
            return Err(invalid("block exceeds the 8 MiB limit"));
        }
        Ok(text)
    }

    /// Validate the `.pcblock` envelope and embedded native documents before any placement or ID allocation.
    fn decode(text: &str) -> Result<(Uuid, NonZeroU32, String, CapturedBlock), CommandError> {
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
        if !root.buses.is_empty() || !root.bus_entries.is_empty() {
            return Err(invalid("graphical buses and bus entries require a containing sheet symbol"));
        }
        if !root.output_recipes.is_empty()
            || !root.assembly_profiles.is_empty()
            || !root.assembly_variants.is_empty()
            || !root.design_rules().is_empty()
            || !root.schematic_directives().is_empty()
            || !root.net_classes.definitions.is_empty()
            || !root.parameters.is_empty()
            || !root.lifecycle.is_empty()
            || !root.net_registry.records.is_empty()
            || !root.asset_payloads.is_empty()
            || !root.local_library.is_empty()
            || !root.linked_steps.is_empty()
            || !root.model_storage.is_default()
            || !root.simulation_setups.is_empty()
            || root.layout_root().is_some_and(|root| root != ".")
        {
            return Err(invalid("reusable block cannot carry board, project metadata, project assets, net registry or lifecycle state"));
        }
        let fragment = Fragment { project: Arc::new(root), anchor: block.anchor, cut_sheets: false };
        check_block_assets(&fragment)?;
        if fragment
            .retained_footprints()
            .chain(fragment.project.board.definitions.values())
            .any(|definition| definition.imported_body_models.iter().any(|model| model.source_path.is_some()))
        {
            return Err(invalid("reusable block cannot carry footprint body model source paths"));
        }
        fragment.validate_scope(fragment.has_hierarchy())?;
        block.source_pages.validate(&fragment.project)?;
        Ok((block.id, block.revision, block.name, CapturedBlock { fragment, source_pages: block.source_pages }))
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

/// Collect authored and resolved electrical names for every net label, vector bus member,
/// hierarchical label and power terminal in `context`, resolving each marker in its own sheet's
/// insertion context so local-name allocation never collides with a destination marker's resolved
/// electrical name on the same sheet.
fn reserved_electrical_names(context: &Project) -> HashSet<String> {
    let mut reserved = HashSet::new();
    for info in context.sheets() {
        let Some(view) = context.for_sheet(info.target) else {
            continue;
        };
        for label in view.net_labels() {
            reserved.insert(label.name.clone());
            if label.style.contact() {
                reserved.insert(view.resolved_net_name(&label.name).into_owned());
            } else if label.style == crate::net_labels::Style::Bus
                && let Ok(members) = crate::net_labels::bus::members(&label.name)
            {
                for member in members {
                    if let std::borrow::Cow::Owned(resolved) = view.resolved_net_name(&member) {
                        reserved.insert(resolved);
                    }
                    reserved.insert(member);
                }
            }
        }
        for label in view.hierarchical_labels() {
            reserved.insert(label.name.clone());
            reserved.insert(view.resolved_net_name(&label.name).into_owned());
        }
        for (_, value, _) in view.power_terminals() {
            reserved.insert(value.to_owned());
            reserved.insert(view.resolved_net_name(value).into_owned());
        }
    }
    for part in context.components.values().filter(|part| part.definition.power_terminal().is_some()) {
        reserved.insert(part.value.clone());
    }
    reserved
}

/// Collect the resolved electrical names of copied same-sheet anchors (global labels,
/// hierarchical labels and power terminals) added after `original` on `view`'s sheet.
fn copied_sheet_anchors(context: &Project, view: &Project, original: Option<&SchematicSheet>) -> HashSet<String> {
    let old_net_labels = original.map_or(0, |sheet| sheet.net_labels.len());
    let old_labels = original.map_or(0, |sheet| sheet.labels.len());
    let old_symbols = original.map_or(0, |sheet| sheet.symbols.len());
    view.net_labels()
        .get(old_net_labels..)
        .unwrap_or_default()
        .iter()
        .filter(|label| label.style.global())
        .map(|label| view.resolved_net_name(&label.name).into_owned())
        .chain(view.hierarchical_labels().get(old_labels..).unwrap_or_default().iter().map(|label| view.resolved_net_name(&label.name).into_owned()))
        .chain(view.symbols().get(old_symbols..).unwrap_or_default().iter().filter_map(|symbol| {
            let number = symbol.definition.power_terminal()?;
            symbol.unit_definition().pin_index(number)?;
            let component = context.components.get(&symbol.component)?;
            Some(view.resolved_net_name(component.value()).into_owned())
        }))
        .collect()
}

/// Partition one prefix's copied vector buses into connected components that share at least one
/// expanded member name, returning `(expanded_members, union_find_parents, anchored_roots)`.
fn partition_bus_group(
    labels: &[crate::net_labels::Label],
    indices: &[usize],
    anchors: &HashSet<String>,
) -> (Vec<Vec<String>>, Vec<usize>, HashSet<usize>) {
    let expanded: Vec<Vec<String>> = indices.iter().map(|&index| crate::net_labels::bus::members(&labels[index].name).unwrap_or_default()).collect();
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
    (expanded, parents, anchored_roots)
}

/// Only copied anchors count. Resolve them on the destination with fresh references
/// and the flat page context, even if a child provided the reference assignments.
/// An overlapping group is mixed iff some bus in it is mixed: two homogeneous buses
/// sharing a member necessarily have the same anchor status. Decoded roots have no ports.
fn mixed_bus_needs_child(root: &Project, destination: &Project, flat_page: Option<(usize, usize)>) -> bool {
    let mut buses = root.net_labels().iter().filter(|label| label.style == crate::net_labels::Style::Bus).peekable();
    if buses.peek().is_none() {
        return false;
    }
    let anchors: HashSet<_> = root
        .net_labels()
        .iter()
        .filter(|label| label.style.global())
        .map(|label| label.name.as_str())
        .chain(root.power_terminals().map(|(_, value, _)| value))
        .map(|name| destination.resolved_net_name_on_page(name, flat_page))
        .collect();
    !anchors.is_empty()
        && buses.any(|bus| {
            let members = crate::net_labels::bus::members(&bus.name).unwrap_or_default();
            let anchored = members.iter().filter(|name| anchors.contains(name.as_str())).count();
            anchored != 0 && anchored != members.len()
        })
}

/// An implicit wrapper must not reinterpret an existing or copied net. Compare against the flat
/// insertion with the same freshly assigned references but without the extra page.
/// Bind changed locals to their flat electrical name before isolation. Global, power
/// and port spellings must survive, so refuse a change that cannot be represented.
fn preserve_wrapped_names(next: &mut Project, destination: &Project) -> Result<(), CommandError> {
    let parent = next.for_sheet(destination.sheet_target()).ok_or_else(|| invalid("missing block parent"))?;
    let child = parent.sheet_symbols().last().ok_or_else(|| invalid("missing block wrapper"))?.child;
    let order = parent.page_order();
    let page = |id| order.iter().position(|target| target.id() == id).ok_or_else(|| invalid("missing block page"));
    // Removing just the implicit page shifts later sheets back by one. Keep the
    // new parts and explicit descendants in both contexts; never rewrite the host.
    let wrapper = page(child)?;
    for info in destination.sheets() {
        let view = parent.for_sheet(info.target).ok_or_else(|| invalid("missing destination sheet"))?;
        let index = page(info.target.id())?;
        let flat = (index + usize::from(index < wrapper), order.len() - 1);
        let wrapped = (index + 1, order.len());
        let mut names = view
            .net_labels()
            .iter()
            .filter(|label| label.style.contact())
            .map(|label| label.name.as_str())
            .chain(view.hierarchical_labels().iter().map(|label| label.name.as_str()))
            .chain(view.power_terminals().map(|(_, value, _)| value));
        if names.any(|name| view.resolved_net_name_on_page(name, Some(flat)) != view.resolved_net_name_on_page(name, Some(wrapped))) {
            return Err(invalid("wrapping this mixed bus would change an existing electrical name; use a literal net name"));
        }
    }
    let error = || invalid("wrapping this mixed bus would change a copied electrical name; use a literal net name");
    for sheet in &mut Arc::make_mut(&mut next.sheets)[destination.sheets.len()..] {
        let view = parent.for_sheet(SheetTarget { project: parent.id(), sheet: sheet.sheet_id }).ok_or_else(|| invalid("missing block child"))?;
        // Descendants follow the extra page in Browser order. The root itself would
        // have shared the parent page, not necessarily the page preceding the child.
        let (flat, number) =
            if sheet.sheet_id == child { (&parent, page(destination.sheet_target().id())? + 1) } else { (&view, page(sheet.sheet_id)?) };
        let before = |name: &str| flat.resolved_net_name_on_page(name, Some((number, order.len() - 1))).into_owned();
        for name in view.hierarchical_labels().iter().map(|label| label.name.as_str()).chain(view.power_terminals().map(|(_, value, _)| value)) {
            if before(name) != view.resolved_net_name(name) {
                return Err(error());
            }
        }
        for label in Arc::make_mut(&mut sheet.net_labels).iter_mut().filter(|label| label.style.contact()) {
            let intended = before(&label.name);
            if intended != view.resolved_net_name(&label.name) {
                if label.style.global() || view.resolved_net_name(&intended) != intended {
                    return Err(error());
                }
                label.name = intended;
            }
        }
    }
    Ok(())
}

/// Give explicit descendants their flat sheet names even when the parent lacks room
/// for a flat trial. The empty container adds no parts, preserving reference order.
fn place_wrapped(mut fragment: Fragment, destination: &Project, at: Point, first_id: u64) -> Result<Project, CommandError> {
    // Replay just the flat name allocation in storage order, skipping the envelope
    // root. The remapper visits the wrapper first, so give it a name outside that
    // set: it cannot then displace a descendant's `${SHEETNAME}` anchor.
    let mut names: BTreeSet<_> = destination.sheets.iter().map(|sheet| sheet.sheet_name.to_lowercase()).collect();
    let root_id = fragment.project.sheet_target().id();
    for sheet in fragment.project.sheets.iter().filter(|sheet| sheet.sheet_id != root_id) {
        unique_sheet_name(&sheet.sheet_name, &mut names)?;
    }
    let root = Arc::make_mut(&mut fragment.project).sheet_mut();
    root.sheet_name = unique_sheet_name(&root.sheet_name, &mut names)?;
    if root.page.is_none() {
        root.page = destination.page();
    }
    wrap(&mut fragment)?;
    let (next, _) = fragment.placed_hierarchy(destination, at, first_id, &PasteOptions::default(), true)?;
    Ok(next)
}

/// Decide scope with the real remapper, not a guess about which references will exist.
/// A flat refusal is provisional only for a potentially mixed bus: a child can supply
/// the same reference context without charging the parent for labels, notes or drawings.
/// Never publish that child unless the bus is mixed in the *flat* context.
fn place_block(fragment: Fragment, destination: &Project, at: Point, first_id: u64) -> Result<Project, CommandError> {
    let options = PasteOptions::default();
    let flat = if fragment.has_hierarchy() {
        fragment.placed_hierarchy(destination, at, first_id, &options, true)
    } else {
        fragment.placed(destination, at, first_id, &options)
    };
    let root = &fragment.project;
    let mut next = match flat {
        Ok((candidate, _)) => {
            if !mixed_bus_needs_child(root, &candidate, None) {
                return Ok(candidate);
            }
            place_wrapped(fragment, destination, at, first_id)?
        }
        Err(error) => {
            if !root.net_labels().iter().any(|label| label.style == crate::net_labels::Style::Bus)
                || !(root.net_labels().iter().any(|label| label.style.global()) || root.power_terminals().next().is_some())
            {
                return Err(error);
            }
            // A new subtree follows its parent in Browser order. Only the number of
            // pages changes for the parent; count all descendants but not the wrapper.
            let order = destination.page_order();
            let number = order.iter().position(|&target| target == destination.sheet_target()).ok_or_else(|| invalid("missing block page"))? + 1;
            let page = (number, order.len() + root.sheets.len() - 1);
            let root = Arc::clone(root);
            let Ok(candidate) = place_wrapped(fragment, destination, at, first_id) else { return Err(error) };
            if !mixed_bus_needs_child(&root, &candidate, Some(page)) {
                return Err(error);
            }
            candidate
        }
    };
    preserve_wrapped_names(&mut next, destination)?;
    Ok(next)
}

/// Reserve authored and resolved electrical names across `next` before allocating local suffixes.
/// Group copied same-sheet local labels by resolved electrical name, keeping any group whose
/// resolved name matches a copied global label, power terminal or hierarchical port on that
/// sheet while isolating unanchored local groups. Vector bus labels without anchored members
/// isolate their prefix (`D[0..7]` -> `D~1_[0..7]`) together with their same-sheet local member
/// labels (`D0` -> `D~1_0`), checking generated bus and member names against the reserved set.
/// On newly created child sheets, buses sharing any member with an anchored bus keep their
/// authored bus and member names (isolated per child sheet) while disjoint purely local buses
/// still isolate; existing destination sheets never treat unanchored bus members as anchors.
fn isolate_local_names(next: &mut Project, originals: &HashMap<Uuid, &SchematicSheet>) {
    let context = next.clone();
    let mut reserved = reserved_electrical_names(&context);
    let mut next_suffix: HashMap<String, usize> = HashMap::new();
    let mut next_bus_suffix: HashMap<String, usize> = HashMap::new();
    for sheet in Arc::make_mut(&mut next.sheets).iter_mut() {
        let original = originals.get(&sheet.sheet_id).copied();
        let old_net_labels = original.map_or(0, |original| original.net_labels.len());
        if old_net_labels >= sheet.net_labels.len() {
            continue;
        }
        let Some(view) = context.for_sheet(SheetTarget { project: context.id(), sheet: sheet.sheet_id }) else {
            continue;
        };
        let mut anchors = copied_sheet_anchors(&context, &view, original);
        let mut renamed: HashMap<String, String> = HashMap::new();
        let mut bus_groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (offset, label) in sheet.net_labels[old_net_labels..].iter().enumerate() {
            if label.style == crate::net_labels::Style::Bus
                && let Some((prefix, _)) = label.name.split_once('[')
            {
                bus_groups.entry(prefix.to_owned()).or_default().push(old_net_labels + offset);
            }
        }
        let labels = Arc::make_mut(&mut sheet.net_labels);
        for (prefix, indices) in bus_groups {
            let (expanded, mut parents, anchored_roots) = partition_bus_group(labels, &indices, &anchors);
            let mut local_indices = Vec::new();
            let mut local_members = BTreeSet::new();
            let mut max_range_chars = 0usize;
            for (slot, (&index, members)) in indices.iter().zip(expanded).enumerate() {
                if anchored_roots.contains(&find_root(&mut parents, slot)) {
                    if original.is_none() {
                        anchors.extend(members);
                    }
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
                let available = bus_names.iter().all(|name| !reserved.contains(name))
                    && member_names.iter().all(|name| {
                        !reserved.contains(name)
                            && match view.resolved_net_name(name) {
                                std::borrow::Cow::Borrowed(_) => true,
                                std::borrow::Cow::Owned(resolved) => !reserved.contains(&resolved),
                            }
                    });
                if available {
                    reserved.extend(bus_names);
                    for name in member_names {
                        if let std::borrow::Cow::Owned(resolved) = view.resolved_net_name(&name) {
                            reserved.insert(resolved);
                        }
                        reserved.insert(name);
                    }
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
        for label in labels[old_net_labels..].iter_mut().filter(|label| label.style == crate::net_labels::Style::Local) {
            let resolved = view.resolved_net_name(&label.name).into_owned();
            if anchors.contains(&resolved) {
                continue;
            }
            let name = renamed.entry(resolved.clone()).or_insert_with(|| {
                let counter = next_suffix.entry(resolved.clone()).or_insert(1);
                loop {
                    let suffix = format!("~{counter}");
                    let stem: String = resolved.chars().take(crate::MAX_NAME.saturating_sub(suffix.len())).collect();
                    let candidate = stem + &suffix;
                    *counter += 1;
                    let candidate_resolved = view.resolved_net_name(&candidate);
                    let free = !reserved.contains(&candidate)
                        && match &candidate_resolved {
                            std::borrow::Cow::Borrowed(_) => true,
                            std::borrow::Cow::Owned(text) => !reserved.contains(text),
                        };
                    if free {
                        if let std::borrow::Cow::Owned(text) = candidate_resolved {
                            reserved.insert(text);
                        }
                        reserved.insert(candidate.clone());
                        break candidate;
                    }
                }
            });
            label.name.clone_from(name);
        }
        sheet.connectivity = Arc::default();
    }
    next.named_graph = Arc::default();
}

/// A suffix may change the name of an entire group. One old name mapping to two
/// new ones disconnects it; two old names mapping to one new one short them.
#[derive(Default)]
struct CopiedGroups {
    forward: HashMap<String, String>,
    reverse: HashMap<String, String>,
}

impl CopiedGroups {
    /// Refuse if the same group has already been mapped to a different name.
    fn bind(names: &mut HashMap<String, String>, from: &str, to: &str) -> Result<(), CommandError> {
        if names.entry(from.into()).or_insert_with(|| to.into()) != to {
            return Err(invalid("this block would change a copied electrical group; use literal net names"));
        }
        Ok(())
    }

    /// A valid rename maps each group one-to-one in both directions.
    fn record(&mut self, before: &str, after: &str) -> Result<(), CommandError> {
        Self::bind(&mut self.forward, before, after)?;
        Self::bind(&mut self.reverse, after, before)
    }
}

/// Preserve the selected sheet's own context in the block, including defaults.
/// This never edits the ordinary clipboard or the destination parent.
fn retain_selection_context(source: &Project, selected: &mut Project) {
    let root = selected.sheet_mut();
    root.page = source.page();
    root.parameters = source.sheets[source.sheet_index].parameters.clone();
}

/// Original Browser pages in the block's Browser order. Removing unselected
/// sheets preserves relative order. Zero denotes only the empty container,
/// never a substitute for a missing source page.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourcePages {
    total: usize,
    numbers: Vec<u8>,
    groups: Vec<usize>,
}

/// First-use numbering makes equality of two streams equivalent to a bijection
/// of their name groups. Only ordinals, never project parameter values, leave
/// the capture session. Zero is reserved for a bus member without a contact.
#[derive(Default)]
struct ElectricalPartition {
    groups: Vec<usize>,
    globals: HashMap<String, usize>,
    local: HashMap<String, usize>,
}

impl ElectricalPartition {
    /// Record every contact in sheet scope and globals and power again in
    /// project scope. Both traversals use the original Browser and marker order.
    fn contact(&mut self, name: &str, global: bool) {
        let next = self.local.len() + 1;
        self.groups.push(*self.local.entry(name.to_owned()).or_insert(next));
        if global {
            let next = self.globals.len() + 1;
            self.groups.push(*self.globals.entry(name.to_owned()).or_insert(next));
        }
    }

    /// A vector member may be renamed but cannot gain, lose or switch contacts.
    fn member(&mut self, name: &str) {
        self.groups.push(self.local.get(name).copied().unwrap_or_default());
    }
}

impl SourcePages {
    /// Check the complete mapping before placement. A synthetic root has no
    /// electrical markers and exactly one child with a real source page.
    fn validate(&self, root: &Project) -> Result<(), CommandError> {
        if !(1..=crate::sheets::MAX_SHEETS).contains(&self.total)
            || self.numbers.len() != root.sheets.len()
            || self.numbers.windows(2).any(|w| w[0] >= w[1])
            || self.numbers.last().is_none_or(|&n| n == 0 || usize::from(n) > self.total)
            || self.numbers[0] == 0
                && (root.sheet_symbols().len() != 1
                    || !root.symbols().is_empty()
                    || !root.net_labels().is_empty()
                    || !root.hierarchical_labels().is_empty())
        {
            return Err(invalid("invalid reusable block source pages"));
        }
        Ok(())
    }
}

/// Compare retained groups before and after capture. Remember the actual
/// source pages: the group check alone permits a lone P1 to become P2, and
/// the block cannot say whether those names will contact the eventual host.
fn check_capture_groups(source: &Project, envelope: &Project, wrapped: bool) -> Result<SourcePages, CommandError> {
    let missing = || invalid("missing captured block sheet or marker");
    let original = source.page_order();
    let order = envelope.page_order();
    let mut pages = SourcePages { total: original.len(), numbers: Vec::with_capacity(order.len()), groups: Vec::new() };
    let mut partition = ElectricalPartition::default();
    let mut globals = CopiedGroups::default();
    for (index, &target) in order.iter().enumerate() {
        if wrapped && target == envelope.sheet_target() {
            pages.numbers.push(0);
            continue;
        }
        let before = source.for_sheet(target).ok_or_else(missing)?;
        let number = original.iter().position(|&t| t == target).ok_or_else(missing)? + 1;
        pages.numbers.push(u8::try_from(number).map_err(|_| missing())?);
        let mut copy = envelope.for_sheet(target).ok_or_else(missing)?;
        // Project variables are caller-supplied. Sheet values must come from
        // the actual envelope, not a temporary repair of discarded metadata.
        copy.parameters = source.parameters.clone();
        partition.local.clear();
        let mut local = CopiedGroups::default();
        let mut marker = |name: &str, global: bool| -> Result<(), CommandError> {
            let page = Some((number, original.len()));
            let old = before.resolved_net_name_on_page(name, page);
            // Numeric context cannot recover a reference to an omitted part.
            // Never embed its value or mistake the resulting literal for an origin.
            if old != copy.resolved_net_name_on_page(name, page) {
                return Err(invalid("capture would lose a copied electrical group binding; include referenced parts or use literal net names"));
            }
            let new = copy.resolved_net_name_on_page(name, Some((index + 1, order.len())));
            partition.contact(&old, global);
            local.record(&old, &new)?;
            if global {
                globals.record(&old, &new)?;
            }
            Ok(())
        };
        for label in copy.net_labels().iter().filter(|label| label.style.contact()) {
            marker(&label.name, label.style.global())?;
        }
        for port in copy.hierarchical_labels() {
            marker(&port.name, false)?;
        }
        for (_, value, _) in copy.power_terminals() {
            marker(value, true)?;
        }
        // Literal vector members are not contacts, but must keep their anchors.
        for label in copy.net_labels().iter().filter(|label| label.style == crate::net_labels::Style::Bus) {
            for member in crate::net_labels::bus::members(&label.name).map_err(|_| missing())? {
                partition.member(&member);
                if local.forward.contains_key(&member) || local.reverse.contains_key(&member) {
                    local.record(&member, &member)?;
                }
            }
        }
    }
    pages.groups = partition.groups;
    Ok(pages)
}

/// A global or power marker can reach existing globals on any sheet, but local
/// labels and ports only on the parent when the selection is placed flat. Use
/// resolved contacts, not the wider set reserved for suffixes and bus members.
#[derive(Default)]
struct HostContacts {
    globals: HashSet<String>,
    parent: HashSet<String>,
}

impl HostContacts {
    /// Collect once, only if a copied global changes its electrical name. The
    /// existing-name guard has already ruled out changes to the host itself.
    fn collect(destination: &Project) -> Self {
        let mut names = Self::default();
        for info in destination.sheets() {
            let Some(view) = destination.for_sheet(info.target) else { continue };
            let globals = view.net_labels().iter().filter(|label| label.style.global()).map(|label| label.name.as_str());
            for name in globals.chain(view.power_terminals().map(|(_, value, _)| value)) {
                names.globals.insert(view.resolved_net_name(name).into_owned());
            }
        }
        let locals = destination.net_labels().iter().filter(|label| label.style == crate::net_labels::Style::Local);
        for name in locals.map(|label| &label.name).chain(destination.hierarchical_labels().iter().map(|port| &port.name)) {
            names.parent.insert(destination.resolved_net_name(name).into_owned());
        }
        names
    }
}

/// Compare the remapped copy before and after geometric contact with the host. Both graphs
/// use the final references and page bindings, including intended global and power joins.
/// The remapper allocates every copied endpoint at or above `first_id`; the host is below it.
fn check_placement_contacts(next: &Project, first_id: u64) -> Result<(), CommandError> {
    use crate::WireEndpoint::*;
    let copied = |end| match end {
        Terminal(pin) => pin.symbol >= first_id,
        Junction(id) | Label(id) | NetLabel(id) | SheetPin(id) => id >= first_id,
    };
    let mut touches_host = false;
    let isolated = next.topology_with_contacts(None, |a, b| {
        let crosses = copied(a) != copied(b);
        touches_host |= crosses;
        !crosses
    });
    if !touches_host {
        return Ok(());
    }
    let mut groups = HashMap::new();
    for index in 0..isolated.nets.len() {
        for end in isolated.endpoints(index).filter(|&end| copied(end)) {
            groups.insert(end, index);
        }
    }
    // Bare pins have no net row until contacted. Match build_linked: repeated drawings
    // of one component terminal become aliases as soon as any appearance is contacted.
    let owners: HashMap<_, _> = next.all_symbols().filter(|s| s.ordinal >= first_id).map(|s| (s.ordinal, s.component)).collect();
    let mut bare = HashMap::new();
    for (offset, pin) in isolated.unconnected.iter().enumerate() {
        if let Some(&component) = owners.get(&pin.symbol) {
            let group = bare.entry((component, pin.number())).or_insert(isolated.nets.len() + offset);
            groups.insert(Terminal(*pin), *group);
        }
    }
    let placed = next.borrowed_electrical_connectivity();
    for index in 0..placed.nets.len() {
        let mut members = placed.endpoints(index).filter_map(|end| groups.get(&end));
        if let Some(first) = members.next()
            && members.any(|other| other != first)
        {
            return Err(invalid("placement would merge copied electrical groups through destination contacts"));
        }
    }
    Ok(())
}

/// Apply the same electrical checks to synchronous and worker-prepared placements.
fn check_placement(source: &Project, source_pages: &SourcePages, destination: &Project, next: &Project, first_id: u64) -> Result<(), CommandError> {
    // Both wrapper projections already include the new parts. Compare with the
    // untouched project too: even a flat insertion can activate `${R3:REFERENCE}`.
    if destination.electrical_names_change(next) {
        return Err(invalid("inserting this block would change an existing electrical name; use a literal net name"));
    }
    check_copied_groups(source, source_pages, destination, next)?;
    check_placement_contacts(next, first_id)
}

/// Compare placed contacts with the partition recorded in the source project.
/// Destination project variables are used only to distinguish caller-supplied
/// global names from automatic page or sheet renames that would hit host nets.
fn check_copied_groups(source: &Project, source_pages: &SourcePages, destination: &Project, next: &Project) -> Result<(), CommandError> {
    let mut template = source.clone();
    template.name.clone_from(&destination.name);
    template.parameters = destination.parameters.clone();
    let mismatch = || invalid("missing copied block sheet or marker");
    let added = next.sheets.len().checked_sub(destination.sheets.len()).ok_or_else(mismatch)?;
    let wrapped = added == source.sheets.len();
    if !wrapped && added + 1 != source.sheets.len() {
        return Err(mismatch());
    }
    // placed_hierarchy visits the envelope root first, then appends descendants
    // in storage order. wrap preserves this order even for a non-first root.
    let root = source.sheet_index;
    let sources: Vec<_> = std::iter::once(root).chain((0..source.sheets.len()).filter(|&i| i != root)).collect();
    let envelope_order = source.page_order();
    let order = next.page_order();
    let page = |target| order.iter().position(|&t| t == target).map(|i| i + 1).ok_or_else(mismatch);
    let mut partition = ElectricalPartition::default();
    let mut host = None;
    for (slot, &target) in envelope_order.iter().enumerate() {
        let before = template.for_sheet(target).ok_or_else(mismatch)?;
        let offset = sources.iter().position(|&i| i == before.sheet_index).ok_or_else(mismatch)?;
        let mut after = next.clone();
        let on_parent = offset == 0 && !wrapped;
        after.sheet_index = if on_parent { destination.sheet_index } else { destination.sheets.len() + offset - usize::from(!wrapped) };
        let first = if on_parent { destination.net_labels().len() } else { 0 };
        let labels = after.net_labels().get(first..).ok_or_else(mismatch)?;
        if labels.len() != before.net_labels().len() {
            return Err(mismatch());
        }
        // Look up by sheet identity, not storage or remapper position. Neither
        // the addressed page nor the synthetic document is the original context.
        let original_number = usize::from(*source_pages.numbers.get(slot).ok_or_else(mismatch)?);
        if original_number == 0 {
            continue; // Validated empty container; its real child is checked separately.
        }
        let original = (original_number, source_pages.total);
        let number = page(after.sheet_target())?;
        partition.local.clear();
        let mut marker = |old: &str, new: &str, global: bool| -> Result<(), CommandError> {
            let placed = after.resolved_net_name_on_page(new, Some((number, order.len())));
            partition.contact(&placed, global);
            if global {
                let origin = before.resolved_net_name_on_page(old, Some(original));
                // A whole group can move together, but a fresh child name or
                // page must not bind it to a different existing net.
                if origin != placed {
                    let existing = host.get_or_insert_with(|| HostContacts::collect(destination));
                    if existing.globals.contains(placed.as_ref()) || (on_parent && existing.parent.contains(placed.as_ref())) {
                        return Err(invalid("renaming a copied electrical group would join an existing net; use literal net names"));
                    }
                }
            }
            Ok(())
        };
        for (old, new) in before.net_labels().iter().zip(labels) {
            if old.style.contact() {
                marker(&old.name, &new.name, old.style.global())?;
            }
        }
        // The remapper and isolation never rewrite ports or power values.
        for port in before.hierarchical_labels() {
            marker(&port.name, &port.name, false)?;
        }
        for (_, value, _) in before.power_terminals() {
            marker(value, value, true)?;
        }
        // Buses do not make contacts. Their literal members must still refer to
        // the same copied groups, even when isolation has changed the prefix.
        for label in labels.iter().filter(|label| label.style == crate::net_labels::Style::Bus) {
            for member in crate::net_labels::bus::members(&label.name).map_err(|_| mismatch())? {
                partition.member(&member);
            }
        }
    }
    if partition.groups != source_pages.groups {
        return Err(invalid("this block would change a copied electrical group; use literal net names"));
    }
    Ok(())
}

/// Runtime authority for a deferred reusable block capture or insertion, independent of view state.
#[derive(Clone, Debug)]
pub struct BlockSource {
    snapshot: Arc<Project>,
    session: Arc<()>,
    libraries: Arc<crate::library::sources::Catalog>,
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
            && Arc::ptr_eq(&self.libraries, &session.libraries)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && self.defer_net_reconciliation == session.defer_net_reconciliation
            && self.relation_stage == session.relation_stage
            && session.snapshot().is_some_and(|project| Arc::ptr_eq(&project, &self.snapshot))
    }
}

enum PreparedOutcome {
    Captured(Value),
    Preview(Value, Box<super::SchematicPastePreview>),
    Insert { candidate: Arc<Project>, highest: u64, next_revision: u64, refused: Vec<(crate::library::parts::Reference, String)> },
}

/// Engine-validated reusable block result ready for reply-size checks and atomic publication.
pub struct PreparedBlock {
    source: BlockSource,
    command: &'static str,
    params: Value,
    outcome: PreparedOutcome,
}

impl PreparedBlock {
    /// Disposable geometry for a dry-run cursor. Publication still requires a fresh insert at the click point.
    pub fn cursor_preview(&self) -> Option<super::SchematicPastePreview> {
        match &self.outcome {
            PreparedOutcome::Preview(_, cursor) => Some((**cursor).clone()),
            _ => None,
        }
    }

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

    /// Model warnings to budget in the live envelope before committing this candidate.
    pub fn model_notices(&self) -> Vec<Value> {
        match &self.outcome {
            PreparedOutcome::Insert { candidate, refused, .. } => {
                crate::part_instances::model_storage::notices(Some(&self.source.snapshot), Some(candidate), refused)
            }
            _ => Vec::new(),
        }
    }

    /// Exact JSON reply this preparation produces if accepted, allowing live hosts to check
    /// the complete wire frame against `MAX_REPLY_BYTES` before committing.
    pub fn reply(&self, session: &Session, inspect: bool) -> Value {
        match &self.outcome {
            PreparedOutcome::Captured(report) | PreparedOutcome::Preview(report, _) => report.clone(),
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
                let (id, version, name, block) = BlockDocument::decode(&text)?;
                if is_cancelled() {
                    return Ok(None);
                }
                let CapturedBlock { mut fragment, source_pages } = block;
                reuse_pinned_footprints(&mut fragment, &destination)?;
                if is_cancelled() {
                    return Ok(None);
                }
                let source = Arc::clone(&fragment.project);
                let mut next = place_block(fragment, &destination, at, next_id)?;
                if is_cancelled() {
                    return Ok(None);
                }
                let originals: HashMap<Uuid, &SchematicSheet> = destination.sheets.iter().map(|sheet| (sheet.sheet_id, sheet)).collect();
                isolate_local_names(&mut next, &originals);
                if is_cancelled() {
                    return Ok(None);
                }
                check_placement(&source, &source_pages, &destination, &next, next_id)?;
                if is_cancelled() {
                    return Ok(None);
                }
                let mut next = validate_candidate(next)?;
                next.sheet_index = 0;
                if is_cancelled() {
                    return Ok(None);
                }
                // Use the same transaction as synchronous insertion, including Embed and Git
                // pin policy, without sharing mutable warning state with the editor.
                let mut worker = Session::empty_with_libraries(self.source.libraries.clone());
                worker.project = Some(self.source.snapshot.clone());
                worker.revision = self.source.revision;
                worker.defer_net_reconciliation = self.source.defer_net_reconciliation;
                worker.relation_stage = self.source.relation_stage;
                let prepared = worker.prepare_change(next)?;
                let next = prepared.snapshot;
                let highest = prepared.highest;
                if is_cancelled() {
                    return Ok(None);
                }
                if dry_run {
                    let preview = build_preview(&destination, &next, self.source.revision, id, version, name);
                    let shown = next.for_sheet(sheet).ok_or_else(|| invalid("missing destination sheet"))?;
                    PreparedOutcome::Preview(preview, Box::new(super::SchematicPastePreview::block(&destination, shown, at)))
                } else {
                    let next_revision = (self.source.revision + 1).max(highest);
                    let refused = worker.model_refusals.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
                    PreparedOutcome::Insert { candidate: next, highest, next_revision, refused }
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
            libraries: self.libraries.clone(),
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
            PreparedOutcome::Captured(report) | PreparedOutcome::Preview(report, _) => Ok(report),
            PreparedOutcome::Insert { candidate, highest, refused, .. } => {
                *self.model_refusals.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner) = refused;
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
    /// Refuse changes to existing electrical names on any sheet, including earlier block copies.
    /// Only the execute dry-run needs the rendered preview; apply skips preview collection.
    pub(crate) fn block_candidate(&self, params: &Value, render_preview: bool) -> Result<(crate::board::relations::Prepared, Value), CommandError> {
        self.check_revision(params)?;
        let destination = self.open_project()?;
        let destination =
            destination.for_sheet(destination.resolve_sheet(params["sheet"].as_str())?).ok_or_else(|| invalid("missing destination sheet"))?;
        let (id, version, name, block) = BlockDocument::decode(params["text"].as_str().ok_or_else(|| invalid("block text is required"))?)?;
        let CapturedBlock { mut fragment, source_pages } = block;
        reuse_pinned_footprints(&mut fragment, &destination)?;
        let at = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
        let source = Arc::clone(&fragment.project);
        let first_id = self.next_object_id()?;
        let mut next = place_block(fragment, &destination, at, first_id)?;
        let originals: HashMap<Uuid, &SchematicSheet> = destination.sheets.iter().map(|sheet| (sheet.sheet_id, sheet)).collect();
        isolate_local_names(&mut next, &originals);
        check_placement(&source, &source_pages, &destination, &next, first_id)?;
        let mut next = validate_candidate(next)?;
        next.sheet_index = 0;
        let prepared = self.prepare_change(next)?;
        if !render_preview {
            return Ok((prepared, Value::Null));
        }
        let preview = build_preview(&destination, &prepared.snapshot, self.revision(), id, version, name);
        Ok((prepared, preview))
    }
}

#[cfg(any(target_arch = "wasm32", test))]
mod browser;

#[cfg(test)]
mod tests;
