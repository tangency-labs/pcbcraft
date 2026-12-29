//! Which net names a KiCad net class pattern covers.
//!
//! The rules were found by running KiCad 10.0.8's `kicad-cli pcb drc` on small boards written
//! for this. A name is covered when the pattern matches it as a `*`/`?` wildcard or as a regular
//! expression, so `NET_A?` covers `NET_AB` and also `NET_A`. Both are case-sensitive and cover
//! the whole name. A pattern that is a vector bus name (`D[0..3]`) or an unprefixed bus group
//! (`{SCL SDA}`) stands for its members, each a pattern of its own.

use crate::glob::{Glob, MAX_PATTERN_CHARS};

/// The most bus members one pattern may stand for.
const MAX_MEMBERS: usize = 1024;

/// The characters that give a pattern a meaning beyond its own text.
const SPECIAL: &[char] = &['*', '?', '.', '[', ']', '(', ')', '|', '^', '$', '\\', '+', '{', '}'];

/// One compiled net class pattern.
pub(super) struct Pattern {
    /// The names it covers as plain text, looked up rather than tested.
    pub(super) names: Vec<String>,
    tests: Vec<Test>,
    /// How many names and bus members were read, at most [`MAX_MEMBERS`].
    members: usize,
    /// Whether part of the pattern has a meaning this reader doesn't know, so it may cover more
    /// nets than `names` and [`covers`](Self::covers) say.
    pub(super) unread: bool,
}

/// One way for a name to match that has to be tested.
enum Test {
    Wildcard(Box<Glob>),
    Expression(Expression),
}

impl Pattern {
    /// Compile `text`. Never fails: what can't be read sets [`unread`](Self::unread).
    pub(super) fn read(text: &str) -> Self {
        let mut pattern = Self { names: Vec::new(), tests: Vec::new(), members: 0, unread: false };
        match text.strip_prefix('{').and_then(|rest| rest.strip_suffix('}')) {
            Some(members) if !members.contains(['{', '}']) => {
                pattern.names.push(text.to_owned());
                for member in members.split_whitespace() {
                    if pattern.members == MAX_MEMBERS {
                        pattern.unread = true;
                        break;
                    }
                    pattern.add_name(member);
                }
            }
            _ => pattern.add_name(text),
        }
        pattern
    }

    /// Whether `text` can only stand for itself, so reading it costs nothing.
    pub(super) fn is_plain(text: &str) -> bool {
        !text.contains(SPECIAL)
    }

    /// How many names and tests reading the pattern made, at least one.
    pub(super) fn size(&self) -> usize {
        (self.names.len() + self.tests.len()).max(1)
    }

    /// Roughly how many steps [`covers`](Self::covers) may take for each character of a name.
    pub(super) fn cost(&self) -> usize {
        let piece = |piece: &Piece| match &piece.one {
            One::Set { ranges, .. } => 1 + ranges.len(),
            One::Any | One::Char(_) => 1,
        };
        let steps = |test: &Test| match test {
            // One for each 64 positions of the longest pattern.
            Test::Wildcard(_) => 4,
            // Each alternative also sets up its own positions.
            Test::Expression(expression) => {
                expression.alternatives.iter().map(|alternative| 8 + alternative.pieces.iter().map(piece).sum::<usize>()).sum()
            }
        };
        self.tests.iter().map(steps).sum()
    }

    /// Whether a wildcard or expression covers the net `name`. `names` are not tested here.
    pub(super) fn covers(&self, name: &str) -> bool {
        self.tests.iter().any(|test| match test {
            Test::Wildcard(glob) => glob.matches(name),
            Test::Expression(expression) => expression.matches(name),
        })
    }

    /// Add a pattern that isn't a bus group: a vector's members, or the text itself.
    fn add_name(&mut self, text: &str) {
        let Some((prefix, from, to)) = vector(text) else { return self.add_text(text) };
        self.names.push(text.to_owned());
        let (low, high) = (from.min(to), from.max(to));
        let fits = usize::try_from(high - low).is_ok_and(|more| more < MAX_MEMBERS - self.members);
        if !fits || text.chars().count() > MAX_PATTERN_CHARS {
            self.members += 1;
            self.unread = true;
            return;
        }
        for member in low..=high {
            self.add_text(&format!("{prefix}{member}"));
        }
    }

