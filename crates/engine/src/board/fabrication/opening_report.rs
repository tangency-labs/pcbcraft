//! Report the pad-derived apertures used by fabrication, not other mask/paste artwork.
use super::{aperture_copper_faces, opening_area::Area};
use crate::{
    CommandError, Session,
    board::{
        definition::RectPad,
        pad_process::Process,
        padstack::{LayerFeature, OffsetLand, PadStack},
        setup::Side,
        view::{PadLand, PadView},
    },
};
use serde_json::{Value, json};
use uuid::Uuid;

/// Exact pad-derived opening geometry resolved for one board face (mask or paste).
/// Shared between Gerber output and `pcb.inspect_pad_openings` so they can never disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ResolvedOpenings<'a> {
    Empty,
    Single(PadLand),
    Windows(&'a [PadLand]),
}

impl ResolvedOpenings<'_> {
    /// View the resolved openings in deterministic emission order.
    pub(super) fn lands(&self) -> &[PadLand] {
        match self {
            Self::Empty => &[],
            Self::Single(land) => std::slice::from_ref(land),
            Self::Windows(windows) => windows,
        }
    }

    fn is_empty(&self) -> bool {
        self.lands().is_empty()
    }
}

/// Resolve the exact mask or paste opening(s) for `(pad, side)` from `BoardView`'s resolved pad.
/// Surfaces any derived-aperture error instead of silently omitting an invalid opening.
pub(super) fn resolved_openings<'a>(
    pad: &'a PadView,
    side: Side,
    copper_layer: Option<Uuid>,
    paste: bool,
) -> Result<ResolvedOpenings<'a>, &'static str> {
    if let Some(error) = pad.aperture_error() {
        return Err(error);
    }
    if !paste {
        return Ok(match pad.solder_mask_opening(side, copper_layer) {
            Some(land) => ResolvedOpenings::Single(land),
            None => ResolvedOpenings::Empty,
        });
    }
    let windows = pad.paste_openings(side);
    if !windows.is_empty() {
        return Ok(ResolvedOpenings::Windows(windows));
    }
    let inherited = || copper_layer.filter(|_| !pad.through_hole).and_then(|layer| pad.aperture_copper_land_on(layer));
    Ok(match pad.aperture_override(side, true).unwrap_or_else(inherited) {
        Some(land) => ResolvedOpenings::Single(land),
        None => ResolvedOpenings::Empty,
    })
}

/// Describe one resolved opening before the Gerber writer snaps coordinates to its grid.
fn geometry_of(land: &PadLand) -> Result<Value, String> {
    use pcbcraft_geometry::planar::Edge;
    let mut geometry = json!({
        "shape": land.shape,
        "center": land.center,
        "width_nm": land.size_nm.0,
        "height_nm": land.size_nm.1,
        "corner_radius_nm": land.corner_radius_nm,
        "bounds": land.bounds_points(),
    });
    if let Some(material) = &land.analytic {
        let edges = |ring: Vec<Edge>| {
            ring.into_iter()
                .map(|edge| match edge {
                    Edge::Line { start_nm } => json!({"start_nm":start_nm}),
                    Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                        json!({"start_nm":start_nm,"center_nm":center_nm,"radius_nm":radius_nm,"sweep_rad":sweep_rad})
                    }
                })
                .collect::<Vec<_>>()
        };
        let boundaries = material.regions.boundaries().map_err(|_| "Could not resolve pad opening boundaries.")?;
        geometry["boundaries"] = Value::Array(
            boundaries
                .into_iter()
                .map(|region| json!({"outer":edges(region.outer),"holes":region.holes.into_iter().map(edges).collect::<Vec<_>>()}))
                .collect(),
        );
    }
    Ok(geometry)
}

