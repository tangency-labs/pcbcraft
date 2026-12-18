//! Decoding of property values into exact lengths, angles, flags, words and text.
//!
//! Callers choose the decoder that matches the property's encoding:
//!
//! - Mil lengths have a `mil` suffix and are exact to four decimal places, for
//!   example `5940.942mil`, `1000mil` or `-25mil`. The smallest step is one internal unit of
//!   1/10,000 mil (2.54 nm), so these decode exactly to [`Length`].
//! - Raw internal-unit lengths have up to six significant fractional places, ignoring trailing zero
//!   digits, and no suffix, for example `37548426.765643`. They decode exactly to
//!   [`FineLength`], which keeps the fraction of an internal unit.
//! - Angles are decimal numbers, usually in exponent form such as `2.70000000000000E+0002`.
//!   They decode to whole microdegrees, rounded once.
//! - Flags are `TRUE` or `FALSE`, enumerations are words from a fixed list, and whole numbers
//!   are plain decimal integers.
//! - Text is the raw value. Some texts are also written as a comma-separated list of character
//!   codes, which [`Record::char_codes`] decodes.
//!
//! Every decoder on [`Record`] returns `Ok(None)` when the property is absent, and a
//! [`ValueError`] naming the record, the property and the problem when the value is malformed
//! or out of range. No floating-point arithmetic is used.

use std::fmt;

use pcbcraft_units::{MAX_LENGTH_NM, NM_PER_MIL};

use crate::framing::{Property, Record};

/// Internal units in one mil: the smallest length step of a save is 1/10,000 mil.
pub const UNITS_PER_MIL: i64 = 10_000;

/// Decimal places of a mil length; one more would be finer than an internal unit.
const MIL_DECIMALS: u32 = 4;
/// Decimal places kept for a raw internal-unit value.
const FINE_DECIMALS: u32 = 6;
/// Decimal places of the microdegrees an angle decodes to.
const ANGLE_DECIMALS: u32 = 6;
/// The largest accepted angle magnitude, expressed in microdegrees.
const MAX_ANGLE_MICRODEGREES: i128 = 360 * 10i128.pow(ANGLE_DECIMALS);
/// The maximum number of written digits, including leading and trailing zeros.
const MAX_DIGITS: usize = 36;
/// The largest exponent magnitude accepted in an angle.
const MAX_EXPONENT: i32 = 64;
/// The maximum source bytes included in an error quote before lossy UTF-8 decoding.
const QUOTE_BYTES: usize = 64;

/// The largest length magnitude in internal units: the shared engine limit of
/// [`MAX_LENGTH_NM`], converted down.
const MAX_LENGTH_UNITS: i128 = MAX_LENGTH_NM as i128 * UNITS_PER_MIL as i128 / NM_PER_MIL as i128;
/// The engine limit rounded down directly to millionths of an internal unit.
const MAX_LENGTH_MICRO_UNITS: i128 = MAX_LENGTH_NM as i128 * UNITS_PER_MIL as i128 * 10i128.pow(FINE_DECIMALS) / NM_PER_MIL as i128;
const LENGTH_RANGE: ValueProblem = ValueProblem::OutOfRange { range: "at most 1 km either side of zero" };

/// An object length or coordinate, exactly, in internal units of 1/10,000 mil.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Length {
    units: i64,
}

impl Length {
    /// A length of `units` internal units (1/10,000 mil each).
    pub const fn from_internal_units(units: i64) -> Self {
        Self { units }
    }

    /// The length in internal units of 1/10,000 mil.
    pub const fn internal_units(self) -> i64 {
        self.units
    }

    /// The length in nanometres, rounded once to the nearest nanometre (halves away from zero).
    ///
    /// One internal unit is 2.54 nm, so a length is a whole number of nanometres exactly when
    /// it is a multiple of 50 internal units (0.005 mil); otherwise the result is within half
    /// a nanometre of the true length.
    pub fn to_nm(self) -> i64 {
        round_div(i128::from(self.units) * i128::from(NM_PER_MIL), i128::from(UNITS_PER_MIL))
    }
}

/// A raw region or fill vertex coordinate, exactly, in millionths of an internal unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FineLength {
    micro_units: i64,
}

impl FineLength {
    /// A length of `micro_units` millionths of an internal unit.
    pub const fn from_micro_units(micro_units: i64) -> Self {
        Self { micro_units }
    }

    /// The length in millionths of an internal unit (1/10,000 mil).
    pub const fn micro_units(self) -> i64 {
        self.micro_units
    }

    /// The length in nanometres, rounded once to the nearest nanometre (halves away from zero).
    pub fn to_nm(self) -> i64 {
        round_div(i128::from(self.micro_units) * i128::from(NM_PER_MIL), i128::from(UNITS_PER_MIL) * 10i128.pow(FINE_DECIMALS))
    }
}

