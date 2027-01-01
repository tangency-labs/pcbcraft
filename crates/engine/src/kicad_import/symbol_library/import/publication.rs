//! Preparing chosen symbols of a KiCad library for publication into a native library (#338).
//!
//! Each chosen symbol is converted on its own and compared with the destination: a symbol whose
//! ID is free becomes revision 1 of a new native symbol, one the destination already holds is
//! skipped and reported, and a refusal names its reason. A symbol whose ID the destination
//! holds with other content is imported only under an ID the caller chooses for a copy; an
//! existing symbol never gets a new revision here, so edits made to it after an earlier import
//! are kept. Nothing here reads files or writes: the host publishes each prepared record.

use super::KicadSymbolLibrary;
use crate::authoring::publishing::Publication;
use crate::board::definition::{Source, valid_id};
use crate::library::parts::Reference;
use crate::library::sources::{Documents, Kind, MAX_FILES, MAX_SOURCE_BYTES, NativeSource};
use crate::library::{self, file_names};
use crate::schematic::SymbolDefinition;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The `source.kind` an imported symbol records.
pub const SOURCE_KIND: &str = "kicad-symbol";

/// The most symbols one import takes. Each new symbol is published on its own, after the
/// destination is checked again, so a much larger import would hold the library for long.
pub const MAX_CHOICES: usize = 500;

/// The longest KiCad symbol name a choice takes, in characters.
const MAX_NAME_CHARS: usize = 1024;

/// A symbol chosen for import, by its name in the KiCad library.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    /// The symbol's name in the KiCad library.
    pub name: String,
    /// A new native ID to import the symbol under, as a copy, when the destination already
    /// holds a different symbol under its own ID. `None` imports it under its own ID.
    #[serde(default)]
    pub copy_as: Option<String>,
}

/// The JSON schema of the `symbols` an import takes: 1 to [`MAX_CHOICES`] choices, each a
/// symbol `name` and an optional `copy_as` native ID.
pub fn choices_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_CHOICES,"items":{"type":"object","additionalProperties":false,"required":["name"],
        "properties":{"name":{"type":"string","minLength":1,"maxLength":MAX_NAME_CHARS},
            "copy_as":{"type":"string","minLength":1,"maxLength":64,"pattern":"^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$"}}}})
}

/// Reads the `symbols` of an import. Refuses anything [`choices_schema`] doesn't allow and a
/// symbol named twice; whether a `copy_as` is a valid ID is judged per symbol by [`prepare`].
pub fn parse_choices(value: &Value) -> Result<Vec<Choice>, String> {
    let choices: Vec<Choice> = serde_json::from_value(value.clone()).map_err(|error| format!("symbols: {error}"))?;
    if choices.is_empty() || choices.len() > MAX_CHOICES {
        return Err(format!("symbols: choose 1 to {MAX_CHOICES} symbols"));
    }
    let mut names = BTreeSet::new();
    for choice in &choices {
        if choice.name.is_empty() || choice.name.chars().count() > MAX_NAME_CHARS {
            return Err(format!("symbols: a name has 1 to {MAX_NAME_CHARS} characters"));
        }
        if !names.insert(choice.name.as_str()) {
            return Err(format!("symbols: `{}` is chosen twice", choice.name));
        }
    }
    Ok(choices)
}

/// What importing one chosen symbol comes to.
#[derive(Clone, Debug)]
pub enum Outcome {
    /// Ready to publish as revision 1 of a new native symbol.
    New(Arc<Prepared>),
    /// The destination already holds a symbol with this ID and the same content.
    Available { id: String },
    /// The destination holds a symbol with this ID whose content differs. It is skipped; the
    /// caller can import it as a copy under another ID.
    Differs { id: String },
    /// The symbol can't be imported, with the reason.
    Refused { reason: String },
}

