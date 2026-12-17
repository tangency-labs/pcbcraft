use super::*;
use crate::hierarchy::{ADD_LABEL, CREATE_CHILD};
use crate::{PLACE_SYMBOL, Session};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Explicit documented default matrix (`16 x 16` upper triangle) mirroring
/// `docs/schematic/erc-pin-conflict-table.md`. `.` = `Ok`, `W` = `Warning`, `E` = `Error`.
const EXPECTED_UPPER_TRIANGLE: [&str; ConnectionKind::COUNT] = [
    //  PAS IN  OUT IO  PIN POU UNS HIZ OC  OE  NC  iIN iOU iIO iHZ iPA
    /* PAS */ "..........E.....",
    /* IN  */ ".........E.....",
    /* OUT */ "E..E.WEEE.E.W.",
    /* IO  */ "..W...WE.....",
    /* PIN */ "...W..E...W.",
    /* POU */ "E.EEEE.EWE.",
    /* UNS */ "....E.....",
    /* HIZ */ ".WWE.W...",
    /* OC  */ "..E.E.W.",
    /* OE  */ ".E.EWW.",
    /* NC  */ "EEEEEE",
    /* iIN */ ".....",
    /* iOU */ "E.W.",
    /* iIO */ "...",
    /* iHZ */ "..",
    /* iPA */ ".",
];

/// Decode a single matrix cell character from [`EXPECTED_UPPER_TRIANGLE`].
fn decode_cell(ch: char) -> ConflictSeverity {
    match ch {
        '.' => ConflictSeverity::Ok,
        'W' => ConflictSeverity::Warning,
        'E' => ConflictSeverity::Error,
        other => panic!("unexpected matrix test character `{other}`"),
    }
}