/// An angle in whole microdegrees, counterclockwise as written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Angle {
    microdegrees: i64,
}

impl Angle {
    /// An angle of `microdegrees` millionths of a degree.
    pub const fn from_microdegrees(microdegrees: i64) -> Self {
        Self { microdegrees }
    }

    /// The angle in millionths of a degree.
    pub const fn microdegrees(self) -> i64 {
        self.microdegrees
    }
}

/// What is wrong with a value, independent of where it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueProblem {
    /// The value is not written in the expected form, named here.
    Malformed {
        /// The form the value should have, for example "a length in mil".
        expected: &'static str,
    },
    /// The value has more decimals than its form can hold exactly.
    TooPrecise {
        /// The most decimals the form allows.
        max_decimals: u32,
    },
    /// The value is well formed but outside the accepted range, named here.
    OutOfRange {
        /// The accepted range, for example "at most 1 km either side of zero".
        range: &'static str,
    },
    /// A word is not one of the words the property may hold.
    UnknownWord {
        /// The words the property may hold.
        allowed: Vec<&'static str>,
    },
    /// A text value is not valid UTF-8.
    NotUtf8,
    /// A character code is not a Unicode scalar value.
    InvalidCharCode,
}

impl fmt::Display for ValueProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed { expected } => write!(f, "expected {expected}"),
            Self::TooPrecise { max_decimals } => write!(f, "more than {max_decimals} decimals"),
            Self::OutOfRange { range } => write!(f, "out of range: {range}"),
            Self::UnknownWord { allowed } => write!(f, "expected one of {}", allowed.join(", ")),
            Self::NotUtf8 => f.write_str("the text is not valid UTF-8"),
            Self::InvalidCharCode => f.write_str("a character code is not a Unicode character"),
        }
    }
}

/// A value that could not be decoded, with the record and property it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueError {
    /// The record's kind, when it has one.
    pub record_kind: Option<String>,
    /// The byte offset at which the record starts.
    pub record_offset: u64,
    /// The 1-based line on which the record starts.
    pub record_line: u64,
    /// The property's name.
    pub property: String,
    /// A lossy UTF-8 rendering of the first 64 source bytes of the value, or fewer.
    pub value: String,
    /// What is wrong with it.
    pub problem: ValueProblem,
}

impl fmt::Display for ValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "property {} of the ", self.property)?;
        match &self.record_kind {
            Some(kind) => write!(f, "{kind} record")?,
            None => f.write_str("record")?,
        }
        write!(f, " at byte {} (line {}) has the value '{}': {}", self.record_offset, self.record_line, self.value, self.problem)
    }
}

impl std::error::Error for ValueError {}

impl Record {
    /// Builds the error for `property` of this record.
    fn value_error(&self, property: &Property, problem: ValueProblem) -> ValueError {
        let value = property.value();
        ValueError {
            record_kind: self.kind().map(|kind| String::from_utf8_lossy(kind).into_owned()),
            record_offset: self.offset(),
            record_line: self.line(),
            property: String::from_utf8_lossy(property.name()).into_owned(),
            value: String::from_utf8_lossy(&value[..value.len().min(QUOTE_BYTES)]).into_owned(),
            problem,
        }
    }

    /// Decodes property `name` with `decode`, or returns `Ok(None)` when it is absent.
    fn decode<T>(&self, name: &str, decode: impl FnOnce(&[u8]) -> Result<T, ValueProblem>) -> Result<Option<T>, ValueError> {
        let Some(property) = self.property(name) else {
            return Ok(None);
        };
        decode(property.value()).map(Some).map_err(|problem| self.value_error(property, problem))
    }

    /// Decodes a length in mil, such as `5940.942mil`.
    pub fn length(&self, name: &str) -> Result<Option<Length>, ValueError> {
        self.decode(name, decode_length)
    }

    /// Decodes a raw internal-unit value, such as `37548426.765643`.
    pub fn fine_length(&self, name: &str) -> Result<Option<FineLength>, ValueError> {
        self.decode(name, decode_fine_length)
    }

    /// Decodes an angle in degrees, such as `2.70000000000000E+0002`.
    pub fn angle(&self, name: &str) -> Result<Option<Angle>, ValueError> {
        self.decode(name, decode_angle)
    }

    /// Decodes a `TRUE` or `FALSE` flag, ignoring ASCII case.
    pub fn flag(&self, name: &str) -> Result<Option<bool>, ValueError> {
        self.decode(name, decode_flag)
    }

    /// Decodes a whole number.
    pub fn integer(&self, name: &str) -> Result<Option<i64>, ValueError> {
        self.decode(name, decode_integer)
    }

