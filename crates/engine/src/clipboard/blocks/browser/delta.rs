//! Private, same-build worker messages, never a project or clipboard codec. Placement
//! appends geometry and parts. Carry those additions and the transaction's reconciled
//! metadata back, not the destination's other sheets, copper or binary payloads.
use super::*;
use crate::{
    board::{
        assignment::Assignment,
        definition::{FootprintDefinition, Key},
        identity::{Ownership, Registration},
    },
    library::{
        self,
        parts::{ModelRecord, Reference},
    },
    part_instances::{self, storage},
    persistence::{Documents, layout::Layout},
    schematic::{self, PartInstance, SymbolPlacement, Wire, WireEndpoint, fields},
    sheets::page,
};

const ROWS: usize = 64;
const BYTES: usize = 64 * 1024;

#[derive(Serialize, Deserialize)]
struct Part {
    definition: Key,
    ordinal: u64,
    reference_number: usize,
    reference: String,
    value: String,
    designator_locked: bool,
    metadata: fields::Metadata,
    simulation_source: Option<schematic::source::SourceSettings>,
    part: Option<part_instances::Record>,
    no_connects: BTreeMap<String, schematic::ElectricalType>,
    alternates: Vec<part_instances::alternates::Alternate>,
    bom_parts: Vec<part_instances::bom_parts::BomPart>,
    choices: Option<BTreeMap<String, String>>,
}

#[derive(Serialize, Deserialize)]
enum Row {
    Storage(Uuid, Option<u64>, Option<Uuid>, Option<(String, Option<String>)>),
    SymbolDefinition(Key, Value),
    Dependency(String, String),
    Part(Box<Part>),
    Footprint(Arc<FootprintDefinition>),
    Assignment(bool, Assignment),
    Decoupling(Arc<crate::decoupling::Decoupling>),
    Sheet(usize, Uuid, String, Option<Uuid>, Option<page::Record>, Arc<crate::parameters::Parameters>),
    Symbol(u64, u64, String, usize, Point, fields::Layouts, u8, bool),
    Wire(u64, [Value; 2], Option<Vec<Point>>, bool),
    Junction(u64, Point),
    Mark(u64),
    Port(crate::hierarchy::Label),
    Label(crate::net_labels::Label),
    Child(SheetSymbol),
    Text(crate::sheet_text::Text),
    Drawing(crate::sheet_graphics::SheetGraphic),
    Bus(crate::buses::Bus),
    Entry(crate::buses::BusEntry),
    Registry,
    Net(Box<crate::nets::Record>),
    Pairs,
    Pair(Arc<crate::nets::Pair>),
    Directives,
    Directive(crate::directives::Directive),
    Ownership(Option<Vec<Registration>>),
    Zone(usize, Box<crate::board::zones::Zone>),
    ViaAssignment(usize, Uuid, Option<crate::nets::NetAddress>),
    Relations(Option<Arc<crate::board::relations::Relations>>),
    LocalLibrary(Arc<library::sources::inventory::LocalLibrary>),
    DropAsset(String),
    Embed(Arc<ModelRecord>),
}

/// Pack whole rows only. Large records get their own task, as do model lookups.
#[derive(Default)]
struct Batches {
    batches: Vec<Vec<u8>>,
    rows: usize,
}

impl Batches {
    fn push(&mut self, row: Row) -> Result<(), String> {
        let bytes = serde_json::to_vec(&row).map_err(|e| e.to_string())?;
        let single = matches!(row, Row::Embed(_) | Row::Part(_) | Row::SymbolDefinition(..) | Row::Footprint(_));
        if single || self.rows >= ROWS || self.batches.last().is_none_or(|last| last.len() + bytes.len() + 1 > BYTES) {
            self.batches.push(Vec::new());
            self.rows = 0;
        }
        let batch = self.batches.last_mut().ok_or("Missing block batch.")?;
        batch.extend(bytes);
        batch.push(b'\n');
        self.rows = if single { ROWS } else { self.rows + 1 };
        Ok(())
    }

