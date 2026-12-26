//! Looks words up in the English and Polish dictionary diki.pl, with suggestions while typing.
use crate::kit::{self, array, text, App, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "history";
const REMEMBERED: usize = 200;

fn link(query: &str) -> String {
    kit::address("https://www.diki.pl/", &[("q", query)])
}

/// The words opened before, newest first.
fn past(saved: &Value) -> Vec<String> {
    kit::strings(&saved["words"]).into_iter().take(REMEMBERED).collect()
}

async fn change(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<String>) + Send + 'static) -> Result<(), String> {
    kit::change(ctx, STORE, move |saved| {
        let mut words = past(saved);
        work(&mut words);
        words.truncate(REMEMBERED);
        *saved = json!({"words": words});
        Ok(())
    })
    .await
}

struct Diki;

impl App for Diki {
    fn home(&self, _: &Value) -> Value {
        json!({"server": true, "query": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").to_owned();
        screen["words"] = Value::Null;
        if query.is_empty() {
            screen["words"] = json!(past(&sdk::read_store(ctx, STORE).await?));
            return Ok(());
        }
        let address = kit::address("https://www.diki.pl/dictionary/autocomplete", &[("q", &query), ("langpair", "en::pl")]);
        let answer = kit::judge(kit::read(|| web::Request::get(&address).limit(512 * 1024)).await?, "Diki")?;
        if !answer.is_array() {
            return Err(Fault::titled("Unreadable Answer", "Diki answers in another form than before. The website itself may still work."));
        }
        let mut words = vec![query];
        for word in array(&answer).iter().filter_map(Value::as_str).take(50) {
            let word = ui::clean_line(word, 200);
            if !word.is_empty() && !words.contains(&word) {
                words.push(word);
            }
        }
        screen["words"] = json!(words);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let history = text(screen, "query").is_empty();
        let words = kit::strings(&screen["words"]);
        let clear = kit::danger(view, "Clear All History", "clear", Value::Null);
        let rows: Vec<Value> = words
            .iter()
            .map(|word| {
                let mut actions = vec![view.action("Open in Browser", "look-up", word.as_str()), kit::copy(view, "Copy URL to Clipboard", &link(word), "Copied the address")];
                if history {
                    actions.push(kit::danger(view, "Remove from History", "forget", word.as_str()));
                    kit::key(view, &["cmd"], "d");
                }
                actions.push(clear.clone());
                let subtitle = format!("Translate “{word}” with Diki");
                Row { id: word, title: word, subtitle: &subtitle, icon: json!(if history { "raycast-clock" } else { "raycast-magnifying-glass" }), actions, ..Row::default() }.build()
            })
            .collect();
        let children = if rows.is_empty() {
            vec![ui::empty("List.EmptyView", "Search Diki", "Type an English or Polish word. Words you open are kept here.", &[])]
        } else {
            let mut section = ui::section(if history { "History" } else { "Results" }, rows);
            section["props"]["subtitle"] = json!(words.len().to_string());
            vec![section]
        };
        Page::new("Diki Translate", kit::searchable(screen, "Search Diki", false, children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        let word = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "look-up" => {
                let address = link(&word);
                change(ctx, move |words| {
                    if !words.contains(&word) {
                        words.insert(0, word);
                    }
                })
                .await?;
                ui::open_url(ctx, &address).await?;
                Ok(After::Stay)
            }
            "forget" => {
                change(ctx, move |words| words.retain(|known| *known != word)).await?;
                kit::changed("Removed from history", "")
            }
            _ => {
                if !kit::confirm(ctx, "Clear the whole search history?", "All words you opened are forgotten.", "Clear").await? {
                    return Ok(After::Stay);
                }
                change(ctx, Vec::clear).await?;
                kit::changed("Cleared the search history", "")
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Diki, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_addresses() {
        assert_eq!(link("żółty & c"), "https://www.diki.pl/?q=%C5%BC%C3%B3%C5%82ty%20%26%20c");
        assert_eq!(past(&json!({"words": ["a", 1, "b"]})), ["a", "b"]);
        assert!(past(&json!([1])).is_empty() && past(&Value::Null).is_empty());
    }
}