/// Submit a revision-checked command through the shared `Session::apply` path.
fn apply(session: &mut Session, command: &str, mut params: serde_json::Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Enumerate every cell of the symmetric default table: all 66 unordered pin-type pairs
/// (11 types, with self-pairs), all 55 pin x interface direction pairs (input, output,
/// bidirectional, tri_state, passive) and all 15 interface x interface pairs, and verify
/// each cell's severity, symmetry and documented rationale against the documented default.
#[test]
fn default_table_enumerates_every_cell_and_matches_documented_defaults() {
    let table = ConflictTable::defaults();
    assert_eq!(ConnectionKind::PIN_TYPES.len(), 11);
    assert_eq!(ConnectionKind::INTERFACE_DIRECTIONS.len(), 5);
    assert_eq!(ConnectionKind::ALL.len(), 16);
    assert_eq!(ConflictPair::COUNT, 136);

    let mut pin_pin_count = 0usize;
    let mut pin_iface_count = 0usize;
    let mut iface_iface_count = 0usize;
    let mut ok_count = 0usize;
    let mut warning_count = 0usize;
    let mut error_count = 0usize;
    let mut seen = BTreeSet::new();

    for (i, row_spec) in EXPECTED_UPPER_TRIANGLE.iter().enumerate() {
        let cells: Vec<ConflictSeverity> = row_spec.chars().filter(|c| !c.is_whitespace()).map(decode_cell).collect();
        assert_eq!(cells.len(), ConnectionKind::COUNT - i, "row {i} length mismatch");
        let a = ConnectionKind::ALL[i];
        assert_eq!(a.index(), i);

        for (offset, expected) in cells.into_iter().enumerate() {
            let j = i + offset;
            let b = ConnectionKind::ALL[j];
            let pair = ConflictPair::new(a, b);
            assert!(seen.insert(pair), "duplicate pair {}", pair.key());

            match (a.is_pin(), b.is_pin()) {
                (true, true) => pin_pin_count += 1,
                (false, false) => iface_iface_count += 1,
                _ => pin_iface_count += 1,
            }

            let actual = table.get(a, b);
            assert_eq!(actual, expected, "cell {} mismatch", pair.key());
            assert_eq!(table.get(b, a), actual, "cell {} is not symmetric", pair.key());

            let default_cell = ConflictTable::default_cell(a, b);
            assert_eq!(default_cell.pair, pair);
            assert_eq!(default_cell.severity, expected);
            assert_eq!(ConflictTable::default_cell(b, a), default_cell);

            match expected {
                ConflictSeverity::Ok => {
                    ok_count += 1;
                    assert!(default_cell.reason.is_none(), "ok cell {} must not carry a conflict reason", pair.key());
                    assert!(ConflictTable::default_reason(a, b).is_none());
                }
                ConflictSeverity::Warning => {
                    warning_count += 1;
                    let reason = default_cell.reason.expect("warning cell must have a documented reason");
                    assert!(!reason.trim().is_empty(), "empty reason for {}", pair.key());
                    assert_eq!(ConflictTable::default_reason(b, a), Some(reason));
                }
                ConflictSeverity::Error => {
                    error_count += 1;
                    let reason = default_cell.reason.expect("error cell must have a documented reason");
                    assert!(!reason.trim().is_empty(), "empty reason for {}", pair.key());
                    assert_eq!(ConflictTable::default_reason(b, a), Some(reason));
                }
            }
        }
    }

    assert_eq!(pin_pin_count, 66, "11 pin types yield 11*12/2 = 66 unordered pairs");
    assert_eq!(pin_iface_count, 55, "11 pin types x 5 interface directions = 55 pairs");
    assert_eq!(iface_iface_count, 15, "5 interface directions yield 5*6/2 = 15 unordered pairs");
    assert_eq!(seen.len(), ConflictPair::COUNT);
    assert_eq!(ConflictTable::default_cells().count(), ConflictPair::COUNT);
    assert_eq!((ok_count, warning_count, error_count), (92, 14, 30));

    // Explicit checks for key electrical invariants.
    assert_eq!(table.get(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Pin(ElectricalType::Output)), ConflictSeverity::Error);
    for kind in ConnectionKind::ALL {
        let expected_passive = if kind == ConnectionKind::Pin(ElectricalType::NoConnect) { ConflictSeverity::Error } else { ConflictSeverity::Ok };
        assert_eq!(
            table.get(ConnectionKind::Pin(ElectricalType::Passive), kind),
            expected_passive,
            "passive against {} must match expected severity",
            kind.as_str()
        );
        assert_eq!(
            table.get(ConnectionKind::Interface(Direction::Passive), kind),
            expected_passive,
            "interface_passive against {} mismatch",
            kind.as_str()
        );
        assert_eq!(
            table.get(ConnectionKind::Pin(ElectricalType::Unspecified), kind),
            expected_passive,
            "unspecified against {} must have no pairwise warning (only wired no_connect errors)",
            kind.as_str()
        );
        assert_eq!(
            table.get(ConnectionKind::Pin(ElectricalType::NoConnect), kind),
            ConflictSeverity::Error,
            "no_connect against {} must be error",
            kind.as_str()
        );
    }
    for (iface, pin) in [
        (Direction::Input, ElectricalType::Input),
        (Direction::Output, ElectricalType::Output),
        (Direction::Bidirectional, ElectricalType::Bidirectional),
        (Direction::TriState, ElectricalType::TriState),
        (Direction::Passive, ElectricalType::Passive),
    ] {
        for kind in ConnectionKind::ALL {
            assert_eq!(
                table.get(ConnectionKind::Interface(iface), kind),
                table.get(ConnectionKind::Pin(pin), kind),
                "interface {} must mirror pin {} against {}",
                iface.as_str(),
                pin.as_str(),
                kind.as_str()
            );
        }
    }
    assert_eq!(table.get(ConnectionKind::Pin(ElectricalType::Output), ConnectionKind::Interface(Direction::Input)), ConflictSeverity::Ok);
    assert_eq!(table.get(ConnectionKind::Interface(Direction::Output), ConnectionKind::Interface(Direction::Output)), ConflictSeverity::Error);
}

/// Build a synthetic schematic fixture through shared `Session` commands with component pins
/// and all five hierarchical interface directions, then check its pin types and sheet pins
/// against the default conflict table.
#[test]
fn synthetic_fixture_pins_and_sheet_interfaces_resolve_against_default_table() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 0, "y_nm": 0}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 25_400_000, "y_nm": 0}));
    apply(&mut session, CREATE_CHILD, json!({"name": "Stage", "x_nm": 50_800_000, "y_nm": 0}));

    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    for (idx, direction) in Direction::ALL.iter().enumerate() {
        apply(
            &mut session,
            ADD_LABEL,
            json!({
                "sheet": child.id(),
                "name": format!("IF_{}", direction.as_str().to_uppercase()),
                "direction": direction.as_str(),
                "x_nm": 0,
                "y_nm": (idx as i64) * 5_080_000,
            }),
        );
    }

    let project = session.project().unwrap();
    let resistor_pin = ConnectionKind::from(project.symbols()[0].unit_definition().pins()[0].electrical_type);
    let opamp_pins = project.symbols()[1].unit_definition().pins();
    let opamp_input = ConnectionKind::from(opamp_pins.iter().find(|p| p.number == "+").unwrap().electrical_type);
    let opamp_output = ConnectionKind::from(opamp_pins.iter().find(|p| p.number == "OUT").unwrap().electrical_type);
    let opamp_power_in = ConnectionKind::from(opamp_pins.iter().find(|p| p.number == "V+").unwrap().electrical_type);

    assert_eq!(resistor_pin, ConnectionKind::Pin(ElectricalType::Passive));
    assert_eq!(opamp_input, ConnectionKind::Pin(ElectricalType::Input));
    assert_eq!(opamp_output, ConnectionKind::Pin(ElectricalType::Output));
    assert_eq!(opamp_power_in, ConnectionKind::Pin(ElectricalType::PowerIn));

    let sheet_pins: BTreeMap<String, ConnectionKind> = project
        .sheet_pins(&project.sheet_symbols()[0])
        .map(|pin| (pin.label.name.clone(), ConnectionKind::from_sheet_pin(pin.label.direction)))
        .collect();
    assert_eq!(sheet_pins.len(), 5);

    let table = ConflictTable::defaults();
    let if_in = sheet_pins["IF_INPUT"];
    let if_out = sheet_pins["IF_OUTPUT"];
    let if_bidir = sheet_pins["IF_BIDIRECTIONAL"];
    let if_tristate = sheet_pins["IF_TRI_STATE"];
    let if_passive = sheet_pins["IF_PASSIVE"];

    // Passive pin or passive interface with ordinary pins/interfaces is ok, but wiring a no_connect pin is an error.
    assert_eq!(table.get(resistor_pin, opamp_output), ConflictSeverity::Ok);
    assert_eq!(table.get(resistor_pin, if_out), ConflictSeverity::Ok);
    assert_eq!(table.get(resistor_pin, ConnectionKind::Pin(ElectricalType::NoConnect)), ConflictSeverity::Error);
    assert_eq!(table.get(if_passive, ConnectionKind::Pin(ElectricalType::NoConnect)), ConflictSeverity::Error);

    // Output pin driving an input sheet pin is ok; two output pins or two output sheet pins error.
    assert_eq!(table.get(opamp_output, if_in), ConflictSeverity::Ok);
    assert_eq!(table.get(opamp_output, opamp_output), ConflictSeverity::Error);
    assert_eq!(table.get(opamp_output, if_out), ConflictSeverity::Error);
    assert_eq!(table.get(if_out, if_out), ConflictSeverity::Error);

    // Output pin with tri-state interface warns; bidirectional, power_in and passive interface are ok; power_in with tri-state warns.
    assert_eq!(table.get(opamp_output, if_bidir), ConflictSeverity::Ok);
    assert_eq!(table.get(opamp_output, if_tristate), ConflictSeverity::Warning);
    assert_eq!(table.get(opamp_output, opamp_power_in), ConflictSeverity::Ok);
    assert_eq!(table.get(opamp_power_in, if_tristate), ConflictSeverity::Warning);
    assert_eq!(table.get(opamp_output, if_passive), ConflictSeverity::Ok);
    assert_eq!(table.get(opamp_input, if_out), ConflictSeverity::Ok);

    // Child-side hierarchical labels invert input/output to match their net-facing role on the child sheet.
    assert_eq!(ConnectionKind::from_hierarchical_label(Direction::Input), ConnectionKind::Interface(Direction::Output));
    assert_eq!(ConnectionKind::from_hierarchical_label(Direction::Output), ConnectionKind::Interface(Direction::Input));
    assert_eq!(ConnectionKind::from_hierarchical_label(Direction::Bidirectional), ConnectionKind::Interface(Direction::Bidirectional));
    assert_eq!(ConnectionKind::from_hierarchical_label(Direction::TriState), ConnectionKind::Interface(Direction::TriState));
    assert_eq!(ConnectionKind::from_hierarchical_label(Direction::Passive), ConnectionKind::Interface(Direction::Passive));
}

