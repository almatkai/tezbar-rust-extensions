use serde_json::Value;

#[derive(Clone, Copy, Debug)]
pub struct LanguageInfo {
    pub code: &'static str,
    pub english_name: &'static str,
    pub chinese_name: &'static str,
    pub emoji: &'static str,
    pub google: &'static str,
    pub bing: &'static str,
    pub deepl_source: Option<&'static str>,
    pub deepl_target: Option<&'static str>,
    pub baidu: Option<&'static str>,
    pub tencent: Option<&'static str>,
    pub volcano: Option<&'static str>,
    pub caiyun: Option<&'static str>,
}

pub const LANGUAGES: &[LanguageInfo] = &[
    LanguageInfo { code: "auto", english_name: "Auto", chinese_name: "自动识别", emoji: "🌐", google: "auto", bing: "auto-detect", deepl_source: None, deepl_target: None, baidu: Some("auto"), tencent: Some("auto"), volcano: Some(""), caiyun: Some("auto") },
    LanguageInfo { code: "zh-CHS", english_name: "Chinese-Simplified", chinese_name: "简体中文", emoji: "🇨🇳", google: "zh-CN", bing: "zh-Hans", deepl_source: Some("ZH"), deepl_target: Some("ZH-HANS"), baidu: Some("zh"), tencent: Some("zh"), volcano: Some("zh"), caiyun: Some("zh") },
    LanguageInfo { code: "en", english_name: "English", chinese_name: "英语", emoji: "🇺🇸", google: "en", bing: "en", deepl_source: Some("EN"), deepl_target: Some("EN-US"), baidu: Some("en"), tencent: Some("en"), volcano: Some("en"), caiyun: Some("en") },
    LanguageInfo { code: "zh-CHT", english_name: "Chinese-Traditional", chinese_name: "繁体中文", emoji: "🇭🇰", google: "zh-TW", bing: "zh-Hant", deepl_source: Some("ZH"), deepl_target: Some("ZH-HANT"), baidu: Some("cht"), tencent: Some("zh-TW"), volcano: Some("zh-Hant"), caiyun: None },
    LanguageInfo { code: "ja", english_name: "Japanese", chinese_name: "日语", emoji: "🇯🇵", google: "ja", bing: "ja", deepl_source: Some("JA"), deepl_target: Some("JA"), baidu: Some("jp"), tencent: Some("ja"), volcano: Some("ja"), caiyun: Some("ja") },
    LanguageInfo { code: "ko", english_name: "Korean", chinese_name: "韩语", emoji: "🇰🇷", google: "ko", bing: "ko", deepl_source: Some("KO"), deepl_target: Some("KO"), baidu: Some("kor"), tencent: Some("ko"), volcano: Some("ko"), caiyun: None },
    LanguageInfo { code: "fr", english_name: "French", chinese_name: "法语", emoji: "🇫🇷", google: "fr", bing: "fr", deepl_source: Some("FR"), deepl_target: Some("FR"), baidu: Some("fra"), tencent: Some("fr"), volcano: Some("fr"), caiyun: None },
    LanguageInfo { code: "es", english_name: "Spanish", chinese_name: "西班牙语", emoji: "🇪🇸", google: "es", bing: "es", deepl_source: Some("ES"), deepl_target: Some("ES"), baidu: Some("spa"), tencent: Some("es"), volcano: Some("es"), caiyun: None },
    LanguageInfo { code: "pt", english_name: "Portuguese", chinese_name: "葡萄牙语", emoji: "🇵🇹", google: "pt", bing: "pt", deepl_source: Some("PT"), deepl_target: Some("PT-PT"), baidu: Some("pt"), tencent: Some("pt"), volcano: Some("pt"), caiyun: None },
    LanguageInfo { code: "it", english_name: "Italian", chinese_name: "意大利语", emoji: "🇮🇹", google: "it", bing: "it", deepl_source: Some("IT"), deepl_target: Some("IT"), baidu: Some("it"), tencent: Some("it"), volcano: Some("it"), caiyun: None },
    LanguageInfo { code: "de", english_name: "German", chinese_name: "德语", emoji: "🇩🇪", google: "de", bing: "de", deepl_source: Some("DE"), deepl_target: Some("DE"), baidu: Some("de"), tencent: Some("de"), volcano: Some("de"), caiyun: None },
    LanguageInfo { code: "ru", english_name: "Russian", chinese_name: "俄语", emoji: "🇷🇺", google: "ru", bing: "ru", deepl_source: Some("RU"), deepl_target: Some("RU"), baidu: Some("ru"), tencent: Some("ru"), volcano: Some("ru"), caiyun: None },
    LanguageInfo { code: "ar", english_name: "Arabic", chinese_name: "阿拉伯语", emoji: "🇦🇪", google: "ar", bing: "ar", deepl_source: Some("AR"), deepl_target: Some("AR"), baidu: Some("ara"), tencent: Some("ar"), volcano: Some("ar"), caiyun: None },
    LanguageInfo { code: "sv", english_name: "Swedish", chinese_name: "瑞典语", emoji: "🇸🇪", google: "sv", bing: "sv", deepl_source: Some("SV"), deepl_target: Some("SV"), baidu: Some("swe"), tencent: None, volcano: Some("sv"), caiyun: None },
    LanguageInfo { code: "ro", english_name: "Romanian", chinese_name: "罗马尼亚语", emoji: "🇷🇴", google: "ro", bing: "ro", deepl_source: Some("RO"), deepl_target: Some("RO"), baidu: Some("rom"), tencent: None, volcano: Some("ro"), caiyun: None },
    LanguageInfo { code: "th", english_name: "Thai", chinese_name: "泰语", emoji: "🇹🇭", google: "th", bing: "th", deepl_source: None, deepl_target: None, baidu: Some("th"), tencent: Some("th"), volcano: Some("th"), caiyun: None },
    LanguageInfo { code: "sk", english_name: "Slovak", chinese_name: "斯洛伐克语", emoji: "🇸🇰", google: "sk", bing: "sk", deepl_source: Some("SK"), deepl_target: Some("SK"), baidu: Some("slo"), tencent: None, volcano: Some("sk"), caiyun: None },
    LanguageInfo { code: "nl", english_name: "Dutch", chinese_name: "荷兰语", emoji: "🇳🇱", google: "nl", bing: "nl", deepl_source: Some("NL"), deepl_target: Some("NL"), baidu: Some("nl"), tencent: None, volcano: Some("nl"), caiyun: None },
    LanguageInfo { code: "hu", english_name: "Hungarian", chinese_name: "匈牙利语", emoji: "🇭🇺", google: "hu", bing: "hu", deepl_source: Some("HU"), deepl_target: Some("HU"), baidu: Some("hu"), tencent: None, volcano: Some("hu"), caiyun: None },
    LanguageInfo { code: "el", english_name: "Greek", chinese_name: "希腊语", emoji: "🇬🇷", google: "el", bing: "el", deepl_source: Some("EL"), deepl_target: Some("EL"), baidu: Some("el"), tencent: None, volcano: Some("el"), caiyun: None },
    LanguageInfo { code: "da", english_name: "Danish", chinese_name: "丹麦语", emoji: "🇩🇰", google: "da", bing: "da", deepl_source: Some("DA"), deepl_target: Some("DA"), baidu: Some("dan"), tencent: None, volcano: Some("da"), caiyun: None },
    LanguageInfo { code: "fi", english_name: "Finnish", chinese_name: "芬兰语", emoji: "🇫🇮", google: "fi", bing: "fi", deepl_source: Some("FI"), deepl_target: Some("FI"), baidu: Some("fin"), tencent: None, volcano: Some("fi"), caiyun: None },
    LanguageInfo { code: "pl", english_name: "Polish", chinese_name: "波兰语", emoji: "🇵🇱", google: "pl", bing: "pl", deepl_source: Some("PL"), deepl_target: Some("PL"), baidu: Some("pl"), tencent: None, volcano: Some("pl"), caiyun: None },
    LanguageInfo { code: "cs", english_name: "Czech", chinese_name: "捷克语", emoji: "🇨🇿", google: "cs", bing: "cs", deepl_source: Some("CS"), deepl_target: Some("CS"), baidu: Some("cs"), tencent: None, volcano: Some("cs"), caiyun: None },
    LanguageInfo { code: "tr", english_name: "Turkish", chinese_name: "土耳其语", emoji: "🇹🇷", google: "tr", bing: "tr", deepl_source: Some("TR"), deepl_target: Some("TR"), baidu: Some("tr"), tencent: Some("tr"), volcano: Some("tr"), caiyun: None },
    LanguageInfo { code: "lt", english_name: "Lithuanian", chinese_name: "立陶宛语", emoji: "🇱🇹", google: "lt", bing: "lt", deepl_source: Some("LT"), deepl_target: Some("LT"), baidu: Some("lit"), tencent: None, volcano: Some("lt"), caiyun: None },
    LanguageInfo { code: "lv", english_name: "Latvian", chinese_name: "拉脱维亚语", emoji: "🇱🇻", google: "lv", bing: "lv", deepl_source: Some("LV"), deepl_target: Some("LV"), baidu: Some("lav"), tencent: None, volcano: Some("lv"), caiyun: None },
    LanguageInfo { code: "uk", english_name: "Ukrainian", chinese_name: "乌克兰语", emoji: "🇺🇦", google: "uk", bing: "uk", deepl_source: Some("UK"), deepl_target: Some("UK"), baidu: Some("ukr"), tencent: None, volcano: Some("uk"), caiyun: None },
    LanguageInfo { code: "bg", english_name: "Bulgarian", chinese_name: "保加利亚语", emoji: "🇧🇬", google: "bg", bing: "bg", deepl_source: Some("BG"), deepl_target: Some("BG"), baidu: Some("bul"), tencent: None, volcano: Some("bg"), caiyun: None },
    LanguageInfo { code: "id", english_name: "Indonesian", chinese_name: "印尼语", emoji: "🇮🇩", google: "id", bing: "id", deepl_source: Some("ID"), deepl_target: Some("ID"), baidu: Some("id"), tencent: Some("id"), volcano: Some("id"), caiyun: None },
    LanguageInfo { code: "ms", english_name: "Malay", chinese_name: "马来语", emoji: "🇲🇾", google: "ms", bing: "ms", deepl_source: None, deepl_target: None, baidu: Some("msa"), tencent: Some("ms"), volcano: Some("ms"), caiyun: None },
    LanguageInfo { code: "sl", english_name: "Slovenian", chinese_name: "斯洛文尼亚语", emoji: "🇸🇮", google: "sl", bing: "sl", deepl_source: Some("SL"), deepl_target: Some("SL"), baidu: Some("slv"), tencent: None, volcano: Some("sl"), caiyun: None },
    LanguageInfo { code: "et", english_name: "Estonian", chinese_name: "爱沙尼亚语", emoji: "🇪🇪", google: "et", bing: "et", deepl_source: Some("ET"), deepl_target: Some("ET"), baidu: Some("est"), tencent: None, volcano: Some("et"), caiyun: None },
    LanguageInfo { code: "vi", english_name: "Vietnamese", chinese_name: "越南语", emoji: "🇻🇳", google: "vi", bing: "vi", deepl_source: None, deepl_target: None, baidu: Some("vie"), tencent: Some("vi"), volcano: Some("vi"), caiyun: None },
    LanguageInfo { code: "fa", english_name: "Persian", chinese_name: "波斯语", emoji: "🇮🇷", google: "fa", bing: "fa", deepl_source: None, deepl_target: None, baidu: Some("per"), tencent: None, volcano: Some("fa"), caiyun: None },
    LanguageInfo { code: "hi", english_name: "Hindi", chinese_name: "印地语", emoji: "🇮🇳", google: "hi", bing: "hi", deepl_source: None, deepl_target: None, baidu: Some("hin"), tencent: Some("hi"), volcano: Some("hi"), caiyun: None },
    LanguageInfo { code: "te", english_name: "Telugu", chinese_name: "泰卢固语", emoji: "🇮🇳", google: "te", bing: "te", deepl_source: None, deepl_target: None, baidu: Some("tel"), tencent: None, volcano: Some("te"), caiyun: None },
    LanguageInfo { code: "ta", english_name: "Tamil", chinese_name: "泰米尔语", emoji: "🇮🇳", google: "ta", bing: "ta", deepl_source: None, deepl_target: None, baidu: Some("tam"), tencent: None, volcano: Some("ta"), caiyun: None },
    LanguageInfo { code: "ur", english_name: "Urdu", chinese_name: "乌尔都语", emoji: "🇵🇰", google: "ur", bing: "ur", deepl_source: None, deepl_target: None, baidu: Some("urd"), tencent: None, volcano: Some("ur"), caiyun: None },
    LanguageInfo { code: "tl", english_name: "Tagalog", chinese_name: "菲律宾语", emoji: "🇵🇭", google: "tl", bing: "fil", deepl_source: None, deepl_target: None, baidu: Some("fil"), tencent: None, volcano: Some("tl"), caiyun: None },
    LanguageInfo { code: "km", english_name: "Khmer", chinese_name: "高棉语", emoji: "🇰🇭", google: "km", bing: "km", deepl_source: None, deepl_target: None, baidu: Some("khm"), tencent: None, volcano: Some("km"), caiyun: None },
    LanguageInfo { code: "lo", english_name: "Lao", chinese_name: "老挝语", emoji: "🇱🇦", google: "lo", bing: "lo", deepl_source: None, deepl_target: None, baidu: Some("lo"), tencent: None, volcano: Some("lo"), caiyun: None },
    LanguageInfo { code: "bn", english_name: "Bengali", chinese_name: "孟加拉语", emoji: "🇧🇩", google: "bn", bing: "bn", deepl_source: None, deepl_target: None, baidu: Some("ben"), tencent: None, volcano: Some("bn"), caiyun: None },
    LanguageInfo { code: "my", english_name: "Burmese", chinese_name: "缅甸语", emoji: "🇲🇲", google: "my", bing: "my", deepl_source: None, deepl_target: None, baidu: Some("bur"), tencent: None, volcano: Some("my"), caiyun: None },
    LanguageInfo { code: "no", english_name: "Norwegian", chinese_name: "挪威语", emoji: "🇳🇴", google: "no", bing: "nb", deepl_source: Some("NB"), deepl_target: Some("NB"), baidu: Some("nor"), tencent: None, volcano: Some("no"), caiyun: None },
    LanguageInfo { code: "ka", english_name: "Georgian", chinese_name: "格鲁吉亚语", emoji: "🇬🇪", google: "ka", bing: "ka", deepl_source: None, deepl_target: None, baidu: Some("geo"), tencent: None, volcano: Some("ka"), caiyun: None },
    LanguageInfo { code: "sr-Latn", english_name: "Serbian", chinese_name: "塞尔维亚语", emoji: "🇷🇸", google: "sr", bing: "sr-Latn", deepl_source: None, deepl_target: None, baidu: Some("srp"), tencent: None, volcano: Some("sr"), caiyun: None },
    LanguageInfo { code: "hr", english_name: "Croatian", chinese_name: "克罗地亚语", emoji: "🇭🇷", google: "hr", bing: "hr", deepl_source: None, deepl_target: None, baidu: Some("hrv"), tencent: None, volcano: Some("hr"), caiyun: None },
    LanguageInfo { code: "mn", english_name: "Mongolian", chinese_name: "蒙古语", emoji: "🇲🇳", google: "mn", bing: "mn-Cyrl", deepl_source: None, deepl_target: None, baidu: Some("mon"), tencent: None, volcano: Some("mn"), caiyun: None },
    LanguageInfo { code: "he", english_name: "Hebrew", chinese_name: "希伯来语", emoji: "🇮🇱", google: "iw", bing: "he", deepl_source: Some("HE"), deepl_target: Some("HE"), baidu: Some("heb"), tencent: None, volcano: Some("he"), caiyun: None },
];

