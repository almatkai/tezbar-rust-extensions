//! Feedly: the followed feeds by category, their articles, and saving for later.
use crate::{markup, shared::{self, Row, ACTION, MORE, REFRESH, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{self, Request}};

const API: &str = "https://cloud.feedly.com/v3/";
const TOKENS: &str = "https://feedly.com/v3/auth/dev";
const MAX_ARTICLES: usize = 200;
const MAX_FEEDS: usize = 1000;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let token = shared::pref(payload, "feedlyAccessToken");
    if token.is_empty() {
        return match (op, ui::route(state, payload)) {
            (ACTION, Some((verb, data))) => shared::common(ctx, &verb, &data).await,
            _ => Ok(shared::setup(
                state,
                "Feedly",
                "Create a token on the developer page of Feedly and paste it as “Feedly Access Token” in the settings.",
                Some(("Get a Token", TOKENS)),
            )),
        };
    }
    match op {
        RUN => *state = json!({"category": "0"}),
        REFRESH => {}
        MORE if ui::text(state, "page") == "feed" && !ui::text(state, "next").is_empty() => return more(&token, state).await,
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(draw(state)) };
            match verb.as_str() {
                "refresh" => {}
                "category" => {
                    state["category"] = json!(shared::chosen(payload));
                    return Ok(draw(state));
                }
                "feed" => {
                    state["feed"] = data;
                    state["page"] = json!("feed");
                    for name in ["articles", "problem", "next"] {
                        state[name] = Value::Null;
                    }
                }
                "read" => {
                    state["article"] = data;
                    state["page"] = json!("article");
                    return Ok(draw(state));
                }
                "back" => {
                    state["page"] = json!(if ui::text(state, "page") == "article" { "feed" } else { "" });
                    return Ok(draw(state));
                }
                "later" => {
                    let body = json!({"action": "markAsSaved", "type": "entries", "entryIds": [data]});
                    call(&token, |url| Request::post(url, body.clone()), "markers").await?;
                    return Ok(ui::toast("Saved to Read Later", "", true));
                }
                _ => return shared::common(ctx, &verb, &data).await,
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    match ui::text(state, "page") {
        "" => shared::keep(state, collections(&token).await)?,
        "feed" => match articles(&token, ui::text(&state["feed"], "id"), "").await {
            Ok((found, next)) => {
                state["articles"] = json!(found);
                state["next"] = json!(next);
                state["problem"] = Value::Null;
            }
            Err(reason) if state["articles"].is_null() => state["problem"] = json!(reason),
            Err(reason) => return Err(reason),
        },
        _ => {}
    }
    Ok(draw(state))
}

async fn more(token: &str, state: &mut Value) -> CoreResult {
    let next = ui::text(state, "next").to_owned();
    let (found, after) = articles(token, ui::text(&state["feed"], "id"), &next).await?;
    let mut all = shared::list(&state["articles"]).to_vec();
    for article in found {
        if all.len() < MAX_ARTICLES && !all.iter().any(|known| known["id"] == article["id"]) {
            all.push(article);
        }
    }
    // The same place again would never end.
    let ended = all.len() >= MAX_ARTICLES || after == next;
    state["next"] = json!(if ended { String::new() } else { after });
    state["articles"] = json!(all);
    Ok(draw(state))
}

/// Feedly documents the token with a scheme in front, while tokens saved for the original of this
/// extension may already contain one. So it is sent as it is first. A refused call did nothing.
async fn call(token: &str, request: impl Fn(String) -> Request, path: &str) -> Result<web::Reply, String> {
    let request = || request(format!("{API}{path}")).limit(10 * 1024 * 1024).timeout(15);
    let reply = request().header("Authorization", token).send().await?;
    if reply.status == 401 && !token.contains(' ') {
        return request().bearer(token).send().await?.success();
    }
    reply.success()
}

async fn collections(token: &str) -> Result<Value, String> {
    let data = call(token, Request::get, "collections").await?.json()?;
    let collections = data.as_array().ok_or("Feedly did not return a list of categories")?;
    let mut left = MAX_FEEDS;
    let mut all = vec![];
    for collection in collections {
        let feeds: Vec<_> = shared::list(&collection["feeds"]).iter().filter_map(feed).take(left).collect();
        left -= feeds.len();
        all.push(json!({"id": shared::id(&collection["id"]), "label": ui::clean_line(ui::text(collection, "label"), 200), "feeds": feeds}));
    }
    Ok(json!(all))
}

fn picture(raw: &str) -> String {
    web::safe_link(raw).filter(|link| link.starts_with("https://")).unwrap_or_default()
}

fn feed(item: &Value) -> Option<Value> {
    let id = Some(shared::id(&item["id"])).filter(|id| !id.is_empty())?;
    let pictures = ["visualUrl", "iconUrl"].map(|name| picture(ui::text(item, name)));
    Some(json!({
        "id": id,
        "title": ui::clean_line(ui::text(item, "title"), 400),
        "site": web::safe_link(ui::text(item, "website")).unwrap_or_default(),
        "updated": item["updated"].as_i64().unwrap_or_default(),
        "icon": pictures.iter().find(|link| !link.is_empty()),
    }))
}

async fn articles(token: &str, feed: &str, next: &str) -> Result<(Vec<Value>, String), String> {
    let mut path = format!("streams/contents?streamId={}", sdk::encode_component(feed));
    if !next.is_empty() {
        path += &format!("&continuation={}", sdk::encode_component(next));
    }
    let data = call(token, Request::get, &path).await?.json()?;
    let items = data["items"].as_array().ok_or("Feedly did not return a list of articles")?;
    let mut articles: Vec<_> = items.iter().filter_map(article).collect();
    articles.sort_by_key(|article| std::cmp::Reverse(article["published"].as_i64()));
    Ok((articles, ui::bounded(ui::text(&data, "continuation"), 2000)))
}

fn article(item: &Value) -> Option<Value> {
    let id = Some(shared::id(&item["id"])).filter(|id| !id.is_empty())?;
    let alternate = ui::text(&item["alternate"][0], "href");
    let link = [ui::text(item, "canonicalUrl"), alternate, ui::text(item, "originId")].into_iter().find_map(web::safe_link);
    let html = [&item["content"], &item["summary"]].into_iter().map(|part| ui::text(part, "content")).find(|html| !html.is_empty());
    Some(json!({
        "id": id,
        "title": markup::title(ui::text(item, "title")),
        "link": link,
        "author": ui::clean_line(ui::text(item, "author"), 200),
        "published": item["published"].as_i64().unwrap_or_default(),
        "unread": item["unread"] == true,
        "icon": picture(ui::text(&item["visual"], "edgeCacheUrl")),
        "text": shared::shorten(&markup::markdown(html.unwrap_or_default()), 30_000),
    }))
}

fn draw(state: &mut Value) -> Value {
    match ui::text(state, "page") {
        "feed" => draw_feed(state),
        "article" => draw_article(state),
        _ => draw_feeds(state),
    }
}

fn draw_feeds(state: &mut Value) -> Value {
    let mut view = View::default();
    let all = state["data"].take();
    let collections = shared::list(&all);
    let mut props = json!({"searchBarPlaceholder": "Filter feeds"});
    let children = if let Some(reason) = state["error"].as_str() {
        vec![shared::failed(&mut view, "Could not load Feedly", reason)]
    } else {
        let options = collections.iter().map(|collection| (ui::text(collection, "id"), ui::text(collection, "label")));
        let known = collections.iter().any(|collection| collection["id"] == state["category"]);
        let category = if known { ui::text(state, "category") } else { "0" }.to_owned();
        props["searchBarAccessory"] = view.dropdown("Category", &category, "category", [("0", "All")].into_iter().chain(options));
        let again = shared::refresh(&mut view);
        let shown = collections.iter().filter(|collection| !known || collection["id"] == category.as_str());
        let mut feeds: Vec<&Value> = vec![];
        for feed in shown.flat_map(|collection| shared::list(&collection["feeds"])) {
            // One feed can be in several categories.
            if !feeds.iter().any(|other| other["id"] == feed["id"]) {
                feeds.push(feed);
            }
        }
        feeds.sort_by_key(|feed| std::cmp::Reverse(feed["updated"].as_i64()));
        if feeds.is_empty() {
            vec![ui::empty("List.EmptyView", "No feeds", "You follow no feeds here. Add some on feedly.com.", &[again])]
        } else {
            feeds.into_iter().map(|feed| feed_row(&mut view, feed, &again)).collect()
        }
    };
    state["data"] = all;
    view.finish(state, "Feedly", ui::node("List", props, children))
}

fn feed_row(view: &mut View, feed: &Value, again: &str) -> Value {
    let show = view.action("Show Articles", "feed", json!({"id": feed["id"], "title": feed["title"]}));
    let mut ids = vec![show];
    ids.extend(shared::open_action(view, "Open Website", ui::text(feed, "site")));
    ids.push(again.to_owned());
    let icon = if ui::text(feed, "icon").is_empty() { "📰" } else { ui::text(feed, "icon") };
    Row::new(ui::text(feed, "id"), icon, ui::text(feed, "title"))
        .note(&shared::ago(feed["updated"].as_i64().unwrap_or_default()))
        .actions(ids)
}

fn article_actions(view: &mut View, article: &Value) -> Vec<String> {
    let mut ids = shared::link_ids(view, ui::text(article, "link"));
    let later = view.action("Save to Read Later", "later", article["id"].clone());
    shared::key(view, &later, "s", &["cmd"]);
    ids.insert(ids.len().min(1), later);
    ids
}

fn draw_feed(state: &mut Value) -> Value {
    let mut view = View::default();
    let back = shared::back(&mut view);
    let articles = state["articles"].take();
    let title = ui::text(&state["feed"], "title").to_owned();
    let children = if let Some(reason) = state["problem"].as_str() {
        vec![shared::failed(&mut view, "Could not load this feed", reason)]
    } else if shared::list(&articles).is_empty() {
        let ids = [shared::refresh(&mut view)];
        vec![ui::empty("List.EmptyView", "No articles", "This feed has no articles.", &ids)]
    } else {
        let again = shared::refresh(&mut view);
        let mut rows = vec![];
        for (index, article) in shared::list(&articles).iter().enumerate() {
            let mut ids = vec![view.action("Read Article", "read", index)];
            ids.extend(article_actions(&mut view, article));
            ids.push(again.clone());
            let icon = if ui::text(article, "icon").is_empty() { "📄" } else { ui::text(article, "icon") };
            let row = Row::new(ui::text(article, "id"), icon, ui::text(article, "title"))
                .note(if article["unread"] == true { "Unread" } else { "" })
                .note(&shared::ago(article["published"].as_i64().unwrap_or_default()));
            rows.push(row.actions(ids));
        }
        rows
    };
    state["articles"] = articles;
    let props = json!({
        "searchBarPlaceholder": format!("Filter {title}"),
        "backActionId": back,
        "__hasMore": !ui::text(state, "next").is_empty(),
    });
    view.finish(state, &title, ui::node("List", props, children))
}

fn draw_article(state: &mut Value) -> Value {
    let mut view = View::default();
    let back = shared::back(&mut view);
    let index = state["article"].as_u64().and_then(|index| usize::try_from(index).ok()).unwrap_or_default();
    let article = shared::list(&state["articles"]).get(index).cloned().unwrap_or_default();
    let ids = article_actions(&mut view, &article);
    let text = match ui::text(&article, "text") {
        "" => "*The feed has no text for this article. Open it in the browser.*",
        text => text,
    };
    let facts = [
        shared::fact("Feed", ui::text(&state["feed"], "title")),
        shared::fact("Author", ui::text(&article, "author")),
        shared::fact("Published", &shared::stamp(article["published"].as_i64().unwrap_or_default())),
    ];
    let title = ui::text(&article, "title");
    let markdown = format!("# {}\n\n{text}", ui::escape_markdown(title));
    let page = shared::detail(&markdown, facts.into_iter().flatten().collect(), Some(back), ids);
    view.finish(state, title, page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_items() {
        assert_eq!(article(&json!({"title": "x"})), None);
        assert_eq!(feed(&json!(7)), None);
        let bare = article(&json!({"id": "a", "canonicalUrl": "javascript:x", "alternate": [{"href": "https://e.org/a"}]})).unwrap();
        assert_eq!((&bare["title"], &bare["link"], &bare["text"]), (&json!("Untitled"), &json!("https://e.org/a"), &json!("")));
        let full = article(&json!({"id": "a", "summary": {"content": "<b>Да</b> 🎉"}, "content": {"content": ""}})).unwrap();
        assert_eq!(full["text"], "**Да** 🎉");
    }
}
