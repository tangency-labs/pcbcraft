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

use crate::schematic::{BrokenChain, LibSymbol, RawLibSymbol, chain, raw_lib_symbol, resolve, walk};
use crate::sexp::{Node, Reader, read_node};
use crate::{Error, Notes};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

/// The largest library file accepted, in bytes; in an unpacked library, the largest file of it.
pub const MAX_BYTES: usize = 64 << 20;

/// The most items (symbols, units, pins, drawings and fields together) one library may hold.
pub const MAX_ITEMS: usize = 2_000_000;

/// The most characters an index keeps of a field it holds; see [`IndexedSymbol`].
pub const MAX_INDEXED_CHARS: usize = 2048;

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
                gather.order.push(Entry::Unread(Box::new(unread(name.to_owned(), unreadable(file, &error)))));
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
        let mut symbols = Vec::new();
        let mut items = self.items;
        let scanned = scan(text, |name, item, _| {
            let raw = raw_lib_symbol(item);
            items = items.saturating_add(raw.items).saturating_add(1);
            if items > MAX_ITEMS {
                return Err(Error::TooLarge(format!("the library has more than {MAX_ITEMS} items")));
            }
            symbols.push((name.to_owned(), raw, canonical(item)));
            Ok(())
        });
        // The count stays above the limit once passed, so an unpacked library stops reading.
        if scanned.is_ok() || items > MAX_ITEMS {
            self.items = items;
        }
        let (version, notes) = scanned?;
        self.library.version = self.library.version.max(version);
        self.library.notes.merge(&notes);
        for (name, raw, content) in symbols {
            self.insert(name, raw, content);
        }
        Ok(())
    }

    /// Files a symbol read as written, unless the library already has one by its name, which is
    /// kept and noted on the library.
    fn insert(&mut self, name: String, raw: RawLibSymbol, content: Arc<str>) {
        if self.raw.contains_key(&name) {
            self.library.notes.add(NAMED_TWICE);
            return;
        }
        self.raw.insert(name.clone(), raw);
        self.content.insert(name.clone(), content);
        self.order.push(Entry::Read(name));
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
                let reason = broken_reason(broken);
                let shared = |notes: &Arc<Notes>| if notes.is_empty() { Vec::new() } else { vec![Arc::clone(notes)] };
                let (notes, lost) = self.raw.get(name).map(|raw| (shared(&raw.notes), shared(&raw.lost))).unwrap_or_default();
                LibrarySymbol { name: name.to_owned(), extends, symbol: Err(reason), content: own_content(), notes, lost }
            }
        }
    }
}

/// A symbol library read only as far as searching it needs, holding its text so that a symbol
/// is read in full only when asked for ([`SymbolIndex::read`]).
///
/// Indexing reads every item of the library once, with the same limits and notes as
/// [`read_symbol_library`] and [`read_symbol_directory`], but keeps of each symbol only its name,
/// what it extends, the fields a search shows and where it is written. What it holds is the
/// library's text and that index, however many symbols the library has; reading a symbol
/// later gives exactly what reading the whole library gives for it.
#[derive(Debug, Clone, Default)]
pub struct SymbolIndex {
    /// The file format version, as [`SymbolLibrary::version`] gives it.
    pub version: Option<u64>,
    /// The library's symbols, in the order and with the names [`SymbolLibrary::symbols`] gives.
    pub symbols: Vec<IndexedSymbol>,
    /// What was left out of the library as a whole, as [`SymbolLibrary::notes`] counts it.
    pub notes: Notes,
    /// The text of each file that could be read; [`IndexedSymbol`] places refer to it.
    texts: Vec<Arc<str>>,
    /// The position in `symbols` of each symbol that was read, by its name.
    by_name: BTreeMap<String, usize>,
    /// The items of the files indexed so far, counted as [`Gather`] counts them; past
    /// [`MAX_ITEMS`] once a file would have taken the library over it.
    items: usize,
}

/// One symbol of a [`SymbolIndex`]: what a search shows of it, without its drawing or pins.
/// Of each field it holds, it keeps at most the first [`MAX_INDEXED_CHARS`] characters, so a
/// long value in the file costs the index no more than a short one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedSymbol {
    /// The symbol's name, as [`LibrarySymbol::name`] gives it.
    pub name: String,
    /// The name of the symbol it `extends`, as written.
    pub extends: Option<String>,
    /// Its `Description`, or KiCad 6's `ki_description` when that is missing or blank, as written.
    pub description: Option<String>,
    /// Its `ki_keywords` as written, or those of the nearest symbol up its `extends` chain that
    /// writes them, as reading the symbol inherits them.
    pub keywords: Option<String>,
    /// Its `Footprint` as written.
    pub footprint: Option<String>,
    /// Why the symbol can't be read, as far as that is known without reading it: its file can't
    /// be read, or its `extends` chain is broken. Reading a symbol without a problem can still
    /// leave out what carries a connection; [`LibrarySymbol::lost`] says.
    pub problem: Option<String>,
    /// The file in [`SymbolIndex::texts`] and the bytes in it the symbol is written in; `None`
    /// for a file that can't be read.
    place: Option<(usize, Range<usize>)>,
}

