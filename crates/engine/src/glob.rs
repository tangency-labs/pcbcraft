//! Whole-name `*`/`?` globs for read-only candidate previews. A pattern is never saved; it only
//! lists matches for a person or client to review before an explicit edit.

use std::collections::BTreeMap;

/// The longest accepted pattern, in characters, matching the net-name limit.
pub const MAX_PATTERN_CHARS: usize = 200;

/// Bit-vector words covering every accepted pattern length (200 chars -> 201 states -> 4 words)
/// on the stack, avoiding per-name heap allocations during preview scans.
const STACK_WORDS: usize = (MAX_PATTERN_CHARS + 1).div_ceil(64);

/// Accept 1–200 characters without control characters, so a pattern follows the name limits.
pub(crate) fn validate_pattern(pattern: &str) -> Result<(), String> {
    if pattern.is_empty() || pattern.chars().count() > MAX_PATTERN_CHARS || pattern.chars().any(char::is_control) {
        return Err(format!("Patterns must contain 1–{MAX_PATTERN_CHARS} characters without control characters."));
    }
    Ok(())
}

/// A compiled `*`/`?` glob. Matching is case-sensitive and covers the whole name: `*` takes any
/// run of characters including none, `?` exactly one, and every other character only itself;
/// there is no escape. Every pattern position is one bit, and a name is read once, moving all
/// positions together, so a name costs its length times the pattern's 64-bit word count (four at
/// 200 characters) however the stars are placed. Nothing backtracks.
#[derive(Clone, Debug)]
pub(crate) struct Glob {
    /// The accepting position: the pattern length after runs of `*` are collapsed.
    end: usize,
    /// Positions holding `*`.
    star: Vec<u64>,
    /// Rows of positions a character may step past, one word list after another: row 0 holds
    /// the `?` positions, and each literal of the pattern has a row of its own positions plus those.
    steps: Vec<u64>,
    /// The row of each ASCII character; names are mostly ASCII, so most lookups are one index.
    ascii: [usize; 128],
    /// The row of every other character in the pattern.
    other: BTreeMap<char, usize>,
}

impl Glob {
    /// Compile a pattern. `**` matches what `*` matches, so runs collapse to one star.
    pub(crate) fn new(pattern: &str) -> Self {
        let mut chars: Vec<char> = Vec::new();
        for c in pattern.chars() {
            if c != '*' || chars.last() != Some(&'*') {
                chars.push(c);
            }
        }
        let words = (chars.len() + 1).div_ceil(64);
        let mut glob = Self { end: chars.len(), star: vec![0; words], steps: vec![0; words], ascii: [0; 128], other: BTreeMap::new() };
        for (at, c) in chars.iter().enumerate() {
            let (word, bit) = (at / 64, 1 << (at % 64));
            match *c {
                '*' => glob.star[word] |= bit,
                '?' => glob.steps[word] |= bit,
                c => {
                    let row = glob.row_of(c).unwrap_or_else(|| {
                        let row = glob.steps.len() / words;
                        glob.steps.extend(std::iter::repeat_n(0, words));
                        match usize::try_from(u32::from(c)).ok().filter(|code| *code < 128) {
                            Some(code) => glob.ascii[code] = row,
                            None => {
                                glob.other.insert(c, row);
                            }
                        }
                        row
                    });
                    glob.steps[row * words + word] |= bit;
                }
            }
        }
        // A `?` position takes every character, so every literal row holds it too.
        for row in 1..glob.steps.len() / words {
            for word in 0..words {
                glob.steps[row * words + word] |= glob.steps[word];
            }
        }
        glob
    }

    /// The row of a literal character, if the pattern has one.
    fn row_of(&self, c: char) -> Option<usize> {
        match usize::try_from(u32::from(c)).ok().filter(|code| *code < 128) {
            Some(code) => Some(self.ascii[code]).filter(|row| *row != 0),
            None => self.other.get(&c).copied(),
        }
    }

    /// Whether the whole name matches the whole pattern.
    pub(crate) fn matches(&self, name: &str) -> bool {
        let words = self.star.len();
        let (mut active_stack, mut next_stack) = ([0u64; STACK_WORDS], [0u64; STACK_WORDS]);
        let (mut active_heap, mut next_heap);
        let (mut active, mut next): (&mut [u64], &mut [u64]) = if words <= STACK_WORDS {
            (&mut active_stack[..words], &mut next_stack[..words])
        } else {
            active_heap = vec![0; words];
            next_heap = vec![0; words];
            (&mut active_heap, &mut next_heap)
        };
        active[0] = 1;
        self.skip_stars(active);
        for c in name.chars() {
            let steps = &self.steps[self.row_of(c).unwrap_or(0) * words..][..words];
            let mut carry = 0;
            for (word, slot) in next.iter_mut().enumerate() {
                // A `?` or the same literal moves on by one; a `*` also stays where it is.
                let step = active[word] & steps[word];
                *slot = (step << 1) | carry | (active[word] & self.star[word]);
                carry = step >> 63;
            }
            std::mem::swap(&mut active, &mut next);
            self.skip_stars(active);
            if active.iter().all(|word| *word == 0) {
                return false;
            }
        }
        (active[self.end / 64] >> (self.end % 64)) & 1 == 1
    }

