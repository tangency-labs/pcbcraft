//! Authored secondary operations on circular plated and non-plated drills.

use super::{
    clearance::index::Tree,
    definition::{CircularNpth, MAX_OFFSET_NM},
    geometry::Contour,
    setup::{LayerPurpose, Side, Stratum, ThicknessBasis},
    user_artwork::LocalSide,
    view::BoardView,
};
use crate::schematic::Point;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// A local recess, addressed relative to the footprint's mounting face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Counterbore { side: LocalSide, diameter_nm: i64, depth_nm: i64 },
    Countersink { side: LocalSide, diameter_nm: i64, angle_mdeg: u32 },
}

impl Operation {
    fn side(self) -> LocalSide {
        match self {
            Self::Counterbore { side, .. } | Self::Countersink { side, .. } => side,
        }
    }

    fn valid_for(self, through_diameter_nm: i64) -> bool {
        let (diameter, valid_cut) = match self {
            Self::Counterbore { diameter_nm, depth_nm, .. } => (diameter_nm, (1..=MAX_OFFSET_NM).contains(&depth_nm)),
            Self::Countersink { diameter_nm, angle_mdeg, .. } => (diameter_nm, (1..180_000).contains(&angle_mdeg)),
        };
        valid_cut && ((through_diameter_nm + 1)..=MAX_OFFSET_NM).contains(&diameter)
    }

    /// Depth at which the secondary profile narrows to the pilot opening.
    fn depth(self, pilot_nm: i64) -> f64 {
        match self {
            Self::Counterbore { depth_nm, .. } => depth_nm as f64,
            Self::Countersink { angle_mdeg, diameter_nm, .. } => {
                (diameter_nm - pilot_nm) as f64 / (2. * (f64::from(angle_mdeg) / 2_000.).to_radians().tan())
            }
        }
    }

    /// Maximum diameter across an entire copper stratum begins at its nearest face.
    /// Round the cone outward so a sub-nanometer remainder cannot shrink the obstacle.
    fn widest_at(self, depth_nm: i64, pilot_nm: i64) -> i64 {
        match self {
            Self::Counterbore { depth_nm: stop, diameter_nm, .. } if depth_nm <= stop => diameter_nm,
            Self::Counterbore { .. } => pilot_nm,
            Self::Countersink { angle_mdeg, diameter_nm, .. } => {
                let half_angle = (f64::from(angle_mdeg) / 2_000.).to_radians();
                ((diameter_nm as f64 - 2. * depth_nm as f64 * half_angle.tan()).ceil() as i64).max(pilot_nm)
            }
        }
    }
}

/// The nearest copper face measured independently from either side of the laminate.
pub(super) struct NpthStack {
    minimum_nm: i64,
    layers: Vec<(Uuid, i64, i64)>,
}

impl NpthStack {
    /// Resolve explicit physical strata, using a declared minimum or subtracting available
    /// thickness tolerances. Rendering estimates never establish a physical drill depth.
    pub(super) fn capture(view: BoardView<'_>) -> Result<Self, String> {
        let setup = view.setup().ok_or("Round recess checks require a configured physical stackup.")?;
        let strata = &setup.stackup().strata;
        let mut positions = Vec::new();
        let mut thickness_nm = 0;
        for stratum in strata {
            let (layer, tolerance) = match stratum {
                Stratum::Copper { layer, thickness_basis, thickness_tolerance_nm, .. } => {
                    let tolerance = if *thickness_basis == Some(ThicknessBasis::Minimum) { 0 } else { thickness_tolerance_nm.unwrap_or(0) };
                    (Some(*layer), tolerance)
                }
                Stratum::Dielectric { thickness_tolerance_nm, .. }
                | Stratum::ThermalDielectric { thickness_tolerance_nm, .. }
                | Stratum::MetalBase { thickness_tolerance_nm, .. } => (None, thickness_tolerance_nm.unwrap_or(0)),
            };
            let thickness = stratum
                .thickness_nm()
                .map(|nm| nm - tolerance)
                .filter(|nm| *nm > 0)
                .ok_or("Round recess checks require positive thickness for every copper and dielectric stratum.")?;
            if let Some(layer) = layer {
                positions.push((layer, thickness_nm, thickness_nm + thickness));
            }
            thickness_nm += thickness;
        }
        let layers = positions.into_iter().map(|(layer, front, end)| (layer, front, thickness_nm - end)).collect();
        let minimum_nm = setup.board_thickness_for_checks().map_or(thickness_nm, |(declared, basis)| {
            let tolerance = if basis == ThicknessBasis::Nominal { setup.stackup().finished_thickness_tolerance_nm.unwrap_or(0) } else { 0 };
            thickness_nm.min(declared - tolerance)
        });
        Ok(Self { minimum_nm, layers })
    }

