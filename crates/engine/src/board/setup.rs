//! Stable layer identities and a uniform rigid stackup, independent of editor appearance.

use std::{collections::BTreeSet, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    materials::{self, Construction, Material, MaterialRef},
    reference_intent::{ReferenceBinding, ReferenceIntent},
    silkscreen::Settings,
};
use crate::{CommandError, SET_BOARD_SETUP, Session, fresh_id};

#[cfg(test)]
mod tests;

pub mod groups;
mod presets;
pub mod preview;
pub mod profile;
mod solder_mask;
pub use presets::StackupPreset;
pub use solder_mask::SolderMask;

/// Resource limits for the first format, not identities or fixed layer-number assignments.
pub(crate) const MAX_LAYERS: usize = 128;
pub(crate) const MAX_COPPER: usize = 64;
pub(super) const MAX_NAME: usize = 80;
/// Maximum supported laminate thickness, in nanometers (100 mm).
const MAX_THICKNESS_NM: i64 = 100_000_000;
/// Largest accepted base copper weight, in thousandths of an ounce per square foot (100 oz).
const MAX_COPPER_WEIGHT_MILLI_OZ: u32 = 100_000;

/// Which board surface a layer serves; internal copper has no surface side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Front,
    Back,
}

/// A layer's physical or documentation purpose, independent of its display name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerPurpose {
    Copper,
    Mask,
    Paste,
    Silkscreen,
    Adhesive,
    Fabrication,
    Courtyard,
    Outline,
    Mechanical,
    User,
}

/// One stable layer record. Its order here does not determine physical stack order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub id: Uuid,
    pub name: String,
    pub purpose: LayerPurpose,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
}

/// How a copper layer is used: routed signals, a plane, or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CopperRole {
    Signal,
    Plane,
    Mixed,
}

impl<'de> Deserialize<'de> for CopperRole {
    /// Accept only the published string variants, not externally tagged maps.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "signal" => Ok(Self::Signal),
            "plane" => Ok(Self::Plane),
            "mixed" => Ok(Self::Mixed),
            value => Err(serde::de::Error::unknown_variant(value, &["signal", "plane", "mixed"])),
        }
    }
}

/// Whether a specified thickness is the expected value or a guaranteed lower bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThicknessBasis {
    Nominal,
    Minimum,
}

impl<'de> Deserialize<'de> for ThicknessBasis {
    /// Accept only the published string variants, not externally tagged maps.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "nominal" => Ok(Self::Nominal),
            "minimum" => Ok(Self::Minimum),
            value => Err(serde::de::Error::unknown_variant(value, &["nominal", "minimum"])),
        }
    }
}

/// Copper foil as ordered, before plating and processing. Either value may be known alone;
/// foil thickness is never derived from the weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaseCopper {
    /// Nominal foil weight in thousandths of an ounce per square foot; 1000 is 1 oz.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub weight_milli_oz: Option<u32>,
    /// Foil thickness as stated by its source.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub thickness_nm: Option<i64>,
}

/// Copper references a catalog layer; dielectric has its own identity, legacy descriptive label,
/// optional construction and finished thickness. Ply stock thickness is never added to this value.
/// Copper `thickness_nm` is the finished conductor thickness, including any outer-layer plating;
/// its tolerance and basis qualify that value, and base copper describes the foil separately.
/// Omitted thickness is unknown. Zero is never an unspecified-thickness sentinel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Stratum {
    Copper {
        layer: Uuid,
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        thickness_nm: Option<i64>,
        /// How the layer is used; it does not assign nets.
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        role: Option<CopperRole>,
        /// The foil as ordered; it never changes the finished `thickness_nm`.
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        base_copper: Option<BaseCopper>,
        /// Symmetric tolerance on finished copper thickness; requires a specified thickness.
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        thickness_tolerance_nm: Option<i64>,
        /// Requires a specified thickness. Omitted means the basis is unknown.
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        thickness_basis: Option<ThicknessBasis>,
    },
    Dielectric {
        id: Uuid,
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        material: Option<String>,
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        construction: Option<Construction>,
        /// Symmetric tolerance on finished dielectric thickness; requires a specified thickness.
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        thickness_tolerance_nm: Option<i64>,
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        thickness_nm: Option<i64>,
    },
    /// Finished insulation separating the conductor from the metal substrate.
    ThermalDielectric {
        id: Uuid,
        material: MaterialRef,
        thickness_nm: i64,
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        thickness_tolerance_nm: Option<i64>,
    },
    /// The final substrate is structural metal, not a routed copper layer.
    MetalBase {
        id: Uuid,
        metal: BaseMetal,
        material: MaterialRef,
        thickness_nm: i64,
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        thickness_tolerance_nm: Option<i64>,
    },
}

impl Stratum {
    /// Return the specified thickness, retaining unknown values as `None`.
    pub fn thickness_nm(&self) -> Option<i64> {
        match self {
            Self::Copper { thickness_nm, .. } | Self::Dielectric { thickness_nm, .. } => *thickness_nm,
            Self::ThermalDielectric { thickness_nm, .. } | Self::MetalBase { thickness_nm, .. } => Some(*thickness_nm),
        }
    }

    /// Whether any optional physical data is authored, so removing the stratum would discard it.
    fn is_specified(&self) -> bool {
        match self {
            Self::Copper { thickness_nm, role, base_copper, thickness_tolerance_nm, thickness_basis, .. } => {
                thickness_nm.is_some() || role.is_some() || base_copper.is_some() || thickness_tolerance_nm.is_some() || thickness_basis.is_some()
            }
            Self::Dielectric { material, construction, thickness_tolerance_nm, thickness_nm, .. } => {
                material.is_some() || construction.is_some() || thickness_tolerance_nm.is_some() || thickness_nm.is_some()
            }
            Self::ThermalDielectric { .. } | Self::MetalBase { .. } => true,
        }
    }

