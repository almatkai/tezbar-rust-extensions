//! CSS-Tricks through the site's public WordPress API: search, then one article.
use crate::html::{self, Converter};
use crate::shared::{self, ACT, REFRESH, RUN, SEARCH, TYPING_PAUSE};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://css-tricks.com/";
const API: &str = "https://css-tricks.com/wp-json/wp/v2/";
const PAGE: usize = 20;
const MAX_PAGES: u64 = 5;
const ARTICLE_LIMIT: usize = 200 * 1024;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"query": shared::typed(payload), "page": 1, "open": null});
            load(state).await;
        }
        SEARCH => {
            let query = shared::typed(payload);
            // A newer search ends this call here, before a request is sent.
            tokio::time::sleep(TYPING_PAUSE).await;
            *state = json!({"query": query, "page": 1, "open": null});
            load(state).await;
        }
        shared::MORE => {
            state["page"] = json!(state["page"].as_u64().unwrap_or(1).min(MAX_PAGES - 1) + 1);
            load(state).await;
        }
        REFRESH => refresh(state).await,
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                match verb.as_str() {
                    "show" => {
                        state["open"] = data;
                        state["full"] = json!(false);
                        load_article(state).await;
                    }
                    "back" => state["open"] = Value::Null,
                    "refresh" => refresh(state).await,
                    "toggle" => state["full"] = json!(state["full"] != true),
                    _ => {
                        if let Some(done) = shared::common(ctx, &verb, &data).await {
                            return done;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(if state["open"].is_object() { article(state) } else { results(state) })
}

async fn refresh(state: &mut Value) {
    if state["open"].is_object() {
        load_article(state).await;
    } else {
        load(state).await;
    }
}

// ---------------------------------------------------------------- Search

/// Puts the rows, or the reason there are none, into the state.
async fn load(state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    let page = state["page"].as_u64().unwrap_or(1);
    if query.is_empty() {
        state["rows"] = json!([]);
        state["more"] = json!(false);
        state["error"] = Value::Null;
        return;
    }
    let known = if page > 1 { shared::list(&state["rows"]).to_vec() } else { vec![] };
    match find(&query, page).await {
        Ok(rows) => {
            state["more"] = json!(rows.len() >= PAGE && page < MAX_PAGES);
            let new = rows.into_iter().filter(|row| !known.iter().any(|old| old["url"] == row["url"]));
            state["rows"] = json!(known.iter().cloned().chain(new.collect::<Vec<_>>()).collect::<Vec<_>>());
            state["error"] = Value::Null;
        }
        Err(reason) => {
            // Going back one page lets the same step be tried again.
            state["page"] = json!(page.saturating_sub(1).max(1));
            state["rows"] = json!(known);
            state["error"] = json!(reason);
        }
    }
}

async fn find(query: &str, page: u64) -> Result<Vec<Value>, String> {
    let url = format!(
        "{API}search?search={}&page={page}&per_page={PAGE}&_fields=id,title,url,type,subtype,_links",
        sdk::encode_component(query)
    );
    let reply = web::Request::get(url).timeout(20).send().await?;
    // WordPress answers 400 for a page after the last one.
    if page > 1 && reply.status == 400 {
        return Ok(vec![]);
    }
    let found = reply.success()?.json()?;
    let found = found.as_array().ok_or("The site sent an answer this extension cannot read")?;
    Ok(found.iter().filter_map(result).collect())
}

fn result(entry: &Value) -> Option<Value> {
    let title = ui::clean_line(&html::parse(ui::text(entry, "title")).text(), 300);
    let url = web::safe_link(ui::text(entry, "url"))?;
    let kind = ui::text(entry, "subtype");
    let kind = if kind.is_empty() { ui::text(entry, "type") } else { kind };
    let plain = kind.len() <= 40 && kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    let own = shared::list(&entry["_links"]["self"]).iter().find_map(|link| link["href"].as_str());
    // Only the site's own API is asked for details, whatever the answer says.
    let api = own.filter(|href| href.starts_with(API)).map(str::to_owned).or_else(|| {
        let id = entry["id"].as_u64()?;
        plain.then(|| format!("{API}{kind}s/{id}"))
    });
    Some(json!({
        "title": if title.is_empty() { url.clone() } else { title },
        "url": url,
        "kind": if plain { kind } else { "" },
        "api": api,
    }))
}

fn kind_name(kind: &str) -> String {
    match kind {
        "sfwd-lessons" => "Lesson".into(),
        "sfwd-topic" => "Lesson topic".into(),
        "sfwd-courses" => "Course".into(),
        "" => "Page".into(),
        kind => {
            let text = kind.replace(['-', '_'], " ");
            let mut chars = text.chars();
            chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
        }
    }
}

fn results(state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let mut rows = vec![];
    for entry in shared::list(&state["rows"]) {
        let (title, url) = (ui::text(entry, "title"), ui::text(entry, "url"));
        let mut ids = vec![];
        if entry["api"].is_string() {
            ids.push(view.action("View Details", "show", entry.clone()));
        }
        ids.push(view.action("Open in Browser", "open", url));
        ids.push(view.action("Copy URL", "copy", url));
        ids.push(view.action("Refresh", "refresh", Value::Null));
        let path = url.strip_prefix(SITE).unwrap_or(url).trim_end_matches('/');
        let mut row = ui::list_item(url, title, path, Some(&kind_name(ui::text(entry, "kind"))), ids);
        row["props"]["icon"] = json!("Document");
        rows.push(row);
    }
    let error = ui::text(state, "error").to_owned();
    let site = view.action("Open CSS-Tricks", "open", SITE);
    let children = if !rows.is_empty() {
        let mut parts = vec![];
        if !error.is_empty() {
            let retry = view.action("Try Again", "refresh", Value::Null);
            let mut row = ui::list_item("error", "Could not load more", &error, None, vec![retry]);
            row["props"]["icon"] = json!("ExclamationMark");
            parts.push(row);
        }
        parts.push(ui::section("Results", rows));
        parts
    } else if !error.is_empty() {
        vec![shared::trouble(&mut view, "CSS-Tricks did not answer", &error, &[site])]
    } else if query.is_empty() {
        vec![ui::empty("List.EmptyView", "Search CSS-Tricks", "Type a topic, for example grid or container queries.", &[site])]
    } else {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        vec![ui::empty("List.EmptyView", "Nothing found", "Try other words.", &[refresh, site])]
    };
    let mut root = shared::search_list("List", &query, "Search articles, snippets and pages", children);
    root["props"]["__hasMore"] = json!(state["more"] == true && error.is_empty());
    view.finish(state, "CSS-Tricks", root)
}

// ---------------------------------------------------------------- One article

async fn load_article(state: &mut Value) {
    let api = ui::text(&state["open"], "api").to_owned();
    match fetch_article(&api).await {
        Ok(article) => {
            state["article"] = article;
            state["articleError"] = Value::Null;
        }
        Err(reason) => {
            state["article"] = Value::Null;
            state["articleError"] = json!(reason);
        }
    }
}

async fn fetch_article(api: &str) -> Result<Value, String> {
    if !api.starts_with(API) {
        return Err("This entry has no details to show".into());
    }
    let url = format!(
        "{api}{}_fields=date,link,title,content,excerpt,jetpack_featured_media_url",
        if api.contains('?') { '&' } else { '?' }
    );
    let data = web::Request::get(url).timeout(20).json().await?;
    if !data.is_object() {
        return Err("The site sent an answer this extension cannot read".into());
    }
    let read = move || read_article(&data);
    tokio::task::spawn_blocking(read).await.map_err(|_| "The article could not be read".to_owned())
}

fn read_article(data: &Value) -> Value {
    let base = Url::parse(ui::text(data, "link")).or_else(|_| Url::parse(SITE)).ok();
    let convert = |field: &str| {
        let converter = Converter { base: base.as_ref(), images: true };
        shared::cut(converter.page(&html::parse(ui::text(&data[field], "rendered"))), ARTICLE_LIMIT)
    };
    json!({
        "title": ui::clean_line(&html::parse(ui::text(&data["title"], "rendered")).text(), 300),
        "date": ui::text(data, "date").split('T').next().unwrap_or_default(),
        "excerpt": convert("excerpt"),
        "content": convert("content"),
        "image": web::safe_link(ui::text(data, "jetpack_featured_media_url")),
    })
}

/// A smaller copy of the picture. The site's picture server scales it.
fn small(image: &str) -> String {
    let Ok(mut url) = Url::parse(image) else { return image.to_owned() };
    url.set_query(Some("fit=600%2C300&ssl=1"));
    url.to_string().replace('(', "%28").replace(')', "%29")
}

fn article(state: &mut Value) -> Value {
    let entry = state["open"].clone();
    let url = ui::text(&entry, "url");
    let error = ui::text(state, "articleError").to_owned();
    if !error.is_empty() {
        return shared::trouble_page(ui::View::default(), state, ui::text(&entry, "title"), &error, url);
    }
    let found = &state["article"];
    let full = state["full"] == true;
    let (content, excerpt) = (ui::text(found, "content"), ui::text(found, "excerpt"));
    let title = Some(ui::text(found, "title")).filter(|t| !t.is_empty()).unwrap_or(ui::text(&entry, "title")).to_owned();
    let mut parts = vec![format!("# {}", ui::escape_markdown(&title))];
    if full {
        parts.push(content.to_owned());
    } else {
        if let Some(image) = found["image"].as_str() {
            parts.push(format!("![]({})", small(image)));
        }
        parts.push(if excerpt.is_empty() { "This page has no summary.".into() } else { excerpt.to_owned() });
    }
    let mut metadata = vec![shared::label("Detail", "Type", &kind_name(ui::text(&entry, "kind")))];
    let date = ui::text(found, "date");
    if !date.is_empty() {
        metadata.push(shared::label("Detail", "Published", date));
    }
    metadata.push(shared::link("Detail", "Page", "css-tricks.com", url));
    let mut view = ui::View::default();
    let mut ids = vec![view.action("Open in Browser", "open", url)];
    if !content.is_empty() {
        ids.push(view.action(if full { "Only Show Excerpt" } else { "Show Full Article" }, "toggle", Value::Null));
    }
    ids.push(view.action("Copy URL", "copy", url));
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let root = shared::page(&mut view, parts.join("\n\n"), ids, metadata);
    view.finish(state, &title, root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_only_lead_to_the_site_api() {
        let own = result(&json!({"id": 5, "title": "A &amp; <b>B</b>", "url": "https://css-tricks.com/a/", "subtype": "product",
            "_links": {"self": [{"href": "https://css-tricks.com/wp-json/wp/v2/product/5"}]}}))
        .unwrap();
        assert_eq!((ui::text(&own, "title"), ui::text(&own, "api")), ("A & B", "https://css-tricks.com/wp-json/wp/v2/product/5"));
        let foreign = result(&json!({"id": 5, "title": "", "url": "https://css-tricks.com/a/", "subtype": "post",
            "_links": {"self": [{"href": "https://evil.example/x"}]}}))
        .unwrap();
        assert_eq!(foreign["api"], "https://css-tricks.com/wp-json/wp/v2/posts/5");
        assert_eq!(foreign["title"], "https://css-tricks.com/a/");
        let odd = result(&json!({"id": 5, "title": "x", "url": "https://css-tricks.com/a/", "subtype": "../x"})).unwrap();
        assert_eq!(odd["api"], Value::Null);
        assert!(result(&json!({"title": "x", "url": "javascript:x"})).is_none() && result(&json!(3)).is_none());
    }

    #[test]
    fn an_article_becomes_markdown() {
        let read = read_article(&json!({
            "date": "2026-01-02T03:04:05", "link": "https://css-tricks.com/a/", "title": {"rendered": "Grid &#8211; now"},
            "content": {"rendered": "<h3>Use</h3><p>See <a href=\"/b/\">b</a></p>"}, "excerpt": {"rendered": "<p>Short</p>\n"},
            "jetpack_featured_media_url": ""}));
        assert_eq!(read["title"], "Grid \u{2013} now");
        assert_eq!(read["date"], "2026-01-02");
        assert_eq!(read["content"], "### Use\n\nSee [b](https://css-tricks.com/b/)");
        assert_eq!((&read["excerpt"], &read["image"]), (&json!("Short"), &Value::Null));
        read_article(&json!({}));
    }

    #[test]
    fn kinds_have_names() {
        assert_eq!((kind_name("post"), kind_name("sfwd-topic"), kind_name("")), ("Post".into(), "Lesson topic".into(), "Page".into()));
    }
}
