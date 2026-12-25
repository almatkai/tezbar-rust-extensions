//! Ars Technica: the stories of the site's own feed.
use crate::{
    feed,
    kit::{self, After, App, Fault, View},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const FEED: &str = "https://feeds.arstechnica.com/arstechnica/index";

struct Ars;

impl App for Ars {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["stories"] = Value::Array(feed::load("Ars Technica", FEED).await?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for (index, story) in kit::array(&screen["stories"]).iter().enumerate() {
            rows.push(feed::row(view, index, story, kit::icon("document", "orange"), vec![]));
        }
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            rows.push(kit::nothing(screen, "No Stories", "Ars Technica lists no stories at the moment.", &[refresh]));
        }
        ("Ars Technica".into(), kit::collection(screen, rows, json!({"searchBarPlaceholder": "Search stories"})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Ars, ctx, command, op, payload, state).await
}
