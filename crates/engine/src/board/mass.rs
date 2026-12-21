//! `pcb.board_mass`: what the assembled board weighs, from the stackup, the copper that is really
//! on each layer and the mass entered for each part.
//!
//! The report never fills a gap silently. A part without a mass is listed, a layer whose copper is
//! not known gives its reason, and either one marks the total as incomplete.

use super::{
    assembly::{is_custom, variants::Variant},
    fill::{board_region, clip},
    layer_copper::{joined, layer_copper},
    setup::Stratum,
    statistics::Figure,
    view::{BoardTarget, BoardView},
};
use crate::{CommandError, PartInstance, Session};
use pcbcraft_geometry::planar::{Operation, Regions};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// Estimate the mass of the bare board, its parts and the assembled board, without editing.
pub const BOARD_MASS: &str = "pcb.board_mass";

/// Format version of the `mass` object.
pub const REPORT_VERSION: u32 = 1;

/// The component field that holds a part's mass, compared without case.
pub const FIELD: &str = "Mass";

/// The density of copper.
pub const COPPER_DENSITY_KG_M3: i64 = 8_960;

/// The density of common glass-epoxy laminate, used unless the request gives another.
pub const LAMINATE_DENSITY_KG_M3: i64 = 1_850;

/// The laminate densities a request may give.
pub(crate) const LAMINATE_DENSITIES: std::ops::RangeInclusive<i64> = 100..=10_000;

/// The heaviest part mass that is read, 100 kg.
const MAX_PART_MG: f64 = 1e8;

/// The copper of one layer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayerMass {
    pub layer: Uuid,
    pub name: String,
    pub thickness_nm: Option<i64>,
    pub area_nm2: Figure<f64>,
    pub mass_mg: Figure<f64>,
}

/// The bare board: its laminate and the copper of each layer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BareBoard {
    /// Laminate and all copper. Absent when one of them is.
    pub mass_mg: Figure<f64>,
    pub laminate_mass_mg: Figure<f64>,
    pub laminate_density_kg_m3: i64,
    pub copper_density_kg_m3: i64,
    /// Copper layers from front to back.
    pub copper: Vec<LayerMass>,
}

/// Where a part's mass comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The component's field named [`FIELD`], with the variant's override when it has one.
    Component,
}

/// One part that the build fits.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PartMass {
    /// `component-N`.
    pub component: String,
    pub reference: String,
    pub value: String,
    pub mass_mg: Figure<f64>,
    /// Absent when the part has no usable mass.
    pub source: Option<Source>,
}

/// The complete estimate of one board and build.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Mass {
    pub bare_board: BareBoard,
    /// Every fitted part, by reference.
    pub parts: Vec<PartMass>,
    /// The parts whose mass is known.
    pub parts_mass_mg: f64,
    /// References of the parts without a usable mass.
    pub missing: Vec<String>,
    /// The bare board and the known parts. Absent when the bare board is unknown.
    pub total_mass_mg: Option<f64>,
    /// Whether the total covers the bare board and every fitted part.
    pub complete: bool,
}

/// The mass in milligrams of a sheet of material.
fn sheet_mg(area_nm2: f64, thickness_nm: i64, density_kg_m3: i64) -> f64 {
    area_nm2 * thickness_nm as f64 * density_kg_m3 as f64 * 1e-21
}

/// Read a mass such as `12 mg`, `0.5 g` or `350 µg` as milligrams. The unit is required, because a
/// bare number could be grams or milligrams.
///
/// # Errors
///
/// A short reason that fits after the field's text.
fn parse_mg(text: &str) -> Result<f64, &'static str> {
    const UNITS: [(&str, f64); 6] = [("kg", 1e6), ("mg", 1.), ("µg", 1e-3), ("μg", 1e-3), ("ug", 1e-3), ("g", 1e3)];
    let text = text.trim();
    let Some((number, scale)) = UNITS.iter().find_map(|(unit, scale)| Some((text.strip_suffix(unit)?, scale))) else {
        return Err("needs a unit: kg, g, mg or µg");
    };
    let number = number.trim_end();
    // `f64` also reads `inf`, `nan` and exponents, which are no way to write a mass.
    if !number.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.') {
        return Err("is not a mass such as 12 mg");
    }
    match number.parse::<f64>().map(|value| value * scale) {
        Ok(mass) if mass <= MAX_PART_MG => Ok(mass),
        Ok(_) => Err("is more than 100 kg"),
        Err(_) => Err("is not a mass such as 12 mg"),
    }
}

