//! Capacities: talks to the desktop app's local interface on port 10334.
use crate::shared::{self as s, Failure, Fields};
use chrono::Local;
use serde_json::{json, Value};
use std::{collections::BTreeSet, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const NAME: &str = "Capacities";
const API: &str = "http://localhost:10334";
const STORE: &str = "capacities";
const PRIORITIES: [(&str, &str); 4] = [("empty", "None"), ("low", "Low"), ("medium", "Medium"), ("high", "High")];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == s::DISPOSE {
        return Ok(sdk::unchanged());
    }
    let token = match s::credential(payload, "communicationToken", "Capacities communication token") {
        Ok(token) => token,
        Err(text) => {
            if let (s::ACTION, Some((verb, data))) = (op, ui::route(state, payload)) {
                if let Some(done) = s::common(ctx, &verb, &data).await {
                    return done;
                }
            }
            return Ok(s::setup(state, NAME, &text));
        }
    };
    let app = App { ctx, command, token };
    match op {
        s::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(app.render(state));
            };
            app.act(&verb, &data, payload, state).await
        }
        s::SEARCH if command == "search-content" => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 1000));
            tokio::time::sleep(Duration::from_millis(200)).await;
            app.search(state).await;
            Ok(app.render(state))
        }
        s::RUN => app.start(state).await,
        _ => app.reload(state).await,
    }
}

struct App<'a> {
    ctx: &'a ExtensionContext,
    command: &'a str,
    token: String,
}

