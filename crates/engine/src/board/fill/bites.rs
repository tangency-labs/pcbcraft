//! Put back the copper that a minimum-width opening bites out beside an obstacle's corner.
//!
//! Where copper just under the minimum width passes the corner of an obstacle, with wider
//! copper on the other side of the corner, the eroded core breaks into two pieces only
//! micrometres apart. Growing them back gives two round ends that overlap in a wide neck and
//! meet in a cusp a few micrometres from the corner. The copper between the cusp and the corner
//! is lost, and what remains there are edges so short, or so close, that fabrication export
//! refuses them (#855). Such a bite lies in a notch of copper that stays, so putting the island's
//! own copper back narrows nothing and keeps every clearance.
use super::necks::{CLOSE_NM, CORNER_SINE, SHORT_NM, distance, travel};
use super::{Operation, Regions, clip};
use pcbcraft_geometry::planar::Edge;

/// The longest run of round ends, from where it leaves the island's boundary through the cusp
/// to where it returns, that can enclose a bite. A longer run leaves edges long enough to write.
const BITE_NM: f64 = 25_000.;
/// The most edges a run may have; more would be numerical remnants rather than round ends.
const RUN_EDGES: usize = 16;
/// How close a vertex of a lost piece must be to a cusp to count as touching it.
const TOUCH_NM: f64 = 10.;

/// A cusp between two round ends near the island's boundary, and the window around its run
/// that must hold the whole of the copper it lost.
struct Bite {
    cusp: [f64; 2],
    window: [f64; 4],
}

/// Whether `edge` is a round end the opening made: an arc of the opening's radius, or of one of
/// its retry radii, that bulges out of the copper.
fn rounded(edge: &Edge, radius: f64) -> bool {
    matches!(*edge, Edge::Arc { sweep_rad, radius_nm, .. } if sweep_rad > 0. && radius_nm <= radius + SHORT_NM && radius_nm >= radius - CLOSE_NM)
}

/// The width of the neck that two round ends leave where their circles overlap: the distance
/// between the circles' two crossings, or 0 when they do not cross twice.
fn overlap_width(a: &Edge, b: &Edge) -> f64 {
    let (Edge::Arc { center_nm: p, radius_nm: r, .. }, Edge::Arc { center_nm: q, radius_nm: s, .. }) = (*a, *b) else { return 0. };
    let apart = distance(p, q);
    if apart < SHORT_NM || apart >= r + s {
        return 0.;
    }
    let along = (apart * apart + r * r - s * s) / (2. * apart);
    2. * (r * r - along * along).max(0.).sqrt()
}

/// Put back the copper of `island` that `opened`, its opening at `radius_nm`, lost in bites, and
/// return the result. A bite is lost copper beside a cusp where two round ends meet, whose run
/// of round ends returns to the island's boundary within [`BITE_NM`], where the ends overlap in
/// a neck at least `narrowest_nm` wide. A narrower neck is left for [`super::necks::cut_apart`]
/// to cut. Lost copper is put back only where it lies wholly inside the window around its run,
/// so a neck elsewhere, a removed sliver or a strip that only passes by stays removed.
///
/// Islands without such a cusp cost one pass over the opened boundary. Otherwise the island is
/// clipped to the windows, the opened copper is subtracted, and the bites are united with it:
/// three Boolean operations that involve the whole island, however many bites it has. A boundary that
/// cannot be read, or a Boolean operation the kernel refuses, leaves `opened` unchanged; the
/// fabrication check still reports what cannot be written.
pub(super) fn restore(opened: Regions, island: &Regions, radius_nm: i64, narrowest_nm: i64) -> Regions {
    let bites = bites(&opened, radius_nm as f64, narrowest_nm as f64);
    if bites.is_empty() {
        return opened;
    }
    restored(&opened, island, &bites).unwrap_or(opened)
}

