//! Typed SPICE analysis cards. Only validated numeric tokens are written to the deck.
pub use pcbcraft_engine::schematic::source::{VoltageSource, Wave};
use pcbcraft_engine::schematic::source::{number, scalar, validate_line};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// Linear samples or logarithmic samples grouped by decade or octave.
pub enum Scale {
    Linear,
    Decade,
    Octave,
}

impl Scale {
    /// Return the corresponding SPICE analysis-card token.
    fn keyword(self) -> &'static str {
        match self {
            Self::Linear => "lin",
            Self::Decade => "dec",
            Self::Octave => "oct",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Directive {
    OperatingPoint,
    Dc { start: f64, stop: f64, step: f64 },
    Ac { scale: Scale, points: u16, start: f64, stop: f64 },
    Transient { step: f64, stop: f64, start: f64, max_step: f64 },
}

impl Directive {
    /// Parse a single analysis card and validate its sample budget and ranges.
    pub fn parse(text: &str, source: &str) -> Result<Self, String> {
        validate_line(text)?;
        let values: Vec<_> = text.split_ascii_whitespace().collect();
        let card = values.first().ok_or("Enter an analysis directive.")?.to_ascii_lowercase();
        let directive = match (card.as_str(), &values[1..]) {
            (".op", []) => Self::OperatingPoint,
            (".dc", [name, start, stop, step]) if name.eq_ignore_ascii_case(source) => {
                Self::Dc { start: scalar(start)?, stop: scalar(stop)?, step: scalar(step)? }
            }
            (".dc", _) => return Err(format!("Use .dc {source} start stop step to sweep the schematic source.")),
            (".ac", [scale, points, start, stop]) => Self::Ac {
                scale: match scale.to_ascii_lowercase().as_str() {
                    "lin" => Scale::Linear,
                    "dec" => Scale::Decade,
                    "oct" => Scale::Octave,
                    _ => return Err("Use LIN, DEC or OCT for the AC spacing.".into()),
                },
                points: points.parse().map_err(|_| "The AC point count must be an integer.")?,
                start: scalar(start)?,
                stop: scalar(stop)?,
            },
            (".tran", [step, stop, optional @ ..]) if optional.len() <= 2 => {
                let step = scalar(step)?;
                let stop = scalar(stop)?;
                let start = optional.first().map_or(Ok(0.0), |value| scalar(value))?;
                let max_step = optional.get(1).map_or(Ok(step.min((stop - start) / 50.0)), |value| scalar(value))?;
                Self::Transient { step, stop, start, max_step }
            }
            _ => return Err("Use one .op, .dc, .ac or .tran directive.".into()),
        };
        directive.validate()?;
        Ok(directive)
    }

    /// Format a card with the supplied source name. Validate programmatic inputs before solving.
    pub fn line(self, source: &str) -> String {
        match self {
            Self::OperatingPoint => ".op".into(),
            Self::Dc { start, stop, step } => format!(".dc {source} {} {} {}", number(start), number(stop), number(step)),
            Self::Ac { scale, points, start, stop } => format!(".ac {} {points} {} {}", scale.keyword(), number(start), number(stop)),
            Self::Transient { step, stop, start, max_step } => {
                format!(".tran {} {} {} {}", number(step), number(stop), number(start), number(max_step))
            }
        }
    }

    /// Reject invalid or oversized analysis ranges before they enter the solver.
    pub fn validate(self) -> Result<(), String> {
        let valid = match self {
            Self::OperatingPoint => true,
            Self::Dc { start, stop, step } => dc_grid(start, stop, step).is_ok(),
            Self::Ac { scale, points, start, stop } => {
                start.is_finite()
                    && stop.is_finite()
                    && start > 0.0
                    && stop >= start
                    && (1..=4096).contains(&points)
                    && match scale {
                        Scale::Linear => {
                            let intervals = f64::from(points.max(3) - 1);
                            let step = (stop - start) / intervals;
                            start == stop || points == 1 || (advancing(start, stop, step) && step >= stop.next_up() - stop)
                        }
                        Scale::Decade => ((stop.log10() - start.log10()) * f64::from(points)).floor() < 4096.0,
                        Scale::Octave => ((stop.log2() - start.log2()) * f64::from(points)).floor() < 4096.0,
                    }
            }
            Self::Transient { step, stop, start, max_step } => {
                [step, stop, start, max_step].iter().all(|x| x.is_finite())
                    && start >= 0.0
                    && start < stop
                    && step > 0.0
                    && max_step > 0.0
                    && stop / step.min(max_step) <= 250_000.0
            }
        };
        if valid { Ok(()) } else { Err("Invalid analysis range or sample count.".into()) }
    }

    pub(crate) fn axis(self) -> Option<&'static str> {
        match self {
            Self::OperatingPoint => None,
            Self::Dc { .. } => Some("v(v-sweep)"),
            Self::Ac { .. } => Some("frequency"),
            Self::Transient { .. } => Some("time"),
        }
    }
}

/// Check that the spacing stays representable across the whole range.
fn advancing(start: f64, stop: f64, step: f64) -> bool {
    step > 0.0 && step >= (start.next_up() - start).max(stop - stop.next_down())
}

/// Build the validated DC grid, snapping endpoints whose difference is attributable to rounding.
pub(crate) fn dc_grid(start: f64, stop: f64, step: f64) -> Result<Vec<f64>, String> {
    let invalid = || "Invalid DC sweep range or sample count.".to_owned();
    if ![start, stop, step].iter().all(|value| value.is_finite()) || stop <= start || !advancing(start, stop, step) {
        return Err(invalid());
    }
    let ratio = (stop - start) / step;
    let nearest = ratio.round();
    let endpoint = step.mul_add(nearest, start);
    let tolerance = (start.abs().max(stop.abs()) * (2.0 * f64::EPSILON)).min(step * 0.25);
    let hits_stop = (endpoint - stop).abs() <= tolerance;
    let intervals = if hits_stop { nearest } else { ratio.floor() };
    if !(1.0..=4096.0).contains(&intervals) {
        return Err(invalid());
    }
    let intervals = intervals as usize;
    let positions: Vec<_> =
        (0..=intervals).map(|index| if index == intervals && hits_stop { stop } else { step.mul_add(index as f64, start) }).collect();
    if positions.last().is_some_and(|&last| last > stop) || positions.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid());
    }
    Ok(positions)
}
