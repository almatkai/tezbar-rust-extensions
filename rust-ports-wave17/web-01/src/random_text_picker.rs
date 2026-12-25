//! A list of texts typed into the search field, and a random winner from it.
//!
//! The list lives as long as the window, as in the original.
use crate::{
    kit::{self, After, App, Fault, Page, Row},
    random,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text, View};

const MOST: usize = 1000;

fn items(screen: &Value) -> Vec<String> {
    kit::array(&screen["items"]).iter().filter_map(|item| item.as_str().map(str::to_owned)).collect()
}

/// The order JavaScript sorts text in: by its UTF-16 code units.
fn sort(items: &mut [String]) {
    items.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

struct Picker;

impl App for Picker {
    fn home(&self, _payload: &Value) -> Value {
        json!({"server": true, "query": "", "items": []})
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let add = view.action("Add Item to List", "add", Value::Null);
        let mut rows = vec![];
        let items = items(screen);
        if !items.is_empty() {
            let pick = view.action("Randomize!", "pick", Value::Null);
            let shuffle = view.action("Shuffle", "shuffle", Value::Null);
            kit::shortcut(view, "s");
            let sort = view.action("Sort Alphabetically", "sort", Value::Null);
            kit::shortcut(view, "d");
            for (index, item) in items.iter().enumerate() {
                let delete = kit::danger(view, "Delete Item", "delete", json!(item));
                let actions = vec![add.clone(), pick.clone(), shuffle.clone(), sort.clone(), delete];
                rows.push(Row { id: &index.to_string(), title: item, actions, ..Row::default() }.build());
            }
            let clear = kit::danger(view, "Delete All Items", "clear", Value::Null);
            for row in &mut rows {
                if let Some(ids) = row["props"]["actionIds"].as_array_mut() {
                    ids.push(json!(clear));
                }
            }
        } else {
            rows.push(ui::empty("List.EmptyView", "Your List Is Empty", "Type an item above and press Enter to add it.", &[add]));
        }
        Page::new("Random Text Picker", kit::list(rows, kit::searching(text(screen, "query"), "Type and hit enter to add an item to your list")))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let mut items = items(screen);
        let said = match verb {
            "add" => {
                let item = text(screen, "query").to_owned();
                if item.trim().is_empty() {
                    return Ok(After::Redraw);
                }
                if items.len() >= MOST {
                    return Err(Fault::titled("The List Is Full", format!("It holds up to {MOST} items.")));
                }
                items.push(item.clone());
                screen["query"] = json!("");
                format!("Added \"{item}\" to the list")
            }
            "pick" => {
                let winner = items.get(random::below(items.len())?).cloned().unwrap_or_default();
                if !kit::confirm(ctx, &format!("The winner is: {winner}!"), "Remove this from the list?", "Remove").await? {
                    return Ok(After::Said(format!("The winner is: {winner}!")));
                }
                items.retain(|item| *item != winner);
                format!("Removed \"{winner}\" from the list")
            }
            "shuffle" => {
                random::shuffle(&mut items)?;
                "Shuffled the list".into()
            }
            "sort" => {
                sort(&mut items);
                "Sorted the list alphabetically".into()
            }
            "delete" => {
                let gone = data.as_str().unwrap_or_default();
                items.retain(|item| item != gone);
                format!("Deleted \"{gone}\" from the list")
            }
            "clear" => {
                if !kit::confirm(ctx, "Delete all items?", "The list becomes empty.", "Delete All").await? {
                    return Ok(After::Stay);
                }
                items.clear();
                "Deleted all items from the list".into()
            }
            _ => return Ok(After::Redraw),
        };
        screen["items"] = json!(items);
        Ok(After::Said(ui::clean_line(&said, 300)))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Picker, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capitals_come_first_as_in_javascript() {
        let mut items = ["b", "ж", "Z", "a", "\u{ffff}", "🎉", "10", "9"].map(str::to_owned);
        sort(&mut items);
        assert_eq!(items, ["10", "9", "Z", "a", "b", "ж", "🎉", "\u{ffff}"]);
    }
}
