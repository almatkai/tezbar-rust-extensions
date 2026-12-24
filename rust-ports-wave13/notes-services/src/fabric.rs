//! Fabric: the public v2 API with a personal API key.
use crate::shared::{self as s, Failure, Fields};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const NAME: &str = "Fabric";
const API: &str = "https://api.fabric.so/v2";
const INBOX: &str = "@alias::inbox";
const PAGE: usize = 30;
const MOST: usize = 210;
const KINDS: [(&str, &str); 9] = [
    ("image", "Image"),
    ("notepad", "Note"),
    ("bookmark", "Bookmark"),
    ("highlight", "Highlight"),
    ("document", "Document"),
    ("audio", "Audio"),
    ("video", "Video"),
    ("folder", "Folder"),
    ("default", "Other File"),
];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == s::DISPOSE {
        return Ok(sdk::unchanged());
    }
    let key = match s::credential(payload, "apiKey", "Fabric API key") {
        Ok(key) => key,
        Err(text) => {
            if let (s::ACTION, Some((verb, data))) = (op, ui::route(state, payload)) {
                if let Some(done) = s::common(ctx, &verb, &data).await {
                    return done;
                }
            }
            let text = format!("{text} You can create one at fabric.so/settings/api-keys.");
            return Ok(s::setup(state, NAME, &text));
        }
    };
    let app = App { ctx, command, key };
    match op {
        s::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(app.render(state));
            };
            app.act(&verb, &data, payload, state).await
        }
        s::SEARCH if command == "search-fabric" => {
            // The service accepts at most 255 characters.
            let query: String = ui::clean_line(ui::text(payload, "searchText"), 2000).chars().take(255).collect();
            state["query"] = json!(query);
            tokio::time::sleep(Duration::from_millis(250)).await;
            app.load(state, false).await;
            Ok(app.render(state))
        }
        s::MORE => {
            app.load(state, true).await;
            Ok(app.render(state))
        }
        s::RUN => app.start(state).await,
        _ => app.reload(state).await,
    }
}

struct App<'a> {
    ctx: &'a ExtensionContext,
    command: &'a str,
    key: String,
}

