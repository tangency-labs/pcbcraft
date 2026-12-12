//! Interface localization (`en` / `he` / `fr` / `zh`), BCP 47 / legacy `iw` tag normalization,
//! CJK font availability, and RTL helpers.
//!
//! `egui 0.37` and `solidcraft-ui-text` handle visual UAX #9 BiDi ordering inside
//! `Catalog::shown()`, so `assets/shared-ui/he.json` stores logical Hebrew text.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Preference value that follows the operating system or browser language.
pub const SYSTEM: &str = solidcraft_ui_text::SYSTEM;
/// English catalog identifier (fallback).
pub const ENGLISH: &str = "en";
/// Hebrew catalog identifier (`עברית`, right-to-left).
pub const HEBREW: &str = "he";
/// French catalog identifier (`Français`, left-to-right, Latin script).
pub const FRENCH: &str = "fr";
/// Simplified Chinese catalog identifier (`简体中文`, left-to-right). The shared toolkit also
/// recognizes `zh-TW`; PCBCraft installs only the simplified catalog for now.
pub const CHINESE: &str = "zh";
/// Brazilian Portuguese catalog identifier (`Português do Brasil`).
pub const PORTUGUESE: &str = "pt-BR";

/// Saved interface language preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguageChoice {
    /// Follow the operating system or browser locale.
    #[default]
    System,
    /// Force English (`en`).
    English,
    /// Force Hebrew (`he`, normalized from legacy `iw` tags on load).
    Hebrew,
    /// Force French (`fr`).
    French,
    /// Force Simplified Chinese (`zh`, accepting `zh-CN`, `zh-Hans` and other simplified tags on load).
    Chinese,
    /// Force Brazilian Portuguese (`pt-BR`).
    Portuguese,
}

impl LanguageChoice {
    /// Return the stable serialized locale tag.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => SYSTEM,
            Self::English => ENGLISH,
            Self::Hebrew => HEBREW,
            Self::French => FRENCH,
            Self::Chinese => CHINESE,
            Self::Portuguese => PORTUGUESE,
        }
    }
}

impl Serialize for LanguageChoice {
    /// Serialize `self` as its stable lowercase preference tag.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LanguageChoice {
    /// Deserialize a string preference tag, normalizing BCP 47 / legacy `iw` tags and falling back
    /// to [`LanguageChoice::System`] for unrecognized strings while rejecting non-string JSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(parse_language_choice(&raw))
    }
}

/// Map a serialized language tag (`"system"`, `"en"`, `"he"`, `"fr-FR"`, `"iw-IL"`, `"zh-CN"`,
/// etc.) to [`LanguageChoice`]. Traditional Chinese tags (`zh-TW`, `zh-HK`, `zh-Hant`) stay on
/// [`LanguageChoice::System`] because PCBCraft installs only the simplified catalog.
fn parse_language_choice(raw: &str) -> LanguageChoice {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case(SYSTEM) {
        return LanguageChoice::System;
    }
    let normalized = normalize_language_tag(trimmed);
    match normalized.split('-').next().unwrap_or_default() {
        ENGLISH => LanguageChoice::English,
        HEBREW => LanguageChoice::Hebrew,
        FRENCH => LanguageChoice::French,
        "pt" => LanguageChoice::Portuguese,
        "zh" if is_simplified_chinese_tag(&normalized) => LanguageChoice::Chinese,
        _ => LanguageChoice::System,
    }
}

/// Whether a normalized language tag names Simplified Chinese: `zh`, `zh-Hans`, `zh-CN`,
/// `zh-SG` and other regions that use simplified characters. A `Hant` script or a `TW`, `HK`
/// or `MO` region is Traditional Chinese and is not selected.
fn is_simplified_chinese_tag(normalized: &str) -> bool {
    let mut parts = normalized.split('-');
    if parts.next() != Some("zh") {
        return false;
    }
    !parts.any(|part| matches!(part, "hant" | "tw" | "hk" | "mo"))
}

