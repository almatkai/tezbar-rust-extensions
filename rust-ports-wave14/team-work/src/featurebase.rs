//! Featurebase: changelogs, help center articles, posts with comments, and users.
use crate::{
    html_text,
    kit::{self, array, aside, field, icon, id, note, refresh, show, tag, text, After, App, Fault, Page, Row, View},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STATES: [(&str, &str); 2] = [("live", "Published"), ("draft", "Draft")];
/// Remembers the chosen state of both lists.
const STORE: &str = "view";

struct Featurebase {
    preferences: Value,
    command: String,
}

/// What a form creates: screen, route, title of the form, and its text fields.
struct Kind {
    name: &'static str,
    route: &'static str,
    noun: &'static str,
    /// The id in the request, its label, its placeholder and whether it is required.
    fields: &'static [(&'static str, &'static str, &'static str, bool)],
}

const KINDS: [Kind; 4] = [
    Kind {
        name: "new-changelog",
        route: "changelog",
        noun: "Changelog",
        fields: &[("title", "Title", "What changed", true), ("markdownContent", "Markdown content", "Text of the changelog", true)],
    },
    Kind {
        name: "new-article",
        route: "help_center/articles",
        noun: "Article",
        fields: &[("title", "Title", "Title of the article", true), ("description", "Description", "Optional", false)],
    },
    Kind {
        name: "new-post",
        route: "posts",
        noun: "Post",
        fields: &[("title", "Title", "Title of the post", true), ("content", "Description", "Optional", false)],
    },
    Kind { name: "new-comment", route: "comment", noun: "Comment", fields: &[("content", "Comment", "Write a comment", true)] },
];

fn kind(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.name == name)
}

/// Comments with their replies behind them.
fn flatten(comments: &[Value], reply: bool, out: &mut Vec<Value>) {
    for comment in comments {
        out.push(json!({
            "id": comment["id"], "author": comment["author"], "authorId": comment["authorId"], "upvotes": comment["upvotes"],
            "picture": comment["authorPicture"], "reply": reply, "content": html_text::from_html(text(comment, "content")).markdown,
        }));
        flatten(array(&comment["replies"]), true, out);
    }
}

fn picture(raw: &Value, fallback: &str) -> Value {
    raw.as_str().and_then(web::safe_link).map_or_else(|| icon(fallback, "SecondaryText"), |url| json!({"source": url}))
}

impl Featurebase {
    fn organization(&self) -> Result<String, Fault> {
        let raw = kit::setting(&self.preferences, "organization_subdomain", "Organization Subdomain", "It is the part before .featurebase.app in your address.")?;
        kit::subdomain(&raw, "featurebase.app").ok_or_else(|| Fault::setup("Subdomain Not Valid", "Enter only the part before .featurebase.app, for example acme.", None))
    }

    fn site(&self, path: &str) -> String {
        format!("https://{}.featurebase.app/{path}", self.organization().unwrap_or_default())
    }

    async fn call(&self, method: Method, path: &str, body: Value) -> Result<Value, Fault> {
        self.organization()?;
        let key = kit::setting(&self.preferences, "api_key", "API Key", "You find it in Featurebase under Settings, API.")?;
        let request = || {
            let request = web::Request::new(method.clone(), format!("https://do.featurebase.app/v2/{path}")).header("X-API-Key", &key).header("Accept", "application/json").limit(12 * 1024 * 1024);
            if body.is_null() { request } else { request.body(web::Body::Json(body.clone())) }
        };
        let reply = if method == Method::GET { kit::read(request).await? } else { kit::write(request()).await? };
        kit::answer(reply, &[&key])
    }

    async fn results(&self, path: &str, screen: &mut Value) -> Result<Vec<Value>, Fault> {
        let page = kit::page_number(screen);
        let mark = if path.contains('?') { '&' } else { '?' };
        let body = self.call(Method::GET, &format!("{path}{mark}page={page}&limit=20"), Value::Null).await?;
        let rows = kit::listed(&body, "/results")?;
        let limit = body["limit"].as_u64().filter(|n| *n > 0).unwrap_or(20);
        let more = !rows.is_empty() && body["totalResults"].as_u64().unwrap_or(0) > page.saturating_mul(limit);
        screen["more"] = if more { json!(page + 1) } else { Value::Null };
        Ok(rows)
    }

