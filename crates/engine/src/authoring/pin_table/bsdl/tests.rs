use super::*;
use crate::{Session, board::definition::read_saved, library::sources};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// Ports of the synthetic 100-pin device: name, bit count and whether it is a vector.
const PORTS: [(&str, usize, bool); 13] = [
    ("TCK", 1, false),
    ("TMS", 1, false),
    ("TDI", 1, false),
    ("TRST_N", 1, false),
    ("TDO", 1, false),
    ("PA", 32, true),
    ("PB", 32, true),
    ("ADDR", 16, true),
    ("RESET_N", 1, false),
    ("CLKOUT", 1, false),
    ("VCC", 6, true),
    ("GND", 6, true),
    ("NC", 1, false),
];

/// A pin-map string over [`PORTS`] that gives the `n`-th bit (0-based, declaration order)
/// the pad `pad(n)`, written as one `&`-joined string per port.
fn pin_map(pad: impl Fn(usize) -> String) -> String {
    let mut next = 0;
    let mut parts = Vec::new();
    for (port, width, vector) in PORTS {
        let pads: Vec<String> = (next..next + width).map(&pad).collect();
        next += width;
        parts.push(if vector { format!("\"{port}:({})", pads.join(", ")) } else { format!("\"{port}:{}", pads[0]) });
    }
    parts.join(",\" &\n      ") + "\""
}

/// FBGA ball names: rows A to K without I, columns 1 to 10.
fn ball(n: usize) -> String {
    let rows = ['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'J', 'K'];
    format!("{}{}", rows[n / 10], n % 10 + 1)
}

/// The done-test fixture: a 100-pin device with a TQFP100 and an FBGA100 pin map.
fn synthetic_bsdl() -> String {
    format!(
        r#"-- Synthetic BSDL fixture: 100 boundary-scan pins, two packages.
entity SYNTH100 is
  generic (PHYSICAL_PIN_MAP : string := "TQFP100");
  port (
    TCK, TMS, TDI, TRST_N : in bit;
    TDO : out bit;
    PA : inout bit_vector(0 to 31);
    PB : inout bit_vector(31 downto 0);
    ADDR : out bit_vector(0 to 15);
    RESET_N : in bit;
    CLKOUT : buffer bit;
    VCC : linkage bit_vector(1 to 6);
    GND : linkage bit_vector(1 to 6);
    NC : linkage bit
  );
  use STD_1149_1_2001.all;
  attribute COMPONENT_CONFORMANCE of SYNTH100 : entity is "STD_1149_1_2001";
  attribute PIN_MAP of SYNTH100 : entity is PHYSICAL_PIN_MAP;
  constant TQFP100 : PIN_MAP_STRING :=
      {tqfp};
  constant FBGA100 : PIN_MAP_STRING :=
      {fbga};
  attribute TAP_SCAN_IN of TDI : signal is true;
  attribute BOUNDARY_LENGTH of SYNTH100 : entity is 3;
  attribute BOUNDARY_REGISTER of SYNTH100 : entity is
    "2 (BC_1, PA(0), input, X)," &
    "1 (BC_1, *, control, 0)," &
    "0 (BC_1, TDO, output3, X, 1, 0, Z)";
end SYNTH100;
"#,
        tqfp = pin_map(|n| (n + 1).to_string()),
        fbga = pin_map(ball),
    )
}

/// A small device in upper case with CRLF line ends, comments and a split pin map.
const SMALL: &str = "-- tiny device\r\nENTITY Tiny IS\r\n  GENERIC (PHYSICAL_PIN_MAP : STRING := \"SOIC8\");\r\n  PORT (A, B : IN BIT; -- port (FAKE : in bit);\r\n    Y : OUT BIT; VDD, VSS : LINKAGE BIT; NC1 : LINKAGE BIT);\r\n  CONSTANT soic8 : PIN_MAP_STRING := \"A:1, B:2, Y:3,\" & -- split\r\n    \"VDD:(8), VSS:4, NC1:5\";\r\nEND Tiny;\r\n";

fn numbered(count: usize) -> Vec<String> {
    (1..=count).map(|n| n.to_string()).collect()
}

/// A native footprint document with the given pad numbers on a grid.
fn footprint_document(id: &str, pads: &[String]) -> Value {
    let pads: Vec<Value> = pads
        .iter()
        .enumerate()
        .map(|(index, number)| {
            json!({
                "number": number,
                "center": {"x_nm": (index % 25) as i64 * 600_000, "y_nm": (index / 25) as i64 * 2_000_000},
                "width_nm": 300_000,
                "height_nm": 1_500_000,
                "rotation": 0,
                "shape": "rectangle",
                "copper": "component_side"
            })
        })
        .collect();
    json!({
        "format": "pcbcraft-footprint/1",
        "library": "bsdl-fixture",
        "id": id,
        "revision": 1,
        "name": "BSDL fixture footprint",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "test fixture", "locator": "bsdl tests"},
        "pads": pads,
        "graphics": []
    })
}

