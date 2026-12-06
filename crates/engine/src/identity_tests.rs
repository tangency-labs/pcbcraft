//! Each object kind of the identity scheme carries a persistent UUID or an owner token, or is a
//! listed gap, and each record a command-built project saves is classified.
//!
//! The audit reads the production documents of a command-built project rather than a list of
//! types, so a newly persisted record without a classification fails here. The record and kind
//! tables below are the inventory described in `docs/formats/object-identity.md`.
use super::*;
use crate::{
    board::{setup::LayerPurpose, track::tests as tracks},
    nets::{Anchor, AnchorKind, ClassTarget},
    persistence::{Documents, ENTRY_POINT, decode_documents, encode_documents},
};
use std::collections::{BTreeMap, BTreeSet};

/// How a saved record names itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Form {
    /// A canonical UUID in its `id` field.
    Uuid,
    /// A project counter whose object has a persistent UUID in its `uuid` field. When a legacy
    /// project has none, opening it assigns random v4 UUIDs in memory before the first save.
    Identified,
    /// A positive project counter, saved as a number or as `prefix-N` text.
    Counter,
    /// Authored text such as a library item key.
    Name,
    /// No `id` field; the record is content of its owner.
    Owned,
    /// A plain value saved as a list element or under an id key, such as a wire end in a list.
    Value,
}

/// The object kinds that the identity scheme addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Component,
    SymbolUnit,
    Wire,
    Junction,
    NetLabel,
    PowerPort,
    Sheet,
    SheetInstance,
    Port,
    Net,
    NetClass,
    PartGroup,
    FootprintInstance,
    TrackSegment,
    Arc,
    Via,
    Zone,
    Pour,
    Keepout,
    BoardDrawing,
    Text,
    Dimension,
    Rule,
    Layer,
    Board,
    LibraryItem,
    Pin,
    Pad,
}

impl Kind {
    const ALL: [Kind; 28] = [
        Kind::Component,
        Kind::SymbolUnit,
        Kind::Wire,
        Kind::Junction,
        Kind::NetLabel,
        Kind::PowerPort,
        Kind::Sheet,
        Kind::SheetInstance,
        Kind::Port,
        Kind::Net,
        Kind::NetClass,
        Kind::PartGroup,
        Kind::FootprintInstance,
        Kind::TrackSegment,
        Kind::Arc,
        Kind::Via,
        Kind::Zone,
        Kind::Pour,
        Kind::Keepout,
        Kind::BoardDrawing,
        Kind::Text,
        Kind::Dimension,
        Kind::Rule,
        Kind::Layer,
        Kind::Board,
        Kind::LibraryItem,
        Kind::Pin,
        Kind::Pad,
    ];

    /// Where this kind's identity lives in the current engine. The match is exhaustive so a new
    /// kind cannot be added without deciding its address.
    fn address(self) -> Address {
        use Address::{Absent, Records, Token};
        match self {
            Kind::Component => Records(&["project.json:components[]"]),
            Kind::SymbolUnit => Records(&["sheets/*:symbols[]"]),
            // Power ports are placements of native power definitions.
            Kind::PowerPort => Records(&["sheets/*:symbols[]"]),
            Kind::Wire => Records(&["sheets/*:wires[]"]),
            Kind::Junction => Records(&["sheets/*:junctions[]"]),
            Kind::NetLabel => Records(&["sheets/*:net_labels[]"]),
            Kind::Sheet => Records(&["project.json:sheets[]", "sheets/*:"]),
            Kind::SheetInstance => Records(&["sheets/*:subsheets[]", "instances.json:sheet_occurrences[]"]),
            Kind::Port => Records(&["sheets/*:labels[]"]),
            Kind::Net => Records(&["instances.json:net_registry.records[]"]),
            Kind::NetClass => Records(&["project.json:net_classes.definitions[]"]),
            Kind::PartGroup => Records(&["project.json:part_groups.groups[]"]),
            Kind::FootprintInstance => Records(&["board.json:footprints[]"]),
            Kind::TrackSegment => Records(&["board.json:tracks[]"]),
            Kind::Via => Records(&["board.json:vias[]"]),
            Kind::Zone => Records(&["board.json:zones[]"]),
            Kind::BoardDrawing => Records(&["board.json:graphics.items[]"]),
            Kind::Rule => Records(&["board.json:rules"]),
            Kind::Layer => Records(&["board.json:setup.layers[]"]),
            Kind::Board => Records(&["project.json:boards[]"]),
            Kind::LibraryItem => Records(&["library/symbols/*:", "library/footprints/*:"]),
            Kind::Pin => Token(Kind::SymbolUnit),
            Kind::Pad => Token(Kind::FootprintInstance),
            Kind::Arc | Kind::Pour | Kind::Keepout | Kind::Text | Kind::Dimension => Absent,
        }
    }
}

/// The saved location of a kind's identity.
#[derive(Clone, Copy, Debug)]
enum Address {
    /// Saved records; the kind has a persistent UUID only when every one of them does.
    Records(&'static [&'static str]),
    /// An owner record plus a name, such as a pin number. Stable only while the owner is.
    Token(Kind),
    /// The engine has no saved record of this kind yet; its first record must be classified.
    Absent,
}

