//! Converting one symbol of a KiCad symbol library into a native symbol, on its own.
//!
//! The library is read by [`pcbcraft_kicad::symbol_library`]; this converts what it read, one
//! symbol at a time, with the same rules a schematic import uses for the symbols it places. A
//! symbol that can't be converted faithfully is refused with a reason, and leaves the other
//! symbols of its library usable. Nothing here reads files or keeps state.

use super::symbols::{self, MAX_DRAWING_WORK};
use super::{NAMED_GROUPS, Report, joining_groups};
use crate::schematic::SymbolDefinition;
use pcbcraft_kicad::symbol_library::LibrarySymbol;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The scheme of [`library_symbol_revision`], written before the digest so a later scheme can
/// be told apart.
const REVISION_SCHEME: &str = "kicad-symbol-sha256-1";

/// The longest field value a native symbol keeps, in characters.
const MAX_FIELD_CHARS: usize = 2048;

/// A library symbol converted into a native symbol, with what a library index needs of it.
#[derive(Debug)]
pub struct ConvertedLibrarySymbol {
    /// The native symbol ID, made from the symbol's name. Names that differ only in case or
    /// punctuation give the same ID; a caller holding several symbols makes them distinct.
    pub id: String,
    /// The native symbol document as JSON text.
    pub text: String,
    /// The native symbol, as read back from [`Self::text`].
    pub definition: SymbolDefinition,
    /// The KiCad symbol's content revision; see [`library_symbol_revision`].
    pub revision: String,
    /// The symbol's keywords (`ki_keywords`), split at spaces.
    pub keywords: Vec<String>,
    /// The footprint the symbol names (`Footprint`), such as `Resistor_SMD:R_0603_1608Metric`.
    /// A candidate only: nothing checks that its pads match the symbol's pins.
    pub footprint: Option<String>,
    /// The symbol's footprint filters (`ki_fp_filters`), split at spaces. Candidates only.
    pub footprint_filters: Vec<String>,
    /// What reading and converting the symbol left out that doesn't change its connections.
    pub report: Report,
}

