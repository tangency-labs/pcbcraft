//! Channel naming schemes: how the added uses of a repeated channel show their part designators
//! and local net names. Channel 1 is the original use and always keeps its authored names.

use serde::{Deserialize, Serialize};

/// Longest channel separator, in characters.
const MAX_SEPARATOR: usize = 4;
/// Longest fixed channel label prefix, in characters.
const MAX_LABEL_PREFIX: usize = 16;

/// The naming scheme of an expanded channel model. Channels are numbered from 1 (the original
/// use); channels 2 and later get designators and local net names rendered from this scheme.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelNaming {
    /// How an added part's designator is formed.
    pub designators: DesignatorScheme,
    /// How a channel label is formed from the 1-based channel index.
    pub label: ChannelLabel,
    /// Joins an original designator or net name to the channel label; it may be empty.
    pub separator: String,
}

/// Designators of the parts in channels 2 and later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignatorScheme {
    /// The next free number for the prefix, as without a scheme (R3, R4, ...).
    NextFree,
    /// The original designator, the separator and the channel label (R1_B, R1_CH3). The part
    /// keeps a fresh unique ordinal that the displayed designator need not show.
    Suffix,
    /// The original number offset by `step` for each channel after the first (step 100: R1,
    /// R101, R201). The ordinal equals the displayed number.
    Block { step: usize },
}

/// The label that names one channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChannelLabel {
    /// The channel index: 1, 2, 3, ...
    Numeric,
    /// The channel index as letters: A, B, ..., Z, AA, AB, ...
    Alpha,
    /// A fixed prefix and the channel index, such as CH1, CH2 or NTC3.
    Prefixed { prefix: String },
}

impl ChannelNaming {
    /// Refuse a separator, label prefix or block step that cannot render valid names.
    pub(crate) fn check(&self) -> Result<(), String> {
        let plain = |text: &str| !text.chars().any(|c| c.is_whitespace() || c.is_control());
        if self.separator.chars().count() > MAX_SEPARATOR || !plain(self.separator.as_str()) {
            return Err(format!("A channel separator has at most {MAX_SEPARATOR} characters and no spaces or control characters."));
        }
        if let ChannelLabel::Prefixed { prefix } = &self.label
            && (prefix.is_empty() || prefix.chars().count() > MAX_LABEL_PREFIX || !plain(prefix.as_str()))
        {
            return Err(format!("A channel label prefix has 1 to {MAX_LABEL_PREFIX} characters and no spaces or control characters."));
        }
        if let DesignatorScheme::Block { step } = self.designators
            && !(1..=crate::MAX_REFERENCE_NUMBER).contains(&step)
        {
            return Err("A channel block step must be at least 1 and within the reference number limit.".into());
        }
        Ok(())
    }

    /// The label of the 1-based channel `index`.
    pub fn label(&self, index: usize) -> String {
        match &self.label {
            ChannelLabel::Numeric => index.to_string(),
            ChannelLabel::Alpha => alpha(index),
            ChannelLabel::Prefixed { prefix } => format!("{prefix}{index}"),
        }
    }

    /// An original designator or net name followed by the separator and the channel label.
    pub fn suffixed(&self, name: &str, index: usize) -> String {
        format!("{name}{}{}", self.separator, self.label(index))
    }
}

/// Bijective base-26 letters: 1 is A, 26 is Z, 27 is AA.
fn alpha(mut index: usize) -> String {
    let mut letters = Vec::new();
    while index > 0 {
        index -= 1;
        letters.push(char::from(b'A' + (index % 26) as u8));
        index /= 26;
    }
    letters.iter().rev().collect()
}
