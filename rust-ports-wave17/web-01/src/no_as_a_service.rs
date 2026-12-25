//! A creative reason to say no, from the public No-as-a-Service.
use crate::kit::{self, After, App, Fault, Page};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, text, View},
    web::Request,
};

const API: &str = "https://naas.isalman.dev/no";
const ANOTHER: &str = "Get Another No";

async fn reason() -> Result<String, Fault> {
    let answer = kit::judge(kit::read(|| Request::get(API)).await?, "No as a Service")?;
    let reason = ui::clean_line(text(&answer, "reason"), 2000);
    if reason.is_empty() { Err("No as a Service sent an answer without a reason. Try again.".into()) } else { Ok(reason) }
}

struct No;

impl App for No {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match reason().await {
            Ok(reason) => *screen = json!({"reason": reason}),
            Err(fault) => screen["trouble"] = json!(String::from(fault)),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let reason = text(screen, "reason");
        if reason.is_empty() {
            let trouble = ui::escape_markdown(text(screen, "trouble"));
            let ids = vec![view.action(ANOTHER, "refresh", Value::Null)];
            return Page::new("Random No", kit::detail(&format!("## Could not fetch a reason\n\n{trouble}\n\nPress Enter to try again."), vec![], ids));
        }
        let mut ids = vec![view.action("Copy Reason", "copy", reason), view.action("Paste Reason", "paste", reason)];
        ids.push(view.action(ANOTHER, "another", Value::Null));
        kit::shortcut(view, "r");
        Page::new("Random No", kit::detail(&format!("## {}", ui::escape_markdown(reason)), vec![], ids))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        // A failure leaves the reason on screen where it is.
        let reason = reason().await?;
        *screen = json!({"reason": reason});
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&No, ctx, op, payload, state).await
}
