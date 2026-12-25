//! Memorable Password Generator: passwords from words of a list, with chosen spelling.
use crate::{
    shared::{self, below, blocking, pick, ASIDE},
    words::{self, is_chinese, List},
};
use pinyin::ToPinyin;
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MOST: usize = 99;
const LARGEST_FILE: u64 = 4 * 1024 * 1024;
const LISTS: [(&str, &str, &str); 6] = [
    ("oxford", "Common English Words", "📖"),
    ("idioms", "Chinese Idioms", "💬"),
    ("poetry", "Chinese Poetry", "🖌️"),
    ("tech", "Technology", "💻"),
    ("nature", "Nature", "🌿"),
    ("custom", "Custom File", "📁"),
];

struct Options {
    words: usize,
    passwords: usize,
    separator: String,
    casing: String,
    leet: bool,
    prefix: String,
    suffix: String,
}

fn number(text: &str) -> Option<usize> {
    text.trim().parse::<usize>().ok().filter(|n| *n > 0).map(|n| n.min(MOST))
}

impl Options {
    fn read(payload: &Value) -> Self {
        let (arguments, preferences) = (&payload["argumentValues"], &payload["preferences"]);
        let amount = |argument, preference, standard| {
            number(ui::text(arguments, argument)).or_else(|| number(ui::text(preferences, preference))).unwrap_or(standard)
        };
        let text = |value: &Value, name| ui::bounded(ui::text(value, name), 100);
        let separator = Some(text(arguments, "separator")).filter(|s| !s.is_empty());
        Self {
            words: amount("wordCount", "defaultWordCount", 3),
            passwords: amount("passwordCount", "defaultPasswordCount", 6),
            separator: separator.unwrap_or_else(|| text(preferences, "separator")),
            casing: text(preferences, "casing"),
            leet: preferences["useLeetSpeak"] == true,
            prefix: text(preferences, "prefix"),
            suffix: text(preferences, "suffix"),
        }
    }
}

struct Password {
    text: String,
    words: Vec<String>,
    /// How many equally likely results the generator had, as bits. The characters alone would
    /// make it look stronger than it is.
    bits: f64,
}

/// How a letter can be written. Every letter can also be a capital.
fn spellings(letter: char) -> Vec<char> {
    let small = letter.to_ascii_lowercase();
    let mut all = vec![small, small.to_ascii_uppercase()];
    all.extend(match small {
        'a' => "4@",
        'b' => "8",
        'c' => "(",
        'e' => "3&",
        'g' | 'q' => "9",
        'i' => "1!",
        'l' => "1",
        'o' => "0",
        's' => "5$",
        't' => "7+",
        'z' => "2",
        _ => "",
    }
    .chars());
    all
}

/// Chinese text in Latin letters without tones; anything else stays.
fn latin(word: &str) -> String {
    word.chars()
        .map(|c| c.to_pinyin().map_or_else(|| c.to_string(), |sound| sound.plain().replace('ü', "v")))
        .collect()
}

fn cased(word: &str, casing: &str) -> Result<String, String> {
    Ok(match casing {
        "uppercase" => word.to_uppercase(),
        "pascalcase" => {
            let mut letters = word.chars();
            letters.next().map(|first| first.to_uppercase().collect::<String>() + &letters.as_str().to_lowercase()).unwrap_or_default()
        }
        "random" if below(2)? == 0 => word.to_uppercase(),
        _ => word.to_lowercase(),
    })
}

/// How many of the four kinds of character occur: small, capital, digit, other.
fn kinds(text: &str) -> usize {
    let has = |test: fn(char) -> bool| usize::from(text.chars().any(test));
    has(|c| c.is_lowercase()) + has(|c| c.is_uppercase()) + has(|c| c.is_ascii_digit()) + has(|c| !c.is_alphanumeric())
}

fn attempt(list: &[String], options: &Options) -> Result<Password, String> {
    let words = (0..options.words).map(|_| pick(list).cloned()).collect::<Result<Vec<_>, _>>()?;
    let mut bits = (list.len() as f64).log2() * options.words as f64;
    if options.casing == "random" && !options.leet {
        bits += options.words as f64;
    }
    let written = words.iter().map(|word| cased(&latin(word), &options.casing)).collect::<Result<Vec<_>, _>>()?;
    let mut text = String::new();
    for c in written.join(&options.separator).chars() {
        if options.leet && c.is_ascii_alphabetic() {
            let all = spellings(c);
            bits += (all.len() as f64).log2();
            text.push(*pick(&all)?);
        } else {
            text.push(c);
        }
    }
    Ok(Password { text: format!("{}{text}{}", options.prefix, options.suffix), words, bits })
}