/// Every record path the fixture saves, the identity forms it is expected to show, and what it is.
/// Owned and value paths are listed too, so content cannot hide a new kind; see `Seen::walk`. A
/// list that is empty in the fixture is declared with no forms, so the first element a fixture
/// saves there has to be classified.
const RECORDS: &[(&str, &[Form], &str)] = &[
    ("project.json:", &[Form::Uuid], "project"),
    ("project.json:boards[]", &[Form::Uuid], "board registration"),
    ("project.json:sheets[]", &[Form::Uuid], "sheet reference"),
    ("project.json:components[]", &[Form::Identified], "component"),
    ("project.json:components[].metadata", &[Form::Owned], "component metadata"),
    ("project.json:components[].metadata.attributes", &[Form::Owned], "component attributes"),
    ("project.json:components[].metadata.fields", &[Form::Owned], "component fields"),
    ("project.json:net_classes", &[Form::Owned], "net class catalog"),
    ("project.json:net_classes.definitions[]", &[Form::Uuid], "net class"),
    ("project.json:net_classes.definitions[].rules", &[Form::Owned], "net class rule values"),
    ("project.json:part_groups", &[Form::Owned], "part group catalog"),
    ("project.json:part_groups.groups[]", &[Form::Uuid], "part group"),
    ("project.json:parameters", &[Form::Owned], "project parameters"),
    ("sheets/*:", &[Form::Uuid], "sheet document"),
    ("sheets/*:page", &[Form::Owned], "sheet page"),
    ("sheets/*:page.at_nm[]", &[Form::Value], "page origin coordinate"),
    ("sheets/*:page.template", &[Form::Owned], "sheet page template"),
    ("sheets/*:parameters", &[Form::Owned], "sheet parameters"),
    ("sheets/*:symbols[]", &[Form::Identified], "placed symbol unit"),
    ("sheets/*:symbols[].field_layout", &[Form::Owned], "symbol field layout"),
    ("sheets/*:symbols[].field_layout.reference", &[Form::Owned], "reference field placement"),
    ("sheets/*:symbols[].field_layout.value", &[Form::Owned], "value field placement"),
    ("sheets/*:symbols[].field_layout.value.offset", &[Form::Owned], "value field offset"),
    ("sheets/*:wires[]", &[Form::Identified], "wire"),
    ("sheets/*:wires[].from", &[Form::Owned], "wire start"),
    ("sheets/*:wires[].to", &[Form::Owned], "wire end"),
    ("sheets/*:wires[].bends[]", &[Form::Owned], "wire bend point"),
    ("sheets/*:no_connect_ends[]", &[Form::Value], "no-connect intent on a wire end"),
    ("sheets/*:junctions[]", &[Form::Identified], "junction"),
    ("sheets/*:net_labels[]", &[Form::Identified], "net label"),
    ("sheets/*:net_labels[].at", &[Form::Owned], "net label position"),
    ("sheets/*:labels[]", &[Form::Identified], "hierarchical label (port)"),
    ("sheets/*:labels[].at", &[Form::Owned], "hierarchical label position"),
    ("sheets/*:subsheets[]", &[Form::Identified], "sheet symbol"),
    ("sheets/*:subsheets[].at", &[Form::Owned], "sheet symbol position"),
    ("board.json:", &[Form::Owned], "board document; the board's id is its registration"),
    ("board.json:setup", &[Form::Owned], "board setup"),
    ("board.json:setup.layers[]", &[Form::Uuid], "layer"),
    ("board.json:setup.stackup", &[Form::Uuid], "stackup"),
    ("board.json:setup.stackup.strata[]", &[Form::Uuid, Form::Owned], "stratum; copper strata are addressed by their layer"),
    ("board.json:rules", &[Form::Uuid], "board rule set"),
    ("board.json:rules.values", &[Form::Owned], "board rule values"),
    ("board.json:baseline", &[Form::Owned], "accepted schematic baseline"),
    ("board.json:baseline.source", &[Form::Owned], "baseline source revision"),
    ("board.json:baseline.components", &[Form::Owned], "accepted components, keyed by component"),
    ("board.json:baseline.components.{id}", &[Form::Owned], "accepted component"),
    ("board.json:baseline.components.{id}.terminals[]", &[Form::Value], "accepted component terminal"),
    ("board.json:baseline.components.{id}.package", &[Form::Owned], "accepted package choice"),
    ("board.json:baseline.components.{id}.package.mapping", &[Form::Owned], "accepted pad mapping"),
    ("board.json:baseline.components.{id}.package.mapping.{id}", &[Form::Value], "accepted pad mapping entry"),
    ("board.json:baseline.nets[]", &[Form::Owned], "accepted connection"),
    ("board.json:baseline.nets[].names[]", &[Form::Value], "accepted connection name"),
    ("board.json:baseline.nets[].terminals[]", &[Form::Owned], "accepted connection terminal"),
    ("board.json:assignments[]", &[Form::Owned], "package choice, keyed by component"),
    ("board.json:assignments[].mapping", &[Form::Owned], "package pad mapping"),
    ("board.json:assignments[].mapping.{id}", &[Form::Value], "package pad mapping entry"),
    ("board.json:graphics", &[Form::Owned], "board drawing collection"),
    ("board.json:graphics.layers[]", &[], "board drawing layer list, empty in the fixture"),
    ("board.json:graphics.items[]", &[Form::Uuid], "board drawing"),
    ("board.json:graphics.items[].points[]", &[Form::Owned], "board drawing vertex"),
    ("board.json:tracks[]", &[Form::Uuid], "track segment"),
    ("board.json:tracks[].start", &[Form::Owned], "track start point"),
    ("board.json:tracks[].end", &[Form::Owned], "track end point"),
    ("board.json:vias[]", &[Form::Uuid], "via"),
    ("board.json:vias[].at", &[Form::Owned], "via position"),
    ("board.json:zones[]", &[Form::Uuid], "zone outline"),
    ("board.json:zones[].points[]", &[Form::Owned], "zone outline vertex"),
    ("board.json:zones[].options", &[Form::Owned], "zone fill intent"),
    ("board.json:footprints[]", &[Form::Counter], "footprint instance"),
    ("board.json:footprints[].mapping", &[Form::Owned], "footprint pad mapping"),
    ("board.json:footprints[].mapping.{id}", &[Form::Value], "footprint pad mapping entry"),
    ("instances.json:", &[Form::Owned], "instance document of the registered board"),
    ("instances.json:circuit_uses[]", &[Form::Uuid], "circuit use"),
    ("instances.json:sheet_occurrences[]", &[Form::Uuid], "sheet occurrence"),
    ("instances.json:part_group_memberships[]", &[Form::Owned], "membership addressed by part instance and group"),
    ("instances.json:compact_part_group_memberships", &[Form::Owned], "compressed membership envelope"),
    ("instances.json:compact_part_group_memberships.groups[]", &[Form::Value], "group UUID dictionary reference"),
    ("instances.json:compact_part_group_memberships.part_instances[]", &[Form::Owned], "membership set addressed by part instance"),
    ("instances.json:compact_part_group_memberships.part_instances[].groups[]", &[Form::Value], "local dictionary reference, not an object identity"),
    ("instances.json:net_registry", &[Form::Owned], "net registry"),
    ("instances.json:net_registry.records[]", &[Form::Uuid], "net"),
    ("instances.json:net_registry.records[].state", &[Form::Owned], "net state"),
    ("instances.json:net_registry.records[].primary", &[Form::Owned], "net primary anchor"),
    ("instances.json:net_registry.records[].primary.scope", &[Form::Uuid], "scope reference in a net anchor"),
    ("instances.json:net_registry.records[].fallbacks[]", &[Form::Owned], "net fallback anchor"),
    ("instances.json:net_registry.records[].fallbacks[].scope", &[Form::Uuid], "scope reference in a net anchor"),
    ("instances.json:net_registry.records[].class_bindings[]", &[Form::Owned], "net class binding"),
    ("instances.json:net_registry.records[].lineage[]", &[], "net lineage, empty in the fixture"),
    ("library/symbols/*:", &[Form::Name], "symbol definition"),
    ("library/footprints/*:", &[Form::Name], "footprint definition"),
];

/// Kinds without a persistent UUID today. Shrink this list as each kind moves to UUIDs.
const EXPECTED_GAPS: &[Kind] = &[Kind::FootprintInstance, Kind::LibraryItem, Kind::Pad];

/// Saved records whose counter names an object of the schematic identity scheme.
const IDENTIFIED: &[(&str, identity::Kind)] = &[
    ("project.json:components[]", identity::Kind::PartInstance),
    ("sheets/*:symbols[]", identity::Kind::Symbol),
    ("sheets/*:wires[]", identity::Kind::Wire),
    ("sheets/*:junctions[]", identity::Kind::Junction),
    ("sheets/*:net_labels[]", identity::Kind::NetLabel),
    ("sheets/*:labels[]", identity::Kind::Port),
    ("sheets/*:subsheets[]", identity::Kind::SheetSymbol),
];

/// Run one revision-checked catalog command, naming it if the fixture is refused.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    if command != "project.new" {
        params["expected_revision"] = json!(session.revision());
    }
    if let Err(error) = session.apply_fixture(command, &params) {
        panic!("{command}: {error}");
    }
}

/// A routed board plus a track, via, zone, drawing, rule set, net class and binding, power port, bent
/// wire, no-connect, net label, child sheet with a port, parameters and a page setting, built only
/// through shared commands.
fn fixture() -> Session {
    let mut s = tracks::routed_fixture();
    let project = s.project().unwrap().clone();
    let board_id = project.board_target().unwrap().board;
    let root = project.sheets().next().unwrap().target;
    let copper = tracks::copper_layers(&s);
    let silkscreen = tracks::view(&s).setup().unwrap().layers().iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id;
    let point = |x_nm: i64, y_nm: i64| json!({"x_nm":x_nm,"y_nm":y_nm});

    apply(
        &mut s,
        board::track::ADD_TRACKS,
        json!({"layer":copper[0],"width_nm":250_000,"points":[point(0, 50_000_000), point(10_000_000, 50_000_000)]}),
    );
    apply(&mut s, board::track::ADD_VIA, json!({"at":point(0, 40_000_000),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    apply(
        &mut s,
        board::drawing::ADD_DRAWING,
        json!({"layer":silkscreen,"points":[point(0, 60_000_000), point(10_000_000, 60_000_000)],"stroke_nm":150_000,"closed":false}),
    );
    let rules = board::rules::Values { clearance_nm: 400_000, ..board::rules::Values::default() };
    apply(&mut s, board::rules::SET_RULES, json!({"board":board_id,"rules":rules}));

    apply(&mut s, net_classes::CREATE, json!({"name":"Power","rules":{"clearance_nm":500_000}}));
    let project = s.project().unwrap().clone();
    let class = project.net_classes().definitions[0].id;
    let component = *project.components.keys().next().unwrap();
    let anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: uuid::Uuid::nil(),
        object: component,
        terminal: "1".into(),
    };
    apply(&mut s, nets::SET_CLASSES, json!({"target":ClassTarget::Derived{anchor},"classes":[class]}));
    apply(&mut s, part_groups::CREATE, json!({"name":"Analog parts"}));
    let group = s.project().unwrap().part_groups().groups[0].id;
    apply(&mut s, part_groups::SET_GROUPS, json!({"part_instance":part_groups::part_instance_address(component),"groups":[group]}));

    let net = s.project().unwrap().net_registry.records.iter().find(|r| matches!(r.state, nets::State::Active {})).unwrap().id;
    apply(
        &mut s,
        board::zones::ADD_ZONE,
        json!({"board":board_id,"net":net,"layer":copper[0],"points":[point(0,70_000_000),point(10_000_000,70_000_000),point(0,80_000_000)]}),
    );

    let gnd = s.libraries.symbol("power", "gnd", 1).unwrap();
    let digest = library::sources::symbol_digest(&gnd).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"power","definition":"gnd","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":25_400_000}),
    );
    let project = s.project().unwrap().clone();
    let pin = project.symbols().last().unwrap().terminals()[0];
    let at = project.terminal_position(pin).unwrap();
    let (x_nm, y_nm) = (at.x_nm - 25_400_000, at.y_nm);
    apply(&mut s, DRAW_WIRE, json!({"from":pin.inspect(),"to":point(x_nm, y_nm + 25_400_000),"bends":[point(x_nm, y_nm)]}));
    let end = s.project().unwrap().wire_end_targets().next().unwrap().0;
    apply(&mut s, no_connect::SET, json!({"target":end,"marked":true}));
    apply(&mut s, net_labels::ADD, json!({"name":"SENSE","style":"global","x_nm":127_000_000,"y_nm":127_000_000}));

    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Child","x_nm":76_200_000,"y_nm":0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"EN","direction":"input","x_nm":0,"y_nm":0}));
    apply(&mut s, parameters::SET, json!({"scope":"project","name":"Revision","value":"B"}));
    apply(&mut s, parameters::SET, json!({"scope":"sheet","sheet":root.id(),"name":"Title","value":"Audit"}));
    apply(&mut s, sheets::page::SET_PAGE, json!({"sheet":root.id(),"paper":"a3","orientation":"landscape"}));
    s
}

