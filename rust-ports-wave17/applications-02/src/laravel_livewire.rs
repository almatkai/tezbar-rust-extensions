//! Laravel Livewire: the pages of its documentation. The list of pages comes from Livewire itself.
use crate::kit::{self, matches, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// The menu of version 3 is a text file in Livewire's repository.
const MENU: &str = "https://raw.githubusercontent.com/livewire/livewire/3.x/docs/__nav.md";
const NEW_SITE: &str = "https://livewire.laravel.com";
const OLD_SITE: &str = "https://laravel-livewire.com";
const STORE: &str = "pages";
/// The menu changes a few times a year.
const FRESH: i64 = 24 * 60 * 60;

struct Docs;

fn page(section: &str, title: &str, path: &str, version: &str) -> Option<Value> {
    let own = path.strip_prefix("/docs/")?.strip_prefix(version)?.strip_prefix('/')?;
    let good = !own.is_empty() && own.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '#'));
    let site = if version == "3.x" { NEW_SITE } else { OLD_SITE };
    let title = ui::clean_line(title, 200);
    (good && !title.is_empty()).then(|| json!({"section": ui::clean_line(section, 200), "title": title, "url": format!("{site}{path}")}))
}

/// Lines like `Features:` and, indented, `Volt: { uri: /docs/3.x/volt, file: /volt.md }`.
fn from_menu(menu: &str, version: &str) -> Vec<Value> {
    let (mut section, mut pages) = (String::new(), vec![]);
    for line in menu.lines() {
        if let Some((title, rest)) = line.split_once(": {") {
            let path = rest.split_once("uri:").map(|(_, rest)| rest.trim_start()).unwrap_or_default();
            let path = path.split([',', ' ', '}']).next().unwrap_or_default();
            pages.extend(page(&section, title, path, version));
        } else if let Some(title) = line.strip_suffix(':').filter(|t| !t.starts_with(char::is_whitespace)) {
            section = title.to_owned();
        }
    }
    pages
}

