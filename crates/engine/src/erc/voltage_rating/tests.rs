use super::*;
use crate::{
    CommandError, Session,
    authoring::publishing::new_library,
    erc,
    library::{
        parts::{CATEGORY_FORMAT, Category, CategoryBinding, Field, Package, Reference},
        sources,
    },
    net_classes, net_labels,
    nets::{ClassTarget, NetAddress, intent},
    part_authoring::Record as Draft,
    part_instances::{PLACE_PART, SET_PART},
    persistence::{ENTRY_POINT, decode_documents, encode_documents},
    schematic::Point,
};
use serde_json::{Value as Json, json};

const LIBRARY: &str = "rating-test";
const LICENSE: &str = "MIT OR Apache-2.0";
const FIELD: &str = "fixture:voltage-rating";

fn apply(session: &mut Session, command: &str, mut params: Json) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)
}

/// A project whose library has the capacitors `unrated` and `rated`, the second fixed at 6.3 V.
fn session() -> Session {
    with_parts(&[("unrated", None), ("rated", Some("6.3"))])
}

mod chain_timing;
mod links;
mod polarity;

/// Build a test session with capacitor definitions in `LIBRARY`, using bundled
/// `capacitor-polarized` r1 for `"electrolytic"` and custom `pcbcraft-part/8` roles for
/// `"tantalum"` and `"ambiguous"`.
fn with_parts(parts: &[(&str, Option<&str>)]) -> Session {
    use crate::library::parts::CapacitorPolarity;
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let field = |name: &str, quantity, unit: &str| Field { name: name.into(), value_type: FieldType::Quantity { quantity, unit: unit.into() } };
    let category = Category {
        format: CATEGORY_FORMAT.into(),
        library: LIBRARY.into(),
        id: "capacitor".into(),
        revision: 1,
        name: "Capacitor".into(),
        license: LICENSE.into(),
        fields: BTreeMap::from([
            (FIELD.into(), field("Voltage rating", Quantity::Voltage, "V")),
            ("fixture:ripple".into(), field("Ripple current", Quantity::Current, "A")),
        ]),
    };
    let mut documents = sources::Documents::from([
        ("library.json".into(), new_library(LIBRARY, "Rating test", LICENSE).unwrap()),
        ("categories/capacitor.json".into(), category.encode().unwrap()),
    ]);
    session.execute(sources::LOAD, &json!({"source":LIBRARY,"documents":documents})).unwrap();
    for &(id, rating) in parts {
        let (symbol, revision) = if id == "electrolytic" { ("capacitor-polarized", 1) } else { ("capacitor", 3) };
        let mut draft = Draft::new_part(Reference { library: "basic-components".into(), id: symbol.into(), revision }).unwrap();
        let Draft::Part(part) = &mut draft else { panic!("expected a generic part") };
        part.id = id.into();
        part.name = format!("Capacitor {id}");
        part.capacitor_polarity = match id {
            "tantalum" => Some(CapacitorPolarity::Terminals { positive: "2".into(), negative: "1".into() }),
            "ambiguous" => Some(CapacitorPolarity::Unknown {}),
            _ => None,
        };
        part.use_authored_format();
        part.category = Some(CategoryBinding { definition: category.reference(), primary_value: None });
        if let Some(volts) = rating {
            part.fixed_parameters.insert(FIELD.into(), Value::Quantity { value: volts.into(), unit: "V".into() });
        }
        let footprint = Reference { library: "basic-components".into(), id: "capacitor-0603".into(), revision: 4 };
        let mapping = BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]);
        let package = Package { model: None, name: "Test".into(), footprint, mapping, unconnected_pads: Vec::new() };
        part.packages.insert("test".into(), package);
        let prepared = session.execute(sources::PREPARE_PART_PUBLICATION, &json!({"record":draft,"documents":documents})).unwrap();
        documents.extend(serde_json::from_value::<sources::Documents>(prepared["documents"].clone()).unwrap());
    }
    session.execute(sources::LOAD, &json!({"source":LIBRARY,"documents":documents})).unwrap();
    session
}

/// Place a capacitor with its pins on two named nets, and return its component ID.
fn place(session: &mut Session, definition: &str, x_nm: i64, nets: [&str; 2]) -> String {
    place_at(session, definition, [x_nm, 0], nets)
}

