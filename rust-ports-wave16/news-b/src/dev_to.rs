//! DEV Community: own articles, writing and changing them, and the reading list.
use crate::{markup, shared::{self, Row, ACTION, MORE, REFRESH, RUN}};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{self, Body, Request}};

const API: &str = "https://dev.to/api/";
const KEYS: &str = "https://dev.to/settings/extensions";
const PER_PAGE: usize = 30;
const MAX_ROWS: usize = 300;
/// DEV refuses an article with more tags.
const MAX_TAGS: usize = 4;
/// Offered when the public list of tags cannot be loaded.
const COMMON_TAGS: &[&str] = &["tutorial", "webdev", "javascript", "beginners", "programming", "python", "ai", "productivity", "devops", "discuss"];

struct Task<'a> {
    ctx: &'a ExtensionContext,
    command: &'a str,
    key: String,
    copy_first: bool,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let copy_first = shared::pref(payload, "primary-action") == "copy";
    let task = Task { ctx, command, key: shared::pref(payload, "access-token"), copy_first };
    if task.key.is_empty() {
        return match (op, ui::route(state, payload)) {
            (ACTION, Some((verb, data))) => shared::common(ctx, &verb, &data).await,
            _ => Ok(shared::setup(
                state,
                "DEV Community",
                "Generate an API key at the bottom of the Extensions page on DEV and paste it as “Personal Access Token” in the settings.",
                Some(("Get a Key", KEYS)),
            )),
        };
    }
    match op {
        RUN => {
            *state = json!({});
            if command == "create-article" {
                task.write(state, Value::Null).await;
                return Ok(task.draw(state));
            }
            task.load(state).await
        }
        REFRESH => task.load(state).await,
        MORE if state["screen"].is_null() && state["more"] == true => task.more(state).await,
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) => task.act(state, &verb, data, &payload["formValues"]).await,
            None => Ok(task.draw(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

/// An own article, with everything the form needs.
fn own(item: &Value) -> Option<Value> {
    let url = web::safe_link(ui::text(item, "url"))?;
    let published = item["published"] == true;
    let count = |name: &str| item[name].as_u64().unwrap_or_default();
    Some(json!({
        "id": item["id"].as_u64()?,
        "title": ui::clean_line(ui::text(item, "title"), 600),
        // A draft can only be seen by its author, in the editor.
        "link": if published { url } else { format!("{}/edit", url.trim_end_matches('/')) },
        "published": published,
        "at": moment(item, &["published_at", "published_timestamp"]),
        "tags": tags(item),
        "body": ui::text(item, "body_markdown"),
        "facts": [count("page_views_count"), count("public_reactions_count"), count("comments_count")],
    }))
}

/// An article of somebody else from the reading list.
fn saved(item: &Value) -> Option<Value> {
    let item = &item["article"];
    Some(json!({
        "id": item["id"].as_u64()?,
        "title": ui::clean_line(ui::text(item, "title"), 600),
        "link": web::safe_link(ui::text(item, "url")).or_else(|| web::safe_link(&format!("https://dev.to{}", ui::text(item, "path"))))?,
        "about": ui::clean_line(ui::text(item, "description"), 1000),
        "author": ui::clean_line(ui::text(&item["user"], "name"), 200),
        "at": moment(item, &["published_at", "published_timestamp", "created_at"]),
        "tags": tags(item),
        "picture": web::safe_link(ui::text(item, "cover_image")).unwrap_or_default(),
        "minutes": item["reading_time_minutes"].as_u64(),
        "facts": [Value::Null, item["public_reactions_count"], item["comments_count"]],
    }))
}

fn moment(item: &Value, names: &[&str]) -> i64 {
    names.iter().map(|name| crate::feed::moment(ui::text(item, name))).find(|time| *time > 0).unwrap_or_default()
}

/// The service gives tags as a list or as one text, depending on the address.
fn tags(item: &Value) -> Vec<String> {
    let known = [&item["tag_list"], &item["tags"]];
    let all: Vec<&str> = known.iter().find_map(|value| value.as_array()).map_or_else(
        || known.iter().find_map(|value| value.as_str()).unwrap_or_default().split(',').collect(),
        |list| list.iter().filter_map(Value::as_str).collect(),
    );
    all.into_iter().map(|tag| ui::clean_line(tag, 60)).filter(|tag| !tag.is_empty()).take(20).collect()
}

impl Task<'_> {
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        let mut request = Request::new(method, format!("{API}{path}")).header("api-key", &self.key);
        if let Some(body) = body {
            request = request.body(Body::Json(body));
        }
        let reply = request.header("Accept", "application/vnd.forem.api-v1+json").limit(12 * 1024 * 1024).timeout(20).send().await?;
        if reply.status == 422 {
            // DEV says what is wrong with the article, for example a title that was used just now.
            let reason = ui::clean_line(ui::text(&reply.json().unwrap_or_default(), "error"), 300);
            return Err(if reason.is_empty() { "DEV did not accept the article".into() } else { format!("DEV did not accept this: {reason}") });
        }
        reply.success()?.json()
    }

    async fn page(&self, page: u64) -> Result<(Vec<Value>, bool), String> {
        let (path, read): (_, fn(&Value) -> Option<Value>) =
            if self.command == "search-reading-list" { ("readinglist", saved) } else { ("articles/me/all", own) };
        let data = self.call(Method::GET, &format!("{path}?page={page}&per_page={PER_PAGE}"), None).await?;
        let items = data.as_array().ok_or("DEV did not return a list of articles")?;
        Ok((items.iter().filter_map(read).collect(), items.len() >= PER_PAGE))
    }

    async fn load(&self, state: &mut Value) -> CoreResult {
        if !state["screen"].is_null() {
            return Ok(sdk::unchanged());
        }
        let loaded = self.page(1).await.map(|(articles, more)| {
            state["page"] = json!(1);
            state["more"] = json!(more);
            json!(articles)
        });
        shared::keep(state, loaded)?;
        Ok(self.draw(state))
    }

    async fn more(&self, state: &mut Value) -> CoreResult {
        let next = state["page"].as_u64().unwrap_or(1) + 1;
        let (articles, more) = self.page(next).await?;
        let mut all = shared::list(&state["data"]).to_vec();
        let before = all.len();
        for article in articles {
            if !all.iter().any(|known| known["id"] == article["id"]) {
                all.push(article);
            }
        }
        state["page"] = json!(next);
        state["more"] = json!(more && all.len() > before && all.len() < MAX_ROWS);
        state["data"] = json!(all);
        Ok(self.draw(state))
    }

    async fn act(&self, state: &mut Value, verb: &str, data: Value, form: &Value) -> CoreResult {
        let article = || shared::list(&state["data"]).iter().find(|article| article["id"] == data).cloned().ok_or("This article is no longer in the list");
        match verb {
            "refresh" => return self.load(state).await,
            "new" => self.write(state, Value::Null).await,
            "edit" => {
                let article = article()?;
                self.write(state, article).await;
            }
            "copy-body" => return ui::copy_text(self.ctx, ui::text(&article()?, "body"), "Article copied").await,
            "paste-body" => {
                let text = json!({"text": ui::text(&article()?, "body")});
                ui::checked(self.ctx.host("host.clipboard.pasteText", text).await?, "Tezbar could not paste the text")?;
                return Ok(ui::hud("Pasted"));
            }
            "details" => {
                let article = article()?;
                let full = self.call(Method::GET, &format!("articles/{}", article["id"]), None).await?;
                state["text"] = json!(shared::shorten(&markup::markdown(ui::text(&full, "body_html")), 200_000));
                state["article"] = article;
                state["screen"] = json!("details");
            }
            "back" => {
                state["screen"] = Value::Null;
                // The list may be out of date after an article was written.
                if state["stale"] == true || state["data"].is_null() {
                    state["stale"] = json!(false);
                    return self.load(state).await;
                }
            }
            "save" => return self.save(state, form).await,
            _ => return shared::common(self.ctx, verb, &data).await,
        }
        Ok(self.draw(state))
    }

    /// Opens the form, empty or with an article.
    async fn write(&self, state: &mut Value, article: Value) {
        if shared::list(&state["known"]).is_empty() {
            let data = shared::json(&format!("{API}tags?per_page=100")).await.unwrap_or_default();
            let names: Vec<_> = shared::list(&data).iter().map(|tag| ui::clean_line(ui::text(tag, "name"), 60)).filter(|name| !name.is_empty()).collect();
            state["known"] = if names.is_empty() { json!(COMMON_TAGS) } else { json!(names) };
        }
        // The app keeps typed text while the names of the fields stay the same.
        state["form"] = json!(state["form"].as_u64().unwrap_or_default() + 1);
        state["article"] = article;
        state["screen"] = json!("form");
    }

    async fn save(&self, state: &mut Value, form: &Value) -> CoreResult {
        let number = state["form"].as_u64().unwrap_or_default();
        let field = |name: &str| form[format!("{name}-{number}")].clone();
        let (title, body) = (field("title"), field("body"));
        let (title, body) = (title.as_str().unwrap_or_default().trim(), body.as_str().unwrap_or_default());
        if title.is_empty() || body.trim().is_empty() {
            return Err("Fill in a title and the text of the article".into());
        }
        let picked = field("tags");
        let tags: Vec<_> = shared::list(&picked).iter().filter_map(Value::as_str).filter(|tag| !tag.is_empty()).collect();
        if tags.len() > MAX_TAGS {
            return Err(format!("DEV allows at most {MAX_TAGS} tags"));
        }
        let old = state["article"].clone();
        let visible = old["published"] == true;
        let publish = visible || field("published") == "true";
        if publish {
            let (question, message, button) = if visible {
                ("Update the published article?", "Everyone on DEV sees the new version at once.", "Update Article")
            } else {
                ("Publish this article?", "Everyone can read it on DEV, and your followers may be notified.", "Publish")
            };
            if !shared::confirm(self.ctx, question, message, button).await? {
                return Ok(sdk::unchanged());
            }
        }
        let content = json!({"article": {"title": title, "published": publish, "body_markdown": body, "tags": tags}});
        let result = match old["id"].as_u64() {
            Some(id) => self.call(Method::PUT, &format!("articles/{id}"), Some(content)).await,
            None => self.call(Method::POST, "articles", Some(content)).await,
        };
        let answer = result.map_err(|reason| match old["id"].as_u64() {
            // The request may have arrived although no answer came back.
            None if reason.contains("reach") || reason.contains("too long") || reason.contains("dropped") => {
                format!("{reason} Look at your DEV dashboard before you try again, or the article may exist twice.")
            }
            _ => reason,
        })?;
        let link = web::safe_link(ui::text(&answer, "url")).unwrap_or_default();
        state["done"] = json!({
            "title": title,
            "link": if publish || link.is_empty() { link } else { format!("{}/edit", link.trim_end_matches('/')) },
            "text": match (old["id"].is_null(), publish) {
                (true, true) => "The article is published.",
                (true, false) => "The draft is saved. Only you can see it.",
                (false, true) => "The published article is updated.",
                (false, false) => "The draft is updated. Only you can see it.",
            },
        });
        state["screen"] = json!("done");
        state["stale"] = json!(true);
        Ok(self.draw(state))
    }

    fn draw(&self, state: &mut Value) -> Value {
        match ui::text(state, "screen") {
            "form" => self.draw_form(state),
            "done" => self.draw_done(state),
            "details" => draw_details(state),
            _ => self.draw_list(state),
        }
    }

    fn draw_list(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        let all = state["data"].take();
        let articles = shared::list(&all);
        let reading = self.command == "search-reading-list";
        let failure = state["error"].as_str().map(str::to_owned);
        let filled = failure.is_none() && !articles.is_empty();
        let children = if let Some(reason) = failure {
            vec![shared::failed(&mut view, "Could not load DEV", &reason)]
        } else if articles.is_empty() {
            let ids = [view.action("Write Article", "new", Value::Null), shared::refresh(&mut view)];
            let text = if reading { "Your reading list on DEV is empty." } else { "You have not written anything on DEV yet." };
            vec![ui::empty("List.EmptyView", "No articles", text, &ids)]
        } else if reading {
            articles.iter().map(|article| saved_row(&mut view, article, articles.len())).collect()
        } else {
            let mut section = |title: &str, published: bool| {
                let part = articles.iter().filter(|article| article["published"] == published);
                let rows: Vec<_> = part.map(|article| self.own_row(&mut view, article, articles.len())).collect();
                (!rows.is_empty()).then(|| ui::section(title, rows))
            };
            [section("Published", true), section("Drafts", false)].into_iter().flatten().collect()
        };
        state["data"] = all;
        let props = json!({
            "searchBarPlaceholder": if reading { "Filter your reading list" } else { "Filter your articles" },
            "isShowingDetail": filled,
            "__hasMore": filled && state["more"] == true,
        });
        view.finish(state, if reading { "DEV Reading List" } else { "My DEV Articles" }, ui::node("List", props, children))
    }

    fn own_row(&self, view: &mut View, article: &Value, rows: usize) -> Value {
        let (id, link) = (&article["id"], ui::text(article, "link"));
        let mut ids: Vec<_> = shared::open_action(view, "Open in Browser", link).into_iter().collect();
        let mut text = [("Paste Article", "paste-body"), ("Copy Article", "copy-body")];
        if self.copy_first {
            text.reverse();
        }
        ids.extend(text.map(|(title, verb)| view.action(title, verb, id.clone())));
        ids.push(link_copy(view, link));
        ids.push(with_key(view, "Edit Article", "edit", id.clone(), "e"));
        ids.push(with_key(view, "New Article", "new", Value::Null, "n"));
        ids.push(shared::refresh(view));
        Row::new(id.to_string(), if article["published"] == true { "📄" } else { "✏️" }, ui::text(article, "title"))
            .note(&shared::ago(article["at"].as_i64().unwrap_or_default()))
            .pane(&shared::pane_text(ui::text(article, "body"), rows), facts(article))
            .actions(ids)
    }

    fn draw_form(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        let article = &state["article"];
        let (old, visible) = (!article.is_null(), article["published"] == true);
        let number = state["form"].as_u64().unwrap_or_default();
        let input = |kind: &str, name: &str, title: &str, value: &str, hint: &str| {
            let id = format!("{name}-{number}");
            ui::node(kind, json!({"id": id, "title": title, "defaultValue": value, "placeholder": hint, "required": true}), vec![])
        };
        let chosen = if old { shared::list(&article["tags"]).to_vec() } else { vec![json!("tutorial")] };
        let mut options = chosen.clone();
        options.extend(shared::list(&state["known"]).iter().filter(|name| !chosen.contains(name)).cloned());
        let options = options.iter().map(|name| ui::node("Form.TagPicker.Item", json!({"value": name, "title": name}), vec![]));
        let mut fields = vec![
            input("Form.TextField", "title", "Title", ui::text(article, "title"), "What the article is about"),
            input("Form.TextArea", "body", "Text", ui::text(article, "body"), "Markdown"),
            ui::node(
                "Form.TagPicker",
                json!({"id": format!("tags-{number}"), "title": "Tags", "defaultValue": chosen, "info": "At most four"}),
                options.collect(),
            ),
        ];
        if !visible {
            let options = [("false", "Draft, only for me"), ("true", "Public, for everyone")];
            let options = options.map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
            let props = json!({"id": format!("published-{number}"), "title": "Visibility", "defaultValue": "false"});
            fields.push(ui::node("Form.Dropdown", props, options.to_vec()));
        }
        let ids = [view.submit(if old { "Update Article" } else { "Save Article" }, "save", Value::Null)];
        let mut props = json!({"actionIds": ids});
        if self.command != "create-article" {
            props["backActionId"] = json!(shared::back(&mut view));
        }
        view.finish(state, if old { "Edit Article" } else { "New Article" }, ui::node("Form", props, fields))
    }

    fn draw_done(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        let link = ui::text(&state["done"], "link");
        let mut ids = shared::link_ids(&mut view, link);
        ids.push(view.action("Write Another Article", "new", Value::Null));
        let back = (self.command != "create-article").then(|| shared::back(&mut view));
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(ui::text(&state["done"], "title")), ui::text(&state["done"], "text"));
        view.finish(state, "Article Saved", shared::detail(&markdown, vec![], back, ids))
    }
}