    /// Add the wildcard and expression readings of `text`, or the text alone when it has neither.
    fn add_text(&mut self, text: &str) {
        self.members += 1;
        if Self::is_plain(text) {
            self.names.push(text.to_owned());
        } else if text.chars().count() > MAX_PATTERN_CHARS {
            self.unread = true;
        } else {
            self.tests.push(Test::Wildcard(Box::new(Glob::new(text))));
            match Expression::read(text) {
                Ok(expression) => self.tests.push(Test::Expression(expression)),
                Err(Unusable::Never) => {}
                Err(Unusable::Unread) => self.unread = true,
            }
        }
    }
}

/// Split a vector bus name such as `D[0..3]` into its prefix and bounds.
fn vector(text: &str) -> Option<(&str, u64, u64)> {
    let (prefix, inner) = text.strip_suffix(']')?.rsplit_once('[')?;
    let (from, to) = inner.split_once("..")?;
    let bound = |digits: &str| digits.bytes().all(|byte| byte.is_ascii_digit()).then(|| digits.parse().ok()).flatten();
    (!prefix.is_empty()).then_some((prefix, bound(from)?, bound(to)?))
}

/// Why a pattern has no usable regular expression.
#[derive(Debug, PartialEq, Eq)]
enum Unusable {
    /// It isn't a valid one, or can't match any name, so only its wildcard reading counts.
    Never,
    /// It uses a construct outside this reader's subset, such as a repeated group.
    Unread,
}

/// The regular expressions net class patterns are commonly written with: characters, `.`,
/// `[…]` sets, `\d` `\w` `\s`, the `*` `+` `?` repeats, `^`, `$`, `|` and plain groups, which only
/// enclose text, as in `Net-(J1-Pad1)`. Every position is tracked together while a name is read
/// once, so nothing backtracks.
#[derive(Debug)]
struct Expression {
    alternatives: Vec<Alternative>,
}

/// One side of a `|`.
#[derive(Debug, Default)]
struct Alternative {
    pieces: Vec<Piece>,
    /// Whether it must reach the end of the name rather than match a beginning of it.
    whole: bool,
    /// How many pieces stand before the last `^`, which can match nothing but the empty text.
    start: usize,
    /// How many pieces stand before the first `$`; those after it can match nothing either.
    end: Option<usize>,
}

/// One character test and how often it may apply.
#[derive(Debug)]
struct Piece {
    one: One,
    optional: bool,
    repeats: bool,
}

/// A test of one character.
#[derive(Debug)]
enum One {
    Any,
    Char(char),
    Set { negated: bool, ranges: Vec<(char, char)> },
}

impl One {
    /// Whether `c` passes the test.
    fn takes(&self, c: char) -> bool {
        match self {
            Self::Any => true,
            Self::Char(own) => *own == c,
            Self::Set { negated, ranges } => ranges.iter().any(|&(from, to)| (from..=to).contains(&c)) != *negated,
        }
    }
}

/// The ranges of a `\d`, `\w` or `\s` shorthand.
fn shorthand(letter: char) -> Option<&'static [(char, char)]> {
    match letter {
        'd' => Some(&[('0', '9')]),
        'w' => Some(&[('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')]),
        's' => Some(&[('\t', '\r'), (' ', ' ')]),
        _ => None,
    }
}

