//! VN Textify: turns selected Telex typing ("tieengs") into Vietnamese ("tiếng").
use crate::shared::{self, RUN};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

/// Each vowel without a tone, followed by its five toned forms in the order of `tone_key`.
const VOWELS: [&str; 12] = [
    "aáàảãạ", "âấầẩẫậ", "ăắằẳẵặ", "eéèẻẽẹ", "êếềểễệ", "iíìỉĩị", "oóòỏõọ", "ôốồổỗộ", "ơớờởỡợ", "uúùủũụ", "ưứừửữự", "yýỳỷỹỵ",
];

/// English words that read as Telex. A word that begins with one of them stays as it is.
const ENGLISH: [&str; 43] = [
    "access", "actor", "are", "class", "color", "complex", "core", "doctor", "door", "error", "ex", "favor", "fix", "floor",
    "focus", "for", "fox", "good", "if", "index", "major", "mass", "minor", "minus", "monitor", "motor", "nor", "of", "pass",
    "plus", "process", "proof", "relax", "roof", "self", "sensor", "status", "stress", "stuff", "success", "text", "virus", "yes",
];

const PAIRS: [&str; 15] = ["ai", "ao", "au", "ay", "eo", "ia", "ie", "iu", "oa", "oe", "oi", "ua", "ui", "uo", "uy"];
/// These exist only with a mark on one of the vowels, as in "êu".
const MARKED_PAIRS: [&str; 5] = ["ei", "eu", "ye", "ue", "uu"];

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// The vowel without its tone, for a lower-case vowel.
fn untoned(c: char) -> Option<char> {
    VOWELS.iter().find(|row| row.contains(c)).and_then(|row| row.chars().next())
}

fn is_vowel(c: char) -> bool {
    untoned(lower(c)).is_some()
}

/// The plain Latin letter below tone and mark.
fn base(c: char) -> char {
    match untoned(c).unwrap_or(c) {
        'â' | 'ă' => 'a',
        'ê' => 'e',
        'ô' | 'ơ' => 'o',
        'ư' => 'u',
        other => other,
    }
}

fn tone_key(c: char) -> Option<usize> {
    "sfrxj".find(c).map(|place| place + 1)
}

fn marked(letter: char, key: char) -> Option<char> {
    Some(match (letter, key) {
        ('a', 'a') => 'â',
        ('a', 'w') => 'ă',
        ('e', 'e') => 'ê',
        ('o', 'o') => 'ô',
        ('o', 'w') => 'ơ',
        ('u', 'w') => 'ư',
        ('d', 'd') => 'đ',
        _ => return None,
    })
}

/// Writes a lower-case letter in the case of the one it replaces.
fn put(word: &mut [char], place: usize, letter: char) {
    let upper = word[place].is_uppercase();
    word[place] = if upper { letter.to_uppercase().next().unwrap_or(letter) } else { letter };
}

/// The letter that a mark key belongs to, searching back from the end.
fn mark_place(word: &[char], key: char) -> Option<(usize, char)> {
    let (place, letter) = word.iter().enumerate().rev().find_map(|(n, c)| Some((n, marked(lower(*c), key)?)))?;
    let at = |back: usize| place.checked_sub(back).map(|n| lower(word[n]));
    // "uaw" is "ưa", but the u of "qu" is part of the consonant.
    if letter == 'ă' && at(1) == Some('u') && at(2) != Some('q') {
        return Some((place - 1, 'ư'));
    }
    Some((place, letter))
}

fn pair_exists(first: char, second: char) -> bool {
    let plain: String = [base(first), base(second)].iter().collect();
    let has_mark = base(first) != first || base(second) != second;
    PAIRS.contains(&plain.as_str()) || (has_mark && MARKED_PAIRS.contains(&plain.as_str()))
}

/// Length of the consonants a syllable starts with.
fn onset(word: &[char]) -> usize {
    let start = |n: usize| word.iter().take(n).collect::<String>();
    if word.len() > 3 && start(3) == "ngh" {
        3
    } else if word.len() > 2 && ["ch", "gh", "gi", "kh", "kr", "ng", "nh", "ph", "qu", "th", "tr"].contains(&start(2).as_str()) {
        2
    } else {
        usize::from(word.first().is_some_and(|c| "bcdđghklmnprstvx".contains(*c)))
    }
}

/// Whether the letters form one Vietnamese syllable.
fn is_syllable(word: &[char]) -> bool {
    let word: Vec<char> = word.iter().map(|c| lower(*c)).filter(|c| c.is_alphabetic()).collect();
    let from = onset(&word);
    let vowels = word[from..].iter().take_while(|c| is_vowel(**c)).count();
    if vowels == 0 {
        return false;
    }
    let end = from + vowels;
    if !word[from..end].windows(2).all(|pair| pair_exists(pair[0], pair[1])) {
        return false;
    }
    let rest: String = word[end..].iter().collect();
    matches!(rest.as_str(), "" | "c" | "k" | "m" | "n" | "p" | "t" | "ch" | "ng" | "nh")
}

/// The vowel that carries the tone.
fn tone_place(word: &[char]) -> Option<usize> {
    let at = |place: usize| lower(word[place]);
    let all: Vec<usize> = (0..word.len()).filter(|n| is_vowel(word[*n])).collect();
    let consonant = |n: &usize| match n.checked_sub(1).map(at) {
        Some('q') => at(*n) == 'u',
        Some('g') => at(*n) == 'i' && (*n == 1 || at(n - 2) != 'n'),
        _ => false,
    };
    // The i of "gi" and the u of "qu" count as vowels only when there is no other.
    let kept: Vec<usize> = all.iter().copied().filter(|n| all.len() == 1 || !consonant(n)).collect();
    let (first, second) = match kept.as_slice() {
        [] => return None,
        [only] => return Some(*only),
        [first, second, ..] => (*first, *second),
    };
    let pair: String = [at(first), at(second)].iter().collect();
    match pair.as_str() {
        // "uyê" carries the tone at the end of the three.
        "uy" => Some(kept.get(2).copied().unwrap_or(second)),
        "oă" | "uâ" | "uô" | "uơ" | "uê" | "iê" | "ươ" => Some(second),
        // "hoà" but "hóa": only a following letter moves the tone.
        "oa" | "oe" if second + 1 != word.len() => Some(second),
        _ => Some(if kept.len() > 2 { second } else { first }),
    }
}

