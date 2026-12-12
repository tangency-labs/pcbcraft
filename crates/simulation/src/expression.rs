//! Read-only arithmetic over values returned by an analysis.
use crate::Complex64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// The dimension of a named schematic reading.
pub enum Signal {
    Voltage,
    Current,
}

/// Evaluate arithmetic and V/I readings at a solved sample. Quote net names that contain delimiters.
pub fn evaluate(text: &str, lookup: impl Fn(Signal, &str) -> Option<Complex64>) -> Result<Complex64, String> {
    if text.len() > 256 {
        return Err("Enter an expression of at most 256 bytes.".into());
    }
    let mut parser = Parser { rest: text, lookup: &lookup };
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
}

impl<'a, F: Fn(Signal, &str) -> Option<Complex64>> Parser<'a, F> {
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

    fn product(&mut self) -> Result<Complex64, String> {
        let mut value = self.unary()?;
        loop {
            if self.eat('*') {
                value *= self.unary()?;
            } else if self.eat('/') {
                value /= self.unary()?;
            } else {
                return Ok(value);
            }
        }
    }

    fn unary(&mut self) -> Result<Complex64, String> {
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
            let right = if signal == Signal::Voltage && self.eat(',') { Some(self.target()?) } else { None };
            if !self.eat(')') {
                return Err("Expected a closing parenthesis.".into());
            }
            let value = |target: &str| (self.lookup)(signal, target).ok_or_else(|| format!("No sample for {name}({target})."));
            let left = value(left)?;
            return if let Some(right) = right { Ok(left - value(right)?) } else { Ok(left) };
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
    fn target(&mut self) -> Result<&'a str, String> {
        self.rest = self.rest.trim_start();
        if let Some(quoted) = self.rest.strip_prefix('"') {
            let (name, rest) = quoted.split_once('"').ok_or("Expected a closing double quote.")?;
            self.rest = rest;
            return Ok(name);
        }
        let end = self.rest.find([',', ')']).ok_or("Expected a closing parenthesis.")?;
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        Ok(name.trim_end())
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