/// Whether the chrome font setup has a Hebrew fallback it can register for this process.
pub fn hebrew_font_available() -> bool {
    crate::fonts::hebrew_fallback().is_some()
}

/// Whether the chrome font setup has a Chinese fallback it can register for this process.
pub fn chinese_font_available() -> bool {
    crate::fonts::chinese_fallback().is_some()
}

/// Strip POSIX encoding/modifier suffixes, normalize separators to `-`, lowercase, reject `x-*`
/// private-use tags, and map legacy ISO 639-1 `iw` primary subtags to `he`.
pub fn normalize_language_tag(tag: &str) -> String {
    let base = tag.trim().split(['.', '@']).next().unwrap_or_default().replace('_', "-").to_ascii_lowercase();
    let mut parts = base.split('-').filter(|part| !part.is_empty());
    let Some(primary) = parts.next() else {
        return String::new();
    };
    if primary == "x" {
        return String::new();
    }
    let normalized_primary = if primary == "iw" { HEBREW } else { primary };
    let mut out = String::from(normalized_primary);
    for part in parts {
        out.push('-');
        out.push_str(part);
    }
    out
}

/// Whether `code` names a right-to-left language or ISO 15924 script (normalizing legacy `iw` to
/// `he`, ignoring private-use `x-*` tags, and inspecting the RFC 5646 script subtag after any
/// 3-letter `extlang` subtags).
pub fn is_rtl_code(code: &str) -> bool {
    let cleaned = code.trim().split(['.', '@']).next().unwrap_or_default().replace('_', "-").to_ascii_lowercase();
    let mut parts = cleaned.split('-').filter(|part| !part.is_empty());
    let Some(primary) = parts.next() else {
        return false;
    };
    if primary == "x" {
        return false;
    }
    // Skip RFC 5646 extlang subtags (3 ASCII letters); stop at extension/private-use singletons
    // or any other subtag before inspecting the 4-letter ISO 15924 script subtag position.
    let after_extlang = parts.find(|part| !(part.len() == 3 && part.bytes().all(|b| b.is_ascii_alphabetic())));
    if let Some(script) = after_extlang.filter(|part| part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic())) {
        return matches!(script, "arab" | "hebr" | "nkoo" | "rohg" | "syrc" | "thaa" | "yezi");
    }
    matches!(primary, "ar" | "ckb" | "dv" | "fa" | "he" | "iw" | "ps" | "sd" | "syr" | "ug" | "ur" | "yi")
}

/// Resolve the preference to a catalog that the current font stack can display.
pub fn resolve_preference(choice: LanguageChoice) -> &'static str {
    resolve_choice(choice, resolve_system_language(), hebrew_font_available(), chinese_font_available())
}

/// Resolve one preference against the detected system catalog and the script font availability.
/// The font gates apply only to catalogs that need a fallback face: applying them before the
/// detection discards a French system locale, and French is Latin script the default stack draws.
fn resolve_choice(choice: LanguageChoice, detected: &'static str, hebrew_available: bool, chinese_available: bool) -> &'static str {
    match choice {
        LanguageChoice::English => ENGLISH,
        LanguageChoice::French => FRENCH,
        LanguageChoice::Portuguese => PORTUGUESE,
        LanguageChoice::Hebrew => {
            if hebrew_available {
                HEBREW
            } else {
                ENGLISH
            }
        }
        LanguageChoice::Chinese => {
            if chinese_available {
                CHINESE
            } else {
                ENGLISH
            }
        }
        LanguageChoice::System => {
            let missing_script_font = (detected == HEBREW && !hebrew_available) || (detected == CHINESE && !chinese_available);
            if missing_script_font { ENGLISH } else { detected }
        }
    }
}

/// Resolve the original platform locale tags before the shared toolkit can collapse them to a
/// base catalog. Tests keep a stable default regardless of the environment.
fn resolve_system_language() -> &'static str {
    if cfg!(test) {
        return ENGLISH;
    }
    static SYSTEM_LANGUAGE: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    SYSTEM_LANGUAGE.get_or_init(|| {
        #[cfg(not(target_arch = "wasm32"))]
        let posix = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().filter_map(|name| std::env::var(name).ok()).find(|value| !value.trim().is_empty());
        #[cfg(target_arch = "wasm32")]
        let posix: Option<String> = None;
        resolve_system_tags(sys_locale::get_locales(), posix.as_deref())
    })
}

