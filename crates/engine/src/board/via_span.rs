//! Blind and buried vias: the copper layers that a via runs between.
//!
//! A via without a span goes through the whole board, as every via did before spans existed, and
//! saves as it did then. A span names its first and last copper layer by their stable IDs, so it
//! keeps its meaning when layers between them are added or removed.
use super::track::Via;
use crate::{CommandError, Project};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

/// The most vias named in one message; the rest are counted.
const MAX_NAMED: usize = 5;

/// The copper layers one blind or buried via runs between, both included.
///
/// Board validation orders the ends from the top and records the layers between them. Until then
/// the span covers its two ends only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViaSpan {
    start: Uuid,
    end: Uuid,
    /// The covered copper layers in stack order, derived from the board setup.
    #[serde(skip)]
    layers: Option<Arc<[Uuid]>>,
}

impl ViaSpan {
    /// The span between two copper layers of `stack`, the board's copper layers from the top, in
    /// either order. `None` when the two are the outer layers, as that via goes through the whole
    /// board. An error when a layer is not in the stack, or both are the same.
    pub fn between(start: Uuid, end: Uuid, stack: &[Uuid]) -> Result<Option<Self>, String> {
        let position = |layer: Uuid| {
            stack.iter().position(|&other| other == layer).ok_or_else(|| format!("a via span needs copper layers of this board; {layer} is not one"))
        };
        let (a, b) = (position(start)?, position(end)?);
        let (first, last) = (a.min(b), a.max(b));
        if first == last {
            return Err("a via span needs two different copper layers".into());
        }
        if last - first + 1 == stack.len() {
            return Ok(None);
        }
        Ok(Some(Self { start: stack[first], end: stack[last], layers: Some(stack[first..=last].into()) }))
    }

    /// The copper layer nearest the top of the board.
    pub fn start(&self) -> Uuid {
        self.start
    }

    /// The copper layer nearest the bottom of the board.
    pub fn end(&self) -> Uuid {
        self.end
    }

    /// The covered copper layers from the top.
    pub fn layers(&self) -> Vec<Uuid> {
        self.layers.as_ref().map_or_else(|| vec![self.start, self.end], |layers| layers.to_vec())
    }

    /// Whether the via has copper on `layer`.
    pub fn covers(&self, layer: Uuid) -> bool {
        self.layers.as_ref().map_or(layer == self.start || layer == self.end, |layers| layers.contains(&layer))
    }
}

/// The `span` parameter: an object with the two layer UUIDs, and with `through` also null.
pub(crate) fn schema(through: bool) -> Value {
    let layer = json!({"type":"string","format":"uuid"});
    let mut schema = json!({"type":"object","properties":{"start":layer,"end":layer},"required":["start","end"],"additionalProperties":false});
    if through {
        schema["type"] = json!(["object", "null"]);
    }
    schema
}

/// The two layers of a span object, or `None` when it is not one.
pub(crate) fn parse_ends(value: &Value) -> Option<(Uuid, Uuid)> {
    let fields = value.as_object().filter(|fields| fields.len() == 2)?;
    let layer = |name: &str| fields.get(name)?.as_str()?.parse().ok();
    Some((layer("start")?, layer("end")?))
}

/// Resolve the `span` parameter against the board's copper layers. An absent or null span, and one
/// that covers the whole board, is `None`.
pub(super) fn param(project: &Project, params: &Value) -> Result<Option<ViaSpan>, CommandError> {
    match params.get("span") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let (start, end) =
                parse_ends(value).ok_or_else(|| CommandError::InvalidParams("span needs the start and end copper layer UUIDs".into()))?;
            ViaSpan::between(start, end, &super::track::copper_stack(project)).map_err(CommandError::InvalidParams)
        }
    }
}

/// Read a stored span; null is refused, as a through via has no span field.
pub(super) fn stored<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<ViaSpan>, D::Error> {
    ViaSpan::deserialize(deserializer).map(Some)
}

impl Via {
    /// The copper layers the via has copper on, or `None` for every copper layer of the board.
    pub fn span_layers(&self) -> Option<Vec<Uuid>> {
        self.span.as_ref().map(ViaSpan::layers)
    }

    /// Whether the via has copper on the copper layer `layer`.
    pub fn reaches(&self, layer: Uuid) -> bool {
        self.span.as_ref().is_none_or(|span| span.covers(layer))
    }

    /// Whether some copper layer has copper of both vias.
    pub fn shares_layer(&self, other: &Self) -> bool {
        match (&self.span, &other.span) {
            (Some(a), Some(_)) => a.layers().into_iter().any(|layer| other.reaches(layer)),
            _ => true,
        }
    }
}

/// Bring every span up to date with `stack`, the board's copper layers from the top: its ends in
/// stack order, the layers between them, and no span where it covers the whole board. Refused
/// with the vias named when a span's first or last layer is not in the stack.
pub(super) fn resolve(stack: &[Uuid], vias: &mut [Via]) -> Result<(), String> {
    if vias.iter().all(|via| via.span.is_none()) {
        return Ok(());
    }
    let copper: BTreeSet<_> = stack.iter().copied().collect();
    let lost: Vec<_> = vias
        .iter()
        .filter(|via| via.span.as_ref().is_some_and(|span| !copper.contains(&span.start) || !copper.contains(&span.end)))
        .map(|via| via.id)
        .collect();
    if !lost.is_empty() {
        return Err(format!(
            "{} a copper layer that is not on the board; change or remove {} first",
            named(&lost),
            if lost.len() == 1 { "it" } else { "them" }
        ));
    }
    for via in vias {
        if let Some(span) = &via.span {
            via.span = ViaSpan::between(span.start, span.end, stack).map_err(|error| format!("via {}: {error}", via.id))?;
        }
    }
    Ok(())
}

/// The vias as the start of a sentence, such as `via A starts or ends on`.
fn named(vias: &[Uuid]) -> String {
    let mut text = vias.iter().take(MAX_NAMED).map(Uuid::to_string).collect::<Vec<_>>().join(", ");
    if vias.len() > MAX_NAMED {
        text += &format!(" and {} more", vias.len() - MAX_NAMED);
    }
    match vias.len() {
        1 => format!("via {text} starts or ends on"),
        _ => format!("vias {text} start or end on"),
    }
}

/// Stop an operation that only knows vias through the whole board, naming the first other one.
pub(super) fn require_through(vias: &[Via], operation: &str) -> Result<(), String> {
    match vias.iter().find(|via| via.span.is_some()) {
        Some(via) => Err(format!("{operation} does not support blind or buried vias yet; via {} is one", via.id)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