/// Many services ask for several kinds of character, so a few attempts are made to have them.
fn generate(list: &[String], options: &Options) -> Result<Password, String> {
    let wanted = if options.leet { 3 } else { 2 };
    let mut password = attempt(list, options)?;
    for _ in 0..50 {
        if kinds(&password.text) >= wanted {
            break;
        }
        password = attempt(list, options)?;
    }
    Ok(password)
}

fn strength(bits: f64) -> (&'static str, &'static str) {
    match bits {
        b if b >= 60.0 => ("Very strong", "🟢"),
        b if b >= 40.0 => ("Strong", "🟢"),
        b if b >= 25.0 => ("Moderate", "🟠"),
        _ => ("Weak", "🔴"),
    }
}

async fn own_words(path: String) -> Result<Arc<Vec<String>>, String> {
    if path.is_empty() {
        return Err("Enter the path of your word list in the extension settings.".into());
    }
    blocking(move || {
        let path = shared::expand_home(&path);
        let unreadable = || "Your word list could not be read. Check its path in the extension settings.".to_owned();
        let info = std::fs::metadata(&path).map_err(|_| unreadable())?;
        if !info.is_file() || info.len() > LARGEST_FILE {
            return Err("Your word list has to be a text file of at most 4 MB. Check its path in the extension settings.".into());
        }
        let text = String::from_utf8(std::fs::read(&path).map_err(|_| unreadable())?)
            .map_err(|_| "Your word list is not a UTF-8 text file. Save it as UTF-8 or change the path in the extension settings.")?;
        let words = text.trim_start_matches('\u{feff}').lines().map(|line| ui::clean_line(line, 200)).filter(|word| !word.is_empty());
        let words: Vec<String> = words.collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        if words.len() < 2 {
            return Err("Your word list needs at least two different words, one per line. You can choose another file in the settings.".into());
        }
        Ok(Arc::new(words))
    })
    .await
}

async fn list_words(ctx: &ExtensionContext, name: &str, payload: &Value) -> Result<Arc<Vec<String>>, String> {
    let list = match name {
        "idioms" => List::Idioms,
        "poetry" => List::Poetry,
        "tech" => List::Tech,
        "nature" => List::Nature,
        "custom" => return own_words(shared::preference(payload, "customWordListPath")).await,
        _ => List::Common,
    };
    words::load(ctx, list).await
}

