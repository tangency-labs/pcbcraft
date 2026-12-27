//! EasyEDA Pro board export of one addressed board, as an `.epru` row database.
//!
//! Written from the public EasyEDA Pro format reference and the record shapes the
//! [`crate::easyeda_import`] reader accepts; no EasyEDA or other EDA source was read. Native
//! nanometres in the board's Y-down frame become EasyEDA mil in its Y-up frame, and rotations
//! keep the counter-clockwise convention. The file holds one `PCB` document (board outline,
//! top-side components with designator and footprint attributes, pad nets, tracks and vias) and
//! one `FOOTPRINT` document per distinct footprint definition used. Artwork, stackup details and
//! pours that do not alter connectivity are reported as findings; anything that would change
//! supported copper or connectivity when left out refuses the export instead.

use super::{
    definition::{CircularNpth, CopperBinding, PadShape},
    fabrication::{Output, file_part},
    pad_process::Process,
    pad_process::offset_aperture,
    padstack::{CopperSelector, LandGeometry, LayerFeature, PadStack},
    setup::{LayerPurpose, Stratum},
    slot::MechanicalSlot,
    user_artwork::{Artwork, LayerRef},
    via_protection::ViaProtection,
    view::BoardView,
};
use crate::{CommandError, Session, schematic::Point};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[cfg(test)]
mod tests;

/// Generate the addressed board's EasyEDA Pro `.epru` row database; edits nothing.
pub const EXPORT_EASYEDA_PRO: &str = "pcb.export_easyeda_pro";

/// Nanometres in one mil, the unit of every written coordinate and length.
const NM_PER_MIL: f64 = 25_400.0;

/// EasyEDA's layer code of the top copper layer.
const TOP_COPPER: u32 = 1;
/// EasyEDA's layer code of the bottom copper layer.
const BOTTOM_COPPER: u32 = 2;
/// EasyEDA's layer code of the first inner copper layer minus one: inner layer `n` is `14 + n`.
const INNER_BASE: u32 = 14;
/// EasyEDA's layer code of a pad that spans every copper layer.
const MULTI_LAYER: u32 = 12;

/// Most documents (the `PCB` plus one per footprint) the standalone EasyEDA reader accepts in one
/// row database; mirrors `pcbcraft_easyeda`'s own limit.
const MAX_REIMPORT_DOCUMENTS: usize = 4096;

/// One generated database, the findings for content it leaves out, and its counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Export {
    /// The `.epru` file, named `<project>-<board>.epru`.
    pub file: Output,
    /// One object per kind of content left out.
    pub findings: Vec<Value>,
    /// Written components, footprints, tracks and vias.
    pub counts: Value,
}

/// Append-only writer of `.epru` records with one rising ticket.
struct Rows {
    text: String,
    ticket: u64,
}

impl Rows {
    /// Start an empty database.
    fn new() -> Self {
        Self { text: String::new(), ticket: 0 }
    }

    /// Write one record. `id` is omitted for `DOCHEAD`, which has none.
    fn record(&mut self, kind: &str, id: Option<&str>, body: &Value) {
        self.ticket += 1;
        let header = match id {
            Some(id) => json!({"type": kind, "ticket": self.ticket, "id": id}),
            None => json!({"type": kind, "ticket": self.ticket}),
        };
        self.text.push_str(&format!("{header}||{body}|\n"));
    }

    /// Start a document of `doc_type` with the 16-digit identifier `uuid`.
    fn document(&mut self, doc_type: &str, uuid: &str) {
        self.record("DOCHEAD", None, &json!({"docType": doc_type, "uuid": uuid}));
    }
}

/// A native length in nanometres as mil, rounded to 0.0001 mil (about 2.5 nm).
fn mil(nm: i64) -> f64 {
    (nm as f64 / NM_PER_MIL * 10_000.0).round() / 10_000.0
}

/// A native board point as EasyEDA's Y-up mil pair.
fn mil_point(point: Point) -> (f64, f64) {
    (mil(point.x_nm), mil(-point.y_nm))
}

