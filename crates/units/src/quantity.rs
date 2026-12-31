//! Canonical base units and exact decimal input normalization.
mod model;
pub use model::{CanonicalQuantity, Quantity, QuantityDefinition, definition_for_unit, standard_quantities, validate_quantity};

/// Ordered engineering prefixes shared by input and display; the empty entry is the base unit.
const ENGINEERING_PREFIXES: [(&str, i32); 13] =
    [("a", -18), ("f", -15), ("p", -12), ("n", -9), ("µ", -6), ("m", -3), ("", 0), ("k", 3), ("M", 6), ("G", 9), ("T", 12), ("P", 15), ("E", 18)];
impl Quantity {
    /// Normalize unit-aware input into an exact base-unit value. Prefixes are case-sensitive;
    /// omitted units use this quantity, and incompatible units, excess precision or a negative
    /// value of an unsigned quantity (see [`Quantity::signed`]) are rejected.
    pub fn parse(self, text: &str) -> Result<CanonicalQuantity, String> {
        if text.len() > 128 {
            return Err("Quantity input exceeds 128 bytes.".into());
        }
        let text = text.trim();
        let (number, suffix) = text.split_at(number_end(text));
        let suffix: String = suffix.chars().filter(|c| !c.is_whitespace()).map(canonical_symbol).collect();
        let definition = self.definition();
        let shift = if suffix.is_empty() || definition.accepts(&suffix) {
            0
        } else if self == Self::Ratio && suffix == "%" {
            -2
        } else {
            ENGINEERING_PREFIXES
                .iter()
                .copied()
                .filter(|(prefix, _)| !prefix.is_empty())
                .chain([("u", -6), ("μ", -6), ("milli", -3)])
                .find_map(|(prefix, shift)| suffix.strip_prefix(prefix).filter(|rest| rest.is_empty() || definition.accepts(rest)).map(|_| shift))
                .ok_or_else(|| format!("Expected {} or a compatible SI-prefixed unit.", self.unit()))?
        };
        let value = normalized_decimal(number, shift)?;
        if value.starts_with('-') && !self.signed() {
            return Err(format!("The {} cannot be negative.", self.noun()));
        }
        CanonicalQuantity::new(value, self.unit())
    }

    /// Whether input may carry a minus sign. Resistance, capacitance and inductance of a part
    /// cannot be negative; quantities such as voltage, current or temperature can.
    pub const fn signed(self) -> bool {
        !matches!(self, Self::Resistance | Self::Capacitance | Self::Inductance)
    }

    /// The quantity's name in a sentence, such as "resistance".
    fn noun(self) -> &'static str {
        match self {
            Self::Resistance => "resistance",
            Self::Capacitance => "capacitance",
            Self::Inductance => "inductance",
            Self::Voltage => "voltage",
            Self::Current => "current",
            Self::Power => "power",
            Self::Frequency => "frequency",
            Self::Time => "time",
            Self::Length => "length",
            Self::Temperature => "temperature",
            Self::Ratio => "ratio",
        }
    }
}

/// Replace the Ohm sign (U+2126) and Kelvin sign (U+212A) with Ω and K, the letters Unicode
/// treats as their canonical equivalents. Pasted datasheet text and character pickers use the
/// signs, which look identical to the letters this parser accepts; other characters pass through.
fn canonical_symbol(c: char) -> char {
    match c {
        '\u{2126}' => 'Ω',
        '\u{212a}' => 'K',
        other => other,
    }
}

/// Consume an optional scientific exponent only when it has digits, leaving a bare
/// uppercase E available as the exa prefix. Malformed numbers still fail normalization.
fn number_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut end = bytes.iter().position(|byte| !byte.is_ascii_digit() && !matches!(byte, b'+' | b'-' | b'.')).unwrap_or(bytes.len());
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let start = end + 1;
        let digits = start + usize::from(matches!(bytes.get(start), Some(b'+' | b'-')));
        if bytes.get(digits).is_some_and(u8::is_ascii_digit) {
            end = digits + bytes[digits..].iter().take_while(|byte| byte.is_ascii_digit()).count();
        }
    }
    end
}

/// Canonical decimals have at most 36 digits and 18 fractional places; zero has exactly one spelling.
pub fn decimal(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    let (whole, fraction) = digits.split_once('.').map_or((digits, None), |(a, b)| (a, Some(b)));
    !whole.is_empty()
        && (whole == "0" || !whole.starts_with('0'))
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.is_none_or(|f| !f.is_empty() && f.len() <= 18 && !f.ends_with('0') && f.bytes().all(|b| b.is_ascii_digit()))
        && whole.len() + fraction.map_or(0, str::len) <= 36
        && value != "-0"
}