/// The mass of one part as `variant` lists it. `None` for a part that is left out of the BOM and
/// has no mass: a test point or a fiducial is not missing one. Where `variant` substitutes the
/// part, its **Mass** counts only when the variant overrides that field; otherwise the part is
/// reported without a mass and with the reason. A variant can override only a field Base has, so
/// when the Mass comes from the substitute's library alone, the reason says to add one to Base.
///
/// # Errors
///
/// [`CommandError::Unavailable`] when the variant cannot resolve the part.
fn part_mass(base: &PartInstance, variant: Option<&Variant>) -> Result<Option<PartMass>, CommandError> {
    let effective = variant.map(|variant| variant.effective(base)).transpose().map_err(CommandError::Unavailable)?;
    let part = effective.as_deref().unwrap_or(base);
    let field = part.metadata.fields.iter().find(|(id, field)| is_custom(id) && field.name.eq_ignore_ascii_case(FIELD));
    let field = field.filter(|(_, field)| !field.value.trim().is_empty());
    if field.is_none() && part.metadata.attributes.exclude_from_bom {
        return Ok(None);
    }
    // A substituted part counts only a mass the variant overrides. Whether the field came from
    // Base or from the substitute's library, and whatever its value, it was not entered for this
    // build, so the rule does not depend on comparing it with Base's.
    let replaced = |id: &str| {
        variant.is_some_and(|variant| {
            variant.substitutions.contains_key(&base.ordinal) && !variant.overrides.get(&base.ordinal).is_some_and(|fields| fields.contains_key(id))
        })
    };
    let mass = match field {
        None => Err(format!("No {FIELD} field")),
        // A variant overrides only fields that Base has, so a substitute's own Mass needs one on Base first.
        Some((id, _)) if replaced(id) && base.metadata.fields.contains_key(id) => {
            Err(format!("The variant substitutes this part. Override its {FIELD} field."))
        }
        Some((id, _)) if replaced(id) => {
            Err(format!("The variant substitutes this part. Add a {FIELD} field to the Base part, then override it in the variant."))
        }
        Some((_, field)) => parse_mg(&field.value).map(Some).map_err(|reason| format!("{FIELD} {:?} {reason}", field.value)),
    };
    let mass_mg = Figure::from_result(mass);
    Ok(Some(PartMass {
        component: base.id(),
        reference: part.reference().to_owned(),
        value: part.display_value().into_owned(),
        source: mass_mg.value.map(|_| Source::Component),
        mass_mg,
    }))
}

/// The area of `piece` that lies on `board`, or all of it when the material of the board is not known.
fn area_on_board(piece: &Regions, board: Option<&Regions>) -> Result<f64, String> {
    let area = |regions: &Regions| regions.area().map(|area| area.value_nm2).map_err(|error| error.to_string());
    let (Some(board), Some(bounds)) = (board, piece.bounds_nm()) else { return area(piece) };
    if board.covers_box(bounds).map_err(|error| error.to_string())? {
        return area(piece);
    }
    if !board.may_intersect_box(bounds).map_err(|error| error.to_string())? {
        return Ok(0.);
    }
    area(&clip(piece, board, Operation::Intersection)?)
}

