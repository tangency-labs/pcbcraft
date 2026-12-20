//! Convert a bounded subset of one Altium ASCII sheet into a new native project.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pcbcraft_altium_ascii::schematic_nets::{ConversionSheet, NetReadError, read_conversion_sheet};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub use crate::import_report::Report;
use crate::library::sources::{Kind, LOAD};
use crate::schematic::{Point, Terminal, WireEndpoint, check_reference, symbol_id};
use crate::{CommandError, DRAW_WIRE, PLACE_SYMBOL, Project, SET_SYMBOL_FIELDS, Session};

/// Replace the open project with a validated schematic, as one undoable change.
pub const IMPORT: &str = "project.import_altium_schematic";
/// Text limit, before decoding any records.
pub const MAX_TEXT_BYTES: usize = 8 << 20;
const SOURCE: &str = "altium-import";
const NM_PER_UNIT: i64 = 254_000;

type SourcePoint = (i64, i64);

/// The validated new project, with its intentional omissions. No destination has been written.
#[derive(Debug, Clone)]
pub struct Imported {
    /// Ready to adopt or save in the existing native project format.
    pub project: Arc<Project>,
    /// What was left out or represented differently.
    pub report: Report,
}

fn refusal(reason: impl std::fmt::Display) -> CommandError {
    CommandError::InvalidParams(format!("This Altium schematic can't be imported exactly: {reason}"))
}

fn scale((x, y): SourcePoint) -> Result<Point, CommandError> {
    let x_nm = x.checked_mul(NM_PER_UNIT).ok_or_else(|| refusal("coordinate is out of range"))?;
    let y_nm = y.checked_mul(-NM_PER_UNIT).ok_or_else(|| refusal("coordinate is out of range"))?;
    Ok(Point { x_nm, y_nm })
}

fn pin_type(electrical: u8, report: &mut Report) -> &'static str {
    match electrical {
        0 => "input",
        1 => "bidirectional",
        2 => "output",
        3 => "open_collector",
        4 => "passive",
        5 => "tri_state",
        6 => "open_emitter",
        // The source's power class does not resolve the native input/output distinction.
        _ => {
            report.note("power pins with no input/output distinction imported as unspecified");
            "unspecified"
        }
    }
}

fn reference_prefix(reference: &str) -> String {
    let prefix: String = reference.bytes().take_while(u8::is_ascii_alphabetic).take(4).map(|b| char::from(b.to_ascii_uppercase())).collect();
    if prefix.is_empty() { "U".to_owned() } else { prefix }
}

