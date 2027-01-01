//! Original editable starting stackups, independent of any manufacturer's qualified construction.
use super::{BaseMetal, BoardSetup, Layer, LayerPurpose, SetupRecords, Side, Stratum};
use crate::{
    CommandError,
    board::materials::{Construction, Material, StarterMaterial},
};

const THERMAL_TEMPLATE_ID: u128 = 0x37b7872a6a174cab8b68000000000005;
const ALUMINIUM_TEMPLATE_ID: u128 = 0x37b7872a6a174cab8b68000000000006;
const COPPER_BASE_TEMPLATE_ID: u128 = 0x37b7872a6a174cab8b68000000000007;

fn metal_base_template(id: u128, name: &str, family: &str) -> Material {
    Material {
        id: uuid::Uuid::from_u128(id),
        revision: 1,
        name: name.into(),
        family: Some(family.into()),
        manufacturer: None,
        product: None,
        source: None,
        tg: Vec::new(),
        dielectric: Vec::new(),
        thermal_conductivity: Vec::new(),
        cte: Vec::new(),
        dielectric_strength: Vec::new(),
        cti: Vec::new(),
    }
}

/// Select the stable starter material pin for the declared substrate, without inventing reports.
fn base_metal_template(metal: BaseMetal) -> Material {
    match metal {
        BaseMetal::Aluminium => metal_base_template(ALUMINIUM_TEMPLATE_ID, "Aluminium base", "Aluminium"),
        BaseMetal::Copper => metal_base_template(COPPER_BASE_TEMPLATE_ID, "Copper base", "Copper"),
    }
}

/// Two-layer starting choices use nominal foil thickness and a chosen finished laminate total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackupPreset {
    Fr4OneOz,
    Fr4TwoOz,
    HighTgOneOz,
}
impl StackupPreset {
    /// Built-in choices in their stable menu order.
    pub const ALL: [Self; 3] = [Self::Fr4OneOz, Self::Fr4TwoOz, Self::HighTgOneOz];
    /// Describe the material family, nominal copper and laminate thickness in the chooser.
    pub fn name(self) -> &'static str {
        match self {
            Self::Fr4OneOz => "FR-4 · 1 oz copper · 1.6 mm",
            Self::Fr4TwoOz => "FR-4 · 2 oz copper · 1.6 mm",
            Self::HighTgOneOz => "High-Tg FR-4 · 1 oz copper · 1.6 mm",
        }
    }
}
impl BoardSetup {
    /// Stage a two-layer starting stackup with stable layer/profile IDs. Existing material pins
    /// remain intact; the chosen built-in material retains its catalog pin. Multilayer drafts are refused.
    /// Nominal foil uses 35/70 µm; the dielectric takes the residual of a chosen 1.6 mm total.
    /// Copper tolerance, basis and base copper describe the replaced values, so they are cleared;
    /// roles, the declared finished board thickness and solder mask entries are kept.
    pub fn with_starting_stackup(&self, preset: StackupPreset) -> Result<Self, CommandError> {
        if self.copper_layer_count() != 2 {
            return Err(CommandError::InvalidParams("starting stackup presets require two copper layers".into()));
        }
        let family = if preset == StackupPreset::HighTgOneOz { StarterMaterial::HighTgFr4 } else { StarterMaterial::Fr4 };
        let material = family.create()?;
        let copper = if preset == StackupPreset::Fr4TwoOz { 70_000 } else { 35_000 };
        let mut strata = self.stackup.strata.clone();
        for stratum in &mut strata {
            match stratum {
                Stratum::Copper { thickness_nm, base_copper, thickness_tolerance_nm, thickness_basis, .. } => {
                    *thickness_nm = Some(copper);
                    *base_copper = None;
                    *thickness_tolerance_nm = None;
                    *thickness_basis = None;
                }
                Stratum::Dielectric { thickness_nm, material: label, construction, thickness_tolerance_nm, .. } => {
                    *thickness_nm = Some(1_600_000 - 2 * copper);
                    *thickness_tolerance_nm = None;
                    *label = Some(material.name.clone());
                    *construction = Some(Construction::Core { material: Some(material.reference()), glass_construction: None });
                }
                Stratum::ThermalDielectric { .. } | Stratum::MetalBase { .. } => {
                    return Err(CommandError::InvalidParams("starting stackup presets require a rigid stackup".into()));
                }
            }
        }
        let materials = retain_template(&self.materials, material)?;
        Self::try_from(SetupRecords { materials, layers: self.layers.clone(), stackup: self.stackup.with_strata(strata) })
            .map_err(CommandError::InvalidParams)
    }
}