impl BoardView<'_> {
    /// Weigh the laminate and the copper of each layer. The laminate fills the Board Outline less its
    /// cutouts over the thickness of the dielectric layers, or of the finished board less its
    /// copper when a dielectric has no thickness. Drilled holes are not taken out. Copper
    /// off the board or inside a cutout does not count, except on a board whose outline has no exact
    /// material, such as a curved one, where copper counts as drawn. A layer whose copper or thickness is unknown carries the
    /// reason, and so does the bare board's total.
    fn bare_board(self, laminate_density_kg_m3: i64) -> BareBoard {
        let strata = self.setup().map_or(&[][..], |setup| &setup.stackup().strata);
        let layers = self.layers();
        let board = board_region(self).ok();
        let copper: Vec<_> = strata
            .iter()
            .filter_map(|stratum| match stratum {
                Stratum::Copper { layer, thickness_nm, .. } => Some((*layer, *thickness_nm)),
                Stratum::Dielectric { .. } | Stratum::ThermalDielectric { .. } | Stratum::MetalBase { .. } => None,
            })
            .map(|(layer, thickness_nm)| {
                let name = layers.iter().find(|entry| entry.id == layer).map_or_else(String::new, |entry| entry.name.clone());
                let area = layer_copper(self, layer, "estimating the mass")
                    .and_then(joined)
                    .and_then(|pieces| pieces.iter().map(|piece| area_on_board(piece, board.as_ref())).sum::<Result<f64, _>>());
                // Likewise for a layer without copper.
                let area = area.map(|area| area + 0.);
                let mass = area.clone().and_then(|area| match thickness_nm {
                    Some(thickness) => Ok(Some(sheet_mg(area, thickness, COPPER_DENSITY_KG_M3))),
                    None => Err(format!("Set the copper thickness of {name} in Board Setup.")),
                });
                LayerMass { layer, name, thickness_nm, area_nm2: Figure::from_result(area.map(Some)), mass_mg: Figure::from_result(mass) }
            })
            .collect();
        let laminate = self
            .laminate_thickness()
            .and_then(|thickness| Ok(sheet_mg(self.outline_edges().material_area_nm2()?, thickness, laminate_density_kg_m3)));
        let parts = std::iter::once(laminate.clone())
            .chain(copper.iter().map(|layer| layer.mass_mg.value.ok_or_else(|| layer.mass_mg.unavailable.clone().unwrap_or_default())));
        let total = parts.sum::<Result<f64, String>>();
        BareBoard {
            mass_mg: Figure::from_result(total.map(Some)),
            laminate_mass_mg: Figure::from_result(laminate.map(Some)),
            laminate_density_kg_m3,
            copper_density_kg_m3: COPPER_DENSITY_KG_M3,
            copper,
        }
    }

    /// The thickness of the board without its copper, or why the stackup does not tell.
    fn laminate_thickness(self) -> Result<i64, String> {
        let Some(stackup) = self.setup().map(super::setup::BoardSetup::stackup) else {
            return Err("The board has no stackup. Set it up in Board Setup.".into());
        };
        // A structural metal sheet cannot be weighed with the laminate density.
        if stackup.strata.iter().any(|stratum| matches!(stratum, Stratum::MetalBase { .. })) {
            return Err("Mass estimation does not support metal-base stackups.".into());
        }
        let sum = |copper: bool| -> Option<i64> {
            let strata = stackup.strata.iter().filter(|stratum| matches!(stratum, Stratum::Copper { .. }) == copper);
            strata.map(Stratum::thickness_nm).sum()
        };
        sum(false)
            .or_else(|| Some(stackup.finished_thickness_nm? - sum(true)?))
            .filter(|thickness| *thickness > 0)
            .ok_or_else(|| "Set the thickness of the dielectric layers in Board Setup.".to_owned())
    }

    /// Estimate the mass of this board as `variant` builds it, or as Base does. Every part that
    /// belongs on the board counts, placed or not, unless the build does not fit it.
    ///
    /// # Errors
    ///
    /// [`CommandError::Unavailable`] when a part cannot be listed as the variant has it.
    pub fn mass(self, variant: Option<&Variant>, laminate_density_kg_m3: i64) -> Result<Mass, CommandError> {
        let fitted = |part: &PartInstance| variant.map_or(!part.metadata.attributes.do_not_populate, |variant| variant.fitted(part));
        let mut parts = Vec::new();
        for part in self.project().components.values().filter(|part| !part.metadata.attributes.exclude_from_board && fitted(part)) {
            parts.extend(part_mass(part, variant)?);
        }
        parts.sort_by(|a, b| crate::authoring::natural_cmp(&a.reference, &b.reference));
        let bare_board = self.bare_board(laminate_density_kg_m3);
        // An empty sum of floats is -0, which would print with its sign.
        let parts_mass_mg = parts.iter().filter_map(|part| part.mass_mg.value).sum::<f64>() + 0.;
        let missing: Vec<_> = parts.iter().filter(|part| part.mass_mg.value.is_none()).map(|part| part.reference.clone()).collect();
        let total_mass_mg = bare_board.mass_mg.value.map(|board| board + parts_mass_mg);
        Ok(Mass { complete: total_mass_mg.is_some() && missing.is_empty(), bare_board, parts, parts_mass_mg, missing, total_mass_mg })
    }
}

impl Session {
    /// Answer [`BOARD_MASS`] without changing revision, history or saved bytes. An unknown board or
    /// variant is refused. Figures that cannot be derived carry their reason.
    pub(crate) fn board_mass_query(&self, params: &Value) -> Result<Value, CommandError> {
        let target = self.open_project()?.resolve_board(params.get("board").and_then(Value::as_str))?;
        let density = params.get("laminate_density_kg_m3").and_then(Value::as_i64).unwrap_or(LAMINATE_DENSITY_KG_M3);
        let (mass, variant) = self.weigh(target, params, density)?;
        let mut mass = serde_json::to_value(mass).map_err(|error| CommandError::Unavailable(error.to_string()))?;
        mass["version"] = json!(REPORT_VERSION);
        mass["board"] = json!(target.board);
        mass["variant"] = json!(variant);
        Ok(json!({"revision": self.revision(), "mass": mass}))
    }

    /// Estimate the mass of one board as `variant` builds it, or as Base does, with the default
    /// laminate density.
    ///
    /// # Errors
    ///
    /// [`CommandError::Unavailable`] when no project is open or the variant has entries for removed
    /// parts, and [`CommandError::NotFound`] for an unknown board or variant.
    pub fn board_mass(&self, target: BoardTarget, variant: Option<Uuid>) -> Result<Mass, CommandError> {
        self.weigh(target, &json!({"variant": variant}), LAMINATE_DENSITY_KG_M3).map(|(mass, _)| mass)
    }

    /// The estimate for the variant `params` selects, with that variant's ID.
    fn weigh(&self, target: BoardTarget, params: &Value, density: i64) -> Result<(Mass, Option<Uuid>), CommandError> {
        let project = self.open_project()?;
        let view = project.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        let variant = project.selected_variant(params)?;
        Ok((view.mass(variant, density)?, variant.map(|variant| variant.id)))
    }
}

#[cfg(test)]
mod tests;