    /// Compare only physical membership and order, excluding editable thickness/material data.
    fn identity(&self) -> (std::mem::Discriminant<Self>, Uuid) {
        let id = match self {
            Self::Copper { layer, .. } => *layer,
            Self::Dielectric { id, .. } | Self::ThermalDielectric { id, .. } | Self::MetalBase { id, .. } => *id,
        };
        (std::mem::discriminant(self), id)
    }
}

/// The substrate metal is explicit, not inferred from the material name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseMetal {
    Aluminium,
    Copper,
}

/// One stackup profile, ordered from front to back. Surface coatings are not strata: the
/// optional front and back solder mask entries sit outside the alternating copper/dielectric list.
/// The finished board thickness is declared separately from the strata: it covers plating,
/// coatings and fabrication variation, so it is never derived from the laminate sum.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stackup {
    pub id: Uuid,
    pub strata: Vec<Stratum>,
    /// Authored named memberships only; physical/role groups are computed on inspection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer_groups: Vec<groups::UserLayerGroup>,
    /// Nominal finished board thickness.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub finished_thickness_nm: Option<i64>,
    /// Symmetric tolerance on the nominal finished thickness; requires that thickness.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub finished_thickness_tolerance_nm: Option<i64>,
    /// Lowest finished thickness the board is declared to have, independent of the tolerance.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub declared_minimum_thickness_nm: Option<i64>,
    /// Solder mask over the front copper; omitted when unknown.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub front_solder_mask: Option<SolderMask>,
    /// Solder mask over the back copper; omitted when unknown.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub back_solder_mask: Option<SolderMask>,
}

impl Stackup {
    /// A profile with no declared board thickness.
    pub fn new(id: Uuid, strata: Vec<Stratum>) -> Self {
        Self {
            id,
            strata,
            layer_groups: Vec::new(),
            finished_thickness_nm: None,
            finished_thickness_tolerance_nm: None,
            declared_minimum_thickness_nm: None,
            front_solder_mask: None,
            back_solder_mask: None,
        }
    }

    /// Check for authored metal-base strata; validation then requires the complete construction.
    fn contains_metal_base_strata(&self) -> bool {
        self.strata.iter().any(|stratum| matches!(stratum, Stratum::ThermalDielectric { .. } | Stratum::MetalBase { .. }))
    }

    /// Retain declarations and named groups around new strata, dropping only removed layer IDs.
    fn with_strata(&self, strata: Vec<Stratum>) -> Self {
        let copper: BTreeSet<_> = strata
            .iter()
            .filter_map(|s| match s {
                Stratum::Copper { layer, .. } => Some(*layer),
                _ => None,
            })
            .collect();
        let mut next = Self { strata, ..self.clone() };
        for group in &mut next.layer_groups {
            group.layers.retain(|id| copper.contains(id));
        }
        next
    }
}

/// A copper layer's finished thickness with the qualifiers stored beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopperThickness {
    /// Finished conductor thickness, always positive.
    pub thickness_nm: i64,
    /// Symmetric tolerance, `None` when unknown.
    pub tolerance_nm: Option<i64>,
    /// Whether `thickness_nm` is nominal or a guaranteed minimum, `None` when unknown.
    pub basis: Option<ThicknessBasis>,
}

/// The stack facts of one copper layer. Every field is `None` when unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopperFacts {
    /// The catalog copper layer these facts describe.
    pub layer: Uuid,
    /// How the layer is used.
    pub role: Option<CopperRole>,
    /// The foil as ordered.
    pub base_copper: Option<BaseCopper>,
    /// The finished thickness with its qualifiers; `None` when the thickness is unspecified.
    pub finished: Option<CopperThickness>,
}

/// Validated board configuration. Deserialization validates all cross-references and bounds,
/// then sorts the catalog by ID without changing the physical order of strata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "SetupRecords")]
pub struct BoardSetup {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    materials: Vec<Material>,
    layers: Vec<Layer>,
    stackup: Stackup,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupRecords {
    #[serde(default)]
    materials: Vec<Material>,
    layers: Vec<Layer>,
    stackup: Stackup,
}

impl TryFrom<SetupRecords> for BoardSetup {
    type Error = String;

