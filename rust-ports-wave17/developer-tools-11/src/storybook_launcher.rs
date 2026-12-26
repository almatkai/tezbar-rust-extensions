//! Storybook Launcher: a list of published Storybooks, their components and stories. It starts no
//! programs; it reads the `stories.json` of a Storybook and opens stories in the browser.
use crate::kit::{self, entry, line, note, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web;
use url::Url;

const STORE: &str = "storybooks";
const DOCS: &str = "https://storybook.js.org/docs/react/api/main-config-features#buildstoriesjson";
/// The index of a large Storybook takes several megabytes.
const LARGEST: usize = 16 * 1024 * 1024;

struct Storybook;

/// The address without a slash at its end. Other parts could get lost when a path is added.
fn address(raw: &str) -> Option<String> {
    let mut url = Url::parse(&web::safe_link(raw)?).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url.as_str().trim_end_matches('/').to_owned())
}

/// The components with their stories, by name.
fn components(answer: &Value) -> Option<Vec<Value>> {
    let mut found: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for story in answer["stories"].as_object()?.values() {
        // Older versions write no tags; newer ones mark pages of documentation with others.
        if story["tags"].as_array().is_some_and(|tags| !tags.iter().any(|tag| tag == "story")) {
            continue;
        }
        let kind = Some(text(story, "kind")).filter(|kind| !kind.is_empty()).unwrap_or(text(story, "title"));
        let name = line(kind.rsplit('/').next().unwrap_or_default());
        if !name.is_empty() && !text(story, "id").is_empty() {
            found.entry(name).or_default().push(json!({"id": story["id"], "name": story["name"], "kind": kind}));
        }
    }
    Some(found.into_iter().map(|(name, stories)| json!({"name": name, "stories": stories})).collect())
}

async fn fetch(base: &str) -> Result<Vec<Value>, Fault> {
    let help = |fault: Fault| fault.with("About stories.json", "open", DOCS);
    let mut request = web::Request::get(format!("{base}/stories.json")).limit(LARGEST).timeout(20).follow();
    if base.starts_with("http://") {
        request = request.allow_http();
    }
    let reply = request.send().await.map_err(|error| help(Fault::titled("No Connection", format!("The Storybook did not answer. {error}"))))?;
    if reply.status == 404 {
        return Err(help(Fault::titled("No stories.json", "This Storybook does not publish a stories.json. It has to be built with that feature on; Storybook 8 and later no longer make the file.")));
    }
    if !reply.ok() {
        return Err(help(Fault::titled("Request Refused", format!("The Storybook answered with HTTP {}.", reply.status))));
    }
    let answer = reply.json().ok().as_ref().and_then(components);
    answer.ok_or_else(|| help(Fault::titled("Unexpected Answer", "The stories.json of this Storybook could not be read.")))
}

