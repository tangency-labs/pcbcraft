//! Read-only section planes through a scene: which bodies a plane cuts and the cut edges,
//! computed from the same tessellated bodies the view draws. Nothing in the project changes.

use crate::{
    Error,
    scene::{BodyKind, Scene},
};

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
    pub fn new(axis: Axis, offset_nm: i64, tilt_deg: f64, keep: Keep) -> Result<Self, Error> {
        if !tilt_deg.is_finite() || tilt_deg.abs() > MAX_TILT_DEG {
            return Err(Error::InvalidTilt(tilt_deg));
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
        (0..3).map(|i| normal[i] * (point_nm[i] - origin[i])).sum()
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

/// One body the plane passes through, and the edges of its cut.
#[derive(Clone, Debug, PartialEq)]
pub struct Cut {
    /// The body's index in [`Scene::bodies`].
    pub body: usize,
    /// The body's name.
    pub name: String,
    /// What the body stands for.
    pub kind: BodyKind,
    /// Line segments where the plane crosses the body's faces, in board/1 nanometres.
    pub segments: Vec<[[f64; 3]; 2]>,
}

/// The bodies a plane cuts, in drawing order. A face lying in the plane is not a cut.
pub fn section(scene: &Scene, plane: &Plane) -> Vec<Cut> {
    scene
        .bodies()
        .iter()
        .enumerate()
        .filter_map(|(index, body)| {
            let positions = &body.mesh.positions_nm;
            let segments: Vec<_> = body
                .mesh
                .triangles
                .iter()
                .filter_map(|triangle| {
                    let [Some(a), Some(b), Some(c)] = triangle.map(|i| positions.get(i as usize).map(|p| p.map(|v| v as f64))) else {
                        return None;
                    };
                    crossing(plane, [a, b, c])
                })
                .collect();
            (!segments.is_empty()).then(|| Cut { body: index, name: body.name.clone(), kind: body.kind, segments })
        })
        .collect()
}

/// The segment where a plane crosses a triangle, if it crosses it along a line.
fn crossing(plane: &Plane, corners: [[f64; 3]; 3]) -> Option<[[f64; 3]; 2]> {
    let distances = corners.map(|corner| plane.distance_nm(corner));
    if distances.iter().all(|d| *d > 0.0) || distances.iter().all(|d| *d < 0.0) || distances.iter().all(|d| *d == 0.0) {
        return None;
    }
    let mut points: Vec<[f64; 3]> = Vec::with_capacity(3);
    for (i, (p, dp)) in corners.into_iter().zip(distances).enumerate() {
        let (q, dq) = (corners[(i + 1) % 3], distances[(i + 1) % 3]);
        if dp == 0.0 {
            points.push(p);
        } else if (dp < 0.0) != (dq < 0.0) && dq != 0.0 {
            let t = dp / (dp - dq);
            points.push([0, 1, 2].map(|k| p[k] + t * (q[k] - p[k])));
        }
    }
    match points.as_slice() {
        [first, second, ..] if first != second => Some([*first, *second]),
        _ => None,
    }
}