impl App<'_> {
    async fn send(&self, request: Request) -> Result<Value, Failure> {
        s::json(request.header("X-Api-Key", &self.key), NAME, &[&self.key]).await.map_err(|mut failure| {
            if failure.text.contains("exceeds_storage_limit") {
                failure.text = "Your Fabric plan has no storage left, so nothing was saved.".into();
            } else if failure.text.contains("exceeds_credit_limit") {
                failure.text = "Your Fabric plan has no credits left, so nothing was saved.".into();
            }
            failure
        })
    }

    async fn start(&self, state: &mut Value) -> CoreResult {
        *state = json!({"query": "", "kind": ""});
        let defaults = match self.command {
            "create-notepad" => json!({"folder": INBOX}),
            "create-bookmark" => {
                let link = match s::browser_tab().await {
                    Some((address, _)) => Some(address),
                    None => s::web_address(&s::clipboard(self.ctx).await),
                };
                json!({"folder": INBOX, "url": link.unwrap_or_default()})
            }
            _ => return self.reload(state).await,
        };
        s::begin_form(self.ctx, state, self.command, defaults).await;
        self.reload(state).await
    }

    async fn reload(&self, state: &mut Value) -> CoreResult {
        if self.command == "search-fabric" {
            self.load(state, false).await;
        } else if state["screen"] != "saved" && !state["folders"].is_array() {
            // Only before the form is shown: a failed reload must not replace typed text.
            state["error"] = Value::Null;
            match tokio::try_join!(self.folders(), self.tags()) {
                Ok((folders, tags)) => {
                    state["folders"] = json!(folders);
                    state["tags"] = json!(tags);
                }
                Err(failure) => state["error"] = json!(failure.text),
            }
        }
        Ok(self.render(state))
    }

    // ------------------------------------------------------------ data

    /// The next page, or the first one. No query lists what changed last.
    async fn load(&self, state: &mut Value, more: bool) {
        let have = s::rows(state, "items").len();
        if more && (state["next"].is_null() || have >= MOST) {
            return;
        }
        let (query, kind) = (ui::text(state, "query"), ui::text(state, "kind"));
        let kinds = if kind.is_empty() { Value::Null } else { json!([kind]) };
        let request = if query.is_empty() {
            let body = s::object(vec![
                ("includeRoots", json!(false)),
                ("kind", kinds),
                ("order", json!({"property": "modifiedAt", "direction": "DESC"})),
                ("limit", json!(PAGE)),
                ("cursor", if more { state["next"].clone() } else { Value::Null }),
            ]);
            Request::post(format!("{API}/resources/filter"), body)
        } else {
            let page = if more { state["next"].as_u64().unwrap_or(1) } else { 1 };
            let mut body = json!({"text": query, "pagination": {"page": page, "pageSize": PAGE}});
            if !kinds.is_null() {
                body["filters"] = json!({"kinds": kinds});
            }
            Request::post(format!("{API}/search"), body)
        };
        let searching = !query.is_empty();
        let reply = self.send(request).await;
        if !more {
            state["items"] = json!([]);
            state["next"] = Value::Null;
        }
        state["error"] = Value::Null;
        state["moreError"] = Value::Null;
        match reply {
            Ok(reply) => {
                let has_more = reply["hasMore"] == true;
                state["next"] = match (has_more, searching) {
                    (false, _) => Value::Null,
                    (true, true) => json!(if more { state["next"].as_u64().unwrap_or(1) + 1 } else { 2 }),
                    (true, false) => reply["nextCursor"].clone(),
                };
                for item in s::rows(&reply, if searching { "hits" } else { "resources" }).iter().filter_map(slim) {
                    let known = s::rows(state, "items").iter().any(|i| i["id"] == item["id"]);
                    if let (false, Some(list)) = (known, state["items"].as_array_mut()) {
                        list.push(item);
                    }
                }
            }
            Err(failure) => state[if more { "moreError" } else { "error" }] = json!(failure.text),
        }
    }

    /// Folders as (id, name): top-level ones first, both groups by name.
    async fn folders(&self) -> Result<Vec<(String, String)>, Failure> {
        let mut found = vec![];
        let mut cursor = Value::Null;
        for _ in 0..5 {
            let body = s::object(vec![
                ("includeRoots", json!(true)),
                ("kind", json!(["folder"])),
                ("order", json!({"property": "name"})),
                ("limit", json!(100)),
                ("cursor", cursor.clone()),
            ]);
            let reply = self.send(Request::post(format!("{API}/resources/filter"), body)).await?;
            for folder in s::rows(&reply, "resources") {
                let id = ui::text(folder, "id");
                let name = ui::clean_line(ui::text(folder, "name"), 200);
                if s::plain_id(id) && !name.is_empty() {
                    found.push((!folder["parent"].is_null(), name.to_lowercase(), id.to_owned(), name));
                }
            }
            cursor = reply["nextCursor"].clone();
            if reply["hasMore"] != true || cursor.is_null() {
                break;
            }
        }
        found.sort();
        found.dedup_by(|a, b| a.2 == b.2);
        Ok(found.into_iter().map(|(_, _, id, name)| (id, name)).collect())
    }

    /// Tags as (id, name).
    async fn tags(&self) -> Result<Vec<(String, String)>, Failure> {
        let reply = self.send(Request::get(format!("{API}/tags"))).await?;
        let mut tags: Vec<(String, String)> = s::rows(&reply["data"], "tags")
            .iter()
            .map(|t| (ui::text(t, "id").to_owned(), ui::clean_line(ui::text(t, "name"), 200)))
            .filter(|(id, name)| !id.is_empty() && !name.is_empty())
            .collect();
        tags.sort_by_key(|(_, name)| name.to_lowercase());
        tags.dedup_by(|a, b| a.1 == b.1);
        tags.truncate(1000);
        Ok(tags)
    }

    // ------------------------------------------------------------ actions

    async fn act(&self, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
        if let Some(done) = s::common(self.ctx, verb, data).await {
            return done;
        }
        match verb {
            "kind" => {
                state["kind"] = payload["formValues"]["value"].clone();
                self.load(state, false).await;
            }
            "more" => self.load(state, true).await,
            "save" => self.save(payload, state).await,
            "discard" | "again" => {
                s::clear_form(self.ctx, state, self.command).await;
                return self.start(state).await;
            }
            _ => return self.reload(state).await,
        }
        Ok(self.render(state))
    }

    async fn save(&self, payload: &Value, state: &mut Value) {
        let values = s::take_values(state, payload);
        let mut tags: Vec<Value> = vec![];
        let known = pairs(state, "tags");
        let mut names = s::picked(&values, "tags");
        names.extend(s::split_tags(ui::text(&values, "newTags")));
        for name in names {
            let same = known.iter().find(|(_, n)| n.to_lowercase() == name.to_lowercase());
            let tag = same.map_or_else(|| json!({"name": name}), |(id, _)| json!({"id": id}));
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        let folder = s::text_of(&values, "folder");
        let folder = if folder.is_empty() { INBOX.to_owned() } else { folder };
        let (path, body) = if self.command == "create-notepad" {
            let text = s::text_of(&values, "text");
            if text.is_empty() {
                s::form_error(state, "text", "Enter some text");
            }
            let name = ui::clean_line(ui::text(&values, "name"), 4000);
            if name.chars().count() > 255 {
                s::form_error(state, "name", "Use at most 255 characters");
            }
            let name = if name.is_empty() { Value::Null } else { json!(name) };
            ("notepads", s::object(vec![("name", name), ("text", json!(text)), ("parentId", json!(folder)), ("tags", json!(tags))]))
        } else {
            let link = s::web_address(ui::text(&values, "url"));
            if link.is_none() {
                s::form_error(state, "url", "Enter a full web address, such as https://example.com");
            }
            let comment = s::text_of(&values, "comment");
            if comment.chars().count() > 25_000 {
                s::form_error(state, "comment", "Use at most 25,000 characters");
            }
            let comment = if comment.is_empty() { Value::Null } else { json!({"content": comment}) };
            ("bookmarks", s::object(vec![("url", json!(link)), ("comment", comment), ("parentId", json!(folder)), ("tags", json!(tags))]))
        };
        if s::has_form_errors(state) || !s::may_send(self.ctx, state).await {
            return;
        }
        match self.send(Request::post(format!("{API}/{path}"), body)).await {
            Ok(reply) => {
                s::clear_form(self.ctx, state, self.command).await;
                state["screen"] = json!("saved");
                state["saved"] = json!(link_to(ui::text(&reply, "id")));
            }
            Err(failure) => s::keep_form(self.ctx, state, self.command, &failure).await,
        }
    }

    // ------------------------------------------------------------ views

    fn render(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        if state["screen"] == "saved" {
            view.link_actions("Open in Fabric", "Copy Link", ui::text(state, "saved"));
            view.action("Create Another", "again", Value::Null);
            let what = if self.command == "create-notepad" { "The note is in Fabric." } else { "The bookmark is in Fabric." };
            let root = s::detail(&mut view, format!("# Saved\n\n{what}"), vec![], false);
            return view.finish(state, NAME, root);
        }
        if let Some(text) = state["error"].as_str().map(str::to_owned) {
            let reply = s::failed(state, NAME, &text, false);
            return if self.command == "search-fabric" { s::still_searchable(reply) } else { reply };
        }
        if self.command == "search-fabric" {
            return self.search_view(view, state);
        }
        let mut fields = Fields::new(state);
        let title = if self.command == "create-notepad" {
            fields.line("name", "Name", "Optional");
            fields.area("text", "Text", "Markdown is allowed").required();
            "Create Note"
        } else {
            fields.line("url", "Link", "https://example.com").required();
            fields.area("comment", "Comment", "Optional");
            "Create Bookmark"
        };
        let mut folders = vec![(INBOX.to_owned(), "Inbox".to_owned())];
        folders.extend(pairs(state, "folders"));
        fields.choice("folder", "Folder", &folders);
        let names: Vec<String> = pairs(state, "tags").into_iter().map(|(_, name)| name).collect();
        if !names.is_empty() {
            fields.picks("tags", "Tags", &names);
        }
        fields.line("newTags", "New Tags", "Separate with commas");
        view.submit(title, "save", Value::Null);
        s::form_view(view, state, title, fields, false)
    }

    fn search_view(&self, mut view: View, state: &mut Value) -> Value {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let has_more = !state["next"].is_null() && s::rows(state, "items").len() < MOST;
        let mut rows = vec![];
        for item in s::rows(state, "items") {
            let (id, name, kind) = (ui::text(item, "id"), ui::text(item, "name"), kind_name(ui::text(item, "kind")));
            let mut ids = vec![view.action("Open in Fabric", "open", link_to(id))];
            if !ui::text(item, "url").is_empty() {
                ids.push(view.action("Open Web Page", "open", ui::text(item, "url")));
            }
            ids.push(view.action("Copy Link", "copy", link_to(id)));
            ids.push(refresh.clone());
            let mut row = ui::list_item(id, name, "", Some(kind), ids);
            if !ui::text(item, "icon").is_empty() {
                row["props"]["icon"] = item["icon"].clone();
            }
            let markdown = format!("## {}\n\n{}", ui::escape_markdown(name), s::preview(ui::text(item, "text")));
            let facts = [
                ("Kind", kind.to_owned()),
                ("Page", ui::text(item, "url").to_owned()),
                ("Created", s::local_time(ui::text(item, "created"))),
                ("Changed", s::local_time(ui::text(item, "modified"))),
            ];
            s::pane(&mut row, markdown, facts.iter().filter_map(|(k, v)| s::label("List.Item.Detail", k, v)).collect());
            rows.push(row);
        }
        let found = !rows.is_empty();
        if let Some(text) = state["moreError"].as_str() {
            let more = view.action("Load More", "more", Value::Null);
            let mut row = ui::list_item("more-error", "More items did not load", "", None, vec![more]);
            s::pane(&mut row, ui::escape_markdown(text), vec![]);
            rows.push(row);
        } else if !found {
            let text = if ui::text(state, "query").is_empty() {
                "Items you save in Fabric appear here."
            } else {
                "Try another word or another kind."
            };
            rows.push(ui::empty("List.EmptyView", "Nothing found", text, &[refresh]));
        }
        let kinds = std::iter::once(("", "All Kinds")).chain(KINDS);
        let accessory = view.dropdown("Kind", ui::text(state, "kind"), "kind", kinds);
        let props = json!({
            "__hasServerSearch": true, "filtering": false, "isShowingDetail": found,
            "searchBarPlaceholder": "Search Fabric", "searchBarAccessory": accessory,
            "pagination": {"hasMore": has_more, "pageSize": PAGE},
        });
        view.finish(state, NAME, s::list(props, rows))
    }
}

