//! Solidtime: time entries, projects and clients of a Solidtime server, by its API and with the key
//! of the user. Every change is sent once.
use crate::{
    kit::{self, fact, text, After, App, Fact, Fault, Page, Row, View},
    net::{self, part, Service},
};
use chrono::{DateTime, Local, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const KEPT: &str = "solidtime-member";
const LOOK: &str = "Refresh this list before you try again.";
const NOTHING: &str = "－";
const COLORS: [(&str, &str); 19] = [
    ("#ef5350", "Red"),
    ("#ec407a", "Pink"),
    ("#ab47bc", "Purple"),
    ("#7e57c2", "Violet"),
    ("#5c6bc0", "Indigo"),
    ("#42a5f5", "Blue"),
    ("#29b6f6", "Light Blue"),
    ("#26c6da", "Cyan"),
    ("#26a69a", "Teal"),
    ("#66bb6a", "Green"),
    ("#9ccc65", "Light Green"),
    ("#d4e157", "Lime"),
    ("#ffee58", "Yellow"),
    ("#ffca28", "Amber"),
    ("#ffa726", "Orange"),
    ("#ff7043", "Deep Orange"),
    ("#8d6e63", "Brown"),
    ("#bdbdbd", "Gray"),
    ("#78909c", "Blue Gray"),
];

struct Solidtime;

/// The server of the settings with the key for it.
struct Server {
    api: String,
    service: Service,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let raw = kit::pref(payload, "url");
        // An address may be written without its start, such as `time.example.com:8000`.
        let raw = if raw.is_empty() || raw.contains("://") { raw } else { format!("https://{raw}") };
        // The checks refuse whatever could send the key elsewhere.
        net::server(&json!({"preferences": {"url": raw}}), "url", "Solidtime", "https://app.solidtime.io")?;
        let api = Url::parse(&raw).ok().and_then(|url| url.join("api/v1").ok()).ok_or_else(Fault::unknown)?.to_string();
        let key = kit::token(payload, "apiKey", "API Key", "Create an API key in the profile settings of Solidtime and enter it in the extension settings.")?;
        Ok(Self { api, service: Service { name: "Solidtime", reason: |answer| answer["message"].as_str().map(str::to_owned), secret: key } })
    }

    fn request(&self, method: Method, path: &str) -> web::Request {
        net::at(&self.api, method, path).header("Accept", "application/json").bearer(&self.service.secret).timeout(20)
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.service.read(|| self.request(Method::GET, path)).await
    }

    /// The entries of all pages of a list.
    async fn all(&self, path: &str) -> Result<Vec<Value>, Fault> {
        let mut rows = vec![];
        for page in 1..=40 {
            let link = if path.contains('?') { '&' } else { '?' };
            let answer = self.get(&if page == 1 { path.to_owned() } else { format!("{path}{link}page={page}") }).await?;
            let found = answer["data"].as_array().ok_or_else(|| self.service.strange())?;
            rows.extend(found.iter().filter(|row| row["id"].is_string()).cloned());
            if found.is_empty() || answer["meta"]["last_page"].as_u64().is_none_or(|last| last <= page) {
                break;
            }
        }
        Ok(rows)
    }

    async fn change(&self, method: Method, path: &str, body: Value) -> Result<(), Fault> {
        let request = self.request(method, path);
        let request = if body.is_null() { request } else { request.body(web::Body::Json(body)) };
        self.service.once(request, LOOK).await.map(drop)
    }
}

/// The path of a list or of one entry of the chosen organization.
fn path(screen: &Value, kind: &str, id: Option<&str>) -> String {
    let list = format!("/organizations/{}/{kind}", part(text(&screen["org"], "id")));
    id.map_or(list.clone(), |id| format!("{list}/{}", part(id)))
}

