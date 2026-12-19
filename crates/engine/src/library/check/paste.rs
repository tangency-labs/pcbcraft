//! Read-only mounting-face paste checks. Keep just the largest candidate and runner-up
//! while walking a footprint; explicit selections replace the heuristic, not the window checks.
use super::*;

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
            let Some(paste) = opening_area::definition_paste(&pad.pad, footprint.process.unwrap_or_default()).map_err(malformed)? else {
                continue;
            };
            for (index, &(area, perimeter)) in paste.windows.iter().enumerate() {
                work.charge(32)?;
                let ratio = opening_area::area_ratio_milli(area, perimeter, options.stencil_thickness_nm).map_err(malformed)?;
                if ratio < i64::from(options.area_ratio_min_milli) {
                    let window = u16::try_from(index + 1).map_err(|_| malformed("Too many paste windows".into()))?;
                    let limit = Limit { value: i64::from(options.area_ratio_min_milli), unit: Unit::Milli, comparator: Comparator::Min };
                    offer(listing, footprint, pad, Some(window), ratio, limit)?;
                }
            }
            if options.exposed_pads.is_some() {
                if selected.contains(&pad.number) {
                    found.insert(&pad.number);
                    coverage(footprint, pad, &paste, options, listing)?;
                }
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
        if largest >= Area::ONE_MM2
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
    let measured = i64::try_from(ppm).map_err(|_| malformed("Paste coverage exceeds numeric range".into()))?;
    offer(listing, footprint, pad, None, measured, Limit { value: i64::from(value), unit: Unit::Ppm, comparator })
}

fn offer(
    listing: &mut Listing<'_>,
    capture: &FootprintCapture,
    pad: &PadOccurrence,
    window: Option<u16>,
    measured: i64,
    limit: Limit,
) -> Result<(), CheckError> {
    let (footprint, number, source) = (&capture.reference, pad.number.as_str(), &capture.source);
    let (rule, key) = match window {
        None => (RuleId::PastePadCoverage, SubjectKey::Pad { footprint, number, source }),
        Some(window) => (RuleId::PasteWindowAreaRatio, SubjectKey::PasteWindow { footprint, number, source, window }),
    };
    let occurrence = PadOccurrenceRef { index: pad.index, ordinal: pad.ordinal };
    let bytes = Budget::finding_bytes(footprint, source, None, number, 1);
    listing.offer(rule, key, Some(&occurrence), bytes, || {
        let subject = match window {
            Some(window) => Subject::PasteWindow { footprint: footprint.clone(), number: number.into(), source: source.clone(), window },
            None => Subject::Pad { footprint: footprint.clone(), number: number.into(), source: source.clone() },
        };
        Finding::with_limit(rule, subject, Quantity { value: measured, unit: limit.unit }, limit, vec![occurrence])
    })
}
