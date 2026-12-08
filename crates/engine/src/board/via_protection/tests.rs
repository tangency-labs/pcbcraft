use super::*;
use crate::{
    ADD_VIA, SET_COPPER_LOCKED,
    board::{
        drc::tests::outline,
        fabrication::{Output, review::Package, zip},
        track::tests::{routed_fixture, view},
    },
    persistence::{self, Documents, decode_documents, encode_documents, test_board_path},
};

/// The via lies outside the fixture's pads, so the board's Y-up output frame puts it at (0, -20 mm).
const VIA_Y_NM: i64 = 20_000_000;

/// Place one standalone via through the production command and return its ID.
fn fixture() -> (Session, Uuid) {
    let mut session = routed_fixture();
    session
        .apply(
            ADD_VIA,
            &json!({"at":{"x_nm":0,"y_nm":VIA_Y_NM},"via_diameter_nm":600_000,"via_drill_nm":300_000,
            "expected_revision":session.revision()}),
        )
        .unwrap();
    let id = view(&session).vias()[0].id;
    (session, id)
}

/// The addressed board of the single-board fixture.
fn board(session: &Session) -> Uuid {
    session.project().unwrap().board_target().unwrap().board
}

/// Apply the command at the current revision on the fixture's board.
fn set(session: &mut Session, mut params: Value) -> Result<u64, CommandError> {
    params["board"] = json!(board(session));
    params["expected_revision"] = json!(session.revision());
    session.apply(SET_VIA_PROTECTION, &params)
}

fn save(session: &Session) -> Documents {
    encode_documents(session.snapshot().unwrap()).unwrap()
}

/// The board document's text from a saved project.
fn board_text(documents: &Documents) -> String {
    String::from_utf8(documents[&test_board_path(documents)].clone()).unwrap()
}

/// Lines of `after` that differ from `before`, which must have the same line count.
fn changed_lines(before: &str, after: &str) -> Vec<String> {
    assert_eq!(before.lines().count(), after.lines().count(), "{before}\n---\n{after}");
    before.lines().zip(after.lines()).filter(|(a, b)| a != b).map(|(_, b)| b.to_owned()).collect()
}

/// Unprotected boards keep their bytes and format. A via protection changes only the header and
/// that via's row; the board default adds one header line. Clearing both restores the original
/// bytes, and Undo/Redo and reopening reproduce each state exactly.
#[test]
fn protection_round_trips_and_unprotected_boards_keep_their_bytes() {
    let (mut session, via) = fixture();
    let original = save(&session);
    assert_eq!(encode_documents(decode_documents(&original).unwrap()).unwrap(), original);
    let plain: Value = serde_json::from_str(&board_text(&original)).unwrap();
    assert_ne!(plain["format"], "pcbcraft-board/68");
    assert!(plain.get("via_protection").is_none());

    let revision = session.revision();
    assert_eq!(set(&mut session, json!({"vias":[via],"protection":null})).unwrap(), revision, "already following the default");
    assert_eq!(set(&mut session, json!({"vias":[via],"protection":"plugged"})).unwrap(), revision + 1);
    assert_eq!(set(&mut session, json!({"vias":[via],"protection":"plugged"})).unwrap(), revision + 1, "a repeat is a no-op");
    let plugged = save(&session);
    let changed = changed_lines(&board_text(&original), &board_text(&plugged));
    assert_eq!(changed.len(), 2, "{changed:?}");
    assert!(changed[0].contains("pcbcraft-board/68"), "{changed:?}");
    assert!(changed[1].contains(&via.to_string()) && changed[1].contains("\"protection\":\"plugged\""), "{changed:?}");
    assert_eq!(encode_documents(decode_documents(&plugged).unwrap()).unwrap(), plugged);

    set(&mut session, json!({"board_default":true,"protection":"filled"})).unwrap();
    let defaulted = save(&session);
    assert!(board_text(&defaulted).contains("  \"via_protection\": \"filled\",\n"));
    assert_eq!(encode_documents(decode_documents(&defaulted).unwrap()).unwrap(), defaulted);
    assert_eq!(view(&session).via_protection(&view(&session).vias()[0]), Some(ViaProtection::Plugged), "the via's own value wins");

    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&defaulted).unwrap());
    let inspected = reopened.inspect();
    assert_eq!(inspected["project"]["boards"][0]["via_protection"]["default"], "filled");
    assert_eq!(inspected["project"]["boards"][0]["vias"][0]["protection"], "plugged");
    assert_eq!(inspected["project"]["boards"][0]["vias"][0]["effective_protection"], "plugged");
    set(&mut reopened, json!({"vias":[via],"protection":null})).unwrap();
    let inspected = reopened.inspect();
    assert_eq!(inspected["project"]["boards"][0]["vias"][0]["protection"], Value::Null);
    assert_eq!(inspected["project"]["boards"][0]["vias"][0]["effective_protection"], "filled");
    set(&mut reopened, json!({"board_default":true,"protection":null})).unwrap();
    assert_eq!(reopened.inspect()["project"]["boards"][0]["vias"][0]["effective_protection"], Value::Null);
    assert_eq!(save(&reopened), original, "clearing every protection restores the original bytes");

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&session), plugged);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&session), original);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(save(&session), plugged);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(save(&session), defaulted);
}

