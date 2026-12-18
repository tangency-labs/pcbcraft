//! Adapt authored KiCad physical strata to a native, validated layer catalog.

use crate::{
    CommandError,
    board::{
        materials::{Construction, DielectricReport, Material, PrepregPly, ReportBasis, Source},
        setup::{BoardSetup, Stratum},
    },
    kicad_import::Report,
};
use pcbcraft_kicad::board::{StackLayer, Stackup};
use std::collections::BTreeMap;

/// Preserve the finished thickness and supported physical declarations without inventing stock
/// dimensions or measurement conditions. Reject a detailed stack that contradicts the layer table.
pub(super) fn import(copper: &[String], source: &Stackup, report: &mut Report) -> Result<BoardSetup, CommandError> {
    let setup = BoardSetup::preset(copper.len() as u64)?;
    let mut stack = setup.stackup().clone();
    stack.finished_thickness_nm = source.finished_thickness_nm;
    if source.layers.is_empty() {
        report.note("physical stackup not specified; copper and dielectric thicknesses left unspecified");
        return setup.with_physical_stackup(stack, Vec::new()).map_err(invalid);
    }
    if source.layers.len() != stack.strata.len() {
        return Err(CommandError::InvalidParams("KiCad stackup does not match the board's copper layer count".into()));
    }
    let mut names = copper.iter();
    let mut materials = BTreeMap::new();
    for (target, from) in stack.strata.iter_mut().zip(&source.layers) {
        match (target, from) {
            (Stratum::Copper { thickness_nm, .. }, StackLayer::Copper { name, thickness_nm: measured }) if names.next() == Some(name) => {
                *thickness_nm = *measured;
            }
            (
                Stratum::Dielectric { thickness_nm, material, construction, .. },
                StackLayer::Dielectric { construction: kind, thickness_nm: measured, material: name, dk_millionths, df_millionths },
            ) => {
                *thickness_nm = *measured;
                let Some(kind @ ("core" | "prepreg")) = kind.as_deref() else {
                    material.clone_from(name);
                    if kind.is_some() || dk_millionths.is_some() || df_millionths.is_some() {
                        report.note("unrepresentable stackup dielectric construction or electrical values left out");
                    }
                    continue;
                };
                let reference = if name.is_some() || dk_millionths.is_some() || df_millionths.is_some() {
                    let material_name = name.as_deref().unwrap_or("Unnamed KiCad dielectric");
                    let key = (material_name, *dk_millionths, *df_millionths);
                    let record = match materials.entry(key) {
                        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            let mut record = Material::new(material_name.to_owned()).map_err(invalid)?;
                            let provenance = Source { document: "KiCad board stackup".into(), revision: None, locator: None };
                            record.source = Some(provenance.clone());
                            if dk_millionths.is_some() || df_millionths.is_some() {
                                record.dielectric.push(DielectricReport {
                                    dk_millionths: *dk_millionths,
                                    df_millionths: *df_millionths,
                                    frequency_hz: None,
                                    method: None,
                                    value_kind: None,
                                    basis: ReportBasis::Typical,
                                    source: provenance,
                                    temperature_milli_c: None,
                                    axis: None,
                                    glass_construction: None,
                                    resin_content_ppm: None,
                                    specimen_thickness_nm: None,
                                });
                            }
                            entry.insert(record)
                        }
                    };
                    Some(record.reference())
                } else {
                    None
                };
                *construction = Some(if kind == "core" {
                    Construction::Core { material: reference, glass_construction: None }
                } else {
                    let mut ply = PrepregPly::new()?;
                    ply.material = reference;
                    Construction::Prepreg { plies: vec![ply] }
                });
            }
            _ => return Err(CommandError::InvalidParams("KiCad physical stack does not match front-to-back copper layer order".into())),
        }
    }
    setup.with_physical_stackup(stack, materials.into_values().collect()).map_err(invalid)
}

fn invalid(error: CommandError) -> CommandError {
    CommandError::InvalidParams(format!("KiCad stackup: {error}"))
}