    /// Preserve shared definitions instead of expanding every placed unit into a copy.
    fn parts(&mut self, old: &Project, next: &Project) -> Result<(), String> {
        let mut symbols = BTreeSet::new();
        let mut docs = Documents::new();
        let mut steps = BTreeSet::new();
        let mut parts = Vec::new();
        for (&id, part) in next.components.iter().filter(|(id, _)| !old.components.contains_key(id)) {
            let d = &part.definition;
            let definition = (d.library.clone(), d.id.clone(), d.revision());
            if symbols.insert(definition.clone()) {
                self.push(Row::SymbolDefinition(definition.clone(), json!(library::saved_copy(d))))?;
            }
            if let Some(selection) = &part.part {
                let mut encoding = storage::DependencyEncoding::default();
                while !encoding.step(selection, &next.asset_payloads, &mut docs, &mut steps)?.0 {}
            }
            parts.push(Part {
                definition,
                ordinal: id,
                reference_number: part.reference_number,
                reference: part.reference.clone(),
                value: part.value.clone(),
                designator_locked: part.designator_locked,
                metadata: part.metadata.clone(),
                simulation_source: part.simulation_source,
                part: part.part.as_ref().map(part_instances::Selection::record),
                no_connects: part.no_connects.clone(),
                alternates: part.alternates.clone(),
                bom_parts: part.bom_parts.clone(),
                choices: next.pin_functions.owner(id).cloned(),
            });
        }
        for (path, bytes) in docs {
            self.push(Row::Dependency(path, String::from_utf8(bytes).map_err(|e| e.to_string())?))?;
        }
        for part in parts {
            self.push(Row::Part(Box::new(part)))?;
        }
        for (physical, previous, current, definitions) in [
            (false, &old.schematic_packages.assignments, &next.schematic_packages.assignments, &next.schematic_packages.definitions),
            (true, &old.board.assignments, &next.board.assignments, &next.board.definitions),
        ] {
            let mut sent = BTreeSet::new();
            for (id, assignment) in current {
                if !previous.contains_key(id) {
                    let key = assignment.key();
                    if old.assignment_definition(&key).is_none() && sent.insert(key.clone()) {
                        self.push(Row::Footprint(definitions[&key].clone()))?;
                    }
                    self.push(Row::Assignment(physical, assignment.clone()))?;
                }
            }
        }
        Ok(())
    }

    /// Existing sheet order is stable. Even an untouched sheet may acquire an occurrence ID.
    fn sheet(&mut self, index: usize, old: Option<&SchematicSheet>, sheet: &SchematicSheet) -> Result<(), String> {
        self.push(Row::Sheet(
            index,
            sheet.sheet_id,
            sheet.sheet_name.clone(),
            sheet.occurrence_id,
            sheet.page.map(page::Page::record),
            sheet.parameters.clone(),
        ))?;
        for s in sheet.symbols.iter().skip(old.map_or(0, |s| s.symbols.len())) {
            self.push(Row::Symbol(s.ordinal, s.component, s.unit.clone(), s.unit_index, s.position, s.field_layout.clone(), s.rotation, s.mirrored))?;
        }
        for w in sheet.wires.iter().skip(old.map_or(0, |s| s.wires.len())) {
            self.push(Row::Wire(w.ordinal, w.endpoints.map(WireEndpoint::inspect), w.bends.clone(), w.locked))?;
        }
        for (&id, &point) in sheet.junctions.iter() {
            if !old.is_some_and(|s| s.junctions.contains_key(&id)) {
                self.push(Row::Junction(id, point))?;
            }
        }
        for &id in sheet.no_connect_ends.iter() {
            if !old.is_some_and(|s| s.no_connect_ends.contains(&id)) {
                self.push(Row::Mark(id))?;
            }
        }
        macro_rules! added {
            ($field:ident, $kind:ident) => {
                for item in sheet.$field.iter().skip(old.map_or(0, |s| s.$field.len())) {
                    self.push(Row::$kind(item.clone()))?;
                }
            };
        }
        added!(labels, Port);
        added!(net_labels, Label);
        added!(subsheets, Child);
        added!(texts, Text);
        added!(graphics, Drawing);
        added!(buses, Bus);
        added!(bus_entries, Entry);
        Ok(())
    }
}