impl App<'_> {
    async fn send(&self, request: Request) -> Result<Value, Failure> {
        let request = request.allow_http().header("Accept", "application/json").bearer(&self.token);
        s::json(request, NAME, &[&self.token]).await.map_err(|mut failure| {
            if failure.unreachable() {
                failure.text = "Capacities did not answer. Start the Capacities desktop app and switch on its launcher integration, then refresh.".into();
            }
            failure
        })
    }

    async fn start(&self, state: &mut Value) -> CoreResult {
        *state = json!({"query": "", "space": self.remembered().await});
        if !matches!(self.command, "open-spaces" | "search-content") {
            s::begin_form(self.ctx, state, self.command, self.defaults().await).await;
        }
        self.reload(state).await
    }

    async fn remembered(&self) -> String {
        let store = sdk::read_store(self.ctx, STORE).await.unwrap_or_default();
        ui::text(&store["spaces"], self.command).to_owned()
    }

    async fn remember(&self, space: &str) {
        let (command, space) = (self.command.to_owned(), space.to_owned());
        // Only a convenience: the next start simply asks again if this fails.
        let _ = sdk::update_store(self.ctx, STORE, move |store| {
            store["spaces"][&command] = json!(space);
            Ok(())
        })
        .await;
    }

    async fn defaults(&self) -> Value {
        if self.command != "create-weblink" {
            return json!({});
        }
        let link = match s::browser_tab().await {
            Some((address, _)) => Some(address),
            None => s::web_address(&s::clipboard(self.ctx).await),
        };
        json!({"url": link.unwrap_or_default()})
    }

    async fn reload(&self, state: &mut Value) -> CoreResult {
        // An open form is never replaced by a reload, or the typed text would be gone.
        let form_open = state["form"].is_object() && !s::rows(state, "spaces").is_empty();
        if state["screen"] != "saved" && !form_open {
            state["error"] = Value::Null;
            match self.send(Request::get(format!("{API}/spaces"))).await {
                Ok(reply) => {
                    state["spaces"] = s::rows(&reply, "spaces").iter().filter(|x| s::plain_id(ui::text(x, "id"))).cloned().collect();
                    let known = s::rows(state, "spaces").iter().any(|x| x["id"] == state["space"]);
                    if !known {
                        state["space"] = json!("");
                    }
                    if self.command == "search-content" {
                        self.search(state).await;
                    }
                }
                Err(failure) => state["error"] = json!(failure.text),
            }
        }
        Ok(self.render(state))
    }

    async fn search(&self, state: &mut Value) {
        state["results"] = json!([]);
        state["error"] = Value::Null;
        let query = ui::text(state, "query").to_owned();
        let chosen = ui::text(state, "space").to_owned();
        let spaces: Vec<String> = s::rows(state, "spaces")
            .iter()
            .map(|x| ui::text(x, "id").to_owned())
            .filter(|id| chosen.is_empty() || *id == chosen)
            .collect();
        if query.is_empty() || spaces.is_empty() {
            return;
        }
        let body = json!({"mode": "fullText", "searchTerm": query, "spaceIds": spaces});
        match self.send(Request::post(format!("{API}/search"), body)).await {
            Ok(reply) => {
                state["results"] = s::rows(&reply, "results").iter().take(100).cloned().collect();
                self.load_types(state).await;
            }
            Err(failure) => state["error"] = json!(failure.text),
        }
    }

    /// Names of the user's own object types, once per space. Rows show a general name without them.
    async fn load_types(&self, state: &mut Value) {
        let spaces: BTreeSet<String> = s::rows(state, "results")
            .iter()
            .filter(|r| builtin(ui::text(r, "structureId")).is_none())
            .map(|r| ui::text(r, "spaceId").to_owned())
            .filter(|id| s::plain_id(id) && state["types"][id].is_null())
            .take(5)
            .collect();
        for space in spaces {
            let Ok(reply) = self.send(Request::get(format!("{API}/space-info?spaceid={space}"))).await else {
                continue;
            };
            let mut names = json!({});
            for kind in s::rows(&reply, "structures") {
                names[ui::text(kind, "id")] = json!(ui::clean_line(ui::text(kind, "title"), 200));
            }
            state["types"][&space] = names;
        }
    }

    async fn act(&self, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
        if let Some(done) = s::common(self.ctx, verb, data).await {
            return done;
        }
        match verb {
            "app" => return s::open_app(self.ctx, &format!("capacities://{}", data.as_str().unwrap_or_default()), NAME).await,
            "space" => {
                state["space"] = payload["formValues"]["value"].clone();
                self.remember(ui::text(state, "space")).await;
                self.search(state).await;
            }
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
        let space = match s::rows(state, "spaces") {
            [only] => ui::text(only, "id").to_owned(),
            _ => s::text_of(&values, "space"),
        };
        if space.is_empty() {
            s::form_error(state, "space", "Choose a space");
        }
        let request = self.request(&values, &space, state);
        if s::has_form_errors(state) || !s::may_send(self.ctx, state).await {
            return;
        }
        let (path, body) = request;
        // Some of these answers have no body, so only the status counts.
        let request = Request::post(format!("{API}/{path}"), body).allow_http().bearer(&self.token);
        match s::call(request, NAME, &[&self.token]).await {
            Ok(_) => {
                self.remember(&space).await;
                s::clear_form(self.ctx, state, self.command).await;
                state["screen"] = json!("saved");
                state["saved"] = json!(space);
            }
            Err(mut failure) => {
                if failure.unreachable() {
                    failure.text = "Capacities did not answer. Start the Capacities desktop app, then save again.".into();
                }
                s::keep_form(self.ctx, state, self.command, &failure).await;
            }
        }
    }

    fn request(&self, values: &Value, space: &str, state: &mut Value) -> (&'static str, Value) {
        let notes = Some(s::text_of(values, "mdText")).filter(|t| !t.is_empty());
        match self.command {
            "create-weblink" => {
                let link = s::web_address(ui::text(values, "url"));
                if link.is_none() {
                    s::form_error(state, "url", "Enter a full web address, such as https://example.com");
                }
                let tags = s::split_tags(ui::text(values, "tags"));
                if tags.len() > 10 {
                    s::form_error(state, "tags", "Use at most 10 tags");
                }
                let tags = if tags.is_empty() { Value::Null } else { json!(tags) };
                ("save-weblink", s::object(vec![("spaceId", json!(space)), ("url", json!(link)), ("mdText", json!(notes)), ("tags", tags)]))
            }
            "create-task" => {
                let title = ui::clean_line(ui::text(values, "title"), 2000);
                if title.is_empty() {
                    s::form_error(state, "title", "Enter a title");
                }
                let mut when = |field: &str| match s::parse_when(ui::text(values, field), Local::now().date_naive()) {
                    Ok(None) => Value::Null,
                    Ok(Some(at)) => {
                        let resolution = if matches!(at, s::When::Day(_)) { "day" } else { "time" };
                        json!({"dateResolution": resolution, "startTime": at.iso()})
                    }
                    Err(text) => {
                        s::form_error(state, field, &text);
                        Value::Null
                    }
                };
                let (date, deadline) = (when("date"), when("deadline"));
                let priority = Some(s::text_of(values, "priority")).filter(|p| ["low", "medium", "high"].contains(&p.as_str()));
                let body = s::object(vec![
                    ("spaceId", json!(space)),
                    ("title", json!(title)),
                    ("mdText", json!(notes)),
                    ("priority", json!(priority)),
                    ("date", date),
                    ("deadline", deadline),
                ]);
                ("save-task", body)
            }
            _ => {
                if notes.is_none() {
                    s::form_error(state, "mdText", "Enter some text");
                }
                ("save-to-daily-note", json!({"spaceId": space, "mdText": notes}))
            }
        }
    }

    // ------------------------------------------------------------ views

    fn render(&self, state: &mut Value) -> Value {
        let mut view = View::default();
        if state["screen"] == "saved" {
            view.action("Open Capacities", "app", state["saved"].clone());
            view.action("Create Another", "again", Value::Null);
            let root = s::detail(&mut view, format!("# Saved\n\n{}", self.done()), vec![], false);
            return view.finish(state, NAME, root);
        }
        if let Some(text) = state["error"].as_str().map(str::to_owned) {
            view.action("Open Capacities", "app", "");
            let reply = s::failed_with(view, state, NAME, &text, false);
            return if self.command == "search-content" { s::still_searchable(reply) } else { reply };
        }
        if s::rows(state, "spaces").is_empty() {
            return s::failed(state, NAME, "Capacities has no spaces to show.", false);
        }
        match self.command {
            "open-spaces" => self.spaces_view(view, state),
            "search-content" => self.search_view(view, state),
            _ => self.form(view, state),
        }
    }

    fn done(&self) -> &'static str {
        match self.command {
            "create-weblink" => "The link is in Capacities.",
            "create-task" => "The task is in Capacities.",
            _ => "The text is in today's daily note.",
        }
    }

    fn spaces_view(&self, mut view: View, state: &mut Value) -> Value {
        let spaces = s::rows(state, "spaces")
            .iter()
            .map(|space| {
                let id = ui::text(space, "id");
                let ids = vec![
                    view.action("Open in Capacities", "app", id),
                    view.action("Open in Browser", "open", format!("https://app.capacities.io/{id}")),
                    view.action("Copy Space ID", "copy", id),
                    view.action("Refresh", "refresh", Value::Null),
                ];
                ui::list_item(id, &space_title(space), "", None, ids)
            })
            .collect();
        let root = s::list(json!({"searchBarPlaceholder": "Filter spaces"}), spaces);
        view.finish(state, NAME, root)
    }

    fn search_view(&self, mut view: View, state: &mut Value) -> Value {
        let spaces = s::rows(state, "spaces").to_vec();
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let mut rows = vec![];
        for (index, hit) in s::rows(state, "results").iter().enumerate() {
            let (space, id) = (ui::text(hit, "spaceId"), ui::text(hit, "id"));
            if !s::plain_id(space) || !s::plain_id(id) {
                continue;
            }
            let mut ids = vec![
                view.action("Open in Capacities", "app", format!("{space}/{id}")),
                view.action("Open in Browser", "open", format!("https://app.capacities.io/{space}/{id}")),
            ];
            let snippets = snippets(hit);
            if !snippets.is_empty() {
                let plain: Vec<String> = snippets.iter().map(|t| s::strip_html(t)).collect();
                ids.push(view.action("Copy Content", "copy", plain.join("\n\n")));
            }
            ids.push(refresh.clone());
            let kind = ui::text(hit, "structureId");
            let kind = builtin(kind).unwrap_or_else(|| state["types"][space][kind].as_str().unwrap_or("Object"));
            let title = Some(ui::clean_line(ui::text(hit, "title"), 500)).filter(|t| !t.is_empty());
            let title = title.unwrap_or_else(|| "Untitled".into());
            let place = spaces.iter().find(|x| x["id"] == space).map(space_title).unwrap_or_default();
            let mut row = ui::list_item(&format!("{index}-{id}"), &title, "", Some(kind), ids);
            let mut text = format!("## {}\n\n", ui::escape_markdown(&title));
            text.push_str(&snippets.iter().map(|t| marked(t)).collect::<Vec<_>>().join("\n\n---\n\n"));
            let meta = [("Type", kind), ("Space", place.as_str())];
            s::pane(&mut row, text, meta.iter().filter_map(|(k, v)| s::label("List.Item.Detail", k, v)).collect());
            rows.push(row);
        }
        let found = !rows.is_empty();
        if !found {
            let (title, text) = if ui::text(state, "query").is_empty() {
                ("Search Capacities", "Type a word to look for in your notes.")
            } else {
                ("Nothing found", "Try another word or another space.")
            };
            rows.push(ui::empty("List.EmptyView", title, text, &[refresh]));
        }
        let mut props = json!({
            "__hasServerSearch": true, "filtering": false, "isShowingDetail": found,
            "searchBarPlaceholder": "Search your content",
        });
        if spaces.len() > 1 {
            let names: Vec<(String, String)> = spaces.iter().map(|x| (ui::text(x, "id").to_owned(), space_title(x))).collect();
            let options = std::iter::once(("", "All Spaces")).chain(names.iter().map(|(id, t)| (id.as_str(), t.as_str())));
            props["searchBarAccessory"] = view.dropdown("Space", ui::text(state, "space"), "space", options);
        }
        view.finish(state, NAME, s::list(props, rows))
    }

    fn form(&self, mut view: View, state: &mut Value) -> Value {
        let spaces: Vec<(String, String)> =
            s::rows(state, "spaces").iter().map(|x| (ui::text(x, "id").to_owned(), space_title(x))).collect();
        if state["form"]["values"]["space"].is_null() {
            state["form"]["values"]["space"] = state["space"].clone();
        }
        let mut fields = Fields::new(state);
        let (title, save) = match self.command {
            "create-weblink" => {
                fields.line("url", "Link", "https://example.com").required();
                fields.line("tags", "Tags", "Separate with commas, at most 10");
                fields.area("mdText", "Notes", "Markdown is allowed");
                ("Save Weblink", "Save Weblink")
            }
            "create-task" => {
                fields.line("title", "Title", "What needs to be done").required();
                fields.area("mdText", "Notes", "Markdown is allowed");
                fields.choice("priority", "Priority", &PRIORITIES.map(|(v, t)| (v.to_owned(), t.to_owned())));
                fields.line("date", "Date", "2026-01-31 or 2026-01-31 14:30");
                fields.line("deadline", "Deadline", "2026-01-31 or 2026-01-31 14:30");
                ("Create Task", "Create Task")
            }
            _ => {
                fields.area("mdText", "Text", "Markdown is allowed").required();
                ("Save to Daily Note", "Save")
            }
        };
        if spaces.len() > 1 {
            fields.choice("space", "Space", &spaces);
        }
        view.submit(save, "save", Value::Null);
        s::form_view(view, state, title, fields, false)
    }
}