/// Read, build and check a project in isolation. A refused input yields no project.
pub fn import(text: &str, name: &str) -> Result<Imported, CommandError> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(CommandError::CapExceeded("An Altium schematic may be at most 8 MiB.".into()));
    }
    if text.as_bytes().contains(&0) {
        return Err(refusal("binary data in the schematic"));
    }
    let sheet = read_conversion_sheet(text.as_bytes()).map_err(|error| match error {
        NetReadError::Sheet { reason, .. } if reason.ends_with("limit exceeded") => CommandError::CapExceeded(error.to_string()),
        _ => refusal(error),
    })?;
    // Native net labels interpret `${...}` as text-variable syntax with no literal escape.
    for label in sheet.labels.values() {
        if label.contains("${") {
            return Err(refusal(format!("net label {label:?} contains '${{' and cannot be kept literal in the native format")));
        }
    }
    let mut report = Report::default();
    for (&what, &count) in &sheet.omissions {
        report.add(what, count);
    }
    report.add("symbol bodies represented as native terminal-only symbols", sheet.parts.len());
    report.add("component values not read; references used as placeholders", sheet.parts.len());
    let mut documents = BTreeMap::new();
    for (index, part) in sheet.parts.iter().enumerate() {
        check_reference(&part.reference).map_err(|error| refusal(format!("{}: {error}", part.reference)))?;
        let origin = scale(part.origin)?;
        let id = format!("part-{}", index + 1);
        let mut terminals = Vec::new();
        let mut pins = Vec::new();
        for pin in &part.pins {
            let end = scale(pin.end)?;
            let x = end.x_nm.checked_sub(origin.x_nm).ok_or_else(|| refusal("pin offset is out of range"))?;
            let y = end.y_nm.checked_sub(origin.y_nm).ok_or_else(|| refusal("pin offset is out of range"))?;
            terminals.push(json!({"id": pin.number, "electrical_type": pin_type(pin.electrical, &mut report)}));
            pins.push(json!({"terminal": pin.number, "at_nm": [x, y]}));
        }
        let definition = json!({"format": crate::library::SYMBOL_FORMAT_V6, "id": id, "revision": 1,
            "name": part.reference, "reference_prefix": reference_prefix(&part.reference), "default_value": part.reference, "terminals": terminals,
            "units": [{"id": "main", "drawing": [], "pins": pins}]});
        documents.insert(format!("symbols/{id}.json"), definition.to_string());
    }
    let mut hash = Sha256::new();
    for (path, document) in &documents {
        for item in [path.as_bytes(), &[0], document.as_bytes(), &[0]] {
            hash.update(item);
        }
    }
    let library = format!("altium-{}", &format!("{:x}", hash.finalize())[..16]);
    documents.insert(
        "library.json".to_owned(),
        json!({"format": "pcbcraft-library/1", "id": library,
        "name": "Imported from Altium ASCII", "license": "NOASSERTION"})
        .to_string(),
    );

    let mut session = Session::default();
    session.apply("project.new", &json!({"name": name})).map_err(|error| context("creating the project", error))?;
    session.execute(LOAD, &json!({"source": SOURCE, "documents": documents})).map_err(|error| context("loading native symbols", error))?;
    let digests: BTreeMap<_, _> = session
        .libraries()
        .search("", Some(Kind::Symbol))
        .into_iter()
        .filter(|(source, _)| *source == SOURCE)
        .filter_map(|(_, entry)| {
            let inspected = entry.inspect();
            Some((inspected["key"]["id"].as_str()?.to_owned(), inspected["digest"].clone()))
        })
        .collect();
    let mut contacts = BTreeMap::new();
    let mut references = BTreeMap::new();
    for (index, part) in sheet.parts.iter().enumerate() {
        let id = format!("part-{}", index + 1);
        let digest = digests
            .get(&id)
            .ok_or_else(|| refusal(format!("native symbol for {} was refused (invalid terminal or pin geometry)", part.reference)))?;
        let origin = scale(part.origin)?;
        let high = snapshot(&session)?.highest_id();
        apply(
            &mut session,
            PLACE_SYMBOL,
            json!({"library": library, "definition": id, "definition_revision": 1,
            "definition_digest": digest, "unit": "main", "x_nm": origin.x_nm, "y_nm": origin.y_nm,
            "rotation": 0, "auto_heal": false}),
            "placing a symbol",
        )?;
        let project = snapshot(&session)?;
        let ordinal = project
            .symbols()
            .iter()
            .find(|symbol| symbol.ordinal > high)
            .map(|symbol| symbol.ordinal)
            .ok_or_else(|| refusal("placed symbol was not found"))?;
        apply(
            &mut session,
            SET_SYMBOL_FIELDS,
            json!({"symbol": symbol_id(ordinal), "reference": part.reference, "value": part.reference}),
            "setting a source reference",
        )?;
        references.insert(part.reference.as_str(), ordinal);
        for pin in &part.pins {
            contacts.insert(pin.end, json!({"symbol": symbol_id(ordinal), "terminal": pin.number}));
        }
    }
    for &(a, b) in &sheet.segments {
        let anchor = |point| -> Result<Value, CommandError> {
            if let Some(value) = contacts.get(&point) {
                return Ok(value.clone());
            }
            let p = scale(point)?;
            Ok(json!({"x_nm":p.x_nm,"y_nm":p.y_nm}))
        };
        let high = snapshot(&session)?.highest_id();
        let params = json!({"from": anchor(a)?, "to": anchor(b)?, "bends": [], "auto_heal": false});
        apply(&mut session, DRAW_WIRE, params, "drawing a wire")?;
        let project = snapshot(&session)?;
        let wire = project.wires().iter().find(|wire| wire.ordinal() > high).ok_or_else(|| refusal("drawn wire was not found"))?;
        for (at, endpoint) in [a, b].into_iter().zip(wire.endpoints) {
            if let WireEndpoint::Junction(_) = endpoint {
                contacts.entry(at).or_insert_with(|| endpoint.inspect());
            }
        }
    }
    for (&point, name) in &sheet.labels {
        let at = scale(point)?;
        apply(
            &mut session,
            crate::net_labels::ADD,
            json!({"name": name, "style": "local", "x_nm": at.x_nm, "y_nm": at.y_nm,
            "rotation": 0}),
            "placing a net label",
        )?;
    }
    let project = snapshot(&session)?;
    verify_connections(&sheet, &references, &project)?;
    Ok(Imported { project, report })
}

fn context(step: &str, error: CommandError) -> CommandError {
    match error {
        CommandError::CapExceeded(_) => CommandError::CapExceeded(format!("{step}: {error}")),
        _ => refusal(format!("{step}: {error}")),
    }
}

fn apply(session: &mut Session, id: &str, mut params: Value, step: &str) -> Result<(), CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.apply(id, &params).map(|_| ()).map_err(|error| context(step, error))
}

fn snapshot(session: &Session) -> Result<Arc<Project>, CommandError> {
    session.snapshot().ok_or_else(|| refusal("the scratch project was not created"))
}

fn verify_connections(sheet: &ConversionSheet, refs: &BTreeMap<&str, u64>, project: &Project) -> Result<(), CommandError> {
    let connectivity = project.connectivity();
    let authored: BTreeSet<_> = sheet.labels.values().map(String::as_str).collect();
    let mut expected = BTreeSet::new();
    for (name, pins) in &sheet.nets {
        let mut group = BTreeSet::new();
        for pin in pins {
            let ordinal = refs.get(pin.designator.as_str()).ok_or_else(|| refusal("a source reference was not preserved"))?;
            let symbol = project.symbol(&symbol_id(*ordinal)).ok_or_else(|| refusal("a source symbol was not preserved"))?;
            if project.reference(symbol) != pin.designator {
                return Err(refusal(format!("reference {} differs in the native project", pin.designator)));
            }
            let terminal = Terminal::parse(&json!({"symbol":symbol_id(*ordinal),"terminal":pin.number}))
                .ok_or_else(|| refusal("a pin number was not preserved"))?;
            if project.terminal_position(terminal).is_none() {
                return Err(refusal(format!("{} pin {} is missing in the native project", pin.designator, pin.number)));
            }
            if authored.contains(name.as_str())
                && !connectivity.net_index_for(terminal).is_some_and(|index| connectivity.net_names(index).iter().any(|s| s == name))
            {
                return Err(refusal(format!("name on {} pin {} differs in the native project", pin.designator, pin.number)));
            }
            group.insert(terminal);
        }
        expected.insert(group);
    }
    let actual: BTreeSet<_> = connectivity
        .nets
        .iter()
        .filter(|net| !net.is_empty())
        .map(|net| net.iter().copied().collect::<BTreeSet<_>>())
        .chain(connectivity.unconnected.iter().map(|&terminal| BTreeSet::from([terminal])))
        .collect();
    if actual != expected {
        return Err(refusal("the imported pin connections differ from the source"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
