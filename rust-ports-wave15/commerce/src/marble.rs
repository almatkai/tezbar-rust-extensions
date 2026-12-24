//! Marble CMS: posts, authors, categories and tags.
use crate::kit::{self, answer, array, id, Fault, After, App, Page, Row, View};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

const API: &str = "https://api.marblecms.com/v1";
const KEY_HELP: &str = "Create an API key in your Marble workspace settings and set it in the extension settings.";

/// One kind of entry: its path, its name for one, and its form fields.
struct Kind {
    path: &'static str,
    one: &'static str,
    /// id, title, control, example
    fields: &'static [(&'static str, &'static str, &'static str, &'static str)],
}

const KINDS: [Kind; 4] = [
    Kind {
        path: "posts",
        one: "post",
        fields: &[
            ("title", "Title", "TextField", "My New Post"),
            ("slug", "Slug", "TextField", "my-new-post"),
            ("description", "Description", "TextArea", "What the post is about"),
            ("content", "Content", "TextArea", "Markdown is supported"),
            ("coverImage", "Cover Image URL", "TextField", "https://example.com/image.png"),
        ],
    },
    Kind {
        path: "authors",
        one: "author",
        fields: &[
            ("name", "Name", "TextField", "Aigerim Sadykova"),
            ("slug", "Slug", "TextField", "aigerim-sadykova"),
            ("bio", "Bio", "TextArea", "A few words about the author"),
            ("role", "Role", "TextField", "Editor"),
            ("email", "Email", "TextField", "name@example.com"),
            ("image", "Image URL", "TextField", "https://example.com/avatar.png"),
        ],
    },
    Kind {
        path: "categories",
        one: "category",
        fields: &[("name", "Name", "TextField", "Technology"), ("slug", "Slug", "TextField", "technology"), ("description", "Description", "TextArea", "What belongs here")],
    },
    Kind {
        path: "tags",
        one: "tag",
        fields: &[("name", "Name", "TextField", "JavaScript"), ("slug", "Slug", "TextField", "javascript"), ("description", "Description", "TextArea", "What belongs here")],
    },
];

fn kind_of(path: &str) -> &'static Kind {
    KINDS.iter().find(|kind| kind.path == path || kind.one == path).unwrap_or(&KINDS[0])
}

struct Marble<'a> {
    command: &'a str,
    key: String,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Marble { command, key: text(&payload["preferences"], "apiKey").trim().to_owned() };
    kit::serve(&app, ctx, op, payload, state).await
}

/// Latin letters and digits with dashes between them; empty when there are none.
fn slugify(title: &str) -> String {
    let dashed: String = title.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    dashed.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-").chars().take(200).collect()
}

fn named(entry: &Value) -> &str {
    let title = text(entry, "title");
    if title.is_empty() { text(entry, "name") } else { title }
}

fn ids_of(entries: &Value) -> Value {
    array(entries).iter().map(|entry| json!(id(&entry["id"]))).collect()
}

fn published(status: &str) -> Value {
    if status == "published" { kit::tag("Published", "green") } else { kit::tag("Draft", "orange") }
}

fn list_screen(kind: &Kind) -> Value {
    json!({"kind": "list", "of": kind.path, "server": true})
}

/// `edit` keeps the entry it started from, so that only changes are sent.
fn form_screen(kind: &Kind, edit: Option<&Value>) -> Value {
    json!({"kind": "form", "of": kind.path, "edit": edit})
}

/// The current value of every field, as the form shows it.
fn present(kind: &Kind, entry: &Value) -> Map<String, Value> {
    let mut values: Map<String, Value> = kind.fields.iter().map(|(name, ..)| ((*name).to_owned(), json!(text(entry, name)))).collect();
    if kind.path == "posts" {
        let status = if text(entry, "status") == "published" { "published" } else { "draft" };
        values.insert("status".into(), json!(status));
        values.insert("categoryId".into(), json!(id(&entry["category"]["id"])));
        values.insert("tags".into(), ids_of(&entry["tags"]));
        values.insert("authors".into(), ids_of(&entry["authors"]));
        values.insert("featured".into(), json!(entry["featured"] == true));
    }
    values
}

