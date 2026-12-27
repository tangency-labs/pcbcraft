use super::*;
use crate::{
    Session,
    persistence::{ENTRY_POINT, decode, decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::{Value, json};

/// Retain a production-encoded project/14 snapshot to exercise migration from the current layout.
fn legacy_folder() -> Arc<Project> {
    let p = decode(include_bytes!("../../../app/tests/fixtures/two-resistors.pc")).unwrap();
    Arc::new(p.with_board_folders(".").unwrap())
}

/// Apply a shared revision-checked command, naming sheet and board targets in each test.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    if !matches!(command, "project.new" | "edit.undo" | "edit.redo") {
        params["expected_revision"] = json!(s.revision());
    }
    s.apply(command, &params).unwrap();
}

/// A local pair and a global pair use identical geometry, but only the latter bridges uses.
#[test]
fn repeated_channel_resolves_designators_paths_and_electrical_scope() {
    let mut s = Session::default();
    apply(&mut s, "project.new", json!({}));
    let root = s.project().unwrap().sheet_target();
    for x in [0, 20_000_000] {
        apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
        let pins = s.project().unwrap().symbols().last().unwrap().terminals();
        for (pin, name, style) in [(pins[0], "SIGNAL", "local"), (pins[1], "VCC", "global")] {
            let at = s.project().unwrap().terminal_position(pin).unwrap();
            apply(&mut s, crate::net_labels::ADD, json!({"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
    }
    let p = s.project().unwrap();
    let before = p.sheet_instances();
    let mut records = p.repeat_sheet(root, 3).unwrap();
    assert_eq!(records.circuit_uses.len(), 3);
    assert_eq!(records.sheet_occurrences.len(), 3);
    assert!(records.sheet_occurrences.contains(&before.sheet_occurrences[0]));
    let resolved = p.instance_netlist(&records).unwrap();
    assert_eq!(resolved.components.iter().map(|c| c.reference.as_str()).collect::<Vec<_>>(), ["R1", "R2", "R3", "R4", "R5", "R6"]);
    let paths: BTreeSet<_> = resolved.components.iter().map(|c| c.units[0].occurrence.clone()).collect();
    assert_eq!(paths, records.sheet_occurrences.iter().map(|o| vec![o.id]).collect());
    assert!(resolved.components.iter().all(|c| c.units[0].sheet == root.id()));
    assert_eq!(resolved.nets.len(), 4);
    let locals: Vec<_> = resolved.nets.iter().filter(|n| n.name == "SIGNAL").collect();
    assert_eq!(locals.len(), 3);
    for (index, local) in locals.iter().enumerate() {
        assert_eq!(local.terminals.len(), 2);
        assert_eq!(local.terminals[0].part, resolved.components[index * 2].id);
        assert_eq!(local.terminals[1].part, resolved.components[index * 2 + 1].id);
    }
    assert_eq!(resolved.nets.iter().find(|n| n.name == "VCC").unwrap().terminals.len(), 6);
    records.component_instances.reverse();
    records.sheet_occurrences.reverse();
    records.circuit_uses.reverse();
    let restored: Instances = serde_json::from_slice(&serde_json::to_vec(&records).unwrap()).unwrap();
    assert_eq!(p.instance_netlist(&restored).unwrap(), resolved);
    assert_eq!(p.sheet_instances(), before);
    assert!(p.board_target().is_none());
    let mut invalid = restored.clone();
    invalid.component_instances.pop();
    assert!(p.instance_netlist(&invalid).is_err());
    invalid = restored.clone();
    invalid.component_instances[0].id = invalid.component_instances[1].id;
    assert!(p.instance_netlist(&invalid).is_err());
    invalid = restored;
    invalid.sheet_occurrences[0].circuit_use = invalid.sheet_occurrences[1].circuit_use;
    assert!(p.instance_netlist(&invalid).is_err());
}

/// An unrelated flat root remains single-use; its terminals and IDs are not replicated.
#[test]
fn repeated_channel_extracts_only_a_closed_root_and_checks_limits() {
    let mut s = Session::default();
    apply(&mut s, "project.new", json!({"create_board":true}));
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Other"}));
    let other = s.project().unwrap().sheets().nth(1).unwrap().target;
    for sheet in [root, other] {
        apply(&mut s, crate::PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":0,"y_nm":0}));
    }
    let p = s.project().unwrap();
    let records = p.repeat_sheet(root, 2).unwrap();
    assert!(records.sheet_occurrences.contains(&p.sheet_occurrence(other).unwrap()));
    let resolved = p.instance_netlist(&records).unwrap();
    assert_eq!(resolved.components.len(), 3);
    assert_eq!(resolved.unconnected.len(), 6);
    assert_eq!(resolved.components[1], p.netlist().unwrap().netlist.components[1]);
    for count in [0, 1, crate::sheets::MAX_SHEETS, usize::MAX] {
        assert!(p.repeat_sheet(root, count).is_err());
    }
    assert!(p.repeat_sheet(root, crate::sheets::MAX_SHEETS - 1).is_ok());
    apply(&mut s, crate::hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Child","x_nm":40_000_000,"y_nm":0}));
    let p = s.project().unwrap();
    assert!(p.repeat_sheet(root, 2).is_err());
    assert!(p.instance_netlist(&records).is_err());
}

/// One resistor per local label name on the first sheet; every second pin joins global VCC.
fn channel_session(locals: &[&str]) -> Session {
    let mut s = Session::default();
    apply(&mut s, "project.new", json!({}));
    for (index, local) in (0_i64..).zip(locals) {
        let x = index * 20_000_000;
        apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
        let pins = s.project().unwrap().symbols().last().unwrap().terminals();
        for (pin, name, style) in [(pins[0], *local, "local"), (pins[1], "VCC", "global")] {
            let at = s.project().unwrap().terminal_position(pin).unwrap();
            apply(&mut s, crate::net_labels::ADD, json!({"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
    }
    s
}

/// Sparse value overrides survive renames, row reordering and shared default edits, while
/// clearing restores the current default and invalid values are rejected.
#[test]
fn channel_overrides_follow_identity_and_reset_to_the_current_default() {
    let mut s = channel_session(&["SIGNAL"]);
    let p = s.project().unwrap();
    let plain = p.repeat_sheet(p.sheet_target(), 3).unwrap();
    let encoded = serde_json::to_value(&plain).unwrap();
    assert!(encoded["component_instances"].as_array().unwrap().iter().all(|row| row.get("overrides").is_none()));
    assert_eq!(serde_json::from_value::<Instances>(encoded).unwrap(), plain);
    let [first, second, third] = &plain.component_instances[..] else { panic!() };
    let definition = first.definition;
    let original = p.instance_properties(&plain, first.circuit_use, definition).unwrap();
    let mut choices = original.overrides;
    choices.value = Some(original.default.value().to_owned());
    let pinned = p.with_instance_overrides(&plain, first.circuit_use, definition, choices.clone()).unwrap();
    assert_ne!(pinned, plain);
    choices.value = Some("47k".into());
    let edited = p.with_instance_overrides(&pinned, second.circuit_use, definition, choices.clone()).unwrap();
    assert!(p.with_instance_overrides(&edited, Uuid::nil(), definition, choices.clone()).is_err());
    assert!(p.with_instance_overrides(&edited, second.circuit_use, u64::MAX, choices.clone()).is_err());
    let naming = scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "_");
    let mut renamed = p.rename_channels(&edited, Some(naming)).unwrap().records;
    renamed.component_instances.reverse();
    let restored: Instances = serde_json::from_slice(&serde_json::to_vec(&renamed).unwrap()).unwrap();
    let before = p.instance_netlist(&restored).unwrap();
    assert_eq!(before.components[1].value, "47k");
    assert_eq!(before.components[2].value, original.default.value());
    apply(&mut s, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":original.default.id(),"value":"22k"}]}));
    let p = s.project().unwrap();
    let after = p.instance_netlist(&restored).unwrap();
    assert_eq!(before.nets, after.nets);
    assert_eq!(after.components[0].value, original.default.value());
    assert_eq!(after.components[1].value, "47k");
    assert_eq!(after.components[2].value, "22k");
    let inspected = p.instance_properties(&restored, second.circuit_use, definition).unwrap();
    assert_eq!(inspected.default.value(), "22k");
    assert_eq!(inspected.overrides, choices);
    assert_eq!(inspected.resolved.id(), after.components[1].id);
    assert_eq!(inspected.resolved.value(), "47k");
    assert_eq!(p.instance_properties(&restored, third.circuit_use, definition).unwrap().overrides, InstanceOverrides::default());
    let reset = p.with_instance_overrides(&restored, second.circuit_use, definition, InstanceOverrides::default()).unwrap();
    assert_eq!(p.instance_netlist(&reset).unwrap().components[1].value, "22k");
    assert_eq!(p.instance_netlist(&restored).unwrap(), after);
    for invalid in ["", "bad\nvalue", &"x".repeat(65)] {
        choices.value = Some(invalid.into());
        assert!(p.with_instance_overrides(&reset, second.circuit_use, definition, choices.clone()).is_err());
    }
    let mut invalid = reset;
    invalid.component_instances[0].overrides = choices;
    assert!(p.instance_netlist(&invalid).unwrap_err().contains(&format!("component-{}", third.id)));
}

/// Power symbols define electrical net connectivity and refuse value overrides on both
/// editing and netlist/inspection resolution while still allowing stale overrides to reset.
#[test]
fn channel_overrides_reject_power_symbols() {
    let mut s = channel_session(&["SIGNAL"]);
    let symbol = s.libraries.symbol("power", "gnd", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&symbol).unwrap();
    apply(
        &mut s,
        crate::PLACE_SYMBOL,
        json!({"library":"power","definition":"gnd","definition_revision":1,"definition_digest":digest,"value":"VCC","x_nm":20_000_000,"y_nm":0}),
    );
    let p = s.project().unwrap();
    let records = p.repeat_sheet(p.sheet_target(), 2).unwrap();
    let power_rows: Vec<_> =
        records.component_instances.iter().filter(|row| p.components[&row.definition].definition.power_terminal().is_some()).collect();
    assert_eq!(power_rows.len(), 2);
    let resistor_row = records.component_instances.iter().find(|row| p.components[&row.definition].definition.power_terminal().is_none()).unwrap();
    let mut override_value = InstanceOverrides::default();
    override_value.value = Some("GND".into());
    for row in &power_rows {
        assert_eq!(p.instance_properties(&records, row.circuit_use, row.definition).unwrap().resolved.value(), "VCC");
        let error = p.with_instance_overrides(&records, row.circuit_use, row.definition, override_value.clone()).unwrap_err();
        assert!(error.contains("Power symbols"), "{error}");
    }
    let added = power_rows[1];
    let mut tampered = records.clone();
    tampered.component_instances.iter_mut().find(|row| row.id == added.id).unwrap().overrides = override_value;
    assert!(p.instance_netlist(&tampered).unwrap_err().contains("Power symbols"));
    assert!(p.instance_properties(&tampered, added.circuit_use, added.definition).unwrap_err().contains("Power symbols"));
    assert_eq!(p.instance_properties(&tampered, resistor_row.circuit_use, resistor_row.definition).unwrap().resolved.ordinal, resistor_row.id);
    let recovered = p.with_instance_overrides(&tampered, added.circuit_use, added.definition, InstanceOverrides::default()).unwrap();
    let netlist = p.instance_netlist(&recovered).unwrap();
    assert!(netlist.components.iter().filter(|c| c.kind == crate::netlist::ComponentKind::Power).all(|c| c.value == "VCC"));
}

/// A scheme with the given designators, label and separator.
fn scheme(designators: DesignatorScheme, label: ChannelLabel, separator: &str) -> ChannelNaming {
    ChannelNaming { designators, label, separator: separator.into() }
}

/// Displayed designators of a resolved model in part ID order.
fn references(netlist: &crate::netlist::Netlist) -> Vec<&str> {
    netlist.components.iter().map(|c| c.reference.as_str()).collect()
}

/// Net display names of a resolved model in netlist order.
fn net_names(netlist: &crate::netlist::Netlist) -> Vec<&str> {
    netlist.nets.iter().map(|n| n.name.as_str()).collect()
}

/// Labels count from the original channel; letters continue past Z as in a spreadsheet.
#[test]
fn channel_labels_render_numeric_alpha_and_prefixed_indices() {
    let alpha = scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "_");
    let pairs = [(1, "A"), (2, "B"), (26, "Z"), (27, "AA"), (52, "AZ"), (53, "BA"), (64, "BL"), (702, "ZZ"), (703, "AAA")];
    for (index, label) in pairs {
        assert_eq!(alpha.label(index), label);
    }
    assert_eq!(scheme(DesignatorScheme::Suffix, ChannelLabel::Numeric, "_").label(12), "12");
    let prefixed = scheme(DesignatorScheme::Suffix, ChannelLabel::Prefixed { prefix: "NTC".into() }, "_");
    assert_eq!(prefixed.suffixed("R1", 3), "R1_NTC3");
    assert_eq!(scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "").suffixed("SIGNAL", 2), "SIGNALB");
    let encoded = serde_json::to_value(scheme(DesignatorScheme::Block { step: 100 }, ChannelLabel::Prefixed { prefix: "CH".into() }, "-")).unwrap();
    assert_eq!(encoded, json!({"designators":{"kind":"block","step":100},"label":{"kind":"prefixed","prefix":"CH"},"separator":"-"}));
    assert_eq!(serde_json::from_value::<ChannelNaming>(encoded.clone()).unwrap().label(2), "CH2");
    let mut extra = encoded;
    extra["unknown"] = json!(true);
    assert!(serde_json::from_value::<ChannelNaming>(extra).is_err());
    for invalid in [
        scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, " "),
        scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "_____"),
        scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "\t"),
        scheme(DesignatorScheme::Suffix, ChannelLabel::Prefixed { prefix: String::new() }, "_"),
        scheme(DesignatorScheme::Suffix, ChannelLabel::Prefixed { prefix: "C H".into() }, "_"),
        scheme(DesignatorScheme::Suffix, ChannelLabel::Prefixed { prefix: "X".repeat(17) }, "_"),
        scheme(DesignatorScheme::Block { step: 0 }, ChannelLabel::Alpha, "_"),
        scheme(DesignatorScheme::Block { step: crate::MAX_REFERENCE_NUMBER + 1 }, ChannelLabel::Alpha, "_"),
    ] {
        assert!(invalid.check().is_err(), "{invalid:?}");
    }
    assert!(scheme(DesignatorScheme::NextFree, ChannelLabel::Numeric, "").check().is_ok());
}

/// The suffix scheme gives R1_NTC3-style designators and channel-suffixed local nets, while
/// the original channel, the shared global net and the reorder/round-trip contract stay.
#[test]
fn channel_suffix_scheme_names_designators_and_local_nets() {
    let s = channel_session(&["SIGNAL", "SIGNAL"]);
    let p = s.project().unwrap();
    let root = p.sheet_target();
    let before = p.sheet_instances();
    let naming = scheme(DesignatorScheme::Suffix, ChannelLabel::Prefixed { prefix: "NTC".into() }, "_");
    let mut records = p.repeat_sheet_named(root, 3, Some(naming.clone())).unwrap();
    assert_eq!(records.channel_naming.as_ref(), Some(&naming));
    let resolved = p.instance_netlist(&records).unwrap();
    assert_eq!(references(&resolved), ["R1", "R2", "R1_NTC2", "R2_NTC2", "R1_NTC3", "R2_NTC3"]);
    let mut numbers: Vec<_> = records.component_instances.iter().map(|part| part.reference_number).collect();
    numbers.sort_unstable();
    assert_eq!(numbers, [1, 2, 3, 4, 5, 6], "suffixed parts keep fresh unique ordinals");
    let names: BTreeSet<_> = net_names(&resolved).into_iter().collect();
    assert_eq!(names, BTreeSet::from(["SIGNAL", "SIGNAL_NTC2", "SIGNAL_NTC3", "VCC"]));
    let original = resolved.nets.iter().find(|n| n.name == "SIGNAL").unwrap();
    for channel in [2, 3] {
        let copy = resolved.nets.iter().find(|n| n.name == format!("SIGNAL_NTC{channel}")).unwrap();
        assert_eq!(copy.id, None);
        assert_eq!(copy.names, original.names.iter().map(|name| format!("{name}_NTC{channel}")).collect::<Vec<_>>());
        assert_eq!(copy.terminals.len(), 2);
        for terminal in &copy.terminals {
            let part = resolved.components.iter().find(|c| c.id == terminal.part).unwrap();
            assert!(part.reference.ends_with(&format!("_NTC{channel}")));
        }
    }
    assert_eq!(resolved.nets.iter().find(|n| n.name == "VCC").unwrap().terminals.len(), 6);
    let encoded = serde_json::to_value(&records).unwrap();
    assert_eq!(encoded["channel_naming"], json!({"designators":{"kind":"suffix"},"label":{"kind":"prefixed","prefix":"NTC"},"separator":"_"}));
    records.component_instances.reverse();
    records.sheet_occurrences.reverse();
    records.circuit_uses.reverse();
    let restored: Instances = serde_json::from_slice(&serde_json::to_vec(&records).unwrap()).unwrap();
    assert_eq!(restored, records);
    assert_eq!(p.instance_netlist(&restored).unwrap(), resolved);
    let again = p.instance_netlist(&p.repeat_sheet_named(root, 3, Some(naming.clone())).unwrap()).unwrap();
    assert_eq!(references(&again), references(&resolved), "the same scheme gives the same designators");
    assert_eq!(net_names(&again), net_names(&resolved));
    assert_eq!(p.sheet_instances(), before);
    let mut native = p.clone();
    let mut single = p.sheet_instances();
    single.channel_naming = Some(naming);
    assert!(native.install_sheet_instances(single).is_err(), "native saves never carry a channel scheme");
    assert!(native.install_sheet_instances(p.sheet_instances()).is_ok());
}

/// Block numbering offsets each channel by the step; any collision or overflow is refused
/// with the offending designator rather than renumbered.
#[test]
fn channel_block_scheme_offsets_numbers_and_refuses_collisions() {
    let mut s = channel_session(&["SIGNAL", "SIGNAL"]);
    let p = s.project().unwrap();
    let root = p.sheet_target();
    let records = p.repeat_sheet_named(root, 3, Some(scheme(DesignatorScheme::Block { step: 100 }, ChannelLabel::Alpha, "_"))).unwrap();
    let resolved = p.instance_netlist(&records).unwrap();
    assert_eq!(references(&resolved), ["R1", "R2", "R101", "R102", "R201", "R202"]);
    let mut numbers: Vec<_> = records.component_instances.iter().map(|part| part.reference_number).collect();
    numbers.sort_unstable();
    assert_eq!(numbers, [1, 2, 101, 102, 201, 202]);
    let names: BTreeSet<_> = net_names(&resolved).into_iter().collect();
    assert_eq!(names, BTreeSet::from(["SIGNAL", "SIGNAL_B", "SIGNAL_C", "VCC"]));
    let overlap = p.repeat_sheet_named(root, 2, Some(scheme(DesignatorScheme::Block { step: 1 }, ChannelLabel::Alpha, "_"))).unwrap_err();
    assert!(overlap.contains("R2"), "{overlap}");
    let limit = crate::MAX_REFERENCE_NUMBER / 2;
    let overflow = p.repeat_sheet_named(root, 3, Some(scheme(DesignatorScheme::Block { step: limit }, ChannelLabel::Alpha, "_"))).unwrap_err();
    assert!(overflow.contains("limit"), "{overflow}");
    let symbol = p.symbols()[1].id();
    apply(&mut s, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R101"}));
    let p = s.project().unwrap();
    assert!(p.components().any(|part| part.reference() == "R101"));
    let taken = p.repeat_sheet_named(root, 2, Some(scheme(DesignatorScheme::Block { step: 100 }, ChannelLabel::Alpha, "_"))).unwrap_err();
    assert!(taken.contains("R101"), "{taken}");
    assert!(p.repeat_sheet_named(root, 2, Some(scheme(DesignatorScheme::Block { step: 1000 }, ChannelLabel::Alpha, "_"))).is_ok());
    apply(&mut s, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1_B"}));
    let p = s.project().unwrap();
    let suffixed = p.repeat_sheet_named(root, 2, Some(scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "_"))).unwrap_err();
    assert!(suffixed.contains("R1_B"), "{suffixed}");
    apply(&mut s, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1234567890ABCDE"}));
    let p = s.project().unwrap();
    let long = scheme(DesignatorScheme::Suffix, ChannelLabel::Prefixed { prefix: "X".repeat(16) }, "____");
    let overlong = p.repeat_sheet_named(root, 2, Some(long)).unwrap_err();
    assert!(overlong.contains("R1234567890ABCDE____") && overlong.contains("32"), "{overlong}");
}

/// Without a scheme, or with next-free numbering, designators are exactly part 1's; only an
/// explicit scheme suffixes the local net copies, and an absent scheme is never serialized.
#[test]
fn channel_naming_absent_keeps_part_one_output() {
    let s = channel_session(&["SIGNAL", "SIGNAL"]);
    let p = s.project().unwrap();
    let root = p.sheet_target();
    let plain = p.repeat_sheet(root, 3).unwrap();
    assert_eq!(plain.channel_naming, None);
    assert!(serde_json::to_value(&plain).unwrap().get("channel_naming").is_none());
    let resolved = p.instance_netlist(&plain).unwrap();
    assert_eq!(references(&resolved), ["R1", "R2", "R3", "R4", "R5", "R6"]);
    assert_eq!(resolved.nets.iter().filter(|n| n.name == "SIGNAL").count(), 3);
    let none = p.instance_netlist(&p.repeat_sheet_named(root, 3, None).unwrap()).unwrap();
    assert_eq!(references(&none), references(&resolved));
    assert_eq!(net_names(&none), net_names(&resolved));
    let next_free = p.repeat_sheet_named(root, 3, Some(scheme(DesignatorScheme::NextFree, ChannelLabel::Numeric, "."))).unwrap();
    let numbered = p.instance_netlist(&next_free).unwrap();
    assert_eq!(references(&numbered), references(&resolved));
    let names: BTreeSet<_> = net_names(&numbered).into_iter().collect();
    assert_eq!(names, BTreeSet::from(["SIGNAL", "SIGNAL.2", "SIGNAL.3", "VCC"]));
}

/// Hand-edited or stale naming is refused: designators must equal the scheme's rendering for
/// their channel, and the channel order follows the allocated part IDs, not row order.
#[test]
fn stale_channel_naming_is_refused() {
    let s = channel_session(&["SIGNAL", "SIGNAL"]);
    let p = s.project().unwrap();
    let root = p.sheet_target();
    let records = p.repeat_sheet_named(root, 3, Some(scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "_"))).unwrap();
    assert!(p.instance_netlist(&records).is_ok());
    let added = |records: &Instances, reference: &str| records.component_instances.iter().position(|part| part.reference == reference).unwrap();
    let mut invalid = records.clone();
    let index = added(&invalid, "R1_B");
    invalid.component_instances[index].reference = "R1_X".into();
    assert!(p.instance_netlist(&invalid).is_err());
    invalid = records.clone();
    invalid.channel_naming = None;
    assert!(p.instance_netlist(&invalid).is_err(), "a suffixed model without its scheme is stale");
    invalid = records.clone();
    invalid.channel_naming = Some(scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "-"));
    assert!(p.instance_netlist(&invalid).is_err());
    invalid = records.clone();
    invalid.channel_naming = Some(scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, " "));
    assert!(p.instance_netlist(&invalid).is_err());
    invalid = records.clone();
    let (b, c) = (added(&invalid, "R1_B"), added(&invalid, "R1_C"));
    let (first, second) = (invalid.component_instances[b].id, invalid.component_instances[c].id);
    invalid.component_instances[b].id = second;
    invalid.component_instances[c].id = first;
    assert!(p.instance_netlist(&invalid).is_err(), "swapping channel part IDs reorders channels B and C");
    let block = p.repeat_sheet_named(root, 2, Some(scheme(DesignatorScheme::Block { step: 100 }, ChannelLabel::Alpha, "_"))).unwrap();
    invalid = block.clone();
    let index = added(&invalid, "R101");
    invalid.component_instances[index].reference_number = 150;
    invalid.component_instances[index].reference = "R150".into();
    assert!(p.instance_netlist(&invalid).is_err());
    invalid = block;
    invalid.channel_naming = Some(scheme(DesignatorScheme::Block { step: 200 }, ChannelLabel::Alpha, "_"));
    assert!(p.instance_netlist(&invalid).is_err());
}

/// A suffixed local net name may not collide with an authored name or exceed the name limit.
#[test]
fn channel_net_names_refuse_collisions_and_overlong_names() {
    let s = channel_session(&["SIGNAL", "SIGNAL_B"]);
    let p = s.project().unwrap();
    let root = p.sheet_target();
    let collision = p.repeat_sheet_named(root, 2, Some(scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "_"))).unwrap_err();
    assert!(collision.contains("SIGNAL_B"), "{collision}");
    let numeric = p.repeat_sheet_named(root, 2, Some(scheme(DesignatorScheme::Suffix, ChannelLabel::Numeric, "_"))).unwrap();
    let names: BTreeSet<_> = net_names(&p.instance_netlist(&numeric).unwrap()).into_iter().map(str::to_owned).collect();
    assert!(names.contains("SIGNAL_2") && names.contains("SIGNAL_B_2"), "{names:?}");
    let plain = p.repeat_sheet(root, 2).unwrap();
    let preview = p.rename_channels(&plain, Some(scheme(DesignatorScheme::NextFree, ChannelLabel::Alpha, "_"))).unwrap_err();
    assert!(preview.contains("SIGNAL_B"), "{preview}");
    let long = "S".repeat(199);
    let s = channel_session(&[long.as_str()]);
    let p = s.project().unwrap();
    let overlong = p.repeat_sheet_named(p.sheet_target(), 2, Some(scheme(DesignatorScheme::NextFree, ChannelLabel::Alpha, "_"))).unwrap_err();
    assert!(overlong.contains("200"), "{overlong}");
    assert!(p.repeat_sheet_named(p.sheet_target(), 2, Some(scheme(DesignatorScheme::NextFree, ChannelLabel::Alpha, ""))).is_ok());
}

/// Unnamed lone terminals with wire stubs stay unconnected in every channel, and a suffixed
/// designator's unshown ordinal never blocks a later channel's designator with the same text.
#[test]
fn channel_naming_skips_placeholder_nets_and_unshown_ordinals() {
    let mut s = Session::default();
    apply(&mut s, "project.new", json!({}));
    apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let pins = s.project().unwrap().symbols()[0].terminals();
    for pin in pins {
        let at = s.project().unwrap().terminal_position(pin).unwrap();
        let x_nm = if at.x_nm < 0 { -25_400_000 } else { 25_400_000 };
        apply(&mut s, crate::DRAW_WIRE, json!({"from":pin.inspect(),"to":{"x_nm":x_nm,"y_nm":at.y_nm},"bends":[]}));
    }
    let p = s.project().unwrap();
    let root = p.sheet_target();
    let netlist = p.netlist().unwrap().netlist;
    assert!(net_names(&netlist).is_empty());
    assert_eq!(netlist.unconnected.len(), 2);
    let naming = scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "_");
    let records = p.repeat_sheet_named(root, 3, Some(naming.clone())).unwrap();
    let resolved = p.instance_netlist(&records).unwrap();
    assert_eq!(references(&resolved), ["R1", "R1_B", "R1_C"]);
    assert!(net_names(&resolved).is_empty());
    assert_eq!(resolved.unconnected.len(), 6);
    assert!(p.rename_channels(&p.repeat_sheet(root, 3).unwrap(), Some(naming)).unwrap().nets.is_empty());

    let s = channel_session(&["SIGNAL", "SIGNAL"]);
    let p = s.project().unwrap();
    let records = p.repeat_sheet_named(p.sheet_target(), 7, Some(scheme(DesignatorScheme::Suffix, ChannelLabel::Numeric, ""))).unwrap();
    let resolved = p.instance_netlist(&records).unwrap();
    let expected = ["R1", "R2", "R12", "R22", "R13", "R23", "R14", "R24", "R15", "R25", "R16", "R26", "R17", "R27"];
    assert_eq!(references(&resolved), expected);
    let mut numbers: Vec<_> = records.component_instances.iter().map(|part| part.reference_number).collect();
    numbers.sort_unstable();
    assert_eq!(numbers, (1..=14).collect::<Vec<usize>>());
}

/// Changing the scheme previews renames only: identities, uses, occurrences and terminals stay,
/// the original channel keeps its names, and switching back restores the exact model.
#[test]
fn channel_scheme_change_previews_renames_only() {
    let s = channel_session(&["SIGNAL", "SIGNAL"]);
    let p = s.project().unwrap();
    let root = p.sheet_target();
    let records = p.repeat_sheet(root, 4).unwrap();
    let naming = scheme(DesignatorScheme::Suffix, ChannelLabel::Prefixed { prefix: "CH".into() }, "_");
    let plan = p.rename_channels(&records, Some(naming.clone())).unwrap();
    assert_eq!(plan.records.circuit_uses, records.circuit_uses);
    assert_eq!(plan.records.sheet_occurrences, records.sheet_occurrences);
    assert_eq!(plan.records.channel_naming, Some(naming.clone()));
    let identities =
        |records: &Instances| records.component_instances.iter().map(|part| (part.circuit_use, part.definition, part.id)).collect::<Vec<_>>();
    assert_eq!(identities(&plan.records), identities(&records));
    let ordinals = |records: &Instances| records.component_instances.iter().map(|part| part.reference_number).collect::<Vec<_>>();
    assert_eq!(ordinals(&plan.records), ordinals(&records));
    let renames: Vec<_> = plan.designators.iter().map(|rename| (rename.from.as_str(), rename.to.as_str())).collect();
    assert_eq!(renames, [("R3", "R1_CH2"), ("R4", "R2_CH2"), ("R5", "R1_CH3"), ("R6", "R2_CH3"), ("R7", "R1_CH4"), ("R8", "R2_CH4")]);
    let nets: Vec<_> = plan.nets.iter().map(|rename| (rename.from.as_str(), rename.to.as_str())).collect();
    assert_eq!(nets, [("SIGNAL", "SIGNAL_CH2"), ("SIGNAL", "SIGNAL_CH3"), ("SIGNAL", "SIGNAL_CH4")]);
    let before = p.instance_netlist(&records).unwrap();
    let after = p.instance_netlist(&plan.records).unwrap();
    assert_eq!(after.components.iter().map(|c| &c.id).collect::<Vec<_>>(), before.components.iter().map(|c| &c.id).collect::<Vec<_>>());
    assert_eq!(after.nets.iter().map(|n| &n.terminals).collect::<Vec<_>>(), before.nets.iter().map(|n| &n.terminals).collect::<Vec<_>>());
    for rename in &plan.nets {
        assert!(after.nets.iter().any(|net| net.name == rename.to && net.terminals[0] == rename.terminal));
    }
    let direct = p.instance_netlist(&p.repeat_sheet_named(root, 4, Some(naming)).unwrap()).unwrap();
    assert_eq!(references(&after), references(&direct), "a preview renders what a fresh expansion would");
    assert_eq!(net_names(&after), net_names(&direct));
    let back = p.rename_channels(&plan.records, None).unwrap();
    assert_eq!(back.records, records, "switching back restores the exact model");
    assert_eq!(back.designators.len(), 6);
    assert_eq!(back.nets.len(), 3);
    let unchanged = p.rename_channels(&records, None).unwrap();
    assert_eq!(unchanged.records, records);
    assert!(unchanged.designators.is_empty() && unchanged.nets.is_empty());
    let block = p.rename_channels(&records, Some(scheme(DesignatorScheme::Block { step: 100 }, ChannelLabel::Alpha, "_"))).unwrap();
    assert_eq!(references(&p.instance_netlist(&block.records).unwrap()), ["R1", "R2", "R101", "R102", "R201", "R202", "R301", "R302"]);
    assert_eq!(ordinals(&block.records).iter().filter(|&&number| number > 100).count(), 6);
    assert!(p.rename_channels(&records, Some(scheme(DesignatorScheme::Block { step: 1 }, ChannelLabel::Alpha, "_"))).is_err());
    let mut stale = records.clone();
    stale.component_instances.pop();
    assert!(p.rename_channels(&stale, Some(scheme(DesignatorScheme::Suffix, ChannelLabel::Alpha, "_"))).is_err());
}

/// Fixed byte-encoding vectors protect compatibility across platforms and independent opens.
#[test]
fn legacy_uuid_vectors_are_domain_separated_and_stable() {
    let p = Uuid::parse_str("00112233-4455-6677-8899-aabbccddeeff").unwrap();
    let s = Uuid::parse_str("10213243-5465-7687-98a9-bacbdcedfe0f").unwrap();
    assert_eq!(legacy_id(b"pcbcraft:legacy-circuit-use:1\0", p, None).to_string(), "3a62a9eb-47a7-876f-ac20-c8a4fc611074");
    assert_eq!(legacy_id(b"pcbcraft:legacy-sheet-occurrence:1\0", p, Some(s)).to_string(), "41ef7bfe-b5ae-8afe-beed-f319542cf74d");
    assert_ne!(legacy_id(b"pcbcraft:legacy-circuit-use:1\0", p, None), legacy_id(b"pcbcraft:legacy-sheet-occurrence:1\0", p, Some(s)));
    assert_ne!(legacy_id(b"pcbcraft:legacy-sheet-occurrence:1\0", p, Some(s)), legacy_id(b"pcbcraft:legacy-sheet-occurrence:1\0", s, Some(p)));
}

/// Project/14 remains unchanged through Open; migration persists the same identities without
/// moving board folders or rewriting physical, schematic or pinned-definition payloads.
#[test]
fn current_folder_migration_preserves_payloads_and_inspected_legacy_ids() {
    let before = crate::persistence::historical_documents(legacy_folder(), "pcbcraft-project/14");
    assert_eq!(serde_json::from_slice::<Value>(&before[ENTRY_POINT]).unwrap()["format"], "pcbcraft-project/14");
    let a = decode_documents(&before).unwrap();
    let b = decode_documents(&before).unwrap();
    assert_eq!(a.sheet_instances(), b.sheet_instances());
    assert!(!a.has_sheet_occurrences());
    assert_eq!(encode_documents(a.clone()).unwrap(), encode_documents(b).unwrap());
    let migrated = Arc::new(a.with_sheet_occurrences().unwrap());
    assert_eq!(migrated.sheet_instances(), a.sheet_instances());
    let after = encode_documents(migrated.clone()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&after[ENTRY_POINT]).unwrap()["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
    assert_eq!(migrated.board_document_path(), a.board_document_path());
    for (path, bytes) in &before {
        if path != ENTRY_POINT {
            assert_eq!(&after[path], bytes, "{path}");
        }
    }
    let instances = migrated.instances_document_path().unwrap();
    assert!(instances.ends_with("/instances.json"));
    assert_eq!(after.len(), before.len() + 1);
    let reopened = decode_documents(&after).unwrap();
    assert_eq!(reopened.sheet_instances(), a.sheet_instances());
    assert_eq!(encode_documents(reopened).unwrap(), after);
    let mut encoder = crate::persistence::DocumentsEncoder::new(migrated.clone());
    let incremental = loop {
        if let Some(documents) = encoder.step(1).unwrap() {
            break documents;
        }
    };
    assert_eq!(incremental, after, "frame-sized encoding preserves the same instance document");
    let packed = encode_packed(migrated).unwrap();
    let unpacked = decode_packed(&packed).unwrap();
    assert_eq!(unpacked.documents, after);
}

/// New projects allocate independent identities; creating the first board changes only their
/// storage home, and undo/redo restores that home and the exact same logical instances.
#[test]
fn new_instances_follow_explicit_first_board_creation_and_history() {
    let mut s = Session::default();
    apply(&mut s, "project.new", json!({}));
    let p = s.project().unwrap();
    let records = p.sheet_instances();
    assert!(p.has_sheet_occurrences());
    assert_ne!(records.circuit_uses[0].id, legacy_id(b"pcbcraft:legacy-circuit-use:1\0", p.id, None));
    assert_ne!(records.sheet_occurrences[0].id, legacy_id(b"pcbcraft:legacy-sheet-occurrence:1\0", p.id, Some(p.sheet_id)));
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&before[ENTRY_POINT]).unwrap();
    assert_eq!(entry["schematic_instances"], serde_json::to_value(&records).unwrap());
    assert_eq!(before.len(), 2, "entry point and one sheet, with no physical files");
    apply(&mut s, crate::board::identity::CREATE_BOARD, json!({}));
    let p = s.project().unwrap();
    assert_eq!(p.sheet_instances(), records);
    let path = p.instances_document_path().unwrap();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&after[ENTRY_POINT]).unwrap();
    assert!(entry.get("schematic_instances").is_none());
    assert_eq!(serde_json::from_slice::<Value>(&after[&path]).unwrap()["board"], json!(p.board_target().unwrap().board));
    apply(&mut s, "edit.undo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    apply(&mut s, "edit.redo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// Nested sheet relationships track authored parent slots without changing occurrence IDs.
/// Detach/reparent, rename and undo never derive a new identity from the new hierarchy path.
#[test]
fn hierarchical_occurrences_keep_ids_through_reparenting_and_rename() {
    let mut s = Session::default();
    apply(&mut s, "project.new", json!({}));
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, crate::hierarchy::CREATE_CHILD, json!({"sheet":main.id(),"name":"Child","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, crate::hierarchy::CREATE_CHILD, json!({"sheet":child.id(),"name":"Nested","x_nm":0,"y_nm":0}));
    let nested = s.project().unwrap().sheets().nth(2).unwrap().target;
    let before = s.project().unwrap().sheet_occurrence(nested).unwrap();
    let parent = s.project().unwrap().sheet_occurrence(child).unwrap();
    let slot = s.project().unwrap().for_sheet(child).unwrap().subsheets[0].id;
    assert_eq!(before.parent, Some(parent.id));
    assert_eq!(before.parent_slot, Some(slot));
    apply(&mut s, crate::hierarchy::REMOVE_SHEET, json!({"sheet":child.id(),"id":format!("sheet-symbol-{slot}")}));
    apply(&mut s, crate::hierarchy::PLACE_SHEET, json!({"sheet":main.id(),"child":nested.id(),"x_nm":20_000_000,"y_nm":0}));
    apply(&mut s, crate::sheets::RENAME_SHEET, json!({"sheet":nested.id(),"name":"Renamed"}));
    let after = s.project().unwrap().sheet_occurrence(nested).unwrap();
    assert_eq!(after.id, before.id);
    assert_eq!(after.circuit_use, before.circuit_use);
    assert_eq!(after.parent, Some(s.project().unwrap().sheet_occurrence(main).unwrap().id));
    assert_ne!(after.parent_slot, before.parent_slot);
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(decode_documents(&docs).unwrap().sheet_instances(), s.project().unwrap().sheet_instances());
}

/// Incompatible, malformed and extra records are rejected before an existing session changes.
#[test]
fn instance_codec_refuses_foreign_owners_duplicates_and_invalid_relationships() {
    let valid = Arc::new(legacy_folder().with_sheet_occurrences().unwrap());
    let docs = encode_documents(valid.clone()).unwrap();
    let path = valid.instances_document_path().unwrap();
    let original: Value = serde_json::from_slice(&docs[&path]).unwrap();
    let mut cases = Vec::new();
    for pointer in [
        "/board",
        "/circuit_uses/0/id",
        "/sheet_occurrences/0/id",
        "/sheet_occurrences/0/definition",
        "/sheet_occurrences/0/circuit_use",
        "/sheet_occurrences/0/parent",
    ] {
        let mut value = original.clone();
        *value.pointer_mut(pointer).unwrap() = json!(if pointer == "/sheet_occurrences/0/id" { valid.id } else { Uuid::from_u128(55) });
        cases.push(value);
    }
    let mut duplicate = original.clone();
    let record = duplicate["sheet_occurrences"][0].clone();
    duplicate["sheet_occurrences"].as_array_mut().unwrap().push(record);
    cases.push(duplicate);
    let mut unknown = original.clone();
    unknown["unknown"] = json!(true);
    cases.push(unknown);
    for pointer in ["/circuit_uses/0/id", "/sheet_occurrences/0/id", "/sheet_occurrences/0/circuit_use"] {
        let mut nil = original.clone();
        *nil.pointer_mut(pointer).unwrap() = json!(Uuid::nil());
        cases.push(nil);
    }
    for field in ["circuit_uses", "sheet_occurrences"] {
        let mut empty = original.clone();
        empty[field] = json!([]);
        cases.push(empty);
    }
    let mut repeated_use = original.clone();
    let circuit_use = repeated_use["circuit_uses"][0].clone();
    repeated_use["circuit_uses"].as_array_mut().unwrap().push(circuit_use);
    cases.push(repeated_use);
    let mut unknown_occurrence = original.clone();
    unknown_occurrence["sheet_occurrences"][0]["unknown"] = json!(true);
    cases.push(unknown_occurrence);
    let mut slot = original.clone();
    slot["sheet_occurrences"][0]["parent_slot"] = json!(42);
    cases.push(slot);
    let mut missing = original.clone();
    missing["sheet_occurrences"][0].as_object_mut().unwrap().remove("parent");
    cases.push(missing);
    let mut version = original.clone();
    version["format"] = json!("pcbcraft-instances/99");
    cases.push(version);
    for case in cases {
        let mut bad = docs.clone();
        bad.insert(path.clone(), serde_json::to_vec(&case).unwrap());
        assert!(decode_documents(&bad).is_err(), "{case}");
    }
    let mut absent = docs.clone();
    absent.remove(&path);
    assert!(decode_documents(&absent).is_err());
    let mut double_home = docs.clone();
    let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    entry["schematic_instances"] = serde_json::to_value(valid.sheet_instances()).unwrap();
    double_home.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    assert!(decode_documents(&double_home).is_err());
    assert!(crate::persistence::encode(valid).unwrap_err().contains("occurrence"));
}

/// Component and accepted physical identities remain shared across flat sheets; occurrence
/// migration cannot change references, values, maps, connectivity or reviewed update state.
#[test]
fn occurrence_migration_preserves_components_ratsnest_and_accepted_board_state() {
    let mut s = Session::default();
    s.open_snapshot(legacy_folder());
    let main = s.project().unwrap().sheet_target();
    let board = s.project().unwrap().board_target().unwrap().board;
    apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Other root"}));
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":2,"resolve_existing_footprints":true}));
    let components: Vec<_> = s.project().unwrap().components().map(|component| component.id()).collect();
    for component in components {
        apply(
            &mut s,
            crate::ASSIGN_FOOTPRINT,
            json!({"component":component,"library":"basic-components","definition":"resistor-0402","definition_revision":4,"mapping":{"1":"2","2":"1"}}),
        );
    }
    apply(&mut s, crate::board::update::INITIALIZE_BASELINE, json!({"board":board}));
    let old = s.snapshot().unwrap();
    let original = encode_documents(old.clone()).unwrap();
    let next = Arc::new(old.with_sheet_occurrences().unwrap());
    assert_eq!(
        next.components().map(|component| component.inspect()).collect::<Vec<_>>(),
        old.components().map(|component| component.inspect()).collect::<Vec<_>>()
    );
    assert_eq!(next.footprint_assignments(), old.footprint_assignments());
    assert_eq!(next.board.baseline, old.board.baseline);
    assert_eq!(next.boards().next().unwrap().ratsnest(), old.boards().next().unwrap().ratsnest());
    assert_eq!(next.for_sheet(main).unwrap().inspect_schematic(), old.for_sheet(main).unwrap().inspect_schematic());
    let records = next.sheet_instances();
    assert_eq!(records.circuit_uses.len(), 1);
    assert!(records.sheet_occurrences.iter().all(|occurrence| occurrence.circuit_use == records.circuit_uses[0].id));
    let docs = encode_documents(next).unwrap();
    for (path, bytes) in original.iter().filter(|(path, _)| path.as_str() != ENTRY_POINT) {
        assert_eq!(&docs[path], bytes);
    }
    assert_eq!(decode_documents(&docs).unwrap().sheet_instances(), records);
}

/// Migration of project/15 keeps two flat-sheet drawings in one native part, reference and
/// physical package, including pinned dependencies, maps, accepted baseline and connectivity.
#[test]
fn native_multiunit_part_keeps_one_package_across_occurrence_migration() {
    let mut session = Session::default();
    apply(&mut session, "project.new", json!({"create_board":true}));
    session
        .execute(
            "library.load_source",
            &json!({"source":"native-units","documents":{
                "library.json":include_str!("../../../../examples/native-parts/library.json"),
                "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
                "parts/dual-amplifier.json":include_str!("../../../../examples/native-parts/parts/dual-amplifier.json"),
                "footprints/illustrative-six-pad.json":include_str!("../../../../examples/native-parts/footprints/illustrative-six-pad.json")
            }}),
        )
        .unwrap();
    let reference = crate::library::parts::Reference { library: "parts-demo".into(), id: "dual-amplifier".into(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let digest = crate::library::sources::part_digest(resolved);
    apply(
        &mut session,
        crate::part_instances::PLACE_PART,
        json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    let component = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Second root"}));
    let second = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, crate::PLACE_UNIT, json!({"sheet":second.id(),"component":component,"unit":"b","x_nm":0,"y_nm":0}));
    let board = session.project().unwrap().board_target().unwrap().board;
    apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"board":board,"component":component,"x_nm":0,"y_nm":0}));
    apply(&mut session, crate::board::update::INITIALIZE_BASELINE, json!({"board":board}));
    let historical = crate::persistence::diagnostic_snapshot(session.snapshot().unwrap());
    let before = crate::persistence::historical_documents(historical, "pcbcraft-project/15");
    assert_eq!(serde_json::from_slice::<Value>(&before[ENTRY_POINT]).unwrap()["format"], "pcbcraft-project/15");
    let original = decode_documents(&before).unwrap();
    assert!(!original.has_sheet_occurrences());
    assert_eq!(crate::persistence::historical_documents(original.clone(), "pcbcraft-project/15"), before);
    let migrated = crate::persistence::migrate_board_layout(before.clone(), original.layout_root().unwrap()).unwrap();
    let reopened = decode_documents(&migrated).unwrap();
    assert_eq!(reopened.sheet_instances(), original.sheet_instances());
    assert_eq!(reopened.sheet_instances().circuit_uses.len(), 1);
    assert_eq!(reopened.sheet_instances().sheet_occurrences.len(), 2);
    assert_eq!(reopened.components().count(), 1);
    assert_eq!(reopened.all_symbols().count(), 2);
    for sheet in reopened.sheets() {
        assert!(reopened.repeat_sheet(sheet.target, 2).unwrap_err().contains("split"));
    }
    assert!(reopened.all_symbols().all(|symbol| symbol.component_id() == component));
    assert_eq!(reopened.components().next().unwrap().inspect(), original.components().next().unwrap().inspect());
    assert_eq!(reopened.footprint_assignments(), original.footprint_assignments());
    assert_eq!(reopened.board.baseline, original.board.baseline);
    assert_eq!(reopened.boards().next().unwrap().ratsnest(), original.boards().next().unwrap().ratsnest());
    for (path, bytes) in before.iter().filter(|(path, _)| path.as_str() != ENTRY_POINT) {
        assert_eq!(&migrated[path], bytes, "{path}");
    }
    assert_eq!(encode_documents(reopened.clone()).unwrap(), migrated);
    assert_eq!(decode_packed(&encode_packed(reopened).unwrap()).unwrap().documents, migrated);
}
