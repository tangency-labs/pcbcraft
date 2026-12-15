//! KiCad symbol libraries (KiCad 6 to 10), read into KiCad-shaped symbols: a packed library is
//! one `.kicad_sym` file, an unpacked one a `.kicad_symdir` folder of `.kicad_sym` files, each
//! holding one symbol.
//!
//! A library is read as a whole, but a symbol that can't be used doesn't stop the others: each
//! [`LibrarySymbol`] carries its own result and the notes of what it is read from. A symbol that `extends` another is
//! resolved as the schematic reader resolves `lib_symbols` (see [`crate::schematic`]); within an
//! unpacked library a symbol may extend one in another file of the folder.
//!
//! Each symbol also keeps its written content in a canonical form ([`LibrarySymbol::content`]),
//! with that of every symbol up its `extends` chain, so a caller can tell an edited symbol from
//! a reformatted one without keeping the file.
//!
//! Written from KiCad's published symbol library format documentation
//! (<https://dev-docs.kicad.org/en/file-formats/sexpr-symbol-lib/>) and from libraries KiCad 10
//! saved when run as a black box. No KiCad source was consulted.

use crate::schematic::{BrokenChain, LibSymbol, RawLibSymbol, chain, raw_lib_symbol, resolve};
use crate::sexp::Reader;
use crate::{Error, Notes};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The largest library file accepted, in bytes; in an unpacked library, the largest file of it.
pub const MAX_BYTES: usize = 64 << 20;

/// The most items (symbols, units, pins, drawings and fields together) one library may hold.
pub const MAX_ITEMS: usize = 2_000_000;

/// The newest file version this reader was written against (KiCad 10.0). Newer files are read
/// as far as they go, with a note.
const NEWEST_KNOWN: u64 = 20_251_024;

/// A symbol library as KiCad wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymbolLibrary {
    /// The file format version, a date such as `20251024`; for an unpacked library, the newest
    /// of its files.
    pub version: Option<u64>,
    /// The library's symbols in file order; for an unpacked library, by file name, then in
    /// file order. A name the library uses twice is listed once, as first read.
    pub symbols: Vec<LibrarySymbol>,
    /// What was left out of the library as a whole, such as a symbol named twice or a top-level
    /// item this reader doesn't know.
    pub notes: Notes,
}

/// One symbol of a library, read or refused on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrarySymbol {
    /// The symbol's name in the library, such as `R`; for an unpacked file that can't be read,
    /// its file name without `.kicad_sym`, which a symbol read from another file may share.
    pub name: String,
    /// The name of the symbol it `extends`, as written.
    pub extends: Option<String>,
    /// The symbol with its `extends` resolved, or why it can't be read: a missing parent, a
    /// chain that loops or is too long, or a file of an unpacked library that can't be read.
    pub symbol: Result<LibSymbol, String>,
    /// The symbol as written, then each symbol up its `extends` chain, nearest first, each as
    /// one line of canonical s-expression text: layout and line breaks don't change it, any
    /// written change does. Symbols share their parents' texts. Empty for a file that can't be
    /// read, and only the symbol's own text when its chain is broken.
    pub content: Vec<Arc<str>>,
    /// What reading the symbol left out that doesn't change connections, as
    /// [`crate::Schematic::notes`] counts it: the symbol's own notes, then those of each symbol
    /// up its chain, nearest first, each left out when empty. Symbols share their parents'
    /// notes, so the same description can be counted in several of them.
    pub notes: Vec<Arc<Notes>>,
    /// What reading the symbol left out that can carry connections, as
    /// [`crate::Schematic::lost`] counts it, listed like [`Self::notes`]. A caller that must keep
    /// every pin refuses a symbol with any.
    pub lost: Vec<Arc<Notes>>,
}

/// Reads a packed symbol library, one `.kicad_sym` file.
///
/// Fails only when the file can't be read at all: it is larger than [`MAX_BYTES`], isn't
/// well-formed, isn't a symbol library or holds more than [`MAX_ITEMS`] items. Anything else is
/// noted on the library or on the symbol it concerns.
pub fn read_symbol_library(text: &str) -> Result<SymbolLibrary, Error> {
    let mut gather = Gather::default();
    gather.file(text)?;
    Ok(gather.finish())
}

/// Reads an unpacked symbol library, the `.kicad_sym` files of one `.kicad_symdir` folder, each
/// given as its file name and text. Files are read in file-name order, whatever order they are
/// given in, so the same folder always gives the same library.
///
/// A file that can't be read, such as one too large or not well-formed, is listed as a symbol
/// named after the file that can't be read; the other files are read. Fails only when the
/// library as a whole holds more than [`MAX_ITEMS`] items.
pub fn read_symbol_directory<'t>(files: impl IntoIterator<Item = (&'t str, &'t str)>) -> Result<SymbolLibrary, Error> {
    let mut files: Vec<(&str, &str)> = files.into_iter().collect();
    files.sort_by(|a, b| a.0.cmp(b.0));
    let mut gather = Gather::default();
    for (file, text) in files {
        match gather.file(text) {
            Ok(()) => {}
            Err(error @ Error::TooLarge(_)) if gather.items > MAX_ITEMS => return Err(error),
            Err(error) => {
                let name = file.strip_suffix(".kicad_sym").unwrap_or(file);
                gather.order.push(Entry::Unread(Box::new(LibrarySymbol {
                    name: name.to_owned(),
                    extends: None,
                    symbol: Err(format!("its file `{}` can't be read: {error}", short(file))),
                    content: Vec::new(),
                    notes: Vec::new(),
                    lost: Vec::new(),
                })));
            }
        }
    }
    Ok(gather.finish())
}

