//! Words in the Mandarin dictionaries of Taiwan's Educational Encyclopedia (教育百科).
use crate::kit::{self, text, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SITE: &str = "https://pedia.cloud.edu.tw";
const SERVICE: &str = "The encyclopedia";

/// The first reading of the word: the revised dictionary goes before the concise one.
fn reading(entry: &Value) -> &Value {
    let dictionary = if entry["revised_dict"].is_object() { "revised_dict" } else { "concise_dict" };
    &entry[dictionary]["heteronyms"][0]
}

/// The explanations, each with its examples below a line.
fn explain(reading: &Value) -> String {
    let texts = kit::array(&reading["definitions"]).iter().map(|definition| text(definition, "def").trim()).filter(|whole| !whole.is_empty());
    let parts = texts.map(|whole| match whole.split_once("[例]") {
        Some((meaning, example)) => format!("### {}\n\n------\n\n\\[例\\]{}", ui::escape_markdown(meaning.trim()), ui::escape_markdown(example)),
        None => format!("### {}", ui::escape_markdown(whole)),
    });
    parts.collect::<Vec<_>>().join("\n\n")
}

struct Dictionary;

impl App for Dictionary {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "remote"})
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let term = text(screen, "query").to_owned();
        screen["entry"] = Value::Null;
        let refused = |what: &str| Fault::setup("API Key Needed", what).link("Get an API Key", "https://pedia.cloud.edu.tw/Home/OpenAPI");
        let key = kit::setting(&payload["preferences"], "apiKey").filter(|key| kit::printable(key));
        let key = key.ok_or_else(|| refused("The encyclopedia answers only with a personal key. Its members get one for free; copy it into the extension settings."))?;
        if term.is_empty() {
            return Ok(());
        }
        // The service takes the key only in the address, so no message may contain the address.
        let url = kit::address(&format!("{SITE}/api/v2/Detail"), &[("term", &term), ("api_key", key)]);
        let answer = kit::judge(&kit::read(|| Request::get(&url)).await?, SERVICE)?;
        // A mistake arrives as a text that looks like an object.
        if answer.as_str().is_some_and(|mistake| mistake.contains("api_key")) {
            return Err(refused("The encyclopedia does not know the key in the extension settings. Copy it again."));
        }
        if !text(&answer, "title").is_empty() {
            let reading = reading(&answer);
            screen["entry"] = json!({
                "title": text(&answer, "title"), "field": text(&answer, "Field"), "text": explain(reading),
                "bopomofo": text(reading, "bopomofo"), "pinyin": text(reading, "pinyin"),
            });
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let entry = &screen["entry"];
        let row = if entry.is_object() {
            let title = text(entry, "title");
            let open = kit::open(view, "Open in Web", &kit::address(&format!("{SITE}/Entry/Detail"), &[("title", title)]));
            kit::shortcut(view, &["opt"], "enter");
            let mut row = Row { id: title, title, icon: kit::icon("字", "blue"), extras: vec![kit::show(&entry["field"])], actions: vec![open], ..Row::default() }.build();
            let facts = vec![Fact::Label("bopomofo", kit::show(&entry["bopomofo"])), Fact::Label("pinyin", kit::show(&entry["pinyin"]))];
            kit::aside(&mut row, text(entry, "text"), facts);
            row
        } else if text(screen, "query").is_empty() {
            kit::nothing("Look Up a Word", "Type a Chinese word or idiom.", &[])
        } else {
            kit::nothing("No Entry Found", "The dictionaries have no entry with exactly this title.", &[])
        };
        ("Mandarin Chinese Dictionary".into(), kit::list(vec![row], kit::also(kit::props(screen, "Chinese word or idiom...", false), "isShowingDetail", entry.is_object())))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Dictionary, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explanations_and_examples_are_apart() {
        let entry = json!({"concise_dict": {"heteronyms": [{"definitions": [{"def": "水道。[例]長江*、黃河"}, {"def": "姓"}, {}, 5]}]}});
        assert_eq!(explain(reading(&entry)), "### 水道。\n\n------\n\n\\[例\\]長江\\*、黃河\n\n### 姓");
        for odd in [Value::Null, json!("x"), json!({"revised_dict": {"heteronyms": "x"}}), json!({"revised_dict": 1, "concise_dict": []})] {
            assert_eq!(explain(reading(&odd)), "", "{odd}");
        }
    }
}
