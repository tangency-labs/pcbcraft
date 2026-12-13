//! Circular pad arrays for the footprint editor and live MCP.
use super::*;

/// The order in which copies follow each other around the circle, as seen on the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Turn {
    Clockwise,
    Counterclockwise,
}

/// The circle a group of pads is repeated on. Angles are counterclockwise from +X, as pad angles
/// are. The selected pads become the first copy, with the first of them at `start_degrees`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Circle {
    pub center: Point,
    pub radius_nm: i64,
    /// Copies on the circle, including the selected pads.
    pub count: u16,
    pub start_degrees: u16,
    pub direction: Turn,
    /// Turn each copy with its place on the circle. Pads store whole degrees, so a copy turns by
    /// the nearest one while its position stays exact.
    pub rotate: bool,
}

impl Circle {
    /// Refuse a circle that has no size, no copies or a start angle outside one turn.
    fn check(&self) -> Result<(), String> {
        if self.count < 2 {
            return Err("A circular array needs at least two copies, including the original.".into());
        }
        if self.start_degrees >= 360 {
            return Err("The start angle must be 0 to 359 degrees.".into());
        }
        // Twice the largest pad offset covers every circle whose pads fit in a footprint.
        if !(1..=2 * footprint::MAX_OFFSET_NM).contains(&self.radius_nm) {
            return Err("The radius must be positive and fit in the footprint.".into());
        }
        Ok(())
    }

    /// The angle of one copy in `count`ths of a degree, which is exact for every count.
    fn angle(&self, copy: u16) -> i64 {
        let step = 360 * i64::from(copy);
        let step = if self.direction == Turn::Clockwise { -step } else { step };
        (i64::from(self.start_degrees) * i64::from(self.count) + step).rem_euclid(360 * i64::from(self.count))
    }

    /// Where the first pad of one copy goes, rounded once to whole nanometres. Quarter turns and
    /// half-radius coordinates are exact.
    fn position(&self, copy: u16) -> Result<Point, String> {
        let (angle, count) = (self.angle(copy), i64::from(self.count));
        let radius = self.radius_nm;
        let half = radius / 2 + radius % 2;
        // Twelfths of a turn, when the angle is one.
        let (x, y) = match (angle % (30 * count) == 0).then_some(angle / (30 * count)) {
            Some(0) => (radius, 0),
            Some(3) => (0, radius),
            Some(6) => (-radius, 0),
            Some(9) => (0, -radius),
            twelfth => {
                let (sin, cos) = (angle as f64 / count as f64).to_radians().sin_cos();
                let along = |part: f64| (radius as f64 * part).round() as i64;
                let x = match twelfth {
                    Some(2 | 10) => half,
                    Some(4 | 8) => -half,
                    _ => along(cos),
                };
                let y = match twelfth {
                    Some(1 | 5) => half,
                    Some(7 | 11) => -half,
                    _ => along(sin),
                };
                (x, y)
            }
        };
        // Counterclockwise on the canvas, where Y grows downward.
        Ok(Point {
            x_nm: self.center.x_nm.checked_add(x).ok_or("X coordinate overflow.")?,
            y_nm: self.center.y_nm.checked_sub(y).ok_or("Y coordinate overflow.")?,
        })
    }

    /// How far one copy turns from the first, counterclockwise in whole degrees.
    fn turn(&self, copy: u16) -> u16 {
        if !self.rotate {
            return 0;
        }
        let count = i64::from(self.count);
        let turned = self.angle(copy) - self.angle(0);
        ((2 * turned + count).div_euclid(2 * count)).rem_euclid(360) as u16
    }
}

/// Move the selected pads to the start of the circle and add the other copies in order, each with
/// the next free pad numbers. Refuses anything but pads. `item` is a candidate, so a refusal
/// leaves the document as it was.
pub(super) fn apply(item: &mut Item, objects: &[u64], circle: Circle, cursor: &mut u64) -> Result<(), String> {
    circle.check()?;
    let pads = operations::selected(item, objects)?
        .into_iter()
        .map(|primitive| match primitive {
            Primitive::Pad { pad } => Ok(pad),
            _ => Err("Select only pads for a circular array.".to_owned()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let limit = item.reachable_max_objects();
    if item.objects.len().saturating_add(usize::from(circle.count - 1).saturating_mul(pads.len())) > limit {
        return Err(format!("Array exceeds the definition's {limit} primitive limit."));
    }
    let anchor = pads[0].center;
    let place = |copy: u16| -> Result<Vec<Primitive>, String> {
        let at = circle.position(copy)?;
        let offset = Point {
            x_nm: at.x_nm.checked_sub(anchor.x_nm).ok_or("X coordinate overflow.")?,
            y_nm: at.y_nm.checked_sub(anchor.y_nm).ok_or("Y coordinate overflow.")?,
        };
        pads.iter().map(|pad| Primitive::Pad { pad: turned(pad, anchor, circle.turn(copy)) }.translated(offset)).collect()
    };
    for (&id, primitive) in objects.iter().zip(place(0)?) {
        item.objects.insert(id, primitive);
    }
    for copy in 1..circle.count {
        operations::paste(item, &place(copy)?, Point { x_nm: 0, y_nm: 0 }, cursor)?;
    }
    Ok(())
}

/// One pad turned counterclockwise by whole degrees around `pivot`, with every land and slot.
fn turned(pad: &footprint::RectPad, pivot: Point, degrees: u16) -> footprint::RectPad {
    let mut pad = pad.clone();
    if degrees == 0 {
        return pad;
    }
    let from_pivot = turned_vector(Point { x_nm: pad.center.x_nm - pivot.x_nm, y_nm: pad.center.y_nm - pivot.y_nm }, degrees);
    pad.center = Point { x_nm: pivot.x_nm + from_pivot.x_nm, y_nm: pivot.y_nm + from_pivot.y_nm };
    pad.rotation = (pad.rotation + degrees) % 360;
    pad.plated_slot = pad.plated_slot.map(|slot| slot.turned(degrees));
    if let Some(land) = &mut pad.opposite_copper {
        land.rotation = (land.rotation + degrees) % 360;
    }
    for land in pad.pad_stack.iter_mut().flat_map(|stack| stack.lands_mut()) {
        land.offset = turned_vector(land.offset, degrees);
        land.geometry.rotation = (land.geometry.rotation + degrees) % 360;
    }
    pad
}

/// A vector turned counterclockwise on the canvas, where Y grows downward.
fn turned_vector(v: Point, degrees: u16) -> Point {
    let (sin, cos) = match degrees {
        90 => (1., 0.),
        180 => (0., -1.),
        270 => (-1., 0.),
        _ => f64::from(degrees).to_radians().sin_cos(),
    };
    let (x, y) = (v.x_nm as f64, v.y_nm as f64);
    Point { x_nm: (x * cos + y * sin).round() as i64, y_nm: (y * cos - x * sin).round() as i64 }
}

#[cfg(test)]
mod tests;
