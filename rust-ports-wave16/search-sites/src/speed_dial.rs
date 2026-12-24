//! Speed Dial: saved meeting rooms.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const STORE: &str = "rooms";

/// The full address of a room. `zoom.us/j/1` gets `https://`.
fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains(char::is_whitespace) {
        return None;
    }
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let link = web::safe_link(&full)?;
    let url = Url::parse(&link).ok()?;
    url.host_str().filter(|host| host.contains('.') || *host == "localhost").map(|_| link.clone())
}

fn service(link: &str) -> &'static str {
    let url = Url::parse(link).ok();
    let host = url.as_ref().and_then(Url::host_str).unwrap_or_default();
    let belongs = |domain: &str| host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'));
    if belongs("zoom.us") || belongs("zoom.com") {
        "Zoom"
    } else if belongs("teams.microsoft.com") || belongs("teams.live.com") {
        "Microsoft Teams"
    } else if belongs("meet.google.com") {
        "Google Meet"
    } else {
        ""
    }
}

fn rooms(store: &Value) -> Vec<Value> {
    kit::list(&store["rooms"]).iter().filter(|room| !ui::text(room, "url").is_empty()).cloned().collect()
}

async fn load(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, STORE).await;
    store.map(|store| rooms(&store)).map_err(|_| "The saved rooms could not be read".into())
}

/// Changes the stored rooms. An error of `change` is for the user.
async fn update<F>(ctx: &ExtensionContext, change: F) -> Result<Value, String>
where
    F: FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static,
{
    let store = sdk::update_store(ctx, STORE, move |store| {
        let mut list = rooms(store);
        change(&mut list)?;
        store["rooms"] = json!(list);
        Ok(())
    });
    store.await.map(|store| json!(rooms(&store)))
}

fn draw_list(state: &mut Value, search: &str) -> Value {
    let mut view = ui::View::default();
    let add = view.action("Add Room", "add", Value::Null);
    let rooms = kit::list(&state["rooms"]);
    let child = if rooms.is_empty() {
        ui::empty("List.EmptyView", "No rooms yet", "Save the link of a meeting room to open it from here", std::slice::from_ref(&add))
    } else {
        let rows = rooms.iter().map(|room| {
            let (name, link) = (ui::text(room, "name"), ui::text(room, "url"));
            let ids = vec![
                view.action("Open Room", "open", link),
                view.action("Copy Link", "copy", link),
                view.action("Edit Room Name", "edit", link),
                kit::danger(&mut view, "Remove Room", "remove", json!({"url": link, "name": name})),
            ];
            let app = service(link);
            let mut row = kit::row(link, if app.is_empty() { "Link" } else { "Video" }, name, "", ids);
            if app.is_empty() {
                row["props"]["subtitle"] = json!(ui::clean_line(link, 200));
            }
            kit::note(&mut row, app);
            row["props"]["keywords"] = json!([app]);
            row
        });
        ui::section("Rooms", rows.collect())
    };
    let props = json!({"searchBarPlaceholder": "Search rooms", "searchText": search, "actionIds": [add]});
    kit::finish(view, state, "Rooms", ui::node("List", props, vec![child]))
}

/// The form for a new room, or for the name of the room `state["editing"]`.
fn draw_form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let editing = kit::list(&state["rooms"]).iter().find(|room| room["url"] == state["editing"]).cloned();
    let hint = "Daily standup";
    let (title, fields, action) = match &editing {
        Some(room) => (
            "Edit Room Name",
            vec![
                kit::text_field("TextField", "name", "Room Name", hint, ui::text(room, "name")),
                kit::describe("Meeting Link", ui::text(room, "url")),
            ],
            view.submit("Save Name", "rename", ui::text(room, "url")),
        ),
        None => (
            "Add Room",
            vec![
                kit::text_field("TextField", "url", "Meeting Link", "https://meet.google.com/...", ""),
                kit::text_field("TextField", "name", "Room Name", hint, ""),
            ],
            view.submit("Add Room", "save", Value::Null),
        ),
    };
    let mut root = kit::form(title, fields, vec![action]);
    if state["home"] == "list" {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    kit::finish(view, state, title, root)
}