fn stamp() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Organizations in the menu. The chosen one is remembered.
async fn organizations(ctx: &ExtensionContext, server: &Server, screen: &mut Value) -> Result<(), Fault> {
    let members: Vec<Value> = server
        .all("/users/me/memberships")
        .await?
        .iter()
        .map(|member| {
            let organization = &member["organization"];
            json!({"member": member["id"], "id": kit::id(&organization["id"]), "name": kit::line(text(organization, "name")), "currency": kit::line(text(organization, "currency"))})
        })
        .filter(|organization| !text(organization, "id").is_empty())
        .take(500)
        .collect();
    let kept = kit::remembered(ctx, KEPT).await.unwrap_or_default();
    let wanted = [text(screen, "member"), kept.as_str()].into_iter().find_map(|wanted| members.iter().find(|one| one["member"] == wanted));
    let Some(chosen) = wanted.or(members.first()).cloned() else {
        return Err(Fault::titled("No Organization", "This account belongs to no organization in Solidtime."));
    };
    screen["member"] = chosen["member"].clone();
    screen["org"] = chosen;
    screen["members"] = members.into();
    Ok(())
}

fn started(entry: &Value) -> Option<DateTime<Local>> {
    Some(DateTime::parse_from_rfc3339(text(entry, "start")).ok()?.with_timezone(&Local))
}

/// Running entries first, then the days, newest first. The entries of a day are in their order.
fn arranged(mut entries: Vec<Value>) -> Vec<Value> {
    let day = |entry: &Value| if entry["end"].is_null() { None } else { Some(started(entry).map(|start| start.date_naive())) };
    entries.sort_by(|a, b| match (day(a), day(b)) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, _) => std::cmp::Ordering::Less,
        (_, None) => std::cmp::Ordering::Greater,
        (Some(first), Some(second)) => second.cmp(&first).then_with(|| text(a, "start").cmp(text(b, "start"))),
    });
    entries
}

/// `3725` as `1h 2m 5s`
fn duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let parts = [(seconds / 86_400, "d"), (seconds / 3600 % 24, "h"), (seconds / 60 % 60, "m"), (seconds % 60, "s")];
    let shown: Vec<String> = parts.iter().filter(|(number, _)| *number > 0).map(|(number, unit)| format!("{number}{unit}")).collect();
    if shown.is_empty() { "0s".into() } else { shown.join(" ") }
}

fn money(cents: i64, currency: &str) -> String {
    let sign = match currency {
        "USD" => "$".into(),
        "EUR" => "€".into(),
        "GBP" => "£".into(),
        "JPY" => "¥".into(),
        "" => String::new(),
        other => format!("{other} "),
    };
    format!("{}{sign}{}.{:02}", if cents < 0 { "-" } else { "" }, kit::grouped(cents.unsigned_abs() / 100), cents.unsigned_abs() % 100)
}

fn rate(project: &Value, screen: &Value) -> String {
    project["billable_rate"].as_i64().filter(|rate| *rate != 0).map_or("Default Rate".into(), |rate| money(rate, text(&screen["org"], "currency")))
}

fn name_of<'a>(list: &'a Value, id: &Value) -> &'a str {
    kit::array(list).iter().find(|one| id.is_string() && one["id"] == *id).map(|one| text(one, "name")).unwrap_or_default()
}

fn yes(value: &Value) -> &'static str {
    if *value == true { "Yes" } else { "No" }
}

fn archived(one: &Value) -> Value {
    if one["is_archived"] == true { kit::tag("Archived", "orange") } else { kit::tag("Active", "green") }
}

fn color(project: &Value) -> Option<&str> {
    Some(text(project, "color")).filter(|color| color.len() == 7 && color.starts_with('#') && color.bytes().skip(1).all(|b| b.is_ascii_hexdigit()))
}

/// A screen above a list, with what it needs of it.
fn above(screen: &Value, kind: &str, one: &Value) -> Value {
    let short = |key: &str| kit::array(&screen[key]).iter().map(|one| json!({"id": one["id"], "name": one["name"]})).collect::<Vec<_>>();
    let list = if kind == "time-form" { short("projects") } else { short("clients") };
    json!({"kind": kind, "org": screen["org"], "one": one, "list": list})
}