pub fn normalize_code(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    match trimmed {
        "fil" => "tl",
        "sr" => "sr-Latn",
        "iw" => "he",
        "zh-CN" | "zh-Hans" => "zh-CHS",
        "zh-TW" | "zh-Hant" => "zh-CHT",
        _ => LANGUAGES
            .iter()
            .find(|l| l.code == trimmed)
            .map(|l| l.code)
            .unwrap_or("en"),
    }
}

pub fn lookup(code: &str) -> Option<&'static LanguageInfo> {
    let norm = match code.trim() {
        "fil" => "tl",
        "sr" => "sr-Latn",
        "iw" => "he",
        "zh-CN" | "zh-Hans" => "zh-CHS",
        "zh-TW" | "zh-Hant" => "zh-CHT",
        other => other,
    };
    LANGUAGES.iter().find(|l| l.code == norm)
}

pub fn get_info(code: &str) -> &'static LanguageInfo {
    lookup(code).unwrap_or(&LANGUAGES[2]) // English fallback
}

pub fn preferred_languages(prefs: &Value) -> (&'static LanguageInfo, &'static LanguageInfo) {
    let l1_raw = prefs["language1"].as_str().unwrap_or("zh-CHS");
    let l2_raw = prefs["language2"].as_str().unwrap_or("en");
    let l1 = lookup(l1_raw).filter(|l| l.code != "auto").unwrap_or(&LANGUAGES[1]);
    let l2 = lookup(l2_raw).filter(|l| l.code != "auto").unwrap_or(&LANGUAGES[2]);
    (l1, l2)
}

