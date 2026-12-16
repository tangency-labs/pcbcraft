use super::*;
use crate::{nets::NetAddress, persistence::decode_packed};

const EXAMPLE: &[u8] = include_bytes!("../../../../../examples/sensor-node.pc");

/// Whether any saved document of `project` still names `id`.
fn names(project: &Arc<Project>, id: uuid::Uuid) -> bool {
    let id = id.to_string();
    encode_documents(Arc::clone(project)).unwrap().iter().any(|(path, bytes)| path.contains(&id) || String::from_utf8_lossy(bytes).contains(&id))
}

/// The copy of a routed board is a project of its own with the same content, and the template
/// stays as it was. Two copies of one template are two projects.
#[test]
fn a_copy_is_a_new_project_with_the_templates_content() {
    let template = prepare_opened(decode_packed(EXAMPLE).unwrap().project).unwrap();
    let before = encode_documents(Arc::clone(&template)).unwrap();
    let copy = start_from_template(&template, " Motor driver ", &Parameters::new()).unwrap();
    assert_eq!(copy.name, "Motor driver");
    assert_ne!(copy.id(), template.id());
    assert!(!names(&copy, template.id()));
    assert_eq!(copy.symbols(), template.symbols());
    assert_eq!(copy.board.tracks, template.board.tracks);
    assert_eq!(copy.board.setup, template.board.setup);
    assert_eq!(encode_documents(Arc::clone(&template)).unwrap(), before);
    let other = start_from_template(&template, "Motor driver", &Parameters::new()).unwrap();
    assert_ne!(other.id(), copy.id());
    let saved = encode_documents(Arc::clone(&copy)).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
}

/// Saved references that name the template's project name the copy instead, so a voltage
/// referenced to a net still finds its net.
#[test]
fn references_to_the_templates_project_follow_the_copy() {
    use crate::{net_labels, nets::AnchorKind};
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let mut addresses = Vec::new();
    for (name, x_nm) in [("SUPPLY", 0), ("RETURN", 25_400_000)] {
        session.apply(net_labels::ADD, &json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let project = session.project().unwrap();
        let label = project.net_labels().iter().find(|label| label.name == name).unwrap().id;
        let record = project.net_registry.records.iter().find(|r| r.primary.kind == AnchorKind::Label && r.primary.object == label).unwrap();
        addresses.push(NetAddress { project: project.id(), scope: project.net_scope(), net: record.id });
    }
    let voltage = |reference: NetAddress| json!({"working_voltage":{"magnitude":{"value":"3.3","unit":"V"},"basis":"dc","reference":{"kind":"net","address":reference}}});
    session
        .apply(
            crate::nets::intent::SET,
            &json!({"version":1,"expected_revision":session.revision(),"target":{"kind":"net","address":addresses[0]},"intent":voltage(addresses[1])}),
        )
        .unwrap();
    let template = session.snapshot().unwrap();
    assert!(names(&template, template.id()));
    let copy = start_from_template(&template, "Copy", &Parameters::new()).unwrap();
    assert!(!names(&copy, template.id()));
    // Without a board the scope of a net is the project itself.
    let moved = |address: NetAddress| NetAddress { project: copy.id(), scope: copy.net_scope(), ..address };
    let mut opened = Session::default();
    opened.open_snapshot(Arc::clone(&copy));
    let read = opened.execute(crate::nets::intent::INSPECT, &json!({"version":1,"target":{"kind":"net","address":moved(addresses[0])}})).unwrap();
    assert_eq!(read["intent"], voltage(moved(addresses[1])));
}

/// Parameters are set on the copy only, an empty value clears one, and a refused name or value
/// gives its message instead of a project.
#[test]
fn name_and_parameters_are_checked_and_set_on_the_copy() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for (name, value) in [("Revision", "C"), ("Company", "Example")] {
        session.apply(crate::parameters::SET, &json!({"scope":"project","name":name,"value":value,"expected_revision":session.revision()})).unwrap();
    }
    let template = session.snapshot().unwrap();
    let given = |pairs: &[(&str, &str)]| pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect::<Parameters>();
    let copy = start_from_template(&template, "Copy", &given(&[("Revision", ""), ("Date", "2026-01-31")])).unwrap();
    assert_eq!(*copy.parameters(), given(&[("Date", "2026-01-31"), ("Company", "Example")]));
    assert_eq!(*template.parameters(), given(&[("Revision", "C"), ("Company", "Example")]));
    assert!(start_from_template(&template, "  ", &Parameters::new()).is_err());
    assert!(start_from_template(&template, "Copy", &given(&[("not a name", "x")])).is_err());
}