impl Outcome {
    /// The outcome for an import summary: `status` (`new`, `available`, `differs` or
    /// `refused`), the native `id` where there is one and the `reason` of a refusal.
    pub fn inspect(&self) -> Value {
        match self {
            Self::New(prepared) => json!({"status":"new","id":prepared.id,"file":prepared.path()}),
            Self::Available { id } => json!({"status":"available","id":id}),
            Self::Differs { id } => json!({"status":"differs","id":id}),
            Self::Refused { reason } => json!({"status":"refused","reason":reason}),
        }
    }
}

/// One converted symbol ready to publish: its native record under a destination-relative path,
/// and the exact manifest it was prepared against. See [`Publication`].
#[derive(Clone, Debug)]
pub struct Prepared {
    documents: Documents,
    manifest: String,
    library: String,
    id: String,
    name: String,
}

impl Prepared {
    /// The destination-relative path of the record, such as `symbols/lm317-r1.json`.
    pub fn path(&self) -> &str {
        self.documents.keys().next().map(String::as_str).unwrap_or_default()
    }

    /// The native symbol's display name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Publication for Prepared {
    fn documents(&self) -> &Documents {
        &self.documents
    }
    fn manifest(&self) -> &str {
        &self.manifest
    }
    /// A new symbol: nothing was published under its ID when it was prepared.
    fn latest(&self) -> u32 {
        0
    }
    fn reference(&self) -> Reference {
        Reference { library: self.library.clone(), id: self.id.clone(), revision: 1 }
    }
    fn kind(&self) -> Kind {
        Kind::Symbol
    }
}

/// Prepares `choices` of `library`, read from the file or folder named `file_name`, for
/// publication into `destination`, whose manifest is `manifest`. `remembered` holds the highest
/// revision of each symbol ID the catalog has seen in the destination
/// ([`crate::library::sources::Catalog::highest_revisions`]), including revisions whose files
/// are gone.
///
/// Each choice is judged on its own, in order, and gets an [`Outcome`]; one refusal never stops
/// the others. Refused are a name the library doesn't have, a symbol the conversion refuses, a
/// `copy_as` that isn't a valid native ID or that the destination or an earlier choice already
/// uses, a symbol whose ID an earlier choice already takes, and an ID `remembered` holds that
/// the destination's files no longer have: revision 1 of it is taken, so it is never written
/// again with other content. New records get distinct file
/// names, so the host can publish them one after the other. Each records where it came from:
/// [`SOURCE_KIND`], the KiCad content revision and `<file_name>:<symbol name>`.
///
/// # Errors
/// When `manifest` isn't a writable destination's or `destination` holds another library.
pub fn prepare(
    library: &KicadSymbolLibrary,
    file_name: &str,
    choices: &[Choice],
    destination: &NativeSource,
    remembered: &BTreeMap<String, u32>,
    manifest: &str,
) -> Result<Vec<(String, Outcome)>, String> {
    let target = crate::authoring::publishing::destination(manifest)?;
    if destination.library() != target {
        return Err("The destination documents do not match the library manifest.".into());
    }
    let mut batch = Batch { reserved_paths: BTreeSet::new(), reserved_ids: BTreeSet::new() };
    Ok(choices
        .iter()
        .map(|choice| {
            let outcome =
                batch.one(library, file_name, choice, destination, remembered, manifest).unwrap_or_else(|reason| Outcome::Refused { reason });
            (choice.name.clone(), outcome)
        })
        .collect())
}

/// Whether the new symbols among `outcomes` fit together into a library that already holds
/// `used`, its number of files and of bytes ([`NativeSource::size`]). A caller checks this
/// before it publishes the first one, against the library as read under its publication lock;
/// otherwise the import could stop fitting partway.
///
/// # Errors
/// When they exceed [`MAX_SOURCE_BYTES`] or [`MAX_FILES`], with what they take and what is left.
pub fn check_size<'a>(used: (usize, usize), outcomes: impl IntoIterator<Item = &'a Outcome>) -> Result<(), String> {
    let (mut files, mut bytes) = (0, 0);
    for outcome in outcomes {
        if let Outcome::New(prepared) = outcome {
            files += prepared.documents.len();
            bytes += prepared.documents.values().map(String::len).sum::<usize>();
        }
    }
    fits(used, (files, bytes), (MAX_FILES, MAX_SOURCE_BYTES))
}

