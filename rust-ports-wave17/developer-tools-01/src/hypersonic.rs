//! Tasks of a Notion database: find, create, complete and change them.
use crate::{kit::{self, array, text, After, App, Fault, Page, Row, Service, View}, time, tray::{self, Menu}};
use chrono::Utc;
use regex::Regex;
use reqwest::Method;
use serde_json::{json, Value};
use std::{sync::OnceLock, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

mod words;

const API: &str = "https://api.notion.com/v1";
const INTEGRATIONS: (&str, &str) = ("Open Notion Integrations", "https://www.notion.so/profile/integrations");
/// Which database is used and which of its properties mean what.
const SETUP: &str = "setup";
const FILTER: &str = "filter";
/// How long projects, people and options are kept, in seconds.
const FRESH: i64 = 300;
const NOTE_LENGTH: usize = 2000;
const NOTE_LINES: usize = 100;

// ---------------------------------------------------------------- Notion

#[derive(Clone)]
struct Notion(Service);

impl Notion {
    fn new(token: &str) -> Self {
        Self(Service::new("Authorization", format!("Bearer {token}"), token).header("Notion-Version", "2022-06-28"))
    }

    fn signed_in(payload: &Value) -> Result<Self, Fault> {
        let message = "Create an internal integration in Notion, share your task database with it, and paste its secret in the extension settings.";
        kit::secret(payload, "accessToken", "Connect Notion", message, Some(INTEGRATIONS)).map(|token| Self::new(&token))
    }

    /// All rows of a list, up to five pages of a hundred.
    async fn all(&self, path: &str, mut body: Value) -> Result<Vec<Value>, Fault> {
        let mut rows = vec![];
        body["page_size"] = json!(100);
        for _ in 0..5 {
            let answer = self.0.ask(&format!("{API}{path}"), &body).await?;
            rows.extend(kit::listed(&answer, "/results")?);
            if answer["has_more"] != true || !answer["next_cursor"].is_string() {
                break;
            }
            body["start_cursor"] = answer["next_cursor"].clone();
        }
        Ok(rows)
    }

    async fn databases(&self) -> Result<Vec<Value>, Fault> {
        let found = self.all("/search", json!({"filter": {"property": "object", "value": "database"}})).await?;
        Ok(found.iter().map(columns).collect())
    }

    async fn update(&self, page: &str, change: Value) -> Result<(), Fault> {
        self.0.send(Method::PATCH, &format!("{API}/pages/{}", kit::part(page)), Some(change)).await.map(drop)
    }

    async fn set(&self, page: &str, property: &str, value: Value) -> Result<(), Fault> {
        self.update(page, json!({"properties": {property: value}})).await
    }

    async fn tasks(&self, setup: &Value, filter: &Value) -> Result<Vec<Value>, Fault> {
        let mut wanted = chosen(setup, filter);
        let status = &setup["status"];
        let name = text(status, "name");
        if status["type"] == "checkbox" {
            wanted.push(json!({"property": name, "checkbox": {"equals": false}}));
        } else if filter["status"].is_object() {
            wanted.push(json!({"property": name, "status": {"equals": filter["status"]["name"]}}));
        } else {
            wanted.extend(array(&status["completed"]).iter().map(|done| json!({"property": name, "status": {"does_not_equal": done}})));
        }
        let mut body = json!({"sorts": [
            {"property": name, "direction": "descending"},
            {"property": setup["date"], "direction": "ascending"},
            {"timestamp": "created_time", "direction": "descending"},
        ]});
        if !wanted.is_empty() {
            body["filter"] = json!({"and": wanted});
        }
        let rows = self.all(&format!("/databases/{}/query", kit::part(text(setup, "database"))), body).await?;
        Ok(rows.iter().map(|page| task(page, setup)).collect())
    }

    async fn done_today(&self, setup: &Value, filter: &Value) -> Result<Vec<Value>, Fault> {
        let status = &setup["status"];
        let done = if status["type"] == "checkbox" { json!({"checkbox": {"equals": true}}) } else { json!({"status": {"equals": status["done"]}}) };
        let mut done = done;
        done["property"] = status["name"].clone();
        let mut wanted = vec![done, json!({"property": setup["date"], "date": {"equals": today()}})];
        wanted.extend(chosen(setup, filter));
        let body = json!({"filter": {"and": wanted}, "sorts": [{"timestamp": "created_time", "direction": "descending"}]});
        let rows = self.all(&format!("/databases/{}/query", kit::part(text(setup, "database"))), body).await?;
        Ok(rows.iter().map(|page| task(page, setup)).collect())
    }

    /// The statuses, labels, projects and people to choose from.
    async fn extras(&self, setup: &Value) -> Result<Value, Fault> {
        let database = self.0.get(&format!("{API}/databases/{}", kit::part(text(setup, "database")))).await?;
        let (projects, people) = tokio::join!(self.projects(&setup["project"]), self.people(setup));
        let property = |name: &str| &database["properties"][name];
        let options = |rows: &Value| -> Vec<Value> { array(rows).iter().map(|o| json!({"id": kit::id(&o["id"]), "name": kit::short(text(o, "name")), "color": tint(text(o, "color"))})).collect() };
        Ok(json!({
            "at": Utc::now().timestamp(),
            "statuses": statuses(&property(text(&setup["status"], "name"))["status"]),
            "tags": options(&property(text(setup, "tag"))["select"]["options"]),
            "projects": projects?,
            "people": people,
        }))
    }

    async fn projects(&self, project: &Value) -> Result<Vec<Value>, Fault> {
        let (database, title) = (text(project, "database"), text(project, "title"));
        if database.is_empty() || title.is_empty() {
            return Ok(vec![]);
        }
        let mut body = json!({"sorts": [{"timestamp": "created_time", "direction": "ascending"}]});
        let status = &project["status"];
        if status["type"] == "checkbox" {
            body["filter"] = json!({"property": status["name"], "checkbox": {"equals": false}});
        } else if status["done"].is_string() {
            body["filter"] = json!({"property": status["name"], "status": {"does_not_equal": status["done"]}});
        }
        let rows = self.all(&format!("/databases/{}/query", kit::part(database)), body).await?;
        Ok(rows.iter().map(|page| json!({"id": page["id"], "name": titled(&page["properties"][title])})).collect())
    }

    /// Integrations often may not list people. Tasks can still be used without them.
    async fn people(&self, setup: &Value) -> Vec<Value> {
        if text(setup, "assignee").is_empty() {
            return vec![];
        }
        let found = self.0.get(&format!("{API}/users?page_size=100")).await.unwrap_or_default();
        let mut people: Vec<Value> = array(&found["results"]).iter().filter(|user| user["type"] == "person").map(person).collect();
        people.sort_by_key(|person| text(person, "name").to_lowercase());
        people
    }
}

fn today() -> String {
    words::notion(time::now().date(), None)
}

/// The parts of the filter that hold for open and done tasks.
fn chosen(setup: &Value, filter: &Value) -> Vec<Value> {
    let mut wanted = vec![];
    for (key, rule) in [("project", "relation"), ("assignee", "people")] {
        let property = if key == "project" { text(&setup["project"], "name") } else { text(setup, key) };
        if !property.is_empty() && filter[key]["id"].is_string() {
            wanted.push(json!({"property": property, rule: {"contains": filter[key]["id"]}}));
        }
    }
    if !text(setup, "tag").is_empty() && filter["tag"]["name"].is_string() {
        wanted.push(json!({"property": setup["tag"], "select": {"equals": filter["tag"]["name"]}}));
    }
    wanted
}

fn person(user: &Value) -> Value {
    json!({"id": user["id"], "name": user["name"].as_str().filter(|n| !n.is_empty()).map_or_else(|| "External".into(), kit::short)})
}

/// All of a title. Notion splits it where the formatting changes.
fn titled(property: &Value) -> String {
    let title: String = array(&property["title"]).iter().map(|part| part["plain_text"].as_str().unwrap_or_else(|| text(&part["text"], "content"))).collect();
    let title = ui::clean_line(&title, 2000);
    if title.is_empty() { "Untitled".into() } else { title }
}

fn tint(color: &str) -> &str {
    match color {
        "brown" => "orange",
        "pink" => "magenta",
        "red" | "blue" | "green" | "yellow" | "orange" | "purple" => color,
        _ => "primarytext",
    }
}

fn first_link(text: &str) -> Option<String> {
    static LINK: OnceLock<Regex> = OnceLock::new();
    // The pattern is constant and compiled by a test.
    let found = LINK.get_or_init(|| Regex::new(r"https?://\S+").expect("constant pattern")).find(text)?;
    web::safe_link(found.as_str())
}

/// A page of the task database as `{id, title, url, link, date, status, tag, project, assignee}`.
fn task(page: &Value, setup: &Value) -> Value {
    let property = |name: &str| &page["properties"][name];
    let title = titled(property(text(setup, "title")));
    let link = property(text(setup, "url"))["url"].as_str().and_then(web::safe_link).or_else(|| first_link(&title));
    let tag = &property(text(setup, "tag"))["select"];
    let assignee = &property(text(setup, "assignee"))["people"][0];
    json!({
        "id": page["id"],
        "title": title,
        "url": page["url"],
        "link": link,
        "date": property(text(setup, "date"))["date"]["start"],
        "status": property(text(&setup["status"], "name"))["status"]["id"],
        "tag": if tag.is_object() { json!({"id": tag["id"], "name": tag["name"], "color": tint(text(tag, "color"))}) } else { Value::Null },
        "project": property(text(&setup["project"], "name"))["relation"][0]["id"],
        "assignee": if assignee.is_object() { person(assignee) } else { Value::Null },
    })
}

/// The statuses from the last to the first, with the group each is in.
fn statuses(status: &Value) -> Vec<Value> {
    let group_of = |id: &Value| array(&status["groups"]).iter().position(|group| array(&group["option_ids"]).contains(id)).unwrap_or(0);
    array(&status["options"]).iter().rev().map(|o| json!({"id": o["id"], "name": kit::short(text(o, "name")), "color": tint(text(o, "color")), "group": group_of(&o["id"])})).collect()
}

/// A database with its properties by what they can be used for.
fn columns(database: &Value) -> Value {
    let named = |wanted: &str| -> Vec<Value> {
        database["properties"].as_object().into_iter().flatten().filter(|(_, p)| p["type"] == wanted).map(|(name, _)| json!(name)).collect()
    };
    let mut status = vec![];
    let mut projects = vec![];
    for (name, property) in database["properties"].as_object().into_iter().flatten() {
        match text(property, "type") {
            "status" => {
                let status_of = &property["status"];
                let completed: Vec<&str> = array(&status_of["options"]).iter().filter(|o| array(&status_of["groups"][2]["option_ids"]).contains(&o["id"])).map(|o| text(o, "name")).collect();
                let last = array(&status_of["options"]).last().map(|o| text(o, "name")).unwrap_or_default();
                // The last one can also be "Canceled", so one that sounds finished goes first.
                let done = completed.iter().find(|name| ["done", "complete", "completed", "finished"].contains(&name.to_lowercase().as_str())).copied().unwrap_or(last);
                let completed = if completed.is_empty() { vec![done] } else { completed };
                status.insert(0, json!({"type": "status", "name": name, "done": done, "completed": completed}));
            }
            "checkbox" => status.push(json!({"type": "checkbox", "name": name})),
            "relation" => projects.push(json!({"name": name, "database": property["relation"]["database_id"]})),
            _ => {}
        }
    }
    let title: String = array(&database["title"]).iter().map(|part| text(part, "plain_text")).collect();
    let title = kit::short(&title);
    json!({
        "id": database["id"], "name": if title.is_empty() { "Untitled" } else { &title }, "url": database["url"],
        "title": named("title"), "date": named("date"), "tag": named("select"), "assignee": named("people"), "link": named("url"),
        "status": status, "project": projects,
    })
}

/// The lines of a note as blocks of a page. A line that is only a link becomes a bookmark.
fn blocks(note: &str) -> Vec<Value> {
    note.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| match web::safe_link(line).filter(|_| !line.contains(char::is_whitespace)) {
            Some(_) => json!({"object": "block", "type": "bookmark", "bookmark": {"url": line}}),
            None => json!({"object": "block", "type": "paragraph", "paragraph": {"rich_text": [{"type": "text", "text": {"content": line}}]}}),
        })
        .collect()
}