    /// Keep each exact physical layer with the widest cut that can reach it.
    pub(super) fn diameters(&self, hole: &CircularNpth, bottom: bool) -> BTreeMap<i64, Vec<Uuid>> {
        let mut diameters = BTreeMap::<_, Vec<_>>::new();
        for &(layer, front, back) in &self.layers {
            let diameter = hole.machining.iter().fold(hole.diameter_nm, |diameter, operation| {
                let from_bottom = bottom ^ (operation.side() == LocalSide::Opposite);
                let depth = if from_bottom { back } else { front };
                diameter.max(operation.widest_at(depth, hole.diameter_nm))
            });
            diameters.entry(diameter).or_default().push(layer);
        }
        diameters
    }
}

pub(super) fn read_operations<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Operation>, D::Error> {
    let operations = Vec::<Operation>::deserialize(de)?;
    if !(1..=2).contains(&operations.len()) {
        return Err(serde::de::Error::custom("expected one or two secondary machining operations"));
    }
    Ok(operations)
}

/// A footprint can have one operation per face. The pilot drilling must be explicitly round.
pub(super) fn valid(operations: &[Operation], through_diameter_nm: Option<i64>) -> bool {
    operations.is_empty()
        || through_diameter_nm.is_some_and(|diameter| {
            (1..MAX_OFFSET_NM).contains(&diameter)
                && operations.len() <= 2
                && (operations.len() != 2 || operations[0].side() != operations[1].side())
                && operations.iter().all(|operation| operation.valid_for(diameter))
        })
}

/// One physical recess located at an installed pad's through drill.
#[derive(Clone, Copy, Debug)]
pub struct ResolvedRecess {
    pub center: Point,
    pub pilot_nm: i64,
    pub from_bottom: bool,
    pub operation: Operation,
}

impl ResolvedRecess {
    /// Diameter removed by the secondary tool at a depth measured from the front surface.
    /// The result is absent where only the pilot remains.
    pub fn diameter_at_depth(self, depth_nm: i64, thickness_nm: i64) -> Option<i64> {
        let depth = if self.from_bottom { thickness_nm - depth_nm } else { depth_nm };
        match self.operation {
            Operation::Counterbore { depth_nm, diameter_nm, .. } => (depth <= depth_nm).then_some(diameter_nm),
            Operation::Countersink { angle_mdeg, diameter_nm, .. } => {
                let half_angle = (f64::from(angle_mdeg) / 2_000.0).to_radians();
                let diameter = (diameter_nm as f64 - 2.0 * depth as f64 * half_angle.tan()).round() as i64;
                (diameter > self.pilot_nm).then_some(diameter)
            }
        }
    }
}

pub(super) struct PlatedMouth {
    pub(super) id: String,
    pub(super) pad: String,
    pub(super) center: Point,
    diameter: i64,
    pub(super) ring_nm: f64,
}

/// Detect joined opposing cuts from distinct pilots. Cross-sections vary linearly
/// over the overlap interval, so it is enough to check its two limiting depths.
fn check_opposite_recess_overlap(cuts: &[ResolvedRecess], thickness_nm: i64) -> Result<(), String> {
    let widest = |cut: &ResolvedRecess| cut.operation.widest_at(0, cut.pilot_nm);
    let contour = |cut: &ResolvedRecess| Contour::capsule(cut.center, cut.center, widest(cut) as f64 / 2.);
    let index = Tree::new(cuts.iter().map(|cut| contour(cut).bounds()).collect());
    for front in cuts.iter().filter(|cut| !cut.from_bottom) {
        let max_z = front.operation.depth(front.pilot_nm).ceil() as i64;
        for i in index.candidates(contour(front).bounds(), 0.) {
            let back = &cuts[i];
            if !back.from_bottom {
                continue;
            }
            let min_z = thickness_nm - back.operation.depth(back.pilot_nm).ceil() as i64;
            if min_z > max_z {
                continue;
            }
            let dx = (front.center.x_nm - back.center.x_nm) as f64;
            let dy = (front.center.y_nm - back.center.y_nm) as f64;
            let distance = dx.hypot(dy);
            if [min_z, max_z].into_iter().any(|z| {
                let front_width = front.operation.widest_at(z.max(0), front.pilot_nm);
                let back_width = back.operation.widest_at((thickness_nm - z).max(0), back.pilot_nm);
                distance <= (front_width + back_width) as f64 / 2.
            }) {
                return Err("Non-plated recesses on opposite faces may join between separate pilots.".into());
            }
        }
    }
    Ok(())
}

