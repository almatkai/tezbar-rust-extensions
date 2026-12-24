//! NumPad Keyboard: a grid of keys that builds a number for another app.
use crate::kit;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "numpad";
const KEY: &str = "saves";
const MAX_SAVES: usize = 100;
const MAX_LENGTH: usize = 200;

/// Id, name, colour (none for the colour of text) and the lines of the picture.
const KEYS: [(&str, &str, &str, &str); 21] = [
    ("7", "7", "", "M16 12h16L21 36"),
    ("8", "8", "", "M24 23c-4 0-6-2-6-5s2-6 6-6 6 3 6 6-2 5-6 5c-5 0-7 3-7 6s2 7 7 7 7-4 7-7-2-6-7-6z"),
    ("9", "9", "", "M19 35c7 0 12-7 12-15 0-5-3-8-7-8s-8 3-8 7 3 7 7 7 7-2 8-5"),
    ("=", "Equals", "", "M14 20h20M14 28h20"),
    ("*", "Multiply", "", "M16 16l16 16M32 16L16 32"),
    ("/", "Divide", "", "M30 12L18 36"),
    ("save", "Save", "", "M24 35S13 28 13 20c0-4 3-6 6-6 2 0 4 1 5 4 1-3 3-4 5-4 3 0 6 2 6 6 0 8-11 15-11 15z"),
    ("4", "4", "", "M28 36V12L15 29h18"),
    ("5", "5", "", "M30 12H19l-1 10c2-1 4-1 6-1 5 0 8 3 8 7s-3 8-8 8c-3 0-5-1-7-3"),
    ("6", "6", "", "M29 13c-7 0-12 7-12 15 0 5 3 8 7 8s8-3 8-7-3-7-7-7-7 2-8 5"),
    (".", "Point", "", "M23.5 33h1"),
    ("-", "Minus", "", "M15 24h18"),
    ("+", "Plus", "", "M15 24h18M24 15v18"),
    ("unSave", "Unsave", "", "M24 35S13 28 13 20c0-4 3-6 6-6 2 0 4 1 5 4 1-3 3-4 5-4 3 0 6 2 6 6 0 8-11 15-11 15zM11 11l26 26"),
    ("1", "1", "", "M19 16l6-4v24"),
    ("2", "2", "", "M17 18c0-4 3-6 7-6s7 2 7 6c0 6-14 12-14 18h15"),
    ("3", "3", "", "M17 14c2-1 4-2 7-2 4 0 7 2 7 6s-3 6-7 6c4 0 8 2 8 6s-4 6-8 6c-3 0-6-1-8-3"),
    ("0", "0", "", "M24 12c-5 0-8 5-8 12s3 12 8 12 8-5 8-12-3-12-8-12z"),
    ("undo", "Undo", "", "M18 14l-6 6 6 6M12 20h15c5 0 8 3 8 7s-3 7-8 7h-7"),
    ("clean", "Clear", "#e5484d", "M14 16h20M20 16v-3h8v3M17 16l1 20h12l1-20"),
    ("finish", "Finish", "#30a46c", "M14 25l7 7 14-15"),
];

fn picture(lines: &str, color: &str) -> String {
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path d="{lines}" fill="none" stroke="{color}" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
    );
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))
}

fn grid(state: &mut Value, saves: &[String]) -> Value {
    let value = ui::text(state, "value").to_owned();
    let mut view = View::default();
    let shared = [
        view.action("Paste", "finish", Value::Null),
        view.action("Copy Text", "copy", Value::Null),
        view.action("Undo", "undo", Value::Null),
        view.action("Delete All Saves", "forget", Value::Null),
    ];
    let keys = KEYS.iter().map(|(id, name, color, lines)| {
        let mut actions = vec![view.action("Push", "push", *id)];
        actions.extend_from_slice(&shared);
        let source = match *color {
            "" => json!({"light": picture(lines, "#1f1f1f"), "dark": picture(lines, "#f2f2f2")}),
            color => json!(picture(lines, color)),
        };
        let props = json!({"id": id, "title": name, "keywords": [id], "content": {"source": source}, "actionIds": actions});
        ui::node("Grid.Item", props, vec![])
    });
    let title = if value.is_empty() { "Nothing entered yet".to_owned() } else { value.clone() };
    let keys = ui::node("Grid.Section", json!({"title": title}), keys.collect());
    let saved: Vec<(String, &str)> = saves.iter().map(|save| (format!("save:{save}"), save.as_str())).collect();
    let current = std::iter::once(("current", title.as_str()));
    let options = current.chain(saved.iter().map(|(id, save)| (id.as_str(), *save)));
    let dropdown = view.dropdown("Saved values", "current", "choose", options);
    let root = json!({"columns": 7, "searchBarPlaceholder": "Type a key, then press Enter", "searchBarAccessory": dropdown});
    let title = if value.is_empty() { "NumPad Keyboard".into() } else { value };
    view.finish(state, &title, ui::node("Grid", root, vec![keys]))
}