/// Use the first supported platform tag, skipping unknown tags. Traditional Chinese explicitly
/// stays English. Otherwise, an English or unmatched result may use the POSIX locale override.
fn resolve_system_tags<T: AsRef<str>>(tags: impl IntoIterator<Item = T>, posix: Option<&str>) -> &'static str {
    for tag in tags {
        let normalized = normalize_language_tag(tag.as_ref());
        match normalized.split('-').next().unwrap_or_default() {
            ENGLISH => break,
            HEBREW => return HEBREW,
            FRENCH => return FRENCH,
            "pt" => return PORTUGUESE,
            "zh" => return if is_simplified_chinese_tag(&normalized) { CHINESE } else { ENGLISH },
            _ => {}
        }
    }
    match posix.map(parse_language_choice) {
        Some(LanguageChoice::Hebrew) => HEBREW,
        Some(LanguageChoice::French) => FRENCH,
        Some(LanguageChoice::Portuguese) => PORTUGUESE,
        Some(LanguageChoice::Chinese) => CHINESE,
        _ => ENGLISH,
    }
}

/// Look up `id` in logical (reading) order for accessibility names, falling back to
/// [`solidcraft_ui_text::tr`] when `id` is absent from the active catalog.
pub fn logical_tr(id: &str) -> &str {
    solidcraft_ui_text::locale().catalog().messages().get(id).map(String::as_str).unwrap_or_else(|| solidcraft_ui_text::tr(id))
}

/// Whether the active thread locale is right-to-left.
pub fn is_rtl() -> bool {
    is_rtl_code(solidcraft_ui_text::language())
}

/// Install the catalogs and enter a scoped thread-local locale for `choice`.
pub fn scope(choice: LanguageChoice) -> solidcraft_ui_text::LanguageScope {
    crate::install_text();
    solidcraft_ui_text::scope(resolve_preference(choice))
}

/// Return selectable language options for Preferences, preserving an unavailable saved Chinese or
/// Hebrew preference as a distinct entry so leaving Preferences unchanged does not overwrite it.
pub fn language_options(current: LanguageChoice) -> Vec<(LanguageChoice, String)> {
    crate::install_text();
    language_options_with(current, hebrew_font_available(), chinese_font_available())
}

/// Build Preferences language options for `current` given whether Chinese and Hebrew fonts are
/// available.
fn language_options_with(current: LanguageChoice, hebrew_available: bool, chinese_available: bool) -> Vec<(LanguageChoice, String)> {
    let mut options =
        vec![(LanguageChoice::System, "System".into()), (LanguageChoice::English, "English".into()), (LanguageChoice::French, "Français".into())];
    if chinese_available {
        options.push((LanguageChoice::Chinese, solidcraft_ui_text::Locale::for_language(CHINESE).display_name().into_owned()));
    } else if current == LanguageChoice::Chinese {
        // Use an English label when Chinese glyphs are unavailable.
        options.push((LanguageChoice::Chinese, "Chinese (font unavailable)".into()));
    }
    if hebrew_available {
        options.push((LanguageChoice::Hebrew, solidcraft_ui_text::Locale::for_language(HEBREW).display_name().into_owned()));
    } else if current == LanguageChoice::Hebrew {
        // Use an English label when Hebrew glyphs are unavailable.
        options.push((LanguageChoice::Hebrew, "Hebrew (font unavailable)".into()));
    }
    options.push((LanguageChoice::Portuguese, solidcraft_ui_text::Locale::for_language(PORTUGUESE).display_name().into_owned()));
    options
}

#[cfg(test)]
mod tests {
    use serde::de::{IntoDeserializer, value::Error as DeError};

    use super::*;