// ---------------------------------------------------------------- What is typed

/// How well `name` matches `typed`: the whole name, its start, the start of a word, or any part.
fn best<'a>(rows: &'a Value, typed: &str) -> Option<&'a Value> {
    let typed = typed.to_lowercase();
    let score = |row: &Value| {
        let name = text(row, "name").to_lowercase();
        if name == typed {
            Some(0)
        } else if name.starts_with(&typed) {
            Some(1)
        } else if name.split_whitespace().any(|word| word.starts_with(&typed)) {
            Some(2)
        } else {
            name.contains(&typed).then_some(3)
        }
    };
    array(rows).iter().filter_map(|row| score(row).map(|s| (s, row))).min_by_key(|(s, _)| *s).map(|(_, row)| row)
}

fn marks() -> &'static [(&'static str, Regex); 4] {
    static MARKS: OnceLock<[(&str, Regex); 4]> = OnceLock::new();
    // The patterns are constant and compiled by a test.
    MARKS.get_or_init(|| [("project", r" #([\w-]+)"), ("assignee", r" @([\w-]+)"), ("tag", r" l:([\w-]+)"), ("status", r" /([\w-]+)")].map(|(key, raw)| (key, Regex::new(raw).expect("constant pattern"))))
}

/// The task a sentence describes: ` #project`, ` @person`, ` l:label`, ` /status`, a link and a date.
fn describe(typed: &str, screen: &Value, now: chrono::NaiveDateTime) -> Value {
    let (setup, extras, filter) = (&screen["setup"], &screen["extras"], &screen["filter"]);
    let mut rest = typed.to_owned();
    let mut link = Value::Null;
    if !text(setup, "url").is_empty() {
        if let Some(raw) = typed.split_whitespace().find(|word| word.starts_with("http://") || word.starts_with("https://")) {
            if let Some(url) = web::safe_link(raw) {
                link = json!(url);
                rest = rest.replacen(raw, "", 1);
            }
        }
    }
    let mut task = json!({"link": link});
    for (key, mark) in marks() {
        let rows = match *key {
            "project" => &extras["projects"],
            "assignee" => &extras["people"],
            "tag" => &extras["tags"],
            _ => &extras["statuses"],
        };
        let found = mark.captures(&rest).map(|found| (found[1].to_owned(), found.get(0).map(|m| m.range()).unwrap_or_default()));
        task[*key] = match found {
            Some((name, range)) => {
                let row = best(rows, &name).cloned();
                // An unknown name stays in the title, so nothing typed gets lost.
                if row.is_some() {
                    rest.replace_range(range, "");
                }
                row.unwrap_or_default()
            }
            None => filter[*key].clone(),
        };
    }
    if task["status"].is_null() {
        // New tasks start in the first status of the database.
        task["status"] = array(&extras["statuses"]).last().cloned().unwrap_or_default();
    }
    if let Some(found) = words::find(&rest, now) {
        task["date"] = json!(words::notion(found.day, found.clock));
        rest.replace_range(found.range, "");
    }
    task["title"] = json!(ui::clean_line(&rest.split_whitespace().collect::<Vec<_>>().join(" "), 1900));
    task
}