/// A stable 16-digit hexadecimal document identifier derived from `text` (FNV-1a, 64 bit).
fn short_id(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Report `count` objects of one kind this export leaves out, when there are any.
fn left_out(findings: &mut Vec<Value>, kind: &str, count: usize, what: &str) {
    if count > 0 {
        findings.push(json!({"kind": kind, "count": count, "message": format!("Not exported: {count} {what}.")}));
    }
}

impl BoardView<'_> {
    /// Write this board as an EasyEDA Pro row database.
    ///
    /// Fails without a board setup or a single closed straight-edged Board Outline (further
    /// closed contours such as cut-outs refuse), for a footprint placed on the bottom side, for a
    /// non-plated hole with post-machining or a finished-diameter tolerance, or a slot closed on a
    /// mask face, for any board-local pad override, for
    /// routed circular arcs, for blind or buried vias (every via is written as a through via,
    /// so a span would silently widen; the message names the first such via), for more than 34
    /// copper layers, for vias requiring plugging or
    /// filling, for copper zones whose fill would join otherwise separate routed islands, for
    /// teardrops, and for a pad this slice cannot express exactly (non-round holes, slots,
    /// polygon or compound lands, bottom-only or partial copper, mask or paste process margins).
    /// Of the per-layer pad stacks, solder-mask and paste openings that are uniform expansions
    /// of the land and omitted inner-layer copper are written; every other stack is refused. Silkscreen, mask and paste artwork,
    /// zones that do not change connectivity, text and stackup thicknesses are left out and
    /// reported in the findings. The output depends only on the board, so the same board gives
    /// the same bytes.
    pub fn easyeda_pro(self) -> Result<Export, String> {
        self.require_through_vias("EasyEDA Pro export")?;
        let project = self.project();
        let setup = self.setup().ok_or("Initialize the board setup before exporting an EasyEDA Pro board.")?;
        let mut findings = Vec::new();

        // Copper layers in stack order: top, inner layers, bottom.
        let copper: Vec<(Uuid, String)> = setup
            .stackup()
            .strata
            .iter()
            .filter_map(|stratum| match stratum {
                Stratum::Copper { layer, .. } => setup.layers().iter().find(|record| record.id == *layer && record.purpose == LayerPurpose::Copper),
                Stratum::Dielectric { .. } | Stratum::ThermalDielectric { .. } | Stratum::MetalBase { .. } => None,
            })
            .map(|record| (record.id, record.name.clone()))
            .collect();
        if copper.len() < 2 {
            return Err("The board setup needs at least two copper layers to export.".into());
        }
        if copper.len() > 34 {
            return Err(format!("EasyEDA Pro supports at most 34 copper layers; this board has {}, so it cannot be exported exactly.", copper.len()));
        }
        let last = copper.len() - 1;
        let codes: BTreeMap<Uuid, u32> = copper
            .iter()
            .enumerate()
            .map(|(index, (id, _))| {
                let code = match index {
                    0 => TOP_COPPER,
                    i if i == last => BOTTOM_COPPER,
                    i => INNER_BASE + i as u32,
                };
                (*id, code)
            })
            .collect();

        // Board outline: the largest closed straight-edged contour.
        let profile = self.profile_drawings()?;
        if profile.iter().any(|drawing| !drawing.arcs.is_empty()) {
            return Err("EasyEDA export does not yet support curved Board Outline drawings.".into());
        }
        let closed: Vec<_> = profile.iter().filter(|drawing| drawing.closed && drawing.points.len() >= 3).collect();
        let outer = closed
            .iter()
            .enumerate()
            .max_by_key(|(index, drawing)| (doubled_area(&drawing.points).abs(), std::cmp::Reverse(*index)))
            .map(|(_, drawing)| *drawing)
            .ok_or("Draw a closed Board Outline before exporting an EasyEDA Pro board.")?;
        if closed.len() > 1 {
            return Err(format!(
                "EasyEDA export cannot yet write the {} further closed Board Outline contours (cut-outs or separate pieces); remove them or export a board with one outline.",
                closed.len() - 1
            ));
        }
        left_out(&mut findings, "open_outline", profile.len() - closed.len(), "open Board Outline paths");

        // Omitted pours must not change physical connectivity. A zone that joins separate routed
        // islands would do so, so refuse it; a redundant or isolated zone is only reported.
        if super::fill::zones_change_connectivity(self)
            .map_err(|reason| format!("Copper zone connectivity could not be checked before EasyEDA Pro export: {reason}"))?
        {
            return Err(format!(
                "This board can't be exported to EasyEDA Pro exactly: its {} copper zone(s) connect otherwise separate routed copper islands, and this export does not write pours, so the connection would be lost.",
                self.zones().len()
            ));
        }

        // Names come from direct pad contacts, local net assignments on imported standalone
        // copper and authored via assignments on routed copper alone, so a completed zone fill
        // cannot change the bytes of the same board.
        let nets = self.routed_copper_presentation()?.names;
        let mut rows = Rows::new();
        let pcb_uuid = short_id(&format!("pcb:{}:{}", project.name, self.name()));
        rows.document("PCB", &pcb_uuid);
        rows.record("META", Some("META"), &json!({"title": self.name()}));
        for (index, (_, name)) in copper.iter().enumerate().take(last).skip(1) {
            let code = INNER_BASE + index as u32;
            rows.record(
                "LAYER",
                Some(&json!(["LAYER", code]).to_string()),
                &json!({"layerId": code, "layerType": "SIGNAL", "layerName": name, "use": true}),
            );
        }
        let mut path = Vec::new();
        for (index, point) in outer.points.iter().enumerate() {
            let (x, y) = mil_point(*point);
            if index == 0 {
                path.extend([json!(x), json!(y), json!("L")]);
            } else {
                path.extend([json!(x), json!(y)]);
            }
        }
        rows.record("BOARD", Some("BOARD"), &json!({"path": path}));

        // Footprint documents, one per distinct definition in first-use order.
        let mut definitions: Vec<(String, String)> = Vec::new();
        let mut footprint_rows = Rows::new();
        let mut footprint_ids: BTreeMap<String, String> = BTreeMap::new();
        let mut used_ids: BTreeSet<String> = BTreeSet::new();
        let (mut components, mut skipped_pads) = (0usize, 0usize);
        let mut refused = Vec::new();
        for (index, footprint) in self.footprints().enumerate() {
            let id = format!("comp{}", index + 1);
            if footprint.bottom {
                refused.push(format!("{} is placed on the bottom side, which this export does not support yet", footprint.reference));
                continue;
            }
            let Some(definition) = self.footprint_definition(&footprint.id) else {
                refused.push(format!("{} has no resolvable footprint definition", footprint.reference));
                continue;
            };
            // The pinned identity includes the revision: placements of different revisions of one
            // library footprint must not share a document.
            let key = format!("{}:{}:{}", definition.library, definition.id, definition.revision);
            let uuid = match footprint_ids.get(&key) {
                Some(uuid) => uuid.clone(),
                None => {
                    let mut uuid = short_id(&format!("footprint:{key}:{}", definition.revision));
                    while !used_ids.insert(uuid.clone()) {
                        uuid = short_id(&uuid);
                    }
                    let copper_artwork = definition.layer_artwork.iter().any(|artwork| {
                        matches!(
                            artwork,
                            Artwork::Shape { layer: LayerRef::Copper { .. }, .. } | Artwork::Text { layer: LayerRef::Copper { .. }, .. }
                        )
                    });
                    if copper_artwork || !definition.net_ties.is_empty() {
                        refused.push(format!(
                            "footprint {} has pad-owned copper artwork or net ties, which this export cannot write yet",
                            definition.name
                        ));
                    }
                    footprint_rows.document("FOOTPRINT", &uuid);
                    footprint_rows.record("META", Some("META"), &json!({"title": definition.name}));
                    if changes_openings(definition.process.as_ref()) {
                        refused.push(format!(
                            "footprint {} has solder-mask or paste process margins, which this export cannot write yet",
                            definition.name
                        ));
                    }
                    for (pad_index, pad) in definition.pads.iter().enumerate() {
                        match footprint_pad(pad) {
                            Ok(body) => footprint_rows.record("PAD", Some(&format!("pad{}", pad_index + 1)), &body),
                            Err(reason) => refused.push(format!("footprint {} pad {}: {reason}", definition.name, pad.number)),
                        }
                    }
                    for (hole_index, hole) in definition.non_plated_holes.iter().enumerate() {
                        match non_plated_hole(hole) {
                            Ok(body) => footprint_rows.record("PAD", Some(&format!("hole{}", hole_index + 1)), &body),
                            Err(reason) => refused.push(format!("footprint {} non-plated hole {}: {reason}", definition.name, hole_index + 1)),
                        }
                    }
                    for (slot_index, slot) in definition.mechanical_slots.iter().enumerate() {
                        match mechanical_slot(slot) {
                            Ok(body) => footprint_rows.record("PAD", Some(&format!("slot{}", slot_index + 1)), &body),
                            Err(reason) => refused.push(format!("footprint {} mechanical slot {}: {reason}", definition.name, slot_index + 1)),
                        }
                    }
                    definitions.push((uuid.clone(), definition.name.clone()));
                    footprint_ids.insert(key, uuid.clone());
                    uuid
                }
            };
            let (x, y) = mil_point(footprint.position);
            rows.record(
                "COMPONENT",
                Some(&id),
                &json!({"layerId": TOP_COPPER, "x": x, "y": y, "angle": footprint.rotation, "locked": footprint.locked}),
            );
            for (key, value) in [("Designator", footprint.reference.as_ref()), ("Footprint", uuid.as_str())] {
                rows.record(
                    "ATTR",
                    Some(&format!("{id}-{}", key.to_ascii_lowercase())),
                    &json!({"parentId": id, "layerId": 3, "key": key, "value": value, "valueVisible": false, "fontFamily": "default",
                        "fontSize": 40, "strokeWidth": 4, "origin": "CENTER_MIDDLE", "angle": 0, "mirror": false}),
                );
            }
            if footprint.pads.len() == definition.pads.len() {
                for (pad_index, (view, pad)) in footprint.pads.iter().zip(&definition.pads).enumerate() {
                    // A board-local override changes the placed pad but not its library definition,
                    // which is what the footprint document holds. Overrides may change the shape,
                    // rotation, corner radius or pad stack as well as size and drill, so any
                    // override on the placement refuses; unchanged placements stay exportable.
                    let overridden = self.placement(&footprint.id).is_some_and(|placed| placed.pad_overrides.contains_key(&pad.number));
                    if overridden
                        || view.number != pad.number
                        || view.size_nm != (pad.width_nm, pad.height_nm)
                        || view.drill_nm != pad.drill_nm
                        || view.shape != pad.shape
                        || view.corner_radius_nm != pad.corner_radius_nm
                        // A stack the footprint definition itself carries is written with the
                        // definition, and one derived from process margins is refused for those
                        // margins; any other the placement adds is an override.
                        || (view.stack.is_some()
                            && pad.pad_stack.is_none()
                            && !changes_openings(pad.process.as_ref())
                            && !changes_openings(definition.process.as_ref()))
                    {
                        refused.push(format!(
                            "{} pad {} differs from its library footprint (a board-local pad override), which this export cannot write yet",
                            footprint.reference, pad.number
                        ));
                    }
                    if let (Some(net), true) = (view.net.as_deref(), view.number == pad.number) {
                        let key = json!(["PAD_NET", id, pad.number, format!("pad{}", pad_index + 1)]).to_string();
                        rows.record("PAD_NET", Some(&key), &json!({"padNet": net}));
                    }
                }
            } else {
                skipped_pads += footprint.pads.len();
            }
            components += 1;
        }
        if skipped_pads > 0 {
            refused.push(format!("{skipped_pads} placed pads do not match their footprint definition, so their nets cannot be written"));
        }
        if !refused.is_empty() {
            let shown: Vec<_> = refused.iter().take(20).cloned().collect();
            let more = refused.len() - shown.len();
            let suffix = if more > 0 { format!("; and {more} more") } else { String::new() };
            return Err(format!("This board can't be exported to EasyEDA Pro exactly: {}{suffix}.", shown.join("; ")));
        }

        if !self.arc_tracks().is_empty() {
            return Err(format!(
                "This board can't be exported to EasyEDA Pro exactly: it has {} circular tracks, which this export cannot write yet and would leave as open connections.",
                self.arc_tracks().len()
            ));
        }
        let mut tracks = 0usize;
        for track in self.tracks() {
            let Some(&code) = codes.get(&track.layer) else {
                return Err("A track lies on a layer that is not a copper layer of the board setup.".into());
            };
            let (sx, sy) = mil_point(track.start);
            let (ex, ey) = mil_point(track.end);
            rows.record(
                "LINE",
                Some(&format!("line{}", tracks + 1)),
                &json!({"layerId": code, "netName": nets.get(&track.id).cloned().unwrap_or_default(), "startX": sx, "startY": sy,
                    "endX": ex, "endY": ey, "width": mil(track.width_nm), "locked": track.locked}),
            );
            tracks += 1;
        }
        let mut vias = 0usize;
        for via in self.vias() {
            if self
                .via_protection(via)
                .is_some_and(|protection| matches!(protection, ViaProtection::Plugged | ViaProtection::Filled | ViaProtection::FilledCapped))
            {
                return Err(format!(
                    "This board can't be exported to EasyEDA Pro exactly: via {} requires plugging or filling, which EasyEDA Pro export cannot write yet.",
                    via.id
                ));
            }
            let (x, y) = mil_point(via.at);
            rows.record(
                "VIA",
                Some(&format!("via{}", vias + 1)),
                &json!({"netName": nets.get(&via.id).cloned().unwrap_or_default(), "ruleName": "", "centerX": x, "centerY": y,
                    "holeDiameter": mil(via.drill_nm), "viaDiameter": mil(via.diameter_nm), "viaType": "NORMAL", "locked": via.locked}),
            );
            vias += 1;
        }

        left_out(&mut findings, "zone", self.zones().len(), "copper zones");
        left_out(&mut findings, "pour_keepout", self.pour_keepouts().len(), "copper pour keepouts");
        let protected = self.vias().iter().filter(|via| self.via_protection(via).is_some()).count();
        left_out(&mut findings, "via_protection", protected, "via solder-mask requirements (open or tented)");
        left_out(&mut findings, "teardrop", self.teardrops().len(), "teardrops");
        findings.push(
            json!({"kind": "stackup", "message": "Copper and dielectric thicknesses and materials are not exported; EasyEDA applies its defaults."}),
        );
        findings.push(json!({"kind": "artwork", "message": "Silkscreen, solder-mask, paste and fabrication artwork, reference text and design rules are not exported."}));

        let stem = format!("{}-{}", file_part(&project.name), file_part(self.name()));
        let mut contents = rows.text;
        contents.push_str(&footprint_rows.text);
        if contents.len() > pcbcraft_easyeda::MAX_EPRU_BYTES {
            findings.push(json!({"kind": "too_large_to_reimport", "bytes": contents.len(),
                "message": format!("The file is {} bytes; PCBcraft's standalone EasyEDA import reads at most {} bytes of .epru text, so it cannot read this file back.",
                    contents.len(), pcbcraft_easyeda::MAX_EPRU_BYTES)}));
        }
        if definitions.len() + 1 > MAX_REIMPORT_DOCUMENTS {
            findings.push(json!({"kind": "too_many_documents_to_reimport", "documents": definitions.len() + 1,
                "message": format!("The file holds {} documents; PCBcraft's standalone EasyEDA import reads at most {MAX_REIMPORT_DOCUMENTS}, so it cannot read this file back.",
                    definitions.len() + 1)}));
        }
        let counts = json!({"layers": copper.len(), "components": components, "footprints": definitions.len(), "tracks": tracks, "vias": vias});
        Ok(Export { file: Output { name: format!("{stem}.epru"), contents }, findings, counts })
    }
}

