//! Translations. To add a language, add its catalog here and to `LANGUAGES`.

use std::{
    collections::HashMap,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

type Catalog = HashMap<&'static str, &'static str>;

/// Code and own name of each language. The first one fills in for missing texts.
pub const LANGUAGES: [(&str, &str); 2] = [("en", "English"), ("de", "Deutsch")];
const SOURCES: [&str; LANGUAGES.len()] = [
    include_str!("locales/en.json"),
    include_str!("locales/de.json"),
];

static CATALOGS: [OnceLock<Catalog>; LANGUAGES.len()] =
    [const { OnceLock::new() }; LANGUAGES.len()];
static CURRENT: AtomicUsize = AtomicUsize::new(0);

fn catalog(index: usize) -> &'static Catalog {
    CATALOGS[index].get_or_init(|| serde_json::from_str(SOURCES[index]).expect("valid catalog"))
}

fn index(code: &str) -> usize {
    LANGUAGES
        .iter()
        .position(|(known, _)| *known == code)
        .unwrap_or_default()
}

/// Selects the language of `tr`; unknown codes mean English.
pub fn select(code: &str) {
    CURRENT.store(index(code), Ordering::Relaxed);
}

fn lookup(key: &str, language: usize) -> Option<&'static str> {
    catalog(language)
        .get(key)
        .or_else(|| catalog(0).get(key))
        .copied()
}

pub fn text(key: &str, code: &str) -> &'static str {
    lookup(key, index(code)).unwrap_or_else(|| {
        log::error!("no text for {key}");
        ""
    })
}

/// The text in the selected language.
pub fn tr(key: &'static str) -> &'static str {
    lookup(key, CURRENT.load(Ordering::Relaxed)).unwrap_or(key)
}

/// The same, with `{}` replaced.
pub fn tr_with(key: &'static str, value: impl std::fmt::Display) -> String {
    tr(key).replacen("{}", &value.to_string(), 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogs_match_each_other_and_the_code() {
        for language in 1..LANGUAGES.len() {
            assert_eq!(catalog(0).len(), catalog(language).len());
            for (key, text) in catalog(0) {
                let other = catalog(language).get(key).expect(key);
                assert_eq!(text.contains("{}"), other.contains("{}"), "{key}");
            }
        }
        assert_eq!(text("bed", "de"), "Bett");
        assert_eq!(text("bed", "xx"), "Bed");
        for (file, source) in [
            ("main", include_str!("../ui/main.slint")),
            ("afc", include_str!("../ui/afc.slint")),
            ("shortcuts", include_str!("../ui/shortcuts.slint")),
            ("pages", include_str!("../ui/pages.slint")),
            ("setup", include_str!("../ui/setup.slint")),
            ("keyboard", include_str!("../ui/keyboard.slint")),
            ("widgets", include_str!("../ui/widgets.slint")),
        ] {
            for call in source.split("I18n.text(").skip(1) {
                let argument = call.split(')').next().unwrap();
                for key in argument.split('"').skip(1).step_by(2) {
                    assert!(catalog(0).contains_key(key), "{key} in {file}.slint");
                }
            }
        }
    }

    /// The firmware only contains glyphs of the characters in `Glyphs`.
    #[test]
    fn every_character_is_embedded() {
        let source = include_str!("../ui/widgets.slint");
        let glyphs = source.split("global Glyphs {").nth(1).unwrap();
        let glyphs = glyphs.split("\n}").next().unwrap();
        for language in 0..LANGUAGES.len() {
            for character in catalog(language).values().flat_map(|text| text.chars()) {
                assert!(
                    character == ' ' || glyphs.contains(character),
                    "{character:?}"
                );
            }
        }
    }
}
