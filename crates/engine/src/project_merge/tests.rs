use super::{identity::Renumber, *};
use crate::{
    CONNECT_PINS, DELETE_SYMBOL, PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session,
    board::assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
};

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

/// Place a resistor symbol with a chosen footprint in column `column` and return its symbol ID.
fn symbol(session: &mut Session, column: i64) -> String {
    apply(session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":column * 12_700_000,"y_nm":0}));
    let project = session.project().unwrap();
    let (symbol, component) = (project.symbols().last().unwrap().id(), project.symbols.last().unwrap().component);
    apply(
        session,
        ASSIGN_FOOTPRINT,
        json!({"component":format!("component-{component}"),"library":"basic-components","definition":"resistor-0402",
            "definition_revision":4,"mapping":{"1":"1","2":"2"}}),
    );
    symbol
}

/// Add a resistor to the schematic and the board, accepting it first when the board has a
/// baseline, and return its symbol ID.
fn resistor(session: &mut Session, column: i64) -> String {
    let symbol = symbol(session, column);
    if session.project().unwrap().board.baseline.is_some() {
        update_board(session);
    }
    let component = session.project().unwrap().symbols.last().unwrap().component;
    apply(session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{component}"),"x_nm":column * 5_000_000,"y_nm":0}));
    symbol
}

fn connect(session: &mut Session, from: &str, pin: &str, to: &str, other: &str) {
    apply(session, CONNECT_PINS, json!({"from":{"symbol":from,"terminal":pin},"to":{"symbol":to,"terminal":other}}));
}

/// Accept the schematic on the board.
fn update_board(session: &mut Session) {
    let board = session.project().unwrap().board_target().unwrap().board;
    apply(session, crate::PREVIEW_UPDATE, json!({"board":board}));
    let token = session.cached_board_update().unwrap().plan_token;
    apply(session, crate::APPLY_UPDATE, json!({"board":board,"plan_token":token}));
}

fn save(session: &Session) -> Documents {
    encode_documents(session.snapshot().unwrap()).unwrap()
}

fn open(documents: &Documents) -> Session {
    let mut session = Session::default();
    session.open_snapshot(decode_documents(documents).unwrap());
    session
}

/// Two connected resistors that the board has accepted.
fn base() -> Documents {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let (first, second) = (resistor(&mut session, 0), resistor(&mut session, 1));
    connect(&mut session, &first, "2", &second, "1");
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
    save(&session)
}

/// The base with one edit.
fn edited(base: &Documents, edit: impl FnOnce(&mut Session)) -> Documents {
    let mut session = open(base);
    edit(&mut session);
    save(&session)
}

fn rename(session: &mut Session, symbol: &str, reference: &str) {
    apply(session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":"10k"}));
}

fn references(project: &Project) -> Vec<String> {
    let mut all: Vec<_> = project.components().map(|part| part.reference().to_owned()).collect();
    all.sort();
    all
}

fn conflicts(result: Result<Merged, Refusal>) -> Vec<String> {
    match result {
        Err(Refusal::Conflicts(conflicts)) => conflicts.iter().map(ToString::to_string).collect(),
        other => panic!("expected conflicts: {other:?}"),
    }
}

fn add_track(session: &mut Session, y_nm: i64) {
    let layer = session.project().unwrap().boards().next().unwrap().setup().unwrap().copper_stack().next().unwrap().layer;
    apply(session, crate::ADD_TRACKS, json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":y_nm},{"x_nm":3_000_000,"y_nm":y_nm}]}));
}

/// Each copy adds a part, its footprint, a wire to the shared net and a track, and accepts them on
/// the board. All new numbers collide. The merge keeps both, wired to the right parts, and the
/// board has accepted exactly the merged schematic.
#[test]
fn both_copies_add_a_connected_part_and_a_track() {
    let base = base();
    let first = open(&base).project().unwrap().symbols()[0].id();
    let add = |name: &'static str, column: i64, extra: i64| {
        let first = first.clone();
        edited(&base, move |session| {
            for index in 0..extra {
                resistor(session, 10 + index);
            }
            let part = resistor(session, column);
            rename(session, &part, name);
            connect(session, &first, "2", &part, "1");
            update_board(session);
            add_track(session, column * 4_000_000);
        })
    };
    // Equal and different counters.
    for extra in [0, 2] {
        let (ours, theirs) = (add("R50", 3, 0), add("R60", 4, extra));
        // Only the designators of the extra parts are free to clash, and they do not.
        let merged = merge(&base, &ours, &theirs, None).unwrap();
        assert!(merged.renumbered > 0 && merged.settled.is_empty());
        let project = decode_documents(&merged.documents).unwrap();
        assert_eq!(project.components().count(), 4 + extra as usize);
        assert!(references(&project).iter().any(|name| name == "R50") && references(&project).iter().any(|name| name == "R60"));
        let view = project.boards().next().unwrap();
        assert_eq!((view.footprints().count(), view.tracks().len()), (4 + extra as usize, 2));
        // Each new footprint belongs to the part with its reference.
        for footprint in view.footprints() {
            let component: u64 = footprint.component.strip_prefix("component-").and_then(|id| id.parse().ok()).unwrap();
            assert_eq!(project.components[&component].reference(), footprint.reference, "{}", footprint.id);
        }
        // The shared net holds exactly R1 pin 2 and pin 1 of R2, R50 and R60.
        let terminal = |reference: &str, terminal: &str| {
            let component = project.components.iter().find(|(_, part)| part.reference() == reference).map(|(id, _)| *id).unwrap();
            update::TerminalKey { component, terminal: terminal.into() }
        };
        let mut expected = vec![terminal("R1", "2"), terminal("R2", "1"), terminal("R50", "1"), terminal("R60", "1")];
        expected.sort();
        let baseline = project.board.baseline.as_ref().unwrap();
        let shared = baseline.nets.iter().find(|net| net.terminals.contains(&expected[0])).unwrap();
        let mut terminals = shared.terminals.clone();
        terminals.sort();
        assert_eq!(terminals, expected, "{:?}", baseline.nets);
        let proposed = Baseline::proposed(&project, &Baseline::current_choices(&project), baseline.source.clone()).unwrap();
        assert!(update::preview(baseline, &proposed).unwrap().is_noop());
        // The next object gets a number neither copy used.
        let mut session = open(&merged.documents);
        resistor(&mut session, 8);
        assert_eq!(encode_documents(decode_documents(&save(&session)).unwrap()).unwrap(), save(&session));
    }
}

/// Merging takes over nothing when a side has no edits of its own, and writes the same bytes.
#[test]
fn a_side_without_edits_gives_the_other_side_unchanged() {
    let base = base();
    let ours = edited(&base, |session| add_track(session, 4_000_000));
    for (theirs, expected) in [(&ours, &ours), (&base, &ours)] {
        assert_eq!(&merge(&base, &ours, theirs, None).unwrap().documents, expected);
        assert_eq!(&merge(&base, theirs, &ours, None).unwrap().documents, expected);
    }
    assert_eq!(merge(&base, &base, &base, None).unwrap().documents, base);
}

fn move_footprint(documents: &Documents, x_nm: i64) -> Documents {
    edited(documents, |session| {
        let footprint = session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id;
        apply(session, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":x_nm,"y_nm":9_000_000,"rotation":0,"side":"front"}));
    })
}

/// A footprint moved to two places is one conflict, and a chosen side settles it.
#[test]
fn two_places_for_one_footprint_are_one_conflict() {
    let base = base();
    let (ours, theirs) = (move_footprint(&base, -20_000_000), move_footprint(&base, -30_000_000));
    let found = conflicts(merge(&base, &ours, &theirs, None));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("of R1 changed on both sides: position"), "{found:?}");
    for (side, x_nm) in [(Side::Ours, -20_000_000), (Side::Theirs, -30_000_000)] {
        let merged = merge(&base, &ours, &theirs, Some(side)).unwrap();
        assert_eq!(merged.settled.len(), 1);
        let project = decode_documents(&merged.documents).unwrap();
        assert_eq!(project.boards().next().unwrap().footprints().next().unwrap().position.x_nm, x_nm);
    }
}

/// Different fields of one part merge, and the same field is a conflict that names it.
#[test]
fn part_fields_merge_one_by_one() {
    let base = base();
    let symbols: Vec<String> = open(&base).project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let set = |symbol: &str, reference: &str, value: &str| {
        edited(&base, |session| apply(session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":value})))
    };
    let value = open(&base).project().unwrap().components().next().unwrap().value().to_owned();
    let merged = merge(&base, &set(&symbols[0], "R7", &value), &set(&symbols[0], "R1", "4k7"), None).unwrap();
    let project = decode_documents(&merged.documents).unwrap();
    let part = project.components().next().unwrap();
    assert_eq!((part.reference(), part.value()), ("R7", "4k7"));
    let found = conflicts(merge(&base, &set(&symbols[0], "R1", "1k"), &set(&symbols[0], "R1", "2k"), None));
    assert_eq!(found, ["R1 (component-2) changed on both sides: value"]);
}

/// Two new parts with one designator are reported. A chosen side keeps it and the other part gets
/// the next free number.
#[test]
fn equal_designators_of_new_parts_are_reported_and_neither_part_is_lost() {
    let base = base();
    let add = |column| edited(&base, |session| drop(resistor(session, column)));
    let (ours, theirs) = (add(3), add(4));
    let found = conflicts(merge(&base, &ours, &theirs, None));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ends_with("both have the reference R3"), "{found:?}");
    for side in [Side::Ours, Side::Theirs] {
        let project = decode_documents(&merge(&base, &ours, &theirs, Some(side)).unwrap().documents).unwrap();
        assert_eq!(references(&project), ["R1", "R2", "R3", "R4"]);
        let kept = project.components().find(|part| part.reference() == "R3").unwrap().id();
        let footprint = project.boards().next().unwrap().footprints().find(|footprint| footprint.reference == "R3").unwrap();
        assert_eq!(footprint.position.x_nm, if side == Side::Ours { 15_000_000 } else { 20_000_000 }, "{kept}");
    }
}

/// A part deleted on one side and changed on the other is a conflict. Wiring a new part to a part
/// that the other side deleted cannot be opened, and nothing is merged.
#[test]
fn deletions_do_not_leave_broken_references() {
    let base = base();
    let session = open(&base);
    let symbol = session.project().unwrap().symbols()[1].id();
    let component = session.project().unwrap().symbols[1].component;
    let deleted = edited(&base, |session| apply(session, DELETE_SYMBOL, json!({"symbol":symbol})));
    let changed = edited(&base, |session| rename(session, &symbol, "R2"));
    let found = conflicts(merge(&base, &deleted, &changed, None));
    assert!(found.iter().any(|line| *line == format!("R2 (component-{component}) was deleted in ours and changed in theirs")), "{found:?}");
    let wired = edited(&base, |session| {
        let part = self::symbol(session, 4);
        connect(session, &symbol, "2", &part, "1");
    });
    match merge(&base, &deleted, &wired, None) {
        Err(Refusal::Invalid(message)) => assert!(message.starts_with("The merged project does not fit together"), "{message}"),
        other => panic!("{other:?}"),
    }
}

/// A value changed on both sides is listed even when one copy also has board changes waiting;
/// once a side is chosen, the waiting changes still refuse the merge.
#[test]
fn open_conflicts_are_listed_before_waiting_board_changes() {
    let base = base();
    let first = open(&base).project().unwrap().symbols()[0].id();
    let side = |value: &'static str, column: i64, wire: bool| {
        let first = first.clone();
        edited(&base, move |session| {
            apply(session, SET_SYMBOL_FIELDS, json!({"symbol":first,"reference":"R1","value":value}));
            let part = resistor(session, column);
            rename(session, &part, &format!("R{}", 50 + column));
            update_board(session);
            if wire {
                connect(session, &first, "1", &part, "2");
            }
        })
    };
    let (ours, theirs) = (side("1k", 3, false), side("2k", 4, true));
    let found = conflicts(merge(&base, &ours, &theirs, None));
    assert!(found.iter().any(|line| line.ends_with("changed on both sides: value")), "{found:?}");
    match merge(&base, &ours, &theirs, Some(Side::Ours)) {
        Err(Refusal::Invalid(message)) => assert!(message.contains("theirs has more changes waiting"), "{message}"),
        other => panic!("{other:?}"),
    }
}

/// When both copies accepted board updates and one has more waiting, the merge would accept it
/// unseen, so it is refused.
#[test]
fn an_update_that_still_waits_is_not_accepted_by_merging() {
    let base = base();
    let ours = edited(&base, |session| {
        let part = resistor(session, 3);
        rename(session, &part, "R50");
        update_board(session);
    });
    let theirs = edited(&base, |session| {
        let part = resistor(session, 4);
        rename(session, &part, "R60");
        update_board(session);
        let first = session.project().unwrap().symbols()[0].id();
        connect(session, &first, "1", &part, "2");
    });
    match merge(&base, &ours, &theirs, None) {
        Err(Refusal::Invalid(message)) => assert!(message.contains("theirs has more changes waiting"), "{message}"),
        other => panic!("{other:?}"),
    }
}

/// Other projects, copies that are older than the base, and files without the counter are refused.
#[test]
fn unrelated_inputs_are_refused() {
    let first = base();
    let ours = edited(&first, |session| add_track(session, 4_000_000));
    let other = base();
    assert!(matches!(merge(&first, &ours, &other, None), Err(Refusal::Invalid(message)) if message.contains("not the same project")));
    let later = edited(&first, |session| drop(resistor(session, 3)));
    assert!(matches!(merge(&later, &ours, &first, None), Err(Refusal::Invalid(message)) if message.contains("not edited from that base")));
}

/// Every known place of an object number moves with it. Text, lengths and net rows do not, and a
/// number that cannot be told apart is refused by its path.
#[test]
fn renumbering_moves_references_and_refuses_unknown_numbers() {
    let new = Renumber { after: 10, last: 20, shift: 5 };
    let mut document = json!({
        "symbols":[{"id":11,"component":9,"reference":"component-12","x_nm":12}],
        "wires":[{"id":12,"from":{"symbol":11,"pin":"12"},"to":{"net_label":13}}],
        "no_connect_ends":[9,14],
        "components":{"12":{"package":{"mapping":{"12":"12"}}},"3":{}},
        "population":{"15":true},
        "path":{"from":{"footprint":"footprint-16","pad":"16"}},
        "local_nets":[{"id":12,"name":"A"},{"footprint":12,"pad":"1","net":12}],
        "counter":21
    });
    new.document("sheet.json", &mut document).unwrap();
    assert_eq!(
        document,
        json!({
            "symbols":[{"id":16,"component":9,"reference":"component-12","x_nm":12}],
            "wires":[{"id":17,"from":{"symbol":16,"pin":"12"},"to":{"net_label":18}}],
            "no_connect_ends":[9,19],
            "components":{"17":{"package":{"mapping":{"12":"12"}}},"3":{}},
            "population":{"20":true},
            "path":{"from":{"footprint":"footprint-21","pad":"16"}},
            "local_nets":[{"id":12,"name":"A"},{"footprint":17,"pad":"1","net":12}],
            "counter":21
        })
    );
    for (unknown, path) in [(json!({"future":{"ordinal":12}}), "future.ordinal"), (json!({"by_part":{"12":1}}), "by_part.12")] {
        let error = new.document("board.json", &mut unknown.clone()).unwrap_err();
        assert!(error.starts_with("board.json:") && error.contains(&format!("`{path}`")), "{error}");
    }
    let mut library = json!({"objects":[{"ordinal":12}]});
    new.document("library/symbols/a/b.r1.json", &mut library).unwrap();
}

/// Part-group memberships name their part by number and move with it; positions in a compact
/// membership row's group list do not. Library names and pinned references never move, even when
/// they look like an object ID, and an object ID as text under an unknown field is refused.
#[test]
fn renumbering_moves_part_instances_and_keeps_library_names() {
    let new = Renumber { after: 10, last: 20, shift: 5 };
    let group = "7d4c0a52-1f5e-4c55-9a40-2c1f5c6f2a11";
    let part = json!({"definition":{"library":"lib","id":"symbol-13","revision":1},"manufacturer":{"library":"lib","id":"text-14","revision":1},"category":{"library":"lib","id":"component-15","revision":1}});
    let mut document = json!({
        "components":[{"id":12,"library":"lib","definition":"symbol-12","definition_revision":1,"part":part}],
        "memberships":[{"part_instance":12,"group":group}],
        "part_instances":[{"part_instance":13,"groups":[11,12]}]
    });
    new.document("project.json", &mut document).unwrap();
    assert_eq!(
        document,
        json!({
            "components":[{"id":17,"library":"lib","definition":"symbol-12","definition_revision":1,"part":part}],
            "memberships":[{"part_instance":17,"group":group}],
            "part_instances":[{"part_instance":18,"groups":[11,12]}]
        })
    );
    let error = new.document("board.json", &mut json!({"future":{"target":"footprint-12"}})).unwrap_err();
    assert!(error.starts_with("board.json:") && error.contains("`future.target`"), "{error}");
}

/// One copy deletes the only part placed from a native library part and the other places a second
/// one. The merged part keeps the whole pinned closure that it needs, not only its symbol: the
/// part, its category, footprint and manufacturer part. Nothing unused is kept.
#[test]
fn a_surviving_library_part_keeps_all_its_pinned_files() {
    let mut session = crate::part_instances::tests::fixture(false);
    let mut params = crate::part_instances::tests::placement(&session, true);
    apply(&mut session, crate::part_instances::PLACE_PART, params.clone());
    let base = save(&session);
    params["x_nm"] = json!(12_700_000);
    apply(&mut session, crate::part_instances::PLACE_PART, params);
    let theirs = save(&session);
    let symbol = open(&base).project().unwrap().symbols()[0].id();
    let ours = edited(&base, |session| apply(session, DELETE_SYMBOL, json!({"symbol":symbol})));
    assert!(!ours.keys().any(|path| path.starts_with("library/parts/")), "{:?}", ours.keys());
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    let library = |documents: &Documents| documents.keys().filter(|path| path.starts_with("library/")).cloned().collect::<Vec<_>>();
    assert_eq!(library(&merged.documents), library(&theirs));
    let project = decode_documents(&merged.documents).unwrap();
    assert_eq!(project.components().count(), 1);
    assert!(project.components().next().unwrap().part.as_ref().unwrap().manufacturer.is_some());
}

/// Add a zone on the first copper layer, or on every copper layer, of the base's net.
fn add_zone(session: &mut Session, every_layer: bool, x_nm: i64) -> uuid::Uuid {
    let (copper, anchor, before) = {
        let project = session.project().unwrap();
        let board = project.boards().next().unwrap();
        let mut copper: Vec<uuid::Uuid> =
            board.layers().iter().filter(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper).map(|layer| layer.id).collect();
        copper.sort();
        let before: BTreeSet<uuid::Uuid> = project.board.zones.iter().map(|zone| zone.id).collect();
        (copper, project.inspect_net_registry().unwrap()["nets"][0]["anchor"].clone(), before)
    };
    let points = [[0, 0], [4_000_000, 0], [4_000_000, 4_000_000], [0, 4_000_000]].map(|[x, y]| json!({"x_nm":x + x_nm,"y_nm":y}));
    let target = json!({"kind":"derived","anchor":anchor});
    // Options of its own, as a new zone without them gets a minimum width and the format for that.
    let options = json!(crate::board::zones::Options::default());
    let zone = if every_layer {
        json!({"layers":copper,"points":points,"target":target,"options":options})
    } else {
        json!({"layer":copper[0],"points":points,"target":target,"options":options})
    };
    apply(session, crate::board::zones::ADD_ZONE, zone);
    session.project().unwrap().board.zones.iter().find(|zone| !before.contains(&zone.id)).unwrap().id
}

/// One copy gives a new zone a minimum width (board format 69) and the other adds a zone on both
/// copper layers (format 70). Format 70 refuses the width and only format 75 holds both, so the
/// merge opens the result under that one and writes it there.
#[test]
fn additions_that_need_a_later_format_together_are_merged() {
    use crate::persistence::{MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT, MULTI_LAYER_ZONE_BOARD_FORMAT, ZONE_MIN_WIDTH_BOARD_FORMAT};
    let base = base();
    let ours = edited(&base, |session| {
        let id = add_zone(session, false, 0);
        let zone = session.project().unwrap().board.zones.iter().find(|zone| zone.id == id).unwrap().clone();
        let options = crate::board::zones::Options { min_width_nm: 150_000, ..zone.options.clone() };
        apply(session, crate::board::zones::SET_ZONE, json!({"zone":id,"options":options}));
    });
    let theirs = edited(&base, |session| {
        add_zone(session, true, 10_000_000);
    });
    let format = |documents: &Documents| board(&parse(documents).unwrap()).unwrap()["format"].clone();
    assert_eq!((format(&ours), format(&theirs)), (json!(ZONE_MIN_WIDTH_BOARD_FORMAT), json!(MULTI_LAYER_ZONE_BOARD_FORMAT)));
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert_eq!(format(&merged.documents), json!(MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT));
    let zones = decode_documents(&merged.documents).unwrap().board.zones.clone();
    assert_eq!(zones.len(), 2);
    assert!(zones.iter().any(|zone| zone.options.min_width_nm == 150_000) && zones.iter().any(|zone| zone.layers.len() == 2), "{zones:?}");
}

/// The format of the first sheet document.
fn sheet_format(documents: &Documents) -> Value {
    parse(documents).unwrap().into_iter().find(|(path, _)| path.starts_with("sheets/")).unwrap().1["format"].clone()
}

/// Draw a free-ended wire away from the base's parts and return its ID.
fn free_wire(session: &mut Session) -> String {
    let at = |x: i64| json!({"x_nm":x * crate::schematic::GRID_NM,"y_nm":20 * crate::schematic::GRID_NM});
    apply(session, crate::DRAW_WIRE, json!({"from":at(0),"to":at(10),"bends":[],"auto_heal":false}));
    session.project().unwrap().wires().last().unwrap().id()
}

/// Lock or unlock one wire.
fn lock_wire(session: &mut Session, wire: &str, locked: bool) {
    apply(session, crate::wire::lock::SET_WIRES_LOCKED, json!({"items":{"symbols":[],"wires":[wire]},"locked":locked}));
}

/// Place a line drawing on the active sheet and return its ID.
fn drawing(session: &mut Session) -> String {
    let sheet = session.project().unwrap().sheet_target();
    let at = |x: i64| json!({"x_nm":x * crate::schematic::GRID_NM,"y_nm":0});
    apply(session, crate::sheet_graphics::ADD, json!({"sheet":sheet.id(),"shape":{"kind":"line","points":[at(0), at(3)]}}));
    let graphics = session.project().unwrap().for_sheet(sheet).unwrap().inspect_schematic()["graphics"].clone();
    graphics.as_array().and_then(|graphics| graphics.last()).unwrap()["id"].as_str().unwrap().to_owned()
}

/// The base sheet holds a drawing and a locked wire (sheet format 20). One copy deletes the
/// drawing (format 12) and the other unlocks the wire (format 18). Neither format holds the
/// merged sheet, which has neither feature, so the merge opens it under the plain sheet format,
/// earlier than both, and keeps both edits.
#[test]
fn removals_that_need_an_earlier_format_together_are_merged() {
    let plain = edited(&base(), |session| {
        free_wire(session);
    });
    let mut wire = String::new();
    let mut graphic = String::new();
    let base = edited(&plain, |session| {
        wire = session.project().unwrap().wires().last().unwrap().id();
        lock_wire(session, &wire, true);
        graphic = drawing(session);
    });
    let ours = edited(&base, |session| {
        let sheet = session.project().unwrap().sheet_target();
        apply(session, crate::sheet_graphics::DELETE, json!({"sheet":sheet.id(),"id":graphic}));
    });
    let theirs = edited(&base, |session| lock_wire(session, &wire, false));
    assert_eq!(
        (sheet_format(&base), sheet_format(&ours), sheet_format(&theirs)),
        (json!("pcbcraft-sheet/20"), json!("pcbcraft-sheet/12"), json!("pcbcraft-sheet/18"))
    );
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert_eq!(sheet_format(&merged.documents), sheet_format(&plain));
    let project = decode_documents(&merged.documents).unwrap();
    let sheet = project.sheet_target();
    assert!(project.wires().iter().all(|wire| !wire.locked()));
    assert!(project.for_sheet(sheet).unwrap().inspect_schematic()["graphics"].as_array().is_none_or(Vec::is_empty));
}

/// The base sheet holds two drawings and each copy deletes a different one. Both copies save
/// the drawing sheet format, which the merged sheet without drawings no longer fits, so the merge
/// opens it under the plain sheet format.
#[test]
fn deleting_every_drawing_between_copies_with_one_format_is_merged() {
    let plain = base();
    let mut graphics = Vec::new();
    let base = edited(&plain, |session| graphics = vec![drawing(session), drawing(session)]);
    let delete = |graphic: &str| {
        edited(&base, |session| {
            let sheet = session.project().unwrap().sheet_target();
            apply(session, crate::sheet_graphics::DELETE, json!({"sheet":sheet.id(),"id":graphic}));
        })
    };
    let (ours, theirs) = (delete(&graphics[0]), delete(&graphics[1]));
    assert_eq!(sheet_format(&ours), sheet_format(&theirs));
    assert_ne!(sheet_format(&ours), sheet_format(&plain));
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert_eq!(sheet_format(&merged.documents), sheet_format(&plain));
    let project = decode_documents(&merged.documents).unwrap();
    assert!(project.for_sheet(project.sheet_target()).unwrap().inspect_schematic()["graphics"].as_array().is_none_or(Vec::is_empty));
}

/// Each copy edits the board and a sheet: one adds a zone minimum width and a sheet drawing
/// (board format 69, sheet format 18), the other a zone on both copper layers and a wire lock
/// (board format 70, sheet format 12). The merged records need board format 75 and sheet
/// format 20 together, and the merge finds that combination.
#[test]
fn several_documents_that_need_other_formats_are_merged() {
    use crate::persistence::{MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT, MULTI_LAYER_ZONE_BOARD_FORMAT, ZONE_MIN_WIDTH_BOARD_FORMAT};
    let base = edited(&base(), |session| {
        free_wire(session);
    });
    let ours = edited(&base, |session| {
        let id = add_zone(session, false, 0);
        let zone = session.project().unwrap().board.zones.iter().find(|zone| zone.id == id).unwrap().clone();
        let options = crate::board::zones::Options { min_width_nm: 150_000, ..zone.options.clone() };
        apply(session, crate::board::zones::SET_ZONE, json!({"zone":id,"options":options}));
        drawing(session);
    });
    let theirs = edited(&base, |session| {
        add_zone(session, true, 10_000_000);
        let wire = session.project().unwrap().wires().last().unwrap().id();
        lock_wire(session, &wire, true);
    });
    let format = |documents: &Documents| board(&parse(documents).unwrap()).unwrap()["format"].clone();
    assert_eq!(
        (format(&ours), format(&theirs), sheet_format(&ours), sheet_format(&theirs)),
        (json!(ZONE_MIN_WIDTH_BOARD_FORMAT), json!(MULTI_LAYER_ZONE_BOARD_FORMAT), json!("pcbcraft-sheet/18"), json!("pcbcraft-sheet/12"))
    );
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert_eq!(
        (format(&merged.documents), sheet_format(&merged.documents)),
        (json!(MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT), json!("pcbcraft-sheet/20"))
    );
    let project = decode_documents(&merged.documents).unwrap();
    assert_eq!(project.board.zones.len(), 2);
    assert!(project.wires().iter().any(|wire| wire.locked()));
    assert!(
        project.for_sheet(project.sheet_target()).unwrap().inspect_schematic()["graphics"].as_array().is_some_and(|graphics| graphics.len() == 1)
    );
}

/// The board has two tracks and each copy deletes a different one. The merged board has no
/// tracks and omits the list, as the writer does, instead of storing an empty one.
#[test]
fn deleting_the_last_tracks_on_both_sides_omits_the_list() {
    let base = edited(&base(), |session| {
        add_track(session, 4_000_000);
        add_track(session, 8_000_000);
    });
    let tracks: Vec<_> = open(&base).project().unwrap().boards().next().unwrap().tracks().iter().map(|track| track.id).collect();
    assert_eq!(tracks.len(), 2);
    let delete = |track: uuid::Uuid| {
        edited(&base, move |session| {
            let board = session.project().unwrap().board_target().unwrap().board;
            apply(session, crate::DELETE_TRACKS, json!({"board":board,"tracks":[track]}));
        })
    };
    let merged = merge(&base, &delete(tracks[0]), &delete(tracks[1]), None).unwrap();
    assert!(board(&parse(&merged.documents).unwrap()).unwrap().get("tracks").is_none());
    assert!(decode_documents(&merged.documents).unwrap().boards().next().unwrap().tracks().is_empty());
}

/// One copy adds a Simulation setup, saved as project format 74, which claims it without a
/// field; the other adds class thermal settings, saved as format 75 without a setup. The merged
/// project needs format 75 with `simulation_setup` set, and keeps both edits.
#[test]
fn a_simulation_setup_and_class_thermal_settings_are_merged() {
    use crate::{
        net_classes,
        simulation_setup::{Configuration, SET_SETUP},
    };
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let base = save(&session);
    let ours = edited(&base, |session| {
        let sheet = session.project().unwrap().sheet_target();
        let configuration = Configuration { playback_speed: 2.0, ..Configuration::default() };
        apply(session, SET_SETUP, json!({"sheet":sheet.id(),"configuration":configuration}));
    });
    let theirs = edited(&base, |session| {
        apply(session, net_classes::CREATE, json!({"name":"Relief","rules":{},"thermal":{"connection":"thermal","thermal_gap_nm":400_000}}));
    });
    let entry = |documents: &Documents| parse(documents).unwrap()[ENTRY_POINT].clone();
    assert!(entry(&ours).get("simulation_setup").is_none() && entry(&theirs).get("simulation_setup").is_none());
    assert_ne!(entry(&ours)["format"], entry(&theirs)["format"]);
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert_eq!(entry(&merged.documents)["simulation_setup"], json!(true));
    let project = decode_documents(&merged.documents).unwrap();
    assert_eq!(project.simulation_setup().map(|setup| setup.playback_speed), Some(2.0));
    assert!(project.net_classes().has_thermal());
}

/// The merged net-class catalog takes the format its classes need, not the newer of the two
/// copies' formats. From a base whose Mains class keeps 6 mm to SELV, one copy clears that
/// class-to-class clearance and the other adds a class with thermal settings: no clearance
/// survives, so the merged catalog drops to the thermal format. From a base without clearances,
/// one copy adds the clearance and the other the thermal class: the clearance survives, so the
/// merged catalog keeps the class-to-class format. Both merged projects decode.
#[test]
fn the_merged_class_catalog_takes_the_format_its_content_needs() {
    use crate::net_classes::{self, CREATE, PAIR_FORMAT, THERMAL_FORMAT, UPDATE};
    let class =
        |session: &Session, name: &str| session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id;
    let classes = |clearance: bool| {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        apply(&mut session, CREATE, json!({"name":"Mains","rules":{"clearance_nm":1_500_000}}));
        apply(&mut session, CREATE, json!({"name":"SELV","rules":{"clearance_nm":200_000}}));
        let (mains, selv) = (class(&session, "Mains"), class(&session, "SELV"));
        if clearance {
            apply(
                &mut session,
                UPDATE,
                json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":{selv.to_string():6_000_000}}),
            );
        }
        (save(&session), mains, selv)
    };
    let set_clearance = |base: &Documents, mains: uuid::Uuid, clearance_to: Value| {
        edited(base, |session| {
            apply(session, UPDATE, json!({"class":mains,"name":"Mains","rules":{"clearance_nm":1_500_000},"clearance_to":clearance_to}));
        })
    };
    let add_thermal = |base: &Documents| {
        edited(base, |session| {
            apply(session, CREATE, json!({"name":"Relief","rules":{},"thermal":{"connection":"thermal","thermal_gap_nm":400_000}}));
        })
    };
    let catalog_format = |documents: &Documents| parse(documents).unwrap()[ENTRY_POINT]["net_classes"]["format"].clone();

    // A clearance removed on one side and thermal settings added on the other.
    let (base, mains, _) = classes(true);
    assert_eq!(catalog_format(&base), json!(PAIR_FORMAT));
    let (ours, theirs) = (set_clearance(&base, mains, json!({})), add_thermal(&base));
    assert_eq!(catalog_format(&ours), json!(net_classes::FORMAT));
    assert_eq!(catalog_format(&theirs), json!(PAIR_FORMAT));
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert_eq!(catalog_format(&merged.documents), json!(THERMAL_FORMAT));
    let project = decode_documents(&merged.documents).unwrap();
    let catalog = project.net_classes();
    assert!(catalog.definitions.iter().all(|class| class.clearance_to.is_empty()) && catalog.has_thermal());
    assert_eq!(catalog.format, catalog.content_format());

    // A clearance added on one side and thermal settings added on the other.
    let (base, mains, selv) = classes(false);
    assert_eq!(catalog_format(&base), json!(net_classes::FORMAT));
    let (ours, theirs) = (set_clearance(&base, mains, json!({selv.to_string():6_000_000})), add_thermal(&base));
    assert_eq!((catalog_format(&ours), catalog_format(&theirs)), (json!(PAIR_FORMAT), json!(THERMAL_FORMAT)));
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert_eq!(catalog_format(&merged.documents), json!(PAIR_FORMAT));
    let project = decode_documents(&merged.documents).unwrap();
    let catalog = project.net_classes();
    assert!(catalog.get(mains).unwrap().clearance_to.contains_key(&selv) && catalog.has_thermal());
    assert_eq!(catalog.format, catalog.content_format());
}

/// The base has Simulation setups on two sheets, and each copy resets a different one. No setup
/// survives, so the merged project has no setup document and a header that does not claim one,
/// instead of an empty document that would refuse the merge.
#[test]
fn a_merge_that_resets_every_simulation_setup_drops_the_document() {
    use crate::simulation_setup::{Configuration, SET_SETUP};
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Inputs"}));
    let sheets: Vec<uuid::Uuid> = session.project().unwrap().sheets().map(|sheet| sheet.target.id()).collect();
    assert_eq!(sheets.len(), 2);
    let configuration = |speed: f64| Configuration { playback_speed: speed, ..Configuration::default() };
    for sheet in &sheets {
        apply(&mut session, SET_SETUP, json!({"sheet":sheet,"configuration":configuration(2.0)}));
    }
    let base = save(&session);
    let reset = |sheet: &uuid::Uuid| edited(&base, |session| apply(session, SET_SETUP, json!({"sheet":sheet,"configuration":configuration(1.0)})));
    let (ours, theirs) = (reset(&sheets[0]), reset(&sheets[1]));
    assert!([&base, &ours, &theirs].iter().all(|documents| documents.contains_key(SIMULATION_SETUP_PATH)));

    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert!(!merged.documents.contains_key(SIMULATION_SETUP_PATH));
    assert!(parse(&merged.documents).unwrap()[ENTRY_POINT].get("simulation_setup").is_none());
    let project = decode_documents(&merged.documents).unwrap();
    assert_eq!(project.sheets().count(), 2);
    assert!(project.simulation_setup().is_none());
}

/// One copy accepts another package for R1; the other changes R1's value and accepts an
/// unrelated part. Only the first copy changed the accepted package, so the merge takes it with
/// the new value, and the board has accepted the merged schematic. Two different package choices
/// are still a conflict.
#[test]
fn accepted_packages_are_compared_without_copied_fields() {
    let base = base();
    let session = open(&base);
    let (symbol, component) = (session.project().unwrap().symbols()[0].id(), session.project().unwrap().symbols[0].component);
    let package = |name: &'static str| {
        edited(&base, move |session| {
            let other = crate::board::definition::basic_components(name).unwrap();
            apply(
                session,
                ASSIGN_FOOTPRINT,
                json!({"component":format!("component-{component}"),"library":other.library,"definition":other.id,
                    "definition_revision":other.revision,"mapping":{"1":"1","2":"2"}}),
            );
            update_board(session);
        })
    };
    let ours = package("resistor-0603");
    let theirs = edited(&base, |session| {
        apply(session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"2k"}));
        let part = resistor(session, 4);
        rename(session, &part, "R60");
        update_board(session);
    });
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    let project = decode_documents(&merged.documents).unwrap();
    let expected = crate::board::definition::basic_components("resistor-0603").unwrap();
    assert_eq!(project.board.assignments[&component].key(), expected.key());
    assert_eq!(project.components().find(|part| part.reference() == "R1").unwrap().value(), "2k");
    let baseline = project.board.baseline.as_ref().unwrap();
    let proposed = Baseline::proposed(&project, &Baseline::current_choices(&project), baseline.source.clone()).unwrap();
    assert!(update::preview(baseline, &proposed).unwrap().is_noop());

    let found = conflicts(merge(&base, &ours, &package("resistor-0805"), None));
    assert!(found.iter().any(|line| line.starts_with("The accepted package of R1")), "{found:?}");
}