/// Unite `opened` with the lost copper of `island` that [`restore`] accepts for these bites, or
/// `None` when there is none or the kernel refuses a step.
fn restored(opened: &Regions, island: &Regions, bites: &[Bite]) -> Option<Regions> {
    let windows: Vec<_> = bites
        .iter()
        .filter_map(|bite| {
            let [x0, y0, x1, y1] = bite.window;
            let [x0, y0, x1, y1] = [x0.floor() as i64, y0.floor() as i64, x1.ceil() as i64, y1.ceil() as i64];
            Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).ok()
        })
        .collect();
    let windows = Regions::union_all(&windows).ok()?;
    let near = clip(island, &windows, Operation::Intersection).ok()?;
    let lost = clip(&near, opened, Operation::Difference).ok()?;
    let pieces: Vec<_> = lost.islands().filter(|piece| bites.iter().any(|bite| holds(bite, piece))).collect();
    if pieces.is_empty() {
        return None;
    }
    clip(opened, &Regions::union_all(&pieces).ok()?, Operation::Union).ok()
}

/// Whether `piece` of lost copper is the whole bite at this cusp: no larger than [`BITE_NM`],
/// inside the window without reaching its edge, and with a vertex at the cusp.
fn holds(bite: &Bite, piece: &Regions) -> bool {
    let Some([x0, y0, x1, y1]) = piece.bounds_nm() else { return false };
    let [wx0, wy0, wx1, wy1] = bite.window;
    if (x1 - x0).max(y1 - y0) > BITE_NM || x0 <= wx0 + 1. || y0 <= wy0 + 1. || x1 >= wx1 - 1. || y1 >= wy1 - 1. {
        return false;
    }
    let Ok(boundaries) = piece.boundaries() else { return false };
    boundaries.iter().flat_map(|boundary| std::iter::once(&boundary.outer).chain(&boundary.holes)).flatten().any(|edge| {
        let (Edge::Line { start_nm } | Edge::Arc { start_nm, .. }) = *edge;
        distance(start_nm, bite.cusp) <= TOUCH_NM
    })
}

/// Find the cusps of `opened` that may enclose a bite: two round ends meeting in a turn away
/// from the copper, with a neck at least `narrowest` wide, whose run of round ends is at most
/// [`BITE_NM`] long and [`RUN_EDGES`] edges. Each window spans the run and reaches twice its
/// length plus 1 µm beyond, enough for the obstacle's corner between the run's ends.
fn bites(opened: &Regions, radius: f64, narrowest: f64) -> Vec<Bite> {
    let Ok(boundaries) = opened.boundaries() else { return Vec::new() };
    let mut bites = Vec::new();
    for edges in boundaries.iter().flat_map(|boundary| std::iter::once(&boundary.outer).chain(&boundary.holes)) {
        let n = edges.len();
        let round: Vec<_> = edges.iter().map(|edge| rounded(edge, radius)).collect();
        if n < 3 || round.iter().all(|&r| r) {
            continue;
        }
        let start = |index: usize| match edges[index % n] {
            Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
        };
        let piece = |index: usize| travel(&edges[index], start(index + 1));
        for k in (0..n).filter(|&k| round[k] && round[(k + 1) % n]) {
            let next = (k + 1) % n;
            let ([x, y], [u, v]) = (piece(k).2[1], piece(next).2[0]);
            if x * v - y * u >= -CORNER_SINE || overlap_width(&edges[k], &edges[next]) < narrowest {
                continue;
            }
            let (mut points, mut length, mut count) = (vec![start(next)], 0., 0);
            let mut back = k;
            while round[back] && count < RUN_EDGES && length <= BITE_NM {
                length += piece(back).1;
                points.push(start(back));
                (back, count) = ((back + n - 1) % n, count + 1);
            }
            let mut ahead = next;
            while round[ahead] && count < RUN_EDGES && length <= BITE_NM {
                length += piece(ahead).1;
                points.push(start(ahead + 1));
                (ahead, count) = ((ahead + 1) % n, count + 1);
            }
            if round[back] || round[ahead] || length > BITE_NM {
                continue;
            }
            let reach = 2. * length + 1_000.;
            let window = points.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |[x0, y0, x1, y1], &[x, y]| {
                [x0.min(x - reach), y0.min(y - reach), x1.max(x + reach), y1.max(y + reach)]
            });
            bites.push(Bite { cusp: start(next), window });
        }
    }
    bites
}