fn plain(html: &str) -> String {
    let mut inside = false;
    let kept: String = html
        .chars()
        .filter(|c| {
            inside = match c {
                '<' => true,
                '>' if inside => {
                    inside = false;
                    return false;
                }
                _ => inside,
            };
            !inside
        })
        .collect();
    [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#039;", "'"), ("&amp;", "&")].iter().fold(kept, |text, (from, to)| text.replace(from, to))
}

/// The side menu of the older site: `<p ... nav-menu__item>` is a heading, `<a ... nav-menu__item>` a page.
fn from_html(html: &str, version: &str) -> Vec<Value> {
    let (mut section, mut pages) = ("Getting Started".to_owned(), Vec::<Value>::new());
    for part in html.split('<') {
        let Some((tag, body)) = part.split_once('>') else { continue };
        if !tag.contains("nav-menu__item") {
            continue;
        }
        if tag.starts_with("p ") {
            section = plain(body);
        } else if tag.starts_with("a ") {
            let path = tag.split_once("href=\"").and_then(|(_, rest)| rest.split_once('"')).map(|(path, _)| path).unwrap_or_default();
            let path = path.strip_prefix(OLD_SITE).unwrap_or(path);
            // The menu is in the page twice, for wide and for narrow windows.
            if let Some(found) = page(&section, &plain(body), path, version).filter(|p| pages.iter().all(|known| known["url"] != p["url"])) {
                pages.push(found);
            }
        }
    }
    pages
}

async fn fetch(version: &str) -> Result<Vec<Value>, Fault> {
    let url = if version == "3.x" { MENU.to_owned() } else { format!("{OLD_SITE}/docs/{version}/quickstart") };
    let reply = kit::read(|| web::Request::get(url.as_str()).follow()).await?;
    if !reply.ok() {
        return Err(kit::refused(reply.status, "The Livewire site"));
    }
    let body = reply.text();
    let pages = if version == "3.x" { from_menu(&body, version) } else { from_html(&body, version) };
    if pages.is_empty() {
        return Err(Fault::titled("No Pages Found", "The Livewire site answered, but its list of pages could not be read. Try again later."));
    }
    Ok(pages)
}

impl App for Docs {
    fn home(&self, payload: &Value) -> Value {
        let version = kit::text(&payload["preferences"], "livewireVersion");
        let version = if ["1.x", "2.x", "3.x"].contains(&version) { version } else { "2.x" };
        json!({"version": version, "server": true, "query": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        // A new query searches the pages already here.
        let again = screen["again"].take() == true;
        if !screen["pages"].is_null() && !again {
            return Ok(());
        }
        let version = kit::text(screen, "version").to_owned();
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default()[&version].clone();
        let now = chrono::Utc::now().timestamp();
        let age = now.saturating_sub(saved["at"].as_i64().unwrap_or(0));
        let known = !kit::array(&saved["pages"]).is_empty();
        if known && !again && (0..FRESH).contains(&age) {
            screen["pages"] = saved["pages"].clone();
            return Ok(());
        }
        let pages = match fetch(&version).await {
            Ok(pages) => Value::Array(pages),
            // An older list is better than none, unless a new one was asked for.
            Err(_) if known && !again => {
                screen["pages"] = saved["pages"].clone();
                return Ok(());
            }
            Err(fault) => return Err(fault),
        };
        screen["pages"] = pages.clone();
        sdk::update_store(ctx, STORE, move |store| {
            store[&version] = json!({"at": now, "pages": pages});
            Ok(())
        })
        .await?;
        Ok(())
    }

    fn frame(&self, screen: &Value, _: &mut View) -> Value {
        kit::searched(screen, &format!("Search the Livewire {} documentation", kit::text(screen, "version")))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut sections: Vec<(String, Vec<Value>)> = vec![];
        for page in kit::array(&screen["pages"]) {
            let [section, title, url] = ["section", "title", "url"].map(|name| kit::text(page, name));
            if !matches(kit::text(screen, "query"), &[section, title]) {
                continue;
            }
            let actions = vec![view.action("Open in Browser", "open", url), kit::copy(view, "Copy URL", url, "URL Copied"), view.action("Refresh", "again", Value::Null)];
            let row = kit::row(url, title, "", "raycast-document", &[], actions);
            match sections.iter_mut().find(|(name, _)| name == section) {
                Some((_, rows)) => rows.push(row),
                None => sections.push((section.to_owned(), vec![row])),
            }
        }
        let mut children: Vec<Value> = sections.into_iter().map(|(name, rows)| ui::section(&name, rows)).collect();
        if children.is_empty() {
            let ids = [view.action("Refresh", "again", Value::Null)];
            children.push(ui::empty("List.EmptyView", "No Matching Page", "Try other words.", &ids));
        }
        let frame = self.frame(screen, view);
        ("Livewire Documentation".into(), ui::node("List", frame, children))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<kit::After, Fault> {
        if verb == "again" {
            screen["again"] = json!(true);
            return Ok(kit::After::Reload);
        }
        Ok(kit::After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Docs, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_file_gives_sections_and_pages() {
        let menu = "---\nGetting Started:\n    Quickstart: { uri: /docs/3.x/quickstart, file: /quickstart.md }\nHTML Directives:\n    wire:click: { uri: /docs/3.x/wire-click, file: /w.md }\n    Bad: { uri: https://evil.example/, file: x }\n    Other: { uri: /docs/2.x/x }\n---";
        let pages = from_menu(menu, "3.x");
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[1], json!({"section": "HTML Directives", "title": "wire:click", "url": "https://livewire.laravel.com/docs/3.x/wire-click"}));
        assert!(from_menu("<html>", "3.x").is_empty() && from_menu("", "3.x").is_empty());
    }

    #[test]
    fn the_older_site_gives_sections_and_pages() {
        let html = "<a href=\"/docs/2.x/quickstart\"\n class=\"lvl0 nav-menu__item\" >\n Quickstart\n </a>\
            <p class=\"nav-menu__item pt-2\">The &amp; Basics</p><a href=\"/docs/2.x/events\" class=\"nav-menu__item\">Events</a>\
            <a href=\"/docs/2.x/events\" class=\"nav-menu__item\">Events</a><a href=\"javascript:x\" class=\"nav-menu__item\">No</a><a href=\"/docs/2.x/z\">z</a>";
        let pages = from_html(html, "2.x");
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert_eq!((&pages[0]["section"], &pages[0]["title"]), (&json!("Getting Started"), &json!("Quickstart")));
        assert_eq!(pages[1], json!({"section": "The & Basics", "title": "Events", "url": "https://laravel-livewire.com/docs/2.x/events"}));
        assert!(from_html("привет < nav-menu__item", "1.x").is_empty());
    }
}
