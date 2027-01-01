//! The board solid and its placed component models as one STEP assembly, which SolidCraft
//! inserts with Insert STEP: one product for the board, one per used model, and one occurrence
//! per bound footprint at its component pose.
//!
//! The caller supplies the models and binds them to footprints; nothing here reads or stores a
//! model record. The assembly is derived from one immutable board snapshot and the same input
//! gives the same bytes. A placement-only move that leaves the substrate unchanged moves only
//! the affected model occurrence; moving a footprint with drills can change the substrate too.

use std::collections::BTreeMap;
use std::fmt;

use pcbcraft_engine::board::view::{BoardTarget, BoardView};
use pcbcraft_engine::schematic::Point;
use pcbcraft_geometry::{AssemblyPart, Body, GeometryError, Occurrence, Transform, write_step_assembly};

use crate::BoardSolid;

/// The board's product and occurrence name in the assembly.
pub const BOARD_NAME: &str = "board";

/// A model bound to one placed footprint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Binding {
    /// The model placed (index into the models given to [`BoardAssembly::build`]).
    pub model: usize,
    /// Where the model sits in the footprint's model frame: the binding's alignment after any
    /// correction of the model file's own frame. A rotation and a translation only.
    pub alignment: Transform,
}

/// One placed footprint with a model.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedComponent {
    /// The footprint's ID.
    pub footprint: String,
    /// The occurrence's name in the assembly: the footprint's reference designator (see
    /// [`occurrence_names`]).
    pub name: String,
    /// The model placed (index into the models given to [`BoardAssembly::build`]).
    pub model: usize,
    /// The model's pose in the board/1 frame.
    pub transform: Transform,
}

/// Why an assembly was not made.
#[derive(Clone, Debug, PartialEq)]
pub enum AssemblyError {
    /// The board has no Board Outline drawing, so there is no board solid to export.
    NoOutline,
    /// Board Setup declares no finished thickness. Bottom parts sit on the bottom surface, so no
    /// nominal value stands in for it.
    NoFinishedThickness,
    /// The requested assembly variant is unknown or no longer valid for the board.
    InvalidVariant(String),
    /// A binding names a footprint that is not on the board.
    UnknownFootprint(String),
    /// A binding names a model that was not supplied.
    UnknownModel { footprint: String, model: usize },
    /// A model selected for export differs from its pinned record.
    ModelIntegrity(String),
    /// Requested copper cannot be represented completely.
    Copper(String),
    /// The board solid or the STEP writer refused.
    Geometry(GeometryError),
}

impl fmt::Display for AssemblyError {
    /// Explain missing board data or bindings, label model and copper failures, and pass through geometry errors.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOutline => f.write_str("the board has no outline; draw a closed Board Outline before exporting the assembly"),
            Self::NoFinishedThickness => f.write_str("declare the finished board thickness in Board Setup before exporting the assembly"),
            Self::InvalidVariant(reason) => f.write_str(reason),
            Self::UnknownFootprint(id) => write!(f, "a model is bound to {id}, which is not on the board"),
            Self::UnknownModel { footprint, model } => write!(f, "{footprint} is bound to model {model}, which was not supplied"),
            Self::ModelIntegrity(reason) => write!(f, "STEP model integrity check failed: {reason}"),
            Self::Copper(reason) => write!(f, "cannot export STEP copper: {reason}"),
            Self::Geometry(e) => fmt::Display::fmt(e, f),
        }
    }
}

impl std::error::Error for AssemblyError {}

impl From<GeometryError> for AssemblyError {
    fn from(e: GeometryError) -> Self {
        Self::Geometry(e)
    }
}

/// A board and its bound component models as one STEP assembly. Derived data: never store it in
/// the project or history.
#[derive(Debug)]
pub struct BoardAssembly {
    pub target: BoardTarget,
    /// The declared finished thickness, in nanometres.
    pub thickness_nm: i64,
    /// Each placed footprint with a model, in board order.
    pub components: Vec<PlacedComponent>,
    /// The placed footprints without a binding, in board order. They get no body.
    pub unbound: Vec<String>,
    /// The AP242 STEP assembly, with poses relative to the selected origin.
    pub step: Vec<u8>,
}

impl BoardAssembly {
    /// Make the assembly `name` of the explicitly addressed immutable board: its board solid
    /// ([`BoardSolid::build`]) and, for each placed footprint with a binding, its model at the
    /// component pose ([`component_pose`]). Each model is written once, however often it is
    /// placed; models no binding uses are neither validated nor written. Building changes no
    /// board state or undo.
    ///
    /// # Errors
    ///
    /// [`AssemblyError::NoOutline`] for a board without a Board Outline drawing;
    /// [`AssemblyError::NoFinishedThickness`] without a declared finished thickness; a binding to
    /// a footprint the board does not have or to a model not supplied; and the refusals of the
    /// board solid and [`write_step_assembly`].
    pub fn build(board: BoardView<'_>, name: &str, models: &[&Body], bindings: &BTreeMap<String, Binding>) -> Result<Self, AssemblyError> {
        let parts: Vec<AssemblyPart<'_>> = models.iter().map(|body| AssemblyPart { name: body.name(), bodies: std::slice::from_ref(body) }).collect();
        Self::build_parts(board, name, &parts, bindings, &[])
    }