fn delete(view: &mut View, thing: &str, kind: &str, one: &Value) -> String {
    let name = if thing == "time entry" { text(one, "description") } else { text(one, "name") };
    let label = match thing {
        "client" => "Delete Client",
        "project" => "Delete Project",
        _ => "Delete Time Entry",
    };
    let id = kit::danger(view, label, "delete", json!({"id": one["id"], "name": name, "thing": thing, "kind": kind}));
    kit::shortcut(view, &["ctrl"], "x");
    id
}

fn new(view: &mut View, screen: &Value, label: &str, kind: &str) -> String {
    let id = view.action(label, "push", above(screen, kind, &Value::Null));
    kit::key(view, "n");
    id
}

/// The actions that projects and clients have in common, before those of their own.
fn first(view: &mut View, screen: &Value, one: &Value, label: &str, kind: &str) -> Vec<String> {
    let details = view.action(if screen["details"] == true { "Hide Details" } else { "Show Details" }, "details", Value::Null);
    kit::key(view, "o");
    let edit = view.action(label, "push", above(screen, kind, one));
    kit::key(view, "e");
    vec![details, edit]
}

fn archive(view: &mut View, one: &Value) -> String {
    let id = view.action(if one["is_archived"] == true { "Unarchive" } else { "Archive" }, "archive", one.clone());
    kit::shortcut(view, &["ctrl"], "a");
    id
}

fn time_row(screen: &Value, entry: &Value, view: &mut View) -> Value {
    let running = entry["end"].is_null();
    let turn = if running { view.action("Stop", "stop", entry["id"].clone()) } else { view.action("Start", "start", entry.clone()) };
    let actions = vec![turn, delete(view, "time entry", "time-entries", entry), new(view, screen, "New Time Entry", "time-form"), kit::refresh(view)];
    let clock = |raw: &str| DateTime::parse_from_rfc3339(raw).map(|at| at.with_timezone(&Local).format("%H:%M").to_string()).unwrap_or_default();
    let mut hours = clock(text(entry, "start"));
    if !running {
        hours = format!("{hours} - {}", clock(text(entry, "end")));
    }
    let passed = started(entry).map_or(0, |start| (Local::now() - start).num_seconds());
    let spent = entry["duration"].as_i64().filter(|seconds| *seconds != 0).unwrap_or(if running { passed } else { 0 });
    let accessories = vec![
        kit::tag(kit::line(name_of(&screen["projects"], &entry["project_id"])), "green"),
        kit::tag(if entry["billable"] == true { "Billable" } else { "" }, "blue"),
        kit::note(hours),
        kit::note(duration(spent)),
    ];
    let title = Some(text(entry, "description")).filter(|title| !title.trim().is_empty()).unwrap_or(NOTHING);
    Row { id: text(entry, "id"), title, icon: kit::glyph(if running { "▶️" } else { "📅" }), accessories, actions, ..Row::default() }.build()
}

fn times(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |entry| format!("{} {}", text(entry, "description"), name_of(&screen["projects"], &entry["project_id"])));
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for entry in found {
        let title = if entry["end"].is_null() { "Active".into() } else { started(entry).map_or("Unknown Day".into(), |start| start.format("%B %-d, %Y").to_string()) };
        let row = time_row(screen, entry, view);
        match sections.last_mut().filter(|(last, _)| *last == title) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((title, vec![row])),
        }
    }
    let ids = [new(view, screen, "New Time Entry", "time-form"), kit::refresh(view)];
    let note = text(screen, "note");
    let rows = sections.into_iter().enumerate().map(|(place, (title, rows))| ui::section(&if place == 0 && !note.is_empty() { format!("{title} ({note})") } else { title }, rows)).collect();
    let rows = kit::rows_or(rows, "No Time Entries Found", "Create a time entry, or search for something else.", &ids);
    Page::new("Search Time Entries", kit::list(rows, kit::searched("Search time entries", screen, more)))
}