/// Fold a stored document path to its role: one name for every sheet, board folder and library item.
fn document_role(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    if path.starts_with("library/symbols/") {
        "library/symbols/*".into()
    } else if path.starts_with("library/footprints/") {
        "library/footprints/*".into()
    } else if path.starts_with("sheets/") {
        "sheets/*".into()
    } else {
        file.into()
    }
}

/// Classify a record at a path by its own `id` and `uuid` fields.
fn form(path: &str, record: &Map<String, Value>) -> Form {
    let canonical = |value: Option<&Value>| {
        value.and_then(Value::as_str).is_some_and(|text| uuid::Uuid::parse_str(text).is_ok_and(|id| id.hyphenated().to_string() == text))
    };
    let identified = IDENTIFIED.iter().any(|(identified, _)| *identified == path);
    if identified && record.get("id").is_some_and(Value::is_u64) && (canonical(record.get("uuid")) || !record.contains_key("uuid")) {
        return Form::Identified;
    }
    match record.get("id") {
        None => Form::Owned,
        Some(Value::Number(_)) => Form::Counter,
        Some(Value::String(text)) if uuid::Uuid::parse_str(text).is_ok_and(|id| id.hyphenated().to_string() == *text) => Form::Uuid,
        Some(Value::String(text))
            if text.rsplit_once('-').is_some_and(|(prefix, _)| schematic::wiring::parse_id(text, &format!("{prefix}-")).is_some()) =>
        {
            Form::Counter
        }
        Some(_) => Form::Name,
    }
}

/// Saved records by path: the forms seen, and the `id` values for owner-token checks.
#[derive(Default)]
struct Seen {
    forms: BTreeMap<String, BTreeSet<Form>>,
    ids: BTreeMap<String, BTreeSet<String>>,
}

impl Seen {
    /// Record one stored document. Library definitions are versioned as a whole, so only their
    /// root is an addressed record and their content is not walked.
    fn document(&mut self, path: &str, bytes: &[u8]) {
        let value: Value = serde_json::from_slice(bytes).unwrap();
        let role = document_role(path);
        let library = role.starts_with("library/");
        self.walk(&format!("{role}:"), &value, false, !library);
    }

    /// Visit one JSON value and register it under its path when it could hold an object of some
    /// kind: every JSON object, wherever it is nested, and every value that is an element of a
    /// list or sits under an id key. An empty list registers its element path with no forms, so a
    /// list that the fixture leaves empty is still declared. Only named scalar fields are left out,
    /// because a field holds one value of its owner rather than a collection of objects. Map keys
    /// that are ids fold to `{id}` so paths name roles, not objects.
    fn walk(&mut self, path: &str, value: &Value, element: bool, descend: bool) {
        match value {
            Value::Object(object) => {
                self.forms.entry(path.into()).or_default().insert(form(path, object));
                if let Some(id) = object.get("id") {
                    let id = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
                    self.ids.entry(path.into()).or_default().insert(id);
                }
                if descend {
                    for (key, child) in object {
                        let keyed = uuid::Uuid::parse_str(key).is_ok() || key.bytes().all(|b| b.is_ascii_digit());
                        let key = if keyed { "{id}" } else { key };
                        let separator = if path.ends_with(':') { "" } else { "." };
                        self.walk(&format!("{path}{separator}{key}"), child, keyed, true);
                    }
                }
            }
            Value::Array(items) => {
                if element {
                    self.forms.entry(path.into()).or_default().insert(Form::Value);
                }
                if items.is_empty() {
                    self.forms.entry(format!("{path}[]")).or_default();
                }
                for item in items {
                    self.walk(&format!("{path}[]"), item, true, true);
                }
            }
            _ if element => {
                self.forms.entry(path.into()).or_default().insert(Form::Value);
            }
            _ => {}
        }
    }
}

/// Kinds whose identity is not a persistent UUID: records with any other form, and tokens whose
/// owner is itself such a kind.
fn gaps(forms: &BTreeMap<&str, &[Form]>) -> BTreeSet<Kind> {
    let mut gaps = BTreeSet::new();
    for kind in Kind::ALL {
        if let Address::Records(paths) = kind.address()
            && paths.iter().any(|path| forms.get(path).is_none_or(|forms| *forms != [Form::Uuid] && *forms != [Form::Identified]))
        {
            gaps.insert(kind);
        }
    }
    for kind in Kind::ALL {
        if let Address::Token(owner) = kind.address()
            && gaps.contains(&owner)
        {
            gaps.insert(kind);
        }
    }
    gaps
}

/// The inventory problems in a set of saved documents, followed by the registered paths and their
/// forms for the failure message. An empty problem list means every registered path is declared
/// with the forms it shows, every declared path is saved, every kind has a declared address and
/// the kinds without a persistent UUID are exactly the listed gaps.
fn inventory_problems(documents: &Documents) -> (Vec<String>, String) {
    let mut seen = Seen::default();
    for (path, bytes) in documents {
        seen.document(path, bytes);
    }

    let declared: BTreeMap<&str, &[Form]> = RECORDS.iter().map(|(path, forms, _)| (*path, *forms)).collect();
    let mut problems = Vec::new();
    for (path, forms) in &seen.forms {
        match declared.get(path.as_str()) {
            None => problems.push(format!("unclassified record {path}: {forms:?}")),
            Some(expected) if !expected.iter().copied().eq(forms.iter().copied()) => {
                problems.push(format!("record {path} shows {forms:?}, declared {expected:?}"))
            }
            Some(_) => {}
        }
    }
    for path in declared.keys().filter(|path| !seen.forms.contains_key(**path)) {
        let compact = path.starts_with("instances.json:compact_part_group_memberships");
        let alternate = if compact { "instances.json:part_group_memberships[]" } else { "instances.json:compact_part_group_memberships" };
        if (compact || *path == "instances.json:part_group_memberships[]") && seen.forms.contains_key(alternate) {
            continue;
        }
        problems.push(format!("fixture saves no {path} record"));
    }
    for kind in Kind::ALL {
        if let Address::Records(paths) = kind.address() {
            for path in paths.iter().filter(|path| !declared.contains_key(*path)) {
                problems.push(format!("{kind:?} names undeclared record {path}"));
            }
        }
    }
    let found = gaps(&declared);
    let expected: BTreeSet<Kind> = EXPECTED_GAPS.iter().copied().collect();
    for kind in found.difference(&expected) {
        problems.push(format!("{kind:?} has no persistent UUID and is not a listed gap"));
    }
    for kind in expected.difference(&found) {
        problems.push(format!("{kind:?} now has a persistent UUID; remove it from the gap list"));
    }
    let saved = seen.forms.iter().map(|(path, forms)| format!("  {path}: {forms:?}")).collect::<Vec<_>>().join("\n");
    (problems, saved)
}

