//! Hugging Face: finds models and datasets, with a history of searches and favorites.
use crate::kit::{self, array, copy, danger, icon, note, refresh, show, stamp, text, words, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://huggingface.co";
const MOST: usize = 100;
const FAVORITES: usize = 500;

struct HuggingFace {
    datasets: bool,
    preferences: Value,
}

/// A count from the settings, or the default if it is none.
fn count(preferences: &Value, name: &str, most: usize) -> usize {
    text(preferences, name).trim().parse().ok().filter(|n| *n > 0).unwrap_or(30).min(most)
}

/// `owner/name` with each part encoded. Dots alone would lead elsewhere.
fn path(id: &str) -> Result<String, Fault> {
    let parts: Result<Vec<String>, Fault> = id.split('/').map(kit::part).collect();
    let parts = parts?;
    if parts.len() > 2 { Err("This name has too many parts".into()) } else { Ok(parts.join("/")) }
}

/// A readme starts with a block of settings that is not meant for reading.
fn body(readme: &str) -> &str {
    let readme = readme.trim_start_matches('\u{feff}');
    let Some(rest) = readme.strip_prefix("---").filter(|r| r.starts_with(['\n', '\r'])) else { return readme };
    let mut from = 0;
    for line in rest.split_inclusive('\n') {
        from += line.len();
        if line.trim_end() == "---" {
            return rest.get(from..).unwrap_or_default().trim_start();
        }
    }
    readme
}

/// `12345` as `12.3k`.
fn compact(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_949 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// What a row and a favorite keep of an entry.
fn needed(entry: &Value) -> Value {
    let tags: Vec<&Value> = array(&entry["tags"]).iter().take(12).collect();
    json!({"id": entry["id"], "task": entry["pipeline_tag"], "downloads": entry["downloads"], "likes": entry["likes"], "changed": entry["lastModified"], "tags": tags})
}

/// Puts `term` first and keeps at most `most` different ones. What was typed on the way to it goes.
fn remember(terms: &[Value], term: &str, most: usize) -> Vec<Value> {
    let lower = term.to_lowercase();
    let mut out = vec![json!(term)];
    out.extend(terms.iter().filter(|t| t.as_str().is_some_and(|old| old.to_lowercase() != lower)).cloned());
    // A search follows every pause in typing: "lla", then "llama".
    if out.get(1).and_then(Value::as_str).is_some_and(|last| lower.starts_with(&last.to_lowercase())) {
        out.remove(1);
    }
    out.truncate(most);
    out
}

impl HuggingFace {
    fn noun(&self) -> (&'static str, &'static str) {
        if self.datasets { ("datasets", "Datasets") } else { ("models", "Models") }
    }

    /// The page of an entry. Datasets live in a folder of their own.
    fn page(&self, id: &str) -> Result<String, Fault> {
        Ok(format!("{SITE}/{}{}", if self.datasets { "datasets/" } else { "" }, path(id)?))
    }

    fn store(&self, what: &str) -> String {
        format!("{what}-{}", self.noun().0)
    }

    async fn saved(&self, ctx: &ExtensionContext, what: &str) -> Result<Value, Fault> {
        Ok(sdk::read_store(ctx, &self.store(what)).await?["list"].take())
    }

    async fn change(&self, ctx: &ExtensionContext, what: &str, change: impl FnOnce(&[Value]) -> Vec<Value> + Send + 'static) -> Result<(), Fault> {
        let store = self.store(what);
        sdk::update_store(ctx, &store, move |saved| {
            *saved = json!({"list": change(array(&saved["list"]))});
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn search(&self, query: &str) -> Result<Vec<Value>, Fault> {
        let most = count(&self.preferences, "modelsResultsCount", MOST);
        let address = format!("{SITE}/api/{}?full=true&limit={most}&search={}", self.noun().0, enc(query));
        let reply = kit::read(|| web::Request::get(address.as_str()).follow()).await?.success()?;
        Ok(reply.json()?.as_array().ok_or("Hugging Face answered without a list")?.iter().map(needed).collect())
    }

    fn row(&self, entry: &Value, favorite: bool, among_favorites: bool, view: &mut View) -> Option<Value> {
        let id = text(entry, "id");
        let page = self.page(id).ok()?;
        let mut actions = vec![
            view.action("Open Page", "visit", json!({"url": page, "id": id})),
            view.action("Open Files", "visit", json!({"url": format!("{page}/tree/main"), "id": id})),
            view.action("View Readme", "push", json!({"name": "readme", "id": id})),
            copy(view, "Copy Name", id, "Name copied"),
        ];
        if favorite {
            actions.push(view.action("Remove from Favorites", "unstar", id));
        } else {
            actions.push(view.action("Add to Favorites", "star", entry.clone()));
        }
        if among_favorites {
            actions.push(danger(view, "Remove All Favorites", "unstar-all", Value::Null));
        } else {
            actions.push(view.action("Show Favorites", "push", json!({"name": "favorites"})));
            actions.push(refresh(view));
        }
        let changed = stamp(text(entry, "changed"));
        let accessories = vec![
            note(if favorite && !among_favorites { "★" } else { "" }),
            note(entry["likes"].as_u64().map(|n| format!("{} likes", compact(n))).unwrap_or_default()),
            note(entry["downloads"].as_u64().map(|n| format!("{} downloads", compact(n))).unwrap_or_default()),
            note(changed),
        ];
        let keywords = array(&entry["tags"]).iter().map(show).collect();
        let subtitle = words(text(entry, "task"));
        Some(Row { id, title: id, subtitle: &subtitle, icon: icon("box", "yellow"), accessories, keywords, actions }.build())
    }

    fn draw_history(&self, screen: &Value, view: &mut View) -> Page {
        let (noun, title) = self.noun();
        let window = kit::window(&Value::Null, array(&screen["history"]), |_| String::new());
        let favorites = view.action("Show Favorites", "push", json!({"name": "favorites"}));
        let mut rows = vec![];
        for term in window.rows.iter().filter_map(|t| t.as_str()) {
            let actions = vec![
                view.action("Search Again", "again", term),
                favorites.clone(),
                view.action("Remove from History", "forget", term),
                danger(view, "Clear History", "forget-all", Value::Null),
            ];
            rows.push(Row { id: term, title: term, icon: icon("clock", "secondarytext"), actions, ..Row::default() }.build());
        }
        let children = if rows.is_empty() {
            vec![window.nothing(&format!("Search {title}"), &format!("Type a name to find {noun} on Hugging Face."), &[favorites])]
        } else {
            vec![kit::section("History", rows.len(), rows)]
        };
        Page::new(format!("Hugging Face {title}"), window.list(&format!("Search {noun}"), children, json!({"searchText": ""})))
    }

    fn draw_results(&self, screen: &Value, view: &mut View) -> Page {
        let (noun, title) = self.noun();
        let query = text(screen, "query");
        let web = format!("{SITE}/{noun}?sort=trending&search={}", enc(query));
        let favorites: Vec<&str> = array(&screen["favorites"]).iter().map(|f| text(f, "id")).collect();
        // The service has searched already.
        let window = kit::window(&Value::Null, array(&screen["rows"]), |_| String::new());
        let rows: Vec<Value> = window.rows.iter().filter_map(|e| self.row(e, favorites.contains(&text(e, "id")), false, view)).collect();
        let open = view.action("Open Search at Hugging Face", "open", web);
        let mut children = vec![];
        if rows.is_empty() {
            children.push(ui::empty("List.EmptyView", &format!("No {title}"), "Hugging Face found nothing for this search.", &[open, refresh(view)]));
        } else {
            if self.preferences["showLinkToSearchResultsInListView"] != false {
                let title = format!("Search for \"{query}\" at huggingface.co");
                children.push(Row { id: "search-page", title: &title, icon: icon("magnifying-glass", "yellow"), actions: vec![open], ..Row::default() }.build());
            }
            children.push(kit::section("Results", rows.len(), rows));
        }
        Page::new(format!("Hugging Face {title}"), window.list(&format!("Search {noun}"), children, json!({"searchText": query})))
    }

    fn draw_favorites(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["favorites"]), |f| format!("{} {}", text(f, "id"), text(f, "task")));
        let mut rows: Vec<Value> = window.rows.iter().filter_map(|f| self.row(f, true, true, view)).collect();
        if rows.is_empty() {
            rows.push(window.nothing("No Favorites", &format!("Add {} from the search results.", self.noun().0), &[]));
        }
        Page::new(format!("Favorite {}", self.noun().1), window.list("Search favorites", rows, json!({})))
    }

    fn draw_readme(&self, screen: &Value, view: &mut View) -> Page {
        let (id, readme) = (text(screen, "id"), text(screen, "readme"));
        let mut actions = vec![];
        if let Ok(page) = self.page(id) {
            actions.push(view.action("Open Page", "visit", json!({"url": page, "id": id})));
        }
        if !readme.is_empty() {
            actions.push(copy(view, "Copy Readme", readme, "Readme copied"));
        }
        actions.push(refresh(view));
        let shown = if readme.is_empty() { "There is no readme." } else { body(readme) };
        Page::new(id, kit::detail(shown, &[], actions))
    }
}

impl App for HuggingFace {
    fn home(&self, payload: &Value) -> Value {
        json!({"name": "search", "query": ui::clean_line(text(payload, "searchText"), 400)})
    }

    fn searches(&self, screen: &Value) -> bool {
        text(screen, "name") == "search"
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "search" => {
                screen["favorites"] = self.saved(ctx, "favorites").await?;
                let query = text(screen, "query").to_owned();
                if !query.is_empty() {
                    screen["rows"] = json!(self.search(&query).await?);
                    let most = count(&self.preferences, "historyCount", 200);
                    self.change(ctx, "history", move |terms| remember(terms, &query, most)).await?;
                }
                screen["history"] = self.saved(ctx, "history").await?;
            }
            "favorites" => screen["favorites"] = self.saved(ctx, "favorites").await?,
            "readme" => {
                let address = format!("{}/raw/main/README.md", self.page(text(screen, "id"))?);
                let reply = kit::read(|| web::Request::get(address.as_str()).header("Accept", "text/plain").follow()).await?;
                screen["readme"] = json!(match reply.status {
                    404 => String::new(),
                    // Models behind an agreement show their readme only to people who accepted it.
                    401 | 403 => return Err(Fault::titled("Not Public", "Hugging Face shows this readme only to people who are signed in and have access.")),
                    _ => ui::bounded(&reply.success()?.text(), 400_000),
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "favorites" => self.draw_favorites(screen, view),
            "readme" => self.draw_readme(screen, view),
            _ if text(screen, "query").is_empty() => self.draw_history(screen, view),
            _ => self.draw_results(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let most = count(&self.preferences, "historyCount", 200);
        let term = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "visit" => {
                let id = text(&data, "id").to_owned();
                self.change(ctx, "history", move |terms| remember(terms, &id, most)).await?;
                ui::open_url(ctx, text(&data, "url")).await?;
                Ok(After::Stay)
            }
            "again" => {
                screen["query"] = data;
                Ok(After::Reload)
            }
            "forget" => {
                self.change(ctx, "history", move |terms| terms.iter().filter(|t| **t != term).cloned().collect()).await?;
                Ok(After::Reload)
            }
            "forget-all" => {
                if !kit::confirm(ctx, "Clear the History?", &format!("All searches for {} are forgotten.", self.noun().0), "Clear").await? {
                    return Ok(After::Stay);
                }
                self.change(ctx, "history", |_| vec![]).await?;
                Ok(After::Reload)
            }
            "star" | "unstar" => {
                let add = verb == "star";
                let id = if add { text(&data, "id").to_owned() } else { term };
                let gone = id.clone();
                self.change(ctx, "favorites", move |list| {
                    let mut list: Vec<Value> = list.iter().filter(|f| f["id"] != *gone).cloned().collect();
                    if add {
                        list.insert(0, data);
                        list.truncate(FAVORITES);
                    }
                    list
                })
                .await?;
                screen["favorites"] = self.saved(ctx, "favorites").await?;
                Ok(After::Said(if add { "Added to Favorites" } else { "Removed from Favorites" }.into(), id))
            }
            "unstar-all" => {
                if !kit::confirm(ctx, "Remove All Favorites?", &format!("All favorite {} are forgotten.", self.noun().0), "Remove").await? {
                    return Ok(After::Stay);
                }
                self.change(ctx, "favorites", |_| vec![]).await?;
                Ok(After::Reload)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = HuggingFace { datasets: command == "searchDatasets", preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_block_of_a_readme_is_left_out() {
        assert_eq!(body("---\nlicense: mit\n---\n\n# Модель"), "# Модель");
        assert_eq!(body("---\r\na: b\r\n---\r\n# A"), "# A");
        assert_eq!(body("---\nnever closed"), "---\nnever closed");
        assert_eq!(body("# A\n---\nb"), "# A\n---\nb");
        assert_eq!((body(""), body("---"), body("---\n---")), ("", "---", ""));
    }

    #[test]
    fn a_name_becomes_a_safe_path() {
        assert_eq!(path("bert-base").ok().as_deref(), Some("bert-base"));
        assert_eq!(path("ИИ/a b").ok().as_deref(), Some("%D0%98%D0%98/a%20b"));
        for bad in ["", "../x", "a/b/c", "a//"] {
            assert!(path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_history_keeps_whole_searches() {
        let terms = |list: Vec<Value>| list.iter().map(show).collect::<Vec<_>>();
        let mut list = vec![];
        for term in ["l", "lla", "llama", "bert", "LLAMA", "лама"] {
            list = remember(&list, term, 3);
        }
        assert_eq!(terms(list), ["лама", "LLAMA", "bert"]);
        assert_eq!(terms(remember(&[json!("a"), json!(5)], "b", 9)), ["b", "a"]);
    }

    #[test]
    fn counts_have_sane_limits() {
        let of = |raw: &str| count(&json!({"n": raw}), "n", 100);
        assert_eq!([of("5"), of(""), of("0"), of("-3"), of("many"), of("9999")], [5, 30, 30, 30, 30, 100]);
        assert_eq!([compact(999), compact(12_345), compact(2_500_000)], ["999", "12.3k", "2.5M"]);
    }
}
