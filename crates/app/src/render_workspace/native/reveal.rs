//! Find the shortest screen drag that keeps the projected parts clear of floating controls.
use super::{Bounds, Camera, Rect};

#[derive(Clone, Copy)]
struct Region {
    min: [f64; 2],
    max: [f64; 2],
}

impl Region {
    const PLANE: Self = Self { min: [f64::NEG_INFINITY; 2], max: [f64::INFINITY; 2] };

    /// For a fixed depth a point translates linearly with the camera drag. Constrain
    /// both axes to the drags that put this corner inside the canvas.
    fn constrain(&mut self, point: [f64; 2], scale: [f64; 2], canvas: Rect) {
        for i in 0..2 {
            self.min[i] = self.min[i].max((f64::from(canvas.min[i]) - point[i]) * scale[i]);
            self.max[i] = self.max[i].min((f64::from(canvas.max[i]) - point[i]) * scale[i]);
        }
    }

    /// A part overlaps a card when at least one corner reaches past each of its
    /// four edges. These are open intervals: touching an edge is allowed.
    fn include(&mut self, point: [f64; 2], scale: [f64; 2], card: Rect) {
        for i in 0..2 {
            self.min[i] = self.min[i].min((f64::from(card.min[i]) - point[i]) * scale[i]);
            self.max[i] = self.max[i].max((f64::from(card.max[i]) - point[i]) * scale[i]);
        }
    }

    fn nearest(self, mut obstacles: Vec<Self>) -> [f64; 2] {
        // An oversized group cannot fit. Keep its nearest edges in view without zooming.
        let fallback = std::array::from_fn(|i| 0.0_f64.clamp(self.min[i].min(self.max[i]), self.min[i].max(self.max[i])));
        if self.min[0] > self.max[0] || self.min[1] > self.max[1] {
            return fallback;
        }
        obstacles.retain(|r| (0..2).all(|i| r.min[i] < self.max[i] && r.max[i] > self.min[i]));
        if !obstacles.iter().any(|r| (0..2).all(|i| r.min[i] < fallback[i] && fallback[i] < r.max[i])) {
            return fallback;
        }
        // Between consecutive vertical edges the blocked y intervals don't change.
        // Test the closest x and the edges in distance order, merging intervals at each x.
        let mut xs = vec![fallback[0]];
        for r in &obstacles {
            xs.extend([r.min[0], r.max[0]].into_iter().filter(|&x| self.min[0] <= x && x <= self.max[0]));
        }
        xs.sort_unstable_by(|a, b| a.abs().total_cmp(&b.abs()).then(a.total_cmp(b)));
        xs.dedup();
        obstacles.sort_unstable_by(|a, b| a.min[1].total_cmp(&b.min[1]));
        let mut best = fallback;
        let mut distance = f64::INFINITY;
        for x in xs {
            if x * x >= distance {
                break;
            }
            let mut gap = |lo: f64, hi: f64| {
                if lo <= hi {
                    let y = 0.0_f64.clamp(lo, hi);
                    if x * x + y * y < distance {
                        distance = x * x + y * y;
                        best = [x, y];
                    }
                }
            };
            let mut start = self.min[1];
            for r in &obstacles {
                if r.min[0] < x && x < r.max[0] {
                    gap(start, r.min[1]);
                    start = start.max(r.max[1]);
                }
            }
            gap(start, self.max[1]);
        }
        best
    }
}

pub(super) fn pan_to_selection(camera: &mut Camera, canvas: Rect, cards: &[Rect], scene: &Bounds, boxes: &[Bounds]) {
    let (w, h) = (f64::from(canvas.width()), f64::from(canvas.height()));
    let radius = scene.diagonal().max(1.0);
    let mut shifted = *camera;
    shifted.pan(h, h, h);
    let cards: Vec<_> = cards.iter().map(|card| card.intersect(canvas)).filter(Rect::is_positive).collect();
    let mut allowed = Region::PLANE;
    let mut obstacles = Vec::new();
    for bounds in boxes {
        let first = obstacles.len();
        obstacles.resize(first + cards.len(), Region { min: Region::PLANE.max, max: Region::PLANE.min });
        for corner in super::super::components::corners(bounds) {
            let Some((x, y, _)) = camera.to_screen(corner, w, h, radius) else { continue };
            let Some((sx, sy, _)) = shifted.to_screen(corner, w, h, radius) else { continue };
            if sx <= x || sy <= y {
                continue;
            }
            let point = [f64::from(canvas.left()) + x, f64::from(canvas.top()) + y];
            let scale = [h / (sx - x), h / (sy - y)];
            allowed.constrain(point, scale, canvas);
            for (region, &card) in obstacles[first..].iter_mut().zip(&cards) {
                region.include(point, scale, card);
            }
        }
    }
    let [dx, dy] = allowed.nearest(obstacles);
    if dx.abs() > 0.001 || dy.abs() > 0.001 {
        camera.pan(dx, dy, h);
    }
}