    /// Refuse malformed or unsupported constructions before creating an adoptable setup.
    fn try_from(mut records: SetupRecords) -> Result<Self, Self::Error> {
        let material_keys = materials::validate_catalog(&mut records.materials)?;
        if !(2..=MAX_LAYERS).contains(&records.layers.len()) {
            return Err(format!("board setup requires 2 to {MAX_LAYERS} layers"));
        }
        let count = records.stackup.strata.len();
        let metal_base = records.stackup.contains_metal_base_strata();
        if metal_base {
            if !matches!(records.stackup.strata.as_slice(), [Stratum::Copper { .. }, Stratum::ThermalDielectric { .. }, Stratum::MetalBase { .. }]) {
                return Err("metal-base stackup requires one front copper, one thermal dielectric and one final metal base".to_owned());
            }
        } else if !(3..=2 * MAX_COPPER - 1).contains(&count) || count % 2 != 1 {
            return Err("rigid stackup requires alternating copper and dielectric strata, starting and ending with copper".to_owned());
        }
        let mut ids = BTreeSet::new();
        unique_id(&mut ids, records.stackup.id)?;
        let mut names = BTreeSet::new();
        for layer in &records.layers {
            unique_id(&mut ids, layer.id)?;
            valid_text("layer name", &layer.name)?;
            if !names.insert(layer.name.to_lowercase()) {
                return Err(format!("duplicate layer name: {}", layer.name));
            }
            match layer.purpose {
                LayerPurpose::Mask
                | LayerPurpose::Paste
                | LayerPurpose::Silkscreen
                | LayerPurpose::Adhesive
                | LayerPurpose::Fabrication
                | LayerPurpose::Courtyard
                    if layer.side.is_none() =>
                {
                    return Err(format!("layer {} needs an explicit front or back side", layer.name));
                }
                LayerPurpose::Outline if layer.side.is_some() => return Err("outline layers cannot have a surface side".to_owned()),
                _ => {}
            }
        }
        let mut copper = BTreeSet::new();
        let mut ply_count = 0;
        let mut known_thickness = 0_i64;
        for (index, stratum) in records.stackup.strata.iter().enumerate() {
            if let Some(thickness) = stratum.thickness_nm() {
                if !(1..=MAX_THICKNESS_NM).contains(&thickness) {
                    return Err("stratum thickness must be a positive whole number of nanometers, at most 100 mm".to_owned());
                }
                known_thickness += thickness;
            }
            match stratum {
                Stratum::Copper { layer, thickness_nm, base_copper, thickness_tolerance_nm, thickness_basis, .. } if index % 2 == 0 => {
                    if !symmetric_tolerance(*thickness_tolerance_nm, *thickness_nm) {
                        return Err("copper tolerance requires a specified thickness with positive lower and at most 100 mm upper bounds".to_owned());
                    }
                    if thickness_basis.is_some() && thickness_nm.is_none() {
                        return Err("copper thickness basis requires a specified thickness".to_owned());
                    }
                    if let Some(base) = base_copper {
                        if base.weight_milli_oz.is_none() && base.thickness_nm.is_none() {
                            return Err("base copper needs a weight or a foil thickness".to_owned());
                        }
                        if base.weight_milli_oz.is_some_and(|weight| !(1..=MAX_COPPER_WEIGHT_MILLI_OZ).contains(&weight)) {
                            return Err("base copper weight must be from 0.001 to 100 oz".to_owned());
                        }
                        if base.thickness_nm.is_some_and(|thickness| !(1..=MAX_THICKNESS_NM).contains(&thickness)) {
                            return Err("base copper foil thickness must be from 1 nm to 100 mm".to_owned());
                        }
                    }
                    let record = records
                        .layers
                        .iter()
                        .find(|record| record.id == *layer && record.purpose == LayerPurpose::Copper)
                        .ok_or("stackup copper must reference a copper layer in the catalog")?;
                    if !copper.insert(*layer) {
                        return Err("a copper layer can occur only once in the stackup".to_owned());
                    }
                    let side = if index == 0 {
                        Some(Side::Front)
                    } else if index + 1 == count {
                        Some(Side::Back)
                    } else {
                        None
                    };
                    if record.side != side {
                        return Err("copper surface sides must agree with front-to-back physical stack order".to_owned());
                    }
                }
                Stratum::Dielectric { id, material, construction, thickness_nm, thickness_tolerance_nm } if index % 2 == 1 => {
                    unique_id(&mut ids, *id)?;
                    if let Some(material) = material {
                        valid_text("dielectric material", material)?;
                    }
                    if !symmetric_tolerance(*thickness_tolerance_nm, *thickness_nm) {
                        return Err(
                            "dielectric tolerance requires a specified thickness with positive lower and at most 100 mm upper bounds".to_owned()
                        );
                    }
                    if let Some(construction) = construction {
                        construction.validate(&material_keys)?;
                        for id in construction.ply_ids() {
                            unique_id(&mut ids, id)?;
                            ply_count += 1;
                        }
                    }
                }
                Stratum::ThermalDielectric { id, material, thickness_nm, thickness_tolerance_nm }
                | Stratum::MetalBase { id, material, thickness_nm, thickness_tolerance_nm, .. }
                    if metal_base =>
                {
                    unique_id(&mut ids, *id)?;
                    if !material_keys.contains(material) {
                        return Err("metal-base and thermal dielectric strata require an existing pinned material revision".to_owned());
                    }
                    if !symmetric_tolerance(*thickness_tolerance_nm, Some(*thickness_nm)) {
                        return Err("metal-base and thermal dielectric tolerances must keep thickness positive and at most 100 mm".to_owned());
                    }
                }
                _ => return Err("rigid stackup must alternate copper and dielectric strata".to_owned()),
            }
        }
        if known_thickness > MAX_THICKNESS_NM {
            return Err("specified stackup thickness exceeds 100 mm".to_owned());
        }
        let stackup = &records.stackup;
        if stackup.finished_thickness_nm.is_some_and(|thickness| !(1..=MAX_THICKNESS_NM).contains(&thickness)) {
            return Err("finished board thickness must be a positive whole number of nanometers, at most 100 mm".to_owned());
        }
        if stackup.declared_minimum_thickness_nm.is_some_and(|thickness| !(1..=MAX_THICKNESS_NM).contains(&thickness)) {
            return Err("declared minimum board thickness must be a positive whole number of nanometers, at most 100 mm".to_owned());
        }
        if !symmetric_tolerance(stackup.finished_thickness_tolerance_nm, stackup.finished_thickness_nm) {
            return Err("board thickness tolerance requires a finished thickness with positive lower and at most 100 mm upper bounds".to_owned());
        }
        if let (Some(minimum), Some(nominal)) = (stackup.declared_minimum_thickness_nm, stackup.finished_thickness_nm)
            && minimum > nominal
        {
            return Err("declared minimum board thickness cannot exceed the nominal finished thickness".to_owned());
        }
        for (side, mask) in [("front", &stackup.front_solder_mask), ("back", &stackup.back_solder_mask)] {
            if let Some(mask) = mask {
                mask.validate(side)?;
            }
        }
        if ply_count > materials::MAX_TOTAL_PLIES {
            return Err(format!("board setup supports at most {} prepreg plies", materials::MAX_TOTAL_PLIES));
        }
        if records.layers.iter().filter(|layer| layer.purpose == LayerPurpose::Copper).count() != copper.len() {
            return Err("every copper layer must occur in the stackup".to_owned());
        }
        groups::validate(&mut records.stackup, &mut ids, &copper)?;
        records.layers.sort_unstable_by_key(|layer| layer.id);
        Ok(Self { materials: records.materials, layers: records.layers, stackup: records.stackup })
    }
}

impl BoardSetup {
    /// Build a disposable setup for a board that does not exist yet. This allocates layer and
    /// stackup identities only; adoption through `pcb.create_board` is explicit and atomic.
    pub fn new_board_draft(copper_layers: u64) -> Result<Self, CommandError> {
        Self::preset(copper_layers)
    }

