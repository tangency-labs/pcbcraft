//! The standard `pcbcraft:tolerance` category field: a ratio quantity (unit `1`) that passive
//! categories such as resistors, capacitors and inductors declare. Percent text is parsed and
//! shown here, so the component table, the BOM and inspection agree on one spelling.
use super::{Field, FieldType, Quantity, Requirement, Value};

/// The stable field ID. A category declares it as `{"type":"quantity","quantity":"ratio","unit":"1"}`.
pub const TOLERANCE: &str = "pcbcraft:tolerance";

/// Refusal text for input that is not a percentage within range.
const EXPECTED: &str = "Tolerance must be a percentage above 0% and at most 100%, such as 1%, 0.1 % or ±5%.";

/// Parse percent text such as `1%`, `0.1 %` or `±5%` into the canonical ratio (`0.01`, unit `1`).
///
/// A leading `±` or `+/-` is dropped, because a tolerance is symmetric here. The text must end in
/// `%`: a bare `1` would be ambiguous between 1% and 100%. The result must be above zero and at
/// most one (100%); every refusal returns the same explanatory message.
pub fn parse(input: &str) -> Result<Value, String> {
    let value = normalize(input)?;
    check(&value)?;
    Ok(value)
}

/// Normalize percent text to its canonical ratio as [`parse`] does, without the range check, so a
/// caller can compare it with a stored value (such as a part's fixed tolerance, which library
/// validation may allow outside the range) before deciding the text is a new requirement.
/// Text without a trailing `%` or that is not a number is refused with the same message.
pub fn normalize(input: &str) -> Result<Value, String> {
    let text = input.trim();
    let text = text.strip_prefix('±').or_else(|| text.strip_prefix("+/-")).unwrap_or(text).trim_start();
    if !text.ends_with('%') {
        return Err(EXPECTED.into());
    }
    Ok(Value::from(Quantity::Ratio.parse(text).map_err(|_| EXPECTED.to_owned())?))
}

/// Require a tolerance value to be a ratio above zero and at most one. Canonical decimals have a
/// single spelling, so the bounds are checked on the text without rounding.
pub fn check(value: &Value) -> Result<(), String> {
    let Value::Quantity { value, unit } = value else { return Err(EXPECTED.into()) };
    let whole = value.split_once('.').map_or(value.as_str(), |(whole, _)| whole);
    let in_range = unit == Quantity::Ratio.unit() && !value.starts_with('-') && value != "0" && (whole == "0" || value == "1");
    if in_range { Ok(()) } else { Err(EXPECTED.into()) }
}

/// Check every value a tolerance requirement names, as [`check`] does for one value.
pub fn check_requirement(requirement: &Requirement) -> Result<(), String> {
    match requirement {
        Requirement::Exact { value } | Requirement::AtLeast { value } | Requirement::AtMost { value } => check(value),
        Requirement::Range { minimum, maximum } => check(minimum).and_then(|()| check(maximum)),
        Requirement::OneOf { values } => values.iter().try_for_each(check),
    }
}

/// Whether a category field can hold a tolerance: a ratio quantity in unit `1`.
pub fn is_ratio(field: &Field) -> bool {
    matches!(&field.value_type, FieldType::Quantity { quantity: Quantity::Ratio, unit } if unit == Quantity::Ratio.unit())
}

/// Show a canonical ratio as a percentage without rounding: `0.01` is `1%`, `0.005` is `0.5%`.
/// Other values use their ordinary display text.
pub fn display(value: &Value) -> String {
    match value {
        Value::Quantity { value, unit } if unit == Quantity::Ratio.unit() && super::decimal(value) => format!("{}%", percent(value)),
        other => other.display(),
    }
}

/// Show a requirement as BOM text: `1%` for an exact or at-most bound, `>= 1%` for an at-least
/// bound, `0.5% to 1%` for a range and `1% or 5%` for a choice of values.
pub fn requirement_text(requirement: &Requirement) -> String {
    match requirement {
        Requirement::Exact { value } | Requirement::AtMost { value } => display(value),
        Requirement::AtLeast { value } => format!(">= {}", display(value)),
        Requirement::Range { minimum, maximum } => format!("{} to {}", display(minimum), display(maximum)),
        Requirement::OneOf { values } => values.iter().map(display).collect::<Vec<_>>().join(" or "),
    }
}

/// Multiply a canonical decimal by 100 by moving its decimal point two places right.
fn percent(value: &str) -> String {
    let (sign, digits) = value.strip_prefix('-').map_or(("", value), |digits| ("-", digits));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let fraction = format!("{fraction:0<2}");
    let (moved, rest) = fraction.split_at(2);
    let whole = format!("{whole}{moved}");
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let rest = rest.trim_end_matches('0');
    if rest.is_empty() { format!("{sign}{whole}") } else { format!("{sign}{whole}.{rest}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ratio quantity in unit `1`, as stored.
    fn ratio(value: &str) -> Value {
        Value::Quantity { value: value.into(), unit: "1".into() }
    }

    /// Percent spellings normalize to one stored ratio; out-of-range and bare numbers are refused.
    #[test]
    fn tolerance_percent_text_normalizes_and_refuses_out_of_range() {
        for (input, stored) in [("1%", "0.01"), ("0.1 %", "0.001"), ("±5%", "0.05"), ("+/- 0.05%", "0.0005"), ("100%", "1"), (" 20 % ", "0.2")] {
            assert_eq!(parse(input), Ok(ratio(stored)), "{input}");
        }
        for input in ["abc", "", "%", "1", "0.01", "-1%", "0%", "150%", "100.5%", "1 kΩ", "±", "1%%"] {
            assert_eq!(parse(input), Err(EXPECTED.to_owned()), "{input}");
        }
        assert!(check(&Value::Text { value: "1%".into() }).is_err());
        assert!(check(&Value::Quantity { value: "0.01".into(), unit: "Ohm".into() }).is_err());
    }

    /// Display moves the decimal point exactly, and requirement operators read as BOM text.
    #[test]
    fn tolerance_display_is_exact_percent_text() {
        for (stored, shown) in [("0.01", "1%"), ("0.005", "0.5%"), ("1", "100%"), ("0.0001", "0.01%"), ("0.1", "10%"), ("0.125", "12.5%")] {
            assert_eq!(display(&ratio(stored)), shown, "{stored}");
            assert_eq!(parse(&display(&ratio(stored))), Ok(ratio(stored)), "{stored} round trip");
        }
        assert_eq!(requirement_text(&Requirement::AtMost { value: ratio("0.01") }), "1%");
        assert_eq!(requirement_text(&Requirement::AtLeast { value: ratio("0.01") }), ">= 1%");
        assert_eq!(requirement_text(&Requirement::Range { minimum: ratio("0.005"), maximum: ratio("0.01") }), "0.5% to 1%");
        assert_eq!(requirement_text(&Requirement::OneOf { values: vec![ratio("0.01"), ratio("0.05")] }), "1% or 5%");
        assert!(check_requirement(&Requirement::Range { minimum: ratio("0.01"), maximum: ratio("1.5") }).is_err());
    }
}
