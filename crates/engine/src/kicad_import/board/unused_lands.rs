//! Name the pad copper the import adds because KiCad leaves out a plated pad's unused lands
//! and native pads keep one on every layer (#2006).
//!
//! Which lands KiCad leaves out was found by plotting boards written for this with KiCad 10.0.8:
//! a land stays where a track, arc or surface pad reaches the drilled hole, where a via or a
//! through-hole pad that keeps its own lands touches it, and on the layers listed for zones.
//! Copper that only covers the land beside the hole doesn't keep it.

use super::{SourceNet, local, routing, source_net};
use crate::{board::geometry::Contour, kicad_import::Report, schematic::Point};
use geo_index::rtree::{RTreeBuilder, RTreeIndex, sort::HilbertSort};
use pcbcraft_kicad::board::{Footprint, Pad, PadKind, Pose, Route, RouteGeometry};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// The most pads one report entry names; the rest are counted.
const NAMED_PADS: usize = 100;

/// Pads that get copper KiCad leaves out.
#[derive(Default)]
pub(super) struct AddedLands<'a> {
    lands: Vec<AddedLand<'a>>,
}

/// One pad with the copper layers, front to back, on which its land is added.
struct AddedLand<'a> {
    footprint: &'a str,
    number: &'a str,
    net: Option<SourceNet<'a>>,
    contour: Contour,
    layers: Vec<usize>,
}

/// Copper that can keep another pad's land.
struct Piece {
    contour: Contour,
    layers: Vec<usize>,
    /// A via or through-hole pad, which keeps a land by touching it. Other copper has to
    /// reach the hole.
    through: bool,
}

impl<'a> AddedLands<'a> {
    /// Find them on a board with these `copper` layers, ordered front to back. Records with
    /// coordinates outside native bounds are passed over, since they refuse the import anyway.
    pub(super) fn find(footprints: &'a [Footprint], routes: &[Route], names: &'a BTreeMap<u32, String>, copper: &[String]) -> Self {
        let mut lands = Vec::new();
        let mut holes = Vec::new();
        for footprint in footprints {
            for pad in &footprint.pads {
                let (PadKind::Plated, Some(unused), Some(drill)) = (pad.kind, &pad.unused_lands, pad.drill) else { continue };
                let Some(center) = placed(footprint.at, pad) else { continue };
                let (Some(contour), Some(hole)) = (land(pad, center), rounded(center, drill.size_nm, pad.at.angle_mdeg)) else { continue };
                let mut layers = copper_layers(&pad.layers, copper);
                layers.retain(|&layer| {
                    let end = layer == 0 || layer + 1 == copper.len();
                    !(end && unused.keep_ends) && !unused.zone_layers.contains(&copper[layer])
                });
                if !layers.is_empty() {
                    let net = source_net(pad.net.as_ref(), names).ok().flatten();
                    lands.push(AddedLand { footprint: &footprint.reference, number: &pad.number, net, contour, layers });
                    holes.push(hole);
                }
            }
        }
        let Some(count) = u32::try_from(lands.len()).ok().filter(|&count| count > 0) else { return Self::default() };
        let mut builder = RTreeBuilder::<f64>::new(count);
        for (land, hole) in lands.iter().zip(&holes) {
            let (a, b) = (land.contour.bounds(), hole.bounds());
            builder.add(a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3]));
        }
        let index = builder.finish::<HilbertSort>();
        let pads = footprints.iter().flat_map(|footprint| footprint.pads.iter().filter_map(|pad| pad_piece(footprint.at, pad, copper)));
        for piece in pads.chain(routes.iter().filter_map(|route| route_piece(route, copper))) {
            let [left, top, right, bottom] = piece.contour.bounds();
            for found in index.search(left, top, right, bottom) {
                let (Some(land), Some(hole)) = (lands.get_mut(found as usize), holes.get(found as usize)) else { continue };
                if land.layers.iter().any(|layer| piece.layers.contains(layer))
                    && piece.contour.gap(if piece.through { &land.contour } else { hole }) <= 0.
                {
                    land.layers.retain(|layer| !piece.layers.contains(layer));
                }
            }
        }
        lands.retain(|land| !land.layers.is_empty());
        Self { lands }
    }

    /// Name each footprint's pads and the layers that got copper, one entry per set of layers.
    pub(super) fn report(&self, copper: &[String], report: &mut Report) {
        let mut groups = BTreeMap::<(&str, &[usize]), Vec<&str>>::new();
        for land in &self.lands {
            groups.entry((land.footprint, land.layers.as_slice())).or_default().push(land.number);
        }
        for ((footprint, layers), pads) in groups {
            // Several holes can share one pad number.
            let mut seen = BTreeSet::new();
            let numbers: Vec<_> = pads.iter().filter(|number| seen.insert(**number)).collect();
            let named: Vec<_> = numbers.iter().take(NAMED_PADS).map(|number| format!("{:?}", clipped(number))).collect();
            let more = numbers.len().saturating_sub(NAMED_PADS);
            let layers: Vec<_> = layers.iter().filter_map(|&layer| copper.get(layer)).map(String::as_str).collect();
            report.add(
                &format!(
                    "footprint {:?}, pad{} {}{}: copper added on {}, where KiCad leaves out the unused land",
                    clipped(footprint),
                    if numbers.len() == 1 { "" } else { "s" },
                    named.join(", "),
                    if more == 0 { String::new() } else { format!(" and {more} more") },
                    layers.join(", ")
                ),
                pads.len(),
            );
        }
    }

    /// The pad of another net than `net` whose added land `route` touches, worded for a refusal.
    pub(super) fn touched_by(&self, route: &Route, net: Option<SourceNet<'_>>, copper: &[String]) -> Option<String> {
        let piece = route_piece(route, copper)?;
        self.lands
            .iter()
            .find(|land| land.net != net && land.layers.iter().any(|layer| piece.layers.contains(layer)) && piece.contour.gap(&land.contour) <= 0.)
            .map(|land| format!("footprint {:?}, pad {:?}", clipped(land.footprint), clipped(land.number)))
    }
}