/// [`place`] at any point of the sheet.
fn place_at(session: &mut Session, definition: &str, [x_nm, y_nm]: [i64; 2], nets: [&str; 2]) -> String {
    let resolved = session.execute(sources::RESOLVE_PART, &json!({"library":LIBRARY,"definition":definition,"definition_revision":1})).unwrap();
    let params =
        json!({"library":LIBRARY,"definition":definition,"definition_revision":1,"definition_digest":resolved["digest"],"x_nm":x_nm,"y_nm":y_nm});
    apply(session, PLACE_PART, params).unwrap();
    let symbol = session.project().unwrap().symbols().last().unwrap();
    let (component, pins): (_, Vec<Point>) = (format!("component-{}", symbol.component), symbol.pins().to_vec());
    for (name, pin) in nets.into_iter().zip(pins) {
        apply(session, net_labels::ADD, json!({"name":name,"style":"local","x_nm":pin.x_nm,"y_nm":pin.y_nm})).unwrap();
    }
    component
}

/// The persistent address of a named net.
fn net(session: &Session, name: &str) -> NetAddress {
    let project = session.project().unwrap();
    let graph = project.borrowed_electrical_connectivity();
    let named = |terminal| graph.net_index_for(terminal).is_some_and(|net| graph.net_name(net) == name);
    let part = project.components().find_map(|part| {
        let pins = part.definition.pins().iter().map(|pin| pin.number.clone());
        pins.into_iter().find(|pin| project.component_terminals(part.ordinal, pin).any(named)).map(|pin| (part.ordinal, pin))
    });
    let net = project.persistent_terminal_nets().unwrap()[&part.unwrap()];
    NetAddress { project: project.id(), scope: project.net_scope(), net }
}

/// Declare the voltage of a net against another net, or against Earth.
fn declare(session: &mut Session, name: &str, volts: &str, basis: &str, reference: Option<&str>) {
    let target = json!({"kind":"net","address":net(session, name)});
    let voltage = voltage(session, volts, basis, reference);
    apply(session, intent::SET, json!({"version":1,"target":target,"intent":{"working_voltage":voltage}})).unwrap();
}

/// A working voltage declaration: `None` measures it against Earth, `Some(name)` against the
/// persistent address of the named net.
fn voltage(session: &Session, volts: &str, basis: &str, reference: Option<&str>) -> Json {
    let reference = reference.map_or(json!({"kind":"earth"}), |name| json!({"kind":"net","address":net(session, name)}));
    json!({"magnitude":{"value":volts,"unit":"V"},"basis":basis,"reference":reference})
}

fn rules(percent: u8) -> Json {
    json!({"rules":[{"category":{"library":LIBRARY,"id":"capacitor"},"field":FIELD,"percent":percent}]})
}

fn report(session: &Session) -> Report {
    check(session.project().unwrap(), session.revision())
}

/// The reasons of the unchecked parts, after making sure none of them counts as within its limit.
fn unchecked(session: &Session) -> Vec<Reason> {
    let report = report(session);
    assert_eq!(report.total_within_limit + report.total_findings, 0, "{report:?}");
    report.not_checked.into_iter().map(|part| part.reason).collect()
}

/// The issue's acceptance case: a 6.3 V capacitor between 5 V and ground is over 50 % of its rating
/// and within 100 % of it. The same capacitor without a rating is listed as not checked.
#[test]
fn a_capacitor_is_compared_with_the_usable_share_of_its_rating() {
    let mut session = session();
    let rated = place(&mut session, "rated", 0, ["VCC", "GND"]);
    declare(&mut session, "VCC", "5", "dc", Some("GND"));
    let unruled = report(&session);
    let totals = (unruled.total_within_limit, unruled.total_findings, unruled.total_not_checked);
    assert_eq!(totals, (0, 0, 0), "nothing is compared without a rule");
    apply(&mut session, SET, rules(50)).unwrap();
    let over = report(&session);
    assert_eq!((over.total_findings, over.total_errors, over.total_within_limit, over.total_not_checked), (1, 0, 0, 0));
    let finding = &over.findings[0];
    assert_eq!((&finding.part, finding.severity, finding.percent), (&rated, "warning", 50));
    let volts = [&finding.rating_volts, &finding.limit_volts, &finding.applied_volts, &finding.margin_volts];
    assert_eq!(volts, ["6.3", "3.15", "5", "-1.85"]);
    assert_eq!(finding.nets, ["VCC", "GND"]);
    assert_eq!(finding.message, format!("{}: 5 V between VCC and GND, over 50 % of its 6.3 V rating (3.15 V)", finding.reference));
    assert_eq!(finding.appearances.len(), 1);
    declare(&mut session, "VCC", "12", "dc", Some("GND"));
    let error = &report(&session).findings[0];
    assert_eq!((error.severity, &error.message), ("error", &format!("{}: 12 V between VCC and GND, over its 6.3 V rating", error.reference)));
    declare(&mut session, "VCC", "5", "dc", Some("GND"));

    apply(&mut session, SET, rules(100)).unwrap();
    let within = report(&session);
    assert_eq!((within.total_findings, within.total_within_limit, within.total_not_checked), (0, 1, 0));
    // The limit itself is allowed, one step over it is an error.
    declare(&mut session, "VCC", "6.3", "dc", Some("GND"));
    assert_eq!(report(&session).total_within_limit, 1);
    declare(&mut session, "VCC", "6.300000000000000001", "dc", Some("GND"));
    assert_eq!(report(&session).total_errors, 1);

    let unrated = place(&mut session, "unrated", 25_400_000, ["VCC", "GND"]);
    let mixed = report(&session);
    assert_eq!((mixed.total_findings, mixed.total_within_limit, mixed.total_not_checked), (1, 0, 1));
    assert_eq!((&mixed.not_checked[0].part, mixed.not_checked[0].reason), (&unrated, Reason::RatingMissing));
    // Requiring a rating does not give the part one.
    let requirement =
        json!({"component":unrated,"requirements":{(FIELD):{"operator":"at_least","value":{"type":"quantity","value":"10","unit":"V"}}}});
    apply(&mut session, SET_PART, requirement).unwrap();
    assert_eq!(report(&session).not_checked[0].reason, Reason::RatingOnlyRequired);

    session.execute(erc::RUN, &json!({})).unwrap();
    let (run, _) = session.erc_report().unwrap();
    assert_eq!((run.total_findings, run.voltage_rating().unwrap().total_findings), (1, 1));
}