/// A footprint read through the same loader as saved library definitions.
fn footprint(id: &str, pads: &[String]) -> Arc<FootprintDefinition> {
    read_saved(&serde_json::to_vec(&footprint_document(id, pads)).unwrap()).unwrap()
}

fn kinds(findings: &[PackageFinding]) -> Vec<PackageFindingKind> {
    findings.iter().map(|finding| finding.kind).collect()
}

/// Done test: a BSDL file for a 100-pin part with two packages gives a 100-pin preview with
/// types set; mapping to the 100-pin QFP footprint maps all 100 pins in one step, and the
/// second package, given no footprint, is listed as not mapped.
#[test]
fn hundred_pin_bsdl_previews_types_and_maps_the_qfp_package_in_one_step() {
    let text = synthetic_bsdl();
    let qfp = footprint("tqfp-100", &numbered(100));
    let preview = preview(&text, &BTreeMap::from([("tqfp100".to_owned(), qfp)])).unwrap();

    assert_eq!(preview.entity, "SYNTH100");
    assert_eq!(preview.default_package.as_deref(), Some("TQFP100"));
    assert_eq!(preview.pins.len(), 100);
    assert_eq!(preview.table.rows.len(), 100);
    assert!(preview.table.findings.is_empty(), "{:?}", preview.table.findings);
    assert!(preview.table.can_accept());
    assert!(preview.table.rows.iter().all(|row| row.electrical_type.is_some()));
    let typed = |name: &str| preview.pins.iter().find(|pin| pin.name == name).unwrap().electrical_type;
    assert_eq!(typed("TCK"), ElectricalType::Input);
    assert_eq!(typed("TDO"), ElectricalType::Output);
    assert_eq!(typed("PA[0]"), ElectricalType::Bidirectional);
    assert_eq!(typed("ADDR[15]"), ElectricalType::Output);
    assert_eq!(typed("CLKOUT"), ElectricalType::Output);
    assert_eq!(typed("VCC[1]"), ElectricalType::PowerIn);
    assert_eq!(typed("GND[6]"), ElectricalType::PowerIn);
    assert_eq!(typed("NC"), ElectricalType::NoConnect);
    // Preview rows carry the same types the pins report.
    for (row, pin) in preview.table.rows.iter().zip(&preview.pins) {
        assert_eq!(row.number.as_deref(), Some(pin.number.as_str()));
        assert_eq!(row.electrical_type, Some(pin.electrical_type));
    }

    let [qfp_package, bga_package] = preview.packages.as_slice() else {
        panic!("expected two packages: {:?}", preview.packages);
    };
    assert_eq!(qfp_package.name, "TQFP100");
    assert_eq!(qfp_package.status, PackageStatus::Mapped);
    assert!(qfp_package.findings.is_empty(), "{:?}", qfp_package.findings);
    assert_eq!(qfp_package.mapped_terminal_count, 100);
    assert_eq!(qfp_package.pad_count, 100);
    let package = qfp_package.package.as_ref().unwrap();
    assert_eq!(package.name, "TQFP100");
    assert_eq!(package.footprint, Reference { library: "bsdl-fixture".into(), id: "tqfp-100".into(), revision: 1 });
    assert_eq!(package.mapping.len(), 100);
    assert!(package.mapping.iter().all(|(terminal, pads)| pads == &vec![terminal.clone()]));
    assert!(package.unconnected_pads.is_empty());
    package.validate().unwrap();

    assert_eq!(bga_package.name, "FBGA100");
    assert_eq!(bga_package.status, PackageStatus::NotMapped);
    assert!(bga_package.package.is_none() && bga_package.footprint.is_none());
    assert!(bga_package.findings.is_empty(), "{:?}", bga_package.findings);
    assert_eq!(bga_package.mapped_terminal_count, 100);
    assert_eq!(bga_package.mapping["1"], ["A1"]);
    assert_eq!(bga_package.mapping["100"], ["K10"]);
    assert_eq!(preview.not_mapped(), ["FBGA100"]);
    assert!(preview.findings.is_empty());

    let reply = preview.to_json();
    assert_eq!(reply["pin_count"], 100);
    assert_eq!(reply["unit_count"], 3);
    assert_eq!(reply["preview"]["can_accept"], true);
    assert_eq!(reply["preview"]["can_generate"], true);
    assert_eq!(reply["packages"][0]["status"], "mapped");
    assert_eq!(reply["packages"][1]["status"], "not_mapped");
    assert_eq!(reply["not_mapped"], json!(["FBGA100"]));
    assert_eq!(
        reply["pins"][5],
        json!({"number":"6","name":"PA[0]","port":"PA","index":0,"mode":"inout","electrical_type":"bidirectional","unit":"part-1","side":"right"})
    );
    assert_eq!(reply["created"], false);
    assert_eq!(reply["saved"], false);
}

