//! Number to Stacks: Minecraft item counts to stacks and back, in exact arithmetic.
use crate::kit;
use num_bigint::BigUint;
use num_traits::{One, Zero};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View};

const STORE: &str = "settings";
const MAX_QUERY: usize = 200;
const HINT: &str = "Try 144 to stacks, 1.5 stacks to items, or 2 stacks and 16 items.";

#[derive(Debug, PartialEq)]
struct Answer {
    text: String,
    /// What was typed, in words.
    from: String,
}

enum Token {
    Number(String),
    Word(String),
}

impl Token {
    fn is(&self, unit: &str) -> bool {
        matches!(self, Token::Word(word) if word == unit || word.strip_suffix('s') == Some(unit))
    }

    fn is_word(&self, wanted: &str) -> bool {
        matches!(self, Token::Word(word) if word == wanted)
    }
}

fn numeric(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, '.' | ',')
}

fn tokens(query: &str) -> Option<Vec<Token>> {
    let mut out = vec![];
    let mut rest = query.trim_start();
    while let Some(first) = rest.chars().next() {
        if !numeric(first) && !first.is_alphabetic() {
            return None;
        }
        let same = |c: char| if numeric(first) { numeric(c) } else { c.is_alphabetic() };
        let end = rest.find(|c| !same(c)).unwrap_or(rest.len());
        let part = rest[..end].to_lowercase();
        out.push(if numeric(first) { Token::Number(part) } else { Token::Word(part) });
        rest = rest[end..].trim_start();
    }
    Some(out)
}

