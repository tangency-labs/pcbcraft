//! Expand bus names once while retaining the boundaries of explicit subgroups.
use super::{MAX_WIDTH, vector};
use std::collections::BTreeSet;
use std::ops::Range;

/// A subgroup's name is directly usable on a receiving port. Its leaves are a
/// contiguous slice of the enclosing declaration, even for descending ranges.
pub(crate) struct Subgroup {
    pub name: String,
    pub range: Range<usize>,
}

#[derive(Default)]
pub(crate) struct Declaration {
    pub members: Vec<String>,
    pub subgroups: Vec<Subgroup>,
}

/// Join a group path and a local name without renaming anonymous groups.
fn qualify(path: &str, local: &str) -> String {
    match (path, local) {
        ("", _) => local.into(),
        (_, "") => path.into(),
        _ => format!("{path}.{local}"),
    }
}

/// Stop at structural braces or whitespace outside scalar text expressions.
/// Formatting and variable references retain their complete spelling, including
/// nested braces and any literal brackets inside them.
fn item_token(token: &str) -> Result<(usize, bool), String> {
    let mut depth = 0;
    let mut brackets = false;
    for (index, ch) in token.char_indices() {
        match ch {
            '{' if depth > 0 || pcbcraft_text::text_brace(token, index) => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            '[' | ']' => brackets = true,
            '{' | '}' => return Ok((index, brackets)),
            _ if ch.is_whitespace() => return Ok((index, brackets)),
            _ => {}
        }
    }
    if depth > 0 {
        return Err("missing closing brace in a bus member's text expression".into());
    }
    Ok((token.len(), brackets))
}

impl Declaration {
    /// Return all explicitly declared bus names, including qualified ranges.
    /// A plain range has no subgroups and retains its original grammar.
    pub fn parse(name: &str) -> Result<Self, String> {
        if !name.ends_with('}') {
            return Ok(Self { members: vector(name)?, subgroups: Vec::new() });
        }
        if name.chars().any(char::is_control) {
            return Err("bus groups cannot contain control characters".into());
        }
        let mut out = Self::default();
        let mut rest = name;
        out.read_item(&mut rest, "", 0)?;
        if !rest.is_empty() {
            return Err("unexpected text after the bus group".into());
        }
        let mut unique = BTreeSet::new();
        for member in &out.members {
            if !unique.insert(member) {
                return Err(format!("duplicate bus member {member}"));
            }
        }
        Ok(out)
    }

    /// Consume one name, range or brace-delimited list. Count leaves across
    /// the entire declaration and bound recursion even for untrusted input.
    fn read_item(&mut self, rest: &mut &str, path: &str, depth: usize) -> Result<(), String> {
        let token = *rest;
        let (len, brackets) = item_token(token)?;
        let (local, tail) = token.split_at(len);
        let start = self.members.len();
        if let Some(body) = tail.strip_prefix('{') {
            if depth >= 16 {
                return Err("a bus accepts at most 16 levels of groups".into());
            }
            if brackets {
                return Err("a group prefix cannot contain brackets".into());
            }
            let qualified = qualify(path, local);
            *rest = body.trim_start();
            loop {
                if let Some(after) = rest.strip_prefix('}') {
                    *rest = after;
                    break;
                }
                if rest.is_empty() {
                    return Err("missing closing brace on a bus group".into());
                }
                self.read_item(rest, &qualified, depth + 1)?;
                if !rest.is_empty() && !rest.starts_with('}') && !rest.starts_with(char::is_whitespace) {
                    return Err("separate bus members with spaces".into());
                }
                *rest = rest.trim_start();
            }
            if self.members.len() == start {
                return Err("a bus group needs at least one member".into());
            }
            if depth != 0 {
                let name = qualified + &token[len..token.len() - rest.len()];
                self.subgroups.push(Subgroup { name, range: start..self.members.len() });
            }
        } else {
            if depth == 0 || local.is_empty() {
                return Err("use a bus group such as USB{DP DM}".into());
            }
            *rest = tail;
            if brackets {
                let names = vector(local)?;
                self.members.extend(names.iter().map(|n| qualify(path, n)));
                self.subgroups.push(Subgroup { name: qualify(path, local), range: start..self.members.len() });
            } else {
                self.members.push(qualify(path, local));
            }
            if self.members.len() > MAX_WIDTH {
                return Err(format!("a bus carries at most {MAX_WIDTH} members"));
            }
        }
        Ok(())
    }

    /// Add branch declarations for agents without changing the ordered,
    /// flat list of resolved member nets used by existing callers.
    pub fn inspect_subgroups(&self, result: &mut serde_json::Value) {
        if !self.subgroups.is_empty() {
            result["subgroups"] =
                self.subgroups.iter().map(|s| serde_json::json!({"name":s.name, "members":self.members[s.range.clone()]})).collect();
        }
    }
}
