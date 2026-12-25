//! RapidCap: cards with a question, an answer and a tag, kept in a JSON file the user chooses.
use crate::kit::{self, entered, entered_line, Panel, Step, View};
use serde_json::{json, Value};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LARGEST: u64 = 20 * 1024 * 1024;

// ---- The file ----

fn read(path: &Path) -> Result<Vec<Value>, String> {
    let failed = |error: std::io::Error| match error.kind() {
        ErrorKind::NotFound => "The data file does not exist. Choose another one in the extension settings.".to_owned(),
        ErrorKind::InvalidData => "The data file is not a text file. Choose another one in the extension settings.".to_owned(),
        _ => format!("The data file could not be read: {error}"),
    };
    if std::fs::metadata(path).map_err(failed)?.len() > LARGEST {
        return Err("The data file is too large".into());
    }
    let text = std::fs::read_to_string(path).map_err(failed)?;
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return Ok(vec![]);
    }
    match serde_json::from_str(text) {
        Ok(Value::Array(cards)) if cards.iter().all(Value::is_object) => Ok(cards),
        _ => Err("The data file has other content than cards, so it was left as it is. Choose another one in the extension settings.".into()),
    }
}

/// Changes the cards. Nothing is written when `change` fails.
async fn update(path: PathBuf, change: impl FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    static LOCK: Mutex<()> = Mutex::new(());
    kit::blocking(move || {
        let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut cards = read(&path)?;
        change(&mut cards)?;
        let bytes = serde_json::to_vec(&cards).map_err(|_| "The cards could not be prepared for saving")?;
        kit::replace_file(&path, &bytes)
    })
    .await
}

fn mark(card: &Value) -> String {
    let mut hasher = DefaultHasher::new();
    card.to_string().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Where a card is now. The file may have been changed by another program in the meantime.
fn find(cards: &[Value], at: &Value) -> Result<usize, String> {
    let is = |card: &Value| mark(card) == ui::text(at, "mark");
    let there = at["index"].as_u64().and_then(|index| usize::try_from(index).ok());
    there
        .filter(|index| cards.get(*index).is_some_and(is))
        .or_else(|| cards.iter().position(is))
        .ok_or_else(|| "That card was changed or deleted in the meantime".into())
}

// ---- Screens ----

fn title(card: &Value) -> String {
    let title = kit::line(ui::text(card, "question"));
    if title.is_empty() { "Untitled".into() } else { title }
}

fn list_view(state: &mut Value, cards: &[Value]) -> Value {
    let query = kit::query(state);
    let found: Vec<(usize, &Value)> =
        cards.iter().enumerate().filter(|(_, card)| kit::matches(&query, &["question", "answer", "tag"].map(|name| ui::text(card, name)))).collect();
    let mut view = View::default();
    let mut rows = vec![];
    for (index, card) in found.iter().take(kit::MAX_ROWS) {
        let at = json!({"index": index, "mark": mark(card)});
        let actions = [
            view.act("View Card", "push", json!({"screen": "card", "at": at})),
            view.act("Edit Card", "push", json!({"screen": "edit", "at": at})),
            view.danger("Delete Card", "delete", at),
        ];
        let tag = kit::line(ui::text(card, "tag"));
        rows.push(kit::row(&format!("card-{index}"), &title(card), &kit::clip(&kit::line(ui::text(card, "answer")), 120), "🗂", &[&tag], &actions));
    }
    let heading = if found.len() > kit::MAX_ROWS { format!("{} of {} cards, type to find the others", kit::MAX_ROWS, found.len()) } else { "Cards".into() };
    let create = view.act("Create Card", "push", json!({"screen": "create"}));
    let new = kit::row("create", "Create Card", "", "➕", &[], &[create]);
    let mut sections = vec![];
    if !rows.is_empty() {
        sections.push(ui::section(&heading, rows));
    }
    sections.push(ui::section("", vec![new]));
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search cards"}), sections);
    kit::finish(state, view, "Cards", root)
}

fn card_view(state: &mut Value, card: &Value) -> Value {
    let at = kit::top(state)["at"].clone();
    let mut view = View::default();
    let actions = [view.act("Edit Card", "push", json!({"screen": "edit", "at": at})), view.danger("Delete Card", "delete", at)];
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(&title(card)), kit::clip(ui::text(card, "answer"), kit::MAX_TEXT));
    let tags = kit::labels("Detail", &[("Tag", kit::line(ui::text(card, "tag")))]);
    kit::finish(state, view, "Card", kit::detail(&markdown, tags, &actions))
}