/// Twice the signed area of a closed polygon, for choosing the outer board contour.
fn doubled_area(points: &[Point]) -> i128 {
    let n = points.len();
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm)
        })
        .sum()
}

/// One footprint-local `PAD` record body for a definition pad, or the reason it has no exact
/// EasyEDA form in this slice. Only the nominal drill is written, so a pad with finished-hole
/// tolerance or press-fit data, or a castellated pad, is refused rather than exported without it.
/// Its pad stack is written as expansions and unused inner layers (see [`stack_expansions`]);
/// opposite copper, machining and process margins are refused.
fn footprint_pad(pad: &super::definition::RectPad) -> Result<Value, String> {
    if pad.plated_slot.is_some() {
        return Err("plated slots are not supported".into());
    }
    if pad.finished_hole.is_some() || pad.castellated {
        return Err("finished-hole tolerance, press-fit and castellated (half-cut) pads are not supported".into());
    }
    if changes_openings(pad.process.as_ref()) {
        return Err("solder-mask or paste process margins are not written".into());
    }
    if pad.opposite_copper.is_some() || !pad.machining.is_empty() {
        return Err("per-layer pad stacks and machining are not supported".into());
    }
    let (width, height) = (mil(pad.width_nm), mil(pad.height_nm));
    let default_pad = match &pad.shape {
        PadShape::Circle => json!({"padType": "ELLIPSE", "width": width, "height": height}),
        PadShape::Oval => json!({"padType": "OVAL", "width": width, "height": height}),
        PadShape::Rectangle => json!({"padType": "RECT", "width": width, "height": height, "radius": 0}),
        PadShape::RoundedRectangle => json!({"padType": "RECT", "width": width, "height": height, "radius": mil(pad.corner_radius_nm)}),
        _ => return Err("only rectangular, rounded, round and oval lands are supported".into()),
    };
    let (x, y) = mil_point(pad.center);
    let (layer, hole) = match (pad.drill_nm, &pad.copper) {
        (Some(drill), CopperBinding::AllCopper) => {
            let drill = mil(drill);
            // Rounding to mil can close a very thin annular ring, which no reader accepts.
            if drill >= width.min(height) {
                return Err("the annular ring is too thin to survive rounding to EasyEDA units".into());
            }
            (MULTI_LAYER, json!({"holeType": "ROUND", "width": drill, "height": drill}))
        }
        (None, CopperBinding::ComponentSide) => (TOP_COPPER, Value::Null),
        _ => return Err("only surface pads and round plated through-hole pads are supported".into()),
    };
    let land = LandGeometry {
        width_nm: pad.width_nm,
        height_nm: pad.height_nm,
        rotation: pad.rotation,
        shape: pad.shape.clone(),
        corner_radius_nm: pad.corner_radius_nm,
    };
    let expansions = pad.pad_stack.as_deref().map(|stack| stack_expansions(stack, &land, pad.copper == CopperBinding::ComponentSide)).transpose()?;
    let mut body = json!({"layerId": layer, "num": pad.number, "centerX": x, "centerY": y, "padAngle": pad.rotation, "hole": hole,
        "defaultPad": default_pad, "specialPad": [], "padOffsetX": 0, "padOffsetY": 0, "relativeAngle": 0,
        "plated": layer == MULTI_LAYER, "padType": "NORMAL", "unusedInnerLayers": []});
    if let Some(expansions) = expansions {
        for (key, value) in expansions {
            body[key] = value;
        }
    }
    Ok(body)
}

