//! Advice Slip: one random piece of advice from api.adviceslip.com, which needs no key.
use crate::kit::{self, text, After, App, Fault, Page, View};
use crate::net::Service;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

const ADDRESS: &str = "https://api.adviceslip.com/advice";

async fn fetch(screen: &mut Value) -> Result<(), Fault> {
    let service = Service { name: "Advice Slip", reason: |answer| answer["message"]["text"].as_str().map(str::to_owned), secret: String::new() };
    let answer = service.read(|| Request::get(ADDRESS).limit(200_000)).await?;
    let slip = &answer["slip"];
    let advice = kit::line(text(slip, "advice"));
    if advice.is_empty() {
        return Err(Fault::titled("No Advice", "Advice Slip sent an answer without any advice. Try again."));
    }
    screen["advice"] = json!(advice);
    screen["id"] = json!(kit::id(&slip["id"]));
    Ok(())
}

struct Slip;

impl App for Slip {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        fetch(screen).await
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let new = view.action("New Advice Slip", "new", Value::Null);
        kit::key(view, "r");
        Page::new("Advice Slip", kit::detail(&format!("# {}", kit::prose(text(screen, "advice"))), &[], vec![new]))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "new" {
            return Err(Fault::unknown());
        }
        let before = screen["id"].clone();
        fetch(screen).await?;
        if screen["id"] == before && before != "" {
            return Err(Fault::titled("The Same Advice Again", "Advice Slip gives a new one every two seconds."));
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Slip, ctx, command, op, payload, state).await
}
