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

/// Capture the other source of paste printed by fabrication, after capture_copper has
/// checked the layer artwork count. Invalid draft annotations are not process graphics.
pub(super) fn capture_paste_artwork(artwork: &[user_artwork::Artwork], work: &mut Budget) -> Result<Vec<user_artwork::Artwork>, CheckError> {
    use user_artwork::{Artwork, Content, LayerRef, LocalSide, TechnicalPurpose};

    let mut paste = Vec::new();
    for item in artwork {
        match item {
            Artwork::Shape { layer: LayerRef::Technical { purpose: TechnicalPurpose::Paste, side: LocalSide::Mounting }, shape } => {
                work.charge(64usize.saturating_add(16usize.saturating_mul(graphic_work(&shape.geometry))))?;
                if item.validate().is_ok() {
                    paste.push(item.clone());
                }
            }
            Artwork::Text { layer: LayerRef::Technical { purpose: TechnicalPurpose::Paste, side: LocalSide::Mounting }, text } => {
                match &text.content {
                    Content::Literal { value } => {
                        work.text(value)?;
                        work.charge(64usize.saturating_add(16usize.saturating_mul(value.len())))?;
                        if item.validate().is_ok() {
                            paste.push(item.clone());
                        }
                    }
                    Content::Reference | Content::Value => {
                        work.charge(128)?;
                        if item.validate().is_ok() {
                            paste.push(item.clone());
                        }
                    }
                    Content::Field { id } => {
                        work.text(id)?;
                        work.charge(128)?;
                        paste.push(item.clone());
                    }
                }
            }
            _ => {}
        }
    }
    Ok(paste)
}

fn contour_units(contour: &Contour) -> usize {
    contour.resolved_regions().map_or_else(|| contour.vertices().len(), |regions| regions.boundary_edge_count().unwrap_or(0))
}

struct SeparatePaste {
    contours: Vec<(Contour, usize)>,
    unresolved: bool,
}

/// Match the filled paths and round-ended strokes plotted by footprint_process_graphics,
/// plus explicit paste on pads with omitted mounting copper (including KiCad imports).
fn separate_paste(footprint: &FootprintCapture, work: &mut Budget) -> Result<SeparatePaste, CheckError> {
    let mut contours = Vec::new();
    let mut unresolved = false;
    let mut add = |contour: Contour| {
        let units = contour_units(&contour);
        contours.push((contour, units));
    };
    for item in &footprint.mounting_paste_artwork {
        work.checkpoint()?;
        if let user_artwork::Artwork::Text { text, .. } = item {
            match &text.content {
                user_artwork::Content::Literal { value } => {
                    work.charge(64usize.saturating_add(16usize.saturating_mul(value.len())))?;
                    if crate::parameters::needs_resolution(value) {
                        unresolved = true;
                        continue;
                    }
                }
                user_artwork::Content::Reference | user_artwork::Content::Value | user_artwork::Content::Field { .. } => {
                    // Placement or field text resolves after library capture, so it cannot prove separation.
                    unresolved = true;
                    continue;
                }
            }
        }
        for path in item.paths() {
            work.charge(128usize.saturating_mul(path.points.len()))?;
            if path.stroke_nm > 0 {
                let edges = path.points.iter().zip(path.points.iter().cycle().skip(1));
                let count = if path.closed { path.points.len() } else { path.points.len().saturating_sub(1) };
                for (&a, &b) in edges.take(count) {
                    add(Contour::capsule(a, b, path.stroke_nm as f64 / 2.));
                }
            }
            if !path.triangles.is_empty() {
                add(Contour::polygon(path.points.into(), 0));
            }
        }
    }
    for occurrence in &footprint.pads {
        work.checkpoint()?;
        let pad = &occurrence.pad;
        if let Some(LayerFeature::Shape { land }) = pad.pad_stack.as_ref().and_then(|stack| stack.mounting_paste.as_ref())
            && pad.mounting_land().is_none()
        {
            work.charge(land_build_work(&land.geometry.shape))?;
            if land.valid(pad.center, None)
                && let Some(placed) = land.place(pad.center, &|point| point)
            {
                add(placed.contour());
            }
        }
    }
    Ok(SeparatePaste { contours, unresolved })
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
        if options.exposed_pads.is_some() && selected.is_empty() {
            continue;
        }
        let separate = separate_paste(footprint, work)?;
        let mut rank_known = true;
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
            let Some(land) = pad.pad.mounting_land() else { continue };
            work.charge(land_build_work(&land.geometry.shape))?;
            let outlines = footprint.mounting_copper.get(&pad.number).map_or(&[][..], Vec::as_slice);
            if !outlines.is_empty() {
                // Account for pairwise outline interactions before invoking the planar union.
                let vertices: usize = outlines.iter().map(Vec::len).sum();
                work.charge(vertices.saturating_mul(vertices))?;
            }
            let Some(copper) = opening_area::definition_copper(&pad.pad, &land, outlines) else {
                // Without even a base area we cannot establish a unique largest pad.
                rank_known = false;
                continue;
            };
            if options.exposed_pads.is_some() {
                coverage(footprint, pad, &copper, &separate, options, work, listing)?;
            } else if copper.area > largest {
                second = largest;
                largest = copper.area;
                candidate = Some((pad, copper));
            } else {
                second = second.max(copper.area);
            }
        }
        if let Some(number) = selected.difference(&found).next() {
            return Err(malformed(format!("Unknown exposed surface pad {number:?}")));
        }
        if rank_known
            && largest >= Area::ONE_MM2
            && largest.is_at_least_multiple_of(second, 2)
            && let Some((pad, copper)) = candidate
        {
            coverage(footprint, pad, &copper, &separate, options, work, listing)?;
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
    copper: &opening_area::DefinitionCopper,
    separate: &SeparatePaste,
    options: &PasteOptions,
    work: &mut Budget,
    listing: &mut Listing<'_>,
) -> Result<(), CheckError> {
    if separate.unresolved {
        return Ok(());
    }
    let Some(land) = &copper.contour else { return Ok(()) };
    // Separate paste has no owner. Don't report a partial percentage when it touches
    // this land or a planar query cannot establish separation (MIN_POSITIVE).
    let units = contour_units(land);
    for (other, cost) in &separate.contours {
        work.charge(units.saturating_mul(*cost))?;
        if units == 0 || *cost == 0 || land.gap(other) <= f64::MIN_POSITIVE {
            return Ok(());
        }
    }
    if let Some(stack) = &pad.pad.pad_stack {
        work.charge(stack.paste_openings(true).len().saturating_mul(32))?;
    }
    let malformed = |reason| CheckError::Malformed { file: footprint.reference.id.clone(), reason };
    let Some(total) = opening_area::definition_paste(&pad.pad, footprint.process, copper.base).map_err(malformed)? else { return Ok(()) };
    let ppm = total.coverage_ppm(copper.area).map_err(malformed)?;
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
