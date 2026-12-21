//! Shared Craft interface faces behind PCBcraft's existing chrome API.

use std::sync::{Arc, OnceLock};

use egui::{FontData, FontId};

/// The OFL fallback bundled by egui 0.36.2, retained across egui 0.37's move to platform glyphs.
const EMOJI: &[u8] = include_bytes!("../assets/fonts/noto-emoji/NotoEmoji-Regular.ttf");

/// Install the pinned shared look's Plex faces in this egui context, preserving symbol fallbacks.
pub fn install(ctx: &egui::Context) {
    solidcraft_look::fonts::apply(ctx, definitions(hebrew_fallback(), chinese_fallback()));
}

/// Keep shortcut symbols available even when neither system fallback supplies them.
fn definitions(hebrew_fallback: Option<&Arc<FontData>>, chinese_fallback: Option<&Arc<FontData>>) -> egui::FontDefinitions {
    let mut fonts = solidcraft_look::fonts::definitions();
    let hebrew = "pcbcraft-hebrew";
    let chinese = "pcbcraft-chinese";
    let emoji = "pcbcraft-emoji";
    let symbols = "pcbcraft-symbols";
    if let Some(font) = hebrew_fallback {
        fonts.font_data.insert(hebrew.into(), Arc::clone(font));
    }
    if let Some(font) = chinese_fallback {
        fonts.font_data.insert(chinese.into(), Arc::clone(font));
    }
    fonts.font_data.insert(emoji.into(), Arc::new(FontData::from_static(EMOJI)));
    fonts.font_data.insert(symbols.into(), Arc::new(FontData::from_static(epaint_default_fonts::EMOJI_ICON)));
    for family in fonts.families.values_mut() {
        if hebrew_fallback.is_some() {
            family.push(hebrew.into());
        }
        if chinese_fallback.is_some() {
            family.push(chinese.into());
        }
        family.push(emoji.into());
        family.push(symbols.into());
    }
    fonts
}

/// Share the selected font with locale selection and reuse it for every egui context.
/// Probe once so resolving the interface language never rereads system fonts per frame.
pub(crate) fn hebrew_fallback() -> Option<&'static Arc<FontData>> {
    static FALLBACK: OnceLock<Option<Arc<FontData>>> = OnceLock::new();
    FALLBACK.get_or_init(load_hebrew_fallback).as_ref()
}

/// The first installed face that draws Simplified Chinese, shared by locale selection and every
/// egui context. `None` on the web: a CJK face must be bundled or fetched there.
pub(crate) fn chinese_fallback() -> Option<&'static Arc<FontData>> {
    static FALLBACK: OnceLock<Option<Arc<FontData>>> = OnceLock::new();
    FALLBACK.get_or_init(load_chinese_fallback).as_ref()
}

/// Return whether `bytes` parses as a font whose primary face covers Hebrew letters.
#[cfg(all(not(has_hebrew_craft_font), not(target_arch = "wasm32")))]
fn covers_hebrew(bytes: &[u8]) -> bool {
    ttf_parser::Face::parse(bytes, 0).is_ok_and(|face| face.glyph_index('א').is_some() && face.glyph_index('ע').is_some())
}

