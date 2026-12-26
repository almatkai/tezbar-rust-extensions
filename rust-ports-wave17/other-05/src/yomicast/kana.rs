//! Latin letters and katakana as hiragana, and what counts as Japanese.

/// Syllables by the letters before the vowel, for a, i, u, e and o. An empty one does not exist.
const SYLLABLES: [(&str, [&str; 5]); 46] = [
    ("", ["あ", "い", "う", "え", "お"]),
    ("k", ["か", "き", "く", "け", "こ"]),
    ("c", ["か", "し", "く", "せ", "こ"]),
    ("g", ["が", "ぎ", "ぐ", "げ", "ご"]),
    ("s", ["さ", "し", "す", "せ", "そ"]),
    ("z", ["ざ", "じ", "ず", "ぜ", "ぞ"]),
    ("t", ["た", "ち", "つ", "て", "と"]),
    ("d", ["だ", "ぢ", "づ", "で", "ど"]),
    ("n", ["な", "に", "ぬ", "ね", "の"]),
    ("h", ["は", "ひ", "ふ", "へ", "ほ"]),
    ("f", ["ふぁ", "ふぃ", "ふ", "ふぇ", "ふぉ"]),
    ("b", ["ば", "び", "ぶ", "べ", "ぼ"]),
    ("p", ["ぱ", "ぴ", "ぷ", "ぺ", "ぽ"]),
    ("m", ["ま", "み", "む", "め", "も"]),
    ("y", ["や", "", "ゆ", "いぇ", "よ"]),
    ("r", ["ら", "り", "る", "れ", "ろ"]),
    ("w", ["わ", "うぃ", "う", "うぇ", "を"]),
    ("j", ["じゃ", "じ", "じゅ", "じぇ", "じょ"]),
    ("v", ["ゔぁ", "ゔぃ", "ゔ", "ゔぇ", "ゔぉ"]),
    ("q", ["くぁ", "くぃ", "く", "くぇ", "くぉ"]),
    ("l", ["ぁ", "ぃ", "ぅ", "ぇ", "ぉ"]),
    ("x", ["ぁ", "ぃ", "ぅ", "ぇ", "ぉ"]),
    ("ky", ["きゃ", "きぃ", "きゅ", "きぇ", "きょ"]),
    ("gy", ["ぎゃ", "ぎぃ", "ぎゅ", "ぎぇ", "ぎょ"]),
    ("sh", ["しゃ", "し", "しゅ", "しぇ", "しょ"]),
    ("sy", ["しゃ", "しぃ", "しゅ", "しぇ", "しょ"]),
    ("zy", ["じゃ", "じぃ", "じゅ", "じぇ", "じょ"]),
    ("jy", ["じゃ", "じぃ", "じゅ", "じぇ", "じょ"]),
    ("ch", ["ちゃ", "ち", "ちゅ", "ちぇ", "ちょ"]),
    ("ty", ["ちゃ", "ちぃ", "ちゅ", "ちぇ", "ちょ"]),
    ("ts", ["つぁ", "つぃ", "つ", "つぇ", "つぉ"]),
    ("th", ["てゃ", "てぃ", "てゅ", "てぇ", "てょ"]),
    ("dy", ["ぢゃ", "ぢぃ", "ぢゅ", "ぢぇ", "ぢょ"]),
    ("dh", ["でゃ", "でぃ", "でゅ", "でぇ", "でょ"]),
    ("ny", ["にゃ", "にぃ", "にゅ", "にぇ", "にょ"]),
    ("hy", ["ひゃ", "ひぃ", "ひゅ", "ひぇ", "ひょ"]),
    ("by", ["びゃ", "びぃ", "びゅ", "びぇ", "びょ"]),
    ("py", ["ぴゃ", "ぴぃ", "ぴゅ", "ぴぇ", "ぴょ"]),
    ("my", ["みゃ", "みぃ", "みゅ", "みぇ", "みょ"]),
    ("ry", ["りゃ", "りぃ", "りゅ", "りぇ", "りょ"]),
    ("wh", ["うぁ", "うぃ", "う", "うぇ", "うぉ"]),
    ("ly", ["ゃ", "ぃ", "ゅ", "ぇ", "ょ"]),
    ("xy", ["ゃ", "ぃ", "ゅ", "ぇ", "ょ"]),
    ("lts", ["", "", "っ", "", ""]),
    ("xts", ["", "", "っ", "", ""]),
    ("xt", ["", "", "っ", "", ""]),
];