/// Called only on the worker, after the normal edit transaction. Registry and board
/// references may change even though the insertion creates no board placements.
pub(super) fn encode(old: &Project, next: &Project, refused: &[(Reference, String)]) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Batches::default();
    let layout = next.layout.as_ref().map(|l| (l.root.clone(), l.folder.clone()));
    out.push(Row::Storage(next.id, next.numeric_id_high_water, next.circuit_use, layout))?;
    out.parts(old, next)?;
    if next.decoupling != old.decoupling {
        out.push(Row::Decoupling(next.decoupling.clone()))?;
    }
    for (index, sheet) in next.sheets.iter().enumerate() {
        out.sheet(index, old.sheets.get(index), sheet)?;
    }
    if next.net_registry.records != old.net_registry.records {
        out.push(Row::Registry)?;
        for net in next.net_registry.records.iter() {
            out.push(Row::Net(Box::new(net.clone())))?;
        }
    }
    // A member can gain a terminal without changing its persistent net record.
    if next.net_registry.pairs != old.net_registry.pairs {
        out.push(Row::Pairs)?;
        for pair in next.net_registry.pairs.iter() {
            out.push(Row::Pair(pair.clone()))?;
        }
    }
    if next.schematic_directives != old.schematic_directives {
        out.push(Row::Directives)?;
        for directive in next.schematic_directives.iter() {
            out.push(Row::Directive(directive.clone()))?;
        }
    }
    if next.board.ownership != old.board.ownership {
        out.push(Row::Ownership(next.board.ownership.records()))?;
    }
    for (i, zone) in next.board.zones.iter().enumerate() {
        if old.board.zones.get(i) != Some(zone) {
            out.push(Row::Zone(i, Box::new(zone.clone())))?;
        }
    }
    for (i, via) in next.board.vias.iter().enumerate() {
        let previous = old.board.vias.get(i).filter(|v| v.id == via.id).ok_or("Unexpected block via.")?;
        if previous.net_assignment != via.net_assignment {
            out.push(Row::ViaAssignment(i, via.id, via.net_assignment))?;
        }
    }
    if next.board.relations != old.board.relations {
        out.push(Row::Relations(next.board.relations.clone()))?;
    }
    if next.local_library != old.local_library {
        out.push(Row::LocalLibrary(next.local_library.clone()))?;
    }
    for path in old.asset_payloads.keys().filter(|path| !next.asset_payloads.contains_key(*path)) {
        out.push(Row::DropAsset(path.clone()))?;
    }
    // The worker's empty catalog already applied policy to project-held bytes. Only
    // missing new pins need access to the original editor's installed libraries.
    if !refused.is_empty() {
        let models = next.pinned_models();
        for (reference, _) in refused {
            out.push(Row::Embed(models[reference].clone()))?;
        }
    }
    Ok(out.batches)
}

/// A private copy-on-write overlay. Dropping it (including at a cancellation boundary)
/// cannot affect the source, the library catalog or Undo history.
#[derive(Default)]
pub(super) struct Reader {
    symbols: BTreeMap<Key, Arc<schematic::SymbolDefinition>>,
    footprints: BTreeMap<Key, Arc<FootprintDefinition>>,
    docs: Documents,
    used: BTreeSet<String>,
    parts: storage::Reader,
    pub(super) refused: Vec<(Reference, String)>,
    sheet: usize,
    started: bool,
}

