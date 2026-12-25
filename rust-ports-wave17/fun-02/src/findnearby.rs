//! Find Nearby: a search for places on Google Maps, near the user or near an address.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const ORIGINS: [(&str, &str); 2] = [("curloc", "📍 Current Location"), ("custom", "✏️ Custom Address")];
const PLACES: [(&str, &str); 4] =
    [("park", "🌳 Park"), ("cafe", "☕ Cafe"), ("japanese restaurant", "🍣 Japanese Restaurant"), ("thai restaurant", "🍜 Thai Restaurant")];

/// The address of the search. Without a place Google Maps looks around the user.
fn search(values: &Value) -> String {
    let place = ui::text(values, "placetype");
    let place = PLACES.iter().find(|(id, _)| *id == place).map_or("cafe", |(id, _)| id);
    let near = if ui::text(values, "origin") == "custom" { ui::clean_line(ui::text(values, "originAddress"), 1000) } else { String::new() };
    let query = if near.is_empty() { place.to_owned() } else { format!("{place} in {near}") };
    shared::address("https://www.google.com/maps/search/", &[("api", "1"), ("query", &query)])
}

fn dropdown(props: Value, options: &[(&str, &str)]) -> Value {
    let options = options.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("Form.Dropdown", props, options.collect())
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let origin = if ui::text(state, "origin") == "custom" { "custom" } else { "curloc" };
    let actions = [view.submit("Open in Browser", "open", Value::Null), view.submit("Copy to Clipboard", "copy", Value::Null)];
    let changed = view.callback("origin", Value::Null);
    let mut fields = vec![dropdown(json!({"id": "origin", "title": "From", "value": origin, "actionId": changed}), &ORIGINS)];
    if origin == "custom" {
        fields.push(ui::node("Form.TextField", json!({"id": "originAddress", "title": "Address", "placeholder": "Name or Address"}), vec![]));
    }
    // Without a value of ours the app keeps what the user has chosen when the form is drawn again.
    fields.push(dropdown(json!({"id": "placetype", "title": "Find", "defaultValue": "cafe"}), &PLACES));
    view.finish(state, "Find Nearby", ui::node("Form", json!({"actionIds": actions}), fields))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"origin": "curloc"});
            Ok(draw(state))
        }
        "extension:invoke-action" => {
            let values = &payload["formValues"];
            let done = match ui::route(state, payload) {
                Some((verb, _)) if verb == "open" => ui::open_url(ctx, &search(values)).await?,
                Some((verb, _)) if verb == "copy" => ui::copy_text(ctx, &search(values), "Copied to Clipboard").await?,
                Some((verb, _)) if verb == "origin" => {
                    *state = json!({"origin": ui::text(values, "value")});
                    return Ok(draw(state));
                }
                _ => return Ok(draw(state)),
            };
            // An older app has no way back to its first screen; the form just stays open there.
            let _ = ctx.pop_to_root(true).await;
            Ok(done)
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_encoded_completely() {
        let of = |origin: &str, address: &str, place: &str| search(&json!({"origin": origin, "originAddress": address, "placetype": place}));
        assert_eq!(of("curloc", "ignored", "park"), "https://www.google.com/maps/search/?api=1&query=park");
        assert_eq!(of("custom", " Main St. 5 & 6 #2 ", "thai restaurant"), "https://www.google.com/maps/search/?api=1&query=thai+restaurant+in+Main+St.+5+%26+6+%232");
        assert_eq!(of("custom", "Алматы", "cafe"), "https://www.google.com/maps/search/?api=1&query=cafe+in+%D0%90%D0%BB%D0%BC%D0%B0%D1%82%D1%8B");
        assert_eq!(of("custom", "  ", "casino&x=1"), "https://www.google.com/maps/search/?api=1&query=cafe");
        assert_eq!(search(&json!(null)), "https://www.google.com/maps/search/?api=1&query=cafe");
        assert!(tezbar_port_kit::web::safe_link(&of("custom", &"ж".repeat(2000), "cafe")).is_some_and(|link| link.len() < 4096));
    }
}
