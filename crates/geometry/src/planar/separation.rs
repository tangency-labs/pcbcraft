//! Splitting a face into parts that a local operation can handle one at a time.

use super::{Region2, Regions, Vec2, arrangement, bounds, oriented_loop};
use crate::Result;
use pcbcraft_units::NM_PER_MM;
use solidcore_record::{Loop2, Seg2};

/// Longest boundary piece, in millimetres, that gets one envelope. Short pieces keep a long
/// diagonal edge from being near everything in its box.
const PIECE_MM: f64 = 1.;
/// Most envelopes one split looks at. A larger face stays in one part.
const MAX_PIECES: usize = 1 << 18;

impl Regions {
    /// Split a single face into its outer boundary and groups of holes that lie more than
    /// `reach_nm` from it and from each other.
    ///
    /// The first value is the face with only the holes near its outer boundary, directly or
    /// through other holes. Each further value is one group as material: subtracting them all
    /// gives the face back. An operation that looks at most `reach_nm` away gives the same
    /// result on these parts as on the whole face. Distances are measured between boxes, so
    /// holes a little farther apart can share a group. Groups keep the order of their first hole.
    ///
    /// A value that is not one face, or that has too many boundary pieces, is returned whole.
    ///
    /// # Errors
    /// Returns the kernel's refusal of a hole whose direction it cannot tell.
    pub fn separate_holes(&self, reach_nm: i64) -> Result<(Self, Vec<Self>)> {
        let whole = || (self.clone(), Vec::new());
        let [region] = self.regions.as_slice() else { return Ok(whole()) };
        let mut pieces = Vec::new();
        for (index, boundary) in region.loops().enumerate() {
            for segment in &boundary.segs {
                // Counted before any envelope is made, so a huge face costs no memory here.
                let count = piece_count(segment);
                if count > MAX_PIECES - pieces.len() {
                    return Ok(whole());
                }
                pieces.extend((0..count).map(|piece| (index, piece_bounds(segment, piece, count))));
            }
        }
        let reach = reach_nm as f64 / NM_PER_MM as f64;
        let Some(index) = arrangement::make_index(pieces.iter().map(|(_, piece)| *piece)) else { return Ok(whole()) };
        let mut groups = Groups((0..=region.holes.len()).collect());
        for &(boundary, [x0, y0, x1, y1]) in &pieces {
            for other in index.query(x0 - reach, y0 - reach, x1 + reach, y1 + reach) {
                groups.join(boundary, pieces[other].0);
            }
        }
        let mut near_outer = Vec::new();
        let mut apart = std::collections::BTreeMap::<usize, Vec<Region2>>::new();
        for (hole, boundary) in region.holes.iter().enumerate() {
            match groups.first(hole + 1) {
                0 => near_outer.push(boundary.clone()),
                first => {
                    let Some(outer) = oriented_loop(boundary, true)? else { return Ok(whole()) };
                    apart.entry(first).or_default().push(Region2 { outer, holes: Vec::new() });
                }
            }
        }
        if apart.is_empty() {
            return Ok(whole());
        }
        let face = super::checked_assembled(vec![Region2 { outer: region.outer.clone(), holes: near_outer }])?;
        let apart = apart.into_values().map(super::checked_assembled).collect::<Result<_>>()?;
        Ok((Self { assembled: self.assembled, ..face }, apart))
    }

    /// Whether this is a single face without holes whose boundary never turns inward. Growing
    /// such a face and shrinking it back by the same distance changes nothing. A boundary with
    /// a free-form curve is never reported as convex.
    pub fn is_convex(&self) -> bool {
        let [Region2 { outer, holes }] = self.regions.as_slice() else { return false };
        holes.is_empty() && turns_one_way(outer)
    }
}

/// Connected parts, each named by its lowest member.
struct Groups(Vec<usize>);

impl Groups {
    /// The lowest member connected to `at`.
    fn first(&mut self, mut at: usize) -> usize {
        while self.0[at] != at {
            self.0[at] = self.0[self.0[at]];
            at = self.0[at];
        }
        at
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.first(a), self.first(b));
        self.0[a.max(b)] = a.min(b);
    }
}

/// How many pieces of at most [`PIECE_MM`] a segment is cut into. A free-form curve is one piece.
fn piece_count(segment: &Seg2) -> usize {
    let length = match *segment {
        Seg2::Line { a, b } => (b.x - a.x).hypot(b.y - a.y),
        Seg2::Arc { radius, sweep, .. } => radius * sweep.abs(),
        _ => 0.,
    };
    (length / PIECE_MM).ceil().max(1.) as usize
}