/// What the form holds now, cleaned. The slug follows the title when it was left empty.
fn filled(kind: &Kind, payload: &Value) -> Map<String, Value> {
    let form = &payload["formValues"];
    let mut values = Map::new();
    for (name, ..) in kind.fields {
        values.insert((*name).to_owned(), json!(kit::given(payload, name)));
    }
    if text(form, "slug").trim().is_empty() {
        values.insert("slug".into(), json!(slugify(kit::given(payload, kind.fields[0].0))));
    }
    if kind.path == "posts" {
        for name in ["status", "categoryId"] {
            values.insert(name.into(), json!(kit::given(payload, name)));
        }
        for name in ["tags", "authors"] {
            values.insert(name.into(), json!(array(&form[name])));
        }
        values.insert("featured".into(), json!(kit::checked(payload, "featured")));
    }
    values
}

fn mistakes(kind: &Kind, values: &Map<String, Value>, editing: bool) -> Vec<(&'static str, String)> {
    let empty = |name: &str| match &values.get(name) {
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(list)) => list.is_empty(),
        _ => true,
    };
    let mut errors = vec![];
    let (first, title, ..) = kind.fields[0];
    if empty(first) {
        errors.push((first, format!("Enter a {}.", title.to_lowercase())));
    } else if empty("slug") {
        errors.push(("slug", "Enter a slug in Latin letters. It cannot be made from this title.".into()));
    }
    if kind.path == "posts" {
        if empty("categoryId") {
            errors.push(("categoryId", "Choose a category. Create one first if there is none.".into()));
        }
        if !editing {
            for (name, what) in [("description", "a description"), ("content", "the content")] {
                if empty(name) {
                    errors.push((name, format!("Enter {what}.")));
                }
            }
            if empty("authors") {
                errors.push(("authors", "Choose at least one author.".into()));
            }
        }
    }
    for name in ["coverImage", "image"] {
        let link = values.get(name).and_then(Value::as_str).unwrap_or_default();
        if !link.is_empty() && web::safe_link(link).is_none() {
            errors.push((if name == "image" { "image" } else { "coverImage" }, "Enter a web address, or leave this empty.".into()));
        }
    }
    errors
}

/// The body to send: everything filled in for a new entry, only the changes for an edit.
fn changes(values: Map<String, Value>, before: Option<&Map<String, Value>>) -> Value {
    let cleared = |value: &Value| value == "";
    match before {
        None => values.into_iter().filter(|(_, value)| !cleared(value)).collect(),
        Some(before) => values
            .into_iter()
            .filter(|(name, value)| before.get(name) != Some(value))
            .map(|(name, value)| if cleared(&value) { (name, Value::Null) } else { (name, value) })
            .collect(),
    }
}

