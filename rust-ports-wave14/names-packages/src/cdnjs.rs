//! cdnjs: search the libraries on cdnjs and copy the address of their main file.
use crate::kit::{self, text, After, App, Fault, Meta, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.cdnjs.com/libraries";

struct Cdnjs;

/// The service's own page size when the setting is not a usable number.
fn limit(raw: &str) -> usize {
    raw.trim().parse().ok().filter(|n| *n > 0).unwrap_or(20).min(100)
}

fn repository(library: &Value) -> Option<(String, String)> {
    let (user, repo) = (text(&library["github"], "user"), text(&library["github"], "repo"));
    let plain = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    (plain(user) && plain(repo)).then(|| (format!("{user}/{repo}"), format!("https://github.com/{user}/{repo}")))
}

fn row(library: &Value, view: &mut View) -> Value {
    let name = text(library, "name");
    let mut actions = vec![];
    let latest = web::safe_link(text(library, "latest"));
    if let Some(latest) = &latest {
        actions.push(kit::copy(view, "Copy Latest URL", latest, "Copied the URL"));
        actions.push(view.action("Open Latest URL", "open", latest.as_str()));
    }
    let github = repository(library);
    if let Some((_, url)) = &github {
        actions.push(view.action("Open GitHub Repository", "open", url.as_str()));
    }
    actions.push(kit::refresh(view));
    let mut item = Row { id: name, title: name, icon: kit::icon("Code", "blue"), actions, ..Default::default() }.build();
    let description = ui::clean_line(text(library, "description"), 2000);
    let markdown = if description.is_empty() { "No description.".into() } else { ui::escape_markdown(&description) };
    let mut rows = vec![];
    match github {
        Some((label, url)) => rows.push(Meta::Link("GitHub", label, url)),
        None => rows.push(Meta::Label("GitHub", "None".into())),
    }
    if let Some(stars) = library["github"]["stargazers_count"].as_u64() {
        rows.push(Meta::Label("Stars", kit::thousands(stars)));
    }
    let keywords = kit::strings(&library["keywords"]);
    rows.push(if keywords.is_empty() {
        Meta::Label("Keywords", "None".into())
    } else {
        Meta::Tags("Keywords", keywords)
    });
    rows.push(Meta::Label("Latest File", latest.unwrap_or_default()));
    kit::aside(&mut item, &markdown, &rows);
    item
}

impl App for Cdnjs {
    const DEBOUNCE: u64 = 150;

    fn home(&self, payload: &Value) -> Value {
        let argument = text(&payload["argumentValues"], "library").trim();
        let query = if argument.is_empty() { text(payload, "searchText") } else { argument };
        json!({"server": true, "query": ui::clean_line(query, 300)})
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let limit = limit(kit::preference(payload, "limit"));
        let fields = "name,github,description,keywords";
        let query = [("search", text(screen, "query")), ("limit", &limit.to_string()), ("fields", fields)];
        let url = Url::parse_with_params(API, query).map_err(|_| "That search cannot be sent")?;
        let titled = |message: String| Fault::titled("Could Not Search cdnjs", message);
        let data = web::Request::get(url).json().await.map_err(titled)?;
        let Some(found) = data["results"].as_array() else {
            let said = ui::clean_line(text(&data, "message"), 300);
            return Err(titled(if said.is_empty() { "cdnjs sent an unexpected answer".into() } else { said }));
        };
        let named = found.iter().filter(|l| !text(l, "name").is_empty());
        screen["rows"] = named.take(limit).cloned().collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let mut rows: Vec<Value> = kit::array(&screen["rows"]).iter().map(|l| row(l, view)).collect();
        let any = !rows.is_empty();
        if !any {
            let refresh = kit::refresh(view);
            rows.push(ui::empty("List.EmptyView", "No Libraries Found", "Try another name.", &[refresh]));
        }
        let props = json!({"searchBarPlaceholder": "Search cdnjs libraries", "isShowingDetail": any});
        Page::new("cdnjs", kit::search_list(rows, props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Cdnjs, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_setting_is_kept_in_range() {
        for (raw, expected) in [("5", 5), (" 7 ", 7), ("", 20), ("many", 20), ("0", 20), ("-3", 20), ("9999", 100)] {
            assert_eq!(limit(raw), expected, "{raw}");
        }
    }

    #[test]
    fn incomplete_libraries_are_drawn() {
        let mut view = View::default();
        let item = row(&json!({"name": "библиотека", "latest": null, "github": null, "keywords": null}), &mut view);
        assert_eq!(item["props"]["title"], "библиотека");
        assert_eq!(view.actions.len(), 1);
        let strange = json!({"github": {"user": "a/../b", "repo": "c"}});
        assert_eq!(repository(&strange), None);
    }
}
