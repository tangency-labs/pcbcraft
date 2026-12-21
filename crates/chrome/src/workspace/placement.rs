//! Resolve floating panel placement once all visible cards have been measured.
use super::{FLOATING_GAP, Pos2, Rect, pos2};

/// Align nearby edges, then find the closest clear position without moving any other card.
/// If no space remains, keep the requested position within the canvas.
pub(super) fn floating_drop(canvas: Rect, card: Rect, obstacles: impl Iterator<Item = Rect>) -> Pos2 {
    let bounds = canvas.shrink(FLOATING_GAP);
    let size = card.size();
    let last = (bounds.max - size).max(bounds.min);
    let start = card.min.clamp(bounds.min, last);
    let others: Vec<_> = obstacles.filter(Rect::is_positive).collect();
    let mut xs = vec![bounds.left(), last.x, start.x];
    let mut ys = vec![bounds.top(), last.y, start.y];
    let mut delta = egui::vec2(f32::INFINITY, f32::INFINITY);
    let near = Rect::from_min_size(start, size).expand(2. * FLOATING_GAP);
    for other in &others {
        let around = other.expand(FLOATING_GAP);
        let x = [around.left() - size.x, around.right()];
        let y = [around.top() - size.y, around.bottom()];
        xs.extend(x);
        ys.extend(y);
        if near.intersects(*other) {
            for edge in [x[0], x[1], other.left(), other.right() - size.x] {
                if (edge - start.x).abs() < delta.x.abs() {
                    delta.x = edge - start.x;
                }
            }
            for edge in [y[0], y[1], other.top(), other.bottom() - size.y] {
                if (edge - start.y).abs() < delta.y.abs() {
                    delta.y = edge - start.y;
                }
            }
        }
    }
    let mut target = start;
    if delta.x.abs() <= FLOATING_GAP {
        target.x += delta.x;
    }
    if delta.y.abs() <= FLOATING_GAP {
        target.y += delta.y;
    }
    // The nearest clear origin lies on the requested axis, a canvas edge or a card boundary.
    xs.push(target.x);
    ys.push(target.y);
    let mut best = start;
    let mut distance = f32::INFINITY;
    for x in xs {
        for &y in &ys {
            let at = pos2(x, y);
            if at.x < bounds.left() || at.y < bounds.top() || at.x > last.x || at.y > last.y {
                continue;
            }
            let cost = at.distance_sq(target);
            let padded = Rect::from_min_size(at, size).expand(FLOATING_GAP - 0.5);
            if cost < distance && others.iter().all(|other| !padded.intersects(*other)) {
                best = at;
                distance = cost;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    /// Nearby edges align, occupied space is avoided, and saturated hosts keep the header reachable.
    #[test]
    fn floating_drops_snap_stack_and_stay_in_bounds() {
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(900., 700.));
        let card = |x, y| Rect::from_min_size(pos2(x, y), vec2(260., 150.));
        let first = card(320., 100.);
        let below = pos2(320., 262.);
        for dropped in [card(325., 270.), card(320., 165.)] {
            assert_eq!(floating_drop(canvas, dropped, [first].into_iter()), below);
        }
        assert_eq!(floating_drop(canvas, card(320., 311.), [first, card(320., 262.)].into_iter()), pos2(320., 424.));
        assert_eq!(floating_drop(canvas, card(990., 900.), [canvas].into_iter()), pos2(628., 538.));
    }
}