fn books(screen: &Value, view: &mut View) -> Page {
    let (rows, more) = kit::matching(screen, |row| format!("{} {}", text(row, "name"), text(row, "url")));
    let add = json!({"view": "add"});
    let build = |row: &Value| {
        let (name, url) = (text(row, "name"), text(row, "url"));
        let mut actions = vec![view.action("View Components", "push", json!({"view": "components", "local": true, "name": name, "url": url}))];
        actions.push(view.action("Open in Browser", "open", url));
        kit::key(view, "o");
        actions.push(view.action("Add Storybook", "push", add.clone()));
        kit::key(view, "n");
        actions.push(kit::danger(view, "Delete", "delete", row.clone()));
        kit::shortcut(view, &["ctrl"], "x");
        Row { id: text(row, "id"), title: name, subtitle: url, icon: json!({"source": "📕"}), actions, ..Row::default() }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let ids = [view.action("Add Storybook", "push", add.clone())];
    let rows = kit::rows_or(rows, "No Storybooks", "Add a published Storybook to search its components.", &ids);
    Page::new("Storybooks", kit::list(rows, kit::searched("Search Storybooks", screen, more)))
}

fn add(screen: &Value, view: &mut View) -> Page {
    let fields = vec![
        kit::input("name", "Name", screen, "", "Design System"),
        kit::input("url", "URL", screen, "", "https://storybook.example.com"),
        kit::describe("", "The Storybook has to publish a stories.json, which is a build option of Storybook."),
    ];
    let mut ids = vec![view.submit("Add Storybook", "save", Value::Null)];
    ids.push(view.action("About stories.json", "open", DOCS));
    kit::key(view, "l");
    Page::new("Add Storybook", kit::form(fields, ids))
}

fn component_list(screen: &Value, view: &mut View) -> Page {
    let (rows, more) = kit::matching(screen, |row| text(row, "name").to_owned());
    let build = |row: &Value| {
        let name = text(row, "name");
        let stories = kit::array(&row["stories"]);
        let push = json!({"view": "stories", "local": true, "name": name, "url": screen["url"], "rows": stories});
        let actions = vec![view.action("View Stories", "push", push), kit::refresh(view)];
        Row { id: name, title: name, icon: json!({"source": "🧩"}), accessories: vec![note(kit::count(stories.len(), "story"))], actions, ..Row::default() }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let ids = [kit::refresh(view)];
    let rows = kit::rows_or(rows, "No Components", "This Storybook has no stories that match.", &ids);
    Page::new(line(text(screen, "name")), kit::list(rows, kit::searched("Search components", screen, more)))
}

fn story_list(screen: &Value, view: &mut View) -> Page {
    let (rows, more) = kit::matching(screen, |row| format!("{} {}", text(row, "name"), text(row, "kind")));
    let build = |row: &Value| {
        let id = text(row, "id");
        let url = format!("{}/?path=/story/{}", text(screen, "url"), sdk::encode_component(id));
        let actions = vec![view.action("Open Story", "open", url.as_str()), kit::copy(view, "Copy Story URL", &url, "Story URL copied")];
        Row { id, title: text(row, "name"), subtitle: text(row, "kind"), icon: json!({"source": "📄"}), actions, ..Row::default() }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let rows = kit::rows_or(rows, "No Stories", "No story matches.", &[]);
    Page::new(line(text(screen, "name")), kit::list(rows, kit::searched("Search stories", screen, more)))
}

impl App for Storybook {
    fn home(&self, _: &Value) -> Value {
        json!({"view": "books", "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "view") {
            "books" => screen["rows"] = sdk::read_store(ctx, STORE).await?["books"].clone(),
            "components" => screen["rows"] = fetch(text(screen, "url")).await?.into(),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "add" => add(screen, view),
            "components" => component_list(screen, view),
            "stories" => story_list(screen, view),
            _ => books(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => {
                kit::typed(screen, payload, &[]);
                let (name, url) = (line(entry(payload, "name")), address(entry(payload, "url")));
                let mut errors = vec![];
                if name.is_empty() {
                    errors.push(("name".into(), "Enter a name".into()));
                }
                if url.is_none() {
                    errors.push(("url".into(), "Enter a web address that starts with https:// or http://".into()));
                }
                kit::check(screen, errors)?;
                let mut id = [0u8; 8];
                getrandom::fill(&mut id).map_err(|_| "Could not make an id for this Storybook")?;
                let row = json!({"id": format!("{:016x}", u64::from_le_bytes(id)), "name": name, "url": url});
                sdk::update_store(ctx, STORE, move |store| {
                    if !store["books"].is_array() {
                        *store = json!({"books": []});
                    }
                    if let Some(books) = store["books"].as_array_mut() {
                        books.push(row);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Done("Storybook Added".into(), name))
            }
            "delete" => {
                let name = line(text(&data, "name"));
                if !kit::confirm(ctx, &format!("Delete “{name}”?"), "It is only removed from this list. The Storybook itself stays.", "Delete").await? {
                    return Ok(After::Stay);
                }
                let id = data["id"].clone();
                sdk::update_store(ctx, STORE, move |store| {
                    if let Some(books) = store.get_mut("books").and_then(Value::as_array_mut) {
                        books.retain(|book| book["id"] != id);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Storybook Deleted".into(), name))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Storybook, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stories_are_grouped_by_the_last_part_of_their_kind() {
        let answer = json!({"v": 3, "stories": {
            "a-button--big": {"id": "a-button--big", "name": "Big", "kind": "Forms/Button", "tags": ["story"]},
            "a-button--docs": {"id": "a-button--docs", "name": "Docs", "kind": "Forms/Button", "tags": ["docs"]},
            "b-button--old": {"id": "b-button--old", "name": "Old", "title": "Old/Button"},
            "c--x": {"id": "c--x", "name": "Икс", "kind": "Карта", "tags": ["autodocs", "story"]},
            "bad": 7, "worse": {"id": 5, "kind": []},
        }});
        let found = components(&answer).unwrap();
        assert_eq!(found.iter().map(|row| (text(row, "name"), kit::array(&row["stories"]).len())).collect::<Vec<_>>(), [("Button", 2), ("Карта", 1)]);
        for bad in [json!([]), json!({"stories": []}), json!("x"), Value::Null] {
            assert!(components(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn addresses_are_checked() {
        assert_eq!(address("https://a.example/book/?path=x#y").as_deref(), Some("https://a.example/book"));
        assert_eq!(address("http://localhost:6006/").as_deref(), Some("http://localhost:6006"));
        for bad in ["", "a.example", "ftp://a.example", "https://me:pw@a.example", "javascript:1"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn links_can_be_copied() {
        let mut view = View::default();
        let page = story_list(&json!({"local": true, "url": "https://a.example", "rows": [{"id": "x--y", "name": "Y"}]}), &mut view);
        assert_eq!(page.root["children"][0]["props"]["title"], "Y");
        assert!(view.routes.values().any(|route| route["data"]["text"] == "https://a.example/?path=/story/x--y"));
    }
}