/// The syllable at the start of `letters` and how many letters it takes.
fn syllable(letters: &[char]) -> Option<(&'static str, usize)> {
    let at = letters.iter().take(4).position(|letter| "aiueo".contains(*letter))?;
    let vowel = "aiueo".find(letters[at])?;
    let before: String = letters[..at].iter().collect();
    let kana = SYLLABLES.iter().find(|(name, _)| *name == before)?.1[vowel];
    (!kana.is_empty()).then_some((kana, at + 1))
}

/// Everything that can be hiragana becomes hiragana; the rest stays. The sign for a long vowel
/// stays too, so ケーキ is けーき in the index and in a question.
pub fn to_hiragana(text: &str) -> String {
    let letters: Vec<char> = text.trim().to_lowercase().chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while let Some(&letter) = letters.get(at) {
        let next = letters.get(at + 1).copied();
        if let Some((kana, length)) = syllable(&letters[at..]) {
            out.push_str(kana);
            at += length;
            continue;
        }
        at += 1;
        match letter {
            'ァ'..='ヶ' => out.push(char::from_u32(u32::from(letter) - 0x60).unwrap_or(letter)),
            '-' if !out.is_empty() => out.push('ー'),
            'n' => {
                out.push('ん');
                if next == Some('\'') {
                    at += 1;
                }
            }
            // A doubled consonant is a small tsu; "tch" too.
            _ if letter.is_ascii_lowercase() && (next == Some(letter) || (letter == 't' && next == Some('c'))) => out.push('っ'),
            _ => out.push(letter),
        }
    }
    out
}

pub fn is_kana(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| matches!(c, 'ぁ'..='ゖ' | 'ゝ' | 'ゞ' | 'ァ'..='ヺ' | 'ー' | '・' | '゛' | '゜'))
}

pub fn is_japanese(text: &str) -> bool {
    let word = |c: char| matches!(c, 'ぁ'..='ヿ' | '㐀'..='䶿' | '一'..='鿿' | '豈'..='﫿' | '\u{20000}'..='\u{3ffff}' | '々' | '〆' | '〇' | 'ｦ'..='ﾟ');
    let sign = |c: char| matches!(c, '、'..='〿' | '！'..='～' | '0'..='9');
    text.chars().any(word) && text.chars().all(|c| word(c) || sign(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_become_kana() {
        for (latin, kana) in [
            ("sake", "さけ"),
            ("Konnichiwa", "こんにちわ"),
            ("kon", "こん"),
            ("shin'you", "しんよう"),
            ("kitte", "きって"),
            ("matcha", "まっちゃ"),
            ("kyou", "きょう"),
            ("ke-ki", "けーき"),
            ("tsuzuku", "つずく"),
            ("ryokucha", "りょくちゃ"),
            ("xtsu", "っ"),
            ("ケーキ", "けーき"),
            ("カタカナ", "かたかな"),
            ("食べru", "食べる"),
            ("", ""),
        ] {
            assert_eq!(to_hiragana(latin), kana, "{latin}");
        }
        assert!(!is_japanese(&to_hiragana("cat")) && !is_japanese(&to_hiragana("to eat")) && !is_japanese(&to_hiragana("привет 👋")));
    }

    #[test]
    fn scripts() {
        assert!(is_kana("けーき") && !is_kana("食べる") && !is_kana("") && !is_kana("a"));
        assert!(is_japanese("食べる") && is_japanese("２月") && is_japanese("お茶。") && !is_japanese("12") && !is_japanese("お茶 x"));
    }
}
