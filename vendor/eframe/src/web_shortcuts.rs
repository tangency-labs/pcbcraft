//! Keyboard policy for a focused PCBcraft canvas or its text agent.
use egui::{Key, Modifiers};

/// Chords that cannot reliably be taken from browser chrome. Do not fall back
/// to a less specific canvas action if a browser does deliver the keydown.
pub fn reserved(key: Key, mods: Modifiers) -> bool {
    mods.command && !mods.alt && matches!((key, mods.shift), (Key::L | Key::T | Key::W | Key::N | Key::Q | Key::H, false) | (Key::M, true))
}

/// Whether a bound chord can reach the app in a browser. Ctrl+Alt (or Cmd+Option) with a
/// printable key is left to [`text_input`], so it never becomes a shortcut there.
pub fn delivered(key: Key, mods: Modifiers) -> bool {
    // Punctuation, digits and letters sit between Colon and Z in egui's key order.
    let printable = key == Key::Space || (Key::Colon..=Key::Z).contains(&key);
    !reserved(key, mods) && !(mods.alt && (mods.ctrl || mods.command) && printable)
}

/// AltGraph may arrive as Ctrl+Alt even without the DOM AltGraph bit. Leave
/// printable input to the text agent rather than matching a physical letter.
pub fn text_input(alt_graph: bool, mods: Modifiers, key: &str) -> bool {
    // Option can set AltGraph on macOS even for named controls like Backspace.
    (alt_graph || (mods.ctrl && mods.alt)) && (key == "Dead" || key.chars().count() == 1)
}

/// Whether to cancel the browser's default action on a delivered keydown.
/// Ordinary C/X/V and Shift+V need their clipboard events. Shift+X is Via.
pub fn prevent_default(key: Key, mods: Modifiers, text_focus: bool) -> bool {
    if mods.command && !mods.alt {
        match key {
            Key::Comma | Key::O | Key::P | Key::S | Key::Z => return true,
            Key::A | Key::B | Key::D | Key::U | Key::Y | Key::Slash if !mods.shift => return true,
            Key::X if mods.shift && !text_focus => return true,
            _ => {}
        }
    }
    matches!(key, Key::Tab | Key::Backspace | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::PageUp | Key::PageDown)
        || (key == Key::Space && !text_focus)
}