    /// Build a validated candidate with one fresh technical/documentation layer. Copper must
    /// be changed with its physical stackup, so this builder refuses copper. The source setup
    /// is unchanged; callers adopt the candidate through revision-checked `pcb.set_board_setup`.
    pub fn with_added_technical_layer(&self, name: String, purpose: LayerPurpose, side: Option<Side>) -> Result<Self, CommandError> {
        self.with_technical_layer_id(fresh_id()?, name, purpose, side)
    }

    /// Adopt a known stable layer identity when importing user artwork.
    pub(crate) fn with_technical_layer_id(&self, id: Uuid, name: String, purpose: LayerPurpose, side: Option<Side>) -> Result<Self, CommandError> {
        if purpose == LayerPurpose::Copper {
            return Err(CommandError::InvalidParams("copper layers must be defined with the physical stackup".into()));
        }
        valid_text("layer name", &name).map_err(CommandError::InvalidParams)?;
        if self.layers.iter().any(|layer| layer.name.eq_ignore_ascii_case(&name)) {
            return Err(CommandError::InvalidParams(format!("duplicate layer name: {name}")));
        }
        let mut layers = self.layers.clone();
        layers.push(Layer { id, name, purpose, side });
        Self::try_from(SetupRecords { materials: self.materials.clone(), layers, stackup: self.stackup.clone() }).map_err(CommandError::InvalidParams)
    }

    /// Resize the physical copper stack while retaining surface IDs, surviving inner-layer IDs,
    /// finished dimensions and dielectric construction. Removing authored strata is refused,
    /// including a copper layer with only a role or base copper; callers can clear their metadata
    /// deliberately before reduction. The declared board thickness and solder mask entries are kept.
    /// Adoption validates drawings.
    pub fn with_copper_count(&self, count: u64) -> Result<Self, CommandError> {
        if self.has_metal_base() {
            return if count == 1 {
                Ok(self.clone())
            } else {
                Err(CommandError::InvalidParams("replace the complete construction to change a metal-base copper-layer count".into()))
            };
        }
        let mut preset = Self::preset(count)?;
        let old: Vec<_> = self.stackup.strata.iter().step_by(2).cloned().collect();
        if old.len() == count as usize {
            return Ok(self.clone());
        }
        let retained_inner = (count as usize - 2).min(old.len() - 2);
        if old.iter().skip(retained_inner + 1).take(old.len() - retained_inner - 2).any(Stratum::is_specified)
            || self.stackup.strata.iter().skip(count as usize * 2 - 1).any(|s| matches!(s, Stratum::Dielectric { .. }) && s.is_specified())
        {
            return Err(CommandError::InvalidParams(
                "clear the removed copper/dielectric thickness, role, base copper and construction fields before reducing the layer count".into(),
            ));
        }
        for index in 0..count as usize {
            let previous = if index == 0 {
                old.first()
            } else if index + 1 == count as usize {
                old.last()
            } else if index <= retained_inner {
                old.get(index)
            } else {
                None
            };
            if let Some(previous) = previous {
                preset.stackup.strata[index * 2] = previous.clone();
            }
            if index * 2 + 1 < preset.stackup.strata.len()
                && let Some(gap) = self.stackup.strata.get(index * 2 + 1)
            {
                preset.stackup.strata[index * 2 + 1] = gap.clone();
            }
        }
        let ids: BTreeSet<_> =
            preset.stackup.strata.iter().filter_map(|s| if let Stratum::Copper { layer, .. } = s { Some(*layer) } else { None }).collect();
        let mut layers: Vec<_> = self.layers.iter().filter(|l| l.purpose != LayerPurpose::Copper || ids.contains(&l.id)).cloned().collect();
        for layer in preset.layers.into_iter().filter(|l| l.purpose == LayerPurpose::Copper) {
            if ids.contains(&layer.id) && !layers.iter().any(|l| l.id == layer.id) {
                layers.push(layer);
            }
        }
        Self::try_from(SetupRecords { materials: self.materials.clone(), layers, stackup: self.stackup.with_strata(preset.stackup.strata) })
            .map_err(CommandError::InvalidParams)
    }

    /// Fit finished laminate thickness by dividing the exact residual among unlocked dielectric
    /// gaps. Copper and locked gaps must have specified thickness. Unknown/non-dielectric lock IDs,
    /// nonpositive residuals and resulting tolerance violations fail without changing the source.
    pub fn with_fitted_dielectrics(&self, target_nm: i64, locked: &BTreeSet<Uuid>) -> Result<Self, CommandError> {
        let invalid = |message: &str| CommandError::InvalidParams(message.into());
        if !(1..=MAX_THICKNESS_NM).contains(&target_nm) {
            return Err(invalid("target laminate thickness must be positive and at most 100 mm"));
        }
        if locked.iter().any(|id| !self.stackup.strata.iter().any(|s| matches!(s,Stratum::Dielectric{id:gap,..}if gap==id))) {
            return Err(invalid("thickness locks must identify dielectric gaps in this stackup"));
        }
        let mut fixed = 0_i64;
        let mut adjustable = Vec::new();
        for (i, stratum) in self.stackup.strata.iter().enumerate() {
            if matches!(stratum,Stratum::Dielectric{id,..}if !locked.contains(id)) {
                adjustable.push(i);
            } else {
                fixed = fixed
                    .checked_add(stratum.thickness_nm().ok_or_else(|| invalid("specify copper and locked dielectric thicknesses before fitting"))?)
                    .ok_or_else(|| invalid("thickness overflow"))?;
            }
        }
        if adjustable.is_empty() {
            return Err(invalid("unlock at least one dielectric gap"));
        }
        let remaining = target_nm.checked_sub(fixed).ok_or_else(|| invalid("target thickness is out of range"))?;
        if remaining < adjustable.len() as i64 {
            return Err(invalid("target thickness must exceed the fixed layers"));
        }
        let mut stackup = self.stackup.clone();
        for (n, i) in adjustable.iter().enumerate() {
            if let Stratum::Dielectric { thickness_nm, .. } = &mut stackup.strata[*i] {
                *thickness_nm = Some(remaining / adjustable.len() as i64 + i64::from((n as i64) < remaining % adjustable.len() as i64));
            }
        }
        Self::try_from(SetupRecords { materials: self.materials.clone(), layers: self.layers.clone(), stackup }).map_err(CommandError::InvalidParams)
    }