impl IndexedSymbol {
    /// Whether the symbol was read from its file. One that wasn't stands for an unpacked
    /// library's file that can't be read and is named after that file, so a symbol read from
    /// another file can share its name.
    pub fn was_read(&self) -> bool {
        self.place.is_some()
    }
}

impl SymbolIndex {
    /// Indexes a packed symbol library, one `.kicad_sym` file, and keeps its text. Fails as
    /// [`read_symbol_library`] does: when the file is larger than [`MAX_BYTES`], isn't
    /// well-formed or isn't a symbol library, or has more than [`MAX_ITEMS`] items.
    pub fn packed(text: impl Into<Arc<str>>) -> Result<Self, Error> {
        let mut index = Self::default();
        index.file(text.into())?;
        Ok(index.finish())
    }

    /// Indexes an unpacked symbol library, the `.kicad_sym` files of one `.kicad_symdir` folder,
    /// each given as its file name and text, as [`read_symbol_directory`] reads them: in
    /// file-name order, with a file that can't be read listed as a symbol named after it with
    /// that as its problem. Keeps the text of each file it reads. Fails only when the library
    /// has more than [`MAX_ITEMS`] items.
    pub fn unpacked<T: Into<Arc<str>>>(files: impl IntoIterator<Item = (String, T)>) -> Result<Self, Error> {
        let mut files: Vec<(String, T)> = files.into_iter().collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let mut index = Self::default();
        for (file, text) in files {
            match index.file(text.into()) {
                Ok(()) => {}
                Err(error) if index.items > MAX_ITEMS => return Err(error),
                Err(error) => {
                    let name = file.strip_suffix(".kicad_sym").unwrap_or(&file).to_owned();
                    let problem = Some(unreadable(&file, &error));
                    index.symbols.push(IndexedSymbol {
                        name,
                        extends: None,
                        description: None,
                        keywords: None,
                        footprint: None,
                        problem,
                        place: None,
                    });
                }
            }
        }
        Ok(index.finish())
    }

    /// Reads the symbols at `positions` in [`Self::symbols`] in full, in that order, each as
    /// reading the whole library gives it: its `extends` chain resolved, its content and its
    /// notes, or why it can't be read. Only those symbols and the symbols up their chains are
    /// read; nothing else of the library is. A position past the end is skipped.
    pub fn read(&self, positions: &[usize]) -> Vec<LibrarySymbol> {
        let wanted: Vec<&IndexedSymbol> = positions.iter().filter_map(|&position| self.symbols.get(position)).collect();
        let mut gather = Gather::default();
        for name in self.needed(&wanted) {
            let Some((file, bytes)) = self.by_name.get(name).and_then(|&position| self.symbols[position].place.as_ref()) else {
                continue;
            };
            // These bytes were read as one item when the library was indexed, so they read again.
            if let Ok(item) = read_node(&self.texts[*file][bytes.clone()]) {
                gather.insert(name.to_owned(), raw_lib_symbol(&item), canonical(&item));
            }
        }
        wanted
            .into_iter()
            .map(|symbol| match &symbol.place {
                Some(_) => gather.symbol(&symbol.name),
                None => unread(symbol.name.clone(), symbol.problem.clone().unwrap_or_default()),
            })
            .collect()
    }