/// Unknown values, bad targets and stale revisions change nothing; locked vias still accept
/// protection, since it changes no copper.
#[test]
fn invalid_requests_are_refused_and_locked_vias_accept_protection() {
    let (mut session, via) = fixture();
    let before = save(&session);
    let revision = session.revision();
    for params in [
        json!({"vias":[via],"protection":"capped"}),
        json!({"vias":[via],"protection":"TENTED"}),
        json!({"vias":[via],"protection":1}),
        json!({"vias":[via]}),
        json!({"protection":"tented"}),
        json!({"vias":[via],"board_default":true,"protection":"tented"}),
        json!({"board_default":false,"protection":"tented"}),
        json!({"board_default":"yes","protection":"tented"}),
        json!({"vias":[],"protection":"tented"}),
        json!({"vias":[via, via],"protection":"tented"}),
        json!({"vias":[Uuid::from_u128(7)],"protection":"tented"}),
    ] {
        assert!(set(&mut session, params.clone()).is_err(), "{params}");
        assert_eq!(session.revision(), revision, "{params}");
    }
    let stale = json!({"board":board(&session),"vias":[via],"protection":"tented","expected_revision":revision + 1});
    assert!(session.apply(SET_VIA_PROTECTION, &stale).is_err());
    assert_eq!(save(&session), before);

    session.apply(SET_COPPER_LOCKED, &json!({"board":board(&session),"vias":[via],"locked":true,"expected_revision":session.revision()})).unwrap();
    set(&mut session, json!({"vias":[via],"protection":"filled_capped"})).unwrap();
    assert_eq!(view(&session).vias()[0].protection, Some(ViaProtection::FilledCapped));
    assert!(view(&session).vias()[0].locked);
}

/// The native reader refuses protection under an older header, a format 68 header without any
/// protection, an explicit null and an unknown value.
#[test]
fn native_reader_refuses_malformed_protection() {
    let (mut session, via) = fixture();
    let plain = save(&session);
    set(&mut session, json!({"vias":[via],"protection":"tented"})).unwrap();
    let protected = save(&session);
    let path = test_board_path(&protected);
    let edit = |documents: &Documents, change: &dyn Fn(&mut Value)| {
        let mut board: Value = serde_json::from_slice(&documents[&path]).unwrap();
        change(&mut board);
        let mut documents = documents.clone();
        documents.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        decode_documents(&documents)
    };
    let plain_format = serde_json::from_str::<Value>(&board_text(&plain)).unwrap()["format"].clone();
    assert!(edit(&protected, &|board| board["format"] = plain_format.clone()).unwrap_err().contains("format 68"));
    assert!(edit(&plain, &|board| board["format"] = json!("pcbcraft-board/68")).unwrap_err().contains("format 68"));
    assert!(edit(&protected, &|board| board["vias"][0]["protection"] = Value::Null).is_err());
    assert!(edit(&protected, &|board| board["vias"][0]["protection"] = json!("capped")).is_err());
    assert!(edit(&plain, &|board| board["via_protection"] = Value::Null).is_err());
    assert!(
        edit(&plain, &|board| {
            board["format"] = json!("pcbcraft-board/68");
            board["via_protection"] = json!("plugged");
        })
        .is_ok()
    );
    // Reference intent took format 72, so a protection-only 72 header is refused by the
    // vocabulary rule rather than the newer-format rule; matching groups took 71, so an empty
    // 71 is refused the same way and only 74 is from a newer release.
    assert!(
        edit(&protected, &|board| board["format"] = json!("pcbcraft-board/72")).unwrap_err().contains("reference_intent requires board format 72")
    );
    assert!(
        edit(&protected, &|board| board["format"] = json!("pcbcraft-board/71")).unwrap_err().contains("board format 71 requires matching_groups")
    );
    assert!(edit(&protected, &|board| board["format"] = json!("pcbcraft-board/74")).unwrap_err().contains("newer"));
    assert_eq!(persistence::CURRENT_BOARD_FORMAT, plain_format, "unprotected boards keep the current write format");
}

/// The fabrication output for the fixture with an outline.
fn outputs(session: &Session) -> Vec<Output> {
    view(session).fabrication_outputs().unwrap()
}