/// A finding names the nets in the order of the part's pins, whichever net was drawn first.
#[test]
fn nets_follow_the_pin_order() {
    let mut session = session();
    place(&mut session, "rated", 0, ["VCC", "GND"]);
    place(&mut session, "rated", 25_400_000, ["HV", "GND"]);
    apply(&mut session, SET, rules(100)).unwrap();
    declare(&mut session, "VCC", "5", "dc", Some("GND"));
    declare(&mut session, "HV", "12", "dc", Some("GND"));
    let findings = report(&session).findings;
    assert_eq!(findings.iter().map(|finding| &finding.nets).collect::<Vec<_>>(), [&["HV".to_owned(), "GND".to_owned()]]);
}

/// Missing, separate and circular declarations leave the part unchecked.
#[test]
fn unknown_voltages_are_not_passes() {
    let mut session = session();
    place(&mut session, "rated", 0, ["VCC", "GND"]);
    apply(&mut session, SET, rules(100)).unwrap();
    assert_eq!(unchecked(&session), [Reason::VoltageUnknown]);
    // 5 V against Earth says nothing about a ground that is not tied to Earth.
    declare(&mut session, "VCC", "5", "dc", None);
    assert_eq!(unchecked(&session), [Reason::VoltageUnknown]);
    assert_eq!(report(&session).not_checked[0].nets, ["VCC", "GND"]);
    declare(&mut session, "GND", "0", "dc", None);
    assert_eq!(report(&session).total_within_limit, 1);
    // Once each net is measured against the other, their difference has two answers.
    place(&mut session, "rated", 25_400_000, ["A", "B"]);
    declare(&mut session, "A", "3", "dc", Some("B"));
    assert_eq!(report(&session).total_within_limit, 2);
    declare(&mut session, "B", "4", "dc", Some("A"));
    let circular = report(&session);
    assert_eq!((circular.total_within_limit, circular.total_not_checked), (1, 1));
    assert_eq!(circular.not_checked[0].reason, Reason::DeclarationUnclear);
}

/// The voltage runs through shared references: a small supply on a mains potential is small, while
/// the same supply against Earth carries the mains peak in either direction.
#[test]
fn voltages_are_measured_through_the_nearest_shared_reference() {
    let mut session = session();
    place(&mut session, "rated", 0, ["AUX", "HOT"]);
    place(&mut session, "rated", 25_400_000, ["AUX", "PE"]);
    place(&mut session, "rated", 50_800_000, ["AUX", "NEG"]);
    declare(&mut session, "AUX", "5", "dc", Some("HOT"));
    declare(&mut session, "HOT", "325", "peak_ac", None);
    declare(&mut session, "PE", "0", "dc", None);
    declare(&mut session, "NEG", "-5", "dc", Some("HOT"));
    apply(&mut session, SET, rules(100)).unwrap();
    let report = report(&session);
    let applied: Vec<_> = report.findings.iter().map(|finding| finding.applied_volts.as_str()).collect();
    assert_eq!((applied, report.total_within_limit, report.total_errors), (vec!["330", "10"], 1, 2));
}