    /// Decodes a word from `words`, ignoring ASCII case, into its paired value.
    pub fn word<T: Copy>(&self, name: &str, words: &[(&'static str, T)]) -> Result<Option<T>, ValueError> {
        self.decode(name, |value| decode_word(value, words))
    }

    /// Decodes a text value as UTF-8, keeping any raw line breaks.
    pub fn text(&self, name: &str) -> Result<Option<String>, ValueError> {
        self.decode(name, |value| String::from_utf8(value.to_vec()).map_err(|_| ValueProblem::NotUtf8))
    }

    /// Decodes a comma-separated list of decimal character codes, such as `65,66`, into text.
    pub fn char_codes(&self, name: &str) -> Result<Option<String>, ValueError> {
        self.decode(name, decode_char_codes)
    }
}

/// Decodes a length in mil into internal units; digits after four decimals must be zero.
pub fn decode_length(value: &[u8]) -> Result<Length, ValueProblem> {
    const EXPECTED: ValueProblem = ValueProblem::Malformed { expected: "a length in mil, such as 10.5mil" };
    let number = strip_suffix_ignore_case(value, b"mil").ok_or(EXPECTED)?;
    parse_length_decimal(number, MIL_DECIMALS, MAX_LENGTH_UNITS).ok_or(EXPECTED)?.map(Length::from_internal_units)
}

/// Decodes a raw internal-unit value; digits after six decimals must be zero.
pub fn decode_fine_length(value: &[u8]) -> Result<FineLength, ValueProblem> {
    const EXPECTED: ValueProblem = ValueProblem::Malformed { expected: "a number of internal units, such as 1250.5" };
    parse_length_decimal(value, FINE_DECIMALS, MAX_LENGTH_MICRO_UNITS).ok_or(EXPECTED)?.map(FineLength::from_micro_units)
}

/// Decodes an angle in degrees, with or without an exponent. The exact input must be in
/// [-360°, 360°] before it is rounded once to the nearest microdegree, halves away from zero.
pub fn decode_angle(value: &[u8]) -> Result<Angle, ValueProblem> {
    const EXPECTED: ValueProblem = ValueProblem::Malformed { expected: "an angle in degrees, such as 9.0E+0001" };
    const RANGE: ValueProblem = ValueProblem::OutOfRange { range: "at most 360 degrees either side of zero" };
    let (mantissa, exponent) = match value.iter().position(|byte| matches!(byte, b'e' | b'E')) {
        Some(at) => (&value[..at], Some(&value[at + 1..])),
        None => (value, None),
    };
    let exponent = match exponent {
        Some(text) => parse_exponent(text).ok_or(EXPECTED)?,
        None => 0,
    };
    let (digits, decimals) = parse_digits(mantissa).ok_or(EXPECTED)?;
    if digits == 0 {
        return Ok(Angle::default());
    }
    // The value is digits * 10^(exponent - decimals); scale it to microdegrees.
    let shift = exponent + ANGLE_DECIMALS as i32 - decimals as i32;
    let scale = 10i128.checked_pow(shift.unsigned_abs());
    if shift >= 0 {
        let micro = digits.checked_mul(scale.ok_or(RANGE)?).ok_or(RANGE)?;
        if !(-MAX_ANGLE_MICRODEGREES..=MAX_ANGLE_MICRODEGREES).contains(&micro) {
            return Err(RANGE);
        }
        return i64::try_from(micro).map(Angle::from_microdegrees).map_err(|_| RANGE);
    }
    let Some(divisor) = scale else {
        // A divisor beyond i128 makes any value of at most 36 digits round to zero.
        return Ok(Angle::default());
    };
    // Compare the exact magnitude without multiplying the limit by a potentially huge divisor.
    let magnitude = digits.abs();
    let whole = magnitude / divisor;
    if whole > MAX_ANGLE_MICRODEGREES || (whole == MAX_ANGLE_MICRODEGREES && magnitude % divisor != 0) {
        return Err(RANGE);
    }
    Ok(Angle::from_microdegrees(round_div(digits, divisor)))
}

/// Decodes `TRUE` or `FALSE`, ignoring ASCII case.
pub fn decode_flag(value: &[u8]) -> Result<bool, ValueProblem> {
    decode_word(value, &[("TRUE", true), ("FALSE", false)])
}

/// Decodes a whole decimal number with an optional sign.
pub fn decode_integer(value: &[u8]) -> Result<i64, ValueProblem> {
    const EXPECTED: ValueProblem = ValueProblem::Malformed { expected: "a whole number" };
    let number = parse_whole_digits(value).ok_or(EXPECTED)?;
    i64::try_from(number).map_err(|_| ValueProblem::OutOfRange { range: "a 64-bit whole number" })
}

/// Decodes one of `words`, ignoring ASCII case, into its paired value.
pub fn decode_word<T: Copy>(value: &[u8], words: &[(&'static str, T)]) -> Result<T, ValueProblem> {
    words
        .iter()
        .find(|(word, _)| word.as_bytes().eq_ignore_ascii_case(value))
        .map(|(_, decoded)| *decoded)
        .ok_or_else(|| ValueProblem::UnknownWord { allowed: words.iter().map(|(word, _)| *word).collect() })
}

/// Decodes a comma-separated list of decimal Unicode character codes into text.
pub fn decode_char_codes(value: &[u8]) -> Result<String, ValueProblem> {
    const EXPECTED: ValueProblem = ValueProblem::Malformed { expected: "character codes separated by commas, such as 65,66" };
    let mut text = String::new();
    if value.is_empty() {
        return Ok(text);
    }
    for code in value.split(|byte| *byte == b',') {
        if code.is_empty() || code.len() > 7 || !code.iter().all(u8::is_ascii_digit) {
            return Err(EXPECTED);
        }
        let number = code.iter().fold(0u32, |sum, digit| sum * 10 + u32::from(digit - b'0'));
        text.push(char::from_u32(number).ok_or(ValueProblem::InvalidCharCode)?);
    }
    Ok(text)
}

/// `value` without `suffix` at its end, comparing ASCII case-insensitively.
fn strip_suffix_ignore_case<'a>(value: &'a [u8], suffix: &[u8]) -> Option<&'a [u8]> {
    let split = value.len().checked_sub(suffix.len())?;
    value[split..].eq_ignore_ascii_case(suffix).then_some(&value[..split])
}

/// Parses a signed decimal such as `-12.5` into its digits as an integer and the number of
/// decimals written. Returns `None` for anything else, including an empty number, a lone
/// point, a second sign or more than [`MAX_DIGITS`] digits.
fn parse_digits(text: &[u8]) -> Option<(i128, u32)> {
    let (negative, unsigned) = match text.first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let (whole, fraction) = match unsigned.iter().position(|byte| *byte == b'.') {
        Some(point) => (&unsigned[..point], &unsigned[point + 1..]),
        None => (unsigned, &[][..]),
    };
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    if whole.len() + fraction.len() > MAX_DIGITS || !whole.iter().chain(fraction).all(u8::is_ascii_digit) {
        return None;
    }
    let digits = whole.iter().chain(fraction).fold(0i128, |sum, digit| sum * 10 + i128::from(digit - b'0'));
    let decimals = u32::try_from(fraction.len()).ok()?;
    Some((if negative { -digits } else { digits }, decimals))
}

/// Parses a length into `10^-decimals` steps, rejecting unrepresentable fractions and
/// magnitudes above `limit`. `None` denotes malformed text; overflow is a typed range error.
fn parse_length_decimal(text: &[u8], decimals: u32, limit: i128) -> Option<Result<i64, ValueProblem>> {
    let (digits, written) = parse_digits(text)?;
    let scaled = if written <= decimals {
        digits.checked_mul(10i128.pow(decimals - written))
    } else {
        // Trailing zeros beyond the allowed decimals change nothing.
        let excess = 10i128.pow(written - decimals);
        if digits % excess != 0 {
            return Some(Err(ValueProblem::TooPrecise { max_decimals: decimals }));
        }
        Some(digits / excess)
    };
    Some(scaled.filter(|value| (-limit..=limit).contains(value)).and_then(|value| i64::try_from(value).ok()).ok_or(LENGTH_RANGE))
}

/// Parses an optional sign followed by digits only, within [`MAX_DIGITS`].
fn parse_whole_digits(text: &[u8]) -> Option<i128> {
    if text.contains(&b'.') {
        return None;
    }
    parse_digits(text).map(|(digits, _)| digits)
}

/// Parses an exponent such as `+0002` or `-3`, at most [`MAX_EXPONENT`] in magnitude.
fn parse_exponent(text: &[u8]) -> Option<i32> {
    let digits = parse_whole_digits(text)?;
    if digits.abs() > i128::from(MAX_EXPONENT) {
        return None;
    }
    i32::try_from(digits).ok()
}

/// `numerator / denominator` rounded to the nearest integer, halves away from zero, saturated
/// to the `i64` range. `denominator` must be positive.
fn round_div(numerator: i128, denominator: i128) -> i64 {
    let half = denominator / 2;
    let rounded = if numerator >= 0 { (numerator + half) / denominator } else { (numerator - half) / denominator };
    i64::try_from(rounded).unwrap_or(if rounded < 0 { i64::MIN } else { i64::MAX })
}

#[cfg(test)]
mod tests;
