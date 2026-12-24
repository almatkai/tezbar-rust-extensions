//! Karakeep: a self-hosted bookmark server.
//!
//! `state["stack"]` holds the open screens, the last one visible. Each is an object with a
//! `kind`; its data and rows live beside it, so Back returns to exactly what was there.
mod api;
mod bookmarks;
mod docker;
mod library;
mod save;
mod stats;
mod zh;

use crate::shared as s;
use api::Api;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const NAME: &str = "Karakeep";

/// The display preferences, with the manifest's defaults.
struct Prefs {
    chinese: bool,
    link_action: String,
    text_action: String,
    prefill: bool,
    icons: bool,
    pictures: bool,
    tags: bool,
    created: bool,
    description: bool,
    note: bool,
    status: bool,
    summary: bool,
    verbose: bool,
}

impl Prefs {
    fn new(payload: &Value) -> Self {
        let all = &payload["preferences"];
        let on = |key: &str, default: bool| all[key].as_bool().unwrap_or(default);
        let one = |key: &str, default: &str| all[key].as_str().filter(|v| !v.is_empty()).unwrap_or(default).to_owned();
        Self {
            chinese: ui::text(all, "language") == "zh",
            link_action: one("linkMainAction", "openInBrowser"),
            text_action: one("textMainAction", "viewDetail"),
            prefill: on("prefillUrlFromBrowser", true),
            icons: on("showWebsitePreview", true),
            pictures: on("displayBookmarkPreview", true),
            tags: on("displayTags", true),
            created: on("displayCreatedAt", true),
            description: on("displayDescription", true),
            note: on("displayNote", false),
            status: on("displayBookmarkStatus", false),
            summary: on("displaySummary", false),
            verbose: on("verboseLogging", false),
        }
    }
}

struct App<'a> {
    ctx: &'a ExtensionContext,
    api: Api,
    prefs: Prefs,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == s::DISPOSE {
        return Ok(sdk::unchanged());
    }
    let prefs = Prefs::new(payload);
    let chinese = prefs.chinese;
    let reply = match Api::new(payload, prefs.verbose) {
        Ok(api) => App { ctx, api, prefs }.run(command, op, payload, state).await?,
        Err(text) => {
            let mut done = None;
            if let (s::ACTION, Some((verb, data))) = (op, ui::route(state, payload)) {
                done = s::common(ctx, &verb, &data).await;
            }
            match done {
                Some(reply) => reply?,
                None => s::setup(state, NAME, &text),
            }
        }
    };
    Ok(if chinese { zh::translate(reply) } else { reply })
}