impl BoardSetup {
    /// Add an uncharacterized template. Two-layer boards use its pinned definition for the core;
    /// multilayer boards retain their per-gap choices. Dimensions and existing pins are preserved.
    pub fn with_starting_material(&self, family: StarterMaterial) -> Result<Self, CommandError> {
        let material = family.create()?;
        let mut stackup = self.stackup.clone();
        if self.copper_layer_count() == 2
            && let Stratum::Dielectric { material: label, construction, .. } = &mut stackup.strata[1]
        {
            *label = Some(material.name.clone());
            *construction = Some(Construction::Core { material: Some(material.reference()), glass_construction: None });
        }
        let materials = retain_template(&self.materials, material)?;
        Self::try_from(SetupRecords { materials, layers: self.layers.clone(), stackup }).map_err(CommandError::InvalidParams)
    }
}

impl BoardSetup {
    /// Select an existing immutable pin for a two-layer core without changing dimensions or
    /// manufacturing reports. Unknown references and multilayer-wide replacement are rejected.
    pub fn with_core_material(&self, reference: crate::board::materials::MaterialRef) -> Result<Self, CommandError> {
        if self.copper_layer_count() != 2 {
            return Err(CommandError::InvalidParams("choose materials per stratum outside a two-layer rigid stackup".into()));
        }
        let material = self
            .materials
            .iter()
            .find(|m| m.reference() == reference)
            .ok_or_else(|| CommandError::InvalidParams("unknown pinned material".into()))?;
        let mut stackup = self.stackup.clone();
        if let Stratum::Dielectric { material: label, construction, .. } = &mut stackup.strata[1] {
            *label = Some(material.name.clone());
            *construction = Some(Construction::Core { material: Some(reference), glass_construction: None });
        }
        Self::try_from(SetupRecords { materials: self.materials.clone(), layers: self.layers.clone(), stackup }).map_err(CommandError::InvalidParams)
    }
}

