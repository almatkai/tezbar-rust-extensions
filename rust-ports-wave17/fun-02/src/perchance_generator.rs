//! Perchance: random text from a generator of perchance.org.
//!
//! The service that the original asked is gone, and Perchance has none of its own that returns
//! finished text. So the lists of the generator are loaded and put together here by `engine`,
//! which knows the language of the lists but no JavaScript.
mod engine;

use crate::{clock::put, random, shared};
use engine::{Book, Stop};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View, web::Request};

const TITLE: &str = "Perchance";
const LISTS: &str = "https://perchance.org/api/downloadGenerator";
const KEPT: Duration = Duration::from_secs(10 * 60);
const LARGEST: usize = 1024 * 1024;
/// How many other generators one text may need.
const MOST_IMPORTS: usize = 12;

/// The name at the end of a generator's address.
fn name_of(input: &str) -> Option<String> {
    let input = input.trim().trim_end_matches('/');
    let input = input.rsplit_once("perchance.org/").map_or(input, |(_, name)| name);
    let name = input.split(['#', '?']).next().unwrap_or_default().to_ascii_lowercase();
    let right = (1..=100).contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    right.then_some(name)
}

/// `age` says how old a copy may be.
async fn lists(name: &str, age: Duration) -> Result<Arc<Value>, String> {
    shared::cached(&format!("perchance:{name}"), age, async {
        let request = Request::get(shared::address(LISTS, &[("generatorName", name), ("listsOnly", "true")])).limit(LARGEST).timeout(15);
        let reply = request.send().await?;
        if reply.status == 404 {
            return Err(format!("There may be no generator with the name \"{name}\"."));
        }
        Ok(json!(reply.success()?.text()))
    })
    .await
}

async fn load(name: &str, age: Duration) -> Result<Arc<Book>, String> {
    engine::read(name, lists(name, age).await?.as_str().unwrap_or_default()).map(Arc::new)
}

async fn generate(name: &str, age: Duration) -> Result<String, String> {
    let mut books = BTreeMap::from([(name.to_owned(), load(name, age).await?)]);
    // With the same seed every attempt takes the same way, just further.
    let seed = random::below(usize::MAX)? as u64;
    loop {
        match engine::generate(&books, name, seed) {
            Ok(text) => return Ok(text),
            Err(Stop::Cannot(reason)) => return Err(reason),
            Err(Stop::Needs(_)) if books.len() > MOST_IMPORTS => return Err("This generator uses too many other generators.".into()),
            Err(Stop::Needs(other)) => {
                let wanted = name_of(&other).filter(|wanted| *wanted == other).ok_or("This generator uses another one with an odd name.")?;
                let book = load(&wanted, age).await?;
                books.insert(wanted, book);
            }
        }
    }
}

/// The first line is the heading, as in the original.
fn markdown(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(ui::escape_markdown).filter(|line| !line.trim().is_empty()).collect();
    format!("# {}\n", lines.join("\n\n"))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    // After a failure the kept copy may be the reason, so the next attempt loads everything again.
    let age = if state["failed"] == true { shared::FRESH } else { KEPT };
    if let shared::Step::Done(reply) = shared::step(ctx, op, payload, state, json!({"s": "text"})).await? {
        return Ok(reply);
    }
    let wanted = [&payload["argumentValues"], &payload["preferences"]].map(|values| ui::text(values, "project").trim().to_owned());
    let mut view = View::default();
    let Some(name) = wanted.iter().find(|name| !name.is_empty()).and_then(|name| name_of(name)) else {
        let settings = view.action("Open Extension Settings", "settings", Value::Null);
        return Ok(shared::notice(state, view, TITLE, "Enter the name of a generator, which is the last part of its address on perchance.org.", &[settings]));
    };
    let page = format!("https://perchance.org/{name}");
    let made = generate(&name, age).await;
    put(state, "failed", made.is_err());
    match made {
        Ok(text) => {
            let actions = [view.action("Reload", "refresh", Value::Null), view.action("Paste", "paste", text.as_str()), view.action("Copy to Clipboard", "copy", text.as_str()), view.action("Open in Browser", "open", page)];
            Ok(shared::finish(state, view, &name, shared::detail(&markdown(&text), &actions, vec![])))
        }
        Err(reason) => {
            let actions = [view.action("Reload", "refresh", Value::Null), view.action("Open in Browser", "open", page)];
            Ok(shared::notice(state, view, TITLE, &reason, &actions))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_addresses_too() {
        for (input, expected) in [("animal-sentence", Some("animal-sentence")), (" https://perchance.org/Animal#edit ", Some("animal")), ("perchance.org/a_1/", Some("a_1")), ("", None), ("a b", None), ("../x", None), ("имя", None)] {
            assert_eq!(name_of(input).as_deref(), expected, "{input}");
        }
    }

    #[test]
    fn text_is_no_markup() {
        assert_eq!(markdown("A [cat](x)\n\n# two"), "# A \\[cat\\]\\(x\\)\n\n\\# two\n");
    }
}
