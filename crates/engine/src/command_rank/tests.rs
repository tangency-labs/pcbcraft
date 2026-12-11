use std::collections::BTreeSet;

use super::{SEEDED_USAGE_ORDER, usage_order_from_counts, usage_rank};

/// Namespaces whose commands an open editor window describes, not the engine catalog.
const WINDOW_NAMESPACES: &[&str] = &["view.", "window.", "arrangement.", "app.", "file.", "ui."];

/// The seed names each command once, and every engine ID in it is a real catalog command, so a
/// rename cannot silently leave a stale rank behind. Window IDs are checked against the live
/// catalog by the app's tests.
#[test]
fn seeded_order_names_distinct_known_commands() {
    let distinct: BTreeSet<&str> = SEEDED_USAGE_ORDER.iter().copied().collect();
    assert_eq!(distinct.len(), SEEDED_USAGE_ORDER.len(), "a command is seeded twice");
    let engine: BTreeSet<&str> = crate::catalog().iter().map(|command| command.id).collect();
    for id in SEEDED_USAGE_ORDER {
        assert!(engine.contains(id) || WINDOW_NAMESPACES.iter().any(|namespace| id.starts_with(namespace)), "unknown seeded command {id}");
    }
    assert!(SEEDED_USAGE_ORDER.iter().any(|id| id.starts_with("schematic.")) && SEEDED_USAGE_ORDER.iter().any(|id| id.starts_with("pcb.")));
}

/// Ranks count from 1 in seed order; unseeded IDs are unranked.
#[test]
fn usage_rank_follows_the_seed() {
    assert_eq!(usage_rank(SEEDED_USAGE_ORDER[0]), Some(1));
    for (position, id) in SEEDED_USAGE_ORDER.iter().enumerate() {
        assert_eq!(usage_rank(id), Some(u32::try_from(position + 1).unwrap()), "{id}");
    }
    assert_eq!(usage_rank("schematic.nothing"), None);
    assert_eq!(usage_rank(""), None);
}

/// Recorded counts reorder the seed, most used first; equal counts keep the seeded order, repeated
/// IDs add up, and a recorded unseeded command joins the order by its count.
#[test]
fn usage_order_from_counts_tunes_the_seed() {
    let seed: Vec<String> = SEEDED_USAGE_ORDER.iter().map(|id| (*id).to_owned()).collect();
    assert_eq!(usage_order_from_counts(&[]), seed);

    let last = SEEDED_USAGE_ORDER[SEEDED_USAGE_ORDER.len() - 1];
    let second = SEEDED_USAGE_ORDER[1];
    let tuned = usage_order_from_counts(&[(last, 3), ("schematic.custom", 5), (second, 2), (last, 4)]);
    assert_eq!(tuned[..3], [last.to_owned(), "schematic.custom".to_owned(), second.to_owned()]);
    assert_eq!(tuned.len(), SEEDED_USAGE_ORDER.len() + 1);
    let rest: Vec<&String> = seed.iter().filter(|id| *id != last && *id != second).collect();
    assert_eq!(tuned[3..].iter().collect::<Vec<_>>(), rest);
}