/// What Notion needs to create `task`.
fn new_page(setup: &Value, task: &Value, note: &str) -> Value {
    let mut properties = json!({});
    let mut put = |name: &str, value: Value| {
        if !name.is_empty() && !value.is_null() {
            properties[name] = value;
        }
    };
    put(text(setup, "title"), json!({"title": [{"text": {"content": task["title"]}}]}));
    let filled = |value: &Value, make: &dyn Fn(&Value) -> Value| if value.is_string() { make(value) } else { Value::Null };
    put(text(setup, "date"), filled(&task["date"], &|v| json!({"date": {"start": v}})));
    put(text(setup, "tag"), filled(&task["tag"]["id"], &|v| json!({"select": {"id": v}})));
    put(text(&setup["project"], "name"), filled(&task["project"]["id"], &|v| json!({"relation": [{"id": v}]})));
    put(text(setup, "assignee"), filled(&task["assignee"]["id"], &|v| json!({"people": [{"id": v}]})));
    put(text(setup, "url"), filled(&task["link"], &|v| json!({"url": v})));
    if setup["status"]["type"] == "status" {
        put(text(&setup["status"], "name"), filled(&task["status"]["id"], &|v| json!({"status": {"id": v}})));
    }
    let mut page = json!({"parent": {"database_id": setup["database"]}, "properties": properties});
    let blocks = blocks(note);
    if !blocks.is_empty() {
        page["children"] = json!(blocks);
    }
    page
}

/// Sets a task to done and its date to today.
async fn complete(notion: &Notion, setup: &Value, id: &str) -> Result<(), Fault> {
    let status = &setup["status"];
    let done = if status["type"] == "checkbox" { json!({"checkbox": true}) } else { json!({"status": {"name": status["done"]}}) };
    let mut properties = json!({});
    properties[text(status, "name")] = done;
    if !text(setup, "date").is_empty() {
        properties[text(setup, "date")] = json!({"date": {"start": today()}});
    }
    notion.update(id, json!({"properties": properties})).await
}

/// Opens a page in the app of its service when that is installed, or else in the browser.
async fn open_page(ctx: &ExtensionContext, url: &str) -> Result<(), Fault> {
    let url = web::safe_link(url).ok_or("That is not a web address")?;
    let host = url::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    let app = [("notion.so", "notion"), ("linear.app", "linear"), ("discord.com", "discord")].into_iter().find(|(name, _)| host == *name || host.strip_suffix(name).is_some_and(|start| start.ends_with('.')));
    if let Some((_, app)) = app {
        let apps = ctx.host("host.apps.list", json!({})).await.unwrap_or_default();
        if array(&apps).iter().any(|known| text(known, "name").eq_ignore_ascii_case(app)) {
            let link = url.replacen("https://www.", "https://", 1).replacen("https://", &format!("{app}://"), 1);
            ui::checked(sdk::open(ctx, &link).await?, "Tezbar could not open the app")?;
            return Ok(());
        }
    }
    ui::open_url(ctx, &url).await?;
    Ok(())
}

// ---------------------------------------------------------------- Screens

struct Hypersonic {
    notion: Result<Notion, Fault>,
}

const FILTERS: [(&str, &str, &str); 4] = [("status", "Status", "statuses"), ("project", "Project", "projects"), ("assignee", "Assignee", "people"), ("tag", "Label", "tags")];

/// The setup has a property for this kind of value.
fn has(setup: &Value, key: &str) -> bool {
    match key {
        "status" => setup["status"]["type"] == "status",
        "project" => !text(&setup["project"], "name").is_empty(),
        _ => !text(setup, key).is_empty(),
    }
}

fn status_icon(status: &Value) -> Value {
    let color = text(status, "color");
    let name = text(status, "name").to_lowercase();
    match status["group"].as_u64() {
        _ if name == "blocked" || name == "canceled" || name == "cancelled" => kit::icon("minus", "red"),
        Some(1) => kit::icon("play", if color.is_empty() { "yellow" } else { color }),
        Some(2) => kit::icon("check", "green"),
        _ => kit::icon("circle", if color.is_empty() { "secondarytext" } else { color }),
    }
}

/// `Today 14:30`, `Friday, Jun 26`, and whether that is over.
fn due(raw: &str) -> Option<(String, bool)> {
    let (wall, timed) = words::wall(raw)?;
    let now = time::now();
    let mut shown = time::day_title(wall.date(), now.date());
    if timed {
        shown.push_str(&wall.format(" %H:%M").to_string());
    }
    Some((shown, if timed { wall < now } else { wall.date() < now.date() }))
}

/// What is known of a task at the right side of its row. `hidden` holds what the filter says anyway.
fn accessories(task: &Value, extras: &Value, hidden: &Value, status: bool) -> Vec<Value> {
    let mut found = vec![];
    if let Some((date, over)) = task["date"].as_str().and_then(due) {
        found.push(if over { kit::tag(date, "red") } else { kit::note(date) });
    }
    let project = task["project"]["id"].as_str().or(task["project"].as_str()).and_then(|id| kit::found(array(&extras["projects"]), id));
    if let Some(project) = project.filter(|_| hidden["project"].is_null()) {
        found.push(kit::note(text(project, "name")));
    }
    if hidden["tag"].is_null() {
        found.push(kit::tag(text(&task["tag"], "name"), task["tag"]["color"].as_str().unwrap_or("primarytext")));
    }
    if status && hidden["status"].is_null() {
        found.push(kit::tag(text(&task["status"], "name"), task["status"]["color"].as_str().unwrap_or("primarytext")));
    }
    if hidden["assignee"].is_null() {
        found.push(kit::note(text(&task["assignee"], "name")));
    }
    found
}

