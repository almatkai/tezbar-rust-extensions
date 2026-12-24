//! HackMD notes of the user and their teams, plus the public release notes.
use crate::shared::{self, Failure, ACTION, DISPOSE, RUN, SEARCH};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web::{Body, Request};

const NAME: &str = "HackMD";
const KEY_PAGE: &str = "https://hackmd.io/settings#api";
const RELEASES: &str = "https://hackmd.io/release-notes/download";
const RELEASES_PAGE: &str = "https://hackmd.io/release-notes";
/// The dropdown value of the user's own notes. Team paths never contain `@`.
const OWN: &str = "@me";
const MOST: usize = 100;
const PINS: &str = "pins";
const READERS: [(&str, &str); 3] = [("owner", "Only me"), ("signed_in", "Signed-in people"), ("guest", "Everyone")];

struct Api {
    token: String,
    base: String,
    site: String,
}

impl Api {
    fn new(payload: &Value) -> Result<Self, String> {
        let address = |name, fallback: &str| {
            let typed = shared::pref(payload, name);
            shared::base_address(if typed.is_empty() { fallback } else { &typed })
        };
        Ok(Self {
            token: shared::credential(payload, "api_token", "HackMD API token")?,
            base: address("api_base_url", "https://api.hackmd.io/v1")?,
            site: address("instance_url", "https://hackmd.io")?,
        })
    }

    fn request(&self, method: Method, path: &str) -> Request {
        // The user may run HackMD on their own network.
        Request::new(method, format!("{}{path}", self.base)).bearer(&self.token).allow_http()
    }

    async fn get(&self, path: &str) -> Result<Value, Failure> {
        shared::json(self.request(Method::GET, path), NAME, &[&self.token]).await
    }

    async fn write(&self, method: Method, path: &str, body: Body) -> Result<tezbar_port_kit::web::Reply, Failure> {
        shared::call(self.request(method, path).body(body), NAME, &[&self.token]).await
    }
}

/// `/notes` or `/teams/<path>/notes`, with an optional note id.
fn notes_path(team: &str, id: &str) -> String {
    let mut path = if team.is_empty() || team == OWN {
        "/notes".to_owned()
    } else {
        format!("/teams/{}/notes", sdk::encode_component(team))
    };
    if !id.is_empty() {
        path = format!("{path}/{}", sdk::encode_component(id));
    }
    path
}

/// The page of a note, as HackMD itself links to it.
fn note_url(site: &str, me: &str, note: &Value) -> String {
    let first = |keys: &[&str]| keys.iter().map(|k| ui::text(note, k)).find(|v| !v.is_empty()).unwrap_or_default().to_owned();
    let owner = match first(&["userPath", "teamPath"]) {
        found if !found.is_empty() => found,
        _ if note["teamPath"].is_null() => me.to_owned(),
        _ => String::new(),
    };
    let short = first(&["shortId", "id"]);
    if owner.is_empty() {
        let mode = match ui::text(note, "publishType") {
            "view" => "s/",
            "slide" => "p/",
            "book" => "c/",
            _ => "",
        };
        return format!("{site}/{mode}{}", sdk::encode_component(&short));
    }
    let name = Some(first(&["permalink"])).filter(|p| !p.is_empty()).unwrap_or(short);
    format!("{site}/@{}/{}", sdk::encode_component(&owner), sdk::encode_component(&name))
}

/// What the lists need of a note. The text is loaded when a note is opened.
fn slim(note: &Value) -> Value {
    let mut out = json!({});
    for key in ["id", "title", "tags", "createdAt", "lastChangedAt", "publishType", "permalink", "shortId", "userPath", "teamPath", "readPermission", "writePermission"] {
        out[key] = note[key].clone();
    }
    out
}

fn tags(note: &Value) -> Vec<String> {
    shared::rows(note, "tags").iter().filter_map(Value::as_str).map(|t| shared::line_or(t, 40, "")).filter(|t| !t.is_empty()).take(12).collect()
}