/// The content revision of a library symbol, refused or not: the scheme, a colon and the
/// SHA-256 digest of its canonical content and that of every symbol up its `extends` chain, in
/// hex. Every file of an unpacked library that can't be read has no content, so all give the
/// same revision. Laying the file
/// out differently or moving the symbol between a packed and an unpacked library keeps it; any
/// written change to the symbol or a symbol it extends changes it. Distinct from the file
/// format version and from a native document's own revision.
pub fn library_symbol_revision(symbol: &LibrarySymbol) -> String {
    let mut hash = Sha256::new();
    for part in &symbol.content {
        // Each part's length first, so parts can't run into each other.
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    format!("{REVISION_SCHEME}:{:x}", hash.finalize())
}

/// Converts one library symbol into a native symbol.
///
/// Refuses, with a reason that names what stopped it, a symbol that couldn't be read (such as
/// one whose `extends` chain is broken), one whose reading left out something that could carry
/// a connection, a power symbol whose net stays on its sheet or whose Value (its net name) the
/// conversion would change, a part that joins its own pins
/// (KiCad 10 jumpers, also through `extends`), and any symbol the schematic
/// import's conversion refuses: pins the native format can't hold, alternate body styles that
/// connect differently, or a symbol too large. Datasheet and description become the native
/// symbol's default fields; keywords, footprint and footprint filters are returned beside it.
pub fn convert_library_symbol(symbol: &LibrarySymbol) -> Result<ConvertedLibrarySymbol, String> {
    convert_as(symbol, symbols::native_id(&symbol.name))
}

/// [`convert_library_symbol`] with the native ID chosen by the caller, which must be a valid
/// native ID: a library source gives symbols whose names map to the same ID distinct ones.
fn convert_as(symbol: &LibrarySymbol, id: String) -> Result<ConvertedLibrarySymbol, String> {
    #[cfg(test)]
    CONVERSIONS.with(|count| count.set(count.get() + 1));
    let read = symbol.symbol.as_ref().map_err(Clone::clone)?;
    if let Some((what, _)) = symbol.lost.iter().find_map(|lost| lost.iter().next()) {
        return Err(format!("reading it left out what could carry a connection: {what}"));
    }
    if read.power && read.power_local {
        return Err("it is a power symbol whose net stays on its sheet, which a native symbol can't be yet".into());
    }
    // As in a schematic import, a part that joins its own pins has no native form yet.
    let joining: Vec<String> = read.jumper_pin_groups.iter().flat_map(|list| joining_groups(list)).collect();
    if !joining.is_empty() {
        let more = if joining.len() > NAMED_GROUPS { ", …" } else { "" };
        let groups = format!("{}{more}", joining.iter().take(NAMED_GROUPS).cloned().collect::<Vec<_>>().join(", "));
        return Err(format!("it joins pins {groups} inside the part (a KiCad 10 jumper pin group), which PCBCraft doesn't have yet"));
    }
    if read.duplicate_pin_numbers_are_jumpers {
        return Err(
            "it joins pins that share a number inside the part (KiCad 10 \"duplicate pin numbers are jumpers\"), which PCBCraft doesn't have yet"
                .into(),
        );
    }
    let mut report = Report::default();
    for (what, count) in symbol.notes.iter().flat_map(|notes| notes.iter()) {
        report.add(what, count);
    }
    // One more than the limit, as the budget must stay above zero: a symbol costing exactly the
    // limit converts.
    let mut budget = MAX_DRAWING_WORK + 1;
    let converted = symbols::convert(read, id.clone(), &mut budget, &mut report, false)?;
    if budget == 0 {
        return Err("it takes more than 2,000,000 points of drawing, pins and units to convert".into());
    }
    let mut document: Value = serde_json::from_str(&converted.text).map_err(|error| format!("its native symbol can't be read back: {error}"))?;
    let fields = default_fields(read, &mut report);
    if !fields.is_empty() {
        document["defaults"] = json!({
            "metadata": {"fields": fields, "attributes": crate::schematic::fields::Attributes::default()},
            "field_layout": {},
        });
    }
    let text = document.to_string();
    // The default fields add at most a few KiB to what the conversion already bounded.
    if text.len() > crate::library::sources::MAX_FILE_BYTES {
        return Err(format!(
            "its native document would take {} KiB; a library file holds at most {} KiB",
            text.len() >> 10,
            crate::library::sources::MAX_FILE_BYTES >> 10
        ));
    }
    let definition = crate::library::parse_symbol(&text).map_err(|error| format!("its native symbol isn't valid: {error}"))?;
    // A power symbol's Value names its net, so one the conversion would shorten or clean up
    // could join nets that differ; the schematic import refuses those too.
    if definition.behavior.is_some() {
        let written = read.property("Value").unwrap_or(&symbol.name);
        if definition.default_value() != written {
            return Err(format!("its net name `{}` isn't a valid one-line Value of at most 64 characters", symbols::shown(written)));
        }
    }
    let words = |key: &str| read.property(key).map(|value| value.split_whitespace().map(str::to_owned).collect()).unwrap_or_default();
    Ok(ConvertedLibrarySymbol {
        id,
        text,
        definition,
        revision: library_symbol_revision(symbol),
        keywords: words("ki_keywords"),
        footprint: read.property("Footprint").map(str::trim).filter(|value| !value.is_empty() && *value != "~").map(str::to_owned),
        footprint_filters: words("ki_fp_filters"),
        report,
    })
}

#[cfg(test)]
thread_local! {
    /// How many symbols [`convert_as`] began to convert on this thread, so a test can check
    /// what converting one symbol leaves alone.
    pub(crate) static CONVERSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The native default fields of a symbol: its datasheet, and its description (`Description`,
/// or KiCad 6's `ki_description`). Blank values and `~` are left out; a value longer than
/// [`MAX_FIELD_CHARS`] or holding control characters is shortened and stripped, with a note.
fn default_fields(symbol: &pcbcraft_kicad::schematic::LibSymbol, report: &mut Report) -> serde_json::Map<String, Value> {
    let description = symbol.property("Description").filter(|value| !value.trim().is_empty()).or_else(|| symbol.property("ki_description"));
    let mut fields = serde_json::Map::new();
    for (id, name, value) in [("datasheet", "Datasheet", symbol.property("Datasheet")), ("description", "Description", description)] {
        let Some(value) = value.map(str::trim).filter(|value| !value.is_empty() && *value != "~") else {
            continue;
        };
        let kept: String = value.chars().filter(|c| !c.is_control()).take(MAX_FIELD_CHARS).collect();
        if kept != value {
            report.note("field values shortened to 2,048 characters or stripped of control characters");
        }
        fields.insert(id.to_owned(), json!({"name": name, "value": kept}));
    }
    fields
}

pub mod import;
pub mod source;

#[cfg(test)]
mod tests;
