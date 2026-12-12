//! Document text syntax, independent of electronics, fonts, UI state and files.
//! Authored expressions remain owned by callers; these projections never rewrite them.

mod variables;
pub use variables::variable_at;

/// Maximum nesting followed by formatting.
pub const MAX_DEPTH: usize = 8;
/// Maximum input that the formatter interprets.
pub const MAX_BYTES: usize = 64 * 1024;
/// Maximum styled runs in one formatted document string.
pub const MAX_RUNS: usize = 512;

/// Relative glyph size, baseline rise, and overbar height, in nominal capital heights.
/// A positive rise moves toward the top of a Y-up font. Overbars retain their enclosing
/// group's height when a child becomes a subscript.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Format {
    pub scale: f32,
    pub rise: f32,
    pub overbar: Option<f32>,
}

impl Default for Format {
    fn default() -> Self {
        Self { scale: 1., rise: 0., overbar: None }
    }
}

/// A borrowed span of visible text and its presentation, without an electrical identity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run<'a> {
    pub text: &'a str,
    pub format: Format,
}

/// Cheap gate for the ordinary-text path; braces alone and variables are not formatting.
pub fn has_markup(text: &str) -> bool {
    text.contains('{') && text.as_bytes().windows(2).any(|pair| matches!(pair, [b'~' | b'^' | b'_', b'{']))
}

/// Whether an opening brace introduces formatting or a variable rather than a bus group.
/// Callers must still validate actual bus members; this function only identifies text syntax.
pub fn text_brace(text: &str, opening: usize) -> bool {
    opening > 0 && text.as_bytes().get(opening) == Some(&b'{') && matches!(text.as_bytes().get(opening - 1), Some(b'~' | b'^' | b'_' | b'$'))
}

/// Project overbar, superscript and subscript groups into borrowed visible runs.
/// Unmatched groups, excess depth/runs and oversized input remain literal, never truncated.
/// Unresolved variable tokens remain atomic literals, including any braces inside them.
pub fn runs(text: &str) -> Vec<Run<'_>> {
    let plain = || vec![Run { text, format: Format::default() }];
    if text.len() > MAX_BYTES || !has_markup(text) {
        return plain();
    }
    let pairs = brace_pairs(text);
    let mut out = Vec::new();
    if collect(text, &pairs, 0, text.len(), Format::default(), 0, &mut out) { out } else { plain() }
}

/// Match braces in one linear pass, bounding memory by the already checked input budget.
fn brace_pairs(text: &str) -> Vec<usize> {
    let mut pairs = vec![usize::MAX; text.len()];
    let mut stack = Vec::new();
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'{' => stack.push(index),
            b'}' => {
                if let Some(opening) = stack.pop() {
                    pairs[opening] = index;
                }
            }
            _ => {}
        }
    }
    pairs
}

/// Emit one bounded range, descending only into complete groups at UTF-8 boundaries.
#[allow(clippy::too_many_arguments)]
fn collect<'a>(text: &'a str, pairs: &[usize], start: usize, end: usize, format: Format, depth: usize, out: &mut Vec<Run<'a>>) -> bool {
    let mut cursor = start;
    let mut plain = start;
    while cursor < end {
        let byte = text.as_bytes()[cursor];
        if matches!(byte, b'~' | b'^' | b'_' | b'$') && text.as_bytes().get(cursor + 1) == Some(&b'{') {
            let close = pairs[cursor + 1];
            if close < end {
                if byte == b'$' {
                    cursor = close + 1;
                    continue;
                }
                if depth < MAX_DEPTH {
                    if !push(text, plain, cursor, format, out) {
                        return false;
                    }
                    let first = out.len();
                    let mut child = format;
                    match byte {
                        b'~' => child.overbar = Some(format.overbar.unwrap_or(f32::NEG_INFINITY).max(format.rise + format.scale * 1.1)),
                        b'^' => {
                            child.rise += format.scale * 0.55;
                            child.scale *= 0.7;
                        }
                        b'_' => {
                            child.rise -= format.scale * 0.3;
                            child.scale *= 0.7;
                        }
                        _ => {}
                    }
                    if !collect(text, pairs, cursor + 2, close, child, depth + 1, out) {
                        return false;
                    }
                    if byte == b'~' {
                        let height =
                            out[first..].iter().fold(child.overbar.unwrap_or(0.), |height, run| height.max(run.format.rise + run.format.scale * 1.1));
                        for run in &mut out[first..] {
                            run.format.overbar = Some(height);
                        }
                    }
                    cursor = close + 1;
                    plain = cursor;
                    continue;
                }
                // A complete over-depth group stays wholly literal rather than re-entering it.
                cursor = close + 1;
                continue;
            }
        }
        // ASCII delimiters above are single bytes; non-ASCII characters advance as a whole.
        cursor += text[cursor..end].chars().next().map_or(1, char::len_utf8);
    }
    push(text, plain, end, format, out)
}

/// Append a nonempty run, refusing amplification past the run budget.
fn push<'a>(text: &'a str, start: usize, end: usize, format: Format, out: &mut Vec<Run<'a>>) -> bool {
    if start < end {
        if out.len() >= MAX_RUNS {
            return false;
        }
        out.push(Run { text: &text[start..end], format });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nested formatting keeps the parent overbar above subscripts.
    #[test]
    fn nested_formatting_keeps_the_parent_overbar_above_subscripts() {
        let r = runs("~{V_{out}} + Ω^{2}");
        assert_eq!(r.iter().map(|r| r.text).collect::<String>(), "Vout + Ω2");
        assert_eq!(r[0].format.overbar, r[1].format.overbar);
        assert!(r[1].format.rise < 0. && r[1].format.scale < 1.);
        assert!(r.last().unwrap().format.rise > 0.);
    }

    /// Malformed groups and unknown variables are not lost.
    #[test]
    fn malformed_groups_and_unknown_variables_are_not_lost() {
        for text in ["~{RESET", "${U1:VALUE}", "DATA{SDA SCL}", "plain Ω"] {
            assert_eq!(runs(text).iter().map(|r| r.text).collect::<String>(), text);
        }
        assert_eq!(runs("~{${UNKNOWN}}")[0].text, "${UNKNOWN}");
    }

    /// Hostile text and run counts fall back without truncating.
    #[test]
    fn hostile_text_and_run_counts_fall_back_without_truncating() {
        for text in ["~{".repeat(MAX_BYTES), "~{x}a".repeat(MAX_RUNS)] {
            let r = runs(&text);
            assert_eq!(r.len(), 1);
            assert_eq!(r[0].text, text);
            assert_eq!(r[0].format, Format::default());
        }
    }

    /// Brace classification separates text from bus groups.
    #[test]
    fn brace_classification_separates_text_from_bus_groups() {
        for text in ["~{RESET}", "A_{0}", "V^{2}", "${Net}"] {
            assert!(text_brace(text, text.find('{').unwrap()));
        }
        assert!(!text_brace("I2C{SDA SCL}", 3));
        assert!(!text_brace("{SDA SCL}", 0));
    }
}

#[cfg(test)]
mod overbar_tests {
    use super::*;

    /// One straight overbar clears the tallest superscript across its whole enclosing group.
    #[test]
    fn overbar_clears_superscripts_without_stepping_between_runs() {
        let runs = runs("~{V^{2}}");
        assert_eq!(runs.len(), 2);
        let height = runs[0].format.overbar.unwrap_or(0.);
        assert!(height > runs[1].format.rise + runs[1].format.scale);
        assert_eq!(runs[1].format.overbar, Some(height));
    }
}
