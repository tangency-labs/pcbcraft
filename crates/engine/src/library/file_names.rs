//! Readable file names for newly published native records (#618). A record's identity stays in
//! its contents (library, kind, id and revision); readers never parse these names, so older
//! `item-<id>-r<N>.json` files and hand-named records remain valid.
use super::sources::{Kind, NativeSource};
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
        if c.is_ascii_alphanumeric() {
            if stem.len() == MAX_STEM {
                break;
            }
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
/// destination the plain name stem is used. A reused stem too long for the 128-character
/// document-name limit falls back to the name stem.
pub fn path(destination: Option<&NativeSource>, kind: Kind, id: &str, name: &str, revision: u32) -> String {
    let directory = directory(kind);
    let items = destination.map(NativeSource::items).unwrap_or_default();
    let in_directory = || items.iter().filter(|item| item.file.split_once('/').is_some_and(|(dir, _)| dir == directory));
    let file = |stem: &str| format!("{stem}-r{revision}.json");
    let own = |item: &&crate::library::sources::Item| item.key.kind == kind && item.key.id == id;
    let base = in_directory()
        .filter(own)
        .max_by_key(|item| item.key.revision)
        .map(|item| stem_of(&item.file).to_owned())
        .filter(|stem| format!("{stem}-99").len() + file("").len() <= 128)
        .unwrap_or_else(|| slug(name));
    // Stems used by other records, and every occupied file name in the directory.
    let others: BTreeSet<String> = in_directory().filter(|item| !own(item)).map(|item| stem_of(&item.file).to_ascii_lowercase()).collect();
    let occupied: BTreeSet<String> =
        in_directory().map(|item| item.file.rsplit_once('/').map_or(item.file.as_str(), |(_, name)| name).to_ascii_lowercase()).collect();
    let stem = (1..)
        .map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") })
        .find(|candidate| {
            let lower = candidate.to_ascii_lowercase();
            !others.contains(&lower) && !occupied.contains(&file(&lower))
        })
        .unwrap_or(base);
    format!("{directory}/{}", file(&stem))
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
