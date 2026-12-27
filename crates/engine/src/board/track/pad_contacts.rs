//! Layer-aware broad phase for track ends that lie on the pads of moved footprints.
use super::{Land, PadContour};
use crate::{board::clearance::index::Tree, schematic::Point};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Slack on the bounds query, so that rounding in a contour's bounds cannot hide a tangent pad
/// from the exact test.
const MARGIN_NM: f64 = 1.;

// Counts exact pad overlap tests on the test thread, so a regression can show that a track end
// far from every moved pad costs none.
#[cfg(test)]
thread_local! {
    static EXACT_TESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The pad contours of moved footprints, grouped by copper layer behind a bounds index. A lookup
/// tests only the pads near a track end on its layer, and still decides contact with the exact
/// overlap test. Footprint poses, group translation, the attached-arc refusal and the detached
/// copper report of a block copy share this overlap policy.
pub(super) struct PadContacts {
    pads: Vec<(Land, PadContour)>,
    /// Per copper layer: the bounds index of its pads and the place of each in `pads`, ascending.
    by_layer: BTreeMap<Uuid, (Tree, Vec<usize>)>,
}

impl PadContacts {
    /// Index `pads` in the order given, which is the order [`Self::holding`] reports them in.
    pub(super) fn new(pads: Vec<(Land, PadContour)>) -> Self {
        let mut grouped: BTreeMap<Uuid, (Vec<[f64; 4]>, Vec<usize>)> = BTreeMap::new();
        for (order, (land, contour)) in pads.iter().enumerate() {
            let bounds = contour.bounds();
            for layer in &land.layers {
                let (envelopes, orders) = grouped.entry(*layer).or_default();
                // A pad that names a layer twice is still one candidate there.
                if orders.last() != Some(&order) {
                    envelopes.push(bounds);
                    orders.push(order);
                }
            }
        }
        let by_layer = grouped
            .into_iter()
            .map(|(layer, (envelopes, orders))| {
                // The packed tree needs finite envelopes; the plain scan accepts any.
                let finite = envelopes.iter().flatten().all(|value| value.is_finite());
                (layer, (if finite { Tree::new(envelopes) } else { Tree::Linear(envelopes) }, orders))
            })
            .collect();
        Self { pads, by_layer }
    }

    /// Every pad that holds a track or arc end of the given layer and width, in the order the
    /// pads were given. The first is the pad that carries the end; an end that lies on several
    /// pads yields each of them.
    pub(super) fn holding(&self, layer: Uuid, width_nm: i64, end: Point) -> impl Iterator<Item = &Land> {
        let radius = width_nm as f64 / 2.;
        let (x, y) = (end.x_nm as f64, end.y_nm as f64);
        self.by_layer
            .get(&layer)
            .into_iter()
            .flat_map(move |(tree, orders)| {
                tree.candidates([x - radius, y - radius, x + radius, y + radius], MARGIN_NM).into_iter().map(move |index| &self.pads[orders[index]])
            })
            .filter(move |(_, contour)| {
                #[cfg(test)]
                EXACT_TESTS.set(EXACT_TESTS.get() + 1);
                contour.overlaps_segment(end, end, radius)
            })
            .map(|(land, _)| land)
    }
}

#[cfg(test)]
mod tests {
    use super::{super::PadShape, *};

    const MM: i64 = 1_000_000;

    /// A pad of `footprint` centred on `center`, with copper on `layers`.
    fn land(footprint: usize, shape: PadShape, center: Point, half_nm: (i64, i64), layers: &[Uuid]) -> (Land, PadContour) {
        let (half_x, half_y) = half_nm;
        let corners = [(-half_x, -half_y), (half_x, -half_y), (half_x, half_y), (-half_x, half_y)]
            .map(|(x, y)| Point { x_nm: center.x_nm + x, y_nm: center.y_nm + y });
        let land = Land {
            key: (format!("footprint-{footprint}"), "1".into()),
            corners,
            layers: layers.to_vec(),
            net: None,
            role_membership: None,
            plated_slot: None,
            group: 0,
            round_drill: None,
            center,
            shape,
            analytic: None,
            corner_radius_nm: half_x.min(half_y) / 2,
            size_nm: (2 * half_x, 2 * half_y),
        };
        let contour = land.contour();
        (land, contour)
    }

    /// The pads an exhaustive scan finds: every pad on the layer, each put to the exact test.
    fn scanned(pads: &[(Land, PadContour)], layer: Uuid, width_nm: i64, end: Point) -> Vec<(String, String)> {
        let on = |(land, contour): &&(Land, PadContour)| land.layers.contains(&layer) && contour.overlaps_segment(end, end, width_nm as f64 / 2.);
        pads.iter().filter(on).map(|(land, _)| land.key.clone()).collect()
    }

    /// A 24 x 24 grid of pads at a 2 mm pitch in four shapes, on the front, the back or both.
    fn grid(front: Uuid, back: Uuid) -> Vec<(Land, PadContour)> {
        let shapes = [PadShape::Rectangle, PadShape::RoundedRectangle, PadShape::Circle, PadShape::Oval];
        let both = [front, back];
        (0..576usize)
            .map(|index| {
                let center = Point { x_nm: (index % 24) as i64 * 2 * MM, y_nm: (index / 24) as i64 * 2 * MM };
                let half = if index % 4 == 2 { (400_000, 400_000) } else { (600_000, 350_000) };
                let layers = match index % 3 {
                    0 => &both[..1],
                    1 => &both[1..],
                    _ => &both[..],
                };
                land(index + 1, shapes[index % 4].clone(), center, half, layers)
            })
            .collect()
    }

    /// A track end far from every moved pad, or on another layer, reaches no exact overlap test,
    /// and an end on one pad of a large board tests only that pad's neighbourhood.
    #[test]
    fn a_track_end_tests_only_the_pads_near_it_on_its_layer() {
        let (front, back, inner) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let pads = grid(front, back);
        let contacts = PadContacts::new(pads);
        let exact_tests = |layer, end| {
            EXACT_TESTS.set(0);
            let held: Vec<_> = contacts.holding(layer, 200_000, end).map(|land| land.key.0.clone()).collect();
            (held, EXACT_TESTS.get())
        };
        assert_eq!(exact_tests(front, Point { x_nm: 500 * MM, y_nm: 500 * MM }), (Vec::new(), 0), "far from every pad");
        assert_eq!(exact_tests(inner, Point { x_nm: 0, y_nm: 0 }), (Vec::new(), 0), "a layer without pads");
        // Pad 1 is on the front only; its neighbours are a pitch away.
        assert_eq!(exact_tests(back, Point { x_nm: 0, y_nm: 0 }), (Vec::new(), 0), "under a front-only pad");
        assert_eq!(exact_tests(front, Point { x_nm: 0, y_nm: 0 }), (vec!["footprint-1".to_owned()], 1), "on one pad");
    }

    /// An end that lies on several pads reports each of them in the order given, the first being
    /// the carrier; a pad on another layer at the same place is not one of them.
    #[test]
    fn an_end_on_several_pads_reports_each_of_them_in_order() {
        let (front, back) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let at = |x_nm| Point { x_nm, y_nm: 0 };
        let half = (500_000, 300_000);
        let pads = vec![
            land(3, PadShape::Rectangle, at(800_000), half, &[front]),
            land(9, PadShape::Oval, at(-5 * MM), half, &[front]),
            land(2, PadShape::Rectangle, at(400_000), half, &[back]),
            land(1, PadShape::RoundedRectangle, at(0), half, &[front, back]),
            land(7, PadShape::Circle, at(-700_000), (300_000, 300_000), &[front, front]),
        ];
        let contacts = PadContacts::new(pads);
        let held = |layer, end| contacts.holding(layer, 200_000, end).map(|land| land.key.0.as_str()).collect::<Vec<_>>();
        assert_eq!(held(front, at(400_000)), ["footprint-3", "footprint-1"]);
        assert_eq!(held(back, at(400_000)), ["footprint-2", "footprint-1"]);
        assert_eq!(held(front, at(-450_000)), ["footprint-1", "footprint-7"]);
        assert_eq!(held(front, at(-3 * MM)), [""; 0]);
        // The end's round cap exactly reaches the far pad's edge, and stops 1 um short of it.
        assert_eq!(held(front, at(-5 * MM + 600_000)), ["footprint-9"]);
        assert_eq!(held(front, at(-5 * MM + 601_000)), [""; 0]);
    }

    /// On a board large enough for the packed tree, every probe gives exactly the pads of an
    /// exhaustive scan, in the same order: on pads, between them, tangent to them and off the board.
    #[test]
    fn indexed_contact_matches_an_exhaustive_scan() {
        let (front, back) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let pads = grid(front, back);
        let contacts = PadContacts::new(grid(front, back));
        let (mut probes, mut held) = (0, 0);
        for step in 0..1_500i64 {
            // A fixed walk over the grid and its surroundings.
            let end = Point { x_nm: (step * 733_000) % (52 * MM) - 2 * MM, y_nm: (step * 1_291_000) % (52 * MM) - 2 * MM };
            for (layer, width_nm) in [(front, 150_000), (back, 400_000), (front, 2_600_000)] {
                let expected = scanned(&pads, layer, width_nm, end);
                let found: Vec<_> = contacts.holding(layer, width_nm, end).map(|land| land.key.clone()).collect();
                assert_eq!(found, expected, "{end:?} width {width_nm}");
                probes += 1;
                held += usize::from(expected.len() > 1);
            }
        }
        assert!(held > 100, "only {held} of {probes} probes lay on several pads");
    }
}