/// The same done test through the shared engine command: the footprint is resolved from a loaded
/// library by exact revision, and the session is unchanged.
#[test]
fn preview_bsdl_command_maps_a_loaded_footprint_and_changes_nothing() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let documents = BTreeMap::from([
        (
            "library.json".to_owned(),
            json!({"format":"pcbcraft-library/1","id":"bsdl-fixture","name":"BSDL fixture","license":"MIT OR Apache-2.0"}).to_string(),
        ),
        ("footprints/tqfp-100.json".to_owned(), footprint_document("tqfp-100", &numbered(100)).to_string()),
    ]);
    session.execute(sources::LOAD, &json!({"source":"personal","documents":documents})).unwrap();
    let before = session.inspect();
    let revision = session.revision();
    let reference = json!({"library":"bsdl-fixture","id":"tqfp-100","revision":1});
    let reply = session.execute(sources::PREVIEW_BSDL, &json!({"text": synthetic_bsdl(), "footprints": {"TQFP100": reference}})).unwrap();

    assert_eq!(session.inspect(), before);
    assert_eq!(session.revision(), revision);
    assert_eq!(reply["pin_count"], 100);
    assert_eq!(reply["preview"]["rows"].as_array().map(Vec::len), Some(100));
    assert_eq!(reply["preview"]["findings"], json!([]));
    assert_eq!(reply["packages"][0]["status"], "mapped");
    assert_eq!(reply["packages"][0]["package"]["mapping"].as_object().map(|mapping| mapping.len()), Some(100));
    assert_eq!(reply["packages"][0]["package"]["footprint"], reference);
    assert_eq!(reply["not_mapped"], json!(["FBGA100"]));

    // Without footprints, no package is chosen: both are listed as not mapped.
    let unmapped = session.execute(sources::PREVIEW_BSDL, &json!({"text": synthetic_bsdl()})).unwrap();
    assert_eq!(unmapped["not_mapped"], json!(["TQFP100", "FBGA100"]));
    assert_eq!(unmapped["packages"][0]["package"], Value::Null);

    // A footprint that is not loaded is refused by name, never replaced by another.
    let missing = json!({"TQFP100": {"library":"bsdl-fixture","id":"tqfp-100","revision":2}});
    let error = session.execute(sources::PREVIEW_BSDL, &json!({"text": synthetic_bsdl(), "footprints": missing})).unwrap_err().to_string();
    assert!(error.contains("Unavailable Footprint bsdl-fixture/tqfp-100 revision 2"), "{error}");
    let unknown = json!({"QFN32": reference});
    let error = session.execute(sources::PREVIEW_BSDL, &json!({"text": synthetic_bsdl(), "footprints": unknown})).unwrap_err().to_string();
    assert!(error.contains("No pin map is named QFN32") && error.contains("TQFP100, FBGA100"), "{error}");
    assert!(
        session.execute(sources::PREVIEW_BSDL, &json!({"text": synthetic_bsdl(), "footprints": {"TQFP100": {"library":"bsdl-fixture"}}})).is_err()
    );
    assert!(session.execute(sources::PREVIEW_BSDL, &json!({"footprints": {}})).is_err());
    assert!(session.execute(sources::PREVIEW_BSDL, &json!({"text": "entity X is"})).is_err());
    assert_eq!(session.inspect(), before);
}