/// A net takes the voltage its class declares, its own declaration wins, and classes that disagree
/// leave the part unchecked. A class measured against one of its own members skips that member.
#[test]
fn class_declarations_apply_to_their_nets() {
    let mut session = session();
    place(&mut session, "rated", 0, ["VCC", "GND"]);
    apply(&mut session, SET, rules(100)).unwrap();
    for (name, volts) in [("Low", "5"), ("High", "12")] {
        apply(&mut session, net_classes::CREATE, json!({"name":name,"rules":{}})).unwrap();
        let project = session.project().unwrap();
        let class = project.net_classes().definitions.iter().find(|class| class.name == name).unwrap().id;
        let target = json!({"kind":"net_class","project":project.id(),"class":class});
        let voltage = voltage(&session, volts, "dc", Some("GND"));
        apply(&mut session, intent::SET, json!({"version":1,"target":target,"intent":{"working_voltage":voltage}})).unwrap();
    }
    let classes = |session: &Session, names: &[&str]| -> Vec<Uuid> {
        session
            .project()
            .unwrap()
            .net_classes()
            .definitions
            .iter()
            .filter(|class| names.contains(&class.name.as_str()))
            .map(|class| class.id)
            .collect()
    };
    let assign = |session: &mut Session, name: &str, names: &[&str]| {
        let NetAddress { project, scope, net } = net(session, name);
        let target = json!(ClassTarget::Persistent { project, scope, net });
        let classes = classes(session, names);
        apply(session, crate::nets::SET_CLASSES, json!({"target":target,"classes":classes})).unwrap();
    };
    assign(&mut session, "VCC", &["Low"]);
    assign(&mut session, "GND", &["Low"]);
    assert_eq!(report(&session).total_within_limit, 1);
    assign(&mut session, "VCC", &["High"]);
    assert_eq!(report(&session).total_errors, 1);
    assign(&mut session, "VCC", &["High", "Low"]);
    assert_eq!(unchecked(&session), [Reason::DeclarationUnclear]);
    declare(&mut session, "VCC", "3.3", "dc", Some("GND"));
    assert_eq!(report(&session).total_within_limit, 1);
}

/// Rules are checked against the project's categories, undone as one step, and saved with one rule
/// per line. Without rules the file keeps its format.
#[test]
fn rules_are_validated_saved_and_undone() {
    let mut session = session();
    place(&mut session, "rated", 0, ["VCC", "GND"]);
    let plain = encode_documents(session.snapshot().unwrap()).unwrap();
    let category = json!({"library":LIBRARY,"id":"capacitor"});
    let row = |category: &Json, field: &str, percent: i64| json!({"category":category,"field":field,"percent":percent});
    let bad = [
        json!([row(&json!({"library":LIBRARY,"id":"resistor"}), FIELD, 50)]),
        json!([row(&category, "fixture:ripple", 50)]),
        json!([row(&category, FIELD, 0)]),
        json!([row(&category, FIELD, 101)]),
        json!([row(&category, FIELD, 50), row(&category, FIELD, 60)]),
    ];
    for rules in bad {
        assert!(matches!(apply(&mut session, SET, json!({"rules":rules})), Err(CommandError::InvalidParams(_))), "{rules}");
    }
    let inspected = session.execute(INSPECT, &json!({})).unwrap();
    assert_eq!(
        inspected["rating_rules"]["categories"],
        json!([{"category":category,"name":"Capacitor","parts":1,"fields":{(FIELD):"Voltage rating"}}])
    );

    let revision = session.revision();
    let mut dry = rules(50);
    dry["dry_run"] = json!(true);
    apply(&mut session, SET, dry).unwrap();
    assert_eq!(session.revision(), revision);
    apply(&mut session, SET, rules(50)).unwrap();
    let edited = session.revision();
    assert!(edited > revision);
    apply(&mut session, SET, rules(50)).unwrap();
    assert_eq!(session.revision(), edited, "the same rules add no history");

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let text = String::from_utf8(saved[ENTRY_POINT].to_vec()).unwrap();
    assert!(text.contains("\"format\": \"pcbcraft-project/81\""), "{text}");
    assert_eq!(text.lines().filter(|line| line.contains("\"percent\":50")).count(), 1);
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.rating_rules(), session.project().unwrap().rating_rules());
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), plain);
}

/// Values convert without rounding, and one that does not fit is not compared.
#[test]
fn quanta_are_exact() {
    for text in ["0", "5", "-5", "6.3", "0.000000000000000001", "-12.5"] {
        assert_eq!(decimal(quanta(text).unwrap()), text);
    }
    assert_eq!(quanta(&"9".repeat(36)), None);
}

