//! Board assembly STEP export (`pcb.export_step`, `pcbcraft-cli export-step` and File › Export
//! STEP…): the board solid, optionally its outer copper, and each placed footprint's bound 3D
//! model as one AP242 STEP assembly whose component occurrences are named by reference
//! designator.
//!
//! The export reads one immutable project snapshot and changes nothing. Models are read with the
//! exact STEP reader (never the display reader), corrected by their record's source frame and
//! the placement's scale, and posed exactly as the 3D view places them. A footprint whose model
//! cannot be read is listed as unbound. Only explicitly redistributable models are read;
//! an integrity mismatch aborts publication.

use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    sync::atomic::{AtomicBool, Ordering},
};

use pcbcraft_board_solid::{
    assembly::{self, AssemblyError, Binding, BoardAssembly, compose},
    board1_xy,
};
use pcbcraft_engine::{
    Project,
    board::{
        fill::{Fill, ProblemKind},
        model_states::{ModelPlacement, PlacedModel, Row, State},
        setup::{Side, Stratum},
        view::{BoardTarget, BoardView, CopperLayers, PadLand},
    },
    library::{
        parts::{ModelRecord, Redistribution, UpAxis},
        sources::{Catalog, ModelAssetError},
    },
};
use pcbcraft_geometry::{AssemblyPart, Body, GeometryError, Result as GeometryResult, Transform, planar::Regions, read_step};
use serde::Serialize;
use serde_json::{Value, json};

use super::copper;

/// The foil thickness of a copper layer whose stackup entry states none: 35 µm (1 oz).
pub const DEFAULT_COPPER_NM: i64 = 35_000;

/// What an export includes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// Exact assembly variant name or ID. A named build always follows its fitted choices.
    pub variant: Option<String>,
    /// Place each footprint's bound 3D model. On by default.
    pub include_components: bool,
    /// Add the outer copper layers as solids on the board faces. Off by default.
    pub include_copper: bool,
    /// Leave out do-not-populate parts and placements waiting for removal. Off by default.
    pub exclude_dnp: bool,
    /// Point in board/1 coordinates (nanometres) to map to STEP (0, 0, 0).
    pub origin_nm: [i64; 3],
}

impl Default for Options {
    fn default() -> Self {
        Self { variant: None, include_components: true, include_copper: false, exclude_dnp: false, origin_nm: [0; 3] }
    }
}

/// One placed footprint in an export report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Part {
    /// The reference designator: the occurrence name for an exported component.
    pub reference: String,
    /// The placement, `footprint-N`.
    pub footprint: String,
    /// Why the part is excluded or has no body: `components_disabled`, `do_not_populate`, `pending_removal`, or the
    /// model problem in words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A written assembly and what it holds. Derived data: never stored in the project.
#[derive(Debug)]
pub struct Export {
    pub target: BoardTarget,
    /// The declared finished board thickness, in nanometres.
    pub thickness_nm: i64,
    /// Each component placed with its model, in board order, named as in the assembly.
    pub components: Vec<Part>,
    /// The selected board/1 origin in nanometres.
    pub origin_nm: [i64; 3],
    /// The parts left out by population choices, options, or redistribution policy, in board order.
    pub excluded: Vec<Part>,
    /// The placed footprints with no readable model, in board order. They get no body.
    pub unbound: Vec<Part>,
    /// The names of the copper layers written, top first.
    pub copper_layers: Vec<String>,
    /// The AP242 STEP assembly.
    pub step: Vec<u8>,
}

impl Export {
    /// Group references by reason for the CLI and the editor's save notice.
    pub fn omissions(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for (label, parts) in [("No 3D model was written for", &self.unbound), ("Left out", &self.excluded)] {
            let mut groups = BTreeMap::<_, Vec<_>>::new();
            for part in parts {
                let reason = match part.reason.as_deref() {
                    Some("components_disabled") => "component models disabled",
                    Some("do_not_populate") => "do not populate",
                    Some("pending_removal") => "waiting for removal",
                    Some("redistribution_unknown") => "model redistribution permission unknown",
                    Some("redistribution_not_allowed") => "model redistribution not allowed",
                    Some(other) => other,
                    None => "not bound",
                };
                groups.entry(reason).or_default().push(part.reference.as_str());
            }
            for (reason, references) in groups {
                lines.push(format!("{label} {} ({reason}).", references.join(", ")));
            }
        }
        lines
    }