impl Expression {
    /// Read `text`. KiCad ties a pattern to the start of the name and its last alternative to
    /// the end, so in `NET|FOO` the first alternative also covers `NET_A`.
    fn read(text: &str) -> Result<Self, Unusable> {
        // KiCad takes braces for a bus group, never for a repeat count.
        if text.contains(['{', '}']) {
            return Err(Unusable::Never);
        }
        let mut alternatives = Vec::new();
        let mut current = Alternative::default();
        // Whether the last piece can still take a repeat, and whether it just took one.
        let (mut repeatable, mut repeated) = (false, false);
        let mut open_groups = 0usize;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let one = match c {
                '|' if open_groups > 0 => return Err(Unusable::Unread),
                '|' => {
                    alternatives.extend(std::mem::take(&mut current).trimmed());
                    (repeatable, repeated) = (false, false);
                    continue;
                }
                '^' => {
                    current.start = current.pieces.len();
                    (repeatable, repeated) = (false, false);
                    continue;
                }
                '$' => {
                    current.whole = true;
                    current.end.get_or_insert(current.pieces.len());
                    (repeatable, repeated) = (false, false);
                    continue;
                }
                '*' | '+' | '?' if repeatable => {
                    let Some(piece) = current.pieces.last_mut() else { return Err(Unusable::Never) };
                    piece.optional = c != '+';
                    piece.repeats = c != '?';
                    (repeatable, repeated) = (false, true);
                    continue;
                }
                // `*?` takes the same whole names as `*`.
                '?' if repeated => {
                    repeated = false;
                    continue;
                }
                '+' if repeated => return Err(Unusable::Unread),
                '*' | '+' | '?' => return Err(Unusable::Never),
                // Look-aheads and other extensions. `(*-` and `(??`, as in the wildcard
                // `Net-(*-Pad1)`, are neither.
                '(' if matches!(chars.peek(), Some('?' | '*')) => {
                    let mut ahead = chars.clone();
                    let extension = match (ahead.next(), ahead.next()) {
                        (Some('*'), Some(verb)) => verb.is_ascii_uppercase(),
                        (_, option) => !matches!(option, None | Some('?' | '*')),
                    };
                    return Err(if extension { Unusable::Unread } else { Unusable::Never });
                }
                '(' => {
                    open_groups += 1;
                    (repeatable, repeated) = (false, false);
                    continue;
                }
                ')' => {
                    open_groups = open_groups.checked_sub(1).ok_or(Unusable::Never)?;
                    if matches!(chars.peek(), Some('*' | '+' | '?')) {
                        return Err(Unusable::Unread);
                    }
                    (repeatable, repeated) = (false, false);
                    continue;
                }
                '.' => One::Any,
                '\\' => match chars.next() {
                    None => return Err(Unusable::Never),
                    Some(escaped) if !escaped.is_alphanumeric() => One::Char(escaped),
                    Some(escaped) => match shorthand(escaped.to_ascii_lowercase()) {
                        Some(ranges) => One::Set { negated: escaped.is_ascii_uppercase(), ranges: ranges.to_vec() },
                        None => return Err(Unusable::Unread),
                    },
                },
                '[' => read_set(&mut chars)?,
                c => One::Char(c),
            };
            current.pieces.push(Piece { one, optional: false, repeats: false });
            (repeatable, repeated) = (true, false);
        }
        if open_groups > 0 {
            return Err(Unusable::Never);
        }
        current.whole = true;
        alternatives.extend(current.trimmed());
        Ok(Self { alternatives })
    }

    /// Whether any alternative matches `name`.
    fn matches(&self, name: &str) -> bool {
        self.alternatives.iter().any(|alternative| alternative.matches(name))
    }
}

