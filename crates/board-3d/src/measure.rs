//! Read-only measurements between exact points of a scene, such as hole centres, reported in
//! nanometres and in millimetres with six decimals.

/// The straight distance between two points in the board/1 frame, in whole nanometres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Distance {
    /// The first point.
    pub from_nm: [i64; 3],
    /// The second point.
    pub to_nm: [i64; 3],
}

impl Distance {
    /// The distance from `from_nm` to `to_nm`.
    pub fn between(from_nm: [i64; 3], to_nm: [i64; 3]) -> Self {
        Self { from_nm, to_nm }
    }

    /// The change along X, Y and Z, from the first point to the second.
    pub fn delta_nm(&self) -> [i128; 3] {
        [0, 1, 2].map(|axis| i128::from(self.to_nm[axis]) - i128::from(self.from_nm[axis]))
    }

    /// The length in nanometres. The squared length is summed exactly, so a distance along one
    /// axis is the exact whole number of nanometres.
    pub fn nm(&self) -> f64 {
        let squared: i128 = self.delta_nm().iter().map(|delta| delta * delta).sum();
        (squared as f64).sqrt()
    }

    /// The length in millimetres with six decimals, as "20.000000 mm".
    pub fn mm_label(&self) -> String {
        mm_label(self.nm())
    }
}

/// A chained measurement through several points: each leg and the total.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    /// One distance for each pair of neighbouring points, in order.
    pub legs: Vec<Distance>,
}

impl Path {
    /// Measure through `points` in order. Fewer than two points give no legs and a zero total.
    pub fn through(points: &[[i64; 3]]) -> Self {
        Self { legs: points.windows(2).map(|pair| Distance::between(pair[0], pair[1])).collect() }
    }

    /// The sum of the legs in nanometres.
    pub fn total_nm(&self) -> f64 {
        self.legs.iter().map(Distance::nm).sum()
    }

    /// The total in millimetres with six decimals.
    pub fn total_mm_label(&self) -> String {
        mm_label(self.total_nm())
    }
}

/// A length in nanometres as millimetres with six decimals: `20_000_000.0` reads "20.000000 mm".
pub fn mm_label(nm: f64) -> String {
    format!("{:.6} mm", nm / 1_000_000.0)
}
