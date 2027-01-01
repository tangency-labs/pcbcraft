//! The direction of a quarter turn as seen on the schematic, shared by the rotate commands and
//! the editor's R and Shift+R.

use super::PinOrientation;
use crate::buses::Direction;
use serde_json::Value;

/// A quarter turn on screen, where positive y points down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QuarterTurn {
    #[default]
    Counterclockwise,
    Clockwise,
}

impl QuarterTurn {
    /// The direction the optional `clockwise` command parameter asks for: counterclockwise when
    /// it is absent or false.
    pub(crate) fn from_params(params: &Value) -> Self {
        if params["clockwise"].as_bool() == Some(true) { Self::Clockwise } else { Self::Counterclockwise }
    }

    /// How many counterclockwise quarter turns reach the same pose.
    const fn steps(self) -> u8 {
        match self {
            Self::Counterclockwise => 1,
            Self::Clockwise => 3,
        }
    }

    /// `turns` counterclockwise quarter turns after this one, in `0..4`.
    pub const fn turns(self, turns: u8) -> u8 {
        (turns % 4 + self.steps()) % 4
    }

    /// The counterclockwise angle `degrees` after this turn, in `0..360`.
    pub const fn degrees(self, degrees: u16) -> u16 {
        (degrees % 360 + 90 * self.steps() as u16) % 360
    }

    /// The facing of a hierarchical label after this turn.
    pub fn facing(self, facing: PinOrientation) -> PinOrientation {
        (0..self.steps()).fold(facing, |facing, _| crate::hierarchy::turned_orientation(facing))
    }

    /// The direction of a bus entry after this turn.
    pub fn bus(self, direction: Direction) -> Direction {
        (0..self.steps()).fold(direction, |direction, _| direction.rotated())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clockwise undoes counterclockwise for every kind of pose, and an absent flag keeps the
    /// original direction.
    #[test]
    fn the_two_directions_are_inverse() {
        let (ccw, cw) = (QuarterTurn::Counterclockwise, QuarterTurn::Clockwise);
        for turns in 0..4 {
            assert_eq!(cw.turns(ccw.turns(turns)), turns);
            assert_eq!(cw.degrees(ccw.degrees(u16::from(turns) * 90)), u16::from(turns) * 90);
        }
        assert_eq!((ccw.turns(0), cw.turns(0), ccw.degrees(0), cw.degrees(0)), (1, 3, 90, 270));
        use PinOrientation::{Down, Left, Right, Up};
        assert_eq!([Right, Up, Left, Down].map(|facing| cw.facing(facing)), [Down, Right, Up, Left]);
        for direction in [Direction::UpRight, Direction::DownRight, Direction::DownLeft, Direction::UpLeft] {
            assert_eq!(cw.bus(ccw.bus(direction)), direction);
        }
        assert_eq!(cw.bus(Direction::UpRight), Direction::DownRight);
        assert_eq!(QuarterTurn::from_params(&serde_json::json!({})), ccw);
        assert_eq!(QuarterTurn::from_params(&serde_json::json!({"clockwise":true})), cw);
    }
}