/// Whether process settings change the mask or paste openings. A zone-connection setting alone
/// does not, so it stays exportable.
fn changes_openings(process: Option<&Process>) -> bool {
    process.is_some_and(|process| {
        [process.mask_margin_nm, process.paste_margin_nm, process.paste_ratio_ppm].into_iter().any(|value| value.is_some_and(|value| value != 0))
    })
}

/// The pad-record fields that say what `stack` says, as the importer reads them back: per-pad
/// solder-mask and paste expansions and the unused inner layers. A stack that holds anything
/// else, or an opening that is not a uniform expansion of the land, has no exact form here and
/// is refused.
fn stack_expansions(stack: &PadStack, land: &LandGeometry, surface: bool) -> Result<Vec<(&'static str, Value)>, String> {
    let unsupported = "per-layer pad stacks and machining are not supported";
    if stack.opposite_paste.is_some() || !stack.mounting_paste_openings.is_empty() || !stack.opposite_paste_openings.is_empty() {
        return Err(unsupported.into());
    }
    // A surface pad has no opposite face to open, and a through pad no paste aperture.
    if (!surface && stack.mounting_paste.is_some()) || (surface && stack.opposite_mask.is_some()) {
        return Err(unsupported.into());
    }
    let mut fields = Vec::new();
    for (key, feature) in
        [("topSolderExpansion", &stack.mounting_mask), ("bottomSolderExpansion", &stack.opposite_mask), ("topPasteExpansion", &stack.mounting_paste)]
    {
        if let Some(feature) = feature {
            fields.push((key, json!(expansion_of(land, feature)?)));
        }
    }
    let mut unused = Vec::new();
    for copper in &stack.copper {
        match (copper.layer, &copper.feature) {
            (CopperSelector::Inner { index }, LayerFeature::Omitted) => unused.push(u32::from(index) + 14),
            _ => return Err(unsupported.into()),
        }
    }
    if !unused.is_empty() {
        fields.push(("unusedInnerLayers", json!(unused)));
    }
    Ok(fields)
}

