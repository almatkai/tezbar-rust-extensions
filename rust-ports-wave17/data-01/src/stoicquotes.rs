//! A random quote of a Stoic.
//!
//! The service the original asked, stoic-quotes.com, was switched off by its owner. This one is
//! open, needs no key and answers with one random quote.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://stoic.tekloon.net/stoic-quote";
/// The philosophers this command is about. The service also has modern authors.
const STOICS: [&str; 8] = ["marcus aurelius", "seneca", "epictetus", "zeno", "cleanthes", "chrysippus", "musonius rufus", "cato"];
const TRIES: usize = 4;

/// Quote and author of an answer, which some versions of the service wrap in `data`.
fn quote(answer: &Value) -> Option<(String, String)> {
    let data = if answer["data"].is_object() { &answer["data"] } else { answer };
    let words = [text(data, "quote"), text(data, "text")].into_iter().map(|raw| ui::clean_line(raw, 4000)).find(|words| !words.is_empty())?;
    Some((words, ui::clean_line(text(data, "author"), 200)))
}

fn stoic(author: &str) -> bool {
    let author = author.to_lowercase();
    STOICS.iter().any(|name| author.contains(name))
}

struct Quotes;

impl App for Quotes {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let mut found = None;
        for _ in 0..TRIES {
            match kit::read(|| Request::get(API)).await.map_err(Fault::from).and_then(|reply| kit::judge(reply, "The quote service")) {
                Ok(answer) => found = quote(&answer).or(found),
                // A quote that is there already is better than an error.
                Err(fault) if found.is_none() => return Err(fault),
                Err(_) => break,
            }
            if found.as_ref().is_some_and(|(_, author)| stoic(author)) {
                break;
            }
        }
        let (words, author) = found.ok_or_else(|| Fault::titled("No Quote", "The quote service sent an empty answer. Try again."))?;
        (screen["text"], screen["author"]) = (json!(words), json!(author));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (words, author) = (text(screen, "text"), text(screen, "author"));
        let author = if author.is_empty() { "Unknown" } else { author };
        let markdown = format!("> {}\n\n**{}**", ui::escape_markdown(words), ui::escape_markdown(author));
        let mut actions = vec![view.action("New Quote", "refresh", Value::Null)];
        kit::key(view, "r");
        actions.push(kit::copy(view, "Copy as Plain Text", &format!("{words} - {author}"), "Quote Copied"));
        actions.push(kit::copy(view, "Copy as Markdown", &markdown, "Quote Copied"));
        Page::new("Stoic Quote", kit::detail(&markdown, vec![], actions))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Quotes, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_in_both_shapes() {
        assert_eq!(quote(&json!({"data": {"quote": " Пиши\n чаще ", "author": "Seneca"}})), Some(("Пиши чаще".into(), "Seneca".into())));
        assert_eq!(quote(&json!({"text": "a", "author": null})), Some(("a".into(), String::new())));
        for bad in [json!({}), json!([]), json!({"data": {"quote": " "}}), json!({"data": 5}), json!("x")] {
            assert_eq!(quote(&bad), None, "{bad}");
        }
        assert!(stoic("Lucius Annaeus Seneca") && !stoic("Robert Greene"));
    }
}