fn convert(token: &str) -> Option<String> {
    let typed: Vec<char> = token.chars().collect();
    let mut word: Vec<char> = Vec::with_capacity(typed.len());
    let mut tone = None;
    for (place, c) in typed.iter().enumerate() {
        let key = lower(*c);
        if let Some(number) = tone_key(key) {
            let last = typed.get(place + 1).is_none_or(|next| !next.is_alphabetic());
            if last || word.last().is_some_and(|c| is_vowel(*c)) {
                tone = Some(number);
                continue;
            }
        }
        let Some((at, letter)) = mark_place(&word, key) else {
            word.push(*c);
            continue;
        };
        put(&mut word, at, letter);
        if letter == 'ơ' && at > 0 && lower(word[at - 1]) == 'u' {
            put(&mut word, at - 1, 'ư');
        }
    }
    if !is_syllable(&word) {
        return None;
    }
    if let (Some(tone), Some(place)) = (tone, tone_place(&word)) {
        let row = VOWELS.iter().find(|row| row.contains(lower(word[place])));
        if let Some(letter) = row.and_then(|row| row.chars().nth(tone)) {
            put(&mut word, place, letter);
        }
    }
    Some(word.into_iter().collect())
}

/// `skip` holds lower-case beginnings of words that stay as they are.
pub fn transform(text: &str, skip: &[String]) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    for piece in text.split_inclusive(char::is_whitespace) {
        let token = piece.trim_end_matches(char::is_whitespace);
        let plain = token.to_lowercase();
        let plain = plain.trim_matches(|c: char| !c.is_ascii_lowercase());
        let kept = plain.is_empty() || skip.iter().any(|word| plain.starts_with(word.as_str()));
        match convert(token).filter(|_| !kept) {
            Some(word) => out.push_str(&word),
            None => out.push_str(token),
        }
        out.push_str(&piece[token.len()..]);
    }
    out
}

fn skipped(custom: &str) -> Vec<String> {
    let own = custom.split(',').map(|word| word.trim().to_lowercase()).filter(|word| !word.is_empty());
    ENGLISH.iter().map(|word| (*word).to_owned()).chain(own).collect()
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != RUN {
        return Ok(sdk::unchanged());
    }
    let selected = shared::selection(ctx).await.map_err(|_| "The selected text could not be read. Select some text and try again.")?;
    if selected.trim().is_empty() {
        return Err("Select some Telex text first".into());
    }
    let result = transform(&selected, &skipped(shared::preference(payload, "customSkipWords")));
    if result == selected {
        return Ok(sdk::no_view("Nothing to convert in the selected text"));
    }
    shared::paste(ctx, &result).await?;
    Ok(sdk::no_view("Converted to Vietnamese"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(pairs: &[(&str, &str)]) {
        for (typed, expected) in pairs {
            assert_eq!(transform(typed, &[]), *expected, "{typed}");
        }
    }

    #[test]
    fn syllables_get_marks_and_tones() {
        check(&[
            ("mas", "má"), ("maf", "mà"), ("mar", "mả"), ("max", "mã"), ("maj", "mạ"),
            ("gif", "gì"), ("giuwowngf", "giường"), ("quas", "quá"), ("quoocs", "quốc"), ("nghieeng", "nghiêng"),
            ("nguowif", "người"), ("nguoiwf", "người"), ("dduwowngf", "đường"), ("chuyeenj", "chuyện"),
            ("hoaf", "hòa"), ("hoanf", "hoàn"), ("khoer", "khỏe"), ("thuys", "thuý"), ("muaw", "mưa"), ("cuarw", "cửa"),
            ("bafn", "bàn"), ("banf", "bàn"), ("toois", "tối"), ("laays", "lấy"), ("ngoafi", "ngoài"),
            ("MAS", "MÁ"), ("Ddaats", "Đất"), ("VIEETJ", "VIỆT"),
        ]);
    }

    #[test]
    fn foreign_words_stay() {
        for word in ["hello", "teacher", "search", "house", "you", "user", "yes", "string", "github", "flex", "https://x.org/as", "12", "👋", ""] {
            check(&[(word, word)]);
        }
    }

    #[test]
    fn text_around_words_is_kept() {
        check(&[
            ("(cais)", "(cái)"),
            ("banf, tanf.", "bàn, tàn."),
            ("tooi  ddang\n\thocj code\r\n", "tôi  đang\n\thọc code\r\n"),
            ("Việt Nam", "Việt Nam"),
        ]);
    }

    #[test]
    fn skipped_words_match_their_beginning() {
        let skip = skipped(" Mix , ,hero");
        assert_eq!(transform("mix Mixer cores of cais", &skip), "mix Mixer cores of cái");
        assert_eq!(transform("mix", &[]), "mĩ");
    }

    #[test]
    fn long_input_and_combining_marks_do_not_panic() {
        let text = "tieengs ".repeat(20_000);
        assert_eq!(transform(&text, &skipped("")).chars().count(), "tiếng ".chars().count() * 20_000);
        transform("e\u{301}s \u{130}s ß👋s qoas", &[]);
        transform(&"aw".repeat(5000), &[]);
    }
}
