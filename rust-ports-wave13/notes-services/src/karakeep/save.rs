//! Every form: new bookmarks, notes and lists, and edits.
use super::{bookmarks, draft_key, kind, library, top, top_mut, App};
use crate::shared::{self as s, Failure, Fields};
use chrono::{SecondsFormat, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult};
use tezbar_port_kit::ui::{self, View};

const COLOURS: [(&str, &str); 4] = [("yellow", "Yellow"), ("red", "Red"), ("green", "Green"), ("blue", "Blue")];

impl App<'_> {
    /// An address to start with: the open browser tab, or a link that was just copied.
    pub async fn link_nearby(&self) -> Option<(String, String)> {
        if let Some(tab) = s::browser_tab().await {
            return Some(tab);
        }
        s::web_address(&s::clipboard(self.ctx).await).map(|link| (link, String::new()))
    }

    /// Saves the current page without a form. If that fails, the form opens with the link.
    pub async fn quick(&self, state: &mut Value) -> CoreResult {
        let mut found = s::browser_tab().await;
        if found.is_none() {
            found = s::web_address(&s::selection(self.ctx).await).map(|link| (link, String::new()));
        }
        if found.is_none() {
            if let Some(link) = s::web_address(&s::clipboard(self.ctx).await) {
                // What was copied may be old, so show it first.
                if !s::confirm(self.ctx, "Bookmark the copied link?", &s::clip(&link, 300), "Bookmark").await {
                    return Ok(sdk::no_view("Nothing was saved"));
                }
                found = Some((link, String::new()));
            }
        }
        let Some((url, title)) = found else {
            return Err("No link found. Copy or select the page's address first, then run this again.".into());
        };
        state["stack"] = json!([{"kind": "createBookmark", "item": {"id": "quick"}, "lists": []}]);
        state["form"] = json!({"values": {"url": url, "title": title}});
        self.save(state).await;
        let saved = top(state)["saved"].clone();
        if saved.is_null() || !s::rows(&saved, "todo").is_empty() {
            return Ok(self.render(state));
        }
        Ok(sdk::no_view(if saved["existed"] == true { "This page was bookmarked already" } else { "Bookmark saved" }))
    }

    // ------------------------------------------------------------ saving

    pub async fn save(&self, state: &mut Value) {
        let values = state["form"]["values"].clone();
        let item = top(state)["item"].clone();
        let kind = kind(state);
        let key = draft_key(&kind, &item);
        self.check(&kind, &values, &item, state);
        if s::has_form_errors(state) || !s::may_send(self.ctx, state).await {
            return;
        }
        let id = ui::text(&item, "id");
        let line = |field: &str| ui::clean_line(ui::text(&values, field), 8000);
        let result: Result<&str, Failure> = match kind.as_str() {
            "createBookmark" | "createNote" => {
                let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
                let title = line("title");
                let mut body = if kind == "createNote" {
                    json!({"type": "text", "text": s::text_of(&values, "text"), "createdAt": now})
                } else {
                    json!({"type": "link", "url": s::web_address(ui::text(&values, "url")), "createdAt": now})
                };
                if !title.is_empty() {
                    body["title"] = json!(title);
                }
                match self.api.create("api/v1/bookmarks", body).await {
                    Ok((mark, existed)) => {
                        s::clear_form(self.ctx, state, &key).await;
                        self.after_create(&mark, existed, &values, state).await;
                        return;
                    }
                    Err(failure) => Err(failure),
                }
            }
            "createList" => self.api.create("api/v1/lists", list_body(&values, &item)).await.map(|_| "List created"),
            "editList" => self.api.done(Method::PATCH, &format!("api/v1/lists/{id}"), list_body(&values, &item)).await.map(|_| "List changed"),
            "createTag" => self.api.create("api/v1/tags", json!({"name": line("name")})).await.map(|_| "Tag created"),
            "editTag" => self.api.done(Method::PATCH, &format!("api/v1/tags/{id}"), json!({"name": line("name")})).await.map(|_| "Tag renamed"),
            "editHighlight" => {
                let body = json!({"note": s::text_of(&values, "note"), "color": values["color"]});
                self.api.done(Method::PATCH, &format!("api/v1/highlights/{id}"), body).await.map(|_| "Highlight changed")
            }
            "editMark" => self.save_mark(&item, &values).await.map(|()| "Bookmark changed"),
            _ => return,
        };
        match result {
            Ok(done) => {
                s::clear_form(self.ctx, state, &key).await;
                if kind == "createList" && !super::deep(state) {
                    top_mut(state)["saved"] = json!({"title": "List created", "url": self.api.page("dashboard/lists"), "todo": []});
                    return;
                }
                self.pop(state);
                if kind == "editMark" {
                    if let Ok(reply) = self.api.get(&format!("api/v1/bookmarks/{id}")).await {
                        if let Some(mark) = bookmarks::slim(&reply) {
                            bookmarks::replace(state, &mark);
                        }
                    }
                } else if kind == "editHighlight" {
                    self.show_highlight(id, &values, state);
                } else {
                    self.load(state).await;
                }
                state["notice"] = json!(done);
            }
            Err(failure) => s::keep_form(self.ctx, state, &key, &failure).await,
        }
    }

    fn check(&self, kind: &str, values: &Value, item: &Value, state: &mut Value) {
        let long = |field: &str, most: usize| ui::text(values, field).trim().chars().count() > most;
        let blank = |field: &str| ui::text(values, field).trim().is_empty();
        let mut fault = |field: &str, text: &str| s::form_error(state, field, text);
        match kind {
            "createBookmark" => {
                if s::web_address(ui::text(values, "url")).is_none() {
                    fault("url", "Enter a full web address, such as https://example.com");
                }
            }
            "createNote" if blank("text") => fault("text", "Enter some text"),
            "editMark" if item["kind"] == "text" && blank("text") => fault("text", "Enter some text"),
            "createTag" | "editTag" if blank("name") => fault("name", "Enter a name"),
            "createList" | "editList" => {
                if blank("name") {
                    fault("name", "Enter a name");
                }
                if long("name", 100) {
                    fault("name", "Use at most 100 characters");
                }
                if !library::single_symbol(ui::text(values, "icon").trim()) {
                    fault("icon", "Enter one emoji");
                }
                if long("description", 500) {
                    fault("description", "Use at most 500 characters");
                }
                let smart = is_smart(values, item);
                if let (true, Some(text)) = (smart, query_fault(ui::text(values, "query"))) {
                    fault("query", text);
                }
                if !smart && !blank("query") {
                    fault("query", "Only a smart list has a query. Choose Smart, or clear this field");
                }
            }
            _ => {}
        }
        if long("title", 1000) {
            fault("title", "Use at most 1000 characters");
        }
        if kind != "editHighlight" && long("note", 2500) {
            fault("note", "Use at most 2500 characters");
        }
    }

    /// Changes only what differs. The text goes first, then the tags.
    async fn save_mark(&self, item: &Value, values: &Value) -> Result<(), Failure> {
        let id = ui::text(item, "id");
        let mut body = json!({});
        for field in ["title", "note", "text"] {
            let new = s::text_of(values, field);
            let applies = field != "text" || item["kind"] == "text";
            if applies && values[field].is_string() && new != ui::text(item, field) {
                body[field] = if field == "title" && new.is_empty() { Value::Null } else { json!(new) };
            }
        }
        let changed = body.as_object().is_some_and(|b| !b.is_empty());
        if changed {
            self.api.done(Method::PATCH, &format!("api/v1/bookmarks/{id}"), body).await?;
        }
        let wanted = s::split_tags(ui::text(values, "tags"));
        let old = s::rows(item, "tags");
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        let gone: Vec<Value> = old
            .iter()
            .filter(|t| !wanted.iter().any(|w| same(w, ui::text(t, "name"))))
            .map(|t| json!({"tagId": t["id"]}))
            .collect();
        let new: Vec<&String> = wanted.iter().filter(|w| !old.iter().any(|t| same(w, ui::text(t, "name")))).collect();
        let tags = async {
            if !new.is_empty() {
                self.api.done(Method::POST, &format!("api/v1/bookmarks/{id}/tags"), tag_body(&new)).await?;
            }
            if !gone.is_empty() {
                self.api.done(Method::DELETE, &format!("api/v1/bookmarks/{id}/tags"), json!({"tags": gone})).await?;
            }
            Ok(())
        };
        tags.await.map_err(|mut failure: Failure| {
            if changed {
                failure.text = format!("The text is saved, but not the tags. {}", failure.text);
            }
            failure
        })
    }

    /// List, tags and title are separate requests. What fails stays in `todo` and can be repeated
    /// without creating the bookmark again.
    async fn after_create(&self, mark: &Value, existed: bool, values: &Value, state: &mut Value) {
        let id = ui::text(mark, "id");
        let mut todo = vec![];
        let title = ui::clean_line(ui::text(values, "title"), 8000);
        if existed && !title.is_empty() {
            todo.push(json!({"what": "title", "value": title}));
        }
        let list = ui::text(values, "list");
        if s::plain_id(list) {
            todo.push(json!({"what": "list", "value": list}));
        }
        let mut tags = s::picked(values, "tags");
        for tag in s::split_tags(ui::text(values, "newTags")) {
            if !tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase()) {
                tags.push(tag);
            }
        }
        if !tags.is_empty() {
            todo.push(json!({"what": "tags", "value": tags}));
        }
        let note = kind(state) == "createNote";
        top_mut(state)["saved"] = json!({
            "id": id, "existed": existed && !note, "todo": todo, "url": self.api.page(&format!("dashboard/preview/{id}")),
            "title": match (note, existed) { (true, _) => "Note saved", (_, true) => "Already bookmarked", _ => "Bookmark saved" },
        });
        self.finish_steps(state).await;
    }

    pub async fn finish_steps(&self, state: &mut Value) {
        let saved = top(state)["saved"].clone();
        let id = ui::text(&saved, "id").to_owned();
        let (mut left, mut reason) = (vec![], Value::Null);
        for step in s::rows(&saved, "todo") {
            let value = &step["value"];
            let result = match ui::text(step, "what") {
                "title" => self.api.done(Method::PATCH, &format!("api/v1/bookmarks/{id}"), json!({"title": value})).await,
                "list" => {
                    let list = value.as_str().unwrap_or_default();
                    self.api.done(Method::PUT, &format!("api/v1/lists/{list}/bookmarks/{id}"), Value::Null).await
                }
                _ => {
                    let names = s::picked(step, "value");
                    self.api.done(Method::POST, &format!("api/v1/bookmarks/{id}/tags"), tag_body(&names.iter().collect::<Vec<_>>())).await
                }
            };
            if let Err(failure) = result {
                left.push(step.clone());
                reason = json!(failure.text);
            }
        }
        let saved = &mut top_mut(state)["saved"];
        saved["todo"] = json!(left);
        saved["reason"] = reason;
    }

    fn show_highlight(&self, id: &str, values: &Value, state: &mut Value) {
        for screen in state["stack"].as_array_mut().into_iter().flatten() {
            let change = |item: &mut Value| {
                if item["id"] == id {
                    item["note"] = json!(s::text_of(values, "note"));
                    item["color"] = values["color"].clone();
                }
            };
            if ui::text(screen, "kind") == "highlight" {
                change(&mut screen["item"]);
            }
            screen.pointer_mut("/items").and_then(Value::as_array_mut).into_iter().flatten().for_each(change);
        }
    }

    // ------------------------------------------------------------ views

    pub fn form(&self, state: &mut Value) -> Value {
        if top(state)["saved"].is_object() {
            return self.saved_view(state);
        }
        let mut view = View::default();
        let kind = kind(state);
        let item = top(state)["item"].clone();
        let mut fields = Fields::new(state);
        let titles = |lists: &[Value], label: &str| -> Vec<(String, String)> {
            std::iter::once((String::new(), label.to_owned()))
                .chain(lists.iter().map(|l| (ui::text(l, "id").to_owned(), ui::text(l, "label").to_owned())))
                .collect()
        };
        let title = match kind.as_str() {
            "createBookmark" | "createNote" => {
                let note = kind == "createNote";
                if note {
                    fields.area("text", "Text", "Markdown is allowed").required();
                } else {
                    fields.line("url", "Link", "https://example.com").required();
                }
                fields.line("title", "Title", "Optional");
                let lists: Vec<Value> = s::rows(top(state), "lists").iter().filter(|l| l["type"] != "smart").cloned().collect();
                if !lists.is_empty() {
                    fields.choice("list", "List", &titles(&lists, "None"));
                }
                let tags: Vec<String> = s::rows(top(state), "tags").iter().map(|t| ui::text(t, "name").to_owned()).collect();
                if !tags.is_empty() {
                    fields.picks("tags", "Tags", &tags);
                }
                fields.line("newTags", "New Tags", "Separate with commas");
                if let Some(text) = top(state)["missing"].as_str() {
                    fields.note("Lists and tags", &format!("They did not load. {text}"));
                }
                if note { "Create Note" } else { "Create Bookmark" }
            }
            "createList" | "editList" => {
                let edit = kind == "editList";
                fields.line("name", "Name", "Name of the list").required();
                fields.line("icon", "Icon", "One emoji").required();
                fields.line("description", "Description", "Optional");
                // A list cannot be its own parent.
                let lists: Vec<Value> = s::rows(top(state), "lists").iter().filter(|l| l["id"] != item["id"] || !edit).cloned().collect();
                fields.choice("parent", "Inside", &titles(&lists, "None"));
                if !edit {
                    fields.choice("type", "Kind", &[("manual".to_owned(), "Manual".to_owned()), ("smart".to_owned(), "Smart".to_owned())]);
                }
                if !edit || item["type"] == "smart" {
                    fields.line("query", "Query", "#tag is:fav -is:archived");
                    fields.note("", "A smart list shows what fits its query. Use #tag, is:fav, url:, list:, after:2026-01-31, before:, and, or, a minus for not, and brackets.");
                }
                if edit { "Edit List" } else { "Create List" }
            }
            "createTag" | "editTag" => {
                fields.line("name", "Name", "Name of the tag").required();
                if kind == "editTag" { "Rename Tag" } else { "Create Tag" }
            }
            "editHighlight" => {
                fields.area("note", "Note", "Optional");
                fields.choice("color", "Color", &COLOURS.map(|(v, t)| (v.to_owned(), t.to_owned())));
                "Edit Highlight"
            }
            _ => {
                fields.line("title", "Title", &bookmarks::title(&item));
                if item["kind"] == "text" {
                    fields.area("text", "Text", "Markdown is allowed").required();
                }
                fields.area("note", "Note", "Optional");
                fields.line("tags", "Tags", "Separate with commas");
                "Edit Bookmark"
            }
        };
        let save = if kind.starts_with("create") { title } else { "Save Changes" };
        view.submit(save, "save", Value::Null);
        let back = super::deep(state);
        s::form_view(view, state, title, fields, back)
    }

    fn saved_view(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        let saved = top(state)["saved"].clone();
        let mut markdown = format!("# {}\n\n", self.word(ui::text(&saved, "title")));
        let left = s::rows(&saved, "todo");
        if !left.is_empty() {
            view.action("Try the Rest Again", "rest", Value::Null);
            for step in left {
                let text = match ui::text(step, "what") {
                    "title" => "The new title was not saved.".to_owned(),
                    "list" => "It was not added to the list.".to_owned(),
                    _ => format!("These tags were not added: {}", ui::escape_markdown(&s::picked(step, "value").join(", "))),
                };
                markdown.push_str(&format!("- {text}\n"));
            }
            markdown.push_str(&format!("\n{}\n", ui::escape_markdown(ui::text(&saved, "reason"))));
        }
        view.link_actions("Open in Karakeep", "Copy Link", ui::text(&saved, "url"));
        view.action("Create Another", "again", Value::Null);
        let root = s::detail(&mut view, markdown, vec![], false);
        self.finish(view, state, super::NAME, root)
    }

    /// A word of the interface in the chosen language.
    pub fn word<'t>(&self, text: &'t str) -> &'t str {
        if self.prefs.chinese { super::zh::word(text).unwrap_or(text) } else { text }
    }
}

