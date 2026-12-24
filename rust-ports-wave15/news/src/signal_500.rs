//! Signal 500: a scored list of news and expert sources published by feeds.bar.
use crate::shared::{self, Row, ACTION, REFRESH, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const LIST: &str = "https://feedsbar-edge-api.netlify.app/.netlify/functions/v1_signal500";
const SITE: &str = "https://feeds.bar/signal-500/";
const ALL: &str = "all";
/// The key under which the last topic is remembered.
const TOPIC: &str = "signal-topic";

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({"topic": shared::recall(ctx, TOPIC).await}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, _)) if verb == "topic" => {
                let topic = shared::chosen(payload);
                state["topic"] = json!(topic);
                state["shown"] = Value::Null;
                shared::remember(ctx, TOPIC, topic).await;
                return Ok(draw(state));
            }
            Some((verb, data)) if verb != "refresh" => {
                return shared::common(ctx, &verb, &data).await.unwrap_or_else(|| Ok(sdk::unchanged()));
            }
            Some(_) => {}
            None => return Ok(draw(state)),
        },
        _ if shared::browse(op, payload, state) => return Ok(draw(state)),
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = shared::json(LIST).await.and_then(|data| sources(&data));
    shared::keep(state, loaded)?;
    Ok(draw(state))
}

/// Best score first.
fn sources(data: &Value) -> Result<Value, String> {
    let items = data["sources"].as_array().ok_or("feeds.bar did not return a list of sources")?;
    let mut sources: Vec<_> = items.iter().filter_map(source).collect();
    let score = |source: &Value| source["score"].as_f64().unwrap_or_default();
    sources.sort_by(|a, b| score(b).total_cmp(&score(a)));
    Ok(json!(sources))
}

fn source(item: &Value) -> Option<Value> {
    let domain = ui::clean_line(ui::text(item, "domain"), 253).to_lowercase();
    let site = web::safe_link(&format!("https://{domain}"))?;
    let name = ui::clean_line(ui::text(item, "name"), 200);
    let has_page = item["measured"] == true && !ui::text(item, "thumb_url").is_empty();
    let slug = slug(&domain);
    Some(json!({
        "name": if name.is_empty() { &domain } else { &name },
        "domain": domain,
        "site": site,
        "topic": ui::clean_line(ui::text(item, "pillar"), 80),
        "about": ui::clean_line(ui::text(item, "one_liner"), 300),
        "region": ui::clean_line(ui::text(item, "region"), 80),
        "score": item["rank_score"].as_f64().unwrap_or_default(),
        "top": item["signal_100"] == true,
        "feed": web::safe_link(ui::text(item, "feed_url")).unwrap_or_default(),
        "icon": web::safe_link(ui::text(item, "icon_url")).filter(|url| url.starts_with("https://")).unwrap_or_default(),
        "page": if has_page && !slug.is_empty() { format!("{SITE}{slug}/") } else { String::new() },
    }))
}