    /// A `*` may also match nothing, so each active star activates the position after it. Runs
    /// of stars were collapsed, so one shift reaches every position a star can skip to.
    fn skip_stars(&self, active: &mut [u64]) {
        let mut carry = 0;
        for (word, bits) in active.iter_mut().enumerate() {
            let stars = *bits & self.star[word];
            *bits |= (stars << 1) | carry;
            carry = stars >> 63;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Glob, MAX_PATTERN_CHARS, validate_pattern};

    fn glob_matches(pattern: &str, name: &str) -> bool {
        Glob::new(pattern).matches(name)
    }

    /// Globs match whole names, case-sensitively; `*` takes any run including none, `?` exactly
    /// one character, and every other character, brackets included, only itself.
    #[test]
    fn globs_are_case_sensitive_and_anchored() {
        for (pattern, name, expected) in [
            ("VBUS*", "VBUS", true),
            ("VBUS*", "VBUS_IN", true),
            ("VBUS*", "vbus", false),
            ("VBUS*", "XVBUS", false),
            ("VBUS", "VBUS2", false),
            ("?BUS", "VBUS", true),
            ("?BUS", "BUS", false),
            ("*_IN", "USB_IN", true),
            ("*", "", true),
            ("a*b*c", "aXXbYYc", true),
            ("a*b*c", "aXXbYY", false),
            ("**x", "x", true),
            ("Ω*", "Ωnet", true),
            ("[A]", "[A]", true),
            ("D?_*", "D+_P", true),
            ("*?", "", false),
            ("a*?*b", "ab", false),
            ("a*?*b", "axb", true),
            ("µ*Ω", "µVΩ", true),
            ("?Ω", "µΩ", true),
            ("Ω*", "µΩ", false),
        ] {
            assert_eq!(glob_matches(pattern, name), expected, "{pattern} vs {name}");
        }
    }

    /// The costliest inputs under the limits still decide correctly: 200-character patterns
    /// that a backtracking matcher would retry at every star, positions past the first 64-bit
    /// word, and stars that must stretch across most of a 200-character name.
    #[test]
    fn long_patterns_match_across_words() {
        let name = "a".repeat(MAX_PATTERN_CHARS);
        let tail = format!("*{}b", "a".repeat(MAX_PATTERN_CHARS - 2));
        assert!(!glob_matches(&tail, &name));
        assert!(glob_matches(&tail, &format!("{}b", "a".repeat(MAX_PATTERN_CHARS - 1))));
        let stars = "a*".repeat(MAX_PATTERN_CHARS / 2);
        assert!(glob_matches(&stars, &name));
        assert!(!glob_matches(&stars, &"a".repeat(MAX_PATTERN_CHARS / 2 - 1)));
        let mut late = "?".repeat(130);
        late.push('Z');
        late.push('*');
        assert!(glob_matches(&late, &format!("{}Z{}", "x".repeat(130), "y".repeat(60))));
        assert!(!glob_matches(&late, &format!("{}Y{}", "x".repeat(130), "y".repeat(60))));
        assert!(glob_matches(&"?".repeat(MAX_PATTERN_CHARS), &name));
        assert!(!glob_matches(&"?".repeat(MAX_PATTERN_CHARS), &name[1..]));
        // Explicit 64-bit word boundary transitions: star or `?` at bit 63 and bit 64.
        let star_63 = format!("{}*", "a".repeat(63));
        assert!(glob_matches(&star_63, &"a".repeat(63)));
        assert!(glob_matches(&star_63, &format!("{}xyz", "a".repeat(63))));
        assert!(!glob_matches(&star_63, &"a".repeat(62)));
        let star_63_tail = format!("{}*b", "a".repeat(63));
        assert!(glob_matches(&star_63_tail, &format!("{}b", "a".repeat(63))));
        assert!(glob_matches(&star_63_tail, &format!("{}zzz_b", "a".repeat(63))));
        assert!(!glob_matches(&star_63_tail, &format!("{}c", "a".repeat(63))));
        let star_64_tail = format!("{}*b", "a".repeat(64));
        assert!(glob_matches(&star_64_tail, &format!("{}b", "a".repeat(64))));
        assert!(glob_matches(&star_64_tail, &format!("{}zzz_b", "a".repeat(64))));
        assert!(!glob_matches(&star_64_tail, &format!("{}b", "a".repeat(63))));
        let q_63 = format!("{}?", "a".repeat(63));
        assert!(glob_matches(&q_63, &format!("{}Ω", "a".repeat(63))));
        assert!(!glob_matches(&q_63, &"a".repeat(63)));
        let unicode_max = "é".repeat(MAX_PATTERN_CHARS);
        assert!(glob_matches(&unicode_max, &unicode_max));
        assert!(!glob_matches(&unicode_max, &"é".repeat(MAX_PATTERN_CHARS - 1)));
    }

    /// Patterns are counted in characters, not bytes, and refuse empty, overlong and control input.
    #[test]
    fn pattern_limits_count_characters_and_refuse_controls() {
        let expected = format!("Patterns must contain 1–{MAX_PATTERN_CHARS} characters without control characters.");
        assert_eq!(validate_pattern(""), Err(expected.clone()));
        assert_eq!(validate_pattern(&"x".repeat(MAX_PATTERN_CHARS + 1)), Err(expected.clone()));
        assert_eq!(validate_pattern(&"é".repeat(MAX_PATTERN_CHARS)), Ok(()));
        assert_eq!(validate_pattern(&"é".repeat(MAX_PATTERN_CHARS + 1)), Err(expected.clone()));
        for c in (0..=0x9f).filter_map(char::from_u32).filter(|c| c.is_control()) {
            assert_eq!(validate_pattern(&format!("VBUS{c}")), Err(expected.clone()), "{c:?}");
        }
    }
}