fn is_smart(values: &Value, item: &Value) -> bool {
    values["type"].as_str().or_else(|| item["type"].as_str()) == Some("smart")
}

fn list_body(values: &Value, item: &Value) -> Value {
    let parent = ui::text(values, "parent");
    let mut body = json!({
        "name": ui::clean_line(ui::text(values, "name"), 1000), "icon": s::text_of(values, "icon"),
        "description": Some(s::text_of(values, "description")).filter(|d| !d.is_empty()),
        "parentId": Some(parent).filter(|p| s::plain_id(p)),
    });
    let smart = is_smart(values, item);
    if smart {
        body["query"] = json!(s::text_of(values, "query"));
    }
    // The kind of an existing list cannot change.
    if item["id"].is_null() {
        body["type"] = json!(if smart { "smart" } else { "manual" });
        if body["description"].is_null() {
            if let Some(map) = body.as_object_mut() {
                map.remove("description");
            }
        }
    }
    body
}

fn tag_body(names: &[&String]) -> Value {
    json!({"tags": names.iter().map(|name| json!({"tagName": name, "attachedBy": "human"})).collect::<Vec<_>>()})
}

/// Finds what no server would accept. The server judges the words themselves.
fn query_fault(query: &str) -> Option<&'static str> {
    let (mut depth, mut quoted) = (0i32, false);
    for c in query.chars() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => {
                depth -= 1;
                if depth < 0 {
                    return Some("A closing bracket has no opening one");
                }
            }
            _ => {}
        }
    }
    match (query.trim().is_empty(), quoted, depth) {
        (true, ..) => Some("A smart list needs a query"),
        (_, true, _) => Some("A quotation mark is missing"),
        (_, _, 1..) => Some("A bracket is not closed"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries() {
        assert_eq!(query_fault("(#a or is:fav) -list:\"x (y\""), None);
        for bad in ["", "  ", "(#a", "#a)", ")(", "#\"a"] {
            assert!(query_fault(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn list_requests() {
        let new = list_body(&json!({"name": " A ", "icon": "📚", "parent": "", "type": "manual"}), &Value::Null);
        assert_eq!(new, json!({"name": "A", "icon": "📚", "parentId": null, "type": "manual"}));
        let old = list_body(&json!({"name": "A", "icon": "📚", "parent": "p", "query": "#x"}), &json!({"id": "l", "type": "smart"}));
        assert_eq!(old, json!({"name": "A", "icon": "📚", "parentId": "p", "description": null, "query": "#x"}));
    }
}