    /// The report shared by MCP, the CLI and the editor, without the file bytes.
    pub fn summary(&self) -> Value {
        json!({
            "board": self.target.board,
            "thickness_nm": self.thickness_nm,
            "bytes": self.step.len(),
            "origin_nm": self.origin_nm,
            "components": self.components,
            "excluded": self.excluded,
            "unbound": self.unbound,
            "copper_layers": self.copper_layers,
        })
    }
}

/// Cooperative cancellation check passed to the internal export implementation.
trait Stop {
    type Cancelled;
    fn check(&self) -> Result<(), Self::Cancelled>;
}

struct Never;

impl Stop for Never {
    type Cancelled = Infallible;
    fn check(&self) -> Result<(), Self::Cancelled> {
        Ok(())
    }
}

struct Flag<'a>(&'a AtomicBool);

impl Stop for Flag<'_> {
    type Cancelled = ();
    /// Return `Err(())` once the editor requests cancellation.
    fn check(&self) -> Result<(), Self::Cancelled> {
        if self.0.load(Ordering::Relaxed) { Err(()) } else { Ok(()) }
    }
}

enum StopOr<C> {
    Assembly(AssemblyError),
    Cancelled(C),
}

impl<C> From<AssemblyError> for StopOr<C> {
    fn from(error: AssemblyError) -> Self {
        Self::Assembly(error)
    }
}

impl<C> From<GeometryError> for StopOr<C> {
    fn from(error: GeometryError) -> Self {
        Self::Assembly(error.into())
    }
}

/// Export `board` of `project` as one STEP assembly. Library-bound models are read from
/// `catalog`; without one only models the project carries can be placed.
///
/// # Errors
///
/// [`AssemblyError::InvalidVariant`] for an unknown or stale build,
/// [`AssemblyError::NoOutline`] for a board without a Board Outline,
/// [`AssemblyError::NoFinishedThickness`] when Board Setup declares no finished thickness, and
/// [`AssemblyError::ModelIntegrity`] for mismatched model bytes, or a solid or STEP writer error.
pub fn export(project: &Project, board: BoardView<'_>, catalog: Option<&Catalog>, options: Options) -> Result<Export, AssemblyError> {
    match export_inner(project, board, catalog, options, &Never) {
        Ok(export) => Ok(export),
        Err(StopOr::Assembly(error)) => Err(error),
        Err(StopOr::Cancelled(never)) => match never {},
    }
}

/// Export `board` of `project` as one STEP assembly, stopping before the next model read,
/// copper layer or assembly write once `cancelled` is set. Returns `Ok(None)` when cancelled.
pub(crate) fn export_cancellable(
    project: &Project,
    board: BoardView<'_>,
    catalog: Option<&Catalog>,
    options: Options,
    cancelled: &AtomicBool,
) -> Result<Option<Export>, AssemblyError> {
    match export_inner(project, board, catalog, options, &Flag(cancelled)) {
        Ok(export) => Ok(Some(export)),
        Err(StopOr::Assembly(error)) => Err(error),
        Err(StopOr::Cancelled(())) => Ok(None),
    }
}