/// The envelope of piece `index` of the `count` equal pieces of a segment.
fn piece_bounds(segment: &Seg2, index: usize, count: usize) -> bounds::Bounds {
    match *segment {
        Seg2::Line { a, b } => {
            let at = |index: usize| a + (b - a) * (index as f64 / count as f64);
            bounds::points(&[at(index), at(index + 1)])
        }
        Seg2::Arc { center, radius, start, sweep } => {
            let span = sweep / count as f64;
            bounds::segment(&Seg2::Arc { center, radius, start: start + span * index as f64, sweep: span })
        }
        _ => bounds::segment(segment),
    }
}

/// Whether a closed boundary of lines and arcs turns to the left, or not at all, everywhere.
fn turns_one_way(boundary: &Loop2) -> bool {
    /// Sine of the largest turn to the right that counts as straight on.
    const STRAIGHT: f64 = 1e-9;
    let mut directions = Vec::with_capacity(boundary.segs.len());
    for segment in &boundary.segs {
        directions.push(match *segment {
            Seg2::Line { a, b } => {
                let length = (b.x - a.x).hypot(b.y - a.y);
                let along = Vec2::new((b.x - a.x) / length, (b.y - a.y) / length);
                (along, along)
            }
            Seg2::Arc { start, sweep, .. } if sweep > 0. => {
                let along = |angle: f64| Vec2::new(-angle.sin(), angle.cos());
                (along(start), along(start + sweep))
            }
            _ => return false,
        });
    }
    let next = directions.iter().cycle().skip(1);
    directions.iter().zip(next).all(|((_, end), (start, _))| {
        let (turn, along) = (end.x * start.y - end.y * start.x, end.x * start.x + end.y * start.y);
        turn > STRAIGHT || (turn >= -STRAIGHT && along > 0.)
    })
}

#[cfg(test)]
mod tests {
    use super::super::Operation;
    use super::*;

    /// A 10 mm square with a pair of holes 0.1 mm apart, a lone hole, and one by the edge.
    fn plate() -> Regions {
        let square = Regions::polygon(&[[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]]).unwrap();
        let holes = [[3_000_000, 5_000_000], [4_100_000, 5_000_000], [7_000_000, 7_000_000], [600_000, 600_000]];
        holes.iter().fold(square, |plate, &at| plate.boolean(&Regions::circle(at, 1_000_000).unwrap(), Operation::Difference).unwrap())
    }

    /// Holes within reach of each other stay together, a hole by the edge stays in the face,
    /// and subtracting the groups restores the whole.
    #[test]
    fn near_holes_stay_together_and_the_parts_add_up() {
        let plate = plate();
        let (face, groups) = plate.separate_holes(150_000).unwrap();
        assert_eq!(face.regions[0].holes.len(), 1);
        let mut sizes: Vec<_> = groups.iter().map(Regions::region_count).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, [1, 2]);
        let restored = face.subtract_independent_enclosed(&groups).unwrap().unwrap();
        assert!((restored.area().unwrap().value_nm2 - plate.area().unwrap().value_nm2).abs() < 1.);
        assert_eq!(plate.separate_holes(50_000).unwrap().1.len(), 4, "a shorter reach separates them all");
        let (same, none) = plate.separate_holes(10_000_000).unwrap();
        assert!(same == plate && none.is_empty());
    }

    /// A face with a longer boundary than one split looks at stays in one part.
    #[test]
    fn a_face_with_too_many_pieces_is_returned_whole() {
        const SIDE: i64 = 100_000_000_000;
        let square = Regions::polygon(&[[0, 0], [SIDE, 0], [SIDE, SIDE], [0, SIDE]]).unwrap();
        let plate = square.boolean(&Regions::circle([SIDE / 2, SIDE / 2], 1_000_000).unwrap(), Operation::Difference).unwrap();
        let (same, none) = plate.separate_holes(50_000).unwrap();
        assert!(same == plate && none.is_empty());
    }

    /// Discs, stadiums and rectangles are convex; a notch, a hole or two faces are not.
    #[test]
    fn convexity_follows_the_boundary() {
        let disc = Regions::circle([0, 0], 1_000_000).unwrap();
        let stadium = Regions::rounded_core(&[[0, 0], [2_000_000, 0]], 100_000.).unwrap();
        let square = Regions::polygon(&[[0, 0], [1_000_000, 0], [1_000_000, 1_000_000], [0, 1_000_000]]).unwrap();
        let star = Regions::polygon(&[[0, 0], [1_000_000, 0], [500_000, 200_000], [0, 1_000_000]]).unwrap();
        assert!(disc.is_convex() && stadium.is_convex() && square.is_convex());
        let far = Regions::circle([9_000_000, 0], 1_000_000).unwrap();
        let ring = disc.boolean(&Regions::circle([0, 0], 500_000).unwrap(), Operation::Difference).unwrap();
        for shape in [star, ring, disc.boolean(&far, Operation::Union).unwrap()] {
            assert!(!shape.is_convex(), "{shape:?}");
        }
    }
}