/// Every record the fixture saves is classified, every kind has an address, and the kinds without
/// a persistent UUID are exactly the listed gaps.
#[test]
fn every_saved_object_kind_has_a_stable_identity_or_is_a_listed_gap() {
    let project = fixture().snapshot().unwrap();
    // Vary only storage preference, as reopening the compact envelope does; authored fixture
    // contents still come exclusively from the shared commands above.
    for compact in [false, true] {
        let project = Arc::new(Project { prefer_compact_part_groups: compact, ..Project::clone(&project) });
        let documents = encode_documents(project).unwrap();
        let (problems, saved) = inventory_problems(&documents);
        assert!(problems.is_empty(), "{}\nsaved records:\n{saved}", problems.join("\n"));
    }
}

/// A new kind is reported whatever shape it is saved in: a nested object without an id, a list of
/// objects, a list of plain values, an empty list, plain values under id keys, or a new document.
#[test]
fn an_unclassified_record_of_any_shape_is_reported() {
    let documents: Documents = encode_documents(fixture().snapshot().unwrap()).unwrap();
    let cases = [
        ("board.json", "text", json!({"content":"R1","at":{"x_nm":0,"y_nm":0}}), "board.json:text"),
        ("board.json", "texts", json!([{"content":"R1"}]), "board.json:texts[]"),
        ("board.json", "marks", json!(["wire-1:from"]), "board.json:marks[]"),
        ("board.json", "dimensions", json!([]), "board.json:dimensions[]"),
        ("board.json", "notes", json!({"00000000-0000-4000-8000-000000000001":"R1"}), "board.json:notes.{id}"),
    ];
    for (document, key, value, path) in cases {
        let mut changed = documents.clone();
        let name = changed.keys().find(|name| name.rsplit('/').next() == Some(document)).unwrap().clone();
        let mut root: Value = serde_json::from_slice(&changed[&name]).unwrap();
        root[key] = value;
        changed.insert(name, serde_json::to_vec(&root).unwrap());
        let (problems, _) = inventory_problems(&changed);
        assert!(problems.iter().any(|problem| problem.starts_with(&format!("unclassified record {path}:"))), "{path}: {problems:?}");
    }

    let mut changed = documents;
    changed.insert("dimensions.json".into(), br#"{"items":[]}"#.to_vec());
    let (problems, _) = inventory_problems(&changed);
    assert!(problems.iter().any(|problem| problem.starts_with("unclassified record dimensions.json::")), "{problems:?}");
}

/// Pin and pad tokens round-trip through the shared command vocabulary and name a saved owner.
#[test]
fn pin_and_pad_tokens_name_their_saved_owners() {
    let session = fixture();
    let project = session.snapshot().unwrap();
    let mut seen = Seen::default();
    for (path, bytes) in &encode_documents(project.clone()).unwrap() {
        seen.document(path, bytes);
    }
    let owner_ids = |path: &str| seen.ids.get(path).cloned().unwrap_or_default();

    let terminal = project.symbols()[0].terminals()[0];
    let token = terminal.inspect();
    assert_eq!(schematic::wiring::Terminal::parse(&token), Some(terminal));
    let symbol = token["symbol"].as_str().unwrap().strip_prefix("symbol-").unwrap();
    assert!(owner_ids("sheets/*:symbols[]").contains(symbol));

    let pad = project.pad_for_terminal(terminal).unwrap();
    let token = pad.inspect();
    let footprint = token["footprint"].as_str().unwrap();
    let parsed = board::Pad::parse(footprint, token["pad"].as_str().unwrap()).unwrap();
    assert_eq!(parsed.on_board(project.board_target().unwrap().board), pad);
    assert!(owner_ids("board.json:footprints[]").contains(footprint.strip_prefix("footprint-").unwrap()));
}

/// Saving the audited project again after reopening it gives identical documents, so every id
/// shown by the inventory survives a save and reopen unchanged.
#[test]
fn audited_identities_survive_save_and_reopen() {
    let project = fixture().snapshot().unwrap();
    for compact in [false, true] {
        let project = Arc::new(Project { prefer_compact_part_groups: compact, ..Project::clone(&project) });
        let documents = encode_documents(project).unwrap();
        assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
    }
}

/// Every schematic object and its UUID.
fn object_ids(project: &Project) -> BTreeMap<identity::Key, uuid::Uuid> {
    project.object_keys().map(|(kind, counter)| ((kind, counter), project.object_uuid(kind, counter).unwrap())).collect()
}

/// The documents an older version saves for `project`: the same formats without the optional
/// `uuid` records, so opening the file allocates each object's id.
fn legacy(project: &Arc<Project>) -> Documents {
    let mut old = Project::clone(project);
    old.object_ids = Arc::default();
    let documents = encode_documents(Arc::new(old)).unwrap();
    let entry: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
    assert!(entry["components"].as_array().into_iter().flatten().all(|part| part.get("uuid").is_none()));
    documents
}

/// Add a `uuid` from `uuid_of` (by kind and counter) to every schematic object record, as a
/// tool that assigns its own ids would save. No document changes its format.
fn with_saved_uuids(documents: &Documents, uuid_of: impl Fn(identity::Key) -> uuid::Uuid) -> Documents {
    let mut documents = documents.clone();
    for (path, bytes) in documents.iter_mut() {
        let role = document_role(path);
        let lists: &[(&str, identity::Kind)] = match role.as_str() {
            "project.json" => &[("components", identity::Kind::PartInstance)],
            "sheets/*" => &[
                ("symbols", identity::Kind::Symbol),
                ("wires", identity::Kind::Wire),
                ("junctions", identity::Kind::Junction),
                ("net_labels", identity::Kind::NetLabel),
                ("labels", identity::Kind::Port),
                ("subsheets", identity::Kind::SheetSymbol),
            ],
            _ => continue,
        };
        let mut value: Value = serde_json::from_slice(bytes).unwrap();
        for (list, kind) in lists {
            for record in value.get_mut(*list).and_then(Value::as_array_mut).into_iter().flatten() {
                let counter = record["id"].as_u64().unwrap();
                record["uuid"] = json!(uuid_of((*kind, counter)));
            }
        }
        *bytes = serde_json::to_vec_pretty(&value).unwrap();
    }
    documents
}

/// Every saved object keeps its UUID across native opens, archive conversion, display-handle
/// edits, and undo/redo; inspection reports each UUID and `resolve_object_uuid` resolves it
/// after reopen.
#[test]
fn schematic_object_ids_survive_save_reopen_and_conversion() {
    let mut session = fixture();
    let project = session.snapshot().unwrap();
    let before = object_ids(&project);
    assert!(before.len() > 10, "the fixture has objects of every schematic kind");
    for kind in identity::Kind::ALL {
        assert!(before.keys().any(|key| key.0 == kind), "the fixture has no {kind:?}");
    }
    assert_eq!(before.values().collect::<BTreeSet<_>>().len(), before.len(), "ids are unique");

    let documents = encode_documents(project.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(object_ids(&reopened), before, "save and reopen");
    assert_eq!(object_ids(&decode_documents(&documents).unwrap()), before, "a second open of the same file");
    let packed = persistence::decode_packed(&persistence::encode_packed(project.clone()).unwrap()).unwrap();
    assert_eq!(object_ids(&packed.project), before, "conversion to and from the packed archive");
    assert_eq!(object_ids(&decode_documents(&packed.documents).unwrap()), before, "conversion back to documents");
    assert!(before.values().all(|id| id.get_version_num() == 4), "objects a command created hold random ids");

    // Inspection reports each id, and each id resolves to its object after reopening.
    let inspected = session.inspect().to_string();
    for (&(kind, counter), id) in &before {
        assert!(inspected.contains(&id.to_string()), "inspection omits {}", identity::handle((kind, counter)));
        assert_eq!(reopened.resolve_object_uuid(*id), Some((kind, counter)));
    }

    // A command names a symbol by its UUID after reopening; the edit keeps every id.
    session.open_snapshot(reopened.clone());
    let root = reopened.sheets().next().unwrap().target.id();
    let symbol = reopened.symbols()[0].ordinal;
    let id = before[&(identity::Kind::Symbol, symbol)];
    apply(&mut session, MOVE_SYMBOL, json!({"sheet":root,"symbol":id.to_string(),"x_nm":2_540_000,"y_nm":2_540_000}));
    let moved = session.project().unwrap();
    let position = moved.symbols().iter().find(|placed| placed.ordinal == symbol).unwrap().position;
    assert_eq!((position.x_nm, position.y_nm), (2_540_000, 2_540_000));
    let after_move = object_ids(moved);
    assert!(after_move.contains_key(&(identity::Kind::Symbol, symbol)));
    for (key, id) in &after_move {
        // A move may split or add wires; every object that existed before keeps its id.
        match before.get(key) {
            Some(old) => assert_eq!(old, id, "move changed the id of {}", identity::handle(*key)),
            None => assert!(!before.values().any(|old| old == id)),
        }
    }
    let before = after_move;

    // Undo and redo restore the same ids; a new object gets an id no other object had.
    apply(&mut session, net_labels::ADD, json!({"sheet":root,"name":"EXTRA","style":"local","x_nm":50_800_000,"y_nm":50_800_000}));
    let added = object_ids(session.project().unwrap());
    let new: Vec<_> = added.iter().filter(|(key, _)| !before.contains_key(key)).collect();
    assert_eq!(new.len(), 1);
    assert!(!before.values().any(|id| id == new[0].1));
    assert_eq!(new[0].1.get_version_num(), 4);
    session.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(object_ids(session.project().unwrap()), before, "undo");
    assert_eq!(session.project().unwrap().resolve_object_uuid(*new[0].1), None, "an undone object no longer resolves");
    session.execute("edit.redo", &Value::Null).unwrap();
    assert_eq!(object_ids(session.project().unwrap()), added, "redo");
}

/// Saved schematic UUIDs coexist with optional profiles and both membership encodings, in
/// either instance home, without changing the project or instance format.
#[test]
fn schematic_uuids_preserve_profiles_and_membership_encodings() {
    for board in [false, true] {
        for groups in [None, Some(false), Some(true)] {
            for profile in [false, true] {
                if profile && !board {
                    continue;
                }
                let mut session = Session::default();
                apply(&mut session, "project.new", json!({"create_board":board}));
                apply(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
                if groups.is_some() {
                    apply(&mut session, part_groups::CREATE, json!({"name":"Combined"}));
                    let project = session.project().unwrap();
                    let group = project.part_groups().groups[0].id;
                    let member = project.part_instance_addresses().next().unwrap();
                    apply(&mut session, part_groups::SET_GROUPS, json!({"part_instance":member,"groups":[group]}));
                }
                if profile {
                    apply(
                        &mut session,
                        board::assembly_profile::SET_ASSEMBLY_PROFILE,
                        json!({"content":{"revision":1,"name":"Combined","provenance":{"kind":"authored"}}}),
                    );
                }
                let project =
                    Arc::new(Project { prefer_compact_part_groups: groups.unwrap_or(false), ..Project::clone(&session.snapshot().unwrap()) });
                let before = object_ids(&project);
                let documents = encode_documents(project.clone()).unwrap();
                let entry: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
                assert_eq!(entry["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
                let old = legacy(&project);
                if let Some(path) = project.instances_document_path() {
                    assert_eq!(documents[&path], old[&path], "instance documents carry no UUIDs");
                }
                let reopened = decode_documents(&documents).unwrap();
                assert_eq!(object_ids(&reopened), before);
                assert_eq!(reopened.part_groups, project.part_groups);
                assert_eq!(reopened.part_group_memberships, project.part_group_memberships);
                assert_eq!(reopened.assembly_profiles, project.assembly_profiles);
                assert_eq!(encode_documents(reopened).unwrap(), documents);
                let packed = persistence::decode_packed(&persistence::encode_packed(project.clone()).unwrap()).unwrap();
                assert_eq!(packed.documents, documents);
                assert_eq!(object_ids(&packed.project), before);
                if groups == Some(true) {
                    let path = project.instances_document_path().unwrap_or_else(|| ENTRY_POINT.to_owned());
                    let mut invalid = documents.clone();
                    let mut value: Value = serde_json::from_slice(&invalid[&path]).unwrap();
                    let records = if board { &mut value } else { &mut value["schematic_instances"] };
                    records["part_group_memberships"] = serde_json::to_value(project.part_group_memberships.to_records()).unwrap();
                    invalid.insert(path, serde_json::to_vec(&value).unwrap());
                    assert_eq!(
                        decode_documents(&invalid).unwrap_err(),
                        "part_group_memberships and compact_part_group_memberships cannot both be present."
                    );
                }

                let entry: Value = serde_json::from_slice(&old[ENTRY_POINT]).unwrap();
                assert_eq!(entry["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
                let opened = persistence::adopt_object_ids(decode_documents(&old).unwrap()).unwrap();
                let allocated = object_ids(&opened);
                let upgraded = encode_documents(opened).unwrap();
                let entry: Value = serde_json::from_slice(&upgraded[ENTRY_POINT]).unwrap();
                assert_eq!(entry["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
                let upgraded = decode_documents(&upgraded).unwrap();
                assert_eq!(object_ids(&upgraded), allocated);
                assert_eq!(upgraded.part_groups, project.part_groups);
                assert_eq!(upgraded.part_group_memberships, project.part_group_memberships);
                assert_eq!(upgraded.assembly_profiles, project.assembly_profiles);
            }
        }
    }
}

/// Ids saved by a tool that assigned its own are kept, in the same project and sheet formats,
/// and survive save, reopen and conversion.
#[test]
fn saved_object_ids_round_trip_in_their_own_format() {
    let documents = legacy(&fixture().snapshot().unwrap());
    let assigned = |(kind, counter): identity::Key| uuid::Uuid::from_u64_pair(0x0190_0000_0000_7000 | kind as u64, 0x8000_0000_0000_0000 | counter);
    let saved = with_saved_uuids(&documents, assigned);
    let project = decode_documents(&saved).unwrap();
    let ids = object_ids(&project);
    assert!(ids.iter().all(|(key, id)| *id == assigned(*key)));

    let again = encode_documents(project.clone()).unwrap();
    let entry: Value = serde_json::from_slice(&again[ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
    let format = |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).unwrap()["format"].clone();
    for (path, bytes) in again.iter().filter(|(path, _)| path.starts_with("sheets/")) {
        assert_eq!(format(bytes), format(&documents[path]), "{path}: a uuid never changes the sheet format");
    }
    assert_eq!(object_ids(&decode_documents(&again).unwrap()), ids);
    assert_eq!(encode_documents(decode_documents(&again).unwrap()).unwrap(), again, "saving is stable");
    let packed = persistence::encode_packed(project).unwrap();
    assert_eq!(object_ids(&persistence::decode_packed(&packed).unwrap().project), ids);
}

/// Separate opens of a raw no-ID project draw independently; the first save makes IDs permanent.
#[test]
fn a_project_without_saved_ids_gets_fresh_ids_on_each_open() {
    let source = legacy(&fixture().snapshot().unwrap());
    let open = || persistence::prepare_opened(decode_documents(&source).unwrap()).unwrap();
    let first = open();
    let first_ids = object_ids(&first);
    let second_ids = object_ids(&open());
    assert!(!first_ids.is_empty());
    assert_eq!(first_ids.keys().collect::<Vec<_>>(), second_ids.keys().collect::<Vec<_>>());
    assert!(first_ids.values().all(|id| id.get_version_num() == 4 && !second_ids.values().any(|other| other == id)));
    let saved = encode_documents(first).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&saved[ENTRY_POINT]).unwrap()["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
    assert_eq!(object_ids(&decode_documents(&saved).unwrap()), first_ids);
}

/// Independently sampled additions differ from each other and from existing IDs.
#[test]
fn copies_of_a_project_give_new_objects_different_ids() {
    let project = fixture().snapshot().unwrap();
    for documents in [encode_documents(project.clone()).unwrap(), legacy(&project)] {
        let add = || {
            let mut session = Session::default();
            session.open_snapshot(persistence::adopt_object_ids(decode_documents(&documents).unwrap()).unwrap());
            let before = object_ids(session.project().unwrap());
            let root = session.project().unwrap().sheets().next().unwrap().target.id();
            apply(&mut session, net_labels::ADD, json!({"sheet":root,"name":"NEXT","style":"local","x_nm":50_800_000,"y_nm":50_800_000}));
            let after = object_ids(session.project().unwrap());
            let new: Vec<_> = after.iter().filter(|(key, _)| !before.contains_key(key)).map(|(key, id)| (*key, *id)).collect();
            assert_eq!(new.len(), 1);
            assert!(before.iter().all(|(key, id)| after[key] == *id));
            (before, new[0])
        };
        let (before, (first_key, first)) = add();
        let (_, (second_key, second)) = add();
        assert_eq!(first_key, second_key, "both copies take the same counter");
        assert_ne!(first, second);
        assert!(!before.values().any(|id| *id == first || *id == second));
    }
}

/// A redone add brings back the id the add gave, and so does reopening the project it saved.
#[test]
fn a_redone_add_keeps_its_id() {
    let mut session = fixture();
    let root = session.project().unwrap().sheets().next().unwrap().target.id();
    let before = object_ids(session.project().unwrap());
    apply(&mut session, net_labels::ADD, json!({"sheet":root,"name":"AGAIN","style":"local","x_nm":50_800_000,"y_nm":50_800_000}));
    let added = object_ids(session.project().unwrap());
    let (key, id) = added.iter().find(|(key, _)| !before.contains_key(key)).map(|(key, id)| (*key, *id)).unwrap();
    for _ in 0..2 {
        session.execute("edit.undo", &Value::Null).unwrap();
        assert_eq!(session.project().unwrap().resolve_object_uuid(id), None);
        session.execute("edit.redo", &Value::Null).unwrap();
        assert_eq!(object_ids(session.project().unwrap()), added, "redo");
    }
    let reopened = decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(reopened.resolve_object_uuid(id), Some(key));
    assert_eq!(object_ids(&reopened), added);
}

/// A held id with hex letters in it, so its case matters.
const LETTERED: uuid::Uuid = uuid::Uuid::from_u128(0x0190_0000_0000_7abc_8def_0000_0000_00ff);

/// Saved ids are all or nothing across the project, unique, non-nil and only in the current
/// project format.
#[test]
fn malformed_saved_object_ids_are_refused() {
    let documents = legacy(&fixture().snapshot().unwrap());
    let project = decode_documents(&documents).unwrap();
    let valid = with_saved_uuids(&documents, |(kind, counter)| {
        uuid::Uuid::from_u64_pair(0x0190_0000_0000_7000 | kind as u64, 0x8000_0000_0000_0000 | counter)
    });
    decode_documents(&valid).unwrap();
    let sheet = valid
        .iter()
        .find(|(path, bytes)| {
            let value: Value = serde_json::from_slice(bytes).unwrap();
            path.starts_with("sheets/")
                && value["symbols"].as_array().is_some_and(|items| !items.is_empty())
                && value["wires"].as_array().is_some_and(|items| !items.is_empty())
        })
        .unwrap()
        .0
        .clone();
    let edit = |path: &str, change: &dyn Fn(&mut Value)| {
        let mut documents = valid.clone();
        let mut value: Value = serde_json::from_slice(&documents[path]).unwrap();
        change(&mut value);
        documents.insert(path.to_owned(), serde_json::to_vec(&value).unwrap());
        match decode_documents(&documents) {
            Ok(_) => panic!("accepted: {}", serde_json::to_string(&value).unwrap().chars().take(400).collect::<String>()),
            Err(error) => error,
        }
    };
    const FORM: &str = "uuid must be a lower-case hyphenated UUID";
    const ALL_OR_NONE: &str = "every record needs a uuid, or none may have one";
    type Change = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, &str, Change)> = vec![
        ("missing", ALL_OR_NONE, Box::new(|value| _ = value["symbols"][0].as_object_mut().unwrap().remove("uuid"))),
        ("null", FORM, Box::new(|value| value["symbols"][0]["uuid"] = Value::Null)),
        ("nil", "has a nil uuid", Box::new(|value| value["symbols"][0]["uuid"] = json!(uuid::Uuid::nil()))),
        ("braced", FORM, Box::new(|value| value["symbols"][0]["uuid"] = json!(format!("{{{}}}", uuid::Uuid::from_u128(7))))),
        ("duplicate", "is not unique", Box::new(|value| value["wires"][0]["uuid"] = value["symbols"][0]["uuid"].clone())),
        ("sheet id", "an object uuid repeats a project or sheet id", Box::new(|value| value["symbols"][0]["uuid"] = value["id"].clone())),
        ("upper case", FORM, Box::new(|value| value["symbols"][0]["uuid"] = json!(LETTERED.to_string().to_uppercase()))),
        ("number", FORM, Box::new(|value| value["symbols"][0]["uuid"] = json!(7))),
        ("empty", FORM, Box::new(|value| value["symbols"][0]["uuid"] = json!(""))),
        ("simple form", FORM, Box::new(|value| value["symbols"][0]["uuid"] = json!(uuid::Uuid::from_u128(7).simple().to_string()))),
        ("urn form", FORM, Box::new(|value| value["symbols"][0]["uuid"] = json!(uuid::Uuid::from_u128(7).urn().to_string()))),
        ("unknown field", "unknown field `colour`", Box::new(|value| value["symbols"][0]["colour"] = json!(1))),
    ];
    for (name, reason, change) in &cases {
        let error = edit(&sheet, change.as_ref());
        assert!(error.contains(reason), "{name}: {error}");
    }
    // The same id in lower case is the last good form.
    let mut lower = valid.clone();
    let mut value: Value = serde_json::from_slice(&lower[&sheet]).unwrap();
    value["symbols"][0]["uuid"] = json!(LETTERED.to_string());
    lower.insert(sheet.clone(), serde_json::to_vec(&value).unwrap());
    decode_documents(&lower).unwrap();
    // A record may name its id once.
    let text = serde_json::to_string(&serde_json::from_slice::<Value>(&valid[&sheet]).unwrap()).unwrap();
    let at = text.find("\"uuid\":\"").unwrap();
    let field = &text[at..at + 45];
    let mut repeated = valid.clone();
    repeated.insert(sheet.clone(), text.replacen(field, &format!("{field},{field}"), 1).into_bytes());
    assert!(decode_documents(&repeated).unwrap_err().contains("duplicate field `uuid`"));
    // Component UUIDs require the current project format.
    let error = edit(ENTRY_POINT, &|value| value["format"] = json!("pcbcraft-project/25"));
    let component_requirement = format!("component uuids require {}", persistence::CURRENT_PROJECT_FORMAT);
    assert!(error.contains(&component_requirement), "{error}");
    let project_id = project.id.to_string();
    assert!(edit(&sheet, &|value| value["symbols"][0]["uuid"] = json!(project_id)).contains("an object uuid repeats a project or sheet id"));
    let component = serde_json::from_slice::<Value>(&valid[ENTRY_POINT]).unwrap()["components"][0]["uuid"].clone();
    assert!(edit(&sheet, &|value| value["symbols"][0]["uuid"] = component.clone()).contains("not unique"), "ids are unique across documents");
    assert!(edit(ENTRY_POINT, &|value| value["format"] = json!("pcbcraft-project/23")).contains(&component_requirement));
    assert!(edit(ENTRY_POINT, &|value| _ = value["components"][0].as_object_mut().unwrap().remove("uuid")).contains(ALL_OR_NONE));

    // Removing every component uuid leaves sheets that have them: all or none across the project.
    let error = edit(ENTRY_POINT, &|value| {
        for part in value["components"].as_array_mut().unwrap() {
            part.as_object_mut().unwrap().remove("uuid");
        }
    });
    assert!(error.contains("every schematic object record needs a uuid, or none may have one"), "{error}");

    // An older project header refuses sheet uuids. Every record of the sheet carries one, so
    // the all-or-none rule cannot be what refuses it; the project format is.
    let mut session = Session::default();
    apply(&mut session, "project.new", json!({}));
    apply(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let mut old = persistence::historical_documents(session.snapshot().unwrap(), "pcbcraft-project/16");
    assert!(!decode_documents(&old).unwrap().saves_object_ids());
    let sheet = old.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();
    let mut value: Value = serde_json::from_slice(&old[&sheet]).unwrap();
    for record in ["symbols", "wires", "junctions", "net_labels", "labels", "subsheets"] {
        for item in value.get_mut(record).and_then(Value::as_array_mut).into_iter().flatten() {
            item["uuid"] = json!(uuid::Uuid::from_u64_pair(0x0190_0000_0000_7abc, 0x8000_0000_0000_0000 | item["id"].as_u64().unwrap() << 3));
        }
    }
    old.insert(sheet.clone(), serde_json::to_vec(&value).unwrap());
    let error = decode_documents(&old).unwrap_err();
    assert!(
        error.contains(&format!("object uuids require {}", persistence::CURRENT_PROJECT_FORMAT)) && !error.contains("or none may have one"),
        "{error}"
    );
}

/// The current sheet format carries permanent UUIDs with or without paper, and both forms
/// round-trip byte for byte through folders and the packed archive.
#[test]
fn object_uuids_round_trip_with_or_without_paper() {
    let mut session = Session::default();
    apply(&mut session, "project.new", json!({}));
    apply(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut session, DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":12_700_000},"to":{"x_nm":25_400_000,"y_nm":12_700_000},"bends":[]}));
    let paper = session.snapshot().unwrap();
    let mut flat = Project::clone(&paper);
    for sheet in Arc::make_mut(&mut flat.sheets) {
        sheet.page = None;
        sheet.parameters = Arc::default();
    }
    for (project, has_paper) in [(Arc::new(flat), false), (paper, true)] {
        let expected = persistence::CURRENT_SHEET_FORMAT;
        assert!(project.saves_object_ids());
        let ids = object_ids(&project);
        assert!(ids.keys().any(|key| key.0 == identity::Kind::Symbol) && ids.keys().any(|key| key.0 == identity::Kind::Wire));
        let documents = encode_documents(project.clone()).unwrap();
        let without = encode_documents(project.without_held_ids()).unwrap();
        let entry: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
        let sheets: Vec<_> = documents.keys().filter(|path| path.starts_with("sheets/")).cloned().collect();
        assert!(!sheets.is_empty());
        for path in &sheets {
            let sheet: Value = serde_json::from_slice(&documents[path]).unwrap();
            let plain: Value = serde_json::from_slice(&without[path]).unwrap();
            assert_eq!(sheet["format"], expected, "{path}");
            assert_eq!(plain["format"], expected, "{path}: the same content without uuids");
            assert_eq!(sheet.get("page").is_some(), has_paper, "{path}");
            for list in ["symbols", "wires"] {
                assert!(sheet[list].as_array().is_some_and(|records| records.iter().all(|record| record["uuid"].is_string())), "{path}: {list}");
            }
        }
        let reopened = decode_documents(&documents).unwrap();
        assert_eq!(object_ids(&reopened), ids);
        assert_eq!(encode_documents(reopened).unwrap(), documents, "folder round trip");
        let packed = persistence::decode_packed(&persistence::encode_packed(project).unwrap()).unwrap();
        assert_eq!(packed.documents, documents, "archive round trip");
        assert_eq!(object_ids(&packed.project), ids);
    }
}

/// Removing the last object leaves an empty table, not an older save format.
#[test]
fn deleting_the_last_object_keeps_the_current_format() {
    let mut session = Session::default();
    apply(&mut session, "project.new", json!({}));
    let root = session.project().unwrap().sheet_target().id();
    apply(&mut session, net_labels::ADD, json!({"sheet":root,"name":"LAST","style":"local","x_nm":0,"y_nm":0}));
    let project = session.project().unwrap();
    let label = project.sheets[0].net_labels[0].id;
    let held = project.object_uuid(identity::Kind::NetLabel, label).unwrap();
    apply(&mut session, net_labels::DELETE, json!({"sheet":root,"id":held.to_string()}));
    let after = session.project().unwrap();
    assert!(after.saves_object_ids());
    assert!(!after.object_ids().stored(), "the current snapshot retains no deleted ids");
    assert_eq!(after.resolve_object_uuid(held), None);
    let entry: Value = serde_json::from_slice(&encode_documents(session.snapshot().unwrap()).unwrap()[ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
    assert!(decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap().saves_object_ids());
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(session.project().unwrap().object_ids().holds(held));
    assert_eq!(session.project().unwrap().resolve_object_uuid(held), Some((identity::Kind::NetLabel, label)));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert!(!session.project().unwrap().object_ids().stored());
}

/// Repeated label creation and deletion keeps only live ids in the current table after Undo
/// reaches its limit; the retained history still restores the most recently deleted id.
#[test]
fn label_churn_does_not_retain_deleted_ids_in_the_current_snapshot() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let root = session.project().unwrap().sheet_target().id();
    let mut last = uuid::Uuid::nil();
    for _ in 0..crate::MAX_HISTORY + 1 {
        apply(&mut session, net_labels::ADD, json!({"sheet":root,"name":"Signal","style":"local","x_nm":0,"y_nm":0}));
        let project = session.project().unwrap();
        let label = project.sheets[0].net_labels[0].id;
        last = project.object_uuid(identity::Kind::NetLabel, label).unwrap();
        assert_ne!(last, uuid::Uuid::nil());
        apply(&mut session, net_labels::DELETE, json!({"sheet":root,"id":last.to_string()}));
        assert!(!session.project().unwrap().object_ids().stored());
        assert_eq!(session.project().unwrap().resolve_object_uuid(last), None);
    }
    assert_eq!(session.undo.len(), crate::MAX_HISTORY);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(session.project().unwrap().object_ids().holds(last));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert!(!session.project().unwrap().object_ids().stored());
}

/// Moving an isolated symbol changes its geometry without allocating another identity table.
#[test]
fn a_geometry_only_edit_shares_the_identity_table() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let root = session.project().unwrap().sheet_target().id();
    apply(&mut session, PLACE_RESISTOR, json!({"sheet":root,"x_nm":0,"y_nm":0}));
    let before = session.snapshot().unwrap();
    let symbol = format!("symbol-{}", before.symbols()[0].ordinal);
    apply(&mut session, MOVE_SYMBOL, json!({"sheet":root,"symbol":symbol,"x_nm":2_540_000,"y_nm":0}));
    assert!(Arc::ptr_eq(&before.object_ids, &session.project().unwrap().object_ids));
    assert_eq!(session.project().unwrap().symbols()[0].position.x_nm, 2_540_000);
}

/// Address parameters require a live UUID of the expected kind. Free text is not resolved.
#[test]
fn schematic_commands_require_permanent_uuids() {
    let mut session = fixture();
    let project = session.project().unwrap().clone();
    let root = project.sheets().next().unwrap().target.id();
    let symbol = project.symbols()[0].ordinal;
    let id = project.object_uuid(identity::Kind::Symbol, symbol).unwrap();
    let wire = project.object_uuid(identity::Kind::Wire, project.sheets[0].wires[0].ordinal).unwrap();
    // Each refusal carries the current revision, so a stale revision cannot be what refuses it.
    let refused = |session: &mut Session, text: String| {
        let params = json!({"sheet":root,"symbol":text,"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
        session.apply(MOVE_SYMBOL, &params).unwrap_err()
    };
    // Command API version 2 addressing: a display handle is refused like any other non-UUID.
    session.set_address_mode(crate::identity::AddressMode::UuidOnly);
    for text in [format!("symbol-{symbol}"), id.to_string().to_uppercase(), id.braced().to_string(), wire.to_string()] {
        assert!(matches!(refused(&mut session, text.clone()), CommandError::InvalidParams(_)), "{text}");
    }
    assert!(matches!(refused(&mut session, uuid::Uuid::from_u128(7).to_string()), CommandError::NotFound(_)));
    session.set_address_mode(crate::identity::AddressMode::HandleOrUuid);
    session.apply(MOVE_SYMBOL, &json!({"sheet":root,"symbol":id,"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();

    // Free text keeps an object's UUID as it is.
    apply(&mut session, parameters::SET, json!({"scope":"project","name":"Ref","value":id.to_string()}));
    assert!(format!("{:?}", session.project().unwrap().parameters()).contains(&id.to_string()));
    session.execute("project.rename", &json!({"name":wire.to_string()})).unwrap();
    assert_eq!(session.project().unwrap().name, wire.to_string());

    // The id of a deleted object names nothing.
    // The second delete carries the current revision; the same parameters with a live label's id
    // are accepted, so only the deleted id is what refuses it.
    let label = session.project().unwrap().sheets[0].net_labels[0].id;
    let label_id = session.project().unwrap().object_uuid(identity::Kind::NetLabel, label).unwrap();
    apply(&mut session, net_labels::DELETE, json!({"sheet":root,"id":label_id.to_string()}));
    let params = json!({"sheet":root,"id":label_id.to_string(),"expected_revision":session.revision()});
    assert!(matches!(
        session.apply(net_labels::DELETE, &params),
        Err(CommandError::NotFound(message)) if message.contains("no schematic object")
    ));
    let live = session.project().unwrap().sheets[0].net_labels[0].id;
    let live_id = session.project().unwrap().object_uuid(identity::Kind::NetLabel, live).unwrap();
    session.apply(net_labels::DELETE, &json!({"sheet":root,"id":live_id.to_string(),"expected_revision":session.revision()})).unwrap();
}

/// Rejection of nested display names is atomic, and stale revision wins over address validation.
#[test]
fn wire_and_selection_addresses_are_uuid_only() {
    let mut session = Session::default();
    apply(&mut session, "project.new", json!({}));
    for x in [0, 25_400_000] {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    let before = session.inspect();
    let symbols = &before["project"]["schematic"]["symbols"];
    let mut connect = json!({"from":{"symbol":symbols[0]["uuid"],"terminal":"2"},
        "to":{"symbol":symbols[1]["id"],"terminal":"1"},"expected_revision":session.revision()});
    // Command API version 2 addressing refuses the display handle; accepted calls use the default.
    session.set_address_mode(crate::identity::AddressMode::UuidOnly);
    assert!(matches!(session.execute(CONNECT_PINS, &connect), Err(CommandError::InvalidParams(_))));
    session.set_address_mode(crate::identity::AddressMode::HandleOrUuid);
    assert_eq!(session.inspect(), before);
    connect["to"]["symbol"] = symbols[1]["uuid"].clone();
    let wired = session.execute(CONNECT_PINS, &connect).unwrap();
    let wire = &wired["project"]["schematic"]["wires"][0];
    let mut delete = json!({"items":{"symbols":[],"wires":[wire["id"]]},"expected_revision":session.revision() - 1});
    assert!(matches!(session.apply(DELETE_ITEMS, &delete), Err(CommandError::StaleRevision { .. })));
    delete["expected_revision"] = json!(session.revision());
    session.set_address_mode(crate::identity::AddressMode::UuidOnly);
    assert!(matches!(session.apply(DELETE_ITEMS, &delete), Err(CommandError::InvalidParams(_))));
    session.set_address_mode(crate::identity::AddressMode::HandleOrUuid);
    assert_eq!(session.inspect(), wired);
    delete["items"]["wires"][0] = wire["uuid"].clone();
    session.apply(DELETE_ITEMS, &delete).unwrap();
    assert!(session.project().unwrap().wires().is_empty());
}

/// Both direct and nested address schemas require UUIDs, not handles or dual branches.
#[test]
fn published_schematic_address_schemas_require_uuids() {
    let schema = crate::command(MOVE_SYMBOL).unwrap().to_json();
    let symbol = &schema["params"]["properties"]["symbol"];
    let corpus: Value = serde_json::from_str(include_str!("identity/uuid-spellings.json")).unwrap();
    let mut without_prose = symbol.as_object().unwrap().clone();
    assert!(without_prose.remove("description").unwrap().as_str().unwrap().contains("UUID"));
    assert_eq!(Value::Object(without_prose), corpus["schema"]);
    let items = crate::command(DELETE_ITEMS).unwrap().to_json();
    assert_eq!(items["params"]["properties"]["items"]["properties"]["wires"]["items"], corpus["schema"]);
    let rename = crate::command("project.rename").unwrap().to_json();
    assert_eq!(rename["params"]["properties"]["name"], json!({"type":"string","description":"The project's name"}));
}

/// The published UUID-only schema and commands agree
/// with every row of that corpus for the same live symbol. A format validator can independently
/// check the shared JSON corpus without adding a schema dependency to the engine.
#[test]
fn published_uuid_spelling_corpus_matches_runtime() {
    let corpus: Value = serde_json::from_str(include_str!("identity/uuid-spellings.json")).unwrap();
    let schema = crate::command(MOVE_SYMBOL).unwrap().to_json();
    assert_eq!(schema["params"]["properties"]["symbol"]["pattern"], corpus["schema"]["pattern"]);
    let mut session = fixture();
    let project = session.snapshot().unwrap();
    let symbol = project.symbols()[0].ordinal;
    let id: uuid::Uuid = serde_json::from_value(corpus["cases"][0]["value"].clone()).unwrap();
    let documents =
        with_saved_uuids(
            &legacy(&project),
            |key| if key == (identity::Kind::Symbol, symbol) { id } else { project.object_uuid(key.0, key.1).unwrap() },
        );
    session.open_snapshot(decode_documents(&documents).unwrap());
    let root = session.project().unwrap().sheet_target().id();
    for case in corpus["cases"].as_array().unwrap() {
        let result =
            session.apply(MOVE_SYMBOL, &json!({"sheet":root,"symbol":case["value"],"x_nm":0,"y_nm":0,"expected_revision":session.revision()}));
        if case["accepted"] == true {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(CommandError::InvalidParams(_))), "{}", case["name"]);
        }
    }
}

/// Every JSON Schema keyword in the catalogue's parameters is one the handle walk follows or
/// one that holds no schema, so no handle can sit where the walk does not look.
#[test]
fn the_handle_walk_follows_every_schema_keyword_the_catalogue_uses() {
    const FOLLOWED: &[&str] = &["properties", "additionalProperties", "items", "anyOf", "oneOf", "allOf", "then"];
    const NO_SCHEMA: &[&str] = &[
        "type",
        "description",
        "title",
        "pattern",
        "format",
        "enum",
        "const",
        "required",
        "default",
        "examples",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
        "uniqueItems",
        "minProperties",
        "maxProperties",
    ];
    // Keywords whose contents cannot place a value: `not` only excludes values, `if` only tests
    // a condition, `propertyNames` constrains object keys and `dependentRequired` lists names.
    const NO_HANDLE: &[&str] = &["not", "if", "propertyNames", "dependentRequired"];
    /// Collect the keywords of `schema` and of every schema nested in it.
    fn keywords(schema: &Value, into: &mut BTreeSet<String>) {
        let Value::Object(object) = schema else { return };
        for (key, value) in object {
            match (key.as_str(), value) {
                ("properties", Value::Object(properties)) => properties.values().for_each(|inner| keywords(inner, into)),
                (_, Value::Array(items)) if !NO_SCHEMA.contains(&key.as_str()) => {
                    items.iter().for_each(|inner| keywords(inner, into));
                    if key == "items" {
                        into.insert("items as a list".into());
                        continue;
                    }
                }
                ("enum" | "const" | "required" | "default" | "examples", _) => {}
                (key, _) if NO_HANDLE.contains(&key) => {}
                _ => keywords(value, into),
            }
            into.insert(key.clone());
        }
    }
    let mut used = BTreeSet::new();
    for command in crate::catalog() {
        for param in command.params {
            keywords(&param.kind.schema(), &mut used);
        }
    }
    let unknown: Vec<_> = used
        .iter()
        .filter(|key| !FOLLOWED.contains(&key.as_str()) && !NO_SCHEMA.contains(&key.as_str()) && !NO_HANDLE.contains(&key.as_str()))
        .collect();
    assert!(unknown.is_empty(), "keywords the handle walk does not know: {unknown:?}");
    assert!(FOLLOWED.iter().filter(|key| used.contains(**key)).count() >= 4, "{used:?}");
}