    /// The names of the symbols reading `wanted` takes: each that has a place, and every symbol
    /// up its `extends` chain, as far as the chain goes.
    fn needed<'s>(&'s self, wanted: &[&'s IndexedSymbol]) -> BTreeSet<&'s str> {
        let mut needed = BTreeSet::new();
        for symbol in wanted.iter().filter(|symbol| symbol.place.is_some()) {
            needed.insert(symbol.name.as_str());
            needed.extend(self.walk(&symbol.name).0);
        }
        needed
    }

    /// The names up the `extends` chain of the symbol named `name`, and how it ends; see
    /// [`walk`]. Only symbols that were read are found.
    fn walk(&self, name: &str) -> (Vec<&str>, Result<(), BrokenChain>) {
        walk(name, |key| self.by_name.get_key_value(key).map(|(key, &position)| (key.as_str(), self.symbols[position].extends.as_deref())))
    }

    /// Indexes one library file. Fails, keeping nothing of it, as [`Gather::file`] does,
    /// counting items as it does, so the library's items passing [`MAX_ITEMS`] fails too.
    fn file(&mut self, text: Arc<str>) -> Result<(), Error> {
        let file = self.texts.len();
        let mut found = Vec::new();
        let mut items = self.items;
        let scanned = scan(&text, |name, item, bytes| {
            items = items.saturating_add(raw_lib_symbol(item).items).saturating_add(1);
            if items > MAX_ITEMS {
                return Err(Error::TooLarge(format!("the library has more than {MAX_ITEMS} items")));
            }
            // A field without a value is skipped, as reading the symbol skips it.
            let field = |key: &str| item.all("property").filter(|property| property.text(0) == Some(key)).find_map(|property| property.text(1));
            let kept = |value: &str| value.chars().take(MAX_INDEXED_CHARS).collect::<String>();
            let description = field("Description").filter(|value| !value.trim().is_empty()).or_else(|| field("ki_description"));
            found.push(IndexedSymbol {
                name: name.to_owned(),
                extends: item.child("extends").and_then(|extends| extends.text(0)).map(str::to_owned),
                description: description.map(kept),
                keywords: field("ki_keywords").map(kept),
                footprint: field("Footprint").map(kept),
                problem: None,
                place: Some((file, bytes)),
            });
            Ok(())
        });
        // As in `Gather::file`, a count past the limit stays, so an unpacked library stops reading.
        if scanned.is_ok() || items > MAX_ITEMS {
            self.items = items;
        }
        let (version, notes) = scanned?;
        self.texts.push(text);
        self.version = self.version.max(version);
        self.notes.merge(&notes);
        for symbol in found {
            if self.by_name.contains_key(&symbol.name) {
                self.notes.add(NAMED_TWICE);
                continue;
            }
            self.by_name.insert(symbol.name.clone(), self.symbols.len());
            self.symbols.push(symbol);
        }
        Ok(())
    }

    /// Notes each broken `extends` chain as its symbol's problem, and gives a symbol that writes
    /// no keywords those of the nearest symbol up its chain that does.
    fn finish(mut self) -> Self {
        let mut found = Vec::new();
        for (position, symbol) in self.symbols.iter().enumerate().filter(|(_, symbol)| symbol.place.is_some()) {
            let (up, end) = self.walk(&symbol.name);
            match end {
                Err(broken) => found.push((position, Err(broken_reason(broken)))),
                Ok(()) if symbol.keywords.is_none() => {
                    let inherited = up.iter().find_map(|parent| self.symbols[self.by_name[*parent]].keywords.clone());
                    found.push((position, Ok(inherited)));
                }
                Ok(()) => {}
            }
        }
        for (position, found) in found {
            match found {
                Err(reason) => self.symbols[position].problem = Some(reason),
                Ok(keywords) => self.symbols[position].keywords = keywords,
            }
        }
        self
    }
}

/// The note on a library that names a symbol twice.
const NAMED_TWICE: &str = "library symbol named twice: the first kept";

/// Reads one library file item by item, giving each named symbol to `symbol` with the bytes it
/// was read from, and returns the file's version and what it left out of the library as a whole.
/// Fails when the file is larger than [`MAX_BYTES`], isn't well-formed or isn't a symbol library,
/// or when `symbol` fails; the whole file is read before it returns, so a caller that keeps what
/// it was given only on success keeps nothing of a bad file.
fn scan<'t>(text: &'t str, mut symbol: impl FnMut(&str, &Node<'t>, Range<usize>) -> Result<(), Error>) -> Result<(Option<u64>, Notes), Error> {
    if text.len() > MAX_BYTES {
        return Err(Error::TooLarge(format!("the library file is larger than {} MiB", MAX_BYTES >> 20)));
    }
    let (mut reader, head) = Reader::open(text)?;
    if head != "kicad_symbol_lib" {
        return Err(Error::WrongFormat("a KiCad symbol library"));
    }
    let mut version = None;
    let mut notes = Notes::default();
    while let Some((item, bytes)) = reader.next_item_at()? {
        match item.head().unwrap_or_default() {
            "version" => {
                let number = item.number(0).filter(|v| *v >= 0.0 && v.fract() == 0.0 && *v <= u64::MAX as f64).map(|v| v as u64);
                if number.is_some_and(|v| v > NEWEST_KNOWN) {
                    notes.add("file newer than KiCad 10: read as far as it goes");
                }
                version = number;
            }
            "symbol" => match item.text(0) {
                Some(name) => symbol(name, &item, bytes)?,
                None => notes.add("library symbol without a name left out"),
            },
            "generator" | "generator_version" | "embedded_fonts" | "embedded_files" => {}
            other => notes.add(&format!("library item `{}` left out", short(other))),
        }
    }
    Ok((version, notes))
}

/// An item's canonical text; see [`LibrarySymbol::content`].
fn canonical(item: &Node) -> Arc<str> {
    let mut content = String::new();
    item.write_canonical(&mut content);
    Arc::from(content)
}

/// Why a symbol whose `extends` chain is broken can't be read.
fn broken_reason(broken: BrokenChain) -> String {
    match broken {
        BrokenChain::Missing(parent) => format!("it extends `{}`, which the library doesn't have", short(&parent)),
        BrokenChain::TooLong => "its `extends` chain loops or takes more than 16 steps".to_owned(),
    }
}

/// Why the symbol of an unpacked library's file `file` can't be read.
fn unreadable(file: &str, error: &Error) -> String {
    format!("its file `{}` can't be read: {error}", short(file))
}

/// A symbol named `name` that can't be read, for `reason`, with nothing read of it.
fn unread(name: String, reason: String) -> LibrarySymbol {
    LibrarySymbol { name, extends: None, symbol: Err(reason), content: Vec::new(), notes: Vec::new(), lost: Vec::new() }
}

/// At most the first 80 characters of a name, to show it in a reason or note.
fn short(name: &str) -> String {
    name.chars().take(80).collect()
}

#[cfg(test)]
mod tests;