/// Class hole overrides take precedence over ratings and ERC waivers without replacing either.
#[test]
fn class_hole_limits_preserve_ratings_and_erc_waivers() {
    let mut session = session();
    place(&mut session, "rated", 0, ["VCC", "GND"]);
    declare(&mut session, "VCC", "5", "dc", Some("GND"));
    apply(&mut session, SET, rules(50)).unwrap();
    let check = |session: &Session, format: &str, ratings: bool, waivers: bool| {
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Json = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], format);
        assert_eq!(entry.get("rating_rules").is_some(), ratings);
        assert_eq!(entry.get("erc_waivers").is_some(), waivers);
        let opened = decode_documents(&saved).unwrap();
        assert!(crate::persistence::has_current_write_formats(&saved, &opened));
        assert_eq!(encode_documents(opened).unwrap(), saved);
        if format == "pcbcraft-project/84" && ratings {
            let mut older = entry;
            older["format"] = json!(if waivers { "pcbcraft-project/82" } else { "pcbcraft-project/81" });
            let mut invalid = saved;
            invalid.insert(ENTRY_POINT.into(), serde_json::to_vec_pretty(&older).unwrap());
            assert!(decode_documents(&invalid).unwrap_err().contains("Class drill and slot limits require"));
        }
    };
    check(&session, "pcbcraft-project/81", true, false);
    let holes = json!({"min_plated_drill_nm":500_000});
    apply(&mut session, net_classes::CREATE, json!({"name":"Power","rules":holes})).unwrap();
    let id = session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == "Power").unwrap().id;
    let update = |session: &mut Session, limits: Json| {
        apply(session, net_classes::UPDATE, json!({"class":id,"name":"Power","rules":limits})).unwrap();
    };
    check(&session, "pcbcraft-project/84", true, false);
    update(&mut session, json!({}));
    check(&session, "pcbcraft-project/81", true, false);
    update(&mut session, holes);
    apply(&mut session, SET, json!({"rules":[]})).unwrap();
    check(&session, "pcbcraft-project/84", false, false);
    apply(&mut session, SET, rules(50)).unwrap();
    let key = report(&session).findings[0].key.clone();
    apply(&mut session, erc::waivers::WAIVE, json!({"finding":{"key":key},"reason":"Short pulses only"})).unwrap();
    check(&session, "pcbcraft-project/84", true, true);
    apply(&mut session, SET, json!({"rules":[]})).unwrap();
    check(&session, "pcbcraft-project/84", false, true);
    update(&mut session, json!({}));
    check(&session, "pcbcraft-project/82", false, true);
}

/// A waived part is neither over nor within its limit. A higher voltage counts it again.
#[test]
fn a_waiver_accepts_the_compared_voltages() {
    let mut session = session();
    let part = place(&mut session, "rated", 0, ["VCC", "GND"]);
    declare(&mut session, "VCC", "5", "dc", Some("GND"));
    apply(&mut session, SET, rules(50)).unwrap();
    let key = report(&session).findings[0].key.clone();
    assert_eq!(key, format!("{VOLTAGE_RATING_EXCEEDED}/{part}"));
    apply(&mut session, erc::waivers::WAIVE, json!({"finding":{"key":key},"reason":"Short pulses only"})).unwrap();
    let run = |session: &Session| erc::run(session.project().unwrap(), session.revision());
    let waived = run(&session);
    let ratings = waived.voltage_rating().unwrap();
    assert_eq!((ratings.total_findings, ratings.total_within_limit, ratings.total_not_checked, waived.waived.len()), (0, 0, 0, 1));
    declare(&mut session, "VCC", "6", "dc", Some("GND"));
    let higher = run(&session);
    assert_eq!((higher.voltage_rating().unwrap().total_findings, higher.waived.len()), (1, 0));
    assert_eq!(higher.stale_waivers[0].status, erc::waivers::Stale::Changed);
}

/// The power tree lists the findings of this rule and nothing else: none without a rule, the same
/// values as the check with one, and none once the finding is waived.
#[test]
fn the_power_tree_lists_the_unwaived_findings() {
    let mut session = session();
    let part = place(&mut session, "rated", 0, ["VCC", "GND"]);
    declare(&mut session, "VCC", "5", "dc", Some("GND"));
    let tree = |session: &Session| session.project().unwrap().power_tree(session.revision()).unwrap();
    assert_eq!((tree(&session).summary.voltage_warnings, tree(&session).voltage_warnings.len()), (0, 0));

    apply(&mut session, SET, rules(50)).unwrap();
    let (listed, checked) = (tree(&session), report(&session));
    assert_eq!((listed.summary.voltage_warnings, listed.voltage_warnings.len()), (1, 1));
    let (warning, finding) = (&listed.voltage_warnings[0], &checked.findings[0]);
    assert_eq!((&warning.component, warning.severity, &warning.key), (&part, "warning", &finding.key));
    assert_eq!([&warning.rating_volts, &warning.limit_volts, &warning.applied_volts], ["6.3", "3.15", "5"]);
    assert_eq!((&warning.nets, &warning.message), (&finding.nets, &finding.message));
    assert_eq!(serde_json::to_vec(&listed).unwrap(), serde_json::to_vec(&tree(&session)).unwrap());

    let key = finding.key.clone();
    apply(&mut session, erc::waivers::WAIVE, json!({"finding":{"key":key},"reason":"Short pulses only"})).unwrap();
    assert_eq!((tree(&session).summary.voltage_warnings, tree(&session).voltage_warnings.len()), (0, 0));
}