    /// Adopt physical declarations while keeping the already allocated layer catalog.
    pub(crate) fn with_physical_stackup(&self, stackup: Stackup, materials: Vec<Material>) -> Result<Self, CommandError> {
        Self::try_from(SetupRecords { materials, layers: self.layers.clone(), stackup }).map_err(CommandError::InvalidParams)
    }

    /// Explicit pad-resolution consent permits membership changes only when retained layer IDs
    /// keep their roles/sides and both physical surface IDs survive. Drawing validation separately
    /// rejects removing occupied graphic layers; footprints retain their immutable definitions.
    fn compatible_bindings(&self, other: &Self) -> bool {
        self.layers
            .iter()
            .filter(|l| l.purpose == LayerPurpose::Copper && l.side.is_some())
            .all(|l| other.layers.iter().any(|n| n.id == l.id && n.purpose == l.purpose && n.side == l.side))
            && self.layers.iter().all(|l| other.layers.iter().find(|n| n.id == l.id).is_none_or(|n| n.purpose == l.purpose && n.side == l.side))
    }

    /// Embedded material revisions in canonical ID/revision order, available without a source library.
    pub fn materials(&self) -> &[Material] {
        &self.materials
    }

    /// Whether this construction has one front copper layer and a non-routing metal substrate.
    pub fn has_metal_base(&self) -> bool {
        self.stackup.contains_metal_base_strata()
    }

    /// Number of actual copper layers; dielectric and metal substrate strata are not copper.
    pub fn copper_layer_count(&self) -> u64 {
        self.stackup.strata.iter().filter(|stratum| matches!(stratum, Stratum::Copper { .. })).count() as u64
    }

    /// Whether this setup includes thermal conductivity, thermal expansion, dielectric
    /// strength or tracking reports on a material.
    pub(crate) fn requires_report_format(&self) -> bool {
        self.materials.iter().any(Material::has_thermal_or_insulation_reports)
    }

    /// Whether this setup includes copper roles, base copper, copper thickness qualifiers
    /// or declared finished board thickness.
    pub(crate) fn requires_stack_format(&self) -> bool {
        let stackup = &self.stackup;
        stackup.finished_thickness_nm.is_some()
            || stackup.finished_thickness_tolerance_nm.is_some()
            || stackup.declared_minimum_thickness_nm.is_some()
            || stackup.strata.iter().any(|stratum| {
                matches!(stratum, Stratum::Copper { role, base_copper, thickness_tolerance_nm, thickness_basis, .. }
                    if role.is_some() || base_copper.is_some() || thickness_tolerance_nm.is_some() || thickness_basis.is_some())
            })
    }

    /// Whether either surface records a solder mask entry. The board writer then uses board format
    /// 72; board readers accept the entries under format 59 or later, and setup-profile readers
    /// only under the current profile header.
    pub(crate) fn has_solder_mask(&self) -> bool {
        self.stackup.front_solder_mask.is_some() || self.stackup.back_solder_mask.is_some()
    }

    /// The solder mask recorded over one surface's copper, or `None` when it is unknown.
    pub fn solder_mask(&self, side: Side) -> Option<&SolderMask> {
        match side {
            Side::Front => self.stackup.front_solder_mask.as_ref(),
            Side::Back => self.stackup.back_solder_mask.as_ref(),
        }
    }

    /// Stack facts of one copper layer, or `None` when the layer is not copper in this stackup.
    /// The finished thickness is `None` when unspecified; it is never reported as zero.
    pub fn copper(&self, layer: Uuid) -> Option<CopperFacts> {
        self.stackup.strata.iter().find_map(|stratum| match stratum {
            Stratum::Copper { layer: id, thickness_nm, role, base_copper, thickness_tolerance_nm, thickness_basis } if *id == layer => {
                Some(CopperFacts {
                    layer,
                    role: *role,
                    base_copper: *base_copper,
                    finished: thickness_nm.map(|thickness_nm| CopperThickness {
                        thickness_nm,
                        tolerance_nm: *thickness_tolerance_nm,
                        basis: *thickness_basis,
                    }),
                })
            }
            _ => None,
        })
    }

    /// Copper layers' stack facts in physical order, front to back.
    pub fn copper_stack(&self) -> impl Iterator<Item = CopperFacts> + '_ {
        self.stackup.strata.iter().filter_map(|stratum| match stratum {
            Stratum::Copper { layer, .. } => self.copper(*layer),
            _ => None,
        })
    }

    /// The finished board thickness a conservative check should use: the declared minimum when
    /// given, otherwise the nominal value, with the basis that says which. `None` when unknown.
    pub fn board_thickness_for_checks(&self) -> Option<(i64, ThicknessBasis)> {
        match (self.stackup.declared_minimum_thickness_nm, self.stackup.finished_thickness_nm) {
            (Some(minimum), _) => Some((minimum, ThicknessBasis::Minimum)),
            (None, Some(nominal)) => Some((nominal, ThicknessBasis::Nominal)),
            (None, None) => None,
        }
    }

    /// The layer catalog in stable ID order, independent of names and stack order.
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    /// The current physical construction, with stratum order retained.
    pub fn stackup(&self) -> &Stackup {
        &self.stackup
    }

    /// Sum all physical strata only when every thickness is specified.
    /// This is laminate thickness, not a finished-board or manufacturing guarantee.
    pub fn laminate_thickness_nm(&self) -> Option<i64> {
        self.stackup.strata.iter().map(Stratum::thickness_nm).sum()
    }

