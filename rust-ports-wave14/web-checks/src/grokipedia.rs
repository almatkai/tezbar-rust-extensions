//! Grokipedia: article search, articles as Markdown, and the sources of an article.
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

use crate::shared::{self, list, Message, Step};

const SITE: &str = "https://grokipedia.com";
const NAME: &str = "Grokipedia";
const RESULTS: usize = 12;
/// The service returns at most 50 results.
const MOST: usize = 48;
const LONGEST: usize = 700 * 1024;

fn article_url(slug: &str) -> String {
    format!("{SITE}/page/{}", sdk::encode_component(slug))
}

async fn search(state: &mut Value, screen: &Value, fresh: bool) -> Value {
    const TITLE: &str = "Search Grokipedia";
    let query = shared::query(screen);
    let mut view = ui::View::default();
    if query.is_empty() {
        return shared::notice(state, view, TITLE, Message { heading: TITLE, text: "Type a topic to find articles." }, &[]);
    }
    let site = shared::address(&format!("{SITE}/search"), &[("q", query)]);
    let limit = (shared::pages(screen) * RESULTS).min(MOST);
    let url = shared::address(
        &format!("{SITE}/api/full-text-search"),
        &[("query", query), ("limit", &limit.to_string()), ("offset", "0")],
    );
    let data = match shared::get_json(NAME, &url, fresh).await {
        Ok(data) if data["results"].is_array() => data,
        other => {
            let reason = other.err().unwrap_or_else(|| "The search answer has changed its format".into());
            return shared::failed(state, TITLE, "Could not search Grokipedia", &reason, Some(("Search on Grokipedia", &site)));
        }
    };
    let general = [view.action("Search on Grokipedia", "open", site), view.action("Refresh", "refresh", Value::Null)];
    let results = list(&data["results"]);
    let rows: Vec<Value> = results
        .iter()
        .take(limit)
        .enumerate()
        .filter_map(|(index, result)| {
            let slug = result["slug"].as_str().filter(|slug| !slug.trim().is_empty() && slug.len() <= 1000)?;
            let title = shared::plain(&result["title"]);
            let title = if title.is_empty() { ui::clean_line(slug, 300) } else { title };
            let views = shared::count(&result["viewCount"]).filter(|n| *n > 0);
            let views = views.map(|n| format!("{} views", shared::thousands(n))).unwrap_or_default();
            let url = article_url(slug);
            let actions = [
                view.action("View Article", "push", json!({"article": slug})),
                view.action("Open in Browser", "open", url.as_str()),
                view.action("Copy Page Link", "copy", url),
            ];
            let about = shared::short(&shared::plain(&result["snippet"]), 60);
            Some(shared::row(&format!("result-{index}"), &title, &about, "", &[views], &actions))
        })
        .collect();
    if rows.is_empty() {
        let message = Message { heading: "No articles found", text: "Try a different search term." };
        return shared::notice(state, view, TITLE, message, &general);
    }
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search Grokipedia",
            "actionIds": general,
            "pagination": {"hasMore": results.len() >= limit && limit < MOST},
        }),
        rows,
    );
    shared::finish(state, view, TITLE, root)
}

/// The loaded article, or `None` when Grokipedia has no page of that name.
async fn article(slug: &str, fresh: bool) -> Result<Option<Arc<Value>>, String> {
    let url = shared::address(&format!("{SITE}/api/page-preview"), &[("slug", slug)]);
    let data = shared::cached(&url, fresh, async {
        let reply = web::Request::get(url.as_str()).timeout(18).limit(8 * 1024 * 1024).send().await?;
        if reply.status == 404 {
            return Ok(json!({"found": false}));
        }
        shared::accepted(NAME, reply)?.json()
    })
    .await?;
    if data["found"] == false {
        return Ok(None);
    }
    if data["page"]["content"].is_string() { Ok(Some(data)) } else { Err("The article has changed its format".into()) }
}

struct Source {
    title: String,
    url: String,
}

fn sources(page: &Value) -> Vec<Source> {
    list(&page["citations"])
        .iter()
        .filter_map(|source| {
            let url = source["url"].as_str().filter(|url| web::safe_link(url).is_some())?;
            let title = shared::plain(&source["title"]);
            Some(Source { title: if title.is_empty() { url.to_owned() } else { title }, url: url.to_owned() })
        })
        .collect()
}

