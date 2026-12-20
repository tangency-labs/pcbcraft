//! Routed copper from the published KiCad board syntax, in board coordinates.

use super::{Error, Node, Notes, PadNet, Point, optional_word, point, positive, read_net, required_word, source_id, unique};

/// Source geometry and electrical identity of a single routed copper record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// Unique file order for diagnostics when an old record has no UUID.
    pub index: usize,
    pub uuid: Option<String>,
    pub net: Option<PadNet>,
    pub locked: bool,
    pub geometry: RouteGeometry,
}

/// Coordinates and dimensions as written, decoded into nanometres.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteGeometry {
    Track { layer: String, width_nm: i64, start: Point, end: Point },
    Arc { layer: String, width_nm: i64, start: Point, mid: Point, end: Point },
    Via { layers: [String; 2], at: Point, diameter_nm: i64, drill_nm: i64 },
}

#[derive(Default)]
pub(super) struct Routes {
    pub(super) items: Vec<Route>,
    counts: [usize; 3],
}

impl Routes {
    /// Bound route counts and reject incomplete records with an address in source order.
    pub(super) fn push(&mut self, node: &Node<'_>, notes: &mut Notes) -> Result<(), Error> {
        let kind = node.head().unwrap_or_default();
        let (slot, limit) = match kind {
            "segment" => (0, 65_536),
            "arc" => (1, 4_096),
            "via" => (2, 16_384),
            _ => return Err(Error::InvalidRecord("unknown routing record".into())),
        };
        self.counts[slot] += 1;
        // Every record read counts, refused ones too, so each keeps its place in file order.
        let index = self.counts.iter().sum::<usize>();
        if self.counts[slot] > limit {
            return Err(Error::TooLarge(format!("the board has more than {limit} {kind} records")));
        }
        let bad = |field: &str| Error::InvalidRecord(format!("KiCad {kind} at routing record {index}: {field}"));
        let location = |key| unique(node, key)?.filter(|entry| entry.args().len() == 2).and_then(point).ok_or(key);
        let size = |key| unique(node, key)?.filter(|entry| entry.args().len() == 1).and_then(|entry| positive(entry, 0)).ok_or(key);
        let geometry = if kind == "via" {
            if node.flag("blind") || node.flag("micro") {
                return Err(bad("blind, buried and microvias are unsupported"));
            }
            if ["remove_unused_layers", "keep_end_layers", "padstack", "zone_layer_connections"]
                .iter()
                .any(|key| node.flag(key) || node.child(key).is_some())
            {
                return Err(bad("per-layer via copper is unsupported"));
            }
            if ["backdrill", "tertiary_drill", "front_post_machining", "back_post_machining"]
                .iter()
                .any(|key| node.flag(key) || node.child(key).is_some())
            {
                return Err(bad("via post-machining is unsupported"));
            }
            if ["covering", "plugging", "capping", "filling"].iter().any(|key| {
                node.child(key).is_some_and(|setting| setting.args().iter().any(|entry| entry.word() == Some("yes") || entry.text(0) == Some("yes")))
            }) {
                notes.add("via manufacturing treatments left out");
            }
            if node.flag("free") || node.child("free").is_some() {
                notes.add("free via movement policy left out");
            }
            let layers = unique(node, "layers").map_err(bad)?.filter(|entry| entry.args().len() == 2).ok_or_else(|| bad("layers"))?;
            let layer = |index| layers.text(index).filter(|name| !name.is_empty()).map(str::to_owned).ok_or_else(|| bad("layers"));
            RouteGeometry::Via {
                layers: [layer(0)?, layer(1)?],
                at: location("at").map_err(bad)?,
                diameter_nm: size("size").map_err(bad)?,
                drill_nm: size("drill").map_err(bad)?,
            }
        } else {
            let layer = required_word(node, "layer").map_err(bad)?.to_owned();
            let width_nm = size("width").map_err(bad)?;
            let start = location("start").map_err(bad)?;
            let end = location("end").map_err(bad)?;
            if kind == "arc" {
                RouteGeometry::Arc { layer, width_nm, start, mid: location("mid").map_err(bad)?, end }
            } else {
                RouteGeometry::Track { layer, width_nm, start, end }
            }
        };
        let locked = match unique(node, "locked").map_err(bad)? {
            None => node.flag("locked"),
            Some(entry) if !node.flag("locked") && entry.args().is_empty() => true,
            Some(_) if !node.flag("locked") => match optional_word(node, "locked").map_err(bad)? {
                Some("yes") => true,
                Some("no") => false,
                _ => return Err(bad("locked")),
            },
            Some(_) => return Err(bad("repeated lock state")),
        };
        self.items.push(Route { index, uuid: source_id(node).map_err(bad)?, net: read_net(node).map_err(bad)?, locked, geometry });
        Ok(())
    }
}
