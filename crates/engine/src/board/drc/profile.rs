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

/// The board records finished sizes, not tool diameters. A slot's finished size is its width.
const FINISHED_HOLES: [(Field, Limit); 5] = [
    (Field::MinViaDrillNm, Limit::PlatedHole),
    (Field::MinPlatedDrillNm, Limit::PlatedHole),
    (Field::MinPlatedSlotWidthNm, Limit::PlatedHole),
    (Field::MinNonPlatedDrillNm, Limit::UnplatedHole),
    (Field::MinNonPlatedSlotWidthNm, Limit::UnplatedHole),
];

/// A diagnostic override can win the check but must not hide a looser saved board rule.
/// Without a saved record, the check uses request values in place of built-in defaults.
pub(super) fn compare_minimums(view: BoardView<'_>, effective: &Effective, profile: &FabricationProfile) -> Vec<BelowProfile> {
    let mut below = Vec::new();
    let mut compare = |field: &str, rule_nm, rule_source, entry: Limit| {
        if let Some(Wanted::Length(profile_nm)) = entry.of(profile)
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
    for (field, entry) in FLOORS.into_iter().chain(FINISHED_HOLES.into_iter().filter(|(field, _)| field.value(values) > 0)) {
        let source = match saved {
            Some(rules) => ComparedSource::Board { rule: rules.id },
            None if effective.sources.get(field.as_str()) == Some(&Source::Request) => ComparedSource::Request,
            None => ComparedSource::Builtin,
        };
        compare(field.as_str(), field.value(values), source, entry);
    }
    // An explicit zero spacing still forbids overlapping holes. Omission disables the rule.
    if let Some(rules) = saved
        && let Some(spacing) = rules.hole_spacing.and_then(|spacing| spacing.hole_to_hole_nm)
    {
        compare("hole_to_hole_nm", spacing, ComparedSource::Board { rule: rules.id }, Limit::HoleToHole);
    }
    let silk = if view.project().board.silkscreen.is_some() { ComparedSource::Silkscreen } else { ComparedSource::Builtin };
    compare("pad_clearance_nm", view.silkscreen().pad_clearance_nm, silk, Limit::SilkscreenClearance);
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
