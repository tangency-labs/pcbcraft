//! Validated independent source parameters shared by schematic storage and the SPICE adapter.
use serde::{Deserialize, Serialize};

/// Editable independent source settings in SI units and degrees.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoltageSource {
    pub dc: f64,
    pub ac: f64,
    pub phase_deg: f64,
    pub wave: Wave,
}

impl Default for VoltageSource {
    fn default() -> Self {
        Self { dc: 5.0, ac: 1.0, phase_deg: 0.0, wave: Wave::pulse() }
    }
}

/// Transient waveform parameters in SI units.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Wave {
    Constant,
    Pulse { low: f64, high: f64, delay: f64, rise: f64, fall: f64, width: f64, period: f64 },
    Sine { offset: f64, amplitude: f64, hz: f64, delay: f64, damping: f64, phase_deg: f64 },
}

impl Wave {
    /// A 0–5 V pulse with a 2 ms high interval and a 10 ms period.
    pub fn pulse() -> Self {
        Self::Pulse { low: 0.0, high: 5.0, delay: 0.0, rise: 1e-9, fall: 1e-9, width: 2e-3, period: 10e-3 }
    }

    /// An undamped 1 kHz sine with unit amplitude and zero offset.
    pub fn sine() -> Self {
        Self::Sine { offset: 0.0, amplitude: 1.0, hz: 1_000.0, delay: 0.0, damping: 0.0, phase_deg: 0.0 }
    }

    /// Return the start time of the first falling edge for a pulse.
    pub fn first_fall(self) -> Option<f64> {
        if let Self::Pulse { delay, rise, width, .. } = self { Some(delay + rise + width) } else { None }
    }

    /// Validate waveform values before writing an independent source clause.
    fn clause(self) -> Result<String, String> {
        match self {
            Self::Constant => Ok(String::new()),
            Self::Pulse { low, high, delay, rise, fall, width, period } => {
                if [low, high, delay, rise, fall, width, period].iter().any(|value| !value.is_finite())
                    || delay < 0.0
                    || rise <= 0.0
                    || fall <= 0.0
                    || width <= 0.0
                    || !(rise + fall + width).is_finite()
                    || period < (rise + fall + width).next_down()
                {
                    return Err("PULSE needs nonnegative delay, positive edge times and width, and room for the full pulse in each period.".into());
                }
                Ok(format!(
                    " PULSE({} {} {} {} {} {} {})",
                    number(low),
                    number(high),
                    number(delay),
                    number(rise),
                    number(fall),
                    number(width),
                    number(period)
                ))
            }
            Self::Sine { offset, amplitude, hz, delay, damping, phase_deg } => {
                if [offset, amplitude, hz, delay, damping, phase_deg].iter().any(|value| !value.is_finite())
                    || amplitude < 0.0
                    || hz <= 0.0
                    || delay < 0.0
                    || damping < 0.0
                {
                    return Err("SIN needs positive frequency and nonnegative amplitude, delay and damping.".into());
                }
                Ok(format!(
                    " SIN({} {} {} {} {} {})",
                    number(offset),
                    number(amplitude),
                    number(hz),
                    number(delay),
                    number(damping),
                    number(phase_deg)
                ))
            }
        }
    }
}

impl VoltageSource {
    /// Parameters after the source's terminals in an independent SPICE voltage element.
    pub fn parse(text: &str) -> Result<Self, String> {
        validate_line(text)?;
        let parts: Vec<_> = text.split_ascii_whitespace().collect();
        if parts.is_empty() {
            return Err("Enter source parameters, such as DC 0.".into());
        }
        let mut source = Self { dc: 0.0, ac: 0.0, phase_deg: 0.0, wave: Wave::Constant };
        let mut dc = false;
        let mut ac = false;
        let mut rest = parts.as_slice();
        while let Some((word, tail)) = rest.split_first() {
            if word.eq_ignore_ascii_case("DC") && !dc {
                let Some((value, next)) = tail.split_first() else { return Err("DC needs a voltage.".into()) };
                source.dc = scalar(value)?;
                dc = true;
                rest = next;
            } else if word.eq_ignore_ascii_case("AC") && !ac {
                let Some((value, next)) = tail.split_first() else { return Err("AC needs a magnitude.".into()) };
                source.ac = scalar(value)?;
                ac = true;
                rest = next;
                if let Some((angle, after)) = next.split_first()
                    && let Ok(angle) = scalar(angle)
                {
                    source.phase_deg = angle;
                    rest = after;
                }
            } else {
                let expression = rest.join(" ");
                if let Some((name, arguments)) = expression.split_once('(') {
                    let arguments = arguments.strip_suffix(')').ok_or("Expected a closing parenthesis in the source waveform.")?;
                    let values = arguments
                        .split(|c: char| c.is_ascii_whitespace() || c == ',')
                        .filter(|token| !token.is_empty())
                        .map(scalar)
                        .collect::<Result<Vec<_>, _>>()?;
                    source.wave = match (name.trim().to_ascii_uppercase().as_str(), values.as_slice()) {
                        ("PULSE", [low, high, delay, rise, fall, width, period]) => {
                            if !dc {
                                source.dc = *low;
                            }
                            Wave::Pulse { low: *low, high: *high, delay: *delay, rise: *rise, fall: *fall, width: *width, period: *period }
                        }
                        ("SIN", [offset, amplitude, hz, options @ ..]) if options.len() <= 3 => {
                            if !dc {
                                source.dc = *offset;
                            }
                            Wave::Sine {
                                offset: *offset,
                                amplitude: *amplitude,
                                hz: *hz,
                                delay: options.first().copied().unwrap_or_default(),
                                damping: options.get(1).copied().unwrap_or_default(),
                                phase_deg: options.get(2).copied().unwrap_or_default(),
                            }
                        }
                        _ => {
                            return Err(
                                "Use PULSE(low high delay rise fall width period) or SIN(offset amplitude frequency [delay damping phase]).".into()
                            );
                        }
                    };
                    rest = &[];
                } else if !dc && rest.len() == 1 {
                    source.dc = scalar(word)?;
                    rest = &[];
                } else {
                    return Err("Use a DC value, AC magnitude and phase, and an optional PULSE or SIN waveform.".into());
                }
            }
        }
        source.clause()?;
        Ok(source)
    }

