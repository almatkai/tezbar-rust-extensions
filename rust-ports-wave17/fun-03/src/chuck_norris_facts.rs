//! A random fact from api.chucknorris.io, which needs no key.
use crate::kit::{self, text, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

const RANDOM: &str = "https://api.chucknorris.io/jokes/random";

struct Facts<'a>(&'a Value);

/// The address for the category from the settings; "random" stands for all of them.
fn address(category: &str) -> String {
    match category {
        "" | "random" => RANDOM.to_owned(),
        category => format!("{RANDOM}?category={}", sdk::encode_component(category)),
    }
}

impl App for Facts<'_> {
    fn home(&self) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let trouble = |message: &str| Fault::titled("The Fact Could Not Be Loaded", message);
        let reply = Request::get(address(&kit::preference(self.0, "category"))).limit(256 * 1024).send().await.map_err(|error| trouble(&error))?;
        if reply.status == 404 {
            return Err(Fault { setup: true, ..trouble("The service does not know this category. Choose another one in the extension settings.") });
        }
        let fact = reply.success().and_then(|reply| reply.json()).map_err(|error| trouble(&error))?;
        if text(&fact, "value").trim().is_empty() {
            return Err(trouble("The service sent an answer without a fact."));
        }
        kit::set(screen, "fact", fact);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let fact = &screen["fact"];
        let words = kit::quoted(text(fact, "value")).replace('\n', "\n> ");
        let mut markdown = format!("# Chuck Norris Fact\n\n> {words}\n");
        let picture = kit::picture(&fact["icon_url"]);
        if !picture.is_empty() {
            markdown.push_str(&format!("\n![Chuck Norris]({picture})\n"));
        }
        let id = view.action("Refresh", "refresh", Value::Null);
        kit::key(view, &["opt"], "r");
        let rows = vec![
            kit::label("Detail", "Created At", text(fact, "created_at")),
            kit::label("Detail", "Updated At", text(fact, "updated_at")),
            kit::link("Detail", "URL", "Open in Browser", text(fact, "url")),
        ];
        ("Chuck Norris Facts".into(), kit::detail(&markdown, rows, vec![id]))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Facts(payload), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_category_becomes_part_of_the_address() {
        assert_eq!((address(""), address("random")), (RANDOM.into(), RANDOM.into()));
        assert_eq!(address("dev"), format!("{RANDOM}?category=dev"));
        assert_eq!(address("a&b"), format!("{RANDOM}?category=a%26b"));
    }
}
