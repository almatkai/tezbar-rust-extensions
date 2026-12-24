//! Urban Dictionary: the word of the day and random words.
use crate::shared::{self, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const RANDOM: &str = "random-word";

/// Square brackets mark links to other entries on the website.
fn plain(raw: &str) -> String {
    ui::bounded(&raw.replace(['[', ']'], "").replace("\r\n", "\n"), 8000).trim().to_owned()
}

fn first(reply: &Value) -> Result<Value, String> {
    let entry = &reply["list"][0];
    let word = ui::clean_line(ui::text(entry, "word"), 300);
    if word.is_empty() {
        return Err("Urban Dictionary sent no word. Try again later.".into());
    }
    Ok(json!({
        "word": word,
        "definition": plain(ui::text(entry, "definition")),
        "example": plain(ui::text(entry, "example")),
        "up": entry["thumbs_up"].as_u64().unwrap_or(0),
        "down": entry["thumbs_down"].as_u64().unwrap_or(0),
        "date": ui::clean_line(ui::text(entry, "date"), 60),
        "url": format!("https://www.urbandictionary.com/define.php?term={}", sdk::encode_component(&word)),
    }))
}

async fn fetch(command: &str) -> Result<Value, String> {
    let list = if command == RANDOM { "random" } else { "words_of_the_day" };
    first(&web::Request::get(format!("https://api.urbandictionary.com/v0/{list}")).json().await?)
}

fn markdown(entry: &Value) -> String {
    let mut out = format!("# {}\n\n{}\n", ui::escape_markdown(ui::text(entry, "word")), shared::paragraphs(ui::text(entry, "definition")));
    let example = ui::text(entry, "example");
    if !example.is_empty() {
        out.push_str(&format!("\n## Example\n\n{}\n", shared::paragraphs(example)));
    }
    // Urban Dictionary now sends zero votes for most words, which says nothing about the word.
    if entry["up"] != 0 || entry["down"] != 0 {
        out.push_str(&format!("\n👍 {}  👎 {}\n", entry["up"], entry["down"]));
    }
    out
}

async fn show(command: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    let random = command == RANDOM;
    let title = if random { "Random Word" } else { "Word of the Day" };
    let root = match fetch(command).await {
        Ok(entry) => {
            let again = view.action(if random { "Another Word" } else { "Refresh" }, "again", Value::Null);
            shared::shortcut(&mut view, &again, false, "r");
            let open = view.action("Open in Browser", "open", ui::text(&entry, "url"));
            shared::shortcut(&mut view, &open, false, "o");
            let word = ui::text(&entry, "word");
            let copy = view.action("Copy Definition", "copy", format!("{word}: {}", ui::text(&entry, "definition")));
            let copy_word = view.action("Copy Word", "copy", word);
            let actions = if random { [again, open, copy, copy_word] } else { [open, copy, copy_word, again] };
            let date = ui::text(&entry, "date");
            let mut root = shared::detail(&markdown(&entry), &actions);
            if !random && !date.is_empty() {
                root["metadata"] = ui::node("Detail.Metadata", json!({}), vec![shared::label("Detail", "Date", date)]);
            }
            root
        }
        Err(error) => {
            let retry = view.action("Try Again", "again", Value::Null);
            shared::page("Urban Dictionary could not be opened", &error, &[retry])
        }
    };
    shared::finish(view, state, title, root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN if command == "word-of-the-day" => {
            let entry = fetch(command).await?;
            Ok(ui::toast("Word of the day", ui::text(&entry, "word"), true))
        }
        RUN => {
            *state = json!({});
            Ok(show(command, state).await)
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match shared::basic(ctx, &verb, &data).await {
                Some(done) => done,
                None => Ok(show(command, state).await),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_plain_text() {
        let entry = first(&json!({"list": [{"word": "дом & 😀", "definition": "a [big] *house*\r\nx", "thumbs_up": 3}]})).unwrap();
        assert_eq!(entry["definition"], "a big *house*\nx");
        assert_eq!(entry["url"], "https://www.urbandictionary.com/define.php?term=%D0%B4%D0%BE%D0%BC%20%26%20%F0%9F%98%80");
        assert_eq!(markdown(&entry), "# дом \\& 😀\n\na big \\*house\\*  \nx\n\n👍 3  👎 0\n");
        assert_eq!(markdown(&json!({"word": "a", "definition": "b", "up": 0, "down": 0})), "# a\n\nb\n");
        assert!(first(&json!({"list": []})).is_err() && first(&json!([])).is_err());
        assert!(plain(&"[ж]".repeat(9000)).len() <= 8000);
    }
}