fn with_key(view: &mut View, title: &str, verb: &str, data: Value, letter: &str) -> String {
    let id = view.action(title, verb, data);
    shared::key(view, &id, letter, &["cmd"]);
    id
}

fn link_copy(view: &mut View, link: &str) -> String {
    with_key(view, "Copy Link", "copy", json!(link), "l")
}

fn facts(article: &Value) -> Vec<Value> {
    let count = |index: usize| article["facts"][index].as_u64().map(|count| count.to_string()).unwrap_or_default();
    let minutes = article["minutes"].as_u64().map(|minutes| format!("{minutes} min")).unwrap_or_default();
    let facts = [
        shared::fact("Author", ui::text(article, "author")),
        shared::tags("Tags", shared::list(&article["tags"])),
        shared::fact("Published", &shared::stamp(article["at"].as_i64().unwrap_or_default())),
        shared::fact("Reading Time", &minutes),
        shared::fact("Views", &count(0)),
        shared::fact("Reactions", &count(1)),
        shared::fact("Comments", &count(2)),
    ];
    facts.into_iter().flatten().collect()
}

fn saved_row(view: &mut View, article: &Value, rows: usize) -> Value {
    let link = ui::text(article, "link");
    let mut ids: Vec<_> = shared::open_action(view, "Open in Browser", link).into_iter().collect();
    ids.push(with_key(view, "Show Details", "details", article["id"].clone(), "d"));
    ids.push(link_copy(view, link));
    ids.push(with_key(view, "New Article", "new", Value::Null, "n"));
    ids.push(shared::refresh(view));
    let picture = markup::image("", ui::text(article, "picture")).map(|image| format!("{image}\n\n")).unwrap_or_default();
    let about = ui::escape_markdown(ui::text(article, "about"));
    Row::new(article["id"].to_string(), "🔖", ui::text(article, "title"))
        .note(&shared::ago(article["at"].as_i64().unwrap_or_default()))
        .words(&[ui::text(article, "author")])
        .pane(&format!("{picture}{}", shared::pane_text(&about, rows)), facts(article))
        .actions(ids)
}