fn face_feature(stack: Option<&PadStack>, mounting: bool, paste: bool) -> Option<&LayerFeature> {
    let stack = stack?;
    match (mounting, paste) {
        (true, false) => stack.mounting_mask.as_ref(),
        (false, false) => stack.opposite_mask.as_ref(),
        (true, true) => stack.mounting_paste.as_ref(),
        (false, true) => stack.opposite_paste.as_ref(),
    }
}

fn face_windows(stack: Option<&PadStack>, mounting: bool, paste: bool) -> &[OffsetLand] {
    match (stack, paste) {
        (Some(stack), true) => stack.paste_openings(mounting),
        _ => &[],
    }
}

/// Provenance (`mode`, `source`, and whether this output kind applies on this face).
struct Provenance {
    mode: Option<&'static str>,
    source: Option<&'static str>,
    applicable: bool,
}

/// Per-pad inputs needed to determine mask/paste provenance for one physical side.
struct ProvenanceContext<'a> {
    copper_land: Option<&'a PadLand>,
    through_hole: bool,
    mounting: bool,
    default_pad: Option<&'a RectPad>,
    board_override: Option<&'a RectPad>,
    fp_process: Process,
}

fn resolve_provenance(resolved: &ResolvedOpenings<'_>, paste: bool, ctx: &ProvenanceContext<'_>) -> Provenance {
    if ctx.copper_land.is_none() && resolved.is_empty() {
        return Provenance { mode: None, source: None, applicable: false };
    }
    let effective_stack = ctx.board_override.or(ctx.default_pad).and_then(|pad| pad.pad_stack.as_deref());
    let default_stack = ctx.default_pad.and_then(|pad| pad.pad_stack.as_deref());

    let feature = face_feature(effective_stack, ctx.mounting, paste);
    let from_override = ctx.board_override.is_some()
        && (feature != face_feature(default_stack, ctx.mounting, paste)
            || face_windows(effective_stack, ctx.mounting, paste) != face_windows(default_stack, ctx.mounting, paste));
    if matches!(resolved, ResolvedOpenings::Windows(_)) {
        return Provenance { mode: Some("windows"), source: Some(if from_override { "board_override" } else { "pad_stack" }), applicable: true };
    }

    if let Some(feature) = feature {
        let mode = match (feature, resolved) {
            (LayerFeature::Omitted, _) | (_, ResolvedOpenings::Empty) => "omitted",
            (LayerFeature::Shape { .. }, _) => "shape",
        };
        return Provenance { mode: Some(mode), source: Some(if from_override { "board_override" } else { "pad_stack" }), applicable: true };
    }

    if paste && ctx.through_hole {
        return Provenance { mode: None, source: None, applicable: false };
    }

    let pad_process = ctx.default_pad.and_then(|pad| pad.process).unwrap_or_default();
    let effective_process = pad_process.inherit(ctx.fp_process);
    let process_active = if paste {
        effective_process.paste_margin_nm.unwrap_or(0) != 0 || effective_process.paste_ratio_ppm.unwrap_or(0) != 0
    } else {
        effective_process.mask_margin_nm.unwrap_or(0) != 0
    };
    if process_active {
        let from_pad = if paste {
            let pad_nonzero = pad_process.paste_margin_nm.unwrap_or(0) != 0 || pad_process.paste_ratio_ppm.unwrap_or(0) != 0;
            let pad_clears_fp = (pad_process.paste_margin_nm == Some(0) && ctx.fp_process.paste_margin_nm.unwrap_or(0) != 0)
                || (pad_process.paste_ratio_ppm == Some(0) && ctx.fp_process.paste_ratio_ppm.unwrap_or(0) != 0);
            pad_nonzero || pad_clears_fp
        } else {
            pad_process.mask_margin_nm.is_some()
        };
        let mode = if resolved.is_empty() { "omitted" } else { "expansion" };
        let source = if from_override {
            "board_override"
        } else if from_pad {
            "pad_process"
        } else {
            "footprint_process"
        };
        return Provenance { mode: Some(mode), source: Some(source), applicable: true };
    }

    Provenance { mode: Some("default"), source: Some(if from_override { "board_override" } else { "default" }), applicable: true }
}