fn general_actions(screen: &Value, view: &mut View) -> Vec<String> {
    let mut actions = vec![view.action("What Have I Done Today?", "push", json!({"kind": "done"}))];
    let url = text(&screen["setup"], "database_url");
    if !url.is_empty() {
        actions.push(view.action("Open Database in Notion", "open-page", url));
    }
    actions.push(view.action("Choose Database and Properties", "push", json!({"kind": "setup"})));
    actions.push(view.action("Open Extension Settings", "settings", Value::Null));
    actions.push(kit::refresh(view));
    actions
}

impl Hypersonic {
    fn notion(&self) -> Result<&Notion, Fault> {
        self.notion.as_ref().map_err(Clone::clone)
    }

    async fn load_tasks(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let notion = self.notion()?;
        let setup = sdk::read_store(ctx, SETUP).await?;
        if text(&setup, "database").is_empty() {
            *screen = json!({"kind": "setup", "first": true});
            return self.load_setup(ctx, screen).await;
        }
        let filter = sdk::read_store(ctx, FILTER).await?;
        let known = &screen["extras"];
        let fresh = screen["setup"] == setup && known["at"].as_i64().is_some_and(|at| (0..FRESH).contains(&(Utc::now().timestamp() - at)));
        let extras = async { if fresh { Ok(known.clone()) } else { notion.extras(&setup).await } };
        let (rows, extras) = tokio::join!(notion.tasks(&setup, &filter), extras);
        match rows.and_then(|rows| extras.map(|extras| (rows, extras))) {
            Ok((rows, extras)) => {
                screen["rows"] = json!(rows);
                screen["extras"] = extras;
                screen["setup"] = setup;
                screen["filter"] = filter;
                Ok(())
            }
            // The database or one of its properties is gone or has another name.
            Err(fault) if matches!(fault.status, 400 | 404) => {
                let notice = format!("Notion says: {}. Choose again what to use.", fault.message.trim_end_matches('.'));
                *screen = json!({"kind": "setup", "first": true, "notice": notice});
                self.load_setup(ctx, screen).await
            }
            Err(fault) => Err(fault),
        }
    }

    async fn load_setup(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let databases = self.notion()?.databases().await?;
        if databases.is_empty() {
            return Err(Fault {
                settings: false,
                ..Fault::setup("No Databases Found", "Your integration cannot see any database. Open your task database in Notion, choose Connections in its menu, add the integration and refresh.", Some(INTEGRATIONS))
            });
        }
        let setup = sdk::read_store(ctx, SETUP).await?;
        let known = databases.iter().any(|d| d["id"] == setup["database"]);
        screen["databases"] = json!(databases);
        let id = if known { setup["database"].clone() } else { screen["databases"][0]["id"].clone() };
        choose_database(screen, text(&json!({"id": id}), "id"));
        if known {
            let name = |value: &Value| if value.is_string() { value.clone() } else { json!("") };
            let form = &mut screen["form"];
            for key in ["title", "date", "tag", "assignee"] {
                form[key] = name(&setup[key]);
            }
            form["link"] = name(&setup["url"]);
            form["status"] = name(&setup["status"]["name"]);
            form["project"] = name(&setup["project"]["name"]);
            form["projectStatus"] = name(&setup["project"]["status"]["name"]);
        }
        Ok(())
    }

    fn draw_setup(&self, screen: &Value, view: &mut View) -> Page {
        let form = &screen["form"];
        let database = database_of(screen);
        let fill = screen["fill"] == true;
        let make = |id: &str, title: &str, options: Vec<Value>, extra: Value| {
            let mut extra = extra;
            extra["options"] = json!(options);
            let mut field = kit::field("Dropdown", id, title, screen, form[id].clone(), extra);
            if fill {
                field["props"]["value"] = form[id].clone();
            }
            field
        };
        let names = |rows: &Value| -> Vec<Value> { array(rows).iter().map(|row| row.as_str().unwrap_or_else(|| text(row, "name"))).map(|name| json!([name, name])).collect() };
        let with_none = |rows: Vec<Value>| -> Vec<Value> { std::iter::once(json!(["", "None"])).chain(rows).collect() };
        let databases = array(&screen["databases"]).iter().map(|d| json!([d["id"], d["name"]])).collect();
        let changed = view.callback("choose-database", Value::Null);
        let mut fields = vec![];
        if !text(screen, "notice").is_empty() {
            fields.push(kit::describe("Needs Your Attention", text(screen, "notice")));
        }
        fields.push(make("database", "Database", databases, json!({"actionId": changed, "info": "Tasks are created in this database"})));
        fields.push(make("title", "Title", names(&database["title"]), json!({"info": "Shown as the name of a task"})));
        fields.push(make("date", "Date", names(&database["date"]), json!({"info": "Shown as the due date"})));
        fields.push(make("status", "Status", names(&database["status"]), json!({"info": "Tasks are listed and completed by this Status or Checkbox property"})));
        fields.push(kit::describe("Optional", "Choose None for what you do not need."));
        fields.push(make("tag", "Select", with_none(names(&database["tag"])), json!({"info": "Shown as a label"})));
        fields.push(make("assignee", "Person", with_none(names(&database["assignee"])), json!({"info": "Assign tasks to people"})));
        fields.push(make("link", "URL", with_none(names(&database["link"])), json!({"info": "A link that belongs to a task"})));
        let changed = view.callback("choose-project", Value::Null);
        fields.push(make("project", "Relation", with_none(names(&database["project"])), json!({"actionId": changed, "info": "Shows related items, for example projects"})));
        if let Some(related) = related(screen, text(form, "project")) {
            let options = array(&related["status"]).iter().map(|s| {
                let done = text(s, "done");
                json!([s["name"], if done.is_empty() { text(s, "name").to_owned() } else { format!("{}: {done}", text(s, "name")) }])
            });
            let info = format!("Items of {} with this property set to done are left out", text(related, "name"));
            fields.push(make("projectStatus", "Leave Out Done", with_none(options.collect()), json!({"info": info})));
        }
        let submit = view.submit("Save", "save-setup", Value::Null);
        Page::new("Choose Your Task Database", kit::form(fields, vec![submit]))
    }