/// Vector bits follow the declared range from its left bound, for `to` and `downto`.
#[test]
fn vector_pins_follow_the_declared_range_order() {
    let bsdl = parse(&synthetic_bsdl()).unwrap();
    let names: Vec<&str> = bsdl.pins.iter().map(|pin| pin.name.as_str()).collect();
    assert_eq!(&names[..6], ["TCK", "TMS", "TDI", "TRST_N", "TDO", "PA[0]"]);
    assert_eq!(names[36], "PA[31]");
    assert_eq!(names[37], "PB[31]");
    assert_eq!(names[68], "PB[0]");
    assert_eq!(names[69], "ADDR[0]");
    assert_eq!(names[87], "VCC[1]");
    assert_eq!(names[99], "NC");
    assert_eq!(bsdl.pins[37].index, Some(31));
    assert_eq!(bsdl.pins[99].index, None);
    assert!(bsdl.pins.iter().enumerate().all(|(index, pin)| pin.number == (index + 1).to_string()));
}

/// Names at the limit are valid, including the index appended to each expanded vector pin.
#[test]
fn pin_name_limit_includes_the_vector_index() {
    let scalar = "S".repeat(MAX_PIN_NAME_CHARS);
    let vector = "V".repeat(MAX_PIN_NAME_CHARS - "[0]".len());
    let text = format!("entity X is port ({scalar} : in bit; {vector} : out bit_vector(0 to 0)); end X;");
    let result = preview(&text, &BTreeMap::new()).unwrap();
    assert!(result.table.can_accept());
    assert_eq!(result.table.rows[0].name.as_deref(), Some(scalar.as_str()));
    assert_eq!(result.table.rows[1].name, Some(format!("{vector}[0]")));
    assert_eq!(result.table.to_json()["can_generate"], true);

    for (declaration, name) in [
        (format!("{scalar}S : in bit"), format!("{scalar}S")),
        (format!("{vector}V : out bit_vector(0 to 0)"), format!("{vector}V[0]")),
        // The first element fits; the second needs another digit.
        (format!("{vector} : out bit_vector(9 to 10)"), format!("{vector}[10]")),
    ] {
        let error = parse(&format!("entity X is port ({declaration}); end X;")).unwrap_err();
        assert!(error.contains(&name) && error.contains(&format!("{MAX_PIN_NAME_CHARS} characters")), "{error}");
    }
}

/// More than 42 pins split into units of 42 in declaration order; each fits one full left and
/// one full right side, and the generated table generates a symbol unchanged.
#[test]
fn large_devices_split_into_units_that_generate() {
    let bsdl = parse(&synthetic_bsdl()).unwrap();
    let units: Vec<&str> = bsdl.pins.iter().map(|pin| pin.unit.as_str()).collect();
    assert!(units[..42].iter().all(|unit| *unit == "part-1"));
    assert!(units[42..84].iter().all(|unit| *unit == "part-2"));
    assert!(units[84..].iter().all(|unit| *unit == "part-3"));
    for unit in ["part-1", "part-2", "part-3"] {
        let pins = || bsdl.pins.iter().filter(move |pin| pin.unit == unit);
        assert!(pins().filter(|pin| pin.side == PinSide::Left).count() <= MAX_PINS_PER_LONE_SIDE, "{unit}");
        assert!(pins().filter(|pin| pin.side == PinSide::Right).count() <= MAX_PINS_PER_LONE_SIDE, "{unit}");
    }
    assert_eq!(bsdl.pins[0].side, PinSide::Left);
    let generated = crate::authoring::pin_table::generate_from_params(&json!({"text": bsdl.pin_table_text()})).unwrap();
    assert_eq!(generated["findings"], json!([]));
    assert_eq!(generated["draft"]["unit_order"], json!(["part-1", "part-2", "part-3"]));

    let small = parse(SMALL).unwrap();
    assert!(small.pins.iter().all(|pin| pin.unit == DEFAULT_UNIT));
}

