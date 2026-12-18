//! Physical stack declarations from the published KiCad board format.

use super::{Error, Node, Notes, positive, single_word, unique};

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
    thickness(node.args()).map_err(|field| invalid("board general settings", field))
}

/// Read the physical layer sequence and count coating and manufacturing fields left out.
pub(super) fn read(setup: &Node<'_>, notes: &mut Notes) -> Result<Option<Vec<StackLayer>>, Error> {
    let Some(stackup) = unique(setup, "stackup").map_err(|field| invalid("board setup", field))? else { return Ok(None) };
    let mut layers = Vec::new();
    for layer in stackup.all("layer") {
        let name = layer.text(0).filter(|name| !name.is_empty()).ok_or_else(|| invalid("stackup layer", "name"))?;
        let bad = |field| invalid(name, field);
        if name.ends_with(".Cu") {
            layers.push(StackLayer::Copper { name: name.to_owned(), thickness_nm: thickness(layer.args()).map_err(bad)? });
        } else if name == "dielectric" || name.starts_with("dielectric ") {
            layers.push(dielectric(layer, notes).map_err(bad)?);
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

fn field<'a, 'text>(fields: &'a [Node<'text>], key: &'static str) -> Result<Option<&'a Node<'text>>, &'static str> {
    let mut entries = fields.iter().filter(|item| item.head() == Some(key));
    let first = entries.next();
    if entries.next().is_some() { Err(key) } else { Ok(first) }
}

fn word<'a>(fields: &'a [Node<'_>], key: &'static str) -> Result<Option<&'a str>, &'static str> {
    field(fields, key)?.map(|item| single_word(item).filter(|word| !word.is_empty()).ok_or(key)).transpose()
}

/// Native gaps have one material. Only retain properties shared by every ply.
fn dielectric(layer: &Node<'_>, notes: &mut Notes) -> Result<StackLayer, &'static str> {
    let mut plies = layer.args()[1..].split(|item| {
        matches!(item, Node::Atom(value) if matches!(value.as_ref(), "addsublayer" | "add_sublayer"))
            || matches!(item.head(), Some("add_sublayer" | "addsublayer"))
    });
    let first = plies.next().unwrap_or_default();
    let mut construction = word(first, "type")?;
    let mut thickness_nm = thickness(first)?;
    let properties = |fields: &[Node<'_>]| {
        Ok::<_, &'static str>((
            word(fields, "material")?.map(str::to_owned),
            millionths(fields, "epsilon_r", 1., 1000.)?,
            millionths(fields, "loss_tangent", 0., 1.)?,
        ))
    };
    let mut common = properties(first)?;
    let mut combined = false;
    let mut mixed = false;
    for ply in plies {
        combined = true;
        thickness_nm = match (thickness_nm, thickness(ply)?) {
            (Some(a), Some(b)) => Some(a.checked_add(b).ok_or("thickness")?),
            _ => None,
        };
        if word(ply, "type")?.is_some_and(|kind| Some(kind) != construction) {
            construction = None;
            mixed = true;
        }
        let (material, dk, df) = properties(ply)?;
        if common.0 != material {
            common.0 = None;
            mixed = true;
        }
        for (shared, value) in [(&mut common.1, dk), (&mut common.2, df)] {
            if *shared != value {
                *shared = None;
                mixed = true;
            }
        }
    }
    if combined {
        notes.add("stackup dielectric sublayers combined into one gap");
        if mixed {
            notes.add("differing dielectric sublayer properties left out");
        }
        if thickness_nm.is_none() {
            notes.add("incomplete dielectric sublayer thickness left unspecified");
        }
    }
    let (material, dk_millionths, df_millionths) = common;
    Ok(StackLayer::Dielectric { construction: construction.map(str::to_owned), thickness_nm, material, dk_millionths, df_millionths })
}

/// Allow KiCad's trailing lock flag on layer thickness while retaining only the physical value.
fn thickness(fields: &[Node<'_>]) -> Result<Option<i64>, &'static str> {
    field(fields, "thickness")?
        .map(|entry| {
            if !(entry.args().len() == 1 || entry.args().len() == 2 && entry.text(1) == Some("locked")) {
                return Err("thickness");
            }
            positive(entry, 0).ok_or("thickness")
        })
        .transpose()
}

/// Store supported electrical quantities to the native model's precision.
fn millionths(fields: &[Node<'_>], key: &'static str, low: f64, high: f64) -> Result<Option<u32>, &'static str> {
    field(fields, key)?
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
