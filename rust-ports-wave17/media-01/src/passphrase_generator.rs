//! Passphrase Generator: six kinds of password, by strength or by length.
use crate::{
    shared::{self, below, pick},
    words,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Bits of randomness in one step of strength.
const LEVEL: f64 = 32.0;
const MOST_LEVELS: usize = 32;
const LONGEST: usize = 512;

const LETTERS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS: &str = "0123456789";

const STARTS: [&str; 30] = [
    "b", "bl", "br", "ch", "cl", "d", "dr", "f", "fl", "g", "gr", "h", "j", "k", "kr", "l", "m", "n", "p", "pl", "pr", "r", "s", "sh",
    "st", "t", "tr", "v", "w", "z",
];
const MIDDLES: [&str; 5] = ["a", "e", "i", "o", "u"];
const ENDS: [&str; 18] = ["b", "ck", "d", "f", "g", "k", "l", "lt", "m", "n", "nd", "nk", "p", "r", "rk", "s", "st", "t"];

#[derive(Clone, Copy)]
enum Goal {
    Bits(f64),
    Length(usize),
}

struct Password {
    kind: &'static str,
    title: &'static str,
    text: String,
    bits: f64,
}

/// How many equal steps are needed for so many bits.
fn steps(bits: f64, per_step: f64) -> usize {
    // `ceil` of a small positive number, so the conversion is exact.
    (bits / per_step).ceil() as usize
}

fn characters(set: &str, goal: Goal) -> Result<(String, f64), String> {
    let mut set: Vec<char> = set.chars().filter(|c| !c.is_control()).collect();
    set.sort_unstable();
    set.dedup();
    let per_step = (set.len() as f64).log2();
    let count = match goal {
        Goal::Length(length) => length,
        Goal::Bits(bits) => steps(bits, per_step),
    };
    let text = (0..count).map(|_| pick(&set).copied()).collect::<Result<String, _>>()?;
    Ok((text, per_step * count as f64))
}

/// Words with a capital and a digit from 1 to 9 each. `choices` is the number of equally likely
/// words that `word` picks from.
fn phrase(word: impl Fn() -> Result<String, String>, choices: usize, delimiter: &str, goal: Goal) -> Result<(String, f64), String> {
    let per_word = (choices as f64).log2() + 9f64.log2();
    let mut parts: Vec<String> = vec![];
    loop {
        let enough = match goal {
            Goal::Bits(bits) => parts.len() >= steps(bits, per_word),
            Goal::Length(length) => parts.join(delimiter).chars().count() >= length,
        };
        if enough && !parts.is_empty() {
            break;
        }
        let mut word = word()?;
        if let Some(first) = word.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        parts.push(format!("{word}{}", below(9)? + 1));
    }
    let bits = per_word * parts.len() as f64;
    Ok((parts.join(delimiter), bits))
}

fn nonsense() -> Result<String, String> {
    Ok(format!("{}{}{}", pick(&STARTS)?, pick(&MIDDLES)?, pick(&ENDS)?))
}

fn face(bits: f64) -> &'static str {
    match bits {
        b if b < 28.0 => "💀",
        b if b < 35.0 => "😢",
        b if b < 60.0 => "😐",
        b if b < 128.0 => "😎",
        _ => "🤩",
    }
}

/// The number at the start of what was typed; `None` when there is no number above zero.
fn typed(text: &str) -> Option<usize> {
    let text = text.trim();
    let digits = text.find(|c: char| !c.is_ascii_digit()).map_or(text, |end| &text[..end]);
    match digits.parse::<usize>() {
        Ok(number) => (number > 0).then_some(number),
        // More digits than any computer number has.
        Err(_) => (!digits.is_empty()).then_some(usize::MAX),
    }
}

struct Settings {
    special: String,
    delimiter: String,
    longest_word: usize,
}

impl Settings {
    fn read(payload: &Value) -> Self {
        let text = |name| ui::bounded(ui::text(&payload["preferences"], name), 200);
        Self {
            special: text("specialCharacters"),
            delimiter: text("delimiter"),
            longest_word: typed(&text("maxWordLength")).unwrap_or(8),
        }
    }
}

fn simple(goal: Goal, settings: &Settings) -> Result<Vec<Password>, String> {
    let made = |kind, title, (text, bits)| Password { kind, title, text, bits };
    let all = format!("{LETTERS}{DIGITS}");
    let choices = STARTS.len() * MIDDLES.len() * ENDS.len();
    Ok(vec![
        made("pronounceable", "Invented words", phrase(nonsense, choices, &settings.delimiter, goal)?),
        made("ascii", "Letters, digits and symbols", characters(&format!("{all}{}", settings.special), goal)?),
        made("alphanumeric", "Letters and digits", characters(&all, goal)?),
        made("numeric", "Digits", characters(DIGITS, goal)?),
        made("hex", "Hexadecimal", characters("0123456789abcdef", goal)?),
    ])
}

async fn dictionary(ctx: &ExtensionContext, goal: Goal, settings: &Settings) -> Result<Password, String> {
    let all = words::load(ctx, words::List::Common).await?;
    let fitting: Vec<&String> = all.iter().filter(|word| word.len() <= settings.longest_word).collect();
    if fitting.len() < 2 {
        return Err("No word is that short. Raise the maximum word length in the extension settings.".into());
    }
    let (text, bits) = phrase(|| pick(&fitting).map(|word| (*word).clone()), fitting.len(), &settings.delimiter, goal)?;
    Ok(Password { kind: "dictionary", title: "Dictionary words", text, bits })
}

