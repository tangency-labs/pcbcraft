//! Bounded XML attribute output; no external entities, file access or transport.

use crate::CommandError;

pub(super) const MAX_XML_BYTES: usize = 16 * 1024 * 1024;

/// Small writer for the stack-only vocabulary. Attribute data is always escaped and bounded.
pub(super) struct Xml {
    pub(super) text: String,
}

impl Xml {
    /// Start a UTF-8 document. No schema or example content is embedded.
    pub(super) fn new() -> Self {
        Self { text: "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n".into() }
    }

    /// Append an element and validated XML 1.0 attributes; refuse over-budget output.
    pub(super) fn tag(&mut self, name: &str, attributes: &[(&str, String)], empty: bool) -> Result<(), CommandError> {
        self.push("<")?;
        self.push(name)?;
        for (key, value) in attributes {
            self.push(" ")?;
            self.push(key)?;
            self.push("=\"")?;
            for ch in value.chars() {
                let mut bytes = [0; 4];
                let escaped = match ch {
                    '&' => "&amp;",
                    '<' => "&lt;",
                    '"' => "&quot;",
                    '\n' => "&#xA;",
                    '\r' => "&#xD;",
                    '\t' => "&#x9;",
                    '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}' => ch.encode_utf8(&mut bytes),
                    _ => return Err(CommandError::InvalidParams("stack data contains a character XML 1.0 cannot represent".into())),
                };
                self.push(escaped)?;
            }
            self.push("\"")?;
        }
        self.push(if empty { "/>\n" } else { ">\n" })
    }

    /// Close a statically chosen element, refusing delimiters that exceed the output budget.
    pub(super) fn end(&mut self, name: &str) -> Result<(), CommandError> {
        self.push("</")?;
        self.push(name)?;
        self.push(">\n")
    }

    /// Count serialized UTF-8 bytes before appending, including escaped data and XML punctuation.
    fn push(&mut self, text: &str) -> Result<(), CommandError> {
        if self.text.len().saturating_add(text.len()) > MAX_XML_BYTES {
            return Err(CommandError::Unavailable("IPC-2581 output exceeds the XML byte budget".into()));
        }
        self.text.push_str(text);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exercise the private writer's byte boundary without allocating a large authored setup.
    fn remaining(bytes: usize) -> Xml {
        Xml { text: " ".repeat(MAX_XML_BYTES - bytes) }
    }

    /// Both start-tag endings must accept the last byte and refuse the first byte over budget.
    #[test]
    fn tag_delimiters_count_toward_the_exact_byte_limit() {
        for (empty, markup) in [(false, "<x>\n"), (true, "<x/>\n")] {
            let mut last_good = remaining(markup.len());
            last_good.tag("x", &[], empty).unwrap();
            assert_eq!(last_good.text.len(), MAX_XML_BYTES);
            assert!(last_good.text.ends_with(markup));
            let mut first_bad = remaining(markup.len() - 1);
            assert!(matches!(first_bad.tag("x", &[], empty), Err(CommandError::Unavailable(message)) if message.contains("XML byte budget")));
            assert!(first_bad.text.len() <= MAX_XML_BYTES);
        }
    }

    /// Empty attributes, UTF-8 data and expanding escapes include the final quote and tag ending.
    #[test]
    fn attribute_serialization_counts_utf8_and_escaped_bytes() {
        for (value, escaped) in [("", ""), ("é&\"\r\n\t<", "é&amp;&quot;&#xD;&#xA;&#x9;&lt;")] {
            let markup = format!("<x a=\"{escaped}\"/>\n");
            let attributes = [("a", value.into())];
            let mut last_good = remaining(markup.len());
            last_good.tag("x", &attributes, true).unwrap();
            assert_eq!(last_good.text.len(), MAX_XML_BYTES);
            assert!(last_good.text.ends_with(&markup));
            let mut first_bad = remaining(markup.len() - 1);
            assert!(matches!(first_bad.tag("x", &attributes, true), Err(CommandError::Unavailable(message)) if message.contains("XML byte budget")));
            assert!(first_bad.text.len() <= MAX_XML_BYTES);
        }
    }

    /// Closing elements cannot bypass the same limit after the final attribute was accepted.
    #[test]
    fn closing_tags_count_toward_the_exact_byte_limit() {
        let mut last_good = remaining("</x>\n".len());
        last_good.end("x").unwrap();
        assert_eq!(last_good.text.len(), MAX_XML_BYTES);
        assert!(last_good.text.ends_with("</x>\n"));
        let mut first_bad = remaining("</x>\n".len() - 1);
        assert!(matches!(first_bad.end("x"), Err(CommandError::Unavailable(message)) if message.contains("XML byte budget")));
        assert!(first_bad.text.len() <= MAX_XML_BYTES);
    }

    /// XML 1.0 character boundaries and escaped attribute whitespace preserve their actual values.
    #[test]
    fn xml_character_boundaries_are_not_silently_replaced() {
        let value = "\t\n\r \u{D7FF}\u{E000}\u{FFFD}\u{10000}\u{10FFFF}";
        let mut xml = Xml::new();
        xml.tag("x", &[("a", value.into())], true).unwrap();
        let doc = roxmltree::Document::parse(&xml.text).unwrap();
        assert_eq!(doc.root_element().attribute("a"), Some(value));
        for value in ["\0", "\u{1F}", "\u{FFFE}", "\u{FFFF}"] {
            let mut xml = Xml::new();
            assert!(
                matches!(xml.tag("x", &[("a", value.into())], true), Err(CommandError::InvalidParams(message)) if message.contains("character XML 1.0 cannot represent"))
            );
        }
    }
}
