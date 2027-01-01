//! Waiving a design check finding from the DRC card, by name as a live client does.
use super::{assembly_export::live_click, board_tracks::routable, *};
use pcbcraft_engine::persistence::encode_documents;

/// Let the checker finish through ordinary frames.
fn finish(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..1000 {
        h.step();
        if !h.state().views.active.board.drc.pending() {
            h.run();
            return;
        }
    }
    panic!("checker did not complete");
}

fn counts(h: &Harness<'_, PcbApp>) -> (usize, usize, usize) {
    let report = h.state().views.active.board.drc.report().unwrap();
    (report.total, report.waived.len(), report.stale_waivers.len())
}

/// Waive asks for a reason, moves the finding to the waived list and checks again. Removing the
/// waiver counts it again, each in one Undo step; Cancel changes nothing.
#[test]
fn a_finding_is_waived_with_a_reason_and_restored() {
    // This board has an unrouted connection and no outline.
    let mut h = routable();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    click_tab(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish(&mut h);
    let view = h.state().views.active.id().0;
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let (total, ..) = counts(&h);
    let report = h.state().views.active.board.drc.report().unwrap();
    let index = report.violations.iter().position(|finding| finding.can_be_waived()).expect("the fixture has a finding to waive");
    let blocked = report.violations.iter().position(|finding| !finding.can_be_waived()).expect("the fixture has no outline");

    live_click(&mut h, &format!("board_drc:{view}:finding:{blocked}"));
    assert!(h.query_by_label("Waive…").is_none(), "a missing outline cannot be waived");
    live_click(&mut h, &format!("board_drc:{view}:finding:{index}"));
    assert!(fully_visible(&h, "Waive…"), "clicking a finding keeps its Waive button in view");
    let row = h.state().views.active.board.drc.report().unwrap().violations[index].message.clone();
    let row = format!("Unconnected · {row}");
    assert!(fully_visible(&h, &row), "the clicked finding stays in view beside its button");
    live_click(&mut h, &format!("board_drc:{view}:waive"));
    assert!(h.get_by_label("Waive").accesskit_node().is_disabled(), "a reason is required");
    live_click(&mut h, "dialog:waive_finding:cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    live_click(&mut h, &format!("board_drc:{view}:waive"));
    h.event(egui::Event::Text("Wired by hand".into()));
    h.run();
    live_click(&mut h, "dialog:waive_finding:waive");
    finish(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    assert_eq!(counts(&h), (total - 1, 1, 0));
    assert!(h.query_by_label_contains("Wired by hand").is_some());
    assert!(h.query_by_label_contains(", 1 waived").is_some(), "the status bar says so too");
    let waived = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_ne!(waived, before);

    let waiver = h.state().views.active.board.drc.report().unwrap().waived[0].waiver;
    live_click(&mut h, &format!("board_drc:{view}:waived:{waiver}"));
    assert!(fully_visible(&h, "Remove waiver"), "clicking a waived finding keeps its Remove button in view");
    live_click(&mut h, &format!("board_drc:{view}:remove_waiver"));
    finish(&mut h);
    assert_eq!(counts(&h), (total, 0, 0));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), waived, "the first Undo restores the waiver");
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "the second Undo takes it away");
}