/// The expansion in mil that turns `land` into `feature`'s opening, or the reason there is none.
///
/// The margin is read back from the opening and checked by growing the land with it, so only a
/// uniform expansion that survives the mil rounding is written. A removed opening is written as
/// the smallest margin that erodes the land.
fn expansion_of(land: &LandGeometry, feature: &LayerFeature) -> Result<f64, String> {
    let inexact = || "a solder-mask or paste opening that is not a uniform expansion of its pad cannot be written exactly".to_owned();
    let to_nm = |margin_mil: f64| (margin_mil * NM_PER_MIL).round() as i64;
    match feature {
        LayerFeature::Shape { land: opening } => {
            if opening.offset != (Point { x_nm: 0, y_nm: 0 }) {
                return Err(inexact());
            }
            let geometry = &opening.geometry;
            [(geometry.width_nm - land.width_nm) / 2, (geometry.height_nm - land.height_nm) / 2]
                .into_iter()
                .map(mil)
                .find(|margin_mil| offset_aperture(land.clone(), to_nm(*margin_mil), 0.0).ok().flatten().as_ref() == Some(geometry))
                .ok_or_else(inexact)
        }
        LayerFeature::Omitted => {
            let smallest = land.width_nm.min(land.height_nm) as f64 / 2.0 / NM_PER_MIL;
            let margin_mil = -((smallest * 10_000.0).ceil() + 1.0) / 10_000.0;
            let margin_nm = to_nm(margin_mil);
            let eroded = land.width_nm.min(land.height_nm) + 2 * margin_nm <= 0;
            if eroded && (land.shape.is_polygon() || matches!(offset_aperture(land.clone(), margin_nm, 0.0), Ok(None))) {
                Ok(margin_mil)
            } else {
                Err(inexact())
            }
        }
    }
}