pub fn is_language_conflict(prefs: &Value) -> bool {
    let (l1, l2) = preferred_languages(prefs);
    l1.code == l2.code
}

pub fn auto_target_language(
    from: &str,
    l1: &'static LanguageInfo,
    l2: &'static LanguageInfo,
) -> &'static LanguageInfo {
    let norm = normalize_code(from);
    if norm == l1.code {
        l2
    } else {
        l1
    }
}

pub fn display_badge(info: &LanguageInfo, flags_are_not_languages: bool) -> String {
    if flags_are_not_languages {
        info.google.to_ascii_uppercase()
    } else {
        format!("{} {}", info.emoji, info.english_name)
    }
}

/// Heuristic local language detection covering CJK, Kana, Hangul, Cyrillic, Arabic, Greek,
/// Southeast/South Asian scripts, Hebrew, Georgian, and Latin diacritics.
pub fn detect_local(text: &str, l1: &LanguageInfo, l2: &LanguageInfo) -> &'static str {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "auto";
    }

    let mut hiragana_katakana = 0usize;
    let mut hangul = 0usize;
    let mut han = 0usize;
    let mut cyrillic = 0usize;
    let mut arabic = 0usize;
    let mut hebrew = 0usize;
    let mut greek = 0usize;
    let mut thai = 0usize;
    let mut devanagari = 0usize;
    let mut bengali = 0usize;
    let mut tamil = 0usize;
    let mut telugu = 0usize;
    let mut khmer = 0usize;
    let mut lao = 0usize;
    let mut myanmar = 0usize;
    let mut georgian = 0usize;
    let mut latin = 0usize;

    for ch in trimmed.chars() {
        let cp = ch as u32;
        match cp {
            0x3040..=0x30FF | 0x31F0..=0x31FF => hiragana_katakana += 1,
            0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F => hangul += 1,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF => han += 1,
            0x0400..=0x04FF => cyrillic += 1,
            0x0600..=0x06FF | 0x0750..=0x077F => arabic += 1,
            0x0590..=0x05FF => hebrew += 1,
            0x0370..=0x03FF => greek += 1,
            0x0E00..=0x0E7F => thai += 1,
            0x0900..=0x097F => devanagari += 1,
            0x0980..=0x09FF => bengali += 1,
            0x0B80..=0x0BFF => tamil += 1,
            0x0C00..=0x0C7F => telugu += 1,
            0x1780..=0x17FF => khmer += 1,
            0x0E80..=0x0EFF => lao += 1,
            0x1000..=0x109F => myanmar += 1,
            0x10A0..=0x10FF => georgian += 1,
            _ if ch.is_ascii_alphabetic() || (0x00C0..=0x024F).contains(&cp) || (0x1E00..=0x1EFF).contains(&cp) => {
                latin += 1;
            }
            _ => {}
        }
    }

    if hiragana_katakana > 0 {
        return "ja";
    }
    if hangul > 0 {
        return "ko";
    }
    if han > 0 {
        if l1.code == "zh-CHT" || l2.code == "zh-CHT" {
            // Keep zh-CHS unless user explicitly prefers zh-CHT without zh-CHS
            if l1.code != "zh-CHS" && l2.code != "zh-CHS" {
                return "zh-CHT";
            }
        }
        return "zh-CHS";
    }
    if cyrillic > 0 {
        if trimmed.chars().any(|c| matches!(c, 'і' | 'І' | 'ї' | 'Ї' | 'є' | 'Є' | 'ґ' | 'Ґ')) {
            return "uk";
        }
        if trimmed.chars().any(|c| matches!(c, 'ө' | 'Ө' | 'ү' | 'Ү')) {
            return "mn";
        }
        if l1.code == "bg" || l2.code == "bg" {
            return "bg";
        }
        return "ru";
    }
    if arabic > 0 {
        if trimmed.chars().any(|c| matches!(c, 'پ' | 'چ' | 'ژ' | 'گ')) {
            return if trimmed.chars().any(|c| matches!(c, 'ٹ' | 'ڈ' | 'ڑ' | 'ں' | 'ے' | 'ہ')) {
                "ur"
            } else {
                "fa"
            };
        }
        if l1.code == "fa" || l1.code == "ur" {
            return l1.code;
        }
        return "ar";
    }
    if hebrew > 0 { return "he"; }
    if greek > 0 { return "el"; }
    if thai > 0 { return "th"; }
    if devanagari > 0 { return "hi"; }
    if bengali > 0 { return "bn"; }
    if tamil > 0 { return "ta"; }
    if telugu > 0 { return "te"; }
    if khmer > 0 { return "km"; }
    if lao > 0 { return "lo"; }
    if myanmar > 0 { return "my"; }
    if georgian > 0 { return "ka"; }

    if latin > 0 {
        if trimmed.chars().any(|c| matches!(c, 'ă' | 'â' | 'đ' | 'ê' | 'ô' | 'ơ' | 'ư' | 'Ă' | 'Đ' | 'Ơ' | 'Ư'))
            && trimmed.chars().any(|c| c as u32 >= 0x1EA0)
        {
            return "vi";
        }
        if trimmed.chars().any(|c| matches!(c, 'ß' | 'ä' | 'ö' | 'ü' | 'Ä' | 'Ö' | 'Ü')) {
            if trimmed.contains('ß') || trimmed.to_lowercase().contains("sch") || trimmed.to_lowercase().contains("und ") {
                return "de";
            }
        }
        if trimmed.chars().any(|c| matches!(c, 'ñ' | '¿' | '¡' | 'Ñ')) {
            return "es";
        }
        if trimmed.chars().any(|c| matches!(c, 'ğ' | 'ş' | 'ı' | 'İ' | 'Ğ' | 'Ş')) {
            return "tr";
        }
        if trimmed.chars().any(|c| matches!(c, 'ł' | 'ą' | 'ę' | 'ś' | 'ź' | 'ż' | 'ń' | 'Ł')) {
            return "pl";
        }
        if trimmed.chars().any(|c| matches!(c, 'œ' | 'ç' | 'à' | 'è' | 'é' | 'ê' | 'ù'))
            && !trimmed.chars().any(|c| matches!(c, 'ã' | 'õ'))
        {
            if trimmed.chars().any(|c| matches!(c, 'œ' | 'à' | 'è' | 'ê' | 'ù')) {
                return "fr";
            }
        }
        if trimmed.chars().any(|c| matches!(c, 'ã' | 'õ' | 'Ã' | 'Õ')) {
            return "pt";
        }
        if l1.code != "en" && l2.code != "en" && is_latin_language(l1.code) {
            return l1.code;
        }
        return "en";
    }

    if trimmed.chars().all(|c| c.is_ascii_digit() || c.is_ascii_punctuation() || c.is_whitespace()) {
        return "en";
    }

    "auto"
}

