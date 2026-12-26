//! Storybook Search: finds the stories of the user's own Storybook and opens them.
use crate::kit::{self, App, Fault, Row, View};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;
use url::Url;

/// An index has one short entry per story; big design systems have some thousands.
const INDEX: usize = 24 * 1024 * 1024;

struct Stories;

/// The address from the settings, with a slash at the end so that files are looked up inside it.
fn base(payload: &Value) -> Result<Url, Fault> {
    let raw = kit::setting(payload, "baseUrl")
        .ok_or_else(|| Fault::setup("Storybook Address Missing", "Enter the address of your Storybook in the extension settings, for example http://localhost:6006."))?;
    let wrong = || Fault::setup("Storybook Address Not Usable", "The address in the extension settings has to start with http:// or https:// and must not contain a password.");
    let mut url = tezbar_port_kit::web::safe_link(raw).and_then(|link| Url::parse(&link).ok()).ok_or_else(wrong)?;
    url.set_query(None);
    url.set_fragment(None);
    // People also paste the address of the page itself.
    let path = url.path().trim_end_matches("index.html").trim_end_matches('/').to_owned();
    url.set_path(&format!("{path}/"));
    Ok(url)
}

/// The entries of `index.json`, or of the older `stories.json`.
fn entries(index: &Value) -> Option<Vec<Value>> {
    let all = index["entries"].as_object().or_else(|| index["stories"].as_object())?;
    let slim = |(key, entry): (&String, &Value)| {
        let id = entry["id"].as_str().unwrap_or(key);
        json!({
            "id": tezbar_port_kit::ui::clean_line(id, 1000), "title": kit::line(&entry["title"]), "name": kit::line(&entry["name"]),
            "path": kit::line(&entry["importPath"]), "docs": entry["type"] == "docs",
        })
    };
    Some(all.iter().filter(|(_, entry)| entry.is_object()).take(20_000).map(slim).collect())
}

/// Keeps the stories whose name fits the user's JavaScript expression.
fn narrow(rows: Vec<Value>, pattern: &str) -> Result<Vec<Value>, Fault> {
    if pattern.is_empty() {
        return Ok(rows);
    }
    let wrong = |error: regress::Error| Fault::setup("Filter Not Valid", format!("The expression in the extension settings has a mistake: {error}"));
    let pattern = regress::Regex::new(pattern).map_err(wrong)?;
    Ok(rows.into_iter().filter(|row| pattern.find(kit::text(row, "name")).is_some()).collect())
}

fn page(base: &str, story: &Value) -> String {
    let kind = if story["docs"] == true { "docs" } else { "story" };
    format!("{base}?path=/{kind}/{}", encode_component(kit::text(story, "id")))
}

impl App for Stories {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"search": "here", "query": ""})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let base = base(payload)?;
        let mut found = None;
        let mut trouble = Fault::from("");
        for file in ["index.json", "stories.json"] {
            // A server that answers unknown addresses with its start page sends no JSON.
            let answer = Request::get(format!("{base}{file}")).allow_http().limit(INDEX).send().await.map_err(Fault::from).and_then(|reply| kit::judge(&reply, "Your Storybook"));
            match answer {
                Ok(index) => found = entries(&index),
                Err(fault) => trouble = fault,
            }
            if found.is_some() {
                break;
            }
        }
        let rows = found.ok_or_else(|| {
            let why = if trouble.message.is_empty() { "It has no list of stories." } else { &trouble.message };
            Fault::setup("Stories Not Found", format!("{base} has to serve index.json or stories.json. {why}"))
        })?;
        let pattern = kit::setting(payload, "nameFilterRegExp").unwrap_or_default().to_owned();
        let work = kit::blocking(move || narrow(rows, &pattern));
        let slow = |_| Fault::setup("Filter Too Slow", "The expression in the extension settings takes too long. Use a simpler one.");
        screen["rows"] = json!(tokio::time::timeout(Duration::from_secs(5), work).await.map_err(slow)??);
        screen["base"] = json!(base.as_str());
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let words = |row: &Value| ["title", "name", "id"].map(|part| kit::text(row, part)).join(" ");
        let (found, more) = kit::visible(screen, kit::array(&screen["rows"]).iter(), words);
        let mut items = vec![];
        for story in found {
            let (id, path) = (kit::text(story, "id"), kit::text(story, "path"));
            let mut actions = vec![kit::open(view, "Open in Storybook", &page(kit::text(screen, "base"), story))];
            if !path.is_empty() {
                actions.push(kit::copy(view, "Copy Import Path", path, "Import path copied"));
            }
            actions.push(kit::refresh(view));
            let title = format!("{} - {}", kit::text(story, "title"), kit::text(story, "name"));
            items.push(Row { id, title: &title, icon: kit::icon("◧", "#ff4785"), actions, ..Row::default() }.build());
        }
        if items.is_empty() {
            let refresh = kit::refresh(view);
            let settings = view.action("Open Settings", "settings", Value::Null);
            items.push(kit::nothing("No Stories Found", "No story fits the text and the filter in the extension settings.", &[refresh, settings]));
        }
        ("Storybook".into(), kit::list(items, kit::props(screen, "Search components", more)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Stories, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses_are_completed() {
        let read = |raw: &str| base(&json!({"preferences": {"baseUrl": raw}})).map(String::from);
        assert_eq!(read("http://localhost:6006").unwrap(), "http://localhost:6006/");
        assert_eq!(read("https://e.org/book/index.html?path=/story/a#b").unwrap(), "https://e.org/book/");
        for bad in ["", "localhost", "file:///srv/book", "https://a:b@e.org"] {
            assert!(read(bad).unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn both_kinds_of_index_are_read() {
        let story = json!({"a--b": {"title": "Кнопка", "name": "B", "importPath": "./a.ts"}, "x": 5});
        for key in ["entries", "stories"] {
            let rows = entries(&json!({key: story})).unwrap();
            assert_eq!((rows.len(), &rows[0]["id"], &rows[0]["title"]), (1, &json!("a--b"), &json!("Кнопка")));
        }
        assert!(entries(&json!([])).is_none() && entries(&json!({"entries": []})).is_none());
    }

    #[test]
    fn the_filter_is_a_javascript_expression() {
        let rows = || vec![json!({"name": "Docs"}), json!({"name": "My Docs"}), json!({"name": "Default"})];
        assert_eq!(narrow(rows(), "^Docs$").unwrap().len(), 1);
        assert_eq!(narrow(rows(), "^(?!Default)").unwrap().len(), 2);
        assert_eq!(narrow(rows(), "").unwrap().len(), 3);
        assert!(narrow(rows(), "(").unwrap_err().settings);
    }

    #[test]
    fn documentation_pages_have_their_own_address() {
        assert_eq!(page("https://e.org/", &json!({"id": "a--b"})), "https://e.org/?path=/story/a--b");
        assert_eq!(page("https://e.org/", &json!({"id": "a&b", "docs": true})), "https://e.org/?path=/docs/a%26b");
    }
}