    /// Validate the settings and write the parameters after the source terminals.
    pub fn clause(self) -> Result<String, String> {
        if [self.dc, self.ac, self.phase_deg].iter().any(|value| !value.is_finite()) || self.ac < 0.0 {
            return Err("Use finite source settings and a nonnegative AC magnitude.".into());
        }
        Ok(format!("DC {} AC {} {}{}", number(self.dc), number(self.ac), number(self.phase_deg), self.wave.clause()?))
    }
}

/// Limit SPICE input to one bounded card or element clause.
pub fn validate_line(text: &str) -> Result<(), String> {
    if text.is_empty() || text.len() > 512 || text.contains(['\n', '\r']) {
        return Err("Enter one SPICE line of at most 512 bytes.".into());
    }
    Ok(())
}

/// Read a finite number with an optional SPICE scale suffix.
pub fn scalar(text: &str) -> Result<f64, String> {
    let suffix = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let ending = text[suffix.len()..].to_ascii_lowercase();
    // A trailing e in an exponent is rejected by the float parser. Unit text
    // after a scale letter follows normal SPICE suffix conventions.
    let scale = match ending.as_str() {
        "" | "v" | "s" | "hz" => 1.0,
        suffix if suffix.starts_with("meg") => 1e6,
        suffix if suffix.starts_with('t') => 1e12,
        suffix if suffix.starts_with('g') => 1e9,
        suffix if suffix.starts_with('k') => 1e3,
        suffix if suffix.starts_with('m') => 1e-3,
        suffix if suffix.starts_with('u') => 1e-6,
        suffix if suffix.starts_with('n') => 1e-9,
        suffix if suffix.starts_with('p') => 1e-12,
        suffix if suffix.starts_with('f') => 1e-15,
        _ => return Err(format!("Invalid SPICE number {text}.")),
    };
    suffix.parse::<f64>().ok().map(|value| value * scale).filter(|value| value.is_finite()).ok_or_else(|| format!("Invalid SPICE number {text}."))
}

/// Write a finite number with a readable SPICE scale suffix.
pub fn number(value: f64) -> String {
    for (scale, suffix) in
        [(1e12, "t"), (1e9, "g"), (1e6, "meg"), (1e3, "k"), (1.0, ""), (1e-3, "m"), (1e-6, "u"), (1e-9, "n"), (1e-12, "p"), (1e-15, "f")]
    {
        if value.abs() >= scale {
            return format!("{}{suffix}", value / scale);
        }
    }
    format!("{value:e}")
}

/// Validated project-owned settings. The private value is finite and therefore has reflexive equality.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "VoltageSource", into = "VoltageSource")]
pub struct SourceSettings(VoltageSource);

impl Eq for SourceSettings {}

impl TryFrom<VoltageSource> for SourceSettings {
    type Error = String;

    fn try_from(value: VoltageSource) -> Result<Self, Self::Error> {
        value.clause()?;
        Ok(Self(value))
    }
}

impl From<SourceSettings> for VoltageSource {
    fn from(value: SourceSettings) -> Self {
        value.0
    }
}

/// Command schema for the complete source settings, or null to restore the inherited default.
pub(crate) fn schema() -> serde_json::Value {
    use serde_json::json;
    let variant = |name: &str, fields: &[&str]| {
        let properties: serde_json::Map<_, _> = fields.iter().map(|name| ((*name).to_owned(), json!({"type":"number"}))).collect();
        json!({"type":"object","properties":{name:{"type":"object","properties":properties,"required":fields,"additionalProperties":false}},
            "required":[name],"additionalProperties":false})
    };
    json!({"oneOf":[{"type":"null"},{"type":"object","properties":{
        "dc":{"type":"number"},"ac":{"type":"number","minimum":0},"phase_deg":{"type":"number"},
        "wave":{"oneOf":[{"type":"string","const":"Constant"},
            variant("Pulse",&["low","high","delay","rise","fall","width","period"]),
            variant("Sine",&["offset","amplitude","hz","delay","damping","phase_deg"])]}
    },"required":["dc","ac","phase_deg","wave"],"additionalProperties":false}]})
}