    async fn save_setup(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let given = |id: &str| kit::entry(payload, id).to_owned();
        screen["fill"] = json!(false);
        // The fields that the form always has are answered by name; what is no longer there is wrong.
        for id in ["title", "date", "tag", "assignee", "link", "status", "project", "projectStatus"] {
            screen["form"][id] = json!(given(id));
        }
        let database = database_of(screen).clone();
        let status = array(&database["status"]).iter().find(|s| s["name"] == given("status").as_str()).cloned();
        let mut errors = vec![];
        for (id, message) in [("title", "Choose the property with the name of a task"), ("date", "This database needs a Date property. Add one in Notion and refresh.")] {
            if !array(&database[id]).iter().any(|name| *name == given(id).as_str()) {
                errors.push((id, message.to_owned()));
            }
        }
        if status.is_none() {
            errors.push(("status", "This database needs a Status or Checkbox property. Add one in Notion and refresh.".into()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let project = array(&database["project"]).iter().find(|p| p["name"] == given("project").as_str()).map(|project| {
            let related = related(screen, text(project, "name"));
            let status = related.and_then(|r| array(&r["status"]).iter().find(|s| s["name"] == given("projectStatus").as_str()));
            json!({"name": project["name"], "database": project["database"], "title": related.map(|r| r["title"][0].clone()), "status": status})
        });
        let setup = json!({
            "database": database["id"], "database_name": database["name"], "database_url": database["url"],
            "title": given("title"), "date": given("date"), "status": status, "tag": given("tag"),
            "assignee": given("assignee"), "url": given("link"), "project": project,
        });
        // A filter belongs to the database it was chosen for.
        let other = setup["database"] != sdk::read_store(ctx, SETUP).await?["database"];
        save(ctx, SETUP, setup).await?;
        if other {
            save(ctx, FILTER, json!({})).await?;
        }
        tray::wake();
        if screen["first"] == true {
            *screen = json!({"kind": "tasks", "local": true});
            return Ok(After::Changed("Ready".into(), "Your tasks are here now".into()));
        }
        Ok(After::Done("Saved".into(), "Your tasks come from the new choice now".into()))
    }

    fn draw_tasks(&self, screen: &Value, view: &mut View) -> Page {
        let (extras, filter, setup) = (&screen["extras"], &screen["filter"], &screen["setup"]);
        let query = text(screen, "query");
        let mut general = general_actions(screen, view);
        let usable: Vec<(&str, &str, &str)> = FILTERS.into_iter().filter(|(key, _, _)| has(setup, key)).collect();
        if !usable.is_empty() {
            general.insert(0, view.action("Filter", "filter", Value::Null));
            kit::key(view, "f");
        }
        let mut sections = vec![];
        let new = describe(query, screen, time::now());
        if !text(&new, "title").is_empty() {
            let mut actions = vec![
                view.action("Create Task", "create", json!({"task": new})),
                view.action("Create Task and Copy URL", "create", json!({"task": new, "then": "copy"})),
                view.action("Create Task and Open in Notion", "create", json!({"task": new, "then": "open"})),
                view.action("Create Task with Details", "push", json!({"kind": "details", "task": new, "setup": setup, "extras": extras})),
            ];
            actions.extend(general.iter().cloned());
            let mut title = text(&new, "title").to_owned();
            if new["link"].is_string() {
                title.push_str(" ↗");
            }
            sections.push(ui::section("New Task", vec![Row { id: "new", title: &title, icon: kit::icon("plus", "blue"), accessories: accessories(&new, extras, &Value::Null, has(setup, "status")), actions, ..Row::default() }.build()]));
        } else if usable.iter().any(|(key, _, _)| filter[*key].is_object()) {
            let mut actions = vec![view.action("Clear Filters", "clear-filter", Value::Null)];
            actions.extend(general.iter().cloned());
            let shown = usable.iter().map(|(key, _, _)| kit::tag(text(&filter[*key], "name"), "blue")).collect();
            sections.push(ui::section("Filter", vec![Row { id: "filter", title: "Filtering by", icon: kit::icon("magnifyingglass", "blue"), accessories: shown, actions, ..Row::default() }.build()]));
        }
        let (rows, more) = kit::matching(screen, |row| text(row, "title").to_owned());
        let mut groups: Vec<(Value, Vec<Value>)> = array(&extras["statuses"]).iter().map(|status| (status.clone(), vec![])).collect();
        let named = if groups.is_empty() { "To-do" } else { "No Status" };
        groups.push((json!({"name": named}), vec![]));
        for task in rows {
            let at = groups.iter().position(|(status, _)| status["id"].is_string() && status["id"] == task["status"]).unwrap_or(groups.len() - 1);
            let icon = status_icon(&groups[at].0);
            let row = self.task_row(task, screen, icon, &general, view);
            groups[at].1.push(row);
        }
        for (status, rows) in groups {
            if !rows.is_empty() {
                sections.push(ui::section(&format!("{} · {}", text(&status, "name"), kit::count(rows.len(), "task")), rows));
            }
        }
        let sections = kit::rows_or(sections, "No Tasks", "Type to create one, for example: Call Ann tomorrow at 3pm #project", &general);
        Page::new("My Tasks", kit::list(sections, kit::local("Search or create task", more)))
    }

    fn task_row(&self, task: &Value, screen: &Value, icon: Value, general: &[String], view: &mut View) -> Value {
        let setup = &screen["setup"];
        let (id, title) = (text(task, "id"), text(task, "title"));
        let which = |then: &str| json!({"id": id, "title": title, "key": then});
        let mut actions = vec![view.action("Complete Task", "complete", which(""))];
        for (key, label, _) in FILTERS.into_iter().filter(|(key, _, _)| has(setup, key)) {
            actions.push(view.action(&format!("Set {label}"), "choose", which(key)));
        }
        actions.push(view.action("Set Due Date", "push", json!({"kind": "date", "id": id, "title": title, "date": task["date"]})));
        kit::key(view, "d");
        actions.push(view.action("Edit Title", "push", json!({"kind": "title", "id": id, "title": title, "property": setup["title"]})));
        if let Some(link) = task["link"].as_str() {
            actions.push(view.action("Open Link", "open-page", link));
            kit::key(view, "e");
        }
        actions.push(view.action("Open in Notion", "open-page", text(task, "url")));
        kit::key(view, "o");
        actions.push(kit::copy(view, "Copy Task Title", title, "Title copied"));
        actions.push(kit::copy(view, "Copy Task URL", text(task, "url"), "URL copied"));
        actions.push(kit::danger(view, "Delete Task", "delete", which("")));
        actions.extend(general.iter().cloned());
        let shown = if task["link"].is_string() { format!("{title} ↗") } else { title.to_owned() };
        Row { id, title: &shown, icon, accessories: accessories(task, &screen["extras"], &screen["filter"], false), actions, ..Row::default() }.build()
    }

    fn draw_details(&self, screen: &Value, view: &mut View) -> Page {
        let (task, setup, extras) = (&screen["task"], &screen["setup"], &screen["extras"]);
        let mut fields = vec![kit::field("TextField", "title", "Title", screen, task["title"].clone(), json!({}))];
        let choice = |key: &str, title: &str, none: &str| {
            let rows = FILTERS.iter().find(|(known, _, _)| *known == key).map_or(&Value::Null, |(_, _, rows)| &extras[*rows]);
            let options: Vec<Value> = std::iter::once(json!(["", none])).chain(array(rows).iter().map(|row| json!([row["id"], row["name"]]))).collect();
            kit::field("Dropdown", key, title, screen, json!(text(&task[key], "id")), json!({"options": options}))
        };
        if has(setup, "status") {
            fields.push(choice("status", "Status", "None"));
        }
        let date = task["date"].as_str().and_then(words::wall).map(|(wall, timed)| wall.format(if timed { "%Y-%m-%d %H:%M" } else { "%Y-%m-%d" }).to_string());
        fields.push(kit::date_field("date", "Date", screen, &date.unwrap_or_default()));
        for (key, title, none) in [("assignee", "Assignee", "Unassigned"), ("tag", "Label", "None"), ("project", "Project", "None")] {
            if has(setup, key) {
                fields.push(choice(key, title, none));
            }
        }
        if has(setup, "url") {
            fields.push(kit::field("TextField", "link", "URL", screen, json!(text(task, "link")), json!({"placeholder": "https://…"})));
        }
        fields.push(kit::field("TextArea", "note", "Note", screen, json!(""), json!({"placeholder": "Add a note, links, or details", "info": "Saved on the new page. Every line is a paragraph, and a line that is only a link becomes a bookmark."})));
        let submit = view.submit("Create Task", "create-details", Value::Null);
        Page::new("Create Task", kit::form(fields, vec![submit]))
    }

    async fn create_details(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let mut errors = vec![];
        let mut task = screen["task"].clone();
        let title = kit::entry(payload, "title");
        if title.is_empty() {
            errors.push(("title", "Enter a title".to_owned()));
        }
        task["title"] = json!(ui::clean_line(title, 1900));
        match typed_date(kit::entry(payload, "date")) {
            Some(date) => task["date"] = date,
            None => errors.push(("date", format!("Write the date as {}", time::DAY_HINT))),
        }
        for (key, _, rows) in FILTERS {
            let chosen = kit::entry(payload, key);
            task[key] = kit::found(array(&screen["extras"][rows]), chosen).cloned().unwrap_or_default();
        }
        let link = kit::entry(payload, "link");
        task["link"] = Value::Null;
        if !link.is_empty() {
            match web::safe_link(link) {
                Some(link) => task["link"] = json!(link),
                None => errors.push(("link", "Enter a web address that starts with https://".into())),
            }
        }
        let note = kit::entry(payload, "note");
        if note.encode_utf16().count() > NOTE_LENGTH {
            errors.push(("note", format!("The note can have up to {NOTE_LENGTH} characters")));
        } else if blocks(note).len() > NOTE_LINES {
            errors.push(("note", format!("The note can have up to {NOTE_LINES} lines")));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        self.notion()?.0.send(Method::POST, &format!("{API}/pages"), Some(new_page(&screen["setup"], &task, note))).await?;
        tray::wake();
        Ok(After::Done("Task Created".into(), text(&task, "title").to_owned()))
    }

    async fn create(&self, ctx: &ExtensionContext, data: &Value, screen: &mut Value) -> Result<After, Fault> {
        let task = &data["task"];
        let page = new_page(&screen["setup"], task, "");
        let made = self.notion()?.0.send(Method::POST, &format!("{API}/pages"), Some(page)).await?;
        tray::wake();
        screen["query"] = Value::Null;
        screen["clear"] = json!(true);
        let url = text(&made, "url");
        match text(data, "then") {
            "copy" => ui::copy_text(ctx, &format!("Added to Hypersonic: {url}"), "Copied to Clipboard").await.map(drop)?,
            "open" => open_page(ctx, url).await?,
            _ => {}
        }
        Ok(After::Changed("Task Created".into(), text(task, "title").to_owned()))
    }

    /// The page to choose a value for a task, or for the filter when `task` is `null`.
    fn choices(&self, screen: &Value, key: &str, task: &Value) -> Result<Value, Fault> {
        let (_, label, rows) = FILTERS.into_iter().find(|(known, _, _)| *known == key).ok_or_else(Fault::unknown)?;
        let current = match (task.is_null(), key) {
            (true, _) => &screen["filter"][key]["id"],
            (false, "project" | "status") => &task[key],
            (false, _) => &task[key]["id"],
        };
        let mut options: Vec<Value> = array(&screen["extras"][rows]).iter().map(|row| json!({"id": row["id"], "name": row["name"], "color": row["color"], "on": row["id"] == *current})).collect();
        if !task.is_null() && key != "status" {
            options.insert(0, json!({"id": "", "name": "None", "on": current.is_null()}));
        }
        let property = match key {
            "project" => &screen["setup"]["project"]["name"],
            "status" => &screen["setup"]["status"]["name"],
            _ => &screen["setup"][key],
        };
        Ok(json!({"kind": "pick", "title": format!("Set {label}"), "key": key, "task": task["id"], "property": property, "options": options}))
    }

    async fn pick(&self, ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
        let (id, name) = (text(data, "id"), text(data, "name"));
        if screen["key"] == "filter" {
            let (key, id) = id.split_once(':').ok_or_else(Fault::unknown)?;
            let (key, value) = (key.to_owned(), json!({"id": id, "name": name}));
            sdk::update_store(ctx, FILTER, move |saved| {
                let mut filter = saved.as_object().cloned().unwrap_or_default();
                // Choosing what is chosen already takes it away.
                let was = filter.remove(&key);
                if was.is_none_or(|was| was["id"] != value["id"]) {
                    filter.insert(key, value);
                }
                *saved = filter.into();
                Ok(())
            })
            .await?;
            tray::wake();
            return Ok(After::Done("Filter Changed".into(), name.to_owned()));
        }
        let some = !id.is_empty();
        let value = match text(screen, "key") {
            "status" => json!({"status": {"id": id}}),
            "tag" => json!({"select": if some { json!({"id": id}) } else { Value::Null }}),
            "project" => json!({"relation": if some { json!([{"id": id}]) } else { json!([]) }}),
            "assignee" => json!({"people": if some { json!([{"id": id}]) } else { json!([]) }}),
            _ => return Err(Fault::unknown()),
        };
        self.notion()?.set(text(screen, "task"), text(screen, "property"), value).await?;
        tray::wake();
        Ok(After::Done("Task Changed".into(), format!("{}: {name}", text(screen, "title").trim_start_matches("Set "))))
    }
}

async fn save(ctx: &ExtensionContext, store: &str, value: Value) -> Result<(), String> {
    sdk::update_store(ctx, store, move |saved| {
        *saved = value;
        Ok(())
    })
    .await
    .map(drop)
}

/// The database chosen in the form.
fn database_of(screen: &Value) -> &Value {
    kit::found(array(&screen["databases"]), text(&screen["form"], "database")).unwrap_or(&Value::Null)
}

/// The database a relation leads to, if the integration can see it.
fn related<'a>(screen: &'a Value, relation: &str) -> Option<&'a Value> {
    let project = array(&database_of(screen)["project"]).iter().find(|p| !relation.is_empty() && p["name"] == relation)?;
    kit::found(array(&screen["databases"]), text(project, "database"))
}

/// Fills the form with the first property of each kind.
fn choose_database(screen: &mut Value, id: &str) {
    screen["form"] = json!({"database": id});
    let database = database_of(screen).clone();
    let first = |key: &str| database[key][0].as_str().or(database[key][0]["name"].as_str()).unwrap_or_default().to_owned();
    for key in ["title", "date", "status", "tag", "assignee", "link", "project"] {
        screen["form"][key] = json!(first(key));
    }
    let status = related(screen, &first("project")).and_then(|r| r["status"][0]["name"].as_str()).unwrap_or_default().to_owned();
    screen["form"]["projectStatus"] = json!(status);
}

/// A date typed into a field: `null` for none. Also takes "next friday at 3pm".
fn typed_date(raw: &str) -> Option<Value> {
    if raw.is_empty() {
        return Some(Value::Null);
    }
    if let Some((day, clock)) = time::typed_day(raw) {
        return Some(json!(words::notion(day, clock)));
    }
    let found = words::find(raw, time::now()).filter(|found| found.range == (0..raw.len()))?;
    Some(json!(words::notion(found.day, found.clock)))
}

/// Finished tasks under their labels, as text.
fn achieved(rows: &[Value]) -> String {
    let mut labels: Vec<&str> = rows.iter().map(|task| text(&task["tag"], "name")).collect();
    labels.sort_unstable();
    labels.dedup();
    let part = |label: &str| {
        let tasks: String = rows.iter().filter(|t| text(&t["tag"], "name") == label).map(|t| format!("- {}\n", text(t, "title"))).collect();
        if label.is_empty() { tasks } else { format!("{label}\n{tasks}") }
    };
    labels.into_iter().map(part).collect::<Vec<_>>().join("\n")
}

impl App for Hypersonic {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "tasks", "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "tasks" => self.load_tasks(ctx, screen).await,
            "setup" => self.load_setup(ctx, screen).await,
            "done" => {
                let (setup, filter) = (sdk::read_store(ctx, SETUP).await?, sdk::read_store(ctx, FILTER).await?);
                screen["rows"] = json!(self.notion()?.done_today(&setup, &filter).await?);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "setup" => self.draw_setup(screen, view),
            "pick" => kit::pick_page(screen, view),
            "details" => self.draw_details(screen, view),
            "date" => {
                let now = screen["date"].as_str().and_then(due).map_or_else(|| "No date".into(), |(date, _)| date);
                let fields = vec![kit::describe("Task", text(screen, "title")), kit::describe("Now", &now), kit::date_field("date", "Date", screen, "")];
                let submit = view.submit("Set Date", "set-date", Value::Null);
                let clear = view.action("Remove Date", "remove-date", Value::Null);
                Page::new("Set Due Date", kit::form(fields, vec![submit, clear]))
            }
            "title" => {
                let submit = view.submit("Save", "set-title", Value::Null);
                Page::new("Edit Title", kit::form(vec![kit::field("TextField", "title", "Title", screen, screen["title"].clone(), json!({}))], vec![submit]))
            }
            "done" => {
                let done = achieved(array(&screen["rows"]));
                let page = if done.is_empty() { "## Nothing for today".into() } else { format!("## Tasks achieved\n\n{}", kit::prose(&done)) };
                let mut actions = vec![];
                if !done.is_empty() {
                    actions.push(kit::copy(view, "Copy to Clipboard", &done, "Copied to clipboard"));
                }
                actions.push(kit::refresh(view));
                Page::new("What Have I Done Today?", kit::detail(&page, &[], actions))
            }
            _ => self.draw_tasks(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = text(&data, "id");
        match verb {
            "complete" => {
                complete(self.notion()?, &screen["setup"], id).await?;
                tray::wake();
                Ok(After::Changed("Marked as Completed".into(), text(&data, "title").to_owned()))
            }
            "delete" => {
                let message = format!("\"{}\" moves to the trash of Notion. You can restore it there.", kit::short(text(&data, "title")));
                if !kit::confirm(ctx, "Delete this task?", &message, "Delete").await? {
                    return Ok(After::Stay);
                }
                self.notion()?.update(id, json!({"archived": true})).await?;
                tray::wake();
                Ok(After::Changed("Task Deleted".into(), text(&data, "title").to_owned()))
            }
            "open-page" => {
                open_page(ctx, data.as_str().unwrap_or_default()).await?;
                Ok(After::Stay)
            }
            "create" => self.create(ctx, &data, screen).await,
            "create-details" => self.create_details(payload, screen).await,
            "choose" => {
                let task = kit::found(array(&screen["rows"]), id).ok_or_else(Fault::unknown)?;
                Ok(After::Push(self.choices(screen, text(&data, "key"), task)?))
            }
            "filter" => {
                let mut options = vec![];
                for (key, label, _) in FILTERS.into_iter().filter(|(key, _, _)| has(&screen["setup"], key)) {
                    for option in array(&self.choices(screen, key, &Value::Null)?["options"]) {
                        options.push(json!({"id": format!("{key}:{}", text(option, "id")), "name": format!("{label}: {}", text(option, "name")), "color": option["color"], "on": option["on"]}));
                    }
                }
                Ok(After::Push(json!({"kind": "pick", "title": "Filter", "key": "filter", "options": options})))
            }
            "clear-filter" => {
                save(ctx, FILTER, json!({})).await?;
                tray::wake();
                Ok(After::Reload)
            }
            "pick" => {
                // The filter shows "Status: Doing" but keeps the name alone.
                let mut data = data;
                if screen["key"] == "filter" {
                    data["name"] = json!(text(&data, "name").split_once(": ").map_or("", |(_, name)| name));
                }
                self.pick(ctx, &data, screen).await
            }
            "set-title" => {
                kit::typed(screen, payload);
                let title = kit::entry(payload, "title");
                if title.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("title", "The title cannot be empty".into())]));
                }
                self.notion()?.set(text(screen, "id"), text(screen, "property"), json!({"title": [{"text": {"content": ui::clean_line(title, 1900)}}]})).await?;
                tray::wake();
                Ok(After::Done("Title Changed".into(), title.to_owned()))
            }
            "set-date" | "remove-date" => {
                kit::typed(screen, payload);
                let raw = if verb == "set-date" { kit::entry(payload, "date") } else { "" };
                let date = typed_date(raw).filter(|date| verb == "remove-date" || date.is_string());
                let Some(date) = date else {
                    return Err(kit::invalid(screen, payload, &[("date", format!("Write the date as {}, or in words like next friday at 3pm", time::DAY_HINT))]));
                };
                let setup = sdk::read_store(ctx, SETUP).await?;
                let value = if date.is_null() { Value::Null } else { json!({"start": date}) };
                self.notion()?.set(text(screen, "id"), text(&setup, "date"), json!({"date": value})).await?;
                let shown = date.as_str().and_then(due).map_or_else(|| "No date".into(), |(date, _)| date);
                Ok(After::Done("Task Scheduled".into(), shown))
            }
            "choose-database" => {
                let id = text(&payload["formValues"], "value").to_owned();
                choose_database(screen, &id);
                screen["values"] = Value::Null;
                screen["errors"] = Value::Null;
                screen["fill"] = json!(true);
                Ok(After::Redraw)
            }
            "choose-project" => {
                let project = text(&payload["formValues"], "value").to_owned();
                let status = related(screen, &project).and_then(|r| r["status"][0]["name"].as_str()).unwrap_or_default().to_owned();
                screen["form"]["project"] = json!(project);
                screen["form"]["projectStatus"] = json!(status);
                screen["fill"] = json!(false);
                Ok(After::Redraw)
            }
            "save-setup" => self.save_setup(ctx, payload, screen).await,
            _ => Err(Fault::unknown()),
        }
    }
}