fn title(note: &Value) -> String {
    shared::line_or(ui::text(note, "title"), 200, "Untitled")
}

fn stamp(note: &Value) -> i64 {
    [&note["lastChangedAt"], &note["createdAt"]].into_iter().find_map(shared::moment).map_or(0, |at| at.timestamp_millis())
}

async fn pinned(ctx: &ExtensionContext, team: &str) -> Vec<String> {
    let store = sdk::read_store(ctx, PINS).await.unwrap_or_default();
    shared::rows(&store, team).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

async fn load_me(api: &Api, state: &mut Value) -> Result<(), Failure> {
    if !state["me"].is_object() {
        let me = api.get("/me").await?;
        let teams: Vec<Value> = shared::rows(&me, "teams")
            .iter()
            .filter(|t| !ui::text(t, "path").is_empty())
            .map(|t| json!({"path": t["path"], "name": shared::line_or(ui::text(t, "name"), 60, ui::text(t, "path"))}))
            .collect();
        state["me"] = json!({"path": ui::text(&me, "userPath"), "teams": teams});
    }
    Ok(())
}

// ---------------------------------------------------------------- lists

async fn notes_view(ctx: &ExtensionContext, api: &Api, history: bool, state: &mut Value) -> Result<Value, Failure> {
    load_me(api, state).await?;
    let team = Some(ui::text(state, "team")).filter(|t| !t.is_empty() && !history).unwrap_or(OWN).to_owned();
    if !state["notes"].is_array() {
        let path = if history { "/history".to_owned() } else { notes_path(&team, "") };
        let found = api.get(&path).await?;
        let found = found.as_array().ok_or("HackMD sent an answer that could not be read. Try again later.")?;
        let mut notes: Vec<Value> = found.iter().filter(|n| !ui::text(n, "id").is_empty()).map(slim).collect();
        if !history {
            notes.sort_by_key(|n| std::cmp::Reverse(stamp(n)));
        }
        state["notes"] = json!(notes);
    }
    let query = ui::text(state, "query").to_owned();
    let me = state["me"].clone();
    let all: Vec<&Value> = shared::rows(state, "notes")
        .iter()
        .filter(|n| shared::matches(&query, &[ui::text(n, "title"), &tags(n).join("\n")]))
        .collect();
    let pins = if history { vec![] } else { pinned(ctx, &team).await };
    let top: Vec<&Value> = pins.iter().filter_map(|id| all.iter().find(|n| n["id"] == id.as_str()).copied()).collect();
    let others: Vec<&Value> = all.iter().filter(|n| !pins.iter().any(|id| n["id"] == id.as_str())).copied().collect();
    let mut view = View::default();
    let mut row = |note: &Value, pin: Option<bool>| {
        let url = note_url(&api.site, ui::text(&me, "path"), note);
        let id = ui::text(note, "id");
        let mut ids = vec![
            view.action("Show Note", "show", id),
            view.action("Open in Browser", "open", url.as_str()),
            view.action("Edit Note", "edit", id),
            view.action("Edit in Browser", "open", format!("{url}/edit")),
            view.action("Copy Note Link", "copy", url),
        ];
        if let Some(pin) = pin {
            ids.push(view.action(if pin { "Unpin Note" } else { "Pin Note" }, "pin", id));
        }
        ids.push(view.action("Create Note", "create", Value::Null));
        ids.push(view.action("Refresh", "refresh", Value::Null));
        let delete = view.action("Delete Note", "delete", json!({"id": id, "team": note["teamPath"], "title": title(note)}));
        shared::destructive(&mut view, &delete);
        ids.push(delete);
        ui::list_item(id, &title(note), &tags(note).join(", "), Some(&shared::day_text(&json!(stamp(note)))), ids)
    };
    let mut sections = vec![];
    if !top.is_empty() {
        sections.push(ui::section("Pinned", top.iter().map(|n| row(n, Some(true))).collect()));
    }
    if !others.is_empty() {
        let name = if others.len() > MOST {
            format!("Newest {MOST} of {}. Type to find the others.", others.len())
        } else if history {
            "Recent".into()
        } else {
            "Notes".into()
        };
        let pin = (!history).then_some(false);
        sections.push(ui::section(&name, others.iter().take(MOST).map(|n| row(n, pin)).collect()));
    }
    if sections.is_empty() {
        let ids = [view.action("Create Note", "create", Value::Null), view.action("Refresh", "refresh", Value::Null)];
        let (head, text) = if query.is_empty() { ("No notes here yet", "Create one, or press Refresh.") } else { ("Nothing found", "Try fewer or other words.") };
        sections.push(ui::empty("List.EmptyView", head, text, &ids));
    }
    let own = ui::text(&me, "path").to_owned();
    let home = if team == OWN { format!("{}/?nav=overview", api.site) } else { format!("{}/team/{}?nav=overview", api.site, sdk::encode_component(&team)) };
    view.action("Open Workspace", "open", home);
    let profile = if team == OWN { own } else { team.clone() };
    if !profile.is_empty() {
        view.action("Open Profile", "open", format!("{}/@{}", api.site, sdk::encode_component(&profile)));
    }
    let mut props = json!({"searchBarPlaceholder": "Search by title or tag", "__hasServerSearch": true, "filtering": false});
    if !history {
        let options = shared::rows(&me, "teams").iter().map(|t| (ui::text(t, "path"), ui::text(t, "name")));
        props["searchBarAccessory"] = view.dropdown("Workspace", &team, "team", std::iter::once((OWN, "My Workspace")).chain(options));
    }
    let name = if history { "HackMD History" } else { "HackMD Notes" };
    Ok(view.finish(state, name, shared::list(props, sections)))
}

// ---------------------------------------------------------------- one note

async fn note_view(api: &Api, id: &str, back: bool, state: &mut Value) -> Result<Value, Failure> {
    load_me(api, state).await?;
    let note = api.get(&notes_path("", id)).await?;
    let url = note_url(&api.site, ui::text(&state["me"], "path"), &note);
    let mut view = View::default();
    view.action("Open in Browser", "open", url.as_str());
    view.action("Edit Note", "edit", id);
    view.action("Edit in Browser", "open", format!("{url}/edit"));
    view.action("Copy Note Link", "copy", url.as_str());
    view.action("Copy Text", "copy", ui::text(&note, "content"));
    view.action("Refresh", "refresh", Value::Null);
    let delete = view.action("Delete Note", "delete", json!({"id": id, "team": note["teamPath"], "title": title(&note)}));
    shared::destructive(&mut view, &delete);
    let name = |key: &str| READERS.iter().find(|(value, _)| note[key] == *value).map_or("", |(_, title)| title);
    let place = Some(ui::text(&note, "teamPath")).filter(|t| !t.is_empty()).unwrap_or("My Workspace");
    let row = |title: &str, text: &str| shared::label("Detail", title, text);
    let metadata = [
        row("Title", &title(&note)),
        row("Workspace", place),
        shared::tag_row("Detail", "Tags", &tags(&note)),
        row("Can read", name("readPermission")),
        row("Can edit", name("writePermission")),
        row("Changed", &shared::time_text(&note["lastChangedAt"])),
        row("Created", &shared::time_text(&note["createdAt"])),
        row("Address", &url),
        row("ID", id),
    ];
    let text = ui::text(&note, "content");
    let markdown = if text.trim().is_empty() { "*This note is empty.*".into() } else { shared::note_markdown(text) };
    let mut root = shared::detail(&markdown, metadata.into_iter().flatten().collect());
    if back {
        shared::go_back(&mut view, &mut root);
    }
    Ok(view.finish(state, &title(&note), root))
}

fn form(view: &mut View, submit: &str, target: Value, note: &Value, head: Value) -> Value {
    view.submit(submit, "save", target);
    view.action("Open Settings", "settings", Value::Null);
    let permission = |key: &str, fallback| Some(ui::text(note, key)).filter(|v| !v.is_empty()).unwrap_or(fallback).to_owned();
    ui::node("Form", json!({}), vec![
        head,
        shared::required(shared::input("TextArea", "content", "Text", ui::text(note, "content"), "# Title\n\nMarkdown text")),
        shared::choice("readPermission", "Who can read", &permission("readPermission", "guest"), READERS),
        shared::choice("writePermission", "Who can edit", &permission("writePermission", "signed_in"), READERS),
    ])
}

async fn create_view(api: &Api, back: bool, state: &mut Value) -> Result<Value, Failure> {
    load_me(api, state).await?;
    let me = state["me"].clone();
    let teams = shared::rows(&me, "teams").iter().map(|t| (ui::text(t, "path"), ui::text(t, "name")));
    let chosen = Some(ui::text(state, "team")).filter(|t| !t.is_empty()).unwrap_or(OWN);
    let head = shared::choice("teamPath", "Workspace", chosen, std::iter::once((OWN, "My Workspace")).chain(teams));
    let mut view = View::default();
    let mut root = form(&mut view, "Create Note", Value::Null, &json!({}), head);
    if back {
        shared::go_back(&mut view, &mut root);
    }
    Ok(view.finish(state, "Create Note", root))
}

async fn edit_view(api: &Api, id: &str, state: &mut Value) -> Result<Value, Failure> {
    let note = api.get(&notes_path("", id)).await?;
    let mut view = View::default();
    let head = shared::note("Note", &title(&note));
    let mut root = form(&mut view, "Save Note", json!({"id": id, "team": note["teamPath"]}), &note, head);
    shared::go_back(&mut view, &mut root);
    Ok(view.finish(state, "Edit Note", root))
}

/// Creates or changes a note and answers with its id.
async fn save(api: &Api, target: &Value, payload: &Value) -> Result<String, String> {
    let content = ui::text(&payload["formValues"], "content");
    if content.trim().is_empty() {
        return Err("Write some text first".into());
    }
    let mut body = json!({"content": content});
    for key in ["readPermission", "writePermission"] {
        let value = shared::typed(payload, key);
        if READERS.iter().any(|(known, _)| *known == value) {
            body[key] = json!(value);
        }
    }
    if let Some(id) = target["id"].as_str() {
        // HackMD answers 202 with a plain word here, so only the status counts.
        api.write(Method::PATCH, &notes_path(ui::text(target, "team"), id), Body::Json(body)).await?;
        return Ok(id.to_owned());
    }
    let reply = api.write(Method::POST, &notes_path(&shared::typed(payload, "teamPath"), ""), Body::Json(body)).await?;
    let id = shared::plain(&reply.json().unwrap_or_default()["id"]);
    if id.is_empty() { Err("HackMD created the note but did not say which one it is. Find it with Browse Notes.".into()) } else { Ok(id) }
}

// ---------------------------------------------------------------- release notes

struct Release {
    title: String,
    date: String,
    text: String,
}

/// The document has one second-level heading per release, written as `## x` or underlined.
fn releases(document: &str) -> Vec<Release> {
    let lines: Vec<&str> = document.lines().collect();
    let mut found: Vec<Release> = vec![];
    let mut skip = false;
    let mut fenced = false;
    for (index, line) in lines.iter().enumerate() {
        if std::mem::take(&mut skip) {
            continue;
        }
        fenced ^= line.trim_start().starts_with("```");
        let underlined = lines.get(index + 1).is_some_and(|next| next.trim_end().len() > 2 && next.trim_end().bytes().all(|b| b == b'-'))
            && !line.trim().is_empty()
            && !line.starts_with(['-', '*', '>', '|', ' ']);
        let heading = line.strip_prefix("## ").or(underlined.then_some(*line)).filter(|_| !fenced);
        if let Some(heading) = heading {
            skip = underlined;
            let (title, date) = split_date(&shared::line_or(&shared::strip_html(heading), 160, "Release"));
            found.push(Release { title, date, text: String::new() });
        } else if let Some(current) = found.last_mut() {
            current.text.push_str(line);
            current.text.push('\n');
        }
    }
    found.retain(|r| !r.text.trim().is_empty());
    found
}

/// `EE 1.90.5 2026-12-21 11:54` as the name and the date.
fn split_date(heading: &str) -> (String, String) {
    let words: Vec<&str> = heading.split_whitespace().collect();
    let date = words.iter().position(|w| chrono::NaiveDate::parse_from_str(w.trim_matches(['(', ')']), "%Y-%m-%d").is_ok());
    match date {
        Some(at) if at > 0 => (words[..at].join(" "), words[at].trim_matches(['(', ')']).to_owned()),
        _ => (heading.to_owned(), String::new()),
    }
}

async fn releases_view(state: &mut Value) -> Result<Value, Failure> {
    if !state["document"].is_string() {
        // The document is public, so the key stays home.
        let reply = shared::call(Request::get(RELEASES).follow(), NAME, &[]).await?;
        state["document"] = json!(ui::bounded(&reply.text(), 1_500_000));
    }
    let query = ui::text(state, "query").to_owned();
    let all = releases(ui::text(state, "document"));
    let mut view = View::default();
    let mut rows = vec![];
    for (index, release) in all.iter().enumerate().filter(|(_, r)| shared::matches(&query, &[&r.title, &r.date, &r.text])).take(60) {
        let ids = vec![
            view.action("Copy Changelog", "copy", release.text.trim()),
            view.action("Open Release Notes", "open", RELEASES_PAGE),
            view.action("Refresh", "refresh", Value::Null),
        ];
        let mut row = ui::list_item(&format!("release-{index}"), &release.title, "", Some(&release.date), ids);
        shared::pane(&mut row, &shared::note_markdown(&shared::clip(&release.text, 12_000)), vec![]);
        rows.push(row);
    }
    let showing = !rows.is_empty();
    if rows.is_empty() {
        let ids = [view.action("Open Release Notes", "open", RELEASES_PAGE), view.action("Refresh", "refresh", Value::Null)];
        let (head, text) = if all.is_empty() { ("No releases found", "HackMD may have changed the page. Open it in the browser.") } else { ("Nothing found", "Try fewer or other words.") };
        rows.push(ui::empty("List.EmptyView", head, text, &ids));
    }
    let props = json!({"searchBarPlaceholder": "Search release notes", "__hasServerSearch": true, "filtering": false, "isShowingDetail": showing});
    Ok(view.finish(state, "HackMD Release Notes", shared::list(props, rows)))
}

// ---------------------------------------------------------------- command

async fn render(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> Value {
    if command == "view-release-notes" {
        return match releases_view(state).await {
            Ok(view) => view,
            Err(failure) => shared::failed(state, NAME, &failure.text, false),
        };
    }
    let api = match Api::new(payload) {
        Ok(api) => api,
        Err(text) => return shared::setup(state, NAME, &text, KEY_PAGE),
    };
    let screen = state["screen"].clone();
    let id = ui::text(&screen, "id");
    let back = command != "create-note";
    let result = match ui::text(&screen, "kind") {
        "note" => note_view(&api, id, back, state).await,
        "edit" => edit_view(&api, id, state).await,
        "create" => create_view(&api, back, state).await,
        _ => notes_view(ctx, &api, command == "view-history", state).await,
    };
    result.unwrap_or_else(|failure| shared::failed(state, NAME, &failure.text, back && screen.is_object()))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        DISPOSE => return Ok(sdk::unchanged()),
        RUN => {
            *state = json!({"query": ""});
            if command == "create-note" {
                state["screen"] = json!({"kind": "create"});
            }
        }
        SEARCH => state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500)),
        ACTION => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = shared::common(ctx, &verb, &data).await {
                    return done;
                }
                return act(ctx, command, &verb, &data, payload, state).await;
            }
        }
        _ => {}
    }
    Ok(render(ctx, command, payload, state).await)
}

