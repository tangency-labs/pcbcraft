//! Physical stack declarations from the published KiCad board format.

use super::{Error, Node, Notes, optional_word, positive, unique};

/// Optional physical stack facts in front-to-back file order.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Stackup {
    pub finished_thickness_nm: Option<i64>,
    pub layers: Vec<StackLayer>,
}

/// One authored conductor or dielectric gap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StackLayer {
    Copper {
        name: String,
        thickness_nm: Option<i64>,
    },
    Dielectric {
        construction: Option<String>,
        thickness_nm: Option<i64>,
        material: Option<String>,
        dk_millionths: Option<u32>,
        df_millionths: Option<u32>,
    },
}

/// Read the general finished thickness declaration independently of the laminate.
pub(super) fn finished(node: &Node<'_>) -> Result<Option<i64>, Error> {
    thickness(node).map_err(|field| invalid("board general settings", field))
}

/// Read the physical layer sequence and count coating and manufacturing fields left out.
pub(super) fn read(setup: &Node<'_>, notes: &mut Notes) -> Result<Option<Vec<StackLayer>>, Error> {
    let Some(stackup) = unique(setup, "stackup").map_err(|field| invalid("board setup", field))? else { return Ok(None) };
    let mut layers = Vec::new();
    for layer in stackup.all("layer") {
        let name = layer.text(0).filter(|name| !name.is_empty()).ok_or_else(|| invalid("stackup layer", "name"))?;
        let bad = |field| invalid(name, field);
        if name.ends_with(".Cu") {
            layers.push(StackLayer::Copper { name: name.to_owned(), thickness_nm: thickness(layer).map_err(bad)? });
        } else if name == "dielectric" || name.starts_with("dielectric ") {
            if layer.flag("add_sublayer") || layer.child("add_sublayer").is_some() {
                notes.add("stackup dielectric sublayers left out");
                layers.push(StackLayer::Dielectric {
                    construction: None,
                    thickness_nm: None,
                    material: None,
                    dk_millionths: None,
                    df_millionths: None,
                });
            } else {
                layers.push(StackLayer::Dielectric {
                    construction: optional_word(layer, "type").map_err(bad)?.map(str::to_owned),
                    thickness_nm: thickness(layer).map_err(bad)?,
                    material: optional_word(layer, "material").map_err(bad)?.map(str::to_owned),
                    dk_millionths: millionths(layer, "epsilon_r", 1., 1000.).map_err(bad)?,
                    df_millionths: millionths(layer, "loss_tangent", 0., 1.).map_err(bad)?,
                });
            }
        } else if layer.child("thickness").is_some() || layer.child("color").is_some() {
            notes.add("stackup coating thickness or color left out");
        }
        if layers.len() > 127 {
            return Err(Error::TooLarge("the board has more than 127 physical stack strata".into()));
        }
    }
    if stackup.args().iter().any(|field| !matches!(field.head(), Some("layer"))) {
        notes.add("stackup manufacturing options left out");
    }
    Ok(Some(layers))
}

/// Allow KiCad's trailing lock flag on layer thickness while retaining only the physical value.
fn thickness(node: &Node<'_>) -> Result<Option<i64>, &'static str> {
    unique(node, "thickness")?
        .map(|entry| {
            if !(entry.args().len() == 1 || entry.args().len() == 2 && entry.text(1) == Some("locked")) {
                return Err("thickness");
            }
            positive(entry, 0).ok_or("thickness")
        })
        .transpose()
}

/// Store supported electrical quantities to the native model's precision.
fn millionths(node: &Node<'_>, key: &'static str, low: f64, high: f64) -> Result<Option<u32>, &'static str> {
    unique(node, key)?
        .map(|entry| {
            if entry.args().len() != 1 {
                return Err(key);
            }
            entry.number(0).filter(|value| (low..=high).contains(value)).map(|value| (value * 1_000_000.).round() as u32).ok_or(key)
        })
        .transpose()
}

fn invalid(name: &str, field: &str) -> Error {
    Error::InvalidRecord(format!("KiCad stackup {name:?}: invalid or repeated {field}"))
}
