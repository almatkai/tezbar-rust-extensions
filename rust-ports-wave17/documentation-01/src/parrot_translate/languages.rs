//! The languages of the settings, and their names for Google and for the voices of the system.

pub struct Language {
    pub id: &'static str,
    pub title: &'static str,
    pub google: &'static str,
    /// The usual voice of macOS. Some languages have joke voices, which come first in its list.
    #[cfg_attr(all(windows, not(feature = "fixture-network")), allow(dead_code))]
    pub voice: &'static str,
    /// How macOS names the language of a voice.
    #[cfg_attr(all(windows, not(feature = "fixture-network")), allow(dead_code))]
    pub locale: &'static str,
    /// How Windows names the language of a voice.
    #[cfg_attr(not(all(windows, not(feature = "fixture-network"))), allow(dead_code))]
    pub windows: &'static str,
}

const fn language(id: &'static str, title: &'static str, voice: &'static str, locale: &'static str, windows: &'static str) -> Language {
    Language { id, title, google: id, voice, locale, windows }
}

pub const LANGUAGES: [Language; 26] = [
    Language { google: "zh-CN", ..language("zh-CHS", "Chinese-Simplified", "Tingting", "zh_CN", "804") },
    language("en", "English", "Samantha", "en_US", "409"),
    language("ja", "Japanese", "Kyoko", "ja_JP", "411"),
    language("ko", "Korean", "Yuna", "ko_KR", "412"),
    language("fr", "French", "Thomas", "fr_FR", "40C"),
    language("es", "Spanish", "Mónica", "es_ES", "C0A"),
    language("pt", "Portuguese", "Luciana", "pt_BR", "416"),
    language("it", "Italian", "Alice", "it_IT", "410"),
    language("ru", "Russian", "Milena", "ru_RU", "419"),
    language("de", "German", "Anna", "de_DE", "407"),
    language("ar", "Arabic", "Majed", "ar_001", "401"),
    language("sv", "Swedish", "Alva", "sv_SE", "41D"),
    Language { google: "iw", ..language("he", "Hebrew", "Carmit", "he_IL", "40D") },
    language("id", "Indonesian", "Damayanti", "id_ID", "421"),
    language("nl", "Dutch", "Xander", "nl_NL", "413"),
    language("ro", "Romanian", "Ioana", "ro_RO", "418"),
    language("th", "Thai", "Kanya", "th_TH", "41E"),
    language("sk", "Slovak", "Laura", "sk_SK", "41B"),
    language("hi", "Hindi", "Lekha", "hi_IN", "439"),
    language("hu", "Hungarian", "Tünde", "hu_HU", "40E"),
    language("el", "Greek", "Melina", "el_GR", "408"),
    language("da", "Danish", "Sara", "da_DK", "406"),
    language("fi", "Finnish", "Satu", "fi_FI", "40B"),
    language("tr", "Turkish", "Yelda", "tr_TR", "41F"),
    language("pl", "Polish", "Zosia", "pl_PL", "415"),
    language("cs", "Czech", "Zuzana", "cs_CZ", "405"),
];

pub fn by_id(id: &str) -> Option<&'static Language> {
    static ALL: [Language; 26] = LANGUAGES;
    ALL.iter().find(|language| language.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn every_language_of_the_settings_is_known() {
        let manifest: Value = serde_json::from_str(include_str!("../../parrot-translate/extension.json")).unwrap();
        for preference in &manifest["preferences"].as_array().unwrap()[..2] {
            let choices = preference["data"].as_array().unwrap();
            assert_eq!(choices.len(), LANGUAGES.len());
            assert!(choices.iter().all(|choice| by_id(choice["value"].as_str().unwrap()).is_some()));
        }
        assert!(by_id("").is_none());
    }
}