/// At most the 64 characters other import messages show of a source name.
fn clipped(name: &str) -> String {
    name.chars().take(64).collect()
}

/// The indices in `copper` of the layers a pad names, wildcards included.
fn copper_layers(names: &[String], copper: &[String]) -> Vec<usize> {
    let end = |layer| layer == 0 || layer + 1 == copper.len();
    let on = |layer: usize| names.iter().any(|name| name == "*.Cu" || *name == copper[layer] || name == "F&B.Cu" && end(layer));
    (0..copper.len()).filter(|&layer| on(layer)).collect()
}

/// The copper of a pad that can keep another pad's land. A pad that leaves out its own unused
/// lands doesn't, and a non-plated hole has none.
fn pad_piece(footprint: Pose, pad: &Pad, copper: &[String]) -> Option<Piece> {
    let through = match pad.kind {
        PadKind::NonPlated => return None,
        PadKind::Plated if pad.unused_lands.is_some() => return None,
        PadKind::Plated => true,
        PadKind::Surface | PadKind::Connector => false,
    };
    let layers = copper_layers(&pad.layers, copper);
    if layers.is_empty() { None } else { Some(Piece { contour: land(pad, placed(footprint, pad)?)?, layers, through }) }
}

/// The copper of a routing record, or `None` for one the import refuses.
fn route_piece(route: &Route, copper: &[String]) -> Option<Piece> {
    let bounded = |point| Some(local(point, false)).filter(crate::wire::valid_point);
    let on = |name: &String| copper.iter().position(|layer| layer == name).map(|layer| vec![layer]);
    Some(match &route.geometry {
        RouteGeometry::Track { layer, width_nm, start, end } => {
            Piece { contour: Contour::segment(bounded(*start)?, bounded(*end)?, *width_nm).ok()?, layers: on(layer)?, through: false }
        }
        RouteGeometry::Arc { layer, width_nm, start, mid, end } => {
            // The identities only have to be valid; this arc is measured and dropped.
            let id = Uuid::from_u128(1);
            let arc = routing::native_arc(id, id, *width_nm, [*start, *mid, *end].map(|point| local(point, false))).ok()?;
            Piece { contour: Contour::circular(&arc).ok()?, layers: on(layer)?, through: false }
        }
        RouteGeometry::Via { at, diameter_nm, .. } => {
            Piece { contour: rounded(bounded(*at)?, [*diameter_nm; 2], 0)?, layers: (0..copper.len()).collect(), through: true }
        }
    })
}

/// Where a pad's hole and land are centred on the board. KiCad writes pad positions already
/// mirrored for the back, so only the footprint's rotation and position apply.
fn placed(footprint: Pose, pad: &Pad) -> Option<Point> {
    let origin = Some(local(footprint.position, false)).filter(crate::wire::valid_point)?;
    offset(origin, [pad.at.position.x_nm as f64, pad.at.position.y_nm as f64], footprint.angle_mdeg)
}

