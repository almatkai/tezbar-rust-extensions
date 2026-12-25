//! Anytype: channels, objects, types, properties and tags through the app's local API.
mod api;
mod forms;
mod model;

use crate::kit::{self, array, note, tag, text, After, App, Fault, Page, Row, View};
use api::{path, Api};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PINS: &str = "pins";
const MOST_PINS: usize = 5;
const MOST_LINKED: usize = 10;
const DOWNLOAD: &str = "https://download.anytype.io/";

struct Anytype<'a> {
    command: &'a str,
    preferences: &'a Value,
}

fn set(screen: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(fields) = screen.as_object_mut() {
        fields.insert(key.into(), value.into());
    }
}

/// The ids of the tags of an object.
fn tag_ids(raw: &Value) -> Vec<String> {
    array(&raw["properties"]).iter().find(|p| p["key"] == "tag").map(|p| api::ids(&p["multi_select"])).unwrap_or_default()
}

fn space_screen(space: &Value) -> Value {
    json!({"kind": "space", "space": space["id"], "title": space["name"], "view": "objects", "server": true, "query": ""})
}

fn pick_screen(step: &str, space: &str, title: &str) -> Value {
    json!({"kind": "pick", "step": step, "space": space, "title": title, "server": true, "query": ""})
}

fn deep_link(entry: &Value) -> String {
    let (space, id) = (sdk::encode_component(text(entry, "space")), sdk::encode_component(text(entry, "id")));
    if entry["kind"] == "spaces" { format!("anytype://main/object/_blank_/spaceId/{id}") } else { format!("anytype://object?spaceId={space}&objectId={id}") }
}

impl Anytype<'_> {
    fn limit(&self) -> usize {
        match text(self.preferences, "limit") {
            "25" => 25,
            "100" => 100,
            _ => 50,
        }
    }

    fn order(&self) -> Value {
        let key = Some(text(self.preferences, "sort")).filter(|k| ["created_date", "last_modified_date", "last_opened_date", "name"].contains(k)).unwrap_or("last_modified_date");
        json!({"property_key": key, "direction": if key == "name" { "asc" } else { "desc" }})
    }

    async fn api(&self, ctx: &ExtensionContext) -> Result<Api, Fault> {
        Api::open(ctx, self.preferences).await?.ok_or_else(|| Fault::titled("Not Paired", "Refresh, then pair this extension with Anytype."))
    }

    /// The app chosen in the settings, or whichever one is registered for Anytype's addresses.
    async fn open_app(&self, ctx: &ExtensionContext) -> Result<After, Fault> {
        let chosen = &self.preferences["anytypeApp"];
        let system = if cfg!(windows) { "Windows" } else { "macOS" };
        let chosen = [chosen, &chosen["path"], &chosen[system]].into_iter().find_map(Value::as_str).unwrap_or_default();
        // The default starts with the home folder in its short form.
        let own = chosen.strip_prefix('~').and_then(|rest| Some(dirs::home_dir()?.join(rest.trim_start_matches(['/', '\\']))));
        let program = own.unwrap_or_else(|| PathBuf::from(chosen));
        match program.to_str().filter(|_| program.is_absolute() && program.exists()) {
            Some(program) => {
                ui::checked(sdk::open(ctx, program).await?, "Anytype could not be opened")?;
            }
            None => {
                kit::launch(ctx, "anytype://main/object").await?;
            }
        }
        Ok(After::Stay)
    }
}

