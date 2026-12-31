//! PCBcraft design guidance shared by MCP tools and resource readers.
//! Only documents compiled into this build are available.
use crate::{Failure, tools::failure};
use pcbcraft_engine::error_codes::ErrorCode;
use serde_json::{Value, json};

struct Skill {
    name: &'static str,
    title: &'static str,
    text: &'static str,
}

const SKILLS: &[Skill] =
    &[Skill { name: "pcbcraft-schematic", title: "Schematic design and review", text: include_str!("../../../skills/pcbcraft-schematic/SKILL.md") }];

impl Skill {
    fn uri(&self) -> String {
        format!("pcbcraft://skills/{}", self.name)
    }

    fn listing(&self) -> Value {
        json!({"uri":self.uri(), "name": self.name, "title":self.title, "mimeType":"text/markdown"})
    }
}

/// List skill names without including the full documents in the catalog.
pub(crate) fn listing() -> impl Iterator<Item = Value> {
    SKILLS.iter().map(Skill::listing)
}

pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    SKILLS.iter().map(|s| s.name)
}

/// Ready-to-use arguments for clients that start with command discovery instead of resources.
pub(crate) fn calls() -> impl Iterator<Item = Value> {
    names().map(|name| json!({"skill": name}))
}

/// Resolve only canonical URIs advertised by this build.
pub(crate) fn resource(uri: &str) -> Option<&'static str> {
    SKILLS.iter().find(|s| s.uri() == uri).map(|s| s.text)
}

/// Tools-only clients can discover names with an empty object or request one document.
/// No project state, filesystem access or editor round trip is needed.
pub(crate) fn reference(args: &Value) -> Value {
    if args.as_object().is_some_and(|map| map.is_empty()) {
        let index = json!({"skills":listing().collect::<Vec<_>>()});
        return json!({"content":[{"type":"text","text":index.to_string()}],"structuredContent":index});
    }
    if let Some(skill) = SKILLS.iter().find(|s| args["skill"] == s.name) {
        return json!({"content":[{"type":"text","text":skill.text}]});
    }
    let names = names().collect::<Vec<_>>().join(", ");
    failure(&Failure::new(ErrorCode::InvalidParams, format!("Choose a bundled PCBcraft skill from {names}.")))
}
