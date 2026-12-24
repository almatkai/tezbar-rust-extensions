//! Whimsical: explains that the diagrams of this extension are a tool of Raycast AI.
use crate::kit::{self, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const TEXT: &str = "# Diagrams need Raycast AI

This extension is one tool for the chat of Raycast AI: you describe an idea there, and Whimsical draws a flowchart, a mind map or a sequence diagram of it. Tezbar has no Raycast AI, so it cannot make these diagrams here.

You can still draw them on the Whimsical website, which has an AI of its own.";

struct Whimsical;

impl App for Whimsical {
    fn home(&self, _command: &str) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, _: &Value, view: &mut View) -> (String, Value) {
        let actions = vec![view.action("Open Whimsical AI", "open", "https://whimsical.com/ai"), view.action("Open Whimsical", "open", "https://whimsical.com")];
        ("About Whimsical AI Tools".into(), kit::page(TEXT, actions))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Whimsical, ctx, command, op, payload, state).await
}