impl App<'_> {
    async fn run(&self, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
        match op {
            s::RUN => {
                *state = json!({"stack": []});
                if command == "quickBookmark" {
                    return self.quick(state).await;
                }
                let screen = match command {
                    "bookmarks" => json!({"kind": "marks", "source": "bookmarks", "pick": true}),
                    "notes" => json!({"kind": "marks", "source": "bookmarks?type=text", "title": "Notes"}),
                    "lists" | "tags" | "highlights" | "stats" | "backups" => json!({"kind": command}),
                    "createBookmark" | "createNote" | "createList" => json!({"kind": command}),
                    _ => json!({"kind": "update"}),
                };
                self.push(state, screen).await;
            }
            s::ACTION => {
                let Some((verb, data)) = ui::route(state, payload) else {
                    return Ok(self.render(state));
                };
                if let Some(done) = s::common(self.ctx, &verb, &data).await {
                    return done;
                }
                self.act(&verb, &data, payload, state).await;
            }
            s::SEARCH => {
                if kind(state) != "marks" {
                    return Ok(sdk::unchanged());
                }
                top_mut(state)["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 1000));
            }
            s::MORE => self.load_more(state).await,
            _ => self.load(state).await,
        }
        Ok(self.render(state))
    }

    // ------------------------------------------------------------ screens

    async fn push(&self, state: &mut Value, screen: Value) {
        let kind = ui::text(&screen, "kind").to_owned();
        let item = screen["item"].clone();
        if let Some(stack) = state["stack"].as_array_mut() {
            stack.push(screen);
        }
        self.begin(state, &kind, &item).await;
        self.load(state).await;
    }

    fn pop(&self, state: &mut Value) {
        state["form"] = Value::Null;
        if let Some(stack) = state["stack"].as_array_mut() {
            if stack.len() > 1 {
                stack.pop();
            }
        }
    }

    /// Fills the form of a form screen.
    async fn begin(&self, state: &mut Value, kind: &str, item: &Value) {
        let defaults = match kind {
            "createBookmark" => {
                let link = if self.prefs.prefill { self.link_nearby().await } else { None };
                let (url, title) = link.unwrap_or_default();
                json!({"url": url, "title": title})
            }
            "createNote" | "createTag" => json!({}),
            "createList" => json!({"icon": "🔖", "type": "manual"}),
            "editMark" => json!({
                "title": item["title"], "note": item["note"], "text": item["text"],
                "tags": bookmarks::tag_names(item).join(", "),
            }),
            "editList" => json!({
                "name": item["name"], "icon": item["icon"], "description": item["description"],
                "parent": item["parentId"], "type": item["type"], "query": item["query"],
            }),
            "editTag" => json!({"name": item["name"]}),
            "editHighlight" => json!({"note": item["note"], "color": item["color"]}),
            _ => return,
        };
        s::begin_form(self.ctx, state, &draft_key(kind, item), defaults).await;
    }

    async fn load(&self, state: &mut Value) {
        match kind(state).as_str() {
            "marks" => self.load_marks(state).await,
            "mark" => self.load_mark(state).await,
            "lists" | "pickList" | "createList" | "editList" | "createBookmark" | "createNote" | "tags" => {
                self.load_library(state).await;
            }
            "highlights" => self.load_highlights(state, false).await,
            "backups" => self.load_backups(state).await,
            "stats" => self.load_stats(state).await,
            "update" => self.load_update(state).await,
            _ => {}
        }
    }

    async fn load_more(&self, state: &mut Value) {
        match kind(state).as_str() {
            "marks" => self.more_marks(state).await,
            "highlights" => self.load_highlights(state, true).await,
            _ => {}
        }
    }

    async fn act(&self, verb: &str, data: &Value, payload: &Value, state: &mut Value) {
        let id = data.as_str().unwrap_or_default();
        match verb {
            "back" => self.pop(state),
            "more" => self.load_more(state).await,
            "push" => self.push(state, data.clone()).await,
            "discard" | "again" => {
                let (kind, item) = (kind(state), top(state)["item"].clone());
                s::clear_form(self.ctx, state, &draft_key(&kind, &item)).await;
                top_mut(state)["saved"] = Value::Null;
                self.begin(state, &kind, &item).await;
            }
            "pick" => {
                let chosen = ui::text(&payload["formValues"], "value").to_owned();
                self.pick_source(state, &chosen).await;
            }
            "online" => self.search_online(state).await,
            "save" => {
                s::take_values(state, payload);
                self.save(state).await;
            }
            "rest" => self.finish_steps(state).await,
            "favourite" | "archive" | "summarize" | "deleteMark" | "copyMark" | "viewMark" | "editMark" | "listMark" | "unlistMark" => {
                self.mark_action(verb, id, state).await;
            }
            "addTo" => self.add_to_list(id, state).await,
            "deleteList" | "deleteTag" | "deleteHighlight" | "deleteBackup" | "createBackup" | "copyHighlight" | "markOf" => {
                self.library_action(verb, id, state).await;
            }
            "update" | "startServer" => self.run_docker(verb, state).await,
            _ => self.load(state).await,
        }
    }

    fn render(&self, state: &mut Value) -> Value {
        let mut reply = match kind(state).as_str() {
            "marks" => self.marks_view(state),
            "mark" => self.mark_view(state),
            "pickList" => self.pick_list_view(state),
            "lists" => self.lists_view(state),
            "tags" => self.tags_view(state),
            "highlights" => self.highlights_view(state),
            "highlight" => self.highlight_view(state),
            "backups" => self.backups_view(state),
            "stats" => self.stats_view(state),
            "update" => self.update_view(state),
            _ => self.form(state),
        };
        // A copied text and a short result are both shown as a notice above the view.
        if let Some(text) = state["notice"].take().as_str() {
            let title = if self.prefs.chinese { zh::word(text).unwrap_or(text) } else { text };
            reply["effects"] = json!([{"kind": "toast", "style": "success", "title": title}]);
        }
        reply
    }

    /// Ends a view: the back button inside the command, and the error screen if loading failed.
    fn finish(&self, mut view: View, state: &mut Value, title: &str, mut root: Value) -> Value {
        if deep(state) {
            root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
        }
        view.finish(state, title, root)
    }

    fn error_view(&self, state: &mut Value) -> Option<Value> {
        let text = top(state)["error"].as_str()?.to_owned();
        let mut view = View::default();
        if self.api.is_local() && kind(state) != "update" {
            view.action("Check Local Server", "push", json!({"kind": "update"}));
        }
        let back = deep(state);
        Some(s::failed_with(view, state, NAME, &text, back))
    }
}

fn draft_key(kind: &str, item: &Value) -> String {
    match item["id"].as_str() {
        Some(id) => format!("{kind}-{id}"),
        None => kind.to_owned(),
    }
}

fn top(state: &Value) -> &Value {
    static NONE: Value = Value::Null;
    state["stack"].as_array().and_then(|stack| stack.last()).unwrap_or(&NONE)
}

fn top_mut(state: &mut Value) -> &mut Value {
    if !state["stack"].is_array() {
        state["stack"] = json!([]);
    }
    let last = s::rows(state, "stack").len();
    match state["stack"].as_array_mut() {
        Some(stack) if stack.is_empty() => stack.push(json!({})),
        _ => {}
    }
    &mut state["stack"][last.saturating_sub(1)]
}

fn kind(state: &Value) -> String {
    ui::text(top(state), "kind").to_owned()
}

fn deep(state: &Value) -> bool {
    s::rows(state, "stack").len() > 1
}

/// The search query of trpc-style calls: `{"0": {"json": …}}`.
fn batch(input: Value) -> Value {
    json!({"0": {"json": input}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stack_never_runs_out() {
        let mut state = json!({});
        top_mut(&mut state)["x"] = json!(1);
        assert_eq!(top(&state)["x"], 1);
        assert_eq!(kind(&json!({"stack": 5})), "");
        assert!(!deep(&state));
    }

    #[test]
    fn preferences_fall_back_to_the_manifest() {
        let prefs = Prefs::new(&json!({"preferences": {"displayTags": false, "linkMainAction": ""}}));
        assert!(!prefs.tags && prefs.created && !prefs.note);
        assert_eq!(prefs.link_action, "openInBrowser");
    }
}
