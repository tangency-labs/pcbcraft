//! Exact decimal conversion at the XML boundary, independent of JSON number handling.

use crate::CommandError;

/// Parse decimal and exponent notation into exact integral units, refusing precision loss,
/// non-finite values and arithmetic overflow rather than rounding authored dimensions.
pub(super) fn scaled(text: &str, scale: i64) -> Result<i64, CommandError> {
    let invalid = || CommandError::InvalidParams("IPC-2581 value is not an exactly representable decimal in the requested units".into());
    let text = text.trim();
    if text.is_empty() || text.len() > 96 || scale <= 0 {
        return Err(invalid());
    }
    let mut parts = text.split(['e', 'E']);
    let mantissa = parts.next().ok_or_else(invalid)?;
    let exponent: i32 = parts.next().map(str::parse).transpose().map_err(|_| invalid())?.unwrap_or(0);
    if parts.next().is_some() || !(-30..=30).contains(&exponent) {
        return Err(invalid());
    }
    let (negative, mantissa) = match mantissa.as_bytes().first() {
        Some(b'-') => (true, &mantissa[1..]),
        Some(b'+') => (false, &mantissa[1..]),
        _ => (false, mantissa),
    };
    let mut digits = 0_usize;
    let mut fraction = None;
    let mut value = 0_i128;
    for byte in mantissa.bytes() {
        if byte == b'.' && fraction.is_none() {
            fraction = Some(0_i32);
        } else if byte.is_ascii_digit() {
            digits += 1;
            if digits > 38 {
                return Err(invalid());
            }
            value = value.checked_mul(10).and_then(|n| n.checked_add(i128::from(byte - b'0'))).ok_or_else(invalid)?;
            if let Some(count) = fraction.as_mut() {
                *count += 1;
            }
        } else {
            return Err(invalid());
        }
    }
    if digits == 0 {
        return Err(invalid());
    }
    value = value.checked_mul(i128::from(scale)).ok_or_else(invalid)?;
    let power = exponent - fraction.unwrap_or(0);
    if power >= 0 {
        value = value.checked_mul(10_i128.checked_pow(power as u32).ok_or_else(invalid)?).ok_or_else(invalid)?;
    } else {
        let denominator = 10_i128.checked_pow(power.unsigned_abs()).ok_or_else(invalid)?;
        if value % denominator != 0 {
            return Err(invalid());
        }
        value /= denominator;
    }
    if negative {
        value = -value;
    }
    i64::try_from(value).map_err(|_| invalid())
}

/// Format an integer with a power-of-ten unit scale, without exponent notation or float conversion.
pub(super) fn decimal(value: i64, places: u32) -> String {
    let scale = 10_i128.pow(places);
    let value = i128::from(value);
    let magnitude = value.abs();
    let sign = if value < 0 { "-" } else { "" };
    let whole = magnitude / scale;
    let fraction = magnitude % scale;
    if fraction == 0 {
        format!("{sign}{whole}")
    } else {
        let fraction = format!("{fraction:0width$}", width = places as usize);
        format!("{sign}{whole}.{}", fraction.trim_end_matches('0'))
    }
}

/// Recognize the length units used by stackup examples; no default is supplied for an unknown unit.
pub(super) fn length_scale(unit: &str) -> Result<i64, CommandError> {
    match unit {
        "MM" | "MILLIMETER" => Ok(1_000_000),
        "INCH" => Ok(25_400_000),
        "MICRON" => Ok(1_000),
        "MILS" => Ok(25_400),
        _ => Err(CommandError::InvalidParams("unsupported IPC-2581 stackup length unit".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each supported length unit converts exactly, while sub-nanometer values and unknown units refuse.
    #[test]
    fn length_units_do_not_supply_defaults_or_rounding() {
        for (unit, scale) in [("MM", 1_000_000), ("MILLIMETER", 1_000_000), ("MICRON", 1_000), ("MILS", 25_400), ("INCH", 25_400_000)] {
            assert_eq!(length_scale(unit).unwrap(), scale);
            assert_eq!(scaled("0.5", scale).unwrap(), scale / 2);
            assert!(
                matches!(scaled("1e-9", scale), Err(CommandError::InvalidParams(message)) if message.contains("not an exactly representable decimal"))
            );
        }
        for unit in ["", "mm", "METERS", "MIL", "UNKNOWN"] {
            assert!(
                matches!(length_scale(unit), Err(CommandError::InvalidParams(message)) if message.contains("unsupported IPC-2581 stackup length unit"))
            );
        }
    }

    /// Decimal spelling is independent of the native integer-only JSON boundary.
    #[test]
    fn exact_decimal_scaling_and_boundaries() {
        for (text, scale, expected) in [
            ("0.0479", 1_000_000, 47_900),
            ("4.2e0", 1_000_000, 4_200_000),
            ("1e-6", 1_000_000, 1),
            (".5", 25_400_000, 12_700_000),
            ("-0", 1, 0),
            ("+1.000", 1000, 1000),
            ("0.015", 1_000_000, 15_000),
        ] {
            assert_eq!(scaled(text, scale).unwrap(), expected);
        }
        for text in ["", ".", "NaN", "INF", "1e", "1e1e1", "1.1.0", "0.0000001", "1e99", "9223372036854775808"] {
            assert!(
                matches!(scaled(text, 1_000_000).unwrap_err(), CommandError::InvalidParams(message) if message.contains("not an exactly representable decimal")),
                "{text}"
            );
        }
        assert_eq!(scaled("9223372036854775807", 1).unwrap(), i64::MAX);
        assert_eq!(scaled("-9223372036854775808", 1).unwrap(), i64::MIN);
        let longest = format!("0e{}", "0".repeat(94));
        assert_eq!(longest.len(), 96);
        for text in ["0".repeat(38), longest.clone(), "0e30".into(), "0e-30".into()] {
            assert_eq!(scaled(&text, 1).unwrap(), 0, "{text}");
        }
        for text in
            ["0".repeat(39), format!("{longest}0"), "0e31".into(), "0e-31".into(), "9223372036854775808".into(), "-9223372036854775809".into()]
        {
            assert!(
                matches!(scaled(&text, 1), Err(CommandError::InvalidParams(message)) if message.contains("not an exactly representable decimal")),
                "{text}"
            );
        }
        assert_eq!(scaled("0", 1).unwrap(), 0);
        for scale in [0, -1] {
            assert!(
                matches!(scaled("0", scale), Err(CommandError::InvalidParams(message)) if message.contains("not an exactly representable decimal"))
            );
        }
        for n in [0, 1, -1, 47_900, i64::MAX, i64::MIN] {
            assert_eq!(scaled(&decimal(n, 6), 1_000_000).unwrap(), n);
        }
    }
}