/// Each copy puts a different part in a different part group. The membership rows are matched by
/// part and group, so both memberships are kept without a conflict.
#[test]
fn part_group_memberships_merge_by_part_and_group() {
    use crate::part_groups;
    let base = edited(&base(), |session| {
        apply(session, part_groups::CREATE, json!({"name":"Analog"}));
        apply(session, part_groups::CREATE, json!({"name":"Power"}));
    });
    let project = open(&base).project().unwrap().clone();
    let groups: Vec<uuid::Uuid> = project.part_groups().groups.iter().map(|group| group.id).collect();
    let parts: Vec<u64> = project.components.keys().copied().collect();
    let assign = |part: u64, group: uuid::Uuid| {
        edited(&base, move |session| {
            apply(session, part_groups::SET_GROUPS, json!({"part_instance":part_groups::part_instance_address(part),"groups":[group]}));
        })
    };
    let merged = merge(&base, &assign(parts[0], groups[0]), &assign(parts[1], groups[1]), None).unwrap();
    let project = decode_documents(&merged.documents).unwrap();
    assert_eq!(project.groups_of_part_instance(parts[0]).collect::<Vec<_>>(), [groups[0]]);
    assert_eq!(project.groups_of_part_instance(parts[1]).collect::<Vec<_>>(), [groups[1]]);
}