async fn act(ctx: &ExtensionContext, command: &str, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "show" => state["screen"] = json!({"kind": "note", "id": data}),
        "edit" => {
            let from = state["screen"].clone();
            state["screen"] = json!({"kind": "edit", "id": data, "from": from});
        }
        "create" => state["screen"] = json!({"kind": "create"}),
        "back" => state["screen"] = state["screen"]["from"].clone(),
        "refresh" => {
            state["notes"] = Value::Null;
            state["document"] = Value::Null;
        }
        "team" => {
            state["team"] = payload["formValues"]["value"].clone();
            state["notes"] = Value::Null;
        }
        "pin" => {
            let team = Some(ui::text(state, "team")).filter(|t| !t.is_empty()).unwrap_or(OWN).to_owned();
            let id = data.clone();
            sdk::update_store(ctx, PINS, move |store| {
                let mut pins = store[&team].as_array().cloned().unwrap_or_default();
                let before = pins.len();
                pins.retain(|known| *known != id);
                if pins.len() == before {
                    pins.insert(0, id);
                }
                store[&team] = json!(pins);
                Ok(())
            })
            .await?;
        }
        "delete" => {
            let api = Api::new(payload)?;
            let question = format!("Delete “{}”?", ui::text(data, "title"));
            if !shared::confirm(ctx, &question, "HackMD deletes the note for everyone who can open it.", "Delete Note").await {
                return Ok(sdk::unchanged());
            }
            api.write(Method::DELETE, &notes_path(ui::text(data, "team"), ui::text(data, "id")), Body::Empty).await?;
            state["screen"] = if command == "create-note" { json!({"kind": "create"}) } else { Value::Null };
            state["notes"] = Value::Null;
            return Ok(shared::with_toast(render(ctx, command, payload, state).await, "Note deleted"));
        }
        "save" => {
            let id = save(&Api::new(payload)?, data, payload).await?;
            state["screen"] = json!({"kind": "note", "id": id});
            state["notes"] = Value::Null;
            let done = if data["id"].is_string() { "Note saved" } else { "Note created" };
            return Ok(shared::with_toast(render(ctx, command, payload, state).await, done));
        }
        _ => {}
    }
    Ok(render(ctx, command, payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_follow_the_way_a_note_is_published() {
        let url = |note: Value| note_url("https://h.example", "anna", &note);
        assert_eq!(url(json!({"shortId": "abc"})), "https://h.example/@anna/abc");
        assert_eq!(url(json!({"shortId": "abc", "permalink": "my note", "teamPath": "crew"})), "https://h.example/@crew/my%20note");
        for (mode, want) in [("view", "s/abc"), ("slide", "p/abc"), ("book", "c/abc"), ("edit", "abc")] {
            assert_eq!(note_url("https://h.example", "", &json!({"shortId": "abc", "publishType": mode})), format!("https://h.example/{want}"));
        }
        assert_eq!(notes_path("a/b", "x?y"), "/teams/a%2Fb/notes/x%3Fy");
        assert_eq!(notes_path(OWN, ""), "/notes");
    }

    #[test]
    fn releases_are_split_at_both_heading_styles() {
        let text = "# Notes\nintro\n\n<i class=\"fa\"></i> EE 1.2 <i></i> 2026-12-21 11:54\n---\n\n- Привет\n---\n\n## 1.1 🎉\n```\n## not a heading\n```\n## Empty\n";
        let found = releases(text);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].title.as_str(), found[0].date.as_str()), ("EE 1.2", "2026-12-21"));
        assert!(found[0].text.contains("Привет"));
        assert_eq!((found[1].title.as_str(), found[1].date.as_str()), ("1.1 🎉", ""));
        assert!(found[1].text.contains("## not a heading"));
        assert!(releases("").is_empty());
        assert!(releases("---\n---").is_empty());
    }
}