fn project_facts(project: &Value, screen: &Value) -> Vec<Fact> {
    let time = |key: &str| project[key].as_i64().filter(|seconds| *seconds > 0).map_or(NOTHING.into(), duration);
    vec![
        fact("Name", text(project, "name")),
        fact("Archived", yes(&project["is_archived"])),
        fact("Public", yes(&project["is_public"])),
        fact("Color", color(project).unwrap_or_default()),
        Fact::Line,
        fact("Is Billable", yes(&project["is_billable"])),
        fact("Billing Rate", if project["is_billable"] == true { rate(project, screen) } else { NOTHING.into() }),
        Fact::Line,
        fact("Spent Time", time("spent_time")),
        fact("Estimated Time", time("estimated_time")),
        Fact::Line,
        fact("ID", text(project, "id")),
    ]
}

fn project_row(screen: &Value, project: &Value, view: &mut View) -> Value {
    let mut actions = first(view, screen, project, "Edit Project", "project-form");
    actions.push(view.action("Start Timer", "timer", json!({"id": project["id"], "billable": project["is_billable"] == true})));
    kit::key(view, "s");
    actions.extend([archive(view, project), delete(view, "project", "projects", project), new(view, screen, "New Project", "project-form"), kit::refresh(view)]);
    let details = screen["details"] == true;
    let spent = project["spent_time"].as_i64().filter(|seconds| *seconds > 0).map(duration).unwrap_or_default();
    let mut accessories = vec![];
    if !details {
        accessories = vec![
            kit::tag(kit::line(name_of(&screen["clients"], &project["client_id"])), "secondarytext"),
            kit::note(spent),
            kit::note(if project["is_billable"] == true { format!("{}/h", rate(project, screen)) } else { String::new() }),
            archived(project),
        ];
    }
    let mut item = Row { id: text(project, "id"), title: text(project, "name"), icon: kit::tinted("●", color(project).unwrap_or("#bdbdbd")), accessories, actions, ..Row::default() }.build();
    if details {
        kit::aside(&mut item, "", &project_facts(project, screen));
    }
    item
}

fn client_row(screen: &Value, client: &Value, view: &mut View) -> Value {
    let mut actions = first(view, screen, client, "Edit Client", "client-form");
    actions.extend([archive(view, client), delete(view, "client", "clients", client), new(view, screen, "New Client", "client-form"), kit::refresh(view)]);
    let mut item = Row { id: text(client, "id"), title: text(client, "name"), icon: kit::glyph("👤"), accessories: vec![archived(client)], actions, ..Row::default() }.build();
    if screen["details"] == true {
        let time = |key: &str| kit::moment(text(client, key)).map_or(String::new(), |at| at.format("%B %-d, %Y at %-I:%M %p").to_string());
        let facts = [
            fact("Name", text(client, "name")),
            fact("Archived", yes(&client["is_archived"])),
            Fact::Line,
            fact("ID", text(client, "id")),
            fact("Created", time("created_at")),
            fact("Updated", time("updated_at")),
        ];
        kit::aside(&mut item, "", &facts);
    }
    item
}

fn things(screen: &Value, view: &mut View) -> Page {
    let projects = screen["kind"] == "projects";
    let (found, more) = kit::matching(screen, |one| text(one, "name").to_owned());
    let mut rows: Vec<Value> = found.into_iter().map(|one| if projects { project_row(screen, one, view) } else { client_row(screen, one, view) }).collect();
    let note = text(screen, "note");
    if !rows.is_empty() && !note.is_empty() {
        rows = vec![ui::section(note, rows)];
    }
    let (label, form, title, empty, first) = if projects {
        ("New Project", "project-form", "Search Projects", "No projects found", "Create your first project now!")
    } else {
        ("New Client", "client-form", "Search Clients", "No clients found", "Create your first client now!")
    };
    let ids = [new(view, screen, label, form), kit::refresh(view)];
    let none = kit::array(&screen["rows"]).is_empty();
    let rows = kit::rows_or(rows, empty, if none { first } else { "Try another name." }, &ids);
    let mut props = kit::searched("Search by name", screen, more);
    props["isShowingDetail"] = json!(screen["details"] == true);
    Page::new(title, kit::list(rows, props))
}