async fn save(ctx: &ExtensionContext, value: &str, keep: bool) -> Result<String, String> {
    if value.is_empty() {
        return Err("Enter a value first".into());
    }
    let entry = value.to_owned();
    let mut text = if keep { format!("Saved {value}") } else { format!("{value} is no longer saved") };
    if !keep && !kit::load::<String>(ctx, STORE, KEY).await?.contains(&entry) {
        text = format!("{value} was not saved");
    }
    kit::edit(ctx, STORE, KEY, move |saves: &mut Vec<String>| {
        let known = saves.contains(&entry);
        if !keep {
            saves.retain(|save| *save != entry);
        } else if !known && saves.len() >= MAX_SAVES {
            return Err(format!("{MAX_SAVES} values are saved already"));
        } else if !known {
            saves.push(entry);
        }
        Ok(())
    })
    .await?;
    Ok(text)
}

/// Does what a key says and returns the new value with a notice.
async fn press(ctx: &ExtensionContext, key: &str, mut value: String) -> Result<(String, String), String> {
    match key {
        "undo" => {
            value.pop();
        }
        "clean" => value.clear(),
        "save" => {
            let text = save(ctx, &value, true).await?;
            return Ok((value, text));
        }
        "unSave" => return Ok((String::new(), save(ctx, &value, false).await?)),
        "finish" | "copy" => {
            if value.is_empty() {
                return Err("Enter a value first".into());
            }
            ui::checked(sdk::copy(ctx, &value).await?, "Tezbar could not write to the clipboard")?;
            if key == "copy" {
                return Ok((String::new(), format!("Copied {value}")));
            }
            kit::paste(ctx, &value).await?;
            return Ok((String::new(), format!("Copied and pasted {value}")));
        }
        _ if value.len() + key.len() > MAX_LENGTH => return Err("The value cannot be longer".into()),
        _ => value.push_str(key),
    }
    Ok((value, String::new()))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut text = String::new();
    match op {
        "extension:run-command" => state["value"] = json!(""),
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let value = ui::text(state, "value").to_owned();
            match verb.as_str() {
                "choose" => match kit::typed(payload, "value").strip_prefix("save:") {
                    Some(save) => state["value"] = json!(save),
                    None => return Ok(sdk::unchanged()),
                },
                "forget" => {
                    let count = kit::load::<String>(ctx, STORE, KEY).await?.len();
                    if count == 0 {
                        return Err("No values are saved".into());
                    }
                    let question = format!("Delete {count} saved {}?", if count == 1 { "value" } else { "values" });
                    if !kit::confirm(ctx, &question, "This cannot be undone.", "Delete").await? {
                        return Ok(sdk::unchanged());
                    }
                    kit::edit(ctx, STORE, KEY, |saves: &mut Vec<String>| {
                        saves.clear();
                        Ok(())
                    })
                    .await?;
                    text = "Saved values deleted".into();
                }
                "finish" | "copy" | "undo" | "push" => {
                    let key = if verb == "push" { data.as_str().unwrap_or_default() } else { &verb };
                    let (value, notice) = press(ctx, key, value).await?;
                    state["value"] = json!(value);
                    text = notice;
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    match kit::load::<String>(ctx, STORE, KEY).await {
        Ok(saves) => Ok(kit::notice(grid(state, &saves), &text, true)),
        Err(error) => Ok(kit::problem(View::default(), state, "Your saved values could not be loaded", &error, false)),
    }
}
