//! Convert KiCad board geometry and connectivity into one native snapshot.

use super::Imported;
use crate::{
    CommandError,
    board::{
        self,
        definition::{self, Artwork, CircularNpth, CopperBinding, FootprintDefinition, GraphicPurpose, PadShape, RectPad},
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack},
        slot::PlatedSlot,
    },
    library::parts::PadIds,
    library_graphics::{Fill, Geometry, Graphic},
    netlist::TerminalRef,
    schematic::{PinNumber, Point},
};
use pcbcraft_kicad::board::{self as source, PadKind, PadNet};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod compound;
mod opposite;
mod outline;
mod process;
mod record_ids;
mod reference_images;
mod routing;
mod silkscreen;
mod stackup;
mod unused_lands;
mod zones;

const ZERO: Point = Point { x_nm: 0, y_nm: 0 };

/// Most corners of one filled footprint drawing that is cut into native pieces.
const MAX_DETAILED_ARTWORK_POINTS: usize = 257;

/// Maximum board input accepted by the reader.
pub use pcbcraft_kicad::board::MAX_BYTES as MAX_TEXT_BYTES;

/// The first line of a refusal of a board.
const BOARD_REFUSED: &str = "This KiCad board can't be imported exactly:";

/// Add pinned native placements to a matching schematic, including board-only mechanical parts.
/// Validate the routing and its physical contacts before publishing the imported project.
pub fn import(imported: Imported, text: &str) -> Result<Imported, CommandError> {
    import_with_settings(imported, text, None)
}

/// Import the board, resolve process clearances in pad, footprint, then board order, and
/// recompute zone comparisons. Unsupported pad classes receive addressed omission notes.
/// Unrepresentable apertures return the footprint, pad and process layer without publishing a partial project.
/// Keep model locators as unresolved provenance. Use the model-resolving import entry point to supply bytes or identities.
pub fn import_with_settings(imported: Imported, text: &str, settings: Option<&serde_json::Value>) -> Result<Imported, CommandError> {
    import_with_model_files(imported, text, settings, &mut |_| None)
}

/// Keep individual STEP imports within the footprint import budget.
pub const MAX_STEP_BYTES: usize = crate::persistence::assets::MAX_ASSET_BYTES;

/// Bound source reads during one import, including models on omitted footprints.
pub const MAX_MODEL_SOURCE_BYTES: usize = 256 * 1024 * 1024;

/// A source identity or an explicitly authorized STEP payload. Only the engine assigns package paths.
pub enum ModelFile {
    Reference(board::footprint_assets::Asset),
    Step(Vec<u8>),
}

/// Import native file identities supplied by the storage caller's explicit source context.
/// Unresolved model paths are preserved as provenance. Project text variables are
/// supplied during schematic conversion. This stage applies the board defaults.
pub fn import_with_model_files(
    imported: Imported,
    text: &str,
    settings: Option<&serde_json::Value>,
    resolve_model: &mut dyn FnMut(&str) -> Option<board::footprint_assets::Asset>,
) -> Result<Imported, CommandError> {
    import_with_assets(imported, text, settings, &mut |path| resolve_model(path).map(ModelFile::Reference))
}

/// Import a schematic's matching board with optional packaged footprint assets.
pub fn import_with_assets(
    imported: Imported,
    text: &str,
    settings: Option<&serde_json::Value>,
    resolve_model: &mut dyn FnMut(&str) -> Option<ModelFile>,
) -> Result<Imported, CommandError> {
    import_with_progress(imported, text, settings, resolve_model, &mut |_| {})
}

/// Report model, footprint and routing work while converting a board.
pub fn import_with_progress(
    imported: Imported,
    text: &str,
    settings: Option<&serde_json::Value>,
    resolve_model: &mut dyn FnMut(&str) -> Option<ModelFile>,
    progress: &mut dyn FnMut(super::Progress),
) -> Result<Imported, CommandError> {
    convert(imported, text, settings, resolve_model, Pairing::Schematic, progress)
}

/// Import a routed board and its own electrical assignments without schematic components.
/// The new project's IDs are seeded by `name` and `text`, so the same board gives the same project.
pub fn import_standalone(
    name: &str,
    text: &str,
    resolve_model: &mut dyn FnMut(&str) -> Option<board::footprint_assets::Asset>,
) -> Result<Imported, CommandError> {
    import_standalone_with_assets(name, text, &mut |path| resolve_model(path).map(ModelFile::Reference))
}

/// Import a standalone board with optional packaged footprint assets.
pub fn import_standalone_with_assets(
    name: &str,
    text: &str,
    resolve_model: &mut dyn FnMut(&str) -> Option<ModelFile>,
) -> Result<Imported, CommandError> {
    import_standalone_with_progress(name, text, resolve_model, &mut |_| {})
}

/// Report model, footprint and routing work while converting a board.
pub fn import_standalone_with_progress(
    name: &str,
    text: &str,
    resolve_model: &mut dyn FnMut(&str) -> Option<ModelFile>,
    progress: &mut dyn FnMut(super::Progress),
) -> Result<Imported, CommandError> {
    let _ids = crate::id_entropy::SeededScope::new(&[b"kicad-standalone-board", name.as_bytes(), text.as_bytes()]);
    let mut session = crate::Session::default();
    let name = super::symbols::clip(name, 200).unwrap_or_else(|| "Imported".into());
    session.apply("project.new", &serde_json::json!({"name":name}))?;
    let project = session.snapshot().ok_or_else(|| CommandError::NotFound("imported project is missing".into()))?;
    convert(Imported { project, report: Default::default() }, text, None, resolve_model, Pairing::Standalone, progress)
}

/// Whether a KiCad model locator starts with KiCad's 3D model directory variable:
/// `${KICAD_3DMODEL_DIR}/` or a versioned `${KICADn_3DMODEL_DIR}/` such as
/// `${KICAD10_3DMODEL_DIR}/`. The import cannot resolve these against the board's folder, so
/// the report counts them apart from other unresolved model files (#1190). Other variables,
/// including `${KIPRJMOD}`, and locators without the trailing separator do not match.
fn uses_kicad_model_directory(path: &str) -> bool {
    stock_model_path(path).is_some()
}

/// Split only stock model directory variables, leaving the relative path for the host to validate.
pub fn stock_model_path(path: &str) -> Option<(&str, &str)> {
    let (variable, rest) = path.strip_prefix("${")?.split_once('}')?;
    let version = variable.strip_prefix("KICAD")?.strip_suffix("_3DMODEL_DIR")?;
    version.bytes().all(|byte| byte.is_ascii_digit()).then_some((variable, rest.strip_prefix(['/', '\\'])?))
}

/// Check a board whose schematic was refused, so the same attempt names the board's own
/// problems too (#1029): pad geometry, drills and apertures, routing records, Edge.Cuts, the
/// copper stack and footprints that repeat a reference. Checks that need the schematic's parts
/// (which footprint belongs to which part, and whether board and schematic agree on
/// connections, including copper zones) aren't run and are named as waiting.
///
/// Returns the text to add to the schematic's refusal: the board's refusal, worded as a paired
/// import's, or [`CHECKED_ALONE`] when nothing on the board blocks on its own. A size limit or an
/// unreadable board gives its own message. Nothing is kept either way, and model files aren't
/// read, since they change no check.
pub fn check_alone(text: &str) -> String {
    let checked = (|| {
        let _ids = crate::id_entropy::SeededScope::new(&[b"kicad-board-checked-alone", text.as_bytes()]);
        let mut session = crate::Session::default();
        session.apply("project.new", &serde_json::json!({"name":"Imported"}))?;
        let project = session.snapshot().ok_or_else(|| CommandError::NotFound("imported project is missing".into()))?;
        convert(Imported { project, report: Default::default() }, text, None, &mut |_| None, Pairing::PartsUnknown, &mut |_| {})
    })();
    match checked {
        Ok(_) => CHECKED_ALONE.to_owned(),
        Err(error) => error.to_string(),
    }
}

/// What [`check_alone`] reports when nothing on the board blocks the import on its own.
pub const CHECKED_ALONE: &str = "Nothing on this KiCad board blocks the import on its own. Checked once these are fixed: connections between the board and the schematic, and any copper zones.";

/// What a board is imported against.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pairing {
    /// The converted schematic's parts: every footprint but board-only ones belongs to one.
    Schematic,
    /// Nothing: the board alone, keeping its own net assignments.
    Standalone,
    /// A schematic that was refused, so its parts aren't known. Only the board's own problems
    /// are checked ([`check_alone`]), and nothing is returned but the refusal. A drawings-only
    /// footprint is judged as if no part owns it, so one that can't be converted is listed as
    /// left out; the paired import refuses it instead if a schematic part claims its reference.
    PartsUnknown,
}

/// Encode everything that decides the imported layer setup, and the order its IDs are drawn
/// in: the copper layer names, the authored physical stack and whether adhesive layers are
/// added. Each field is length-prefixed or tagged, so distinct stacks give distinct seeds; the
/// encoding is explicit rather than `Debug` output so it stays the same across Rust versions.
fn setup_seed(copper: &[String], stackup: &source::Stackup, adhesive: bool) -> Vec<u8> {
    /// Append a presence tag, then the length-prefixed text when present.
    fn text(seed: &mut Vec<u8>, value: Option<&str>) {
        match value {
            None => seed.push(0),
            Some(value) => {
                seed.push(1);
                seed.extend((value.len() as u64).to_le_bytes());
                seed.extend(value.as_bytes());
            }
        }
    }
    /// Append a presence tag, then the little-endian value when present.
    fn number(seed: &mut Vec<u8>, value: Option<i64>) {
        match value {
            None => seed.push(0),
            Some(value) => {
                seed.push(1);
                seed.extend(value.to_le_bytes());
            }
        }
    }
    let mut seed = vec![u8::from(adhesive)];
    seed.extend((copper.len() as u64).to_le_bytes());
    for name in copper {
        text(&mut seed, Some(name));
    }
    number(&mut seed, stackup.finished_thickness_nm);
    seed.extend((stackup.layers.len() as u64).to_le_bytes());
    for layer in &stackup.layers {
        match layer {
            source::StackLayer::Copper { name, thickness_nm } => {
                seed.push(b'c');
                text(&mut seed, Some(name));
                number(&mut seed, *thickness_nm);
            }
            source::StackLayer::Dielectric { construction, thickness_nm, material, dk_millionths, df_millionths } => {
                seed.push(b'd');
                text(&mut seed, construction.as_deref());
                number(&mut seed, *thickness_nm);
                text(&mut seed, material.as_deref());
                number(&mut seed, dk_millionths.map(i64::from));
                number(&mut seed, df_millionths.map(i64::from));
            }
        }
    }
    seed
}

/// Resolve every distinct model path once, in source order, keyed by path. The sorted map is
/// both the lookup for conversion and the deterministic seed input for the resolved metadata.
fn resolve_models(
    payloads: &mut crate::persistence::assets::Payloads,
    footprints: &[source::Footprint],
    resolve_model: &mut dyn FnMut(&str) -> Option<ModelFile>,
    progress: &mut dyn FnMut(super::Progress),
) -> BTreeMap<String, Option<board::footprint_assets::Asset>> {
    // Bound untrusted resolver output separately from the retained project budget.
    let mut remaining = MAX_MODEL_SOURCE_BYTES;
    let mut models = BTreeMap::new();
    let total = footprints.iter().map(|footprint| footprint.models.len()).sum();
    for (done, model) in footprints.iter().flat_map(|footprint| &footprint.models).enumerate() {
        progress(super::Progress::Models(done, total));
        if !models.contains_key(&model.path) {
            let asset = resolve_model(&model.path).and_then(|file| match file {
                ModelFile::Reference(asset) => Some(asset),
                ModelFile::Step(bytes) => {
                    use board::footprint_assets::{Asset, MediaType, Storage};
                    use sha2::{Digest, Sha256};
                    if bytes.is_empty() || bytes.len() > MAX_STEP_BYTES {
                        return None;
                    }
                    let sha256 = format!("{:x}", Sha256::digest(&bytes));
                    let path = crate::persistence::assets::model_asset_path(&sha256);
                    if let std::collections::btree_map::Entry::Vacant(slot) = payloads.entry(path.clone()) {
                        remaining = remaining.checked_sub(bytes.len())?;
                        slot.insert(bytes.into());
                    }
                    Some(Asset { id: format!("step-{}", &sha256[..32]), path, sha256, storage: Storage::Packaged, media_type: MediaType::Step })
                }
            });
            models.insert(model.path.clone(), asset);
        }
    }
    models
}

/// Decide whether a round non-plated hole needs the dropped-mask-opening note.
///
/// The source opening is the pad's written outline grown by the signed resolved mask margin. It
/// needs a note only when that opening does not fit inside the drill circle; see
/// [`mask_opening_fits_round_hole`] for how each pad shape is measured. When the copper path has
/// already reported the dropped margin, the note is kept only if the written pad alone does not fit
/// either, so the same margin is not named twice.
fn round_hole_mask_note_needed(pad: &source::Pad, drill_nm: i64, mask_margin_nm: i64, margin_reported: bool) -> bool {
    let opening_wider = !mask_opening_fits_round_hole(pad, drill_nm, mask_margin_nm);
    let pad_wider = !mask_opening_fits_round_hole(pad, drill_nm, 0);
    opening_wider && (!margin_reported || pad_wider)
}

/// Whether the pad's outline, grown by `margin_nm` on every side, lies inside a centred round
/// drill of `drill_nm`.
///
/// A margin that closes the opening on either axis fits. A circle fits when its grown diameter
/// does not exceed the drill and an oval when its grown length does not. Rectangles and rounded
/// rectangles fit when the farthest point of a grown corner, its corner circle's centre distance
/// plus its radius, is within the drill radius; the corner radius is the shorter side times the
/// written rounding ratio, grown by the margin and never negative. Chamfered and trapezoid pads are
/// measured by their bounding box, a trapezoid's widened by its written delta. Custom outlines and
/// other altered pads can reach past their anchor size and are never assumed to fit. A rounded
/// rectangle without a readable ratio is measured as a plain rectangle. Half a nanometre absorbs
/// floating-point rounding at the exact boundary.
fn mask_opening_fits_round_hole(pad: &source::Pad, drill_nm: i64, margin_nm: i64) -> bool {
    let unmeasured = pad.shape == "custom" || pad.custom.is_some() || (pad.altered_shape && pad.straight_corners.is_none());
    if unmeasured {
        return false;
    }
    let extra_nm = match pad.straight_corners {
        Some(source::StraightCorners::Trapezoid { delta_nm: [dx, dy] }) => dx.saturating_abs().max(dy.saturating_abs()) as f64,
        _ => 0.,
    };
    let margin = margin_nm as f64;
    let [width, height] = pad.size_nm.map(|size| size as f64 + extra_nm + 2. * margin);
    if width <= 0. || height <= 0. {
        return true;
    }
    let shorter = width.min(height);
    let written_radius = |ratio: f64| (pad.size_nm[0].min(pad.size_nm[1]) as f64 * ratio.clamp(0., 0.5) + margin).clamp(0., shorter / 2.);
    let corner_radius = match (pad.shape.as_str(), pad.straight_corners) {
        (_, Some(_)) => 0.,
        ("circle" | "oval", None) => shorter / 2.,
        ("roundrect", None) => pad.roundrect_ratio.filter(|ratio| ratio.is_finite()).map_or(0., written_radius),
        _ => 0.,
    };
    let centre = (width / 2. - corner_radius).hypot(height / 2. - corner_radius);
    centre + corner_radius <= drill_nm as f64 / 2. + 0.5
}

/// Convert geometry once in any [`Pairing`]. Only paired imports consult schematic terminals;
/// with [`Pairing::PartsUnknown`] every footprint is checked as if board-only, except that a
/// pad's net and a footprint's ownership aren't compared with any part, and the checks that need
/// the parts (net comparison and copper zones) are named as not yet run.
///
/// Every problem is collected in one pass: each footprint, pad, routing record and board stage
/// is checked, and the refusal names them all, addressed by footprint, pad or record, followed
/// by what the import would leave out or change. A footprint that holds only drawings and text
/// ([`drawings_only`]) and has no schematic part is left out with a report note when it can't
/// be converted, since nothing electrical or fabricated besides its printing depends on it.
/// The same holds for such a record the reader couldn't read
/// ([`source::Board::left_out_footprints`]); one whose reference a board-eligible schematic part
/// claims, or that repeats such a reference, is refused instead.
/// Checks that need the refused items (net comparison, routed copper contacts and zones) are
/// named as not yet run. Nothing is returned unless every check passes, so a refused import
/// never yields a partly built project; a size limit stops at once.
///
/// A reproducible schematic import followed by the same board, settings and model files gives
/// the same project. IDs are seeded narrowly so a board edit keeps those it does not touch
/// (#1110): the board and rule set IDs follow the project ID; the layer, stackup and material
/// IDs also follow the layer stack ([`setup_seed`]); records without a KiCad UUID follow their
/// kind and content ([`record_ids::RecordIds`]); saved nets follow their own pad; and the
/// footprint library pin follows the converted definitions and model bytes ([`pin_definitions`]).
/// Net class IDs follow the project ID and the class name. Any other ID falls back to a stream
/// seeded by the whole source.
/// `resolve_model` is called once per distinct path, in source order.
///
/// A footprint's printed silkscreen reference keeps its source position on the board. A visible
/// one also becomes the definition's default print ("Generate silkscreen reference"), with a
/// default offset that centres the library preview (default print settings) on the source ink;
/// the placement keeps the rest of the displacement and the source size, rotation and alignment.
/// A hidden one leaves the definition without a default print and its offset stays on the placement.
fn convert(
    mut imported: Imported,
    text: &str,
    settings: Option<&serde_json::Value>,
    resolve_model: &mut dyn FnMut(&str) -> Option<ModelFile>,
    pairing: Pairing,
    progress: &mut dyn FnMut(super::Progress),
) -> Result<Imported, CommandError> {
    let standalone = pairing == Pairing::Standalone;
    let parts_unknown = pairing == Pairing::PartsUnknown;
    let settings_text = settings.map(serde_json::Value::to_string).unwrap_or_default();
    let source = source::read_board(text).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    let mut refusals = super::Refusals::default();
    for reason in &source.refused {
        refusals.add(reason.clone());
    }
    let mut model_payloads = BTreeMap::new();
    let models = resolve_models(&mut model_payloads, &source.footprints, resolve_model, progress);
    let models_seed = serde_json::to_vec(&models).map_err(|error| CommandError::Unavailable(format!("model metadata: {error}")))?;
    let _ids = crate::id_entropy::SeededScope::new(&[
        b"kicad-board",
        imported.project.id().as_bytes(),
        &[u8::from(standalone), u8::from(settings.is_some())],
        text.as_bytes(),
        settings_text.as_bytes(),
        &models_seed,
    ]);
    let copper = if source.copper_layers.is_empty() { vec!["F.Cu".to_owned(), "B.Cu".to_owned()] } else { source.copper_layers };
    if copper.first().map(String::as_str) != Some("F.Cu")
        || copper.last().map(String::as_str) != Some("B.Cu")
        || copper.iter().collect::<BTreeSet<_>>().len() != copper.len()
    {
        let error = CommandError::InvalidParams("KiCad copper stack must have unique layers ordered from F.Cu to B.Cu".into());
        return Err(refusals.stop(error, BOARD_REFUSED, &imported.report));
    }
    let adhesive = source
        .footprints
        .iter()
        .flat_map(|footprint| &footprint.artwork)
        .any(|artwork| matches!(artwork.layer.as_str(), "F.Adhes" | "B.Adhes" | "F.Adhesive" | "B.Adhesive"));
    // Layer, stackup and material IDs follow the layer stack, not the whole board text (#1110).
    let setup_ids = crate::id_entropy::SeededScope::new(&[
        b"kicad-board-setup",
        imported.project.id().as_bytes(),
        &setup_seed(&copper, &source.stackup, adhesive),
    ]);
    let mut setup = match stackup::import(&copper, &source.stackup, &mut imported.report) {
        Ok(setup) => setup,
        Err(error) => return Err(refusals.stop(error, BOARD_REFUSED, &imported.report)),
    };
    if adhesive {
        use board::setup::{LayerPurpose, Side};
        for (name, side) in [("Top Adhesive", Side::Front), ("Bottom Adhesive", Side::Back)] {
            if !setup.layers().iter().any(|layer| layer.purpose == LayerPurpose::Adhesive && layer.side == Some(side)) {
                setup = setup.with_added_technical_layer(name.to_owned(), LayerPurpose::Adhesive, Some(side))?;
            }
        }
    }
    drop(setup_ids);
    let user_layer_names = imported_user_layer_names(&source.footprints, &source.user_layer_names, setup.layers(), &mut imported.report);
    if imported.project.board_target().is_some() {
        return Err(CommandError::InvalidParams("Import the board alongside its source schematic into a new project".into()));
    }
    // The board ID (and so its folder) and the rule set ID follow the project ID alone, so
    // board edits keep them (#1110). Board-visible user layer IDs derive from the board ID.
    let board_ids = crate::id_entropy::SeededScope::new(&[b"kicad-board-identity", imported.project.id().as_bytes()]);
    let mut scratch = crate::Session::default();
    scratch.open_snapshot(imported.project.clone());
    scratch.apply(board::identity::CREATE_BOARD, &serde_json::json!({"setup":setup,"expected_revision":scratch.revision()}))?;
    let mut project = if let Some(settings) = settings {
        imported.project = scratch.snapshot().ok_or_else(|| CommandError::NotFound("imported project is missing".into()))?;
        super::project_settings::apply_board_defaults(&mut imported, settings)?;
        (*imported.project).clone()
    } else {
        scratch.open_project()?.clone()
    };
    drop(board_ids);
    let target = project.board_target().ok_or_else(|| CommandError::Unavailable("the imported board is unavailable".into()))?;
    let mut board = (*project.board).clone();
    let components: BTreeMap<_, _> = project
        .components
        .iter()
        .filter(|(id, _)| project.component_is_board_eligible(**id))
        .map(|(id, part)| (part.reference(), (*id, part)))
        .collect();
    let mut seen = BTreeSet::new();
    let mut terminals = BTreeSet::new();
    let mut source_nets = BTreeMap::<SourceNet<'_>, BTreeSet<TerminalRef>>::new();
    let mut pad_nets = BTreeMap::new();
    let mut next = project.allocation_high_water();
    let mut asset_payloads = (*project.asset_payloads).clone();
    // Replaced by `pin_definitions` once every definition is final.
    let library = "kicad-import".to_owned();
    // Filled silkscreen from board-only footprints, in board coordinates, imported with the
    // board's own silkscreen polygons.
    let mut footprint_silk = Vec::new();
    let complete = source.footprints.iter().map(|footprint| (footprint, false));
    let incomplete = source.incomplete_footprints.iter().map(|footprint| (footprint, true));
    let total = complete.len() + incomplete.len();
    for (done, (footprint, diagnostic_only)) in complete.chain(incomplete).enumerate() {
        progress(super::Progress::Footprints(done, total));
        let decorative = drawings_only(footprint);
        // What a drawings-only footprint left out entirely must not leave behind: its user
        // layers, filled silkscreen, reference images, identity or notes. Its definition and
        // placement are only added once nothing else can fail.
        let saved = decorative.then(|| {
            let payloads = (!footprint.images.is_empty() || !footprint.models.is_empty()).then(|| asset_payloads.clone());
            (board.setup.clone(), footprint_silk.len(), payloads, next, imported.report.clone())
        });
        let mut owned = false;
        let converted = (|| -> Result<(), CommandError> {
            let error = |why: String| CommandError::InvalidParams(format!("KiCad footprint {}: {why}", footprint.reference));
            let owner = if standalone || footprint.board_only {
                crate::schematic::check_reference(&footprint.reference).map_err(error)?;
                None
            } else if parts_unknown {
                // Which part owns it is checked once the schematic imports; a repeat isn't.
                if !diagnostic_only && !seen.insert(&footprint.reference) {
                    return Err(error("duplicate reference designator".into()));
                }
                crate::schematic::check_reference(&footprint.reference).map_err(error)?;
                None
            } else {
                // A schematic part claims this reference even when it repeats, so a repeated
                // drawings-only footprint is refused rather than left out.
                owned = components.contains_key(footprint.reference.as_str());
                if !diagnostic_only && !seen.insert(&footprint.reference) {
                    return Err(error("duplicate reference designator".into()));
                }
                let part =
                    *components.get(footprint.reference.as_str()).ok_or_else(|| error("no matching board-eligible schematic component".into()))?;
                Some(part)
            };
            if !diagnostic_only {
                next = next
                    .checked_add(1)
                    .filter(|id| *id <= crate::MAX_OBJECT_ID)
                    .ok_or_else(|| CommandError::CapExceeded("no remaining footprint identities".into()))?;
            }
            let bottom = match footprint.layer.as_str() {
                "F.Cu" => false,
                "B.Cu" => true,
                _ => return Err(error("placement is on an unsupported layer".into())),
            };
            let rotation = degrees(footprint.at.angle_mdeg).map_err(|why| error(why.into()))?;
            let id = format!("placement-{next}");
            let outline::LocalOutline { closed, open } =
                outline::contours(&footprint.edges, true, &mut imported.report).map_err(|why| error(why.to_string()))?;
            let normalize_outline = |paths: Vec<Vec<Point>>| {
                paths
                    .into_iter()
                    .map(|mut ring| {
                        if bottom {
                            for point in &mut ring {
                                point.x_nm = -point.x_nm;
                            }
                        }
                        ring
                    })
                    .collect()
            };
            let mut assets = Vec::new();
            let mut imported_body_models = Vec::with_capacity(footprint.models.len());
            for source_model in &footprint.models {
                let mut model = convert_body_model(source_model);
                if let Some(asset) = models.get(&source_model.path).cloned().flatten() {
                    model.asset = Some(asset.id.clone());
                    if !assets.iter().any(|existing| existing == &asset) {
                        assets.push(asset);
                    }
                }
                imported_body_models.push(model);
            }
            let mut definition = FootprintDefinition {
                format: definition::CURRENT_FORMAT.into(),
                library: library.clone(),
                id,
                revision: 1,
                name: footprint
                    .library_id
                    .as_deref()
                    .and_then(|name| super::symbols::clip(name.rsplit(':').next().unwrap_or(name), 200))
                    .map(|name| name[..name.floor_char_boundary(200)].trim_end().to_owned())
                    .unwrap_or_else(|| footprint.reference.clone()),
                license: "NOASSERTION".into(),
                source: definition::Source {
                    kind: "kicad-board".into(),
                    reference: footprint.library_id.clone().unwrap_or_else(|| "Embedded footprint".into()),
                    locator: footprint.uuid.clone().unwrap_or_else(|| footprint.reference.clone()),
                },
                pads: Vec::new(),
                non_plated_holes: Vec::new(),
                mechanical_slots: Vec::new(),
                assets,
                imported_body_models,
                reference_images: Vec::new(),
                net_ties: Vec::new(),
                jumper_groups: Vec::new(),
                rule_areas: convert_footprint_keepouts(footprint, rotation, bottom, &copper, &mut imported.report),
                user_layers: Vec::new(),
                layer_artwork: Vec::new(),
                fields: Vec::new(),
                process: convert_pad_process(footprint.pad_process, bottom, source.version),
                outline_cutouts: normalize_outline(closed),
                outline_segments: normalize_outline(open),
                graphics: Vec::new(),
                artwork: Vec::new(),
                silkscreen: Vec::new(),
                reference: None,
                reference_offset: None,
                orientation: None,
                assembly_label: None,
                courtyard_required: false,
            };
            let mut mapping = BTreeMap::<String, Vec<String>>::new();
            let mut unconnected = Vec::new();
            let mut used: BTreeSet<_> = footprint.pads.iter().filter_map(|pad| PinNumber::new(&pad.number).map(|_| pad.number.clone())).collect();
            let mut first = BTreeSet::new();
            let mut numbered_nets = BTreeMap::new();
            let mut fallback_numbers = (1..=2 * footprint.pads.len()).map(|index| format!("IMP{index}"));
            let has_pad_groups =
                !footprint.net_tie_pad_groups.is_empty() || !footprint.jumper_pad_groups.is_empty() || footprint.duplicate_pad_numbers_are_jumpers;
            let mut physical_pad_numbers = BTreeMap::<&str, Vec<String>>::new();
            let mut pads_refused = diagnostic_only;
            // Plated pads by number, and the opposite-face lands that one of them has to carry.
            let mut plated = BTreeMap::<&str, Vec<(usize, Option<SourceNet<'_>>)>>::new();
            let mut opposite_lands = Vec::new();
            for pad in &footprint.pads {
                let converted = (|| -> Result<(), CommandError> {
                    let address = || format!("pad {:?} (record {})", pad.number, pad.record);
                    let pad_error = |why: &str| error(format!("{}: {why}", address()));
                    let angle = (pad.at.angle_mdeg.rem_euclid(360_000) - i32::from(rotation) * 1_000).rem_euclid(360_000);
                    let anchor = local(pad.at.position, bottom);
                    let net = source_net(pad.net.as_ref(), &source.net_names).map_err(pad_error)?;
                    // Paired, only a board-only footprint has no owner.
                    if !standalone && footprint.board_only && net.is_some() {
                        return Err(pad_error("board-only pad has an explicit net; importing board-only net connections is unsupported"));
                    }
                    let has_copper = pad.layers.iter().any(|layer| layer == "*.Cu" || copper.contains(layer));
                    if standalone && net.is_some() {
                        if !has_copper {
                            return Err(pad_error("its assigned net has no copper layer"));
                        }
                        if pad.kind == PadKind::NonPlated {
                            return Err(pad_error("the assigned net on a non-plated hole or slot cannot be preserved"));
                        }
                    }
                    let non_plated_slot = pad.kind == PadKind::NonPlated && pad.drill.is_some_and(|drill| drill.oval);
                    let mut clearances = if has_copper || non_plated_slot {
                        process::Clearances::resolve(source.version, source.process_clearances, footprint.process_clearances, pad.process_clearances)
                    } else {
                        process::Clearances::default()
                    };
                    if non_plated_slot && clearances.has_mask_margin() && pad.layers.iter().any(|layer| layer.ends_with(".Mask")) {
                        return Err(pad_error("a solder-mask margin on a non-plated slot cannot be preserved"));
                    }
                    let masked = pad.layers.iter().any(|layer| layer.ends_with(".Mask"));
                    // Copper pads report a dropped mask margin below; the round-hole note must not repeat it.
                    let mask_margin_reported = (pad.kind == PadKind::NonPlated || pad.padstack.is_some()) && masked && clearances.has_mask_margin();
                    if pad.kind == PadKind::NonPlated || pad.padstack.is_some() {
                        if clearances.affects(&pad.layers) {
                            let reference: String = footprint.reference.chars().take(64).collect();
                            let number: String = pad.number.chars().take(32).collect();
                            let kind = if pad.kind == PadKind::NonPlated { "non-plated hole" } else { "layered pad stack" };
                            imported.report.note(&format!(
                                "footprint {reference:?}, pad {number:?} (record {}): mask or paste clearance on a {kind} left out",
                                pad.record
                            ));
                        }
                        clearances = process::Clearances::default();
                    }
                    if pad.kind == PadKind::NonPlated {
                        let drill = pad.drill.ok_or_else(|| pad_error("missing non-plated hole"))?;
                        if drill.offset.x_nm != 0 || drill.offset.y_nm != 0 {
                            return Err(pad_error("offset non-plated drills are unsupported"));
                        }
                        let machining = convert_machining(pad.machining, bottom);
                        if drill.oval {
                            if !machining.is_empty() {
                                return Err(pad_error("post-machining on non-plated slots is unsupported"));
                            }
                            let [x, y] = drill.size_nm;
                            let local_angle = if bottom { 180_000 - angle } else { angle };
                            let has_mask = |side| pad.layers.iter().any(|layer| layer == side || layer == "*.Mask");
                            let mounting_mask = has_mask(if bottom { "B.Mask" } else { "F.Mask" });
                            let opposite_mask = has_mask(if bottom { "F.Mask" } else { "B.Mask" });
                            let mask_matches_slot = pad.shape == "oval" && pad.size_nm == drill.size_nm;
                            if (mounting_mask || opposite_mask) && !mask_matches_slot {
                                imported.report.note(&format!(
                                    "footprint {:?}, pad record {}: mask opening differs from its non-plated slot and was left out",
                                    footprint.reference, pad.record
                                ));
                            }
                            definition.mechanical_slots.push(board::slot::MechanicalSlot {
                                center: anchor,
                                width_nm: x.min(y),
                                length_nm: x.max(y),
                                rotation_mdeg: (local_angle + if x < y { 90_000 } else { 0 }).rem_euclid(360_000) as u32,
                                mounting_mask: mounting_mask && mask_matches_slot,
                                opposite_mask: opposite_mask && mask_matches_slot,
                            });
                        } else {
                            if !machining.is_empty() {
                                imported.report.note("post-machined non-plated holes retained; clearance and fabrication require machining support");
                            }
                            // A round hole keeps no mask opening of its own, so one wider than the
                            // drill would be printed over without notice.
                            let mask_margin_nm = process::Clearances::resolve(
                                source.version,
                                source.process_clearances,
                                footprint.process_clearances,
                                pad.process_clearances,
                            )
                            .mask_margin_nm();
                            if masked && round_hole_mask_note_needed(pad, drill.size_nm[0], mask_margin_nm, mask_margin_reported) {
                                imported.report.note(&format!(
                                    "footprint {:?}, pad record {}: mask opening wider than its round non-plated hole was left out",
                                    footprint.reference, pad.record
                                ));
                            }
                            definition.non_plated_holes.push(CircularNpth {
                                center: anchor,
                                diameter_nm: drill.size_nm[0],
                                machining,
                                finished_hole: None,
                            });
                        }
                        return Ok(());
                    }
                    if !pad.number.is_empty() && opposite::is_opposite(pad, bottom) {
                        let land = opposite::facing_mount(pad);
                        let land = convert_pad(&land, pad.number.clone(), anchor, angle, bottom, &copper, (clearances, source.version))
                            .map_err(|why| pad_error(&why))?;
                        opposite_lands.push((pad, net, land));
                        return Ok(());
                    }
                    let source_number = PinNumber::new(&pad.number).is_some();
                    let number = if source_number && first.insert(pad.number.as_str()) {
                        pad.number.clone()
                    } else {
                        fallback_numbers.find(|number| used.insert(number.clone())).ok_or_else(|| pad_error("no unused physical pad identity"))?
                    };
                    let native = convert_pad(pad, number.clone(), anchor, angle, bottom, &copper, (clearances, source.version))
                        .map_err(|why| pad_error(&why))?;
                    if native.shape == PadShape::Circle && pad.custom.as_ref().and_then(source::custom::Geometry::circle_land).is_some() {
                        imported.report.note("filled custom pad circle converted to a native circular land");
                    }
                    if has_pad_groups && !pad.number.is_empty() {
                        physical_pad_numbers.entry(&pad.number).or_default().push(number.clone());
                    }
                    if !native.machining.is_empty() {
                        imported.report.note("post-machined pad holes retained; clearance and fabrication require machining support");
                    }
                    if native.shape.is_polygon() && pad.custom.as_ref().is_some_and(|shape| shape.primitives.len() > 1) {
                        imported.report.note("compound straight-edged pad pieces merged into a single copper outline");
                    }
                    if !pad.number.is_empty()
                        && let Some(net) = net
                        && numbered_nets.insert(pad.number.as_str(), net).is_some_and(|first| first != net && !both_unconnected(first, net))
                    {
                        return Err(pad_error("same pad number is assigned to different nets"));
                    }
                    if let Some((component, _)) = owner.filter(|(_, part)| part.definition.pin_index(&pad.number).is_some()) {
                        let terminal = TerminalRef { part: format!("component-{component}"), terminal: pad.number.clone() };
                        if !diagnostic_only {
                            terminals.insert(terminal.clone());
                            if let Some(net) = net {
                                pad_nets.insert((format!("footprint-{next}"), number.clone()), net);
                                source_nets.entry(net).or_default().insert(terminal);
                            }
                        }
                        mapping.entry(pad.number.clone()).or_default().push(number);
                    } else {
                        if let Some(net) = net {
                            if !standalone && !parts_unknown {
                                return Err(pad_error("its connected pad has no matching schematic terminal"));
                            }
                            if !diagnostic_only {
                                pad_nets.insert((format!("footprint-{next}"), number.clone()), net);
                            }
                        }
                        unconnected.push(number);
                    }
                    if pad.kind == PadKind::Plated {
                        plated.entry(pad.number.as_str()).or_default().push((definition.pads.len(), net));
                    }
                    definition.pads.push(native);
                    Ok(())
                })();
                match converted {
                    Ok(()) => {}
                    Err(error @ CommandError::CapExceeded(_)) => return Err(error),
                    Err(error) => {
                        refusals.add(error.to_string());
                        pads_refused = true;
                    }
                }
            }
            for (pad, net, land) in &opposite_lands {
                // A hole on another net must not carry the land.
                let carriers: Vec<_> =
                    plated.get(pad.number.as_str()).into_iter().flatten().filter(|(_, own)| own == net).map(|(index, _)| *index).collect();
                match opposite::attach(&mut definition.pads, &carriers, land) {
                    Ok(settings_changed) => {
                        imported.report.note("opposite-face copper of a surface pad kept as the land of a plated hole inside it");
                        if settings_changed {
                            imported
                                .report
                                .note("zone and thermal settings of an opposite-face pad applied to every layer of the plated hole that carries it");
                        }
                    }
                    Err(why) => {
                        refusals.add(error(format!("pad {:?} (record {}): {why}", pad.number, pad.record)).to_string());
                        pads_refused = true;
                    }
                }
            }
            if pads_refused {
                // Each refused pad is named already, and the footprint is incomplete without it.
                return Ok(());
            }
            if has_pad_groups {
                let ties = footprint.net_tie_pad_groups.iter().map(|group| group.iter().map(String::as_str).collect());
                definition.net_ties = convert_pad_groups(ties, &physical_pad_numbers, true, &footprint.reference, &mut imported.report);
                let duplicate_groups = physical_pad_numbers
                    .iter()
                    .filter(|(_, pads)| footprint.duplicate_pad_numbers_are_jumpers && pads.len() >= 2)
                    .map(|(&number, _)| vec![number]);
                let jumpers = footprint.jumper_pad_groups.iter().map(|group| group.iter().map(String::as_str).collect()).chain(duplicate_groups);
                definition.jumper_groups = convert_pad_groups(jumpers, &physical_pad_numbers, false, &footprint.reference, &mut imported.report);
            }
            reference_images::convert(footprint, &mut definition, bottom, &mut asset_payloads, &mut imported.report);
            let mut omitted_artwork = 0;
            let mut copper_artwork = Vec::new();
            // Split drawings, each with the index in `layer_artwork` that its pieces belong at.
            let mut detailed_artwork = Vec::new();
            let mut frame = board::Footprint::new(next, 0, 0, local(footprint.at.position, false));
            frame.rotation = rotation;
            frame.bottom = bottom;
            for artwork in &footprint.artwork {
                // Only board-only footprints: in a standalone import every footprint lacks an owner,
                // and moving a part's filled silk to the board would detach it from the part.
                if footprint.board_only
                    && let Some(polygon) = filled_silk_on_board(artwork, &frame, bottom)
                {
                    footprint_silk.push((footprint.reference.clone(), polygon));
                } else if source::is_user_artwork_layer(&artwork.layer) {
                    if let Some((layer, item)) = convert_user_artwork(
                        artwork,
                        footprint.at.position,
                        rotation,
                        bottom,
                        footprint.private_layers.contains(&artwork.layer),
                        &user_layer_names,
                    ) {
                        // A user layer the board can't take leaves the drawing out; it is documentation only.
                        if bind_user_layer(&mut definition, &mut board, target.board, layer).is_ok() {
                            if matches!(&artwork.shape, source::ArtworkShape::Dimension(dimension) if dimension.simplified_style) {
                                imported.report.note("footprint dimension presentation converted to native reference style");
                            }
                            definition.layer_artwork.push(item);
                        } else {
                            omitted_artwork += 1;
                        }
                    } else {
                        omitted_artwork += 1;
                    }
                } else if matches!(artwork.layer.as_str(), "F.Cu" | "B.Cu") {
                    copper_artwork.push(artwork);
                } else if let Some(artwork) = convert_artwork(artwork, bottom) {
                    definition.artwork.push(artwork);
                } else if let Some(item) = convert_technical_artwork(artwork, footprint.at.position, rotation, bottom) {
                    if matches!(&artwork.shape, source::ArtworkShape::Dimension(dimension) if dimension.simplified_style) {
                        imported.report.note("footprint dimension presentation converted to native reference style");
                    }
                    definition.layer_artwork.push(item);
                } else if let Some(items) = convert_detailed_artwork(artwork, footprint.at.position, rotation, bottom) {
                    detailed_artwork.push((definition.layer_artwork.len(), items));
                } else {
                    omitted_artwork += 1;
                }
            }
            let (copper_artwork, ties, omitted_copper) = convert_copper_artwork(copper_artwork, &definition, bottom);
            if ties != definition.net_ties {
                imported.report.note(&format!(
                    "footprint {:?}: its copper joins pads beyond its declared net tie; the copper was kept and the net tie widened to those pads",
                    footprint.reference
                ));
                definition.net_ties = ties;
            }
            omitted_artwork += place_detailed_artwork(&mut definition.layer_artwork, detailed_artwork, copper_artwork.len());
            definition.layer_artwork.extend(copper_artwork);
            if omitted_copper != 0 {
                imported.report.add(
                    &format!("footprint {:?}: copper artwork has unsupported geometry or ambiguous pad ownership", footprint.reference),
                    omitted_copper,
                );
            }
            let mut printed_reference = None;
            for (index, source) in footprint.fields.iter().enumerate() {
                if let Some(artwork) = source.artwork.as_ref().filter(|artwork| matches!(artwork.layer.as_str(), "F.SilkS" | "B.SilkS")) {
                    printed_reference =
                        convert_printed_reference(artwork, source.visible, &definition, rotation, bottom, board.silkscreen.unwrap_or_default());
                    if printed_reference.is_none() {
                        imported
                            .report
                            .note(&format!("footprint {:?}: printed reference has unsupported styling, position or face", footprint.reference));
                    }
                    continue;
                }
                use board::user_artwork::{Artwork, Field, FieldRole};
                let role = match source.name.as_str() {
                    "Reference" => FieldRole::Reference,
                    "Value" => FieldRole::Value,
                    _ => FieldRole::Custom,
                };
                let mut field = Field {
                    id: format!("field-{}", index + 1),
                    name: source.name.clone(),
                    value: source.value.clone(),
                    visible: source.visible,
                    role,
                    layer: None,
                    at: None,
                    style: None,
                };
                if let Some(artwork) = &source.artwork {
                    let private = footprint.private_layers.contains(&artwork.layer);
                    let converted = if source::is_fabrication_artwork_layer(&artwork.layer) {
                        convert_technical_artwork(artwork, footprint.at.position, rotation, bottom)
                    } else {
                        // A user layer the board can't take leaves the field's drawing out.
                        convert_user_artwork(artwork, footprint.at.position, rotation, bottom, private, &user_layer_names)
                            .and_then(|(layer, item)| bind_user_layer(&mut definition, &mut board, target.board, layer).is_ok().then_some(item))
                    };
                    if let Some(Artwork::Text { layer, text }) = converted {
                        field.layer = Some(layer);
                        field.at = Some(text.at);
                        field.style = Some(text.style);
                    } else {
                        omitted_artwork += 1;
                    }
                }
                definition.fields.push(field);
            }
            if omitted_artwork > 0 {
                imported.report.add(
                    &format!("footprint {:?}: artwork on an unsupported layer or outside native drawing limits left out", footprint.reference),
                    omitted_artwork,
                );
            }
            if owner.is_none()
                && definition.pads.is_empty()
                && definition.non_plated_holes.is_empty()
                && definition.mechanical_slots.is_empty()
                && definition.artwork.is_empty()
                && definition.layer_artwork.is_empty()
                && !definition.fields.iter().any(|field| field.visible && field.layer.is_some())
                && definition.outline_cutouts.is_empty()
                && definition.outline_segments.is_empty()
                && definition.rule_areas.is_empty()
                && definition.reference_images.is_empty()
            {
                // Nothing electrical depends on a footprint without a schematic owner, so leave out
                // only this one instead of refusing the board.
                // A 3D model alone is not enough: definition validation refuses a footprint without
                // pads, holes or artwork, so keeping it would refuse the whole board.
                let model = if definition.imported_body_models.is_empty() { "" } else { " (its 3D model is left out too)" };
                imported.report.note(&format!(
                    "footprint {:?}: board-only footprint has no supported pads, holes, or artwork; left out{model}",
                    footprint.reference
                ));
                return Ok(());
            }
            definition.assets.retain(|asset| {
                let Some(bytes) = model_payloads.get(&asset.path) else { return true };
                if crate::persistence::assets::insert_model(&mut asset_payloads, &asset.sha256, bytes.clone()).is_ok() {
                    return true;
                }
                for body in &mut definition.imported_body_models {
                    if body.asset.as_ref() == Some(&asset.id) {
                        body.asset = None;
                    }
                }
                false
            });
            if !diagnostic_only {
                imported.report.add(
                    "footprint models resolved through a KiCad 3D model directory",
                    definition
                        .imported_body_models
                        .iter()
                        .filter(|body| body.asset.is_some() && body.source_path.as_deref().is_some_and(uses_kicad_model_directory))
                        .count(),
                );
                let unresolved = definition.imported_body_models.iter().filter(|model| model.asset.is_none());
                let (directory, other): (Vec<_>, Vec<_>) =
                    unresolved.partition(|model| model.source_path.as_deref().is_some_and(uses_kicad_model_directory));
                imported.report.add(
                    "footprint model references through a KiCad 3D model directory variable retained without resolving model files",
                    directory.len(),
                );
                imported.report.add("footprint model references retained without resolving model files", other.len());
            }
            // A visible source Reference is the footprint's default print, so a library fork keeps
            // "Generate silkscreen reference". Its offset centres the default-style preview on the
            // source ink, and the placement keeps the rest so the board ink stays; a hidden one stays
            // per placement.
            let mut placed_reference_offset = None;
            if let Some((text, offset)) = &printed_reference {
                let mut placed = *offset;
                if text.visible == Some(true) {
                    let paths = definition.reference_paths_with(
                        &footprint.reference,
                        board.silkscreen.unwrap_or_default(),
                        *offset,
                        Some(text),
                        definition.pads.iter(),
                    );
                    let ink = paths.iter().flatten().fold(None, |bounds: Option<(Point, Point)>, point| {
                        Some(bounds.map_or((*point, *point), |(low, high)| {
                            (
                                Point { x_nm: low.x_nm.min(point.x_nm), y_nm: low.y_nm.min(point.y_nm) },
                                Point { x_nm: high.x_nm.max(point.x_nm), y_nm: high.y_nm.max(point.y_nm) },
                            )
                        }))
                    });
                    let library = ink.and_then(|(low, high)| {
                        let centre = Point { x_nm: (low.x_nm + high.x_nm) / 2, y_nm: (low.y_nm + high.y_nm) / 2 };
                        let preview = board::reference::Text { visible: Some(true), ..Default::default() };
                        // The library canvas previews "REF", so calibrate with that text's ink.
                        definition.reference_offset_for_ink("REF", Default::default(), &preview, centre, board::drawing::VerticalAlign::Middle)
                    });
                    let remainder = library.map(|library| Point { x_nm: offset.x_nm - library.x_nm, y_nm: offset.y_nm - library.y_nm });
                    if let Some((library, remainder)) = library.zip(remainder).filter(|(_, remainder)| board::valid_reference_offset(*remainder)) {
                        definition.reference_offset = (library != board::DEFAULT_REFERENCE_OFFSET).then_some(library);
                        placed = remainder;
                    }
                    definition.reference = Some("pcbcraft-technical-1".into());
                }
                placed_reference_offset = (placed != board::DEFAULT_REFERENCE_OFFSET).then_some(placed);
            }
            definition.format =
                definition::write_format(&definition.pads, &definition.non_plated_holes, &definition.artwork, &definition.rule_areas).into();
            definition.validate().map_err(error)?;
            let mapping = mapping.into_iter().map(|(pin, pads)| (pin, PadIds::from(pads))).collect();
            if let Some((_, part)) = owner {
                crate::library::parts::mapping::validate(&mapping, &unconnected, &part.definition, &definition).map_err(error)?;
            }
            let mut placed = board::Footprint::new(next, owner.map_or(0, |(component, _)| component), 0, local(footprint.at.position, false));
            placed.board_reference = (standalone || parts_unknown || footprint.board_only).then(|| footprint.reference.clone());
            placed.library = Some(library.clone());
            placed.definition.clone_from(&definition.id);
            placed.mapping = Some(mapping);
            placed.unconnected_pads = unconnected;
            placed.rotation = rotation;
            placed.bottom = bottom;
            if let Some((text, _)) = printed_reference {
                placed.reference_text = Some(text);
                placed.reference_offset = placed_reference_offset;
            }
            let key = definition.key();
            board.definitions.insert(key.clone(), Arc::new(definition));
            if let Err(why) = board.append(placed) {
                board.definitions.remove(&key);
                return Err(error(why.into()));
            }
            Ok(())
        })();
        match converted {
            Ok(()) => {}
            Err(error @ CommandError::CapExceeded(_)) => return Err(error),
            Err(error) => match saved.filter(|_| !owned) {
                Some((setup, silk, payloads, ids, report)) => {
                    board.setup = setup;
                    footprint_silk.truncate(silk);
                    if let Some(payloads) = payloads {
                        asset_payloads = payloads;
                    }
                    next = ids;
                    imported.report = report;
                    let reason = error.to_string();
                    let reason = reason.strip_prefix(&format!("KiCad footprint {}: ", footprint.reference)).unwrap_or(&reason);
                    imported.report.note(&format!("footprint {:?}: left out, as it holds only drawings and text: {reason}", footprint.reference));
                }
                None => refusals.add(error.to_string()),
            },
        }
    }
    // The reader can't tell whether a schematic part owns an unreadable drawings-only footprint,
    // so one whose reference a board-eligible part claims is refused like any owned footprint.
    for left_out in &source.left_out_footprints {
        let claimed =
            !standalone && !left_out.board_only && left_out.reference.as_deref().is_some_and(|reference| components.contains_key(reference));
        if claimed {
            refusals.add(left_out.reason.clone());
        } else {
            imported.report.note(&format!("footprint record {} left out, as it holds only drawings and text: {}", left_out.record, left_out.reason));
        }
    }
    // Parts whose footprints were refused, or that a refused schematic holds, can't be compared,
    // so nets wait until they import.
    if !standalone {
        if refusals.is_empty() && !parts_unknown {
            record(&mut refusals, verify_nets(&project, &terminals, &source_nets))?;
        } else {
            refusals.skip_check("connections between the board and the schematic");
        }
    }
    if let Err(reason) = board::padstack::validate_board(&board) {
        refusals.add(reason);
    }
    project.board = Arc::new(board);
    project.asset_payloads = Arc::new(asset_payloads);
    project.numeric_id_high_water = Some(next);
    let allow_open = project.board.definitions.values().any(|definition| !definition.outline_segments.is_empty());
    let mut record_ids = record_ids::RecordIds::new(project.id());
    let outlined = record(&mut refusals, outline::import(&mut project, &source.edges, allow_open, &mut record_ids, &mut imported.report))?;
    if outlined {
        record(&mut refusals, outline::classify_footprint_exteriors(&mut project))?;
    }
    pin_definitions(Arc::make_mut(&mut project.board))?;
    if outlined
        && source.footprints.iter().any(|footprint| !footprint.edges.is_empty())
        && let Some(view) = project.boards().next()
        && let Err(error) = view.profile_drawings()
    {
        imported.report.note(&error);
    }
    record(
        &mut refusals,
        silkscreen::import(
            &mut project,
            &source.silk_polygons,
            &footprint_silk,
            &source.silk_text,
            &source.silk_shapes,
            &mut record_ids,
            &mut imported.report,
        ),
    )?;
    let added = unused_lands::AddedLands::find(&source.footprints, &source.routes, &source.net_names, &copper);
    added.report(&copper, &mut imported.report);
    let routed = routing::import(
        &mut project,
        &copper,
        &source.routes,
        &source.net_names,
        &pad_nets,
        (!standalone && !parts_unknown).then_some(&source_nets),
        &mut imported.report,
        &mut refusals,
        source.refused_routes,
        &added,
        &mut record_ids,
        progress,
    );
    record(&mut refusals, routed)?;
    progress(super::Progress::Zones);
    let complete_keepouts = match zones::import_pour_keepouts(&mut project, &source.pour_keepouts, &copper, &mut imported.report) {
        Ok(count) => count,
        Err(error @ CommandError::CapExceeded(_)) => return Err(error),
        Err(error) => {
            refusals.add(error.to_string());
            0
        }
    };
    // Before the zones, whose refill is compared with KiCad's and keeps each class's clearance.
    if let Some(settings) = settings
        && refusals.is_empty()
        && !parts_unknown
    {
        let nets: BTreeMap<_, _> = source_nets
            .iter()
            .filter_map(|(net, terminals)| match net {
                SourceNet::Name(name) => Some((*name, terminal_anchor(&project, terminals.first()?)?)),
                SourceNet::Code(_) => None,
            })
            .collect();
        super::net_classes::import(&mut project, settings, Some(&nets), &mut imported.report)?;
    }
    if standalone {
        imported.report.add("standalone copper zones left out; tracks, arcs, vias and pad assignments retained", source.zones.len());
    } else if refusals.is_empty() && !parts_unknown {
        let zoned = zones::import(
            &mut project,
            &source.zones,
            &source.net_names,
            &copper,
            &source_nets,
            source.zone_record_count - complete_keepouts,
            &mut record_ids,
            &mut imported.report,
        );
        record(&mut refusals, zoned)?;
    } else if !source.zones.is_empty() {
        // Zone contacts are compared with the pads, routing and schematic parts, which aren't all
        // there.
        refusals.skip_check("copper zones");
    }
    for (note, count) in source.notes.iter() {
        imported.report.add(note, count);
    }
    // Nothing is returned while anything blocks, so no partly built board leaves this function.
    if !refusals.is_empty() {
        return Err(refusals.into_error(BOARD_REFUSED, &imported.report));
    }
    imported.report.note("other board drawings left out");
    imported.project = Arc::new(project);
    Ok(imported)
}

/// Give the imported definitions their library pin: a digest of every definition, including the
/// SHA-256 of each resolved model and image. Moving a placement, track or drawing keeps the pin;
/// changing a footprint or its model changes it. The definitions must be final, because the
/// pinned library name promises their content.
fn pin_definitions(board: &mut board::Board) -> Result<(), CommandError> {
    use sha2::{Digest, Sha256};
    let definitions: Vec<_> = board.definitions.values().collect();
    let content = serde_json::to_vec(&definitions).map_err(|error| CommandError::Unavailable(format!("imported footprint pin: {error}")))?;
    let digest = format!("{:x}", Sha256::digest(content));
    board.rename_library(&format!("kicad-{}", &digest[..32]));
    Ok(())
}

/// Record a board stage's refusal and go on, so the stages after it are checked too. `Ok(true)`
/// when the stage passed, `Ok(false)` when its reason was added to `refusals`. A size limit
/// stops the import and is returned.
fn record(refusals: &mut super::Refusals, result: Result<(), CommandError>) -> Result<bool, CommandError> {
    match result {
        Ok(()) => Ok(true),
        Err(error @ CommandError::CapExceeded(_)) => Err(error),
        Err(error) => {
            refusals.add(error.to_string());
            Ok(false)
        }
    }
}

/// Whether a footprint holds only drawings and text: no pads or holes, Board Outline items or
/// rule areas, and no drawing or field on a layer
/// [`is_copper_or_opening_layer`](source::is_copper_or_opening_layer) names. Leaving it out
/// changes no connection, copper, fabricated opening or board shape; only its printing goes.
/// The reader judges this from the source record ([`source::Footprint::drawings_only`]), so a
/// copper or mask drawing it couldn't read and left out still counts.
fn drawings_only(footprint: &source::Footprint) -> bool {
    footprint.drawings_only
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
enum SourceNet<'a> {
    Name(&'a str),
    Code(u32),
}

/// Whether two nets are the names KiCad gives the separate pads of one unconnected pin, such as
/// `unconnected-(J1-SHIELD-PadS1)` and `unconnected-(J1-SHIELD-PadS1)_2`. They differ only in the
/// trailing count, and carry no connection between the pads.
fn both_unconnected(a: SourceNet<'_>, b: SourceNet<'_>) -> bool {
    let pin = |net| {
        let SourceNet::Name(name) = net else { return None };
        let end = name.starts_with("unconnected-(").then(|| name.rfind(')')).flatten()? + 1;
        let count = &name[end..];
        let counted = count.strip_prefix('_').is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
        (count.is_empty() || counted).then(|| &name[..end])
    };
    pin(a).is_some_and(|name| pin(b) == Some(name))
}

/// Canonicalize legacy codes through the board table, keeping quoted names distinct.
fn source_net<'a>(net: Option<&'a PadNet>, names: &'a BTreeMap<u32, String>) -> Result<Option<SourceNet<'a>>, &'static str> {
    let (code, inline_name) = match net {
        None => return Ok(None),
        Some(PadNet::Name(name)) => return Ok((!name.is_empty()).then_some(SourceNet::Name(name))),
        Some(PadNet::Code(code)) => (*code, None),
        Some(PadNet::CodeAndName { code, name }) => (*code, Some(name.as_str()).filter(|name| !name.is_empty())),
    };
    if code == 0 {
        return Ok(None);
    }
    let table_name = names.get(&code).map(String::as_str).filter(|name| !name.is_empty());
    if let (Some(inline), Some(table)) = (inline_name, table_name)
        && inline != table
    {
        return Err("net name disagrees with its code in the board net table");
    }
    Ok(Some(table_name.or(inline_name).map_or(SourceNet::Code(code), SourceNet::Name)))
}

/// Address a verified imported pad's terminal in the project net registry.
fn terminal_anchor(project: &crate::Project, terminal: &TerminalRef) -> Option<crate::nets::Anchor> {
    Some(crate::nets::Anchor {
        kind: crate::nets::AnchorKind::Terminal,
        project: project.id(),
        scope: project.net_scope(),
        occurrence: uuid::Uuid::nil(),
        object: crate::schematic::wiring::parse_id(&terminal.part, "component-")?,
        terminal: terminal.terminal.clone(),
    })
}

/// Compare connected terminal sets independent of generated display names or numeric codes.
fn verify_nets(
    project: &crate::Project,
    terminals: &BTreeSet<TerminalRef>,
    source_nets: &BTreeMap<SourceNet<'_>, BTreeSet<TerminalRef>>,
) -> Result<(), CommandError> {
    let native = project.netlist().map_err(CommandError::InvalidParams)?;
    let native_groups: BTreeSet<BTreeSet<_>> = native
        .netlist
        .nets
        .into_iter()
        .map(|net| net.terminals.into_iter().filter(|terminal| terminals.contains(terminal)).collect::<BTreeSet<_>>())
        .filter(|group| group.len() > 1)
        .collect();
    let source_groups: BTreeSet<_> = source_nets.values().filter(|group| group.len() > 1).cloned().collect();
    if native_groups != source_groups {
        let first = source_groups.symmetric_difference(&native_groups).next().and_then(|group| group.first());
        let address = first
            .and_then(|terminal| {
                let id = crate::schematic::wiring::parse_id(&terminal.part, "component-")?;
                Some(format!(" near {} pad {}", project.components.get(&id)?.reference(), terminal.terminal))
            })
            .unwrap_or_default();
        return Err(CommandError::InvalidParams(format!("KiCad board and schematic disagree on connected terminals{address}")));
    }
    Ok(())
}

/// Copy mounting-side technical art through the same local transform as the pads.
///
/// A filled closed silkscreen shape stays filled footprint artwork, which the definition then
/// writes in format 23; it must pass the footprint fill check, so a self-crossing outline or one
/// beyond the polyline point limit returns `None`. Filled fabrication art also returns `None`, as
/// does anything on another layer or face; the caller tries other conversions or reports it.
fn convert_artwork(source: &source::Artwork, bottom: bool) -> Option<Artwork> {
    let (face, layer) = source.layer.split_once('.')?;
    if face != if bottom { "B" } else { "F" } {
        return None;
    }
    let purpose = match layer {
        "Fab" if source.filled => return None,
        "SilkS" => GraphicPurpose::Silkscreen,
        "Fab" => GraphicPurpose::Fabrication,
        "CrtYd" => GraphicPurpose::Courtyard,
        _ => return None,
    };
    let artwork = Artwork::new(purpose, convert_artwork_shape(source, bottom)?);
    if artwork.filled() {
        artwork.validate_fill().ok()?;
    } else {
        artwork.graphic.validate(definition::MAX_OFFSET_NM).ok()?;
    }
    Some(artwork)
}

/// A filled silkscreen polygon or rectangle of a footprint, as a board silkscreen polygon at its
/// placed position.
///
/// Footprint artwork holds only outlines, while board silkscreen drawings hold solid,
/// non-convex polygons with or without an outline stroke, which is how logo footprints are
/// drawn. `frame` is the placed footprint whose transform maps the canonical local frame to the
/// board, and `bottom` is its source mounting face. The polygon keeps its written face, and a
/// zero stroke means no outline. Returns `None` for anything else, which the caller converts
/// as ordinary footprint artwork.
fn filled_silk_on_board(source: &source::Artwork, frame: &board::Footprint, bottom: bool) -> Option<source::SilkPolygon> {
    let back = match source.layer.as_str() {
        "F.SilkS" => false,
        "B.SilkS" => true,
        _ => return None,
    };
    if !source.filled {
        return None;
    }
    let corners = match &source.shape {
        source::ArtworkShape::Polygon(points) => points.clone(),
        source::ArtworkShape::Rectangle(a, b) => {
            vec![*a, pcbcraft_kicad::Point { x_nm: b.x_nm, y_nm: a.y_nm }, *b, pcbcraft_kicad::Point { x_nm: a.x_nm, y_nm: b.y_nm }]
        }
        _ => return None,
    };
    let mut points: Vec<_> = corners
        .into_iter()
        .map(|point| {
            let placed = frame.point(local(point, bottom));
            pcbcraft_kicad::Point { x_nm: placed.x_nm, y_nm: placed.y_nm }
        })
        .collect();
    points.dedup();
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    Some(source::SilkPolygon { bottom: back, filled: true, stroke_nm: (source.stroke_nm > 0).then_some(source.stroke_nm), points })
}

/// Decode a parametric drawing in the canonical footprint-local frame.
fn convert_artwork_shape(source: &source::Artwork, bottom: bool) -> Option<Graphic> {
    use source::ArtworkShape;
    let at = |point| local(point, bottom);
    let geometry = match &source.shape {
        ArtworkShape::Line(a, b) => Geometry::Line { from: at(*a), to: at(*b) },
        ArtworkShape::Rectangle(a, b) => {
            let a = at(*a);
            let b = at(*b);
            Geometry::Rectangle {
                min: Point { x_nm: a.x_nm.min(b.x_nm), y_nm: a.y_nm.min(b.y_nm) },
                max: Point { x_nm: a.x_nm.max(b.x_nm), y_nm: a.y_nm.max(b.y_nm) },
            }
        }
        ArtworkShape::Circle(center, end) => {
            let center = at(*center);
            let end = at(*end);
            Geometry::Circle {
                center,
                radius_nm: ((end.x_nm as f64 - center.x_nm as f64).hypot(end.y_nm as f64 - center.y_nm as f64)).round() as i64,
            }
        }
        ArtworkShape::Arc(start, mid, end) => {
            let pair = |point| {
                let point = at(point);
                (point.x_nm, point.y_nm)
            };
            let ((x_nm, y_nm), radius_nm, start, sweep) = super::symbols::arc(pair(*start), pair(*mid), pair(*end), definition::MAX_OFFSET_NM)?;
            Geometry::Arc { center: Point { x_nm, y_nm }, radius_nm, start_degrees: start as i16, sweep_degrees: sweep as i16 }
        }
        ArtworkShape::Polygon(points) => Geometry::Polyline { points: points.iter().copied().map(at).collect(), closed: true },
        ArtworkShape::Text(_) | ArtworkShape::Dimension(_) => return None,
    };
    Some(Graphic { geometry, stroke_nm: source.stroke_nm, fill: if source.filled { Fill::Solid } else { Fill::None } })
}

/// Record model provenance in its own coordinate frame for a later explicit asset binding.
fn convert_body_model(source: &source::assets::BodyModel) -> board::footprint_assets::BodyModel {
    use crate::library::parts::PointNm;
    use board::footprint_assets::{Axes, BodyModel};
    let axes = |[x, y, z]: [u32; 3]| Axes { x, y, z };
    BodyModel {
        asset: None,
        source_path: Some(source.path.clone()),
        offset: source.offset_nm.map(|[x_nm, y_nm, z_nm]| PointNm { x_nm, y_nm, z_nm }),
        rotation_mdeg: source.rotation_mdeg.map(axes),
        scale_ppm: source.scale_ppm.map(axes),
        opacity_ppm: source.opacity_ppm,
        visible: source.visible,
    }
}

/// Some placed footprint records in KiCad, including dimensions and zones, use board coordinates.
fn board_to_footprint(point: pcbcraft_kicad::Point, origin: pcbcraft_kicad::Point, rotation: u16, bottom: bool) -> Point {
    let (x_nm, y_nm) = board::rotate(point.x_nm - origin.x_nm, point.y_nm - origin.y_nm, (360 - rotation) % 360);
    Point { x_nm: if bottom { -x_nm } else { x_nm }, y_nm }
}

/// Resolve the written board layers against the footprint's source mounting face.
fn convert_footprint_keepouts(
    footprint: &source::Footprint,
    rotation: u16,
    bottom: bool,
    copper: &[String],
    report: &mut super::Report,
) -> Vec<board::footprint_rule_area::RuleArea> {
    use board::{
        footprint_rule_area::{self, Restriction, RuleArea},
        zones::MAX_TOTAL_POINTS,
    };
    let last = copper.len() - 1;
    let select = |index| match if bottom { last - index } else { index } {
        0 => CopperSelector::Mounting,
        relative if relative == last => CopperSelector::Opposite,
        relative => CopperSelector::Inner { index: relative as u8 },
    };
    let at = |point| board_to_footprint(point, footprint.at.position, rotation, bottom);
    let mut result = Vec::new();
    let mut points = 0;
    for (index, source) in footprint.pour_keepouts.iter().enumerate() {
        let reject = |report: &mut super::Report, why| report.note(&format!("{}: {why}; copper pour keepout left out", source.label));
        let mut layers = BTreeSet::new();
        let known_layers = source.layers.iter().all(|name| {
            match name.as_str() {
                "*.Cu" => layers.extend((0..copper.len()).map(select)),
                "F&B.Cu" => layers.extend([select(0), select(last)]),
                name => {
                    let Some(index) = copper.iter().position(|layer| layer == name) else { return false };
                    layers.insert(select(index));
                }
            }
            true
        });
        if !known_layers {
            reject(report, "unknown or non-copper layer");
            continue;
        };
        let mut holes = source.holes.iter().map(|ring| ring.iter().copied().map(at).collect()).collect();
        zones::note_negligible_holes(&source.label, &mut holes, report);
        let area = RuleArea {
            id: format!("rule-area-{}", index + 1),
            name: source.name.clone(),
            boundary: source.points.iter().copied().map(at).collect(),
            holes,
            layers: layers.into_iter().collect(),
            disallow: [
                source.pours.then_some(Restriction::Pours),
                source.tracks.then_some(Restriction::Tracks),
                source.vias.then_some(Restriction::Vias),
                source.pads.then_some(Restriction::Pads),
                source.footprints.then_some(Restriction::Footprints),
            ]
            .into_iter()
            .flatten()
            .collect(),
            allow_pad_nets: Vec::new(),
        };
        let area_points = footprint_rule_area::point_count(&area);
        if points + area_points > MAX_TOTAL_POINTS {
            reject(report, "native footprint rule area capacity reached");
            continue;
        }
        if let Err(why) = footprint_rule_area::validate(std::slice::from_ref(&area)) {
            report.note(&format!("{}: {why}; copper pour keepout left out", source.label));
            continue;
        }
        if !source.unsupported_rules.is_empty() {
            report.note(&format!("{}: additional keepout restrictions left out ({})", source.label, source.unsupported_rules.join(", ")));
        }
        points += area_points;
        result.push(area);
    }
    result
}

/// Keep the source-local policy so editing a footprint still changes inherited pad behavior.
fn convert_pad_process(source: source::PadProcess, bottom: bool, version: u32) -> Option<board::pad_process::Process> {
    use board::pad_process::{Connection, Process};
    let zone_connection = match source.connection {
        Some(0) => Some(Connection::None),
        Some(1) => Some(Connection::Thermal),
        Some(2) => Some(Connection::Solid),
        Some(3) => Some(Connection::ThermalThroughHole),
        _ => None,
    };
    let process = Process {
        clearance_nm: source.clearance_nm.filter(|&value| process::has_explicit_zero(version) || value != 0),
        zone_connection,
        thermal_gap_nm: source.gap_nm,
        thermal_spoke_width_nm: source.spoke_width_nm,
        thermal_spoke_angle_mdeg: source.spoke_angle_mdeg.map(|angle| if bottom { (360_000 - angle) % 360_000 } else { angle }),
        ..Process::default()
    };
    (process != Process::default()).then_some(process)
}

/// Widen each declared tie to the pads of every copper island in `contacts` that joins all of its
/// pads and touches no other tie. A tie stays as declared when the wider one would pass the native
/// limit of 128 pads or share a pad with another tie. The order of `contacts` does not matter.
fn widen_ties<'a>(ties: &mut [board::pad_groups::Group], contacts: impl Iterator<Item = &'a BTreeSet<&'a str>>) {
    let mut wider: Vec<BTreeSet<&str>> = vec![BTreeSet::new(); ties.len()];
    for contacts in contacts {
        let mut touched = (0..ties.len()).filter(|&index| ties[index].pads.iter().any(|pad| contacts.contains(pad.as_str())));
        if let (Some(index), None) = (touched.next(), touched.next())
            && ties[index].pads.iter().all(|pad| contacts.contains(pad.as_str()))
        {
            wider[index].extend(contacts);
        }
    }
    let allowed: Vec<_> = (0..ties.len())
        .map(|index| {
            (ties[index].pads.len() + 1..=128).contains(&wider[index].len())
                && (0..ties.len()).all(|other| {
                    other == index
                        || (wider[index].is_disjoint(&wider[other]) && !ties[other].pads.iter().any(|pad| wider[index].contains(pad.as_str())))
                })
        })
        .collect();
    for ((tie, pads), allowed) in ties.iter_mut().zip(wider).zip(allowed) {
        if allowed {
            tie.pads = pads.into_iter().map(str::to_owned).collect();
        }
    }
}

/// Resolve same-face artwork islands before assigning their geometry to a pad or tie.
/// Copper that joins every pad of one declared tie and also reaches pads outside all ties widens
/// that tie, since leaving the copper out would open the connection on the finished board. Every
/// such shape is measured against the declared ties, so the drawing order does not matter. The
/// result holds the kept artwork, the footprint's ties and the number of shapes left out.
fn convert_copper_artwork(
    sources: Vec<&source::Artwork>,
    definition: &FootprintDefinition,
    bottom: bool,
) -> (Vec<board::user_artwork::Artwork>, Vec<board::pad_groups::Group>, usize) {
    use board::{
        geometry::Contour,
        user_artwork::{self, Artwork, CopperOwner, LayerRef, LocalSide},
    };

    let count = sources.len();
    let mut shapes: Vec<_> = sources
        .into_iter()
        .filter_map(|source| {
            let side = if (source.layer == "B.Cu") == bottom { LocalSide::Mounting } else { LocalSide::Opposite };
            let shape = convert_artwork_shape(source, bottom)?;
            let mut points = user_artwork::copper_outline(&shape)?;
            if points.first() == points.last() {
                points.pop();
            }
            let item = Artwork::Shape { layer: LayerRef::Copper { side, owner: CopperOwner::Pad { number: String::new() } }, shape };
            item.validate().ok()?;
            Some(Some((side, Contour::polygon(points.into(), 0), item)))
        })
        .collect();

    let mut ties = definition.net_ties.clone();
    let mut groups = Vec::new();
    for first in 0..shapes.len() {
        let Some((side, contour, item)) = shapes[first].take() else { continue };
        let mut group = vec![(contour, item)];
        let mut current = 0;
        let mut contacts = BTreeSet::new();
        while current < group.len() {
            let contour = &group[current].0;
            contacts.extend(board::pad_groups::face_land_contacts(definition, side, contour));
            let linked: Vec<_> = shapes
                .iter_mut()
                .filter_map(|shape| {
                    let (other_side, other, _) = shape.as_ref()?;
                    (*other_side == side && contour.touches(other)).then(|| shape.take()).flatten().map(|(_, outline, item)| (outline, item))
                })
                .collect();
            group.extend(linked);
            current += 1;
        }
        if !contacts.is_empty() {
            groups.push((side, group, contacts));
        }
    }
    widen_ties(&mut ties, groups.iter().map(|(_, _, contacts)| contacts));

    let mut retained = Vec::new();
    for (side, group, contacts) in groups {
        let owner = if let Some(tie) = ties.iter().find(|tie| contacts.iter().all(|pad| tie.pads.iter().any(|id| id == pad))) {
            CopperOwner::NetTie { id: tie.id.clone() }
        } else if contacts.len() == 1 {
            let number = contacts.into_iter().next().unwrap_or_default();
            let land = definition.pads.iter().find(|pad| pad.number == number).and_then(|pad| board::pad_groups::face_land(pad, side));
            let Some(land) = land else { continue };
            let mut material = Vec::with_capacity(group.len() + 1);
            let base = land.contour().planar_region(|p| [p.x_nm, p.y_nm], 0);
            let Ok(base) = base else { continue };
            material.push(base);
            let outlines = group.iter().map(|(contour, _)| contour.planar_region(|p| [p.x_nm, p.y_nm], 0)).collect::<Result<Vec<_>, _>>();
            let Ok(outlines) = outlines else { continue };
            material.extend(outlines);
            if !pcbcraft_geometry::planar::Regions::union_all(&material).is_ok_and(|union| union.region_count() == 1) {
                continue;
            }
            CopperOwner::Pad { number: number.to_owned() }
        } else {
            continue;
        };
        retained.extend(group.into_iter().filter_map(|(_, item)| {
            let Artwork::Shape { shape, .. } = item else { return None };
            Some(Artwork::Shape { layer: LayerRef::Copper { side, owner: owner.clone() }, shape })
        }));
    }
    let omitted = count - retained.len();
    (retained, ties, omitted)
}

/// Decode sided technical artwork in the footprint's mounting frame.
fn convert_technical_artwork(
    source: &source::Artwork,
    origin: pcbcraft_kicad::Point,
    rotation: u16,
    bottom: bool,
) -> Option<board::user_artwork::Artwork> {
    use board::user_artwork::{LayerRef, LocalSide, TechnicalPurpose};
    let (face, kind) = source.layer.split_once('.')?;
    if !matches!(face, "F" | "B") {
        return None;
    }
    let purpose = match kind {
        "Mask" => TechnicalPurpose::Mask,
        "Paste" => TechnicalPurpose::Paste,
        "Fab" => TechnicalPurpose::Fabrication,
        "Adhes" | "Adhesive" => TechnicalPurpose::Adhesive,
        _ => return None,
    };
    let side = if (face == "B") == bottom { LocalSide::Mounting } else { LocalSide::Opposite };
    convert_layer_artwork(source, LayerRef::Technical { purpose, side }, origin, rotation, bottom)
}

/// Convert a filled mask, paste or adhesive polygon with more corners than one
/// native drawing holds. Its pieces cover the source shape exactly, so an opening drawn over a
/// pad stays open. Returns `None` for any other artwork, or when a piece can't be converted.
fn convert_detailed_artwork(
    source: &source::Artwork,
    origin: pcbcraft_kicad::Point,
    rotation: u16,
    bottom: bool,
) -> Option<Vec<board::user_artwork::Artwork>> {
    let source::ArtworkShape::Polygon(points) = &source.shape else { return None };
    if !source.filled || !(65..=MAX_DETAILED_ARTWORK_POINTS).contains(&points.len()) {
        return None;
    }
    let mut points: Vec<_> = points.iter().copied().map(compound::point).collect();
    points.dedup();
    while points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    let pieces = compound::split_polygon(points).ok()?;
    let convert = |points: Vec<Point>| {
        let points = points.into_iter().map(|p| pcbcraft_kicad::Point { x_nm: p.x_nm, y_nm: p.y_nm }).collect();
        let piece = source::Artwork { shape: source::ArtworkShape::Polygon(points), ..source.clone() };
        convert_technical_artwork(&piece, origin, rotation, bottom)
    };
    pieces.into_iter().map(convert).collect()
}

/// Insert the pieces of each split drawing at its index in `artwork`, which keeps the file order.
/// Every drawing that takes one entry must already be in `artwork`, and `copper` is the number of
/// copper drawings to be added afterwards, so the pieces only use entries nothing else needs.
/// `detailed` is in file order. A drawing whose pieces don't all fit is left out whole, and the
/// number of those is returned.
fn place_detailed_artwork(
    artwork: &mut Vec<board::user_artwork::Artwork>,
    detailed: Vec<(usize, Vec<board::user_artwork::Artwork>)>,
    copper: usize,
) -> usize {
    let mut free = board::user_artwork::MAX_ARTWORK.saturating_sub(artwork.len() + copper);
    let mut omitted = 0;
    let mut single = std::mem::take(artwork).into_iter();
    let mut taken = 0;
    for (index, pieces) in detailed {
        artwork.extend(single.by_ref().take(index - taken));
        taken = index;
        if pieces.len() <= free {
            free -= pieces.len();
            artwork.extend(pieces);
        } else {
            omitted += 1;
        }
    }
    artwork.extend(single);
    omitted
}

/// Give legacy and current names of the same KiCad user layer one stable identity.
fn canonical_user_layer_name(name: &str) -> &str {
    match name {
        "Dwgs.User" | "User.Drawings" => "User Drawings",
        "Cmts.User" | "User.Comments" => "User Comments",
        "Eco1.User" | "User.Eco1" => "User ECO 1",
        "Eco2.User" | "User.Eco2" => "User ECO 2",
        name => name,
    }
}

/// Preserve written names across placements while giving layer IDs a canonical source key.
fn imported_user_layer_names<'a>(
    footprints: &'a [source::Footprint],
    aliases: &'a BTreeMap<String, String>,
    existing: &[board::setup::Layer],
    report: &mut super::Report,
) -> BTreeMap<&'a str, &'a str> {
    let used = footprints
        .iter()
        .flat_map(|footprint| footprint.artwork.iter().chain(footprint.fields.iter().filter_map(|field| field.artwork.as_ref())))
        .map(|artwork| artwork.layer.as_str())
        .filter(|name| source::is_user_artwork_layer(name))
        .map(canonical_user_layer_name)
        .collect::<BTreeSet<_>>();
    let mut taken: BTreeSet<_> = existing.iter().map(|layer| layer.name.to_lowercase()).collect();
    let mut names = BTreeMap::new();
    let skipped = |report: &mut super::Report, layer: &str, alias: &str| {
        report.note(&format!("user layer {layer:?}: the custom name {alias:?} is invalid or duplicates another layer name"));
    };
    for (layer, alias) in aliases {
        let canonical = canonical_user_layer_name(layer);
        if !used.contains(canonical) || alias == canonical {
            continue;
        }
        if alias.trim() != alias
            || alias.chars().count() > 64
            || alias.chars().any(char::is_control)
            || names.contains_key(canonical)
            || !taken.insert(alias.to_lowercase())
        {
            skipped(report, layer, alias);
        } else {
            names.insert(canonical, alias.as_str());
        }
    }
    // A rejected alias puts its canonical name back into use. Recheck the remaining
    // aliases so each canonical fallback stays unambiguous.
    loop {
        let previous = names.len();
        let fallback: BTreeSet<_> = used.iter().filter(|name| !names.contains_key(**name)).map(|name| name.to_lowercase()).collect();
        names.retain(|layer, alias| {
            let available = !fallback.contains(&alias.to_lowercase());
            if !available {
                skipped(report, layer, alias);
            }
            available
        });
        if names.len() == previous {
            break;
        }
    }
    names
}

/// Preserve literal user-layer lettering and shared outline geometry under a stable local layer ID.
fn convert_user_artwork(
    source: &source::Artwork,
    origin: pcbcraft_kicad::Point,
    rotation: u16,
    bottom: bool,
    private: bool,
    names: &BTreeMap<&str, &str>,
) -> Option<(board::user_artwork::Layer, board::user_artwork::Artwork)> {
    use board::user_artwork as user;
    let canonical = canonical_user_layer_name(&source.layer);
    let name = names.get(canonical).copied().unwrap_or(canonical);
    let id = canonical.to_ascii_lowercase().replace([' ', '.'], "-");
    let address = user::LayerRef::User { id: id.clone() };
    let layer = user::Layer { id, name: name.into(), visibility: if private { user::Visibility::FootprintOnly } else { user::Visibility::Board } };
    let item = convert_layer_artwork(source, address, origin, rotation, bottom)?;
    Some((layer, item))
}

/// Reuse the same text and dimension transforms for user and fabrication layers.
fn convert_layer_artwork(
    source: &source::Artwork,
    address: board::user_artwork::LayerRef,
    origin: pcbcraft_kicad::Point,
    rotation: u16,
    bottom: bool,
) -> Option<board::user_artwork::Artwork> {
    use board::user_artwork as user;
    let item = match &source.shape {
        source::ArtworkShape::Text(text) => user::Artwork::Text {
            layer: address,
            text: user::Text {
                at: local(text.at, bottom),
                content: match text.content.as_str() {
                    "${REFERENCE}" => user::Content::Reference,
                    "${VALUE}" => user::Content::Value,
                    value => user::Content::Literal { value: value.to_owned() },
                },
                style: footprint_text_style(text, rotation, bottom),
            },
        },
        source::ArtworkShape::Dimension(dimension) => {
            user::Artwork::Dimension(Box::new(convert_dimension(dimension, address, origin, rotation, bottom)?))
        }
        _ => user::Artwork::Shape { layer: address, shape: convert_artwork_shape(source, bottom)? },
    };
    item.validate().ok()?;
    Some(item)
}

/// Convert a mounting-face reference to editable native print settings.
/// Unsupported glyph stretch, reflection or fractional rotation is reported by the caller.
fn convert_printed_reference(
    artwork: &source::Artwork,
    visible: bool,
    definition: &FootprintDefinition,
    rotation: u16,
    bottom: bool,
    settings: board::silkscreen::Settings,
) -> Option<(board::reference::Text, Point)> {
    let source::ArtworkShape::Text(text) = &artwork.shape else { return None };
    if artwork.layer != if bottom { "B.SilkS" } else { "F.SilkS" } || text.width_nm != text.height_nm || text.mirrored != bottom {
        return None;
    }
    let style = footprint_text_style(text, rotation, bottom);
    let appearance = board::reference::Text {
        size: Some(board::reference::Size { height_nm: text.height_nm, stroke_width_nm: text.thickness_nm }),
        rotation: Some(degrees(style.rotation_mdeg as i32).ok()?),
        align: style.horizontal,
        visible: Some(visible),
        ..Default::default()
    };
    appearance.validate().ok()?;
    let offset = definition.reference_offset_for_ink(&text.content, settings, &appearance, local(text.at, bottom), style.vertical?)?;
    Some((appearance, offset))
}

/// Convert the source's written text style to footprint-local rotation and reflection.
fn footprint_text_style(text: &pcbcraft_kicad::board::SilkText, rotation: u16, bottom: bool) -> board::user_artwork::TextStyle {
    use crate::schematic::TextAlign;
    use board::drawing::VerticalAlign;
    let rotation_mdeg = (text.rotation_mdeg + 360_000 - u32::from(rotation) * 1_000) % 360_000;
    board::user_artwork::TextStyle {
        width_nm: text.width_nm,
        height_nm: text.height_nm,
        stroke_nm: text.thickness_nm,
        rotation_mdeg: if bottom { (360_000 - rotation_mdeg) % 360_000 } else { rotation_mdeg },
        horizontal: Some(match text.horizontal {
            -1 => TextAlign::Start,
            1 => TextAlign::End,
            _ => TextAlign::Middle,
        }),
        vertical: Some(match text.vertical {
            -1 => VerticalAlign::Top,
            1 => VerticalAlign::Bottom,
            _ => VerticalAlign::Middle,
        }),
        mirrored: text.mirrored ^ bottom,
    }
}

/// Resolve the absolute handles written inside placed KiCad footprints into local anchors.
fn convert_dimension(
    source: &source::dimension::Dimension,
    layer: board::user_artwork::LayerRef,
    origin: pcbcraft_kicad::Point,
    rotation: u16,
    bottom: bool,
) -> Option<board::user_artwork::DimensionNote> {
    use board::user_artwork::{Axis, Dimension, DimensionNote, DimensionUnits, TextStyle};
    use source::dimension::Kind;
    let inverse = (360 - rotation) % 360;
    let reflect = |x: i64| if bottom { -x } else { x };
    let at = |point| board_to_footprint(point, origin, rotation, bottom);
    let [from, to] = source.anchors.map(at);
    let distance = ((to.x_nm - from.x_nm) as f64).hypot((to.y_nm - from.y_nm) as f64);
    let dimension = match source.kind {
        Kind::Aligned { offset_nm } => Dimension::Aligned { from, to, offset_nm: reflect(offset_nm) },
        Kind::Orthogonal { vertical, offset_nm } => {
            if !rotation.is_multiple_of(90) {
                return None;
            }
            let (dx, dy) = if vertical { (offset_nm, 0) } else { (0, offset_nm) };
            let (dx, dy) = board::rotate(dx, dy, inverse);
            if vertical ^ !rotation.is_multiple_of(180) {
                Dimension::Orthogonal { from, to, axis: Axis::Vertical, offset_nm: reflect(dx) }
            } else {
                Dimension::Orthogonal { from, to, axis: Axis::Horizontal, offset_nm: dy }
            }
        }
        Kind::Radial { leader_length_nm } => {
            if distance == 0. {
                return None;
            }
            let scale = leader_length_nm as f64 / distance;
            let leader_end = Point {
                x_nm: to.x_nm + ((to.x_nm - from.x_nm) as f64 * scale).round() as i64,
                y_nm: to.y_nm + ((to.y_nm - from.y_nm) as f64 * scale).round() as i64,
            };
            Dimension::Radial { center: from, end: to, leader_end }
        }
        Kind::Leader => Dimension::Leader { from, to, label: source.text.as_ref()?.content.clone() },
        Kind::Center => Dimension::Center { at: from, size_nm: (distance * 2.).round() as i64 },
    };
    let mut style = source.text.as_ref().map_or(
        TextStyle {
            height_nm: 1_000_000,
            width_nm: 800_000,
            stroke_nm: source.stroke_nm,
            rotation_mdeg: 0,
            horizontal: None,
            vertical: None,
            mirrored: false,
        },
        |text| footprint_text_style(text, rotation, bottom),
    );
    // Separate font and dimension-line weights are reported by the reader as a presentation conversion.
    style.stroke_nm = source.stroke_nm;
    let units = match source.units {
        Some(0) => Some(DimensionUnits::Inch),
        Some(1) => Some(DimensionUnits::Mil),
        Some(2) => Some(DimensionUnits::Mm),
        Some(3) | None => None,
        Some(_) => return None,
    };
    Some(DimensionNote {
        layer,
        dimension,
        style: Some(style),
        units,
        precision: source.precision,
        prefix: source.prefix.clone(),
        suffix: source.suffix.clone(),
        override_text: source.override_text.clone(),
        label_at: source.text.as_ref().map(|text| at(text.at)),
    })
}

/// Bind board-visible artwork to the shared user layer while retaining private layers locally.
fn bind_user_layer(
    definition: &mut FootprintDefinition,
    board: &mut board::Board,
    target: uuid::Uuid,
    layer: board::user_artwork::Layer,
) -> Result<(), CommandError> {
    if layer.visibility == board::user_artwork::Visibility::Board
        && let Some(setup) = board.setup.as_mut()
    {
        let uuid = board::user_artwork::board_layer_id(target, &layer);
        if !setup.layers().iter().any(|existing| {
            existing.id == uuid || (existing.purpose == board::setup::LayerPurpose::User && existing.name.eq_ignore_ascii_case(&layer.name))
        }) {
            *setup = setup.with_technical_layer_id(uuid, layer.name.clone(), board::setup::LayerPurpose::User, None)?;
        }
    }
    if !definition.user_layers.iter().any(|existing| existing.id == layer.id) {
        definition.user_layers.push(layer);
    }
    Ok(())
}

/// Undo KiCad's already-flipped local coordinates for native mirror-on-placement.
fn local(point: pcbcraft_kicad::Point, bottom: bool) -> Point {
    Point { x_nm: if bottom { -point.x_nm } else { point.x_nm }, y_nm: point.y_nm }
}

/// Native placed footprints and copper lands require whole degrees.
fn degrees(angle: i32) -> Result<u16, &'static str> {
    if angle % 1_000 != 0 {
        return Err("fractional-degree rotation exceeds native placement precision");
    }
    Ok((angle.rem_euclid(360_000) / 1_000) as u16)
}

/// A circular primitive can become a native offset land when it includes the entire anchor.
fn custom_circle_offset(circle: source::custom::CircleLand, [width, height]: [i64; 2], rotation: u16, bottom: bool) -> Result<Point, String> {
    let diameter = i128::from(circle.diameter_nm);
    let x = i128::from(circle.center.x_nm) * 2;
    let y = i128::from(circle.center.y_nm) * 2;
    let contained = match circle.anchor {
        source::custom::Anchor::Circle => {
            let available = diameter - i128::from(width);
            width == height && available >= 0 && x * x + y * y <= available * available
        }
        source::custom::Anchor::Rectangle => {
            let x = x.abs() + i128::from(width);
            let y = y.abs() + i128::from(height);
            x * x + y * y <= diameter * diameter
        }
    };
    if !contained {
        return Err("the custom pad anchor is not fully covered by its circle".into());
    }
    let y = if bottom { -circle.center.y_nm } else { circle.center.y_nm };
    let (x_nm, y_nm) = board::rotate(circle.center.x_nm, y, rotation);
    Ok(Point { x_nm, y_nm })
}

/// Apply an offset to an explicit shape. Omission and inherited geometry remain unchanged.
fn offset_opening(opening: Option<LayerFeature>, offset: Point) -> Option<LayerFeature> {
    opening.map(|feature| match feature {
        LayerFeature::Shape { mut land } => {
            land.offset = offset;
            LayerFeature::Shape { land }
        }
        omitted => omitted,
    })
}

/// Whether a custom pad's outline, centered on its anchor, already holds the whole anchor.
fn anchor_covered(contour: &board::geometry::Contour, anchor: source::custom::Anchor, [width, height]: [i64; 2]) -> bool {
    match anchor {
        source::custom::Anchor::Circle => width == height && contour.boundary_margin_nm(ZERO) >= width as f64 / 2.,
        // Test an enclosing integer rectangle when a half-width falls between nanometres.
        source::custom::Anchor::Rectangle => contour.encloses_centered_rectangle((width + 1) / 2, (height + 1) / 2),
    }
}

/// Convert copper, the finished hole, and process clearances in the same pad frame.
/// Use a native simple land when it preserves the full outline, or a native compound land
/// for supported primitives that need to retain their anchor. Reject copper or aperture geometry
/// that cannot be preserved on its source layers or within the native geometry limits.
fn convert_pad(
    pad: &source::Pad,
    number: String,
    center: Point,
    angle: i32,
    bottom: bool,
    copper: &[String],
    (mut clearances, version): (process::Clearances, u32),
) -> Result<RectPad, String> {
    let rotation = degrees(if bottom { 180_000 - angle } else { angle })?;
    let circle = pad
        .custom
        .as_ref()
        .and_then(source::custom::Geometry::circle_land)
        .filter(|circle| custom_circle_offset(*circle, pad.size_nm, rotation, bottom).is_ok());
    let mut polygon = pad.custom.as_ref().and_then(source::custom::Geometry::polygon_land);
    let mut analytic = None;
    // A simple outline with more corners than a native polygon holds, or a stroked concave one,
    // is kept as compound copper.
    if let Some(land) = polygon.as_ref().filter(|land| land.additional.is_empty()) {
        let points: Vec<_> = land.points.iter().map(|p| Point { x_nm: p.x_nm, y_nm: p.y_nm }).collect();
        if !PadShape::valid_polygon(&points, land.stroke_nm) && board::geometry::polygon::simple(&points) {
            if pad.kind != PadKind::Surface || pad.padstack.is_some() {
                return Err("custom polygon requires a surface anchor and one shared land".into());
            }
            let mut custom = pad.custom.clone().ok_or("missing compound source")?;
            // The reader keeps hull clearance only for a convex outline, which is its own hull once
            // it also holds the anchor.
            let contour = board::geometry::Contour::polygon(points.into(), land.stroke_nm);
            if custom.clearance == source::custom::Clearance::ConvexHull && anchor_covered(&contour, custom.anchor, pad.size_nm) {
                custom.clearance = source::custom::Clearance::Outline;
            }
            analytic = Some(compound::native_pad(&custom)?);
            polygon = None;
        }
    }
    let straight_outline = polygon.as_ref().filter(|land| !land.additional.is_empty()).map(|land| compound::straight_outline(land, pad.size_nm));
    if straight_outline.as_ref().is_some_and(Result::is_err) {
        analytic = Some(compound::native_pad(pad.custom.as_ref().ok_or("missing compound source")?)?);
        polygon = None;
    }
    if let Some(custom) = pad.custom.as_ref().filter(|_| polygon.is_none() && circle.is_none() && analytic.is_none()) {
        if pad.kind != PadKind::Surface || pad.padstack.is_some() {
            return Err("mixed custom pad geometry requires a surface anchor and one shared land".into());
        }
        match compound::mixed_outline(custom, pad.size_nm) {
            Ok(outline) => polygon = Some(outline),
            Err(_) => analytic = Some(compound::native_pad(custom)?),
        }
    }
    if pad.altered_shape && polygon.is_none() && circle.is_none() && analytic.is_none() && pad.straight_corners.is_none() {
        return Err("custom primitives or altered pad corners are unsupported".into());
    }
    if pad.custom.is_some() {
        clearances.clamp_custom_mask(pad.size_nm);
    }
    let mut offset = ZERO;
    let base = if let Some(circle) = circle {
        if pad.padstack.is_some() {
            return Err("a custom circle cannot have explicit source pad-stack overrides".into());
        }
        offset = custom_circle_offset(circle, pad.size_nm, rotation, bottom)?;
        land("circle", [circle.diameter_nm; 2], None, rotation)?
    } else if let Some(geometry) = analytic {
        native_compound_land(geometry, pad.size_nm, rotation, bottom)?
    } else if let Some(polygon) = &polygon {
        if pad.kind != PadKind::Surface || pad.padstack.is_some() {
            return Err("custom polygon requires a surface anchor and one shared land".into());
        }
        let points = if polygon.additional.is_empty() {
            polygon.points.iter().map(|p| Point { x_nm: p.x_nm, y_nm: p.y_nm }).collect()
        } else {
            straight_outline.ok_or("missing compound contour")??
        };
        let points: std::sync::Arc<[_]> = points.into_iter().map(|p| Point { x_nm: p.x_nm, y_nm: if bottom { -p.y_nm } else { p.y_nm } }).collect();
        if !PadShape::valid_polygon(&points, polygon.stroke_nm) {
            return Err("custom pad outline must be simple, and a concave outline must have zero stroke".into());
        }
        let contour = crate::board::geometry::Contour::polygon(points.clone(), polygon.stroke_nm);
        if anchor_covered(&contour, polygon.anchor, pad.size_nm) {
            polygon_land(points, polygon.stroke_nm, rotation)
        } else if polygon.anchor == source::custom::Anchor::Circle {
            let source = pad.custom.as_ref().ok_or("missing compound source")?;
            let geometry = compound::native_pad(source)?;
            native_compound_land(geometry, pad.size_nm, rotation, bottom)?
        } else {
            return Err("the rectangular custom pad anchor is not fully covered by its polygon".into());
        }
    } else if pad.straight_corners == Some(source::StraightCorners::Trapezoid { delta_nm: [0, 0] }) {
        land("rect", pad.size_nm, None, rotation)?
    } else if let Some(corners) = pad.straight_corners {
        if pad.padstack.is_some() {
            return Err("altered outlines with explicit per-layer pad stacks are unsupported".into());
        }
        if pad.drill.is_some_and(|drill| drill.oval) && !matches!(corners, source::StraightCorners::ChamferedRounded { .. }) {
            straight_corner_land(corners, pad.size_nm, rotation, bottom)?
        } else {
            match modified_corner_land(corners, pad.size_nm, rotation, bottom) {
                Err(_) if matches!(corners, source::StraightCorners::Chamfered { .. }) => {
                    straight_corner_land(corners, pad.size_nm, rotation, bottom)?
                }
                other => other?,
            }
        }
    } else {
        land(&pad.shape, pad.size_nm, pad.roundrect_ratio, rotation)?
    };
    let plated = pad.kind == PadKind::Plated;
    let mounting = if bottom { "B.Cu" } else { "F.Cu" };
    let opposite = if bottom { "F.Cu" } else { "B.Cu" };
    let has_layer = |layer: &str, wildcard: &str| pad.layers.iter().any(|name| name == layer || name == wildcard);
    if !plated && pad.layers.iter().any(|name| name.ends_with(".Cu") && name != mounting) {
        return Err("surface copper is on a layer other than its mounting face".into());
    }
    let (drill_nm, plated_slot) = match pad.drill {
        None => (None, None),
        Some(drill) if drill.offset.x_nm != 0 || drill.offset.y_nm != 0 => return Err("offset drills are not supported by this converter".into()),
        Some(drill) if drill.oval => {
            let [x, y] = drill.size_nm;
            let angle = (u32::from(rotation) * 1_000 + if x < y { 90_000 } else { 0 }) % 360_000;
            (None, Some(PlatedSlot::new(x.min(y), x.max(y), angle).map_err(|e| e.to_string())?))
        }
        Some(drill) => (Some(drill.size_nm[0]), None),
    };
    let mut stack = PadStack::default();
    let mut resolved_lands = BTreeMap::new();
    if let Some(source) = &pad.padstack {
        for entry in &source.layers {
            let geometry = land(&entry.shape, entry.size_nm, entry.roundrect_ratio, rotation)?;
            let layers = match entry.layer.as_str() {
                "Inner" if source.mode == "front_inner_back" => &copper[1..copper.len() - 1],
                layer => {
                    std::slice::from_ref(copper.iter().find(|name| *name == layer).ok_or_else(|| format!("unsupported pad-stack layer {layer}"))?)
                }
            };
            for layer in layers {
                if resolved_lands.insert(layer.as_str(), geometry.clone()).is_some() {
                    return Err(format!("overlapping pad-stack geometry on {layer}"));
                }
            }
        }
    }
    let sides = if plated { copper.iter().map(String::as_str).collect::<Vec<_>>() } else { vec![mounting] };
    for (index, layer) in sides.iter().copied().enumerate() {
        let relative = if bottom && plated { sides.len() - index - 1 } else { index };
        let selector = if relative == 0 {
            CopperSelector::Mounting
        } else if relative + 1 == sides.len() {
            CopperSelector::Opposite
        } else {
            CopperSelector::Inner { index: relative as u8 }
        };
        let feature = if !has_layer(layer, "*.Cu") {
            Some(LayerFeature::Omitted)
        } else if offset != ZERO {
            Some(LayerFeature::Shape { land: OffsetLand { geometry: base.clone(), offset } })
        } else {
            resolved_lands.get(layer).filter(|geometry| *geometry != &base).cloned().map(shape)
        };
        if let Some(feature) = feature {
            stack.copper.push(CopperOverride { layer: selector, feature });
        }
    }
    for (layer, is_mounting) in [(mounting, true), (opposite, false)] {
        let copper_present = has_layer(layer, "*.Cu");
        let face = &layer[..1];
        let geometry = resolved_lands.get(layer).cloned().unwrap_or_else(|| base.clone());
        let mask = clearances
            .mask(has_layer(&format!("{face}.Mask"), "*.Mask"), copper_present, geometry.clone())
            .map_err(|why| format!("{face}.Mask opening: {why}"))?;
        let has_paste = has_layer(&format!("{face}.Paste"), "*.Paste");
        let inherits_paste = copper_present && !plated;
        let source_anchor_paste = pad.custom.as_ref().filter(|custom| {
            has_paste
                && clearances.has_relative_paste()
                && !matches!(&geometry.shape, PadShape::Compound { .. })
                && (circle.is_none() || (pad.size_nm[0] != pad.size_nm[1] && custom.anchor == source::custom::Anchor::Rectangle))
        });
        let paste = if let Some(custom) = source_anchor_paste {
            let compound = compound::native_pad(custom)?;
            let compound = if bottom { compound.reflected_local_y() } else { compound };
            clearances
                .paste(
                    true,
                    false,
                    LandGeometry {
                        width_nm: pad.size_nm[0],
                        height_nm: pad.size_nm[1],
                        rotation,
                        shape: PadShape::Compound { geometry: std::sync::Arc::new(compound), offset_nm: 0, paste_anchor_height_nm: None },
                        corner_radius_nm: 0,
                    },
                )
                .map(|opening| opening.or_else(|| inherits_paste.then_some(LayerFeature::Omitted)))
        } else if circle.is_some() {
            clearances.custom_circle_paste(has_paste, inherits_paste, geometry, pad.size_nm[0])
        } else {
            clearances.paste(has_paste, inherits_paste, geometry)
        }
        .map_err(|why| format!("{face}.Paste opening: {why}"))?;
        let mask = offset_opening(mask, offset);
        let paste = offset_opening(paste, if source_anchor_paste.is_some() { ZERO } else { offset });
        if is_mounting {
            stack.mounting_mask = mask;
            stack.mounting_paste = paste;
        } else {
            stack.opposite_mask = mask;
            stack.opposite_paste = paste;
        }
    }
    if plated_slot.is_some() && !stack.copper.is_empty() {
        return Err("copper overrides on plated slots are not supported by the native model".into());
    }
    let native = RectPad {
        number,
        center,
        width_nm: base.width_nm,
        height_nm: base.height_nm,
        rotation,
        shape: base.shape,
        copper: if plated { CopperBinding::AllCopper } else { CopperBinding::ComponentSide },
        corner_radius_nm: base.corner_radius_nm,
        drill_nm,
        plated_slot,
        machining: convert_machining(pad.machining, bottom),
        opposite_copper: None,
        pad_stack: (stack != PadStack::default()).then(|| Box::new(stack)),
        process: convert_pad_process(pad.pad_process, bottom, version),
        castellated: false,
        finished_hole: None,
    };
    if !native.valid() {
        return Err("land geometry or finished hole cannot be represented exactly".into());
    }
    Ok(native)
}

/// Translate source numbers to the native pad addresses, including multiple lands
/// that share one KiCad pad number.
fn convert_pad_groups<'a>(
    groups: impl Iterator<Item = Vec<&'a str>>,
    physical: &BTreeMap<&str, Vec<String>>,
    net_tie: bool,
    reference: &str,
    report: &mut super::Report,
) -> Vec<board::pad_groups::Group> {
    use board::pad_groups::Group;

    let mut assigned = BTreeSet::new();
    let mut output = Vec::new();
    let label = if net_tie { "net-tie" } else { "jumper" };
    let mut groups = groups.enumerate();
    for (index, group) in groups.by_ref().take(128) {
        let pads = group
            .iter()
            .map(|key| physical.get(key).map(|pads| pads.iter().map(String::as_str)))
            .collect::<Option<Vec<_>>>()
            .map(|pads| pads.into_iter().flatten().collect::<BTreeSet<_>>());
        let Some(pads) = pads.filter(|pads| (2..=128).contains(&pads.len()) && (!net_tie || pads.is_disjoint(&assigned))) else {
            report.note(&format!("footprint {reference:?} {label} group {} uses missing or conflicting physical pads; group left out", index + 1));
            continue;
        };
        if net_tie {
            assigned.extend(pads.iter().copied());
        }
        output.push(Group { id: format!("{label}-{}", index + 1), pads: pads.into_iter().map(str::to_owned).collect() });
    }
    if groups.next().is_some() {
        report.note(&format!("footprint {reference:?}: additional {label} groups exceed the native limit"));
    }
    output
}

fn convert_machining(source: source::machining::PostMachining, bottom: bool) -> Vec<board::post_machining::Operation> {
    use board::{post_machining::Operation, user_artwork::LocalSide};
    use source::machining::Cut;
    [(source.front, false), (source.back, true)]
        .into_iter()
        .filter_map(|(cut, back)| {
            let side = if back == bottom { LocalSide::Mounting } else { LocalSide::Opposite };
            Some(match cut? {
                Cut::Counterbore { diameter_nm, depth_nm } => Operation::Counterbore { side, diameter_nm, depth_nm },
                Cut::Countersink { diameter_nm, angle_mdeg } => Operation::Countersink { side, diameter_nm, angle_mdeg },
            })
        })
        .collect()
}

/// Keep the real outline and the anchor at the source location, including on the back face.
/// Preserve the source anchor and its primitives when copper cannot be lowered to one straight ring.
fn native_compound_land(geometry: board::compound_pad::CompoundPad, size_nm: [i64; 2], rotation: u16, bottom: bool) -> Result<LandGeometry, String> {
    let geometry = if bottom { geometry.reflected_local_y() } else { geometry };
    geometry.material(size_nm)?;
    Ok(LandGeometry {
        width_nm: size_nm[0],
        height_nm: size_nm[1],
        rotation,
        shape: PadShape::Compound { geometry: std::sync::Arc::new(geometry), offset_nm: 0, paste_anchor_height_nm: None },
        corner_radius_nm: 0,
    })
}

fn polygon_land(points: std::sync::Arc<[Point]>, stroke_nm: i64, rotation: u16) -> LandGeometry {
    let axis_span = |axis: fn(&Point) -> i64| 2 * points.iter().map(|point| axis(point).abs()).max().unwrap_or_default() + stroke_nm;
    LandGeometry {
        width_nm: axis_span(|p| p.x_nm),
        height_nm: axis_span(|p| p.y_nm),
        rotation,
        shape: PadShape::Polygon { points, stroke_nm },
        corner_radius_nm: 0,
    }
}

/// Preserve the pad's authored dimensions and corner parameters in its local frame.
fn modified_corner_land(
    corners: source::StraightCorners,
    [width_nm, height_nm]: [i64; 2],
    rotation: u16,
    bottom: bool,
) -> Result<LandGeometry, String> {
    let ppm = |ratio: f64| {
        let scaled = ratio * 1_000_000.;
        let rounded = scaled.round();
        if (scaled - rounded).abs() * width_nm.min(height_nm) as f64 > 500_000. {
            return Err("corner ratio exceeds native nanometre precision");
        }
        Ok(rounded as u32)
    };
    let chamfer = |chamfer_ratio, rounding_ratio: f64, [tl, tr, br, bl]: [bool; 4]| -> Result<_, String> {
        Ok(PadShape::ChamferedRectangle {
            rounding_ppm: ppm(rounding_ratio.min(0.5))?,
            chamfer_ppm: ppm(chamfer_ratio)?,
            chamfered: if bottom { [bl, br, tr, tl] } else { [tl, tr, br, bl] },
            offset_nm: 0,
        })
    };
    let shape = match corners {
        source::StraightCorners::Trapezoid { delta_nm: [dx, dy] } => {
            PadShape::Trapezoid { delta_nm: [dx, if bottom { -dy } else { dy }], offset_nm: 0 }
        }
        source::StraightCorners::Chamfered { ratio, corners } => chamfer(ratio, 0., corners)?,
        source::StraightCorners::ChamferedRounded { chamfer_ratio, rounding_ratio, corners } => chamfer(chamfer_ratio, rounding_ratio, corners)?,
    };
    shape.analytic_material([width_nm, height_nm]).map_err(|why| format!("invalid modified pad outline: {why}"))?;
    Ok(LandGeometry { width_nm, height_nm, rotation, shape, corner_radius_nm: 0 })
}

/// Keep the previous integer-polygon representation for a straight-sided land.
fn straight_corner_land(corners: source::StraightCorners, [width, height]: [i64; 2], rotation: u16, bottom: bool) -> Result<LandGeometry, String> {
    let point = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm: if bottom { -y_nm } else { y_nm } };
    let mut points = match corners {
        source::StraightCorners::Trapezoid { delta_nm: [dx, dy] } => {
            if dx != 0 && dy != 0 || dx.abs() >= height || dy.abs() >= width {
                return Err("trapezoid delta would collapse or alter more than one axis of the land".into());
            }
            vec![
                point((-width + dy) / 2, (-height - dx) / 2),
                point((width - dy) / 2, (-height + dx) / 2),
                point((width + dy) / 2, (height - dx) / 2),
                point((-width - dy) / 2, (height + dx) / 2),
            ]
        }
        source::StraightCorners::Chamfered { ratio, corners } => {
            let (x, y) = (width / 2, height / 2);
            let cut = (ratio * width.min(height) as f64).round() as i64;
            let mut points = Vec::new();
            for (((x, y), (incoming, outgoing)), cut_here) in [
                ((-x, -y), ((0, cut), (cut, 0))),
                ((x, -y), ((-cut, 0), (0, cut))),
                ((x, y), ((0, -cut), (-cut, 0))),
                ((-x, y), ((cut, 0), (0, -cut))),
            ]
            .into_iter()
            .zip(corners)
            {
                if cut_here && cut > 0 {
                    points.push(point(x + incoming.0, y + incoming.1));
                    points.push(point(x + outgoing.0, y + outgoing.1));
                } else {
                    points.push(point(x, y));
                }
            }
            points
        }
        source::StraightCorners::ChamferedRounded { .. } => return Err("rounded chamfers need analytic copper".into()),
    };
    points.dedup();
    if points.first() == points.last() {
        points.pop();
    }
    if !PadShape::valid_polygon(&points, 0) {
        return Err("modified pad outline is outside the native limits".into());
    }
    Ok(polygon_land(points.into(), 0, rotation))
}

/// Make a centered override of the supplied shape.
fn shape(geometry: LandGeometry) -> LayerFeature {
    LayerFeature::Shape { land: OffsetLand { geometry, offset: ZERO } }
}

/// Resolve the supported source land shapes in nanometers.
fn land(shape: &str, [width_nm, height_nm]: [i64; 2], ratio: Option<f64>, rotation: u16) -> Result<LandGeometry, String> {
    let (shape, corner_radius_nm) = match shape {
        "rect" => (PadShape::Rectangle, 0),
        "circle" => (PadShape::Circle, 0),
        "oval" => (PadShape::Oval, 0),
        "roundrect" => {
            let ratio = ratio.ok_or("rounded rectangle has no corner ratio")?;
            let radius = (width_nm.min(height_nm) as f64 * ratio).round() as i64;
            let shape = if radius == 0 { PadShape::Rectangle } else { PadShape::RoundedRectangle };
            (shape, radius)
        }
        _ => return Err(format!("unsupported land shape {shape}")),
    };
    Ok(LandGeometry { width_nm, height_nm, rotation, shape, corner_radius_nm })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SCHEMATIC: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/divider.kicad_sch"));
    const BOARD: &str = r#"(kicad_pcb (version 20260206)
      (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
      (footprint "Original:Test" (layer "F.Cu") (at 10 10 90) (property "Reference" "R1")
        (pad "1" thru_hole circle (at 1 2 90) (size 1.5 1.5) (drill 0.5) (layers "*.Cu" "*.Mask")
          (padstack (mode custom) (layer "B.Cu" (shape oval) (size 2 1.5))))
        (pad "1" smd rect (at 1 4 90) (size 0.6 0.8) (layers "F.Cu" "F.Mask" "F.Paste"))
        (pad "2" smd rect (at 3 2 90) (size 0.6 0.8) (layers "F.Cu" "F.Mask" "F.Paste") (net "joined"))
        (fp_line (start 3 2) (end 4 5) (stroke (width 0.12) (type default)) (layer "F.Fab")))
      (footprint "Original:Test" (layer "B.Cu") (at 20 20 90) (property "Reference" "R2")
        (pad "1" smd rect (at -2 1 90) (size 0.6 0.8) (layers "B.Cu" "B.Mask" "B.Paste") (net "joined"))
        (pad "2" smd rect (at 2 1 90) (size 0.6 0.8) (layers "B.Cu" "B.Mask" "B.Paste"))
        (pad "" smd rect (at 0 3 90) (size 1 1) (layers "B.Paste"))
        (pad "2" thru_hole oval (at 3 3 90) (size 2 1.5) (drill oval 1.2 0.6) (layers "*.Cu" "*.Mask"))
        (pad "" np_thru_hole circle (at -4 1 90) (size 1 1) (drill 1) (layers "*.Cu" "*.Mask"))))"#;

    const ROUTED_BOARD: &str = r#"(kicad_pcb (version 20260206)
        (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
        (net 3 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
            (pad "1" smd circle (at 0 -4) (size 0.8 0.8) (layers "F.Cu"))
            (pad "2" smd circle (at 0 0) (size 0.8 0.8) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "B.Cu") (at 20 10) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 0.8 0.8) (layers "B.Cu") (net 3 "joined"))
            (pad "2" smd circle (at 0 4) (size 0.8 0.8) (layers "B.Cu")))
        (arc (start 10 10) (mid 11 9) (end 12 10) (width 0.2) (layer "F.Cu") (net 3)
            (uuid "bd8db539-761a-43fe-a0e5-c3b6e4760952"))
        (via (at 12 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "joined")
            (uuid "fb9d4c11-ac36-478a-8f6d-e543077c0da2"))
        (segment (start 12 10) (end 20 10) (width 0.25) (layer "B.Cu") (net "joined")
            (uuid "394af7fd-fe33-446b-b55e-c0a4632a7cd0"))
        (segment (start 2 10) (end 4 10) (width 0.25) (layer "In1.Cu") (net 0)))"#;

    /// Copper contact, native round trip, and fabrication all use one exact custom outline.
    #[test]
    fn custom_polygon_pad_keeps_stroke_copper_mask_and_paste() {
        use crate::persistence::{decode_packed, encode_packed};

        let source = ROUTED_BOARD.replace(
            r#"(pad "2" smd circle (at 0 0) (size 0.8 0.8) (layers "F.Cu") (net "joined"))"#,
            r#"(pad "2" smd custom (at 0 0) (size 0.1 0.1) (layers "F.Cu" "F.Mask" "F.Paste") (net "joined")
                (options (clearance outline) (anchor circle))
                (primitives (gr_poly (pts (xy -0.3 -0.2) (xy 0.2 -0.2) (xy 0.3 -0.1) (xy 0.3 0.2) (xy -0.3 0.2))
                    (width 0.09) (fill yes))))"#,
        );
        let source = source.replace("(arc (start 10 10) (mid 11 9) (end 12 10)", "(segment (start 10 10) (end 12 10)");
        let source = format!(
            r#"{} (gr_rect (start 0 0) (end 25 25) (stroke (width 0.05) (type default)) (layer "Edge.Cuts")))"#,
            source.strip_suffix(')').unwrap()
        );
        let imported = import(super::super::import(SCHEMATIC, "Polygon pads").unwrap(), &source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note == "custom or altered pad shape geometry left out"));
        let archive = encode_packed(imported.project).unwrap();
        let project = decode_packed(&archive).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), archive);
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let part = view.footprints().find(|part| part.reference == "R1").unwrap();
        let pad = part.pads.iter().find(|pad| pad.number == "2").unwrap();
        let contour = pad.copper_contour().unwrap();
        assert_eq!(contour.rounded_core().map(|(points, radius)| (points.len(), radius)), Some((5, 45_000.)));
        assert!(pad.contains_point(Point { x_nm: 10_000_000, y_nm: 9_755_001 }));
        assert!(!pad.contains_point(Point { x_nm: 10_000_000, y_nm: 9_754_999 }));
        let copper = view.copper_with_nets().unwrap().0;
        let front_track = view.tracks().iter().find(|track| track.start == pad.center).unwrap();
        assert_eq!(copper.tracks[&front_track.id], copper.vias[&view.vias()[0].id]);

        let outputs = view.fabrication_outputs().unwrap();
        for suffix in ["-Top.gbr", "-Mask_Top.gbr", "-Paste_Top.gbr"] {
            let gerber = &outputs.iter().find(|file| file.name.ends_with(suffix)).unwrap().contents;
            assert!(gerber.contains("%AMPolyPad"), "{suffix}");
            assert!(gerber.contains("20,1,0.090000,") && gerber.contains("1,1,0.090000,"), "{suffix}");
            let anchor = format!("X{}Y{}D03*", pad.center.x_nm, -pad.center.y_nm);
            assert!(gerber.contains(&anchor), "{suffix}");
        }
    }

    #[test]
    fn rectangular_custom_anchor_uses_the_polygon_and_resolves_mask_margin() {
        use crate::persistence::{decode_packed, encode_packed};
        let source = r#"(kicad_pcb (version 20260206)
          (footprint "Test:Polygon" (attr board_only) (layer "F.Cu") (at 10 10) (property "Reference" "U7")
            (pad "1" smd custom (at 0 0) (size 0.4 0.6) (layers "F.Cu" "F.Mask" "F.Paste")
              (solder_mask_margin 0.075)
              (options (clearance outline) (anchor rect))
              (primitives (gr_poly (pts (xy -1 -1) (xy 1 -1) (xy 1 1) (xy -1 1)) (width 0) (fill yes)))))
          (gr_rect (start 0 0) (end 25 25) (layer "Edge.Cuts")))"#;
        let schematic = || super::super::import(MECHANICAL_SCHEMATIC, "Polygon anchor").unwrap();
        let project = import(schematic(), source).unwrap().project;
        let reopened = decode_packed(&encode_packed(project).unwrap()).unwrap().project;
        let definition = reopened.board.definitions.values().next().unwrap();
        let pad = &definition.pads[0];
        assert!(matches!(pad.shape, PadShape::Polygon { stroke_nm: 0, .. }));
        let stack = pad.pad_stack.as_ref().unwrap();
        let Some(LayerFeature::Shape { land }) = &stack.mounting_mask else { panic!("expected mask expansion") };
        assert!(matches!(land.geometry.shape, PadShape::Polygon { stroke_nm: 150_000, .. }));

        let outside = source.replace("(size 0.4 0.6)", "(size 3 0.6)");
        let error = import(schematic(), &outside).unwrap_err();
        assert!(error.to_string().contains("not fully covered"));
    }

    #[test]
    fn custom_polygon_preserves_a_partially_covered_round_anchor() {
        let source = r#"(kicad_pcb (version 20260206)
          (footprint "Test:Polygon" (attr board_only) (layer "F.Cu") (at 10 10) (property "Reference" "U7")
            (pad "1" smd custom (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask" "F.Paste")
              (options (clearance outline) (anchor circle))
              (primitives (gr_poly (pts (xy 0 -0.2) (xy 1 -0.2) (xy 1 0.2) (xy 0 0.2)) (width 0) (fill yes)))))
          (gr_rect (start 0 0) (end 25 25) (layer "Edge.Cuts")))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Round anchor").unwrap(), source).unwrap();
        let board = imported.project.boards().next().unwrap();
        let footprint = board.footprints().next().unwrap();
        let pad = &footprint.pads[0];
        for offset in [-450_000, 900_000] {
            assert!(pad.contains_point(Point { x_nm: pad.center.x_nm + offset, y_nm: pad.center.y_nm }));
        }
        assert!(board.fabrication_outputs().is_ok());
    }

    /// Compare the native contour to the source copper plot for two straight-corner lands.
    #[test]
    fn imports_straight_corner_pads_with_their_plotted_shape() {
        use crate::persistence::{decode_packed, encode_packed};
        let source = r#"(kicad_pcb (version 20260206)
          (footprint "Test:Land" (attr board_only) (layer "F.Cu") (at 10 10) (property "Reference" "T1")
            (pad "1" smd trapezoid (at 0 0) (size 4 2) (rect_delta 1 0) (layers "F.Cu" "F.Mask" "F.Paste"))
            (pad "2" smd trapezoid (at 10 0) (size 4 2) (rect_delta 0 0.5) (layers "F.Cu" "F.Mask" "F.Paste"))
            (pad "3" smd roundrect (at 20 0) (size 4 2) (roundrect_rratio 0) (chamfer_ratio 0.25) (chamfer top_left bottom_right)
              (layers "F.Cu" "F.Mask" "F.Paste")))
          (gr_rect (start 0 0) (end 40 20) (stroke (width 0.05) (type default)) (layer "Edge.Cuts")))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Straight corners").unwrap(), source).unwrap();
        let reopened = decode_packed(&encode_packed(imported.project).unwrap()).unwrap().project;
        let board = reopened.boards().next().unwrap();
        let footprint = board.footprints().find(|part| part.reference == "T1").unwrap();
        let expected: [&[(i64, i64)]; 3] = [
            &[(-2000, -1500), (2000, -500), (2000, 500), (-2000, 1500)],
            &[(-1750, -1000), (1750, -1000), (2250, 1000), (-2250, 1000)],
            &[(-2000, -500), (-1500, -1000), (2000, -1000), (2000, 500), (1500, 1000), (-2000, 1000)],
        ];
        for (pad, expected) in footprint.pads.iter().zip(expected) {
            let contour = pad.copper_contour().unwrap();
            let boundary = &contour.resolved_regions().unwrap().boundaries().unwrap()[0].outer;
            let reference: BTreeSet<_> = expected.iter().map(|&(x, y)| (pad.center.x_nm + x * 1_000, pad.center.y_nm + y * 1_000)).collect();
            let placed: BTreeSet<_> = boundary
                .iter()
                .map(|edge| {
                    let pcbcraft_geometry::planar::Edge::Line { start_nm: [x, y] } = *edge else { panic!("expected straight contour") };
                    (x.round() as i64, y.round() as i64)
                })
                .collect();
            assert_eq!(placed, reference);
        }
        let outputs = board.fabrication_outputs().unwrap();
        for suffix in ["-Top.gbr", "-Mask_Top.gbr", "-Paste_Top.gbr"] {
            let gerber = &outputs.iter().find(|file| file.name.ends_with(suffix)).unwrap().contents;
            assert_eq!(gerber.matches("G36*").count(), 3, "{suffix}");
        }
        let no_delta = source.replace("(rect_delta 1 0)", "");
        let no_delta = import(super::super::import(MECHANICAL_SCHEMATIC, "Straight corners").unwrap(), &no_delta).unwrap();
        let board = no_delta.project.boards().next().unwrap();
        assert_eq!(board.footprints().next().unwrap().pads[0].shape, PadShape::Rectangle);
        let rounded = source.replace("(roundrect_rratio 0)", "(roundrect_rratio 0.2)");
        let rounded = import(super::super::import(MECHANICAL_SCHEMATIC, "Rounded chamfer").unwrap(), &rounded).unwrap();
        let matching = |shape: &PadShape| matches!(shape, PadShape::ChamferedRectangle { rounding_ppm: 200_000, chamfer_ppm: 250_000, .. });
        assert!(rounded.project.board.definitions.values().any(|definition| definition.pads.iter().any(|pad| matching(&pad.shape))));
        let bad = source.replace("(rect_delta 1 0)", "(rect_delta 2.001 0)");
        let error = import(super::super::import(MECHANICAL_SCHEMATIC, "Straight corners").unwrap(), &bad).unwrap_err();
        assert!(error.to_string().contains("trapezoid sides cross"), "{error}");
    }

    /// IDs invented for records KiCad gives none (here the outline and the segment without a
    /// UUID) and for the project, board, layers and fields follow from the source, so the same
    /// files give byte-identical documents. A different outline keeps the board ID (#1110) but
    /// changes the documents.
    #[test]
    fn reimporting_the_same_sources_gives_identical_documents() {
        use crate::persistence::encode_documents;
        let outline = r#" (gr_rect (start 0 0) (end 25 25) (stroke (width 0.05) (type default)) (layer "Edge.Cuts")))"#;
        let board = format!("{}{outline}", ROUTED_BOARD.strip_suffix(')').unwrap());
        let run = |board: &str| {
            let schematic = super::super::import(SCHEMATIC, "Repeatable").unwrap();
            let project = import(schematic, board).unwrap().project;
            (project.board_target().unwrap().board, encode_documents(project).unwrap())
        };
        let (first_board, first) = run(&board);
        let (second_board, second) = run(&board);
        assert_eq!(first_board, second_board);
        assert_eq!(first.keys().collect::<Vec<_>>(), second.keys().collect::<Vec<_>>());
        for (path, bytes) in &first {
            assert!(second[path] == *bytes, "{path} differs between identical imports");
        }
        let (other_board, other) = run(&board.replace("(end 25 25)", "(end 25 26)"));
        assert_eq!(first_board, other_board);
        assert_ne!(first, other);
        assert_ne!(crate::fresh_id().unwrap(), crate::fresh_id().unwrap());
    }

    /// KiCad's minimum silkscreen clearance becomes the board's, so the design check allows the
    /// gaps the source board allows, 0 included (#2130). Without the setting, or with one that is
    /// not a usable distance, the native clearance stays; the latter is reported.
    #[test]
    fn the_silkscreen_clearance_follows_the_project_settings() {
        use crate::board::drc::Kind;
        // A silkscreen mark whose ink ends 0.1 mm from the solder-mask opening of R1's first pad.
        let pad = r#"(pad "1" smd circle (at 0 -4) (size 0.8 0.8) (layers "F.Cu"))"#;
        assert!(ROUTED_BOARD.contains(pad));
        let marked = r#"(pad "1" smd circle (at 0 -4) (size 0.8 0.8) (layers "F.Cu" "F.Mask") (solder_mask_margin 0))
            (fp_poly (pts (xy 0.6 -4.2) (xy 1 -4.2) (xy 1 -3.8) (xy 0.6 -3.8)) (stroke (width 0.2) (type solid)) (fill solid) (layer "F.SilkS"))"#;
        let board = format!(
            r#"{} (gr_rect (start 0 0) (end 25 25) (stroke (width 0.05) (type default)) (layer "Edge.Cuts")))"#,
            ROUTED_BOARD.replace(pad, marked).strip_suffix(')').unwrap()
        );
        let run = |rules: serde_json::Value| {
            let schematic = super::super::import(SCHEMATIC, "Silk").unwrap();
            let settings = json!({"board":{"design_settings":{"rules":rules}}});
            let imported = import_with_settings(schematic, &board, Some(&settings)).unwrap();
            let view = imported.project.boards().next().unwrap();
            let report = view.check_design(view.effective_rules().values);
            let findings = report.violations.iter().filter(|violation| violation.kind == Kind::SilkscreenClearance).count();
            let noted = imported.report.notes().any(|(note, _)| note.contains("silkscreen clearance"));
            (view.silkscreen(), findings > 0, noted)
        };
        let native = crate::board::silkscreen::Settings::default();
        let with = |pad_clearance_nm| crate::board::silkscreen::Settings { pad_clearance_nm, ..native };
        assert_eq!(run(json!({"min_clearance":0.2})), (native, true, false));
        assert_eq!(run(json!({"min_silk_clearance":0.0})), (with(0), false, false));
        assert_eq!(run(json!({"min_silk_clearance":0.05})), (with(50_000), false, false));
        assert_eq!(run(json!({"min_silk_clearance":0.15})), (with(150_000), true, false));
        assert_eq!(run(json!({"min_silk_clearance":10})), (with(10_000_000), true, false));
        for unusable in [json!(-0.1), json!(-0.0000001), json!(10.5), json!(10.0000001), json!("0.1")] {
            assert_eq!(run(json!({"min_silk_clearance":unusable})), (native, true, true));
        }
    }

    /// #1110: adding one silkscreen note to the board keeps the board ID, its saved folder, the
    /// layer, stackup and rule set IDs and the documents' paths. A changed layer stack gives
    /// the layers and stackup new IDs while the board keeps its own.
    #[test]
    fn a_small_board_edit_keeps_board_layer_and_rule_ids() {
        use crate::persistence::encode_documents;
        let outline = r#" (gr_rect (start 0 0) (end 25 25) (stroke (width 0.05) (type default)) (layer "Edge.Cuts")))"#;
        let board = format!("{}{outline}", ROUTED_BOARD.strip_suffix(')').unwrap());
        let settings = json!({"board":{"design_settings":{"rules":{"min_clearance":0.2}}}});
        let ids = |board: &str| {
            let schematic = super::super::import(SCHEMATIC, "Repeatable").unwrap();
            let project = import_with_model_files(schematic, board, Some(&settings), &mut |_| None).unwrap().project;
            let setup = project.board.setup.clone().unwrap();
            let layers: Vec<_> = setup.layers().iter().map(|layer| (layer.name.clone(), layer.id)).collect();
            let rules = project.board.rules.as_ref().map(|rules| rules.id);
            let paths: Vec<_> = encode_documents(project.clone()).unwrap().into_keys().collect();
            (project.board_target().unwrap().board, layers, setup.stackup().id, rules, paths)
        };
        let note = r#" (gr_text "note" (at 4 3) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15)))))"#;
        let noted = format!("{}{note}", board.strip_suffix(')').unwrap());
        let before = ids(&board);
        assert!(before.3.is_some(), "the settings must create a rule set");
        assert!(before.4.iter().any(|path| path.contains(&before.0.simple().to_string()[..12])), "{:?}", before.4);
        assert_eq!(before, ids(&noted));
        let thicker = board.replacen("(kicad_pcb (version 20260206)", "(kicad_pcb (version 20260206) (general (thickness 1.2))", 1);
        assert_ne!(thicker, board);
        let restacked = ids(&thicker);
        assert_eq!((before.0, before.3, &before.4), (restacked.0, restacked.3, &restacked.4));
        assert_ne!(before.2, restacked.2);
        for ((name, id), (_, other)) in before.1.iter().zip(&restacked.1) {
            assert_ne!(id, other, "layer {name} kept its ID across a changed stack");
        }
    }

    /// #1110: an added note and track keep every other record's ID, also for tracks and drawings without
    /// a KiCad UUID, and keep the footprint library pin.
    #[test]
    fn an_added_record_keeps_the_ids_of_records_without_a_kicad_uuid() {
        let plain = r#" (gr_rect (start 0 0) (end 25 25) (stroke (width 0.05) (type default)) (layer "Edge.Cuts"))
            (gr_text "one" (at 4 3) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15))))
            (segment (start 20 20) (end 21 20) (width 0.25) (layer "F.Cu") (net 0))
            (segment (start 20 21) (end 21 21) (width 0.25) (layer "F.Cu") (net 0) (tstamp 5e0a11bc)))"#;
        let board = format!("{}{plain}", ROUTED_BOARD.strip_suffix(')').unwrap());
        let records = |board: &str| {
            let schematic = super::super::import(SCHEMATIC, "Repeatable").unwrap();
            let project = import(schematic, board).unwrap().project;
            let view = project.boards().next().unwrap();
            let drawings: BTreeSet<_> = view.drawings().iter().map(|drawing| drawing.id).collect();
            let tracks: BTreeSet<_> = view.tracks().iter().map(|track| track.id).collect();
            let pins: BTreeSet<_> = project.board.footprints().iter().map(|footprint| footprint.library.clone()).collect();
            let nets: BTreeSet<_> = project.net_registry.records.iter().map(|record| record.id).collect();
            (drawings, tracks, pins, nets)
        };
        let before = records(&board);
        // The new records come first in the file, so a shared counter would shift every later ID.
        let edited = board
            .replacen(
                r#"(gr_text "one""#,
                r#"(gr_text "zero" (at 4 6) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15)))) (gr_text "one""#,
                1,
            )
            .replacen(
                "(segment (start 20 20)",
                r#"(segment (start 20 19) (end 21 19) (width 0.25) (layer "F.Cu") (net 0)) (segment (start 20 20)"#,
                1,
            )
            // The timestamp still names this track after it moves.
            .replacen("(start 20 21) (end 21 21)", "(start 20 22) (end 21 22)", 1);
        let after = records(&edited);
        assert_eq!(after.0.len(), before.0.len() + 1);
        assert_eq!(after.1.len(), before.1.len() + 1);
        assert!(before.0.is_subset(&after.0) && before.1.is_subset(&after.1), "{before:?} {after:?}");
        assert_eq!((before.2, before.3), (after.2, after.3));
    }

    /// A zone without a KiCad UUID is told apart by its settings too, so adding one with the same
    /// boundary and another priority in front of it keeps its ID.
    #[test]
    fn an_added_zone_with_other_settings_keeps_the_first_ones_id() {
        let zone = |priority: u32| {
            format!(
                r#" (zone (net "joined") (layer "F.Cu") (priority {priority}) (connect_pads (clearance 0.5)) (min_thickness 0.25)
                (fill (thermal_gap 0.5) (thermal_bridge_width 0.5))
                (polygon (pts (xy 0 0) (xy 20 0) (xy 20 20) (xy 0 20))))"#
            )
        };
        let ids = |zones: String| {
            let board = format!("{}{zones})", ROUTED_BOARD.strip_suffix(')').unwrap());
            let project = import(super::super::import(SCHEMATIC, "Repeatable").unwrap(), &board).unwrap().project;
            project.board.zones.iter().map(|zone| (zone.options.priority, zone.id)).collect::<BTreeMap<_, _>>()
        };
        let before = ids(zone(0));
        let after = ids(zone(1) + &zone(0));
        assert_eq!((before.len(), after.len()), (1, 2));
        assert_eq!(before[&0], after[&0]);
    }

    /// A board-only edit that changes a footprint's pads gives that footprint a different
    /// library pin, while the schematic-derived project ID stays the same.
    #[test]
    fn a_board_only_pad_edit_changes_the_imported_footprint_pin() {
        let pins = |board: &str| {
            let schematic = super::super::import(SCHEMATIC, "Repeatable").unwrap();
            let project = import(schematic, board).unwrap().project;
            let pins: Vec<_> = project.board.footprints().iter().map(|footprint| (footprint.library.clone(), footprint.definition.clone())).collect();
            (project.id(), pins)
        };
        let wide = ROUTED_BOARD.replacen("(at 0 -4) (size 0.8 0.8)", "(at 0 -4) (size 0.9 0.9)", 1);
        assert_ne!(wide, ROUTED_BOARD);
        let (project, original) = pins(ROUTED_BOARD);
        let (same_project, edited) = pins(&wide);
        assert_eq!(project, same_project);
        assert_eq!(original, pins(ROUTED_BOARD).1);
        for (before, after) in original.iter().zip(&edited) {
            assert_ne!(before.0, after.0, "a changed board must not reuse the library pin {before:?}");
        }
    }

    #[test]
    fn packaged_models_follow_retained_footprints_without_binding_a_library_part() {
        use crate::persistence::{decode_documents, encode_documents};
        let source = r#"(kicad_pcb (version 20260206)
            (footprint "Demo:Empty" (layer "F.Cu") (at 5 5) (attr board_only) (property "Reference" "H1")
                (model "1.step") (model "2.step") (model "3.step"))
            (footprint "Demo:Body" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H2")
              (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
              (model "4.step")))"#;
        let project = import_standalone_with_assets("Body", source, &mut |path| {
            let bytes = if path == "4.step" { b"ISO-10303-21; body".to_vec() } else { vec![path.as_bytes()[0]; MAX_STEP_BYTES] };
            Some(ModelFile::Step(bytes))
        })
        .unwrap()
        .project;
        assert_eq!(project.asset_payloads.len(), 1);
        assert_eq!(project.placed_models().len(), 1);
        let mut session = crate::Session::default();
        session.open_snapshot(project.clone());
        let report = session.inspect_model_states(&json!({})).unwrap();
        assert_eq!(report["model_states"]["footprints"][0]["state"], "unbound");
        for mode in ["embed", "link"] {
            session.apply("project.set_model_storage", &json!({"expected_revision":session.revision(),"default":mode})).unwrap();
            assert_eq!(session.snapshot().unwrap().placed_models().len(), 1);
        }
        let path = project.asset_payloads.keys().next().unwrap().clone();
        let mut docs = encode_documents(project.clone()).unwrap();
        assert!(docs.contains_key(&path));
        docs.insert(path.clone(), b"altered".to_vec());
        for _ in 0..2 {
            let recovered = decode_documents(&docs).unwrap();
            assert_eq!(recovered.board.footprints().len(), 1);
            assert!(recovered.placed_models().is_empty());
            assert!(!encode_documents(recovered).unwrap().contains_key(&path));
            docs.remove(&path);
        }
        let mut orphan = (*project).clone();
        Arc::make_mut(&mut orphan.board).definitions.values_mut().for_each(|fp| {
            let fp = Arc::make_mut(fp);
            fp.imported_body_models.clear();
            fp.assets.clear();
        });
        assert!(!encode_documents(Arc::new(orphan)).unwrap().contains_key(&path));
    }

    #[test]
    fn clipboard_carries_embedded_step_into_another_project() {
        use crate::{
            clipboard::{Fragment, PASTE},
            selection::Selection,
        };
        let source = MECHANICAL_BOARD.replace(r#"(property "Reference" "R1")"#, r#"(property "Reference" "R1") (model "body.step")"#);
        let schematic = super::super::import(MECHANICAL_SCHEMATIC, "Source").unwrap();
        let project = import_with_assets(schematic, &source, None, &mut |_| Some(ModelFile::Step(b"ISO-10303-21; body".to_vec()))).unwrap().project;
        assert_eq!(project.asset_payloads.len(), 1);
        let items = Selection { symbols: project.symbols().iter().map(|s| s.id()).collect(), ..Default::default() };
        let text = Fragment::capture(&project, &items).unwrap().to_text().unwrap();
        let mut target = crate::Session::default();
        target.apply("project.new", &json!({"name":"Destination"})).unwrap();
        for x in [0, 100_000_000] {
            target.apply(PASTE, &json!({"text":text,"x_nm":x,"y_nm":0,"expected_revision":target.revision()})).unwrap();
            assert_eq!(target.project().unwrap().asset_payloads, project.asset_payloads);
            let inventory = crate::library::sources::inventory::Inventory::for_browser(target.project().unwrap()).unwrap();
            let parts: Vec<_> = inventory.entries().filter(|e| e.item.part().is_some()).collect();
            assert_eq!(parts.len(), 1);
            let part = parts[0];
            assert_eq!(inventory.project_collection(&part.item.key.library), "KiCad import");
            assert_eq!(part.used_by.len(), if x == 0 { 1 } else { 2 });
            let details = inventory.imported_part(&part.item.key).unwrap();
            assert_eq!(details.models.len(), 1);
            let resolved = inventory.resolve_part(&part.item.part().unwrap().reference()).unwrap();
            assert_eq!(resolved.definition.packages["package"].mapping.len(), 2);
            assert!(resolved.symbol.is_some());
            assert_eq!(resolved.footprints.len(), 1);
            assert_eq!(inventory.entries().filter(|e| e.item.model().is_some()).count(), 1);
        }
    }

    /// Review of #896: same source text, different resolved model bytes must not reuse the
    /// library pin, and the same model bytes must give byte-identical output.
    #[test]
    fn changed_model_bytes_change_the_imported_footprint_pin() {
        use board::footprint_assets::{Asset, MediaType, Storage};
        let source = MECHANICAL_BOARD.replace(
            r#"(property "Reference" "R1")"#,
            r#"(property "Reference" "R1") (model "body.step" (offset (xyz 0 0 0)) (scale (xyz 1 1 1)) (rotate (xyz 0 0 0)))"#,
        );
        let packed = |digit: &str| {
            let schematic = super::super::import(MECHANICAL_SCHEMATIC, "Model bytes").unwrap();
            let mut resolve = |path: &str| {
                (path == "body.step").then(|| Asset {
                    id: "body-model".into(),
                    sha256: digit.repeat(64),
                    media_type: MediaType::Step,
                    path: path.into(),
                    storage: Storage::LibraryRelative,
                })
            };
            let project = import_with_model_files(schematic, &source, None, &mut resolve).unwrap().project;
            let pins: Vec<_> = project.board.footprints().iter().map(|footprint| footprint.library.clone()).collect();
            (pins, crate::persistence::encode_packed(project).unwrap())
        };
        let (pins, bytes) = packed("a");
        assert_eq!((pins.clone(), bytes), packed("a"));
        let (changed, _) = packed("b");
        assert_eq!(pins.len(), changed.len());
        for (before, after) in pins.iter().zip(&changed) {
            assert_ne!(before, after, "changed model bytes must not reuse the library pin");
        }
    }

    /// A front arc, through via and back track share the schematic net after offline reopen.
    #[test]
    fn routed_copper_connects_layers_and_reopens() {
        use crate::persistence::{decode_packed, encode_packed};
        let converted = import(super::super::import(SCHEMATIC, "Routed divider").unwrap(), ROUTED_BOARD).unwrap();
        let packed = encode_packed(converted.project).unwrap();
        let project = decode_packed(&packed).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), packed);
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let layers: Vec<_> = view.setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
        let via = &view.vias()[0];
        assert_eq!(via.at, Point { x_nm: 12_000_000, y_nm: 10_000_000 });
        assert_eq!((via.diameter_nm, via.drill_nm), (600_000, 300_000));
        let arc = &view.arc_tracks()[0];
        assert_eq!(arc.center, Point { x_nm: 11_000_000, y_nm: 10_000_000 });
        assert_eq!(arc.direction, board::arc::Direction::Clockwise);
        assert_eq!(arc.layer, layers[0]);
        let track = view.tracks().iter().find(|track| track.layer == layers[3]).unwrap();
        assert_eq!(track.id.to_string(), "394af7fd-fe33-446b-b55e-c0a4632a7cd0");
        let inner = view.tracks().iter().find(|track| track.layer == layers[1]).unwrap();
        let (copper, names) = view.copper_with_nets().unwrap();
        assert_eq!(copper.arcs[&arc.id], copper.vias[&via.id]);
        assert_eq!(copper.tracks[&track.id], copper.vias[&via.id]);
        assert_ne!(copper.tracks[&inner.id], copper.vias[&via.id]);
        assert_eq!(names[&track.id], names[&arc.id]);
        assert_eq!(names[&via.id], names[&arc.id]);
        assert!(!names.contains_key(&inner.id));
    }

    /// Standalone nets survive a native edit and offline reopen without logical terminals.
    #[test]
    fn standalone_board_keeps_pad_and_isolated_route_nets() {
        use crate::persistence::{decode_packed, encode_packed};
        let source = ROUTED_BOARD.replace("(layer \"In1.Cu\") (net 0)", "(layer \"In1.Cu\") (net \"isolated\")");
        let imported = import_standalone("Board alone", &source, &mut |_| None).unwrap();
        let project = imported.project;
        assert!(project.components.is_empty());
        assert!(project.all_symbols().next().is_none());
        let target = project.board_target().unwrap();
        let view = project.board_view(target).unwrap();
        let placements: Vec<_> = view.footprints().collect();
        assert!(placements.iter().all(|footprint| footprint.component.is_empty()));
        assert_eq!(placements[0].reference, "R1");
        assert_eq!(placements[1].reference, "R2");
        let front = &placements[0].pads[1];
        let back = &placements[1].pads[0];
        assert_eq!(front.net.as_deref(), Some("joined"));
        assert_eq!(back.net_membership, front.net_membership);
        assert_eq!(placements[0].pads[0].net, None);

        let mut arcs = view.arc_tracks().to_vec();
        arcs[0].width_nm = 220_000;
        let mut session = crate::Session::default();
        session.open_snapshot(project.clone());
        session.apply(board::arc::SET_ARCS, &json!({"board":target.board,"arcs":arcs,"expected_revision":session.revision()})).unwrap();
        let saved = encode_packed(session.snapshot().unwrap()).unwrap();
        let reopened = decode_packed(&saved).unwrap().project;
        assert_eq!(encode_packed(reopened.clone()).unwrap(), saved);
        let after = reopened.board_view(target).unwrap();
        assert_eq!(after.arc_tracks(), arcs);
        let (copper, names) = after.copper_with_nets().unwrap();
        let arc = after.arc_tracks()[0].id;
        let via = after.vias()[0].id;
        assert_eq!(copper.pads[&(placements[0].id.clone(), front.number.clone())], copper.arcs[&arc]);
        assert_eq!(copper.pads[&(placements[1].id.clone(), back.number.clone())], copper.vias[&via]);
        assert_eq!(names[&arc], "joined");
        assert_eq!(names[&via], "joined");
        for track in after.tracks() {
            let expected = if copper.tracks[&track.id] == copper.vias[&via] { "joined" } else { "isolated" };
            assert_eq!(names[&track.id], expected);
        }
    }

    /// A part footprint keeps a filled silkscreen pin-1 mark as filled footprint artwork, in a
    /// project or a standalone import: the definition writes format 23, the mark follows the
    /// placement, and the top silkscreen Gerber plots it as a filled region. Nothing moves to the
    /// board or is reported as left out.
    #[test]
    fn part_filled_silkscreen_stays_with_its_footprint() {
        use crate::persistence::{decode_packed, encode_packed};
        let source = ROUTED_BOARD.replace(
            r#"(pad "1" smd circle (at 0 -4) (size 0.8 0.8) (layers "F.Cu"))"#,
            r#"(pad "1" smd circle (at 0 -4) (size 0.8 0.8) (layers "F.Cu"))
            (fp_poly (pts (xy -1 -4) (xy -0.6 -4) (xy -1 -3.6)) (stroke (width 0) (type solid)) (fill solid) (layer "F.SilkS"))"#,
        );
        let source = format!(
            r#"{} (gr_rect (start 0 0) (end 25 25) (stroke (width 0.05) (type default)) (layer "Edge.Cuts")))"#,
            source.strip_suffix(')').unwrap()
        );
        let project = import(super::super::import(SCHEMATIC, "Filled silk").unwrap(), &source).unwrap();
        let standalone = import_standalone("Board alone", &source, &mut |_| None).unwrap();
        for imported in [project, standalone] {
            let notes: Vec<_> = imported.report.notes().collect();
            assert!(
                !notes.iter().any(|(note, _)| note.contains("artwork on an unsupported layer") || note.contains("imported as board silkscreen")),
                "{notes:?}"
            );
            let archive = encode_packed(imported.project).unwrap();
            let project = decode_packed(&archive).unwrap().project;
            assert_eq!(encode_packed(project.clone()).unwrap(), archive);
            let definition = project.board.definitions.values().find(|definition| !definition.artwork.is_empty()).unwrap();
            assert_eq!(definition.format, definition::FILLED_SILK_FORMAT);
            let [mark] = definition.artwork.as_slice() else { panic!("expected the pin-1 mark alone") };
            assert_eq!((mark.purpose, mark.graphic.fill, mark.graphic.stroke_nm), (GraphicPurpose::Silkscreen, Fill::Solid, 0));
            assert!(matches!(&mark.graphic.geometry, Geometry::Polyline { points, closed: true } if points.len() == 3));

            let view = project.board_view(project.board_target().unwrap()).unwrap();
            assert!(view.drawings().iter().all(|drawing| !drawing.filled), "the mark stays on the footprint");
            let part = view.footprints().find(|part| part.reference == "R1").unwrap();
            let placed = part.graphics.iter().find(|graphic| graphic.purpose == GraphicPurpose::Silkscreen && !graphic.reference).unwrap();
            assert_eq!(placed.triangles.len(), 1);
            assert!(placed.points.contains(&Point { x_nm: 9_000_000, y_nm: 6_000_000 }), "{:?}", placed.points);

            let outputs = view.fabrication_outputs().unwrap();
            let silk = &outputs.iter().find(|file| file.name.ends_with("-Silkscreen_Top.gbr")).unwrap().contents;
            assert_eq!(silk.matches("G36*").count(), 1, "{silk}");
            assert!(silk.contains("X9000000Y-6000000D02*"), "{silk}");
        }
    }

    /// A non-plated drill with a wildcard copper layer must still preserve or refuse its net.
    #[test]
    fn standalone_board_refuses_netted_non_plated_drills() {
        for (shape, size, drill) in [("circle", "1 1", "1"), ("oval", "2 1", "oval 2 1")] {
            let source = format!(
                r#"(kicad_pcb (version 20260206)
                  (footprint "Original:Mount" (layer "F.Cu") (at 10 10) (property "Reference" "H1")
                    (pad "1" np_thru_hole {shape} (at 0 0) (size {size}) (drill {drill})
                      (layers "*.Cu" "*.Mask") (net "mount"))))"#
            );
            let error = import_standalone("Board alone", &source, &mut |_| None).unwrap_err().to_string();
            assert!(error.contains(r#"footprint H1: pad "1" (record 1)"#), "{error}");
            assert!(error.contains("assigned net on a non-plated hole or slot cannot be preserved"), "{error}");
        }
    }

    /// A removed route cannot leave a dangling stored assignment or reassign it to another route.
    #[test]
    fn standalone_board_removes_deleted_route_assignment() {
        use crate::persistence::{decode_packed, encode_packed};
        let imported = import_standalone("Board alone", ROUTED_BOARD, &mut |_| None).unwrap();
        let mut session = crate::Session::default();
        let target = imported.project.board_target().unwrap();
        session.open_snapshot(imported.project);
        session.apply(board::arc::SET_ARCS, &json!({"board":target.board,"arcs":[],"expected_revision":session.revision()})).unwrap();
        let bytes = encode_packed(session.snapshot().unwrap()).unwrap();
        let reopened = decode_packed(&bytes).unwrap().project;
        assert!(reopened.board.arcs.is_empty());
        assert_eq!(encode_packed(reopened).unwrap(), bytes);
    }

    /// Refuse changed copper connectivity and malformed geometry without returning a project.
    #[test]
    fn routed_copper_refuses_conflicts_and_invalid_records() {
        let fresh = || super::super::import(SCHEMATIC, "Routed divider").unwrap();
        for (source, diagnostic) in [
            (ROUTED_BOARD.replace("(at 0 -4)", "(at 0 0)"), "net membership"),
            (ROUTED_BOARD.replace("(layer \"B.Cu\") (net \"joined\")", "(layer \"B.Cu\") (net \"other\")"), "net membership"),
            (ROUTED_BOARD.replace("(mid 11 9)", "(mid 11 10)"), "non-collinear"),
            (ROUTED_BOARD.replace("(layers \"F.Cu\" \"B.Cu\") (net \"joined\")", "(layers \"F.Cu\" \"In1.Cu\") (net \"joined\")"), "must span"),
            (ROUTED_BOARD.replace("fb9d4c11-ac36-478a-8f6d-e543077c0da2", "bd8db539-761a-43fe-a0e5-c3b6e4760952"), "duplicate"),
        ] {
            let error = import(fresh(), &source).unwrap_err().to_string();
            assert!(error.contains("KiCad routing record") && error.contains(diagnostic), "{error}");
        }
        let loose = ROUTED_BOARD.replace("(layer \"In1.Cu\") (net 0)", "(layer \"In1.Cu\") (net 3)");
        let result = import(fresh(), &loose).unwrap();
        assert!(result.report.notes().any(|(note, count)| note.contains("without recoverable net intent") && count == 1));
    }

    #[test]
    fn routed_arc_uses_a_nearby_integer_center_when_rounding_misses() {
        let source = format!(
            r#"{} (arc (start 5 5) (mid -4.999999 5) (end -4.999999 -4.999999)
            (width 0.2) (layer "In2.Cu") (net 0)))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap()
        );
        let converted = import(super::super::import(SCHEMATIC, "Rounded arc center").unwrap(), &source).unwrap();
        let view = converted.project.boards().next().unwrap();
        let arc = view.arc_tracks().iter().find(|arc| arc.start.x_nm == 5_000_000).unwrap();
        assert!(matches!((arc.center.x_nm, arc.center.y_nm), (0, 1) | (1, 0)));
    }

    /// An island that relies on a detached via can carry its verified schematic net after save.
    #[test]
    fn routed_copper_keeps_net_intent_on_detached_via_islands() {
        let source = ROUTED_BOARD.replace(
            r#"(layer "In1.Cu") (net 0)))"#,
            r#"(layer "In1.Cu") (net 3))
               (via (at 2 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 3)))"#,
        );
        assert_ne!(source, ROUTED_BOARD);
        let imported = import(super::super::import(SCHEMATIC, "Routed divider").unwrap(), &source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("without recoverable net intent")));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let via = view.vias().iter().find(|via| via.at.x_nm == 2_000_000).unwrap();
        assert_eq!(view.via_net_state(via.net_assignment.unwrap()), "active");
        let track = view.tracks().iter().find(|track| track.start.x_nm == 2_000_000).unwrap();
        let other = view.tracks().iter().find(|track| track.start.x_nm == 12_000_000).unwrap();
        let (copper, names) = view.copper_with_nets().unwrap();
        assert_eq!(copper.vias[&via.id], copper.tracks[&track.id]);
        assert_ne!(copper.tracks[&track.id], copper.tracks[&other.id]);
        assert_eq!(names[&track.id], names[&other.id]);
    }

    /// Board silk keeps its face and fill through the codec, while linked contours are reported.
    #[test]
    fn imports_filled_board_silkscreen() {
        let source = format!(
            r#"{}
            (gr_poly (pts (xy 2 2) (xy 5 2) (xy 3 3) (xy 2 5)) (stroke (width 0) (type solid)) (fill yes) (layer "B.SilkS"))
            (gr_poly (pts (xy 6 6) (xy 8 8) (xy 6 8) (xy 8 6)) (width 0) (fill yes) (layer "F.SilkS")))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap()
        );
        let imported = import(super::super::import(SCHEMATIC, "Board silk").unwrap(), &source).unwrap();
        assert!(imported.report.notes().any(|(note, n)| n == 1 && note.contains("contour or stroke")));
        let packed = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&packed).unwrap().project;
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let drawings = view.drawings();
        let [logo] = drawings.as_slice() else { panic!("expected one valid logo") };
        let layer = view.layers().into_iter().find(|layer| layer.id == logo.layer).unwrap();
        assert_eq!(layer.purpose, board::setup::LayerPurpose::Silkscreen);
        assert_eq!(layer.side, Some(board::setup::Side::Back));
        assert!(logo.filled && logo.closed && logo.stroke_nm.is_none());
        assert_eq!(logo.points[1], Point { x_nm: 5_000_000, y_nm: 2_000_000 });
    }

    /// A non-convex comb with 104 corners, centred on the footprint origin, in KiCad `xy` items.
    /// `mirror` reflects it across the Y axis, as a back-side copy is drawn.
    fn logo_comb(mirror: bool) -> String {
        let sign = if mirror { -1.0 } else { 1.0 };
        let mut points = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 1.0)];
        for tooth in (0..25).rev() {
            let x = 0.4 * f64::from(tooth);
            points.extend([(x + 0.3, 1.0), (x + 0.3, 3.0), (x + 0.1, 3.0), (x + 0.1, 1.0)]);
        }
        points.push((0.0, 1.0));
        points.iter().map(|(x, y)| format!("(xy {:.3} {:.3})", sign * (x - 5.0), y - 1.5)).collect::<Vec<_>>().join(" ")
    }

    /// Issue #1020: an image-converter logo has only filled, zero-stroke, non-convex silkscreen
    /// polygons. They import as board silkscreen at the placed position; the then-empty
    /// footprint, and one that was empty to begin with, are left out with notes.
    #[test]
    fn board_only_logo_silkscreen_imports_as_board_drawings() {
        use board::setup::{LayerPurpose, Side};
        let source = format!(
            r#"(kicad_pcb (version 20260206)
              (gr_rect (start 0 0) (end 40 40) (layer "Edge.Cuts"))
              (footprint "Logos:Logo" (layer "F.Cu") (at 20 20) (attr board_only exclude_from_pos_files exclude_from_bom)
                (property "Reference" "G1" (at 0 0) (layer "F.SilkS") (hide yes) (effects (font (size 1 1) (thickness 0.15))))
                (property "Value" "LOGO" (at 0 1) (layer "F.Fab") (hide yes) (effects (font (size 1 1) (thickness 0.15))))
                (fp_poly (pts {front}) (stroke (width 0) (type solid)) (fill solid) (layer "F.SilkS"))
                (fp_poly (pts {back}) (stroke (width 0) (type solid)) (fill solid) (layer "B.SilkS")))
              (footprint "Logos:Marks" (layer "F.Cu") (at 30 30) (attr board_only)
                (property "Reference" "G3" (at 0 0) (layer "F.SilkS") (hide yes) (effects (font (size 1 1) (thickness 0.15))))
                (fp_poly (pts (xy 0 0) (xy 1 0) (xy 0 1)) (stroke (width 0.001) (type solid)) (fill solid) (layer "F.SilkS"))
                (fp_poly (pts (xy 0 0) (xy 1 0) (xy 2 0)) (stroke (width 0) (type solid)) (fill solid) (layer "F.SilkS")))
              (footprint "Logos:Empty" (layer "F.Cu") (at 5 5) (attr board_only)
                (property "Reference" "G2" (at 0 0) (layer "F.SilkS") (hide yes) (effects (font (size 1 1) (thickness 0.15))))))"#,
            front = logo_comb(false),
            back = logo_comb(true),
        );
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Logo").unwrap(), &source).unwrap();
        let notes: Vec<_> = imported.report.notes().collect();
        assert!(notes.contains(&("footprint \"G1\": filled silkscreen polygon imported as board silkscreen at its placed position", 2)), "{notes:?}");
        // Only polygons that pass validation count as transferred; a sub-minimum outline is
        // left off and the fill kept, and a rejected polygon names its footprint.
        for note in [
            "footprint \"G3\": filled silkscreen polygon imported as board silkscreen at its placed position",
            "footprint \"G3\": filled silkscreen polygon outline thinner than the 0.01 mm minimum left off; its fill is kept",
            "footprint \"G3\": filled silkscreen polygon left out because its contour or stroke is outside native limits",
        ] {
            assert!(notes.contains(&(note, 1)), "{notes:?}");
        }
        for reference in ["G1", "G2", "G3"] {
            let note = format!("footprint {reference:?}: board-only footprint has no supported pads, holes, or artwork; left out");
            assert!(notes.contains(&(note.as_str(), 1)), "{notes:?}");
        }
        assert!(!notes.iter().any(|(note, _)| note.starts_with("footprint \"G1\"") && note.contains("silkscreen polygon left out")), "{notes:?}");

        let packed = crate::persistence::encode_packed(imported.project).unwrap();
        let again = import(super::super::import(MECHANICAL_SCHEMATIC, "Logo").unwrap(), &source).unwrap();
        assert_eq!(crate::persistence::encode_packed(again.project).unwrap(), packed);
        let project = crate::persistence::decode_packed(&packed).unwrap().project;
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        assert_eq!(view.footprints().count(), 0);
        let layers = view.layers();
        let drawings = view.drawings();
        let on = |side| {
            let found: Vec<_> = drawings
                .iter()
                .filter(|drawing| {
                    drawing.points.len() == 104
                        && layers
                            .iter()
                            .any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side))
                })
                .collect();
            let [logo] = found.as_slice() else { panic!("expected one logo on {side:?}, got {found:?}") };
            *logo
        };
        let (front, back) = (on(Side::Front), on(Side::Back));
        assert_eq!(drawings.iter().filter(|drawing| drawing.filled).count(), 3);
        let mark = drawings.iter().find(|drawing| drawing.filled && drawing.points.len() == 3).unwrap();
        assert_eq!(mark.stroke_nm, None);
        assert_eq!(mark.points[0], Point { x_nm: 30_000_000, y_nm: 30_000_000 });
        for (logo, x_nm) in [(front, 15_000_000), (back, 25_000_000)] {
            assert!(logo.filled && logo.closed && logo.stroke_nm.is_none());
            assert_eq!(logo.points.len(), 104);
            assert_eq!(logo.points[0], Point { x_nm, y_nm: 18_500_000 });
        }
    }

    /// A project revision stays live in both legends after a save. Each line is an editable drawing.
    #[test]
    fn multiline_silk_keeps_faces_alignment_and_revision() {
        use crate::board::setup::Side;
        let source = r#"(kicad_pcb (version 20221018)
            (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (36 "B.SilkS" user) (37 "F.SilkS" user) (44 "Edge.Cuts" user))
            (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts") (width 0.05))
            (gr_text "Board\n${REVISION}" (at 10 20) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.1)) (justify bottom)))
            (gr_text "Board\n${REVISION}" (at 10 20) (layer "B.SilkS") (effects (font (size 1 1) (thickness 0.1)) (justify bottom mirror)))
            (gr_text "A\n\nB" (at 5 10 90) (layer "F.SilkS") (effects (font (size 1 1)) (justify top left)))
            (gr_text "C\nD" (at 15 15 270) (layer "B.SilkS") (effects (font (size 1 1)) (justify mirror))))"#;
        let settings = json!({"text_variables":{"REVISION":"v0.2"}});
        let schematic = super::super::import_with_settings(SCHEMATIC, "Board", Some(&settings)).unwrap();
        let imported = import(schematic, source).unwrap();
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let drawings = view.drawings();
        assert_eq!(drawings.iter().filter(|drawing| drawing.text.is_some()).count(), 8);
        let layers = view.layers();
        let line = |name: &str, side| {
            let drawing = drawings
                .iter()
                .find(|d| d.text.as_ref().is_some_and(|t| t.content == name) && layers.iter().any(|l| l.id == d.layer && l.side == Some(side)))
                .unwrap();
            assert_eq!(drawing.text.as_ref().unwrap().mirrored, side == Side::Back);
            drawing
        };
        let fabricated = view.fabrication().unwrap();
        let frame = fabricated.origin.frame();
        for (side, suffix) in [(Side::Front, "Silkscreen_Top.gbr"), (Side::Back, "Silkscreen_Bottom.gbr")] {
            assert_eq!(line("Board", side).points[0].y_nm, 18_390_056);
            let revision = line("${REVISION}", side);
            assert_eq!(revision.points[0].y_nm, 20_000_000);
            let shown = revision.resolved(&project);
            assert_eq!(shown.text.as_ref().unwrap().content, "v0.2");
            let gerber = &fabricated.files.iter().find(|f| f.name.ends_with(suffix)).unwrap().contents;
            let first = frame.to_output(shown.text_paths()[0][0]);
            assert!(gerber.contains(&format!("X{}Y{}D02*", first.x_nm, first.y_nm)), "{suffix}");
        }
        assert_eq!(line("A", Side::Front).points[0].x_nm, 5_000_000);
        assert_eq!(line("B", Side::Front).points[0].x_nm, 8_219_888);
        assert_eq!(line("C", Side::Back).points[0].x_nm, 15_804_972);
        assert_eq!(line("D", Side::Back).points[0].x_nm, 14_195_028);
    }

    /// Lines, arcs, rectangles and circles on the board's silkscreen become drawings on their
    /// face that plot, save and reopen (#2191). Arcs and circles stay exact where the native
    /// drawing can hold them; the rest is chorded, and what can't be held is reported by kind.
    #[test]
    fn board_silkscreen_shapes_become_drawings() {
        use crate::board::{
            arc::Direction,
            drawing::{Drawing, MAX_ITEMS},
            setup::{LayerPurpose, Side},
        };
        use crate::persistence::{decode_packed, encode_packed};
        let read = |shapes: &str| {
            let source = format!(
                r#"(kicad_pcb (version 20260206) (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
                (gr_rect (start 0 0) (end 30 30) (stroke (width 0.05) (type default)) (layer "Edge.Cuts")) {shapes})"#
            );
            import(super::super::import(SCHEMATIC, "Shapes").unwrap(), &source).unwrap()
        };
        let mm = |x: i64, y: i64| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 };
        let silk = |project: &crate::Project, side: Side| -> Vec<Drawing> {
            let view = project.boards().next().unwrap();
            let layers = view.layers();
            let layer = layers.iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side)).unwrap().id;
            view.drawings().into_iter().filter(|drawing| drawing.layer == layer).collect()
        };
        let stroke = "(stroke (width 0.2) (type solid))";
        let imported = read(&format!(
            r#"(gr_line (start 10 5) (end 10 7) {stroke} (layer "F.SilkS"))
            (gr_arc (start 10 10) (mid 11 9) (end 12 10) {stroke} (layer "F.SilkS"))
            (gr_circle (center 20 20) (end 22 20) {stroke} (layer "F.SilkS"))
            (gr_rect (start 3 3) (end 5 6) {stroke} (layer "B.SilkS"))
            (gr_circle (center 20 10) (end 21 10) (stroke (width 0) (type solid)) (fill yes) (layer "B.SilkS"))
            (gr_arc (start 0.62 0.19) (mid 0.81 0.55) (end 0.49 0.51) {stroke} (layer "B.SilkS"))
            (gr_line (start 4 4) (end 4 4) {stroke} (layer "F.SilkS"))"#
        ));
        let front = silk(&imported.project, Side::Front);
        // Drawings have no promised order, so each is found by its shape.
        assert_eq!(front.len(), 3, "{front:?}");
        let with_arcs = |count: usize| front.iter().find(|drawing| drawing.arcs.len() == count).unwrap();
        let (line, arc, circle) = (with_arcs(0), with_arcs(1), with_arcs(2));
        assert_eq!((&line.points[..], line.closed, line.stroke_nm), (&[mm(10, 5), mm(10, 7)][..], false, Some(200_000)));
        assert_eq!((&arc.points[..], arc.closed), (&[mm(10, 10), mm(12, 10)][..], false));
        assert_eq!((arc.arcs.len(), arc.arcs[0].center, arc.arcs[0].direction), (1, mm(11, 10), Direction::Clockwise));
        assert_eq!((&circle.points[..], circle.closed), (&[mm(22, 20), mm(18, 20)][..], true));
        assert!(circle.arcs.len() == 2 && circle.arcs.iter().all(|half| half.center == mm(20, 20)));
        let back = silk(&imported.project, Side::Back);
        assert_eq!(back.len(), 3, "{back:?}");
        let shaped = |closed: bool, filled: bool| back.iter().find(|drawing| (drawing.closed, drawing.filled) == (closed, filled)).unwrap();
        let (rectangle, disc, chorded) = (shaped(true, false), shaped(true, true), shaped(false, false));
        assert_eq!((&rectangle.points[..], rectangle.closed), (&[mm(3, 3), mm(5, 3), mm(5, 6), mm(3, 6)][..], true));
        assert_eq!((disc.stroke_nm, disc.arcs.len()), (None, 0));
        // No whole-nanometre centre holds this arc's three points within 1 nm.
        assert!(chorded.arcs.is_empty() && chorded.points.len() > 2);
        assert_eq!(
            (chorded.points[0], *chorded.points.last().unwrap()),
            (Point { x_nm: 620_000, y_nm: 190_000 }, Point { x_nm: 490_000, y_nm: 510_000 })
        );
        let count = |imported: &Imported, note: &str| imported.report.notes().find(|(found, _)| *found == note).map_or(0, |(_, count)| count);
        assert_eq!(count(&imported, "board silkscreen circle converted to chords within 10 µm"), 1);
        assert_eq!(count(&imported, "board silkscreen arc converted to chords within 10 µm"), 1);
        assert_eq!(count(&imported, "board silkscreen line left out because its size, position or stroke is outside native limits"), 1);

        let view = imported.project.boards().next().unwrap();
        let fabricated = view.fabrication().unwrap();
        let top = &fabricated.files.iter().find(|file| file.name.ends_with("Silkscreen_Top.gbr")).unwrap().contents;
        for point in [mm(10, 5), mm(10, 7)] {
            let point = fabricated.origin.frame().to_output(point);
            assert!(top.contains(&format!("X{}Y{}D0", point.x_nm, point.y_nm)), "{point:?}");
        }
        let archive = encode_packed(imported.project.clone()).unwrap();
        let reopened = decode_packed(&archive).unwrap().project;
        assert_eq!((&silk(&reopened, Side::Front), &silk(&reopened, Side::Back)), (&front, &back));

        // Curves too small to plot as arcs are chorded, so they can't block the fabrication files.
        let tiny = read(&format!(
            r#"(gr_circle (center 5 5) (end 5.0005 5) {stroke} (layer "F.SilkS"))
            (gr_arc (start 8 8) (mid 8.0005 7.9995) (end 8.001 8) {stroke} (layer "F.SilkS"))
            (gr_circle (center 12 5) (end 12.001 5) {stroke} (layer "F.SilkS"))"#
        ));
        let drawings = silk(&tiny.project, Side::Front);
        assert_eq!(drawings.iter().map(|drawing| drawing.arcs.len()).sum::<usize>(), 2, "{drawings:?}");
        assert_eq!(drawings.len(), 3);
        assert!(tiny.project.boards().next().unwrap().fabrication().is_ok());

        // A board with more shapes than native drawings still imports, its text included.
        let lines: String =
            (0..MAX_ITEMS).map(|i| format!(r#"(gr_line (start 1 {0}) (end 2 {0}) {stroke} (layer "F.SilkS"))"#, i as f64 / 20. + 1.)).collect();
        let full = read(&format!(r#"{lines}(gr_text "OK" (at 10 10) (layer "F.SilkS") (effects (font (size 1 1))))"#));
        let drawings = full.project.boards().next().unwrap().drawings();
        assert_eq!(drawings.len(), MAX_ITEMS);
        assert!(drawings.iter().any(|drawing| drawing.text.is_some()));
        // The outline and the text take two places.
        assert_eq!(count(&full, "board silkscreen line left out because the board drawing limit was reached"), 2);
    }

    /// A final line outside native bounds must not leave a misleading partial label.
    #[test]
    fn multiline_silk_is_imported_atomically() {
        let source = r#"(kicad_pcb (version 20221018)
            (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (37 "F.SilkS" user) (44 "Edge.Cuts" user))
            (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts") (width 0.05))
            (gr_text "OK" (at 10 10) (layer "F.SilkS") (effects (font (size 1 1))))
            (gr_text "Partial\nLost" (at 10 986) (layer "F.SilkS") (effects (font (size 1 1)) (justify top))))"#;
        let imported = import(super::super::import(SCHEMATIC, "Board").unwrap(), source).unwrap();
        let drawings = imported.project.boards().next().unwrap().drawings();
        let labels: Vec<_> = drawings.iter().filter_map(|drawing| drawing.text.as_ref().map(|t| t.content.as_str())).collect();
        assert_eq!(labels, ["OK"]);
        assert!(imported.report.notes().any(|(note, _)| note.contains("Partial") && note.contains("left out")));
    }

    #[test]
    fn board_text_keeps_its_style_across_edit_reopen_and_gerber() {
        use crate::{
            Session,
            board::{drawing::VerticalAlign, setup::Side},
            schematic::TextAlign,
        };
        const SOURCE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/board-text.kicad_pcb"));
        let source = format!(
            r#"{}
            (gr_text "Custom" (at 5 5) (layer "F.SilkS") (effects (font (face "Custom") (size 1 1))))
            (gr_text "Outside silk" (at 5 5) (layer "Dwgs.User") (effects (font (size 1 1))))
            (gr_text_box "Boxed" (start 1 2) (end 3 4) (layer "F.SilkS") (effects (font (size 1 1)))))"#,
            SOURCE.trim_end().strip_suffix(')').unwrap()
        );
        let imported = import(super::super::import(SCHEMATIC, "Board text").unwrap(), &source).unwrap();
        assert!(imported.report.notes().any(|(note, _)| note.contains("custom fonts")));
        assert!(imported.report.notes().any(|(note, _)| note.contains("text box")));
        assert!(imported.report.notes().any(|(note, _)| note.contains("outside silkscreen")));

        let target = imported.project.board_target().unwrap();
        let view = imported.project.board_view(target).unwrap();
        let drawings = view.drawings();
        let layers = view.layers();
        let text_on = |side| {
            drawings
                .iter()
                .find(|drawing| drawing.text.is_some() && layers.iter().any(|layer| layer.id == drawing.layer && layer.side == Some(side)))
                .unwrap()
        };
        let front = text_on(Side::Front);
        let back = text_on(Side::Back);
        let style = front.text.as_ref().unwrap();
        assert_eq!(style.content, "FL");
        assert_eq!(style.horizontal, TextAlign::Start);
        assert_eq!(style.vertical, VerticalAlign::Top);
        assert_eq!((style.height_nm, style.width_nm, front.stroke_nm), (1_400_000, 1_000_000, Some(150_000)));
        assert_eq!(style.rotation_mdeg, 90_000);
        assert!(back.text.as_ref().unwrap().mirrored);
        // The KiCad reference Gerbers place the rotated label above its anchor and the
        // mirrored label to the left of its anchor in the source board's Y-down frame.
        assert!(front.text_paths().iter().flatten().all(|p| p.y_nm < 10_000_000));
        assert!(back.text_paths().iter().flatten().all(|p| p.x_nm < 20_000_000));

        let mut session = Session::default();
        session.open_snapshot(imported.project);
        let mut edited = style.clone();
        edited.content = "REV 2".to_owned();
        session
            .apply(
                crate::SET_DRAWING,
                &json!({"drawing":front.id,"points":front.points,"closed":false,"text":edited,"expected_revision":session.revision()}),
            )
            .unwrap();
        let bytes = crate::persistence::encode_packed(session.snapshot().unwrap()).unwrap();
        let reopened = crate::persistence::decode_packed(&bytes).unwrap().project;
        let view = reopened.board_view(target).unwrap();
        let drawings = view.drawings();
        let edited_front = drawings.iter().find(|drawing| drawing.id == front.id).unwrap();
        assert_eq!(edited_front.text.as_ref(), Some(&edited));
        assert!(drawings.contains(back));
        let fabricated = view.fabrication().unwrap();
        let frame = fabricated.origin.frame();
        for (drawing, suffix) in [(edited_front, "Silkscreen_Top.gbr"), (back, "Silkscreen_Bottom.gbr")] {
            let gerber = &fabricated.files.iter().find(|file| file.name.ends_with(suffix)).unwrap().contents;
            for path in drawing.text_paths() {
                for (i, point) in path.iter().enumerate() {
                    let point = frame.to_output(*point);
                    let code = if path.len() == 1 {
                        "03"
                    } else if i == 0 {
                        "02"
                    } else {
                        "01"
                    };
                    let command = format!("X{}Y{}D{code}*", point.x_nm, point.y_nm);
                    assert!(gerber.lines().any(|line| line == command), "{suffix} omitted {command}");
                }
            }
        }
    }

    /// A linked polygon encodes a QR-style finder ring with a clear interior.
    #[test]
    fn imports_linked_silkscreen_without_filling_holes() {
        use pcbcraft_geometry::substrate::{BoardPoint, OutlinePath, planar_outline};

        let source = format!(
            r#"{} (gr_poly (pts
                (xy 2 2) (xy 4 4) (xy 4 8) (xy 8 8) (xy 8 4) (xy 4 4)
                (xy 2 2) (xy 10 2) (xy 10 10) (xy 2 10))
                (width 0) (fill yes) (layer "F.SilkS")))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap()
        );
        let imported = import(super::super::import(SCHEMATIC, "Finder ring").unwrap(), &source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("silkscreen polygon")));
        let packed = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&packed).unwrap().project;
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let pieces = view.drawings();
        assert!(pieces.len() > 1);
        let regions = pieces
            .iter()
            .map(|piece| {
                assert!(piece.filled && piece.closed && piece.stroke_nm.is_none());
                planar_outline(&[OutlinePath { closed: true, points: piece.points.iter().map(|p| BoardPoint([p.x_nm, p.y_nm])).collect() }]).unwrap()
            })
            .collect::<Vec<_>>();
        let fill = pcbcraft_geometry::planar::Regions::union_all(&regions).unwrap();
        assert_eq!(fill.contains([6_000_000, 6_000_000]).unwrap(), Some(false));
        assert_eq!(fill.contains([9_000_000, 9_000_000]).unwrap(), Some(true));
        let boundaries = fill.boundaries().unwrap();
        assert_eq!(boundaries.len(), 1);
        assert_eq!(boundaries[0].holes.len(), 1);
    }

    #[test]
    fn repairs_nanometre_spike_on_linked_silk_contour() {
        let source = format!(
            r#"{} (gr_poly (pts
                (xy 2 2) (xy 4 4.01) (xy 6.000001 4) (xy 5.999999 4) (xy 8 4.01)
                (xy 8 8) (xy 4 8) (xy 4 4.01) (xy 2 2) (xy 10 2) (xy 10 10) (xy 2 10))
                (width 0) (fill yes) (layer "B.SilkS")))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap()
        );
        let imported = import(super::super::import(SCHEMATIC, "Quantized ring").unwrap(), &source).unwrap();
        assert!(imported.report.notes().any(|(note, n)| n == 1 && note.contains("collapsing contour edges up to 2 nm")));
        assert!(!imported.report.notes().any(|(note, _)| note.contains("silkscreen polygon left out")));
    }

    /// A layered thermal zone resolves through verified pads and reopens without source fill.
    #[test]
    fn imports_layered_zone_intent_with_a_verified_net() {
        let source = format!(
            r#"{}{OUTLINE}
            (zone (net 3) (net_name "joined") (layers "F.Cu" "B.Cu") (name "Thermal plane")
              (uuid "6b210b06-806f-4d97-9de3-89792481705f") (priority 7)
              (connect_pads (clearance 0.25)) (min_thickness 0.15)
              (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.4) (island_removal_mode 0))
              (polygon (pts (xy 7 7) (xy 23 7) (xy 23 14) (xy 7 14) (xy 7 7)))
              (filled_polygon (layer "F.Cu") (pts (xy 1 1) (xy 2 1) (xy 2 2))))
            (zone (name "Track keepout") (layer "F.Cu") (net 0)
              (keepout (tracks not_allowed)) (polygon (pts (xy 2 2) (xy 5 2) (xy 5 5))))
            (zone (net "missing") (layer "F.Cu")
              (polygon (pts (xy 2 2) (xy 5 2) (xy 5 5)))))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap()
        );
        let imported = import(super::super::import(SCHEMATIC, "Thermal zones").unwrap(), &source).unwrap();
        for (label, reason) in [
            ("Thermal plane", "cached KiCad fill left out"),
            ("Track keepout", "keepout rules are unsupported"),
            ("missing", "no matching schematic net"),
        ] {
            assert!(imported.report.notes().any(|(note, _)| note.contains(label) && note.contains(reason)), "{reason}");
        }
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        let view = project.boards().next().unwrap();
        let [first, second] = view.zones() else { panic!("expected one zone on each copper face") };
        let stack = view.setup().unwrap();
        let layers = stack.copper_stack().map(|row| row.layer).collect::<Vec<_>>();
        assert_eq!(BTreeSet::from([first.layers[0], second.layers[0]]), BTreeSet::from([layers[0], layers[3]]));
        assert_eq!(first.net, second.net);
        assert_eq!(view.zone_net_state(first.net), "active");
        assert_eq!(first.points.len(), 4);
        assert_eq!(first.options, second.options);
        assert_eq!(first.options.priority, 7);
        assert_eq!(first.options.clearance_nm, Some(250_000));
        assert_eq!(first.options.thermal_gap_nm, 300_000);
        assert_eq!(first.options.spoke_width_nm, 400_000);
        assert_eq!(first.options.min_width_nm, 150_000);
        assert!(first.options.remove_unconnected_islands);
        assert_eq!(first.options.connection, board::zones::Connection::Thermal);
        assert_eq!(crate::persistence::encode_packed(project).unwrap(), bytes);
    }

    /// A minimum fill thickness becomes the zone's minimum width. Zero and an absent value leave it
    /// off, and one outside the native range or unreadable is reported instead of dropping the zone.
    #[test]
    fn imported_zones_keep_the_minimum_fill_thickness() {
        for (record, width, reported) in [
            ("", 0, false),
            ("(min_thickness 0)", 0, false),
            ("(min_thickness 0.25)", 250_000, false),
            ("(min_thickness 0.001)", 0, true),
            ("(min_thickness 11)", 0, true),
            ("(min_thickness -0.2)", 0, true),
            ("(min_thickness 0.2 0.3)", 0, true),
        ] {
            let source = format!(
                r#"{}{OUTLINE}
                (zone (net "joined") (layer "F.Cu") (name "Ground") {record}
                  (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.4))
                  (polygon (pts (xy 7 8) (xy 23 8) (xy 23 14) (xy 7 14)))))"#,
                ROUTED_BOARD.strip_suffix(')').unwrap()
            );
            let imported = import(super::super::import(SCHEMATIC, "Minimum fill").unwrap(), &source).unwrap();
            assert_eq!(imported.report.notes().any(|(note, _)| note.contains("minimum fill thickness")), reported, "{record}");
            let [zone] = &imported.project.board.zones[..] else { panic!("expected one imported zone") };
            assert_eq!(zone.options.min_width_nm, width, "{record}");
        }
    }

    /// An omitted island policy drops disconnected copper just like explicit mode zero. Mode 2
    /// keeps connected islands and removes isolated ones below `island_area_min` (mm²); mode 2
    /// without that value, or with one beyond the native limit, leaves the zone out.
    #[test]
    fn imported_zones_keep_kicad_default_island_removal() {
        let source = |policy: &str| {
            format!(
                r#"{}{OUTLINE}
                (zone (net "joined") (layer "F.Cu") (name "Island policy")
                  (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.4) {policy})
                  (polygon (pts (xy 7 8) (xy 23 8) (xy 23 14) (xy 7 14)))))"#,
                ROUTED_BOARD.strip_suffix(')').unwrap()
            )
        };
        for (policy, remove, limit) in [
            ("", true, 0),
            ("(island_removal_mode 0)", true, 0),
            ("(island_removal_mode 1)", false, 0),
            ("(island_removal_mode 1) (island_area_min 2)", false, 0),
            ("(island_removal_mode 2) (island_area_min 0)", false, 0),
            ("(island_removal_mode 2) (island_area_min 2)", false, 2_000_000_000_000),
            ("(island_removal_mode 2) (island_area_min 0.0000005)", false, 500_000),
            ("(island_removal_mode 2) (island_area_min 1000000)", false, 1_000_000_000_000_000_000),
        ] {
            let imported = import(super::super::import(SCHEMATIC, "Zone island policy").unwrap(), &source(policy)).unwrap();
            assert!(!imported.report.notes().any(|(note, _)| note.contains("zone left out")), "{policy}");
            let bytes = crate::persistence::encode_packed(imported.project).unwrap();
            let reopened = crate::persistence::decode_packed(&bytes).unwrap().project;
            let view = reopened.boards().next().unwrap();
            let [zone] = view.zones() else { panic!("expected one imported zone") };
            assert_eq!(zone.options.remove_unconnected_islands, remove, "{policy}");
            assert_eq!(zone.options.min_unconnected_island_area_nm2, limit, "{policy}");
            assert_eq!(zone.options.min_island_area_nm2, 0, "{policy}: connected islands keep their copper");
            let documents = crate::persistence::encode_documents(reopened).unwrap();
            let board: serde_json::Value = serde_json::from_slice(&documents[&crate::persistence::test_board_path(&documents)]).unwrap();
            // Only a set limit needs the newer board header; other policies keep their format.
            assert_eq!(board["format"] == "pcbcraft-board/73", limit > 0, "{policy}: {}", board["format"]);
        }
        for (policy, reason) in [
            ("(island_removal_mode 2)", "has no island_area_min value"),
            ("(island_removal_mode 2) (island_area_min -1)", "invalid island_area_min"),
            ("(island_removal_mode 2) (island_area_min 1 2)", "invalid island_area_min"),
            ("(island_removal_mode 2) (island_area_min 1000000.000001)", "island area at most 1 m²"),
            ("(island_removal_mode 2) (island_area_min 1e8)", "invalid island_area_min"),
        ] {
            let imported = import(super::super::import(SCHEMATIC, "Zone island policy").unwrap(), &source(policy)).unwrap();
            let left_out = |note: &str| note.contains("Island policy") && note.contains(reason) && note.contains("zone left out");
            assert!(imported.report.notes().any(|(note, _)| left_out(note)), "{policy}");
            assert!(imported.project.boards().next().unwrap().zones().is_empty(), "{policy}");
        }
    }

    /// A hatched zone keeps its line width, gap and angle, and the report names the settings left
    /// out, including a moved grid origin. One without both lengths, or with an unknown fill mode,
    /// is left out.
    #[test]
    fn imports_the_grid_of_a_hatched_zone() {
        let source_with = |fill: &str, extra: &str| {
            format!(
                r#"{}{OUTLINE}
                (zone (net "joined") (layer "F.Cu") (name "Grid") {extra}
                  (fill yes {fill} (thermal_gap 0.3) (thermal_bridge_width 0.4))
                  (polygon (pts (xy 7 8) (xy 23 8) (xy 23 14) (xy 7 14)))))"#,
                ROUTED_BOARD.strip_suffix(')').unwrap()
            )
        };
        let source = |fill: &str| source_with(fill, "");
        for (orientation, angle) in [("", 0), ("(hatch_orientation 45)", 45_000), ("(hatch_orientation -20)", 70_000), ("(hatch_orientation 90)", 0)]
        {
            let fill = format!("(mode hatch) (hatch_thickness 0.3) (hatch_gap 0.9) {orientation} (hatch_min_hole_area 0.15)");
            let imported = import(super::super::import(SCHEMATIC, "Hatched zone").unwrap(), &source(&fill)).unwrap();
            assert!(imported.report.notes().any(|(note, _)| note.contains("Grid") && note.contains("minimum opening area left out")));
            let view = imported.project.boards().next().unwrap();
            let [zone] = view.zones() else { panic!("expected one imported zone") };
            assert_eq!(zone.options.hatch, Some(board::zones::Hatch { line_width_nm: 300_000, gap_nm: 900_000, angle_mdeg: angle }), "{orientation}");
            assert!(!imported.report.notes().any(|(note, _)| note.contains("grid position")));
        }
        let fill = "(mode hatch) (hatch_thickness 0.3) (hatch_gap 0.9)";
        let moved = source_with(fill, r#"(property (layer "F.Cu") (hatch_position (xy 0.2 0.3)))"#);
        let imported = import(super::super::import(SCHEMATIC, "Hatched zone").unwrap(), &moved).unwrap();
        assert!(imported.report.notes().any(|(note, _)| note.contains("Grid") && note.contains("hatch grid position left out")));
        assert!(imported.project.boards().next().unwrap().zones()[0].options.hatch.is_some());
        for (fill, reason) in [
            ("(mode hatch) (hatch_gap 0.9)", "hatched fill has no line width"),
            ("(mode hatch) (hatch_thickness 0.3)", "hatched fill has no gap"),
            ("(mode dots)", "unknown fill mode"),
        ] {
            let imported = import(super::super::import(SCHEMATIC, "Hatched zone").unwrap(), &source(fill)).unwrap();
            assert!(imported.report.notes().any(|(note, _)| note.contains(reason)), "{fill}");
            assert!(imported.project.boards().next().unwrap().zones().is_empty(), "{fill}");
        }
    }

    /// Hatched zones that fill the native zone capacity ahead of a solid zone in the file do not
    /// displace it: the solid zone is imported and the last hatched one is reported left out.
    #[test]
    fn hatched_zones_do_not_take_capacity_from_a_later_solid_zone() {
        let zone = |x: f64, y: f64, fill: &str| {
            format!(
                r#"(zone (net "joined") (layer "F.Cu") (fill yes {fill})
                  (polygon (pts (xy {x} {y}) (xy {} {y}) (xy {} {}) (xy {x} {}))))"#,
                x + 0.8,
                x + 0.8,
                y + 0.3,
                y + 0.3
            )
        };
        let hatched = (0..board::zones::MAX_ZONES)
            .map(|index| zone(7.0 + (index % 16) as f64, 8.0 + (index / 16) as f64 * 0.375, "(mode hatch) (hatch_thickness 0.3) (hatch_gap 0.9)"))
            .collect::<String>();
        let source = format!("{}{OUTLINE}{hatched}{})", ROUTED_BOARD.strip_suffix(')').unwrap(), zone(20.0, 13.0, ""));
        let imported = import(super::super::import(SCHEMATIC, "Hatched zones").unwrap(), &source).unwrap();
        let zones = imported.project.boards().next().unwrap().zones();
        assert_eq!(zones.len(), board::zones::MAX_ZONES);
        assert_eq!(zones.iter().filter(|zone| zone.options.hatch.is_none()).count(), 1);
        assert_eq!(imported.report.notes().filter(|(note, _)| note.contains("native board zone capacity reached")).count(), 1);
    }

    /// Saved reference geometry can corroborate contacts or report a changed physical partition.
    #[test]
    fn compares_cached_zone_contacts_with_native_refill() {
        // Move the second resistor to the front, then leave the joined pads to the pour.
        let placements = ROUTED_BOARD
            .split_once("        (arc ")
            .unwrap()
            .0
            .replace(r#"(layer "B.Cu") (at 20 10)"#, r#"(layer "F.Cu") (at 20 10)"#)
            .replace(r#"(layers "B.Cu")"#, r#"(layers "F.Cu")"#);
        let fixture = format!(
            r#"{placements}{OUTLINE}
            (zone (net "joined") (layer "F.Cu") (name "Signal pour")
              (connect_pads (clearance 0.25))
              (fill yes (thermal_gap 0.25) (thermal_bridge_width 0.3))
              (polygon (pts (xy 7 8) (xy 23 8) (xy 23 12) (xy 7 12)))
              (filled_polygon (layer "F.Cu") (pts (xy 7 8) (xy 23 8) (xy 23 12) (xy 7 12)))))"#
        );
        let import_fixture = |source: &str| import(super::super::import(SCHEMATIC, "Reference fill").unwrap(), source).unwrap();
        let matched = import_fixture(&fixture);
        let has = |report: &crate::kicad_import::Report, query: &str| report.notes().any(|(note, _)| note.contains(query));
        assert!(has(&matched.report, "native refill matches cached KiCad island contact sets"));
        let shrunk = fixture.replace(
            r#"(filled_polygon (layer "F.Cu") (pts (xy 7 8) (xy 23 8) (xy 23 12)"#,
            r#"(filled_polygon (layer "F.Cu") (pts (xy 7 8) (xy 15 8) (xy 15 12)"#,
        );
        let mismatch = import_fixture(&shrunk);
        assert!(has(&mismatch.report, "Signal pour\" on F.Cu: native refill differs"));
        assert!(has(&mismatch.report, "board copper connectivity differs"));
        let stale = import_fixture(&fixture.replace("(fill yes", "(fill"));
        assert!(has(&stale.report, "unsupported or over-budget cached fill"));
        assert!(!has(&stale.report, "native refill matches"));
        let bytes = crate::persistence::encode_packed(mismatch.project).unwrap();
        let reopened = crate::persistence::decode_packed(&bytes).unwrap().project;
        let view = reopened.boards().next().unwrap();
        assert_eq!(view.zones().len(), 1);
        let no_pour = view.copper().unwrap();
        assert_eq!(no_pour.pads.values().copied().collect::<BTreeSet<_>>().len(), 4);
    }

    /// Compare copper that meets the middle of an arc away from either end cap.
    #[test]
    fn compares_cached_zone_contacts_at_a_circular_track_sweep() {
        let fixture = format!(
            r#"{}{OUTLINE}
            (zone (net "joined") (layer "F.Cu") (name "Arc pour")
              (connect_pads yes (clearance 0.25))
              (fill yes (thermal_gap 0.25) (thermal_bridge_width 0.3))
              (polygon (pts (xy 10.8 8) (xy 11.2 8) (xy 11.2 9.5) (xy 10.8 9.5)))
              (filled_polygon (layer "F.Cu") (pts (xy 10.8 8) (xy 11.2 8) (xy 11.2 9.5) (xy 10.8 9.5)))))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap()
        );
        let import_fixture = |source: &str| import(super::super::import(SCHEMATIC, "Arc reference fill").unwrap(), source).unwrap();
        let matched = import_fixture(&fixture);
        assert!(matched.report.notes().any(|(note, _)| note.contains("native refill matches cached KiCad island contact sets")));

        let shrunk = fixture.replace(
            r#"(filled_polygon (layer "F.Cu") (pts (xy 10.8 8) (xy 11.2 8) (xy 11.2 9.5) (xy 10.8 9.5)))"#,
            r#"(filled_polygon (layer "F.Cu") (pts (xy 10.8 8) (xy 11.2 8) (xy 11.2 8.5) (xy 10.8 8.5)))"#,
        );
        let mismatch = import_fixture(&shrunk);
        assert!(mismatch.report.notes().any(|(note, _)| note.contains("Arc pour") && note.contains("native refill differs")));
    }

    const STACKUP: &str = r#"
        (general (thickness 1.36))
        (setup (stackup
          (layer "F.Mask" (thickness 0.01))
          (layer "F.Cu" (type "copper") (thickness 0.035))
          (layer "dielectric 1" (type "prepreg") (thickness 0.4 locked) (material "Glass laminate") (epsilon_r 4.5) (loss_tangent 0.02))
          (layer "In1.Cu" (type "copper") (thickness 0.035))
          (layer "dielectric 2" (type "core") (thickness 0.4) (material "Glass laminate") (epsilon_r 4.5) (loss_tangent 0.02))
          (layer "In2.Cu" (type "copper") (thickness 0.035))
          (layer "dielectric 3" (type "prepreg") (thickness 0.4) (material "Glass laminate") (epsilon_r 4.5) (loss_tangent 0.02))
          (layer "B.Cu" (type "copper") (thickness 0.035))
          (copper_finish "None")))"#;

    /// A native arc edit must retain the routed connectivity, stack and unrelated geometry.
    #[test]
    fn routed_import_survives_native_edit_and_offline_reopen() {
        use crate::{
            Session,
            board::arc::SET_ARCS,
            persistence::{decode_packed, encode_packed},
        };
        let source = format!("{}{OUTLINE}{STACKUP})", ROUTED_BOARD.strip_suffix(')').unwrap());
        let imported = import(super::super::import(SCHEMATIC, "Routed board").unwrap(), &source).unwrap();
        let before = imported.project;
        let target = before.board_target().unwrap();
        let view = before.board_view(target).unwrap();
        let setup = view.setup().unwrap();
        assert_eq!(setup.stackup().finished_thickness_nm, Some(1_360_000));
        assert_eq!(setup.laminate_thickness_nm(), Some(1_340_000));
        assert_eq!(setup.copper_stack().map(|layer| layer.finished.unwrap().thickness_nm).collect::<Vec<_>>(), [35_000; 4]);
        assert_eq!(setup.materials().len(), 1);
        let record = &setup.materials()[0].dielectric[0];
        assert_eq!((record.dk_millionths, record.df_millionths, record.frequency_hz), (Some(4_500_000), Some(20_000), None));
        let mut arcs = view.arc_tracks().to_vec();
        arcs[0].width_nm = 225_000;
        let mut session = Session::default();
        session.open_snapshot(before.clone());
        session.apply(SET_ARCS, &json!({"board":target.board,"arcs":arcs,"expected_revision":session.revision()})).unwrap();
        let saved = encode_packed(session.snapshot().unwrap()).unwrap();
        let after = decode_packed(&saved).unwrap().project;
        assert_eq!(encode_packed(after.clone()).unwrap(), saved);
        let after_view = after.board_view(target).unwrap();
        assert_eq!(after_view.drawings(), view.drawings());
        assert_eq!(after_view.setup(), Some(setup));
        assert_eq!(after_view.tracks(), view.tracks());
        assert_eq!(after_view.arc_tracks(), arcs);
        assert_eq!(after_view.vias(), view.vias());
        assert_eq!(after.board.footprints(), before.board.footprints());
        assert_eq!(after_view.copper_with_nets().unwrap(), view.copper_with_nets().unwrap());
        assert_eq!(after.netlist().unwrap().netlist, before.netlist().unwrap().netlist);
    }

    /// A detailed stack whose conductive order differs from the layer table is ambiguous.
    #[test]
    fn imported_stackup_rejects_wrong_copper_order() {
        let invalid = STACKUP.replace("In1.Cu", "In2.Cu");
        let source = format!("{}{invalid})", ROUTED_BOARD.strip_suffix(')').unwrap());
        let error = import(super::super::import(SCHEMATIC, "Invalid stack").unwrap(), &source).unwrap_err().to_string();
        assert!(error.contains("copper layer order"), "{error}");
    }

    const OUTLINE: &str = r#"
        (gr_line (start 2 1) (end 24 1) (layer "Edge.Cuts"))
        (gr_arc (start 25 2) (mid 24.6 1.2) (end 24 1) (layer "Edge.Cuts"))
        (gr_line (start 25 2) (end 25 18) (layer "Edge.Cuts"))
        (gr_line (start 2 18) (end 25 18) (layer "Edge.Cuts"))
        (gr_line (start 2 1) (end 2 18) (layer "Edge.Cuts"))
        (gr_circle (center 20 5) (end 21 5) (layer "Edge.Cuts"))"#;

    #[test]
    fn concave_custom_pad_retains_the_notch_through_reopen_and_fabrication() {
        use crate::board::fabrication::review::{LayerRole, Mark, Package};
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 25 25) (layer "Edge.Cuts"))
          (footprint "Original:Concave" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "1" smd custom (at 0 0) (size 0.3 0.3) (layers "F.Cu" "F.Mask")
              (options (clearance outline) (anchor rect))
              (primitives (gr_poly (pts (xy -1 -1) (xy 2 -1) (xy 2 0.5) (xy 0.5 0.5) (xy 0.5 2) (xy -1 2))
                (width 0) (fill yes))))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Concave fixture").unwrap(), source).unwrap();
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        assert_eq!(crate::persistence::encode_packed(project.clone()).unwrap(), bytes);
        let definition = project.board.definitions.values().next().unwrap();
        assert_eq!(definition.format, definition::CURRENT_FORMAT);
        let editor = crate::authoring::Item::from_footprint(definition).unwrap();
        assert!(editor.footprint().unwrap().pads[0].shape.needs_concave_format());
        let board = project.boards().next().unwrap();
        let land = board.footprints().next().unwrap().pads[0].default_copper_land().unwrap();
        let notch = Point { x_nm: 11_000_000, y_nm: 11_000_000 };
        assert!(!land.contains_point(notch));
        assert!(land.contains_point(Point { x_nm: 11_000_000, y_nm: 10_000_000 }));
        let material = land.contour().planar_region(|p| [p.x_nm, p.y_nm], 0).unwrap();
        assert_eq!(material.area().unwrap().value_nm2.round() as i64, 6_750_000_000_000);

        let artifact = crate::board::fabrication::zip(&board.fabrication_outputs().unwrap()).unwrap();
        let package = Package::read(&artifact).unwrap();
        let front = package.layers.iter().find(|layer| layer.role == LayerRole::TopCopper).unwrap();
        assert!(front.marks.iter().any(|mark| matches!(mark, Mark::Polygon(points) if points.len() == 6
            && points.contains(&Point { x_nm: 10_500_000, y_nm: -10_500_000 }))));
    }

    #[test]
    fn compound_straight_pad_preserves_the_exact_copper_outline() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Compound" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "1" smd custom (at 0 0) (size 0.3 0.3) (layers "F.Cu" "F.Mask")
              (options (clearance outline) (anchor rect))
              (primitives
                 (gr_rect (start -1 -1) (end 2 0.5) (width 0) (fill yes))
                 (gr_poly (pts (xy -1 0) (xy 0.5 0) (xy 0.5 2) (xy -1 2)) (width 0) (fill yes))))))"#;
        let fresh = || super::super::import(MECHANICAL_SCHEMATIC, "Straight compound pad").unwrap();
        let imported = import(fresh(), source).unwrap();
        assert!(imported.report.notes().any(|(note, count)| note.contains("pieces merged into a single copper outline") && count == 1));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        let board = project.boards().next().unwrap();
        let land = board.footprints().next().unwrap().pads[0].default_copper_land().unwrap();
        let shape = land.contour().planar_region(|p| [p.x_nm, p.y_nm], 0).unwrap();
        assert_eq!(shape.area().unwrap().value_nm2.round() as i64, 6_750_000_000_000);
        assert_eq!(shape.contains([10_800_000, 11_000_000]).unwrap(), Some(false));
        assert_eq!(shape.contains([10_000_000, 11_000_000]).unwrap(), Some(true));
        assert_eq!(crate::persistence::encode_packed(project).unwrap(), bytes);

        let disjoint = source.replace("(xy -1 0) (xy 0.5 0) (xy 0.5 2) (xy -1 2)", "(xy -1 3) (xy 0.5 3) (xy 0.5 4) (xy -1 4)");
        let error = import(fresh(), &disjoint).unwrap_err().to_string();
        assert!(error.contains("continuous outline"), "{error}");
    }

    #[test]
    fn footprint_and_pad_thermal_settings_keep_their_precedence_on_import() {
        use crate::board::pad_process::{Connection, Process};
        let source = r#"(kicad_pcb (version 20260206)
          (footprint "Original:Thermals" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (zone_connect 0) (thermal_gap 0.65) (thermal_width 0.3) (clearance 0.6)
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask") (zone_connection 2) (clearance 0.45))
            (pad "2" smd rect (at 3 0) (size 1 1) (layers "F.Cu" "F.Mask") (thermal_gap 0.45))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Thermal fixture").unwrap(), source).unwrap();
        let definition = imported.project.board.definitions.values().next().unwrap();
        assert_eq!(definition.format, definition::CURRENT_FORMAT);
        let footprint = definition.process.unwrap();
        assert_eq!(
            footprint,
            Process {
                clearance_nm: Some(600_000),
                zone_connection: Some(Connection::None),
                thermal_gap_nm: Some(650_000),
                thermal_spoke_width_nm: Some(300_000),
                thermal_spoke_angle_mdeg: None,
                ..Process::default()
            }
        );
        let pad = |index: usize| definition.pads[index].process.unwrap().inherit(footprint);
        assert_eq!(pad(0).zone_connection, Some(Connection::Solid));
        assert_eq!(pad(0).thermal_gap_nm, Some(650_000));
        assert_eq!(pad(0).clearance_nm, Some(450_000));
        assert_eq!(pad(1).clearance_nm, Some(600_000));
        assert_eq!(pad(1).zone_connection, Some(Connection::None));
        assert_eq!(pad(1).thermal_gap_nm, Some(450_000));
        assert!(
            !imported
                .report
                .notes()
                .any(|(note, _)| note.contains("footprint manufacturing settings") || note.contains("pad manufacturing settings"))
        );
    }

    #[test]
    fn imported_spoke_angles_follow_pad_rotation_on_both_board_faces() {
        let placed = ROUTED_BOARD
            .split_once("(arc (start")
            .unwrap()
            .0
            .replace(r#"(layer "F.Cu") (at 10 10)"#, r#"(layer "F.Cu") (at 10 10 30)"#)
            .replace(
                r#"(pad "2" smd circle (at 0 0) (size 0.8 0.8) (layers "F.Cu")"#,
                r#"(pad "2" smd circle (at 0 0 30) (size 0.8 0.8) (layers "F.Cu") (thermal_bridge_angle 25)"#,
            )
            .replace(
                r#"(pad "1" smd circle (at 0 0) (size 0.8 0.8) (layers "B.Cu")"#,
                r#"(pad "1" smd circle (at 0 0) (size 0.8 0.8) (layers "B.Cu") (thermal_bridge_angle 25)"#,
            );
        let source = format!(
            r#"{placed}{OUTLINE}
           (zone (net "joined") (layers "F.Cu" "B.Cu") (name "Thermal reference")
             (connect_pads (clearance 0.25))
             (fill yes (thermal_gap 0.45) (thermal_bridge_width 0.14))
             (polygon (pts (xy 7 3) (xy 23 3) (xy 23 15) (xy 7 15)))))"#
        );
        let imported = import(super::super::import(SCHEMATIC, "Thermal spoke direction").unwrap(), &source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("pad manufacturing settings left out")));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        let board = project.boards().next().unwrap();
        let stack: Vec<_> = board.setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
        let fill = board::fill::compute(board).unwrap();
        for (layer, cx, expected, wrong) in [(stack[0], 10_000_000, 35., 65.), (*stack.last().unwrap(), 20_000_000, 65., 25.)] {
            let zone = fill.zones.iter().find(|zone| zone.layer == layer).unwrap();
            let covers = |angle: f64| {
                let (sin, cos) = angle.to_radians().sin_cos();
                let at = [cx + (700_000. * cos).round() as i64, 10_000_000 + (700_000. * sin).round() as i64];
                zone.islands.iter().any(|island| island.region.contains(at).unwrap() == Some(true))
            };
            assert!(covers(expected), "missing spoke at {expected}° on {layer}");
            assert!(!covers(wrong), "gap filled at {wrong}° on {layer}");
        }
        assert_eq!(crate::persistence::encode_packed(project).unwrap(), bytes);
    }

    /// An imported zone whose minimum fill thickness exceeds a pad's spoke-width override keeps
    /// that pad connected (#1602): the native fill draws its spokes at the minimum width, so the
    /// minimum-width trim keeps all four, each spanning 0.24 mm midway across the thermal gap.
    #[test]
    fn imported_spokes_below_the_minimum_fill_thickness_keep_the_pad_connected() {
        let placed = ROUTED_BOARD.split_once("(arc (start").unwrap().0.replace(
            r#"(pad "2" smd circle (at 0 0) (size 0.8 0.8) (layers "F.Cu") (net "joined"))"#,
            r#"(pad "2" smd circle (at 0 0) (size 0.8 0.8) (layers "F.Cu") (net "joined") (thermal_bridge_width 0.15))"#,
        );
        let source = format!(
            r#"{placed}{OUTLINE}
           (zone (net "joined") (layer "F.Cu") (name "Thermal minimum")
             (connect_pads (clearance 0.25)) (min_thickness 0.25)
             (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.3))
             (polygon (pts (xy 7 3) (xy 23 3) (xy 23 15) (xy 7 15)))))"#
        );
        let imported = import(super::super::import(SCHEMATIC, "Thermal minimum").unwrap(), &source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("pad manufacturing settings left out")));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        let board = project.boards().next().unwrap();
        let [zone] = board.zones() else { panic!("expected one imported zone") };
        assert_eq!((zone.options.min_width_nm, zone.options.spoke_width_nm), (250_000, 300_000));
        let fill = board::fill::compute(board).unwrap();
        let [filled] = &fill.zones[..] else { panic!("expected one zone fill") };
        let covered = |x: i64, y: i64| filled.islands.iter().any(|island| island.region.contains([x, y]).unwrap() == Some(true));
        // The pad's edge is 0.4 mm from its centre at (10, 10) mm; the gap runs 0.3 mm beyond it.
        let (centre, mid, half) = (10_000_000, 550_000, 120_000);
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let along = |lateral: i64| [centre + dx * mid + dy * lateral, centre + dy * mid + dx * lateral];
            let [[ax, ay], [bx, by]] = [along(-half), along(half)];
            assert!(covered(ax, ay) && covered(bx, by), "spoke ({dx}, {dy}) narrower than 0.24 mm or missing");
        }
        assert!(!covered(centre + 450_000, centre + 450_000), "the thermal gap stays open between spokes");
        assert!(filled.islands.iter().any(|island| !island.contacts.is_empty()), "the pad joins the zone");
    }

    #[test]
    fn zero_copper_clearance_preserves_legacy_inheritance_and_modern_override() {
        let source = |version, footprint_clearance| {
            format!(
                r#"(kicad_pcb (version {version})
          (footprint "Original:Clearance" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (clearance {footprint_clearance})
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (clearance 0))))"#
            )
        };
        let convert = |version, clearance| {
            let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Clearance fixture").unwrap(), &source(version, clearance)).unwrap();
            let definition = imported.project.board.definitions.values().next().unwrap();
            (definition.process.and_then(|p| p.clearance_nm), definition.pads[0].process.and_then(|p| p.clearance_nm))
        };
        assert_eq!(convert(20240201, "0.6"), (Some(600_000), None));
        assert_eq!(convert(20240201, "0"), (None, None));
        assert_eq!(convert(20240202, "0"), (Some(0), Some(0)));
    }

    #[test]
    fn footprint_dimension_board_anchors_reopen_and_follow_placement() {
        use crate::board::user_artwork::{Artwork, Dimension, DimensionUnits};
        let source = r#"(kicad_pcb (version 20260206)
          (footprint "Original:Dimension" (layer "F.Cu") (at 10 10 90) (attr board_only) (property "Reference" "H1")
            (dimension (type aligned) (layer "Dwgs.User")
              (pts (xy 11 12) (xy 15 12))
              (height 2)
              (gr_text "4.00 mm" (at 13 14.8) (layer "Dwgs.User") (effects (font (size 1 1) (thickness 0.15))))
              (format (units 2) (units_format 1) (precision 2))
              (style (thickness 0.15) (arrow_length 0.6) (text_position_mode 2) (extension_height 0) (extension_offset 0)))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Dimension fixture").unwrap(), source).unwrap();
        assert!(imported.report.notes().any(|(note, _)| note.contains("dimension presentation converted")));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        assert_eq!(crate::persistence::encode_packed(project.clone()).unwrap(), bytes);
        let definition = project.board.definitions.values().next().unwrap();
        let [Artwork::Dimension(note)] = definition.layer_artwork.as_slice() else { panic!("expected native dimension") };
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        assert_eq!(note.dimension, Dimension::Aligned { from: point(-2_000_000, 1_000_000), to: point(-2_000_000, 5_000_000), offset_nm: 2_000_000 },);
        assert_eq!(note.label_at, Some(point(-4_800_000, 3_000_000)));
        assert_eq!((note.units, note.precision), (Some(DimensionUnits::Mm), Some(2)));

        let mut session = crate::Session::default();
        session.open_snapshot(project);
        let view = session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
        let span = vec![point(11_000_000, 14_000_000), point(15_000_000, 14_000_000)];
        assert!(view.user_graphics.iter().any(|graphic| graphic.points == span));
        session
            .apply(
                crate::SET_FOOTPRINT_TRANSFORM,
                &serde_json::json!({
                    "footprint":view.id, "x_nm":20_000_000, "y_nm":15_000_000, "side":"front", "rotation":90,
                    "expected_revision":session.revision(),
                }),
            )
            .unwrap();
        let moved = session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
        let moved_span = vec![point(21_000_000, 19_000_000), point(25_000_000, 19_000_000)];
        assert!(moved.user_graphics.iter().any(|graphic| graphic.points == moved_span));
    }

    /// Front properties and legacy back references generate the same physical paths
    /// used by Layout, 3D, and fabrication, including after a save and placement move.
    #[test]
    fn printed_footprint_references_keep_their_face_and_follow_the_footprint() {
        use crate::board::setup::Side;

        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 40 40) (layer "Edge.Cuts"))
          (footprint "Test:Front" (layer "F.Cu") (at 10 10 90) (attr board_only)
            (property "Reference" "R1" (at 4 -3 90) (layer "F.SilkS") (effects (font (size 0.6 0.6) (thickness 0.1))))
            (pad "1" smd rect (at 0 0 90) (size 1 1) (layers "F.Cu")))
          (footprint "Test:Back" (layer "B.Cu") (at 20 20 180) (attr board_only)
            (fp_text reference "R2" (at -4 3 135) (layer "B.SilkS") (effects (font (size 0.6 0.6) (thickness 0.1)) (justify mirror)))
            (pad "1" smd rect (at 0 0 180) (size 1 1) (layers "B.Cu")))
          (footprint "Test:Hidden" (layer "F.Cu") (at 29 29) (attr board_only)
            (property "Reference" "R3" (at 3 3) (layer "F.SilkS") (hide yes) (effects (font (size 0.6 0.6) (thickness 0.1))))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu"))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Printed references").unwrap(), source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("artwork left out") || note.contains("printed reference")));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        assert_eq!(crate::persistence::encode_packed(project.clone()).unwrap(), bytes);
        let mut session = crate::Session::default();
        session.open_snapshot(project);
        let view = session.project().unwrap().boards().next().unwrap();
        let footprints: Vec<_> = view.footprints().collect();
        for (reference, side, target) in [("R1", Side::Front, [7_000_000, 6_000_000]), ("R2", Side::Back, [24_000_000, 17_000_000])] {
            let footprint = footprints.iter().find(|footprint| footprint.reference == reference).unwrap();
            let printed: Vec<_> = footprint.graphics.iter().filter(|graphic| graphic.reference).collect();
            assert!(!printed.is_empty(), "{reference}");
            assert!(printed.iter().all(|graphic| graphic.side == side && graphic.stroke_nm == Some(100_000)));
            assert!(
                printed
                    .iter()
                    .flat_map(|graphic| &graphic.points)
                    .all(|point| { (point.x_nm - target[0]).abs() < 1_000_000 && (point.y_nm - target[1]).abs() < 1_000_000 }),
                "{reference} ink must remain near its rotated source anchor"
            );
        }
        let hidden = footprints.iter().find(|footprint| footprint.reference == "R3").unwrap();
        assert!(!hidden.reference_appearance.visible);
        assert!(!hidden.graphics.iter().any(|graphic| graphic.reference));
        let outputs = view.fabrication_outputs().unwrap();
        for face in ["Top", "Bottom"] {
            let filename = format!("-Silkscreen_{face}.gbr");
            let gerber = outputs.iter().find(|file| file.name.ends_with(&filename)).unwrap();
            assert!(gerber.contents.contains("D01*"));
        }

        let first = footprints.iter().find(|footprint| footprint.reference == "R1").unwrap();
        let first_id = first.id.clone();
        let before = first.graphics.iter().find(|graphic| graphic.reference).unwrap().points[0];
        session
            .apply(
                crate::SET_FOOTPRINT_TRANSFORM,
                &serde_json::json!({
                    "footprint":first_id, "x_nm":12_000_000, "y_nm":13_000_000, "side":"front", "rotation":90,
                    "expected_revision":session.revision(),
                }),
            )
            .unwrap();
        let moved = session.project().unwrap().boards().next().unwrap().footprints().find(|footprint| footprint.id == first_id).unwrap();
        let after = moved.graphics.iter().find(|graphic| graphic.reference).unwrap().points[0];
        assert_eq!((after.x_nm - before.x_nm, after.y_nm - before.y_nm), (2_000_000, 3_000_000));
    }

    /// A visible silkscreen Reference becomes the definition's default printed reference, so a
    /// library fork keeps "Generate silkscreen reference" on with the same offset, and the
    /// placed ink stays where it was. A hidden Reference leaves the definition without one.
    #[test]
    fn visible_printed_reference_becomes_the_definition_default() {
        // Original fixture shaped like a three-lead SMD package, written for this test.
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Three_Lead" (layer "F.Cu") (at 10 10)
            (property "Reference" "Q1" (at 0 -2.5 0) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15))))
            (pad "1" smd rect (at -1 1 0) (size 0.9 0.8) (layers "F.Cu"))
            (pad "2" smd rect (at 1 1 0) (size 0.9 0.8) (layers "F.Cu"))
            (pad "3" smd rect (at 0 -1 0) (size 0.9 0.8) (layers "F.Cu")))
          (footprint "Original:Hidden_Ref" (layer "F.Cu") (at 20 20)
            (property "Reference" "Q2" (at 0 -2.5 0) (layer "F.SilkS") (hide yes) (effects (font (size 1 1) (thickness 0.15))))
            (pad "1" smd rect (at 0 0 0) (size 0.9 0.8) (layers "F.Cu"))))"#;
        let imported = import_standalone("Definition references", source, &mut |_| None).unwrap();
        let project = imported.project;
        let definition = |reference: &str| {
            let placed = project.board.footprints().iter().find(|f| f.board_reference.as_deref() == Some(reference)).unwrap();
            (placed, project.board.definition_for(placed).unwrap())
        };
        let (placed, visible) = definition("Q1");
        assert_eq!(visible.reference.as_deref(), Some("pcbcraft-technical-1"));
        let offset = visible.reference_offset.expect("the source anchor is not the automatic one");
        assert!(
            placed.reference_offset.is_none_or(|rest| rest.x_nm.abs() < 300_000 && rest.y_nm.abs() < 300_000),
            "the definition default carries the offset; the placement keeps only the glyph difference from REF"
        );
        visible.validate().unwrap();
        let item = crate::authoring::Item::from_footprint(visible).unwrap();
        assert_eq!((item.reference_font.as_deref(), item.reference_offset), (Some("pcbcraft-technical-1"), Some(offset)));
        let (_, hidden) = definition("Q2");
        assert_eq!((hidden.reference.as_deref(), hidden.reference_offset), (None, None));

        let mut session = crate::Session::default();
        session.open_snapshot(project.clone());
        let view = session.project().unwrap().boards().next().unwrap();
        let footprint = view.footprints().find(|footprint| footprint.reference == "Q1").unwrap();
        let ink: Vec<_> = footprint.graphics.iter().filter(|graphic| graphic.reference).flat_map(|graphic| &graphic.points).collect();
        assert!(!ink.is_empty());
        let top = ink.iter().map(|point| point.y_nm).min().unwrap();
        let bottom = ink.iter().map(|point| point.y_nm).max().unwrap();
        assert!((top + bottom) / 2 - 7_500_000 < 300_000 && 7_500_000 - (top + bottom) / 2 < 300_000, "ink centred near the source anchor");
    }

    /// A library fork previews its reference with the default print settings, so a larger source
    /// reference calibrates the definition default to centre that preview on the source ink, and
    /// the placement keeps the rest of the displacement so the board ink does not move.
    #[test]
    fn larger_printed_reference_calibrates_the_definition_default_for_the_library_preview() {
        // Original fixture shaped like a three-lead SMD package, written for this test.
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Three_Lead" (layer "F.Cu") (at 10 10)
            (property "Reference" "g1" (at 0 -3 0) (layer "F.SilkS") (effects (font (size 2 2) (thickness 0.3))))
            (pad "1" smd rect (at -1 1 0) (size 0.9 0.8) (layers "F.Cu"))
            (pad "2" smd rect (at 1 1 0) (size 0.9 0.8) (layers "F.Cu"))
            (pad "3" smd rect (at 0 -1 0) (size 0.9 0.8) (layers "F.Cu"))))"#;
        let imported = import_standalone("Library reference preview", source, &mut |_| None).unwrap();
        let project = imported.project;
        let placed = project.board.footprints().iter().find(|f| f.board_reference.as_deref() == Some("g1")).unwrap();
        let definition = project.board.definition_for(placed).unwrap();
        let centre = |points: Vec<(i64, i64)>| {
            let (xs, ys): (Vec<_>, Vec<_>) = points.into_iter().unzip();
            ((xs.iter().min().unwrap() + xs.iter().max().unwrap()) / 2, (ys.iter().min().unwrap() + ys.iter().max().unwrap()) / 2)
        };
        let (preview, _) = definition.reference_preview("REF", Default::default(), board::DEFAULT_REFERENCE_OFFSET);
        let (x, y) = centre(preview.iter().flatten().map(|point| (point.x_nm, point.y_nm)).collect());
        assert!(x.abs() < 20_000 && (y + 3_000_000).abs() < 20_000, "library preview centred on the source anchor, got ({x}, {y})");

        let mut session = crate::Session::default();
        session.open_snapshot(project.clone());
        let view = session.project().unwrap().boards().next().unwrap();
        let footprint = view.footprints().find(|footprint| footprint.reference == "g1").unwrap();
        let (x, y) = centre(
            footprint
                .graphics
                .iter()
                .filter(|graphic| graphic.reference)
                .flat_map(|graphic| &graphic.points)
                .map(|point| (point.x_nm, point.y_nm))
                .collect(),
        );
        assert!((x - 10_000_000).abs() < 100_000 && (y - 7_000_000).abs() < 100_000, "board ink stays on the source anchor, got ({x}, {y})");
    }

    #[test]
    fn footprint_fabrication_artwork_dimensions_and_fields_follow_their_faces() {
        use crate::board::{
            setup::{LayerPurpose, Side},
            user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose},
        };
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Fab notes" (layer "F.Cu") (at 10 10 90) (attr board_only) (property "Reference" "H1")
            (fp_rect (start -2 -1) (end 2 1) (stroke (width 0) (type solid)) (fill yes) (layer "F.Fab"))
            (property "Material" "Copper" (at 0 -4 0) (layer "B.Fab")
               (effects (font (size 1 1) (thickness 0.15)) (justify mirror)))
            (dimension (type aligned) (layer "B.Fab")
              (pts (xy 11 12) (xy 15 12)) (height 2)
              (gr_text "4.00 mm" (at 13 14.8) (layer "B.Fab") (effects (font (size 1 1) (thickness 0.15))))
              (format (units 2) (units_format 1) (precision 2))
              (style (thickness 0.15) (arrow_length 0.6) (text_position_mode 2) (extension_height 0) (extension_offset 0)))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Fabrication artwork").unwrap(), source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("artwork left out") || note.contains("unsupported layer")));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        assert_eq!(crate::persistence::encode_packed(project.clone()).unwrap(), bytes);
        let definition = project.board.definitions.values().next().unwrap();
        let fabrication = |side| LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side };
        let [Artwork::Shape { layer, .. }, Artwork::Dimension(note)] = definition.layer_artwork.as_slice() else {
            panic!("expected the filled outline and reference dimension")
        };
        assert_eq!(*layer, fabrication(LocalSide::Mounting));
        assert_eq!(note.layer, fabrication(LocalSide::Opposite));
        assert_eq!(definition.fields[0].layer, Some(fabrication(LocalSide::Opposite)));

        let mut session = crate::Session::default();
        session.open_snapshot(project);
        let view = session.project().unwrap().boards().next().unwrap();
        let face = |side| view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Fabrication && layer.side == Some(side)).unwrap().id;
        let (front, back) = (face(Side::Front), face(Side::Back));
        let placed = view.footprints().next().unwrap();
        assert!(placed.user_graphics.iter().any(|path| path.layer == front && !path.triangles.is_empty()));
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        assert!(placed.user_graphics.iter().any(|path| path.layer == back && path.points == [p(11_000_000, 14_000_000), p(15_000_000, 14_000_000)]));
        let id = placed.id.clone();
        session
            .apply(
                crate::SET_FOOTPRINT_TRANSFORM,
                &serde_json::json!({
                    "footprint": id, "x_nm": 10_000_000, "y_nm": 10_000_000, "rotation": 270, "side": "back",
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        let flipped = session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
        assert!(flipped.user_graphics.iter().any(|path| path.layer == back && !path.triangles.is_empty()));
        assert!(flipped.user_graphics.iter().any(|path| path.layer == front && path.points == [p(9_000_000, 14_000_000), p(5_000_000, 14_000_000)]));
    }

    #[test]
    fn covered_ring_line_and_arc_preserve_a_compound_pads_exact_outer_copper() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:CoveredPrimitives" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "1" smd custom (at 0 0) (size 0.500001 0.500001) (layers "F.Cu")
              (options (clearance outline) (anchor rect))
              (primitives
                (gr_circle (center 1 0) (end 2 0) (width 0.15) (fill no))
                (gr_line (start 0 0) (end 1 0) (width 0.2))
                (gr_arc (start 2.000001 0) (mid 1 1) (end 0 0) (width 0.25))
                (gr_poly (pts (xy -1.5 -1.5) (xy 3 -1.5) (xy 3 2) (xy -1.5 2)) (width 0) (fill yes))))))"#;
        let fresh = || super::super::import(MECHANICAL_SCHEMATIC, "Mixed custom pad").unwrap();
        let imported = import(fresh(), source).unwrap();
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        let definition = project.board.definitions.values().next().unwrap();
        let PadShape::Polygon { points, stroke_nm: 0 } = &definition.pads[0].shape else { panic!("expected the exact outer polygon") };
        assert_eq!(points.len(), 4);
        for (x_nm, y_nm) in [(-1_500_000, -1_500_000), (-1_500_000, 2_000_000), (3_000_000, -1_500_000), (3_000_000, 2_000_000)] {
            assert!(points.contains(&Point { x_nm, y_nm }));
        }
        assert_eq!(crate::persistence::encode_packed(project).unwrap(), bytes);

        let exposed = source.replace("(center 1 0) (end 2 0)", "(center 1 0) (end 2.5 0)");
        let imported = import(fresh(), &exposed).unwrap();
        let archive = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&archive).unwrap().project;
        let definition = project.board.definitions.values().next().unwrap();
        assert!(matches!(&definition.pads[0].shape, PadShape::Compound { .. }));
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let placed = board.footprints().next().unwrap();
        let pad = placed.pads[0].default_copper_land().unwrap();
        assert!(pad.contains_point(Point { x_nm: 11_000_000, y_nm: 8_460_000 }));
        assert!(!pad.contains_point(Point { x_nm: 11_000_000, y_nm: 8_400_000 }));
        let outputs = board.fabrication_outputs().unwrap();
        let copper = outputs.iter().find(|output| output.name.ends_with("-Top.gbr")).unwrap();
        assert!(copper.contents.contains("G36*") && (copper.contents.contains("G02*") || copper.contents.contains("G03*")));
    }

    #[test]
    fn imported_compound_ring_preserves_hole_and_off_anchor_clearance() {
        use crate::board::drc::{Kind, Rules};
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Ring" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "1" smd custom (at 0 0) (size 0.20 0.20) (layers "F.Cu" "F.Mask" "F.Paste")
              (solder_mask_margin 0.03) (solder_paste_margin -0.03)
              (options (clearance outline) (anchor circle))
              (primitives (gr_circle (center 0.6 0) (end 1.2 0) (width 0.16) (fill no)))))
          (segment (start 10.5 10) (end 10.7 10) (width 0.15) (layer "F.Cu")
            (uuid "aaaaaaaa-0000-4000-8000-000000000001"))
          (segment (start 11.5 10) (end 11.8 10) (width 0.15) (layer "F.Cu")
            (uuid "aaaaaaaa-0000-4000-8000-000000000002")))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Compound ring").unwrap(), source).unwrap();
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let reopened = crate::persistence::decode_packed(&bytes).unwrap().project;
        assert_eq!(crate::persistence::encode_packed(reopened.clone()).unwrap(), bytes);
        let board = reopened.board_view(reopened.board_target().unwrap()).unwrap();
        let footprint = board.footprints().next().unwrap();
        let pad = &footprint.pads[0];
        let inner = Point { x_nm: 10_600_000, y_nm: 10_000_000 };
        let copper = pad.default_copper_land().unwrap();
        assert!(!copper.contains_point(inner));
        assert!(copper.contains_point(Point { x_nm: 11_220_000, y_nm: inner.y_nm }));
        for paste in [false, true] {
            let aperture = pad.aperture_override(board::setup::Side::Front, paste).flatten().unwrap();
            assert!(!aperture.contains_point(inner));
            assert_eq!(aperture.analytic_material().unwrap().boundaries().unwrap()[0].holes.len(), 1);
        }
        let check = board.check_design(Rules::default());
        assert_eq!(check.counts.get(&Kind::UnsupportedGeometry), None, "{check:?}");
        let violation = check.violations.iter().find(|item| item.kind == Kind::Clearance).unwrap();
        assert!(violation.items.iter().any(|id| id.ends_with("000000000002")), "{check:?}");
        assert!(
            check.violations.iter().all(|item| item.kind != Kind::Clearance || item.items.iter().all(|id| !id.ends_with("000000000001"))),
            "{check:?}"
        );

        for layer in ["-Top.gbr", "-Mask_Top.gbr", "-Paste_Top.gbr"] {
            let files = board.fabrication_outputs().unwrap();
            let file = &files.iter().find(|output| output.name.ends_with(layer)).unwrap().contents;
            assert!(file.contains("G36*") && (file.contains("G02*") || file.contains("G03*")), "{layer}");
        }
    }

    #[test]
    fn a_filled_custom_circle_preserves_its_offset_through_export_and_flip() {
        use crate::persistence::{decode_packed, encode_packed};
        use board::setup::{LayerPurpose, Side};
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:OffsetCircle" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "1" smd custom (at 0 0) (size 0.4 0.4) (layers "F.Cu" "F.Mask" "F.Paste")
              (solder_mask_margin 0.05) (solder_paste_margin_ratio -0.1)
              (options (clearance outline) (anchor circle))
              (primitives (gr_circle (center 0.4 0.3) (end 1.4 0.3) (width 0.1) (fill yes))))))"#;
        let fresh = || super::super::import(MECHANICAL_SCHEMATIC, "Offset custom pad").unwrap();
        let imported = import(fresh(), source).unwrap();
        assert!(imported.report.notes().any(|(note, _)| note.contains("converted to a native circular land")));
        let bytes = encode_packed(imported.project).unwrap();
        let project = decode_packed(&bytes).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), bytes);
        let mut session = crate::Session::default();
        session.open_snapshot(project);
        let check = |view: board::view::BoardView<'_>, side, x_nm, coordinate: &str| {
            let layer = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(side)).unwrap().id;
            let part = view.footprints().next().unwrap();
            let pad = &part.pads[0];
            let copper = pad.copper_land_on(layer).unwrap();
            let mask = pad.aperture_override(side, false).flatten().unwrap();
            let paste = pad.aperture_override(side, true).flatten().unwrap();
            assert_eq!(pad.center, Point { x_nm: 10_000_000, y_nm: 10_000_000 });
            assert_eq!(copper.center, Point { x_nm, y_nm: 10_300_000 });
            assert_eq!(copper.size_nm, (2_100_000, 2_100_000));
            assert_eq!(mask.center, copper.center);
            assert_eq!(mask.size_nm, (2_200_000, 2_200_000));
            assert_eq!(paste.center, copper.center);
            assert_eq!(paste.size_nm, (2_020_000, 2_020_000));
            assert!(view.fabrication_outputs().unwrap().iter().any(|file| file.contents.contains(if side == Side::Front {
                "Copper,L1,Top"
            } else {
                "Copper,L2,Bot"
            }) && file.contents.contains(coordinate)
                && file.contents.contains("C,2.100000")));
        };
        let view = session.project().unwrap().boards().next().unwrap();
        check(view, Side::Front, 10_400_000, "X10400000Y-10300000D03*");
        let id = view.footprints().next().unwrap().id;
        session.apply(
            crate::SET_FOOTPRINT_TRANSFORM,
            &json!({ "footprint": id, "x_nm": 10_000_000, "y_nm": 10_000_000, "rotation": 0, "side": "back", "expected_revision": session.revision() }),
        ).unwrap();
        check(session.project().unwrap().boards().next().unwrap(), Side::Back, 9_600_000, "X9600000Y-10300000D03*");

        let uncovered = source.replace("(size 0.4 0.4)", "(size 1.6 1.6)");
        let imported = import(fresh(), &uncovered).unwrap();
        let definition = imported.project.board.definitions.values().next().unwrap();
        assert!(matches!(definition.pads[0].shape, PadShape::Compound { .. }));
    }

    #[test]
    fn footprint_adhesive_plots_as_glue_and_follows_placement_flips() {
        use crate::board::fabrication::review::{LayerRole, Package};
        use crate::board::user_artwork::{LayerRef, LocalSide, TechnicalPurpose};
        use crate::persistence::{decode_packed, encode_packed};

        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Glue" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "G1")
            (fp_rect (start -1 -0.5) (end 1 0.5) (stroke (width 0) (type default)) (fill yes) (layer "F.Adhes"))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Adhesive artwork").unwrap(), source).unwrap();
        let bytes = encode_packed(imported.project).unwrap();
        let project = decode_packed(&bytes).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), bytes);
        let definition = project.board.definitions.values().next().unwrap();
        assert_eq!(definition.layer_artwork[0].layer(), &LayerRef::Technical { purpose: TechnicalPurpose::Adhesive, side: LocalSide::Mounting });

        let mut session = crate::Session::default();
        session.open_snapshot(project);
        let check = |view: board::view::BoardView<'_>, role, function: &str| {
            let output = view.fabrication().unwrap();
            let glue: Vec<_> = output.files.iter().filter(|file| file.name.contains("-Adhesive_")).collect();
            let [file] = glue.as_slice() else { panic!("expected one populated adhesive face") };
            assert!(file.contents.contains(function));
            assert!(file.contents.contains("%TF.FilePolarity,Positive*%"));
            assert!(file.contents.contains("G36*"));
            for coordinate in ["X9000000Y-9500000", "X11000000Y-10500000"] {
                assert!(file.contents.contains(coordinate));
            }
            let package = Package::read(&crate::board::fabrication::zip(&output.files).unwrap()).unwrap();
            assert!(package.layers.iter().any(|layer| layer.role == role));
        };
        let view = session.project().unwrap().boards().next().unwrap();
        check(view, LayerRole::TopAdhesive, "%TF.FileFunction,Glue,Top*%");
        let id = view.footprints().next().unwrap().id;
        session.apply(
            crate::SET_FOOTPRINT_TRANSFORM,
            &json!({ "footprint": id, "x_nm": 10_000_000, "y_nm": 10_000_000, "rotation": 0, "side": "back", "expected_revision": session.revision() }),
        ).unwrap();
        check(session.project().unwrap().boards().next().unwrap(), LayerRole::BottomAdhesive, "%TF.FileFunction,Glue,Bot*%");
    }

    #[test]
    fn independent_footprint_mask_and_paste_plot_on_their_authored_faces() {
        use crate::board::user_artwork::{LayerRef, LocalSide, TechnicalPurpose};
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Technical" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (fp_rect (start -2 -1) (end 2 1) (stroke (width 0.1) (type solid)) (fill yes) (layer "F.Mask"))
            (fp_line (start 2 3) (end 4 3) (stroke (width 0.25) (type solid)) (layer "B.Paste"))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Process artwork").unwrap(), source).unwrap();
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        let definition = project.board.definitions.values().next().unwrap();
        let layers: Vec<_> = definition.layer_artwork.iter().map(|item| item.layer()).cloned().collect();
        assert_eq!(
            layers,
            [
                LayerRef::Technical { purpose: TechnicalPurpose::Mask, side: LocalSide::Mounting },
                LayerRef::Technical { purpose: TechnicalPurpose::Paste, side: LocalSide::Opposite },
            ]
        );

        let mut session = crate::Session::default();
        session.open_snapshot(project);
        let board = session.project().unwrap().boards().next().unwrap();
        let id = board.footprints().next().unwrap().id;
        let files = board.fabrication_outputs().unwrap();
        let expect = |files: &[crate::board::fabrication::Output], suffix, content| {
            let file = files.iter().find(|file| file.name.ends_with(suffix)).unwrap();
            assert!(file.contents.contains(content), "{suffix} missing {content}");
        };
        expect(&files, "-Mask_Top.gbr", "G36*");
        expect(&files, "-Mask_Top.gbr", "C,0.100000");
        expect(&files, "-Mask_Top.gbr", "X8000000Y-9000000D02*");
        expect(&files, "-Paste_Bottom.gbr", "C,0.250000");
        expect(&files, "-Paste_Bottom.gbr", "X12000000Y-13000000D02*");
        expect(&files, "-Paste_Bottom.gbr", "X14000000Y-13000000D01*");

        session
            .apply(
                crate::SET_FOOTPRINT_TRANSFORM,
                &serde_json::json!({
                    "footprint":id, "x_nm":10_000_000, "y_nm":10_000_000, "side":"back", "rotation":0,
                    "expected_revision":session.revision(),
                }),
            )
            .unwrap();
        let board = session.project().unwrap().boards().next().unwrap();
        let files = board.fabrication_outputs().unwrap();
        expect(&files, "-Mask_Bottom.gbr", "G36*");
        expect(&files, "-Paste_Top.gbr", "X8000000Y-13000000D02*");
        expect(&files, "-Paste_Top.gbr", "X6000000Y-13000000D01*");
        assert!(
            files
                .iter()
                .filter(|file| file.name.ends_with("-Mask_Top.gbr") || file.name.ends_with("-Paste_Bottom.gbr"))
                .all(|file| !file.contents.contains("D01*") && !file.contents.contains("G36*"))
        );
    }

    #[test]
    fn footprint_properties_keep_names_visibility_and_user_layer_placement() {
        use crate::board::user_artwork::{self as user, Content};
        use crate::persistence::{decode_packed, encode_packed};

        let source = r#"(kicad_pcb (version 20260206)
          (footprint "Original:Fields" (layer "F.Cu") (at 12 14 90) (attr board_only)
            (property "Reference" "H1")
            (property "Process" "Hand place" (at 2 3 90) (layer "Dwgs.User")
              (effects (font (size 1 1) (thickness 0.15))))
            (property "Orderable" "ABC-123" (at 0 1 90) (layer "Dwgs.User") (hide yes)
              (effects (font (size 1 1) (thickness 0.15))))
            (property "Notes" "Use original housing")
            (property "Value" "Holder" (at 4 5 90) (layer "Dwgs.User")
              (effects (font (size 1 1) (thickness 0.15))))))"#;
        let project = import(super::super::import(MECHANICAL_SCHEMATIC, "Field fixture").unwrap(), source).unwrap().project;
        let bytes = encode_packed(project).unwrap();
        let project = decode_packed(&bytes).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), bytes);
        let definition = project.board.definitions.values().next().unwrap();
        let [process, orderable, notes, value] = definition.fields.as_slice() else { panic!("expected four named fields") };
        assert_eq!(value.role, user::FieldRole::Value);
        assert_eq!((process.name.as_str(), process.value.as_str(), process.visible), ("Process", "Hand place", true));
        assert_eq!(process.at, Some(Point { x_nm: 2_000_000, y_nm: 3_000_000 }));
        assert_eq!(process.style.unwrap().rotation_mdeg, 0);
        assert_eq!((orderable.name.as_str(), orderable.value.as_str(), orderable.visible), ("Orderable", "ABC-123", false));
        assert!(orderable.layer.is_some() && orderable.at.is_some());
        assert!(notes.layer.is_none() && notes.at.is_none());

        let board = project.boards().next().unwrap();
        let footprint = board.footprints().next().unwrap();
        let placement = project.board.footprints().first().unwrap();
        assert_eq!(footprint.value, "Holder");
        let expected: Vec<_> = user::paths(&[], &definition.fields, None, |_| true)
            .map(|(_, path)| path.points.into_iter().map(|point| placement.point(point)).collect::<Vec<_>>())
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(footprint.user_graphics.iter().map(|graphic| graphic.points.clone()).collect::<Vec<_>>(), expected);

        let item = crate::authoring::Item::from_footprint(definition).unwrap();
        let item = crate::authoring::Item::decode(&item.encode().unwrap()).unwrap();
        assert_eq!(item.footprint().unwrap().fields, definition.fields);
        let mut session = crate::authoring::Session::new(item, false).unwrap();
        let mut fields = definition.fields.clone();
        fields[0].value = "Reflow".into();
        session.execute(session.revision(), crate::authoring::Action::SetFootprintFields { fields: fields.clone() }).unwrap();
        assert_eq!(session.snapshot().fields, fields);

        let artwork = user::Artwork::Text {
            layer: process.layer.clone().unwrap(),
            text: user::Text { at: process.at.unwrap(), style: process.style.unwrap(), content: Content::Field { id: process.id.clone() } },
        };
        session
            .execute(
                session.revision(),
                crate::authoring::Action::SetUserArtwork { user_layers: definition.user_layers.clone(), layer_artwork: vec![artwork] },
            )
            .unwrap();
        let before = session.revision();
        let error = session.execute(before, crate::authoring::Action::SetFootprintFields { fields: Vec::new() }).unwrap_err();
        assert!(error.contains("unknown footprint field"), "{error}");
        assert_eq!(session.revision(), before);
    }

    #[test]
    fn non_plated_slot_with_resolved_mask_margin_refuses_an_inexact_aperture() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Slot" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (solder_mask_margin 0.1)
            (pad "" np_thru_hole oval (at 0 0) (size 2 1.5) (drill oval 2 1.5) (layers "*.Cu" "F.Mask"))))"#;
        let convert = |text| import(super::super::import(MECHANICAL_SCHEMATIC, "Slot mask margin").unwrap(), text);
        let error = convert(source).unwrap_err().to_string();
        assert!(error.contains("H1") && error.contains("solder-mask margin on a non-plated slot"), "{error}");
        let zero_override = source.replace("(layers \"*.Cu\" \"F.Mask\")", "(layers \"*.Cu\" \"F.Mask\") (solder_mask_margin 0)");
        assert!(convert(&zero_override).is_ok());
        assert!(convert(&source.replace(" \"F.Mask\"", "")).is_ok());
    }

    #[test]
    fn non_plated_slot_reopens_and_exports_as_a_routed_opening() {
        use crate::{
            board::fabrication::{
                review::{LayerRole, Mark, Package},
                zip,
            },
            persistence::{decode_packed, encode_packed},
        };

        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Slot" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "" np_thru_hole oval (at 2 3 90) (size 2 1.5) (drill oval 2 1.5) (layers "*.Cu" "*.Mask"))
            (pad "" np_thru_hole circle (at 8 3) (size 1.5 1.5) (drill 1.5) (layers "*.Cu" "*.Mask"))))"#;
        let project = import(super::super::import(MECHANICAL_SCHEMATIC, "Non-plated slot").unwrap(), source).unwrap().project;
        let packed = encode_packed(project).unwrap();
        let project = decode_packed(&packed).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), packed);
        let definition = project.board.definitions.values().next().unwrap();
        let item = crate::authoring::Item::from_footprint(definition).unwrap();
        let draft = crate::authoring::Item::decode(&item.encode().unwrap()).unwrap();
        assert_eq!(draft.footprint().unwrap().mechanical_slots, definition.mechanical_slots);
        let view = project.boards().next().unwrap();
        let footprint = view.footprints().next().unwrap();
        assert!(footprint.pads.is_empty());
        let [slot] = footprint.mechanical_slots.as_slice() else { panic!("expected one non-plated slot") };
        let [a, b] = slot.cap_centres();
        assert_eq!((a.x_nm, b.x_nm, (a.y_nm - b.y_nm).abs()), (12_000_000, 12_000_000, 500_000));
        assert_eq!(slot.width_nm(), 1_500_000);
        let outputs = view.fabrication_outputs().unwrap();
        let drill = &outputs.iter().find(|output| output.name.ends_with("-NPTH.drl")).unwrap().contents;
        assert!(drill.contains("T1C1.500"));
        assert!(drill.contains("M15\nG01") && drill.contains("M16\nG05"));
        for suffix in ["-Mask_Top.gbr", "-Mask_Bottom.gbr"] {
            let mask = &outputs.iter().find(|output| output.name.ends_with(suffix)).unwrap().contents;
            assert!(mask.contains("C,1.500000") && mask.contains("D01*"), "{suffix}");
        }
        let package = Package::read(&zip(&outputs).unwrap()).unwrap();
        let npth = package.layers.iter().find(|layer| layer.role == LayerRole::NonPlatedDrill).unwrap();
        assert_eq!(npth.tools[0].hits, 2);
        assert!(npth.marks.iter().any(|mark| match mark {
            Mark::Stroke { ends: [a, b], diameter_nm: 1_500_000 } => a.x_nm == b.x_nm && (a.y_nm - b.y_nm).abs() == 500_000,
            _ => false,
        }));
        assert!(!outputs.iter().find(|output| output.name.ends_with("-PTH.drl")).unwrap().contents.contains("M15"));
    }

    /// The rounded exterior and separate circular cutout remain native Board Outline loops.
    #[test]
    fn routed_board_outline_and_cutout_reopen() {
        use pcbcraft_geometry::substrate::{BoardPoint, OutlinePath, planar_outline};
        let source = format!("{}{})", ROUTED_BOARD.strip_suffix(')').unwrap(), OUTLINE);
        let imported = import(super::super::import(SCHEMATIC, "Rounded board").unwrap(), &source).unwrap();
        assert!(imported.report.notes().any(|(note, count)| note.contains("within 10 µm") && count == 2));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        assert_eq!(crate::persistence::encode_packed(project.clone()).unwrap(), bytes);
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let layer = view.layers().into_iter().find(|layer| layer.purpose == board::setup::LayerPurpose::Outline).unwrap().id;
        let drawings = view.drawings();
        assert_eq!(drawings.len(), 2);
        assert!(drawings.iter().all(|drawing| drawing.closed && drawing.layer == layer && drawing.points.len() > 4));
        assert_eq!((view.tracks().len(), view.arc_tracks().len(), view.vias().len()), (2, 1, 1));
        let paths: Vec<_> = drawings
            .into_iter()
            .map(|drawing| OutlinePath {
                closed: true,
                points: drawing.points.into_iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect(),
            })
            .collect();
        assert!(paths.iter().any(|path| path.points.contains(&BoardPoint([25_000_000, 2_000_000]))));
        let material = planar_outline(&paths).unwrap();
        assert_eq!(material.contains([10_000_000, 10_000_000]).unwrap(), Some(true));
        assert_eq!(material.contains([20_000_000, 5_000_000]).unwrap(), Some(false));
    }

    #[test]
    fn closed_footprint_exterior_supplies_stock_and_retains_its_enclosed_cutout() {
        let source = r#"(kicad_pcb (version 20260206)
          (footprint "Original:Housing" (layer "B.Cu") (at 18 16 90) (attr board_only) (property "Reference" "H1")
            (fp_rect (start -5 -4) (end 6 7) (layer "Edge.Cuts"))
            (fp_rect (start 2 2) (end 4 4) (layer "Edge.Cuts"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "B.Cu"))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Footprint exterior").unwrap(), source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("Invalid footprint cutout placement")));
        let packed = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&packed).unwrap().project;
        let definition = project.board.definitions.values().next().unwrap();
        assert_eq!(definition.outline_segments.len(), 2);
        assert_eq!(definition.outline_cutouts.len(), 1);
        let board = project.boards().next().unwrap();
        assert!(board.drawings().is_empty());
        assert_eq!(board.profile_drawings().unwrap().len(), 2);
        assert!(board.fabrication_outputs().is_ok());
    }

    #[test]
    fn footprint_cutout_follows_its_owner_and_contributes_to_the_board_profile() {
        use crate::{
            DELETE_FOOTPRINTS, SET_FOOTPRINT_TRANSFORM,
            persistence::{decode_packed, encode_packed},
        };
        use pcbcraft_geometry::substrate::{BoardPoint, OutlinePath, planar_outline};

        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 60 60) (layer "Edge.Cuts"))
          (footprint "Original:Cutout" (layer "F.Cu") (at 15 20) (attr board_only) (property "Reference" "H9")
            (fp_rect (start 2 3) (end 6 8) (layer "Edge.Cuts"))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Cutout").unwrap(), source).unwrap();
        let bytes = encode_packed(imported.project).unwrap();
        let project = decode_packed(&bytes).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), bytes);
        let view = project.boards().next().unwrap();
        assert_eq!(view.drawings().len(), 1);
        let footprint = view.footprints().next().unwrap();
        let cuts: Vec<_> = view.footprint_outline().collect();
        assert_eq!(cuts.len(), 1);
        assert_eq!(footprint.user_graphics[0].points, cuts[0].points);
        let definition = project.board.definitions.values().next().unwrap();
        let item = crate::authoring::Item::from_footprint(definition).unwrap();
        let native = crate::authoring::Item::decode(&item.encode().unwrap()).unwrap().footprint().unwrap();
        assert_eq!(native.outline_cutouts, definition.outline_cutouts);

        let profile = |view: board::view::BoardView<'_>| {
            let paths: Vec<_> = view
                .profile_drawings()
                .unwrap()
                .into_iter()
                .map(|drawing| OutlinePath {
                    points: drawing.points.into_iter().map(|p| BoardPoint([p.x_nm, p.y_nm])).collect(),
                    closed: drawing.closed,
                })
                .collect();
            planar_outline(&paths).unwrap()
        };
        let old_void = [19_000_000, 25_000_000];
        assert_eq!(profile(view).contains(old_void).unwrap(), Some(false));
        let files = view.fabrication_outputs().unwrap();
        let gerber = &files.iter().find(|file| file.name.ends_with("-Outline.gbr")).unwrap().contents;
        assert_eq!(gerber.matches("D02*").count(), 2);

        let mut session = crate::Session::default();
        session.open_snapshot(project.clone());
        for (x_nm, y_nm) in [(35_000_000, 35_000_000), (70_000_000, 70_000_000)] {
            session
                .apply(
                    SET_FOOTPRINT_TRANSFORM,
                    &json!({
                        "footprint":footprint.id,"x_nm":x_nm,"y_nm":y_nm,"side":"back","rotation":90,"expected_revision":session.revision()
                    }),
                )
                .unwrap();
            let changed = session.snapshot().unwrap();
            let view = changed.boards().next().unwrap();
            let moved = view.footprint_outline().next().unwrap();
            assert_eq!(moved.id, cuts[0].id);
            assert!(moved.points.contains(&Point { x_nm: x_nm + 3_000_000, y_nm: y_nm + 2_000_000 }));
            if x_nm < 60_000_000 {
                let material = profile(view);
                assert_eq!(material.contains(old_void).unwrap(), Some(true));
                assert_eq!(material.contains([x_nm + 5_000_000, y_nm + 4_000_000]).unwrap(), Some(false));
            } else {
                assert!(view.profile_drawings().unwrap_err().contains("Invalid footprint cutout placement"));
                assert!(view.fabrication_outputs().unwrap_err().contains("Invalid footprint cutout placement"));
                let drc = session.check_design(&json!({})).unwrap();
                assert!(
                    drc["violations"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|finding| { finding["message"].as_str().is_some_and(|message| message.contains("Invalid footprint cutout placement")) })
                );
            }
        }
        session.apply(DELETE_FOOTPRINTS, &json!({"footprints":[footprint.id],"expected_revision":session.revision()})).unwrap();
        let snapshot = session.snapshot().unwrap();
        assert_eq!(snapshot.boards().next().unwrap().profile_drawings().unwrap().len(), 1);
    }

    #[test]
    fn footprint_cutout_works_with_a_stock_profile_authored_as_open_paths() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_line (start 5 5) (end 55 5) (layer "Edge.Cuts"))
          (gr_line (start 55 5) (end 55 55) (layer "Edge.Cuts"))
          (gr_line (start 55 55) (end 5 55) (layer "Edge.Cuts"))
          (gr_line (start 5 55) (end 5 5) (layer "Edge.Cuts"))
          (footprint "Original:Opening" (layer "F.Cu") (at 15 20) (attr board_only) (property "Reference" "H9")
            (fp_rect (start -1 -1) (end 1 1) (layer "Edge.Cuts"))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Closed footprint opening").unwrap(), source).unwrap();
        let mut session = crate::Session::default();
        session.open_snapshot(imported.project);
        let board = session.project().unwrap().boards().next().unwrap();
        assert_eq!(board.profile_drawings().unwrap().len(), 2);
        assert!(board.fabrication_outputs().is_ok());
    }

    #[test]
    fn footprint_segments_close_the_board_profile_and_keep_their_owner() {
        use crate::{
            SET_FOOTPRINT_TRANSFORM,
            persistence::{decode_packed, encode_packed},
        };

        let source = r#"(kicad_pcb (version 20260206)
          (gr_line (start 5 5) (end 55 5) (layer "Edge.Cuts"))
          (gr_line (start 55 5) (end 55 55) (layer "Edge.Cuts"))
          (gr_line (start 55 55) (end 5 55) (layer "Edge.Cuts"))
          (footprint "Original:OpenEdge" (layer "F.Cu") (at 15 20) (attr board_only) (property "Reference" "H9")
            (fp_line (start -10 35) (end -10 -15) (layer "Edge.Cuts"))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Joined outline").unwrap(), source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("do not form a valid Board Outline")));
        let bytes = encode_packed(imported.project).unwrap();
        let project = decode_packed(&bytes).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), bytes);
        let view = project.boards().next().unwrap();
        assert_eq!(view.drawings().iter().filter(|drawing| !drawing.closed).count(), 3);
        let owned: Vec<_> = view.footprint_outline().collect();
        assert_eq!(owned.len(), 1);
        assert!(!owned[0].closed);
        let profile = view.profile_drawings().unwrap();
        assert_eq!(profile.len(), 1);
        assert!(profile[0].closed);
        assert_eq!(profile[0].points.len(), 4);
        assert!(view.fabrication_outputs().is_ok());

        let footprint = view.footprints().next().unwrap();
        let mut session = crate::Session::default();
        session.open_snapshot(project.clone());
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({
                    "footprint":footprint.id,"x_nm":16_000_000,"y_nm":20_000_000,"rotation":0,"side":"front","expected_revision":session.revision()
                }),
            )
            .unwrap();
        let changed = session.snapshot().unwrap();
        let moved = changed.boards().next().unwrap();
        assert_eq!(moved.footprint_outline().next().unwrap().id, owned[0].id);
        assert!(moved.fabrication_outputs().unwrap_err().contains("do not form a valid Board Outline"));
    }

    /// Multiple authored polygons describe a zone exterior and a separate enclosed hole.
    #[test]
    fn imported_zone_outline_hole_survives_reopen_and_refill() {
        let fixture = format!(
            r#"{}{OUTLINE}
            (zone (net "joined") (layer "F.Cu") (name "Split clearance")
              (connect_pads yes (clearance 0.25))
              (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.4))
              (polygon (pts (xy 7 8) (xy 23 8) (xy 23 14) (xy 7 14)))
              (polygon (pts (xy 15 9) (xy 17 9) (xy 17 11) (xy 15 11)))))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap()
        );
        let import_fixture = |source: &str| import(super::super::import(SCHEMATIC, "Zone hole").unwrap(), source).unwrap();
        let imported = import_fixture(&fixture);
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let reopened = crate::persistence::decode_packed(&bytes).unwrap().project;
        let view = reopened.boards().next().unwrap();
        let [zone] = view.zones() else { panic!("expected one imported zone") };
        assert_eq!(zone.holes.len(), 1);
        let fill = board::fill::compute(view).unwrap();
        let [island] = fill.zones[0].islands.as_slice() else { panic!("expected one retained copper island") };
        assert_eq!(island.region.contains([16_000_000, 10_000_000]).unwrap(), Some(false));
        assert_eq!(island.region.contains([18_000_000, 10_000_000]).unwrap(), Some(true));
        assert!(!island.contacts.is_empty());
        assert_eq!(crate::persistence::encode_packed(reopened).unwrap(), bytes);

        let invalid = fixture.replace("(xy 15 9) (xy 17 9) (xy 17 11) (xy 15 11)", "(xy 24 9) (xy 26 9) (xy 26 11) (xy 24 11)");
        let refused = import_fixture(&invalid);
        assert!(refused.report.notes().any(|(note, _)| note.contains("Split clearance") && note.contains("strictly inside")));
        assert!(refused.project.boards().next().unwrap().zones().is_empty());
    }

    /// Check priorities, both kinds of holes, thermals and the pour keepout on reopened copper.
    #[test]
    fn imported_pour_keepout_matches_qualified_ki_cad_fixture() {
        let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/zone-keepout.kicad_pcb"));
        let imported = import(super::super::import(SCHEMATIC, "Pour keepout").unwrap(), source).unwrap();
        let notes = imported.report.notes().collect::<Vec<_>>();
        assert!(notes.iter().any(|(note, _)| note.contains("native refill matches") && note.contains("routed copper connectivity")), "{notes:?}");
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let reopened = crate::persistence::decode_packed(&bytes).unwrap().project;
        let view = reopened.boards().next().unwrap();
        assert_eq!(view.zones().len(), 2);
        let [keepout] = view.pour_keepouts() else { panic!("expected a preserved copper pour keepout") };
        assert!(keepout.name.contains("Clear beside route"));
        assert_eq!(keepout.layers.len(), 1);
        let thermal = view.zones().iter().find(|zone| zone.options.priority == 1).unwrap();
        assert_eq!(thermal.holes.len(), 1);
        assert_eq!(thermal.options.connection, board::zones::Connection::Thermal);
        assert_eq!(thermal.options.spoke_width_nm, 400_000);

        let fill = board::fill::compute(view).unwrap();
        let [high, low] = fill.zones.as_slice() else { panic!("expected two filled zones") };
        assert_ne!(high.net, low.net);
        assert_eq!(low.id, thermal.id);
        assert!(!high.islands.is_empty());
        assert!(low.islands.iter().any(|island| !island.contacts.is_empty()));
        let covered = |point| low.islands.iter().any(|island| island.region.contains(point).unwrap() == Some(true));
        assert!(covered([15_000_000, 10_000_000]));
        assert!(covered([9_450_000, 10_000_000]), "west thermal spoke");
        assert!(!covered([9_600_000, 10_400_000]), "thermal gap between spokes");
        for point in [[13_000_000, 9_000_000], [18_000_000, 10_000_000], [20_000_000, 5_000_000], [10_000_000, 6_000_000]] {
            assert!(!covered(point), "{point:?} must remain outside the lower-priority zone copper");
        }
        assert_eq!(crate::persistence::encode_packed(reopened).unwrap(), bytes);

        let extra_rule = source.replace("(tracks allowed)", "(tracks not_allowed)");
        assert_ne!(source, extra_rule);
        let partial = import(super::super::import(SCHEMATIC, "Partial rule area").unwrap(), &extra_rule).unwrap();
        assert_eq!(partial.project.boards().next().unwrap().pour_keepouts().len(), 1);
        assert!(partial.report.notes().any(|(note, _)| note.contains("Clear beside route") && note.contains("restrictions left out (tracks)")));
        assert!(!partial.report.notes().any(|(note, _)| note.contains("native refill matches")));
    }

    /// A negligible hole in a source keepout, board-level or in a footprint, is filled in with a
    /// note, so the protected area is imported whole; a real hole beside it is kept.
    #[test]
    fn imported_keepouts_survive_a_negligible_hole() {
        for tiny in ["(xy 15 5) (xy 15.0005 5) (xy 15.0005 5.0005) (xy 15 5.0005)", "(xy 15 5) (xy 15.000002 5) (xy 15 5.000002)"] {
            let rules = "(keepout (tracks allowed) (vias allowed) (pads allowed) (copperpour not_allowed) (footprints allowed))";
            let rings = format!(
                "(polygon (pts (xy 14 4) (xy 20 4) (xy 20 11) (xy 14 11))) (polygon (pts {tiny})) (polygon (pts (xy 17 8) (xy 18 8) (xy 18 9) (xy 17 9)))"
            );
            let source = format!(
                r#"{}{OUTLINE}
                (zone (net 0) (layer "F.Cu") (name "Board area") {rules} {rings})
                (footprint "Original:RuleArea" (layer "F.Cu") (at 12 12) (attr board_only) (property "Reference" "H1")
                  (zone (net 0) (layer "F.Cu") (name "Part area") {rules} {rings})))"#,
                ROUTED_BOARD.strip_suffix(')').unwrap()
            );
            let imported = import(super::super::import(SCHEMATIC, "Negligible hole").unwrap(), &source).unwrap();
            let notes: Vec<_> = imported.report.notes().map(|(note, _)| note.to_owned()).collect();
            for name in ["\"Board area\"", "\"H1\" rule area 1"] {
                assert!(notes.iter().any(|note| note.contains(name) && note.contains("a hole smaller than 1 µm² was filled in")), "{notes:?}");
                assert!(!notes.iter().any(|note| note.contains(name) && note.contains("keepout left out")), "{notes:?}");
            }
            let bytes = crate::persistence::encode_packed(imported.project).unwrap();
            let project = crate::persistence::decode_packed(&bytes).unwrap().project;
            let [keepout] = project.boards().next().unwrap().pour_keepouts() else { panic!("expected the board keepout") };
            assert_eq!((keepout.points.len(), keepout.holes.len()), (4, 1));
            let area = project.board.definitions.values().find_map(|definition| definition.rule_areas.first()).unwrap();
            assert_eq!((area.boundary.len(), area.holes.len()), (4, 1));
        }
    }

    #[test]
    fn footprint_rule_area_keeps_its_opening_and_moves_with_the_footprint() {
        use crate::board::padstack::CopperSelector;
        let source = format!(
            r#"{}{OUTLINE}
            (footprint "Original:RuleArea" (layer "F.Cu") (at 12 12 90) (attr board_only) (property "Reference" "H1")
              (zone (net 0) (layer "F.Cu") (name "Body opening")
                (keepout (tracks allowed) (vias allowed) (pads allowed) (copperpour not_allowed) (footprints allowed))
                (polygon (pts (xy 14 7) (xy 17 7) (xy 17 11) (xy 14 11)))
                (polygon (pts (xy 15.6 8) (xy 16.4 8) (xy 16.4 9) (xy 15.6 9)))))
            (zone (net "joined") (layer "F.Cu") (name "Front pour") (priority 3)
                (connect_pads full (clearance 0.25))
                (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.4) (island_removal_mode 1))
                (polygon (pts (xy 7 3) (xy 23 3) (xy 23 14) (xy 7 14)))))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap().replacen("(arc (start 10 10) (mid 11 9) (end 12 10)", "(segment (start 10 10) (end 12 10)", 1)
        );
        let imported = import(super::super::import(SCHEMATIC, "Footprint rule area").unwrap(), &source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("additional keepout restrictions")));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        assert_eq!(crate::persistence::encode_packed(project.clone()).unwrap(), bytes);
        let definition = project.board.definitions.values().find(|definition| !definition.rule_areas.is_empty()).unwrap();
        let [area] = definition.rule_areas.as_slice() else { panic!("expected one footprint area") };
        assert_eq!(area.name.as_deref(), Some("Body opening"));
        assert_eq!(area.layers, [CopperSelector::Mounting]);
        assert_eq!(area.boundary[0], Point { x_nm: 5_000_000, y_nm: 2_000_000 });
        let editor = crate::authoring::Item::from_footprint(definition).unwrap();
        let draft = crate::authoring::Item::decode(&editor.encode().unwrap()).unwrap();
        assert_eq!(draft.footprint().unwrap().rule_areas, definition.rule_areas);
        let mut authoring = crate::authoring::Session::new(editor, true).unwrap();
        let action = crate::authoring::Action::SetFootprintRuleAreas { rule_areas: Vec::new() };
        authoring.execute_change(authoring.revision(), action).unwrap();
        assert!(authoring.inspect()["item"].get("rule_areas").is_none());
        authoring.execute_change(authoring.revision(), crate::authoring::Action::Undo).unwrap();
        assert_eq!(authoring.inspect()["item"]["rule_areas"], serde_json::to_value(&definition.rule_areas).unwrap());

        let mut session = crate::Session::default();
        session.open_snapshot(project);
        let view = session.project().unwrap().boards().next().unwrap();
        assert!(view.pour_keepouts().is_empty(), "the keepout remains owned by the footprint");
        fn covered(view: board::view::BoardView<'_>, point: [i64; 2]) -> bool {
            board::fill::compute(view).unwrap().zones[0].islands.iter().any(|island| island.region.contains(point).unwrap() == Some(true))
        }
        assert!(!covered(view, [15_000_000, 8_500_000]));
        assert!(covered(view, [16_000_000, 8_500_000]), "enclosed opening allows copper");
        let footprint = view.footprints().find(|footprint| footprint.reference == "H1").unwrap().id;
        session
            .apply(
                crate::SET_FOOTPRINT_TRANSFORM,
                &serde_json::json!({
                    "footprint": footprint, "x_nm":16_000_000, "y_nm":12_000_000, "side":"front", "rotation":90,
                    "expected_revision":session.revision(),
                }),
            )
            .unwrap();
        let moved = session.project().unwrap().boards().next().unwrap();
        assert!(covered(moved, [15_000_000, 8_500_000]));
        assert!(!covered(moved, [19_000_000, 8_500_000]));
        assert!(covered(moved, [20_000_000, 8_500_000]));
    }

    #[test]
    fn footprint_track_and_via_keepout_is_reported_and_blocks_front_routing() {
        use board::{
            drc::Kind,
            footprint_rule_area::Restriction,
            route::{FixedCopper, Mode, Outcome, Posture, Request},
        };
        let source = format!(
            r#"{}{OUTLINE}
            (footprint "Original:Rules" (layer "F.Cu") (at 10 10 90) (attr board_only) (property "Reference" "H1")
              (zone (net 0) (layer "F.Cu") (name "Track and via exclusion")
                (keepout (tracks not_allowed) (vias not_allowed) (pads allowed) (copperpour allowed) (footprints allowed))
                (polygon (pts (xy 9.5 8) (xy 12.5 8) (xy 12.5 10.6) (xy 9.5 10.6))))))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap()
        );
        let imported = import(super::super::import(SCHEMATIC, "Copper keepout").unwrap(), &source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("keepout restrictions left out")));
        let definition = imported.project.board.definitions.values().find(|definition| !definition.rule_areas.is_empty()).unwrap();
        assert_eq!(definition.rule_areas[0].disallow, [Restriction::Tracks, Restriction::Vias]);
        for (layers, expected) in [
            (r#"(layers "F&B.Cu" "F.Cu")"#, vec![CopperSelector::Mounting, CopperSelector::Opposite]),
            (r#"(layers "F&B.Cu" "Unknown.Cu")"#, Vec::new()),
        ] {
            let keepout = source
                .replace(
                    r#"(property "Reference" "H1")"#,
                    r#"(property "Reference" "H1")
                    (pad "1" smd circle (at -4 0) (size 0.4 0.4) (layers "F.Cu"))"#,
                )
                .replace(r#"(layer "F.Cu") (name "Track and via exclusion")"#, &format!(r#"{layers} (name "Track and via exclusion")"#));
            let imported = import(super::super::import(SCHEMATIC, "Outer copper keepout").unwrap(), &keepout).unwrap();
            let actual = imported
                .project
                .board
                .definitions
                .values()
                .flat_map(|d| &d.rule_areas)
                .flat_map(|area| area.layers.iter().copied())
                .collect::<Vec<_>>();
            assert_eq!(actual, expected);
        }
        let mut session = crate::Session::default();
        session.open_snapshot(imported.project);
        let view = session.project().unwrap().boards().next().unwrap();
        let report = view.check_design(board::drc::Rules::default());
        assert_eq!(report.counts.get(&Kind::RuleArea), Some(&2), "{:#?}", report.violations);
        let mut job = session.design_check_job(&serde_json::json!({"board":view.target.board})).unwrap();
        while !job.step(1) {}
        let incremental = job.take_report().unwrap();
        assert_eq!(
            report.violations.iter().filter(|violation| violation.kind == Kind::RuleArea).collect::<Vec<_>>(),
            incremental.violations.iter().filter(|violation| violation.kind == Kind::RuleArea).collect::<Vec<_>>()
        );

        // Arc DRC is supported on this branch. Interactive routing still refuses boards with arcs.
        let routed = source.replacen("(arc (start 10 10) (mid 11 9) (end 12 10)", "(segment (start 10 10) (end 12 10)", 1);
        let project = import(super::super::import(SCHEMATIC, "Track keepout routing").unwrap(), &routed).unwrap().project;
        session.open_snapshot(project);
        let view = session.project().unwrap().boards().next().unwrap();
        let query = session.clearance_query_with_rules(view.target, &serde_json::json!({})).unwrap();
        let layers: Vec<_> = view.setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let request = Request {
            mode: Mode::Highlight,
            merge_same_net: false,
            fixed: Vec::new(),
            replacements: Vec::new(),
            via_moves: Vec::new(),
            head: point(8_000_000, 8_300_000),
            target: point(11_000_000, 8_300_000),
            layer: layers[0],
            origin: None,
            width_nm: 200_000,
            posture: Posture::Diagonal,
            flipped: false,
            previous: Vec::new(),
        };
        let plan = session.plan_route(&query, &request, 1_024, &|| false).unwrap();
        assert!(matches!(plan.outcome, Outcome::Blocked { .. }));
        let back = Request { layer: *layers.last().unwrap(), ..request.clone() };
        assert_eq!(session.plan_route(&query, &back, 1_024, &|| false).unwrap().outcome, Outcome::Reached);
        let fixed = Request { fixed: vec![FixedCopper::Via { at: request.target, diameter_nm: 600_000 }], ..back };
        let refusal = session.plan_route(&query, &fixed, 1_024, &|| false).unwrap_err();
        assert!(refusal.to_string().contains("Track and via exclusion"), "{refusal}");
    }

    /// #922: committing copper directly is refused where route planning is, so a client
    /// cannot place a track or via inside a footprint rule area that forbids it.
    #[test]
    fn footprint_keepout_refuses_added_tracks_and_vias() {
        let source = format!(
            r#"{}{OUTLINE}
            (footprint "Original:Rules" (layer "F.Cu") (at 10 10 90) (attr board_only) (property "Reference" "H1")
              (zone (net 0) (layer "F.Cu") (name "Track and via exclusion")
                (keepout (tracks not_allowed) (vias not_allowed) (pads allowed) (copperpour allowed) (footprints allowed))
                (polygon (pts (xy 9.5 8) (xy 12.5 8) (xy 12.5 10.6) (xy 9.5 10.6))))))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap().replacen("(arc (start 10 10) (mid 11 9) (end 12 10)", "(segment (start 10 10) (end 12 10)", 1)
        );
        let project = import(super::super::import(SCHEMATIC, "Track keepout edits").unwrap(), &source).unwrap().project;
        let mut session = crate::Session::default();
        session.open_snapshot(project);
        let view = session.project().unwrap().boards().next().unwrap();
        let layers: Vec<_> = view.setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
        let owner = view.footprints().find(|footprint| footprint.reference == "H1").unwrap().id.clone();
        let area = format!("rule area Track and via exclusion (owner {owner})");
        let route = |layer| {
            serde_json::json!({
                "layer": layer, "width_nm": 200_000,
                "points": [{"x_nm": 8_000_000, "y_nm": 8_300_000}, {"x_nm": 11_000_000, "y_nm": 8_300_000}],
            })
        };
        let before = session.snapshot().unwrap();
        let mut refuse = |command, mut params: serde_json::Value| {
            params["expected_revision"] = session.revision().into();
            let error = session.apply(command, &params).unwrap_err().to_string();
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "a refusal leaves the board unchanged");
            error
        };
        let error = refuse(board::track::ADD_TRACKS, route(layers[0]));
        assert!(error.starts_with("This track would enter") && error.contains(&area), "{error}");
        let via = serde_json::json!({"at": {"x_nm": 11_000_000, "y_nm": 8_300_000}, "via_diameter_nm": 600_000, "via_drill_nm": 300_000});
        let error = refuse(board::track::ADD_VIA, via);
        assert!(error.starts_with("This via would enter") && error.contains(&area), "{error}");
        let mut back = route(*layers.last().unwrap());
        back["expected_revision"] = session.revision().into();
        session.apply(board::track::ADD_TRACKS, &back).expect("the area forbids only the front layer");

        // One edit adding both kinds: in a via-only area the back-layer track is legal, but
        // the via its layer change places at the last vertex is not.
        let via_only = source.replace("(tracks not_allowed)", "(tracks allowed)");
        let mut session = crate::Session::default();
        session.open_snapshot(import(super::super::import(SCHEMATIC, "Via keepout route").unwrap(), &via_only).unwrap().project);
        let layers: Vec<_> = session.project().unwrap().boards().next().unwrap().setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
        let mut mixed = route(*layers.last().unwrap());
        mixed["layer_changes"] = serde_json::json!([{"at": 1, "layer": layers[0]}]);
        mixed["expected_revision"] = session.revision().into();
        let error = session.apply(board::track::ADD_TRACKS, &mixed).unwrap_err().to_string();
        assert!(error.starts_with("This via would enter") && error.contains("rule area Track and via exclusion"), "{error}");
    }

    /// #922: only areas restricting the added kind of copper count toward the keepout
    /// geometry limit, so pad-only areas cannot block a track and track-only areas cannot
    /// block a via elsewhere on the board.
    #[test]
    fn unrelated_rule_areas_do_not_block_added_copper() {
        use board::{
            footprint_rule_area::{Restriction, RuleArea},
            padstack::CopperSelector,
        };
        let source = format!(
            "{}{OUTLINE})",
            ROUTED_BOARD.strip_suffix(')').unwrap().replacen("(arc (start 10 10) (mid 11 9) (end 12 10)", "(segment (start 10 10) (end 12 10)", 1)
        );
        let project = import(super::super::import(SCHEMATIC, "Unrelated areas").unwrap(), &source).unwrap().project;
        // Two placements of 17 areas with 250 points each exceed the 8,192-point placed limit.
        let ring: Vec<Point> = (0..250)
            .map(|i| {
                let angle = std::f64::consts::TAU * f64::from(i) / 250.0;
                Point { x_nm: (300_000.0 * angle.cos()).round() as i64, y_nm: 2_000_000 + (300_000.0 * angle.sin()).round() as i64 }
            })
            .collect();
        let restricted = |restriction| {
            let mut project = project.clone();
            let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut project).board);
            assert_eq!(board.footprints().len(), 2);
            for definition in board.definitions.values_mut() {
                std::sync::Arc::make_mut(definition).rule_areas = (0..17)
                    .map(|i| RuleArea {
                        id: format!("area-{i}"),
                        name: None,
                        boundary: ring.clone(),
                        holes: Vec::new(),
                        layers: vec![CopperSelector::Mounting],
                        disallow: vec![restriction],
                        allow_pad_nets: Vec::new(),
                    })
                    .collect();
            }
            let mut session = crate::Session::default();
            session.open_snapshot(project);
            session
        };
        let mut session = restricted(Restriction::Pads);
        let view = session.project().unwrap().boards().next().unwrap();
        let layer = view.setup().unwrap().copper_stack().last().unwrap().layer;
        let route = serde_json::json!({
            "layer": layer, "width_nm": 200_000, "expected_revision": session.revision(),
            "points": [{"x_nm": 8_000_000, "y_nm": 8_300_000}, {"x_nm": 11_000_000, "y_nm": 8_300_000}],
        });
        session.apply(board::track::ADD_TRACKS, &route).expect("pad-only areas do not block a track");
        let mut session = restricted(Restriction::Tracks);
        let via = serde_json::json!({
            "at": {"x_nm": 8_000_000, "y_nm": 8_300_000}, "via_diameter_nm": 600_000, "via_drill_nm": 300_000,
            "expected_revision": session.revision(),
        });
        session.apply(board::track::ADD_VIA, &via).expect("track-only areas do not block a via");
    }

    #[test]
    fn footprint_pad_and_courtyard_restrictions_keep_their_distinct_scopes() {
        use board::drc::Kind;
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 25 25) (layer "Edge.Cuts"))
          (footprint "Original:H1" (layer "F.Cu") (at 6 6) (attr board_only) (property "Reference" "H1")
            (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
            (fp_rect (start -1 -1) (end 1 1) (layer "F.CrtYd") (stroke (width 0.05) (type solid)))
            (zone (net 0) (layer "F.Cu") (name "Crowding")
              (keepout (tracks allowed) (vias allowed) (pads not_allowed) (copperpour allowed) (footprints not_allowed))
              (polygon (pts (xy 4 4) (xy 8 4) (xy 8 8) (xy 4 8)))))
          (footprint "Original:H2" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H2")
            (fp_rect (start -3 -3) (end -1 -1) (layer "F.CrtYd") (stroke (width 0.05) (type solid))))
          (footprint "Original:H3" (layer "F.Cu") (at 11 11) (attr board_only) (property "Reference" "H3")
            (pad "1" smd circle (at -4.5 -5) (size 0.4 0.4) (layers "F.Cu")))
          (footprint "Original:H4" (layer "B.Cu") (at 10 10) (attr board_only) (property "Reference" "H4")
            (fp_rect (start -3 -3) (end -1 -1) (layer "B.CrtYd") (stroke (width 0.05) (type solid)))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Footprint placement rules").unwrap(), source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("keepout restrictions left out")));
        let mut session = crate::Session::default();
        session.open_snapshot(imported.project);
        let view = session.project().unwrap().boards().next().unwrap();
        let footprints: BTreeMap<_, _> = view.footprints().map(|footprint| (footprint.reference, footprint.id)).collect();
        let report = view.check_design(board::drc::Rules::default());
        let items: BTreeSet<_> = report.violations.iter().filter(|v| v.kind == Kind::RuleArea).map(|v| v.items[1].clone()).collect();
        assert_eq!(items, BTreeSet::from([format!("{}:1", footprints["H1"]), footprints["H2"].clone(), format!("{}:1", footprints["H3"])]));
        let mut job = session.design_check_job(&serde_json::json!({"board":view.target.board})).unwrap();
        while !job.step(1) {}
        let incremental = job.take_report().unwrap();
        assert_eq!(
            report.violations.iter().filter(|v| v.kind == Kind::RuleArea).collect::<Vec<_>>(),
            incremental.violations.iter().filter(|v| v.kind == Kind::RuleArea).collect::<Vec<_>>()
        );
    }

    /// Refill an imported thermal zone after reopening its board with an enclosed cutout.
    #[test]
    fn imported_zone_refill_preserves_the_board_cutout() {
        let source = format!(
            r#"{}{OUTLINE}
            (zone (net "joined") (layer "F.Cu") (name "Front pour") (priority 3)
                (connect_pads (clearance 0.25))
                (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.4))
                (polygon (pts (xy 7 3) (xy 23 3) (xy 23 14) (xy 7 14)))))"#,
            ROUTED_BOARD.strip_suffix(')').unwrap()
        );
        let imported = import(super::super::import(SCHEMATIC, "Board with a pour cutout").unwrap(), &source).unwrap();
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let reopened = crate::persistence::decode_packed(&bytes).unwrap().project;
        let view = reopened.boards().next().unwrap();
        let zone = &view.zones()[0];
        assert_eq!(zone.options.priority, 3);
        assert_eq!(zone.options.connection, board::zones::Connection::Thermal);
        let fill = board::fill::compute(view).unwrap();
        let [island] = fill.zones[0].islands.as_slice() else { panic!("expected one retained copper island") };
        assert_eq!(island.region.contains([18_000_000, 5_000_000]).unwrap(), Some(true));
        assert_eq!(island.region.contains([20_000_000, 5_000_000]).unwrap(), Some(false));
        assert_eq!(island.region.contains([21_100_000, 5_000_000]).unwrap(), Some(false));
        assert!(!island.contacts.is_empty());
        assert_eq!(crate::persistence::encode_packed(reopened).unwrap(), bytes);
    }

    /// A unique sub-5 µm gap is repaired and reported, while a branch must fail.
    #[test]
    fn board_outline_repairs_only_unambiguous_joins() {
        let near = OUTLINE.replace("(end 2 18)", "(end 2 17.998)");
        let source = format!("{}{})", ROUTED_BOARD.strip_suffix(')').unwrap(), near);
        let imported = import(super::super::import(SCHEMATIC, "Near outline").unwrap(), &source).unwrap();
        assert!(imported.report.notes().any(|(note, count)| note.contains("joins repaired") && count == 1));
        let branched = format!(r#"{} (gr_line (start 2 17.999) (end 3 17) (layer "Edge.Cuts")))"#, source.strip_suffix(')').unwrap());
        let error = import(super::super::import(SCHEMATIC, "Ambiguous outline").unwrap(), &branched).unwrap_err().to_string();
        assert!(error.contains("closed, unbranched"), "{error}");
    }

    /// Refuse a gap or a crossing, since neither can identify a manufacturing boundary.
    #[test]
    fn board_outline_refuses_open_or_intersecting_contours() {
        for (edge, diagnostic) in [
            (OUTLINE.replace("(end 2 18)", "(end 2 17.99)"), "closed"),
            (OUTLINE.replace("(center 20 5) (end 21 5)", "(center 25 5) (end 26 5)"), "cross or touch"),
        ] {
            let source = format!("{}{})", ROUTED_BOARD.strip_suffix(')').unwrap(), edge);
            let error = import(super::super::import(SCHEMATIC, "Invalid board").unwrap(), &source).unwrap_err().to_string();
            assert!(error.contains("Edge.Cuts") && error.contains(diagnostic), "{error}");
        }
    }

    const MECHANICAL_SCHEMATIC: &str = r#"(kicad_sch (version 20231120)
        (lib_symbols
            (symbol "Test:Resistor" (property "Reference" "R") (property "Value" "Resistor")
                (symbol "Resistor_1_1"
                    (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1"))
                    (pin passive line (at 2.54 0 180) (length 1.27) (name "~") (number "2")))))
        (symbol (lib_id "Test:Resistor") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#;
    const MECHANICAL_BOARD: &str = r#"(kicad_pcb (version 20260206)
        (footprint "Original:Resistor" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
            (pad "1" thru_hole circle (at 0 0) (size 1.5 1.5) (drill 0.75) (layers "*.Cu" "*.Mask"))
            (pad "2" thru_hole circle (at 5 0) (size 1.5 1.5) (drill 0.75) (layers "*.Cu" "*.Mask")))
        (footprint "Original:Mount" (attr through_hole board_only) (layer "B.Cu") (at 20 25 90) (property "Reference" "H1")
            (pad "" np_thru_hole circle (at -2 1 90) (size 2 2) (drill 2) (layers "*.Cu" "*.Mask")))
        (footprint "Original:Fiducial" (attr smd board_only) (layer "F.Cu") (at 15 10) (property "Reference" "FID1")
            (pad "" smd circle (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask")))
        (footprint "Original:Logo" (attr board_only) (layer "B.Cu") (at 35 25) (property "Reference" "LOGO1")
            (fp_line (start 0 0) (end 1 2) (stroke (width 0.12) (type solid)) (layer "B.SilkS"))))"#;

    /// A round non-plated hole keeps no mask opening of its own: an opening wider than the drill
    /// is named in the report, while one the drill removes anyway is not.
    #[test]
    fn a_mask_opening_wider_than_a_round_hole_is_reported() {
        let note = |source: &str| {
            let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Mounting").unwrap(), source).unwrap();
            imported.report.notes().any(|(note, _)| note.contains("mask opening wider than its round non-plated hole"))
        };
        assert!(!note(MECHANICAL_BOARD));
        assert!(note(&MECHANICAL_BOARD.replace("(size 2 2) (drill 2)", "(size 3 3) (drill 2)")));
        assert!(!note(&MECHANICAL_BOARD.replace("(size 2 2) (drill 2) (layers \"*.Cu\" \"*.Mask\")", "(size 3 3) (drill 2) (layers \"*.Cu\")")));
    }

    /// Count the wider-mask and dropped-clearance notes after replacing the mounting hole's pad
    /// size, drill and layers.
    fn round_hole_mask_notes(hole: &str) -> (usize, usize) {
        let source = MECHANICAL_BOARD.replace("(size 2 2) (drill 2) (layers \"*.Cu\" \"*.Mask\")", hole);
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Mounting").unwrap(), &source).unwrap();
        let count = |text: &str| imported.report.notes().filter(|(note, _)| note.contains(text)).count();
        (count("mask opening wider than its round non-plated hole"), count("mask or paste clearance on a non-plated hole left out"))
    }

    /// Without copper, a positive pad mask margin still widens the dropped opening past the drill.
    #[test]
    fn a_copperless_round_hole_with_a_positive_mask_margin_is_reported() {
        assert_eq!(round_hole_mask_notes("(size 2 2) (drill 2) (layers \"*.Mask\") (solder_mask_margin 0.1)"), (1, 0));
        assert_eq!(round_hole_mask_notes("(size 2 2) (drill 2) (layers \"*.Mask\")"), (0, 0));
    }

    /// A negative mask margin that shrinks a wider pad back to the drill leaves nothing to report.
    #[test]
    fn a_negative_mask_margin_that_shrinks_the_opening_to_the_drill_is_not_reported() {
        assert_eq!(round_hole_mask_notes("(size 3 3) (drill 2) (layers \"*.Mask\") (solder_mask_margin -0.5)"), (0, 0));
        assert_eq!(round_hole_mask_notes("(size 3 3) (drill 2) (layers \"*.Cu\" \"*.Mask\") (solder_mask_margin -0.5)"), (0, 1));
    }

    /// With copper, the clearance note already names a dropped margin, so it is not repeated.
    #[test]
    fn a_copper_round_hole_reports_its_dropped_mask_margin_once() {
        assert_eq!(round_hole_mask_notes("(size 2 2) (drill 2) (layers \"*.Cu\" \"*.Mask\") (solder_mask_margin 0.1)"), (0, 1));
        assert_eq!(round_hole_mask_notes("(size 3 3) (drill 2) (layers \"*.Cu\" \"*.Mask\") (solder_mask_margin 0.1)"), (1, 1));
    }

    /// Count the wider-mask notes after replacing the mounting hole's shape, size, drill and layers.
    fn shaped_round_hole_mask_notes(hole: &str) -> usize {
        let source = MECHANICAL_BOARD.replace("circle (at -2 1 90) (size 2 2) (drill 2) (layers \"*.Cu\" \"*.Mask\")", hole);
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Mounting").unwrap(), &source).unwrap();
        imported.report.notes().filter(|(note, _)| note.contains("mask opening wider than its round non-plated hole")).count()
    }

    /// A square opening as wide as the drill reaches past it at the corners, while a circle does not.
    #[test]
    fn a_rectangular_mask_opening_as_wide_as_a_round_hole_is_reported() {
        assert_eq!(shaped_round_hole_mask_notes("rect (at -2 1 90) (size 2 2) (drill 2) (layers \"*.Cu\" \"*.Mask\")"), 1);
        assert_eq!(shaped_round_hole_mask_notes("circle (at -2 1 90) (size 2 2) (drill 2) (layers \"*.Cu\" \"*.Mask\")"), 0);
    }

    /// Corner rounding that keeps the opening inside the drill leaves nothing to report, though the
    /// same square with sharp corners would reach past it.
    #[test]
    fn a_rounded_rectangle_mask_opening_inside_a_round_hole_is_not_reported() {
        let rounded = "roundrect (at -2 1 90) (size 1.6 1.6) (drill 2) (roundrect_rratio 0.25) (layers \"*.Cu\" \"*.Mask\")";
        assert_eq!(shaped_round_hole_mask_notes(rounded), 0);
        assert_eq!(shaped_round_hole_mask_notes("rect (at -2 1 90) (size 1.6 1.6) (drill 2) (layers \"*.Cu\" \"*.Mask\")"), 1);
    }

    /// Preserve two independent user layers, private text, solid fills and an ordinary footprint arc.
    #[test]
    fn footprint_user_artwork_follows_placement_and_reopens() {
        use crate::persistence::{decode_packed, encode_packed};
        let source = MECHANICAL_BOARD.replace(
            "(property \"Reference\" \"R1\")",
            r#"(property "Reference" "R1")
            (private_layers "User.1")
            (fp_line (start 0 1) (end 2 1) (stroke (width 0.12) (type solid)) (layer "Dwgs.User"))
            (fp_text user "PCB Edge" (at 0 2 0) (layer "Dwgs.User") (effects (font (size 0.5 0.5) (thickness 0.1))))
            (fp_line (start 1 3) (end 2 3) (stroke (width 0.12) (type default)) (layer "Cmts.User"))
            (fp_poly (pts (xy 0 6) (xy 2 6) (xy 2 7) (xy 1 7) (xy 1 8) (xy 0 8))
                (stroke (width 0) (type default)) (fill solid) (layer "Cmts.User"))
            (fp_circle (center 0 0) (end 1 0) (fill yes) (layer "User.1"))
            (fp_text user "Private" (at 0 5 0) (layer "User.1") (effects (font (size 0.5 0.5) (thickness 0.1))))
            (fp_arc (start 1 0) (mid 0 1) (end -1 0) (stroke (width 0.1) (type default)) (layer "F.Fab"))"#,
        );
        let source = source.replace(
            "(version 20260206)",
            r#"(version 20260206) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)
                (36 "User.Drawings" user "Mechanical notes") (38 "User.Comments" user "Top") (41 "User.1" user "Footprint details"))"#,
        );
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Artwork").unwrap(), &source).unwrap();
        assert!(imported.report.notes().any(|(note, _)| note.contains("duplicates another layer name")));
        assert!(!imported.report.notes().any(|(note, _)| note.contains("artwork left out") || note.contains("artwork on an unsupported layer")));
        let packed = encode_packed(imported.project).unwrap();
        let reopened = decode_packed(&packed).unwrap().project;
        assert_eq!(encode_packed(reopened.clone()).unwrap(), packed);
        let definition = reopened.board.definitions.values().find(|definition| !definition.layer_artwork.is_empty()).unwrap();
        assert_eq!(definition.format, "pcbcraft-footprint/22");
        assert_eq!(definition.layer_artwork.len(), 6);
        let fills: Vec<_> = definition.layer_artwork.iter().flat_map(|item| item.paths()).filter(|path| !path.triangles.is_empty()).collect();
        assert_eq!(fills.len(), 2);
        let [polygon, circle] = fills.as_slice() else { panic!("expected a filled polygon and circle") };
        assert_eq!(polygon.stroke_nm, 0);
        assert_eq!(polygon.triangles.len(), 4);
        assert_eq!(circle.stroke_nm, 0);
        let doubled_area: i128 = polygon
            .triangles
            .iter()
            .map(|face| {
                let [a, b, c] = face.map(|index| polygon.points[index as usize]);
                (i128::from(b.x_nm - a.x_nm) * i128::from(c.y_nm - a.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(c.x_nm - a.x_nm)).abs()
            })
            .sum();
        assert_eq!(doubled_area, 6_000_000_000_000);
        assert_eq!(definition.user_layers.len(), 3);
        assert!(definition.user_layers.iter().any(|layer| layer.id == "user-1" && layer.name == "Footprint details"));
        assert!(definition.user_layers.iter().any(|layer| layer.id == "user-drawings" && layer.name == "Mechanical notes"));
        assert!(matches!(definition.artwork[0].graphic.geometry, Geometry::Arc { sweep_degrees: 180, .. }));
        let draft = crate::authoring::Item::from_footprint(definition).unwrap();
        let edited = crate::authoring::Item::decode(&draft.encode().unwrap()).unwrap();
        let output: FootprintDefinition = serde_json::from_value(edited.native().unwrap()).unwrap();
        assert_eq!(output.layer_artwork, definition.layer_artwork);
        assert_eq!(output.user_layers, definition.user_layers);
        let mut edit = crate::authoring::Session::new(edited, true).unwrap();
        let clear = crate::authoring::Action::SetUserArtwork { user_layers: Vec::new(), layer_artwork: Vec::new() };
        edit.execute(edit.revision(), clear).unwrap();
        assert!(edit.snapshot().layer_artwork.is_empty());
        edit.execute(edit.revision(), crate::authoring::Action::Undo).unwrap();
        assert_eq!(edit.snapshot().layer_artwork, definition.layer_artwork);

        let board = reopened.boards().next().unwrap();
        let layers = board.layers();
        let drawings = layers.iter().find(|layer| layer.name == "Mechanical notes").unwrap().id;
        let comments = layers.iter().find(|layer| layer.name == "User Comments").unwrap().id;
        assert!(!layers.iter().any(|layer| layer.name == "Footprint details"));
        let part = board.footprints().find(|part| part.reference == "R1").unwrap();
        let fill = part.user_graphics.iter().find(|path| !path.triangles.is_empty()).unwrap();
        assert_eq!(fill.layer, comments);
        assert_eq!(fill.triangles, polygon.triangles);
        assert_eq!(part.user_graphics.iter().filter(|path| !path.triangles.is_empty()).count(), 1);
        assert!(part.user_graphics.iter().filter(|path| path.layer == drawings).count() > 1);
        assert_eq!(part.user_graphics[0].points[1], Point { x_nm: 12_000_000, y_nm: 11_000_000 });
        let mut session = crate::Session::default();
        session.open_snapshot(reopened.clone());
        session
            .apply(
                crate::SET_FOOTPRINT_TRANSFORM,
                &serde_json::json!({
                    "footprint":part.id,"x_nm":30_000_000,"y_nm":40_000_000,"rotation":90,"side":"back","expected_revision":session.revision()
                }),
            )
            .unwrap();
        let changed = session.snapshot().unwrap();
        let moved = changed.boards().next().unwrap().footprints().find(|part| part.reference == "R1").unwrap();
        assert_eq!(moved.user_graphics[0].layer, drawings);
        let moved_fill = moved.user_graphics.iter().find(|path| !path.triangles.is_empty()).unwrap();
        assert_eq!(moved_fill.layer, comments);
        assert_eq!(moved_fill.triangles, fill.triangles);
        assert_ne!(moved_fill.points, fill.points);
        assert_eq!(moved.user_graphics[0].points[1], Point { x_nm: 31_000_000, y_nm: 42_000_000 });
    }

    #[test]
    fn footprint_user_artwork_tracks_live_reference_and_value_after_reopen() {
        use crate::{
            SET_SYMBOL_FIELDS,
            board::user_artwork as user,
            persistence::{decode_packed, encode_packed},
        };
        let source = MECHANICAL_BOARD.replace(
            "(property \"Reference\" \"R1\")",
            r#"(property "Reference" "R1")
            (fp_text user "${REFERENCE}" (at 0 2) (layer "Dwgs.User") (effects (font (size 0.5 0.5) (thickness 0.1))))
            (fp_text user "${VALUE}" (at 0 5) (layer "Cmts.User") (effects (font (size 0.5 0.5) (thickness 0.1))))"#,
        );
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Footprint lettering").unwrap(), &source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("artwork")));
        let reopened = decode_packed(&encode_packed(imported.project).unwrap()).unwrap().project;
        let definition = reopened.board.definitions.values().find(|definition| !definition.layer_artwork.is_empty()).unwrap();
        let [user::Artwork::Text { text: reference, .. }, user::Artwork::Text { text: value, .. }] = definition.layer_artwork.as_slice() else {
            panic!("expected reference and value artwork")
        };
        assert_eq!(reference.content, user::Content::Reference);
        assert_eq!(value.content, user::Content::Value);
        let board = reopened.boards().next().unwrap();
        let original = board.footprints().find(|part| part.reference == "R1").unwrap();
        assert!(!original.user_graphics.is_empty());
        let mut session = crate::Session::default();
        session.open_snapshot(reopened.clone());
        session
            .apply(
                SET_SYMBOL_FIELDS,
                &json!({
                    "symbol":reopened.symbols()[0].id(),"reference":"R123","value":"10k","expected_revision":session.revision()
                }),
            )
            .unwrap();
        let updated = session.snapshot().unwrap();
        let board = updated.boards().next().unwrap();
        let part = board.footprints().find(|part| part.reference == "R123").unwrap();
        assert_eq!(part.rotation, 0);
        for (artwork, name, expected_content) in
            [(&definition.layer_artwork[0], "User Drawings", "R123"), (&definition.layer_artwork[1], "User Comments", "10k")]
        {
            let layer = board.layers().iter().find(|layer| layer.name == name).unwrap().id;
            let mut literal = artwork.clone();
            let user::Artwork::Text { text, .. } = &mut literal else { panic!("expected literal footprint text") };
            text.content = user::Content::Literal { value: expected_content.into() };
            let expected: Vec<Vec<_>> = literal
                .paths()
                .map(|path| path.points.into_iter().map(|p| Point { x_nm: part.position.x_nm + p.x_nm, y_nm: part.position.y_nm + p.y_nm }).collect())
                .collect();
            let on_layer = |part: &board::view::FootprintView<'_>| {
                part.user_graphics.iter().filter(|path| path.layer == layer).map(|path| path.points.clone()).collect::<Vec<_>>()
            };
            assert_eq!(on_layer(&part), expected);
            assert_ne!(on_layer(&original), expected);
        }
    }

    /// Import separate mechanical geometry, then remove a real part through Update PCB.
    #[test]
    fn board_only_placements_reopen_and_survive_schematic_updates() {
        use crate::persistence::{decode_packed, encode_packed};
        use crate::{APPLY_UPDATE, PREVIEW_UPDATE};
        let converted = import(super::super::import(MECHANICAL_SCHEMATIC, "Mechanical").unwrap(), MECHANICAL_BOARD).unwrap();
        let saved = encode_packed(converted.project).unwrap();
        let project = decode_packed(&saved).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), saved);
        assert_eq!(project.components.len(), 1);
        assert_eq!(project.footprint_assignments().len(), 1);
        let board = project.boards().next().unwrap();
        let footprints: Vec<_> = board.footprints().collect();
        let [resistor, mounting, fiducial, logo] = footprints.as_slice() else { panic!("expected four footprints") };
        assert_eq!(resistor.pads[0].drill_nm, Some(750_000));
        assert!(mounting.bottom);
        assert_eq!(mounting.rotation, 90);
        assert_eq!(
            mounting.non_plated_holes,
            [CircularNpth {
                center: Point { x_nm: 21_000_000, y_nm: 27_000_000 },
                diameter_nm: 2_000_000,
                machining: Vec::new(),
                finished_hole: None
            }]
        );
        assert_eq!(fiducial.pads.len(), 1);
        assert!(fiducial.pads[0].net.is_none());
        assert!(logo.pads.is_empty());
        assert!(logo.graphics.iter().any(|graphic| graphic.purpose == GraphicPurpose::Silkscreen));
        for footprint in &footprints[1..] {
            assert!(board.footprint_part(&footprint.id).is_none());
            assert!(!footprint.pending_removal);
        }
        let board_only = project.board.footprints()[1..].to_vec();

        let symbol = project.symbols()[0].id();
        let mut session = crate::Session::default();
        session.open_snapshot(project);
        session.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        session.apply(crate::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
        let reviewed = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap();
        session
            .apply(APPLY_UPDATE, &json!({"plan_token":reviewed["board_update_preview"]["plan_token"],"expected_revision":session.revision()}))
            .unwrap();
        let reopened = decode_packed(&encode_packed(session.snapshot().unwrap()).unwrap()).unwrap().project;
        assert!(reopened.components.is_empty());
        assert_eq!(reopened.board.footprints(), board_only);
        assert!(reopened.footprint_assignments().is_empty());
    }

    #[test]
    fn imported_pad_groups_resolve_repeated_source_numbers_to_physical_addresses() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Connections" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "NT1")
            (net_tie_pad_groups "1, 2" "1, 3" "2, missing")
            (jumper_pad_groups ("2" "3"))
            (duplicate_pad_numbers_are_jumpers yes)
            (fp_rect (start -0.75 -0.2) (end 0.75 0.2) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu"))
            (fp_rect (start 1.3 -0.2) (end 1.8 0.2) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu"))
            (pad "1" smd rect (at -2 0) (size 1 1) (layers "F.Cu"))
            (pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu"))
            (pad "2" smd rect (at 1 0) (size 1 1) (layers "F.Cu"))
            (pad "3" smd rect (at 2.2 0) (size 1 1) (layers "F.Cu"))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Connections").unwrap(), source).unwrap();
        assert_eq!(imported.report.notes().filter(|(note, _)| note.contains("conflicting physical pads")).count(), 2);
        let packed = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&packed).unwrap().project;
        let definition = project.board.definitions.values().next().unwrap();
        let duplicate = definition.pads[1].number.as_str();
        assert!(duplicate.starts_with("IMP"));
        assert_eq!(definition.net_ties[0].pads, ["1", "2", duplicate]);
        assert_eq!(definition.jumper_groups[0].pads, ["2", "3"]);
        assert_eq!(definition.jumper_groups[1].pads, ["1", duplicate]);
        use board::user_artwork::{CopperOwner, LayerRef, LocalSide};
        assert_eq!(
            definition.layer_artwork.iter().map(|item| item.layer()).collect::<Vec<_>>(),
            [&LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "net-tie-1".into() } }]
        );
        let board = project.boards().next().unwrap();
        let footprint = board.footprints().next().unwrap();
        assert_eq!(footprint.user_graphics.len(), 1);
        assert_eq!(footprint.user_graphics[0].triangles.len(), 2);
        assert_eq!(definition.format, definition::CURRENT_FORMAT);
        assert!(board.fabrication_outputs().unwrap_err().contains("Accept the PCB connectivity baseline"));
        assert!(board.copper_shorts().unwrap_err().contains("Accept the PCB connectivity baseline"));
    }

    /// A paste-only pad has no copper land, and the second outline reaches the owner through the first.
    #[test]
    fn connected_copper_artwork_uses_the_actual_face_land() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Extension" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "C1")
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu"))
            (pad "2" smd rect (at 2.3 0) (size 0.8 0.8) (layers "F.Paste"))
            (fp_rect (start 0.3 -0.2) (end 1.2 0.2) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu"))
            (fp_rect (start 1.1 -0.2) (end 2.2 0.2) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu"))))"#;
        let project = import(super::super::import(MECHANICAL_SCHEMATIC, "Chained copper arts").unwrap(), source).unwrap().project;
        let definition = project.board.definitions.values().next().unwrap();
        assert_eq!(definition.layer_artwork.len(), 2);
        let board = project.boards().next().unwrap();
        let placement = board.footprints().next().unwrap();
        assert_eq!(placement.user_graphics.len(), 2);
        assert!(board.fabrication_outputs().is_ok());
    }

    #[test]
    fn copper_artwork_touching_only_a_pad_corner_is_omitted() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Extension" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "C1")
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu"))
            (fp_rect (start 0.5 0.5) (end 1 1) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu"))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Corner copper").unwrap(), source).unwrap();
        let definition = imported.project.board.definitions.values().next().unwrap();
        assert!(definition.layer_artwork.is_empty());
        assert!(imported.project.boards().next().unwrap().fabrication_outputs().is_ok());
    }

    #[test]
    fn net_tie_checks_distinguish_disconnected_and_undeclared_copper_contacts() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Tie" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "NT1")
            (net_tie_pad_groups "1, 2")
            (pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu"))
            (pad "2" smd rect (at 1 0) (size 1 1) (layers "F.Cu"))
            EXTRA))"#;
        let bridge = r#"(fp_rect (start -0.75 -0.2) (end 0.75 0.2) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu"))"#;
        let unrelated = r#"(pad "3" smd rect (at 1.8 0) (size 1 1) (layers "F.Cu"))"#;
        for (extra, expected) in [
            (String::new(), "has disconnected pads"),
            (bridge.to_owned(), ""),
            (format!("{bridge} {unrelated}"), "touches copper outside its declared pad group"),
        ] {
            let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Tie geometry").unwrap(), &source.replace("EXTRA", &extra)).unwrap();
            let board = imported.project.boards().next().unwrap();
            if expected.is_empty() {
                assert!(board.copper_shorts().is_ok());
            } else {
                assert!(board.copper_shorts().unwrap_err().contains(expected));
            }
        }
    }

    #[test]
    fn net_tie_check_reports_an_unresolved_arc_contact_before_the_feature_gate() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Tie" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "NT1")
            (net_tie_pad_groups "1, 2")
            (pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu"))
            (pad "2" smd rect (at 1 0) (size 1 1) (layers "F.Cu"))
            (fp_rect (start -0.75 -0.2) (end 0.75 0.2) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu")))
          (arc (start 7 Y) (mid 10 MID) (end 13 Y) (width 0.25) (layer "F.Cu") (net 0)))"#;
        for (y, mid, expected, touches) in [("13", "10", "touches routed copper", true), ("14", "11", "", false)] {
            let input = source.replace("MID", mid).replace("Y", y);
            let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Tie route contact").unwrap(), &input).unwrap();
            let board = imported.project.boards().next().unwrap();
            assert_eq!(board.arc_tracks().len(), 1);
            if expected.is_empty() {
                assert!(board.copper_shorts().is_ok());
            } else {
                assert!(board.copper_shorts().unwrap_err().contains(expected));
            }
            let route = board.arc_tracks()[0].id.to_string();
            let mut session = crate::Session::default();
            session.open_snapshot(imported.project);
            let request = json!({ "clearance_nm": 0 });
            let design = session.check_design(&request).unwrap();
            let findings = design["violations"].as_array().unwrap();
            assert!(!findings.iter().any(|entry| entry["kind"] == "unsupported_geometry"), "{design}");
            assert_eq!(
                findings.iter().any(|entry| {
                    entry["kind"] == "clearance"
                        && entry["items"].as_array().is_some_and(|items| {
                            items.iter().any(|item| item == &route)
                                && items.iter().any(|item| item.as_str().is_some_and(|id| id.contains(":net-tie:")))
                        })
                }),
                touches,
                "{design}"
            );
            let mut job = session.design_check_job(&request).unwrap();
            while !job.step(2) {}
            assert_eq!(json!(job.take_report().unwrap()), design);
        }
    }

    #[test]
    fn a_member_plane_clears_a_net_tie_bridge_without_joining_its_other_net() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Tie" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
            (net_tie_pad_groups "1, 2")
            (pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu") (net "separate"))
            (pad "2" smd rect (at 1 0) (size 1 1) (layers "F.Cu") (net "joined"))
            (fp_rect (start -0.75 -0.2) (end 0.75 0.2) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu")))
          (footprint "Original:Load" (layer "F.Cu") (at 21 20) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 0.8 0.8) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at 0 4) (size 0.8 0.8) (layers "F.Cu")))
          (zone (net "joined") (layer "F.Cu") (name "Tie member")
            (connect_pads yes (clearance 0.2))
            (fill yes (island_removal_mode 0))
            (polygon (pts (xy 6 6) (xy 25 6) (xy 25 25) (xy 6 25)))))"#;
        let project = import(super::super::import(SCHEMATIC, "Tie plane").unwrap(), source).unwrap().project;
        let view = project.boards().next().unwrap();
        let zone = &view.zones()[0];
        let fill = board::fill::compute(view).unwrap();
        let [plane] = fill.zones.as_slice() else { panic!("expected one member plane") };
        assert!(!plane.islands.is_empty(), "the bridge must not prevent refill");
        assert!(plane.islands.iter().all(|island| island.region.contains([10_000_000, 10_000_000]).unwrap() != Some(true)));
        let tie = view.footprints().find(|footprint| footprint.reference == "R1").unwrap();
        let load = view.footprints().find(|footprint| footprint.reference == "R2").unwrap();
        let root = |id: &str, pad: &str| fill.copper.pads[&(id.into(), pad.into())];
        assert_eq!(root(&tie.id, "2"), root(&load.id, "1"));
        assert_ne!(root(&tie.id, "1"), root(&tie.id, "2"));

        let cached = pcbcraft_geometry::planar::Regions::polygon(&[
            [9_900_000, 9_900_000],
            [10_100_000, 9_900_000],
            [10_100_000, 10_100_000],
            [9_900_000, 10_100_000],
        ])
        .unwrap();
        let comparison = board::fill::reference::compare(view, BTreeMap::from([(zone.id, cached)])).unwrap();
        assert_eq!(comparison.changed_zones, BTreeSet::from([zone.id]));
        assert!(!comparison.copper_matches);
    }

    #[test]
    fn gerber_plots_a_connected_net_tie_as_an_etched_component() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Tie" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
            (net_tie_pad_groups "1, 2")
            (pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu") (net "separate"))
            (pad "2" smd rect (at 1 0) (size 1 1) (layers "F.Cu") (net "joined"))
            (fp_rect (start -0.75 -0.2) (end 0.75 0.2) (stroke (width 0) (type default)) (fill yes) (layer "F.Cu")))
          (footprint "Original:Load" (layer "F.Cu") (at 21 20) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 0.8 0.8) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at 0 4) (size 0.8 0.8) (layers "F.Cu")))
          ROUTE)"#;
        let fresh = || super::super::import(SCHEMATIC, "Tie fabrication").unwrap();
        let imported = import(fresh(), &source.replace("ROUTE", "")).unwrap();
        let board = imported.project.boards().next().unwrap();
        let outputs = board.fabrication_outputs().unwrap();
        let top = outputs.iter().find(|file| file.contents.contains("Copper,L1,Top")).unwrap();
        let function = "%TA.AperFunction,EtchedComponent*%";
        let (before, region) = top.contents.split_once(function).unwrap();
        let (region, _) = region.split_once("G37*").unwrap();
        let footprint = board.footprints().find(|footprint| footprint.reference == "R1").unwrap();
        let [first, second] = footprint.pads.as_slice() else { panic!("expected two tie pads") };
        let expected_nets = [first, second].map(|pad| pad.net.as_deref().unwrap());
        assert_ne!(expected_nets[0], expected_nets[1]);
        for net in expected_nets {
            assert!(before.contains(&format!("%TO.N,{net}*%")), "missing net attribute for {net}: {before}");
        }
        assert!(before.ends_with("%TO.C,R1*%\n"));
        assert!(region.contains("X9250000Y-9800000D02*"));
        assert!(region.contains("X10750000Y-10200000D01*"));
        assert!(!region.contains("%TO.N,"));
        assert!(outputs.iter().all(|file| file.name == top.name || !file.contents.contains(function)));

        for (start, endpoint, net, allowed) in [
            ("10 10", "10 13", "0", false),
            ("17 10", "17 13", "0", true),
            ("9 10", "9 13", "\"separate\"", true),
            ("21 20", "10 10", "\"joined\"", true),
        ] {
            let route = format!(r#"(segment (start {start}) (end {endpoint}) (width 0.25) (layer "F.Cu") (net {net}))"#);
            let imported = import(fresh(), &source.replace("ROUTE", &route)).unwrap();
            let output = imported.project.boards().next().unwrap().fabrication_outputs();
            if allowed {
                assert!(output.is_ok());
            } else {
                assert!(output.unwrap_err().contains("touches routed copper"));
            }
        }
    }

    #[test]
    fn placed_pad_artwork_extends_copper_without_extending_its_aperture() {
        use crate::library_graphics::{Fill, Geometry, Graphic};
        use board::user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide};
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Expanded" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
            (pad "2" smd rect (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask" "F.Paste") (net "joined"))
            (pad "1" smd rect (at 0 3) (size 1 1) (layers "F.Cu") (net "separate")))
          (footprint "Original:Load" (layer "F.Cu") (at 16 10) (property "Reference" "R2")
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net "joined"))
            (pad "2" smd rect (at 0 3) (size 1 1) (layers "F.Cu")))
          (segment (start 12 10) (end 16 10) (width 0.25) (layer "F.Cu") (net "joined")))"#;
        let mut project = import(super::super::import(SCHEMATIC, "Owned copper").unwrap(), source).unwrap().project;
        let point = |x_nm, y_nm| crate::schematic::Point { x_nm, y_nm };
        let id = project.boards().next().unwrap().footprints().find(|fp| fp.reference == "R1").unwrap().id;
        let ordinal = crate::schematic::wiring::parse_id(&id, "footprint-").unwrap();
        let key = project.board.footprints().iter().find(|footprint| footprint.id == ordinal).unwrap().key().unwrap();
        let artwork = |start, side| Artwork::Shape {
            layer: LayerRef::Copper { side, owner: CopperOwner::Pad { number: "2".into() } },
            shape: Graphic {
                geometry: Geometry::Rectangle { min: point(start, -250_000), max: point(2_250_000, 250_000) },
                fill: Fill::Solid,
                stroke_nm: 0,
            },
        };
        for (start, side, expected_error) in [
            (250_000, LocalSide::Mounting, None),
            (600_000, LocalSide::Mounting, Some("one connected copper region")),
            (250_000, LocalSide::Opposite, Some("has no land on this copper layer")),
        ] {
            let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut project).board);
            let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
            definition.format = board::definition::USER_ARTWORK_FORMAT.into();
            definition.layer_artwork = vec![artwork(start, side)];
            let view = project.boards().next().unwrap();
            if let Some(error) = expected_error {
                assert!(view.fabrication_outputs().unwrap_err().contains(error));
                assert!(view.copper_shorts().unwrap_err().contains(error));
                continue;
            }
            let layer = view.tracks()[0].layer;
            let placed = view.footprint(&id).unwrap();
            let pad = placed.pads.iter().find(|pad| pad.number == "2").unwrap();
            assert!(pad.copper_land_on(layer).unwrap().contains_point(point(12_000_000, 10_000_000)));
            assert!(!pad.aperture_copper_land_on(layer).unwrap().contains_point(point(12_000_000, 10_000_000)));
            let copper = view.copper().unwrap();
            assert_eq!(copper.pads[&(id.clone(), "2".into())], copper.tracks[&view.tracks()[0].id]);
            assert!(view.copper_shorts().unwrap().violations.is_empty());
            let outputs = view.fabrication_outputs().unwrap();
            let top = outputs.iter().find(|file| file.contents.contains("Copper,L1,Top")).unwrap();
            let (pad_plot, _) = top.contents.split_once("%TO.P,R1,2*%").unwrap().1.split_once("G37*").unwrap();
            assert!(pad_plot.contains("X12250000"));
            assert!(board::fill::compute(view).is_ok());
        }
    }

    #[test]
    fn internal_jumpers_join_only_their_proven_accepted_net_airwires() {
        let schematic = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/jumper-control.kicad_sch"));
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Original:Jumper" (layer "F.Cu") (at 10 10) (property "Reference" "J1")
            GROUPS
            (pad "1" smd rect (at -2 0) (size 1 1) (layers "F.Cu") (net "JUMPER_BUS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net "JUMPER_BUS"))
            (pad "2" smd rect (at 2 0) (size 1 1) (layers "F.Cu"))))"#;
        for (settings, expected, inferred) in
            [("", 1, false), ("(duplicate_pad_numbers_are_jumpers yes)", 0, false), (r#"(jumper_pad_groups ("1" "2"))"#, 0, true)]
        {
            let imported = import(super::super::import(schematic, "Jumper airwires").unwrap(), &source.replace("GROUPS", settings)).unwrap();
            let mut session = crate::Session::default();
            session.open_snapshot(imported.project);
            session.apply(crate::INITIALIZE_UPDATE_BASELINE, &serde_json::json!({"expected_revision": session.revision()})).unwrap();
            let bytes = crate::persistence::encode_packed(session.snapshot().unwrap()).unwrap();
            let saved = crate::persistence::decode_packed(&bytes).unwrap().project;
            let view = saved.boards().next().unwrap();
            let footprint = view.footprints().find(|placed| placed.reference == "J1").unwrap();
            let physical_pads = &footprint.pads[..2];
            assert_eq!(physical_pads[0].net_membership, physical_pads[1].net_membership);
            assert_eq!(physical_pads[0].net_membership == footprint.pads[2].net_membership, inferred, "{settings}");
            let ratsnest = view.ratsnest().unwrap();
            let local_airwires =
                ratsnest.lines.iter().filter(|wire| wire.from.footprint == footprint.id && wire.to.footprint == footprint.id).count();
            assert_eq!(local_airwires, expected, "{settings}");
            let copper = view.copper().unwrap();
            let physical_islands = physical_pads.iter().map(|pad| copper.pads[&(footprint.id.clone(), pad.number.clone())]).collect::<BTreeSet<_>>();
            assert_eq!(physical_islands.len(), 2);
            assert!(view.copper_shorts().is_ok(), "{settings}");
            assert!(view.fabrication_outputs().is_ok(), "{settings}");
        }
    }

    #[test]
    fn post_machining_keeps_the_pilot_drill_and_both_faces() {
        use board::{post_machining::Operation, user_artwork::LocalSide};
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Machined" (layer "B.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu" "*.Mask")
              (front_post_machining counterbore (size 1.4) (depth 0.3))
              (back_post_machining countersink (size 1.6) (angle 90)))
            (pad "" np_thru_hole circle (at 4 0) (size 1 1) (drill 1) (layers "*.Cu" "*.Mask")
              (back_post_machining counterbore (size 2) (depth 0.25)))))"#;
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Plated recesses").unwrap(), source).unwrap();
        assert!(imported.report.notes().any(|(note, _)| note.contains("post-machined pad holes retained")));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        let definition = project.board.definitions.values().next().unwrap();
        let pad = &definition.pads[0];
        assert_eq!(pad.drill_nm, Some(1_000_000));
        assert_eq!(
            pad.machining,
            [
                Operation::Counterbore { side: LocalSide::Opposite, diameter_nm: 1_400_000, depth_nm: 300_000 },
                Operation::Countersink { side: LocalSide::Mounting, diameter_nm: 1_600_000, angle_mdeg: 90_000 },
            ]
        );
        let hole = &definition.non_plated_holes[0];
        assert_eq!(hole.diameter_nm, 1_000_000);
        assert_eq!(hole.machining, [Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 2_000_000, depth_nm: 250_000 }]);
        assert_eq!(definition.format, definition::CURRENT_FORMAT);
        let editor = crate::authoring::Item::from_footprint(definition).unwrap().footprint().unwrap();
        assert_eq!(editor.pads[0].machining, pad.machining);
        assert_eq!(editor.non_plated_holes[0], *hole);
        let mut non_plated_only = definition.as_ref().clone();
        non_plated_only.pads[0].machining.clear();
        let draft = crate::authoring::Item::from_footprint(&non_plated_only).unwrap();
        let encoded = serde_json::to_value(&draft).unwrap();
        assert_eq!(encoded["format"], "pcbcraft-library-item/10");
        let board = project.boards().next().unwrap();
        let recesses: Vec<_> = board.machined_recesses().collect();
        assert_eq!(recesses.len(), 3);
        let mounting_hole_recess = recesses.iter().find(|recess| recess.operation == hole.machining[0]).unwrap();
        assert!(mounting_hole_recess.from_bottom);
        assert!(board.fabrication_outputs().unwrap_err().contains("finished copper minimum"));
        assert_eq!(crate::persistence::encode_packed(project).unwrap(), bytes);
    }

    #[test]
    fn inline_reference_png_survives_offline_reopen_at_its_authored_scale() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        const PNG: &str =
            "iVBORw0KGgoAAAANSUhEUgAAAAIAAAAECAIAAAArjXluAAAACXBIWXMAAA9hAAAPYQGoP6dpAAAAEklEQVR4nGNQaahXMOhkwEYBAG3oB/HmjYP0AAAAAElFTkSuQmCC";
        let source = format!(
            r#"(kicad_pcb (version 20260206)
          (footprint "Original:Reference" (layer "B.Cu") (at 10 10) (attr board_only) (property "Reference" "I1")
            (image (at 1 2) (scale 1.5) (layer "B.Fab") (data "{PNG}"))
            (image (at 3 4) (scale 1) (layer "B.Fab") (data "{PNG}"))))"#
        );
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Offline reference images").unwrap(), &source).unwrap();
        assert!(crate::persistence::encode(imported.project.clone()).unwrap_err().contains("Binary project assets"));
        let mut missing_payloads = (*imported.project).clone();
        missing_payloads.asset_payloads = Arc::default();
        assert!(
            crate::persistence::encode_packed(Arc::new(missing_payloads)).unwrap_err().contains("missing or mismatched packaged footprint asset")
        );
        let packed = crate::persistence::encode_packed(imported.project).unwrap();
        let reopened = crate::persistence::decode_packed(&packed).unwrap();
        let definition = reopened.project.board.definitions.values().next().unwrap();
        assert!(definition.pads.is_empty());
        assert_eq!(definition.reference_images.len(), 2);
        let image = &definition.reference_images[0];
        assert_eq!(image.center, Point { x_nm: -1_000_000, y_nm: 2_000_000 });
        assert_eq!(image.source_layer.as_deref(), Some("B.Fab"));
        assert_eq!((image.width_nm, image.height_nm), (762_002, 1_524_003));
        assert_eq!(definition.assets[0].path, definition.assets[1].path);
        let bytes = STANDARD.decode(PNG).unwrap();
        assert_eq!(reopened.project.asset_payload(&definition.assets[0].path), Some(bytes.as_slice()));
        assert_eq!(reopened.documents.keys().filter(|key| key.starts_with("assets/")).count(), 1);
        assert_eq!(crate::persistence::encode_packed(reopened.project).unwrap(), packed);
    }

    #[test]
    fn footprint_model_reference_retains_pose_and_accepts_a_verified_identity() {
        use crate::library::parts::PointNm;
        use board::footprint_assets::{Asset, Axes, MediaType, Storage};
        let source = MECHANICAL_BOARD.replace(
            r#"(property "Reference" "R1")"#,
            r#"(property "Reference" "R1")
              (model "body.step" (offset (xyz -1 2.5 0.03)) (scale (xyz 1 2 0.5))
                 (rotate (xyz 90 -10 0)) (opacity 0.5) (hide yes))
              (model "secondary.wrl" (offset (xyz 0 0 0)) (scale (xyz 1 1 1)) (rotate (xyz 0 0 0)))"#,
        );
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Model references").unwrap(), &source).unwrap();
        assert!(imported.report.notes().any(|(note, count)| note.contains("references retained without resolving model files") && count == 2));
        let bytes = crate::persistence::encode_packed(imported.project).unwrap();
        let project = crate::persistence::decode_packed(&bytes).unwrap().project;
        assert_eq!(crate::persistence::encode_packed(project.clone()).unwrap(), bytes);
        let definition = project.board.definitions.values().find(|definition| !definition.imported_body_models.is_empty()).unwrap();
        let mut models = definition.imported_body_models.clone();
        assert_eq!(models[0].source_path.as_deref(), Some("body.step"));
        assert_eq!(models[0].offset, Some(PointNm { x_nm: -1_000_000, y_nm: 2_500_000, z_nm: 30_000 }));
        assert_eq!(models[0].rotation_mdeg, Some(Axes { x: 90_000, y: 350_000, z: 0 }));
        assert_eq!(models[0].scale_ppm, Some(Axes { x: 1_000_000, y: 2_000_000, z: 500_000 }));
        assert_eq!((models[0].visible, models[0].opacity_ppm), (Some(false), Some(500_000)));
        assert_eq!(models[1].source_path.as_deref(), Some("secondary.wrl"));

        let mut editor = crate::authoring::Session::new(crate::authoring::Item::from_footprint(definition).unwrap(), true).unwrap();
        let mut step = Asset {
            id: "original-model".into(),
            sha256: "a".repeat(64),
            media_type: MediaType::Step,
            path: "../body.step".into(),
            storage: Storage::LibraryRelative,
        };
        models[0].asset = Some(step.id.clone());
        let action = |step| crate::authoring::Action::SetFootprintAssets {
            assets: vec![step],
            imported_body_models: models.clone(),
            reference_images: Vec::new(),
        };
        let before = editor.inspect();
        assert!(editor.execute_change(editor.revision(), action(step.clone())).is_err());
        assert_eq!(editor.inspect(), before);
        step.path = "models/body.step".into();
        editor.execute_change(editor.revision(), action(step)).unwrap();
        let encoded = editor.snapshot().encode().unwrap();
        let reopened = crate::authoring::Item::decode(&encoded).unwrap().footprint().unwrap();
        assert_eq!(reopened.imported_body_models, models);
    }

    /// #1190: references through KiCad's model directory variable get their own report line,
    /// so the report says why stock models stay unresolved; other references keep the old line.
    #[test]
    fn kicad_model_directory_references_are_reported_apart_from_other_unresolved_models() {
        for path in [
            "${KICAD_3DMODEL_DIR}/R.3dshapes/R.wrl",
            "${KICAD10_3DMODEL_DIR}/Package_TO_SOT_SMD.3dshapes/SOT-23.step",
            "${KICAD6_3DMODEL_DIR}\\x.step",
        ] {
            assert!(uses_kicad_model_directory(path), "{path}");
        }
        for path in [
            "",
            "${KIPRJMOD}/body.step",
            "${KICAD10_FOOTPRINT_DIR}/body.step",
            "${KICAD_USER_3DMODEL_DIR}/body.step",
            "${KICADX_3DMODEL_DIR}/body.step",
            "${KICAD10_3DMODEL_DIR}",
            "${KICAD10_3DMODEL_DIR}body.step",
            "$(KICAD10_3DMODEL_DIR)/body.step",
            "models/${KICAD10_3DMODEL_DIR}/body.step",
        ] {
            assert!(!uses_kicad_model_directory(path), "{path}");
        }

        let source = MECHANICAL_BOARD.replace(
            r#"(property "Reference" "R1")"#,
            r#"(property "Reference" "R1")
              (model "${KICAD10_3DMODEL_DIR}/Package_TO_SOT_SMD.3dshapes/SOT-23.step")
              (model "${KICAD_3DMODEL_DIR}/Resistor_SMD.3dshapes/R_0603_1608Metric.wrl")
              (model "${KIPRJMOD}/body.step")
              (model "${KICAD10_FOOTPRINT_DIR}/body.step")
              (model "body.wrl")"#,
        );
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Model directory").unwrap(), &source).unwrap();
        let notes: BTreeMap<_, _> = imported.report.notes().collect();
        assert_eq!(
            notes.get("footprint model references through a KiCad 3D model directory variable retained without resolving model files"),
            Some(&2)
        );
        assert_eq!(notes.get("footprint model references retained without resolving model files"), Some(&3));
        let definition = imported.project.board.definitions.values().find(|definition| !definition.imported_body_models.is_empty()).unwrap();
        assert_eq!(definition.imported_body_models.len(), 5);
        assert!(definition.imported_body_models.iter().all(|model| model.asset.is_none()));
        assert_eq!(definition.imported_body_models[0].source_path.as_deref(), Some("${KICAD10_3DMODEL_DIR}/Package_TO_SOT_SMD.3dshapes/SOT-23.step"));
    }

    /// Artwork discarded at either stage names the affected placement in a successful import.
    #[test]
    fn board_only_partial_artwork_omissions_name_the_footprint() {
        let source = MECHANICAL_BOARD.replace(
            "(property \"Reference\" \"FID1\")",
            r#"(property "Reference" "FID1")
               (fp_line (start 0 0) (end 1 0) (stroke (width 0.12) (type dash)) (layer "F.SilkS"))
               (fp_line (start 0 0) (end 0 1) (stroke (width 0.12) (type solid)) (layer "F.Cu"))"#,
        );
        let converted = import(super::super::import(MECHANICAL_SCHEMATIC, "Mechanical").unwrap(), &source).unwrap();
        let notes: BTreeMap<_, _> = converted.report.notes().collect();
        assert_eq!(notes.get("footprint \"FID1\": artwork left out"), Some(&1));
        assert_eq!(notes.get("footprint \"FID1\": copper artwork has unsupported geometry or ambiguous pad ownership"), Some(&1));
        let board = converted.project.boards().next().unwrap();
        let fiducial = board.footprints().find(|footprint| footprint.reference == "FID1").unwrap();
        assert_eq!(fiducial.pads.len(), 1);
    }

    /// An absent symbol without an explicit source designation can still be a wrong board.
    #[test]
    fn board_only_import_refuses_unmarked_or_electrically_connected_orphans() {
        let fresh = || super::super::import(MECHANICAL_SCHEMATIC, "Mechanical").unwrap();
        let unmarked = MECHANICAL_BOARD.replace("(attr through_hole board_only)", "(attr through_hole)");
        let error = import(fresh(), &unmarked).unwrap_err().to_string();
        assert!(error.contains("H1") && error.contains("no matching board-eligible schematic component"), "{error}");
        let connected = MECHANICAL_BOARD.replace("(layers \"F.Cu\" \"F.Mask\")))", "(layers \"F.Cu\" \"F.Mask\") (net \"0\")))");
        let error = import(fresh(), &connected).unwrap_err().to_string();
        assert!(error.contains("FID1") && error.contains("board-only pad has an explicit net"), "{error}");
    }

    /// Two unrelated problems, a mounting hole's offset drill and a via to a layer the board
    /// doesn't have, are both named in one refusal, apart from the text box the import would
    /// leave out (#1029).
    #[test]
    fn unrelated_board_problems_are_refused_together() {
        const SOURCE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/board-text-two-problems.kicad_pcb"));
        let error = import(super::super::import(SCHEMATIC, "Two problems").unwrap(), SOURCE).unwrap_err();
        let CommandError::InvalidParams(message) = &error else { panic!("expected a refusal, got {error:?}") };
        let lines: Vec<&str> = message.lines().collect();
        assert_eq!(lines[0], BOARD_REFUSED, "{message}");
        let skipped = lines.iter().position(|line| *line == super::super::NOT_BLOCKING).expect(message);
        let blocking = &lines[1..skipped];
        assert!(
            blocking
                .iter()
                .any(|line| line.starts_with("- KiCad footprint H1: pad \"\" (record 1)")
                    && line.ends_with("offset non-plated drills are unsupported")),
            "{message}"
        );
        assert!(
            blocking.iter().any(|line| line.starts_with("- KiCad routing record 1") && line.ends_with("via must span F.Cu to B.Cu")),
            "{message}"
        );
        assert!(blocking.iter().any(|line| line.contains("connections between the board and the schematic")), "{message}");
        assert!(lines[skipped + 1..].iter().all(|line| line.starts_with("  left out or changed: ")), "{message}");
        assert!(lines[skipped + 1..].contains(&"  left out or changed: board text box left out (1×)"), "{message}");
    }

    /// A pad that fails parsing must not hide a conversion failure on another pad.
    #[test]
    fn pad_parse_and_conversion_errors_are_reported_together() {
        const SOURCE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/board-text-two-problems.kicad_pcb"));
        let malformed = SOURCE.replace(
            r#"(pad "" np_thru_hole circle (at 0 0)"#,
            r#"(pad "1" np_thru_hole circle (at 0 3) (size 2 2) (layers "*.Cu" "*.Mask"))
   (pad "2" np_thru_hole circle (at 0 0)"#,
        );
        assert_ne!(malformed, SOURCE);
        let message = import(super::super::import(SCHEMATIC, "Pad diagnostics").unwrap(), &malformed).unwrap_err().to_string();
        assert!(message.contains(r#"pad "1" (record 1) has an invalid or missing drill"#), "{message}");
        assert!(message.contains(r#"pad "2" (record 2): offset non-plated drills are unsupported"#), "{message}");
    }

    /// A board whose only problems are footprints holding nothing but drawings imports without
    /// them and lists each: one no schematic part claims, and one the reader can't read for its
    /// empty reference. Nothing of either stays on the board (#1029).
    #[test]
    fn drawings_only_footprints_that_cannot_import_are_left_out_and_listed() {
        const SOURCE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/fixtures/board-text-logos.kicad_pcb"));
        let imported = import(super::super::import(SCHEMATIC, "Logos").unwrap(), SOURCE).unwrap();
        let notes: BTreeMap<_, _> = imported.report.notes().collect();
        assert_eq!(
            notes.get("footprint \"LOGO1\": left out, as it holds only drawings and text: no matching board-eligible schematic component"),
            Some(&1),
            "{notes:?}"
        );
        assert_eq!(
            notes.get("footprint record 2 left out, as it holds only drawings and text: footprint 2 has a missing or invalid reference"),
            Some(&1),
            "{notes:?}"
        );
        assert!(imported.project.board.definitions.is_empty());
        let board = imported.project.boards().next().unwrap();
        assert_eq!(board.footprints().count(), 0);
        // The board's own silkscreen labels still import.
        assert_eq!(board.drawings().iter().filter(|drawing| drawing.text.is_some()).count(), 2);
    }

    /// A drawings-only footprint whose reference a schematic part claims is refused, not left
    /// out: a repeat of an imported reference, and one the reader couldn't read (#1029).
    #[test]
    fn claimed_drawings_only_footprints_are_refused() {
        let logo = r#"(footprint "Own:Logo" (layer "F.Cu") (at 1 1) (property "Reference" "R1")
            (fp_line (start 0 0) (end 2 0) (stroke (width 0.15) (type solid)) (layer "F.SilkS")))"#;
        let refusal = |extra: &str| {
            let source = format!("{}{extra})", ROUTED_BOARD.strip_suffix(')').unwrap());
            import(super::super::import(SCHEMATIC, "Claimed").unwrap(), &source).unwrap_err().to_string()
        };
        let message = refusal(logo);
        assert!(message.contains("KiCad footprint R1: duplicate reference designator"), "{message}");
        let message = refusal(&logo.replace("(at 1 1) ", ""));
        assert!(message.contains("footprint R1 has an invalid or missing position"), "{message}");
    }

    /// A footprint without a schematic part whose only drawing is copper or mask the importer
    /// can't draw is refused, not left out as drawings only: the copper it would lose is judged
    /// from the source record (#1029).
    #[test]
    fn unowned_footprints_with_unreadable_copper_drawings_are_refused() {
        for layer in ["F.Cu", "F.Mask"] {
            let footprint = format!(
                r#"(footprint "Own:Logo" (layer "F.Cu") (at 1 1) (property "Reference" "G1")
                (fp_line (start 0 0) (end 2 0) (stroke (width 0.15) (type dash)) (layer "{layer}")))"#
            );
            let source = format!("{}{footprint})", ROUTED_BOARD.strip_suffix(')').unwrap());
            let message = import(super::super::import(SCHEMATIC, "Copper logo").unwrap(), &source).unwrap_err().to_string();
            assert!(message.contains("KiCad footprint G1: no matching board-eligible schematic component"), "{layer}: {message}");
        }
    }

    /// When every routing record is refused, the refusal still says the routed-copper checks
    /// wait for them (#1029).
    #[test]
    fn refused_routing_alone_names_the_waiting_copper_checks() {
        let source = format!("{}(segment (start 1 2) (end 3 4) (layer \"F.Cu\")))", BOARD.strip_suffix(')').unwrap());
        let message = import(super::super::import(SCHEMATIC, "Unrouted").unwrap(), &source).unwrap_err().to_string();
        assert!(message.contains("routing record 1: width"), "{message}");
        assert!(message.contains("routed copper as a whole and its contacts with pads"), "{message}");
    }

    #[test]
    fn roundrect_with_zero_radius_imports_as_rectangle() {
        let source = BOARD
            .replacen("smd rect (at 1 4 90)", "smd roundrect (roundrect_rratio 0) (at 1 4 90)", 1)
            .replace("(shape oval) (size 2 1.5)", "(shape roundrect) (size 2 1.5) (roundrect_rratio 0)");
        for (source, expected) in
            [(source.clone(), (PadShape::Rectangle, 0)), (source.replace("rratio 0)", "rratio 0.25)"), (PadShape::RoundedRectangle, 150_000))]
        {
            let converted = import(super::super::import(SCHEMATIC, "Footprint fixture").unwrap(), &source).unwrap();
            let board = converted.project.board_view(converted.project.board_target().unwrap()).unwrap();
            let front = board.footprints().find(|footprint| footprint.reference == "R1").unwrap();
            let back_layer = board.setup().unwrap().copper_stack().last().unwrap().layer;
            let back_land = front.pads[0].copper_land_on(back_layer).unwrap();
            assert_eq!((front.pads[1].shape.clone(), front.pads[1].corner_radius_nm), expected);
            assert_eq!((back_land.shape, back_land.corner_radius_nm), (expected.0, if expected.1 == 0 { 0 } else { 375_000 }));
        }
    }

    /// Preserve both footprint poses, pin multiplicity and per-layer geometry through offline reopen.
    #[test]
    fn converted_kicad_footprints_round_trip() {
        let converted = import(super::super::import(SCHEMATIC, "Footprint fixture").unwrap(), BOARD).unwrap();
        let board = converted.project.board_view(converted.project.board_target().unwrap()).unwrap();
        let front = board.footprints().find(|footprint| footprint.reference == "R1").unwrap();
        let back = board.footprints().find(|footprint| footprint.reference == "R2").unwrap();
        assert!(!front.bottom && back.bottom);
        assert_eq!(front.pads[0].center, Point { x_nm: 12_000_000, y_nm: 9_000_000 });
        assert_eq!(back.pads[0].center, Point { x_nm: 21_000_000, y_nm: 22_000_000 });
        assert_eq!(back.non_plated_holes[0].diameter_nm, 1_000_000);
        let order: Vec<_> = board.setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
        assert_eq!(order.len(), 4);
        assert_eq!(front.pads[0].copper_land_on(order[3]).unwrap().size_nm, (2_000_000, 1_500_000));
        assert_eq!(front.pads[0].copper_land_on(order[1]).unwrap().size_nm, (1_500_000, 1_500_000));
        assert_eq!(front.pads[0].drill_nm, Some(500_000));
        let paste_only = &back.pads[2];
        assert!(paste_only.copper_lands().next().is_none());
        assert!(paste_only.aperture_override(crate::board::setup::Side::Back, true).flatten().is_some());
        assert_eq!(back.pads[3].plated_slot.unwrap().width_nm(), 600_000);
        let placement = &converted.project.board.footprints()[0];
        assert_eq!(placement.mapping.as_ref().unwrap()["1"].pads().len(), 2);
        assert!(front.graphics.iter().any(|graphic| graphic.purpose == GraphicPurpose::Fabrication));
        let bytes = crate::persistence::encode_packed(converted.project).unwrap();
        let reopened = crate::persistence::decode_packed(&bytes).unwrap();
        use crate::library::sources::{Catalog, Kind, inventory::Inventory};
        let inventory = Inventory::from_project(&reopened.project).unwrap();
        let catalog = Catalog::default();
        for entry in inventory.entries() {
            let item = &entry.item;
            let collection = inventory.project_collection(&item.key.library);
            match item.key.kind {
                Kind::Symbol => assert_eq!(collection, "Schematic symbols"),
                Kind::Footprint => {
                    assert_eq!(collection, "Board footprints");
                    assert_eq!(item.name, "Test");
                }
                _ => continue,
            }
            assert_eq!(inventory.status(item, &catalog), "Project-only");
        }
        assert_eq!(crate::persistence::encode_packed(reopened.project).unwrap(), bytes);
    }

    /// Some libraries draw a pad's mask and paste openings as detailed polygons instead of
    /// listing the layers on the pad. The openings have to reach the fabrication files.
    #[test]
    fn detailed_mask_and_paste_drawings_keep_the_opening() {
        use std::fmt::Write as _;
        let mut points = String::new();
        for step in 0..120 {
            let angle = std::f64::consts::TAU * f64::from(step) / 120.;
            write!(points, "(xy {:.6} {:.6}) ", angle.cos(), angle.sin()).unwrap();
        }
        points.push_str("(xy 1 0)");
        let drawing = |layer: &str| format!(r#"(fp_poly (pts {points}) (stroke (width 0.01) (type solid)) (fill yes) (layer "{layer}"))"#);
        let source = format!(
            r#"(kicad_pcb (version 20260206)
              (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
              (footprint "Original:Openings" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
                {} {}
                (pad "1" smd circle (at 0 0) (size 2 2) (layers "F.Cu"))))"#,
            drawing("F.Mask"),
            drawing("F.Paste"),
        );
        let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Drawn openings").unwrap(), &source).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("artwork")), "{:?}", imported.report.notes().collect::<Vec<_>>());
        let project = imported.project;
        let definition = project.board.definitions.values().next().unwrap();
        let area = |purpose| {
            let shapes = definition.layer_artwork.iter().filter_map(|item| match item {
                board::user_artwork::Artwork::Shape { layer: board::user_artwork::LayerRef::Technical { purpose: found, .. }, shape }
                    if *found == purpose =>
                {
                    Some(shape)
                }
                _ => None,
            });
            shapes
                .map(|shape| {
                    let Geometry::Polyline { points, closed: true } = &shape.geometry else { panic!("expected a polygon") };
                    assert!(points.len() <= 64 && shape.stroke_nm == 10_000 && shape.fill == Fill::Solid);
                    compound::signed_area(points).abs() as f64 / 2e12
                })
                .sum::<f64>()
        };
        let expected = 60. * (std::f64::consts::TAU / 120.).sin();
        for purpose in [board::user_artwork::TechnicalPurpose::Mask, board::user_artwork::TechnicalPurpose::Paste] {
            assert!((area(purpose) - expected).abs() < 1e-4, "{purpose:?}");
        }
        assert!(project.boards().next().unwrap().fabrication_outputs().is_ok());
    }

    /// A bridged three-pad jumper whose tie names only two pads keeps its bridge, and the tie
    /// covers what the copper joins.
    #[test]
    fn bridge_past_its_declared_net_tie_widens_the_tie() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Bridged" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "JP1")
            (net_tie_pad_groups "1, 2")
            (fp_poly (pts (xy -0.9 -0.3) (xy 0.88 -0.3) (xy 0.88 0.3) (xy -0.9 0.3)) (stroke (width 0) (type solid)) (fill yes) (layer "F.Cu"))
            (pad "1" smd rect (at -1.3 0) (size 1 1.5) (layers "F.Cu" "F.Mask"))
            (pad "2" smd rect (at 0 0) (size 1 1.5) (layers "F.Cu" "F.Mask"))
            (pad "3" smd rect (at 1.3 0) (size 1 1.5) (layers "F.Cu" "F.Mask"))))"#;
        let fresh = || super::super::import(MECHANICAL_SCHEMATIC, "Bridged jumper").unwrap();
        let widened = |imported: &Imported| imported.report.notes().any(|(note, _)| note.contains("net tie widened"));
        let imported = import(fresh(), source).unwrap();
        assert!(widened(&imported));
        let definition = imported.project.board.definitions.values().next().unwrap();
        assert_eq!(definition.net_ties.len(), 1);
        assert_eq!(definition.net_ties[0].pads, ["1", "2", "3"]);
        assert_eq!(definition.layer_artwork.len(), 1);

        // Copper within the declared tie leaves it alone.
        let imported = import(fresh(), &source.replace("0.88", "-0.4")).unwrap();
        assert!(!widened(&imported));
        let definition = imported.project.board.definitions.values().next().unwrap();
        assert_eq!(definition.net_ties[0].pads, ["1", "2"]);
        assert_eq!(definition.layer_artwork.len(), 1);
    }

    /// Two separate bars that each reach one more pad both widen the tie, in either file order.
    #[test]
    fn bars_past_a_net_tie_are_kept_in_any_order() {
        let upper =
            r#"(fp_poly (pts (xy -2 -0.6) (xy 1.2 -0.6) (xy 1.2 -0.4) (xy -2 -0.4)) (stroke (width 0) (type solid)) (fill yes) (layer "F.Cu"))"#;
        let lower = r#"(fp_poly (pts (xy -1 0.4) (xy 2.2 0.4) (xy 2.2 0.6) (xy -1 0.6)) (stroke (width 0) (type solid)) (fill yes) (layer "F.Cu"))"#;
        for bars in [[upper, lower], [lower, upper]] {
            let source = format!(
                r#"(kicad_pcb (version 20260206)
              (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
              (footprint "Original:Bridged" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "JP1")
                (net_tie_pad_groups "1, 2") {} {}
                (pad "3" smd rect (at -2 0) (size 0.6 1.5) (layers "F.Cu"))
                (pad "1" smd rect (at -0.8 0) (size 0.6 1.5) (layers "F.Cu"))
                (pad "2" smd rect (at 0.8 0) (size 0.6 1.5) (layers "F.Cu"))
                (pad "4" smd rect (at 2 0) (size 0.6 1.5) (layers "F.Cu"))))"#,
                bars[0], bars[1]
            );
            let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Bars").unwrap(), &source).unwrap();
            let definition = imported.project.board.definitions.values().next().unwrap();
            assert_eq!(definition.net_ties[0].pads, ["1", "2", "3", "4"]);
            assert_eq!(definition.layer_artwork.len(), 2);
        }
    }

    /// Two ties that would both take the same pad stay as declared, whichever island comes first.
    #[test]
    fn ties_that_would_share_a_pad_stay_as_declared() {
        let group = |pads: [&str; 2]| board::pad_groups::Group { id: pads[0].into(), pads: pads.map(str::to_owned).to_vec() };
        let declared = [group(["1", "2"]), group(["3", "4"])];
        let (first, second, own) = (BTreeSet::from(["1", "2", "5"]), BTreeSet::from(["3", "4", "5"]), BTreeSet::from(["3", "4", "6"]));
        for contacts in [[&first, &second], [&second, &first]] {
            let mut ties = declared.clone();
            widen_ties(&mut ties, contacts.into_iter());
            assert_eq!(ties, declared);
        }
        let mut ties = declared.clone();
        widen_ties(&mut ties, [&first, &own].into_iter());
        assert_eq!((ties[0].pads.len(), ties[1].pads.len()), (3, 3));
    }

    /// A drawing split into pieces only has to leave room for drawings that have none yet.
    #[test]
    fn split_drawings_use_the_slots_that_are_left() {
        let mut points = String::new();
        for step in 0..65 {
            let angle = std::f64::consts::TAU * f64::from(step) / 65.;
            points.push_str(&format!("(xy {:.6} {:.6}) ", angle.cos(), angle.sin()));
        }
        let opening = format!(r#"(fp_poly (pts {points}) (stroke (width 0) (type solid)) (fill yes) (layer "F.Mask"))"#);
        let lines = (0..255)
            .map(|i| format!(r#"(fp_line (start -3 {0}) (end 3 {0}) (stroke (width 0.01) (type solid)) (layer "F.Mask"))"#, f64::from(i) / 100.))
            .collect::<String>();
        let count = |drawings: String| {
            let source = format!(
                r#"(kicad_pcb (version 20260206)
              (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
              (footprint "Original:Openings" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1") {drawings}
                (pad "1" smd circle (at 0 0) (size 2 2) (layers "F.Cu"))))"#
            );
            let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Openings").unwrap(), &source).unwrap();
            imported.project.board.definitions.values().next().unwrap().layer_artwork.len()
        };
        let first = count(format!("{opening}{lines}"));
        assert!(first > 256);
        assert_eq!(count(format!("{lines}{opening}")), first);
    }

    /// 64 openings that split into eight pieces each fill the native limit. Only a drawing that
    /// takes one of those entries may push an opening out, wherever it stands in the file.
    #[test]
    fn split_drawings_only_give_way_to_drawings_in_the_same_collection() {
        let points = |corners: i32| {
            let corner = |step| {
                let angle = std::f64::consts::TAU * f64::from(step) / f64::from(corners);
                format!("(xy {:.6} {:.6}) ", angle.cos(), angle.sin())
            };
            (0..corners).map(corner).collect::<String>()
        };
        let opening = format!(r#"(fp_poly (pts {}) (stroke (width 0) (type solid)) (fill yes) (layer "F.Mask"))"#, points(256));
        let openings = opening.repeat(64);
        let line = |layer: &str| format!(r#"(fp_line (start -3 0) (end 3 0) (stroke (width 0.1) (type solid)) (layer "{layer}"))"#);
        let convert = |drawings: String| {
            let source = format!(
                r#"(kicad_pcb (version 20260206)
              (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
              (footprint "Original:Openings" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1") {drawings}
                (pad "1" smd circle (at 0 0) (size 2 2) (layers "F.Cu"))))"#
            );
            let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Openings").unwrap(), &source).unwrap();
            let left_out =
                imported.report.notes().filter(|(text, _)| text.contains("artwork on an unsupported layer")).map(|(_, count)| count).sum::<usize>();
            let definition = imported.project.board.definitions.values().next().unwrap();
            (definition.artwork.clone(), definition.layer_artwork.clone(), left_out)
        };
        let (_, pieces, left_out) = convert(openings.clone());
        assert_eq!((pieces.len(), left_out), (512, 0));

        // Silkscreen is stored apart from the openings, so it costs them nothing.
        let silk = line("F.SilkS");
        let after = convert(format!("{openings}{silk}"));
        assert_eq!((after.0.len(), after.1.len(), after.2), (1, 512, 0));
        assert!(after.1 == pieces);
        assert!(convert(format!("{silk}{openings}")) == after);

        // A mask line and copper on the pad each need an entry, so one opening gives way.
        let copper =
            r#"(fp_poly (pts (xy -0.5 -0.5) (xy 1.5 -0.5) (xy 1.5 0.5) (xy -0.5 0.5)) (stroke (width 0) (type solid)) (fill yes) (layer "F.Cu"))"#;
        for drawing in [line("F.Mask").as_str(), copper] {
            for drawings in [format!("{openings}{drawing}"), format!("{drawing}{openings}")] {
                let (_, artwork, left_out) = convert(drawings);
                assert_eq!((artwork.len(), left_out), (505, 1), "{drawing}");
            }
        }

        // Copper that is left out itself needs none.
        let stray = copper.replace("1.5", "8").replace("-0.5 ", "7 ");
        for drawings in [format!("{openings}{stray}"), format!("{stray}{openings}")] {
            assert!(convert(drawings).1 == pieces);
        }
    }

    /// KiCad names the net of every pad of an unconnected pin separately. The pads stay one
    /// unconnected terminal, while two real nets on one number remain a refusal.
    #[test]
    fn repeated_pads_of_an_unconnected_pin_import() {
        let source = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Shield" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
            (pad "1" thru_hole circle (at -2 0) (size 1.2 1.2) (drill 0.7) (layers "*.Cu" "*.Mask") (net "unconnected-(R1-SHIELD-Pad1)"))
            (pad "1" thru_hole circle (at 2 0) (size 1.2 1.2) (drill 0.7) (layers "*.Cu" "*.Mask") (net "unconnected-(R1-SHIELD-Pad1)_2"))
            (pad "2" smd rect (at 0 3) (size 1 1) (layers "F.Cu" "F.Mask"))))"#;
        let fresh = || super::super::import(MECHANICAL_SCHEMATIC, "Shield pads").unwrap();
        let project = import(fresh(), source).unwrap().project;
        let footprint = &project.board.footprints()[0];
        let shield = footprint.mapping.as_ref().unwrap().get("1").unwrap();
        assert_eq!(shield.pads().len(), 2);
        assert!(project.netlist().unwrap().netlist.nets.iter().all(|net| net.terminals.len() < 2));

        for other in ["unconnected-(R1-SHIELD-Pad2)", "unconnected-(R1-SHIELD-Pad1)_x", "GND"] {
            let conflicting = source.replace("unconnected-(R1-SHIELD-Pad1)_2", other);
            let error = import(fresh(), &conflicting).unwrap_err().to_string();
            assert!(error.contains("same pad number is assigned to different nets"), "{other}: {error}");
        }
    }

    /// A thermal-via footprint repeats its exposed pad on the other face. The copper lands on
    /// that layer alone, on both mounting sides, and needs a hole on the same net inside it.
    #[test]
    fn opposite_face_land_is_carried_by_a_plated_hole_inside_it() {
        let source = r#"(kicad_pcb (version 20260206)
          (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
          (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
          (footprint "Original:Thermal" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
            (pad "1" thru_hole circle (at 1 0.5) (size 0.5 0.5) (drill 0.2) (layers "*.Cu") (net "GND"))
            (pad "1" smd rect (at 0 0) (size 4 3) (layers "B.Cu") (net "GND") (zone_connect 2))
            (pad "1" smd rect (at 0 0) (size 3 2) (layers "F.Cu" "F.Mask") (net "GND"))
            (pad "2" smd rect (at 0 5) (size 1 1) (layers "F.Cu" "F.Mask"))))"#;
        let fresh = || super::super::import(MECHANICAL_SCHEMATIC, "Thermal pad").unwrap();
        // On the back, KiCad writes the same footprint with its layers exchanged.
        let flipped = source
            .replace("\"F.Cu\")", "\"X.Cu\")")
            .replace("(layers \"F.Cu\" \"F.Mask\")", "(layers \"B.Cu\" \"B.Mask\")")
            .replace("(layers \"B.Cu\") (net", "(layers \"F.Cu\") (net")
            .replace("\"X.Cu\")", "\"B.Cu\")");
        for (source, bottom) in [(source.to_owned(), false), (flipped, true)] {
            let imported = import(fresh(), &source).unwrap();
            assert!(imported.report.notes().any(|(note, _)| note.contains("opposite-face copper of a surface pad")));
            let bytes = crate::persistence::encode_packed(imported.project).unwrap();
            let project = crate::persistence::decode_packed(&bytes).unwrap().project;
            assert_eq!(crate::persistence::encode_packed(project.clone()).unwrap(), bytes);
            let board = project.boards().next().unwrap();
            let layers: Vec<_> = board.setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
            let placed = board.footprints().next().unwrap();
            assert_eq!(placed.pads.len(), 3);
            let covered = |layer: usize, x_nm: i64, y_nm: i64| {
                placed.pads.iter().any(|pad| pad.copper_land_on(layers[layer]).is_some_and(|land| land.contains_point(Point { x_nm, y_nm })))
            };
            let (mounting, opposite) = if bottom { (3, 0) } else { (0, 3) };
            for (x, y) in [(11_950_000, 11_450_000), (8_050_000, 8_550_000), (11_950_000, 8_550_000), (8_050_000, 11_450_000)] {
                assert!(covered(opposite, x, y), "bottom {bottom}: {x} {y}");
                assert!(!covered(mounting, x, y) && !covered(1, x, y) && !covered(2, x, y));
            }
            assert!(!covered(opposite, 12_050_000, 10_000_000) && !covered(opposite, 10_000_000, 11_550_000));
        }

        for (from, to) in [("(at 1 0.5) (size 0.5 0.5)", "(at 1.9 0.5) (size 0.5 0.5)"), ("thru_hole circle", "smd circle")] {
            let error = import(fresh(), &source.replace(from, to)).unwrap_err().to_string();
            assert!(error.contains("layer other than its mounting face"), "{error}");
        }
    }

    /// The imported plated hole after it took a land from the other face, or the refusal. `hole` and
    /// `land` are the pad records after their numbers.
    fn carried(hole: &str, land: &str) -> Result<RectPad, String> {
        let source = format!(
            r#"(kicad_pcb (version 20260206)
              (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
              (footprint "Original:Thermal" (layer "F.Cu") (at 10 10) (zone_connect 1) (property "Reference" "R1")
                (pad "1" thru_hole {hole} (net "GND"))
                (pad "1" smd {land} (net "GND"))
                (pad "2" smd rect (at 0 5) (size 1 1) (layers "F.Cu" "F.Mask"))))"#
        );
        let fresh = super::super::import(MECHANICAL_SCHEMATIC, "Opposite land").unwrap();
        let imported = import(fresh, &source).map_err(|error| error.to_string())?;
        let definition = imported.project.board.definitions.values().next().unwrap();
        Ok(definition.pads.iter().find(|pad| pad.drill_nm.is_some()).unwrap().clone())
    }

    /// Containment follows the real outline of round, oval and rounded lands, not the box around
    /// them.
    #[test]
    fn opposite_face_containment_uses_the_real_land_outline() {
        let round = |x: f64, size: f64| format!(r#"circle (at {x} 0) (size {size} {size}) (drill 0.4) (layers "*.Cu")"#);
        let circle = r#"circle (at 0 0) (size 1.2 1.2) (layers "B.Cu")"#;
        let oval = r#"oval (at 0 0) (size 3 1) (layers "B.Cu")"#;
        let rounded = r#"roundrect (at 0 0) (size 1.2 1.2) (roundrect_rratio 0.5) (layers "B.Cu")"#;
        // The hole's land may touch the edge, and the same land fits itself.
        for (hole, land) in [
            (round(0., 1.), circle),
            (round(0.1, 1.), circle),
            (round(0., 1.2), circle),
            (round(0., 1.), rounded),
            (round(1., 1.), oval),
            (round(-0.6, 0.8), oval),
        ] {
            let pad = carried(&hole, land).unwrap_or_else(|error| panic!("{hole} in {land}: {error}"));
            assert!(pad.pad_stack.unwrap().copper.iter().any(|entry| entry.layer == CopperSelector::Opposite));
        }
        // A smaller circle that is off center sticks out, even where its box corners pass the test
        // of a square land.
        for (hole, land) in [(round(0.15, 1.), circle), (round(0.15, 1.), rounded), (round(1.1, 1.), oval), (round(0., 1.3), circle)] {
            assert!(carried(&hole, land).unwrap_err().contains("no plated hole"), "{hole} in {land}");
        }
        // A land written for its own layer replaces the pad's common size.
        let own_size = r#"rect (at 0 0) (size 2 2) (layers "B.Cu") (padstack (mode custom) (layer "B.Cu" (shape rect) (size 1.2 1.2)))"#;
        let copper = carried(&round(0., 1.), own_size).unwrap().pad_stack.unwrap().copper;
        let feature = &copper.iter().find(|entry| entry.layer == CopperSelector::Opposite).unwrap().feature;
        assert!(matches!(feature, LayerFeature::Shape { land } if land.geometry.width_nm == 1_200_000), "{feature:?}");
        // A square hole land whose corners pass the round edge.
        assert!(carried(r#"rect (at 0 0) (size 1 1) (drill 0.4) (layers "*.Cu")"#, circle).is_err());
        assert!(carried(r#"rect (at 0 0) (size 0.8 0.8) (drill 0.4) (layers "*.Cu")"#, circle).is_ok());
    }

    /// Openings of the land and of the hole are both kept on each face, when one land describes them.
    #[test]
    fn opposite_face_land_brings_its_openings_on_both_faces() {
        let width = |feature: &Option<LayerFeature>| match feature {
            Some(LayerFeature::Shape { land }) => Some(land.geometry.width_nm),
            _ => None,
        };
        let hole = |size: f64, rest: &str| format!(r#"rect (at 0 0) (size {size} {size}) (drill 0.4) {rest}"#);
        let land = |layers: &str| format!(r#"rect (at 0 0) (size 1.2 1.2) (layers {layers})"#);

        let stack = carried(&hole(1., r#"(layers "*.Cu")"#), &land(r#""B.Cu" "*.Mask" "*.Paste""#)).unwrap().pad_stack.unwrap();
        for opening in [&stack.mounting_mask, &stack.opposite_mask, &stack.mounting_paste, &stack.opposite_paste] {
            assert_eq!(width(opening), Some(1_200_000));
        }
        // Without openings of its own the land adds none.
        let stack = carried(&hole(1., r#"(layers "*.Cu")"#), &land(r#""B.Cu""#)).unwrap().pad_stack.unwrap();
        for opening in [&stack.mounting_mask, &stack.opposite_mask, &stack.mounting_paste, &stack.opposite_paste] {
            assert_eq!(width(opening), None);
        }
        // The hole's larger mask opening already contains the land's.
        let wide = r#"(layers "*.Cu" "*.Mask") (solder_mask_margin 0.2)"#;
        let stack = carried(&hole(1., wide), &land(r#""B.Cu" "*.Mask""#)).unwrap().pad_stack.unwrap();
        assert_eq!((width(&stack.mounting_mask), width(&stack.opposite_mask)), (Some(1_400_000), Some(1_400_000)));
        // The land's paste contains the hole's.
        let stack = carried(&hole(1., r#"(layers "*.Cu" "B.Paste")"#), &land(r#""B.Cu" "B.Paste""#)).unwrap().pad_stack.unwrap();
        assert_eq!((width(&stack.mounting_paste), width(&stack.opposite_paste)), (None, Some(1_200_000)));
        // Neither opening contains the other, and one land cannot hold both.
        let long = r#"rect (at 0 0) (size 3 1.2) (layers "B.Cu" "B.Mask")"#;
        assert!(carried(&hole(1., r#"(layers "*.Cu" "*.Mask") (solder_mask_margin 0.3)"#), long).is_err());
    }

    /// A land without its own zone and thermal settings follows the footprint, so the hole's
    /// settings do not stay on the copper.
    #[test]
    fn opposite_face_land_brings_inherited_thermal_settings() {
        let hole = r#"rect (at 0 0) (size 1 1) (drill 0.4) (layers "*.Cu") (zone_connect 2) (thermal_gap 0.3) (clearance 0.25)"#;
        let pad = carried(hole, r#"rect (at 0 0) (size 1.2 1.2) (layers "B.Cu")"#).unwrap();
        let process = pad.process.unwrap();
        assert_eq!((process.zone_connection, process.thermal_gap_nm, process.clearance_nm), (None, None, Some(250_000)));
        let pad = carried(hole, r#"rect (at 0 0) (size 1.2 1.2) (layers "B.Cu") (thermal_gap 0.4)"#).unwrap();
        assert_eq!(pad.process.unwrap().thermal_gap_nm, Some(400_000));
    }

    /// A convex outline with more corners than one native polygon is its own hull, so hull clearance
    /// is kept. A concave outline, or an anchor outside the outline, still needs a different shape.
    #[test]
    fn detailed_convex_custom_pads_keep_hull_clearance() {
        let outline = (0..40)
            .map(|step| {
                let angle = std::f64::consts::TAU * f64::from(step) / 40.;
                format!("(xy {:.6} {:.6})", angle.cos(), angle.sin())
            })
            .collect::<Vec<_>>();
        let load = |points: &str, size: f64, clearance: &str| {
            let source = format!(
                r#"(kicad_pcb (version 20260206)
              (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
              (footprint "Original:Hull" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
                (pad "1" smd custom (at 0 0) (size {size} {size}) (layers "F.Cu" "F.Mask")
                  (options (clearance {clearance}) (anchor rect))
                  (primitives (gr_poly (pts {points}) (width 0) (fill yes))))))"#
            );
            let imported = import(super::super::import(MECHANICAL_SCHEMATIC, "Hull").unwrap(), &source);
            imported.map(|imported| imported.project.board.definitions.values().next().unwrap().pads[0].clone())
        };
        let round = outline.join(" ");
        assert_eq!(load(&round, 0.3, "convexhull").unwrap(), load(&round, 0.3, "outline").unwrap());
        assert!(load(&round, 1.9, "convexhull").is_err() && load(&round, 1.9, "outline").is_ok());
        let notched = format!("{round} (xy 0.2 0)");
        assert!(load(&notched, 0.1, "convexhull").is_err());
    }

    /// Plotted corner arcs take a custom outline past one native polygon, and a stroke on a
    /// concave outline widens its copper all round. Both keep the source shape.
    #[test]
    fn detailed_and_stroked_concave_custom_pads_keep_their_copper() {
        use std::fmt::Write as _;
        // An L with a notch at the lower right, its outer corner plotted as a quarter circle.
        let outline = |corner_points: usize| {
            let mut text = "(xy -1 -1) (xy 2 -1) (xy 2 0.5) (xy 0.5 0.5) (xy 0.5 2)".to_owned();
            let mut ring = vec![[-1.0, -1.0], [2.0, -1.0], [2.0, 0.5], [0.5, 0.5], [0.5, 2.0]];
            for step in 0..=corner_points {
                let angle = std::f64::consts::FRAC_PI_2 * step as f64 / corner_points as f64;
                let point = [-0.5 - 0.5 * angle.sin(), 1.5 + 0.5 * angle.cos()].map(|value: f64| (value * 1e6).round() / 1e6);
                write!(text, " (xy {} {})", point[0], point[1]).unwrap();
                ring.push(point);
            }
            let area = ring.iter().zip(ring.iter().cycle().skip(1)).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum::<f64>() / 2.;
            (text, area)
        };
        let source = |points: &str, width: f64| {
            format!(
                r#"(kicad_pcb (version 20260206)
              (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
              (footprint "Original:Detailed" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
                (pad "1" smd custom (at 0 0) (size 0.3 0.3) (layers "F.Cu" "F.Mask" "F.Paste")
                  (options (clearance outline) (anchor rect))
                  (primitives (gr_poly (pts {points}) (width {width}) (fill yes))))))"#
            )
        };
        let fresh = || super::super::import(MECHANICAL_SCHEMATIC, "Detailed pad").unwrap();
        for (corner_points, width) in [(40, 0.), (100, 0.), (200, 0.), (4, 0.1), (100, 0.1)] {
            let (points, area) = outline(corner_points);
            let imported = import(fresh(), &source(&points, width)).unwrap();
            let bytes = crate::persistence::encode_packed(imported.project).unwrap();
            let project = crate::persistence::decode_packed(&bytes).unwrap().project;
            let board = project.boards().next().unwrap();
            let land = board.footprints().next().unwrap().pads[0].default_copper_land().unwrap();
            let contour = land.contour();
            let shape = contour.resolved_regions().expect("compound copper");
            let boundaries = shape.boundaries().unwrap();
            assert!(boundaries.len() == 1 && boundaries[0].holes.is_empty(), "{corner_points} {width}");
            if width == 0. {
                assert!((shape.area().unwrap().value_nm2 - area.abs() * 1e12).abs() < 1e4, "{corner_points}");
            }
            // 0.04 mm into the notch is copper only when the 0.05 mm half-stroke reaches it.
            assert_eq!(shape.contains([11_000_000, 10_540_000]).unwrap(), Some(width > 0.));
            assert_eq!(shape.contains([11_000_000, 10_560_000]).unwrap(), Some(false));
            assert_eq!(shape.contains([11_000_000, 10_460_000]).unwrap(), Some(true));
            assert!(board.fabrication_outputs().is_ok());
        }
        // Repeating the first corner to close the ring changes nothing.
        let (points, area) = outline(100);
        let project = import(fresh(), &source(&format!("{points} (xy -1 -1)"), 0.)).unwrap().project;
        let land = project.boards().next().unwrap().footprints().next().unwrap().pads[0].default_copper_land().unwrap();
        let closed = land.contour().resolved_regions().expect("compound copper").area().unwrap().value_nm2;
        assert!((closed - area.abs() * 1e12).abs() < 1e4);

        let (points, _) = outline(300);
        assert!(import(fresh(), &source(&points, 0.)).unwrap_err().to_string().contains("unsupported"));
        let crossing = "(xy -1 -1) (xy 1 1) (xy 1 -1) (xy -1 1)";
        assert!(import(fresh(), &source(crossing, 0.)).is_err());
    }

    /// Refuse unreliable terminal joins and invalid lands with a source address.
    #[test]
    fn converted_kicad_footprints_refuse_mismatches() {
        let fresh = || super::super::import(SCHEMATIC, "Footprint fixture").unwrap();
        let incompatible = BOARD.replacen("(net \"joined\")", "(net \"other\")", 1);
        assert!(import(fresh(), &incompatible).unwrap_err().to_string().contains("board and schematic disagree"));
        let unsupported = BOARD.replacen("thru_hole circle", "thru_hole custom", 1);
        let error = import(fresh(), &unsupported).unwrap_err().to_string();
        assert!(error.contains("R1") && error.contains("pad \"1\"") && error.contains("unsupported land"));
    }

    #[test]
    fn repeated_pad_numbers_cannot_join_distinct_explicit_nets() {
        let board = BOARD.replace(
            "(pad \"2\" thru_hole oval (at 3 3 90) (size 2 1.5) (drill oval 1.2 0.6) (layers \"*.Cu\" \"*.Mask\"))",
            "(pad \"1\" thru_hole oval (at 3 3 90) (size 2 1.5) (drill oval 1.2 0.6) (layers \"*.Cu\" \"*.Mask\") (net \"singleton\"))",
        );
        let error = import(super::super::import(SCHEMATIC, "Footprint fixture").unwrap(), &board).unwrap_err().to_string();
        assert!(error.contains("R2") && error.contains("pad \"1\"") && error.contains("different nets"), "{error}");
    }

    #[test]
    fn quoted_zero_and_legacy_codes_are_distinct_net_tokens() {
        let fresh = || super::super::import(SCHEMATIC, "Footprint fixture").unwrap();
        let named_zero = BOARD.replace("(net \"joined\")", "(net \"0\")");
        assert!(import(fresh(), &named_zero).is_ok());
        let mixed = named_zero.replacen("(net \"0\")", "(net 7)", 1).replace("(layers (0", "(net 0 \"\") (net 7 \"0\") (layers (0");
        assert!(import(fresh(), &mixed).is_ok());
        assert!(import(fresh(), &mixed.replace("(net 7)", "(net 0)")).is_err());
        assert!(import(fresh(), &mixed.replace("(net 7)", "(net 7 \"other\")")).is_err());
    }

    #[test]
    fn shared_inner_padstack_land_reaches_every_inner_layer_on_both_faces() {
        let fresh = || super::super::import(SCHEMATIC, "Footprint fixture").unwrap();
        let shared = BOARD.replace("(mode custom) (layer \"B.Cu\"", "(mode front_inner_back) (layer \"Inner\"");
        for bottom in [false, true] {
            let source = if bottom {
                shared.replacen("(layer \"F.Cu\") (at 10", "(layer \"B.Cu\") (at 10", 1).replacen(
                    "(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")",
                    "(layers \"B.Cu\" \"B.Mask\" \"B.Paste\")",
                    2,
                )
            } else {
                shared.clone()
            };
            let converted = import(fresh(), &source).unwrap();
            let board = converted.project.board_view(converted.project.board_target().unwrap()).unwrap();
            let footprint = board.footprints().find(|footprint| footprint.reference == "R1").unwrap();
            assert_eq!(footprint.bottom, bottom);
            let sizes =
                board.setup().unwrap().copper_stack().map(|layer| footprint.pads[0].copper_land_on(layer.layer).unwrap().size_nm).collect::<Vec<_>>();
            assert_eq!(sizes, [(1_500_000, 1_500_000), (2_000_000, 1_500_000), (2_000_000, 1_500_000), (1_500_000, 1_500_000)]);
        }
        assert!(import(fresh(), &shared.replace("front_inner_back", "custom")).is_err());
    }
}
