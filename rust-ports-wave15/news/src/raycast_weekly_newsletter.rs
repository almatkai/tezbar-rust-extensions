//! Raycast Weekly, a community newsletter on Substack: posts, subscription page, and a form that
//! prepares an email to the editors.
use crate::{feed, markup::{Doc, ROOT}, shared::{self, Row, ACTION, MORE, REFRESH, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const SITE: &str = "https://raycastweekly.substack.com";
const EDITORS: &str = "raycastweekly@substack.com";
const POSTS_PER_PAGE: usize = 10;
const MAX_POSTS: usize = 300;
const MIN_CONTENT: usize = 32;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "browse-posts" => browse(ctx, op, payload, state).await,
        "subscribe" if op == RUN => {
            ui::open_url(ctx, &format!("{SITE}?utm_source=raycast&utm_medium=raycast-extension")).await?;
            Ok(sdk::no_view("Opened the subscription page"))
        }
        "submit-content" => submit(ctx, op, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

async fn browse(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({}),
        REFRESH if !state["post"].is_null() => return Ok(sdk::unchanged()),
        REFRESH => {}
        MORE => return more(state).await,
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(draw(state)) };
            match verb.as_str() {
                "refresh" => {}
                "more" => return more(state).await,
                "read" => {
                    let slug = data.as_str().unwrap_or_default().to_owned();
                    state["post"] = post(&slug).await.unwrap_or_else(|reason| json!({"slug": slug, "error": reason}));
                    return Ok(draw(state));
                }
                "back" => {
                    state["post"] = Value::Null;
                    return Ok(draw(state));
                }
                _ => return shared::common(ctx, &verb, &data).await.unwrap_or_else(|| Ok(sdk::unchanged())),
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = page("").await;
    if let Ok((_, next)) = &loaded {
        state["next"] = json!(next);
    }
    shared::keep(state, loaded.map(|(posts, _)| json!(posts)))?;
    Ok(draw(state))
}

async fn more(state: &mut Value) -> CoreResult {
    let next = ui::text(state, "next").to_owned();
    if next.is_empty() || !state["post"].is_null() {
        return Ok(sdk::unchanged());
    }
    let (posts, next) = page(&next).await?;
    let known: Vec<String> = shared::list(&state["data"]).iter().map(|post| ui::text(post, "slug").to_owned()).collect();
    if let Some(all) = state["data"].as_array_mut() {
        let fresh: Vec<_> = posts.into_iter().filter(|post| !known.iter().any(|slug| post["slug"] == *slug)).collect();
        // An answer that repeats itself would otherwise be loaded forever.
        let ended = fresh.is_empty() || all.len() + fresh.len() >= MAX_POSTS;
        all.extend(fresh);
        state["next"] = json!(if ended { String::new() } else { next });
    }
    Ok(draw(state))
}

/// One page of posts, newest first, and the cursor of the next page.
async fn page(cursor: &str) -> Result<(Vec<Value>, String), String> {
    let mut url = format!("{SITE}/api/v1/posts?limit={POSTS_PER_PAGE}");
    if !cursor.is_empty() {
        url.push_str(&format!("&cursor={}", sdk::encode_component(cursor)));
    }
    let reply = shared::json(&url).await?;
    let items = reply["posts"].as_array().ok_or("Substack did not return a list of posts")?;
    let mut posts: Vec<_> = items.iter().filter(|post| !ui::text(post, "slug").is_empty()).map(summary).collect();
    posts.sort_by_key(|post| -post["published"].as_i64().unwrap_or_default());
    Ok((posts, ui::bounded(ui::text(&reply, "nextCursor"), 2000)))
}

fn summary(post: &Value) -> Value {
    let words = post["wordcount"].as_u64().unwrap_or_default();
    json!({
        "slug": ui::text(post, "slug"),
        "title": ui::clean_line(ui::text(post, "title"), 600),
        "subtitle": ui::clean_line(ui::text(post, "subtitle"), 600),
        "published": feed::moment(ui::text(post, "post_date")),
        "words": words,
        "minutes": words.div_ceil(200),
        "likes": post["reaction_count"].as_u64().unwrap_or_default(),
        "comments": post["comment_count"].as_u64().unwrap_or_default(),
        "restacks": post["restacks"].as_u64().unwrap_or_default(),
    })
}

async fn post(slug: &str) -> Result<Value, String> {
    let reply = shared::json(&format!("{SITE}/api/v1/posts/{}", sdk::encode_component(slug))).await?;
    if ui::text(&reply, "slug") != slug {
        return Err("Substack returned another post".into());
    }
    let mut post = summary(&reply);
    let body = Doc::html(ui::text(&reply, "body_html")).markdown(ROOT, true);
    post["body"] = json!(ui::bounded(&body, 600_000));
    Ok(post)
}

fn address(slug: &str) -> String {
    format!("{SITE}/p/{}", sdk::encode_component(slug))
}

fn draw(state: &mut Value) -> Value {
    if !state["post"].is_null() {
        return draw_post(state);
    }
    let mut view = View::default();
    let posts = state["data"].take();
    let has_more = !ui::text(state, "next").is_empty();
    let children = if let Some(reason) = state["error"].as_str() {
        vec![shared::failed(&mut view, "Could not load the newsletter", reason)]
    } else if shared::list(&posts).is_empty() {
        let ids = [shared::refresh(&mut view), view.action("Open the Newsletter", "open", SITE)];
        vec![ui::empty("List.EmptyView", "No posts", "The newsletter has not published anything yet.", &ids)]
    } else {
        let mut every = vec![shared::refresh(&mut view)];
        if has_more {
            let id = view.action("Load Older Posts", "more", Value::Null);
            shared::key(&mut view, &id, "l", &["cmd"]);
            every.push(id);
        }
        shared::list(&posts).iter().map(|post| row(&mut view, post, &every)).collect()
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter posts", "__hasMore": has_more}), children);
    state["data"] = posts;
    view.finish(state, "Raycast Weekly", root)
}

fn row(view: &mut View, post: &Value, every: &[String]) -> Value {
    let (slug, title, subtitle) = (ui::text(post, "slug"), ui::text(post, "title"), ui::text(post, "subtitle"));
    let published = post["published"].as_i64().unwrap_or_default();
    let url = address(slug);
    let mut ids = vec![view.action("Read Post", "read", slug)];
    ids.extend(shared::link_ids(view, &url));
    let share = view.action("Copy Share Text", "copy", format!("{title}\n{url}"));
    shared::key(view, &share, "s", &["cmd", "shift"]);
    ids.push(share);
    ids.extend_from_slice(every);
    let day = shared::stamp(published);
    Row::new(slug, "📰", title)
        .set("subtitle", subtitle)
        .note(&format!("{} min", post["minutes"]))
        .note(&shared::ago(published))
        .words(&[day.as_str()])
        .actions(ids)
}

fn draw_post(state: &mut Value) -> Value {
    let mut view = View::default();
    let post = state["post"].clone();
    let url = address(ui::text(&post, "slug"));
    let back = shared::back(&mut view);
    let mut ids = shared::link_ids(&mut view, &url);
    if let Some(reason) = post["error"].as_str() {
        ids.insert(0, view.action("Try Again", "read", ui::text(&post, "slug")));
        let markdown = format!(
            "# Could not load this post\n\n{}\n\nTry again, or open it in the browser.",
            ui::escape_markdown(reason)
        );
        return view.finish(state, "Raycast Weekly", shared::detail(&markdown, vec![], Some(back), ids));
    }
    let title = ui::text(&post, "title");
    let subtitle = match ui::text(&post, "subtitle") {
        "" => String::new(),
        text => format!("*{}*\n\n---\n\n", ui::escape_markdown(text)),
    };
    let body = match ui::text(&post, "body") {
        "" => "This post has no text to show here. Open it in the browser.",
        text => text,
    };
    let markdown = format!("# {}\n\n{subtitle}{body}", ui::escape_markdown(title));
    let copy = view.action("Copy as Markdown", "copy", markdown.as_str());
    ids.push(copy);
    let count = |key: &str| post[key].as_u64().unwrap_or_default().to_string();
    let mut facts = vec![
        shared::label("Published", &shared::stamp(post["published"].as_i64().unwrap_or_default())),
        shared::label("Reading Time", &format!("{} min", count("minutes"))),
        shared::label("Words", &count("words")),
        shared::separator(),
        shared::label("Likes", &count("likes")),
        shared::label("Comments", &count("comments")),
        shared::label("Restacks", &count("restacks")),
    ];
    facts.extend(shared::web_link("Online", "Open in Browser", &url));
    view.finish(state, title, shared::detail(&markdown, facts, Some(back), ids))
}

async fn submit(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({}),
        ACTION => {}
        _ => return Ok(sdk::unchanged()),
    }
    let Some((verb, _)) = ui::route(state, payload).filter(|_| op == ACTION) else {
        return Ok(draw_form(state, &json!({}), &[]));
    };
    if verb == "clear" {
        // The app keeps what is typed for as long as a field keeps its id, so an empty form needs new ones.
        state["cleared"] = json!(state["cleared"].as_u64().unwrap_or_default() + 1);
        return Ok(draw_form(state, &json!({}), &[]));
    }
    let sent = |name| payload["formValues"][field_id(state, name)].clone();
    let values = &json!({"name": sent("name"), "email": sent("email"), "content": sent("content")});
    let problems = check(values);
    if !problems.is_empty() {
        return Ok(draw_form(state, values, &problems));
    }
    match verb.as_str() {
        "send" => {
            ui::checked(sdk::open(ctx, &mailto(values)).await?, "Tezbar could not open your email app")?;
            Ok(ui::toast("Your email app has the message", "Send it from there", true))
        }
        "copy-mailto" => ui::copy_text(ctx, &mailto(values), "Copied the email link").await,
        "copy-message" => ui::copy_text(ctx, &message(values), "Copied the message").await,
        _ => Ok(sdk::unchanged()),
    }
}

fn field_id(state: &Value, name: &str) -> String {
    match state["cleared"].as_u64() {
        Some(times) => format!("{name}-{times}"),
        None => name.to_owned(),
    }
}

fn check(values: &Value) -> Vec<(&'static str, String)> {
    let field = |name| ui::text(values, name).trim();
    let mut problems = vec![];
    if field("name").is_empty() {
        problems.push(("name", "Enter your name".into()));
    }
    if !is_email(field("email")) {
        problems.push(("email", "Enter an email address such as you@example.com".into()));
    }
    let length = field("content").chars().count();
    if length < MIN_CONTENT {
        problems.push(("content", format!("Write at least {MIN_CONTENT} characters ({length} so far)")));
    }
    problems
}

fn is_email(text: &str) -> bool {
    let Some((name, host)) = text.split_once('@') else { return false };
    let clean = |part: &str| !part.is_empty() && !part.contains(|c: char| c.is_whitespace() || c == '@');
    clean(name) && clean(host) && host.split_once('.').is_some_and(|(first, last)| !first.is_empty() && !last.is_empty())
}

fn message(values: &Value) -> String {
    let field = |name| ui::text(values, name).trim();
    format!("Name: {}\nEmail: {}\n\n{}", field("name"), field("email"), field("content"))
}

fn mailto(values: &Value) -> String {
    let subject = sdk::encode_component("RW: Content Submission");
    format!("mailto:{EDITORS}?subject={subject}&body={}", sdk::encode_component(&message(values)))
}

fn draw_form(state: &mut Value, values: &Value, problems: &[(&'static str, String)]) -> Value {
    let mut view = View::default();
    let ids = [
        view.submit("Write Email", "send", Value::Null),
        view.submit("Copy Email Link", "copy-mailto", Value::Null),
        view.submit("Copy Message", "copy-message", Value::Null),
        view.action("Clear Form", "clear", Value::Null),
    ];
    let field = |kind: &str, id: &str, title: &str, hint: &str| {
        let mut props = json!({
            "id": field_id(state, id),
            "title": title,
            "placeholder": hint,
            "defaultValue": ui::text(values, id),
        });
        if let Some((_, problem)) = problems.iter().find(|(name, _)| *name == id) {
            props["error"] = json!(problem);
        }
        ui::node(kind, props, vec![])
    };
    let children = vec![
        ui::node(
            "Form.Description",
            json!({"title": "Submit Content", "text": "Suggest something for Raycast Weekly, or tell the editors what you think of it."}),
            vec![],
        ),
        field("Form.TextField", "name", "Name", "Your name"),
        field("Form.TextField", "email", "Email", "you@example.com"),
        field("Form.TextArea", "content", "Content", "Your idea, suggestion or feedback"),
        ui::node("Form.Separator", json!({}), vec![]),
        ui::node(
            "Form.Description",
            json!({"title": "How it works", "text": format!("Tezbar opens your email app with a message to {EDITORS}. Nothing is sent until you send it there.")}),
            vec![],
        ),
    ];
    view.finish(state, "Submit Content", ui::node("Form", json!({"actionIds": ids}), children))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_addresses() {
        for good in ["a@b.co", "имя@пример.рф", "a.b+c@d.e.f"] {
            assert!(is_email(good), "{good}");
        }
        for bad in ["", "a", "a@b", "a@.b", "a@b.", "a b@c.d", "a@b@c.d", "@b.c"] {
            assert!(!is_email(bad), "{bad}");
        }
    }

    #[test]
    fn the_email_link_is_encoded() {
        let values = json!({"name": "Ann & Bo", "email": "a@b.co", "content": "Привет?\n#1"});
        let link = mailto(&values);
        assert!(link.starts_with("mailto:raycastweekly@substack.com?subject=RW%3A%20Content%20Submission&body=Name%3A%20Ann%20%26%20Bo%0AEmail"));
        assert!(link.ends_with("%3F%0A%231"));
        assert_eq!(check(&values).len(), 1);
        assert_eq!(check(&json!({})).len(), 3);
        assert!(check(&json!({"name": "Я", "email": "a@b.co", "content": "🎉".repeat(32)})).is_empty());
    }

    #[test]
    fn reading_time_is_rounded_up() {
        let post = summary(&json!({"slug": "a", "title": "T", "wordcount": 201, "post_date": "2026-05-09T03:40:25.119Z"}));
        assert_eq!((&post["minutes"], &post["likes"]), (&json!(2), &json!(0)));
        assert_eq!(summary(&json!({}))["minutes"], 0);
    }
}
