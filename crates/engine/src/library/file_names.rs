//! Readable file names for newly published native records (#618). A record's identity stays in
//! its contents (library, kind, id and revision); readers never parse these names, so older
//! `item-<id>-r<N>.json` files and hand-named records remain valid.
use super::sources::{Kind, NativeSource, is_document_path};
use std::collections::BTreeSet;

/// Longest stem derived from a display name, leaving room for a suffix and `-r<revision>.json`
/// within the 128-character document-name limit.
const MAX_STEM: usize = 48;

/// Native directory that holds records of `kind`.
pub fn directory(kind: Kind) -> &'static str {
    match kind {
        Kind::Symbol => "symbols",
        Kind::Footprint => "footprints",
        Kind::Category => "categories",
        Kind::Part => "parts",
        Kind::ManufacturerPart => "manufacturer-parts",
        Kind::Model => "models",
    }
}

/// Lowercase ASCII stem from a display name: letters and digits are kept, every other run of
/// characters becomes one `-`, and the result is trimmed and length-limited. A name without
/// ASCII letters or digits gives `item`.
pub fn slug(name: &str) -> String {
    let mut stem = String::new();
    for c in name.chars() {
        if stem.len() == MAX_STEM {
            break;
        }
        if c.is_ascii_alphanumeric() {
            stem.push(c.to_ascii_lowercase());
        } else if !stem.is_empty() && !stem.ends_with('-') {
            stem.push('-');
        }
    }
    let stem = stem.trim_end_matches('-');
    if stem.is_empty() { "item".into() } else { stem.into() }
}

/// Stem of an existing record file: the name without its directory, `.json` and one trailing
/// `-r<digits>` revision marker.
fn stem_of(file: &str) -> &str {
    let name = file.rsplit_once('/').map_or(file, |(_, name)| name);
    let name = name.strip_suffix(".json").unwrap_or(name);
    match name.rsplit_once("-r") {
        Some((stem, revision)) if !stem.is_empty() && !revision.is_empty() && revision.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => name,
    }
}

/// Relative path for publishing `revision` of record `id` into `destination`.
///
/// When the destination already holds a revision of the same record, its stem is reused so all
/// revisions sort together (the highest existing revision decides if stems differ). Otherwise the
/// stem comes from `name`. A stem is only used when no other record in the same directory uses
/// it and the full file name is free; otherwise `-2`, `-3`, … is appended to it. Both checks
/// ignore ASCII case, so the result is also safe on case-insensitive file systems. Without a
/// destination the plain name stem is used. If an available file name with the reused stem
/// cannot fit within the document-name limit, selection restarts with the name-derived stem.
pub fn path(destination: Option<&NativeSource>, kind: Kind, id: &str, name: &str, revision: u32) -> Result<String, String> {
    path_beside(destination, &BTreeSet::new(), kind, id, name, revision)
}

/// [`path`] for one record of several published together: `reserved` holds the paths already
/// chosen for the other records, which aren't in `destination` yet. Their stems and file names
/// count as taken by other records, so no two records of the batch share a stem.
pub fn path_beside(
    destination: Option<&NativeSource>,
    reserved: &BTreeSet<String>,
    kind: Kind,
    id: &str,
    name: &str,
    revision: u32,
) -> Result<String, String> {
    let directory = directory(kind);
    let items = destination.map(NativeSource::items).unwrap_or_default();
    let in_directory = || items.iter().filter(|item| item.file.split_once('/').is_some_and(|(dir, _)| dir == directory));
    let reserved = || reserved.iter().filter(|path| path.split_once('/').is_some_and(|(dir, _)| dir == directory));
    let file = |stem: &str| format!("{stem}-r{revision}.json");
    let own = |item: &&crate::library::sources::Item| item.key.kind == kind && item.key.id == id;
    let existing_stem = in_directory().filter(own).max_by_key(|item| item.key.revision).map(|item| stem_of(&item.file));
    let leaf = |path: &str| path.rsplit_once('/').map_or(path, |(_, name)| name).to_ascii_lowercase();
    // Stems used by other records, and every occupied file name in the directory.
    let others: BTreeSet<String> = in_directory()
        .filter(|item| !own(item))
        .map(|item| stem_of(&item.file).to_ascii_lowercase())
        .chain(reserved().map(|path| stem_of(path).to_ascii_lowercase()))
        .collect();
    let occupied: BTreeSet<String> = in_directory().map(|item| leaf(&item.file)).chain(reserved().map(|path| leaf(path))).collect();
    let name_stem = slug(name);
    for base in existing_stem.into_iter().chain(std::iter::once(name_stem.as_str())) {
        // Each record, reserved or present, can block at most one candidate. The short
        // name-derived stem leaves room for every suffix in a bounded native source.
        for suffix in 1..=items.len() + others.len() + 1 {
            let candidate = if suffix == 1 { base.to_owned() } else { format!("{base}-{suffix}") };
            let path = format!("{directory}/{}", file(&candidate));
            if !is_document_path(&path) {
                break;
            }
            let lower = candidate.to_ascii_lowercase();
            if !others.contains(&lower) && !occupied.contains(&file(&lower)) {
                return Ok(path);
            }
        }
    }
    Err(format!("Could not choose an available library file name for {name:?} (revision {revision})."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_keeps_ascii_letters_and_digits() {
        assert_eq!(slug("ATmega8"), "atmega8");
        assert_eq!(slug("  LM317 (TO-220)  "), "lm317-to-220");
        assert_eq!(slug("Custom footprint"), "custom-footprint");
        assert_eq!(slug("Ω µ"), "item");
        assert_eq!(slug("Größe 2"), "gr-e-2");
        assert_eq!(slug(&"a".repeat(200)).len(), MAX_STEM);
        assert_eq!(slug(&format!("{} {}", "a".repeat(MAX_STEM), "b".repeat(200))), "a".repeat(MAX_STEM));
        assert_eq!(slug(&format!("{} b", "a".repeat(MAX_STEM - 1))), "a".repeat(MAX_STEM - 1));
    }

    #[test]
    fn stem_of_strips_one_revision_marker() {
        assert_eq!(stem_of("symbols/atmega8-r12.json"), "atmega8");
        assert_eq!(stem_of("symbols/item-a4a0-r2.json"), "item-a4a0");
        assert_eq!(stem_of("symbols/lm317-r2-r1.json"), "lm317-r2");
        assert_eq!(stem_of("symbols/resistor.json"), "resistor");
        assert_eq!(stem_of("symbols/rack-rail.json"), "rack-rail");
    }
}