fn picks(screen: &Value) -> Vec<Value> {
    let mut options = vec![json!(["", "None"])];
    options.extend(kit::array(&screen["list"]).iter().map(|one| json!([one["id"], kit::line(text(one, "name"))])));
    options
}

fn time_form(screen: &Value, view: &mut View) -> Page {
    let fields = vec![
        kit::input("description", "Description", screen, "", "What are you working on?"),
        kit::field("Dropdown", "project_id", "Project", screen, json!(""), json!({"options": picks(screen)})),
        kit::field("Checkbox", "billable", "", screen, json!(false), json!({"label": "Billable"})),
    ];
    let submit = view.submit("Submit", "save-time", Value::Null);
    Page::new("Create Time Entry", kit::form(fields, vec![submit]))
}

fn client_form(screen: &Value, view: &mut View) -> Page {
    let one = &screen["one"];
    let fields = vec![kit::input("name", "Name", screen, text(one, "name"), "Name of the client")];
    let submit = view.submit("Submit", "save-client", Value::Null);
    Page::new(if one.is_null() { "New Client" } else { "Edit Client" }, kit::form(fields, vec![submit]))
}

fn billing(screen: &Value) -> &str {
    let one = &screen["one"];
    match text(screen, "billing") {
        "" if one["billable_rate"].as_i64().is_some_and(|rate| rate != 0) => "custom",
        "" if one["is_billable"] == true => "yes",
        "" => "no",
        chosen => chosen,
    }
}

fn project_form(screen: &Value, view: &mut View) -> Page {
    let one = &screen["one"];
    let choice = billing(screen).to_owned();
    let live = kit::live(view, "billing");
    let mut fields = vec![
        kit::input("name", "Name", screen, text(one, "name"), "Name of the project"),
        kit::field("Dropdown", "billable", "Billable", screen, json!(choice), json!({"actionId": live, "options": [["no", "Non-Billable"], ["yes", "Default Rate"], ["custom", "Custom Rate"]]})),
    ];
    if choice == "custom" {
        let currency = Some(text(&screen["org"], "currency")).filter(|currency| !currency.is_empty()).unwrap_or("the currency");
        let title = format!("Billable Rate per Hour (in hundredths of {currency})");
        fields.push(kit::input("billable_rate", &title, screen, &kit::id(&one["billable_rate"]), "5000"));
    }
    fields.push(kit::field("Dropdown", "client_id", "Client", screen, json!(text(one, "client_id")), json!({"options": picks(screen)})));
    let mut colors: Vec<Value> = COLORS.iter().map(|(color, name)| json!([color, format!("{name} ({color})")])).collect();
    let own = color(one);
    if let Some(own) = own.filter(|own| !COLORS.iter().any(|(color, _)| color == own)) {
        colors.insert(0, json!([own, own]));
    }
    fields.push(kit::field("Dropdown", "color", "Color", screen, json!(own.unwrap_or(COLORS[0].0)), json!({"options": colors})));
    let submit = view.submit("Submit", "save-project", Value::Null);
    Page::new(if one.is_null() { "New Project" } else { "Edit Project" }, kit::form(fields, vec![submit]))
}

/// The fields of a project that the server wants back at every change.
fn whole(project: &Value) -> Value {
    let mut body = json!({"client_id": null, "billable_rate": null, "estimated_time": null});
    for key in ["name", "color", "is_billable", "client_id", "billable_rate", "estimated_time", "is_archived", "is_public"] {
        if !project[key].is_null() {
            body[key] = project[key].clone();
        }
    }
    body
}