impl BoardSetup {
    /// Stage a single-copper metal-base stackup, retaining the front copper layer identity,
    /// non-copper layers and existing pinned materials. Built-in uncharacterized templates are
    /// pinned for the thermal dielectric and metal substrate without inventing supplier specs.
    pub fn with_metal_base(&self, metal: BaseMetal) -> Result<Self, CommandError> {
        if self.has_metal_base() {
            let mut strata = self.stackup.strata.clone();
            let mut materials = self.materials.clone();
            for stratum in &mut strata {
                if let Stratum::MetalBase { metal: current, material, .. } = stratum {
                    if *current == metal {
                        return Ok(self.clone());
                    }
                    let old_default = base_metal_template(*current).reference();
                    *current = metal;
                    if *material == old_default {
                        let next = base_metal_template(metal);
                        materials = retain_template(&materials, next.clone())?;
                        *material = next.reference();
                    }
                }
            }
            return Self::try_from(SetupRecords { materials, layers: self.layers.clone(), stackup: self.stackup.with_strata(strata) })
                .map_err(CommandError::InvalidParams);
        }
        let front_layer = self
            .layers
            .iter()
            .find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front))
            .cloned()
            .ok_or_else(|| CommandError::InvalidParams("front copper layer is missing".into()))?;
        let front = match self.stackup.strata.first().cloned() {
            Some(Stratum::Copper { layer, thickness_nm, role, base_copper, thickness_tolerance_nm, thickness_basis }) if layer == front_layer.id => {
                Stratum::Copper { layer, thickness_nm: thickness_nm.or(Some(35_000)), role, base_copper, thickness_tolerance_nm, thickness_basis }
            }
            _ => Stratum::Copper {
                layer: front_layer.id,
                thickness_nm: Some(35_000),
                role: None,
                base_copper: None,
                thickness_tolerance_nm: None,
                thickness_basis: None,
            },
        };
        let thermal = metal_base_template(THERMAL_TEMPLATE_ID, "Thermal dielectric", "Thermal dielectric");
        let base = base_metal_template(metal);
        let materials = retain_template(&self.materials, thermal.clone())?;
        let materials = retain_template(&materials, base.clone())?;
        let layers: Vec<_> = self.layers.iter().filter(|l| l.purpose != LayerPurpose::Copper || l.id == front_layer.id).cloned().collect();
        let strata = vec![
            front,
            Stratum::ThermalDielectric { id: crate::fresh_id()?, material: thermal.reference(), thickness_nm: 100_000, thickness_tolerance_nm: None },
            Stratum::MetalBase { id: crate::fresh_id()?, metal, material: base.reference(), thickness_nm: 1_500_000, thickness_tolerance_nm: None },
        ];
        Self::try_from(SetupRecords { materials, layers, stackup: self.stackup.with_strata(strata) }).map_err(CommandError::InvalidParams)
    }

    /// Return a metal-base draft to a two-layer rigid stackup, retaining the front copper layer
    /// identity, non-copper layers and pinned materials. Rigid setups are returned unchanged.
    pub fn with_rigid(&self) -> Result<Self, CommandError> {
        if !self.has_metal_base() {
            return Ok(self.clone());
        }
        let front_layer = self
            .layers
            .iter()
            .find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front))
            .cloned()
            .ok_or_else(|| CommandError::InvalidParams("front copper layer is missing".into()))?;
        let front = match self.stackup.strata.first().cloned() {
            Some(stratum @ Stratum::Copper { layer, .. }) if layer == front_layer.id => stratum,
            _ => Stratum::Copper {
                layer: front_layer.id,
                thickness_nm: None,
                role: None,
                base_copper: None,
                thickness_tolerance_nm: None,
                thickness_basis: None,
            },
        };
        let bottom_id = crate::fresh_id()?;
        let name_taken = |candidate: &str| self.layers.iter().any(|l| l.name.eq_ignore_ascii_case(candidate));
        let bottom_name = if !name_taken("Bottom") {
            "Bottom".to_owned()
        } else if !name_taken("Bottom copper") {
            "Bottom copper".to_owned()
        } else {
            (2u32..)
                .map(|index| format!("Bottom copper {index}"))
                .find(|candidate| !name_taken(candidate))
                .ok_or_else(|| CommandError::InvalidParams("could not allocate a unique bottom copper layer name".into()))?
        };
        let mut layers = self.layers.clone();
        layers.push(Layer { id: bottom_id, name: bottom_name, purpose: LayerPurpose::Copper, side: Some(Side::Back) });
        let strata = vec![
            front,
            Stratum::Dielectric { id: crate::fresh_id()?, material: None, construction: None, thickness_tolerance_nm: None, thickness_nm: None },
            Stratum::Copper {
                layer: bottom_id,
                thickness_nm: None,
                role: None,
                base_copper: None,
                thickness_tolerance_nm: None,
                thickness_basis: None,
            },
        ];
        Self::try_from(SetupRecords { materials: self.materials.clone(), layers, stackup: self.stackup.with_strata(strata) })
            .map_err(CommandError::InvalidParams)
    }
}

/// Reuse exact built-in pins while rejecting contradictory content for an immutable key.
fn retain_template(
    existing: &[crate::board::materials::Material],
    material: crate::board::materials::Material,
) -> Result<Vec<crate::board::materials::Material>, CommandError> {
    let mut materials = existing.to_vec();
    if let Some(old) = materials.iter().find(|old| old.reference() == material.reference()) {
        if old != &material {
            return Err(CommandError::InvalidParams("built-in material conflicts with a pinned revision".into()));
        }
    } else {
        materials.push(material);
    }
    Ok(materials)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Built-in defaults keep exact totals, reuse immutable pins, and do not fabricate reports.
    #[test]
    fn starting_materials_are_stable_and_repeated_selection_is_a_no_op() {
        let blank = BoardSetup::preset(2).unwrap();
        for preset in StackupPreset::ALL {
            let setup = blank.with_starting_stackup(preset).unwrap();
            assert_eq!(setup.laminate_thickness_nm(), Some(1_600_000));
            assert_eq!(setup.with_starting_stackup(preset).unwrap(), setup);
            assert!(setup.materials().iter().all(|m| m.tg.is_empty() && m.dielectric.is_empty() && m.manufacturer.is_none()));
        }
        for family in StarterMaterial::ALL {
            let a = family.create().unwrap();
            let b = family.create().unwrap();
            assert_eq!(a, b);
            let setup = blank.with_starting_material(family).unwrap();
            assert_eq!(setup.with_starting_material(family).unwrap(), setup);
        }
        let multi = BoardSetup::preset(4).unwrap();
        assert!(multi.with_starting_stackup(StackupPreset::Fr4OneOz).is_err());
        let with_material = multi.with_starting_material(StarterMaterial::Polyimide).unwrap();
        assert_eq!(with_material.stackup(), multi.stackup());
    }
}
