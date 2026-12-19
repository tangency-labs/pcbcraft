//! Convert closed line and circular-arc paths to analytic bulge segments for planar intersection.
use super::{Loop2, TOLERANCE_MM, Vec2};
use cavalier_contours::polyline::{PlineSelfIntersectOptions, PlineSource, PlineSourceMut, Polyline};
use solidcore_record::Seg2;
use std::f64::consts::{PI, TAU};

pub(super) const MAX_LOOP_SEGMENTS: usize = 2_048;
const INPUT_JOIN_MM: f64 = TOLERANCE_MM * 0.01;

pub(super) fn to_polyline(lp: &Loop2) -> Option<Polyline> {
    if lp.segs.len() > MAX_LOOP_SEGMENTS {
        return None;
    }
    let mut pline = Polyline::new_closed();
    let mut joins = Vec::with_capacity(lp.segs.len());
    for segment in &lp.segs {
        match *segment {
            Seg2::Line { a, b } => {
                joins.push((a, b));
                pline.add(a.x, a.y, 0.0);
            }
            Seg2::Arc { center, radius, start, sweep } if radius.is_finite() && radius > 0.0 && sweep.abs() <= TAU && sweep != 0.0 => {
                let at = |angle: f64| center + Vec2::new(angle.cos(), angle.sin()) * radius;
                joins.push((at(start), at(start + sweep)));
                // Full circles have coincident endpoints. Four quarter arcs also avoid
                // depending on the numerical classification of adjacent semicircles.
                let count = (sweep.abs() / (PI / 2.0)).ceil() as usize;
                let span = sweep / count as f64;
                for i in 0..count {
                    let point = at(start + span * i as f64);
                    pline.add(point.x, point.y, (span / 4.0).tan());
                }
            }
            _ => return None,
        }
    }
    if !joins.iter().zip(joins.iter().cycle().skip(1)).all(|((_, end), (start, _))| distance(*end, *start) <= INPUT_JOIN_MM)
        || !valid_segments(&pline)
    {
        return None;
    }
    Some(pline)
}

fn distance(a: Vec2, b: Vec2) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn valid_segments(pline: &Polyline) -> bool {
    (2..=MAX_LOOP_SEGMENTS).contains(&pline.vertex_count())
        && pline.iter_segments().all(|(a, b)| {
            a.x.is_finite()
                && a.y.is_finite()
                && a.bulge.abs() <= 1.0
                && (a.bulge == 0.0 || !a.bulge_is_zero())
                && (a.x - b.x).hypot(a.y - b.y) > TOLERANCE_MM
        })
}

pub(super) fn simple(pline: &Polyline) -> bool {
    let area = pline.area();
    let length = pline.path_length();
    valid_segments(pline)
        && length.is_finite()
        && area.is_finite()
        && area.abs() > length * TOLERANCE_MM
        && !pline.scan_for_self_intersect_opt(&PlineSelfIntersectOptions { pos_equal_eps: TOLERANCE_MM, ..Default::default() })
}