/// What the form of a project says, or what is wrong with it.
fn project_body(payload: &Value, screen: &Value) -> Result<Value, kit::Errors> {
    let mut errors = kit::Errors::new();
    let name = kit::line(kit::entry(payload, "name"));
    if name.is_empty() {
        errors.push(("name".into(), "The item is required".into()));
    }
    let choice = Some(kit::entry(payload, "billable")).filter(|choice| !choice.is_empty()).unwrap_or(billing(screen));
    let rate = kit::entry(payload, "billable_rate").parse::<u32>().ok().filter(|rate| *rate > 0);
    if choice == "custom" && rate.is_none() {
        errors.push(("billable_rate".into(), "Enter a positive whole number, such as 5000 for 50.00".into()));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut body = whole(&screen["one"]);
    body["name"] = json!(name);
    body["is_billable"] = json!(choice != "no");
    body["billable_rate"] = json!(rate.filter(|_| choice == "custom"));
    body["client_id"] = json!(Some(kit::entry(payload, "client_id")).filter(|id| !id.is_empty()));
    let wanted = json!({"color": kit::entry(payload, "color")});
    body["color"] = json!(color(&wanted).or(color(&screen["one"])).unwrap_or(COLORS[0].0));
    Ok(body)
}

fn quoted(word: &str, thing: &str, name: &str) -> String {
    if name.is_empty() { format!("{word} {thing}") } else { format!("{word} {thing} \"{}\"", kit::line(name)) }
}

async fn save(server: &Server, screen: &Value, kind: &str, body: Value) -> Result<After, Fault> {
    let id = screen["one"]["id"].as_str();
    let name = text(&body, "name").to_owned();
    server.change(if id.is_some() { Method::PUT } else { Method::POST }, &path(screen, kind, id), body).await?;
    let thing = if kind == "clients" { "client" } else { "project" };
    Ok(After::Done(quoted(if id.is_some() { "Updated" } else { "Created" }, thing, &name), String::new()))
}

/// Hides the window after time was started or stopped, if the settings say so.
async fn leave(ctx: &ExtensionContext, payload: &Value) {
    if kit::pref(payload, "onTimeEntryAction") != "stay" {
        kit::hide(ctx).await;
    }
}

impl App for Solidtime {
    fn home(&self, payload: &Value) -> Value {
        let kind = match text(payload, "command") {
            "manage-clients" => "clients",
            "manage-projects" => "projects",
            _ => "times",
        };
        json!({"kind": kind, "local": true, "details": false})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["local"] != true {
            return Ok(());
        }
        let server = Server::new(payload)?;
        organizations(ctx, &server, screen).await?;
        let kind = text(screen, "kind").to_owned();
        let (projects, clients) = (format!("{}?archived=all", path(screen, "projects", None)), format!("{}?archived=all", path(screen, "clients", None)));
        screen["note"] = json!("");
        // Not everybody may see the names that stand beside the rows. The rows are shown without them.
        let mut rows = match kind.as_str() {
            "times" => {
                let entries = net::address(&path(screen, "time-entries", None), &[("member_id", text(screen, "member"))]);
                let (entries, projects) = tokio::join!(server.get(&entries), server.all(&projects));
                let entries = entries?["data"].as_array().cloned().ok_or_else(|| server.service.strange())?;
                screen["note"] = json!(if projects.is_err() { "the names of the projects could not be loaded" } else { "" });
                screen["projects"] = projects.unwrap_or_default().into();
                arranged(entries.into_iter().filter(|entry| entry["id"].is_string()).take(5000).collect())
            }
            "projects" => {
                let (projects, clients) = tokio::join!(server.all(&projects), server.all(&clients));
                screen["note"] = json!(if clients.is_err() { "The names of the clients could not be loaded" } else { "" });
                screen["clients"] = clients.unwrap_or_default().into();
                projects?
            }
            _ => server.all(&clients).await?,
        };
        if kind != "times" {
            rows.sort_by_key(|one| one["is_archived"] == true);
        }
        screen["rows"] = rows.into();
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let options: Vec<(String, String)> = kit::array(&screen["members"]).iter().map(|one| (text(one, "member").to_owned(), text(one, "name").to_owned())).collect();
        let menu = kit::Choice { tooltip: "Organization", key: "member", selected: text(screen, "member"), reload: true, keep: Some(KEPT) };
        (!options.is_empty()).then(|| menu.build(view, &options))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "times" => times(screen, view),
            "time-form" => time_form(screen, view),
            "client-form" => client_form(screen, view),
            "project-form" => project_form(screen, view),
            _ => things(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                return Ok(After::Redraw);
            }
            "billing" => {
                let choice = json!(kit::entry(payload, "value"));
                if let Some(values) = screen.get_mut("values").and_then(Value::as_object_mut) {
                    values.insert("billable".into(), choice.clone());
                }
                screen["billing"] = choice;
                return Ok(After::Redraw);
            }
            _ => {}
        }
        let server = Server::new(payload)?;
        let member = screen["org"]["member"].clone();
        let entries = path(screen, "time-entries", None);
        match verb {
            "start" => {
                let mut body = json!({"member_id": member, "start": stamp(), "billable": data["billable"] == true});
                for key in ["project_id", "task_id", "description", "tags"] {
                    body[key] = data[key].clone();
                }
                server.change(Method::POST, &entries, body).await?;
                leave(ctx, payload).await;
                Ok(After::Changed("Started time entry".into(), String::new()))
            }
            "timer" => {
                let body = json!({"member_id": member, "start": stamp(), "project_id": data["id"], "billable": data["billable"]});
                server.change(Method::POST, &entries, body).await?;
                leave(ctx, payload).await;
                Ok(After::Changed("Started time entry".into(), String::new()))
            }
            "stop" => {
                server.change(Method::PUT, &path(screen, "time-entries", data.as_str()), json!({"end": stamp()})).await?;
                leave(ctx, payload).await;
                Ok(After::Changed("Stopped time entry".into(), String::new()))
            }
            "save-time" => {
                kit::typed(screen, payload);
                let filled = |key: &str| json!(Some(kit::line(kit::entry(payload, key))).filter(|value| !value.is_empty()));
                let body = json!({
                    "member_id": member, "start": stamp(), "billable": kit::ticked(payload, "billable"), "description": filled("description"), "project_id": filled("project_id"),
                });
                server.change(Method::POST, &entries, body).await?;
                leave(ctx, payload).await;
                Ok(After::Done("Created time entry".into(), String::new()))
            }
            "save-client" => {
                kit::typed(screen, payload);
                let name = kit::line(kit::entry(payload, "name"));
                kit::check(screen, if name.is_empty() { vec![("name".into(), "The item is required".into())] } else { vec![] })?;
                let mut body = json!({"name": name});
                if screen["one"]["is_archived"].is_boolean() {
                    body["is_archived"] = screen["one"]["is_archived"].clone();
                }
                save(&server, screen, "clients", body).await
            }
            "save-project" => {
                kit::typed(screen, payload);
                match project_body(payload, screen) {
                    Ok(body) => save(&server, screen, "projects", body).await,
                    Err(errors) => {
                        kit::check(screen, errors)?;
                        Err(Fault::unknown())
                    }
                }
            }
            "archive" => {
                let client = screen["kind"] == "clients";
                let mut body = if client { json!({"name": data["name"]}) } else { whole(&data) };
                let now = data["is_archived"] != true;
                body["is_archived"] = json!(now);
                let (kind, thing) = if client { ("clients", "client") } else { ("projects", "project") };
                server.change(Method::PUT, &path(screen, kind, data["id"].as_str()), body).await?;
                Ok(After::Changed(quoted(if now { "Archived" } else { "Unarchived" }, thing, text(&data, "name")), String::new()))
            }
            "delete" => {
                let (thing, name) = (text(&data, "thing"), text(&data, "name"));
                if !kit::confirm(ctx, "Are you sure?", &format!("{} will be deleted in Solidtime. This cannot be undone.", quoted("The", thing, name)), "Delete").await? {
                    return Ok(After::Redraw);
                }
                server.change(Method::DELETE, &path(screen, text(&data, "kind"), data["id"].as_str()), Value::Null).await?;
                Ok(After::Changed(quoted("Deleted", thing, name), String::new()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Solidtime, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_goes_only_to_the_server_of_the_settings() {
        let server = |url: &str| Server::new(&json!({"preferences": {"url": url, "apiKey": "k"}})).map(|server| server.api).map_err(|fault| fault.settings);
        assert_eq!(server("https://app.solidtime.io/").unwrap(), "https://app.solidtime.io/api/v1");
        assert_eq!(server("time.example.com").unwrap(), "https://time.example.com/api/v1");
        assert_eq!(server("http://192.168.1.4:8000/sub/").unwrap(), "http://192.168.1.4:8000/sub/api/v1");
        assert_eq!(server("time.example.com:8000").unwrap(), "https://time.example.com:8000/api/v1");
        for bad in ["", "https://a@evil.example/", "ftp://x.example", "https://x.example/?a=", "javascript://x.example", "a b", "user@evil.example"] {
            assert_eq!(server(bad), Err(true), "{bad}");
        }
        assert_eq!(path(&json!({"org": {"id": "a/../b"}}), "projects", Some("..")), "/organizations/a%2F..%2Fb/projects/_");
    }

    #[test]
    fn entries_are_arranged_by_day() {
        let entry = |id: &str, start: &str, end: Value| json!({"id": id, "start": start, "end": end});
        let done = json!("2026-03-05T12:00:00Z");
        let sorted = arranged(vec![entry("a", "2026-03-05T11:00:00Z", done.clone()), entry("b", "2026-03-02T11:00:00Z", done.clone()), entry("c", "2026-03-05T10:59:00Z", done), entry("d", "x", Value::Null)]);
        assert_eq!(sorted.iter().map(|entry| text(entry, "id")).collect::<String>(), "dcab");
    }

    #[test]
    fn numbers_are_written_for_people() {
        assert_eq!([duration(0), duration(10), duration(3725), duration(90_000), duration(-5)], ["0s", "10s", "1h 2m 5s", "1d 1h", "0s"]);
        assert_eq!([money(123_456, "EUR"), money(5, "CHF"), money(-150, "USD"), money(100, "")], ["€1,234.56", "CHF 0.05", "-$1.50", "1.00"]);
    }

    #[test]
    fn a_project_keeps_what_the_form_does_not_show() {
        let screen = json!({"one": {"id": "p", "name": "Old", "color": "#123456", "is_billable": true, "billable_rate": 900, "client_id": "c", "estimated_time": 60, "is_archived": true, "is_public": false, "spent_time": 9}});
        let form = |values: Value| project_body(&json!({"formValues": values}), &screen);
        assert_eq!(billing(&screen), "custom");
        let body = form(json!({"name": " Новый 🙂 ", "billable": "yes", "client_id": "", "color": "#123456"})).unwrap();
        assert_eq!(body, json!({"name": "Новый 🙂", "color": "#123456", "is_billable": true, "billable_rate": null, "client_id": null, "estimated_time": 60, "is_archived": true, "is_public": false}));
        let wrong = form(json!({"name": " ", "billable": "custom", "billable_rate": "-4"})).unwrap_err();
        assert_eq!(wrong.iter().map(|(field, _)| field.as_str()).collect::<Vec<_>>(), ["name", "billable_rate"]);
        assert_eq!(form(json!({"name": "a", "billable": "custom", "billable_rate": "4500"})).unwrap()["billable_rate"], 4500);
        assert_eq!(color(&json!({"color": "#12345z"})), None);
    }
}
