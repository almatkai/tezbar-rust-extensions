//! Shortcuts to the pages of monkeytype.com.
use crate::kit::{self, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const PAGES: [(&str, &str, &str, &str); 5] = [
    ("Start Typing", "Take a typing test", "", "⌨"),
    ("Account", "Your results and progress", "account", "raycast-person"),
    ("Leaderboards", "The fastest typists", "leaderboards", "🏆"),
    ("Settings", "Theme, sound and test behaviour", "settings", "raycast-gear"),
    ("About", "How Monkeytype works", "about", "raycast-document"),
];

struct Monkeytype;

impl App for Monkeytype {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, _: &Value, view: &mut View) -> Page {
        let rows = PAGES
            .iter()
            .map(|(title, subtitle, path, icon)| {
                let url = format!("https://monkeytype.com/{path}");
                let actions = vec![view.action("Open in Browser", "open", url.as_str()), kit::copy(view, "Copy Link", &url, "Link Copied")];
                Row { id: title, title, subtitle, icon: json!(icon), actions, ..Row::default() }.build()
            })
            .collect();
        Page::new("Monkeytype", kit::list(rows, json!({"searchBarPlaceholder": "Search pages"})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Monkeytype, ctx, op, payload, state).await
}