/// Whether `new` fits beside `used` within `limit`, each a number of files and of bytes.
/// Nothing new always fits, also into a library that is full.
fn fits(used: (usize, usize), new: (usize, usize), limit: (usize, usize)) -> Result<(), String> {
    const ADVICE: &str = "Choose fewer symbols or another library.";
    let symbols = if new.0 == 1 { "The new symbol takes" } else { "The new symbols take" };
    // Tenths of a MiB, rounded so that what is needed never reads as what is left.
    let (needed, left) = (new.1.saturating_mul(10).div_ceil(1 << 20), limit.1.saturating_sub(used.1) * 10 / (1 << 20));
    let mib = |tenths: usize| format!("{}.{} MiB", tenths / 10, tenths % 10);
    if new.1 > limit.1 {
        return Err(format!("{symbols} {}, but a library holds at most {} MiB. Choose fewer symbols.", mib(needed), limit.1 >> 20));
    }
    if new.0 > 0 && used.1 + new.1 > limit.1 {
        return Err(format!("{symbols} {}, but this library has {} left of {} MiB. {ADVICE}", mib(needed), mib(left), limit.1 >> 20));
    }
    if new.0 > 0 && used.0 + new.0 > limit.0 {
        return Err(format!("{symbols} {} files, but this library has room for {} of {}. {ADVICE}", new.0, limit.0.saturating_sub(used.0), limit.0));
    }
    Ok(())
}

/// What the choices judged so far have taken.
struct Batch {
    /// Paths of records prepared so far.
    reserved_paths: BTreeSet<String>,
    /// Native IDs of every choice judged so far that has one.
    reserved_ids: BTreeSet<String>,
}

impl Batch {
    /// The outcome of one choice; an error is the reason it is refused.
    fn one(
        &mut self,
        library: &KicadSymbolLibrary,
        file_name: &str,
        choice: &Choice,
        destination: &NativeSource,
        remembered: &BTreeMap<String, u32>,
        manifest: &str,
    ) -> Result<Outcome, String> {
        // A symbol that was read comes before a file named like it that can't be read, which
        // is found only when no symbol has the name, to refuse it with its problem.
        let named = |read: bool| library.symbols().iter().position(|symbol| symbol.name == choice.name && symbol.was_read() == read);
        let position = named(true).or_else(|| named(false)).ok_or_else(|| format!("the KiCad library has no symbol named `{}`", choice.name))?;
        let converted = library.convert(position)?;
        let id = match &choice.copy_as {
            Some(copy) if !valid_id(copy) => {
                return Err(format!("`{copy}` isn't a valid native ID: use 1 to 64 lowercase letters, digits and inner hyphens"));
            }
            Some(copy) if latest(destination, copy).is_some() => {
                return Err(format!("the destination library already has a symbol `{copy}`; choose another ID for the copy"));
            }
            Some(copy) => copy.clone(),
            None => converted.id.clone(),
        };
        if self.reserved_ids.contains(&id) {
            return Err(format!("another chosen symbol is imported as `{id}`"));
        }
        // The catalog still knows revisions whose files are gone; writing r1 again would give
        // an existing address other content, which the catalog quarantines.
        if let Some(revision) = remembered.get(&id).filter(|_| latest(destination, &id).is_none()) {
            return Err(format!(
                "the destination library had a symbol `{id}` (up to r{revision}) whose files are gone; refresh the source if they are back, or give the import another copy_as ID"
            ));
        }
        let mut document: Value = serde_json::from_str(&converted.text).map_err(|error| error.to_string())?;
        document["format"] = json!(library::SYMBOL_FORMAT_V9);
        document["id"] = json!(id);
        let source = Source { kind: SOURCE_KIND.into(), reference: converted.revision.clone(), locator: locator(file_name, &choice.name) };
        source.validate()?;
        document["source"] = serde_json::to_value(&source).map_err(|error| error.to_string())?;
        let name = document["name"].as_str().unwrap_or(&id).to_owned();
        let path = file_names::path_beside(Some(destination), &self.reserved_paths, Kind::Symbol, &id, &name, 1)?;
        let mut text = serde_json::to_string_pretty(&document).map_err(|error| error.to_string())?;
        text.push('\n');
        let candidate = symbol_in(manifest, &path, &text)?;
        // Only a choice that gets an outcome takes its ID; a refused one leaves it to the others.
        self.reserved_ids.insert(id.clone());
        if choice.copy_as.is_none()
            && let Some(existing) = latest(destination, &id)
        {
            return Ok(if same_content(&existing, &candidate)? { Outcome::Available { id } } else { Outcome::Differs { id } });
        }
        self.reserved_paths.insert(path.clone());
        Ok(Outcome::New(Arc::new(Prepared {
            documents: Documents::from([(path, text)]),
            manifest: manifest.to_owned(),
            library: target(manifest)?,
            id,
            name,
        })))
    }
}