    /// [`Self::build`] with models of any number of bodies, each written as one part under its
    /// own name, and `fixed` parts (copper, say) placed once each in the board frame after the
    /// board. Bindings index `models`.
    ///
    /// # Errors
    ///
    /// As for [`Self::build`], and the writer's refusal of a `fixed` part.
    pub fn build_parts(
        board: BoardView<'_>,
        name: &str,
        models: &[AssemblyPart<'_>],
        bindings: &BTreeMap<String, Binding>,
        fixed: &[AssemblyPart<'_>],
    ) -> Result<Self, AssemblyError> {
        Self::build_parts_at(board, name, models, bindings, fixed, [0; 3])
    }

    /// Like [`Self::build_parts`], relative to a point in board/1 coordinates (nm).
    /// Translate occurrences, not part geometry: the drilled substrate, fixed layers and
    /// aligned components all move together without changing their orientation.
    ///
    /// # Errors
    ///
    /// As for [`Self::build_parts`], or if a relative position overflows.
    pub fn build_parts_at(
        board: BoardView<'_>,
        name: &str,
        models: &[AssemblyPart<'_>],
        bindings: &BTreeMap<String, Binding>,
        fixed: &[AssemblyPart<'_>],
        origin_nm: [i64; 3],
    ) -> Result<Self, AssemblyError> {
        Self::build_parts_checked(board, name, models, bindings, fixed, origin_nm, || Ok(()))
    }

    /// As [`Self::build_parts_at`], with a cancellation checkpoint after building the board.
    ///
    /// # Errors
    /// Propagates assembly errors or the checkpoint error without starting the STEP writer.
    pub fn build_parts_checked<E: From<AssemblyError>>(
        board: BoardView<'_>,
        name: &str,
        models: &[AssemblyPart<'_>],
        bindings: &BTreeMap<String, Binding>,
        fixed: &[AssemblyPart<'_>],
        origin_nm: [i64; 3],
        before_write: impl FnOnce() -> Result<(), E>,
    ) -> Result<Self, E> {
        let thickness_nm = exportable_thickness(board)?;
        let relative = |mut pose: Transform| -> Result<Transform, AssemblyError> {
            for (value, origin) in pose.translation_nm.iter_mut().zip(origin_nm) {
                *value = value
                    .checked_sub(origin)
                    .ok_or_else(|| GeometryError::new(pcbcraft_geometry::ErrorCode::InvalidParams, "STEP export origin is out of range"))?;
            }
            Ok(pose)
        };
        let substrate = relative(Transform::IDENTITY)?;
        let mut placed = Vec::new();
        let mut unbound = Vec::new();
        for footprint in board.footprints() {
            let Some(binding) = bindings.get(&footprint.id) else {
                unbound.push(footprint.id);
                continue;
            };
            if binding.model >= models.len() {
                return Err(AssemblyError::UnknownModel { footprint: footprint.id, model: binding.model }.into());
            }
            let transform = component_pose(footprint.position, footprint.rotation, footprint.bottom, thickness_nm, &binding.alignment);
            placed.push((footprint.id, footprint.reference.into_owned(), binding.model, relative(transform)?));
        }
        if let Some(id) = bindings.keys().find(|id| !placed.iter().any(|(footprint, ..)| footprint == *id)) {
            return Err(AssemblyError::UnknownFootprint(id.clone()).into());
        }
        let names = occurrence_names(
            placed.iter().map(|(footprint, reference, ..)| (footprint.as_str(), reference.as_str())),
            fixed.iter().map(|part| part.name),
        );
        let components: Vec<_> = placed
            .into_iter()
            .zip(names)
            .map(|((footprint, _, model, transform), name)| PlacedComponent { footprint, name, model, transform })
            .collect();

        let solid = BoardSolid::build(board).map_err(AssemblyError::from)?;
        let board_bodies = [&solid.body];
        // Only pass bound models to the STEP writer, in caller order. Keep caller indices in
        // `components`, and remap only the STEP occurrences (whose part 0 is the board and whose
        // fixed parts follow it).
        let mut part_indices: BTreeMap<_, _> = components.iter().map(|c| (c.model, 0)).collect();
        let mut parts = vec![AssemblyPart { name: BOARD_NAME, bodies: &board_bodies }];
        parts.extend_from_slice(fixed);
        for (&model, part) in &mut part_indices {
            *part = parts.len();
            parts.push(models[model]);
        }
        let mut occurrences = vec![Occurrence { part: 0, name: BOARD_NAME, transform: substrate }];
        occurrences.extend(fixed.iter().enumerate().map(|(i, part)| Occurrence { part: i + 1, name: part.name, transform: substrate }));
        occurrences.extend(components.iter().map(|c| Occurrence { part: part_indices[&c.model], name: &c.name, transform: c.transform }));
        before_write()?;
        let step = write_step_assembly(name, &parts, &occurrences).map_err(AssemblyError::from)?;
        Ok(Self { target: solid.target, thickness_nm, components, unbound, step })
    }
}

/// The finished thickness of a board that can be exported as an assembly, checked before any
/// model is read: the board must have a Board Outline drawing and a declared finished thickness.
///
/// # Errors
///
/// [`AssemblyError::NoOutline`], then [`AssemblyError::NoFinishedThickness`].
pub fn exportable_thickness(board: BoardView<'_>) -> Result<i64, AssemblyError> {
    if board.profile_drawings().is_ok_and(|drawings| drawings.is_empty()) {
        return Err(AssemblyError::NoOutline);
    }
    board.setup().and_then(|setup| setup.stackup().finished_thickness_nm).ok_or(AssemblyError::NoFinishedThickness)
}

/// The occurrence name of each `(footprint ID, reference designator)`, in the order given: the
/// reference designator itself unless shared or reserved for [`BOARD_NAME`] or a fixed part.
/// Those references get the footprint ID in parentheses (`R? (footprint-12)`); an empty one
/// becomes the footprint ID. Generated labels skip reserved names, references and earlier labels.
pub fn occurrence_names<'a, 'b>(footprints: impl IntoIterator<Item = (&'a str, &'a str)>, fixed: impl IntoIterator<Item = &'b str>) -> Vec<String> {
    let footprints: Vec<_> = footprints.into_iter().collect();
    let mut uses = BTreeMap::<&str, usize>::new();
    for (_, reference) in &footprints {
        *uses.entry(reference.trim()).or_default() += 1;
    }
    let reserved: std::collections::BTreeSet<_> = std::iter::once(BOARD_NAME).chain(fixed).collect();
    let mut taken: std::collections::BTreeSet<_> = uses.keys().chain(&reserved).map(|name| (*name).to_owned()).collect();
    footprints
        .iter()
        .map(|(footprint, reference)| {
            let base = match reference.trim() {
                "" => (*footprint).to_owned(),
                name if uses[name] > 1 || reserved.contains(name) => format!("{name} ({footprint})"),
                name => return name.to_owned(),
            };
            let mut candidate = base.clone();
            let mut suffix = 2;
            while !taken.insert(candidate.clone()) {
                candidate = format!("{base} ({suffix})");
                suffix += 1;
            }
            candidate
        })
        .collect()
}

/// The pose of a model in the board/1 frame for a footprint at board `position`, turned
/// `rotation` whole degrees counterclockwise as seen from the top, on the bottom side when
/// `bottom`, on a board `thickness_nm` thick:
///
/// ```text
/// P = T(x, −y, 0) · Rz(r) · S · A
/// S = I                         on the top side
/// S = T(0, 0, −t) · Ry(180°)    on the bottom side
/// ```
///
/// `A` is `alignment`. A bottom part is turned over about Y, never mirrored, because the 2D
/// bottom placement mirrors local X before the rotation. Quarter turns are exact.
pub fn component_pose(position: Point, rotation: u16, bottom: bool, thickness_nm: i64, alignment: &Transform) -> Transform {
    let (sin, cos) = match rotation % 360 {
        0 => (0.0, 1.0),
        90 => (1.0, 0.0),
        180 => (0.0, -1.0),
        270 => (-1.0, 0.0),
        r => f64::from(r).to_radians().sin_cos(),
    };
    let turn =
        Transform { axes: [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0]], translation_nm: [position.x_nm, position.y_nm.saturating_neg(), 0] };
    let side = if bottom {
        Transform { axes: [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]], translation_nm: [0, 0, thickness_nm.saturating_neg()] }
    } else {
        Transform::IDENTITY
    };
    compose(&compose(&turn, &side), alignment)
}

/// `outer · inner`: `inner` first, then `outer`. The translation is rounded once to the nearest
/// nanometre.
pub fn compose(outer: &Transform, inner: &Transform) -> Transform {
    let apply = |v: [f64; 3]| -> [f64; 3] {
        let [x, y, z] = outer.axes;
        [0, 1, 2].map(|i| v[0] * x[i] + v[1] * y[i] + v[2] * z[i])
    };
    let axes = inner.axes.map(apply);
    let moved = apply(inner.translation_nm.map(|v| v as f64));
    let mut translation_nm = [0; 3];
    for ((t, m), o) in translation_nm.iter_mut().zip(moved).zip(outer.translation_nm) {
        *t = (m.round() as i64).saturating_add(o);
    }
    Transform { axes, translation_nm }
}