/// Keywords are case-insensitive, comments and CRLF line ends are ignored, strings joined by
/// `&` form one pin map, a scalar may own a pad list, and a BOM is skipped.
#[test]
fn small_upper_case_file_with_comments_and_split_pin_map_previews_cleanly() {
    let bsdl = parse(&format!("\u{feff}{SMALL}")).unwrap();
    assert_eq!(bsdl.entity, "Tiny");
    assert_eq!(bsdl.pins.iter().map(|pin| pin.name.as_str()).collect::<Vec<_>>(), ["A", "B", "Y", "VDD", "VSS", "NC1"]);
    assert_eq!(bsdl.packages.len(), 1);
    assert_eq!(bsdl.packages[0].name, "soic8");
    assert_eq!(bsdl.packages[0].line, 6);
    assert_eq!(
        bsdl.pin_table_text(),
        "Number\tName\tType\tUnit\tSide\n1\tA\tinput\tmain\tleft\n2\tB\tinput\tmain\tleft\n3\tY\toutput\tmain\tright\n4\tVDD\tpower_in\tmain\tleft\n5\tVSS\tpower_in\tmain\tleft\n6\tNC1\tno_connect\tmain\tleft\n"
    );
    assert_eq!(pin_table_text(SMALL).unwrap(), bsdl.pin_table_text());
    let cleaned = bsdl.preview(&BTreeMap::new()).unwrap();
    assert!(cleaned.findings.is_empty(), "{:?}", cleaned.findings);
    assert!(cleaned.table.can_accept());
    let package = &cleaned.packages[0];
    assert_eq!(package.status, PackageStatus::NotMapped);
    assert_eq!(package.mapping["4"], ["8"]);
    assert_eq!(package.mapping["5"], ["4"]);
    assert_eq!(package.pad_count, 6);

    // A single bit may own several pads; pad 6 is absent from this footprint, so every pad maps.
    let multi = SMALL.replace("VDD:(8)", "VDD:(7, 8)");
    let pads: Vec<String> = ["1", "2", "3", "4", "5", "7", "8"].into_iter().map(str::to_owned).collect();
    let mapped = preview(&multi, &BTreeMap::from([("SOIC8".to_owned(), footprint("soic-8", &pads))])).unwrap();
    assert_eq!(mapped.packages[0].status, PackageStatus::Mapped, "{:?}", mapped.packages[0].findings);
    assert_eq!(mapped.packages[0].package.as_ref().unwrap().mapping["4"], ["7", "8"]);
}

/// Linkage ports are typed from their names; other modes from the mode.
#[test]
fn linkage_ports_are_typed_by_name() {
    for name in ["VCC", "vccint", "VDDIO_1", "GND", "AGND2", "VREF", "VSS"] {
        assert_eq!(linkage_type(name), ElectricalType::PowerIn, "{name}");
    }
    for name in ["NC", "nc3", "N_C", "DNC", "NC_7", "NO_CONNECT", "NOCONNECT_2"] {
        assert_eq!(linkage_type(name), ElectricalType::NoConnect, "{name}");
    }
    for name in ["XTAL1", "ANALOG_IN", "NCO", "VSYNC"] {
        assert_eq!(linkage_type(name), ElectricalType::Passive, "{name}");
    }
    assert_eq!(PortMode::Buffer.electrical_type("VCC"), ElectricalType::Output);
    assert_eq!(PortMode::In.electrical_type("GND"), ElectricalType::Input);
}

/// Every pin-map problem is a package finding; the package is not mapped and the pins still preview.
#[test]
fn pin_map_problems_are_package_findings() {
    let text = "entity F is\n  port (A : in bit; B : out bit_vector(0 to 1); C : inout bit; D : in bit; E : in bit);\n  constant P1 : PIN_MAP_STRING := \"A:1, Z:2, a:3, B:(4), C:LONGPADNAME9, D:1\";\n  constant P2 : PIN_MAP_STRING := \"A:1 B:2\";\n  constant P3 : PIN_MAP_STRING := \"\";\nend F;\n";
    let preview = preview(text, &BTreeMap::new()).unwrap();
    assert!(preview.table.can_accept());
    assert_eq!(preview.packages.len(), 3);
    let p1 = &preview.packages[0];
    assert_eq!(p1.status, PackageStatus::Findings);
    assert_eq!(
        kinds(&p1.findings),
        [
            PackageFindingKind::UnknownPort,
            PackageFindingKind::DuplicatePort,
            PackageFindingKind::PadCountMismatch,
            PackageFindingKind::InvalidPad,
            PackageFindingKind::PadMappedTwice,
            PackageFindingKind::MissingPort,
        ]
    );
    assert_eq!(p1.findings[0].port.as_deref(), Some("Z"));
    assert_eq!(p1.findings[4].pad.as_deref(), Some("1"));
    assert_eq!(p1.findings[5].port.as_deref(), Some("E"));
    assert!(p1.package.is_none());
    for package in &preview.packages[1..] {
        assert_eq!(kinds(&package.findings), [PackageFindingKind::InvalidPinMap], "{}", package.name);
        assert!(package.mapping.is_empty());
    }
    assert!(preview.packages[1].findings[0].message.contains("expected `,` after the pads of port A"));
    assert!(preview.packages[2].findings[0].message.contains("empty"));
    assert_eq!(preview.not_mapped(), ["P1", "P2", "P3"]);
}

