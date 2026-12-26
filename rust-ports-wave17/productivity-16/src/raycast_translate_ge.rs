//! Looks up words in the Georgian and English dictionary of Translate.ge.
use crate::{kit::{self, array, text, After, App, Fault, Page, Row, View}, net::{address, Service}};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SOURCE: &str = "https://beta2.translate.ge/api/translate";
/// Nobody writes longer words, and the service should not get a pasted document.
const LONGEST: usize = 200;

struct Dictionary;

/// Words in Georgian letters are translated to English, everything else to Georgian.
fn direction(word: &str) -> (&'static str, &'static str) {
    let georgian = !word.is_empty() && word.chars().all(|c| ('ა'..='ჰ').contains(&c));
    if georgian { ("ka", "en") } else { ("en", "ka") }
}

fn found(answer: &Value, from: &str, to: &str) -> Option<Vec<Value>> {
    let rows = answer["found"].as_array()?.iter().take(kit::MOST).filter_map(|row| {
        let (word, meaning) = (kit::line(text(row, from)), kit::plain(text(row, to), 20_000).replace(['\n', '\t'], ""));
        (!word.is_empty() || !meaning.is_empty()).then(|| json!({"word": word, "meaning": meaning}))
    });
    Some(rows.collect())
}

impl App for Dictionary {
    fn home(&self, _payload: &Value) -> Value {
        json!({"server": true, "query": ""})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let word = text(screen, "query").trim().to_owned();
        screen["rows"] = json!([]);
        if word.is_empty() {
            return Ok(());
        }
        if word.chars().count() > LONGEST {
            return Err(Fault::titled("Too Long", "Enter a word or a short phrase."));
        }
        // A newer letter cancels this call, so only a finished word is asked for.
        tokio::time::sleep(Duration::from_millis(250)).await;
        let service = Service { name: "Translate.ge", reason: |answer| answer["message"].as_str().map(str::to_owned), secret: String::new() };
        let (from, to) = direction(&word);
        let url = address(SOURCE, &[("from", from), ("to", to), ("str", &word)]);
        let answer = service.read(|| web::Request::get(&url)).await?;
        screen["rows"] = json!(found(&answer, from, to).ok_or_else(|| service.strange())?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let found = array(&screen["rows"]);
        let (all, more) = (found.len(), found.len() > kit::shown(screen));
        let rows: Vec<Value> = found
            .iter()
            .take(kit::shown(screen))
            .enumerate()
            .map(|(index, row)| {
                let (word, meaning) = (text(row, "word"), text(row, "meaning"));
                let copy = kit::copy(view, "Copy to Clipboard", meaning, "Translation copied");
                kit::key(view, ".");
                Row { id: &format!("w{index}"), title: word, subtitle: meaning, actions: vec![copy], ..Row::default() }.build()
            })
            .collect();
        let children = if !rows.is_empty() {
            vec![ui::node("List.Section", json!({"title": "Results", "subtitle": all.to_string()}), rows)]
        } else if text(screen, "query").trim().is_empty() {
            vec![ui::empty("List.EmptyView", "Enter a Word", "Type it in Georgian or in English.", &[])]
        } else {
            vec![ui::empty("List.EmptyView", "Not in the Dictionary", "Check the spelling or try another word.", &[])]
        };
        Page::new("Translate Word", kit::list(children, kit::searched("Enter word to translate", screen, more)))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Dictionary, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_letters_decide_the_direction() {
        assert_eq!(direction("სახლი"), ("ka", "en"));
        for other in ["house", "", "дом", "სახლი house", "🙂"] {
            assert_eq!(direction(other), ("en", "ka"), "{other}");
        }
    }

    #[test]
    fn strange_rows_are_left_out() {
        let answer = json!({"found": [{"en": "house", "ka": "სახ\r\n\tლი"}, 5, null, {"en": null}, {"ka": "ბინა"}]});
        assert_eq!(found(&answer, "en", "ka"), Some(vec![json!({"word": "house", "meaning": "სახლი"}), json!({"word": "", "meaning": "ბინა"})]));
        assert_eq!(found(&json!([]), "en", "ka"), None);
    }
}