fn is_latin_language(code: &str) -> bool {
    matches!(
        code,
        "en" | "fr" | "es" | "pt" | "it" | "de" | "sv" | "ro" | "sk" | "nl" | "hu"
            | "da" | "fi" | "pl" | "cs" | "tr" | "lt" | "lv" | "id" | "ms" | "sl"
            | "et" | "vi" | "tl" | "no" | "sr-Latn" | "hr"
    )
}

pub fn looks_like_word(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.chars().count() > 48 {
        return false;
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    words.len() <= 3 && trimmed.chars().all(|c| !matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | ';' | '；'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_aliases_and_detects_conflicts() {
        assert_eq!(normalize_code("fil"), "tl");
        assert_eq!(normalize_code("sr"), "sr-Latn");
        assert!(is_language_conflict(&json!({"language1": "en", "language2": "en"})));
        assert!(is_language_conflict(&json!({"language1": "sr", "language2": "sr-Latn"})));
        assert!(!is_language_conflict(&json!({"language1": "zh-CHS", "language2": "en"})));
    }

    #[test]
    fn detects_scripts_and_selects_opposite_target() {
        let (l1, l2) = preferred_languages(&json!({"language1": "zh-CHS", "language2": "en"}));
        assert_eq!(detect_local("hello world", l1, l2), "en");
        assert_eq!(detect_local("你好世界", l1, l2), "zh-CHS");
        assert_eq!(detect_local("こんにちは", l1, l2), "ja");
        assert_eq!(detect_local("안녕하세요", l1, l2), "ko");
        assert_eq!(detect_local("Привет мир", l1, l2), "ru");
        assert_eq!(auto_target_language("en", l1, l2).code, "zh-CHS");
        assert_eq!(auto_target_language("zh-CHS", l1, l2).code, "en");
    }
}