impl App for Anytype<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "search-anytype" => json!({"kind": "search", "server": true, "query": "", "filter": "all"}),
            "create-object" => json!({"kind": "form", "what": "object"}),
            "create-type" => json!({"kind": "form", "what": "type"}),
            "add-to-list" => pick_screen("space", "", "Choose a Channel"),
            _ => json!({"kind": "spaces", "filter": "all"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let Some(api) = Api::open(ctx, self.preferences).await? else {
            set(screen, "pair", true);
            return Ok(());
        };
        set(screen, "pair", false);
        if screen["searching"] == true {
            set(screen, "offset", 0);
        }
        let result = match text(screen, "kind") {
            "spaces" => self.load_spaces(ctx, &api, screen).await,
            "space" => self.load_space(ctx, &api, screen).await,
            "search" => self.load_search(ctx, &api, screen).await,
            "list" => self.load_list(ctx, &api, screen).await,
            "object" => load_object(&api, screen).await,
            "type" => self.load_type(&api, screen).await,
            "linked" => load_linked(&api, screen).await,
            "tags" => load_tags(&api, screen).await,
            "tagging" => load_tagging(&api, screen).await,
            "pick" => self.load_pick(&api, screen).await,
            _ => forms::load(&api, screen).await,
        };
        match result {
            Err(fault) if fault.title == api::REFUSED => {
                api::forget(ctx).await?;
                set(screen, "pair", true);
                set(screen, "challenge", Value::Null);
                Ok(())
            }
            other => other,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["pair"] == true {
            return draw_pairing(screen, view);
        }
        match text(screen, "kind") {
            "object" => self.draw_object(screen, view),
            "form" => forms::draw(screen, view),
            _ => self.draw_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "app" => return self.open_app(ctx).await,
            "pair" => {
                let id = api::challenge(self.preferences).await?;
                set(screen, "challenge", id);
                set(screen, "errors", Value::Null);
                return Ok(After::Redraw);
            }
            "code" => return self.finish_pairing(ctx, payload, screen).await,
            "sidebar" => {
                let hidden = screen["plain"] != true;
                set(screen, "plain", hidden);
                return Ok(After::Redraw);
            }
            "filter" | "view" | "pick" => {
                let chosen = text(&payload["formValues"], "value").to_owned();
                let key = if verb == "pick" { data.as_str().unwrap_or("space") } else { verb };
                set(screen, key, chosen);
                set(screen, "picked", verb == "pick");
                set(screen, "offset", 0);
                return Ok(After::Reload);
            }
            "page" => {
                set(screen, "offset", data);
                return Ok(After::Reload);
            }
            "pin" | "move" => return pin(ctx, verb, data, screen).await,
            _ => {}
        }
        let api = self.api(ctx).await?;
        let space = text(&data, "space").to_owned();
        match verb {
            "save" => forms::save(&api, payload, screen).await,
            "delete" => delete(ctx, &api, &data, screen).await,
            "enlist" => {
                let (list, object) = (text(&data, "list"), text(&data, "object"));
                api.send("POST", &path(&["spaces", &space, "lists", list, "objects"]), Some(json!({"objects": [object]}))).await?;
                let name = text(&data, "name").to_owned();
                Ok(if screen["step"] == "collection" { After::Done("Added to List".into(), name) } else { After::Changed("Added to List".into(), name) })
            }
            "unlist" => {
                let message = format!("\"{}\" leaves this collection but is not deleted.", text(&data, "name"));
                if !kit::confirm(ctx, "Remove from the collection?", &message, "Remove").await? {
                    return Ok(After::Stay);
                }
                api.send("DELETE", &path(&["spaces", &space, "lists", text(&data, "list"), "objects", text(&data, "id")]), None).await?;
                Ok(After::Changed("Removed from List".into(), text(&data, "name").into()))
            }
            "tag" => {
                let (id, object) = (text(&data, "id").to_owned(), text(screen, "object").to_owned());
                let target = path(&["spaces", text(screen, "space"), "objects", &object]);
                // Read again, so that a change made in Anytype meanwhile is kept.
                let mut tags = tag_ids(&api.one(&target, "objects").await?);
                let had = tags.contains(&id);
                tags.retain(|known| *known != id);
                if !had {
                    tags.push(id);
                }
                api.send("PATCH", &target, Some(json!({"properties": [{"key": "tag", "multi_select": tags}]}))).await?;
                Ok(After::Changed(if had { "Tag Removed" } else { "Tag Added" }.into(), text(&data, "name").into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

// ---- Pairing -----------------------------------------------------------------------------------

impl Anytype<'_> {
    async fn finish_pairing(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let code: String = text(&payload["formValues"], "code").chars().filter(|c| !c.is_whitespace()).collect();
        let problem = if code.len() != 4 || !code.bytes().all(|b| b.is_ascii_digit()) {
            Some("The code has four digits")
        } else if api::exchange(ctx, self.preferences, text(screen, "challenge"), &code).await? {
            None
        } else {
            Some("Anytype did not accept this code")
        };
        if let Some(problem) = problem {
            return Err(kit::invalid(screen, payload, &[("code", problem.into())]));
        }
        set(screen, "challenge", Value::Null);
        set(screen, "errors", Value::Null);
        Ok(After::Reload)
    }
}

fn draw_pairing(screen: &Value, view: &mut View) -> Page {
    if screen["challenge"].is_string() {
        let fields = vec![
            kit::describe("Enter the Code", "Anytype now shows a code with four digits. It is asked for only once."),
            kit::field("TextField", "code", "Code", screen, json!(""), json!({"placeholder": "1234", "required": true})),
        ];
        let actions = vec![view.submit("Pair", "code", Value::Null), view.action("Show a New Code", "pair", Value::Null), view.action("Open Anytype", "app", Value::Null)];
        return Page::new("Pair with Anytype", kit::form(fields, actions));
    }
    let actions = vec![
        view.action("Start Pairing", "pair", Value::Null),
        view.action("Open Anytype", "app", Value::Null),
        view.action("Get Anytype", "open", DOWNLOAD),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let markdown = "# Pair with Anytype\n\n1. Open the Anytype app on this computer\n2. Choose **Start Pairing**\n3. Enter the code that Anytype shows\n\nAn API key from Anytype can also be entered in the extension settings.";
    Page::new("Pair with Anytype", kit::detail(markdown, &[], actions))
}

// ---- Pins --------------------------------------------------------------------------------------

/// Where a pin belongs: the channels, the search in all channels, or one part of a channel.
fn pin_place(screen: &Value) -> Option<String> {
    match text(screen, "kind") {
        kind @ ("spaces" | "search") => Some(kind.to_owned()),
        "space" => Some(format!("{}/{}", text(screen, "space"), text(screen, "view"))),
        _ => None,
    }
}

async fn pin(ctx: &ExtensionContext, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
    let place = pin_place(screen).ok_or("Nothing can be pinned here.")?;
    let (moving, by) = (verb == "move", data["by"].as_i64().unwrap_or(0));
    let said = kit::change(ctx, PINS, move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        let mut pins = array(&store[&place]).to_vec();
        let at = pins.iter().position(|p| p["id"] == data["id"] && p["space"] == data["space"]);
        let said = match (at, moving) {
            (Some(at), true) => {
                let other = if by < 0 { at.checked_sub(1) } else { Some(at + 1).filter(|to| *to < pins.len()) };
                if let Some(other) = other {
                    pins.swap(at, other);
                }
                "Moved"
            }
            (Some(at), false) => {
                pins.remove(at);
                "Unpinned"
            }
            (None, true) => return Err("This is no longer pinned".into()),
            (None, false) if pins.len() >= MOST_PINS => return Err(format!("At most {MOST_PINS} can be pinned here. Unpin one first.")),
            (None, false) => {
                pins.push(json!({"id": data["id"], "space": data["space"]}));
                "Pinned"
            }
        };
        store[&place] = json!(pins);
        Ok(said)
    })
    .await?;
    Ok(After::Changed(said.into(), String::new()))
}

/// The pinned records of this screen, taken from `rows` or fetched one by one.
async fn load_pins(ctx: &ExtensionContext, api: &Api, screen: &Value, kind: &'static str, rows: &[Value]) -> Result<Vec<Value>, Fault> {
    let Some(place) = pin_place(screen).filter(|_| text(screen, "query").is_empty()) else { return Ok(vec![]) };
    let pins = array(&sdk::read_store(ctx, PINS).await?[&place]).to_vec();
    let rows = rows.to_vec();
    let own = api.clone();
    let found = kit::fan_out(pins, MOST_PINS, move |pin| {
        let known = rows.iter().find(|r| r["id"] == pin["id"] && r["space"] == pin["space"]).cloned();
        let api = own.clone();
        async move {
            if known.is_some() {
                return known;
            }
            let (space, id) = (text(&pin, "space"), text(&pin, "id"));
            let target = if kind == "spaces" { path(&["spaces", id]) } else { path(&["spaces", space, kind, id]) };
            // Something deleted since simply disappears from the pins.
            model::entry(kind, space, &api.one(&target, kind).await.ok()?).filter(|e| !text(e, "id").is_empty())
        }
    })
    .await;
    Ok(found.into_iter().flatten().collect())
}

// ---- Loading lists -----------------------------------------------------------------------------

fn offset(screen: &Value) -> usize {
    screen["offset"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
}

/// Puts one page of records onto the screen, with their pictures.
async fn keep(api: &Api, screen: &mut Value, mut rows: Vec<Value>, more: bool) {
    model::pictures(api, &mut rows).await;
    let next = if more { json!(offset(screen) + rows.len().max(1)) } else { Value::Null };
    set(screen, "rows", rows);
    set(screen, "next", next);
}

impl Anytype<'_> {
    async fn load_spaces(&self, ctx: &ExtensionContext, api: &Api, screen: &mut Value) -> Result<(), Fault> {
        let mut rows = model::entries("spaces", "", &api.all("spaces").await?);
        let own = api.clone();
        let ids: Vec<String> = rows.iter().take(20).map(|r| text(r, "id").to_owned()).collect();
        // The number of members is an extra; without it the list is still complete.
        let counts = kit::fan_out(ids, 6, move |id| {
            let api = own.clone();
            async move { api.page(&path(&["spaces", &id, "members"]), "", 0, 1).await.map(|page| page.total).unwrap_or(0) }
        })
        .await;
        for (row, count) in rows.iter_mut().zip(counts) {
            row["members"] = json!(count);
        }
        let mut pins = load_pins(ctx, api, screen, "spaces", &rows).await?;
        model::pictures(api, &mut pins).await;
        set(screen, "pins", pins);
        keep(api, screen, rows, false).await;
        Ok(())
    }

    async fn load_space(&self, ctx: &ExtensionContext, api: &Api, screen: &mut Value) -> Result<(), Fault> {
        let (space, query) = (text(screen, "space").to_owned(), text(screen, "query").trim().to_owned());
        let kind = match text(screen, "view") {
            "types" => "types",
            "properties" => "properties",
            "members" => "members",
            _ => "objects",
        };
        let found = if kind == "objects" {
            api.search(Some(&space), json!({"query": query, "types": [], "sort": self.order()}), offset(screen), self.limit()).await?
        } else {
            api.page(&path(&["spaces", &space, kind]), &query, offset(screen), self.limit()).await?
        };
        let rows = model::entries(kind, &space, &found.rows);
        let mut pins = if offset(screen) == 0 { load_pins(ctx, api, screen, kind, &rows).await? } else { vec![] };
        model::pictures(api, &mut pins).await;
        set(screen, "pins", pins);
        keep(api, screen, rows, found.more).await;
        Ok(())
    }

    async fn load_search(&self, ctx: &ExtensionContext, api: &Api, screen: &mut Value) -> Result<(), Fault> {
        let typing = screen["searching"] == true && screen["names"].is_object();
        if !typing {
            let spaces = model::entries("spaces", "", &api.all("spaces").await?);
            let names: serde_json::Map<String, Value> = spaces.iter().map(|s| (text(s, "id").to_owned(), s["name"].clone())).collect();
            set(screen, "names", Value::Object(names));
            set(screen, "types", Value::Null);
        }
        let filter = text(screen, "filter").to_owned();
        if !matches!(filter.as_str(), "all" | "bookmarks" | "") && screen["types"].is_null() {
            let own = api.clone();
            let spaces: Vec<String> = screen["names"].as_object().into_iter().flatten().map(|(id, _)| id.clone()).take(20).collect();
            let found = kit::fan_out(spaces, 5, move |id| {
                let api = own.clone();
                async move { api.all(&path(&["spaces", &id, "types"])).await }
            })
            .await;
            let mut types = vec![];
            for some in found {
                types.extend(some?.iter().map(|t| json!([t["key"], t["layout"]])));
            }
            set(screen, "types", types);
        }
        let keys = type_keys(&filter, &screen["types"]);
        let found = if keys.is_empty() && !matches!(filter.as_str(), "all" | "") {
            api::Found::default()
        } else {
            let body = json!({"query": text(screen, "query").trim(), "types": keys, "sort": self.order()});
            api.search(None, body, offset(screen), self.limit()).await?
        };
        let rows = model::entries("objects", "", &found.rows);
        let mut pins = if offset(screen) == 0 && matches!(filter.as_str(), "all" | "") { load_pins(ctx, api, screen, "objects", &rows).await? } else { vec![] };
        model::pictures(api, &mut pins).await;
        set(screen, "pins", pins);
        keep(api, screen, rows, found.more).await;
        Ok(())
    }

    async fn load_list(&self, _: &ExtensionContext, api: &Api, screen: &mut Value) -> Result<(), Fault> {
        let (space, list) = (text(screen, "space").to_owned(), text(screen, "list").to_owned());
        if screen["searching"] != true {
            let views = api.all(&path(&["spaces", &space, "lists", &list, "views"])).await?;
            let views: Vec<Value> = views.iter().filter(|v| v["id"].is_string()).map(|v| json!([v["id"], ui::clean_line(text(v, "name"), 200)])).collect();
            if !views.iter().any(|v| v[0] == screen["view"]) {
                set(screen, "view", views.first().map(|v| v[0].clone()).unwrap_or_default());
            }
            set(screen, "views", views);
        }
        let Some(view) = screen["view"].as_str().map(str::to_owned) else {
            keep(api, screen, vec![], false).await;
            return Ok(());
        };
        let target = path(&["spaces", &space, "lists", &list, "views", &view, "objects"]);
        let found = api.page(&target, text(screen, "query").trim(), offset(screen), self.limit()).await?;
        keep(api, screen, model::entries("objects", &space, &found.rows), found.more).await;
        Ok(())
    }

    /// The templates of a type and the objects made with it.
    async fn load_type(&self, api: &Api, screen: &mut Value) -> Result<(), Fault> {
        let (space, id, key) = (text(screen, "space").to_owned(), text(screen, "type").to_owned(), text(screen, "key").to_owned());
        let query = text(screen, "query").trim().to_owned();
        if offset(screen) == 0 {
            let found = api.page(&path(&["spaces", &space, "types", &id, "templates"]), &query, 0, 25).await?;
            set(screen, "templates", model::entries("objects", &space, &found.rows));
        } else {
            set(screen, "templates", json!([]));
        }
        let found = api.search(Some(&space), json!({"query": query, "types": [key], "sort": self.order()}), offset(screen), self.limit()).await?;
        keep(api, screen, model::entries("objects", &space, &found.rows), found.more).await;
        Ok(())
    }

    /// One step of putting an object into a collection.
    async fn load_pick(&self, api: &Api, screen: &mut Value) -> Result<(), Fault> {
        let (space, step, query) = (text(screen, "space").to_owned(), text(screen, "step").to_owned(), text(screen, "query").trim().to_owned());
        if step == "space" {
            let found = api.page("spaces", &query, offset(screen), self.limit()).await?;
            keep(api, screen, model::entries("spaces", "", &found.rows), found.more).await;
            return Ok(());
        }
        let types = if step == "collection" { json!(["collection"]) } else { json!([]) };
        let found = api.search(Some(&space), json!({"query": query, "types": types, "sort": self.order()}), offset(screen), self.limit()).await?;
        let mut hidden = vec![text(screen, "list").to_owned(), text(screen, "object").to_owned()];
        if step == "object" {
            // What is already in the collection is not offered again.
            let list = text(screen, "list").to_owned();
            let views = api.page(&path(&["spaces", &space, "lists", &list, "views"]), "", 0, 1).await?;
            if let Some(view) = views.rows.first().and_then(|v| v["id"].as_str()) {
                let inside = api.all(&path(&["spaces", &space, "lists", &list, "views", view, "objects"])).await?;
                hidden.extend(api::ids(&json!(inside)));
            }
        }
        let mut rows = model::entries("objects", &space, &found.rows);
        let all = rows.len();
        rows.retain(|r| !hidden.iter().any(|id| r["id"] == id.as_str()));
        keep(api, screen, rows, found.more).await;
        if found.more {
            let next = offset(screen) + all;
            set(screen, "next", next);
        }
        Ok(())
    }
}

/// The type keys a filter of the search stands for. Empty means every type.
fn type_keys(filter: &str, types: &Value) -> Vec<String> {
    const ELSEWHERE: [&str; 12] =
        ["audio", "chat", "file", "image", "object_type", "tag", "template", "video", "set", "collection", "bookmark", "participant"];
    let wanted = |key: &str, layout: &str| match filter {
        "tasks" => layout == "action",
        "lists" => matches!(layout, "set" | "collection"),
        "pages" => !matches!(layout, "action" | "set" | "collection") && !ELSEWHERE.contains(&key),
        _ => false,
    };
    if filter == "bookmarks" {
        return vec!["bookmark".into()];
    }
    let pairs = array(types).iter().filter_map(|t| Some((t[0].as_str()?, t[1].as_str().unwrap_or_default())));
    let mut keys: Vec<String> = pairs.filter(|(key, layout)| wanted(key, layout)).map(|(key, _)| key.to_owned()).collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

async fn load_tags(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    let space = text(screen, "space").to_owned();
    let raw = api.all(&path(&["spaces", &space, "properties", text(screen, "property"), "tags"])).await?;
    keep(api, screen, model::entries("tags", &space, &raw), false).await;
    Ok(())
}

/// The tags an object has and could have.
async fn load_tagging(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    let (space, object) = (text(screen, "space").to_owned(), text(screen, "object").to_owned());
    let raw = api.one(&path(&["spaces", &space, "objects", &object]), "objects").await?;
    let own = [&raw["properties"], &raw["type"]["properties"]].into_iter().find_map(|list| array(list).iter().find(|p| p["key"] == "tag" && p["id"].is_string()));
    let property = match own {
        Some(property) => property["id"].clone(),
        None => {
            let all = api.all(&path(&["spaces", &space, "properties"])).await?;
            all.iter().find(|p| p["key"] == "tag").map(|p| p["id"].clone()).ok_or("This channel has no Tag property.")?
        }
    };
    set(screen, "property", property);
    set(screen, "chosen", tag_ids(&raw));
    load_tags(api, screen).await
}

async fn load_linked(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    let space = text(screen, "space").to_owned();
    let rows = fetch(api, &space, api::ids(&screen["ids"])).await;
    keep(api, screen, rows, false).await;
    Ok(())
}

/// Objects by id. Those that cannot be read are left out.
async fn fetch(api: &Api, space: &str, ids: Vec<String>) -> Vec<Value> {
    let (own, space) = (api.clone(), space.to_owned());
    let found = kit::fan_out(ids.into_iter().take(MOST_LINKED).collect(), 5, move |id| {
        let (api, space) = (own.clone(), space.clone());
        async move { model::entry("objects", &space, &api.one(&path(&["spaces", &space, "objects", &id]), "objects").await.ok()?) }
    })
    .await;
    found.into_iter().flatten().collect()
}

async fn load_object(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    let (space, id) = (text(screen, "space").to_owned(), text(screen, "id").to_owned());
    let raw = api.one(&kit::address(&path(&["spaces", &space, "objects", &id]), &[("format", "md")]), "objects").await?;
    let entry = model::entry("objects", &space, &raw).ok_or("Anytype answered without an object.")?;
    let properties = model::listed(&raw);
    let mut linked: Vec<String> = properties.iter().filter(|p| p["format"] == "objects").flat_map(|p| api::ids(&p["objects"])).collect();
    let mut seen = std::collections::HashSet::new();
    linked.retain(|id| seen.insert(id.clone()));
    let names: serde_json::Map<String, Value> = fetch(api, &space, linked.clone()).await.iter().map(|o| (text(o, "id").to_owned(), o["name"].clone())).collect();
    set(screen, "entry", entry);
    set(screen, "markdown", ui::bounded(raw["markdown"].as_str().unwrap_or_default(), 380_000));
    set(screen, "properties", properties);
    set(screen, "linked", linked);
    set(screen, "names", Value::Object(names));
    Ok(())
}

async fn delete(ctx: &ExtensionContext, api: &Api, data: &Value, screen: &Value) -> Result<After, Fault> {
    let (kind, space, id, name) = (text(data, "kind"), text(data, "space"), text(data, "id"), text(data, "name"));
    let (label, what, target) = match kind {
        "types" => ("Type", "type", path(&["spaces", space, "types", id])),
        "properties" => ("Property", "property", path(&["spaces", space, "properties", id])),
        "tags" => ("Tag", "tag", path(&["spaces", space, "properties", text(data, "property"), "tags", id])),
        _ => ("Object", "object", path(&["spaces", space, "objects", id])),
    };
    let message = format!("\"{name}\" is removed for everyone who uses this channel.");
    if !kit::confirm(ctx, &format!("Delete this {what}?"), &message, "Delete").await? {
        return Ok(After::Stay);
    }
    api.send("DELETE", &target, None).await?;
    let said = format!("{label} Deleted");
    Ok(if screen["kind"] == "object" { After::Done(said, name.into()) } else { After::Changed(said, name.into()) })
}

// ---- Drawing -----------------------------------------------------------------------------------

impl Anytype<'_> {
    /// What can be done with an object.
    fn object_actions(&self, entry: &Value, screen: &Value, opened: bool, view: &mut View) -> Vec<String> {
        let (space, id, kind) = (text(entry, "space"), text(entry, "id"), &entry["type"]);
        let open = view.action("Open in Anytype", "launch", deep_link(entry));
        let mut ids = vec![];
        if model::is_list(entry) {
            let collection = entry["layout"] == "collection";
            ids.push(view.action("Show List", "push", json!({"kind": "list", "space": space, "list": id, "title": entry["name"], "collection": collection, "server": true, "query": ""})));
        }
        if opened {
            ids.insert(0, open);
        } else {
            let details = view.action("Show Details", "push", json!({"kind": "object", "space": space, "id": id}));
            let first = text(self.preferences, "primaryAction") == "open_object";
            ids.splice(0..0, if first { [open, details] } else { [details, open] });
        }
        if let Some(source) = entry["source"].as_str() {
            ids.push(view.action("Open Bookmark in Browser", "open", source));
        }
        ids.push(view.action("Edit Object", "push", forms::screen("object", space, model::brief(entry))));
        let mut lists = pick_screen("collection", space, "Add to List");
        set(&mut lists, "object", id);
        set(&mut lists, "name", entry["name"].clone());
        ids.push(view.action("Add to List", "push", lists));
        ids.push(view.action("Edit Tags", "push", json!({"kind": "tagging", "space": space, "object": id, "title": entry["name"]})));
        if kind["id"].is_string() && screen["kind"] != "type" {
            ids.push(view.action("Show Type", "push", type_screen(space, kind)));
        }
        ids.push(kit::copy(view, "Copy Link", &deep_link(entry), "Link copied"));
        if screen["kind"] == "list" && screen["collection"] == true {
            ids.push(kit::danger(view, "Remove from List", "unlist", json!({"space": space, "list": screen["list"], "id": id, "name": entry["name"]})));
        }
        ids.push(kit::danger(view, "Delete Object", "delete", model::brief(entry)));
        ids
    }

    fn actions(&self, entry: &Value, screen: &Value, view: &mut View) -> Vec<String> {
        let (space, id) = (text(entry, "space"), text(entry, "id"));
        match text(entry, "kind") {
            "spaces" => {
                let show = view.action("View Objects", "push", space_screen(entry));
                let open = view.action("Open in Anytype", "launch", deep_link(entry));
                let edit = view.action("Edit Channel", "push", forms::screen("space", "", model::brief(entry)));
                vec![show, open, edit, kit::copy(view, "Copy Link", &deep_link(entry), "Link copied")]
            }
            "types" => {
                let show = view.action("View Objects", "push", type_screen(space, entry));
                let open = view.action("Open in Anytype", "launch", deep_link(entry));
                let edit = view.action("Edit Type", "push", forms::screen("type", space, model::brief(entry)));
                vec![show, open, edit, kit::copy(view, "Copy Link", &deep_link(entry), "Link copied"), kit::danger(view, "Delete Type", "delete", model::brief(entry))]
            }
            "properties" => {
                let mut ids = vec![];
                if matches!(text(entry, "format"), "select" | "multi_select") {
                    ids.push(view.action("Show Tags", "push", json!({"kind": "tags", "space": space, "property": id, "title": entry["name"]})));
                }
                ids.push(view.action("Edit Property", "push", forms::screen("property", space, model::brief(entry))));
                ids.push(kit::copy(view, "Copy Key", text(entry, "key"), "Key copied"));
                ids.push(kit::danger(view, "Delete Property", "delete", model::brief(entry)));
                ids
            }
            "members" => {
                let mut ids = vec![view.action("Open in Anytype", "launch", deep_link(entry)), kit::copy(view, "Copy Name", text(entry, "name"), "Name copied")];
                if !text(entry, "global").is_empty() {
                    ids.push(kit::copy(view, "Copy Global Name", text(entry, "global"), "Name copied"));
                }
                ids
            }
            "tags" => {
                let mut target = model::brief(entry);
                set(&mut target, "property", screen["property"].clone());
                let mut edit = forms::screen("tag", space, target.clone());
                set(&mut edit, "property", screen["property"].clone());
                let edit = view.action("Edit Tag", "push", edit);
                vec![edit, kit::danger(view, "Delete Tag", "delete", target)]
            }
            _ => self.object_actions(entry, screen, false, view),
        }
    }

    /// The next step of choosing, or the change itself at the last one.
    fn pick_action(&self, entry: &Value, screen: &Value, view: &mut View) -> String {
        let (space, id) = (text(entry, "space"), text(entry, "id"));
        match text(screen, "step") {
            "space" => view.action("Choose Channel", "push", pick_screen("collection", id, "Choose a Collection")),
            "collection" if screen["object"].is_string() => {
                view.action("Add to This List", "enlist", json!({"space": space, "list": id, "object": screen["object"], "name": entry["name"]}))
            }
            "collection" => {
                let mut next = pick_screen("object", space, "Choose an Object");
                set(&mut next, "list", id);
                set(&mut next, "listName", entry["name"].clone());
                view.action("Choose Collection", "push", next)
            }
            _ => view.action("Add to the Collection", "enlist", json!({"space": space, "list": screen["list"], "object": id, "name": entry["name"]})),
        }
    }

    fn row(&self, entry: &Value, screen: &Value, extra: &[String], pinned: Option<(usize, usize)>, view: &mut View) -> Value {
        let mut actions = match text(screen, "kind") {
            "pick" => vec![self.pick_action(entry, screen, view)],
            "tagging" => {
                let has = array(&screen["chosen"]).contains(&entry["id"]);
                let first = view.action(if has { "Remove Tag" } else { "Add Tag" }, "tag", json!({"id": entry["id"], "name": entry["name"]}));
                [vec![first], self.actions(entry, screen, view)].concat()
            }
            _ => self.actions(entry, screen, view),
        };
        if pin_place(screen).is_some() {
            let target = json!({"space": entry["space"], "id": entry["id"]});
            let moved = |by: i64| json!({"space": entry["space"], "id": entry["id"], "by": by});
            actions.push(view.action(if pinned.is_some() { "Unpin" } else { "Pin" }, "pin", target));
            if pinned.is_some_and(|(at, _)| at > 0) {
                actions.push(view.action("Move Up", "move", moved(-1)));
            }
            if pinned.is_some_and(|(at, count)| at + 1 < count) {
                actions.push(view.action("Move Down", "move", moved(1)));
            }
        }
        actions.extend_from_slice(extra);
        let mut accessories = vec![];
        let mut subtitle = String::new();
        match text(entry, "kind") {
            "spaces" => {
                subtitle = text(entry, "description").to_owned();
                match entry["members"].as_u64().unwrap_or(0) {
                    0 => {}
                    1 => accessories.push(note("1 member")),
                    many => accessories.push(note(format!("{many} members"))),
                }
            }
            "types" => accessories.push(note(kit::title_case(text(entry, "layout")))),
            "properties" => accessories.push(note(model::format_name(text(entry, "format")))),
            "members" => {
                subtitle = text(entry, "global").to_owned();
                accessories.push(if entry["status"] == "joining" { tag("Join Request", "orange") } else { note(kit::title_case(text(entry, "role"))) });
            }
            "tags" => {
                if array(&screen["chosen"]).contains(&entry["id"]) {
                    accessories.push(tag("Set", "green"));
                }
            }
            _ => {
                subtitle = text(&entry["type"], "name").to_owned();
                accessories.extend(array(&entry["tags"]).iter().take(2).map(|t| tag(text(t, "name"), model::tint(text(t, "color")))));
                accessories.push(note(text(&screen["names"], text(entry, "space"))));
                let which = match text(self.preferences, "sort") {
                    "created_date" => 1,
                    "last_opened_date" => 2,
                    _ => 0,
                };
                accessories.push(note(kit::moment(entry["dates"][which].as_str().unwrap_or_default(), "%-d %b %Y")));
            }
        }
        let id = format!("{}{}/{}", if pinned.is_some() { "pin/" } else { "" }, text(entry, "space"), text(entry, "id"));
        Row { id: &id, title: text(entry, "name"), subtitle: &subtitle, icon: model::mark(entry), accessories, keywords: vec![subtitle.clone(), text(entry, "key").into()], actions }.build()
    }

    /// Actions that belong to the screen and not to one of its rows.
    fn extra(&self, screen: &Value, view: &mut View) -> Vec<String> {
        let space = text(screen, "space");
        let mut ids = vec![];
        let create = match (text(screen, "kind"), text(screen, "view")) {
            ("spaces", _) => Some(("Create Channel", forms::screen("space", "", Value::Null))),
            ("space", "types") => Some(("Create Type", forms::screen("type", space, Value::Null))),
            ("space", "properties") => Some(("Create Property", forms::screen("property", space, Value::Null))),
            ("space", "members") | ("pick" | "linked", _) => None,
            ("tags" | "tagging", _) => {
                let mut form = forms::screen("tag", space, Value::Null);
                set(&mut form, "property", screen["property"].clone());
                if screen["kind"] == "tagging" {
                    set(&mut form, "attach", screen["object"].clone());
                }
                Some(("Create Tag", form))
            }
            ("search", _) => Some(("Create Object", json!({"kind": "form", "what": "object"}))),
            _ => {
                let mut form = forms::screen("object", space, Value::Null);
                set(&mut form, "type", screen["type"].clone());
                Some(("Create Object", form))
            }
        };
        if let Some((title, form)) = create {
            ids.push(view.action(title, "push", form));
        }
        if !screen["next"].is_null() {
            ids.push(view.action("Next Page", "page", screen["next"].clone()));
        }
        if offset(screen) > 0 {
            ids.push(view.action("First Page", "page", 0));
        }
        ids.push(kit::refresh(view));
        ids
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        let extra = self.extra(screen, view);
        let filter = text(screen, "filter");
        let fits = |entry: &&Value| kind != "spaces" || matches!(filter, "" | "all") || (entry["chat"] == true) == (filter == "chat");
        let pins: Vec<&Value> = array(&screen["pins"]).iter().filter(fits).collect();
        let is_pinned = |entry: &Value| pins.iter().any(|p| p["id"] == entry["id"] && p["space"] == entry["space"]);
        let rows: Vec<&Value> = array(&screen["rows"]).iter().filter(fits).filter(|entry| !is_pinned(entry)).take(kit::ROWS).collect();
        let mut sections = vec![];
        if !pins.is_empty() {
            let count = pins.len();
            let rows = pins.iter().enumerate().map(|(at, entry)| self.row(entry, screen, &extra, Some((at, count)), view)).collect();
            sections.push(ui::section("Pinned", rows));
        }
        let templates = array(&screen["templates"]);
        if !templates.is_empty() {
            sections.push(ui::section("Templates", templates.iter().map(|entry| self.row(entry, screen, &extra, None, view)).collect()));
        }
        if !rows.is_empty() {
            let title = match (kind, text(screen, "view")) {
                ("spaces", _) => "Channels",
                ("space", "types") => "Types",
                ("space", "properties") => "Properties",
                ("space", "members") => "Members",
                ("tags" | "tagging", _) => "Tags",
                _ => "Objects",
            };
            sections.push(ui::section(title, rows.into_iter().map(|entry| self.row(entry, screen, &extra, None, view)).collect()));
        }
        if sections.is_empty() {
            let hint = match (kind, text(screen, "step")) {
                ("pick", "collection") => "This channel has no matching collection.",
                _ if !text(screen, "query").trim().is_empty() => "Nothing matches these words.",
                _ => "There is nothing here yet.",
            };
            sections.push(ui::empty("List.EmptyView", "Nothing Found", hint, &extra));
        }
        let mut props = json!({"searchBarPlaceholder": "Filter"});
        if screen["server"] == true {
            props = json!({"searchBarPlaceholder": "Search", "__hasServerSearch": true, "filtering": false, "searchText": screen["query"]});
        }
        let views: Vec<(&str, &str)> = array(&screen["views"]).iter().filter_map(|v| Some((v[0].as_str()?, v[1].as_str()?))).collect();
        let choice = match kind {
            "spaces" => Some(view.dropdown("Show", filter, "filter", [("all", "All"), ("space", "Spaces"), ("chat", "Chats")].into_iter())),
            "space" => {
                let options = [("objects", "Objects"), ("types", "Types"), ("properties", "Properties"), ("members", "Members")];
                Some(view.dropdown("Show", text(screen, "view"), "view", options.into_iter()))
            }
            "search" => {
                let options = [("all", "All"), ("pages", "Pages"), ("tasks", "Tasks"), ("lists", "Lists"), ("bookmarks", "Bookmarks")];
                Some(view.dropdown("Show", filter, "filter", options.into_iter()))
            }
            "list" if views.len() > 1 => Some(view.dropdown("View", text(screen, "view"), "view", views.into_iter())),
            _ => None,
        };
        if let Some(choice) = choice {
            set(&mut props, "searchBarAccessory", choice);
        }
        let title = Some(text(screen, "title")).filter(|t| !t.is_empty()).unwrap_or(match kind {
            "spaces" => "Channels",
            "linked" => "Linked Objects",
            _ => "Anytype",
        });
        Page::new(title, kit::list(sections, props))
    }

    fn draw_object(&self, screen: &Value, view: &mut View) -> Page {
        let entry = &screen["entry"];
        let body = text(screen, "markdown");
        let mut actions = self.object_actions(entry, screen, true, view);
        if !body.is_empty() {
            actions.push(kit::copy(view, "Copy Markdown", body, "Markdown copied"));
        }
        if !array(&screen["linked"]).is_empty() {
            actions.push(view.action("Show Linked Objects", "push", json!({"kind": "linked", "space": screen["space"], "ids": screen["linked"]})));
        }
        actions.push(view.action(if screen["plain"] == true { "Show Properties" } else { "Hide Properties" }, "sidebar", Value::Null));
        actions.push(kit::refresh(view));
        let title = text(entry, "name");
        let markdown = if body.trim_start().starts_with("# ") { body.to_owned() } else { format!("# {}\n\n{body}", ui::escape_markdown(title)) };
        let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
        if screen["plain"] != true {
            root["metadata"] = ui::node("Detail.Metadata", json!({}), self.metadata(screen));
        }
        Page::new(title, root)
    }

    fn metadata(&self, screen: &Value) -> Vec<Value> {
        let label = |title: &str, shown: &str| ui::node("Detail.Metadata.Label", json!({"title": title, "text": ui::clean_line(shown, 1000)}), vec![]);
        let linked = text(self.preferences, "linkDisplay") == "link";
        let mut rows = vec![];
        let kind = text(&screen["entry"]["type"], "name");
        if !kind.is_empty() {
            rows.push(label("Type", kind));
        }
        for property in array(&screen["properties"]).iter().take(100) {
            let (name, shown) = (ui::clean_line(text(property, "name"), 200), model::shown(property, &screen["names"]));
            if shown.is_empty() || (property["format"] == "checkbox" && property["checkbox"].is_null()) {
                continue;
            }
            let tags: &[Value] = match text(property, "format") {
                "select" => std::slice::from_ref(&property["select"]),
                "multi_select" => array(&property["multi_select"]),
                _ => &[],
            };
            rows.push(if !tags.is_empty() {
                let items = tags.iter().map(|t| ui::node("Detail.Metadata.TagList.Item", json!({"text": text(t, "name"), "color": model::tint(text(t, "color"))}), vec![])).collect();
                ui::node("Detail.Metadata.TagList", json!({"title": name}), items)
            } else if let Some(target) = web::safe_link(&shown).filter(|_| linked && property["format"] == "url") {
                ui::node("Detail.Metadata.Link", json!({"title": name, "text": shown, "target": target}), vec![])
            } else {
                label(&name, &shown)
            });
        }
        let body = text(screen, "markdown");
        let count = |n: usize| u32::try_from(n).map(|n| kit::grouped(f64::from(n))).unwrap_or_default();
        rows.push(label("Words", &count(body.split_whitespace().count())));
        rows.push(label("Characters", &count(body.chars().count())));
        rows
    }
}

fn type_screen(space: &str, kind: &Value) -> Value {
    json!({"kind": "type", "space": space, "type": kind["id"], "key": kind["key"], "title": kind["name"], "server": true, "query": ""})
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Anytype { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_become_type_keys() {
        let types = json!([["page", "basic"], ["task", "action"], ["set", "set"], ["collection", "collection"], ["image", "basic"], ["page", "basic"], ["мой", "note"]]);
        assert_eq!(type_keys("pages", &types), ["page", "мой"]);
        assert_eq!((type_keys("tasks", &types), type_keys("lists", &types)), (vec!["task".to_owned()], vec!["collection".to_owned(), "set".into()]));
        assert_eq!((type_keys("bookmarks", &Value::Null), type_keys("all", &types).len()), (vec!["bookmark".to_owned()], 0));
    }

    #[test]
    fn links_lead_into_the_app() {
        assert_eq!(deep_link(&json!({"kind": "objects", "space": "a.b", "id": "c&d"})), "anytype://object?spaceId=a.b&objectId=c%26d");
        assert_eq!(deep_link(&json!({"kind": "spaces", "id": "s"})), "anytype://main/object/_blank_/spaceId/s");
    }

    #[test]
    fn pins_have_their_own_place() {
        assert_eq!(pin_place(&json!({"kind": "space", "space": "s", "view": "types"})).as_deref(), Some("s/types"));
        assert_eq!((pin_place(&json!({"kind": "search"})).as_deref(), pin_place(&json!({"kind": "list"}))), (Some("search"), None));
    }
}