/// A named footprint must match the pin map pad for pad; differences are findings, not guesses.
#[test]
fn footprint_pad_differences_are_findings() {
    let pads = numbered(7);
    let preview = preview(SMALL, &BTreeMap::from([("SOIC8".to_owned(), footprint("soic-8", &pads))])).unwrap();
    let package = &preview.packages[0];
    assert_eq!(package.status, PackageStatus::Findings);
    assert!(package.package.is_none());
    assert_eq!(package.footprint.as_ref().map(|reference| reference.id.as_str()), Some("soic-8"));
    assert_eq!(kinds(&package.findings), [PackageFindingKind::UnknownPad, PackageFindingKind::UnmappedPad, PackageFindingKind::UnmappedPad]);
    assert_eq!(package.findings[0].pad.as_deref(), Some("8"));
    assert_eq!(package.findings[1].pad.as_deref(), Some("6"));
    assert_eq!(package.findings[2].pad.as_deref(), Some("7"));
    assert_eq!(preview.not_mapped(), ["soic8"]);
}

/// File-level findings: no pin map at all, or a default package that is not declared.
#[test]
fn missing_pin_maps_and_unknown_default_package_are_file_findings() {
    let none = preview("entity X is port (A : in bit); end X;", &BTreeMap::new()).unwrap();
    assert_eq!(none.findings.iter().map(|finding| finding.kind).collect::<Vec<_>>(), [FileFindingKind::NoPinMap]);
    assert!(none.packages.is_empty() && none.not_mapped().is_empty());
    let undefined = SMALL.replace("\"SOIC8\"", "\"UNDEFINED\"");
    let unknown = preview(&undefined, &BTreeMap::new()).unwrap();
    assert_eq!(unknown.findings.iter().map(|finding| finding.kind).collect::<Vec<_>>(), [FileFindingKind::UnknownDefaultPackage]);
    assert_eq!(unknown.default_package.as_deref(), Some("UNDEFINED"));
    assert_eq!(serde_json::to_value(&unknown.findings[0]).unwrap()["kind"], "unknown_default_package");
}

