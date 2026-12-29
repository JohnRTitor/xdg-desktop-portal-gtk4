//! Locale resolution for the bundled translation catalogs.
//!
//! `current_locale` reports a BCP-47 tag such as `zh-CN` or `pt-BR`, while
//! rust-i18n keys catalogs by file stem (`zh_CN`, `pt_BR`, ...). Resolution
//! prefers the most specific catalog that exists and otherwise falls back to
//! the primary language, then English.

use language_tags::LanguageTag;

/// Resolve a BCP-47 locale (as reported by `current_locale`) to a bundled
/// catalog name.
///
/// Chinese defaults to Simplified (`zh_CN`) unless the script or region
/// indicates Traditional (`zh_TW`).
pub fn resolve_locale(current: &str) -> String {
    let Ok(tag) = LanguageTag::parse(current) else {
        return "en".to_owned();
    };

    let available: Vec<String> = rust_i18n::available_locales!()
        .iter()
        .map(|locale| locale.to_string())
        .collect();
    let has = |candidate: &str| available.iter().any(|locale| locale == candidate);

    let language = tag.primary_language();
    let mut candidates = Vec::new();

    // Exact regional catalog first: zh-CN -> zh_CN, pt-BR -> pt_BR, en-GB -> en_GB.
    candidates.push(tag.to_string().replace('-', "_"));

    // Chinese: prefer the script/region variant, defaulting to Simplified.
    if language == "zh" {
        let traditional = tag.script().is_some_and(|script| script == "Hant")
            || matches!(tag.region(), Some("TW" | "HK" | "MO"));
        candidates.push(if traditional { "zh_TW" } else { "zh_CN" }.to_owned());
    }

    candidates.push(language.to_owned());
    candidates.push("en".to_owned());

    candidates
        .into_iter()
        .find(|candidate| has(candidate))
        .unwrap_or_else(|| "en".to_owned())
}

#[cfg(test)]
mod tests {
    use super::resolve_locale;

    #[test]
    fn chinese_simplified_variants() {
        for tag in ["zh", "zh-CN", "zh-Hans", "zh-Hans-CN", "zh-SG"] {
            assert_eq!(resolve_locale(tag), "zh_CN", "{tag}");
        }
    }

    #[test]
    fn chinese_traditional_variants() {
        for tag in ["zh-TW", "zh-Hant", "zh-Hant-TW", "zh-HK", "zh-MO"] {
            assert_eq!(resolve_locale(tag), "zh_TW", "{tag}");
        }
    }

    #[test]
    fn regional_catalogs_are_preferred() {
        assert_eq!(resolve_locale("pt-BR"), "pt_BR");
        assert_eq!(resolve_locale("pt-PT"), "pt");
        assert_eq!(resolve_locale("en-GB"), "en_GB");
        assert_eq!(resolve_locale("en-US"), "en");
    }

    #[test]
    fn falls_back_to_primary_language_then_english() {
        assert_eq!(resolve_locale("de-DE"), "de");
        assert_eq!(resolve_locale("kab"), "kab");
        assert_eq!(resolve_locale("xx-YY"), "en");
        assert_eq!(resolve_locale("not a locale"), "en");
    }
}
