//! A KiCad symbol library offered as a browse-only catalog source.
//!
//! Each symbol is converted with [`super::convert_library_symbol`]'s rules into a native symbol
//! document held in memory, so search and preview work as for a native library. Nothing is
//! written, and the source can't be placed from until KiCad items get pinnable revisions
//! (#338): see [`NativeSource::browse_only`].

use super::super::symbols::native_id;
use super::convert_as;
use crate::library::sources::{Documents, NativeSource, check_documents};
use pcbcraft_kicad::symbol_library::{SymbolLibrary, read_symbol_directory, read_symbol_library};

/// The largest KiCad symbol library, packed file or unpacked files together, in bytes.
pub use pcbcraft_kicad::symbol_library::MAX_BYTES;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// The license recorded for a KiCad library, whose files don't state one.
pub const LICENSE: &str = "Not stated; see the KiCad library's own terms";

/// Why a KiCad library's symbols can be browsed but not placed.
pub const PLACEMENT_REFUSAL: &str = "Symbols from a KiCad library can be previewed but not placed yet.";

/// The browse-only source of a packed library (one `.kicad_sym` file) named `name`, such as the
/// file name without its extension; see [`library_source`] and [`library_id`]. Fails when the
/// text isn't a KiCad symbol library.
pub fn read_packed(text: &str, name: &str) -> Result<NativeSource, String> {
    let library = read_symbol_library(text).map_err(|error| error.to_string())?;
    library_source(&library, &library_id(name), &display_name(name))
}

/// The browse-only source of an unpacked library (a `.kicad_symdir` folder) from its files'
/// names and text, named `name`; see [`read_packed`]. A file that isn't a valid symbol file
/// refuses only its own symbol.
pub fn read_unpacked<'t>(files: impl IntoIterator<Item = (&'t str, &'t str)>, name: &str) -> Result<NativeSource, String> {
    let library = read_symbol_directory(files).map_err(|error| error.to_string())?;
    library_source(&library, &library_id(name), &display_name(name))
}

/// The native library ID of a KiCad library named `name`: `kicad-` and the name's native ID.
pub fn library_id(name: &str) -> String {
    format!("kicad-{}", native_id(name))
}

/// `name` as a library display name: trimmed, without control characters and at most 64
/// characters; `KiCad library` when nothing is left.
fn display_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| !c.is_control()).collect();
    let kept: String = kept.trim().chars().take(64).collect();
    match kept.trim_end() {
        "" => "KiCad library".into(),
        kept => kept.into(),
    }
}

/// A browse-only catalog source holding `library`'s symbols, under native library ID `id` and
/// display name `name`.
///
/// Every symbol that converts becomes revision 1 of a native symbol. Symbols whose names map to
/// the same native ID all get a suffix from their exact name (see [`native_ids`]), so IDs stay the
/// same however often the library is read. A refused symbol is left out and named, with its
/// reason, in the source's problems, after what the library as a whole left out (or that it
/// has no symbols); one bad symbol never hides the rest.
///
/// Fails when `id` or `name` isn't valid for a library manifest, or when the converted library
/// is larger than a native source may be ([`check_documents`]).
pub fn library_source(library: &SymbolLibrary, id: &str, name: &str) -> Result<NativeSource, String> {
    let mut documents = Documents::new();
    let manifest = json!({"format": crate::library::LIBRARY_FORMAT, "id": id, "name": name, "license": LICENSE});
    documents.insert("library.json".into(), manifest.to_string());
    let mut problems: Vec<String> = library.notes.iter().map(|(what, count)| counted(what, count)).collect();
    if library.symbols.is_empty() {
        problems.push("the library has no symbols".into());
    }
    let ids = native_ids(library.symbols.iter().map(|symbol| symbol.name.as_str()));
    let mut taken = BTreeSet::new();
    for (symbol, native) in library.symbols.iter().zip(ids) {
        if !taken.insert(native.clone()) {
            problems.push(format!("`{}`: its native ID `{native}` is taken by another symbol of the library", symbol.name));
            continue;
        }
        match convert_as(symbol, native.clone()) {
            Ok(converted) => {
                documents.insert(format!("symbols/{native}.json"), converted.text);
            }
            Err(reason) => problems.push(format!("`{}`: {reason}", symbol.name)),
        }
    }
    check_documents(&documents)?;
    let mut source = NativeSource::load(&documents)?;
    source.add_adapter_problems(problems);
    Ok(source.browse_only(PLACEMENT_REFUSAL))
}

/// The native IDs of symbols named `names`, in order. A name whose [`native_id`] no other name
/// shares keeps it; names that share one each get `-` and six hex digits of the SHA-256 of the
/// exact name added, so `+3V3` and `-3V3` stay apart and neither ID depends on the other's
/// position in the library.
fn native_ids<'a>(names: impl Iterator<Item = &'a str> + Clone) -> Vec<String> {
    let mut uses: BTreeMap<String, usize> = BTreeMap::new();
    for name in names.clone() {
        *uses.entry(native_id(name)).or_default() += 1;
    }
    names
        .map(|name| {
            let id = native_id(name);
            if uses[&id] == 1 {
                return id;
            }
            let digest = Sha256::digest(name.as_bytes());
            format!("{id}-{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2])
        })
        .collect()
}

/// A library note with how often it applied, when more than once.
fn counted(what: &str, count: usize) -> String {
    if count > 1 { format!("{what} ({count} times)") } else { what.to_owned() }
}

#[cfg(test)]
mod tests;