async fn draw(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let chosen = ui::text(state, "list").to_owned();
    let (_, list_title, icon) = LISTS.iter().find(|list| list.0 == chosen).unwrap_or(&LISTS[0]);
    let mut view = ui::View::default();
    let names: Vec<(String, String)> = LISTS.iter().map(|(value, title, _)| ((*value).to_owned(), (*title).to_owned())).collect();
    let menu = shared::menu(&mut view, "Word List", &chosen, "list", Value::Null, &names);
    let words = match list_words(ctx, &chosen, payload).await {
        Ok(words) => words,
        Err(reason) => {
            let mut actions = vec![view.action("Refresh", "again", Value::Null)];
            if reason.contains("settings") {
                actions.insert(0, view.action("Open Settings", "settings", Value::Null));
            }
            return Ok(shared::notice(state, view, "No words to build passwords from", &reason, &actions, Some(menu)));
        }
    };
    let options = Options::read(payload);
    let again = view.action("Generate Again", "again", Value::Null);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let mut rows = vec![];
    for index in 0..options.passwords {
        let password = generate(&words, &options)?;
        let (label, light) = strength(password.bits);
        let bits = format!("{:.0} bits", password.bits.floor());
        let plain = password.words.join(" ");
        let actions = [
            view.action("Copy Password", "password", password.text.as_str()),
            view.action("Copy Words", "words", plain.as_str()),
            again.clone(),
            settings.clone(),
        ];
        let mut row = shared::row(&format!("p{index}"), &password.text, "", icon, &[format!("{light} {bits}")], &actions);
        row["props"]["keywords"] = json!(password.words);
        let spoken: Vec<String> = password
            .words
            .iter()
            .map(|word| {
                let sound = if word.chars().any(is_chinese) { format!(" ({})", latin(word)) } else { String::new() };
                format!("- {}", ui::escape_markdown(&format!("{word}{sound}")))
            })
            .collect();
        let facts = shared::labels(ASIDE, &[
            ("Strength", label.to_owned()),
            ("Randomness", bits),
            ("Words", password.words.len().to_string()),
            ("Length", password.text.chars().count().to_string()),
            ("Word List", format!("{list_title} ({})", words.len())),
        ]);
        shared::aside(&mut row, &format!("### Made from\n\n{}", spoken.join("\n")), facts);
        rows.push(row);
    }
    let root = ui::node(
        "List",
        json!({"isShowingDetail": true, "searchBarAccessory": menu, "searchBarPlaceholder": "Filter by password or word"}),
        vec![ui::section(&shared::count(options.passwords, "password"), rows)],
    );
    let mut reply = view.finish(state, "Memorable Password Generator", root);
    reply["refreshMs"] = Value::Null;
    Ok(reply)
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"list": shared::preference(payload, "wordList")});
            draw(ctx, payload, state).await
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return draw(ctx, payload, state).await };
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "password" => ui::copy_text(ctx, text, "Password copied").await,
                "words" => ui::copy_text(ctx, text, "Words copied").await,
                "settings" => shared::open_settings(ctx).await,
                "list" => {
                    *state = json!({"list": shared::chosen(payload).unwrap_or_default()});
                    draw(ctx, payload, state).await
                }
                _ => draw(ctx, payload, state).await,
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(casing: &str, leet: bool) -> Options {
        Options { words: 3, passwords: 1, separator: "-".into(), casing: casing.into(), leet, prefix: "<".into(), suffix: ">".into() }
    }

    fn list(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn spelling_follows_the_settings() {
        let words = list(&["river", "stone", "cloud", "maple"]);
        for (casing, sample) in [("lowercase", "river"), ("uppercase", "RIVER"), ("pascalcase", "River"), ("", "river")] {
            assert_eq!(cased("rIvEr", casing).unwrap(), sample);
        }
        let password = generate(&words, &options("pascalcase", false)).unwrap();
        assert_eq!(password.bits, 6.0);
        assert!(password.text.starts_with('<') && password.text.ends_with('>'));
        assert_eq!(password.text.trim_matches(['<', '>']).to_lowercase(), password.words.join("-"));
        assert_eq!(cased("ёлка", "pascalcase").unwrap(), "Ёлка");
    }

    #[test]
    fn replaced_letters_can_be_read_back() {
        let words = list(&["castle", "bridge", "zigzag"]);
        for _ in 0..50 {
            let password = generate(&words, &options("lowercase", true)).unwrap();
            let inner = password.text.trim_matches(['<', '>']);
            let plain = password.words.join("-");
            assert_eq!(inner.chars().count(), plain.chars().count());
            assert!(plain.chars().zip(inner.chars()).all(|(p, c)| if p == '-' { c == '-' } else { spellings(p).contains(&c) }), "{inner}");
            assert!(kinds(&password.text) >= 3 && password.bits > 20.0);
        }
    }

    #[test]
    fn chinese_words_become_latin_letters() {
        assert_eq!(latin("画蛇添足"), "huashetianzu");
        assert_eq!(latin("绿 tea"), "lv tea");
    }

    #[test]
    fn amounts_come_from_arguments_then_settings() {
        let read = |arguments: Value| Options::read(&json!({"argumentValues": arguments, "preferences": {
            "defaultWordCount": "4", "defaultPasswordCount": "x", "separator": "."}}));
        let plain = read(json!({}));
        assert_eq!((plain.words, plain.passwords, plain.separator.as_str()), (4, 6, "."));
        let given = read(json!({"wordCount": "2", "passwordCount": "5000", "separator": "·"}));
        assert_eq!((given.words, given.passwords, given.separator.as_str()), (2, MOST, "·"));
        assert_eq!([number("0"), number("-1"), number("два"), number(" 7 ")], [None, None, None, Some(7)]);
    }

    #[test]
    fn strength_counts_choices_and_not_characters() {
        assert_eq!([strength(20.0).0, strength(39.0).0, strength(45.0).0, strength(70.0).0], ["Weak", "Moderate", "Strong", "Very strong"]);
    }
}