fn form_view(state: &mut Value, card: &Value) -> Value {
    let number = kit::form_number(state);
    let mut view = View::default();
    let (heading, action) = if card.is_object() {
        ("Edit Card", view.send("Update Card", "update", json!({"form": number, "at": kit::top(state)["at"]})))
    } else {
        ("Create Card", view.send("Create Card", "create", json!({"form": number})))
    };
    let fields = vec![
        kit::field("TextField", &kit::slot(state, "question"), "Question", ui::text(card, "question"), "What do you want to remember?"),
        kit::field("TextArea", &kit::slot(state, "answer"), "Answer", ui::text(card, "answer"), "Markdown works here"),
        kit::field("TextField", &kit::slot(state, "tag"), "Tag", ui::text(card, "tag"), "One word, optional"),
    ];
    kit::finish(state, view, heading, kit::form(&[action], fields))
}

async fn show(state: &mut Value, path: &Path) -> CoreResult {
    let screen = kit::top(state);
    let own = path.to_owned();
    let cards = match kit::blocking(move || read(&own)).await {
        Ok(cards) => cards,
        Err(reason) => return Ok(kit::needs_settings(state, "The Cards Could Not Be Loaded", &reason)),
    };
    if screen["at"].is_object() {
        let Ok(index) = find(&cards, &screen["at"]) else {
            kit::home(state);
            return Ok(kit::warn(list_view(state, &cards), "That card was changed or deleted in the meantime"));
        };
        return Ok(if screen["screen"] == "edit" { form_view(state, &cards[index]) } else { card_view(state, &cards[index]) });
    }
    Ok(if screen["screen"] == "create" { form_view(state, &Value::Null) } else { list_view(state, &cards) })
}

/// The card in the form.
fn typed(payload: &Value, state: &Value) -> Result<[(&'static str, String); 3], String> {
    let card = [
        ("question", entered_line(payload, &kit::slot(state, "question"))),
        ("answer", entered(payload, &kit::slot(state, "answer"))),
        ("tag", entered_line(payload, &kit::slot(state, "tag"))),
    ];
    match card.iter().find(|(name, text)| *name != "tag" && text.is_empty()) {
        Some((name, _)) => Err(format!("Enter a{} {name}", if *name == "answer" { "n" } else { "" })),
        None if card[2].1.contains(' ') => Err("A card has one tag, and the tag has no spaces".into()),
        None => Ok(card),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if command == "create-card" { json!({"screen": "create"}) } else { json!({"screen": "cards", "q": ""}) };
    let step = kit::step(ctx, op, payload, state, root).await?;
    if let Step::Done(reply) = step {
        return Ok(reply);
    }
    let file = kit::preference(payload, "dataFile");
    if file.is_empty() {
        return Ok(kit::needs_settings(state, "Choose a Data File", "The cards are kept in a JSON file of yours. An empty file is fine to begin with."));
    }
    let path = kit::expand_home(&file);
    let Step::Verb(verb, data) = step else { return show(state, &path).await };
    let said = match verb.as_str() {
        "create" => {
            let card = typed(payload, state)?;
            let card: Value = card.into_iter().map(|(name, text)| (name.to_owned(), json!(text))).collect();
            update(path.clone(), move |cards| {
                cards.push(card);
                Ok(())
            })
            .await?;
            // A new form gets a new number, so another press of the same button finds nothing to do.
            kit::renew(state);
            "Card created"
        }
        "update" => {
            let card = typed(payload, state)?;
            update(path.clone(), move |cards| {
                let index = find(cards, &data["at"])?;
                if let Some(old) = cards.get_mut(index).and_then(Value::as_object_mut) {
                    old.extend(card.into_iter().map(|(name, text)| (name.to_owned(), json!(text))));
                }
                Ok(())
            })
            .await?;
            "Card updated"
        }
        "delete" => {
            if !kit::confirm(ctx, "Delete this card?", "It is removed from the data file.", "Delete").await? {
                return Ok(tezbar_extension_sdk::unchanged());
            }
            update(path.clone(), move |cards| {
                let index = find(cards, &data)?;
                cards.remove(index);
                Ok(())
            })
            .await?;
            "Card deleted"
        }
        _ => return show(state, &path).await,
    };
    kit::home(state);
    Ok(kit::say(show(state, &path).await?, said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_list_of_cards_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cards.json");
        assert!(read(&path).unwrap_err().contains("does not exist"));
        for (text, cards) in [("", Some(0)), ("\u{feff}[]", Some(0)), ("[{\"question\":\"Кто?\"}]", Some(1)), ("{}", None), ("[1]", None), ("oops", None)] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(read(&path).ok().map(|cards| cards.len()), cards, "{text}");
        }
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(read(&path).unwrap_err().contains("not a text file"));
    }

    #[test]
    fn cards_are_found_after_a_change_elsewhere() {
        let (one, two) = (json!({"question": "1"}), json!({"question": "2"}));
        let at = json!({"index": 1, "mark": mark(&two)});
        assert_eq!(find(&[one.clone(), two.clone()], &at), Ok(1));
        assert_eq!(find(&[two.clone()], &at), Ok(0));
        assert!(find(&[one.clone(), one], &at).is_err() && find(&[two], &Value::Null).is_err());
    }
}
