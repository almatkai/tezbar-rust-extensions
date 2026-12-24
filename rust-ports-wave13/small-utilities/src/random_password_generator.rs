//! Random Password Generator: ten kinds of password in the chosen length.
//! Passwords exist only in the memory of the open command; just the chosen length is saved.
use crate::random;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "settings";
const LENGTHS: [usize; 8] = [128, 64, 32, 24, 20, 16, 12, 8];
const DEFAULT_LENGTH: usize = 16;

const UPPER: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";
const DIGITS: &str = "0123456789";
/// All 32 ASCII punctuation characters.
const SYMBOLS: &str = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";

struct Recipe {
    section: &'static str,
    classes: &'static [&'static str],
    segmented: bool,
}

const fn recipe(section: &'static str, classes: &'static [&'static str], segmented: bool) -> Recipe {
    Recipe { section, classes, segmented }
}

const RECIPES: [Recipe; 10] = [
    recipe("Letters, Numbers and Symbols", &[UPPER, LOWER, DIGITS, SYMBOLS], false),
    recipe("Letters and Numbers", &[UPPER, LOWER, DIGITS], true),
    recipe("Letters and Numbers", &[UPPER, LOWER, DIGITS], false),
    recipe("Lowercase Letters and Symbols", &[LOWER, SYMBOLS], false),
    recipe("Symbols", &[SYMBOLS], false),
    recipe("Letters", &[LOWER], false),
    recipe("Letters", &[UPPER, LOWER], false),
    recipe("Letters", &[UPPER, LOWER], true),
    recipe("Numbers", &[DIGITS], false),
    recipe("Numbers", &[DIGITS], true),
];

impl Recipe {
    /// Random characters in a password of `length`. Dashes split a segmented one into a
    /// group of four and then groups of three, and count towards its length.
    fn drawn(&self, length: usize) -> usize {
        if self.segmented {
            length - (length / 4).saturating_sub(1)
        } else {
            length
        }
    }

    fn generate(&self, length: usize) -> Result<String, String> {
        let alphabet: Vec<char> = self.classes.iter().flat_map(|class| class.chars()).collect();
        // Drawing a whole new password when a class is missing keeps every valid password
        // equally likely. Placing one character of each class by hand would not.
        let characters = loop {
            let drawn = (0..self.drawn(length))
                .map(|_| random::pick(&alphabet))
                .collect::<Result<Vec<char>, _>>()?;
            if self.classes.iter().all(|class| drawn.iter().any(|c| class.contains(*c))) {
                break drawn;
            }
        };
        let mut password = String::with_capacity(length);
        for (index, character) in characters.into_iter().enumerate() {
            if self.segmented && index >= 4 && (index - 4) % 3 == 0 {
                password.push('-');
            }
            password.push(character);
        }
        Ok(password)
    }

    /// How many different passwords `generate` can return.
    fn possibilities(&self, length: usize) -> f64 {
        let total: usize = self.classes.iter().map(|class| class.len()).sum();
        let power = self.drawn(length) as i32;
        // Inclusion and exclusion over the sets of classes that could be missing.
        (0..1u32 << self.classes.len())
            .map(|missing| {
                let removed: usize = self
                    .classes
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| (missing >> index) & 1 == 1)
                    .map(|(_, class)| class.len())
                    .sum();
                let count = ((total - removed) as f64).powi(power);
                if missing.count_ones() % 2 == 0 {
                    count
                } else {
                    -count
                }
            })
            .sum()
    }
}

/// Label and colour for the average number of guesses, in steps of 25%.
fn strength(guesses: f64) -> (&'static str, &'static str) {
    match guesses {
        g if g < 1e3 => ("0%", "red"),
        g if g < 1e6 => ("25%", "red"),
        g if g < 1e8 => ("50%", "orange"),
        g if g < 1e10 => ("75%", "yellow"),
        _ => ("100%", "green"),
    }
}

