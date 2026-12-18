use super::*;

/// Right-click the Parts Library row `label` and pick Add to comparison from its context menu.
fn add_to_comparison(h: &mut Harness<'_, PcbApp>, label: &str) {
    h.get_by_label(label).click_secondary();
    h.run();
    click(h, "Add to comparison");
}

/// Show the orderable parts of the synthetic capacitor library in the Items table.
#[allow(clippy::unwrap_used)]
fn capacitors() -> Harness<'static, PcbApp> {
    let mut h = fixture(1800.);
    crate::parts_browser::tests::load_capacitors(&mut h.state_mut().session);
    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.source = Some("compare-fixture".into());
    state.kind = kind_index(Kind::ManufacturerPart);
    h.run();
    h
}

/// Add to comparison on two Parts Library rows opens the Comparison tab beside the items with
/// the shared specs marked Same or Different. The Results tab shows the items again and keeps
/// the pair; Close comparison clears it, and a missing value stays Unknown.
#[test]
#[allow(clippy::unwrap_used)]
fn library_row_menu_compares_two_parts_in_a_tab() {
    let mut h = capacitors();
    let before = h.state().session.inspect();
    add_to_comparison(&mut h, "Orderable part compare-fixture/cap-50v r1");
    assert!(h.query_by_label("Close comparison").is_none(), "one pick does not open the comparison");
    add_to_comparison(&mut h, "Orderable part compare-fixture/cap-16v r1");
    h.get_by_label("Capacitance · 100 nF · 100 nF · Same");
    h.get_by_label("Voltage rating · 50 V · 16 V · Different");
    click(&mut h, "Results");
    h.get_by_label("Orderable part compare-fixture/cap-unrated r1");
    assert_eq!(h.state().views.active.library.as_ref().unwrap().compare.picks.len(), 2, "the Results tab keeps the pair");
    click(&mut h, "Comparison");
    click(&mut h, "Close comparison");
    add_to_comparison(&mut h, "Orderable part compare-fixture/cap-50v r1");
    add_to_comparison(&mut h, "Orderable part compare-fixture/cap-unrated r1");
    h.get_by_label("Voltage rating · 50 V · Unknown · Unknown");
    assert_eq!(h.state().session.inspect(), before, "comparing leaves the project unchanged");
}