fn draw_details(state: &mut Value) -> Value {
    let mut view = View::default();
    let back = shared::back(&mut view);
    let article = &state["article"];
    let title = ui::text(article, "title").to_owned();
    let ids = shared::link_ids(&mut view, ui::text(article, "link"));
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(&title), ui::text(state, "text"));
    let page = shared::detail(&markdown, facts(article), Some(back), ids);
    view.finish(state, &title, page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_open_in_the_editor() {
        let draft = own(&json!({"id": 1, "title": "Да 🎉", "url": "https://dev.to/me/x-temp-slug-1", "published": false, "tag_list": ["a", " b "]})).unwrap();
        assert_eq!((&draft["link"], &draft["tags"]), (&json!("https://dev.to/me/x-temp-slug-1/edit"), &json!(["a", "b"])));
        assert_eq!(own(&json!({"id": 1, "url": "javascript:x"})), None);
    }

    #[test]
    fn saved_articles() {
        let read = saved(&json!({"id": 5, "article": {"id": 2, "title": "T", "path": "/a/b", "tags": "x, y,", "published_at": "2026-12-23T12:00:00Z"}})).unwrap();
        assert_eq!((&read["id"], &read["link"], &read["tags"]), (&json!(2), &json!("https://dev.to/a/b"), &json!(["x", "y"])));
        assert_eq!(read["at"], json!(1_798_027_200_000_i64));
        assert_eq!(saved(&json!({"id": 5})), None);
    }
}