    /// Build an unapplied initial setup for an unconfigured board, retaining the identities of
    /// every technical layer it already resolves: authored drawing layers and the virtual Board
    /// Outline whose derived ID a caller may already hold. Outline drawings therefore stay
    /// attached. A board that already has a setup is refused; use its existing catalog instead.
    /// The board and its history remain unchanged.
    pub(super) fn initial(view: super::view::BoardView<'_>, copper_layers: u64) -> Result<Self, CommandError> {
        if view.setup().is_some() {
            return Err(CommandError::Unavailable("board setup already exists; edit it with pcb.set_board_setup".to_owned()));
        }
        let mut setup = Self::preset(copper_layers)?;
        // Without a setup the resolved catalog holds only technical layers, and always one outline.
        setup.layers.retain(|layer| layer.purpose != LayerPurpose::Outline);
        setup.layers.extend(view.layers());
        Self::try_from(SetupRecords { materials: setup.materials, layers: setup.layers, stackup: setup.stackup }).map_err(CommandError::InvalidParams)
    }

    /// Initialize any supported even copper-layer count without inventing material or thickness.
    /// Entropy or validation failures return before the session adopts any data.
    pub(crate) fn preset(copper_layers: u64) -> Result<Self, CommandError> {
        if !(2..=MAX_COPPER as u64).contains(&copper_layers) || !copper_layers.is_multiple_of(2) {
            return Err(CommandError::InvalidParams("select an even copper-layer count from 2 through 64".to_owned()));
        }
        let mut layers = Vec::new();
        let mut strata = Vec::new();
        for index in 0..copper_layers {
            let (name, side) = if index == 0 {
                ("Top".to_owned(), Some(Side::Front))
            } else if index + 1 == copper_layers {
                ("Bottom".to_owned(), Some(Side::Back))
            } else {
                (format!("Inner {index}"), None)
            };
            let id = fresh_id()?;
            layers.push(Layer { id, name, purpose: LayerPurpose::Copper, side });
            strata.push(Stratum::Copper {
                layer: id,
                thickness_nm: None,
                role: None,
                base_copper: None,
                thickness_tolerance_nm: None,
                thickness_basis: None,
            });
            if index + 1 < copper_layers {
                strata.push(Stratum::Dielectric {
                    id: fresh_id()?,
                    material: None,
                    construction: None,
                    thickness_tolerance_nm: None,
                    thickness_nm: None,
                });
            }
        }
        for (side, prefix) in [(Side::Front, "Front"), (Side::Back, "Back")] {
            for (purpose, name) in [
                (LayerPurpose::Mask, "mask"),
                (LayerPurpose::Paste, "paste"),
                (LayerPurpose::Silkscreen, "silkscreen"),
                (LayerPurpose::Fabrication, "fabrication"),
                (LayerPurpose::Courtyard, "courtyard"),
            ] {
                layers.push(Layer { id: fresh_id()?, name: format!("{prefix} {name}"), purpose, side: Some(side) });
            }
        }
        layers.push(Layer { id: fresh_id()?, name: "Board Outline".to_owned(), purpose: LayerPurpose::Outline, side: None });
        Self::try_from(SetupRecords { materials: Vec::new(), layers, stackup: Stackup::new(fresh_id()?, strata) })
            .map_err(CommandError::InvalidParams)
    }

    /// Require identical layer roles and stratum membership for edits on today's populated board.
    /// General pad bindings and explicit layer reassignment have not been implemented yet.
    pub(crate) fn same_topology(&self, other: &Self) -> bool {
        self.layers
            .iter()
            .map(|layer| (layer.id, layer.purpose, layer.side))
            .eq(other.layers.iter().map(|layer| (layer.id, layer.purpose, layer.side)))
            && self.stackup.strata.iter().map(Stratum::identity).eq(other.stackup.strata.iter().map(Stratum::identity))
    }

    /// Describe canonical, bounded command inputs. Unknown fields and explicit nulls are rejected.
    pub(crate) fn schema() -> Value {
        let id = json!({"type":"string", "format":"uuid"});
        let name = json!({"type":"string", "minLength":1, "maxLength":MAX_NAME});
        let thickness = json!({"type":"integer", "minimum":1, "maximum":MAX_THICKNESS_NM});
        let tolerance = json!({"type":"integer", "minimum":0, "maximum":MAX_THICKNESS_NM});
        let integer_tokens = "The native reader requires parsed integer-kind numbers; decimal/exponent spellings (including -0) are refused, although JSON Schema counts integral values such as 1.0 as integers.";
        let stack_thickness = json!({"type":"integer", "minimum":1, "maximum":MAX_THICKNESS_NM, "description":integer_tokens});
        let stack_tolerance = json!({"type":"integer", "minimum":0, "maximum":MAX_THICKNESS_NM, "description":integer_tokens});
        let base_copper = json!({"type":"object", "additionalProperties":false, "minProperties":1, "properties":{
            "weight_milli_oz":{"type":"integer", "minimum":1, "maximum":MAX_COPPER_WEIGHT_MILLI_OZ, "description":integer_tokens}, "thickness_nm":stack_thickness
        }});
        let copper = json!({"type":"object", "additionalProperties":false, "required":["kind","layer"], "properties":{
            "kind":{"const":"copper"}, "layer":id, "thickness_nm":thickness,
            "role":{"type":"string", "enum":["signal","plane","mixed"]}, "base_copper":base_copper,
            "thickness_tolerance_nm":stack_tolerance, "thickness_basis":{"type":"string", "enum":["nominal","minimum"]}
        }});
        let mut thermal = json!({"type":"object", "additionalProperties":false, "required":["kind","id","material","thickness_nm"], "properties":{
            "kind":{"const":"thermal_dielectric"}, "id":id, "material":materials::schema::reference(),
            "thickness_nm":thickness, "thickness_tolerance_nm":tolerance
        }});
        let mut metal = thermal.clone();
        metal["required"] = json!(["kind", "id", "metal", "material", "thickness_nm"]);
        metal["properties"]["kind"] = json!({"const":"metal_base"});
        metal["properties"]["metal"] = json!({"enum":["aluminium","copper"]});
        // The union lists the accepted stratum kinds; stackup positional order is checked at runtime.
        thermal["description"] = json!("The insulating stratum between the front copper and metal base.");
        json!({"type":"object", "additionalProperties":false, "required":["layers","stackup"], "properties": {
            "materials":materials::schema::catalog(),
            "layers":{"type":"array", "minItems":2, "maxItems":MAX_LAYERS, "items":{
                "type":"object", "additionalProperties":false, "required":["id","name","purpose"], "properties":{
                    "id":id, "name":name, "purpose":{"type":"string", "enum":["copper","mask","paste","silkscreen","adhesive","fabrication","courtyard","outline","mechanical","user"]},
                    "side":{"type":"string", "enum":["front","back"]}
                }
            }},
            "stackup":{"type":"object", "additionalProperties":false, "required":["id","strata"], "properties":{
                "layer_groups":groups::schema(),
                "finished_thickness_nm":stack_thickness, "finished_thickness_tolerance_nm":stack_tolerance, "declared_minimum_thickness_nm":stack_thickness,
                "front_solder_mask":solder_mask::schema(), "back_solder_mask":solder_mask::schema(),
                "id":id, "strata":{"type":"array", "minItems":3, "maxItems":2*MAX_COPPER-1, "items":{"oneOf":[
                    copper,
                    {"type":"object", "additionalProperties":false, "required":["kind","id"], "properties":{
                        "kind":{"const":"dielectric"}, "id":id, "material":name, "thickness_nm":thickness,
                        "construction":materials::schema::construction(),
                        "thickness_tolerance_nm":tolerance
                    }}, thermal, metal
                ]}}
            }}
        }})
    }
}

