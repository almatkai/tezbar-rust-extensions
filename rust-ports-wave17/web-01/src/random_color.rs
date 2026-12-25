//! Random light colours as hexadecimal codes.
use crate::{
    kit::{self, After, App, Fault, Page},
    random,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text, View};

const STORE: &str = "random-color";
/// The original offers the last two in its menu and has not built them.
const KINDS: [(&str, &str); 3] = [("pastel", "Pastel"), ("random", "Random (coming soon)"), ("saturated", "Saturated (coming soon)")];

/// Every channel is between 127 and 253, which gives soft colours.
fn pastel() -> Result<String, String> {
    let channel = || random::below(127).map(|n| n + 127);
    Ok(format!("#{:02x}{:02x}{:02x}", channel()?, channel()?, channel()?))
}

async fn random_color(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let color = pastel()?;
    if text(preferences, "primaryAction") == "paste" {
        kit::paste(ctx, &color).await?;
        return Ok(sdk::no_view(&format!("Pasted {color} to active app!")));
    }
    kit::copy(ctx, &color).await?;
    Ok(sdk::no_view(&format!("Copied {color} to clipboard!")))
}

struct Select;

impl App for Select {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let colors = (0..10).map(|_| pastel()).collect::<Result<Vec<_>, _>>()?;
        screen["colors"] = json!(colors);
        screen["kind"] = sdk::read_store(ctx, STORE).await?["kind"].take();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = KINDS.iter().map(|(value, _)| *value).find(|value| screen["kind"] == *value).unwrap_or(KINDS[0].0);
        let menu = view.dropdown("Select Color Type", kind, "kind", KINDS.into_iter());
        let again = view.action("New Colors", "refresh", Value::Null);
        kit::shortcut(view, "r");
        let items = kit::array(&screen["colors"]).iter().filter_map(Value::as_str).enumerate().map(|(index, color)| {
            let ids = [view.action("Copy to Clipboard", "copy", color), view.action("Paste to Current App", "paste", color), again.clone()];
            ui::node("Grid.Item", json!({"id": index.to_string(), "title": color, "content": {"color": color}, "actionIds": ids}), vec![])
        });
        let items = items.collect();
        Page::new("Pick a Color", ui::node("Grid", json!({"searchBarPlaceholder": "Search for a Color", "searchBarAccessory": menu}), items))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let chosen = payload["formValues"]["value"].as_str().and_then(|v| KINDS.into_iter().find(|(kind, _)| *kind == v));
        let (Some((kind, title)), "kind") = (chosen, verb) else { return Ok(After::Redraw) };
        kit::change(ctx, STORE, move |store| {
            *store = json!({"kind": kind});
            Ok(())
        })
        .await?;
        screen["kind"] = json!(kind);
        // As in the original, only pastel colours exist; the choice is remembered.
        Ok(if kind == KINDS[0].0 { After::Redraw } else { After::Said(format!("{title}: showing pastel colors")) })
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("select-color", _) => kit::serve(&Select, ctx, op, payload, state).await,
        (_, "extension:run-command") => random_color(ctx, &payload["preferences"]).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_light_and_complete() {
        for _ in 0..500 {
            let color = pastel().unwrap();
            assert_eq!(color.len(), 7, "{color}");
            for at in [1, 3, 5] {
                let channel = u8::from_str_radix(&color[at..at + 2], 16).unwrap();
                assert!((127..=253).contains(&channel), "{color}");
            }
        }
    }
}
