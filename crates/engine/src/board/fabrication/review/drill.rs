use super::{CoordinateFrame, Layer, LayerRole, Mark, Tool, add, decimal, xy};
use crate::board::finished_hole::{FinishedHole, Tolerance};
use std::collections::BTreeMap;

/// Read the writer's absolute metric Excellon drill hits and tool declarations.
/// Require one TYPE declaration and agreement with any XNC file function.
/// Read the tolerance and press-fit attributes of the tools they precede.
/// Accept the writer’s bounded linear slot cycle and legacy files without XNC attributes.
pub(super) fn read(text: &str, budget: &mut usize) -> Result<(Layer, CoordinateFrame), String> {
    let mut lines = text.lines();
    if lines.next() != Some("M48") {
        return Err("Expected an Excellon header".into());
    }
    let (mut role, mut format, mut metric) = (None, false, false);
    let mut frame = None;
    let mut function = None;
    let mut tools = BTreeMap::<u32, Tool>::new();
    let mut finished = FinishedHole::default();
    loop {
        let record = lines.next().ok_or("Incomplete Excellon header")?;
        if let Some(value) = record.strip_prefix("; #@! TF.SameCoordinates,") {
            if frame.replace(CoordinateFrame::parse(value)?).is_some() {
                return Err("Duplicate drill coordinate frame declaration".into());
            }
            continue;
        }
        if let Some(value) = record.strip_prefix("; #@! TF.FileFunction,") {
            if function.replace(file_function(value)?).is_some() {
                return Err("Duplicate XNC drill file function".into());
            }
            continue;
        }
        if let Some(value) = record.strip_prefix("; #@! TA.DrillTolerance,") {
            let (plus, minus) = value.split_once(',').ok_or("Invalid drill tolerance")?;
            finished.tolerance = Some(Tolerance { plus_nm: decimal(plus)?, minus_nm: decimal(minus)? });
            continue;
        }
        if let Some(value) = record.strip_prefix("; #@! TA.AperFunction,") {
            finished.press_fit = value == "ComponentDrill,PressFit";
            continue;
        }
        if record == "; #@! TD" {
            finished = FinishedHole::default();
            continue;
        }
        match record {
            "%" => break,
            "FMAT,2" => format = true,
            "METRIC" => metric = true,
            "; TYPE=PLATED" if role.is_none() => role = Some(LayerRole::PlatedDrill),
            "; TYPE=NON_PLATED" if role.is_none() => role = Some(LayerRole::NonPlatedDrill),
            c if c.starts_with("; TYPE=") => return Err("Invalid or duplicate drill plating declaration".into()),
            c if c.starts_with(';') || c.is_empty() => {}
            c => {
                let (number, diameter) = c.strip_prefix('T').and_then(|s| s.split_once('C')).ok_or("Unsupported Excellon header record")?;
                let number = number.parse::<u32>().map_err(|_| "Invalid drill tool number")?;
                let diameter_nm = decimal(diameter)?;
                let finished_hole = (finished != FinishedHole::default()).then_some(finished);
                if number == 0
                    || diameter_nm <= 0
                    || tools.len() >= 65_536
                    || tools.insert(number, Tool { number, diameter_nm, finished_hole, hits: 0 }).is_some()
                {
                    return Err("Invalid or duplicate drill tool".into());
                }
            }
        }
    }
    let role = role.ok_or("Drill plating is unspecified")?;
    if function.is_some_and(|(function, _)| function != role) {
        return Err("XNC drill file function disagrees with the TYPE plating declaration".into());
    }
    if !format || !metric || lines.next() != Some("G90") || lines.next() != Some("G05") {
        return Err("Expected absolute metric coordinates in drill mode".into());
    }
    let mut active = None;
    let mut marks = Vec::new();
    loop {
        let record = lines.next().ok_or("Missing Excellon end record")?;
        if record == "M30" {
            break;
        }
        if let Some(t) = record.strip_prefix('T') {
            let number = t.parse::<u32>().map_err(|_| "Invalid drill tool selection")?;
            if !tools.contains_key(&number) {
                return Err("Undefined drill tool".into());
            }
            active = Some(number);
        } else {
            let tool = active.and_then(|id| tools.get_mut(&id)).ok_or("No active drill tool")?;
            let ends = if let Some(start) = record.strip_prefix("G00") {
                let start = xy(start, decimal)?;
                if lines.next() != Some("M15") {
                    return Err("Expected tool down for a linear slot".into());
                }
                let end = xy(lines.next().and_then(|line| line.strip_prefix("G01")).ok_or("Missing linear slot endpoint")?, decimal)?;
                if start == end || lines.next() != Some("M16") || lines.next() != Some("G05") {
                    return Err("Invalid linear slot or missing return to drill mode".into());
                }
                [start, end]
            } else {
                [xy(record, decimal)?; 2]
            };
            add(&mut marks, Mark::Stroke { ends, diameter_nm: tool.diameter_nm }, budget)?;
            tool.hits += 1;
        }
    }
    if lines.any(|line| !line.trim().is_empty()) {
        return Err("Unexpected records after Excellon end".into());
    }
    let drilled = function.and_then(|(_, span)| span);
    let layer = Layer {
        name: String::new(),
        role,
        copper: None,
        drilled,
        panel_copies: super::super::panel_copies(text),
        marks,
        tools: tools.into_values().collect(),
        pads: Vec::new(),
    };
    Ok((layer, frame.unwrap_or(CoordinateFrame::Legacy)))
}

/// Recognize the writer's drill file functions with their copper layer span: through holes from
/// layer 1, and plated blind or buried via holes between any two layers. The span is returned only
/// for blind and buried holes; through holes join every copper layer.
fn file_function(value: &str) -> Result<(LayerRole, Option<[u8; 2]>), String> {
    let fields: Vec<_> = value.splitn(5, ',').collect();
    let [plating, first, last, kind] = fields.as_slice() else {
        return Err("Unsupported XNC drill file function".into());
    };
    let layer = |text: &str| text.parse::<u8>().ok().filter(|layer| (1..=64).contains(layer));
    let (Some(first), Some(last)) = (layer(first), layer(last)) else {
        return Err("Invalid XNC drill file function layer span".into());
    };
    match (*plating, *kind) {
        ("Plated", "PTH") | ("NonPlated", "NPTH") if first != 1 => Err("Invalid XNC drill file function layer span".into()),
        ("Plated", "Blind" | "Buried") if first >= last => Err("Invalid XNC drill file function layer span".into()),
        ("Plated", "PTH") => Ok((LayerRole::PlatedDrill, None)),
        ("Plated", "Blind" | "Buried") => Ok((LayerRole::PlatedDrill, Some([first, last]))),
        ("NonPlated", "NPTH") => Ok((LayerRole::NonPlatedDrill, None)),
        _ => Err("Unsupported XNC drill file function".into()),
    }
}