impl Marble<'_> {
    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let reply = kit::read(|| web::Request::get(format!("{API}/{path}")).header("Authorization", self.key.as_str())).await?;
        answer(reply, "Marble", KEY_HELP)
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let mut request = web::Request::new(method, format!("{API}/{path}")).header("Authorization", self.key.as_str());
        if let Some(body) = body {
            request = request.body(web::Body::Json(body));
        }
        answer(kit::write(request).await?, "Marble", KEY_HELP)
    }

    async fn choices(&self, path: &str) -> Result<Value, Fault> {
        let reply = self.get(&format!("{path}?limit=100")).await?;
        Ok(array(&reply[path]).iter().map(|entry| json!([id(&entry["id"]), ui::clean_line(named(entry), 200)])).collect())
    }

    fn row(&self, view: &mut View, kind: &Kind, entry: &Value) -> Value {
        let (one, entry_id, slug) = (kit::title_case(kind.one), id(&entry["id"]), text(entry, "slug"));
        let mut actions = vec![];
        if kind.path == "posts" {
            actions.push(view.action("View Post", "push", json!({"kind": "post", "id": entry_id, "title": named(entry)})));
        }
        actions.push(view.action(&format!("Edit {one}"), "push", form_screen(kind, Some(entry))));
        actions.push(kit::danger(view, &format!("Delete {one}"), "delete", json!({"id": entry_id, "name": named(entry)})));
        actions.push(view.action(&format!("Create {one}"), "push", form_screen(kind, None)));
        actions.push(kit::refresh(view));
        actions.push(kit::copy(view, "Copy Slug", slug, "Copied Slug"));
        actions.push(kit::copy(view, &format!("Copy {one} ID"), &entry_id, "Copied ID"));
        let posts = entry["count"]["posts"].as_u64().unwrap_or(0);
        let count = if posts == 1 { "1 post".to_owned() } else { format!("{posts} posts") };
        let (icon, accessories) = match kind.path {
            "posts" => (kit::icon("Document", "secondaryText"), vec![published(text(entry, "status"))]),
            "authors" => (kit::picture(text(entry, "image"), "Person"), vec![]),
            "categories" => (kit::icon("Folder", "secondaryText"), vec![kit::note(&count)]),
            _ => (kit::icon("Star", "secondaryText"), vec![kit::note(&count)]),
        };
        let mut row = Row { id: &entry_id, title: named(entry), subtitle: text(entry, "description"), icon, accessories, actions, ..Row::default() }.build();
        if kind.path == "authors" {
            let bio = ui::escape_markdown(&ui::bounded(text(entry, "bio"), 5000));
            let socials: Vec<&str> = array(&entry["socials"]).iter().map(|s| text(s, "platform")).filter(|s| !s.is_empty()).collect();
            let facts = [("Role", text(entry, "role").to_owned()), ("Slug", slug.to_owned()), ("Posts", posts.to_string()), ("Socials", socials.join(", "))];
            kit::aside(&mut row, if bio.is_empty() { "*No bio yet*" } else { &bio }, &facts);
        }
        row
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        let kind = kind_of(text(screen, "of"));
        let one = kit::title_case(kind.one);
        let editing = screen["edit"].is_object();
        let verb = if editing { "Update" } else { "Create" };
        let save = view.submit(&format!("{verb} {one}"), "save", Value::Null);
        let start = present(kind, &screen["edit"]);
        let value = |name: &str| start.get(name).cloned().unwrap_or(Value::Null);
        let mut fields: Vec<Value> = kind
            .fields
            .iter()
            .map(|(name, title, control, example)| {
                let hint = if *name == "slug" { "Left empty, it is made from the title" } else { example };
                kit::field(control, name, title, screen, value(name), json!({"placeholder": hint, "required": *name == kind.fields[0].0}))
            })
            .collect();
        if kind.path == "posts" {
            let choices = &screen["choices"];
            let first = array(&choices["categories"]).first().map_or(Value::Null, |c| c[0].clone());
            let category = if editing { value("categoryId") } else { first };
            let more = [
                kit::field("Dropdown", "categoryId", "Category", screen, category, json!({"options": choices["categories"]})),
                kit::field("Dropdown", "status", "Status", screen, value("status"), json!({"options": [["draft", "Draft"], ["published", "Published"]]})),
                kit::field("TagPicker", "tags", "Tags", screen, value("tags"), json!({"options": choices["tags"]})),
                kit::field("TagPicker", "authors", "Authors", screen, value("authors"), json!({"options": choices["authors"]})),
                kit::field("Checkbox", "featured", "Featured", screen, value("featured"), json!({"label": "Mark as featured"})),
            ];
            let cover = fields.pop();
            fields.extend(more);
            fields.extend(cover);
        }
        if editing && kind.path == "authors" {
            fields.push(kit::describe("Email", "Marble does not show the saved address. Leave the field empty to keep it."));
        }
        Page::new(format!("{verb} {one}"), kit::form(fields, vec![save]))
    }

    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let kind = kind_of(text(screen, "of"));
        let one = kit::title_case(kind.one);
        let editing = screen["edit"].is_object();
        let values = filled(kind, payload);
        let errors = mistakes(kind, &values, editing);
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let name = values.get(kind.fields[0].0).and_then(Value::as_str).unwrap_or_default().to_owned();
        let live = values.get("status").is_some_and(|s| s == "published");
        let was_live = editing && text(&screen["edit"], "status") == "published";
        let before = present(kind, &screen["edit"]);
        let body = changes(values, editing.then_some(&before));
        if editing && body.as_object().is_some_and(Map::is_empty) {
            return Ok(After::Done("Nothing Changed".into(), name));
        }
        let question = match (was_live, live) {
            (false, true) => Some(("Publish this post?", "becomes public on your site.", "Publish")),
            (true, true) => Some(("Change a published post?", "is public. The changes are visible at once.", "Update")),
            (true, false) => Some(("Unpublish this post?", "becomes a draft and leaves your site.", "Unpublish")),
            _ => None,
        };
        if let Some((title, effect, button)) = question {
            if !kit::confirm(ctx, title, &format!("“{name}” {effect}"), button).await? {
                return Ok(After::Redraw);
            }
        }
        if editing {
            let path = format!("{}/{}", kind.path, kit::enc(&id(&screen["edit"]["id"])));
            self.send(reqwest::Method::PATCH, &path, Some(body)).await?;
            return Ok(After::Done(format!("{one} Updated"), name));
        }
        let reply = self.send(reqwest::Method::POST, kind.path, Some(body)).await?;
        let made = &reply[kind.one];
        // A form that stays open would keep its text and invite a second entry.
        *screen = json!({"kind": "created", "of": kind.path, "name": name, "id": id(&made["id"]), "slug": text(made, "slug")});
        Ok(After::Said(format!("{one} Created"), name))
    }
}

