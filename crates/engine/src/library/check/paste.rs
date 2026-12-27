//! Read-only mounting-face exposed-pad paste coverage checks. Keep just the largest candidate
//! and runner-up while walking a footprint; explicit selections replace the heuristic.
use super::*;

/// Capture only the outlines that can extend mounting lands, not net ties, annotations
/// or opposite-face copper. Check native geometry limits before copying a draft path.
pub(super) fn capture_copper(artwork: &[user_artwork::Artwork], work: &mut Budget) -> Result<BTreeMap<String, Vec<Vec<Point>>>, CheckError> {
    use user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide, MAX_ARTWORK, copper_outline};

    if artwork.len() > MAX_ARTWORK {
        return Err(CheckError::TooLarge { what: "Footprint layer artwork".into(), limit: MAX_ARTWORK });
    }
    work.charge(artwork.len())?;
    let mut copper = BTreeMap::<String, Vec<Vec<Point>>>::new();
    for item in artwork {
        let Artwork::Shape { layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number } }, shape } = item else {
            continue;
        };
        let vertices = match &shape.geometry {
            Geometry::Rectangle { .. } => 4,
            Geometry::Polyline { points, closed: true } => points.len(),
            _ => continue,
        };
        work.text(number)?;
        work.charge(64usize.saturating_add(16usize.saturating_mul(vertices)))?;
        if shape.validate_geometry(MAX_OFFSET_NM, 0).is_err() {
            continue;
        }
        if let Some(mut points) = copper_outline(shape) {
            if points.first() == points.last() {
                points.pop();
            }
            if points.len() < 3 || user_artwork::fill_triangles(&points).is_err() {
                continue;
            }
            copper.entry(number.clone()).or_default().push(points);
        }
    }
    Ok(copper)
}

pub(super) fn evaluate(
    footprints: &[FootprintCapture],
    options: &PasteOptions,
    work: &mut Budget,
    listing: &mut Listing<'_>,
) -> Result<(), CheckError> {
    let mut matched = BTreeSet::new();
    for footprint in footprints {
        work.checkpoint()?;
        let reference = &footprint.reference;
        let qualified = format!("{}/{}", reference.library, reference.id);
        let malformed = |reason: String| CheckError::Malformed { file: qualified.clone(), reason };
        let mut selected: BTreeSet<&String> = BTreeSet::new();
        if let Some(map) = &options.exposed_pads {
            for key in [&reference.id, &qualified] {
                if let Some((name, numbers)) = map.get_key_value(key) {
                    matched.insert(name);
                    selected.extend(numbers);
                }
            }
        }
        let mut largest = Area::ZERO;
        let mut second = Area::ZERO;
        let mut candidate = None;
        let mut found = BTreeSet::new();
        for pad in &footprint.pads {
            work.checkpoint()?;
            if pad.pad.copper != CopperBinding::ComponentSide || pad.pad.drill_nm.is_some() || pad.pad.plated_slot.is_some() {
                continue;
            }
            if selected.contains(&pad.number) {
                found.insert(&pad.number);
            } else if options.exposed_pads.is_some() {
                continue;
            }
            let outlines = footprint.mounting_copper.get(&pad.number).map_or(&[][..], Vec::as_slice);
            if !outlines.is_empty() {
                // Account for pairwise outline interactions before invoking the planar union.
                let vertices: usize = outlines.iter().map(Vec::len).sum();
                work.charge(vertices.saturating_mul(vertices))?;
            }
            let Some(paste) = opening_area::definition_paste(&pad.pad, footprint.process, outlines).map_err(malformed)? else {
                continue;
            };
            if paste.explicit_window_count > 0 {
                work.charge(paste.explicit_window_count.saturating_mul(32))?;
            }
            if options.exposed_pads.is_some() {
                coverage(footprint, pad, &paste, options, listing)?;
            } else if paste.copper > largest {
                second = largest;
                largest = paste.copper;
                candidate = Some((pad, paste));
            } else {
                second = second.max(paste.copper);
            }
        }
        if let Some(number) = selected.difference(&found).next() {
            return Err(malformed(format!("Unknown exposed surface pad {number:?}")));
        }
        if options.exposed_pads.is_none()
            && largest >= Area::ONE_MM2
            && largest.is_at_least_multiple_of(second, 2)
            && let Some((pad, paste)) = candidate
        {
            coverage(footprint, pad, &paste, options, listing)?;
        }
    }
    if let Some(map) = &options.exposed_pads
        && let Some(key) = map.keys().find(|key| !matched.contains(*key))
    {
        return Err(CheckError::Malformed { file: "paste".into(), reason: format!("Unknown footprint {key:?} in exposed_pads") });
    }
    Ok(())
}

fn coverage(
    footprint: &FootprintCapture,
    pad: &PadOccurrence,
    paste: &opening_area::DefinitionPaste,
    options: &PasteOptions,
    listing: &mut Listing<'_>,
) -> Result<(), CheckError> {
    let malformed = |reason| CheckError::Malformed { file: footprint.reference.id.clone(), reason };
    let ppm = paste.total_paste.coverage_ppm(paste.copper).map_err(malformed)?;
    let (value, comparator) = if ppm < i128::from(options.coverage_min_ppm) {
        (options.coverage_min_ppm, Comparator::Min)
    } else if ppm > i128::from(options.coverage_max_ppm) {
        (options.coverage_max_ppm, Comparator::Max)
    } else {
        return Ok(());
    };
    let measured = Quantity { value: ppm, unit: Unit::Ppm };
    let limit = Limit { value: i64::from(value), unit: Unit::Ppm, comparator };
    let (reference, number, source) = (&footprint.reference, pad.number.as_str(), &footprint.source);
    let key = SubjectKey::Pad { footprint: reference, number, source };
    let occurrence = PadOccurrenceRef { index: pad.index, ordinal: pad.ordinal };
    // Reserve the overflow envelope and up to 39 decimal digits when needed.
    let extra = if ppm > i128::from(u64::MAX) { 80 } else { 0 };
    let bytes = Budget::finding_bytes(reference, source, None, number, 1).saturating_add(extra);
    listing.offer(RuleId::PastePadCoverage, key, Some(&occurrence), bytes, || {
        let subject = Subject::Pad { footprint: reference.clone(), number: number.into(), source: source.clone() };
        Finding::with_limit(RuleId::PastePadCoverage, subject, measured, limit, vec![occurrence])
    })
}
