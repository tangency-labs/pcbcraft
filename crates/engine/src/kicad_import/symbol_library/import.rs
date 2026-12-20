//! A KiCad symbol library opened for import: indexed for search, with each symbol converted
//! into a native symbol only when it is previewed or imported (#338).
//!
//! What it holds is the library's text and a [`SymbolIndex`] of it, not converted symbols, so a
//! large library costs about its file size however many of its symbols are looked at, and one
//! symbol that can't be converted never stops another from being previewed. Nothing here reads
//! files or writes; the caller reads the library and publishes what it imports.

use super::super::symbols::native_id;
use super::{ConvertedLibrarySymbol, convert_as};
use pcbcraft_kicad::symbol_library::{IndexedSymbol, SymbolIndex};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The largest KiCad symbol library, packed file or unpacked files together, in bytes.
pub use pcbcraft_kicad::symbol_library::MAX_BYTES;

/// A KiCad symbol library opened for import; see the module documentation.
#[derive(Debug, Clone)]
pub struct KicadSymbolLibrary {
    index: SymbolIndex,
    /// The native ID of each symbol of the index, by position, or why it has none.
    ids: Vec<Result<String, String>>,
}

impl KicadSymbolLibrary {
    /// Opens a packed library, the text of one `.kicad_sym` file. Fails when the text isn't a
    /// KiCad symbol library that can be read at all; see [`SymbolIndex::packed`].
    pub fn packed(text: impl Into<Arc<str>>) -> Result<Self, String> {
        SymbolIndex::packed(text).map(Self::new).map_err(|error| error.to_string())
    }

    /// Opens an unpacked library, the `.kicad_sym` files of one `.kicad_symdir` folder by file
    /// name; a file that can't be read refuses only its own symbol. See [`SymbolIndex::unpacked`].
    pub fn unpacked<T: Into<Arc<str>>>(files: impl IntoIterator<Item = (String, T)>) -> Result<Self, String> {
        SymbolIndex::unpacked(files).map(Self::new).map_err(|error| error.to_string())
    }

    /// Gives each symbol that was read its native ID ([`native_ids`]); a symbol whose ID an
    /// earlier one already took has none, with the reason. A file that can't be read gets none
    /// either, its problem being the reason, and takes no ID from the symbols that were read,
    /// even one of the same name from another file.
    fn new(index: SymbolIndex) -> Self {
        let read = || index.symbols.iter().filter(|symbol| symbol.was_read()).map(|symbol| symbol.name.as_str());
        let mut ids = native_ids(read()).into_iter();
        let mut taken = BTreeSet::new();
        let ids = index
            .symbols
            .iter()
            .map(|symbol| {
                if !symbol.was_read() {
                    return Err(symbol.problem.clone().unwrap_or_else(|| "its file can't be read".into()));
                }
                let id = ids.next().unwrap_or_default();
                match taken.insert(id.clone()) {
                    true => Ok(id),
                    false => Err(format!("its native ID `{id}` is taken by another symbol of the library")),
                }
            })
            .collect();
        Self { index, ids }
    }

    /// The library's symbols, as a search lists them, by position.
    pub fn symbols(&self) -> &[IndexedSymbol] {
        &self.index.symbols
    }

    /// The native ID the symbol at `position` converts under, or why it has none; `None` past
    /// the end.
    pub fn native_id(&self, position: usize) -> Option<Result<&str, &str>> {
        self.ids.get(position).map(|id| id.as_deref().map_err(String::as_str))
    }

    /// What was left out of the library as a whole, each with how often it applied, and that it
    /// has no symbols when it has none.
    pub fn problems(&self) -> Vec<String> {
        let mut problems: Vec<String> = self.index.notes.iter().map(|(what, count)| counted(what, count)).collect();
        if self.index.symbols.is_empty() {
            problems.push("the library has no symbols".into());
        }
        problems
    }

    /// Converts the symbol at `position` into a native symbol, by [`super::convert_library_symbol`]'s
    /// rules and under its [`Self::native_id`], reading it and the symbols up its `extends`
    /// chain and nothing else of the library. Refuses, with the reason, a position past the
    /// end, a symbol without a native ID and one the conversion refuses.
    pub fn convert(&self, position: usize) -> Result<ConvertedLibrarySymbol, String> {
        let id = self.native_id(position).ok_or("the library has no such symbol")?.map_err(str::to_owned)?;
        let symbol = self.index.read(&[position]).pop().ok_or("the library has no such symbol")?;
        convert_as(&symbol, id.to_owned())
    }
}

/// The native IDs of symbols named `names`, in order. A name whose [`native_id`] no other name
/// shares keeps it; names that share one each get `-` and six hex digits of the SHA-256 of the
/// exact name added, so `+3V3` and `-3V3` stay apart and neither ID depends on the other's
/// position in the library.
pub(super) fn native_ids<'a>(names: impl Iterator<Item = &'a str> + Clone) -> Vec<String> {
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
pub(super) fn counted(what: &str, count: usize) -> String {
    if count > 1 { format!("{what} ({count} times)") } else { what.to_owned() }
}

pub mod publication;

#[cfg(test)]
mod tests;
