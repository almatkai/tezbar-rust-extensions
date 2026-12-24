//! Excalidraw: a private list of canvas links. An exported canvas never changes, so a newer version
//! has a new link, and that link replaces the old one here.
use crate::kit::{self, array, confirm, copy, danger, note, text, typed, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://excalidraw.com";
const STORE: &str = "canvases";

struct Excalidraw;

/// A link to a canvas. Its key is in the part after `#`, so the whole address matters.
fn canvas_link(raw: &str) -> Result<String, Fault> {
    let link = kit::web_url(raw).filter(|link| link.starts_with("https://"));
    let host = |link: &String| url::Url::parse(link).ok()?.host_str().map(str::to_owned);
    link.filter(|link| host(link).is_some_and(|host| host == "excalidraw.com" || host.ends_with(".excalidraw.com")))
        .ok_or_else(|| "Paste a link that starts with https://excalidraw.com".into())
}

/// The title, link and description from the form.
fn entry(payload: &Value) -> Result<Value, Fault> {
    let title = ui::clean_line(typed(payload, "title"), 200);
    let description = ui::bounded(typed(payload, "description"), 2000);
    if title.is_empty() || description.is_empty() {
        return Err("Enter a title and a description".into());
    }
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    Ok(json!({"title": title, "url": canvas_link(typed(payload, "url"))?, "description": description, "dateCreated": today}))
}

/// Adds `canvas`. With `replaces`, it takes the place of the canvas with that title.
fn put(store: &mut Value, canvas: Value, replaces: Option<&str>) -> Result<(), String> {
    let same = |known: &Value, name: &str| text(known, name) == text(&canvas, name);
    for known in store.as_object().into_iter().flatten().map(|(_, known)| known) {
        if replaces.is_none() && same(known, "title") {
            return Err("You already have a canvas with this title. Use \"Update a Saved Canvas\" to change its link.".into());
        }
        if same(known, "url") && replaces != Some(text(known, "title")) {
            return Err(format!("You already saved this link as \"{}\"", text(known, "title")));
        }
    }
    if replaces.is_some_and(|title| store[title].is_null()) {
        return Err("This canvas is no longer saved".into());
    }
    let title = text(&canvas, "title").to_owned();
    store[title] = canvas;
    Ok(())
}

impl App for Excalidraw {
    fn home(&self, command: &str) -> Value {
        json!({"kind": match command {
            "open-saved" => "open",
            "remove-saved" => "remove",
            _ => "import",
        }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if ["open", "remove", "choose"].contains(&text(screen, "kind")) {
            let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved canvases could not be read")?;
            screen["rows"] = store.as_object().into_iter().flatten().map(|(_, canvas)| canvas.clone()).collect();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "import" => {
                let actions = vec![
                    view.submit("Save Canvas", "save", Value::Null),
                    view.action("Update a Saved Canvas", "push", json!({"kind": "choose"})),
                    view.action("Open Excalidraw", "open", SITE),
                ];
                let hint = "A shared Excalidraw link shows the canvas as it was when you made the link. After changes, make a new link and choose \"Update a Saved Canvas\".";
                let fields = vec![
                    kit::describe("", hint),
                    kit::field("TextField", "title", "Title", json!({"placeholder": "Name of the canvas", "required": true})),
                    kit::field("TextField", "url", "Link", json!({"placeholder": "https://excalidraw.com/#json=...", "required": true})),
                    kit::field("TextArea", "description", "Description", json!({"placeholder": "What is on it", "required": true})),
                ];
                ("Import Canvas".into(), kit::form("Import Canvas", fields, actions))
            }
            "update" => {
                let title = text(screen, "title");
                let actions = vec![view.submit("Save Canvas", "update", title)];
                let fields = vec![
                    kit::describe("Canvas", title),
                    kit::field("TextField", "url", "New Link", json!({"placeholder": "https://excalidraw.com/#json=...", "required": true})),
                    kit::field("TextArea", "description", "Description", json!({"required": true, "defaultValue": text(screen, "description")})),
                ];
                ("Update Canvas".into(), kit::form("Update Canvas", fields, actions))
            }
            kind => self.draw_list(kind, screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => {
                let canvas = entry(payload)?;
                sdk::update_store(ctx, STORE, move |store| put(store, canvas, None)).await?;
                Ok(After::Swap(json!({"kind": "open"}), "Canvas saved".into()))
            }
            "update" => {
                let title = data.as_str().unwrap_or_default().to_owned();
                let mut payload = payload.clone();
                payload["formValues"]["title"] = data;
                let canvas = entry(&payload)?;
                sdk::update_store(ctx, STORE, move |store| put(store, canvas, Some(&title))).await?;
                Ok(After::Done("Canvas updated".into()))
            }
            "remove" => {
                let title = data.as_str().unwrap_or_default().to_owned();
                if !confirm(ctx, "Remove this canvas?", &format!("\"{title}\" leaves this list. The canvas itself stays online."), "Remove").await? {
                    return Ok(After::Reply(sdk::unchanged()));
                }
                sdk::update_store(ctx, STORE, move |store| {
                    store.as_object_mut().map(|canvases| canvases.remove(&title));
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Canvas removed".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Excalidraw {
    fn draw_list(&self, kind: &str, screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for (index, canvas) in array(&screen["rows"]).iter().enumerate() {
            let (title, link) = (text(canvas, "title"), text(canvas, "url"));
            let update = json!({"kind": "update", "title": title, "description": text(canvas, "description")});
            let mut actions = match kind {
                "remove" => vec![danger(view, "Remove Canvas", "remove", title)],
                "choose" => vec![view.action("Choose Canvas", "push", update.clone())],
                _ => vec![view.action("Open in Browser", "open", link), copy(view, "Copy Link", link, "Link copied"), view.action("Update Link", "push", update)],
            };
            if kind == "open" {
                actions.push(danger(view, "Remove Canvas", "remove", title));
            }
            let mut item = kit::row(&format!("c{index}"), title, "", vec![note(if kind == "open" { "" } else { text(canvas, "dateCreated") })], actions);
            if kind == "open" {
                let facts = [("Saved", text(canvas, "dateCreated")), ("Link", link), ("Description", text(canvas, "description"))];
                kit::aside(&mut item, "", &facts.map(|(name, value)| (name, value.to_owned())));
            }
            rows.push(item);
        }
        let detail = kind == "open" && !rows.is_empty();
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Saved Canvases", "Run Import Canvas to save a link.", &[]));
        }
        let title = match kind {
            "remove" => "Remove Canvas",
            "choose" => "Choose a Canvas",
            _ => "Open Canvas",
        };
        (title.into(), kit::list(rows, json!({"searchBarPlaceholder": "Search canvases", "isShowingDetail": detail})))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if (command, op) == ("open", "extension:run-command") {
        ui::open_url(ctx, SITE).await?;
        return Ok(sdk::no_view("Opened Excalidraw"));
    }
    kit::serve(&Excalidraw, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_canvas_links_are_accepted_and_keep_their_key() {
        assert_eq!(canvas_link(" https://excalidraw.com/#json=a,b ").unwrap(), "https://excalidraw.com/#json=a,b");
        assert!(canvas_link("https://link.excalidraw.com/l/1").is_ok());
        for bad in ["", "http://excalidraw.com/#json=a", "https://example.com/excalidraw.com", "https://notexcalidraw.com/", "excalidraw.com", "🙂"] {
            assert!(canvas_link(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn titles_and_links_stay_unique() {
        let canvas = |title: &str, url: &str| json!({"title": title, "url": url});
        let mut store = json!({});
        put(&mut store, canvas("A", "u1"), None).unwrap();
        put(&mut store, canvas("Б", "u2"), None).unwrap();
        assert!(put(&mut store, canvas("A", "u3"), None).unwrap_err().contains("title"));
        assert!(put(&mut store, canvas("C", "u1"), None).unwrap_err().contains("\"A\""));
        assert!(put(&mut store, canvas("A", "u2"), Some("A")).unwrap_err().contains("\"Б\""));
        assert!(put(&mut store, canvas("Gone", "u9"), Some("Gone")).is_err());
        put(&mut store, canvas("A", "u4"), Some("A")).unwrap();
        assert_eq!(store, json!({"A": {"title": "A", "url": "u4"}, "Б": {"title": "Б", "url": "u2"}}));
    }
}