impl<'a> BoardView<'a> {
    /// Plated cuts with verified remaining copper can use the unbroken barrel's 2D projection.
    /// Retain the mouth diameter for the separate outer-layer annular ring check.
    pub(super) fn plated_recess_mouths(self) -> Result<Vec<PlatedMouth>, String> {
        let board = &self.project().board;
        let mut mouths = Vec::new();
        if !board.definitions.values().any(|definition| definition.pads.iter().any(|pad| !pad.machining.is_empty()))
            && !board.footprints().iter().any(|footprint| footprint.pad_overrides.values().any(|pad| !pad.machining.is_empty()))
        {
            return Ok(mouths);
        }
        for footprint in board.footprints() {
            let definition = board.definition_for(footprint);
            let mut candidates =
                footprint.projected_pads(definition).filter_map(|(_, _, pad)| pad.filter(|pad| !pad.machining.is_empty())).peekable();
            if candidates.peek().is_none() {
                continue;
            }
            let id = format!("footprint-{}", footprint.id);
            let placed = self.footprint(&id).ok_or_else(|| format!("Plated post-machined footprint {id} is unavailable."))?;
            let pads: BTreeMap<_, _> = placed.pads.iter().map(|pad| (pad.number.as_str(), pad)).collect();
            for pad in candidates {
                let context = |message| format!("Plated post-machined pad {id}:{}: {message}", pad.number);
                let pilot = pad.drill_nm.ok_or_else(|| context("a round plated pilot hole is required."))?;
                let written_pilot = super::fabrication::written_drill_nm(pilot);
                let setup = self.setup().ok_or_else(|| context("explicit finished copper thickness is required."))?;
                let view = pads.get(pad.number.as_str()).ok_or_else(|| context("the pad geometry is unavailable."))?;
                for &operation in &pad.machining {
                    let side = if footprint.bottom ^ (operation.side() == LocalSide::Opposite) { Side::Back } else { Side::Front };
                    let layer = setup
                        .layers()
                        .iter()
                        .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(side))
                        .ok_or_else(|| context("the machining face has no copper layer."))?
                        .id;
                    let minimum = setup
                        .copper(layer)
                        .and_then(|facts| facts.finished)
                        .and_then(|finished| {
                            if finished.basis == Some(ThicknessBasis::Minimum) {
                                Some(finished.thickness_nm)
                            } else {
                                Some(finished.thickness_nm - finished.tolerance_nm?)
                            }
                        })
                        .ok_or_else(|| context("a finished copper minimum or a thickness with tolerance is required."))?;
                    if written_pilot <= 0 || !operation.valid_for(written_pilot) {
                        return Err(context("the recess does not widen the written drill diameter."));
                    }
                    if operation.depth(pilot.min(written_pilot)).ceil() >= minimum as f64 {
                        return Err(context("the recess may cut through the copper layer and disconnect it from the plated barrel."));
                    }
                    let diameter = operation.widest_at(0, pilot);
                    let land = view.copper_land_on(layer).ok_or_else(|| context("the machining face has no owning copper land."))?;
                    let ring_nm = land.contour().boundary_margin_nm(view.center) - diameter as f64 / 2.;
                    if ring_nm <= 0. {
                        return Err(context("the recess extends beyond the owning land."));
                    }
                    mouths.push(PlatedMouth { id: id.clone(), pad: pad.number.clone(), center: view.center, diameter, ring_nm });
                }
            }
        }
        Ok(mouths)
    }

    /// Verify non-plated recess depth and preserve every plated land's barrel connection.
    pub fn require_post_machining_support(self) -> Result<(), String> {
        let board = &self.project().board;
        if !board.definitions.values().any(|definition| {
            definition.non_plated_holes.iter().any(|hole| !hole.machining.is_empty()) || definition.pads.iter().any(|pad| !pad.machining.is_empty())
        }) && !board.footprints().iter().any(|footprint| footprint.pad_overrides.values().any(|pad| !pad.machining.is_empty()))
        {
            return Ok(());
        }
        let mouths = self.plated_recess_mouths()?;
        let mut recesses = Vec::new();
        for footprint in board.footprints() {
            let Some(definition) = board.definition_for(footprint) else { continue };
            recesses.extend(
                footprint
                    .non_plated_holes(definition)
                    .enumerate()
                    .filter(|(_, hole)| !hole.machining.is_empty())
                    .map(|(index, hole)| (format!("footprint-{}:npth:{}", footprint.id, index + 1), hole)),
            );
        }
        let stack = (!recesses.is_empty()).then(|| NpthStack::capture(self)).transpose()?;
        let plated: Vec<_> = self
            .vias()
            .iter()
            .map(|via| (None, Contour::capsule(via.at, via.at, via.drill_nm as f64 / 2.)))
            .chain(board.footprints().iter().flat_map(|footprint| {
                footprint.projected_pads(board.definition_for(footprint)).filter_map(|(_, center, pad)| {
                    let pad = pad?;
                    let key = Some((format!("footprint-{}", footprint.id), pad.number.clone()));
                    if let Some(slot) = pad.plated_slot {
                        return slot.resolve(center, footprint.rotation, footprint.bottom).map(|slot| (key, slot.contour()));
                    }
                    pad.drill_nm.map(|diameter| {
                        let widest = pad.machining.iter().fold(diameter, |max, &op| max.max(op.widest_at(0, diameter)));
                        (key, Contour::capsule(center, center, widest as f64 / 2.))
                    })
                })
            }))
            .collect();
        let index = Tree::new(plated.iter().map(|(_, hole)| hole.bounds()).collect());
        for mouth in mouths {
            let cut = Contour::capsule(mouth.center, mouth.center, mouth.diameter as f64 / 2.);
            let owner = (&mouth.id, &mouth.pad);
            if index
                .candidates(cut.bounds(), 0.)
                .into_iter()
                .any(|i| plated[i].0.as_ref().map(|(id, pad)| (id, pad)) != Some(owner) && cut.touches(&plated[i].1))
            {
                return Err(format!("Plated post-machined pad {}:{} may cut another plated barrel.", mouth.id, mouth.pad));
            }
        }
        let Some(stack) = stack else { return Ok(()) };
        for (name, hole) in recesses {
            let written_pilot = super::fabrication::written_drill_nm(hole.diameter_nm);
            if !valid(&hole.machining, Some(written_pilot)) {
                return Err(format!("Round recess {name} does not widen the written drill diameter."));
            }
            let pilot = hole.diameter_nm.min(written_pilot);
            let depth: f64 = hole.machining.iter().map(|operation| operation.depth(pilot).ceil()).sum();
            if !valid(&hole.machining, Some(hole.diameter_nm)) || depth >= stack.minimum_nm as f64 {
                return Err(format!("Round recess {name} does not leave positive stock between the machining faces."));
            }
            let widest = hole.machining.iter().map(|operation| operation.widest_at(0, hole.diameter_nm)).max().unwrap_or(hole.diameter_nm);
            let cut = Contour::capsule(hole.center, hole.center, widest as f64 / 2.);
            if index.candidates(cut.bounds(), 0.).into_iter().any(|i| cut.touches(&plated[i].1)) {
                return Err(format!("Round recess {name} may intersect a plated barrel."));
            }
        }
        let cuts: Vec<_> = self
            .machined_recesses_for(Some(false))
            .map(|mut cut| {
                cut.pilot_nm = cut.pilot_nm.min(super::fabrication::written_drill_nm(cut.pilot_nm));
                cut
            })
            .collect();
        check_opposite_recess_overlap(&cuts, stack.minimum_nm)
    }

    /// Project secondary pad drills into board coordinates and resolve their physical face.
    /// Include both plated pad pilots and non-plated footprint holes.
    pub fn machined_recesses(self) -> impl Iterator<Item = ResolvedRecess> + 'a {
        self.machined_recesses_for(None)
    }

    /// Select plated, non-plated or both types of pilot for the caller's drill file.
    pub(super) fn machined_recesses_for(self, plated: Option<bool>) -> impl Iterator<Item = ResolvedRecess> + 'a {
        let board = &self.project().board;
        board.footprints().iter().flat_map(move |footprint| {
            let definition = board.definition_for(footprint);
            let pads = (plated != Some(false)).then(|| footprint.projected_pads(definition)).into_iter().flatten().filter_map(|(_, center, pad)| {
                let pad = pad?;
                Some((center, pad.drill_nm?, pad.machining.as_slice()))
            });
            let holes = definition.filter(|_| plated != Some(true)).into_iter().flat_map(|definition| {
                definition.non_plated_holes.iter().map(|hole| (footprint.point(hole.center), hole.diameter_nm, hole.machining.as_slice()))
            });
            pads.chain(holes).flat_map(move |(center, pilot_nm, machining)| {
                machining.iter().copied().map(move |operation| ResolvedRecess {
                    center,
                    pilot_nm,
                    from_bottom: footprint.bottom ^ (operation.side() == LocalSide::Opposite),
                    operation,
                })
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{
        clearance::BoardGeometry,
        definition::USER_ARTWORK_FORMAT,
        drc::{Kind, Rules},
        track::{Track, tests::routed_fixture},
    };
    use std::sync::Arc;

    /// Two individually shallow cuts can jointly remove the complete laminate.
    #[test]
    fn opposite_counterbores_must_leave_stock_between_separate_pilots() {
        let cut = |x_nm, from_bottom| ResolvedRecess {
            center: Point { x_nm, y_nm: 0 },
            pilot_nm: 400_000,
            from_bottom,
            operation: Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 1_200_000, depth_nm: 600_000 },
        };
        assert!(check_opposite_recess_overlap(&[cut(0, false), cut(800_000, true)], 1_000_000).is_err());
        assert!(check_opposite_recess_overlap(&[cut(0, false), cut(800_000, true)], 1_300_000).is_ok());
        assert!(check_opposite_recess_overlap(&[cut(0, false), cut(1_300_000, true)], 1_000_000).is_ok());
    }

    #[test]
    fn recess_diameters_follow_the_layer_depth_and_flip_with_placement() {
        let [front, inner, back] = [1, 2, 3].map(Uuid::from_u128);
        let stack = NpthStack { minimum_nm: 1_000_000, layers: vec![(front, 0, 970_000), (inner, 200_000, 765_000), (back, 970_000, 0)] };
        let mut hole = CircularNpth {
            center: Point { x_nm: 0, y_nm: 0 },
            diameter_nm: 400_000,
            machining: vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 1_000_000, depth_nm: 200_000 }],
            finished_hole: None,
        };
        assert_eq!(stack.diameters(&hole, false), [(400_000, vec![back]), (1_000_000, vec![front, inner])].into());
        assert_eq!(stack.diameters(&hole, true), [(400_000, vec![front, inner]), (1_000_000, vec![back])].into());
        hole.machining = vec![Operation::Countersink { side: LocalSide::Mounting, diameter_nm: 1_000_000, angle_mdeg: 90_000 }];
        let resolved = stack.diameters(&hole, false);
        assert_eq!(resolved[&1_000_000], [front]);
        assert_eq!(resolved[&400_000], [back]);
        let (diameter, layers) = resolved.iter().find(|(_, layers)| layers.contains(&inner)).unwrap();
        assert!((600_000..=600_001).contains(diameter));
        assert_eq!(layers, &[inner]);
    }

    #[test]
    fn shallow_plated_recess_round_trips_in_fabrication_without_losing_the_pilot() {
        use crate::board::definition::CopperBinding;
        let mut session = routed_fixture();
        let view = session.project().unwrap().boards().next().unwrap();
        let outline = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points = [[-10_000_000, -10_000_000], [50_000_000, -10_000_000], [50_000_000, 50_000_000], [-10_000_000, 50_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        session
            .apply(
                crate::ADD_DRAWING,
                &serde_json::json!({"layer":outline,"points":points,"closed":true,"stroke_nm":100_000,
            "expected_revision":session.revision()}),
            )
            .unwrap();
        let mut project = session.snapshot().unwrap();
        let edit = |project: &mut Arc<crate::Project>, depth_nm| {
            let board = Arc::make_mut(&mut Arc::make_mut(project).board);
            let key = board.footprints()[0].key().unwrap();
            let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
            definition.format = USER_ARTWORK_FORMAT.into();
            let pad = &mut definition.pads[0];
            pad.copper = CopperBinding::AllCopper;
            pad.drill_nm = Some(200_000);
            pad.machining = vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 300_000, depth_nm }];
        };
        edit(&mut project, 20_000);
        let view = project.boards().next().unwrap();
        assert!(view.fabrication_outputs().unwrap_err().contains("finished copper minimum"));
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let setup = board.setup.as_ref().unwrap();
        let mut stack = setup.stackup().clone();
        for stratum in &mut stack.strata {
            if let Stratum::Copper { thickness_nm, thickness_basis, .. } = stratum {
                *thickness_nm = Some(35_000);
                *thickness_basis = Some(ThicknessBasis::Minimum);
            }
        }
        board.setup = Some(setup.with_physical_stackup(stack, setup.materials().to_vec()).unwrap());
        let view = project.boards().next().unwrap();
        assert!(view.copper_shorts().is_ok());
        let mouths = view.plated_recess_mouths().unwrap();
        let minimum = mouths[0].ring_nm.ceil() as i64 + 20_000;
        assert!(
            view.check_design(Rules { min_annular_ring_nm: minimum, ..Rules::default() })
                .violations
                .iter()
                .any(|violation| violation.kind == Kind::AnnularRing && violation.message.contains("Plated recess"))
        );
        let fabrication = view.fabrication().unwrap();
        let read_back = super::super::fabrication::zip(&fabrication.files).unwrap();
        assert!(super::super::fabrication::review::Package::read(&read_back).is_ok());
        let schedule = fabrication.files.iter().find(|out| out.name.ends_with("-PTH-Post-Plating.csv")).unwrap();
        let pilot = fabrication.files.iter().find(|out| out.name.ends_with("-PTH.drl")).unwrap();
        for row in schedule.contents.lines().skip(1) {
            let columns: Vec<_> = row.split(',').collect();
            assert!(pilot.contents.contains(&format!("X{}Y{}", columns[0], columns[1])));
            assert_eq!(&columns[2..], ["top", "counterbore", "0.200", "0.300000", "0.020000", ""]);
        }
        assert!(schedule.contents.lines().count() > 1);
        // A blind via file under the pilot file's name cannot hold the through pilots.
        let mut files = fabrication.files.clone();
        let pilot = files.iter_mut().find(|out| out.name.ends_with("-PTH.drl")).unwrap();
        let header = pilot.contents.lines().find(|line| line.contains("FileFunction,Plated,1,")).unwrap().to_owned();
        pilot.contents = pilot.contents.replace(&header, &header.replace(",PTH", ",Blind"));
        let error = super::super::fabrication::review::Package::read(&super::super::fabrication::zip(&files).unwrap()).unwrap_err();
        assert!(error.contains("no matching drill file"), "{error}");

        edit(&mut project, 35_000);
        let view = project.boards().next().unwrap();
        assert!(view.fabrication_outputs().unwrap_err().contains("disconnect it from the plated barrel"));
        assert!(view.copper_shorts().unwrap_err().contains("disconnect it from the plated barrel"));
    }

    #[test]
    fn round_npth_recess_checks_only_reached_layers() {
        let mut s = routed_fixture();
        let board = s.project().unwrap().boards().next().unwrap();
        let outline = board.layers().into_iter().find(|layer| layer.purpose == super::super::setup::LayerPurpose::Outline).unwrap().id;
        let outline_points = [[-10_000_000, -10_000_000], [50_000_000, -10_000_000], [50_000_000, 50_000_000], [-10_000_000, 50_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        s.apply(
            crate::ADD_DRAWING,
            &serde_json::json!({"layer":outline,"points":outline_points,"closed":true,"stroke_nm":100_000,
            "expected_revision":s.revision()}),
        )
        .unwrap();
        let mut project = s.snapshot().unwrap();
        let target = project.board_target().unwrap();
        let local = Point { x_nm: 2_000_000, y_nm: 2_000_000 };
        let (key, center) = {
            let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
            let placed = &board.footprints()[0];
            let key = placed.key().unwrap();
            let center = placed.point(local);
            let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
            definition.format = USER_ARTWORK_FORMAT.to_owned();
            definition.non_plated_holes.push(CircularNpth {
                center: local,
                diameter_nm: 400_000,
                machining: vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 1_000_000, depth_nm: 300_000 }],
                finished_hole: None,
            });
            (key, center)
        };
        assert!(project.board_view(target).unwrap().require_post_machining_support().unwrap_err().contains("every copper and dielectric"));
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let setup = board.setup.as_ref().unwrap();
        let mut stack = setup.stackup().clone();
        let layers: Vec<_> = stack
            .strata
            .iter_mut()
            .filter_map(|stratum| match stratum {
                Stratum::Copper { thickness_nm, layer, .. } => {
                    *thickness_nm = Some(35_000);
                    Some(*layer)
                }
                Stratum::Dielectric { thickness_nm, .. } => {
                    *thickness_nm = Some(930_000);
                    None
                }
                Stratum::ThermalDielectric { .. } | Stratum::MetalBase { .. } => None,
            })
            .collect();
        board.setup = Some(setup.with_physical_stackup(stack, setup.materials().to_vec()).unwrap());
        let ids = [Uuid::from_u128(1), Uuid::from_u128(2)];
        for (&id, layer) in ids.iter().zip(layers) {
            let at = Point { x_nm: center.x_nm + 550_000, y_nm: center.y_nm };
            board.tracks.push(Track { id, locked: false, layer, width_nm: 100_000, start: at, end: Point { x_nm: at.x_nm + 500_000, ..at } });
        }
        let view = project.board_view(target).unwrap();
        let geometry = BoardGeometry::try_with_arcs(view).unwrap();
        let violates = |id: Uuid| geometry.mechanical_violation(geometry.items.iter().position(|item| item.name == id.to_string()).unwrap(), 0);
        assert!(violates(ids[0]));
        assert!(!violates(ids[1]));
        let report = view.check_design(Rules { clearance_nm: 0, ..Rules::default() });
        assert!(report.violations.iter().any(|v| v.kind == Kind::Clearance && v.items.contains(&ids[0].to_string())));
        assert!(!report.violations.iter().any(|v| v.kind == Kind::Clearance && v.items.contains(&ids[1].to_string())));
        let fabrication = view.fabrication().unwrap();
        let schedule = fabrication.files.iter().find(|out| out.name.ends_with("-NPTH-Machining.csv")).unwrap();
        let hits = fabrication.files.iter().find(|out| out.name.ends_with("-NPTH.drl")).unwrap();
        for row in schedule.contents.lines().skip(1) {
            let columns: Vec<_> = row.split(',').collect();
            assert!(hits.contents.contains(&format!("X{}Y{}", columns[0], columns[1])));
            assert_eq!(&columns[2..], ["top", "counterbore", "0.400", "1.000000", "0.300000", ""]);
        }
        assert_eq!(schedule.contents.lines().count(), view.machined_recesses().count() + 1);
        let archive = super::super::fabrication::zip(&fabrication.files).unwrap();
        assert!(super::super::fabrication::review::Package::read(&archive).is_ok());
        let mut files = fabrication.files;
        let schedule = files.iter_mut().find(|out| out.name.ends_with("-NPTH-Machining.csv")).unwrap();
        schedule.contents = schedule.contents.replace("0.400,", "0.625,");
        let bad_archive = super::super::fabrication::zip(&files).unwrap();
        assert!(super::super::fabrication::review::Package::read(&bad_archive).unwrap_err().contains("pilot absent"));

        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.non_plated_holes[0].machining.push(Operation::Counterbore {
            side: LocalSide::Opposite,
            diameter_nm: 1_000_000,
            depth_nm: 700_000,
        });
        let invalid = project.board_view(target).unwrap();
        assert!(invalid.require_post_machining_support().unwrap_err().contains("positive stock"));
        assert!(invalid.fabrication_outputs().unwrap_err().contains("positive stock"));

        for (pilot, machining, expected) in [
            (400_501, Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 400_600, depth_nm: 300_000 }, "widen"),
            (400_499, Operation::Countersink { side: LocalSide::Mounting, diameter_nm: 2_400_000, angle_mdeg: 90_000 }, "positive stock"),
        ] {
            let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
            let hole = &mut Arc::make_mut(board.definitions.get_mut(&key).unwrap()).non_plated_holes[0];
            hole.diameter_nm = pilot;
            hole.machining = vec![machining];
            let error = project.board_view(target).unwrap().require_post_machining_support().unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
    }
}
