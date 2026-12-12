//! Read-only arithmetic over values returned by an analysis.
use crate::Complex64;
use std::borrow::Cow;

/// Supports two fully quoted, maximum-length schematic net names.
pub const MAX_EXPRESSION_BYTES: usize = 4096;
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// The dimension of a named schematic reading.
pub enum Signal<'a> {
    Voltage,
    Current,
    PinCurrent(&'a str),
}

/// Evaluate arithmetic and V/I readings at a solved sample. Quote delimited targets,
/// escaping quotes and backslashes with a backslash. `I(reference, pin)` selects a pin explicitly.
pub fn evaluate(text: &str, lookup: impl Fn(Signal<'_>, &str) -> Option<Complex64>) -> Result<Complex64, String> {
    if text.len() > MAX_EXPRESSION_BYTES {
        return Err(format!("Enter an expression of at most {MAX_EXPRESSION_BYTES} bytes."));
    }
    let mut parser = Parser { rest: text, lookup: &lookup, depth: 0 };
    let value = parser.sum()?;
    if !parser.rest.trim().is_empty() {
        return Err(format!("Unexpected input: {}", parser.rest.trim()));
    }
    if !value.re.is_finite() || !value.im.is_finite() {
        return Err("The expression has no finite value.".into());
    }
    Ok(value)
}

struct Parser<'a, F> {
    rest: &'a str,
    lookup: &'a F,
    depth: usize,
}