/// A part over its limit keeps the pair of nets it could not compare, so a waiver of the finding
/// does not hide that the part was only partly checked. Without a voltage over the limit, the
/// unknown pair leaves the part unchecked as before.
#[test]
fn a_part_over_its_limit_keeps_its_unknown_pair() {
    let volts = |text: &str| quanta(text).unwrap();
    let net = |id: u128, to_earth: Option<&str>| Chain {
        steps: [(Node::Net(Uuid::from_u128(id)), 0, 0)].into_iter().chain(to_earth.map(|v| (Node::Earth, volts(v), volts(v)))).collect(),
        stopped: None,
        circular: false,
    };
    let (high, ground, floating) = (net(1, Some("10")), net(2, Some("0")), net(3, None));
    let highest = |chain: &&Chain, other: &&Chain| chain.highest_to(other);
    let over = compare(volts("6.3"), 100, &[(0, &high), (1, &ground), (2, &floating)], highest).unwrap();
    assert!(over.over);
    assert_eq!((over.nets, over.applied), ([0, 1], volts("10")));
    assert_eq!(over.unknown, Some((Reason::VoltageUnknown, vec![0, 2])));
    let within = compare(volts("63"), 100, &[(0, &high), (1, &ground), (2, &floating)], highest).unwrap_err();
    assert_eq!(within, (Reason::VoltageUnknown, vec![0, 2]));
    assert!(compare(volts("6.3"), 100, &[(0, &high), (1, &ground)], highest).unwrap().unknown.is_none());
}

/// A derated limit keeps the fraction of a quantum that the percentage leaves, and a whole limit
/// reads as before.
#[test]
fn a_derated_limit_is_exact() {
    let rating = super::quanta("6.300000000000000001").unwrap();
    assert_eq!(super::hundredths(rating * 50), "3.1500000000000000005");
    assert_eq!(super::hundredths(super::quanta("6.3").unwrap() * 50), "3.15");
    assert_eq!(super::hundredths(-150), "-0.0000000000000000015");
}

/// Review comments beside voltage rating rules are owned through the `comments` field of the entry point, which
/// stays after the last comment is deleted. `false` is refused, and so are comments without the
/// field. Once the voltage rating rules are gone, the comment format owns them without it.
#[test]
fn rules_and_review_comments_are_saved_together() {
    use crate::{
        persistence::{Documents, ENTRY_POINT, decode_documents, encode_documents, has_current_write_formats, project_owns_comments},
        review_comments::{ADD, DELETE},
    };
    let save = |session: &Session| encode_documents(session.snapshot().unwrap()).unwrap();
    let header = |documents: &Documents| serde_json::from_slice::<Json>(&documents[ENTRY_POINT]).unwrap();
    let mut session = session();
    place(&mut session, "rated", 0, ["VCC", "GND"]);
    apply(&mut session, SET, rules(50)).unwrap();
    let alone = save(&session);
    assert!(header(&alone).get("comments").is_none() && !project_owns_comments(&alone[ENTRY_POINT]));

    let params = json!({"at":{"x_nm":0,"y_nm":0},"text":"Check","author":"Ada","expected_revision":session.revision()});
    let id = session.execute(ADD, &params).unwrap()["comment"].as_str().unwrap().to_owned();
    let path = format!("comments/{id}.json");
    let saved = save(&session);
    assert_eq!((&header(&saved)["format"], &header(&saved)["comments"]), (&json!("pcbcraft-project/81"), &json!(true)));
    assert!(saved.contains_key(&path) && project_owns_comments(&saved[ENTRY_POINT]));
    let opened = decode_documents(&saved).unwrap();
    assert!(has_current_write_formats(&saved, &opened));
    crate::assert_same_content(&session.snapshot().unwrap(), &opened);
    assert_eq!(encode_documents(opened).unwrap(), saved);

    let refused = |change: &dyn Fn(&mut Json)| {
        let mut documents = saved.clone();
        let mut entry = header(&saved);
        change(&mut entry);
        documents.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        (project_owns_comments(&documents[ENTRY_POINT]), decode_documents(&documents).unwrap_err())
    };
    let remove = |entry: &mut Json, field: &str| {
        entry.as_object_mut().unwrap().remove(field);
    };
    let (owned, error) = refused(&|entry| entry["comments"] = json!(false));
    assert!(!owned && error.contains("comments is true or omitted"), "{error}");
    let (owned, error) = refused(&|entry| remove(entry, "comments"));
    assert!(!owned && error.contains("review comments require"), "{error}");
    for earlier in ["pcbcraft-project/78", "pcbcraft-project/79"] {
        let (_, error) = refused(&|entry| {
            entry["format"] = json!(earlier);
            remove(entry, "rating_rules");
        });
        assert!(error.contains("comments not allowed"), "{earlier}: {error}");
    }

    let params = json!({"comment":id,"expected_revision":session.revision()});
    session.execute(DELETE, &params).unwrap();
    let emptied = save(&session);
    assert!(!emptied.contains_key(&path) && project_owns_comments(&emptied[ENTRY_POINT]));
    assert_eq!(emptied[ENTRY_POINT], saved[ENTRY_POINT]);
    assert_eq!(encode_documents(decode_documents(&emptied).unwrap()).unwrap(), emptied);

    apply(&mut session, SET, json!({"rules":[]})).unwrap();
    let left = save(&session);
    assert_eq!((&header(&left)["format"], header(&left).get("comments")), (&json!("pcbcraft-project/79"), None));
    assert!(project_owns_comments(&left[ENTRY_POINT]));
}

