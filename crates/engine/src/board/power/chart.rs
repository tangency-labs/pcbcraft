//! Request-local IPC-2152 chart file contents. No built-in chart or filesystem access.
use super::*;

const MAX_ROWS: usize = 4096;

/// A single temperature slice, indexed by layer class, finished thickness and width.
pub(super) struct Chart<'a> {
    pub(super) source: &'a str,
    pub(super) rise: &'a str,
    curves: BTreeMap<(&'a str, i64), BTreeMap<i64, &'a str>>,
}

// Canonical, nonnegative decimals sort by whole digit count, then lexicographically.
// Keep exact equality even when two capacities would round to the same f64.
pub(super) fn greater(a: &str, b: &str) -> bool {
    let key = |s: &str| s.find('.').unwrap_or(s.len());
    (key(a), a) > (key(b), b)
}

fn positive(value: &Value) -> Result<&str, &'static str> {
    value.as_str().filter(|s| decimal(s) && !s.starts_with('-') && *s != "0").ok_or("expected a positive canonical decimal string")
}

pub(super) fn parse(method: &Value) -> Result<Option<Chart<'_>>, &'static str> {
    let fields = method.as_object().ok_or("expected a capacity method object")?;
    match method["name"].as_str() {
        Some("ipc2221_v1") if fields.len() == 1 => return Ok(None),
        Some("ipc2152_v1") => (),
        _ => return Err("expected ipc2221_v1 without a chart or ipc2152_v1 with a chart file"),
    }
    let file = method.get("chart_file").ok_or("IPC-2152 needs a user-supplied chart_file; no chart data is bundled")?;
    if fields.len() != 2 || file.as_object().is_none_or(|obj| obj.len() != 3) {
        return Err("expected only source, rise_k and rows in chart_file and only name and chart_file in method");
    }
    let source = file["source"].as_str().filter(|s| !s.trim().is_empty() && s.chars().count() <= 128).ok_or("expected a chart source ID")?;
    let rise = positive(&file["rise_k"])?;
    let rows = file["rows"].as_array().filter(|r| (1..=MAX_ROWS).contains(&r.len())).ok_or("expected 1 to 4096 chart rows")?;
    let mut chart = Chart { source, rise, curves: BTreeMap::new() };
    for row in rows {
        if row.as_object().is_none_or(|obj| obj.len() != 4) {
            return Err("expected layer_class, thickness_nm, width_nm and capacity_a in each row");
        }
        let class = row["layer_class"].as_str().filter(|s| matches!(*s, "inner" | "outer")).ok_or("expected inner or outer copper")?;
        let nm = |key: &str| row[key].as_i64().filter(|n| *n > 0).ok_or("expected positive whole nanometres");
        let curve = chart.curves.entry((class, nm("thickness_nm")?)).or_default();
        if curve.insert(nm("width_nm")?, positive(&row["capacity_a"])?).is_some() {
            return Err("duplicate chart width for the same copper class and thickness");
        }
    }
    for curve in chart.curves.values() {
        if !curve.values().is_sorted_by(|a, b| !greater(a, b)) {
            return Err("chart capacity must not decrease with increasing width");
        }
    }
    Ok(Some(chart))
}

impl<'a> Chart<'a> {
    /// Use the narrower bounding point, never extrapolate beyond the chart.
    pub(super) fn lookup(&self, class: CopperClass, thickness: i64, width: i64) -> Option<&'a str> {
        let curve = self.curves.get(&(class.as_str(), thickness))?;
        curve.range(width..).next()?;
        curve.range(..=width).next_back().map(|(_, capacity)| *capacity)
    }
}

/// Validate a request before resolving its project or target.
pub(crate) fn validate(value: &Value) -> Result<(), &'static str> {
    parse(value).map(|_| ())
}

/// Command contract for selecting the default formula or supplying a chart.
pub(crate) fn schema() -> Value {
    let nm = json!({"type":"integer","minimum":1,"maximum":i64::MAX});
    let decimal = json!({"type":"string","maxLength":38});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["name"],"properties":{"name":{"const":"ipc2221_v1"}}},
        {"type":"object","additionalProperties":false,"required":["name","chart_file"],"properties":{
            "name":{"const":"ipc2152_v1"},
            "chart_file":{"type":"object","additionalProperties":false,"required":["source","rise_k","rows"],"properties":{
                "source":{"type":"string","minLength":1,"maxLength":128},"rise_k":decimal,
                "rows":{"type":"array","minItems":1,"maxItems":MAX_ROWS,"items":{
                    "type":"object","additionalProperties":false,"required":["layer_class","thickness_nm","width_nm","capacity_a"],
                    "properties":{"layer_class":{"type":"string","enum":["inner","outer"]},"thickness_nm":nm,"width_nm":nm,"capacity_a":decimal}
                }}
            }}
        }}
    ]})
}
