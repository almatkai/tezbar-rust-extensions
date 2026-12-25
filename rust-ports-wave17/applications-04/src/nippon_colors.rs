//! The traditional Japanese colours of nipponcolors.com.
//!
//! The site answers for one colour at a time. The list with all of them is the data file of the
//! original extension, so that is read from its public repository and kept for three months.
use crate::{cache, kit::{self, array, text, After, App, Fault, View, Why}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const LIST: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/nippon-colors/assets/nipponColors.json";

struct Colors;

/// Names and codes as `[name, code]`; entries that are no colour are left out.
fn parse(raw: &Value) -> Vec<Value> {
    let name = |item: &Value| Some(text(item, "name").trim().to_owned()).filter(|name| !name.is_empty() && name.len() <= 60 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-' ".contains(&b)));
    let code = |item: &Value| text(item, "colorCode").strip_prefix('#').filter(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).map(|hex| format!("#{}", hex.to_uppercase()));
    array(raw).iter().take(1000).filter_map(|item| Some(json!([name(item)?, code(item)?]))).collect()
}

async fn fetch() -> Result<Value, Fault> {
    let reply = Request::get(LIST).limit(1_000_000).send().await.map_err(|error| Fault::titled("No Colors", error))?;
    let colors = parse(&kit::judge(&reply, "The list of colors")?);
    if colors.is_empty() {
        return Err(Fault::titled("No Colors", "The list of colors has an unexpected form. Try again later."));
    }
    Ok(json!(colors))
}

impl App for Colors {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, _why: Why) -> Result<(), Fault> {
        screen["colors"] = cache::get(ctx, "nippon-colors", 90, fetch()).await?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let tiles = array(&screen["colors"]).iter().map(|color| {
            let (name, code) = (color[0].as_str().unwrap_or_default(), color[1].as_str().unwrap_or_default());
            let actions = vec![
                view.action("Open in Nippon Colors", "open", format!("https://nipponcolors.com/#{}", name.replace(' ', "%20"))),
                kit::copy(view, "Copy Color Code", code, &format!("{code} copied")),
            ];
            kit::tile(name, name, code, json!({"color": code}), actions)
        });
        let tiles = tiles.collect();
        ("Nippon Colors".into(), ui::node("Grid", json!({"columns": 5, "searchBarPlaceholder": "Search colors"}), tiles))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Colors, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_colors_are_taken() {
        let raw = json!([{"name": "ONE", "colorCode": "#dc9fb4"}, {"name": "", "colorCode": "#000000"}, {"name": "TWO", "colorCode": "red"}, {"name": "<b>", "colorCode": "#111111"}, 5]);
        assert_eq!(parse(&raw), [json!(["ONE", "#DC9FB4"])]);
        assert!(parse(&json!({"a": 1})).is_empty());
    }
}
