//! The stickers of a Holopin user as a grid, and the picture of their board.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

/// holopin.io itself only sends on to this host.
const API: &str = "https://www.holopin.io/api/stickers";

struct Holopin {
    user: String,
    board: bool,
}

/// What the grid and the details need of a sticker.
fn sticker(raw: &Value) -> Option<Value> {
    let (name, id) = (ui::clean_line(text(raw, "name"), 300), kit::id(&raw["id"]));
    let organization = &raw["organization"];
    let badge = kit::id(&raw["UserSticker"][0]["id"]);
    (!name.is_empty() && !id.is_empty()).then(|| {
        json!({
            "id": id, "name": name, "about": ui::bounded(text(raw, "description"), 20_000),
            "image": web::safe_link(text(raw, "image")),
            "organization": ui::clean_line(text(organization, "name"), 300),
            "handle": ui::clean_line(text(organization, "username"), 200),
            "badge": if badge.is_empty() { String::new() } else { format!("https://holopin.io/userbadge/{}", sdk::encode_component(&badge)) },
        })
    })
}

/// A picture in Markdown. Nothing in the address can end it early.
fn picture(label: &str, url: &str) -> String {
    let url = url.replace('(', "%28").replace(')', "%29");
    format!("![{}]({url})", ui::escape_markdown(label))
}

impl Holopin {
    fn grid(&self, screen: &Value, view: &mut View) -> Page {
        let all = kit::array(&screen["rows"]);
        let (rows, hidden) = kit::window(screen, all.iter(), |row| format!("{} {}", text(row, "name"), text(row, "organization")));
        let mut children = vec![];
        for row in rows {
            let mut actions = vec![view.action("Show Detail", "push", json!({"kind": "sticker", "sticker": row}))];
            kit::link(view, &mut actions, "Open in Browser", text(row, "badge"));
            actions.push(view.action("Reload", "refresh", Value::Null));
            let mut props = json!({"id": row["id"], "title": row["name"], "subtitle": row["organization"], "actionIds": actions});
            if row["image"].is_string() {
                props["content"] = json!({"value": {"source": row["image"]}, "tooltip": row["name"]});
            }
            children.push(ui::node("Grid.Item", props, vec![]));
        }
        if children.is_empty() {
            let reload = view.action("Reload", "refresh", Value::Null);
            children.push(ui::empty("Grid.EmptyView", "No Results", "No sticker or organization has this name.", &[reload]));
        }
        let props = json!({"columns": 5, "inset": "small", "__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Search stickers", "pagination": {"hasMore": hidden}});
        Page::new("Show Stickers", ui::node("Grid", props, children))
    }
}

impl App for Holopin {
    fn home(&self, _: &Value) -> Value {
        if self.board { json!({"kind": "board"}) } else { kit::listing("stickers", json!({})) }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "sticker" {
            return Ok(());
        }
        if self.user.is_empty() {
            return Err(Fault::setup("Username Missing", "Enter your Holopin username in the settings.", None));
        }
        let url = kit::address(API, &[("username", &self.user)]);
        let answer = kit::judge(kit::read(|| Request::get(&url)).await?, "Holopin")?;
        if !answer["data"]["stickers"].is_array() {
            return Err(kit::unreadable("Holopin"));
        }
        let rows: Vec<Value> = kit::array(&answer["data"]["stickers"]).iter().take(2000).filter_map(sticker).collect();
        if rows.is_empty() {
            return Err(Fault::setup("No Stickers Found", "You either don't have any stickers or the username is incorrect.", None));
        }
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "board" => {
                let user = sdk::encode_component(&self.user);
                let actions = vec![
                    kit::copy(view, "Copy Board URL", &format!("https://holopin.me/@{user}"), "Copied to Clipboard"),
                    view.action("View Profile in browser", "open", format!("https://holopin.io/@{user}")),
                    kit::refresh(view),
                ];
                let board = picture(&format!("@{}'s Holopin board", self.user), &format!("https://holopin.me/{user}"));
                Page::new("Show Board", kit::detail(&board, vec![], actions))
            }
            "sticker" => {
                let one = &screen["sticker"];
                let name = text(one, "name");
                let image = one["image"].as_str().map(|url| picture(name, url)).unwrap_or_default();
                let markdown = format!("# {}\n\n{}\n\n{image}", ui::escape_markdown(name), ui::escape_markdown(text(one, "about")));
                let mut actions = vec![];
                kit::link(view, &mut actions, "Open in Browser", text(one, "badge"));
                let handle = text(one, "handle");
                let target = if handle.is_empty() { String::new() } else { format!("https://holopin.io/@{}", sdk::encode_component(handle)) };
                Page::new(name, kit::detail(&markdown, vec![kit::linked("Organization", text(one, "organization"), &target)], actions))
            }
            _ => self.grid(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let user = ui::clean_line(text(&payload["preferences"], "username"), 200);
    let app = Holopin { user: user.trim_start_matches('@').to_owned(), board: command == "showBoard" };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stickers_are_read_with_care() {
        let full = json!({"id": 7, "name": "Мост\n🌉", "description": "x", "image": "https://a.example/i(1).png", "organization": {"name": "Org", "username": "org"}, "UserSticker": [{"id": "b/1"}]});
        let one = sticker(&full).unwrap();
        assert_eq!((text(&one, "id"), text(&one, "name"), text(&one, "badge")), ("7", "Мост 🌉", "https://holopin.io/userbadge/b%2F1"));
        let bare = sticker(&json!({"id": "a", "name": "A", "image": "javascript:1", "organization": null, "UserSticker": []})).unwrap();
        assert_eq!((&bare["image"], text(&bare, "badge"), text(&bare, "organization")), (&Value::Null, "", ""));
        assert!(sticker(&json!("x")).is_none() && sticker(&json!({"id": 1})).is_none());
        assert_eq!(picture("a]b", "https://a.example/(1)"), "![a\\]b](https://a.example/%281%29)");
    }
}