/// `center` moved by an offset turned counterclockwise, when that stays within native bounds.
fn offset(center: Point, [x, y]: [f64; 2], angle_mdeg: i32) -> Option<Point> {
    let (sin, cos) = (f64::from(angle_mdeg) / 1_000.).to_radians().sin_cos();
    let moved = Point {
        x_nm: center.x_nm.saturating_add((x * cos + y * sin).round() as i64),
        y_nm: center.y_nm.saturating_add((y * cos - x * sin).round() as i64),
    };
    crate::wire::valid_point(&moved).then_some(moved)
}

/// A circle or a stadium of this size, turned about its centre.
fn rounded(center: Point, [width, height]: [i64; 2], angle_mdeg: i32) -> Option<Contour> {
    let half = (width as f64 - height as f64) / 2.;
    let end = if half > 0. { [half, 0.] } else { [0., half] };
    let start = offset(center, end.map(|part| -part), angle_mdeg)?;
    Some(Contour::capsule(start, offset(center, end, angle_mdeg)?, width.min(height) as f64 / 2.))
}

/// A pad's land. Shapes other than a circle and an oval are measured as their full rectangle.
fn land(pad: &Pad, center: Point) -> Option<Contour> {
    if matches!(pad.shape.as_str(), "circle" | "oval") {
        return rounded(center, pad.size_nm, pad.at.angle_mdeg);
    }
    let [x, y] = pad.size_nm.map(|side| side as f64 / 2.);
    let corners = [[-x, -y], [x, -y], [x, y], [-x, y]].map(|corner| offset(center, corner, pad.at.angle_mdeg));
    let corners: Arc<[Point]> = corners.into_iter().collect::<Option<Vec<_>>>()?.into();
    Some(Contour::polygon(corners, 0))
}

#[cfg(test)]
mod tests {
    use super::super::import_standalone;

    const REMOVE: &str = "(remove_unused_layers yes) (keep_end_layers yes)";
    const REMOVE_ALL: &str = "(remove_unused_layers yes) (keep_end_layers no)";