/// Report excluded and unavailable parts individually. Integrity failures, invalid board or
/// copper geometry and assembly errors abort the file rather than publishing a partial result.
fn export_inner<S: Stop>(
    project: &Project,
    board: BoardView<'_>,
    catalog: Option<&Catalog>,
    options: Options,
    stop: &S,
) -> Result<Export, StopOr<S::Cancelled>> {
    stop.check().map_err(StopOr::Cancelled)?;
    let variant = options
        .variant
        .as_deref()
        .map(|name| project.export_variant(name))
        .transpose()
        .map_err(|error| AssemblyError::InvalidVariant(error.to_string()))?;
    let thickness_nm = assembly::exportable_thickness(board)?;
    let footprints: Vec<_> = board.footprints().collect();
    let label = |reference: &str, footprint: &str| if reference.trim().is_empty() { footprint.to_owned() } else { reference.trim().to_owned() };

    let mut skipped = BTreeMap::new();
    if options.exclude_dnp || variant.is_some() || !options.include_components {
        let dnp: BTreeSet<String> = if options.include_components {
            project
                .components()
                .filter(|part| variant.map_or(part.metadata.attributes.do_not_populate, |build| !build.fitted(part)))
                .map(|part| part.id())
                .collect()
        } else {
            BTreeSet::new()
        };
        for footprint in &footprints {
            let reason = if !options.include_components {
                "components_disabled"
            } else if footprint.pending_removal {
                "pending_removal"
            } else if dnp.contains(&footprint.component) {
                "do_not_populate"
            } else {
                continue;
            };
            skipped.insert(footprint.id.clone(), reason);
        }
    }

    let mut models = Models::default();
    let mut failed = BTreeMap::new();
    if options.include_components {
        let fallback = Catalog::default();
        let (rows, placed) = project.assembly_model_rows(catalog, variant);
        // A footprint can have readable bodies but still lack a visible imported STEP asset.
        for row in rows {
            if skipped.contains_key(&row.footprint) {
                continue;
            }
            if row.state == State::HashMismatch {
                let reason = row.reason.as_deref().unwrap_or("the model bytes differ from the record");
                return Err(AssemblyError::ModelIntegrity(format!("{}: {reason}", label(&row.reference, &row.footprint))).into());
            }
            if let Some(reason) = missing_model(&row) {
                failed.insert(row.footprint, reason);
            }
        }
        let catalog = catalog.unwrap_or(&fallback);
        // Each footprint's placements; an imported footprint can carry several bodies.
        let mut uses: BTreeMap<String, Vec<(usize, ModelPlacement)>> = BTreeMap::new();
        for (index, model) in placed.iter().enumerate() {
            for placement in &model.placements {
                uses.entry(placement.footprint()).or_default().push((index, *placement));
            }
        }
        let mut local: BTreeMap<usize, Result<Vec<Body>, String>> = BTreeMap::new();
        for footprint in &footprints {
            stop.check().map_err(StopOr::Cancelled)?;
            if skipped.contains_key(&footprint.id) || failed.contains_key(&footprint.id) {
                continue;
            }
            let Some(uses) = uses.get(&footprint.id) else { continue };
            // Check the whole footprint before reading or verifying even its first body.
            if let Some(reason) = uses.iter().find_map(|(index, _)| redistribution_exclusion(placed[*index].record.redistribution)) {
                skipped.insert(footprint.id.clone(), reason);
                continue;
            }
            for &(index, _) in uses {
                stop.check().map_err(StopOr::Cancelled)?;
                if let std::collections::btree_map::Entry::Vacant(entry) = local.entry(index) {
                    let model = &placed[index];
                    let bodies = match model.read(catalog) {
                        Ok(bytes) => model_bodies(&model.record, &bytes),
                        Err(ModelAssetError::Missing(reason)) => Err(reason),
                        Err(ModelAssetError::Mismatch(reason)) => {
                            let name = label(&footprint.reference, &footprint.id);
                            return Err(AssemblyError::ModelIntegrity(format!("{name}: {reason}")).into());
                        }
                    };
                    entry.insert(bodies);
                }
            }
            match models.bind(&placed, &local, uses) {
                Ok(binding) => {
                    models.bindings.insert(footprint.id.clone(), binding);
                }
                Err(reason) => {
                    failed.insert(footprint.id.clone(), reason);
                }
            }
        }
    }

    stop.check().map_err(StopOr::Cancelled)?;
    let copper = if options.include_copper { copper_solids(board, thickness_nm, stop)? } else { Vec::new() };
    stop.check().map_err(StopOr::Cancelled)?;
    let copper_bodies: Vec<[&Body; 1]> = copper.iter().map(|(_, body)| [body]).collect();
    let fixed: Vec<AssemblyPart<'_>> =
        copper.iter().zip(&copper_bodies).map(|((_, body), bodies)| AssemblyPart { name: body.name(), bodies: bodies.as_slice() }).collect();
    let part_bodies: Vec<Vec<&Body>> = models.parts.iter().map(|(_, bodies)| bodies.iter().collect()).collect();
    let parts: Vec<AssemblyPart<'_>> =
        models.parts.iter().zip(&part_bodies).map(|((name, _), bodies)| AssemblyPart { name, bodies: bodies.as_slice() }).collect();
    let built = BoardAssembly::build_parts_checked(board, board.name(), &parts, &models.bindings, &fixed, options.origin_nm, || {
        stop.check().map_err(StopOr::Cancelled)
    })?;
    let excluded = footprints
        .iter()
        .filter_map(|footprint| {
            let reason = skipped.get(&footprint.id)?;
            Some(Part { reference: label(&footprint.reference, &footprint.id), footprint: footprint.id.clone(), reason: Some((*reason).into()) })
        })
        .collect();

    let unbound = if options.include_components {
        footprints
            .iter()
            .filter(|footprint| !skipped.contains_key(&footprint.id) && !models.bindings.contains_key(&footprint.id))
            .map(|footprint| Part {
                reference: label(&footprint.reference, &footprint.id),
                footprint: footprint.id.clone(),
                reason: Some(failed.remove(&footprint.id).unwrap_or_else(|| "no 3D model is bound to this footprint".into())),
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok(Export {
        target: built.target,
        origin_nm: options.origin_nm,
        thickness_nm: built.thickness_nm,
        components: built
            .components
            .into_iter()
            .map(|component| Part { reference: component.name, footprint: component.footprint, reason: None })
            .collect(),
        excluded,
        unbound,
        copper_layers: copper.into_iter().map(|(layer, _)| layer).collect(),
        step: built.step,
    })
}

/// Only explicit permission permits copying the model into a standalone assembly.
fn redistribution_exclusion(policy: Redistribution) -> Option<&'static str> {
    match policy {
        Redistribution::Allowed => None,
        Redistribution::NotAllowed => Some("redistribution_not_allowed"),
        Redistribution::Unknown => Some("redistribution_unknown"),
    }
}

/// Why a footprint's row leaves it with no model to place, or `None` for a row whose model is
/// placed and read by the export (those rows stay `unbound` until their bytes are read).
fn missing_model(row: &Row) -> Option<String> {
    let reason = |fallback: &str| row.reason.clone().unwrap_or_else(|| fallback.to_owned());
    Some(match row.state {
        State::NoBody => "the package has no 3D body".to_owned(),
        State::RecordMissing => reason("the project does not pin this model record"),
        State::GeometryUnavailable => reason("the project does not carry the model bytes"),
        State::HashMismatch | State::Unbound | State::KernelUnavailable | State::Unreadable | State::Bound => return None,
    })
}

/// The model parts of an export and each bound footprint's binding.
#[derive(Default)]
struct Models {
    /// Each part's product name and bodies, in the model frame.
    parts: Vec<(String, Vec<Body>)>,
    /// Parts shared by every footprint placing the same model at the same scale.
    shared: BTreeMap<(usize, Option<[u32; 3]>), usize>,
    bindings: BTreeMap<String, Binding>,
}

impl Models {
    /// Bind one footprint to its model. One model at unit or repeated scale is shared with the
    /// other footprints using it; several bodies are moved into the footprint frame and written
    /// as the footprint's own part.
    fn bind(
        &mut self,
        placed: &[PlacedModel],
        local: &BTreeMap<usize, Result<Vec<Body>, String>>,
        uses: &[(usize, ModelPlacement)],
    ) -> Result<Binding, String> {
        let bodies = |index: usize| read_bodies(local, index);
        if let [(index, placement)] = uses {
            let key = (*index, placement.scale_ppm.map(|s| [s.x, s.y, s.z]));
            let model = match self.shared.get(&key) {
                Some(&model) => model,
                None => {
                    let scale = scale(placement);
                    let scaled =
                        bodies(*index)?.iter().map(|body| body.transformed(&scale)).collect::<GeometryResult<Vec<_>>>().map_err(|e| e.to_string())?;
                    self.parts.push((part_name(&placed[*index].record), scaled));
                    self.shared.insert(key, self.parts.len() - 1);
                    self.parts.len() - 1
                }
            };
            return Ok(Binding { model, alignment: alignment(placement) });
        }
        let mut all = Vec::new();
        for (index, placement) in uses {
            let pose = compose(&alignment(placement), &scale(placement));
            for body in bodies(*index)? {
                all.push(body.transformed(&pose).map_err(|e| e.to_string())?);
            }
        }
        let name = uses.first().map(|(index, _)| part_name(&placed[*index].record)).unwrap_or_default();
        self.parts.push((name, all));
        Ok(Binding { model: self.parts.len() - 1, alignment: Transform::IDENTITY })
    }
}

/// The bodies read for model `index`, or why there are none.
fn read_bodies(local: &BTreeMap<usize, Result<Vec<Body>, String>>, index: usize) -> Result<&[Body], String> {
    match local.get(&index) {
        Some(Ok(bodies)) => Ok(bodies),
        Some(Err(reason)) => Err(reason.clone()),
        None => Err("the model was not read".into()),
    }
}

/// The model's exact bodies in its model frame: the file read with the exact STEP reader, each
/// placed body moved where the file puts it, then by the record's source frame. A file with a
/// refused solid is not used, since a partial body would misrepresent the part.
fn model_bodies(record: &ModelRecord, bytes: &[u8]) -> Result<Vec<Body>, String> {
    let read = read_step(bytes).map_err(|error| error.to_string())?;
    if let Some(refused) = read.refused.first() {
        return Err(format!("the STEP reader refused {} solid item(s), first #{}: {}", read.refused.len(), refused.entity, refused.message));
    }
    let bodies = read.placed_bodies().map_err(|error| error.to_string())?;
    if bodies.is_empty() {
        return Err("the model file contains no solid".into());
    }
    if bodies.iter().any(|body| body.name().chars().any(|c| c.is_ascii_control())) {
        return Err("a body name in the model file has a control character, which STEP cannot write".into());
    }
    let frame = source_frame(record);
    if frame == Transform::IDENTITY {
        return Ok(bodies);
    }
    bodies.iter().map(|body| body.transformed(&frame)).collect::<GeometryResult<_>>().map_err(|error| error.to_string())
}

/// The record's correction from the file frame to the model frame, `T(origin_offset) · U`: a
/// Y-up file's point `(x, y, z)` becomes `(x, −z, y)`.
fn source_frame(record: &ModelRecord) -> Transform {
    let Some(frame) = record.source_frame else { return Transform::IDENTITY };
    let axes = if frame.up_axis == Some(UpAxis::Y) { [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]] } else { Transform::IDENTITY.axes };
    let translation_nm = frame.origin_offset.map_or([0; 3], |offset| [offset.x_nm, offset.y_nm, offset.z_nm]);
    Transform { axes, translation_nm }
}

/// The placement's scale in the model frame, applied before its alignment.
fn scale(placement: &ModelPlacement) -> Transform {
    let [x, y, z] = placement.scale_ppm.map_or([1.0; 3], |s| [s.x, s.y, s.z].map(|v| f64::from(v) * 1e-6));
    Transform { axes: [[x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, z]], translation_nm: [0; 3] }
}

/// The model's alignment in the footprint frame, as the 3D view applies it. KiCad body angles
/// are the inverse of the native Rx · Ry · Rz, so their rotation is transposed. A back-side
/// KiCad model is turned about X where the assembly turns about Y; the view adds a half turn to
/// the footprint rotation, which equals a half turn about Z here, since that commutes with the
/// side turn-over.
fn alignment(placement: &ModelPlacement) -> Transform {
    let mut alignment = crate::model_frame::alignment_transform(placement.alignment);
    if placement.kicad_rotation {
        let axes = alignment.axes;
        alignment.axes = std::array::from_fn(|i| std::array::from_fn(|j| axes[j][i]));
        if placement.bottom {
            for axis in &mut alignment.axes {
                axis[0] = -axis[0];
                axis[1] = -axis[1];
            }
            alignment.translation_nm[0] = alignment.translation_nm[0].saturating_neg();
            alignment.translation_nm[1] = alignment.translation_nm[1].saturating_neg();
        }
    }
    alignment
}

/// A product name the STEP writer accepts: the record's name, else its ID.
fn part_name(record: &ModelRecord) -> String {
    [&record.name, &record.id]
        .into_iter()
        .find(|name| !name.trim().is_empty() && !name.chars().any(|c| c.is_ascii_control()))
        .map_or_else(|| "model".to_owned(), |name| name.trim().to_owned())
}

/// A pad land's exact material in board/1.
fn land_region(land: &PadLand) -> GeometryResult<Regions> {
    land.analytic_material().map_or_else(|| land.contour().planar_region(board1_xy, 0), Regions::reflect_y)
}

/// A completed fill can still omit individual zones, for example after a net disappears.
fn check_pours(pours: &super::snapshot::Pours, fill: Option<&Fill>) -> Result<(), AssemblyError> {
    let reason = match pours {
        super::snapshot::Pours::Unavailable(reason) => Some(reason),
        _ => fill
            .into_iter()
            .flat_map(|fill| &fill.problems)
            .find(|p| matches!(p.kind, ProblemKind::NetUnavailable | ProblemKind::Unavailable))
            .map(|p| &p.message),
    };
    if let Some(reason) = reason {
        return Err(AssemblyError::Copper(format!("zone fill failed: {reason}")));
    }
    Ok(())
}

/// One solid per outer copper layer with copper on it, named after the layer, top first: its
/// tracks, arcs, pads, copper artwork, via lands and current zone fill, less every drill and
/// slot, as thick as the stackup's foil (else [`DEFAULT_COPPER_NM`]) and standing on the board
/// face, so components still sit on the finished surface. Inner layers lie inside the board
/// solid and are not written.
fn copper_solids<S: Stop>(board: BoardView<'_>, thickness_nm: i64, stop: &S) -> Result<Vec<(String, Body)>, StopOr<S::Cancelled>> {
    let Some(setup) = board.setup() else { return Ok(Vec::new()) };
    let footprints: Vec<_> = board.footprints().collect();
    let drills = copper::round_drills(board, &footprints);
    let recesses: Vec<_> = board.machined_recesses().collect();
    let slots = copper::slot_cutters(&footprints)?;
    stop.check().map_err(StopOr::Cancelled)?;
    board.require_no_teardrops().map_err(AssemblyError::Copper)?;
    let (fill, pours) = super::snapshot::current_fill(board);
    check_pours(&pours, fill.as_deref())?;
    let mut solids = Vec::new();
    for side in [Side::Front, Side::Back] {
        for stratum in &setup.stackup().strata {
            stop.check().map_err(StopOr::Cancelled)?;
            let Stratum::Copper { layer: id, thickness_nm: foil, .. } = stratum else { continue };
            let Some(layer) = setup.layers().iter().find(|layer| layer.id == *id && layer.side == Some(side)) else { continue };
            let mut pieces = Vec::new();
            for track in board.tracks().iter().filter(|track| track.layer == *id) {
                pieces.push(Regions::rounded_core(&[board1_xy(track.start), board1_xy(track.end)], track.width_nm as f64 * 0.5)?);
            }
            for track in board.arc_tracks().iter().filter(|track| track.layer == *id) {
                pieces.push(copper::arc_region(track)?);
            }
            for footprint in &footprints {
                for graphic in footprint.user_graphics.iter().filter(|graphic| graphic.copper_owner.is_some() && graphic.layer == *id) {
                    pieces.push(Regions::polygon(&graphic.points.iter().copied().map(board1_xy).collect::<Vec<_>>())?);
                }
                for pad in &footprint.pads {
                    let overrides = pad.copper_overrides();
                    if let Some((_, land)) = overrides.iter().find(|(layer, _)| layer == id) {
                        if let Some(land) = land {
                            pieces.push(land_region(land)?);
                        }
                        continue;
                    }
                    if matches!(&pad.copper_layers, Some(CopperLayers::Resolved { layers, .. }) if layers.contains(id))
                        && let Some(land) = pad.default_copper_land()
                    {
                        pieces.push(land_region(&land)?);
                    }
                }
            }
            for via in board.vias().iter().filter(|via| via.reaches(*id)) {
                pieces.push(Regions::circle(board1_xy(via.at), via.diameter_nm)?);
            }
            for zone in fill.iter().flat_map(|fill| fill.zones.iter()).filter(|zone| zone.layer == *id) {
                for island in &zone.islands {
                    pieces.push(island.region.reflect_y()?);
                }
            }
            if pieces.is_empty() {
                continue;
            }
            let mut material = Regions::union_all(&pieces)?;
            let depth = if side == Side::Front { 0 } else { thickness_nm };
            let mut holes = copper::drill_at_depth(&drills, &recesses, depth, thickness_nm);
            // The substrate drill set contains through holes only. Open a blind via just on its entry face.
            for via in board.vias().iter().filter(|via| via.span.is_some() && via.reaches(*id)) {
                holes.to_mut().insert((board1_xy(via.at), via.drill_nm));
            }
            let extent = holes.iter().map(|(_, diameter)| *diameter).max().unwrap_or_default();
            copper::subtract_drills(&mut material, &holes, extent)?;
            copper::subtract_slots(&mut material, &slots)?;
            if material.is_empty() {
                continue;
            }
            let foil = foil.filter(|nm| *nm > 0).unwrap_or(DEFAULT_COPPER_NM);
            let (bottom, top) = if side == Side::Front { (0, foil) } else { (-thickness_nm - foil, -thickness_nm) };
            solids.push((layer.name.clone(), Body::extruded(format!("Copper {}", layer.name), &material, bottom, top)?));
        }
    }
    Ok(solids)
}

#[cfg(test)]
mod tests;