fn duration(seconds: f64) -> String {
    const YEAR: f64 = 365.25 * 86_400.0;
    const UNITS: [(f64, &str); 6] = [
        (YEAR, "year"),
        (YEAR / 12.0, "month"),
        (86_400.0, "day"),
        (3600.0, "hour"),
        (60.0, "minute"),
        (1.0, "second"),
    ];
    if seconds >= 100.0 * YEAR {
        return "centuries".into();
    }
    match UNITS.iter().find(|(size, _)| seconds >= *size) {
        None => "less than a second".into(),
        Some((size, name)) => {
            let count = (seconds / size).floor();
            format!("{count:.0} {name}{}", if count == 1.0 { "" } else { "s" })
        }
    }
}

fn details(password: &str, recipe: &Recipe, length: usize) -> Value {
    let possibilities = recipe.possibilities(length);
    let guesses = possibilities / 2.0;
    let label = |title: &str, text: String| {
        ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
    };
    let rows = vec![
        label("Password", password.into()),
        label("Strength", strength(guesses).0.into()),
        label("Randomness", format!("{:.0} bits", possibilities.log2())),
        ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![]),
        label("Online, 100 guesses an hour", duration(guesses * 36.0)),
        label("Online, 10 guesses a second", duration(guesses / 10.0)),
        label("Offline, 10 thousand a second", duration(guesses / 1e4)),
        label("Offline, 10 billion a second", duration(guesses / 1e10)),
    ];
    ui::node(
        "List.Item.Detail",
        json!({"markdown": "Average time to guess this password"}),
        vec![ui::node("List.Item.Detail.Metadata", json!({}), rows)],
    )
}

fn generate(state: &mut Value, length: usize) -> Result<(), String> {
    let passwords = RECIPES.iter().map(|r| r.generate(length)).collect::<Result<Vec<_>, _>>()?;
    state["length"] = json!(length);
    state["passwords"] = json!(passwords);
    Ok(())
}

fn length(value: &Value) -> Option<usize> {
    let length = value.as_u64().or_else(|| value.as_str()?.parse().ok())?;
    LENGTHS.into_iter().find(|known| *known as u64 == length)
}

fn password(state: &Value, index: &Value) -> Option<String> {
    state["passwords"].get(index.as_u64()? as usize)?.as_str().map(str::to_owned)
}