    fn placeholder_names(text: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut rest = text;
        while let Some((_, after)) = rest.split_once('{') {
            let Some((name, tail)) = after.split_once('}') else {
                break;
            };
            names.push(name.to_owned());
            rest = tail;
        }
        names.sort();
        names
    }

    #[test]
    fn legacy_iw_normalization_and_rtl_detection() {
        assert_eq!(normalize_language_tag("iw"), "he");
        assert_eq!(normalize_language_tag("iw-IL"), "he-il");
        assert_eq!(normalize_language_tag("iw_IL.UTF-8"), "he-il");
        assert_eq!(normalize_language_tag("he_IL@euro"), "he-il");
        assert_eq!(normalize_language_tag("x-he"), "");

        for rtl in ["he", "he-IL", "he_IL.UTF-8", "iw", "iw-IL", "en-Hebr", "zh-Arab-CN", "he-u-nu-latn", "ckb", "ku-Arab-IQ"] {
            assert!(is_rtl_code(rtl), "{rtl} should be RTL");
        }
        for ltr in ["", "en", "en-US", "x-he", "x-Arab", "en-x-he", "en-x-hebr", "he-Latn", "ar-Latn", "ku", "ku-Latn-TR", "en-u-ca-hebrew"] {
            assert!(!is_rtl_code(ltr), "{ltr} should be LTR");
        }
    }

    #[test]
    fn hebrew_catalog_covers_all_english_keys_and_placeholders() {
        static EN_CAT: solidcraft_ui_text::Catalog = solidcraft_ui_text::Catalog::new("en", "English", include_str!("../assets/shared-ui/en.json"));
        static HE_CAT: solidcraft_ui_text::Catalog = solidcraft_ui_text::Catalog::new("he", "עברית", include_str!("../assets/shared-ui/he.json"));

        let en = EN_CAT.messages();
        let he = HE_CAT.messages();
        assert!(!en.is_empty());

        let missing: Vec<&String> = en.keys().filter(|k| !he.contains_key(k.as_str())).collect();
        assert!(missing.is_empty(), "missing Hebrew translations in shared-ui/he.json: {missing:?}");

        for (key, en_val) in en {
            let he_val = he.get(key).expect("checked above");
            assert!(!he_val.trim().is_empty(), "{key} has empty Hebrew translation");
            assert_eq!(placeholder_names(en_val), placeholder_names(he_val), "placeholder mismatch for {key}");
            if !matches!(key.as_str(), "X" | "Y" | "Z" | "color.hex_hint" | "ui.viewport_status_summary_more") {
                assert_ne!(en_val, he_val, "{key} was left untranslated in shared-ui/he.json");
            }
        }
    }

    #[test]
    fn scoped_hebrew_translation_and_rtl_state() {
        crate::install_text();
        assert!(!is_rtl());
        {
            let _guard = solidcraft_ui_text::scope(HEBREW);
            assert!(is_rtl());
            assert_eq!(solidcraft_ui_text::language(), HEBREW);
            assert_ne!(solidcraft_ui_text::tr("ui.copy"), "Copy");
            assert_ne!(solidcraft_ui_text::tr("ui.collapse"), "Collapse");
            assert_eq!(logical_tr("ui.collapse"), "כיווץ");
            assert_eq!(logical_tr("ui.expand"), "הרחבה");
            let formatted = solidcraft_ui_text::format("ui.details_show_all", &[("count", "12")]);
            assert!(formatted.contains("12"), "got {formatted:?}");
        }
        assert!(!is_rtl());
    }