impl Reader {
    /// Read one worker batch without a project codec, net traversal or placement pass.
    pub(super) async fn apply<F: Future<Output = bool>>(
        &mut self,
        source: &BlockSource,
        next: &mut Project,
        batch: &[u8],
        resume: &mut impl FnMut() -> F,
    ) -> Result<bool, String> {
        for row in serde_json::Deserializer::from_slice(batch).into_iter::<Row>() {
            let row = row.map_err(|e| e.to_string())?;
            if !self.started && !matches!(row, Row::Storage(..)) {
                return Err("Missing block delta header.".into());
            }
            let sheet = &mut Arc::make_mut(&mut next.sheets)[self.sheet];
            match row {
                Row::Storage(id, watermark, circuit, layout) => {
                    if self.started || id != next.id {
                        return Err("Unexpected block project.".into());
                    }
                    self.started = true;
                    next.numeric_id_high_water = watermark;
                    next.circuit_use = circuit;
                    next.layout = layout.map(|(root, folder)| Layout { root, folder });
                    next.named_graph = Arc::default();
                    next.net_records_proof = Default::default();
                }
                Row::SymbolDefinition(key, value) => {
                    self.symbols.insert(key, library::read_saved_copy(value)?);
                }
                Row::Dependency(path, text) => {
                    self.docs.insert(path, text.into_bytes());
                }
                Row::Part(part) => {
                    // Avoid a single deep copy of the destination's entire part table
                    // on the first append. The remainder of the overlay now owns it.
                    if Arc::ptr_eq(&next.components, &source.snapshot.components) {
                        let mut parts = BTreeMap::new();
                        for (i, (&id, part)) in source.snapshot.components.iter().enumerate() {
                            if i % ROWS == 0 && !resume().await {
                                return Ok(false);
                            }
                            parts.insert(id, part.clone());
                        }
                        next.components = Arc::new(parts);
                    }
                    let Part {
                        definition,
                        ordinal,
                        reference_number,
                        reference,
                        value,
                        designator_locked,
                        metadata,
                        simulation_source,
                        part,
                        no_connects,
                        alternates,
                        bom_parts,
                        choices,
                    } = *part;
                    let definition = self.symbols.get(&definition).ok_or("Missing block symbol.")?.clone();
                    let part = part.map(|record| self.parts.selection(record, definition.clone(), &self.docs, &mut self.used)).transpose()?;
                    if let Some(choices) = choices {
                        Arc::make_mut(&mut next.pin_functions).replace(ordinal, choices)?;
                    }
                    Arc::make_mut(&mut next.components).insert(
                        ordinal,
                        PartInstance {
                            definition,
                            ordinal,
                            reference_number,
                            reference,
                            value,
                            designator_locked,
                            metadata,
                            simulation_source,
                            part,
                            no_connects,
                            alternates,
                            bom_parts,
                        },
                    );
                }
                Row::Footprint(d) => {
                    self.footprints.insert(d.key(), d);
                }
                Row::Assignment(physical, a) => {
                    let key = a.key();
                    let d = self.footprints.get(&key).or_else(|| next.assignment_definition(&key)).ok_or("Missing block footprint.")?.clone();
                    if physical {
                        let board = Arc::make_mut(&mut next.board);
                        board.definitions.insert(key, d);
                        board.assignments.insert(a.component, a);
                    } else {
                        let packages = Arc::make_mut(&mut next.schematic_packages);
                        packages.definitions.insert(key, d);
                        packages.assignments.insert(a.component, a);
                    }
                }
                Row::Decoupling(ties) => next.decoupling = ties,
                Row::Sheet(index, id, name, occurrence, page, parameters) => {
                    let sheets = Arc::make_mut(&mut next.sheets);
                    if index == sheets.len() {
                        let mut added = SchematicSheet::empty(id, name);
                        added.page = page.map(page::Page::try_from).transpose()?;
                        added.parameters = parameters;
                        sheets.push(added);
                    }
                    let target = sheets.get_mut(index).filter(|s| s.sheet_id == id).ok_or("Unexpected block sheet.")?;
                    target.occurrence_id = occurrence;
                    target.connectivity = Arc::default();
                    self.sheet = index;
                }
                Row::Symbol(ordinal, component, unit, unit_index, position, field_layout, rotation, mirrored) => {
                    let definition = next.components.get(&component).ok_or("Missing block component.")?.definition.clone();
                    Arc::make_mut(&mut next.units).insert((component, unit.clone()), ordinal);
                    Arc::make_mut(&mut sheet.symbols).push(SymbolPlacement {
                        definition,
                        ordinal,
                        component,
                        unit,
                        unit_index,
                        position,
                        field_layout,
                        rotation,
                        mirrored,
                    });
                }
                Row::Wire(ordinal, endpoints, bends, locked) => {
                    let [a, b] = endpoints.each_ref().map(WireEndpoint::parse);
                    let endpoints = [a.ok_or("Invalid block wire.")?, b.ok_or("Invalid block wire.")?];
                    Arc::make_mut(&mut sheet.wires).push(Wire { ordinal, endpoints, bends, locked });
                }
                Row::Junction(id, position) => {
                    Arc::make_mut(&mut sheet.junctions).insert(id, position);
                }
                Row::Mark(id) => {
                    Arc::make_mut(&mut sheet.no_connect_ends).insert(id);
                }
                Row::Port(v) => Arc::make_mut(&mut sheet.labels).push(v),
                Row::Label(v) => Arc::make_mut(&mut sheet.net_labels).push(v),
                Row::Child(v) => Arc::make_mut(&mut sheet.subsheets).push(v),
                Row::Text(v) => Arc::make_mut(&mut sheet.texts).push(v),
                Row::Drawing(v) => Arc::make_mut(&mut sheet.graphics).push(v),
                Row::Bus(v) => Arc::make_mut(&mut sheet.buses).push(v),
                Row::Entry(v) => Arc::make_mut(&mut sheet.bus_entries).push(v),
                Row::Registry => Arc::make_mut(&mut next.net_registry).records = Arc::default(),
                Row::Net(net) => Arc::make_mut(&mut Arc::make_mut(&mut next.net_registry).records).push(*net),
                Row::Pairs => Arc::make_mut(&mut next.net_registry).pairs = Arc::default(),
                Row::Pair(pair) => Arc::make_mut(&mut Arc::make_mut(&mut next.net_registry).pairs).push(pair),
                Row::Directives => next.schematic_directives = Arc::default(),
                Row::Directive(directive) => Arc::make_mut(&mut next.schematic_directives).push(directive),
                Row::Ownership(records) => Arc::make_mut(&mut next.board).ownership = Ownership::decode(records, next)?,
                Row::Zone(i, zone) => *Arc::make_mut(&mut next.board).zones.get_mut(i).ok_or("Missing zone.")? = *zone,
                Row::ViaAssignment(i, id, assignment) => {
                    // Patch only the successor address. Via serde omits the board-owned test-point marks.
                    let via = Arc::make_mut(&mut next.board).vias.get_mut(i).filter(|v| v.id == id).ok_or("Missing via.")?;
                    via.net_assignment = assignment;
                }
                Row::Relations(v) => Arc::make_mut(&mut next.board).relations = v,
                Row::LocalLibrary(v) => next.local_library = v,
                Row::DropAsset(path) => {
                    Arc::make_mut(&mut next.asset_payloads).remove(&path);
                }
                Row::Embed(record) => {
                    use std::task::{Context, Poll, Waker};
                    let meter = library::sources::WorkMeter::default();
                    let mut work = std::pin::pin!(part_instances::model_storage::embed_from_catalog(
                        &source.libraries,
                        Arc::make_mut(&mut next.asset_payloads),
                        &record,
                        &meter,
                    ));
                    loop {
                        meter.set_budget(1);
                        if let Poll::Ready(result) = work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                            if let Err(reason) = result {
                                self.refused.push((record.reference(), reason));
                            }
                            break;
                        }
                        if !resume().await {
                            return Ok(false);
                        }
                    }
                }
            }
        }
        Ok(true)
    }
}