fn render(state: &mut Value) -> Value {
    let length = length(&state["length"]).unwrap_or(DEFAULT_LENGTH);
    let showing = state["details"] == true;
    let mut view = ui::View::default();
    let toggle = view.action(if showing { "Hide Details" } else { "Show Details" }, "details", Value::Null);
    let renew = view.action("Generate New Passwords", "renew", Value::Null);
    let mut sections: Vec<(&str, Vec<Value>)> = vec![];
    for (index, recipe) in RECIPES.iter().enumerate() {
        let Some(password) = password(state, &json!(index)) else {
            continue;
        };
        // Routes carry the row number, so the password is not repeated in them.
        let copy = view.action("Copy Password", "copy", index);
        let guesses = recipe.possibilities(length) / 2.0;
        let guessed = format!("guessed in {}", duration(guesses / 1e10));
        let mut item = ui::list_item(
            &format!("kind-{index}"),
            &password,
            "",
            (!showing).then_some(guessed.as_str()),
            vec![copy, toggle.clone(), renew.clone()],
        );
        item["props"]["icon"] = json!({"source": "Circle", "tintColor": strength(guesses).1});
        if showing {
            item["children"] = json!([details(&password, recipe, length)]);
        }
        match sections.last_mut() {
            Some((title, rows)) if *title == recipe.section => rows.push(item),
            _ => sections.push((recipe.section, vec![item])),
        }
    }
    let options: Vec<_> = LENGTHS.iter().map(|n| (n.to_string(), format!("{n} characters"))).collect();
    let picker = view.dropdown(
        "Password length",
        &length.to_string(),
        "length",
        options.iter().map(|(value, title)| (value.as_str(), title.as_str())),
    );
    let root = ui::node(
        "List",
        json!({
            "isShowingDetail": showing,
            "searchBarAccessory": picker,
            "searchBarPlaceholder": "Filter passwords",
        }),
        sections.into_iter().map(|(title, rows)| ui::section(title, rows)).collect(),
    );
    let mut reply = view.finish(state, "Generate Random Password", root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn change_length(ctx: &ExtensionContext, state: &mut Value, length: usize) -> CoreResult {
    generate(state, length)?;
    let saved = sdk::update_store(ctx, STORE, move |data| {
        data["length"] = json!(length);
        Ok(())
    })
    .await;
    let mut reply = render(state);
    if saved.is_err() {
        let notice = ui::toast("Length not remembered", "The settings file could not be saved", false);
        reply["effects"] = notice["effects"].clone();
    }
    Ok(reply)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            // An unreadable settings file only costs the remembered length.
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            generate(state, length(&saved["length"]).unwrap_or(DEFAULT_LENGTH))?;
            Ok(render(state))
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "copy" => {
                    let password = password(state, &data).ok_or("That password is gone. Generate new ones.")?;
                    return ui::copy_text(ctx, &password, "Password copied").await;
                }
                "details" => state["details"] = json!(state["details"] != true),
                "renew" => generate(state, length(&state["length"]).unwrap_or(DEFAULT_LENGTH))?,
                "length" => {
                    if let Some(length) = length(&payload["formValues"]["value"]) {
                        return change_length(ctx, state, length).await;
                    }
                }
                _ => {}
            }
            Ok(render(state))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_password_has_the_length_and_every_class() {
        for length in LENGTHS {
            for recipe in &RECIPES {
                for _ in 0..200 {
                    let password = recipe.generate(length).unwrap();
                    assert_eq!(password.chars().count(), length, "{}", recipe.section);
                    let body: String = if recipe.segmented {
                        let groups: Vec<_> = password.split('-').collect();
                        assert_eq!(groups[0].len(), 4);
                        assert!(groups[1..].iter().all(|group| group.len() == 3));
                        assert_eq!(groups.len(), length / 4);
                        groups.concat()
                    } else {
                        password
                    };
                    for class in recipe.classes {
                        assert!(body.chars().any(|c| class.contains(c)), "{} lacks a class", recipe.section);
                    }
                    let known = |c| recipe.classes.iter().any(|class| class.contains(c));
                    assert!(body.chars().all(known), "{} has a foreign character", recipe.section);
                }
            }
        }
    }

    #[test]
    fn character_classes_are_complete_and_do_not_repeat() {
        let joined = [UPPER, LOWER, DIGITS, SYMBOLS].concat();
        let mut all: Vec<char> = joined.chars().collect();
        all.sort_unstable();
        assert_eq!(all, (33u8..127).map(char::from).collect::<Vec<_>>());
    }

    #[test]
    fn all_characters_are_equally_likely() {
        let numbers = recipe("", &[DIGITS], false);
        let mut seen = [0u32; 10];
        for _ in 0..200 {
            for c in numbers.generate(128).unwrap().bytes() {
                seen[usize::from(c - b'0')] += 1;
            }
        }
        // Expected 2560 each with a deviation of 48; the band is more than six of those wide.
        assert!(seen.iter().all(|n| (2260..2860).contains(n)), "{seen:?}");
    }

    #[test]
    fn possibilities_count_only_passwords_with_every_class() {
        // Two characters from A-Z and a-z with both classes: 26 * 26 * 2.
        assert_eq!(recipe("", &[UPPER, LOWER], false).possibilities(2), 1352.0);
        assert_eq!(recipe("", &[DIGITS], true).possibilities(8), 1e7);
        assert!(RECIPES[0].possibilities(128).is_finite());
    }

    #[test]
    fn guess_times_read_well() {
        assert_eq!(duration(0.2), "less than a second");
        assert_eq!(duration(1.9), "1 second");
        assert_eq!(duration(7200.0), "2 hours");
        assert_eq!(duration(400.0 * 86_400.0), "1 year");
        assert_eq!(duration(f64::INFINITY), "centuries");
        assert_eq!(strength(5e6), ("50%", "orange"));
    }

    #[test]
    fn only_listed_lengths_are_used() {
        assert_eq!(length(&json!("24")), Some(24));
        assert_eq!(length(&json!(8)), Some(8));
        for bad in [json!("0"), json!("999999999"), json!("двадцать"), json!(-8), Value::Null] {
            assert_eq!(length(&bad), None);
        }
    }
}