// ---------------------------------------------------------------- Menu bar

pub struct ActiveTasks;

impl tray::Source for ActiveTasks {
    const KEY: &'static str = "active-todos";
    const NAME: &'static str = "Active tasks";
    const EVERY: Duration = Duration::from_secs(300);

    async fn build(ctx: &ExtensionContext, _preferences: &Value) -> Result<Option<Menu>, String> {
        let notion = Notion::new(&tray::token(ctx).await?);
        let (setup, filter) = (sdk::read_store(ctx, SETUP).await?, sdk::read_store(ctx, FILTER).await?);
        let tasks = notion.tasks(&setup, &filter).await.map_err(Fault::line)?;
        let mut menu = Menu::named(&kit::count(tasks.len(), "active task"));
        menu.title = tasks.len().to_string();
        for task in tasks.iter().take(30) {
            let title: String = text(task, "title").chars().take(60).collect();
            menu.action(&title, json!({"id": task["id"]}));
        }
        if tasks.is_empty() {
            menu.label("No Tasks");
        } else {
            menu.separator();
            menu.label("Choose a task to complete it");
        }
        menu.command("Open My Tasks", "index");
        Ok(Some(menu))
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        let notion = Notion::new(&tray::token(ctx).await?);
        let setup = sdk::read_store(ctx, SETUP).await?;
        complete(&notion, &setup, text(data, "id")).await.map_err(Fault::line)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let notion = Notion::signed_in(payload);
    if command == "active-todos" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        notion.map_err(Fault::line)?;
        if text(&sdk::read_store(ctx, SETUP).await?, "database").is_empty() {
            return Err("Run My Tasks first and choose your task database".into());
        }
        return tray::enable::<ActiveTasks>(ctx, &json!({}), &kit::pref(payload, "accessToken")).await;
    }
    kit::serve(&Hypersonic { notion }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Value {
        json!({
            "setup": {"title": "Name", "date": "When", "url": "Link", "tag": "Kind", "assignee": "Who", "status": {"type": "status", "name": "State"}, "project": {"name": "Project"}},
            "extras": {
                "statuses": [{"id": "s2", "name": "Doing"}, {"id": "s1", "name": "To Do"}],
                "projects": [{"id": "p1", "name": "Дом"}, {"id": "p2", "name": "Tezbar app"}],
                "people": [{"id": "u1", "name": "Анна К"}], "tags": [{"id": "t1", "name": "Bug"}],
            },
            "filter": {"tag": {"id": "t1", "name": "Bug"}},
        })
    }

    #[test]
    fn sentences_become_tasks() {
        let now = chrono::NaiveDate::from_ymd_opt(2026, 6, 24).unwrap().and_hms_opt(10, 0, 0).unwrap();
        let task = describe("Fix 😀 login https://a.b/x#c tomorrow #app @анна /doing", &screen(), now);
        assert_eq!(task["title"], "Fix 😀 login");
        assert_eq!((&task["project"]["id"], &task["assignee"]["id"], &task["status"]["id"], &task["tag"]["id"]), (&json!("p2"), &json!("u1"), &json!("s2"), &json!("t1")));
        assert_eq!((&task["link"], &task["date"]), (&json!("https://a.b/x#c"), &json!("2026-06-25")));
        let plain = describe("Buy milk #nothing", &screen(), now);
        assert_eq!((&plain["title"], &plain["status"]["id"], &plain["project"]), (&json!("Buy milk #nothing"), &json!("s1"), &Value::Null));
        assert_eq!(describe("", &Value::Null, now)["title"], "");
        let page = new_page(&screen()["setup"], &task, "Note\n\n https://a.b \n");
        assert_eq!(page["properties"]["Who"], json!({"people": [{"id": "u1"}]}));
        assert_eq!(page["properties"]["When"], json!({"date": {"start": "2026-06-25"}}));
        assert_eq!(page["children"][1], json!({"object": "block", "type": "bookmark", "bookmark": {"url": "https://a.b"}}));
        assert_eq!(new_page(&json!({"title": "Name"}), &json!({"title": "x"}), "").as_object().map(|p| p.len()), Some(2));
    }

    #[test]
    fn databases_are_understood() {
        let database = columns(&json!({
            "id": "d", "title": [{"plain_text": "Дела "}, {"plain_text": "😀"}], "url": "https://www.notion.so/d",
            "properties": {
                "Name": {"type": "title"}, "When": {"type": "date"}, "Ready": {"type": "checkbox"}, "Odd": 5,
                "State": {"type": "status", "status": {
                    "options": [{"id": "1", "name": "To Do"}, {"id": "2", "name": "Done"}, {"id": "3", "name": "Canceled"}],
                    "groups": [{"option_ids": ["1"]}, {"option_ids": []}, {"option_ids": ["2", "3"]}]}},
                "Project": {"type": "relation", "relation": {"database_id": "p"}},
            },
        }));
        assert_eq!((&database["name"], &database["title"], &database["date"]), (&json!("Дела 😀"), &json!(["Name"]), &json!(["When"])));
        assert_eq!(database["status"][0], json!({"type": "status", "name": "State", "done": "Done", "completed": ["Done", "Canceled"]}));
        assert_eq!(database["status"][1], json!({"type": "checkbox", "name": "Ready"}));
        let mut screen = json!({"databases": [database, {"id": "p", "title": ["Name"], "status": [{"name": "Closed"}]}]});
        choose_database(&mut screen, "d");
        assert_eq!((&screen["form"]["project"], &screen["form"]["projectStatus"], &screen["form"]["tag"]), (&json!("Project"), &json!("Closed"), &json!("")));
        assert_eq!(columns(&Value::Null)["name"], "Untitled");
    }

    #[test]
    fn finished_tasks_are_listed_by_label() {
        let rows = [json!({"title": "b", "tag": {"name": "Дом"}}), json!({"title": "a", "tag": null}), json!({"title": "c", "tag": {"name": "Дом"}})];
        assert_eq!(achieved(&rows), "- a\n\nДом\n- b\n- c\n");
        assert_eq!(achieved(&[]), "");
    }

    #[test]
    fn dates_can_be_typed_in_words() {
        assert_eq!(typed_date(""), Some(Value::Null));
        assert_eq!(typed_date("2026-05-24"), Some(json!("2026-05-24")));
        assert!(typed_date("next friday at 3pm").is_some());
        assert_eq!(typed_date("sometime tomorrow maybe"), None);
    }
}