/// Text that contains or equals the template's ID without being an identity reference is copied
/// as written, even under a parameter called `project`, while the project's own references to
/// it follow the copy.
#[test]
fn literal_text_naming_the_template_is_kept() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let id = session.project().unwrap().id();
    let literal = id.to_string();
    let prefixed = format!("source:{id}");
    for (name, value) in [("SourceID", &literal), ("Source", &prefixed), ("project", &literal)] {
        session.apply(crate::parameters::SET, &json!({"scope":"project","name":name,"value":value,"expected_revision":session.revision()})).unwrap();
    }
    let template = session.snapshot().unwrap();
    let copy = start_from_template(&template, "Copy", &Parameters::new()).unwrap();
    assert_ne!(copy.id(), id);
    assert_eq!(copy.parameters().get("SourceID"), Some(&literal));
    assert_eq!(copy.parameters().get("Source"), Some(&prefixed));
    assert_eq!(copy.parameters().get("project"), Some(&literal));
}

/// Only identity positions change: the entry point's `id` and registered board IDs, `project`
/// and `board` fields and net scope IDs. Other fields, object keys, longer text and user maps
/// keep the old ID, and another document's own `id` is not the project's.
#[test]
fn only_identity_positions_are_replaced() {
    let swaps: Swaps = [("P".to_owned(), "Q".to_owned()), ("B".to_owned(), "C".to_owned())];
    let mut entry = json!({
        "id": "P", "name": "P", "boards": [{"id": "B", "name": "B", "folder": "B"}], "layout_root": "P",
        "parameters": {"project": "P", "SourceID": "P", "Note": "source:P"},
        "P": {"project": "P", "board": "B", "net": "P", "scope": {"kind": "board", "id": "B"}},
        "records": [{"primary": {"project": "P", "scope": {"kind": "schematic", "id": "P"}, "occurrence": "P"}}]
    });
    assert!(remap_identities(&mut entry, true, &swaps));
    let expected = json!({
        "id": "Q", "name": "P", "boards": [{"id": "C", "name": "B", "folder": "B"}], "layout_root": "P",
        "parameters": {"project": "P", "SourceID": "P", "Note": "source:P"},
        "P": {"project": "Q", "board": "C", "net": "P", "scope": {"kind": "board", "id": "C"}},
        "records": [{"primary": {"project": "Q", "scope": {"kind": "schematic", "id": "Q"}, "occurrence": "P"}}]
    });
    assert_eq!(entry, expected);
    let mut sheet = json!({"id": "P", "boards": [{"id": "B"}], "fields": {"board": "B"}});
    let before = sheet.clone();
    assert!(!remap_identities(&mut sheet, false, &swaps));
    assert_eq!(sheet, before);
}

/// A layout root that spells the template's ID is a storage name: the copy keeps it, so the
/// registered board path still finds its documents.
#[test]
fn a_layout_root_spelling_the_templates_id_is_kept() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let project = session.snapshot().unwrap();
    let root = format!("copy-{}", project.id());
    let template = Arc::new(project.with_board_folders(&root).unwrap());
    let copy = start_from_template(&template, "Copy", &Parameters::new()).unwrap();
    assert_ne!(copy.id(), template.id());
    assert_eq!(copy.layout_root(), Some(root.as_str()));
    assert_eq!(copy.board_document_path(), template.board_document_path());
}