    #[test]
    fn system_tags_respect_order_and_legacy_posix_tags() {
        assert_eq!(resolve_system_tags(["en_US.UTF-8", "iw_IL.UTF-8"], None), ENGLISH);
        assert_eq!(resolve_system_tags(["iw_IL.UTF-8", "en_US.UTF-8"], None), HEBREW);
        assert_eq!(resolve_system_tags(["de_DE.UTF-8", "fr_FR.UTF-8"], None), FRENCH);
        assert_eq!(resolve_system_tags(["zh_CN.UTF-8", "en_US.UTF-8"], None), CHINESE);
        assert_eq!(resolve_system_tags(["zh-TW", "zh-CN"], None), ENGLISH);
        assert_eq!(resolve_system_tags(["en_US", "fr_FR"], Some("fr_FR.UTF-8")), FRENCH);
        assert_eq!(resolve_system_tags(["en_US"], Some("iw_IL.UTF-8")), HEBREW);
        assert_eq!(resolve_system_tags(["en_US"], Some("zh_CN.UTF-8")), CHINESE);
        assert_eq!(resolve_system_tags(["zh-TW", "zh-CN"], Some("zh_CN.UTF-8")), ENGLISH);
    }

    /// Chinese tags select Simplified only; Traditional script/region tags stay on System.
    #[test]
    fn chinese_tags_select_the_simplified_catalog_only() {
        for tag in ["zh", "zh-CN", "zh_CN.UTF-8", "zh-Hans", "zh-SG", "zh-MY"] {
            assert_eq!(resolve_system_tags([tag], None), CHINESE, "{tag}");
        }
        for tag in ["zh-TW", "zh-HK", "zh-MO", "zh-Hant", "zh-Hant-TW", "en", "fr", "he"] {
            assert_ne!(resolve_system_tags([tag], None), CHINESE, "{tag}");
        }
        assert_eq!(resolve_system_tags(["he"], None), HEBREW);
        assert_eq!(resolve_system_tags(["fr-CA"], None), FRENCH);
    }

    #[test]
    fn language_choice_deserialization_and_unavailable_options() {
        let de = |s: &str| LanguageChoice::deserialize(IntoDeserializer::<DeError>::into_deserializer(s));
        crate::install_text();
        assert_eq!(de("iw"), Ok(LanguageChoice::Hebrew));
        assert_eq!(de("iw-IL"), Ok(LanguageChoice::Hebrew));
        assert_eq!(de("he_IL.UTF-8"), Ok(LanguageChoice::Hebrew));
        assert_eq!(de("en-US"), Ok(LanguageChoice::English));
        assert_eq!(de("system"), Ok(LanguageChoice::System));
        assert_eq!(de("x-he"), Ok(LanguageChoice::System));
        assert_eq!(de("fr"), Ok(LanguageChoice::French));
        assert_eq!(de("fr-FR"), Ok(LanguageChoice::French));
        assert_eq!(de("fr_CA.UTF-8"), Ok(LanguageChoice::French));
        assert_eq!(de("zh"), Ok(LanguageChoice::Chinese));
        assert_eq!(de("zh-CN"), Ok(LanguageChoice::Chinese));
        assert_eq!(de("zh_CN.UTF-8"), Ok(LanguageChoice::Chinese));
        assert_eq!(de("zh-Hans"), Ok(LanguageChoice::Chinese));
        assert_eq!(de("zh-TW"), Ok(LanguageChoice::System));
        assert_eq!(de("zh-Hant"), Ok(LanguageChoice::System));
        assert_eq!(de("de-DE"), Ok(LanguageChoice::System));

        let unavailable = language_options_with(LanguageChoice::Hebrew, false, false);
        assert_eq!(unavailable.len(), 5);
        assert_eq!(unavailable[0].0, LanguageChoice::System);
        assert_eq!(unavailable[1].0, LanguageChoice::English);
        assert_eq!(unavailable[2].0, LanguageChoice::French);
        assert_eq!(unavailable[2].1, "Français");
        assert_eq!(unavailable[3].0, LanguageChoice::Hebrew);
        assert_eq!(unavailable[3].1, "Hebrew (font unavailable)");

        let chinese_unavailable = language_options_with(LanguageChoice::Chinese, false, false);
        assert_eq!(chinese_unavailable.len(), 5);
        assert_eq!(chinese_unavailable[3].0, LanguageChoice::Chinese);
        assert_eq!(chinese_unavailable[3].1, "Chinese (font unavailable)");

        let available = language_options_with(LanguageChoice::System, true, true);
        assert_eq!(available.len(), 6);
        assert_eq!(available[2].0, LanguageChoice::French);
        assert_eq!(available[3].0, LanguageChoice::Chinese);
        assert_eq!(available[3].1, "简体中文");
        assert_eq!(available[4].0, LanguageChoice::Hebrew);
        assert!(!available[4].1.is_empty());
        assert_eq!(available[5], (LanguageChoice::Portuguese, "Português do Brasil".into()));
    }

