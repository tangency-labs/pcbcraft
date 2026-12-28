//! Check lexical budgets before building any namespace tables or a recursive XML tree.

use quick_xml::{Reader, events::Event};
use xml_stream::reader::{ParserConfig, XmlEvent};

use super::xml::MAX_XML_BYTES;
use crate::CommandError;

const MAX_DEPTH: usize = 128;
const MAX_ATTRIBUTES: usize = 128;
const MAX_NAMESPACES: usize = 64;
const MAX_NAMESPACE_BYTES: usize = 4096;

/// Raw offsets are safe in u32 because the caller caps the entire input at 16 MiB.
/// Record only potential Step ranges. Namespace resolution belongs to the validating parser.
pub(super) struct Preflight {
    declaration_end: usize,
    steps: Vec<std::ops::Range<u32>>,
}

/// Use an iterative, namespace-unaware tokenizer. Do not check attribute uniqueness here:
/// the validating parsers do that *after* the per-element limit has been enforced.
pub(super) fn preflight(text: &str) -> Result<Preflight, CommandError> {
    let mut reader = Reader::from_str(text);
    let mut depth = 0_usize;
    let mut namespaces = 0;
    let mut namespace_bytes = 0;
    let mut result = Preflight { declaration_end: 0, steps: Vec::new() };
    let mut step_start = None;
    loop {
        let start = reader.buffer_position();
        let event = reader.read_event().map_err(|_| invalid())?;
        let end = reader.buffer_position();
        match &event {
            Event::Start(tag) | Event::Empty(tag) => {
                if depth >= MAX_DEPTH {
                    return Err(CommandError::InvalidParams("IPC-2581 input exceeds the XML nesting budget".into()));
                }
                for (i, attr) in tag.attributes().with_checks(false).enumerate() {
                    if i >= MAX_ATTRIBUTES {
                        return Err(CommandError::InvalidParams("IPC-2581 input exceeds the XML attribute budget".into()));
                    }
                    let attr = attr.map_err(|_| invalid())?;
                    let key = attr.key.as_ref();
                    if key == b"xmlns" || key.starts_with(b"xmlns:") {
                        namespaces += 1;
                        namespace_bytes += key.len() + attr.value.len();
                        if namespaces > MAX_NAMESPACES || namespace_bytes > MAX_NAMESPACE_BYTES {
                            return Err(CommandError::InvalidParams("IPC-2581 input exceeds the XML namespace budget".into()));
                        }
                    }
                }
                let empty = matches!(event, Event::Empty(_));
                if depth == 3 && tag.local_name().as_ref() == b"Step" {
                    if empty {
                        result.steps.push(start as u32..end as u32);
                    } else {
                        step_start = Some(start as u32);
                    }
                }
                if !empty {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or_else(invalid)?;
                if depth == 3
                    && let Some(start) = step_start.take()
                {
                    result.steps.push(start..end as u32);
                }
            }
            Event::Decl(_) if start == 0 => result.declaration_end = end as usize,
            Event::DocType(_) => return Err(invalid()),
            Event::Eof if depth == 0 => return Ok(result),
            Event::Eof => return Err(invalid()),
            _ => {}
        }
    }
}

/// Only after the DOM reaches its node limit, validate the entire body including omitted geometry.
/// The first DOM pass already read the declaration. The input is UTF-8 text, so do not let a
/// byte-stream parser transcode it again. Splice original slices, preserving all retained markup.
impl Preflight {
    pub(super) fn without_steps(self, text: &str) -> Result<String, CommandError> {
        let mut reader = ParserConfig::new()
            .ignore_comments(false)
            .coalesce_characters(false)
            .allow_multiple_root_elements(false)
            .max_entity_expansion_length(0)
            .max_entity_expansion_depth(0)
            .max_data_length(MAX_XML_BYTES)
            .create_reader(&text.as_bytes()[self.declaration_end..]);
        let mut steps = self.steps.into_iter();
        let mut root_namespace = None;
        let mut stack_path = [false; 3];
        let mut depth = 0;
        let mut retained = String::new();
        let mut cursor = 0;
        loop {
            let event = reader.next().map_err(|_| invalid())?;
            if reader.doctype().is_some() {
                return Err(invalid());
            }
            match event {
                XmlEvent::StartElement { name, attributes, .. } => {
                    // Prefix aliases can hide duplicate expanded names from the stream reader.
                    // Check even inside a discarded Step; preflight caps this set at 128 entries.
                    if attributes.len() > 1 {
                        let mut names = std::collections::BTreeSet::new();
                        for attr in &attributes {
                            if !names.insert((&attr.name.namespace, &attr.name.local_name)) {
                                return Err(invalid());
                            }
                        }
                    }
                    if depth == 0 {
                        root_namespace.clone_from(&name.namespace);
                    }
                    if depth < stack_path.len() {
                        stack_path[depth] = name.namespace == root_namespace && name.local_name == ["IPC-2581", "Ecad", "CadData"][depth];
                    } else if depth == stack_path.len() && name.local_name == "Step" {
                        let range = steps.next().ok_or_else(invalid)?;
                        if stack_path == [true; 3] && name.namespace == root_namespace {
                            retained.push_str(text.get(cursor..range.start as usize).ok_or_else(invalid)?);
                            cursor = range.end as usize;
                        }
                    }
                    depth += 1;
                }
                XmlEvent::EndElement { .. } => depth -= 1,
                XmlEvent::EndDocument => break,
                _ => {}
            }
        }
        if cursor == 0 || steps.next().is_some() {
            return Err(invalid());
        }
        retained.push_str(text.get(cursor..).ok_or_else(invalid)?);
        Ok(retained)
    }
}

/// Preserve the public refusal category without exposing positions, attribute values or XML excerpts.
fn invalid() -> CommandError {
    CommandError::InvalidParams("IPC-2581 input is not bounded, well-formed XML without a DTD".into())
}
