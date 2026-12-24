//! XKCD Password Generator: four random words and a digit, nine passwords at a time.
use crate::{
    kit,
    random::{self, Source},
};
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::OnceLock};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View, web};

/// The word list the Electronic Frontier Foundation publishes for passphrases.
const LIST: &str = "https://www.eff.org/files/2016/07/18/eff_large_wordlist.txt";
const STORE: &str = "words";
/// The list has 7776 entries. Far fewer means that it is damaged, and passwords would be weak.
const ENOUGH: usize = 7000;
const WORDS: usize = 4;
const PASSWORDS: usize = 9;

static LOADED: OnceLock<Vec<String>> = OnceLock::new();

/// Each line has five dice digits, a tab and a word. Entries with a hyphen are left out.
fn parse(text: &str) -> Vec<String> {
    usable(text.lines().filter_map(|line| {
        let (dice, word) = line.trim_end().split_once('\t')?;
        (dice.len() == 5 && dice.bytes().all(|b| (b'1'..=b'6').contains(&b))).then_some(word)
    }))
}

fn usable<'a>(words: impl Iterator<Item = &'a str>) -> Vec<String> {
    let good = |word: &&str| (3..=12).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_lowercase());
    words.filter(good).collect::<BTreeSet<_>>().into_iter().map(str::to_owned).collect()
}

async fn words(ctx: &ExtensionContext) -> Result<&'static [String], String> {
    if let Some(words) = LOADED.get() {
        return Ok(words);
    }
    let stored = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let mut words = usable(stored["words"].as_array().into_iter().flatten().filter_map(Value::as_str));
    if words.len() < ENOUGH {
        let reply = web::Request::get(LIST).limit(1024 * 1024).follow().send().await?.success()?;
        words = parse(&reply.text());
        if words.len() < ENOUGH {
            return Err("The word list has changed and cannot be used".into());
        }
        let copy = json!(words);
        // Without the copy the list is simply loaded again next time.
        let _ = sdk::update_store(ctx, STORE, move |stored| {
            stored["words"] = copy;
            Ok(())
        })
        .await;
    }
    Ok(LOADED.get_or_init(|| words))
}

/// Four capitalised words with dots between them and one digit beside one of the words.
/// The password never starts with the digit.
fn password(words: &[String], random: Source) -> Result<String, String> {
    let digit = random(10)?;
    let place = random(WORDS as u64)? as usize;
    let before = random(2)? == 0 && place != 0;
    let mut parts = vec![];
    for index in 0..WORDS {
        let mut word = random::pick(words, random)?.clone();
        if let Some(first) = word.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        parts.push(match (index == place, before) {
            (true, true) => format!("{digit}{word}"),
            (true, false) => format!("{word}{digit}"),
            _ => word,
        });
    }
    Ok(parts.join("."))
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let words = match words(ctx).await {
        Ok(words) => words,
        Err(reason) => {
            let retry = view.action("Refresh", "new", Value::Null);
            let markdown = format!(
                "# The word list could not be loaded\n\n{reason}\n\nThe list comes from eff.org and is needed once. After that, passwords are made on this computer without a connection."
            );
            let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": [retry]}), vec![]);
            return Ok(view.finish(state, "Generate XKCD Password", root));
        }
    };
    let mut passwords =
        (0..PASSWORDS).map(|_| password(words, &mut random::below)).collect::<Result<Vec<_>, String>>()?;
    passwords.sort_by_key(String::len);
    let renew = kit::keyed(&mut view, "Generate New Passwords", ("new", Value::Null), &["cmd"], "r");
    let mut rows = vec![];
    for (index, password) in passwords.iter().enumerate() {
        let copy = view.action("Copy Password", "copy", password.as_str());
        let length = format!("{} characters", password.len());
        let actions = vec![copy, renew.clone()];
        let mut row = ui::list_item(&format!("password-{index}"), password, "", Some(&length), actions);
        row["props"]["icon"] = json!("🔑");
        rows.push(row);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter passwords", "actionIds": [renew]}), rows);
    Ok(view.finish(state, "Generate XKCD Password", root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => show(ctx, state).await,
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Password copied").await
            }
            _ => show(ctx, state).await,
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_read_without_odd_entries() {
        let text = "11111\tabacus\r\n11112\tt-shirt\n11113\tabacus\n17777\tzebra\nhello\n\n11114\tслово\n66666\tzoom\n";
        assert_eq!(parse(text), ["abacus", "zoom"]);
        assert!(parse("<html>Sign in</html>").is_empty());
    }

    #[test]
    fn the_digit_never_comes_first() {
        let words: Vec<String> = ["alpha", "beta", "gamma", "delta"].map(str::to_owned).into();
        let run = |script: [u64; 7]| {
            let mut script = script.into_iter();
            password(&words, &mut |_| Ok(script.next().unwrap())).unwrap()
        };
        assert_eq!(run([7, 0, 0, 0, 1, 2, 3]), "Alpha7.Beta.Gamma.Delta");
        assert_eq!(run([7, 2, 0, 0, 1, 2, 3]), "Alpha.Beta.7Gamma.Delta");
        assert_eq!(run([7, 2, 1, 0, 0, 0, 0]), "Alpha.Alpha.Alpha7.Alpha");
        assert!(password(&[], &mut random::below).is_err());
    }
}