    /// Portuguese aliases select the installed catalog, and shared labels retain the English
    /// catalog’s keys and placeholders.
    #[test]
    fn portuguese_platform_tags_select_the_installed_shared_catalog() {
        crate::install_text();
        for tag in ["pt", "pt-BR", "pt_BR.UTF-8", "pt-Latn-BR", "pt-PT"] {
            assert_eq!(parse_language_choice(tag), LanguageChoice::Portuguese);
            assert_eq!(resolve_system_tags([tag], None), PORTUGUESE);
        }
        assert_eq!(resolve_system_tags(["en-US"], Some("pt_BR.UTF-8")), PORTUGUESE);
        assert_eq!(resolve_preference(LanguageChoice::Portuguese), PORTUGUESE);
        let _guard = solidcraft_ui_text::scope(PORTUGUESE);
        assert_eq!(solidcraft_ui_text::language(), PORTUGUESE);
        assert_eq!(logical_tr("ui.copy"), "Copiar");
        assert!(!is_rtl());

        let english = solidcraft_ui_text::Locale::for_language(ENGLISH).catalog().messages();
        let portuguese = solidcraft_ui_text::Locale::for_language(PORTUGUESE).catalog().messages();
        assert_eq!(english.len(), portuguese.len());
        for (key, original) in english {
            let translated = portuguese.get(key).unwrap_or_else(|| panic!("missing Portuguese translation for {key}"));
            assert!(!translated.trim().is_empty(), "{key} has an empty translation");
            assert_eq!(placeholder_names(original), placeholder_names(translated), "{key}");
        }
    }

    #[test]
    fn french_catalog_covers_all_english_keys_and_placeholders() {
        static EN_CAT: solidcraft_ui_text::Catalog = solidcraft_ui_text::Catalog::new("en", "English", include_str!("../assets/shared-ui/en.json"));
        static FR_CAT: solidcraft_ui_text::Catalog = solidcraft_ui_text::Catalog::new("fr", "Français", include_str!("../assets/shared-ui/fr.json"));

        let en = EN_CAT.messages();
        let fr = FR_CAT.messages();
        assert!(!en.is_empty());

        let missing: Vec<&String> = en.keys().filter(|k| !fr.contains_key(k.as_str())).collect();
        assert!(missing.is_empty(), "missing French translations in shared-ui/fr.json: {missing:?}");

        for (key, en_val) in en {
            let fr_val = fr.get(key).expect("checked above");
            assert!(!fr_val.trim().is_empty(), "{key} has empty French translation");
            assert_eq!(placeholder_names(en_val), placeholder_names(fr_val), "placeholder mismatch for {key}");
            // Names, symbols and format hints read the same in French.
            if !matches!(
                key.as_str(),
                "Actions"
                    | "Surface"
                    | "X"
                    | "Y"
                    | "Z"
                    | "color.hex"
                    | "color.hex_hint"
                    | "ui.colour_vision_deutan"
                    | "ui.colour_vision_protan"
                    | "ui.colour_vision_tritan"
                    | "ui.viewport_status_summary_more"
            ) {
                assert_ne!(en_val, fr_val, "{key} was left untranslated in shared-ui/fr.json");
            }
        }
    }

    #[test]
    fn scoped_french_translation_stays_left_to_right() {
        crate::install_text();
        assert_eq!(resolve_preference(LanguageChoice::French), FRENCH);
        {
            let _guard = solidcraft_ui_text::scope(FRENCH);
            assert!(!is_rtl());
            assert_eq!(solidcraft_ui_text::language(), FRENCH);
            assert_eq!(solidcraft_ui_text::tr("ui.copy"), "Copier");
            assert_eq!(solidcraft_ui_text::tr("ui.collapse"), "Réduire");
            assert_eq!(logical_tr("ui.cancel"), "Annuler");
            let formatted = solidcraft_ui_text::format("ui.details_show_all", &[("count", "12")]);
            assert_eq!(formatted, "Afficher les 12");
        }
        assert!(!is_rtl());
    }