fn room_name(payload: &Value) -> Result<String, String> {
    Some(kit::entered(payload, "name")).filter(|name| !name.is_empty()).ok_or("Enter a name for the room".into())
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(reply) = kit::common(ctx, &verb, &data).await {
        return reply;
    }
    let said = match verb.as_str() {
        "save" => {
            let link = address(ui::text(&payload["formValues"], "url"));
            let link = link.ok_or("Enter the web address of the meeting, such as https://zoom.us/j/123")?;
            let name = room_name(payload)?;
            let room = json!({"name": name, "url": link});
            let saved = update(ctx, move |rooms| {
                if let Some(old) = rooms.iter().find(|old| old["url"] == room["url"]) {
                    return Err(format!("This link is saved already as \u{201c}{}\u{201d}", ui::text(old, "name")));
                }
                rooms.push(room);
                Ok(())
            });
            state["rooms"] = saved.await?;
            format!("{name} added")
        }
        "rename" => {
            let name = room_name(payload)?;
            let said = format!("Renamed to {name}");
            let saved = update(ctx, move |rooms| {
                let room = rooms.iter_mut().find(|room| room["url"] == data).ok_or("This room was removed")?;
                room["name"] = json!(name);
                Ok(())
            });
            state["rooms"] = saved.await?;
            said
        }
        "remove" => {
            let name = ui::text(&data, "name");
            let question = format!("Remove \u{201c}{name}\u{201d}?");
            if !kit::confirm(ctx, &question, "The link is deleted from this list only.", "Remove").await? {
                return Ok(sdk::unchanged());
            }
            let link = data["url"].clone();
            state["rooms"] = update(ctx, move |rooms| {
                rooms.retain(|room| room["url"] != link);
                Ok(())
            })
            .await?;
            format!("{name} removed")
        }
        "add" | "edit" => {
            state["editing"] = data;
            state["screen"] = json!("form");
            return Ok(draw_form(state));
        }
        // "back", or an action of an older view.
        _ => {
            if verb.is_empty() && state["screen"] == "form" {
                return Ok(draw_form(state));
            }
            String::new()
        }
    };
    // From here on the list is the first screen, also for "Add Room".
    state["screen"] = json!("list");
    state["home"] = json!("list");
    let reply = draw_list(state, "");
    Ok(if said.is_empty() { reply } else { kit::with_notice(reply, &said, true) })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        kit::RUN if command == "add-room" => {
            *state = json!({"screen": "form", "home": "form"});
            Ok(draw_form(state))
        }
        kit::RUN => {
            *state = json!({"screen": "list", "home": "list", "rooms": load(ctx).await?});
            let wanted = ui::text(&payload["argumentValues"], "room").trim();
            Ok(draw_list(state, wanted))
        }
        kit::ACT => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_completed_and_checked() {
        assert_eq!(address(" zoom.us/j/1?pwd=x ").as_deref(), Some("https://zoom.us/j/1?pwd=x"));
        assert_eq!(address("http://localhost:8080/r").as_deref(), Some("http://localhost:8080/r"));
        for bad in ["", "room", "my room.com", "ftp://a.b/c", "javascript:alert(1.5)", "https://u:p@a.b", "🙂"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn services_are_told_by_their_host() {
        assert_eq!(service("https://us02web.zoom.us/j/1"), "Zoom");
        assert_eq!(service("https://teams.microsoft.com/l/meetup-join/x"), "Microsoft Teams");
        assert_eq!(service("https://meet.google.com/abc"), "Google Meet");
        for other in ["https://notzoom.us/j/1", "https://zoom.us.evil.org/", "https://example.com/zoom.us", "x"] {
            assert_eq!(service(other), "", "{other}");
        }
    }
}
