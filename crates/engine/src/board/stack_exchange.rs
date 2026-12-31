//! Neutral stackup interchange on the existing validated setup record.
//! XML is disposable transport data, never a second saved stack or a private native extension.

mod commands;
mod decimal;
mod read;
mod step_filter;
mod write;
mod xml;
pub(crate) use commands::COMMANDS;
pub use commands::{EXPORT_STACKUP_IPC2581, PREVIEW_STACKUP_IPC2581};

/// Maximum UTF-8 byte length of an IPC-2581 XML stackup document.
pub const MAX_XML_BYTES: usize = xml::MAX_XML_BYTES;

/// Bound optional IPC-2581 stackup selector names consistently with native setup names.
pub(crate) const MAX_STACKUP_NAME_CHARS: usize = 80;

/// Match the published `YYYY-MM-DDTHH:MM:SSZ` schema pattern; full calendar checks stay in `write`.
pub(crate) fn timestamp_pattern_valid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 20
        && bytes.get(4) == Some(&b'-')
        && bytes.get(7) == Some(&b'-')
        && bytes.get(10) == Some(&b'T')
        && bytes.get(13) == Some(&b':')
        && bytes.get(16) == Some(&b':')
        && bytes.get(19) == Some(&b'Z')
        && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18].into_iter().all(|index| bytes.get(index).is_some_and(u8::is_ascii_digit))
}

use crate::{
    CommandError,
    board::{materials::MaterialRef, setup::BoardSetup},
};
use serde::Serialize;

/// A revision C stack-only document, with native fields lacking a lossless mapping named explicitly.
#[derive(Debug, Serialize)]
pub struct Export {
    pub xml: String,
    pub unmapped_fields: Vec<String>,
}

/// Write a strict revision C stack document using a caller-supplied UTC file timestamp.
/// Unknown required thickness, tolerance or dielectric construction is refused, not filled in.
/// No project, session history, filesystem or network state is changed.
pub fn export(setup: &BoardSetup, timestamp: &str) -> Result<Export, CommandError> {
    write::export(setup, timestamp)
}

/// A normalized candidate and explicit non-native property data; only setup Apply can adopt it.
#[derive(Debug, Serialize)]
pub struct Import {
    pub setup: BoardSetup,
    pub warnings: Vec<String>,
    pub reported_properties: Vec<ReportedProperty>,
}

/// An exact external property with no supported sourced native report; reported, not stored.
#[derive(Debug, Serialize)]
pub struct ReportedProperty {
    pub material: String,
    pub quantity: &'static str,
    pub value: i64,
    pub unit: &'static str,
    pub frequency_hz: Option<u64>,
    pub method: Option<crate::board::materials::TgMethod>,
}

/// Read one selected uniform stack from revision B or C into a complete candidate.
/// No session or project changes. Existing exact sourced reports are retained; unqualified
/// external material properties remain explicitly transient, never assigned a guessed basis.
pub fn import(current: &BoardSetup, xml: &str, stackup: Option<&str>) -> Result<Import, CommandError> {
    read::import(current, xml, stackup).map(|(imported, _)| imported)
}

/// Name one pinned material revision in standard Spec/SpecRef vocabulary.
fn material_spec_id(reference: MaterialRef) -> String {
    format!("material-{}-r{}", reference.id, reference.revision)
}

#[cfg(test)]
mod command_tests;
#[cfg(test)]
mod reader_tests;
#[cfg(test)]
mod tests;