/// The unplated multi-layer pad record for a non-plated hole, which the importer reads back as
/// the same hole. Post-machining and finished-diameter tolerance have no EasyEDA form here.
fn non_plated_hole(hole: &CircularNpth) -> Result<Value, String> {
    if !hole.machining.is_empty() || hole.finished_hole.is_some() {
        return Err("post-machining and finished-hole tolerance are not supported".into());
    }
    let diameter = mil(hole.diameter_nm);
    let (x, y) = mil_point(hole.center);
    Ok(non_plated_pad(x, y, 0, 0.0, "ELLIPSE", "ROUND", [diameter, diameter]))
}

/// The unplated multi-layer pad record for a mechanical slot: its length along the pad's x
/// axis, turned by the slot's rotation. The importer opens both mask faces on a slot, so one
/// closed on either side has no exact form.
fn mechanical_slot(slot: &MechanicalSlot) -> Result<Value, String> {
    if !slot.mounting_mask || !slot.opposite_mask {
        return Err("a slot without both solder-mask openings is not supported".into());
    }
    let size = [mil(slot.length_nm), mil(slot.width_nm)];
    let (x, y) = mil_point(slot.center);
    // The importer takes whole degrees from `padAngle`; the fraction goes in `relativeAngle`.
    let whole = slot.rotation_mdeg.div_euclid(1_000);
    let fraction = f64::from(slot.rotation_mdeg.rem_euclid(1_000)) / 1_000.0;
    Ok(non_plated_pad(x, y, whole, fraction, "OVAL", "SLOT", size))
}