/// Rules and decoupling settings are saved together in the rules' format, which takes the decoupling
/// record as optional. Without rules the decoupling format is enough.
#[test]
fn rules_and_decoupling_are_saved_together() {
    use crate::{decoupling, persistence::has_current_write_formats};
    let save = |session: &Session| encode_documents(session.snapshot().unwrap()).unwrap();
    let mut session = session();
    place(&mut session, "rated", 0, ["VCC", "GND"]);
    apply(&mut session, decoupling::EDIT, json!({"default_max_distance_nm":3_000_000})).unwrap();
    let alone = save(&session);
    apply(&mut session, SET, rules(50)).unwrap();
    let saved = save(&session);
    let entry: Json = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], json!("pcbcraft-project/81"));
    assert_eq!(entry["decoupling"], json!({"max_distance_nm":3_000_000}));
    let opened = decode_documents(&saved).unwrap();
    assert!(has_current_write_formats(&saved, &opened));
    crate::assert_same_content(&session.snapshot().unwrap(), &opened);
    assert_eq!(encode_documents(opened).unwrap(), saved);
    apply(&mut session, SET, json!({"rules":[]})).unwrap();
    let header = |documents: &crate::persistence::Documents| serde_json::from_slice::<Json>(&documents[ENTRY_POINT]).unwrap()["format"].clone();
    assert_eq!((header(&alone), header(&save(&session))), (json!("pcbcraft-project/80"), json!("pcbcraft-project/80")));
}