/// Files the reader cannot describe exactly are refused with the reason, never half-read.
#[test]
fn malformed_files_are_refused() {
    let refused = |text: &str, expected: &str| {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text:?}: {error}");
    };
    refused("port (A : in bit);", "No `entity`");
    refused("entity X is port (A : sideways bit); end X;", "port mode");
    refused("entity X is port (A : in std_logic); end X;", "port type");
    refused("entity X is port (A : in bit_vector(0 downto 3)); end X;", "empty range");
    refused("entity X is port (A : in bit_vector(3 to 0)); end X;", "empty range");
    refused("entity X is port (A : in bit_vector(0 upto 3)); end X;", "`to` or `downto`");
    refused("entity X is port (A : in bit_vector(0 to 1024)); end X;", "more than 1024 pins");
    refused("entity X is port (A : in bit_vector(0 to 1000); B : in bit_vector(0 to 23)); end X;", "more than 1024 pins");
    refused("entity X is port (A : in bit; a : out bit); end X;", "declared twice");
    refused("entity X is port (A : in bit); port (B : in bit); end X;", "more than one port list");
    refused("entity X is end X;", "no ports");
    refused("entity X is port (A : in bit);", "has no `end`");
    refused("entity X is port (A : in bit);\nconstant P : PIN_MAP_STRING := \"A:1\n\";\nend X;", "Line 2: unterminated string");
    refused(
        "entity X is port (A : in bit); constant P : PIN_MAP_STRING := \"A:1\"; constant p : PIN_MAP_STRING := \"A:2\"; end X;",
        "declared twice",
    );
    refused("entity X is port (A : in bit); constant P : PIN_MAP_STRING := 5; end X;", "must be a string");
    refused(&"-".repeat(MAX_BYTES + 1), "at most 1048576 bytes");
    refused(&format!("entity X is port ({} : in bit_vector(1 to 1024)); end X;", "A".repeat(65)), "exceeds 64 characters");

    let mut many = String::from("entity X is port (A : in bit);\n");
    for index in 0..=MAX_PACKAGES {
        many.push_str(&format!("constant P{index} : PIN_MAP_STRING := \"A:1\";\n"));
    }
    many.push_str("end X;\n");
    refused(&many, "at most 64 pin maps");

    let widest = parse("entity X is port (A : in bit_vector(1 to 1024)); end X;").unwrap();
    assert_eq!(widest.pins.len(), MAX_TERMINALS);
    assert_eq!(widest.pins.iter().map(|pin| pin.unit.as_str()).collect::<BTreeSet<_>>().len(), MAX_TERMINALS.div_ceil(PINS_PER_UNIT));
    // Other constants and statements are skipped, including parentheses and strings.
    let skipped = parse(
        "entity X is generic (N : integer := 3); port (A : in bit); constant K : integer := (1 + 2); attribute Q of X : entity is \"a; b\" & \"(\"; end X;",
    );
    assert_eq!(skipped.unwrap().default_package, None);
}

/// Footprint keys name declared packages once each, case-insensitively.
#[test]
fn footprint_keys_must_name_declared_packages_once() {
    let soic = footprint("soic-8", &numbered(8));
    let error = preview(SMALL, &BTreeMap::from([("QFN8".to_owned(), soic.clone())])).unwrap_err();
    assert!(error.contains("No pin map is named QFN8; this file declares soic8."), "{error}");
    let twice = BTreeMap::from([("SOIC8".to_owned(), soic.clone()), ("soic8".to_owned(), soic)]);
    assert!(preview(SMALL, &twice).unwrap_err().contains("more than once"));
}

/// The `footprints` parameter accepts exact references only, and its schema says the same.
#[test]
fn footprints_value_is_validated_exactly() {
    let reference = json!({"library":"bsdl-fixture","id":"tqfp-100","revision":1});
    let accepted = validate_footprints_value(&json!({"TQFP100": reference})).unwrap();
    assert_eq!(accepted["TQFP100"], Reference { library: "bsdl-fixture".into(), id: "tqfp-100".into(), revision: 1 });
    assert!(validate_footprints_value(&json!({})).unwrap().is_empty());
    let max = json!({"P": {"library":"a","id":"b","revision":u32::MAX}});
    assert_eq!(validate_footprints_value(&max).unwrap()["P"].revision, u32::MAX);
    let too_many: serde_json::Map<String, Value> = (0..=MAX_PACKAGES).map(|index| (format!("P{index}"), reference.clone())).collect();
    for bad in [
        json!([]),
        json!("TQFP100"),
        Value::Object(too_many),
        json!({"": reference}),
        json!({"P".repeat(65): reference}),
        json!({"P": {"library":"bsdl-fixture","id":"tqfp-100"}}),
        json!({"P": {"library":"bsdl-fixture","id":"tqfp-100","revision":1,"extra":true}}),
        json!({"P": {"library":"bsdl-fixture","id":"tqfp-100","revision":0}}),
        json!({"P": {"library":"bsdl-fixture","id":"tqfp-100","revision":u64::from(u32::MAX) + 1}}),
        json!({"P": {"library":"bsdl-fixture","id":"tqfp-100","revision":"1"}}),
        json!({"P": {"library":"BSDL","id":"tqfp-100","revision":1}}),
        json!({"P": {"library":"bsdl-fixture","id":"","revision":1}}),
        json!({"P": "bsdl-fixture/tqfp-100"}),
    ] {
        assert!(validate_footprints_value(&bad).is_err(), "{bad}");
    }
    let schema = footprints_schema();
    assert_eq!(schema["maxProperties"], MAX_PACKAGES);
    assert_eq!(schema["additionalProperties"]["required"], json!(["library", "id", "revision"]));
    assert_eq!(schema["additionalProperties"]["additionalProperties"], false);
}