/// Canonical input shared by review and adoption. Transport addressing and preview metadata
/// are excluded; explicit replacement remains distinct from omission even if both are a no-op.
#[derive(Debug, PartialEq, Eq)]
struct SetupRequest {
    setup: BoardSetup,
    resolve_existing_footprints: bool,
    silkscreen: Option<Settings>,
    reference_intent: Option<ReferenceIntent>,
    review_reference_bindings: Vec<ReferenceBinding>,
}

impl SetupRequest {
    /// Parse and normalize one candidate, preserving distinctions that affect review authority.
    fn parse(project: &crate::Project, params: &Value) -> Result<(Self, Vec<groups::PrunedGroupMembership>), CommandError> {
        project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let (setup, pruned) = groups::candidate(project, &params["setup"])?;
        let request = Self {
            setup,
            resolve_existing_footprints: params["resolve_existing_footprints"].as_bool() == Some(true),
            silkscreen: parse_optional(params, "silkscreen")?,
            reference_intent: parse_optional(params, "reference_intent")?,
            review_reference_bindings: params
                .get("review_reference_bindings")
                .map(ReferenceBinding::parse_reviews)
                .transpose()
                .map_err(CommandError::InvalidParams)?
                .unwrap_or_default(),
        };
        Ok((request, pruned))
    }
}

/// Preserve omission; a supplied field must decode to a complete value, not null.
fn parse_optional<T: serde::de::DeserializeOwned>(params: &Value, key: &str) -> Result<Option<T>, CommandError> {
    params.get(key).map(|value| T::deserialize(value).map_err(|e| CommandError::InvalidParams(e.to_string()))).transpose()
}

