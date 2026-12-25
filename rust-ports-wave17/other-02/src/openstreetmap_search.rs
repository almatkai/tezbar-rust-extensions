//! Opens searches and directions on openstreetmap.org. Nothing is asked from its servers here.
use crate::kit::{self, text, After, App, Fault, View};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MODES: [(&str, &str); 6] = [
    ("fossgis_osrm_car", "🚗 Car (OSRM)"),
    ("graphhopper_car", "🚗 Car (GraphHopper)"),
    ("fossgis_osrm_foot", "🚶 Walk (OSRM)"),
    ("graphhopper_foot", "🚶 Walk (GraphHopper)"),
    ("fossgis_osrm_bike", "🚲 Bike (OSRM)"),
    ("graphhopper_bicycle", "🚲 Bike (GraphHopper)"),
];

struct Travel;

fn directions(from: &str, to: &str, mode: &str) -> String {
    let [from, to, mode] = [from, to, mode].map(|part| sdk::encode_component(part.trim()));
    format!("https://www.openstreetmap.org/directions?from={from}&to={to}&engine={mode}")
}

fn search(query: &str) -> String {
    format!("https://www.openstreetmap.org/?query={}", sdk::encode_component(query.trim()))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "search" {
        return kit::serve(&Travel, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let query = ui::clean_line(text(&payload["argumentValues"], "query"), 1000);
    if query.is_empty() {
        return Err("Enter a place or a category to search for".into());
    }
    ui::open_url(ctx, &search(&query)).await?;
    Ok(sdk::no_view("Opened in the browser"))
}

/// The text selected in the program underneath, or else the text on the clipboard.
async fn start_text(ctx: &ExtensionContext) -> String {
    // The launcher has the focus, so it goes away for a moment. A refusal means no selection.
    let mut found = String::new();
    if ctx.host("host.window.visibility", json!({"visible": false})).await.is_ok() {
        tokio::time::sleep(Duration::from_millis(120)).await;
        if let Ok(reply) = ctx.host("host.selection.read", json!({"kind": "text"})).await {
            found = ui::clean_line(reply.as_str().unwrap_or(text(&reply, "text")), 500);
        }
        let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
    }
    if found.is_empty() {
        found = ui::clean_line(&kit::clipboard(ctx).await.unwrap_or_default(), 500);
    }
    found
}

impl App for Travel {
    fn home(&self, command: &str) -> Value {
        json!({"kind": command, "origin": "home"})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let home = kit::setting(payload, "homeAddress").ok_or_else(|| Fault::setup("Home Address Missing", "Enter your home address in the settings, as you would write it in OpenStreetMap."))?;
        screen["home"] = json!(home);
        // The default of the setting is not one of its choices.
        let mode = text(&payload["preferences"], "preferredMode");
        screen["mode"] = json!(if MODES.iter().any(|(known, _)| *known == mode) { mode } else { MODES[0].0 });
        screen["text"] = json!(start_text(ctx).await);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let address = |id, title, value: &str| kit::field("TextField", id, title, json!(value), json!({"placeholder": "Name or address"}));
        let to_home = text(screen, "kind") == "travel-home";
        let mut children = vec![address("destination", "Destination", text(screen, if to_home { "home" } else { "text" }))];
        children.push(ui::node("Form.Separator", json!({}), vec![]));
        if to_home {
            let mut origin = address("originAddress", "Origin Address", text(screen, "text"));
            origin["props"]["autoFocus"] = json!(true);
            children.push(origin);
        } else {
            let mut origin = kit::dropdown("origin", "Origin", "home", [("home", "🏠 Home"), ("custom", "✏️ Custom Address")].into_iter());
            origin["props"]["actionId"] = json!(kit::live(view, "origin"));
            children.push(origin);
            if screen["origin"] == "custom" {
                children.push(address("originAddress", "Origin Address", ""));
            }
        }
        children.push(kit::dropdown("travelmode", "Travel Mode", text(screen, "mode"), MODES.into_iter()));
        let actions = vec![view.submit("Open in Browser", "directions", "open"), view.submit("Copy Link", "directions", "copy")];
        (if to_home { "Travel Home" } else { "Travel To" }.into(), kit::form(children, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        if verb == "origin" {
            screen["origin"] = json!(text(values, "value"));
            return Ok(After::Redraw);
        }
        let from_home = text(screen, "kind") == "travel-to" && text(values, "origin") != "custom";
        let from = if from_home { text(screen, "home") } else { text(values, "originAddress") };
        let to = text(values, "destination");
        if from.trim().is_empty() || to.trim().is_empty() {
            return Err(Fault::titled("Address Missing", "Enter where the way starts and where it ends"));
        }
        let mode = MODES.iter().map(|(mode, _)| *mode).find(|mode| *mode == text(values, "travelmode")).unwrap_or(MODES[0].0);
        let url = directions(from, to, mode);
        if data == "copy" {
            kit::copy_text(ctx, &url).await?;
            return Ok(After::Left("Link Copied".into()));
        }
        ui::open_url(ctx, &url).await?;
        Ok(After::Left("Opened in the browser".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_survive_in_links() {
        assert_eq!(
            directions(" Café & Bar #1 ", "Алматы", "graphhopper_car"),
            "https://www.openstreetmap.org/directions?from=Caf%C3%A9%20%26%20Bar%20%231&to=%D0%90%D0%BB%D0%BC%D0%B0%D1%82%D1%8B&engine=graphhopper_car"
        );
        assert_eq!(search("a+b?👋"), "https://www.openstreetmap.org/?query=a%2Bb%3F%F0%9F%91%8B");
    }
}