/// Load the bundled fallback when configured, or use the first desktop font that covers Hebrew.
fn load_hebrew_fallback() -> Option<Arc<FontData>> {
    #[cfg(has_hebrew_craft_font)]
    {
        Some(Arc::new(FontData::from_static(include_bytes!(env!("HEBREW_CRAFT_FONT_PATH")))))
    }

    #[cfg(all(not(has_hebrew_craft_font), not(target_arch = "wasm32")))]
    {
        const CANDIDATES: [&str; 13] = [
            // Windows
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
            // macOS
            "/System/Library/Fonts/ArialHB.ttc",
            "/System/Library/Fonts/SFHebrew.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            // Linux
            "/usr/share/fonts/noto/NotoSansHebrew-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
            "/usr/share/fonts/google-noto/NotoSansHebrew-Regular.ttf",
            "/usr/share/fonts/google-noto-vf/NotoSansHebrew[wght].ttf",
            "/usr/share/fonts/opentype/noto/NotoSansHebrew-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        ];
        CANDIDATES.into_iter().filter_map(|path| std::fs::read(path).ok()).find(|bytes| covers_hebrew(bytes)).map(FontData::from_owned).map(Arc::new)
    }

    #[cfg(all(not(has_hebrew_craft_font), target_arch = "wasm32"))]
    {
        None
    }
}

/// Whether `face` draws the characters a Simplified Chinese interface needs.
#[cfg(not(target_arch = "wasm32"))]
fn covers_chinese_face(face: &ttf_parser::Face<'_>) -> bool {
    ['中', '文', '汉', '简', '体'].into_iter().all(|character| face.glyph_index(character).is_some())
}

/// Prefer a Simplified Chinese face inside a font collection over the collection's default
/// (usually Japanese) face: the glyphs are the same code points, but the regional forms differ.
#[cfg(not(target_arch = "wasm32"))]
fn prefers_simplified_chinese(face: &ttf_parser::Face<'_>) -> bool {
    face.names()
        .into_iter()
        .filter(|name| matches!(name.name_id, ttf_parser::name_id::FAMILY | ttf_parser::name_id::TYPOGRAPHIC_FAMILY))
        .filter_map(|name| name.to_string())
        .any(|name| {
            let name = name.to_ascii_lowercase();
            name.contains(" sc")
                || name.ends_with("sc")
                || name.contains("simplified")
                || name.contains("gb")
                || name.contains("yahei")
                || name.contains("pingfang sc")
                || name.contains("simsun")
                || name.contains("song")
                || name.contains("hei")
        })
}

/// The face inside `bytes` (a single font or a collection) that draws Simplified Chinese, with a
/// named Chinese face preferred over a collection's default face.
#[cfg(not(target_arch = "wasm32"))]
fn chinese_face_index(bytes: &[u8]) -> Option<u32> {
    let count = ttf_parser::fonts_in_collection(bytes).unwrap_or(1).max(1);
    let mut fallback = None;
    for index in 0..count {
        let Ok(face) = ttf_parser::Face::parse(bytes, index) else {
            continue;
        };
        if !covers_chinese_face(&face) {
            continue;
        }
        if prefers_simplified_chinese(&face) {
            return Some(index);
        }
        fallback.get_or_insert(index);
    }
    fallback
}

/// Use the first installed desktop face that draws Simplified Chinese. The web build has no
/// system font list, so it stays English unless a CJK face is bundled later.
fn load_chinese_fallback() -> Option<Arc<FontData>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        const CANDIDATES: &[&str] = &[
            // Linux
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf",
            "/usr/share/fonts/truetype/noto/NotoSansSC-Regular.otf",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/wqy-microhei-fonts/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/arphic/uming.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
            "/usr/share/fonts/fonts-gb/GB_HT_GB18030.ttf",
            // Windows
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\msyhbd.ttc",
            r"C:\Windows\Fonts\simsun.ttc",
            r"C:\Windows\Fonts\Deng.ttf",
            // macOS
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        ];
        CANDIDATES.iter().find_map(|path| {
            let bytes = std::fs::read(path).ok()?;
            let index = chinese_face_index(&bytes)?;
            let mut font = FontData::from_owned(bytes);
            font.index = index;
            Some(Arc::new(font))
        })
    }

    #[cfg(target_arch = "wasm32")]
    {
        None
    }
}

/// Semibold interface text at this size.
pub fn semibold(size: f32) -> FontId {
    solidcraft_ui_kit::type_face::semibold(size)
}

/// Show the shared interface and bundled font notices in the host's About dialog.
pub fn licenses(ui: &mut egui::Ui) {
    ui.collapsing("Shared UI licenses", |ui| {
        egui::ScrollArea::vertical().id_salt("shared_ui_licenses").max_height(240.0).show(ui, |ui| {
            for text in [
                include_str!("../assets/shared-ui/SOLIDCRAFT-UI-LICENSE"),
                include_str!("../assets/shared-ui/SOLIDCRAFT-BRAND-LICENSE"),
                include_str!("../assets/fonts/ibm-plex-sans/OFL.txt"),
                include_str!("../assets/fonts/ibm-plex-mono/OFL.txt"),
                include_str!("../assets/fonts/noto-emoji/OFL.txt"),
                include_str!("../assets/fonts/emoji-icon-font-mit-license.txt"),
            ] {
                ui.label(egui::RichText::new(text).small());
            }
        });
    });
}