/// Read a `[…]` set after its opening bracket. A `]` that comes first stands for itself.
fn read_set(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<One, Unusable> {
    let negated = chars.next_if_eq(&'^').is_some();
    let mut ranges: Vec<(char, char)> = Vec::new();
    let mut first = true;
    loop {
        let from = match chars.next() {
            None => return Err(Unusable::Never),
            Some(']') if !first => return Ok(One::Set { negated, ranges }),
            // `[:alpha:]` and its relatives.
            Some('[') if matches!(chars.peek(), Some(':' | '.' | '=')) => return Err(Unusable::Unread),
            Some('\\') => match chars.next() {
                None => return Err(Unusable::Never),
                Some(escaped) if !escaped.is_alphanumeric() => escaped,
                Some(escaped) => {
                    ranges.extend(shorthand(escaped).ok_or(Unusable::Unread)?);
                    first = false;
                    continue;
                }
            },
            Some(c) => c,
        };
        first = false;
        let mut ahead = chars.clone();
        let to = match (ahead.next(), ahead.next()) {
            (Some('-'), Some('\\' | '[')) => return Err(Unusable::Unread),
            (Some('-'), Some(to)) if to != ']' => {
                *chars = ahead;
                to
            }
            _ => from,
        };
        if to < from {
            return Err(Unusable::Never);
        }
        ranges.push((from, to));
    }
}

impl Alternative {
    /// Drop the pieces before a `^` and after a `$`, where a name has no more text. `None` when one
    /// of them needs a character, so nothing matches.
    fn trimmed(mut self) -> Option<Self> {
        let end = self.end.unwrap_or(self.pieces.len());
        let mut outside = self.pieces.iter().take(self.start).chain(self.pieces.iter().skip(end));
        if outside.any(|piece| !piece.optional) {
            return None;
        }
        self.pieces.truncate(end);
        self.pieces.drain(..self.start.min(end));
        Some(self)
    }

    /// Whether the pieces match `name`: all of it when `whole`, otherwise a beginning of it.
    fn matches(&self, name: &str) -> bool {
        let end = self.pieces.len();
        // `at[i]` says the pieces before `i` can have taken the name so far.
        let mut at = vec![false; end + 1];
        at[0] = true;
        self.skip_optional(&mut at);
        let mut next = vec![false; end + 1];
        for c in name.chars() {
            if at[end] && !self.whole {
                return true;
            }
            if !at.contains(&true) {
                return false;
            }
            next.fill(false);
            for (index, piece) in self.pieces.iter().enumerate() {
                if at[index] && piece.one.takes(c) {
                    next[index + 1] = true;
                    next[index] |= piece.repeats;
                }
            }
            self.skip_optional(&mut next);
            std::mem::swap(&mut at, &mut next);
        }
        at[end]
    }

    /// Let every position that is reached step over the optional pieces after it.
    fn skip_optional(&self, at: &mut [bool]) {
        for (index, piece) in self.pieces.iter().enumerate() {
            if at[index] && piece.optional {
                at[index + 1] = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Pattern;

    /// Whether `pattern` covers `name` in any way.
    fn covers(pattern: &str, name: &str) -> bool {
        let pattern = Pattern::read(pattern);
        pattern.names.iter().any(|own| own == name) || pattern.covers(name)
    }

    /// Every case was checked with KiCad 10.0.8's own DRC on a two-net board.
    #[test]
    fn patterns_cover_the_nets_kicad_covers() {
        for (pattern, name, expected) in [
            ("NET_A", "NET_A", true),
            ("NET_A", "/NET_A", false),
            ("NET_A", "/sub/NET_A", false),
            ("net_a", "NET_A", false),
            ("NET", "NET_A", false),
            (" NET_A ", "NET_A", false),
            ("", "NET_A", false),
            // Wildcards cross sheet separators.
            ("NET_A*", "NET_ABC", true),
            ("*A", "/sub/NET_A", true),
            ("NET_?", "NET_A", true),
            // The same text is also a regular expression.
            ("NET_A?", "NET_A", true),
            ("NET_AB?", "NET_A", true),
            ("NET_AB*", "NET_A", true),
            ("NET.A", "NET_A", true),
            ("NET_[AC]", "NET_A", true),
            ("NET_A.*", "NET_ABC", true),
            ("NET_A.*", "NET_A", true),
            ("^NET_A$", "NET_A", true),
            ("^NET", "NET_A", false),
            ("^NET.*", "NET_A", true),
            ("ET_[A]", "NET_A", false),
            ("NET_A+", "NET_AAA", true),
            ("D\\d+", "D12", true),
            ("\\w+_A", "NET_A", true),
            ("D\\.7", "D.7", true),
            ("D[0-9]", "D7", true),
            ("D[^0-3]", "D7", true),
            ("D.*?", "D77", true),
            // Only the last alternative has to reach the end of the name.
            ("NET_A|FOO", "NET_A", true),
            ("NET|NET_A", "NET_A", true),
            ("NET|FOO", "NET_A", true),
            ("FOO|NET|BAR", "NET_A", true),
            ("FOO|NET", "NET_A", false),
            ("FOO|ET_A", "NET_A", false),
            ("NET$|FOO", "NET_A", false),
            // An anchor inside a name stops only its own alternative.
            ("A$B|NET_A", "NET_A", true),
            ("NET_A|A^B", "NET_A", true),
            ("NET_A$$", "NET_A", true),
            // Outside the anchors, only text that can be empty may stand.
            ("B*^NET_A", "NET_A", true),
            ("(B*)^NET_A", "NET_A", true),
            ("NET_A$B*", "NET_A", true),
            ("NET_A$B?C*", "NET_A", true),
            ("NET_A$B", "NET_A", false),
            // Neither of these is an expression.
            ("Net.(*-P)", "Net--P", false),
            ("Net.(??-P)", "Net-X-P", false),
            // A repeat count reads as a bus group, so it covers nothing.
            ("D\\d{2}", "D12", false),
            // Punctuation still matches itself.
            ("D+", "D+", true),
            ("A.*", "A.B", true),
            ("NET$_A", "NET$_A", true),
            ("Net-(J1-Pad1)", "Net-(J1-Pad1)", true),
            ("NET_(", "NET_(", true),
            // A plain group only encloses its text, so the name without it is covered too.
            ("Net-(J1-Pad1)", "Net-J1-Pad1", true),
            ("VDD(1)", "VDD1", true),
            ("((NET)_)A", "NET_A", true),
            ("(NET_.)", "NET_A", true),
            ("()NET_A", "NET_A", true),
            ("(^NET_A$)", "NET_A", true),
            ("(NET_A)B?", "NET_A", true),
            // A group that isn't closed or opened leaves only the wildcard reading.
            ("NET.(", "NET_(", false),
            ("NET.)", "NET_)", false),
            ("(NET_A", "NET_A", false),
            ("NET_A)", "NET_A", false),
            ("/A{slash}B", "/A{slash}B", true),
            ("/A/B", "/A{slash}B", false),
            // Buses stand for their members.
            ("D[0..3]", "D0", true),
            ("D[0..3]", "D2", true),
            ("D[3..0]", "D2", true),
            ("D[0..3]", "D4", false),
            ("D[10..13]", "D1", false),
            ("D[10..13]", "D12", true),
            ("D[0..3]", "D[0..3]", true),
            ("D[0..3]_P", "D2_P", false),
            ("*D[0..3]", "/x/D2", true),
            ("{SCL SDA}", "SCL", true),
            ("{SC* SDA}", "SCL", true),
            ("{A[0..3] CLK}", "A2", true),
            ("USB{DP DM}", "USB.DP", false),
            ("USB{DP DM}", "USB{DP DM}", true),
        ] {
            assert_eq!(covers(pattern, name), expected, "{pattern} on {name}");
        }
    }

    /// A pattern that may cover more than was found says so; one that is only text doesn't.
    #[test]
    fn unread_patterns_are_marked() {
        for (pattern, unread) in [
            ("D(?!X).*", true),
            ("(A|B)_.*", true),
            ("NET_(B)?A", true),
            ("(NET_A)*", true),
            ("(?i)net_a", true),
            ("(*UTF)NET_A", true),
            ("Net-(*-Pad1)", false),
            ("Net-(??-Pad1)", false),
            ("Net-(J1-Pad1)", false),
            ("NET_(", false),
            ("NET_A)", false),
            ("D\\bX", true),
            ("[[:alpha:]]+", true),
            ("D[0..5000]", true),
            ("D[0..18446744073709551615]", true),
            ("{D[0..1000] E[0..1000]}", true),
            ("{D[0..500] E[0..500]}", false),
            ("NET_A", false),
            ("+3V3", false),
            ("*_P", false),
            ("D[", false),
            ("D[z-a]", false),
            ("USB{DP DM}", false),
        ] {
            assert_eq!(Pattern::read(pattern).unread, unread, "{pattern}");
        }
        assert!(Pattern::read(&"?".repeat(201)).unread);
        let crowded = Pattern::read(&format!("{{{}}}", "D[0..1023] X ".repeat(1000)));
        assert!(crowded.unread && crowded.size() < 3000, "{}", crowded.size());
        // A bus that is too long counts as a member as well.
        let refused = Pattern::read(&format!("{{{}}}", "D[0..1024] ".repeat(5000)));
        assert!(refused.unread && refused.size() < 3000, "{}", refused.size());
        let long = Pattern::read(&format!("{}[0..9]", "a".repeat(1000)));
        assert!(long.unread && long.size() == 1);
        assert!(Pattern::read("{(A|B)_* GOOD}").unread);
        // A set costs as much as the ranges it compares.
        assert!(Pattern::read("[abcdefgh]").cost() > Pattern::read("[a]").cost() + 6);
        let plain = Pattern::read("/sheet/CLK");
        assert_eq!((plain.names.as_slice(), plain.cost()), (["/sheet/CLK".to_owned()].as_slice(), 0));
        assert!(Pattern::read("CLK*").names.is_empty());
    }
}
