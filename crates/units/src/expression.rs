//! Arithmetic in typed lengths: `+`, `-`, `*`, `/` and brackets over numbers and lengths.
//!
//! The parser keeps plain numbers and lengths apart, so a result that is not a length is refused
//! instead of being read as one. It never rounds; [`crate::parse_length`] rounds the result once.

use crate::{LengthError, MathError, NM_PER_INCH, NM_PER_MIL, NM_PER_MM, Unit};

/// Bracket levels accepted before input is refused, which bounds the recursion on pasted text.
const MAX_DEPTH: usize = 32;

/// A part of the expression: a plain number, or a length in nanometres.
#[derive(Clone, Copy)]
enum Value {
    Number(f64),
    Length(f64),
}

impl Value {
    /// Flip the sign, keeping the kind.
    fn negated(self) -> Self {
        match self {
            Self::Number(value) => Self::Number(-value),
            Self::Length(nm) => Self::Length(-nm),
        }
    }

    /// The length in nanometres; a plain number is in `default`.
    fn nm(self, default: Unit) -> f64 {
        match self {
            Self::Number(value) => value * default.nm_per_unit() as f64,
            Self::Length(nm) => nm,
        }
    }
}

/// A number or bracketed part with the unit written after it, before the two are combined.
struct Factor {
    value: Value,
    nm_per_unit: Option<f64>,
}

impl Factor {
    /// Apply the unit. A bracketed length cannot take a second one.
    fn value(self) -> Result<Value, LengthError> {
        match (self.value, self.nm_per_unit) {
            (value, None) => Ok(value),
            (Value::Number(value), Some(unit)) => Ok(Value::Length(value * unit)),
            (Value::Length(_), Some(_)) => Err(MathError::SecondUnit.into()),
        }
    }
}

/// Evaluate trimmed, non-empty text to nanometres without rounding. The result can be infinite
/// or not a number when it overflows, which the caller's range check refuses.
pub(super) fn evaluate(text: &str, default: Unit) -> Result<f64, LengthError> {
    let mut parser = Parser { rest: text, default, depth: 0 };
    let value = parser.sum()?;
    match parser.peek() {
        None => Ok(value.nm(default)),
        Some(')') => Err(MathError::Brackets.into()),
        Some(_) => Err(LengthError::NotANumber),
    }
}

/// Recursive descent over the text that has not been read yet.
struct Parser<'a> {
    rest: &'a str,
    default: Unit,
    depth: usize,
}

impl Parser<'_> {
    /// The next character after any space, without reading it.
    fn peek(&mut self) -> Option<char> {
        self.rest = self.rest.trim_start();
        self.rest.chars().next()
    }

    /// Read the next character when it is `wanted`.
    fn take(&mut self, wanted: char) -> bool {
        self.peek();
        let Some(rest) = self.rest.strip_prefix(wanted) else { return false };
        self.rest = rest;
        true
    }

    /// Terms added and subtracted. Next to a length, a plain number is in the default unit.
    fn sum(&mut self) -> Result<Value, LengthError> {
        let mut total = self.product()?;
        loop {
            let subtract = self.take('-');
            if !subtract && !self.take('+') {
                return Ok(total);
            }
            let mut term = self.product()?;
            if subtract {
                term = term.negated();
            }
            total = match (total, term) {
                (Value::Number(a), Value::Number(b)) => Value::Number(a + b),
                (a, b) => Value::Length(a.nm(self.default) + b.nm(self.default)),
            };
        }
    }

    /// Factors multiplied and divided, left to right. At most one of them is a length, except
    /// that `1/16 in` reads as a sixteenth of an inch: the unit after a divisor belongs to the
    /// quotient, because a number divided by a length is not a length.
    fn product(&mut self) -> Result<Value, LengthError> {
        let mut total = self.factor()?.value()?;
        loop {
            if self.take('*') {
                total = match (total, self.factor()?.value()?) {
                    (Value::Number(a), Value::Number(b)) => Value::Number(a * b),
                    (Value::Length(a), Value::Number(b)) | (Value::Number(a), Value::Length(b)) => Value::Length(a * b),
                    (Value::Length(_), Value::Length(_)) => return Err(MathError::LengthTimesLength.into()),
                };
            } else if self.take('/') {
                let Factor { value: Value::Number(divisor), nm_per_unit } = self.factor()? else {
                    return Err(MathError::DivideByLength.into());
                };
                if divisor == 0. {
                    return Err(MathError::DivideByZero.into());
                }
                total = match (total, nm_per_unit) {
                    (Value::Number(a), None) => Value::Number(a / divisor),
                    (Value::Length(a), None) => Value::Length(a / divisor),
                    (Value::Number(a), Some(unit)) => Value::Length(a / divisor * unit),
                    (Value::Length(_), Some(_)) => return Err(MathError::DivideByLength.into()),
                };
            } else {
                return Ok(total);
            }
        }
    }

    /// An optional sign, then a number or a bracketed part, then an optional unit.
    fn factor(&mut self) -> Result<Factor, LengthError> {
        let negative = self.take('-');
        if !negative {
            self.take('+');
        }
        let (number, value) = if self.take('(') {
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return Err(MathError::Brackets.into());
            }
            let value = self.sum()?;
            if !self.take(')') {
                // Text left here that is no operator is a malformed number, not a missing bracket.
                return Err(if self.rest.is_empty() { MathError::Brackets.into() } else { LengthError::NotANumber });
            }
            self.depth -= 1;
            ("()", Some(value))
        } else {
            self.peek();
            let split = self.rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(self.rest.len());
            let (number, rest) = self.rest.split_at(split);
            self.rest = rest;
            (number, number.parse().ok().map(Value::Number))
        };
        let nm_per_unit = self.unit(number.is_empty())?;
        let value = value.ok_or(LengthError::NotANumber)?;
        Ok(Factor { value: if negative { value.negated() } else { value }, nm_per_unit })
    }

    /// The unit up to the next operator or bracket, in nanometres. Unknown text is a missing
    /// number when none came before it.
    fn unit(&mut self, number_missing: bool) -> Result<Option<f64>, LengthError> {
        let split = self.rest.find(['+', '-', '*', '/', '(', ')']).unwrap_or(self.rest.len());
        let (unit, rest) = self.rest.split_at(split);
        self.rest = rest;
        Ok(Some(match unit.trim().to_ascii_lowercase().as_str() {
            "" => return Ok(None),
            "mil" | "mils" | "th" | "thou" => NM_PER_MIL as f64,
            "mm" => NM_PER_MM as f64,
            "in" | "\"" => NM_PER_INCH as f64,
            _ if number_missing => return Err(LengthError::NotANumber),
            other => return Err(LengthError::Unit(other.to_owned())),
        }))
    }
}