/// Use the bundled semibold face once egui has loaded it, with a first-frame fallback.
pub(crate) fn interface_heading(ui: &egui::Ui, size: f32) -> FontId {
    let font = semibold(size);
    if ui.fonts(|fonts| fonts.families().contains(&font.family)) { font } else { FontId::proportional(size) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shortcut filter accepts the Command symbol on every platform.
    #[test]
    fn bundled_fonts_cover_command_without_system_fonts() {
        let ctx = egui::Context::default();
        solidcraft_look::fonts::apply(&ctx, definitions(None, None));
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        assert!(ctx.fonts_mut(|fonts| fonts.has_glyph(&FontId::proportional(14.0), '⌘')));
    }

    /// Preferences and locale activation agree with the glyphs registered by the real font setup.
    #[test]
    fn hebrew_locale_availability_matches_installed_glyphs() {
        use crate::i18n::{ENGLISH, HEBREW, LanguageChoice, hebrew_font_available, language_options, resolve_preference};

        let ctx = egui::Context::default();
        install(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        let has_glyphs =
            ctx.fonts_mut(|fonts| fonts.has_glyph(&FontId::proportional(14.0), 'ע') && fonts.has_glyph(&FontId::proportional(14.0), 'א'));
        assert_eq!(hebrew_font_available(), has_glyphs);
        assert_eq!(resolve_preference(LanguageChoice::Hebrew), if has_glyphs { HEBREW } else { ENGLISH });
        assert_eq!(language_options(LanguageChoice::System).iter().any(|(choice, _)| *choice == LanguageChoice::Hebrew), has_glyphs);
    }

    /// Reject invalid bytes and valid fonts that lack Hebrew glyphs before registering a fallback.
    #[cfg(all(not(has_hebrew_craft_font), not(target_arch = "wasm32")))]
    #[test]
    fn covers_hebrew_rejects_non_hebrew_and_invalid_fonts() {
        assert!(!covers_hebrew(b""));
        assert!(!covers_hebrew(b"not a font"));
        let bundled = solidcraft_look::fonts::definitions();
        for data in bundled.font_data.values() {
            assert!(!covers_hebrew((*data.font).as_ref()), "bundled Latin font should not pass Hebrew coverage check");
        }
    }

    /// Preferences and locale activation agree with the Chinese glyphs registered by the real
    /// font setup, whether or not this machine has a CJK face installed.
    #[test]
    fn chinese_locale_availability_matches_installed_glyphs() {
        use crate::i18n::{CHINESE, ENGLISH, LanguageChoice, chinese_font_available, language_options, resolve_preference};

        let ctx = egui::Context::default();
        install(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        let has_glyphs =
            ctx.fonts_mut(|fonts| fonts.has_glyph(&FontId::proportional(14.0), '中') && fonts.has_glyph(&FontId::proportional(14.0), '文'));
        assert_eq!(chinese_font_available(), has_glyphs);
        assert_eq!(resolve_preference(LanguageChoice::Chinese), if has_glyphs { CHINESE } else { ENGLISH });
        assert_eq!(language_options(LanguageChoice::System).iter().any(|(choice, _)| *choice == LanguageChoice::Chinese), has_glyphs);
    }

    /// Reject invalid bytes and valid fonts without Chinese glyphs before registering a fallback.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn covers_chinese_rejects_non_chinese_and_invalid_fonts() {
        assert!(chinese_face_index(b"").is_none());
        assert!(chinese_face_index(b"not a font").is_none());
        let bundled = solidcraft_look::fonts::definitions();
        for data in bundled.font_data.values() {
            assert!(chinese_face_index((*data.font).as_ref()).is_none(), "bundled Latin font should not pass Chinese coverage check");
        }
    }
}
