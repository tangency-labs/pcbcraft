//! Read-only section planes through board/1 display meshes.

use pcbcraft_geometry::{ErrorCode, GeometryError, Result, substrate::BoardMesh};

/// The largest tilt of a section plane, in degrees either way.
pub const MAX_TILT_DEG: f64 = 89.0;

/// The board/1 axis a section plane is normal to before any tilt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}

/// Which side of a section plane stays visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// The side the plane's normal points to.
    Positive,
    /// The other side.
    Negative,
}

/// A section plane in the board/1 frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    axis: Axis,
    offset_nm: i64,
    tilt_deg: f64,
    keep: Keep,
}

impl Plane {
    /// A plane normal to `axis` through the point `offset_nm` along it, turned by `tilt_deg`
    /// about the next axis (X about Y, Y about Z, Z about X). A tilt outside ±89° or not a
    /// number is refused, because the plane would lie almost along its own axis.
    pub fn new(axis: Axis, offset_nm: i64, tilt_deg: f64, keep: Keep) -> Result<Self> {
        if !tilt_deg.is_finite() || tilt_deg.abs() > MAX_TILT_DEG {
            return Err(GeometryError::new(ErrorCode::InvalidParams, format!("Section tilt must be within ±{MAX_TILT_DEG} degrees.")));
        }
        Ok(Self { axis, offset_nm, tilt_deg, keep })
    }

    /// The axis the plane is normal to before the tilt.
    pub fn axis(&self) -> Axis {
        self.axis
    }

    /// The position along the axis where the plane crosses it.
    pub fn offset_nm(&self) -> i64 {
        self.offset_nm
    }

    /// The tilt in degrees.
    pub fn tilt_deg(&self) -> f64 {
        self.tilt_deg
    }

    /// The side that stays visible.
    pub fn keep(&self) -> Keep {
        self.keep
    }

    /// The unit normal after the tilt.
    pub fn normal(&self) -> [f64; 3] {
        let (sin, cos) = self.tilt_deg.to_radians().sin_cos();
        match self.axis {
            Axis::X => [cos, 0.0, -sin],
            Axis::Y => [-sin, cos, 0.0],
            Axis::Z => [0.0, -sin, cos],
        }
    }

    /// The signed distance of a point from the plane in nanometres, positive on the normal's
    /// side.
    pub fn distance_nm(&self, point_nm: [f64; 3]) -> f64 {
        let mut origin = [0.0; 3];
        origin[self.axis as usize] = self.offset_nm as f64;
        let normal = self.normal();
        // Cancellation can leave a residual even for an exactly coplanar point
        // (e.g. sin and cos at 45 degrees differ by one ulp). Scale the error
        // allowance with the dot-product terms, not a fixed spatial tolerance.
        let terms = [0, 1, 2].map(|i| normal[i] * (point_nm[i] - origin[i]));
        let distance = terms.into_iter().sum::<f64>();
        let roundoff = 8.0 * f64::EPSILON * terms.map(f64::abs).into_iter().sum::<f64>();
        if distance.abs() <= roundoff { 0.0 } else { distance }
    }

    /// Whether a point lies on the kept side; points on the plane are kept.
    pub fn keeps(&self, point_nm: [f64; 3]) -> bool {
        let distance = self.distance_nm(point_nm);
        match self.keep {
            Keep::Positive => distance >= 0.0,
            Keep::Negative => distance <= 0.0,
        }
    }
}

/// Intersect one body's display mesh with a plane, returning unordered board/1 segments
/// in nanometres. Call once per body to retain the caller's occurrence identity. Coplanar
/// faces are ignored; an edge lying on the plane can occur in both adjacent triangles.
pub fn segments(mesh: &BoardMesh, plane: &Plane) -> Vec<[[f64; 3]; 2]> {
    mesh.triangles
        .iter()
        .filter_map(|triangle| {
            let [Some(a), Some(b), Some(c)] = triangle.map(|i| mesh.positions_nm.get(i as usize).map(|p| p.map(|v| v as f64))) else {
                return None;
            };
            crossing(plane, [a, b, c])
        })
        .collect()
}

/// The segment where a plane crosses a triangle, if it crosses it along a line.
fn crossing(plane: &Plane, corners: [[f64; 3]; 3]) -> Option<[[f64; 3]; 2]> {
    let distances = corners.map(|corner| plane.distance_nm(corner));
    if distances.iter().all(|d| *d > 0.0) || distances.iter().all(|d| *d < 0.0) || distances.iter().all(|d| *d == 0.0) {
        return None;
    }
    let mut points = [[0.0; 3]; 3];
    let mut count = 0;
    for (i, (p, dp)) in corners.into_iter().zip(distances).enumerate() {
        let (q, dq) = (corners[(i + 1) % 3], distances[(i + 1) % 3]);
        if dp == 0.0 {
            points[count] = p;
            count += 1;
        } else if (dp < 0.0) != (dq < 0.0) && dq != 0.0 {
            let t = dp / (dp - dq);
            points[count] = [0, 1, 2].map(|k| p[k] + t * (q[k] - p[k]));
            count += 1;
        }
    }
    match &points[..count] {
        [first, second, ..] if first != second => Some([*first, *second]),
        _ => None,
    }
}