impl<'a, F: Fn(Signal<'_>, &str) -> Option<Complex64>> Parser<'a, F> {
    /// Skip whitespace and advance past an operator only when it matches.
    fn eat(&mut self, token: char) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            return true;
        }
        false
    }

    fn sum(&mut self) -> Result<Complex64, String> {
        let mut value = self.product()?;
        loop {
            if self.eat('+') {
                value += self.product()?;
            } else if self.eat('-') {
                value -= self.product()?;
            } else {
                return Ok(value);
            }
        }
    }

    /// Apply multiplication and division left to right, returning errors for invalid divisors.
    fn product(&mut self) -> Result<Complex64, String> {
        let mut value = self.unary()?;
        loop {
            if self.eat('*') {
                value *= self.unary()?;
            } else if self.eat('/') {
                value = divide(value, self.unary()?)?;
            } else {
                return Ok(value);
            }
        }
    }

    /// Bound nested groups, functions, and unary operators independently of input length.
    fn unary(&mut self) -> Result<Complex64, String> {
        if self.depth == MAX_DEPTH {
            return Err("The expression is nested too deeply.".into());
        }
        self.depth += 1;
        let value = self.atom();
        self.depth -= 1;
        value
    }

    /// Parse one signed value, parenthesized expression, or function.
    fn atom(&mut self) -> Result<Complex64, String> {
        if self.eat('-') {
            return Ok(-self.unary()?);
        }
        if self.eat('+') {
            return self.unary();
        }
        if self.eat('(') {
            let value = self.sum()?;
            return if self.eat(')') { Ok(value) } else { Err("Expected a closing parenthesis.".into()) };
        }
        if self.rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return self.function();
        }
        self.number()
    }

    /// Read scalar functions and signal calls. Two voltage targets form a difference,
    /// while two current arguments identify a component and its pin.
    fn function(&mut self) -> Result<Complex64, String> {
        let end = self.rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(self.rest.len());
        let name = &self.rest[..end];
        self.rest = &self.rest[end..];
        if !self.eat('(') {
            return Err(format!("Expected an argument for {name}."));
        }
        if name.eq_ignore_ascii_case("v") || name.eq_ignore_ascii_case("i") {
            let signal = if name.eq_ignore_ascii_case("v") { Signal::Voltage } else { Signal::Current };
            let left = self.target()?;
            let right = if self.eat(',') { Some(self.target()?) } else { None };
            if !self.eat(')') {
                return Err("Expected a closing parenthesis.".into());
            }
            let value = |signal, target: &str| (self.lookup)(signal, target).ok_or_else(|| format!("No sample for {name}({target})."));
            return match (signal, right) {
                (Signal::Current, Some(pin)) => value(Signal::PinCurrent(&pin), &left),
                (Signal::Voltage, Some(right)) => Ok(value(signal, &left)? - value(signal, &right)?),
                _ => value(signal, &left),
            };
        }
        let value = self.sum()?;
        if !self.eat(')') {
            return Err("Expected a closing parenthesis.".into());
        }
        let scalar = match name.to_ascii_lowercase().as_str() {
            "abs" | "mag" => value.norm(),
            "phase" => value.arg().to_degrees(),
            "real" => value.re,
            "imag" => value.im,
            _ => return Err(format!("Unknown function {name}.")),
        };
        Ok(Complex64::new(scalar, 0.0))
    }

    /// Read one target, allowing delimiters inside quotes while leaving the separator unconsumed.
    fn target(&mut self) -> Result<Cow<'a, str>, String> {
        self.rest = self.rest.trim_start();
        if let Some(quoted) = self.rest.strip_prefix('"') {
            let mut decoded = String::new();
            let mut chars = quoted.char_indices();
            while let Some((index, ch)) = chars.next() {
                match ch {
                    '"' => {
                        self.rest = &quoted[index + 1..];
                        return Ok(Cow::Owned(decoded));
                    }
                    '\\' => match chars.next() {
                        Some((_, escaped @ ('"' | '\\'))) => decoded.push(escaped),
                        _ => return Err("Only quotes and backslashes can be escaped in targets.".into()),
                    },
                    _ => decoded.push(ch),
                }
            }
            return Err("Expected a closing double quote.".into());
        }
        let end = self.rest.find([',', ')']).ok_or("Expected a closing parenthesis.")?;
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        Ok(Cow::Borrowed(name.trim_end()))
    }

    fn number(&mut self) -> Result<Complex64, String> {
        let mut end = self.rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(self.rest.len());
        if end == 0 {
            return Err("Expected a number or a probe such as V(R1.1) or I(R1).".into());
        }
        if self.rest.get(end..).is_some_and(|tail| tail.starts_with(['e', 'E'])) {
            end += 1;
            if self.rest.get(end..).is_some_and(|tail| tail.starts_with(['+', '-'])) {
                end += 1;
            }
            end += self.rest[end..].bytes().take_while(u8::is_ascii_digit).count();
        }
        let value = self.rest[..end].parse().map_err(|_| "Invalid number.")?;
        self.rest = &self.rest[end..];
        Ok(Complex64::new(value, 0.0))
    }
}

/// Divide component-wise for an axial divisor to preserve small components.
/// For other divisors, scale the operands before forming the squared norm.
fn divide(lhs: Complex64, rhs: Complex64) -> Result<Complex64, String> {
    let scale = rhs.re.abs().max(rhs.im.abs());
    if scale == 0.0 || !scale.is_finite() {
        return Err("The expression has no finite value.".into());
    }
    if rhs.im == 0.0 {
        return Ok(Complex64::new(lhs.re / rhs.re, lhs.im / rhs.re));
    }
    if rhs.re == 0.0 {
        return Ok(Complex64::new(lhs.im / rhs.im, -lhs.re / rhs.im));
    }
    let re = rhs.re / scale;
    let im = rhs.im / scale;
    let norm = re * re + im * im;
    let left_scale = lhs.re.abs().max(lhs.im.abs());
    if left_scale == 0.0 {
        return Ok(Complex64::ZERO);
    }
    let ratio = left_scale / scale;
    let left = Complex64::new(lhs.re / left_scale, lhs.im / left_scale);
    let rescale = |factor| {
        if ratio.is_finite() { factor * ratio } else { (factor * left_scale) / scale }
    };
    Ok(Complex64::new(rescale((left.re * re + left.im * im) / norm), rescale((left.im * re - left.re * im) / norm)))
}
