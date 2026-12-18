//! Bounded recognition of variable tokens; context and expansion belong to the host.

/// Borrow one complete `${name}` token at the start of a string. Names may include a
/// component/field separator, but no nested braces, control characters or more than 256 bytes.
/// Inspection stops after the maximum token length, even for a very long malformed input.
pub fn variable_at(text: &str) -> Option<(&str, &str)> {
    let body = text.strip_prefix("${")?;
    let close = body.bytes().take(257).position(|byte| byte == b'}')?;
    let name = &body[..close];
    (!name.is_empty() && !name.chars().any(|c| c.is_control() || matches!(c, '{' | '}'))).then_some((name, &text[..close + 3]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTF-8 names and component-field references retain exact borrowed token boundaries.
    #[test]
    fn tokens_preserve_names_and_following_text() {
        assert_eq!(variable_at("${R1:VALUE} suffix"), Some(("R1:VALUE", "${R1:VALUE}")));
        assert_eq!(variable_at("${Ω} rest"), Some(("Ω", "${Ω}")));
        assert_eq!(variable_at(&format!("${{{}}}", "x".repeat(256))).map(|(name, _)| name.len()), Some(256));
    }

    /// Malformed or oversized tokens stay literal instead of becoming executable lookups.
    #[test]
    fn invalid_tokens_are_not_recognized() {
        for input in ["${}", "${missing", "${bad${nested}}", "${line\nbreak}"] {
            assert_eq!(variable_at(input), None);
        }
        assert_eq!(variable_at(&format!("${{{}}}", "x".repeat(257))), None);
    }
}