/// Summarize one face's resolved openings (0, 1, or 2–64 elements) and exact total area.
fn summarize(provenance: Provenance, resolved: &ResolvedOpenings<'_>) -> Result<(Value, Area, bool), String> {
    let mut total = Area::ZERO;
    let mut openings = Vec::with_capacity(resolved.lands().len());
    for land in resolved.lands() {
        total = total.checked_add(Area::of(land)?)?;
        openings.push(geometry_of(land)?);
    }
    Ok((
        json!({
            "mode": provenance.mode,
            "source": provenance.source,
            "openings": openings,
            "area_nm2": total.nm2()?,
        }),
        total,
        provenance.applicable,
    ))
}

impl Session {
    /// Inspect one placed pad on one physical board side without touching revision or history.
    pub(crate) fn pad_opening_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let setup = view.setup().ok_or_else(|| CommandError::Unavailable("Initialize board setup before inspecting pad openings.".into()))?;
        let footprint = params["target"]["footprint"].as_str().ok_or_else(|| CommandError::InvalidParams("A footprint ID is required.".into()))?;
        let number = params["target"]["pad"].as_str().ok_or_else(|| CommandError::InvalidParams("A physical pad number is required.".into()))?;
        let side = match params["side"].as_str() {
            Some("front") => Side::Front,
            Some("back") => Side::Back,
            _ => return Err(CommandError::InvalidParams("Side must be front or back.".into())),
        };
        let missing_footprint = || CommandError::NotFound(format!("No footprint {footprint} on this board."));
        let placement = view.placement(footprint).ok_or_else(missing_footprint)?;
        let resolved_footprint = view.footprint(footprint).ok_or_else(missing_footprint)?;
        let pad = resolved_footprint
            .pads
            .iter()
            .find(|pad| pad.number == number)
            .ok_or_else(|| CommandError::NotFound(format!("No pad {number} on footprint {footprint}.")))?;
        if pad.copper.is_none() {
            return Err(CommandError::Unavailable("This pad has no resolved physical land.".into()));
        }
        let [front, back] = aperture_copper_faces(setup);
        let copper_layer = match side {
            Side::Front => front,
            Side::Back => back,
        };
        // Coverage includes pad-owned copper artwork; inherited apertures still use the base land.
        let copper_land = copper_layer.and_then(|layer| pad.copper_land_on(layer));
        let definition = project.board.definition_for(placement);
        let default_pad = definition.and_then(|definition| definition.pads.iter().find(|candidate| candidate.number == number));
        let board_override = placement.pad_overrides.get(number);
        let fp_process = definition.and_then(|definition| definition.process).unwrap_or_default();
        let mounting = (side == Side::Back) == placement.bottom;

        let ctx = ProvenanceContext {
            copper_land: copper_land.as_ref(),
            through_hole: pad.through_hole,
            mounting,
            default_pad,
            board_override,
            fp_process,
        };
        let report_kind = |paste: bool| -> Result<(Value, Area, bool), CommandError> {
            let resolved = resolved_openings(pad, side, copper_layer, paste)
                .map_err(|message| CommandError::Unavailable(format!("Pad opening could not be derived: {message}.")))?;
            let provenance = resolve_provenance(&resolved, paste, &ctx);
            summarize(provenance, &resolved).map_err(CommandError::Unavailable)
        };

        let (mask, _, _) = report_kind(false)?;
        let (paste, paste_area, paste_applicable) = report_kind(true)?;
        let coverage_ppm = if paste_applicable {
            copper_land
                .as_ref()
                .map(|land| Area::of(land).and_then(|copper| paste_area.coverage_ppm(copper)))
                .transpose()
                .map_err(CommandError::Unavailable)?
                .map(|ppm| match u64::try_from(ppm) {
                    Ok(value) => Value::from(value),
                    Err(_) => json!({"status":"overflow","decimal":ppm.to_string()}),
                })
        } else {
            None
        };