    /// A four-layer board with one plated 2 mm pad on a 1 mm hole at (110, 110) mm, and `extra`.
    fn board(settings: &str, extra: &str) -> String {
        format!(
            r#"(kicad_pcb (version 20241229)
            (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
            (net 1 "A") (net 2 "B")
            (footprint "T:P" (layer "F.Cu") (at 110 110) (property "Reference" "J1")
              (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu") {settings} (net 1 "A")))
            {extra})"#
        )
    }

    /// The report's entries about added copper.
    fn added(text: &str) -> Vec<String> {
        let imported = import_standalone("Lands", text, &mut |_| None).unwrap();
        imported.report.notes().map(|(note, _)| note.to_owned()).filter(|note| note.contains("copper added")).collect()
    }

    fn track(start: &str, end: &str, layer: &str) -> String {
        format!(r#"(segment (start {start}) (end {end}) (width 0.25) (layer "{layer}") (net 1))"#)
    }

    /// Each case was plotted with KiCad 10.0.8; `expected` lists the layers its plots left out.
    #[test]
    fn the_report_names_the_layers_kicad_leaves_out() {
        let via = |x: f64| format!(r#"(via (at {x} 110) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#);
        let pad =
            |x: f64, kind: &str| format!(r#"(footprint "T:Q" (layer "F.Cu") (at {x} 110) (property "Reference" "J2") (pad "1" {kind} (net 1 "A")))"#);
        let plated = r#"thru_hole circle (at 0 0) (size 1.5 1.5) (drill 0.5) (layers "*.Cu")"#;
        let surface = r#"smd circle (at 0 0) (size 4 4) (layers "F.Cu")"#;
        let zones = |layers: &str| format!("{REMOVE} (zone_layer_connections {layers})");
        for (settings, extra, expected) in [
            (String::new(), String::new(), ""),
            ("(remove_unused_layers no)".into(), String::new(), ""),
            (REMOVE.into(), String::new(), "In1.Cu, In2.Cu"),
            ("(keep_end_layers yes)".into(), String::new(), "In1.Cu, In2.Cu"),
            ("(remove_unused_layers) (keep_end_layers)".into(), String::new(), "In1.Cu, In2.Cu"),
            (REMOVE_ALL.into(), String::new(), "F.Cu, In1.Cu, In2.Cu, B.Cu"),
            (REMOVE_ALL.into(), track("110 110", "120 110", "F.Cu"), "In1.Cu, In2.Cu, B.Cu"),
            // A track keeps the land once it reaches the hole, not when it only covers the land.
            (REMOVE.into(), track("110 110", "120 110", "In1.Cu"), "In2.Cu"),
            (REMOVE.into(), track("110.62 110", "120 110", "In1.Cu"), "In2.Cu"),
            (REMOVE.into(), track("110.63 110", "120 110", "In1.Cu"), "In1.Cu, In2.Cu"),
            (REMOVE.into(), track("100 110.62", "120 110.62", "In1.Cu"), "In2.Cu"),
            (REMOVE.into(), track("100 110.63", "120 110.63", "In1.Cu"), "In1.Cu, In2.Cu"),
            (REMOVE.into(), r#"(arc (start 110 110) (mid 112 111) (end 114 110) (width 0.25) (layer "In1.Cu") (net 1))"#.into(), "In2.Cu"),
            (REMOVE.into(), via(111.28), ""),
            (REMOVE.into(), via(111.32), "In1.Cu, In2.Cu"),
            (REMOVE.into(), pad(111.6, plated), ""),
            (REMOVE.into(), pad(111.8, plated), "In1.Cu, In2.Cu"),
            (REMOVE_ALL.into(), pad(112.4, surface), "In1.Cu, In2.Cu, B.Cu"),
            (REMOVE_ALL.into(), pad(112.6, surface), "F.Cu, In1.Cu, In2.Cu, B.Cu"),
            (zones(r#""In1.Cu""#), String::new(), "In2.Cu"),
            (zones(r#""F.Cu" "In1.Cu" "In2.Cu""#), String::new(), ""),
        ] {
            let expected: Vec<_> = Some(expected)
                .filter(|layers| !layers.is_empty())
                .map(|layers| format!("footprint \"J1\", pad \"1\": copper added on {layers}, where KiCad leaves out the unused land"))
                .into_iter()
                .collect();
            assert_eq!(added(&board(&settings, &extra)), expected, "{settings} {extra}");
        }
    }

    /// Pads of one footprint share an entry when they share layers, and holes are found through
    /// the footprint's rotation on either side of the board.
    #[test]
    fn pads_are_grouped_and_found_on_rotated_footprints() {
        for side in ["F.Cu", "B.Cu"] {
            let pads: String = (1..=3)
                .map(|number| {
                    let x = 3 * number;
                    format!(r#"(pad "{number}" thru_hole oval (at {x} 0 90) (size 2 1.6) (drill oval 1.2 0.8) (layers "*.Cu") {REMOVE} (net 1 "A"))"#)
                })
                .collect();
            // A quarter turn puts pad 1 at (110, 107) mm.
            let turned = format!(r#"(footprint "T:R" (layer "{side}") (at 110 110 90) (property "Reference" "J3") {pads})"#);
            let text = board("", &turned).replace(r#"(at 110 110) (property "Reference" "J1")"#, r#"(at 150 150) (property "Reference" "J1")"#);
            assert_eq!(
                added(&text),
                ["footprint \"J3\", pads \"1\", \"2\", \"3\": copper added on In1.Cu, In2.Cu, where KiCad leaves out the unused land"]
            );
            let connected =
                text.replace("(net 1 \"A\") (net 2 \"B\")", &format!("(net 1 \"A\") (net 2 \"B\") {}", track("110 107", "120 107", "In1.Cu")));
            assert_ne!(connected, text);
            assert_eq!(
                added(&connected),
                [
                    "footprint \"J3\", pad \"1\": copper added on In2.Cu, where KiCad leaves out the unused land",
                    "footprint \"J3\", pads \"2\", \"3\": copper added on In1.Cu, In2.Cu, where KiCad leaves out the unused land"
                ],
                "{side}"
            );
        }
    }

    /// A track of another net can pass the hole where KiCad leaves out the land. The import
    /// refuses it, and says which pad's added copper it runs into.
    #[test]
    fn a_track_through_added_copper_names_the_pad() {
        let near = r#"(segment (start 100 110.9) (end 120 110.9) (width 0.25) (layer "In1.Cu") (net 2))"#;
        let refused = import_standalone("Lands", &board(REMOVE, near), &mut |_| None).unwrap_err().to_string();
        assert!(
            refused.contains("disagrees with KiCad net membership: the import adds copper to footprint \"J1\", pad \"1\", where KiCad leaves out"),
            "{refused}"
        );
        // The same track through a land KiCad keeps is a short in the source.
        let refused = import_standalone("Lands", &board("", near), &mut |_| None).unwrap_err().to_string();
        assert!(refused.contains("disagrees with KiCad net membership") && !refused.contains("adds copper"), "{refused}");
    }
}