/// Readable text for a canonical base-unit quantity, such as `4700`/`Ohm` as `4.7 kΩ`.
///
/// Precision: every significant digit is kept and nothing is rounded, so [`Quantity::parse`]
/// returns the same canonical value for the text. Prefix: the engineering prefix from a to E that
/// puts one to three digits before the decimal point, clamped at a and E; zero has no prefix.
/// Ratios (`1`) show the plain decimal; non-canonical input is shown unscaled with its unit.
pub fn display_quantity(value: &str, unit: &str) -> String {
    if unit == "1" {
        return value.to_owned();
    }
    let symbol = definition_for_unit(unit).map_or(unit, |definition| definition.display_symbol);
    if !decimal(value) || value == "0" {
        return format!("{value} {symbol}");
    }
    let digits = value.trim_start_matches('-');
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let magnitude = if whole == "0" { -1 - (fraction.len() - fraction.trim_start_matches('0').len()) as i32 } else { whole.len() as i32 - 1 };
    let (prefix, exponent) =
        ENGINEERING_PREFIXES.iter().rev().copied().find(|(_, exponent)| magnitude >= *exponent).unwrap_or(ENGINEERING_PREFIXES[0]);
    let scaled = shift_decimal(value, -exponent).unwrap_or_else(|_| value.to_owned());
    format!("{scaled} {prefix}{symbol}")
}

/// Parse a unitless decimal (optionally scientific) into exactly `10^places` integer
/// quanta per display unit. Reject negative values, fractional quanta and overflow.
/// Precision is bounded to 19 places and the untrimmed input to 128 bytes.
pub fn parse_fixed_u64(text: &str, places: u32) -> Option<u64> {
    if places > 19 || text.len() > 128 {
        return None;
    }
    shift_decimal(text.trim(), places as i32).ok()?.parse().ok()
}

/// Display the integer quanta in the same decimal scale without losing any digit.
/// Scales above 19 places are unsupported; trailing fractional zeros are omitted.
pub fn format_fixed_u64(value: u64, places: u32) -> Option<String> {
    let scale = 10_u64.checked_pow(places)?;
    let whole = value / scale;
    let remainder = value % scale;
    if remainder == 0 {
        return Some(whole.to_string());
    }
    let fractional = format!("{remainder:0width$}", width = places as usize);
    Some(format!("{whole}.{}", fractional.trim_end_matches('0')))
}

/// Shift decimal text by a power of ten and reject results that are not canonical stored decimals.
fn normalized_decimal(number: &str, shift: i32) -> Result<String, String> {
    let value = shift_decimal(number, shift)?;
    if decimal(&value) { Ok(value) } else { Err("Quantity exceeds 36 decimal digits or 18 fractional places; no rounding was applied.".into()) }
}

/// Shift decimal text by a power of ten without binary floating-point conversion or rounding.
/// Errors on malformed digits or an exponent outside ±48; the result has no trailing zeros.
fn shift_decimal(number: &str, shift: i32) -> Result<String, String> {
    let (mantissa, exponent) = match number.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().map_err(|_| "Invalid decimal exponent.")?),
        None => (number, 0),
    };
    if !(-48..=48).contains(&exponent) {
        return Err("Decimal exponent is outside supported bounds.".into());
    }
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.strip_prefix(['-', '+']).unwrap_or(mantissa);
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if (whole.is_empty() && fraction.is_empty()) || !whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit()) {
        return Err("Invalid decimal quantity.".into());
    }
    let digits = format!("{whole}{fraction}");
    let mut digits = digits.trim_start_matches('0').to_owned();
    if digits.is_empty() {
        return Ok("0".into());
    }
    let mut scale = exponent + shift - i32::try_from(fraction.len()).map_err(|_| "Quantity precision overflow.")?;
    while digits.ends_with('0') {
        digits.pop();
        scale += 1;
    }
    let value = if scale >= 0 {
        format!("{digits}{}", "0".repeat(scale as usize))
    } else {
        let split = digits.len() as i32 + scale;
        if split > 0 {
            let (a, b) = digits.split_at(split as usize);
            format!("{a}.{b}")
        } else {
            format!("0.{}{digits}", "0".repeat((-split) as usize))
        }
    };
    Ok(if negative { format!("-{value}") } else { value })
}

#[cfg(test)]
mod tests;