/// The length of a link target up to its closing bracket; brackets inside have to be paired.
fn target_length(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(at),
            ')' => depth -= 1,
            '\n' => return None,
            _ => {}
        }
    }
    None
}

/// Makes the article readable outside the website: links become absolute, and the empty links
/// that mark a source get the number of the source.
fn markdown(slug: &str, content: &str, sources: &[Source]) -> String {
    let page = article_url(slug);
    let base = Url::parse(&page).ok();
    let mut out = String::with_capacity(content.len() + 1024);
    let mut rest = content;
    while let Some(at) = rest.find("](") {
        let (before, tail) = (&rest[..at], &rest[at + 2..]);
        let Some(length) = target_length(tail) else {
            out.push_str(&rest[..at + 2]);
            rest = tail;
            continue;
        };
        let target = tail[..length].split_whitespace().next().unwrap_or_default();
        let link = base.as_ref().and_then(|base| base.join(target).ok());
        let link = link.and_then(|link| shared::markdown_target(link.as_str()));
        match (before.strip_suffix('['), link) {
            (Some(text), Some(link)) if !text.ends_with('!') => {
                let number = sources.iter().position(|source| source.url == target);
                let label = number.map_or("source".into(), |n| (n + 1).to_string());
                out.push_str(&format!("{text}[\\[{label}\\]]({link})"));
            }
            (_, link) => {
                out.push_str(before);
                out.push_str(&format!("]({})", link.unwrap_or_else(|| page.clone())));
            }
        }
        rest = &tail[length + 1..];
    }
    out.push_str(rest);
    out
}

fn text(slug: &str, page: &Value) -> String {
    let content = ui::text(page, "content");
    let mut text = markdown(slug, &ui::bounded(content, LONGEST), &sources(page));
    if content.len() > LONGEST {
        text.push_str("\n\n*This article is longer. Open it in the browser to read the rest.*");
    }
    text
}

