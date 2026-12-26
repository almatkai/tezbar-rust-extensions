//! Dummy text of an exact length in Japanese or English.
use crate::input;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::text;

const MOST: i64 = 10_000;

/// The number at the start of what was typed. No number means one character.
fn length(raw: &str) -> usize {
    let raw = raw.trim_start();
    let (sign, digits) = match raw.strip_prefix(['-', '+']) {
        Some(rest) => (if raw.starts_with('-') { -1 } else { 1 }, rest),
        None => (1, raw),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return 1;
    }
    let number = digits.parse::<i64>().unwrap_or(i64::MAX).saturating_mul(sign);
    usize::try_from(number.clamp(0, MOST)).unwrap_or(1)
}

fn pick<'a>(words: &[&'a str]) -> Result<&'a str, String> {
    Ok(words.get(input::below(words.len())?).copied().unwrap_or_default())
}

/// The first `count` characters.
fn cut(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

mod japanese {
    use super::*;

    const THINGS: [&str; 30] = [
        "山", "川", "海", "空", "森", "町", "駅", "店", "部屋", "窓", "机", "手紙", "写真", "新聞", "花", "犬", "猫", "鳥", "魚", "雨", "風", "雪", "光", "声",
        "朝", "夜", "庭", "橋", "道", "祭り",
    ];
    const LINKS: [&str; 5] = ["は", "が", "を", "に", "へ"];
    const DOING: [&str; 24] = [
        "開ける", "閉める", "探す", "見つける", "選ぶ", "運ぶ", "並べる", "集める", "数える", "描く", "歌う", "笑う", "泣く", "眠る", "登る", "降りる", "泳ぐ",
        "飛ぶ", "渡る", "曲がる", "止まる", "動く", "光る", "残る",
    ];
    const BEING: [&str; 20] = [
        "白い", "黒い", "赤い", "青い", "広い", "狭い", "深い", "浅い", "重い", "軽い", "丸い", "細い", "太い", "若い", "近い", "遠い", "静か", "丈夫", "便利",
        "優しい",
    ];
    const HOW: [&str; 16] = [
        "いつも", "まだ", "もう", "きっと", "ずっと", "そっと", "突然", "再び", "毎日", "今朝", "今夜", "次第に", "急に", "静かに", "丁寧に", "一緒に",
    ];
    /// The first five also follow an adjective.
    const ENDS: [&str; 10] = ["のです", "のでした", "のだ", "のだった", "のでしょう", "ようです", "はずです", "つもりだ", "ことにした", "かもしれない"];
    const BUT: [&str; 12] = ["さらに", "けれども", "すると", "そこで", "したがって", "ところが", "あるいは", "なお", "とはいえ", "やがて", "ちなみに", "同時に"];
    const MARKS: [&str; 10] = ["。", "。", "。", "。", "？", "！", "、", "、", "、", "。"];

    fn phrase() -> Result<String, String> {
        Ok(match input::below(5)? {
            0 => [pick(&THINGS)?, pick(&LINKS)?, pick(&DOING)?, pick(&ENDS)?].concat(),
            1 => [pick(&THINGS)?, "は", pick(&BEING)?, pick(&ENDS[..5])?].concat(),
            2 => [pick(&HOW)?, pick(&DOING)?, pick(&ENDS)?].concat(),
            3 => [pick(&THINGS)?, pick(&LINKS)?, pick(&THINGS)?, pick(&LINKS)?, pick(&DOING)?, pick(&ENDS)?].concat(),
            _ => [pick(&HOW)?, pick(&BEING)?, pick(&THINGS)?, "が", pick(&DOING)?, pick(&ENDS[..5])?].concat(),
        })
    }

    pub fn ends(text: &str) -> bool {
        text.ends_with(['。', '！', '？'])
    }

    pub fn write(count: usize) -> Result<String, String> {
        let mut out = String::new();
        let mut length = 0;
        while length < count {
            let mut next = String::new();
            if !out.is_empty() && !ends(&out) {
                next = format!("　{}", pick(&BUT)?);
            }
            next += &phrase()?;
            next += pick(&MARKS)?;
            length += next.chars().count();
            out += &next;
        }
        let out = cut(&out, count);
        // A cut sentence still ends like one, unless there is hardly any text.
        Ok(if count > 5 && !ends(&out) { cut(&out, count - 1) + "。" } else { out })
    }
}

mod english {
    use super::*;

    const OPENERS: [&str; 14] =
        ["Every", "Once", "Perhaps", "Today", "Under", "Between", "Some", "Until", "Despite", "Beyond", "Each", "Around", "Without", "Later"];
    const WORDS: [&str; 90] = [
        "river", "stone", "bridge", "garden", "window", "letter", "morning", "evening", "winter", "summer", "forest", "mountain", "harbor", "station", "market",
        "kitchen", "lantern", "paper", "pencil", "button", "ribbon", "basket", "blanket", "candle", "carpet", "copper", "silver", "velvet", "marble", "cotton",
        "gentle", "quiet", "narrow", "broad", "simple", "bright", "hollow", "steady", "curious", "patient", "careful", "certain", "distant", "familiar",
        "carries", "follows", "gathers", "holds", "keeps", "leaves", "meets", "opens", "passes", "reaches", "returns", "settles", "turns", "waits", "walks",
        "slowly", "softly", "nearly", "always", "seldom", "together", "apart", "forward", "again", "almost", "a", "the", "and", "or", "of", "on", "by", "with",
        "for", "near", "past", "through", "across", "against", "toward", "within", "before", "behind", "beside", "while", "where",
    ];

    pub fn write(count: usize) -> Result<String, String> {
        let mut out = pick(&OPENERS)?.to_owned();
        let mut words = 0;
        while out.len() < count {
            out.push(' ');
            out += pick(&WORDS)?;
            words += 1;
            if words > 15 || (words > 5 && input::below(5)? == 0) {
                out += pick(&[".", ".", ".", ".", "?", "!"])?;
                out.push(' ');
                out += pick(&OPENERS)?;
                words = 0;
            } else if input::below(100)? < 15 {
                out += pick(&[",", ",", ";", ":"])?;
            }
        }
        Ok(cut(&out, count))
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, _: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let given = &payload["argumentValues"];
    let count = length(text(given, "numberOfChars"));
    let language = [text(given, "language"), text(&payload["preferences"], "defaultLanguage")].into_iter().find(|l| !l.is_empty());
    let written = if language == Some("ja") { japanese::write(count)? } else { english::write(count)? };
    input::copy(ctx, &written).await?;
    Ok(sdk::no_view("Copied dummy text to the clipboard"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_is_read_like_the_original_reads_it() {
        let read = |raw| length(raw);
        assert_eq!(["", "abc", "250", " 12px", "-5", "+7", "0", "10001", "99999999999999999999", "٣"].map(read), [1, 1, 250, 12, 0, 7, 0, 10_000, 10_000, 1]);
    }

    #[test]
    fn every_text_has_exactly_the_wanted_length() {
        for count in [0, 1, 5, 6, 7, 40, 999, 10_000] {
            for _ in 0..5 {
                let japanese = japanese::write(count).unwrap();
                assert_eq!(japanese.encode_utf16().count(), count, "{japanese}");
                assert!(count < 6 || japanese::ends(&japanese), "{japanese}");
                let english = english::write(count).unwrap();
                assert_eq!(english.len(), count);
                assert!(count == 0 || english.starts_with(|c: char| c.is_ascii_uppercase()), "{english}");
            }
        }
    }

    #[test]
    fn sentences_follow_the_marks() {
        let text = japanese::write(5000).unwrap();
        assert!(text.contains("、　") && text.contains('。') && !text.contains("。　") && !text.contains("！　"), "{text}");
        let text = english::write(5000).unwrap();
        assert!(text.contains(". ") && !text.contains("  "));
        for sentence in text.split(['.', '?', '!']).map(str::trim).filter(|s| !s.is_empty()) {
            assert!(sentence.starts_with(|c: char| c.is_ascii_uppercase()) && sentence.split(' ').count() <= 17, "{sentence}");
        }
    }
}