fn file<'a>(outputs: &'a [Output], suffix: &str) -> Option<&'a str> {
    outputs.iter().find(|output| output.name.ends_with(suffix)).map(|output| output.contents.as_str())
}

/// Whether a mask file flashes an opening at the via.
fn opens(outputs: &[Output], suffix: &str) -> bool {
    file(outputs, suffix).unwrap().contains(&format!("Y-{VIA_Y_NM}D03*"))
}

/// Unspecified and covered vias get no mask opening; open vias get one on both faces and a
/// one-sided tent opens only the uncovered face. Unprotected boards write no schedule.
#[test]
fn mask_openings_follow_the_covered_faces() {
    let (mut session, via) = fixture();
    outline(&mut session);
    let unspecified = outputs(&session);
    assert!(!opens(&unspecified, "-Mask_Top.gbr") && !opens(&unspecified, "-Mask_Bottom.gbr"));
    assert!(file(&unspecified, "-Via-Protection.csv").is_none());
    for (protection, top, bottom) in [
        ("open", true, true),
        ("tented_top", false, true),
        ("tented_bottom", true, false),
        ("tented", false, false),
        ("plugged", false, false),
        ("filled", false, false),
        ("filled_capped", false, false),
    ] {
        set(&mut session, json!({"vias":[via],"protection":protection})).unwrap();
        let files = outputs(&session);
        assert_eq!((opens(&files, "-Mask_Top.gbr"), opens(&files, "-Mask_Bottom.gbr")), (top, bottom), "{protection}");
        assert_eq!(file(&files, "-Top.gbr"), file(&unspecified, "-Top.gbr"), "{protection}: copper is unchanged");
        assert_eq!(file(&files, "-PTH.drl"), file(&unspecified, "-PTH.drl"), "{protection}: drilling is unchanged");
    }
    set(&mut session, json!({"vias":[via],"protection":null})).unwrap();
    assert_eq!(outputs(&session), unspecified, "returning to unspecified restores the package");
}

/// The schedule lists filled vias by position, drill and IPC-4761 type, and the package review
/// accepts it only when each row matches a plated drill hit.
#[test]
fn fabrication_lists_filled_vias_and_review_checks_them() {
    let (mut session, _) = fixture();
    outline(&mut session);
    set(&mut session, json!({"board_default":true,"protection":"filled"})).unwrap();
    let files = outputs(&session);
    assert_eq!(
        file(&files, "-Via-Protection.csv").unwrap(),
        "x_mm,y_mm,drill_mm,diameter_mm,protection,ipc_4761_type\n0.000000,-20.000000,0.300,0.600,filled,VI\n"
    );
    Package::read(&zip(&files).unwrap()).unwrap();

    let mut moved = files.clone();
    let schedule = moved.iter_mut().find(|output| output.name.ends_with("-Via-Protection.csv")).unwrap();
    schedule.contents = schedule.contents.replace("0.000000,-20.000000", "1.000000,-20.000000");
    assert!(Package::read(&zip(&moved).unwrap()).unwrap_err().contains("absent from"));
    let mut mislabelled = files.clone();
    let schedule = mislabelled.iter_mut().find(|output| output.name.ends_with("-Via-Protection.csv")).unwrap();
    schedule.contents = schedule.contents.replace(",VI\n", ",VII\n");
    assert!(Package::read(&zip(&mislabelled).unwrap()).is_err());
}

/// Board clipboard formats do not carry protection: a copy follows the destination's default,
/// and clipboard text that names a protection is refused.
#[test]
fn clipboard_copies_drop_protection() {
    use crate::board::clipboard::{BoardFragment, BoardSelection};
    let (mut session, via) = fixture();
    set(&mut session, json!({"vias":[via],"protection":"plugged"})).unwrap();
    let selection = BoardSelection { vias: [via].into(), ..Default::default() };
    let fragment = BoardFragment::capture(session.project().unwrap(), &selection, false).unwrap();
    let text = fragment.to_text().unwrap();
    assert!(!text.contains("plugged"));
    let tampered = text.replacen("\"at\":", "\"protection\":\"plugged\",\"at\":", 1);
    assert!(BoardFragment::from_text(&tampered).is_err());
}