/// Editing cells preserves symmetry, produces sorted minimal overrides and restores the exact
/// default table on reset.
#[test]
fn editing_cells_preserves_symmetry_overrides_and_reset_to_defaults() {
    let mut table = ConflictTable::default();
    assert!(table.is_default());
    assert!(table.overrides().is_empty());

    let out = ConnectionKind::Pin(ElectricalType::Output);
    let inp = ConnectionKind::Pin(ElectricalType::Input);
    let if_out = ConnectionKind::Interface(Direction::Output);

    table.set(out, out, ConflictSeverity::Warning);
    table.set(if_out, inp, ConflictSeverity::Error);
    assert!(!table.is_default());
    assert_eq!(table.get(out, out), ConflictSeverity::Warning);
    assert_eq!(table.get(inp, if_out), ConflictSeverity::Error);
    assert_eq!(table.get(if_out, inp), ConflictSeverity::Error);

    let overrides = table.overrides();
    let keys: Vec<String> = overrides.keys().map(|pair| pair.key()).collect();
    assert_eq!(keys, vec!["input:interface_output", "output:output"]);
    assert_eq!(ConflictTable::from_overrides(&overrides), table);

    table.reset_to_defaults();
    assert!(table.is_default());
    assert_eq!(table, ConflictTable::defaults());
    assert!(table.overrides().is_empty());

    assert_eq!(ConflictSeverity::Ok.next(), ConflictSeverity::Warning);
    assert_eq!(ConflictSeverity::Warning.next(), ConflictSeverity::Error);
    assert_eq!(ConflictSeverity::Error.next(), ConflictSeverity::Ok);
}