impl App for Marble<'_> {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.split_once('-') {
            Some(("create", one)) => form_screen(kind_of(one), None),
            Some((_, path)) => list_screen(kind_of(path)),
            None => list_screen(&KINDS[0]),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("Add Your API Key", KEY_HELP, None));
        }
        let kind = kind_of(text(screen, "of"));
        match text(screen, "kind") {
            "list" => {
                let page = if screen["appending"] == true { screen["more"].as_u64().unwrap_or(1) } else { 1 };
                let mut path = format!("{}?page={page}&limit=25", kind.path);
                if kind.path == "posts" {
                    let status = Some(text(screen, "status")).filter(|s| !s.is_empty()).unwrap_or("all");
                    path.push_str(&format!("&status={}&content=false", kit::enc(status)));
                }
                if !text(screen, "query").is_empty() {
                    path.push_str(&format!("&query={}", kit::enc(text(screen, "query"))));
                }
                let reply = self.get(&path).await?;
                let Some(rows) = reply[kind.path].as_array() else {
                    return Err(Fault::titled("Unexpected Answer", "Marble did not answer with a list. Try again later."));
                };
                screen["more"] = json!(reply["pagination"]["nextPage"].as_u64().filter(|next| *next > page));
                kit::collect(screen, rows.clone());
            }
            "post" => screen["post"] = self.get(&format!("posts/{}?format=markdown&status=all", kit::enc(text(screen, "id")))).await?["post"].clone(),
            "form" if kind.path == "posts" => {
                if screen["edit"].is_object() && screen["full"] != true {
                    // The list leaves the content out, and the site stores HTML.
                    let post = self.get(&format!("posts/{}?format=markdown&status=all", kit::enc(&id(&screen["edit"]["id"])))).await?["post"].clone();
                    if !post.is_object() {
                        return Err(Fault::titled("Unexpected Answer", "Marble did not return the post. Try again later."));
                    }
                    screen["edit"] = post;
                    screen["full"] = json!(true);
                }
                let (categories, tags, authors) = tokio::join!(self.choices("categories"), self.choices("tags"), self.choices("authors"));
                screen["choices"] = json!({"categories": categories?, "tags": tags?, "authors": authors?});
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = kind_of(text(screen, "of"));
        let one = kit::title_case(kind.one);
        match text(screen, "kind") {
            "form" => self.draw_form(screen, view),
            "created" => {
                let mut ids = vec![view.action(&format!("Create Another {one}"), "again", Value::Null), view.action(&format!("View {}", kit::title_case(kind.path)), "push", list_screen(kind))];
                if !text(screen, "slug").is_empty() {
                    ids.push(kit::copy(view, "Copy Slug", text(screen, "slug"), "Copied Slug"));
                }
                let markdown = format!("# {one} Created\n\n**{}** is now in your Marble workspace.", ui::escape_markdown(&ui::clean_line(text(screen, "name"), 300)));
                Page::new(format!("{one} Created"), kit::detail(&markdown, &[("Slug", text(screen, "slug").into()), ("ID", text(screen, "id").into())], ids))
            }
            "post" => {
                let post = &screen["post"];
                let mut ids = vec![
                    view.action("Edit Post", "push", form_screen(&KINDS[0], Some(post))),
                    kit::copy(view, "Copy Slug", text(post, "slug"), "Copied Slug"),
                    kit::copy(view, "Copy Post ID", &id(&post["id"]), "Copied ID"),
                ];
                if let Some(cover) = web::safe_link(text(post, "coverImage")) {
                    ids.push(view.action("Open Cover Image", "open", cover));
                }
                ids.push(kit::refresh(view));
                let names = |entries: &Value| array(entries).iter().map(named).collect::<Vec<_>>().join(", ");
                let facts = [
                    ("Status", kit::title_case(text(post, "status"))),
                    ("Category", text(&post["category"], "name").to_owned()),
                    ("Tags", names(&post["tags"])),
                    ("Authors", names(&post["authors"])),
                    ("Published", kit::stamp(text(post, "publishedAt"))),
                    ("Updated", kit::stamp(text(post, "updatedAt"))),
                    ("Featured", kit::show(&post["featured"])),
                    ("Slug", text(post, "slug").to_owned()),
                ];
                // The post is the user's own Markdown, so it is shown formatted.
                let content = text(post, "content");
                Page::new(named(post), kit::detail(if content.trim().is_empty() { "*This post has no content yet.*" } else { content }, &facts, ids))
            }
            _ => {
                let mut items: Vec<Value> = array(&screen["rows"]).iter().map(|entry| self.row(view, kind, entry)).collect();
                let plural = kit::title_case(kind.path);
                if items.is_empty() {
                    let ids = [view.action(&format!("Create {one}"), "push", form_screen(kind, None)), kit::refresh(view)];
                    items.push(ui::empty("List.EmptyView", &format!("No {plural} Found"), "Try another search, or create one.", &ids));
                }
                let mut props = json!({"searchBarPlaceholder": format!("Search {}", kind.path), "isShowingDetail": kind.path == "authors"});
                if kind.path == "posts" {
                    let status = Some(text(screen, "status")).filter(|s| !s.is_empty()).unwrap_or("all");
                    props["searchBarAccessory"] = kit::choice(view, "Filter by status", "status", status, true, &[("all", "All"), ("published", "Published"), ("draft", "Draft")]);
                }
                Page::new(plural, kit::list(items, props))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let kind = kind_of(text(screen, "of"));
        match verb {
            "save" => self.save(ctx, payload, screen).await,
            "again" => {
                *screen = form_screen(kind, None);
                Ok(After::Reload)
            }
            "delete" => {
                let name = text(&data, "name").to_owned();
                let note = if kind.path == "categories" { " Marble refuses this while posts still use the category." } else { "" };
                let message = format!("“{name}” is deleted from Marble for good.{note}");
                if !kit::confirm(ctx, &format!("Delete this {}?", kind.one), &message, "Delete").await? {
                    return Ok(After::Stay);
                }
                self.send(reqwest::Method::DELETE, &format!("{}/{}", kind.path, kit::enc(text(&data, "id"))), None).await?;
                Ok(After::Changed(format!("{} Deleted", kit::title_case(kind.one)), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        for (title, slug) in [("My  New: Post!", "my-new-post"), ("--a--", "a"), ("Привет", ""), ("Привет 2024 \u{1F600}", "2024"), ("", "")] {
            assert_eq!(slugify(title), slug);
        }
        assert_eq!(slugify(&"a".repeat(500)).len(), 200);
    }

    #[test]
    fn a_new_post_needs_its_parts() {
        let filled = filled(&KINDS[0], &json!({"formValues": {"title": "Чай", "coverImage": "nope"}}));
        let names: Vec<&str> = mistakes(&KINDS[0], &filled, false).iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["slug", "categoryId", "description", "content", "authors", "coverImage"]);
    }

    #[test]
    fn an_edit_sends_only_changes() {
        let tag = kind_of("tags");
        let before = present(tag, &json!({"name": "A", "slug": "a", "description": "old"}));
        let now = filled(tag, &json!({"formValues": {"name": "A", "slug": "b", "description": ""}}));
        assert_eq!(changes(now, Some(&before)), json!({"slug": "b", "description": null}));
        let new = filled(tag, &json!({"formValues": {"name": "New Tag"}}));
        assert_eq!(changes(new, None), json!({"name": "New Tag", "slug": "new-tag"}));
        assert_eq!((kind_of("category").path, kind_of("post").path), ("categories", "posts"));
    }
}