/// Cut refuses a via with its own protection, which the clipboard cannot carry, without changing
/// the board; Copy still drops it. A via that only follows the board default can be cut, because
/// pasting it back on the board restores the same effective protection.
#[test]
fn cut_refuses_vias_with_their_own_protection() {
    use crate::board::clipboard::{COPY, CUT};
    let (mut session, via) = fixture();
    set(&mut session, json!({"vias":[via],"protection":"plugged"})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let request = json!({"items":{"vias":[via]},"expected_revision":revision});
    assert!(session.execute(CUT, &request).unwrap_err().to_string().contains("via protection"));
    assert!(session.apply(CUT, &request).unwrap_err().to_string().contains("via protection"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    let copied = session.execute(COPY, &request).unwrap();
    assert!(!copied["clipboard"].as_str().unwrap().contains("plugged"));

    set(&mut session, json!({"vias":[via],"protection":null})).unwrap();
    set(&mut session, json!({"board_default":true,"protection":"plugged"})).unwrap();
    session.execute(CUT, &json!({"items":{"vias":[via]},"expected_revision":session.revision()})).unwrap();
    assert!(view(&session).vias().is_empty());
}

/// Two protected vias 400 nm apart, which a 0.001 mm schedule could not tell apart, are listed
/// as distinct rows at the plated drill file's exact-nanometre positions, and the package
/// review matches both rows to plated hits.
#[test]
fn fabrication_lists_nearby_vias_at_distinct_schedule_positions() {
    let (mut session, first) = fixture();
    outline(&mut session);
    let revision = session.revision();
    session
        .apply(
            ADD_VIA,
            &json!({"at":{"x_nm":400,"y_nm":VIA_Y_NM},"via_diameter_nm":600_000,"via_drill_nm":300_000,
            "expected_revision":revision}),
        )
        .unwrap();
    let second = view(&session).vias().iter().find(|via| via.id != first).unwrap().id;
    set(&mut session, json!({"board_default":true,"protection":"filled"})).unwrap();
    assert_ne!(first, second);
    let files = outputs(&session);
    assert_eq!(
        file(&files, "-Via-Protection.csv").unwrap(),
        "x_mm,y_mm,drill_mm,diameter_mm,protection,ipc_4761_type\n\
         0.000000,-20.000000,0.300,0.600,filled,VI\n\
         0.000400,-20.000000,0.300,0.600,filled,VI\n"
    );
    Package::read(&zip(&files).unwrap()).unwrap();
}

/// Reference intent rides above via protection in the format ladder: a board with both
/// round-trips at format 69, clearing only the intent preserves the protection and restores
/// the exact via-only bytes, and the pre-protection experimental encodings are refused by name.
#[test]
fn reference_intent_rides_above_via_protection_in_the_format_ladder() {
    let (mut session, via) = fixture();
    set(&mut session, json!({"vias":[via],"protection":"tented"})).unwrap();
    let protected = save(&session);
    let protected_text = board_text(&protected);

    // Add one plane default through the same setup command that carries the protection board.
    let before = session.snapshot().unwrap();
    let setup = json!(before.board_setup().unwrap());
    let layers = view(&session).setup().unwrap().layers().to_vec();
    let copper = layers.iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper).unwrap().id;
    let nets = session.project().unwrap().inspect_net_registry().unwrap();
    let net = Uuid::parse_str(nets["nets"][0]["id"].as_str().unwrap()).unwrap();
    session
        .apply(
            crate::SET_BOARD_SETUP,
            &json!({"board":board(&session),"setup":setup,"reference_intent":{"plane_defaults":[{"layer":copper,"net":net}]},
                "expected_revision":session.revision()}),
        )
        .unwrap();
    let both = save(&session);
    let shared: Value = serde_json::from_str(&board_text(&both)).unwrap();
    assert_eq!(shared["format"], "pcbcraft-board/72");
    assert_eq!(encode_documents(decode_documents(&both).unwrap()).unwrap(), both);

    // Clearing only the intent restores the exact protection-only bytes and format.
    let before = session.snapshot().unwrap();
    let setup = json!(before.board_setup().unwrap());
    session
        .apply(crate::SET_BOARD_SETUP, &json!({"board":board(&session),"setup":setup,"reference_intent":{},"expected_revision":session.revision()}))
        .unwrap();
    assert_eq!(board_text(&save(&session)), protected_text, "clearing intent restores the via-only bytes");

    // The pre-protection experiment wrote reference intent at format 68; refuse it by name.
    let path = test_board_path(&both);
    let edit = |documents: &Documents, change: &dyn Fn(&mut Value)| {
        let mut board: Value = serde_json::from_slice(&documents[&path]).unwrap();
        change(&mut board);
        let mut documents = documents.clone();
        documents.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        decode_documents(&documents)
    };
    assert!(
        edit(&both, &|board| board["format"] = json!("pcbcraft-board/68")).unwrap_err().contains("reference_intent requires board format 72"),
        "an old experimental 68 with intent names the collision"
    );
    // A format 73 header without an exact review is refused from below.
    assert!(
        edit(&both, &|board| board["format"] = json!("pcbcraft-board/73")).unwrap_err().contains("format 73 requires at least one exact review"),
        "format 73 requires lineage"
    );
}