impl Session {
    /// Create the initial topology once. Populated boards require explicit opt-in to resolve
    /// existing ComponentSide/AllCopper bindings through the engine's front/all-copper rules;
    /// marker-only pads remain markers. Placements, definitions and mappings are unchanged.
    /// Without a supplied `setup`, existing technical drawing layers, including the Board Outline
    /// layer a board created without a setup reports, are promoted with their original
    /// identities; a supplied setup is adopted as given, so the caller keeps those IDs. Optional
    /// silkscreen settings and a supplied complete setup draft are validated before publication;
    /// occupied drawing layers must remain valid in the adopted catalog.
    pub(crate) fn initialize_board_setup(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        if project.board.setup.is_some() {
            return Err(CommandError::Unavailable("board setup already exists; edit it with pcb.set_board_setup".to_owned()));
        }
        if !project.board.footprints().is_empty() && params["resolve_existing_footprints"].as_bool() != Some(true) {
            return Err(CommandError::Unavailable(
                "initial board setup with existing footprints requires resolve_existing_footprints=true".to_owned(),
            ));
        }
        let count = params["copper_layers"].as_u64().unwrap_or_default();
        let setup = if let Some(value) = params.get("setup") {
            let setup: BoardSetup = serde_json::from_value(value.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
            if setup.copper_layer_count() != count {
                return Err(CommandError::InvalidParams("setup must match the requested copper-layer count".into()));
            }
            setup
        } else {
            let target = project.resolve_board(None)?;
            let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
            BoardSetup::initial(view, count)?
        };
        let mut project = project.clone();
        let board = std::sync::Arc::make_mut(&mut project.board);
        board.setup = Some(setup);
        if let Some(settings) = params.get("silkscreen") {
            let settings = serde_json::from_value(settings.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
            if board.silkscreen.unwrap_or_default() != settings {
                board.silkscreen = Some(settings);
            }
        }
        if let Some(data) = &mut std::sync::Arc::make_mut(&mut project.board).drawings {
            data.layers.clear();
        }
        if let Some(mut data) = project.board.drawings.clone() {
            data.validate(&project).map_err(CommandError::InvalidParams)?;
        }
        self.change(project)?;
        Ok(())
    }

    /// Apply `pcb.set_board_setup` as one undoable edit and return the resulting revision.
    /// The usual scope, revision, command parameters and setup preview token checks apply.
    /// After validation, the synchronous callback runs immediately before publishing an authored
    /// change or clearing a cached preview. Refusal preserves the snapshot, revision, history,
    /// preview and edit observer. An authored no-op does not advance revision and skips the
    /// callback if there is no preview to clear.
    pub fn apply_board_setup_with_commit<E: From<CommandError>>(
        &mut self,
        params: &Value,
        authorize: impl FnOnce() -> Result<(), E>,
    ) -> Result<u64, E> {
        self.authorize_command(SET_BOARD_SETUP)?;
        self.refuse_stale(SET_BOARD_SETUP, params)?;
        self.validate_project_command(SET_BOARD_SETUP, params)?;
        self.check_revision(params)?;
        self.validate_board_setup_token(params)?;
        let live_board = self.snapshot().map(|snapshot| snapshot.board.clone());
        if let Some((project, reference_only)) = self.board_setup_candidate(params)? {
            let prepared = self.prepare_change(project)?;
            authorize()?;
            self.publish(prepared);
            // A published reference-only edit re-points the shared fill slot at the new board
            // allocation so a completed pour stays served; previews never reach this.
            if reference_only && let (Some(old_board), Some(published)) = (live_board, self.project()) {
                published.board_fill.lock().unwrap_or_else(std::sync::PoisonError::into_inner).rekey_reference_only(&old_board, &published.board);
            }
            self.report_committed(SET_BOARD_SETUP, params);
        } else if self.setup_preview.is_some() {
            authorize()?;
            self.setup_preview = None;
        }
        Ok(self.revision())
    }

    /// Build the same candidate for Preview and Apply, checking setup-specific constraints.
    /// Preserve the stack identity and published material revisions. Reconcile reference intent
    /// in the same candidate as physical setup and silk; validate cross-project invariants before publication.
    fn board_setup_candidate(&self, params: &Value) -> Result<Option<(crate::Project, bool)>, CommandError> {
        let project = self.open_project()?;
        let (request, _) = SetupRequest::parse(project, params)?;
        let SetupRequest { setup, resolve_existing_footprints, silkscreen, reference_intent, review_reference_bindings } = &request;
        let before = project.board.setup.as_ref().ok_or_else(|| CommandError::Unavailable("initialize board setup first".to_owned()))?;
        if before.stackup.id != setup.stackup.id {
            return Err(CommandError::InvalidParams("editing board setup must retain its stackup profile ID".to_owned()));
        }
        for material in &setup.materials {
            if before.materials.iter().any(|old| old.reference() == material.reference() && old != material) {
                return Err(CommandError::InvalidParams(
                    "changing a pinned material requires a new revision and explicit reference updates".to_owned(),
                ));
            }
        }
        if !project.board.footprints().is_empty()
            && !before.same_topology(setup)
            && !(*resolve_existing_footprints && before.compatible_bindings(setup))
        {
            return Err(CommandError::Unavailable(
                "populated layer changes require resolve_existing_footprints=true and compatible retained surface identities and layer roles"
                    .to_owned(),
            ));
        }
        if !before.same_topology(setup) {
            super::padstack::validate_topology_change(&project.board, before, setup).map_err(CommandError::InvalidParams)?;
            super::footprint_rule_area::validate_topology_change(&project.board, before, setup).map_err(CommandError::InvalidParams)?;
        }
        let prior_intent = &project.board.reference_intent;
        let intent = reference_intent.as_ref().unwrap_or_else(|| prior_intent.intent());
        let revised_intent = if intent != prior_intent.intent() || !review_reference_bindings.is_empty() {
            Some(prior_intent.edit(intent, review_reference_bindings, setup, &project.net_registry).map_err(CommandError::InvalidParams)?)
                .filter(|next| next != prior_intent.as_ref())
        } else {
            if before != setup {
                intent.validate(Some(setup), &project.net_registry, None).map_err(CommandError::InvalidParams)?;
            }
            None
        };
        let silk_changed = silkscreen.is_some_and(|settings| project.board.silkscreen.unwrap_or_default() != settings);
        let reference_only = revised_intent.is_some() && before == setup && !silk_changed;
        if before != setup || silk_changed || revised_intent.is_some() {
            let mut project = project.clone();
            let board = Arc::make_mut(&mut project.board);
            board.setup = Some(setup.clone());
            board.validate_placement_surfaces().map_err(CommandError::InvalidParams)?;
            if silk_changed {
                board.silkscreen = *silkscreen;
            }
            if let Some(intent) = revised_intent {
                board.reference_intent = Arc::new(intent);
            }
            // A reference-only edit changed no pour input; a completed pour stays served by
            // re-pointing the shared fill slot at the new board allocation. The caller rekeys
            // only when the change is authorized and published, never for a preview.
            if let Some(mut data) = project.board.drawings.clone() {
                data.validate(&project).map_err(CommandError::InvalidParams)?;
            }
            let mut vias = project.board.vias.clone();
            crate::board::track::validate(&project, &mut project.board.tracks.clone(), &mut vias).map_err(CommandError::InvalidParams)?;
            // Blind and buried vias follow the layers between their ends.
            if vias.iter().chain(&project.board.vias).any(|via| via.span.is_some()) {
                Arc::make_mut(&mut project.board).vias = vias;
            }
            crate::board::arc::validate(&project, &project.board.arcs).map_err(CommandError::InvalidParams)?;
            crate::board::zones::validate_pour_keepouts(&project).map_err(CommandError::InvalidParams)?;
            return Ok(Some((project, reference_only)));
        }
        Ok(None)
    }
}

/// A symmetric tolerance needs its thickness, keeps the lower bound positive and the upper bound
/// within the representable 100 mm.
fn symmetric_tolerance(tolerance: Option<i64>, thickness: Option<i64>) -> bool {
    tolerance.is_none_or(|tolerance| {
        tolerance >= 0 && thickness.is_some_and(|thickness| tolerance < thickness && tolerance <= MAX_THICKNESS_NM - thickness)
    })
}

/// Keep IDs unique across layers, dielectrics, prepreg plies and the profile; nil is never authored.
fn unique_id(ids: &mut BTreeSet<Uuid>, id: Uuid) -> Result<(), String> {
    if id.is_nil() || !ids.insert(id) { Err("board setup IDs must be non-nil and unique".to_owned()) } else { Ok(()) }
}

/// Bound human labels without accepting blank, padded or control-character names.
pub(super) fn valid_text(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty() || value.trim() != value || value.chars().count() > MAX_NAME || value.chars().any(char::is_control) {
        Err(format!("{field} must contain 1 to {MAX_NAME} characters without surrounding whitespace or control characters"))
    } else {
        Ok(())
    }
}

/// An optional field may be absent, but an explicit null is not a valid physical value.
pub(super) fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}
