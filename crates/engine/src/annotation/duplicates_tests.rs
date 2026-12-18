//! Duplicate-reference opening and repair (`options.reset_duplicates`) tests.

use std::collections::BTreeMap;

use super::*;
use crate::{
    PLACE_RESISTOR, PLACE_SYMBOL, SET_SYMBOL_FIELDS,
    persistence::{ENTRY_POINT, decode_documents, decode_packed, encode_documents, encode_packed},
    sheets::CREATE_SHEET,
};

fn place(session: &mut Session, command: &str, mut params: Value) -> String {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
    session.project().unwrap().all_symbols().max_by_key(|unit| unit.ordinal).unwrap().id()
}

fn set_ref(session: &mut Session, symbol: &str, reference: &str, locked: bool, sheet: Uuid) {
    session
        .apply(
            SET_SYMBOL_FIELDS,
            &json!({"sheet":sheet,"symbol":symbol,"reference":reference,"value":"fixture","designator_locked":locked,"expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Simulate a two-branch Git merge in split project documents by setting the displayed
/// `reference` of named component ordinals in `project.json` without altering internal IDs
/// or `reference_number`s.
fn merge_duplicate_references(session: &Session, rewrites: &[(u64, &str)]) -> BTreeMap<String, Vec<u8>> {
    let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(docs.get(ENTRY_POINT).unwrap()).unwrap();
    for component in entry["components"].as_array_mut().unwrap() {
        let id = component["id"].as_u64().unwrap();
        if let Some(&(_, reference)) = rewrites.iter().find(|&&(target, _)| target == id) {
            component["reference"] = json!(reference);
        }
    }
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    docs
}

fn open_docs(docs: &BTreeMap<String, Vec<u8>>) -> Session {
    let project = decode_documents(docs).unwrap();
    let mut session = Session::default();
    session.open_snapshot(project);
    session
}

struct MergeFixture {
    session: Session,
    docs: BTreeMap<String, Vec<u8>>,
    sheet: Uuid,
    ids: [String; 4],
    ordinals: [u64; 4],
}

/// Build a two-branch merge fixture:
/// - `ids[0]`: `R1` (untouched non-duplicate)
/// - `ids[1]`: `R?` (untouched non-duplicate placeholder)
/// - `ids[2]`: `R5` at `x = 2mm` (lock controlled by `first_locked`)
/// - `ids[3]`: `R5` at `x = 6mm` (lock controlled by `second_locked`)
fn two_branch_merge_fixture(first_locked: bool, second_locked: bool) -> MergeFixture {
    let mut base = Session::default();
    base.apply("project.new", &json!({})).unwrap();
    let sheet = base.project().unwrap().sheet_target().id();
    let r1 = place(&mut base, PLACE_RESISTOR, json!({"sheet":sheet,"x_nm":0,"y_nm":0}));
    let pending = place(&mut base, PLACE_RESISTOR, json!({"sheet":sheet,"x_nm":1_000_000,"y_nm":0}));
    let first_r5 = place(&mut base, PLACE_RESISTOR, json!({"sheet":sheet,"x_nm":2_000_000,"y_nm":0}));
    let second_r5 = place(&mut base, PLACE_RESISTOR, json!({"sheet":sheet,"x_nm":6_000_000,"y_nm":0}));
    set_ref(&mut base, &r1, "R1", false, sheet);
    set_ref(&mut base, &pending, "R?", false, sheet);
    set_ref(&mut base, &first_r5, "R5", first_locked, sheet);
    set_ref(&mut base, &second_r5, "R6", second_locked, sheet);
    let ordinal_of = |sym: &str| base.project().unwrap().all_symbols().find(|unit| unit.id() == sym).unwrap().component;
    let ordinals = [ordinal_of(&r1), ordinal_of(&pending), ordinal_of(&first_r5), ordinal_of(&second_r5)];
    let ids = ordinals.map(|ordinal| format!("component-{ordinal}"));
    let docs = merge_duplicate_references(&base, &[(ordinals[3], "R5")]);
    MergeFixture { session: open_docs(&docs), docs, sheet, ids, ordinals }
}

/// A two-branch merge fixture with duplicate `R5` opens with the finding listed in both
/// `Project::duplicate_references()` and `Session::inspect()`, saves cleanly even before
/// repair, repairs only the second `R5` when `options.reset_duplicates` is true, undoes in
/// one step to identical bytes, and keeps the repaired state across save/reopen.
#[test]
fn duplicate_merge_opens_repairs_only_duplicate_undoes_and_round_trips() {
    let MergeFixture { mut session, docs: merged_docs, ids, .. } = two_branch_merge_fixture(false, false);
    assert_eq!(
        session.project().unwrap().duplicate_references(),
        vec![DuplicateReference { reference: "R5".into(), part_instances: vec![ids[2].clone(), ids[3].clone()] }]
    );
    assert_eq!(session.inspect()["project"]["duplicate_references"], json!([{"reference":"R5","part_instances":[ids[2], ids[3]]}]));

    // Saving a project while duplicates still exist is allowed and preserves the finding.
    let saved_with_dup = encode_packed(session.snapshot().unwrap()).unwrap();
    let reopened_with_dup = decode_packed(&saved_with_dup).unwrap().project;
    assert_eq!(reopened_with_dup.duplicate_references().len(), 1);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap().len(), merged_docs.len());

    // With options.reset_duplicates off (default), old behavior is unchanged: error reported,
    // duplicates left alone, and apply is refused.
    let default_preview = session.execute(PREVIEW, &json!({})).unwrap();
    assert_eq!(
        default_preview["annotation_preview"]["errors"],
        json!([{"code":"duplicate_reference","reference":"R5","part_instances":[ids[2], ids[3]]}])
    );
    assert!(matches!(
        session.apply(APPLY, &json!({"token":default_preview["token"]})),
        Err(CommandError::Unavailable(message)) if message.contains("resolve the annotation preview errors")
    ));

    // With options.reset_duplicates: true, only the second R5 is renamed; R1, R? and the first R5 stay.
    let before_bytes = encode_packed(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let preview = session.execute(PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    let rows = preview["annotation_preview"]["rows"].as_array().unwrap();
    let proposals: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|row| (row["part_instance"].as_str().unwrap(), row["current"].as_str().unwrap(), row["proposed"].as_str().unwrap()))
        .collect();
    assert_eq!(
        proposals,
        [(ids[0].as_str(), "R1", "R1"), (ids[1].as_str(), "R?", "R?"), (ids[2].as_str(), "R5", "R5"), (ids[3].as_str(), "R5", "R2")]
    );
    assert_eq!(session.revision(), rev);

    // Apply commits in one undo step and clears duplicate_references.
    assert_eq!(session.apply(APPLY, &json!({"token":preview["token"]})).unwrap(), rev + 1);
    let after: Vec<&str> = session.project().unwrap().components().map(|part| part.reference()).collect();
    assert_eq!(after, ["R1", "R?", "R5", "R2"]);
    assert!(session.project().unwrap().duplicate_references().is_empty());
    assert!(session.inspect()["project"].get("duplicate_references").is_none());

    // Save and reopen keeps the repaired result with no duplicates.
    let saved_repaired = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = open_docs(&saved_repaired);
    assert_eq!(reopened.project().unwrap().components().map(|p| p.reference()).collect::<Vec<_>>(), ["R1", "R?", "R5", "R2"]);
    assert!(reopened.project().unwrap().duplicate_references().is_empty());
    assert!(reopened.inspect()["project"].get("duplicate_references").is_none());

    // One undo restores exact pre-repair bytes and brings back the finding.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_packed(session.snapshot().unwrap()).unwrap(), before_bytes);
    assert_eq!(session.project().unwrap().duplicate_references().len(), 1);
}

/// Locked-vs-unlocked duplicate: the locked part keeps the reference even when it appears
/// later in the chosen annotation order, and the unlocked claimant gets the next free reference.
#[test]
fn reset_duplicates_keeps_locked_part_even_when_later_in_order() {
    let MergeFixture { mut session, ids, .. } = two_branch_merge_fixture(false, true);
    let preview = session.execute(PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    let rows = preview["annotation_preview"]["rows"].as_array().unwrap();
    let changed: Vec<(&str, &str, &str)> = rows
        .iter()
        .filter(|row| row["current"] != row["proposed"])
        .map(|row| (row["part_instance"].as_str().unwrap(), row["current"].as_str().unwrap(), row["proposed"].as_str().unwrap()))
        .collect();
    assert_eq!(changed, [(ids[2].as_str(), "R5", "R2")]);
    session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
    let after: Vec<(&str, bool)> = session.project().unwrap().components().map(|part| (part.reference(), part.designator_locked())).collect();
    assert_eq!(after, [("R1", false), ("R?", false), ("R2", false), ("R5", true)]);
}

/// Two locked parts sharing a reference report `duplicate_locked_reference` with all claimants
/// listed, leave the group unchanged, and block apply. Unlocking one part via `SET_SYMBOL_FIELDS`
/// (with unchanged reference) succeeds and then allows repair.
#[test]
fn reset_duplicates_reports_conflict_when_two_parts_are_locked_and_allows_unlock() {
    let MergeFixture { mut session, sheet, ids, ordinals, .. } = two_branch_merge_fixture(true, true);
    let preview = session.execute(PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    assert_eq!(
        preview["annotation_preview"]["errors"],
        json!([{"code":"duplicate_locked_reference","reference":"R5","part_instances":[ids[2], ids[3]]}])
    );
    let rows = preview["annotation_preview"]["rows"].as_array().unwrap();
    assert!(rows.iter().all(|row| row["current"] == row["proposed"]));
    assert!(matches!(
        session.apply(APPLY, &json!({"token":preview["token"]})),
        Err(CommandError::Unavailable(message)) if message.contains("resolve the annotation preview errors")
    ));

    // Trying to rename an unrelated part to R5 is still refused.
    let r1_symbol = session.project().unwrap().all_symbols().find(|u| u.component == ordinals[0]).unwrap().id();
    assert!(matches!(
        session.apply(
            SET_SYMBOL_FIELDS,
            &json!({"sheet":sheet,"symbol":r1_symbol,"reference":"R5","value":"fixture","expected_revision":session.revision()})
        ),
        Err(CommandError::InvalidParams(message)) if message.contains("another component is already R5")
    ));

    // Unlocking one locked R5 while keeping its reference text unchanged succeeds.
    let second_symbol = session.project().unwrap().all_symbols().find(|u| u.component == ordinals[3]).unwrap().id();
    set_ref(&mut session, &second_symbol, "R5", false, sheet);
    let preview = session.execute(PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
    let after: Vec<(&str, bool)> = session.project().unwrap().components().map(|part| (part.reference(), part.designator_locked())).collect();
    assert_eq!(after, [("R1", false), ("R?", false), ("R5", true), ("R2", false)]);
}

/// Combining `reset_duplicates: true` and `renumber_unlocked: true` is refused as `InvalidParams`.
#[test]
fn reset_duplicates_cannot_be_combined_with_renumber_unlocked() {
    let MergeFixture { mut session, .. } = two_branch_merge_fixture(false, false);
    assert!(matches!(
        session.execute(PREVIEW, &json!({"options":{"renumber_unlocked":true,"reset_duplicates":true}})),
        Err(CommandError::InvalidParams(message)) if message.contains("cannot be combined")
    ));
}

/// Multi-unit physical parts move together: one rename per part instance, never per unit,
/// and two units of the same physical part are never treated as a duplicate.
#[test]
fn reset_duplicates_keeps_multi_unit_part_units_together() {
    let mut base = Session::default();
    base.apply("project.new", &json!({})).unwrap();
    base.execute(
        "library.load_source",
        &json!({"source":"dup-fixture","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = base.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let first_sheet = base.project().unwrap().sheet_target().id();
    base.apply(CREATE_SHEET, &json!({"name":"Second","expected_revision":base.revision()})).unwrap();
    let second_sheet = base.project().unwrap().sheets().nth(1).unwrap().target.id();

    // Part 1: single-unit U1 on first sheet at x=0 (first in order, keeps U1).
    let single = place(
        &mut base,
        PLACE_SYMBOL,
        json!({"sheet":first_sheet,"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"unit":"a","x_nm":0,"y_nm":0}),
    );
    let single_part_ordinal = base.project().unwrap().all_symbols().find(|u| u.id() == single).unwrap().component;
    let single_part_id = format!("component-{single_part_ordinal}");
    // Part 2: multi-unit U2 with unit A on first sheet at x=6mm and unit B on second sheet.
    let multi_a = place(
        &mut base,
        PLACE_SYMBOL,
        json!({"sheet":first_sheet,"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"unit":"a","x_nm":6_000_000,"y_nm":0}),
    );
    let multi_part_ordinal = base.project().unwrap().all_symbols().find(|u| u.id() == multi_a).unwrap().component;
    let multi_part_id = format!("component-{multi_part_ordinal}");
    let multi_b = place(&mut base, crate::PLACE_UNIT, json!({"sheet":second_sheet,"component":multi_part_id,"unit":"b","x_nm":0,"y_nm":0}));
    set_ref(&mut base, &single, "U1", false, first_sheet);
    set_ref(&mut base, &multi_a, "U2", false, first_sheet);

    // Before merge: two units of Part 2 share U2, NOT a duplicate.
    assert!(base.project().unwrap().duplicate_references().is_empty());

    // Merge makes Part 2 also show "U1".
    let docs = merge_duplicate_references(&base, &[(multi_part_ordinal, "U1")]);
    let mut session = open_docs(&docs);
    assert_eq!(
        session.project().unwrap().duplicate_references(),
        vec![DuplicateReference { reference: "U1".into(), part_instances: vec![single_part_id, multi_part_id.clone()] }]
    );

    let preview = session.execute(PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    let rows = preview["annotation_preview"]["rows"].as_array().unwrap();
    // Exactly two rows (one per physical part), never one per unit.
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["proposed"], "U1");
    assert_eq!(rows[1]["part_instance"], multi_part_id);
    assert_eq!(rows[1]["proposed"], "U2");
    assert_eq!(rows[1]["sheets"], json!([first_sheet, second_sheet]));

    session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
    let after = session.project().unwrap();
    let ref_of = |symbol: &str| after.component(after.all_symbols().find(|u| u.id() == symbol).unwrap()).unwrap().reference();
    assert_eq!(ref_of(&single), "U1");
    assert_eq!(ref_of(&multi_a), "U2");
    assert_eq!(ref_of(&multi_b), "U2");
    assert!(after.duplicate_references().is_empty());
}

/// Stale-token refusal works identically for `reset_duplicates`: editing a part after preview
/// invalidates the token with `StaleRevision` and leaves the document untouched.
#[test]
fn reset_duplicates_refuses_stale_token() {
    let MergeFixture { mut session, sheet, ids, ordinals, .. } = two_branch_merge_fixture(false, false);
    let preview = session.execute(PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    let r1 = session.project().unwrap().all_symbols().find(|u| u.component == ordinals[0]).unwrap().id();
    set_ref(&mut session, &r1, "R9", false, sheet);
    let rev = session.revision();
    let before = encode_packed(session.snapshot().unwrap()).unwrap();
    let err = session.apply(APPLY, &json!({"token":preview["token"]})).unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::StaleRevision);
    assert_eq!(err.details(), json!({"current_revision":rev,"part_instances":[ids[0]]}));
    assert_eq!(encode_packed(session.snapshot().unwrap()).unwrap(), before);
}

/// Ordinary numbering and renumbering must flag duplicates wholly outside the sheet or
/// selection before Apply, without adding the other parts to the proposal.
#[test]
fn scoped_renames_report_outside_duplicates_before_apply() {
    let mut base = Session::default();
    base.apply("project.new", &json!({})).unwrap();
    let first = base.project().unwrap().sheet_target().id();
    base.apply(CREATE_SHEET, &json!({"name":"Second","expected_revision":base.revision()})).unwrap();
    let second = base.project().unwrap().sheets().nth(1).unwrap().target.id();
    let a = place(&mut base, PLACE_RESISTOR, json!({"sheet":first,"x_nm":0,"y_nm":0}));
    let b = place(&mut base, PLACE_RESISTOR, json!({"sheet":first,"x_nm":4_000_000,"y_nm":0}));
    let selected = place(&mut base, PLACE_RESISTOR, json!({"sheet":second,"x_nm":0,"y_nm":0}));
    let project = base.project().unwrap();
    let [a, b, selected] = [a, b, selected].map(|sym| project.all_symbols().find(|u| u.id() == sym).unwrap().component);
    let claimants = [a, b].map(|id| project.components[&id].id());
    let target = project.components[&selected].id();
    for (current, renumber) in [("R?", false), ("R7", true)] {
        let mut session = open_docs(&merge_duplicate_references(&base, &[(a, "R5"), (b, "R5"), (selected, current)]));
        let revision = session.revision();
        for mut params in [json!({"sheet":second}), json!({"part_instances":[target]})] {
            if renumber {
                params["options"] = json!({"renumber_unlocked":true});
            }
            let preview = session.execute(PREVIEW, &params).unwrap();
            let review = &preview["annotation_preview"];
            assert_eq!(review["errors"], json!([{"code":"duplicate_reference","reference":"R5","part_instances":claimants}]));
            let rows = review["rows"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["part_instance"], target);
            assert_eq!(rows[0]["current"], current);
            assert_eq!(rows[0]["proposed"], "R1");
            assert!(matches!(
                session.apply(APPLY, &json!({"token":preview["token"]})),
                Err(CommandError::Unavailable(message)) if message.contains("resolve the annotation preview errors")
            ));
            assert_eq!(session.revision(), revision);
        }
    }
}

/// A scoped no-op still consumes its token without publishing, even when renumbering
/// considered an eligible part but allocated its original number.
#[test]
fn outside_duplicates_do_not_block_a_no_op_without_reset() {
    let MergeFixture { mut session, ids, .. } = two_branch_merge_fixture(false, false);
    let revision = session.revision();
    for renumber in [false, true] {
        let params = json!({"part_instances":[ids[0]],"options":{"renumber_unlocked":renumber}});
        let preview = session.execute(PREVIEW, &params).unwrap();
        let review = &preview["annotation_preview"];
        assert_eq!(review["errors"], json!([]));
        assert_eq!(review["rows"][0]["proposed"], "R1");
        let apply = json!({"token":preview["token"]});
        assert_eq!(session.apply(APPLY, &apply).unwrap(), revision);
        assert!(matches!(session.apply(APPLY, &apply), Err(CommandError::Unavailable(_))));
    }
}

/// `options.order`, `options.sheets` (`start`/`suffix`) and `annotate.apply`'s refusal of
/// proposals that would leave an unrepaired duplicate on another sheet.
#[test]
fn reset_duplicates_respects_order_sheet_numbering_and_refuses_leaving_duplicates() {
    let mut base = Session::default();
    base.apply("project.new", &json!({})).unwrap();
    let first = base.project().unwrap().sheet_target().id();
    base.apply(CREATE_SHEET, &json!({"name":"Second","expected_revision":base.revision()})).unwrap();
    let second = base.project().unwrap().sheets().nth(1).unwrap().target.id();

    // Sheet 1: two resistors R5 at (0, 10mm) and (0, 0) so order decides winner.
    let s1_low = place(&mut base, PLACE_RESISTOR, json!({"sheet":first,"x_nm":0,"y_nm":10_000_000}));
    let s1_high = place(&mut base, PLACE_RESISTOR, json!({"sheet":first,"x_nm":0,"y_nm":0}));
    // Sheet 2: two capacitors C5.
    let s2_a = place(&mut base, PLACE_SYMBOL, json!({"sheet":second,"definition":"capacitor","x_nm":0,"y_nm":0}));
    let s2_b = place(&mut base, PLACE_SYMBOL, json!({"sheet":second,"definition":"capacitor","x_nm":4_000_000,"y_nm":0}));
    set_ref(&mut base, &s1_low, "R5", false, first);
    set_ref(&mut base, &s1_high, "R6", false, first);
    set_ref(&mut base, &s2_a, "C5", false, second);
    set_ref(&mut base, &s2_b, "C6", false, second);

    let ord_of = |sym: &str| base.project().unwrap().all_symbols().find(|u| u.id() == sym).unwrap().component;
    let docs = merge_duplicate_references(&base, &[(ord_of(&s1_high), "R5"), (ord_of(&s2_b), "C5")]);
    let mut session = open_docs(&docs);

    // Scoped repair on Sheet 2 alone would leave Sheet 1's duplicate R5 -> apply must refuse!
    let scoped = session.execute(PREVIEW, &json!({"sheet":second,"options":{"reset_duplicates":true}})).unwrap();
    let review = &scoped["annotation_preview"];
    let claimants = [&s1_low, &s1_high].map(|sym| base.project().unwrap().components[&ord_of(sym)].id());
    assert_eq!(review["errors"], json!([{"code":"duplicate_reference","reference":"R5","part_instances":claimants}]));
    let rows = review["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["sheet"] == json!(second) && row["current"] == "C5"));
    assert_eq!(rows.iter().filter(|row| row["proposed"] == "C1").count(), 1);
    let revision = session.revision();
    assert!(matches!(
        session.apply(APPLY, &json!({"token":scoped["token"]})),
        Err(CommandError::Unavailable(message)) if message.contains("resolve the annotation preview errors")
    ));
    assert_eq!(session.revision(), revision);

    // Project-wide repair with `across_then_up` makes s1_low (larger Y) come BEFORE s1_high,
    // and applies Sheet 2's custom start/suffix to the renamed capacitor.
    let preview = session
        .execute(
            PREVIEW,
            &json!({"options":{
                "reset_duplicates":true,
                "order":"across_then_up",
                "sheets":{(second.to_string()):{"start":200,"suffix":"_S2"}}
            }}),
        )
        .unwrap();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
    let after = session.project().unwrap();
    let ref_of = |sym: &str| after.component(after.all_symbols().find(|u| u.id() == sym).unwrap()).unwrap().reference();
    assert_eq!(ref_of(&s1_low), "R5");
    assert_eq!(ref_of(&s1_high), "R1");
    assert_eq!(ref_of(&s2_a), "C5");
    assert_eq!(ref_of(&s2_b), "C200_S2");
    assert!(after.duplicate_references().is_empty());
}

/// Only the same-displayed-reference check is relaxed on open; every other decode refusal
/// (such as duplicate `reference_number`, invalid reference syntax, or duplicate component ID)
/// still rejects the file.
#[test]
fn open_still_refuses_other_decode_faults() {
    let mut base = Session::default();
    base.apply("project.new", &json!({})).unwrap();
    let sheet = base.project().unwrap().sheet_target().id();
    place(&mut base, PLACE_RESISTOR, json!({"sheet":sheet,"x_nm":0,"y_nm":0}));
    place(&mut base, PLACE_RESISTOR, json!({"sheet":sheet,"x_nm":4_000_000,"y_nm":0}));
    let base_docs = encode_documents(base.snapshot().unwrap()).unwrap();

    // Duplicate reference_number is still refused.
    let mut dup_num = base_docs.clone();
    let mut entry: Value = serde_json::from_slice(&dup_num[ENTRY_POINT]).unwrap();
    entry["components"][1]["reference_number"] = entry["components"][0]["reference_number"].clone();
    dup_num.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    assert!(decode_documents(&dup_num).unwrap_err().contains("reference number"));

    // Invalid displayed reference text is still refused.
    let mut bad_ref = base_docs.clone();
    let mut entry: Value = serde_json::from_slice(&bad_ref[ENTRY_POINT]).unwrap();
    entry["components"][1]["reference"] = json!("R 5");
    bad_ref.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    assert!(decode_documents(&bad_ref).is_err());

    // Duplicate component ID is still refused.
    let mut dup_id = base_docs;
    let mut entry: Value = serde_json::from_slice(&dup_id[ENTRY_POINT]).unwrap();
    entry["components"][1]["id"] = entry["components"][0]["id"].clone();
    dup_id.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    assert!(decode_documents(&dup_id).is_err());
}

/// A real two-branch merge where one branch renames an existing part to `R5` (keeping its
/// original `reference_number`) while another branch adds a new resistor that allocates `R5`
/// (`reference_number = 5`): the merged split documents keep distinct `(prefix, reference_number)`
/// pairs, open with the duplicate finding, and repair cleanly with `options.reset_duplicates`.
#[test]
fn true_two_branch_merge_rename_and_add_opens_with_duplicate_and_repairs() {
    let mut base = Session::default();
    base.apply("project.new", &json!({})).unwrap();
    let sheet = base.project().unwrap().sheet_target().id();
    let mut symbols = Vec::new();
    for i in 0..4_i64 {
        symbols.push(place(&mut base, PLACE_RESISTOR, json!({"sheet":sheet,"x_nm":i * 4_000_000,"y_nm":0})));
    }
    let base_docs = encode_documents(base.snapshot().unwrap()).unwrap();

    // Branch A: rename existing R1 (reference_number 1) to R5.
    let mut branch_a = open_docs(&base_docs);
    let renamed_ordinal = branch_a.project().unwrap().all_symbols().find(|u| u.id() == symbols[0]).unwrap().component;
    set_ref(&mut branch_a, &symbols[0], "R5", false, sheet);
    let docs_a = encode_documents(branch_a.snapshot().unwrap()).unwrap();
    let entry_a: Value = serde_json::from_slice(&docs_a[ENTRY_POINT]).unwrap();
    let renamed_component = entry_a["components"].as_array().unwrap().iter().find(|c| c["id"].as_u64() == Some(renamed_ordinal)).unwrap().clone();
    assert_eq!(renamed_component["reference"], json!("R5"));
    assert_eq!(renamed_component["reference_number"], json!(1));

    // Branch B: add a fifth resistor, which allocates reference_number 5 and displayed reference R5.
    let mut branch_b = open_docs(&base_docs);
    let added_symbol = place(&mut branch_b, PLACE_RESISTOR, json!({"sheet":sheet,"x_nm":16_000_000,"y_nm":0}));
    let added_ordinal = branch_b.project().unwrap().all_symbols().find(|u| u.id() == added_symbol).unwrap().component;
    let mut merged = encode_documents(branch_b.snapshot().unwrap()).unwrap();
    let mut entry_b: Value = serde_json::from_slice(&merged[ENTRY_POINT]).unwrap();
    let added_component = entry_b["components"].as_array().unwrap().iter().find(|c| c["id"].as_u64() == Some(added_ordinal)).unwrap();
    assert_eq!(added_component["reference"], json!("R5"));
    assert_eq!(added_component["reference_number"], json!(5));

    // Merge Branch A's renamed component record into Branch B's split documents.
    *entry_b["components"].as_array_mut().unwrap().iter_mut().find(|c| c["id"].as_u64() == Some(renamed_ordinal)).unwrap() = renamed_component;
    merged.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry_b).unwrap());

    // Merged project opens with R5 reported as a duplicate and repairs only the later R5.
    let mut session = open_docs(&merged);
    let renamed_id = format!("component-{renamed_ordinal}");
    let added_id = format!("component-{added_ordinal}");
    assert_eq!(
        session.project().unwrap().duplicate_references(),
        vec![DuplicateReference { reference: "R5".into(), part_instances: vec![renamed_id, added_id] }]
    );

    let preview = session.execute(PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
    let after = session.project().unwrap();
    assert!(after.duplicate_references().is_empty());
    assert_eq!(after.components.get(&renamed_ordinal).unwrap().reference(), "R5");
    assert_eq!(after.components.get(&added_ordinal).unwrap().reference(), "R1");
}

/// `part.set_fields` allows saving edits to a duplicate part when its own displayed reference is
/// submitted unchanged, while still refusing to rename another part to a reference already in use.
#[test]
fn part_set_fields_allows_unchanged_duplicate_reference_and_refuses_new_duplicate() {
    let MergeFixture { mut session, ids, ordinals, .. } = two_branch_merge_fixture(false, false);

    // Submitting the duplicate part's own unchanged reference alongside a value edit succeeds.
    let rev = session.revision();
    let reply = session
        .execute(crate::part_instances::SET_FIELDS, &json!({"edits":[{"component":ids[2],"reference":"R5","value":"4.7k"}],"expected_revision":rev}))
        .unwrap();
    assert_eq!(reply["changes"], json!([{"component":ids[2],"reference":"R5","field":"value","old":"fixture","new":"4.7k"}]));
    assert_eq!(session.project().unwrap().components.get(&ordinals[2]).unwrap().value(), "4.7k");
    assert_eq!(session.project().unwrap().duplicate_references().len(), 1);

    // Renaming an unrelated part (R1) to R5 is still refused.
    let rev = session.revision();
    assert!(matches!(
        session.execute(
            crate::part_instances::SET_FIELDS,
            &json!({"edits":[{"component":ids[0],"reference":"R5"}],"expected_revision":rev}),
        ),
        Err(CommandError::InvalidParams(message)) if message.contains("another component is already R5")
    ));
}