/// `state[key]` as the (id, name) pairs stored there.
fn pairs(state: &Value, key: &str) -> Vec<(String, String)> {
    s::rows(state, key)
        .iter()
        .filter_map(|pair| Some((pair.get(0)?.as_str()?.to_owned(), pair.get(1)?.as_str()?.to_owned())))
        .collect()
}

fn link_to(id: &str) -> String {
    if s::plain_id(id) { format!("https://fabric.so/home?expandedFdocId={id}") } else { "https://fabric.so/home".into() }
}

fn kind_name(kind: &str) -> &'static str {
    KINDS.iter().find(|(id, _)| *id == kind).map_or("Item", |(_, name)| name)
}

fn slim(item: &Value) -> Option<Value> {
    let id = ui::text(item, "id");
    if !s::plain_id(id) {
        return None;
    }
    let (data, page) = (&item["data"], &item["data"]["webpage"]);
    let html = ui::bounded(ui::text(&data["preview"], "content"), 40_000);
    let mut text = s::clip(s::strip_html(&html).trim(), 3000);
    for other in [ui::text(item, "description"), ui::text(page, "description")] {
        if text.is_empty() {
            text = s::clip(&ui::bounded(other, 16_000), 3000);
        }
    }
    let name = Some(ui::clean_line(ui::text(item, "name"), 300)).filter(|n| !n.is_empty()).unwrap_or_else(|| s::first_line(&text, 80));
    let icon = [ui::text(&item["thumbnail"], "sm"), ui::text(&page["favicon"], "url")]
        .into_iter()
        .find(|u| u.starts_with("https://") && u.len() < 2000)
        .unwrap_or_default();
    let link = [ui::text(data, "url"), ui::text(page, "url"), ui::text(item, "url")].into_iter().find_map(s::web_address);
    Some(json!({
        "id": id, "name": if name.is_empty() { "Untitled".to_owned() } else { name }, "kind": item["kind"],
        "text": text, "icon": icon, "url": link, "created": item["createdAt"], "modified": item["modifiedAt"],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_are_reduced() {
        let item = slim(&json!({
            "id": "a-1", "kind": "notepad", "name": "", "thumbnail": {"sm": "javascript:x"},
            "data": {"preview": {"content": "<p>Привет &amp; пока</p>"}, "url": "file:///c:/x"},
        }))
        .unwrap();
        assert_eq!((item["name"].as_str(), item["icon"].as_str()), (Some("Привет & пока"), Some("")));
        assert!(item["url"].is_null());
        assert_eq!(kind_name(ui::text(&item, "kind")), "Note");
        assert!(slim(&json!({"id": "a/b"})).is_none());
        assert_eq!(slim(&json!({"id": "a"})).unwrap()["name"], "Untitled");
    }

    #[test]
    fn links_need_a_clean_id() {
        assert_eq!(link_to("a-1"), "https://fabric.so/home?expandedFdocId=a-1");
        assert_eq!(link_to("a&b"), "https://fabric.so/home");
    }

    #[test]
    fn long_text_stays_whole_characters() {
        let item = slim(&json!({"id": "a", "description": "🙂".repeat(20_000)})).unwrap();
        assert_eq!(item["text"].as_str().unwrap().chars().count(), 3001);
    }
}