/// Canonical spellings and pair keys round-trip cleanly; unknown, malformed or non-canonical
/// inputs are refused.
#[test]
fn parsing_accepts_all_canonical_keys_and_refuses_invalid_inputs() {
    for kind in ConnectionKind::ALL {
        assert_eq!(ConnectionKind::parse(kind.as_str()), Some(kind));
        assert!(!kind.label().is_empty());
        let encoded = serde_json::to_string(&kind).unwrap();
        assert_eq!(serde_json::from_str::<ConnectionKind>(&encoded).unwrap(), kind);
    }
    for bad in ["", "Output", "passive ", " passive", "interface_unknown", "power", "sheet_input"] {
        assert_eq!(ConnectionKind::parse(bad), None, "unexpectedly accepted `{bad}`");
        let err = serde_json::from_str::<ConnectionKind>(&json!(bad).to_string()).unwrap_err().to_string();
        assert!(err.contains("unknown ERC connection kind"), "unexpected error for `{bad}`: {err}");
    }

    for (severity, canonical_json) in
        [(ConflictSeverity::Ok, r#""ok""#), (ConflictSeverity::Warning, r#""warning""#), (ConflictSeverity::Error, r#""error""#)]
    {
        assert_eq!(ConflictSeverity::parse(severity.as_str()), Some(severity));
        assert_eq!(serde_json::from_str::<ConflictSeverity>(canonical_json).unwrap(), severity);
        assert_eq!(serde_json::to_string(&severity).unwrap(), canonical_json);
    }
    for bad in ["", "Ok", "warn", "fatal", "error "] {
        assert_eq!(ConflictSeverity::parse(bad), None, "unexpectedly accepted `{bad}`");
        assert!(serde_json::from_str::<ConflictSeverity>(&json!(bad).to_string()).is_err(), "accepted `{bad}` as JSON");
    }
    for bad in [r#"{"warning":null}"#, r#"["warning"]"#, "null", "1", "true"] {
        assert!(serde_json::from_str::<ConflictSeverity>(bad).is_err(), "accepted non-string JSON `{bad}`");
    }

    for pair in ConflictPair::all() {
        let key = pair.key();
        assert_eq!(ConflictPair::parse_key(&key), Some(pair));
        let reversed = format!("{}:{}", pair.second().as_str(), pair.first().as_str());
        assert_eq!(ConflictPair::parse_key(&reversed), Some(pair));
    }
    for bad in ["", "output", "output:", ":output", "output:output:output", "output:unknown", "unknown:output"] {
        assert_eq!(ConflictPair::parse_key(bad), None, "unexpectedly accepted key `{bad}`");
    }
}