/// Each copy creates a different assembly variant. The project's variant registry keeps both
/// IDs, in order, with both variant documents.
#[test]
fn assembly_variants_of_both_copies_are_kept() {
    use crate::board::assembly::variants::CREATE_VARIANT;
    let base = base();
    let (first, second) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
    let create = |variant: uuid::Uuid, name: &'static str| {
        edited(&base, move |session| apply(session, CREATE_VARIANT, json!({"variant":variant,"name":name})))
    };
    let merged = merge(&base, &create(second, "Full"), &create(first, "Lite"), None).unwrap();
    let project = decode_documents(&merged.documents).unwrap();
    let variants: Vec<_> = project.assembly_variants().iter().map(|variant| (variant.id, variant.name.as_str())).collect();
    assert_eq!(variants, [(first, "Lite"), (second, "Full")]);
}

/// Package the substitute's STEP body independently on a board-only footprint or a local item.
fn package_substitute(project: &mut Project, path: &str, index: u64, local: bool) {
    use crate::{
        board::{Footprint, definition, footprint_assets::Storage, footprint_assets::default_step},
        library::sources::inventory::LocalLibrary,
        schematic::Point,
    };
    let mut definition = (*definition::basic_components("resistor-0402").unwrap()).clone();
    definition.format = definition::CURRENT_FORMAT.into();
    definition.library = "kicad-import".into();
    definition.id = format!("shared-{index}");
    let model = project.substitute_model_records().next().unwrap();
    default_step::replace(&mut definition.assets, &mut definition.imported_body_models, Some((model, None))).unwrap();
    definition.assets[0].storage = Storage::Packaged;
    definition.assets[0].path = path.into();
    if local {
        let key = json!({"library":definition.library,"kind":"footprint","id":definition.id,"revision":definition.revision});
        let items = json!({"format":"pcbcraft-project-library/1","items":[{"key":key,"body":definition}]});
        project.local_library = Arc::new(LocalLibrary::decode(items.to_string().as_bytes()).unwrap());
    } else {
        let id = project.allocation_high_water() + 1;
        let footprint = Footprint {
            board_reference: Some(format!("H{index}")),
            definition: definition.id.clone(),
            definition_revision: definition.revision,
            library: Some(definition.library.clone()),
            mapping: Some(BTreeMap::new()),
            unconnected_pads: vec!["1".into(), "2".into()],
            ..Footprint::new(id, 0, 0, Point { x_nm: index as i64 * 5_000_000, y_nm: 0 })
        };
        project.numeric_id_high_water = Some(id);
        let board = Arc::make_mut(&mut project.board);
        board.definitions.insert(definition.key(), Arc::new(definition));
        board.append_saved(footprint).unwrap();
    }
}