    /// The chosen state of a list. A new choice is remembered.
    async fn state(&self, ctx: &ExtensionContext, screen: &mut Value) -> &'static str {
        let known = |raw: &str| STATES.iter().map(|(value, _)| *value).find(|value| *value == raw);
        let command = self.command.clone();
        if let Some(chosen) = known(text(screen, "state")) {
            // Only a convenience: without it the list opens with published entries.
            let _ = sdk::update_store(ctx, STORE, move |store| {
                store[command] = json!(chosen);
                Ok(())
            })
            .await;
            return chosen;
        }
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let chosen = known(text(&saved, &self.command)).unwrap_or("live");
        screen["state"] = json!(chosen);
        chosen
    }

    fn draw_changelogs(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let new = view.action("New Changelog", "push", json!({"name": "new-changelog"}));
        let mut children: Vec<Value> = array(&screen["rows"])
            .iter()
            .map(|entry| {
                let (key, title) = (id(&entry["id"]), show(&entry["title"]));
                let content = entry["featuredImage"].as_str().and_then(web::safe_link).map_or_else(|| json!({"color": "#3A3F55"}), |url| json!({"source": url}));
                let state = if entry["state"] == "draft" { "Draft" } else { "Published" };
                let day = kit::stamp(text(entry, "date"));
                let about = [state, &day].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                let actions = vec![
                    view.action("Open in Browser", "open", self.site(&format!("dashboard/changelog/{}", enc(&key)))),
                    new.clone(),
                    again.clone(),
                    kit::danger(view, "Delete Changelog", "delete", json!({"kind": "changelog", "id": key, "title": title})),
                ];
                ui::node("Grid.Item", json!({
                    "id": format!("changelog-{key}"), "title": if title.is_empty() { "Untitled" } else { &title },
                    "subtitle": about,
                    "content": content, "actionIds": actions,
                }), vec![])
            })
            .collect();
        if children.is_empty() {
            children.push(ui::empty("Grid.EmptyView", "No Changelogs", "Create one to tell people what is new.", &[new, again]));
        }
        let mut props = kit::paged("Search changelogs", screen);
        props["columns"] = json!(4);
        props["searchBarAccessory"] = kit::choice(view, "State", "state", text(screen, "state"), true, &STATES);
        Page::new("Changelogs", ui::node("Grid", props, children))
    }

    fn draw_articles(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let new = view.action("New Article", "push", json!({"name": "new-article"}));
        let children = array(&screen["rows"])
            .iter()
            .map(|article| {
                let (key, title) = (id(&article["articleId"]), show(&article["title"]));
                let draft = article["state"] == "draft";
                let actions = vec![
                    view.action("Open in Browser", "open", self.site(&format!("dashboard/articles/{}", enc(&key)))),
                    new.clone(),
                    again.clone(),
                    kit::danger(view, "Delete Article", "delete", json!({"kind": "article", "id": key, "title": title})),
                ];
                Row {
                    id: &format!("article-{key}"),
                    title: &title,
                    icon: icon("book", "SecondaryText"),
                    accessories: vec![if draft { tag("Draft", "yellow") } else { tag("Published", "green") }],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Articles", "There are no articles in this state.", &[new, again]);
        let mut props = kit::paged("Search articles", screen);
        props["searchBarAccessory"] = kit::choice(view, "State", "state", text(screen, "state"), true, &STATES);
        Page::new("Help Center", kit::list(children, props))
    }

    fn draw_posts(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let new = view.action("Create Post", "push", json!({"name": "new-post"}));
        kit::key(view, "n");
        let children = array(&screen["rows"])
            .iter()
            .map(|post| {
                let (key, title) = (id(&post["id"]), show(&post["title"]));
                let (status, board) = (show(&post["postStatus"]["name"]), show(&post["postCategory"]["category"]));
                let target = json!({"id": key, "title": title, "status": status, "board": board, "email": post["authorEmail"]});
                let comments = match post["commentCount"].as_u64().unwrap_or(0) {
                    0 => String::new(),
                    1 => "1 comment".into(),
                    n => format!("{n} comments"),
                };
                let mut actions = vec![view.action("View Comments", "push", json!({"name": "comments", "post": target}))];
                if !text(post, "slug").is_empty() {
                    actions.push(view.action("Open in Browser", "open", self.site(&format!("p/{}", enc(text(post, "slug"))))));
                }
                actions.extend([
                    new.clone(),
                    again.clone(),
                    kit::danger(view, "Delete Post", "delete", json!({"kind": "post", "id": key, "title": title})),
                ]);
                Row {
                    id: &format!("post-{key}"),
                    title: &title,
                    subtitle: &kit::stamp(text(post, "date")),
                    icon: icon("light-bulb", "SecondaryText"),
                    accessories: vec![note(comments), tag(board.clone(), "SecondaryText"), tag(status.clone(), kit::tint(text(&post["postStatus"], "color")))],
                    keywords: vec![board, status],
                    actions,
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Posts", "Posts on your feedback boards appear here.", &[new, again]);
        Page::new("Feedback", kit::list(children, kit::paged("Search posts", screen)))
    }

    fn draw_comments(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let post = &screen["post"];
        let new = view.action("New Comment", "push", json!({"name": "new-comment", "post": post}));
        let mut children = vec![];
        for comment in array(&screen["rows"]) {
            let (key, author) = (id(&comment["id"]), show(&comment["author"]));
            let actions = vec![new.clone(), again.clone(), kit::danger(view, "Delete Comment", "delete", json!({"kind": "comment", "id": key, "title": author}))];
            let mut item = Row {
                id: &format!("comment-{key}"),
                title: if author.is_empty() { "Anonymous" } else { &author },
                icon: picture(&comment["picture"], "speech-bubble"),
                accessories: vec![note(if comment["reply"] == true { "Reply" } else { "" })],
                actions,
                ..Row::default()
            }
            .build();
            aside(&mut item, text(comment, "content"), &[
                ("Upvotes", show(&comment["upvotes"])),
                ("Status", show(&post["status"])),
                ("Board", show(&post["board"])),
                ("Author", author),
                ("User ID", show(&comment["authorId"])),
                ("Post author email", show(&post["email"])),
            ]);
            children.push(item);
        }
        let any = !children.is_empty();
        let children = kit::rows_or(children, "No Comments", "Nobody has commented on this post.", &[new, again]);
        let mut props = kit::paged("Search comments", screen);
        props["isShowingDetail"] = json!(any);
        Page::new(format!("Comments on {}", show(&post["title"])), kit::list(children, props))
    }

    fn draw_users(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let children = array(&screen["rows"])
            .iter()
            .map(|user| {
                let (name, mail) = (show(&user["name"]), show(&user["email"]));
                let mut actions = vec![];
                if !mail.is_empty() {
                    actions.push(kit::copy(view, "Copy Email Address", &mail, "Email address copied"));
                }
                if !name.is_empty() {
                    actions.push(kit::copy(view, "Copy Name", &name, "Name copied"));
                }
                actions.push(again.clone());
                Row { id: &format!("user-{}", id(&user["id"])), title: if name.is_empty() { "Anonymous" } else { &name }, subtitle: &mail, icon: picture(&user["profilePicture"], "person"), actions, ..Row::default() }.build()
            })
            .collect();
        let children = kit::rows_or(children, "No Users", "No user matches.", &[again]);
        Page::new("Users", kit::list(children, kit::searched("Search users", screen)))
    }

    fn draw_form(kind: &Kind, screen: &Value, view: &mut View) -> Page {
        let save = view.submit(&format!("Create {}", kind.noun), "create", Value::Null);
        let mut fields = vec![];
        if kind.name == "new-post" {
            let boards: Vec<Value> = array(&screen["boards"]).iter().map(|board| json!([board, board])).collect();
            let first = screen["boards"][0].clone();
            fields.push(field("Dropdown", "category", "Board", screen, first, json!({"options": boards})));
        }
        for (name, title, hint, required) in kind.fields {
            let long = matches!(*name, "content" | "markdownContent");
            let element = if long { "TextArea" } else { "TextField" };
            fields.push(field(element, name, title, screen, json!(""), json!({"placeholder": hint, "required": required})));
        }
        Page::new(format!("New {}", kind.noun), kit::form(fields, vec![save]))
    }

    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let kind = kind(text(screen, "name")).ok_or("This form is no longer open")?;
        let values = &payload["formValues"];
        let mut body = json!({});
        let mut errors = vec![];
        for (name, title, _, required) in kind.fields {
            let value = text(values, name).trim();
            if value.is_empty() && *required {
                errors.push((*name, format!("{title} is required")));
            }
            body[name] = json!(value);
        }
        if kind.name == "new-post" {
            let board = text(values, "category");
            if !array(&screen["boards"]).iter().any(|known| known == board) {
                errors.push(("category", "Choose a board".into()));
            }
            body["category"] = json!(board);
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        if kind.name == "new-comment" {
            body["submissionId"] = screen["post"]["id"].clone();
        }
        let title = ui::clean_line(text(values, "title"), 200);
        let question = format!("Create this {}?", kind.noun.to_lowercase());
        let message = format!("It is sent to {}.featurebase.app, where other people may see it.", self.organization()?);
        if !kit::confirm(ctx, &question, &message, "Create").await? {
            return Ok(After::Redraw);
        }
        self.call(Method::POST, kind.route, body).await?;
        Ok(After::Done(format!("{} Created", kind.noun), title))
    }

    async fn delete(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let (what, key, title) = (text(data, "kind"), text(data, "id"), text(data, "title"));
        let question = if what == "comment" { format!("Delete the comment by {title}?") } else { format!("Delete the {what} “{title}”?") };
        if !kit::confirm(ctx, &question, "This cannot be undone.", "Delete").await? {
            return Ok(After::Stay);
        }
        let body = json!({"id": key});
        match what {
            "article" => self.call(Method::DELETE, &format!("help_center/articles/{}", enc(key)), Value::Null).await?,
            "changelog" => self.call(Method::DELETE, "changelog", body).await?,
            "comment" => self.call(Method::DELETE, "comment", body).await?,
            _ => self.call(Method::DELETE, "posts", body).await?,
        };
        Ok(After::Changed(format!("{} Deleted", kit::title_case(what)), title.to_owned()))
    }
}

impl App for Featurebase {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command, "server": self.command == "manage-users"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let rows = match text(screen, "name") {
            "manage-changelogs" => {
                let state = self.state(ctx, screen).await;
                self.results(&format!("changelog?state={state}"), screen).await?
            }
            "manage-help-center" => {
                let state = self.state(ctx, screen).await;
                self.results(&format!("help_center/articles?state={state}"), screen).await?
            }
            "manage-feedback" => self.results("posts", screen).await?,
            "manage-users" => {
                let words = text(screen, "query").trim().to_owned();
                let path = if words.is_empty() { "organization/identifyUser/query".into() } else { format!("organization/identifyUser/query?{}", kit::query(&[("q", &words)])) };
                self.results(&path, screen).await?
            }
            "comments" => {
                let path = format!("comment?submissionId={}", enc(text(&screen["post"], "id")));
                let mut rows = vec![];
                flatten(&self.results(&path, screen).await?, false, &mut rows);
                rows
            }
            "new-post" => {
                let boards = kit::listed(&self.call(Method::GET, "boards", Value::Null).await?, "/results")?;
                let names: Vec<String> = boards.iter().map(|b| text(b, "category").to_owned()).filter(|n| !n.is_empty()).collect();
                if names.is_empty() {
                    return Err(Fault::titled("No Boards", "Create a feedback board in Featurebase first."));
                }
                screen["boards"] = json!(names);
                return Ok(());
            }
            _ => return Ok(()),
        };
        kit::collect(screen, rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let name = text(screen, "name");
        if let Some(kind) = kind(name) {
            return Self::draw_form(kind, screen, view);
        }
        match name {
            "manage-changelogs" => self.draw_changelogs(screen, view),
            "manage-help-center" => self.draw_articles(screen, view),
            "manage-users" => Self::draw_users(screen, view),
            "comments" => Self::draw_comments(screen, view),
            _ => self.draw_posts(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "create" => self.create(ctx, payload, screen).await,
            "delete" => self.delete(ctx, &data).await,
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Featurebase { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_follow_their_comment_as_plain_text() {
        let comments = json!([
            {"id": 1, "author": "A", "content": "<p>Привет <b>x</b></p><script>bad()</script>", "replies": [{"id": 2, "content": "# no"}]},
            {"id": 3},
        ]);
        let mut rows = vec![];
        flatten(array(&comments), false, &mut rows);
        assert_eq!(rows.iter().map(|r| (id(&r["id"]), r["reply"] == true)).collect::<Vec<_>>(), [("1".to_owned(), false), ("2".to_owned(), true), ("3".to_owned(), false)]);
        assert!(text(&rows[0], "content").contains("Привет") && !text(&rows[0], "content").contains("bad"));
        assert_eq!(rows[1]["content"], "\\# no");
    }

    #[test]
    fn every_form_has_a_required_field() {
        assert!(KINDS.iter().all(|k| k.fields.iter().any(|f| f.3)));
        assert!(kind("comments").is_none());
    }
}