/// The last part of a source's page address on feeds.bar: `pluralistic` for `pluralistic.net`,
/// but `news-example-com` for deeper names and `blog-dev` when the first part says little.
fn slug(domain: &str) -> String {
    const VAGUE: &[&str] = &["blog", "news", "daily", "feeds", "www", "magazine", "journal"];
    let domain = domain.strip_prefix("www.").unwrap_or(domain);
    let base = match domain.split_once('.') {
        Some((first, rest)) if !rest.contains('.') && !VAGUE.contains(&first) => first,
        _ => domain,
    };
    base.split(|c: char| !c.is_ascii_alphanumeric()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-")
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let sources = state["data"].take();
    let all = shared::list(&sources);
    let mut topics: Vec<&str> = all.iter().map(|source| ui::text(source, "topic")).filter(|t| !t.is_empty()).collect();
    topics.sort_unstable();
    topics.dedup();
    let topic = topics.iter().find(|topic| **topic == ui::text(state, "topic")).copied().unwrap_or(ALL);
    let options = [(ALL, "All Topics")].into_iter().chain(topics.iter().map(|topic| (*topic, *topic)));
    let menu = view.dropdown("Topic", topic, "topic", options);
    let query = shared::query(state);
    let found: Vec<_> = all
        .iter()
        .filter(|source| topic == ALL || ui::text(source, "topic") == topic)
        .filter(|source| shared::matches(&query, &["name", "domain", "topic", "about", "region"].map(|key| ui::text(source, key))))
        .collect();
    let limit = shared::shown(state);
    let children = if let Some(reason) = state["error"].as_str() {
        vec![shared::failed(&mut view, "Could not load the Signal 500", reason)]
    } else if found.is_empty() {
        let ids = [shared::refresh(&mut view), view.action("Browse on feeds.bar", "open", SITE)];
        let (title, text) = if all.is_empty() {
            ("The list is empty", "feeds.bar returned no sources. Try again in a moment.")
        } else {
            ("No matching sources", "Try other words, or choose All Topics in the menu.")
        };
        vec![ui::empty("List.EmptyView", title, text, &ids)]
    } else {
        let every = [view.action("Browse the Full Signal 500", "open", SITE), shared::refresh(&mut view)];
        found.iter().take(limit).enumerate().map(|(index, source)| row(&mut view, index, source, &every)).collect()
    };
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search sources by name, topic or address",
            "searchBarAccessory": menu,
            "filtering": false,
            "__hasServerSearch": true,
            "__hasMore": found.len() > limit,
        }),
        children,
    );
    state["data"] = sources;
    view.finish(state, "Signal 500", root)
}

fn row(view: &mut View, index: usize, source: &Value, every: &[String]) -> Value {
    let field = |key| ui::text(source, key);
    let mut ids = vec![];
    if !field("page").is_empty() {
        ids.push(view.action("Open Signal 500 Page", "open", field("page")));
    }
    ids.push(view.action("Open Website", "open", field("site")));
    if !field("feed").is_empty() {
        let copy = view.action("Copy Feed URL", "copy", field("feed"));
        shared::key(view, &copy, "c", &["cmd"]);
        ids.push(copy);
    }
    let copy = view.action("Copy Website URL", "copy", field("site"));
    shared::key(view, &copy, "c", &["cmd", "shift"]);
    ids.push(copy);
    ids.extend_from_slice(every);
    let icon = if field("icon").is_empty() { "🌐" } else { field("icon") };
    let about = if field("about").is_empty() { field("domain") } else { field("about") };
    Row::new(format!("{index}-{}", field("domain")), icon, field("name"))
        .set("subtitle", about)
        .note(if source["top"] == true { "★" } else { "" })
        .tag(field("topic"))
        .note(&source["score"].as_f64().unwrap_or_default().to_string())
        .actions(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_addresses() {
        for (domain, expected) in [
            ("pluralistic.net", "pluralistic"),
            ("www.ft.com", "ft"),
            ("news.example.co.uk", "news-example-co-uk"),
            ("blog.dev", "blog-dev"),
            ("a--b.com", "a-b"),
            ("", ""),
            ("пример.рф", ""),
        ] {
            assert_eq!(slug(domain), expected, "{domain}");
        }
    }

    #[test]
    fn sources_are_checked_and_sorted() {
        let data = json!({"sources": [
            {"name": "Low", "domain": "low.org", "rank_score": 10, "pillar": "Sports", "feed_url": "file:///x"},
            {"name": "", "domain": "High.org", "rank_score": 90.5, "measured": true, "thumb_url": "x", "one_liner": null},
            {"name": "Broken", "domain": "a b"}, null
        ]});
        let sources = sources(&data).unwrap();
        assert_eq!(shared::list(&sources).len(), 2);
        assert_eq!((&sources[0]["name"], &sources[0]["page"]), (&json!("high.org"), &json!("https://feeds.bar/signal-500/high/")));
        assert_eq!((&sources[1]["feed"], &sources[1]["page"]), (&json!(""), &json!("")));
        assert!(super::sources(&json!({"error": 1})).is_err());
    }
}