/// `1024` or `1,024`.
fn whole(text: &str) -> Option<BigUint> {
    let mut groups = text.split(',');
    let first = groups.next()?;
    let well_grouped = (1..=3).contains(&first.len()) && groups.all(|group| group.len() == 3);
    if text.contains(',') && !well_grouped {
        return None;
    }
    let digits = text.replace(',', "");
    // The parser itself would also accept a sign or underscores.
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The items in a number of stacks that may have decimals. `Some(None)` is not a whole item.
fn items_in(text: &str, size: u32) -> Option<Option<BigUint>> {
    let (before, after) = match text.split_once('.') {
        Some((before, after)) if !after.is_empty() && after.bytes().all(|b| b.is_ascii_digit()) => (before, after),
        Some(_) => return None,
        None => (text, ""),
    };
    let before = if before.is_empty() && !after.is_empty() { BigUint::zero() } else { whole(before)? };
    let scale = BigUint::from(10u32).pow(after.len() as u32);
    let after = if after.is_empty() { BigUint::zero() } else { after.parse().ok()? };
    let items = (before * &scale + after) * size;
    Some((&items % &scale).is_zero().then(|| items / scale))
}

fn count(number: &BigUint, unit: &str) -> String {
    let plural = if number.is_one() { "" } else { "s" };
    format!("{} {unit}{plural}", kit::group_digits(&number.to_string()))
}

fn in_stacks(items: &BigUint, size: u32) -> String {
    let (stacks, rest) = (items / size, items % size);
    match (stacks.is_zero(), rest.is_zero()) {
        (true, _) => count(&rest, "item"),
        (_, true) => count(&stacks, "stack"),
        _ => format!("{} and {}", count(&stacks, "stack"), count(&rest, "item")),
    }
}

/// Nothing more, or `to <unit>`.
fn ends(rest: &[Token], unit: &str) -> bool {
    match rest {
        [] => true,
        [to, last] => to.is_word("to") && last.is(unit),
        _ => false,
    }
}

fn convert(query: &str, size: u32) -> Result<Answer, String> {
    if query.chars().count() > MAX_QUERY {
        return Err("That number is too long".into());
    }
    let hint = || HINT.to_owned();
    let tokens = tokens(query).ok_or_else(hint)?;
    let Some((Token::Number(first), mut rest)) = tokens.split_first() else { return Err(hint()) };
    let next_is = |rest: &[Token], unit: &str| rest.first().is_some_and(|token| token.is(unit));
    if !next_is(rest, "stack") {
        let items = whole(first).ok_or_else(hint)?;
        if next_is(rest, "item") {
            rest = &rest[1..];
        }
        if !ends(rest, "stack") {
            return Err(hint());
        }
        return Ok(Answer { text: in_stacks(&items, size), from: count(&items, "item") });
    }
    rest = &rest[1..];
    let mut items = items_in(first, size)
        .ok_or_else(hint)?
        .ok_or_else(|| format!("That is not a whole number of items with {size} items per stack."))?;
    if rest.first().is_some_and(|token| token.is_word("and")) {
        rest = &rest[1..];
        if !matches!(rest.first(), Some(Token::Number(_))) {
            return Err(hint());
        }
    }
    if let [Token::Number(extra), unit, ..] = rest {
        if !unit.is("item") {
            return Err(hint());
        }
        items += whole(extra).ok_or_else(hint)?;
        rest = &rest[2..];
    }
    if !ends(rest, "item") {
        return Err(hint());
    }
    Ok(Answer { text: count(&items, "item"), from: in_stacks(&items, size) })
}

fn show(state: &mut Value) -> Value {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    let size = if state["size"] == 16 { 16 } else { 64 };
    let sizes = [("64", "64 items per stack"), ("16", "16 items per stack")];
    let dropdown = view.dropdown("Items per stack", &size.to_string(), "size", sizes.into_iter());
    let row = if query.trim().is_empty() {
        ui::empty("List.EmptyView", "Items and stacks", &format!("{HINT} Enter copies the result."), &[])
    } else {
        match convert(&query, size) {
            Ok(answer) => {
                let copy = view.action("Copy Result", "copy", answer.text.as_str());
                let note = format!("{size} items per stack");
                let mut row = ui::list_item("result", &answer.text, &answer.from, Some(&note), vec![copy]);
                row["props"]["icon"] = json!("📦");
                row
            }
            Err(reason) => ui::empty("List.EmptyView", "Check the quantity", &reason, &[]),
        }
    };
    let props = json!({
        "searchBarPlaceholder": "144 to stacks or 1.5 stacks to items",
        "searchText": query,
        "searchBarAccessory": dropdown,
        "__hasServerSearch": true,
        "filtering": false,
    });
    view.finish(state, "Convert Minecraft Stacks", ui::node("List", props, vec![row]))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let argument = ui::text(&payload["argumentValues"], "query");
            let query = if argument.trim().is_empty() { ui::text(payload, "searchText") } else { argument };
            state["query"] = json!(ui::bounded(query, 2000));
            state["size"] = sdk::read_store(ctx, STORE).await.unwrap_or_default()["size"].clone();
            Ok(show(state))
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 2000));
            Ok(show(state))
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Result copied").await
            }
            Some((verb, _)) if verb == "size" => {
                let size = if payload["formValues"]["value"] == "16" { 16 } else { 64 };
                state["size"] = json!(size);
                let saved = sdk::update_store(ctx, STORE, move |stored| {
                    stored["size"] = json!(size);
                    Ok(())
                });
                Ok(match saved.await {
                    Ok(_) => show(state),
                    Err(_) => kit::with_notice(show(state), "The stack size could not be remembered", false),
                })
            }
            _ => Ok(show(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(query: &str, size: u32) -> String {
        convert(query, size).map_or_else(|reason| format!("error: {reason}"), |answer| answer.text)
    }

    #[test]
    fn both_directions() {
        for (query, expected) in [
            ("144 to stacks", "2 stacks and 16 items"),
            ("96", "1 stack and 32 items"),
            ("65", "1 stack and 1 item"),
            ("64", "1 stack"),
            ("32 items", "32 items"),
            ("0", "0 items"),
            ("2 stacks to items", "128 items"),
            ("1.5 Stacks", "96 items"),
            (".5 stack", "32 items"),
            ("0.015625 stacks", "1 item"),
            ("2 stacks and 16 items", "144 items"),
            ("2 stacks 16 items to items", "144 items"),
            (" 1,024   to stacks ", "16 stacks"),
            ("1,234.5 stacks", "79,008 items"),
        ] {
            assert_eq!(text(query, 64), expected, "{query}");
        }
        assert_eq!(text("40", 16), "2 stacks and 8 items");
        assert_eq!(text("100000000000000000000000 stacks", 64), "6,400,000,000,000,000,000,000,000 items");
        assert_eq!(convert("2 stacks", 64).unwrap().from, "2 stacks");
    }

    #[test]
    fn nothing_is_rounded_or_guessed() {
        assert!(text("0.1 stacks", 64).contains("not a whole number"));
        let long = "9".repeat(MAX_QUERY + 1);
        for bad in [
            "stacks", "-5", "1.5 items", "1.5", "10,24", "1,0000", "1..5 stacks", "5. stacks", "1_0", "64 * 2",
            "2 stacks to stacks", "2 stacks and", "2 stacks and to items", "2 stacks and 1", "2 stacks 1.5 items",
            "5 items to items", "стак 5", "5 стаков", "🧱", "3 to", ",", ".", ". stacks", &long,
        ] {
            assert!(convert(bad, 64).is_err(), "{bad}");
        }
    }
}