async fn read(state: &mut Value, slug: &str, fresh: bool) -> Value {
    let url = article_url(slug);
    let data = match article(slug, fresh).await {
        Ok(Some(data)) => data,
        other => {
            let missing = "This article is not on Grokipedia, or no longer.".to_owned();
            let reason = other.err().unwrap_or(missing);
            return shared::failed(state, NAME, "Could not load the article", &reason, Some(("Open in Browser", &url)));
        }
    };
    let page = &data["page"];
    let title = shared::plain(&page["title"]);
    let sources = sources(page);
    let mut view = ui::View::default();
    let mut actions = vec![
        view.action("Open in Browser", "open", url.as_str()),
        view.action("Copy Page Link", "copy", url),
        view.action("Copy Title", "copy", title.as_str()),
        view.action("Copy Content", "content", slug),
    ];
    if !sources.is_empty() {
        actions.push(view.action("Browse Citations", "push", json!({"article": slug, "citations": true, "q": ""})));
        actions.push(view.action("Copy All Citations", "citations", slug));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let mut facts = vec![shared::fact("Detail", "Page", &ui::clean_line(slug, 300))];
    let views = shared::count(&page["stats"]["totalViews"]).or_else(|| shared::count(&page["stats"]["viewCount"]));
    if let Some(views) = views.filter(|n| *n > 0) {
        facts.push(shared::fact("Detail", "Views", &shared::thousands(views)));
    }
    if !sources.is_empty() {
        facts.push(shared::line("Detail"));
        facts.push(shared::fact("Detail", "Citations", &sources.len().to_string()));
        for (index, source) in sources.iter().take(25).enumerate() {
            let label = format!("{}. {}", index + 1, shared::short(&source.title, 90));
            facts.push(shared::link("Detail", "", &label, &source.url));
        }
        if sources.len() > 25 {
            facts.push(shared::fact("Detail", "", "Choose Browse Citations to see all."));
        }
    }
    let mut root = ui::node("Detail", json!({"markdown": text(slug, page), "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    shared::finish(state, view, if title.is_empty() { NAME } else { &title }, root)
}

async fn citations(state: &mut Value, screen: &Value, slug: &str, fresh: bool) -> Value {
    const TITLE: &str = "Citations";
    let data = match article(slug, fresh).await {
        Ok(Some(data)) => data,
        other => {
            let reason = other.err().unwrap_or_else(|| "The article is no longer on Grokipedia.".into());
            return shared::failed(state, TITLE, "Could not load the citations", &reason, None);
        }
    };
    let mut view = ui::View::default();
    let general = [view.action("Copy All Citations", "citations", slug)];
    let all = sources(&data["page"]);
    let found: Vec<(usize, &Source)> = all
        .iter()
        .enumerate()
        .filter(|(_, source)| shared::matches(shared::query(screen), [source.title.as_str(), source.url.as_str()]))
        .collect();
    if found.is_empty() {
        let message = Message { heading: "No citations found", text: "Try a different search term." };
        return shared::notice(state, view, TITLE, message, &general);
    }
    let limit = shared::pages(screen) * shared::PAGE;
    let rows = found
        .iter()
        .take(limit)
        .map(|(index, source)| {
            let host = Url::parse(&source.url).ok().and_then(|url| url.host_str().map(str::to_owned));
            let actions = view.link_actions("Open Source", "Copy Link", &source.url);
            let title = format!("{}. {}", index + 1, source.title);
            shared::row(&format!("source-{index}"), &title, "", "", &[host.unwrap_or_default()], &actions)
        })
        .collect();
    let props = json!({
        "searchBarPlaceholder": "Search citations",
        "actionIds": general,
        "pagination": {"hasMore": found.len() > limit},
    });
    shared::finish(state, view, TITLE, ui::node("List", props, rows))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show { fresh } => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, data) => {
            let slug = data.as_str().unwrap_or_default();
            let data = article(slug, false).await?.ok_or("The article is no longer on Grokipedia")?;
            let copied = if verb == "content" {
                text(slug, &data["page"])
            } else {
                sources(&data["page"]).into_iter().map(|source| source.url).collect::<Vec<_>>().join("\n")
            };
            return ui::copy_text(ctx, &copied, "Copied").await;
        }
    };
    let screen = shared::top(state);
    Ok(match screen["article"].as_str() {
        Some(slug) if screen["citations"] == true => citations(state, &screen, slug, fresh).await,
        Some(slug) => read(state, slug, fresh).await,
        None => {
            if op == shared::SEARCH {
                tokio::time::sleep(shared::TYPING_PAUSE).await;
            }
            search(state, &screen, fresh).await
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(url: &str) -> Source {
        Source { title: "t".into(), url: url.into() }
    }

    #[test]
    fn links_become_absolute_and_sources_get_numbers() {
        let known = [source("https://a.b/1"), source("https://a.b/x_(y)")];
        let text = "Да [Rust](/page/Rust_(language)) ok.[](https://a.b/x_(y))[](https://c.d/) [see](#top) [bad](javascript:x) ![p](/i.png)";
        assert_eq!(
            markdown("Слово", text, &known),
            "Да [Rust](https://grokipedia.com/page/Rust_%28language%29) ok.[\\[2\\]](https://a.b/x_%28y%29)[\\[source\\]](https://c.d/) \
             [see](https://grokipedia.com/page/%D0%A1%D0%BB%D0%BE%D0%B2%D0%BE#top) \
             [bad](https://grokipedia.com/page/%D0%A1%D0%BB%D0%BE%D0%B2%D0%BE) ![p](https://grokipedia.com/i.png)"
        );
    }

    #[test]
    fn broken_links_are_left_alone() {
        for text in ["", "](", "[](", "[a](b\nc)", "[](😀", "a](b(c)", "]("] {
            assert_eq!(markdown("x", text, &[]), text);
        }
    }

    #[test]
    fn sources_need_a_web_address() {
        let page = json!({"citations": [{"url": "javascript:x"}, {"url": "https://a.b/1"}, {"title": "<b>T</b>", "url": "http://c.d"}, 1]});
        let found = sources(&page);
        assert_eq!(found.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["https://a.b/1", "T"]);
    }

    #[test]
    fn long_articles_are_cut_with_a_note() {
        let page = json!({"content": "ж😀".repeat(400_000)});
        let text = text("x", &page);
        assert!(text.len() < LONGEST + 200 && text.contains("Open it in the browser"));
    }
}
