//! Compare board minimums independently of which limits govern the geometry check.
use super::capability::{Limit, Wanted};
use crate::board::{
    fabrication_profile::FabricationProfile,
    rules::{BelowProfile, ComparedSource, Effective, Field, Source},
    view::BoardView,
};

/// Only these entries also raise the geometry check's minimums.
const FLOORS: [(Field, Limit); 5] = [
    (Field::ClearanceNm, Limit::CopperSpacing),
    (Field::MinTrackWidthNm, Limit::TraceWidth),
    (Field::EdgeClearanceNm, Limit::CopperToEdge),
    (Field::MinViaDiameterNm, Limit::ViaLand),
    (Field::MinAnnularRingNm, Limit::AnnularRing),
];

/// Plated rules compare finished sizes only, because the plated drill tool includes an unknown
/// plating allowance. Non-plated tool and finished sizes coincide, so the stricter present entry
/// wins, preferring the finished-hole entry on a tie. A slot's finished size is its width.
const HOLES: [(Field, &[Limit]); 5] = [
    (Field::MinViaDrillNm, &[Limit::PlatedHole]),
    (Field::MinPlatedDrillNm, &[Limit::PlatedHole]),
    (Field::MinPlatedSlotWidthNm, &[Limit::PlatedHole]),
    (Field::MinNonPlatedDrillNm, &[Limit::UnplatedHole, Limit::UnplatedTool]),
    (Field::MinNonPlatedSlotWidthNm, &[Limit::UnplatedHole, Limit::UnplatedTool]),
];

/// Return the strictest length present among `entries`, keeping the earlier entry on a tie.
fn strictest(profile: &FabricationProfile, entries: &[Limit]) -> Option<(Limit, i64)> {
    let mut best = None;
    for &entry in entries {
        if let Some(Wanted::Length(profile_nm)) = entry.of(profile)
            && best.is_none_or(|(_, current)| profile_nm > current)
        {
            best = Some((entry, profile_nm));
        }
    }
    best
}

/// A diagnostic override can win the check but must not hide a looser saved board rule.
/// Without a saved record, the check uses request values in place of built-in defaults.
pub(super) fn compare_minimums(view: BoardView<'_>, effective: &Effective, profile: &FabricationProfile) -> Vec<BelowProfile> {
    let mut below = Vec::new();
    let mut compare = |field: &str, rule_nm, rule_source, entries: &[Limit]| {
        if let Some((entry, profile_nm)) = strictest(profile, entries)
            && rule_nm < profile_nm
        {
            below.push(BelowProfile {
                field: field.into(),
                rule_nm,
                rule_source,
                profile_nm,
                profile: profile.id,
                revision: profile.revision,
                entry,
            });
        }
    };
    let saved = view.authored_rules();
    let values = saved.map_or(&effective.values, |rules| &rules.values);
    let source_for = |field: Field| match saved {
        Some(rules) => ComparedSource::Board { rule: rules.id },
        None if effective.sources.get(field.as_str()) == Some(&Source::Request) => ComparedSource::Request,
        None => ComparedSource::Builtin,
    };
    for (field, entry) in FLOORS {
        compare(field.as_str(), field.value(values), source_for(field), &[entry]);
    }
    for (field, entries) in HOLES.into_iter().filter(|(field, _)| field.value(values) > 0) {
        compare(field.as_str(), field.value(values), source_for(field), entries);
    }
    // An explicit zero spacing still forbids overlapping holes. Omission disables the rule.
    if let Some(rules) = saved
        && let Some(spacing) = rules.hole_spacing.and_then(|spacing| spacing.hole_to_hole_nm)
    {
        compare("hole_to_hole_nm", spacing, ComparedSource::Board { rule: rules.id }, &[Limit::HoleToHole]);
    }
    let silk = if view.project().board.silkscreen.is_some() { ComparedSource::Silkscreen } else { ComparedSource::Builtin };
    compare("pad_clearance_nm", view.silkscreen().pad_clearance_nm, silk, &[Limit::SilkscreenClearance]);
    below
}

/// Only a strict increase changes the effective value and its source.
pub(super) fn tighten_minimums(effective: &mut Effective, profile: &FabricationProfile) {
    for (field, entry) in FLOORS {
        if let Some(Wanted::Length(limit)) = entry.of(profile)
            && limit > field.value(&effective.values)
        {
            field.set_value(&mut effective.values, limit);
            effective.sources.insert(field.as_str().into(), Source::FabricationProfile { profile: profile.id, revision: profile.revision, entry });
        }
    }
}