fn space_title(space: &Value) -> String {
    let title = ui::clean_line(ui::text(space, "title"), 300);
    if title.is_empty() { "Untitled space".into() } else { title }
}

fn snippets(hit: &Value) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for text in s::rows(hit, "highlights").iter().flat_map(|h| s::rows(h, "snippets")).filter_map(Value::as_str) {
        let text = ui::bounded(text, 4000);
        if !text.trim().is_empty() && !found.contains(&text) {
            found.push(text);
        }
        if found.len() == 12 {
            break;
        }
    }
    found
}

/// A snippet as Markdown: the service marks hits with `<b>`, everything else is plain text.
fn marked(snippet: &str) -> String {
    let mut out = String::new();
    for (index, part) in snippet.split("<b>").enumerate() {
        let (hit, rest) = match part.split_once("</b>") {
            Some((hit, rest)) if index > 0 => (hit.trim(), rest),
            _ => ("", part),
        };
        if !hit.is_empty() {
            out.push_str(&format!("**{}**", ui::escape_markdown(&s::strip_html(hit))));
        }
        out.push_str(&ui::escape_markdown(&s::strip_html(rest)));
    }
    out
}

fn builtin(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "RootSpace" => "Space",
        "RootDatabase" => "Collection",
        "RootQuery" => "Query",
        "RootPage" => "Page",
        "MediaImage" => "Image",
        "MediaPDF" => "PDF",
        "MediaAudio" => "Audio",
        "MediaVideo" => "Video",
        "MediaWebResource" => "Weblink",
        "MediaFile" => "File",
        "MediaTweet" => "Tweet",
        "RootAIChat" => "AI Chat",
        "RootSimpleTable" => "Table",
        "RootDailyNote" => "Daily Note",
        "RootTag" => "Tag",
        "RootStructure" => "Object Type",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_are_bold_and_the_rest_is_plain() {
        assert_eq!(marked("a <b>кот</b> *b*"), "a **кот** \\*b\\*");
        assert_eq!(marked("<b>open"), "open");
        assert_eq!(marked("x</b>y"), "xy");
        assert_eq!(marked(""), "");
    }

    #[test]
    fn snippets_survive_odd_answers() {
        assert!(snippets(&json!({"highlights": "x"})).is_empty());
        let hit = json!({"highlights": [{"snippets": ["a", "a", 3, " "]}, {"snippets": ["🙂"]}]});
        assert_eq!(snippets(&hit), ["a", "🙂"]);
    }
}