/// The record shared by both kinds of non-plated feature: an unplated layer-12 pad with no
/// copper number whose land matches its hole.
fn non_plated_pad(x: f64, y: f64, angle: u32, relative: f64, pad_type: &str, hole_type: &str, size: [f64; 2]) -> Value {
    let [width, height] = size;
    json!({"layerId": MULTI_LAYER, "num": "", "centerX": x, "centerY": y, "padAngle": angle,
        "hole": {"holeType": hole_type, "width": width, "height": height},
        "defaultPad": {"padType": pad_type, "width": width, "height": height}, "specialPad": [],
        "padOffsetX": 0, "padOffsetY": 0, "relativeAngle": relative, "plated": false, "padType": "NORMAL",
        "unusedInnerLayers": []})
}

impl Session {
    /// Answer [`EXPORT_EASYEDA_PRO`] for the addressed board with the `.epru` file, counts and
    /// findings. Fails when no project is open, the board is unknown, or
    /// [`BoardView::easyeda_pro`] fails; edits nothing.
    pub(crate) fn easyeda_pro_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let Export { file, findings, counts } = view.easyeda_pro().map_err(CommandError::Unavailable)?;
        Ok(json!({"revision": self.revision(), "easyeda_pro": {"board": target.board, "files": [file], "counts": counts, "findings": findings}}))
    }
}