/// A symbol in reading order: read, by name, or one whose file couldn't be read.
enum Entry {
    Read(String),
    Unread(Box<LibrarySymbol>),
}

/// What has been read so far of one library, across its files.
#[derive(Default)]
struct Gather {
    library: SymbolLibrary,
    /// Symbols as written, by name, until every `extends` can be resolved.
    raw: BTreeMap<String, RawLibSymbol>,
    /// Each symbol's canonical text, by name.
    content: BTreeMap<String, Arc<str>>,
    order: Vec<Entry>,
    items: usize,
}

impl Gather {
    /// Reads one library file into the library. Fails, keeping nothing of the file, when it is
    /// too large, isn't well-formed or isn't a symbol library; fails too when the library's
    /// items pass [`MAX_ITEMS`].
    fn file(&mut self, text: &str) -> Result<(), Error> {
        if text.len() > MAX_BYTES {
            return Err(Error::TooLarge(format!("the library file is larger than {} MiB", MAX_BYTES >> 20)));
        }
        let (mut reader, head) = Reader::open(text)?;
        if head != "kicad_symbol_lib" {
            return Err(Error::WrongFormat("a KiCad symbol library"));
        }
        // Read the whole file before keeping any of it, so a file that turns out not to be
        // well-formed leaves nothing behind.
        let mut version = None;
        let mut notes = Notes::default();
        let mut symbols = Vec::new();
        let mut items = self.items;
        while let Some(item) = reader.next_item()? {
            match item.head().unwrap_or_default() {
                "version" => {
                    let number = item.number(0).filter(|v| *v >= 0.0 && v.fract() == 0.0 && *v <= u64::MAX as f64).map(|v| v as u64);
                    if number.is_some_and(|v| v > NEWEST_KNOWN) {
                        notes.add("file newer than KiCad 10: read as far as it goes");
                    }
                    version = number;
                }
                "symbol" => {
                    let Some(name) = item.text(0) else {
                        notes.add("library symbol without a name left out");
                        continue;
                    };
                    let raw = raw_lib_symbol(&item);
                    items = items.saturating_add(raw.items).saturating_add(1);
                    if items > MAX_ITEMS {
                        self.items = items;
                        return Err(Error::TooLarge(format!("the library has more than {MAX_ITEMS} items")));
                    }
                    let mut content = String::new();
                    item.write_canonical(&mut content);
                    symbols.push((name.to_owned(), raw, Arc::<str>::from(content)));
                }
                "generator" | "generator_version" | "embedded_fonts" | "embedded_files" => {}
                other => notes.add(&format!("library item `{}` left out", short(other))),
            }
        }
        self.items = items;
        self.library.version = self.library.version.max(version);
        self.library.notes.merge(&notes);
        for (name, raw, content) in symbols {
            if self.raw.contains_key(&name) {
                self.library.notes.add("library symbol named twice: the first kept");
                continue;
            }
            self.raw.insert(name.clone(), raw);
            self.content.insert(name.clone(), content);
            self.order.push(Entry::Read(name));
        }
        Ok(())
    }

    /// Resolves every symbol read, in reading order.
    fn finish(mut self) -> SymbolLibrary {
        let order = std::mem::take(&mut self.order);
        self.library.symbols = order
            .into_iter()
            .map(|entry| match entry {
                Entry::Read(name) => self.symbol(&name),
                Entry::Unread(symbol) => *symbol,
            })
            .collect();
        self.library
    }

    /// The symbol named `name`, which was read, with its chain resolved or refused.
    fn symbol(&self, name: &str) -> LibrarySymbol {
        let own_content = || self.content.get(name).cloned().into_iter().collect::<Vec<_>>();
        let extends = self.raw.get(name).and_then(|raw| raw.extends.clone());
        match chain(name, &self.raw) {
            Ok(chain) => {
                let every = || std::iter::once(chain.own).chain(chain.up.iter().map(|(_, up)| *up));
                let notes = every().map(|raw| &raw.notes).filter(|notes| !notes.is_empty()).cloned().collect();
                let lost = every().map(|raw| &raw.lost).filter(|lost| !lost.is_empty()).cloned().collect();
                let mut content = own_content();
                content.extend(chain.up.iter().filter_map(|(parent, _)| self.content.get(*parent).cloned()));
                LibrarySymbol { name: name.to_owned(), extends, symbol: Ok(resolve(name, &chain)), content, notes, lost }
            }
            Err(broken) => {
                let reason = match broken {
                    BrokenChain::Missing(parent) => format!("it extends `{}`, which the library doesn't have", short(&parent)),
                    BrokenChain::TooLong => "its `extends` chain loops or takes more than 16 steps".to_owned(),
                };
                let shared = |notes: &Arc<Notes>| if notes.is_empty() { Vec::new() } else { vec![Arc::clone(notes)] };
                let (notes, lost) = self.raw.get(name).map(|raw| (shared(&raw.notes), shared(&raw.lost))).unwrap_or_default();
                LibrarySymbol { name: name.to_owned(), extends, symbol: Err(reason), content: own_content(), notes, lost }
            }
        }
    }
}

/// At most the first 80 characters of a name, to show it in a reason or note.
fn short(name: &str) -> String {
    name.chars().take(80).collect()
}

#[cfg(test)]
mod tests;