    #[test]
    fn chinese_catalog_covers_all_english_keys_and_placeholders() {
        static EN_CAT: solidcraft_ui_text::Catalog = solidcraft_ui_text::Catalog::new("en", "English", include_str!("../assets/shared-ui/en.json"));
        static ZH_CAT: solidcraft_ui_text::Catalog = solidcraft_ui_text::Catalog::new("zh", "简体中文", include_str!("../assets/shared-ui/zh.json"));

        let en = EN_CAT.messages();
        let zh = ZH_CAT.messages();
        assert!(!en.is_empty());

        let missing: Vec<&String> = en.keys().filter(|k| !zh.contains_key(k.as_str())).collect();
        assert!(missing.is_empty(), "missing Chinese translations in shared-ui/zh.json: {missing:?}");

        for (key, en_val) in en {
            let zh_val = zh.get(key).expect("checked above");
            assert!(!zh_val.trim().is_empty(), "{key} has empty Chinese translation");
            assert_eq!(placeholder_names(en_val), placeholder_names(zh_val), "placeholder mismatch for {key}");
            // Names, symbols and format hints read the same in Chinese.
            if !matches!(key.as_str(), "X" | "Y" | "Z" | "color.hex" | "color.hex_hint" | "ui.viewport_status_summary_more") {
                assert_ne!(en_val, zh_val, "{key} was left untranslated in shared-ui/zh.json");
            }
        }
    }

    #[test]
    fn scoped_chinese_translation_stays_left_to_right() {
        crate::install_text();
        {
            let _guard = solidcraft_ui_text::scope(CHINESE);
            assert!(!is_rtl());
            assert_eq!(solidcraft_ui_text::language(), CHINESE);
            assert_eq!(solidcraft_ui_text::tr("ui.copy"), "复制");
            assert_eq!(solidcraft_ui_text::tr("ui.collapse"), "折叠");
            assert_eq!(logical_tr("ui.cancel"), "取消");
            let formatted = solidcraft_ui_text::format("ui.details_show_all", &[("count", "12")]);
            assert_eq!(formatted, "显示全部 12 项");
        }
        assert!(!is_rtl());
    }

    /// A script's font gate must not discard a Latin system locale. Chinese and Hebrew fall back
    /// to English only when their own face is missing.
    #[test]
    fn font_gates_apply_per_script_without_dropping_latin_locales() {
        assert_eq!(resolve_choice(LanguageChoice::System, FRENCH, false, false), FRENCH);
        assert_eq!(resolve_choice(LanguageChoice::System, FRENCH, true, true), FRENCH);
        assert_eq!(resolve_choice(LanguageChoice::System, HEBREW, false, false), ENGLISH);
        assert_eq!(resolve_choice(LanguageChoice::System, HEBREW, true, false), HEBREW);
        assert_eq!(resolve_choice(LanguageChoice::System, CHINESE, false, false), ENGLISH);
        assert_eq!(resolve_choice(LanguageChoice::System, CHINESE, false, true), CHINESE);
        assert_eq!(resolve_choice(LanguageChoice::System, ENGLISH, false, false), ENGLISH);
        assert_eq!(resolve_choice(LanguageChoice::Hebrew, HEBREW, false, true), ENGLISH);
        assert_eq!(resolve_choice(LanguageChoice::Hebrew, HEBREW, true, false), HEBREW);
        assert_eq!(resolve_choice(LanguageChoice::Chinese, CHINESE, true, false), ENGLISH);
        assert_eq!(resolve_choice(LanguageChoice::Chinese, CHINESE, false, true), CHINESE);
        assert_eq!(resolve_choice(LanguageChoice::French, FRENCH, false, false), FRENCH);
    }
}