async fn draw(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let by_length = command == "length";
    let (name, standard, most) = if by_length { ("length", 20, LONGEST) } else { ("strength", 3, MOST_LEVELS) };
    let usual = typed(&shared::preference(payload, name)).unwrap_or(standard);
    let number = state["number"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(usual).min(most);
    let goal = if by_length { Goal::Length(number) } else { Goal::Bits(number as f64 * LEVEL) };
    let settings = Settings::read(payload);

    let mut view = ui::View::default();
    let again = view.action("Generate Again", "again", Value::Null);
    let options = view.action("Open Settings", "settings", Value::Null);
    let mut rows = vec![];
    let mut passwords = simple(goal, &settings)?;
    match dictionary(ctx, goal, &settings).await {
        Ok(password) => passwords.insert(0, password),
        Err(reason) => {
            let retry = view.action("Refresh", "again", Value::Null);
            rows.push(shared::row("no-words", "Dictionary words are not available", &reason, "⚠️", &[], &[retry, options.clone()]));
        }
    }
    for password in passwords {
        let actions = [
            view.action("Copy Password", "copy", password.text.as_str()),
            view.action("Paste Password", "paste", password.text.as_str()),
            again.clone(),
            options.clone(),
        ];
        let facts = [password.title.to_owned(), format!("{:.0} bits", password.bits.floor())];
        let subtitle = format!("Length: {}", password.text.chars().count());
        rows.push(shared::row(password.kind, &password.text, &subtitle, face(password.bits), &facts, &actions));
    }
    let title = match (by_length, number == most) {
        (true, false) => format!("Length {number}"),
        (true, true) => format!("Length {number}, the longest possible"),
        (false, false) => format!("Strength {number}: at least {} bits", number * 32),
        (false, true) => format!("Strength {number}, the highest possible: at least {} bits", number * 32),
    };
    let root = ui::node(
        "List",
        json!({"filtering": false, "__hasServerSearch": true, "searchText": state["text"],
               "searchBarPlaceholder": if by_length { "Length of the password" } else { "Strength of the password, for example 3" }}),
        vec![ui::section(&title, rows)],
    );
    let mut reply = view.finish(state, "Passphrase Generator", root);
    reply["refreshMs"] = Value::Null;
    Ok(reply)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"text": "", "number": null});
            draw(ctx, command, payload, state).await
        }
        "extension:search-text-changed" => {
            let text = ui::bounded(ui::text(payload, "searchText"), 200);
            let number = typed(&text);
            if number.is_none() && !text.trim().is_empty() {
                // Not a number: the passwords on screen stay.
                return Ok(sdk::unchanged());
            }
            *state = json!({"text": text, "number": number});
            draw(ctx, command, payload, state).await
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return draw(ctx, command, payload, state).await };
            let text = data.as_str().unwrap_or_default();
            let done = match verb.as_str() {
                "settings" => return shared::open_settings(ctx).await,
                "copy" => {
                    ui::copy_text(ctx, text, "").await?;
                    "Password copied"
                }
                "paste" => {
                    shared::paste(ctx, text).await?;
                    "Password pasted"
                }
                _ => return draw(ctx, command, payload, state).await,
            };
            // A used password is replaced, so that it is not used twice.
            Ok(shared::say(draw(ctx, command, payload, state).await?, done))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(special: &str) -> Settings {
        Settings { special: special.into(), delimiter: "-".into(), longest_word: 8 }
    }

    #[test]
    fn strength_is_reached_by_every_kind() {
        for level in [1.0, 3.0, 32.0] {
            for password in simple(Goal::Bits(level * LEVEL), &settings("!?")).unwrap() {
                assert!(password.bits >= level * LEVEL, "{} {}", password.kind, password.bits);
                assert!(password.bits < level * LEVEL + 20.0, "{} {}", password.kind, password.bits);
            }
        }
    }

    #[test]
    fn length_is_exact_for_characters_and_reached_by_words() {
        for password in simple(Goal::Length(20), &settings("")).unwrap() {
            let length = password.text.chars().count();
            if password.kind == "pronounceable" {
                assert!((20..32).contains(&length), "{}", password.text);
                assert!(password.text.split('-').all(|w| w.starts_with(|c: char| c.is_ascii_uppercase()) && w.ends_with(|c| ('1'..='9').contains(&c))));
            } else {
                assert_eq!(length, 20);
            }
        }
        let hex = characters("0123456789abcdef", Goal::Length(500)).unwrap();
        assert_eq!((hex.0.len(), hex.1), (500, 2000.0));
    }

    #[test]
    fn repeated_characters_do_not_count_twice() {
        let (text, bits) = characters("aaab", Goal::Length(100)).unwrap();
        assert_eq!(bits, 100.0);
        assert!(text.contains('a') && text.contains('b'));
    }

    #[test]
    fn invented_words_are_all_different() {
        let mut all = std::collections::BTreeSet::new();
        for start in STARTS {
            for middle in MIDDLES {
                for end in ENDS {
                    all.insert(format!("{start}{middle}{end}"));
                }
            }
        }
        assert_eq!(all.len(), STARTS.len() * MIDDLES.len() * ENDS.len());
    }

    #[test]
    fn only_numbers_change_the_goal() {
        assert_eq!([typed("12"), typed(" 7 words"), typed("0"), typed("abc"), typed(""), typed("-3"), typed("٣")], [Some(12), Some(7), None, None, None, None, None]);
        assert_eq!(typed(&"9".repeat(200)), Some(usize::MAX));
        assert_eq!([face(20.0), face(30.0), face(50.0), face(96.0), face(128.0)], ["💀", "😢", "😐", "😎", "🤩"]);
    }
}