/// A class via limit saves beside voltage rating rules, ERC waivers and custom placement columns
/// in a folder and in a `.pc` archive. Clearing the last limit returns the project to the earlier
/// format with those records unchanged, and class drill limits and a temperature-rise target ride
/// the same header.
#[test]
fn class_via_limit_preserves_ratings_waivers_and_placement_columns() {
    use crate::persistence::{decode_packed, encode_packed, has_current_write_formats};
    let mut session = session();
    place(&mut session, "rated", 0, ["VCC", "GND"]);
    declare(&mut session, "VCC", "5", "dc", Some("GND"));
    apply(&mut session, SET, rules(50)).unwrap();
    let key = report(&session).findings[0].key.clone();
    apply(&mut session, erc::waivers::WAIVE, json!({"finding":{"key":key},"reason":"Short pulses only"})).unwrap();
    apply(&mut session, crate::board::identity::CREATE_BOARD, json!({})).unwrap();
    let (board, layer) = {
        let board = session.project().unwrap().boards().next().unwrap();
        (board.target.board, board.layers()[0].id)
    };
    let content = json!({
        "name":"Assembly", "board":board, "units":"mm", "file_stem":"assembly", "gerber_layers":[layer], "drill":true,
        "placement_columns":[{"field":"reference","title":"Designator"}],
    });
    apply(&mut session, crate::board::output_recipe::SET_OUTPUT_RECIPE, json!({"recipe":Uuid::from_u128(0x86),"content":content})).unwrap();
    apply(&mut session, net_classes::CREATE, json!({"name":"Clock","rules":{}})).unwrap();
    let id = session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == "Clock").unwrap().id;
    let update = |session: &mut Session, limits: Json, via_limit: Json| {
        apply(session, net_classes::UPDATE, json!({"class":id,"name":"Clock","rules":limits,"max_via_count":via_limit})).unwrap();
    };
    // Save as a folder and as an archive, reopen both, and return the folder documents.
    let check = |session: &Session, format: &str| {
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Json = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], format);
        assert!(entry.get("rating_rules").is_some() && entry.get("erc_waivers").is_some(), "{entry}");
        assert_eq!(entry["output_recipes"][0]["content"]["placement_columns"][0]["title"], "Designator");
        let project = session.project().unwrap();
        let archive = decode_packed(&encode_packed(session.snapshot().unwrap()).unwrap()).unwrap();
        assert_eq!(archive.documents, saved);
        for opened in [decode_documents(&saved).unwrap(), decode_documents(&archive.documents).unwrap()] {
            assert!(has_current_write_formats(&saved, &opened));
            assert_eq!(opened.rating_rules(), project.rating_rules());
            assert_eq!(opened.erc_waivers(), project.erc_waivers());
            assert_eq!(opened.output_recipes(), project.output_recipes());
            assert_eq!(opened.net_classes().definitions, project.net_classes().definitions);
            assert_eq!(encode_documents(opened).unwrap(), saved);
        }
        saved
    };
    let before = check(&session, "pcbcraft-project/83");
    update(&mut session, json!({}), json!(2));
    let limited = check(&session, "pcbcraft-project/89");
    let entry: Json = serde_json::from_slice(&limited[ENTRY_POINT]).unwrap();
    assert_eq!(entry["net_classes"]["definitions"][0]["max_via_count"], 2);
    // Clearing the limit raises the class revision only: the other records are saved as before.
    update(&mut session, json!({}), Json::Null);
    let cleared = check(&session, "pcbcraft-project/83");
    let header = |saved: &crate::persistence::Documents| serde_json::from_slice::<Json>(&saved[ENTRY_POINT]).unwrap();
    for field in ["rating_rules", "erc_waivers", "output_recipes"] {
        assert_eq!(header(&cleared)[field], header(&before)[field], "{field}");
    }
    assert!(header(&cleared)["net_classes"]["definitions"][0].get("max_via_count").is_none());
    session.apply("edit.undo", &Json::Null).unwrap();
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(check(&session, "pcbcraft-project/83"), before);

    // A class drill limit shares the via limit header and stays when the via limit is cleared.
    let holes = json!({"min_plated_drill_nm":500_000});
    update(&mut session, holes.clone(), json!(2));
    let both = check(&session, "pcbcraft-project/89");
    let entry: Json = serde_json::from_slice(&both[ENTRY_POINT]).unwrap();
    assert_eq!(entry["net_classes"]["format"], net_classes::VIA_COUNT_FORMAT);
    update(&mut session, holes.clone(), Json::Null);
    let holes_only = check(&session, "pcbcraft-project/84");
    let entry: Json = serde_json::from_slice(&holes_only[ENTRY_POINT]).unwrap();
    assert_eq!(entry["net_classes"]["format"], net_classes::HOLE_FORMAT);
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(check(&session, "pcbcraft-project/89"), both);

    // A temperature-rise target on the class shares the via limit header. Clearing the via limit
    // leaves the target's own format, and clearing the target instead leaves the via limit's.
    let target = json!({"kind":"net_class","project":session.project().unwrap().id(),"class":id});
    let intent = |rise: Json| json!({"version":1,"target":target,"intent":{"allowed_temperature_rise":rise}});
    apply(&mut session, crate::nets::intent::SET, intent(json!({"value":"10","unit":"K"}))).unwrap();
    let sized = check(&session, "pcbcraft-project/89");
    let entry: Json = serde_json::from_slice(&sized[ENTRY_POINT]).unwrap();
    assert_eq!(entry["net_classes"]["definitions"][0]["max_via_count"], 2);
    assert_eq!(entry["net_classes"]["definitions"][0]["authored_intent"]["rise_k"], "10");
    let with_header = |format: &str| {
        let mut entry = entry.clone();
        entry["format"] = json!(format);
        let mut documents = sized.clone();
        documents.insert(ENTRY_POINT.into(), serde_json::to_vec_pretty(&entry).unwrap());
        decode_documents(&documents).unwrap_err()
    };
    assert!(with_header("pcbcraft-project/86").contains("Class maximum via count requires pcbcraft-project/89"));
    update(&mut session, holes.clone(), Json::Null);
    let target_only = check(&session, "pcbcraft-project/86");
    let entry: Json = serde_json::from_slice(&target_only[ENTRY_POINT]).unwrap();
    assert_eq!(entry["net_classes"]["definitions"][0]["authored_intent"]["rise_k"], "10");
    assert!(entry["net_classes"]["definitions"][0].get("max_via_count").is_none());
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(check(&session, "pcbcraft-project/89"), sized);
    apply(&mut session, crate::nets::intent::SET, intent(Json::Null)).unwrap();
    let limit_only = check(&session, "pcbcraft-project/89");
    let entry: Json = serde_json::from_slice(&limit_only[ENTRY_POINT]).unwrap();
    assert_eq!(entry["net_classes"]["definitions"][0]["max_via_count"], 2);
    assert!(entry["net_classes"]["definitions"][0].get("authored_intent").is_none(), "{entry}");
}