        Ok(json!({
            "board": target.board,
            "target": {"footprint": footprint, "pad": number},
            "side": side,
            "mask": mask,
            "paste": paste,
            "paste_coverage_ppm": coverage_ppm,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, INSPECT_PAD_OPENINGS, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR,
        board::{
            definition::{CopperBinding, FootprintDefinition, PadShape, basic_components},
            padstack::{LandGeometry, OffsetLand, PadStack},
        },
        schematic::Point,
    };
    use std::sync::Arc;

    fn session_with_definition(definition: FootprintDefinition, copper_layers: u8) -> (Session, Uuid, String) {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":copper_layers,"expected_revision":s.revision()})).unwrap();
        let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Test","license":definition.license});
        s.execute(
            "library.load_source",
            &json!({"source":definition.library,"documents":{"library.json":manifest.to_string(),"footprints/test.json":serde_json::to_string(&definition).unwrap()}}),
        )
        .unwrap();
        s.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let component = s.project().unwrap().components().next().unwrap().id();
        let unconnected: Vec<String> = definition.pads.iter().skip(2).map(|pad| pad.number.clone()).collect();
        s.apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,
                "mapping":{"1":"1","2":"2"},"unconnected_pads":unconnected,"expected_revision":s.revision()}),
        )
        .unwrap();
        s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let board = s.project().unwrap().board_target().unwrap();
        let footprint = s.project().unwrap().board_view(board).unwrap().footprint_ids().next().unwrap().to_owned();
        (s, board.board, footprint)
    }

    fn square(size: i64, x_nm: i64) -> OffsetLand {
        OffsetLand {
            geometry: LandGeometry { width_nm: size, height_nm: size, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
            offset: Point { x_nm, y_nm: 0 },
        }
    }

    #[test]
    fn oversized_coverage_preserves_geometry_and_copperless_shapes_keep_provenance() {
        let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
        definition.library = "coverage-fixture".into();
        definition.id = "tiny-land".into();
        definition.format = crate::board::definition::LAYER_PADSTACK_FORMAT.into();
        let pad = &mut definition.pads[0];
        pad.width_nm = 10;
        pad.height_nm = 10;
        pad.shape = PadShape::Rectangle;
        pad.corner_radius_nm = 0;
        pad.pad_stack = Some(Box::new(PadStack {
            mounting_paste: Some(LayerFeature::Shape { land: square(50_000_000, 0) }),
            opposite_mask: Some(LayerFeature::Shape { land: square(500_000, 0) }),
            opposite_paste: Some(LayerFeature::Shape { land: square(400_000, 0) }),
            ..PadStack::default()
        }));
        let (mut s, board, footprint) = session_with_definition(definition, 2);
        let mut inspect = |side: &str| {
            s.execute(INSPECT_PAD_OPENINGS, &json!({"board":board,"target":{"footprint":footprint,"pad":"1"},"side":side})).unwrap()["openings"]
                .clone()
        };
        let front = inspect("front");
        assert_eq!(front["mask"]["area_nm2"], 100);
        assert_eq!(front["paste"]["area_nm2"], 2_500_000_000_000_000u64);
        assert_eq!(front["paste_coverage_ppm"], json!({"status":"overflow","decimal":"25000000000000000000"}));
        let back = inspect("back");
        for kind in ["mask", "paste"] {
            assert_eq!(back[kind]["mode"], "shape");
            assert_eq!(back[kind]["source"], "pad_stack");
            assert_eq!(back[kind]["openings"][0]["shape"], "rectangle");
        }
        assert!(back["paste_coverage_ppm"].is_null());
    }

    #[test]
    fn board_removing_omission_or_windows_restores_default_paste() {
        let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
        definition.library = "removal-fixture".into();
        definition.id = "restore-paste".into();
        definition.format = crate::board::definition::WINDOWED_PASTE_FORMAT.into();
        definition.pads[0].pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Omitted), ..PadStack::default() }));
        definition.pads[1].pad_stack =
            Some(Box::new(PadStack { mounting_paste_openings: vec![square(100_000, -100_000), square(100_000, 100_000)], ..PadStack::default() }));
        let (mut s, board, footprint) = session_with_definition(definition.clone(), 2);
        for mut pad in definition.pads {
            pad.pad_stack = None;
            s.apply(
                crate::board::padstack::SET_PAD_PROPERTIES,
                &json!({"board":board,"footprint":footprint,"pad":pad.number,"properties":pad,"expected_revision":s.revision()}),
            )
            .unwrap();
            let result =
                s.execute(INSPECT_PAD_OPENINGS, &json!({"board":board,"target":{"footprint":footprint,"pad":pad.number},"side":"front"})).unwrap();
            let report = &result["openings"];
            assert_eq!(report["paste"]["mode"], "default");
            assert_eq!(report["paste"]["source"], "board_override");
            assert_eq!(report["mask"]["source"], "default");
            assert_eq!(report["paste_coverage_ppm"], 1_000_000);
        }
    }

    #[test]
    fn coverage_includes_pad_owned_copper_without_enlarging_default_paste() {
        use crate::{
            board::user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
            library_graphics::{Fill, Geometry, Graphic},
        };

        let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
        definition.library = "coverage-fixture".into();
        definition.id = "extended-land".into();
        definition.format = crate::board::definition::USER_ARTWORK_FORMAT.into();
        let pad = &mut definition.pads[0];
        pad.width_nm = 1_000_000;
        pad.height_nm = 1_000_000;
        pad.shape = PadShape::Rectangle;
        pad.corner_radius_nm = 0;
        let Point { x_nm, y_nm } = pad.center;
        // Overlap half the square and extend one full square beyond its edge.
        definition.layer_artwork.push(Artwork::Shape {
            layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
            shape: Graphic {
                geometry: Geometry::Rectangle {
                    min: Point { x_nm: x_nm - 1_500_000, y_nm: y_nm - 500_000 },
                    max: Point { x_nm, y_nm: y_nm + 500_000 },
                },
                stroke_nm: 0,
                fill: Fill::Solid,
            },
        });
        let (mut s, board, footprint) = session_with_definition(definition, 2);
        let result = s.execute(INSPECT_PAD_OPENINGS, &json!({"board":board,"target":{"footprint":footprint,"pad":"1"},"side":"front"})).unwrap();
        let report = &result["openings"];
        assert_eq!(report["paste"]["mode"], "default");
        assert_eq!(report["paste"]["area_nm2"], 1_000_000_000_000u64);
        assert_eq!(report["paste_coverage_ppm"], 500_000);
    }

    /// An invalid derived process aperture (`pad.aperture_error()`) surfaces as `Unavailable`
    /// rather than silently returning an empty opening.
    #[test]
    fn aperture_error_surfaces_as_unavailable() {
        let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
        definition.library = "aperture-err-fixture".into();
        definition.id = "polygon-err".into();
        definition.format = crate::board::definition::POLYGON_PAD_FORMAT.into();
        definition.pads[0].shape = PadShape::Polygon {
            points: Arc::from([Point { x_nm: -500_000, y_nm: -500_000 }, Point { x_nm: 500_000, y_nm: -500_000 }, Point { x_nm: 0, y_nm: 500_000 }]),
            stroke_nm: 0,
        };
        definition.pads[0].corner_radius_nm = 0;
        let (mut s, board, footprint) = session_with_definition(definition, 2);
        // Inject an unrepresentable relative paste ratio on the polygon pad directly into the snapshot.
        let mut snapshot = s.snapshot().unwrap();
        let b = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
        for def in b.definitions.values_mut() {
            let def = Arc::make_mut(def);
            def.pads[0].process = Some(Process { paste_ratio_ppm: Some(-100_000), ..Process::default() });
        }
        s.open_snapshot(snapshot);
        let error = s.execute(INSPECT_PAD_OPENINGS, &json!({"board":board,"target":{"footprint":footprint,"pad":"1"},"side":"front"})).unwrap_err();
        assert!(matches!(error, CommandError::Unavailable(_)), "expected Unavailable, got {error:?}");
        assert!(error.to_string().contains("relative paste clearance"), "{error}");
    }

    /// Process inheritance edge cases: pad explicit zero overrides footprint margin back to default,
    /// negative margin closing a pad reports mode `"omitted"` with 0 coverage, and through-hole pads
    /// report null paste unless an explicit paste override is authored.
    #[test]
    fn provenance_handles_zero_override_closed_margin_and_through_hole_paste() {
        let mut definition = (*basic_components("header-1x02-254").unwrap()).clone();
        definition.library = "provenance-fixture".into();
        definition.id = "mixed-proc".into();
        definition.format = crate::board::definition::USER_ARTWORK_FORMAT.into();
        definition.process = Some(Process { mask_margin_nm: Some(50_000), paste_margin_nm: Some(-50_000), ..Process::default() });
        // Pad 1: through-hole, explicitly overrides mask margin back to 0 nm, explicit pin-in-paste shape.
        definition.pads[0].process = Some(Process { mask_margin_nm: Some(0), ..Process::default() });
        definition.pads[0].pad_stack = Some(Box::new(PadStack {
            mounting_paste: Some(LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry {
                        width_nm: 1_000_000,
                        height_nm: 1_000_000,
                        rotation: 0,
                        shape: PadShape::Rectangle,
                        corner_radius_nm: 0,
                    },
                    offset: Point { x_nm: 0, y_nm: 0 },
                },
            }),
            ..PadStack::default()
        }));
        // Pad 2: through-hole, inherits footprint mask margin (50 um), no paste override -> paste N/A.
        // Add pad 3: SMD rectangle closed to empty by pad-level negative paste margin.
        let mut smd = definition.pads[0].clone();
        smd.number = "3".into();
        smd.center = Point { x_nm: 5_000_000, y_nm: 0 };
        smd.width_nm = 600_000;
        smd.height_nm = 600_000;
        smd.shape = PadShape::Rectangle;
        smd.corner_radius_nm = 0;
        smd.copper = CopperBinding::ComponentSide;
        smd.drill_nm = None;
        smd.pad_stack = Some(Box::new(PadStack {
            opposite_mask: Some(LayerFeature::Omitted),
            opposite_paste: Some(LayerFeature::Omitted),
            ..PadStack::default()
        }));
        smd.process = Some(Process { paste_margin_nm: Some(-300_000), ..Process::default() });
        definition.pads.push(smd);

        let (mut s, board, footprint) = session_with_definition(definition, 2);
        let mut inspect = |pad: &str, side: &str| {
            s.execute(INSPECT_PAD_OPENINGS, &json!({"board":board,"target":{"footprint":footprint,"pad":pad},"side":side})).unwrap()["openings"]
                .clone()
        };

        // Pad 1: mask margin overridden to 0 -> mode default, source default; explicit paste shape on TH pad.
        let p1 = inspect("1", "front");
        assert_eq!(p1["mask"]["mode"], "default");
        assert_eq!(p1["mask"]["source"], "default");
        assert_eq!(p1["paste"]["mode"], "shape");
        assert_eq!(p1["paste"]["source"], "pad_stack");
        assert_eq!(p1["paste"]["area_nm2"], 1_000_000_000_000u64);
        assert!(p1["paste_coverage_ppm"].as_u64().unwrap() > 0);

        // Pad 2: mask inherited from footprint_process; paste N/A on TH pad without explicit override.
        let p2 = inspect("2", "front");
        assert_eq!(p2["mask"]["mode"], "expansion");
        assert_eq!(p2["mask"]["source"], "footprint_process");
        assert!(p2["paste"]["mode"].is_null());
        assert!(p2["paste"]["source"].is_null());
        assert_eq!(p2["paste"]["openings"], json!([]));
        assert_eq!(p2["paste"]["area_nm2"], 0);
        assert!(p2["paste_coverage_ppm"].is_null());

        // Pad 3: paste closed by pad_process negative margin -> mode omitted, source pad_process, 0 coverage.
        let p3 = inspect("3", "front");
        assert_eq!(p3["mask"]["mode"], "expansion");
        assert_eq!(p3["mask"]["source"], "footprint_process");
        assert_eq!(p3["paste"]["mode"], "omitted");
        assert_eq!(p3["paste"]["source"], "pad_process");
        assert_eq!(p3["paste"]["openings"], json!([]));
        assert_eq!(p3["paste"]["area_nm2"], 0);
        assert_eq!(p3["paste_coverage_ppm"], 0);

        // Explicit omissions on a copperless side are still not applicable.
        let p3_back = inspect("3", "back");
        for kind in ["mask", "paste"] {
            assert_eq!(p3_back[kind], json!({"mode":null,"source":null,"openings":[],"area_nm2":0}));
        }
        assert!(p3_back["paste_coverage_ppm"].is_null());
    }

    /// A board override changing only paste keeps mask provenance as `"pad_stack"` while reporting
    /// `"board_override"` for paste; the unpopulated back side of a front SMD pad is not applicable.
    #[test]
    fn board_override_tracks_changed_face_and_opposite_side_is_not_applicable() {
        let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
        definition.library = "override-fixture".into();
        definition.id = "override-pad".into();
        definition.format = crate::board::definition::LAYER_PADSTACK_FORMAT.into();
        definition.pads[0].pad_stack = Some(Box::new(PadStack {
            mounting_mask: Some(LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 700_000, height_nm: 700_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
                    offset: Point { x_nm: 0, y_nm: 0 },
                },
            }),
            ..PadStack::default()
        }));

        let (mut s, board, footprint) = session_with_definition(definition, 2);
        // Apply board-local override that preserves mounting_mask and omits mounting_paste.
        let board_target = s.project().unwrap().board_target().unwrap();
        let mut overridden = s.project().unwrap().board_view(board_target).unwrap().pad_properties(&footprint, "1").unwrap().default.clone();
        overridden.pad_stack.as_mut().unwrap().mounting_paste = Some(LayerFeature::Omitted);
        s.apply(
            crate::board::padstack::SET_PAD_PROPERTIES,
            &json!({"board":board,"footprint":footprint,"pad":"1","properties":overridden,"expected_revision":s.revision()}),
        )
        .unwrap();

        let front =
            s.execute(INSPECT_PAD_OPENINGS, &json!({"board":board,"target":{"footprint":footprint,"pad":"1"},"side":"front"})).unwrap()["openings"]
                .clone();
        assert_eq!(front["mask"]["mode"], "shape");
        assert_eq!(front["mask"]["source"], "pad_stack");
        assert_eq!(front["mask"]["area_nm2"], 490_000_000_000u64);
        assert_eq!(front["paste"]["mode"], "omitted");
        assert_eq!(front["paste"]["source"], "board_override");
        assert_eq!(front["paste"]["openings"], json!([]));
        assert_eq!(front["paste"]["area_nm2"], 0);
        assert_eq!(front["paste_coverage_ppm"], 0);

        let back =
            s.execute(INSPECT_PAD_OPENINGS, &json!({"board":board,"target":{"footprint":footprint,"pad":"1"},"side":"back"})).unwrap()["openings"]
                .clone();
        assert!(back["mask"]["mode"].is_null());
        assert!(back["paste"]["mode"].is_null());
        assert!(back["paste_coverage_ppm"].is_null());
    }
}