/// Neither edit alone changes project.json. Together they leave only a variant pin, so a
/// merge must take the same format and retain the same bytes as removing both owners at once.
#[test]
fn removing_packaged_owners_upgrades_variant_storage() {
    for local in [false, true] {
        let (session, path, _, _) = crate::persistence::embedded_substitution();
        let mut start = session.snapshot().unwrap();
        package_substitute(Arc::make_mut(&mut start), &path, 1, false);
        package_substitute(Arc::make_mut(&mut start), &path, 2, local);
        let ids: Vec<_> = start.boards().next().unwrap().footprints().map(|fp| fp.id).collect();
        let base = encode_documents(start).unwrap();
        assert_eq!(parse(&base).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/72");
        let first = edited(&base, |s| apply(s, crate::DELETE_FOOTPRINTS, json!({"footprints":[ids[0]]})));
        let second = if local {
            let mut copy = base.clone();
            copy.remove("library/project-items.json").unwrap();
            save(&open(&copy))
        } else {
            edited(&base, |s| apply(s, crate::DELETE_FOOTPRINTS, json!({"footprints":[ids[1]]})))
        };
        assert_eq!(first[ENTRY_POINT], second[ENTRY_POINT]);
        assert_eq!(parse(&first).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/72");
        let expected = edited(&second, |s| apply(s, crate::DELETE_FOOTPRINTS, json!({"footprints":[ids[0]]})));
        assert_eq!(parse(&expected).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/90");
        for (ours, theirs) in [(&first, &second), (&second, &first)] {
            let merged = merge(&base, ours, theirs, None).unwrap().documents;
            assert_eq!(merged, expected);
            let reopened = decode_documents(&merged).unwrap();
            assert_eq!(reopened.asset_payload(&path), Some(base[&path].as_slice()));
            assert_eq!(encode_documents(reopened).unwrap(), merged);
        }
    }
}

/// Each copy still pins the substitute part, model and STEP bytes, but their merge does not.
#[test]
fn clearing_the_last_substitutions_steps_variant_storage_back() {
    let (session, path, component, first) = crate::persistence::embedded_substitution();
    let mut start = session.snapshot().unwrap();
    let mut other = start.assembly_variants()[0].clone();
    let second = "11110000-0000-4000-8000-000000000002";
    other.id = second.parse().unwrap();
    other.name = "Other".into();
    Arc::make_mut(&mut Arc::make_mut(&mut start).assembly_variants).push(other);
    let base = encode_documents(start).unwrap();
    let clear = |variant: &str| {
        let params = json!({"component":component,"variant":variant,"substitute":null});
        edited(&base, |s| apply(s, "project.set_variant_substitution", params))
    };
    let (left, right) = (clear(first), clear(second));
    assert_eq!(left[ENTRY_POINT], right[ENTRY_POINT]);
    assert_eq!(parse(&left).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/90");
    for (ours, theirs) in [(&left, &right), (&right, &left)] {
        let merged = merge(&base, ours, theirs, None).unwrap().documents;
        assert_eq!(parse(&merged).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/72");
        assert!(!merged.contains_key(&path));
        assert!(!merged.contains_key("library/models/parts-demo/sub-body.r1.json"));
        assert!(!merged.contains_key("library/parts/parts-demo/resistor-sub.r1.json"));
        let reopened = decode_documents(&merged).unwrap();
        assert_eq!(reopened.assembly_variants().len(), 2);
        assert!(reopened.assembly_variants().iter().all(|variant| variant.substitutions.is_empty()));
        assert_eq!(encode_documents(reopened).unwrap(), merged);
    }
}

/// A substitute's embedded model from one copy and BOM-only parts from the other need
/// `pcbcraft-project/90` together, whichever copy is ours.
#[test]
fn variant_storage_merges_with_bom_only_parts() {
    let (session, path, component, variant) = crate::persistence::embedded_substitution();
    let substituted = save(&session);
    let base = edited(&substituted, |s| {
        apply(s, "project.set_variant_substitution", json!({"component":component,"variant":variant,"substitute":null}));
    });
    let attach = |documents: &Documents| {
        let edits = json!({"edits":[{"component":component,"bom_parts":[{"value":"M3 screw","quantity":2}]}]});
        edited(documents, |s| apply(s, crate::part_instances::SET_FIELDS, edits))
    };
    let hardware = attach(&base);
    let expected = attach(&substituted);
    assert_eq!(parse(&base).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/72");
    assert_eq!(parse(&hardware).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/88");
    assert_eq!(parse(&expected).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/90");
    for (ours, theirs) in [(&substituted, &hardware), (&hardware, &substituted)] {
        let merged = merge(&base, ours, theirs, None).unwrap().documents;
        assert_eq!(merged, expected);
        assert_eq!(decode_documents(&merged).unwrap().asset_payload(&path), Some(substituted[&path].as_slice()));
    }
}

#[test]
fn a_first_comment_merges_with_a_first_class_drill_limit() {
    let base = base();
    let comments = edited(&base, |session| {
        comment(session, json!({"at":{"x_nm":0,"y_nm":0}}));
    });
    let limits = edited(&base, |session| {
        apply(session, crate::net_classes::CREATE, json!({"name":"Power","rules":{"min_plated_drill_nm":400_000}}));
    });
    assert_eq!(parse(&comments).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/79");
    for (ours, theirs) in [(&comments, &limits), (&limits, &comments)] {
        let merged = merge(&base, ours, theirs, None).unwrap().documents;
        let entry = &parse(&merged).unwrap()[ENTRY_POINT];
        assert_eq!(entry["format"], "pcbcraft-project/84");
        assert_eq!(entry["comments"], true);
        assert_eq!(entry["net_classes"], parse(&limits).unwrap()[ENTRY_POINT]["net_classes"]);
        let session = open(&merged);
        assert_eq!(session.project().unwrap().review_comments().len(), 1);
        assert_eq!(save(&session), merged);
    }
}

/// Current and rise targets need `pcbcraft-project/86` in the merged project too, beside a first
/// comment from the other copy. When each copy clears a different target, the header steps back.
#[test]
fn sizing_targets_select_the_merged_project_format() {
    let set = |session: &mut Session, class: usize, current: Value| {
        let project = session.project().unwrap();
        let target = json!({"kind":"net_class","project":project.id(),"class":project.net_classes().definitions[class].id});
        apply(session, crate::nets::intent::SET, json!({"version":1,"target":target,"intent":{"maximum_continuous_current":current}}));
    };
    let two_amps = json!({"value":"2","unit":"A"});
    let base = edited(&base(), |session| {
        for name in ["Power", "Signal"] {
            apply(session, crate::net_classes::CREATE, json!({"name":name,"rules":{}}));
        }
    });
    let comments = edited(&base, |session| {
        comment(session, json!({"at":{"x_nm":0,"y_nm":0}}));
    });
    let sized = edited(&base, |session| set(session, 0, two_amps.clone()));
    for (ours, theirs) in [(&comments, &sized), (&sized, &comments)] {
        let merged = merge(&base, ours, theirs, None).unwrap().documents;
        let entry = &parse(&merged).unwrap()[ENTRY_POINT];
        assert_eq!((&entry["format"], &entry["comments"]), (&json!("pcbcraft-project/86"), &json!(true)));
        let session = open(&merged);
        assert_eq!(session.project().unwrap().review_comments().len(), 1);
        assert_eq!(save(&session), merged);
    }

    let both = edited(&sized, |session| set(session, 1, two_amps.clone()));
    let ours = edited(&both, |session| set(session, 0, Value::Null));
    let theirs = edited(&both, |session| set(session, 1, Value::Null));
    let merged = merge(&both, &ours, &theirs, None).unwrap().documents;
    assert_eq!(parse(&merged).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/68");
    assert_eq!(save(&open(&merged)), merged);
}

/// Targets on the nets of a board are saved with its instances, so two copies that each clear a
/// different one have the same project document. The merged header still steps back to the format
/// the remaining records need, and stays while another target is left.
#[test]
fn clearing_board_net_sizing_targets_on_both_sides_steps_the_project_format_back() {
    let current = |session: &mut Session, name: &str, value: Value| {
        let project = session.project().unwrap();
        let label = project.net_labels().iter().find(|label| label.name == name).unwrap().id;
        let net = project.net_registry.records.iter().find(|record| record.primary.object == label).unwrap().id;
        let target = json!({"kind":"net","address":{"project":project.id(),"scope":project.net_scope(),"net":net}});
        apply(session, crate::nets::intent::SET, json!({"version":1,"target":target,"intent":{"maximum_continuous_current":value}}));
    };
    let two_amps = json!({"value":"2","unit":"A"});
    let plain = edited(&base(), |session| {
        for (index, name) in ["FIRST", "SECOND", "THIRD"].into_iter().enumerate() {
            let y_nm = 25_400_000 * (index as i64 + 1);
            apply(session, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":0,"y_nm":y_nm}));
        }
    });
    let commented = edited(&plain, |session| {
        comment(session, json!({"at":{"x_nm":0,"y_nm":0}}));
    });
    for (before, format) in [(&plain, "pcbcraft-project/68"), (&commented, "pcbcraft-project/79")] {
        assert_eq!(parse(before).unwrap()[ENTRY_POINT]["format"], format);
        let both = edited(before, |session| {
            current(session, "FIRST", two_amps.clone());
            current(session, "SECOND", two_amps.clone());
        });
        let first = edited(&both, |session| current(session, "FIRST", Value::Null));
        let second = edited(&both, |session| current(session, "SECOND", Value::Null));
        for (ours, theirs) in [(&first, &second), (&second, &first)] {
            assert_eq!(ours[ENTRY_POINT], theirs[ENTRY_POINT]);
            assert_eq!(parse(ours).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/86");
            let merged = merge(&both, ours, theirs, None).unwrap().documents;
            assert_eq!(&merged, before);
            assert_eq!(save(&open(&merged)), merged);
        }

        let three = edited(&both, |session| current(session, "THIRD", two_amps.clone()));
        let first = edited(&three, |session| current(session, "FIRST", Value::Null));
        let second = edited(&three, |session| current(session, "SECOND", Value::Null));
        let merged = merge(&three, &first, &second, None).unwrap().documents;
        assert_eq!(merged, edited(before, |session| current(session, "THIRD", two_amps.clone())));
        assert_eq!(parse(&merged).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/86");
    }
}

/// Schematic directives need `pcbcraft-project/89` in the merged project too, beside a first
/// comment from the other copy. When each copy clears a different directive, the header steps back.
#[test]
fn schematic_directives_select_the_merged_project_format() {
    use crate::{
        directives::{Directive, Entry},
        net_classes::Property,
    };
    let net_of = |session: &Session, name: &str| {
        let project = session.project().unwrap();
        let label = project.net_labels().iter().find(|label| label.name == name).unwrap().id;
        project.net_registry.records.iter().find(|record| record.primary.object == label).unwrap().id
    };
    let set = |session: &mut Session, list: Vec<Directive>| {
        let id = session.project().unwrap().id();
        let rev = session.revision();
        session.set_schematic_directives(id, rev, list).unwrap();
    };
    let rule = |id: u128, net: uuid::Uuid| Directive {
        id: uuid::Uuid::from_u128(id),
        net,
        topology_changed: false,
        entries: vec![Entry::Rule { property: Property::ClearanceNm, value_nm: 150_000, priority: 1 }],
    };
    let plain = edited(&base(), |session| {
        for (index, name) in ["FIRST", "SECOND"].into_iter().enumerate() {
            let y_nm = 25_400_000 * (index as i64 + 1);
            apply(session, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":0,"y_nm":y_nm}));
        }
    });
    let (first_net, second_net) = {
        let session = open(&plain);
        (net_of(&session, "FIRST"), net_of(&session, "SECOND"))
    };
    let d1 = rule(1, first_net);
    let d2 = rule(2, second_net);

    let comments = edited(&plain, |session| {
        comment(session, json!({"at":{"x_nm":0,"y_nm":0}}));
    });
    let directed = edited(&plain, |session| set(session, vec![d1.clone()]));
    for (ours, theirs) in [(&comments, &directed), (&directed, &comments)] {
        let merged = merge(&plain, ours, theirs, None).unwrap().documents;
        let entry = &parse(&merged).unwrap()[ENTRY_POINT];
        assert_eq!((&entry["format"], &entry["comments"]), (&json!("pcbcraft-project/89"), &json!(true)));
        let session = open(&merged);
        assert_eq!(session.project().unwrap().review_comments().len(), 1);
        assert_eq!(session.project().unwrap().schematic_directives(), std::slice::from_ref(&d1));
        assert_eq!(save(&session), merged);
    }

    let both = edited(&directed, |session| set(session, vec![d1.clone(), d2.clone()]));
    let ours = edited(&both, |session| set(session, vec![d2.clone()]));
    let theirs = edited(&both, |session| set(session, vec![d1.clone()]));
    let merged = merge(&both, &ours, &theirs, None).unwrap().documents;
    assert_eq!(parse(&merged).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/68");
    assert!(parse(&merged).unwrap()[ENTRY_POINT].get("schematic_directives").is_none());
    assert_eq!(merged, plain);
    assert_eq!(save(&open(&merged)), merged);
}

#[test]
fn merged_disjoint_drill_resets_restore_the_core_rule_format() {
    check_drill_resets(false);
    check_drill_resets(true);
}

fn check_drill_resets(pad_history: bool) {
    use crate::board::rules::{SET_RULES, Values};
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    let set = |session: &mut Session, rules: Values| apply(session, SET_RULES, json!({"board":board,"rules":rules}));
    let core = Values { clearance_nm: 240_000, ..Values::default() };
    set(&mut session, core);
    if pad_history {
        let mut project = session.snapshot().unwrap();
        Arc::make_mut(&mut Arc::make_mut(&mut project).board).pad_override_format = true;
        session.open_snapshot(project);
    }
    let plain = save(&session);
    set(&mut session, Values { min_non_plated_drill_nm: 300_000, max_plated_drill_nm: 5_000_000, ..core });
    let base = save(&session);
    let ours = edited(&base, |s| set(s, Values { max_plated_drill_nm: 5_000_000, ..core }));
    let theirs = edited(&base, |s| set(s, Values { min_non_plated_drill_nm: 300_000, ..core }));
    let merged = merge(&base, &ours, &theirs, None).unwrap().documents;
    let path = crate::persistence::test_board_path(&merged);
    let record = &parse(&merged).unwrap()[&path];
    assert_eq!(record["rules"]["format"], "pcbcraft-rules/1");
    assert_eq!(record, &parse(&plain).unwrap()[&path]);
    assert_eq!(save(&open(&merged)), merged);
    if pad_history {
        assert_eq!(record["format"], "pcbcraft-board/60");
    }
}

#[test]
fn waiver_items_keep_suffixes_and_sort_after_renumbering() {
    let new = Renumber { after: 8, last: 9, shift: 1 };
    let mut board =
        json!({"waivers":[{"items":["footprint-8:1","footprint-9:A:1","footprint-9:np_slot:2","footprint-9:npth:1"],"reason":"footprint-9"}]});
    new.document("board.json", &mut board).unwrap();
    assert_eq!(board["waivers"][0]["items"], json!(["footprint-10:A:1", "footprint-10:np_slot:2", "footprint-10:npth:1", "footprint-8:1"]));
    assert_eq!(board["waivers"][0]["reason"], "footprint-9");
}

/// Add a review comment and return its ID.
fn comment(session: &mut Session, mut params: Value) -> uuid::Uuid {
    params["text"] = json!("Check this");
    params["author"] = json!("symbol-12");
    params["expected_revision"] = json!(session.revision());
    let reply = session.execute(crate::review_comments::ADD, &params).unwrap();
    reply["comment"].as_str().unwrap().parse().unwrap()
}

#[test]
fn first_comment_and_custom_placement_columns_merge_in_either_order() {
    let base = base();
    let layout = edited(&base, |session| {
        let (board_id, layer) = {
            let board = session.project().unwrap().boards().next().unwrap();
            (board.target.board, board.layers()[0].id)
        };
        let params = json!({
            "recipe": uuid::Uuid::from_u128(81),
            "content": {
                "name":"Assembly", "board":board_id, "units":"mm", "file_stem":"assembly",
                "gerber_layers":[layer], "drill":true, "placement_columns":[{"field":"reference"}]
            }
        });
        apply(session, crate::board::output_recipe::SET_OUTPUT_RECIPE, params);
    });
    let commented = edited(&base, |session| {
        comment(session, json!({"at":{"x_nm":0,"y_nm":0}}));
    });
    assert_eq!(parse(&commented).unwrap()[ENTRY_POINT]["format"], "pcbcraft-project/79");
    assert!(parse(&layout).unwrap()[ENTRY_POINT].get("comments").is_none());
    let expected = decode_documents(&layout).unwrap();
    let comments = decode_documents(&commented).unwrap();
    for (ours, theirs) in [(&layout, &commented), (&commented, &layout)] {
        let merged = merge(&base, ours, theirs, None).unwrap().documents;
        let entry = &parse(&merged).unwrap()[ENTRY_POINT];
        assert_eq!(entry["format"], "pcbcraft-project/83");
        assert_eq!(entry["comments"], true);
        let project = decode_documents(&merged).unwrap();
        assert_eq!(project.review_comments(), comments.review_comments());
        assert_eq!(project.output_recipes(), expected.output_recipes());
    }
}

/// Both copies add a part with colliding numbers and comment on its pin, pad, symbol and
/// footprint. Every comment is kept and still follows the part it was written on.
#[test]
fn comments_of_both_copies_follow_their_renumbered_objects() {
    use crate::review_comments::Object;
    let base = base();
    let first = open(&base).project().unwrap().symbols()[0].id();
    let add = |name: &'static str, column: i64| {
        let first = first.clone();
        edited(&base, move |session| {
            let symbol = resistor(session, column);
            rename(session, &symbol, name);
            connect(session, &first, "2", &symbol, "1");
            update_board(session);
            let board = session.project().unwrap().board_target().unwrap().board;
            let footprint = session.project().unwrap().boards().next().unwrap().footprints().last().unwrap().id;
            comment(session, json!({"object":{"pin":{"symbol":symbol,"terminal":"1"}}}));
            comment(session, json!({"object":{"symbol":symbol}}));
            comment(session, json!({"board":board,"object":{"pad":{"footprint":footprint,"pad":"1"}}}));
            comment(session, json!({"board":board,"object":{"footprint":footprint}}));
        })
    };
    let (ours, theirs) = (add("R50", 3), add("R60", 4));
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert!(merged.renumbered > 0);
    let project = decode_documents(&merged.documents).unwrap();
    let mut followed: Vec<String> = Vec::new();
    for comment in project.review_comments().values() {
        assert!(project.locate_comment(&comment.anchor).exists);
        let placed = |id: &str| project.boards().next().unwrap().footprints().find(|footprint| footprint.id == id).unwrap().reference.to_string();
        let drawn = |id: &str| {
            let component = project.symbols().iter().find(|symbol| symbol.id() == id).unwrap().component;
            project.components[&component].reference().to_owned()
        };
        let reference = match comment.anchor.object.as_ref().unwrap() {
            Object::Pin(pin) => drawn(&pin.symbol),
            Object::Symbol(id) => drawn(id),
            Object::Pad(pad) => placed(&pad.footprint),
            Object::Footprint(id) => placed(id),
            other => panic!("{other:?}"),
        };
        followed.push(reference);
        // Each comment is on the part of the copy that wrote it.
        let own = if ours.contains_key(&format!("comments/{}.json", comment.id)) { "R50" } else { "R60" };
        assert_eq!(followed.last().unwrap(), own);
    }
    followed.sort();
    assert_eq!(followed, ["R50", "R50", "R50", "R50", "R60", "R60", "R60", "R60"]);
}

/// Replies of both copies to one comment are kept after the base's, and resolving it in one copy
/// is taken. Deleting a comment that the other copy answered is a conflict, not a loss.
#[test]
fn replies_of_both_copies_are_kept() {
    use crate::review_comments::{DELETE, REPLY, SET_RESOLVED};
    let mut session = open(&base());
    let id = comment(&mut session, json!({"at":{"x_nm":0,"y_nm":0}}));
    apply(&mut session, REPLY, json!({"comment":id,"text":"First","author":"Ada"}));
    let base = save(&session);
    let answered = |text: &str| edited(&base, |session| apply(session, REPLY, json!({"comment":id,"text":text,"author":"Lin"})));
    let ours = answered("Ours");
    let theirs = edited(&answered("Theirs"), |session| apply(session, SET_RESOLVED, json!({"comment":id,"resolved":true})));
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    let project = decode_documents(&merged.documents).unwrap();
    let kept = &project.review_comments()[&id];
    let mut texts: Vec<_> = kept.replies.iter().map(|reply| reply.text.as_str()).collect();
    assert_eq!((kept.resolved, texts.remove(0)), (true, "First"));
    texts.sort();
    assert_eq!(texts, ["Ours", "Theirs"]);

    let deleted = edited(&base, |session| apply(session, DELETE, json!({"comment":id})));
    let found = conflicts(merge(&base, &deleted, &theirs, None));
    assert_eq!(found, [format!("The file comments/{id}.json was deleted in ours and changed in theirs")]);
}

/// New replies are put in the order of their times, whatever their IDs are.
#[test]
fn new_replies_follow_the_earlier_ones_by_time() {
    let reply = |id: &str, created: &str| json!({"id":id,"created":created});
    let document = |replies: &[&Value]| json!({"replies":replies});
    let first = reply("f", "2026-01-05T00:00:00Z");
    let (late, early) = (reply("a", "2026-01-03T00:00:00Z"), reply("b", "2026-01-02T00:00:00Z"));
    let (base, ours, theirs) = (document(&[&first]), document(&[&first, &late]), document(&[&first, &early]));
    let none = Parsed::new();
    let mut merger = Merger::new(None, [&none, &none, &none]);
    let merged = merger.document("comments/c.json", Some(&base), Some(&ours), Some(&theirs)).unwrap();
    assert_eq!(merged, document(&[&first, &early, &late]));
}

/// A project that had comments keeps its claim on the folder after a merge, also when the last one
/// is gone. One that never had any claims nothing, even when its header has to change: here each
/// copy clears the alternate parts of one part, and the format of both requires some.
#[test]
fn a_merge_keeps_and_never_adds_the_claim_on_the_comments_folder() {
    use crate::{persistence::project_owns_comments, review_comments::DELETE};
    let plain = base();
    let mut session = open(&plain);
    let id = comment(&mut session, json!({"at":{"x_nm":0,"y_nm":0}}));
    let base = save(&session);
    let ours = edited(&base, |session| apply(session, DELETE, json!({"comment":id})));
    let theirs = edited(&base, |session| add_track(session, 4_000_000));
    let merged = merge(&base, &ours, &theirs, None).unwrap().documents;
    assert!(!merged.contains_key(&format!("comments/{id}.json")) && project_owns_comments(&merged[ENTRY_POINT]));

    let components: Vec<String> = open(&plain).project().unwrap().components().map(|part| part.id()).collect();
    let set = |documents: &Documents, component: &str, alternates: Value| {
        let edits = json!({"edits":[{"component":component,"alternates":alternates}]});
        edited(documents, |session| apply(session, crate::part_instances::SET_FIELDS, edits))
    };
    let some = json!([{"manufacturer":"Vishay","mpn":"CRCW040210K0FKED"}]);
    let base = set(&set(&plain, &components[0], some.clone()), &components[1], some);
    let (ours, theirs) = (set(&base, &components[0], json!([])), set(&base, &components[1], json!([])));
    let merged = merge(&base, &ours, &theirs, None).unwrap().documents;
    assert!(!project_owns_comments(&merged[ENTRY_POINT]));
    assert_eq!(parse(&merged).unwrap()[ENTRY_POINT]["format"], parse(&plain).unwrap()[ENTRY_POINT]["format"]);
}

/// The component IDs of a project's parts, in order.
fn part_ids(session: &Session) -> Vec<String> {
    session.project().unwrap().components.keys().map(|id| format!("component-{id}")).collect()
}

/// Both copies add a capacitor with the same number and tie it to a pin. Both ties are kept, and
/// the renumbered one still names its own capacitor. One copy's default distance is kept too.
#[test]
fn decoupling_ties_of_both_copies_follow_their_renumbered_capacitors() {
    use crate::decoupling::EDIT;
    let base = base();
    let add = |name: &'static str, pin: &'static str, limit: Option<i64>| {
        edited(&base, move |session| {
            let symbol = resistor(session, 3);
            rename(session, &symbol, name);
            update_board(session);
            let ids = part_ids(session);
            apply(session, EDIT, json!({"ties":[{"capacitor":ids[2],"part":ids[0],"pins":[pin]}]}));
            if let Some(limit) = limit {
                apply(session, EDIT, json!({"default_max_distance_nm":limit}));
            }
        })
    };
    let merged = merge(&base, &add("R50", "1", None), &add("R60", "2", Some(3_000_000)), None).unwrap();
    assert!(merged.renumbered > 0);
    let project = decode_documents(&merged.documents).unwrap();
    let first = *project.components.keys().next().unwrap();
    let ties: Vec<_> =
        project.decoupling().ties.iter().map(|tie| (project.components[&tie.capacitor].reference(), tie.part, tie.pins[0].as_str())).collect();
    assert_eq!(ties, [("R50", first, "1"), ("R60", first, "2")]);
    assert_eq!(project.decoupling().max_distance_nm, Some(3_000_000));
}

/// Two different ties for one capacitor are a conflict that names it. Removing the last tie in one
/// copy keeps the tie that the other copy added, and removals that leave none drop the record.
#[test]
fn decoupling_ties_merge_one_by_one() {
    use crate::decoupling::EDIT;
    let empty = base();
    let ids = part_ids(&open(&empty));
    let tie = |capacitor: usize, pin: &str| json!({"ties":[{"capacitor":ids[capacitor],"part":ids[1 - capacitor],"pins":[pin]}]});
    let edit = |from: &Documents, params: Value| edited(from, |session| apply(session, EDIT, params));

    let (ours, theirs) = (edit(&empty, tie(0, "1")), edit(&empty, tie(0, "2")));
    let found = conflicts(merge(&empty, &ours, &theirs, None));
    assert!(found.len() == 1 && found[0].contains("The decoupling tie of R1"), "{found:?}");
    let settled = merge(&empty, &ours, &theirs, Some(Side::Theirs)).unwrap();
    assert_eq!(decode_documents(&settled.documents).unwrap().decoupling().ties[0].pins, ["2"]);

    let one = edit(&empty, tie(0, "1"));
    let (removed, added) = (edit(&one, json!({"remove":[ids[0]]})), edit(&one, tie(1, "2")));
    for (ours, theirs) in [(&removed, &added), (&added, &removed)] {
        let merged = merge(&one, ours, theirs, None).unwrap();
        let project = decode_documents(&merged.documents).unwrap();
        let left: Vec<_> = project.decoupling().ties.iter().map(|tie| format!("component-{}", tie.capacitor)).collect();
        assert_eq!(left, [ids[1].clone()]);
    }

    let merged = merge(&added, &edit(&added, json!({"remove":[ids[0]]})), &edit(&added, json!({"remove":[ids[1]]})), None).unwrap();
    assert!(decode_documents(&merged.documents).unwrap().decoupling().is_empty());
}

/// Disjoint edits to design rules can change which record vocabulary is required, add or remove
/// the `sets` array, or empty both lists. The merge normalizes `design_rules` so each resulting
/// project decodes under the oldest vocabulary that expresses it, or omits the empty record.
#[test]
fn the_merged_design_rules_take_the_format_their_content_needs() {
    use crate::design_rules::{CREATE, FORMAT, NET_FORMAT, REMOVE, SET_FORMAT};
    let class = |session: &mut Session, name: &str| {
        apply(session, crate::net_classes::CREATE, json!({"name":name,"rules":{}}));
        session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
    };
    let rule = |name: &str, scope: Value, value_nm: i64| json!({"definition":{"name":name,"kind":"clearance_nm","scope":scope,"value_nm":value_nm,"priority":0,"enabled":{"live":true,"full":true}}});
    let set = |name: &str, clearance_nm: i64| json!({"definition":{"name":name,"values":{"clearance_nm":clearance_nm}}});
    let add_rule = |session: &mut Session, name: &str, scope: Value, value_nm: i64| -> uuid::Uuid {
        let before: BTreeSet<uuid::Uuid> = session.project().unwrap().design_rules().iter().map(|rule| rule.id).collect();
        apply(session, CREATE, rule(name, scope, value_nm));
        session.project().unwrap().design_rules().iter().find(|rule| !before.contains(&rule.id)).unwrap().id
    };
    let add_set = |session: &mut Session, name: &str, clearance_nm: i64| -> uuid::Uuid {
        let before: BTreeSet<uuid::Uuid> = session.project().unwrap().rule_sets().iter().map(|set| set.id).collect();
        apply(session, CREATE, set(name, clearance_nm));
        session.project().unwrap().rule_sets().iter().find(|set| !before.contains(&set.id)).unwrap().id
    };
    let design_rules = |documents: &Documents| parse(documents).unwrap()[ENTRY_POINT].get("design_rules").cloned();

    // 1. Disjoint deletion of the last two class-pair cells downgrades /3 to /1 and drops `sets`.
    let mut session = open(&base());
    let (a, b, c) = (class(&mut session, "A"), class(&mut session, "B"), class(&mut session, "C"));
    let inline = add_rule(&mut session, "Base", json!({}), 250_000);
    let cell_ab = add_rule(&mut session, "AB", json!({"class_pair":[a,b]}), 300_000);
    let cell_ac = add_rule(&mut session, "AC", json!({"class_pair":[a,c]}), 350_000);
    let with_cells = save(&session);
    assert_eq!(design_rules(&with_cells).unwrap()["format"], json!(SET_FORMAT));
    let ours = edited(&with_cells, |session| apply(session, REMOVE, json!({"rule":cell_ab})));
    let theirs = edited(&with_cells, |session| apply(session, REMOVE, json!({"rule":cell_ac})));
    assert_eq!(design_rules(&ours).unwrap()["format"], json!(SET_FORMAT));
    assert_eq!(design_rules(&theirs).unwrap()["format"], json!(SET_FORMAT));
    let merged = merge(&with_cells, &ours, &theirs, None).unwrap();
    let record = design_rules(&merged.documents).unwrap();
    assert_eq!(record["format"], json!(FORMAT));
    assert!(record.get("sets").is_none(), "{record}");
    let project = decode_documents(&merged.documents).unwrap();
    assert_eq!(project.design_rules().len(), 1);
    assert_eq!(project.design_rules()[0].id, inline);
    assert!(project.rule_sets().is_empty());

    // 2. One side drops the last named set while adding a net-scoped rule (/2 without `sets`),
    //    and the other side adds a class-pair cell (/3). The merge keeps /3 with an empty `sets`.
    let mut session = open(&base());
    let (a, b) = (class(&mut session, "A"), class(&mut session, "B"));
    let anchor = session.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    apply(&mut session, crate::nets::SET_CLASSES, json!({"target":{"kind":"derived","anchor":anchor},"classes":[a]}));
    let net = session.project().unwrap().net_registry.records[0].id;
    let inline = add_rule(&mut session, "Base", json!({}), 250_000);
    let shared = add_set(&mut session, "Shared", 400_000);
    let with_set = save(&session);
    assert_eq!(design_rules(&with_set).unwrap()["format"], json!(SET_FORMAT));
    let ours = edited(&with_set, |session| {
        apply(session, REMOVE, json!({"rule":shared}));
        apply(session, CREATE, rule("Net", json!({"nets":[net]}), 280_000));
    });
    let theirs = edited(&with_set, |session| apply(session, CREATE, rule("AB", json!({"class_pair":[a,b]}), 320_000)));
    assert_eq!(design_rules(&ours).unwrap()["format"], json!(NET_FORMAT));
    assert!(design_rules(&ours).unwrap().get("sets").is_none());
    assert_eq!(design_rules(&theirs).unwrap()["format"], json!(SET_FORMAT));
    for (left, right) in [(&ours, &theirs), (&theirs, &ours)] {
        let merged = merge(&with_set, left, right, None).unwrap();
        let record = design_rules(&merged.documents).unwrap();
        assert_eq!(record["format"], json!(SET_FORMAT));
        assert_eq!(record["sets"], json!([]));
        let project = decode_documents(&merged.documents).unwrap();
        assert!(project.rule_sets().is_empty());
        assert_eq!(project.design_rules().len(), 3);
        assert!(project.design_rules().iter().any(|rule| rule.id == inline));
        assert!(project.design_rules().iter().any(|rule| rule.scope.nets.as_deref() == Some(&[net])));
        assert!(project.design_rules().iter().any(|rule| rule.scope.class_pair == Some(if a < b { [a, b] } else { [b, a] })));
    }

    // 3. Disjoint deletion of the last two named sets empties the catalog and omits `design_rules`.
    let mut session = open(&base());
    let first = add_set(&mut session, "First", 300_000);
    let second = add_set(&mut session, "Second", 400_000);
    let with_sets = save(&session);
    assert_eq!(design_rules(&with_sets).unwrap()["format"], json!(SET_FORMAT));
    let ours = edited(&with_sets, |session| apply(session, REMOVE, json!({"rule":first})));
    let theirs = edited(&with_sets, |session| apply(session, REMOVE, json!({"rule":second})));
    let merged = merge(&with_sets, &ours, &theirs, None).unwrap();
    assert!(design_rules(&merged.documents).is_none());
    let project = decode_documents(&merged.documents).unwrap();
    assert!(project.design_rules().is_empty() && project.rule_sets().is_empty());
}

/// A non-default `removal_limit` whose value falls inside the renumbered object-ID range `(after,
/// last]` is treated as a plain count and survives three-way merge renumbering unchanged.
#[test]
fn removal_limit_in_renumbered_id_range_survives_merge() {
    let base = base();
    let after = parse(&base).unwrap()[ENTRY_POINT]["numeric_id_high_water"].as_u64().unwrap();
    let ours = edited(&base, |session| {
        let symbol = resistor(session, 3);
        rename(session, &symbol, "R50");
        update_board(session);
    });
    let mut chosen = 0u32;
    let theirs = edited(&base, |session| {
        let symbol = resistor(session, 4);
        rename(session, &symbol, "R60");
        update_board(session);
        let last = session.project().unwrap().numeric_id_high_water.unwrap();
        let limit = (after + 1..=last).find(|&n| n != u64::from(crate::board::update::DEFAULT_REMOVAL_LIMIT)).unwrap();
        chosen = u32::try_from(limit).unwrap();
        apply(session, crate::SET_REMOVAL_LIMIT, json!({"limit":chosen}));
    });
    assert!(u64::from(chosen) > after);
    let merged = merge(&base, &ours, &theirs, None).unwrap();
    assert!(merged.renumbered > 0);
    let project = decode_documents(&merged.documents).unwrap();
    assert_eq!(project.board.removal_limit, Some(chosen));
}