/// Where an imported symbol came from: the KiCad library's file or folder name, never its
/// path, and the symbol's name, cut to the source record's 1,024-byte locator limit.
fn locator(file_name: &str, symbol: &str) -> String {
    let mut locator = format!("{file_name}:{symbol}");
    let limit = Source::LIMITS[2].1;
    if locator.len() > limit {
        let mut end = limit;
        while !locator.is_char_boundary(end) {
            end -= 1;
        }
        locator.truncate(end);
    }
    locator.trim().to_owned()
}

/// The library ID `manifest` names.
fn target(manifest: &str) -> Result<String, String> {
    crate::authoring::publishing::destination(manifest)
}

/// The latest revision of the symbol `id` in `destination`.
fn latest(destination: &NativeSource, id: &str) -> Option<Arc<SymbolDefinition>> {
    destination
        .items()
        .iter()
        .filter(|item| item.key.kind == Kind::Symbol && item.key.id == id)
        .max_by_key(|item| item.key.revision)
        .and_then(|item| item.symbol())
}

/// The symbol record `text` as the destination would read it, at `path` beside `manifest`, so
/// it carries the destination's library identity and attribution like the symbols already there.
fn symbol_in(manifest: &str, path: &str, text: &str) -> Result<Arc<SymbolDefinition>, String> {
    let documents = Documents::from([("library.json".to_owned(), manifest.to_owned()), (path.to_owned(), text.to_owned())]);
    let source = NativeSource::load(&documents)?;
    if let Some(problem) = source.problems().first() {
        return Err(format!("its native symbol isn't valid: {problem}"));
    }
    source.items().iter().find_map(|item| item.symbol()).ok_or_else(|| "its native symbol can't be read back".into())
}

/// Whether `existing`, the destination's latest revision of a symbol, and `candidate`, the
/// converted KiCad symbol under the same ID, count as the same symbol, so the import reports it
/// as already available instead of as a different symbol. Only the published `revision` and
/// the `source` record may differ: they say when and from where a symbol was published, not
/// what it is. Any other difference, a changed display name included, is an edit to keep.
fn same_content(existing: &SymbolDefinition, candidate: &SymbolDefinition) -> Result<bool, String> {
    let saved = |symbol: &SymbolDefinition| serde_json::to_value(library::saved_copy(symbol)).map_err(|error| error.to_string());
    let (mut existing, mut candidate) = (saved(existing)?, saved(candidate)?);
    for value in [&mut existing, &mut candidate] {
        if let Some(object) = value.as_object_mut() {
            for field in ["revision", "source"] {
                object.remove(field);
            }
        }
    }
    Ok(existing == candidate)
}

#[cfg(test)]
mod tests;
