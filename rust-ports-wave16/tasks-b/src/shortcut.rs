//! Shortcut: stories, iterations and epics of a workspace.
use crate::kit::{self, text, After, App, Fault, Page, Row, Service, View};
use crate::time;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const HOST: &str = "https://api.app.shortcut.com";
const TYPES: [(&str, &str); 3] = [("feature", "#F59E0B"), ("bug", "red"), ("chore", "#3B82F6")];
/// The fields that a list of values can change: field, action, list of names.
const PICKS: [(&str, &str, &str); 7] = [
    ("group_id", "Set Team", "groups"),
    ("workflow_state_id", "Set Status", "states"),
    ("story_type", "Set Type", ""),
    ("estimate", "Set Estimate", ""),
    ("iteration_id", "Set Iteration", "iterations"),
    ("owner_ids", "Change Owners", "members"),
    ("labels", "Change Labels", "labels"),
];

struct Shortcut<'a> {
    command: &'a str,
    account: Result<(Service, String), Fault>,
}

/// Names of people, states and so on. They change rarely and every screen needs them.
struct Names {
    key: String,
    at: Instant,
    lists: Arc<Value>,
}

static NAMES: Mutex<Option<Names>> = Mutex::new(None);

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let missing = "Create an API token in the Shortcut settings under Your Account and paste it into the extension settings.";
    let link = ("Create an API Token", "https://app.shortcut.com/settings/account/api-tokens");
    let account = kit::secret(payload, "apiToken", "Shortcut Is Not Set Up", missing, Some(link)).map(|key| (Service::new("Shortcut-Token", key.clone(), &key), key));
    kit::serve(&Shortcut { command, account }, ctx, op, payload, state).await
}

fn api(rest: &str) -> String {
    format!("{HOST}/api/v3{rest}")
}

fn known() -> Arc<Value> {
    let names = NAMES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    names.as_ref().map(|names| names.lists.clone()).unwrap_or_default()
}

/// The raw answers as short rows of `id` and `name`.
fn lists(mut answers: impl Iterator<Item = Value>) -> Value {
    let mut next = || answers.next().unwrap_or_default();
    let (me, members, workflows) = (next(), next(), next());
    let mut rows = |name: &str| -> Vec<Value> {
        kit::array(&next()).iter().filter(|row| row["archived"] != true).map(|row| json!({"id": row["id"], "name": kit::short(text(row, name)), "color": row["color"], "start": row["start_date"]})).collect()
    };
    let (groups, mut iterations, epics, labels, projects) = (rows("name"), rows("name"), rows("name"), rows("name"), rows("name"));
    iterations.sort_by(|a, b| text(b, "start").cmp(text(a, "start")));
    let person = |m: &Value| {
        let name = [text(&m["profile"], "name"), text(&m["profile"], "mention_name")].into_iter().find(|n| !n.is_empty()).unwrap_or("Unknown").to_owned();
        json!({"id": m["id"], "name": kit::short(&name), "gone": m["disabled"] == true})
    };
    let states: Vec<Value> = kit::array(&workflows)
        .iter()
        .flat_map(|flow| {
            let mut states = kit::array(&flow["states"]).to_vec();
            states.sort_by_key(|state| state["position"].as_i64());
            states.into_iter().map(move |state| {
                let name = format!("{} · {}", text(flow, "name"), text(&state, "name"));
                json!({"id": state["id"], "name": kit::short(&name), "type": state["type"], "first": state["id"] == flow["default_state_id"]})
            })
        })
        .collect();
    json!({
        "me": me["mention_name"], "scale": me["workspace2"]["estimate_scale"], "members": kit::array(&members).iter().map(person).collect::<Vec<_>>(),
        "states": states, "groups": groups, "iterations": iterations, "epics": epics, "labels": labels, "projects": projects,
    })
}

async fn learn(service: &Service, key: &str) -> Result<Arc<Value>, Fault> {
    {
        let names = NAMES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(names) = names.as_ref().filter(|names| names.key == key && names.at.elapsed() < Duration::from_secs(60)) {
            return Ok(names.lists.clone());
        }
    }
    let wanted = ["/member", "/members", "/workflows", "/groups", "/iterations", "/epics", "/labels", "/projects"];
    let mut answers = vec![];
    for (path, answer) in wanted.iter().zip(service.gets(wanted.iter().map(|path| api(path)).collect()).await) {
        // A workspace can have teams and projects turned off.
        let optional = matches!(*path, "/groups" | "/projects");
        let answer = match answer {
            Err(fault) if optional && matches!(fault.status, 403 | 404) => Value::Null,
            answer => answer?,
        };
        if !(answer.is_array() || optional || *path == "/member" && answer["mention_name"].is_string()) {
            return Err("Shortcut sent an answer this extension does not understand".into());
        }
        answers.push(answer);
    }
    let lists = Arc::new(lists(answers.into_iter()));
    *NAMES.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Names { key: key.to_owned(), at: Instant::now(), lists: lists.clone() });
    Ok(lists)
}

fn name_of<'a>(names: &'a Value, list: &str, id: &Value) -> &'a str {
    if id.is_null() {
        return "";
    }
    kit::array(&names[list]).iter().find(|row| row["id"] == *id).map(|row| text(row, "name")).unwrap_or_default()
}

fn owners(names: &Value, item: &Value) -> String {
    kit::array(&item["owner_ids"]).iter().map(|id| name_of(names, "members", id)).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", ")
}

/// Keeps what the screens show of a story.
fn slim(story: &Value) -> Value {
    let labels: Vec<Value> = kit::array(&story["labels"]).iter().map(|l| json!({"name": l["name"], "color": l["color"]})).collect();
    let mut slim = json!({"labels": labels});
    for name in ["id", "name", "app_url", "story_type", "estimate", "owner_ids", "workflow_state_id", "position"] {
        slim[name] = story[name].clone();
    }
    slim
}

/// The values a field can take, with the ones the story has marked.
fn options(names: &Value, story: &Value, field: &str, list: &str) -> Vec<Value> {
    let on = |id: &Value, name: &Value| match field {
        "owner_ids" => kit::array(&story[field]).contains(id),
        "labels" => kit::array(&story[field]).iter().any(|label| label["name"] == *name),
        _ => story[field] == *id,
    };
    let mut rows: Vec<Value> = match field {
        "story_type" => TYPES.iter().map(|(id, _)| json!({"id": id, "name": kit::title_case(id)})).collect(),
        "estimate" => kit::array(&names["scale"]).iter().map(|n| json!({"id": n, "name": n.to_string()})).collect(),
        _ => kit::array(&names[list]).iter().filter(|row| row["gone"] != true || on(&row["id"], &row["name"])).cloned().collect(),
    };
    if matches!(field, "group_id" | "estimate" | "iteration_id") {
        rows.insert(0, json!({"id": null, "name": "None"}));
    }
    for row in &mut rows {
        row["on"] = json!(on(&row["id"], &row["name"]));
    }
    rows
}

/// What to send after a value was picked. Owners and labels are switched on or off.
fn picked(story: &Value, field: &str, id: &Value, name: &str) -> Value {
    match field {
        "owner_ids" => {
            let mut owners = kit::array(&story[field]).to_vec();
            if owners.contains(id) {
                owners.retain(|owner| owner != id);
            } else {
                owners.push(id.clone());
            }
            json!({field: owners})
        }
        "labels" => {
            let mut labels: Vec<&str> = kit::array(&story[field]).iter().map(|label| text(label, "name")).collect();
            if labels.contains(&name) {
                labels.retain(|label| *label != name);
            } else {
                labels.push(name);
            }
            json!({field: labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()})
        }
        _ => json!({field: id}),
    }
}

impl Shortcut<'_> {
    /// The stories of a search, up to ten pages.
    async fn found(&self, service: &Service, query: &str) -> Result<Vec<Value>, Fault> {
        let mut url = api(&format!("/search/stories?{}", kit::query(&[("query", query), ("page_size", "25")])));
        let mut rows = vec![];
        for _ in 0..10 {
            let page = service.get(&url).await?;
            rows.extend(kit::listed(&page, "/data")?);
            match page["next"].as_str().filter(|next| next.starts_with("/api/v3/search/")) {
                Some(next) => url = format!("{HOST}{next}"),
                None => break,
            }
        }
        Ok(rows)
    }
}

impl App for Shortcut<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "show-iterations" => json!({"kind": "iterations", "local": true}),
            "show-epics" => json!({"kind": "epics", "local": true}),
            "create-story" => json!({"kind": "form"}),
            "search-stories" => json!({"kind": "search", "server": true}),
            _ => json!({"kind": "stories", "local": true, "name": "Assigned Stories"}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (service, key) = self.account.as_ref().map_err(Clone::clone)?;
        let names = learn(service, key).await?;
        let id = kit::part(&kit::id(&screen["id"]));
        match text(screen, "kind") {
            "stories" => {
                let rows = match text(screen, "of") {
                    "" => self.found(service, &format!("owner:{}", text(&names, "me"))).await?,
                    of => kit::listed(&service.get(&api(&format!("/{of}/{id}/stories"))).await?, "")?,
                };
                let place = |story: &Value| kit::array(&names["states"]).iter().position(|s| s["id"] == story["workflow_state_id"]).unwrap_or(usize::MAX);
                let mut rows: Vec<Value> = rows.iter().filter(|story| story["archived"] != true).map(slim).collect();
                rows.sort_by_key(|story| (place(story), story["position"].as_i64()));
                screen["rows"] = json!(rows);
            }
            "iterations" => {
                let mut rows = kit::listed(&service.get(&api("/iterations")).await?, "")?;
                rows.sort_by(|a, b| text(b, "start_date").cmp(text(a, "start_date")));
                screen["rows"] = json!(rows);
            }
            "epics" => {
                let mut rows = kit::listed(&service.get(&api("/epics")).await?, "")?;
                rows.retain(|epic| epic["archived"] != true);
                rows.sort_by_key(|epic| epic["position"].as_i64());
                screen["rows"] = json!(rows);
            }
            "search" => {
                let query = text(screen, "query").trim();
                if query.is_empty() {
                    screen["rows"] = Value::Null;
                    return Ok(());
                }
                let found = service.get(&api(&format!("/search?{}", kit::query(&[("query", query), ("page_size", "25")])))).await?;
                let stories: Vec<Value> = kit::listed(&found, "/stories/data")?.iter().map(slim).collect();
                screen["epics"] = json!(kit::listed(&found, "/epics/data")?);
                screen["rows"] = json!(stories);
            }
            "story" | "form" | "pick" if !id.is_empty() => {
                let story = service.get(&api(&format!("/stories/{id}"))).await?;
                if story["name"].as_str().is_none() {
                    return Err("Shortcut sent an answer this extension does not understand".into());
                }
                if let Some((field, _, list)) = PICKS.iter().find(|(field, ..)| screen["field"] == *field) {
                    screen["options"] = json!(options(&names, &story, field, list));
                }
                screen["item"] = story;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let names = known();
        match text(screen, "kind") {
            "iterations" => iterations(screen, view),
            "epics" => {
                let (found, more) = kit::matching(screen, |epic| format!("{} {}", text(epic, "name"), text(epic, "state")));
                let rows: Vec<Value> = found.into_iter().map(|epic| epic_row(&names, epic, view)).collect();
                let refresh = kit::refresh(view);
                Page::new("Epics", kit::list(kit::rows_or(rows, "No Epics Found", "This workspace has no epic like that.", &[refresh]), kit::local("Search epics", more)))
            }
            "search" => search(&names, screen, view),
            "story" => story(&names, &screen["item"], view),
            "pick" => kit::pick_page(screen, view),
            "form" => form(&names, screen, view),
            _ => stories(&names, screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (service, _) = self.account.as_ref().map_err(Clone::clone)?;
        let url = |id: &Value| api(&format!("/stories/{}", kit::part(&kit::id(id))));
        match verb {
            "pick" => {
                let change = picked(&screen["item"], text(screen, "field"), &data["id"], text(&data, "name"));
                service.send(Method::PUT, &url(&screen["id"]), Some(change)).await?;
                Ok(After::Done("Story Changed".into(), format!("{}: {}", text(screen, "title"), text(&data, "name"))))
            }
            "delete" => {
                if !kit::confirm(ctx, "Delete this story?", &ui::clean_line(text(&data, "name"), 200), "Delete").await? {
                    return Ok(After::Stay);
                }
                service.send(Method::DELETE, &url(&data["id"]), None).await?;
                let said = "Story Deleted".to_owned();
                Ok(if screen["kind"] == "story" { After::Done(said, String::new()) } else { After::Changed(said, String::new()) })
            }
            "save" => {
                let body = checked(&known(), payload, screen)?;
                if screen["item"].is_object() {
                    if !body.as_object().is_some_and(Map::is_empty) {
                        service.send(Method::PUT, &url(&screen["id"]), Some(body)).await?;
                    }
                    return Ok(After::Done("Story Saved".into(), kit::short(kit::entry(payload, "name"))));
                }
                let made = service.send(Method::POST, &api("/stories"), Some(body)).await?;
                let message = format!("#{} {}", kit::id(&made["id"]), kit::short(text(&made, "name")));
                Ok(After::Finished(json!({"title": "Story Created", "message": message, "links": [["Open in Shortcut", made["app_url"]]]})))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

/// The form as a request. For an existing story it holds only what was changed.
fn checked(names: &Value, payload: &Value, screen: &mut Value) -> Result<Value, Fault> {
    kit::typed(screen, payload);
    let story = screen["item"].clone();
    let (name, description) = (kit::entry(payload, "name"), text(&payload["formValues"], "description"));
    let mut wrong = vec![];
    if name.is_empty() || name.chars().count() > 512 {
        wrong.push(("name", "Enter a title of up to 512 characters".to_owned()));
    }
    if description.chars().count() > 100_000 {
        wrong.push(("description", "This is longer than 100,000 characters".into()));
    }
    if !wrong.is_empty() {
        return Err(kit::invalid(screen, payload, &wrong));
    }
    let mut body = json!({"name": name, "description": description, "story_type": kit::entry(payload, "story_type"),
                          "owner_ids": kit::picked(payload, "owner_ids", &people(names, &story))});
    if kit::entry(payload, "group_id").is_empty() {
        body["group_id"] = Value::Null;
    } else {
        body["group_id"] = json!(kit::entry(payload, "group_id"));
    }
    for field in ["estimate", "project_id", "epic_id", "iteration_id", "workflow_state_id"] {
        body[field] = kit::entry(payload, field).parse::<i64>().map_or(Value::Null, Value::from);
    }
    if let Some(body) = body.as_object_mut() {
        body.retain(|field, value| if story.is_object() { *value != story[field] } else { !value.is_null() && value != "" });
        // A story always has a state and a type.
        body.retain(|field, value| !(matches!(field.as_str(), "workflow_state_id" | "story_type") && (value.is_null() || value == "")));
    }
    Ok(body)
}

fn people(names: &Value, story: &Value) -> Vec<(String, String)> {
    let mine = kit::array(&story["owner_ids"]);
    kit::array(&names["members"]).iter().filter(|m| m["gone"] != true || mine.contains(&m["id"])).map(|m| (kit::id(&m["id"]), text(m, "name").to_owned())).collect()
}

fn story_actions(story: &Value, view: &mut View, listed: bool) -> Vec<String> {
    let (id, name, url) = (kit::id(&story["id"]), kit::short(text(story, "name")), text(story, "app_url"));
    let mut actions = vec![];
    if listed {
        actions.push(view.action("View Story", "push", json!({"kind": "story", "id": id})));
    }
    actions.push(view.action("Open in Shortcut", "open", url));
    kit::key(view, "o");
    actions.push(view.action("Edit Story", "push", json!({"kind": "form", "id": id})));
    kit::key(view, "e");
    for (field, title, _) in PICKS {
        actions.push(view.action(title, "push", json!({"kind": "pick", "field": field, "title": title, "id": id})));
    }
    actions.push(kit::copy(view, "Copy Story URL", url, "URL copied"));
    actions.push(kit::copy(view, "Copy Story Name", &name, "Name copied"));
    actions.push(kit::copy(view, "Copy Story ID", &id, "ID copied"));
    actions.push(kit::refresh(view));
    actions.push(kit::danger(view, "Delete Story", "delete", json!({"id": story["id"], "name": name})));
    actions
}

fn color_of(story: &Value) -> &'static str {
    TYPES.iter().find(|(name, _)| story["story_type"] == *name).map_or("secondarytext", |(_, color)| color)
}

fn story_row(names: &Value, story: &Value, view: &mut View) -> Value {
    let id = kit::id(&story["id"]);
    let mut accessories: Vec<Value> = kit::array(&story["labels"]).iter().take(3).map(|l| kit::tag(kit::short(text(l, "name")), kit::hex(&l["color"]).unwrap_or("secondarytext"))).collect();
    accessories.push(kit::note(owners(names, story)));
    if story["estimate"].is_number() {
        accessories.push(kit::note(kit::count(story["estimate"].as_u64().unwrap_or_default() as usize, "point")));
    }
    let actions = story_actions(story, view, true);
    Row { id: &id, title: text(story, "name"), subtitle: &format!("#{id}"), icon: kit::icon("dot", color_of(story)), accessories, actions, ..Row::default() }.build()
}

fn stories(names: &Value, screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |s| format!("{} #{} {} {}", text(s, "name"), kit::id(&s["id"]), text(s, "story_type"), s["labels"]));
    let mut sections: Vec<(&Value, Vec<Value>)> = vec![];
    for story in found {
        let row = story_row(names, story, view);
        match sections.last_mut().filter(|(state, _)| **state == story["workflow_state_id"]) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((&story["workflow_state_id"], vec![row])),
        }
    }
    let sections = sections
        .into_iter()
        .map(|(state, rows)| {
            let name = name_of(names, "states", state);
            let count = kit::count(rows.len(), "story");
            let mut section = ui::section(if name.is_empty() { "Other" } else { name }, rows);
            section["props"]["subtitle"] = json!(count);
            section
        })
        .collect();
    let refresh = kit::refresh(view);
    Page::new(text(screen, "name"), kit::list(kit::rows_or(sections, "No Stories Found", "Nothing here, or try other words.", &[refresh]), kit::local("Search stories", more)))
}

fn progress(stats: &Value, done: &str, parts: &[&str]) -> String {
    let count = |name: &str| stats[name].as_u64().unwrap_or_default();
    let all = parts.iter().fold(0u64, |sum, part| sum.saturating_add(count(part)));
    count(done).min(all).saturating_mul(100).checked_div(all).map_or_else(String::new, |percent| format!("{percent}%"))
}

fn iterations(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |i| format!("{} {}", text(i, "name"), text(i, "status")));
    let refresh = kit::refresh(view);
    let mut rows = vec![];
    for iteration in found {
        let (id, name, status) = (kit::id(&iteration["id"]), text(iteration, "name"), text(iteration, "status"));
        let parts = ["num_stories_done", "num_stories_unstarted", "num_stories_started"];
        let total: u64 = parts.iter().map(|part| iteration["stats"][*part].as_u64().unwrap_or_default()).sum();
        let day = |field: &str| text(iteration, field).chars().take(10).collect::<String>();
        let color = match status { "started" => "orange", "done" => "green", _ => "secondarytext" };
        let actions = vec![
            view.action("Show Stories", "push", json!({"kind": "stories", "local": true, "of": "iterations", "id": id, "name": name})),
            view.action("Open in Shortcut", "open", text(iteration, "app_url")),
            refresh.clone(),
        ];
        let accessories = vec![kit::note(progress(&iteration["stats"], parts[0], &parts)), kit::note(format!("{} – {}", day("start_date"), day("end_date"))), kit::tag(kit::title_case(status), color)];
        let subtitle = kit::count(total as usize, "story");
        rows.push(Row { id: &id, title: name, subtitle: &subtitle, icon: kit::icon("clock", color), accessories, actions, ..Row::default() }.build());
    }
    Page::new("Iterations", kit::list(kit::rows_or(rows, "No Iterations Found", "This workspace has no iteration like that.", &[refresh]), kit::local("Search iterations", more)))
}

fn epic_row(names: &Value, epic: &Value, view: &mut View) -> Value {
    let (id, name) = (kit::id(&epic["id"]), text(epic, "name"));
    let actions = vec![
        view.action("Show Stories", "push", json!({"kind": "stories", "local": true, "of": "epics", "id": id, "name": name})),
        view.action("Open in Shortcut", "open", text(epic, "app_url")),
        kit::refresh(view),
    ];
    let accessories = vec![kit::note(owners(names, epic)), kit::note(progress(&epic["stats"], "num_stories_done", &["num_stories_total"])), kit::tag(kit::title_case(text(epic, "state")), "secondarytext")];
    Row { id: &format!("epic-{id}"), title: name, subtitle: &format!("#{id}"), icon: kit::icon("bullseye", "#8B5CF6"), accessories, actions, ..Row::default() }.build()
}

fn search(names: &Value, screen: &Value, view: &mut View) -> Page {
    let epics: Vec<Value> = if screen["rows"].is_null() { vec![] } else { kit::array(&screen["epics"]).iter().map(|epic| epic_row(names, epic, view)).collect() };
    let stories: Vec<Value> = kit::array(&screen["rows"]).iter().map(|story| story_row(names, story, view)).collect();
    let mut sections = vec![];
    if !epics.is_empty() {
        sections.push(ui::section("Epics", epics));
    }
    if !stories.is_empty() {
        sections.push(ui::section("Stories", stories));
    }
    let (title, message) = if screen["rows"].is_null() { ("Search Shortcut", "Type words, or filters such as owner:anna state:done.") } else { ("Nothing Found", "Try other words.") };
    Page::new("Search Stories", kit::list(kit::rows_or(sections, title, message, &[]), kit::searched("Search epics and stories", &Value::Null)))
}

fn story(names: &Value, story: &Value, view: &mut View) -> Page {
    let actions = story_actions(story, view, false);
    let mut markdown = format!("# {}\n\n{}\n", ui::escape_markdown(&kit::short(text(story, "name"))), kit::prose(text(story, "description")));
    let tasks = kit::array(&story["tasks"]);
    if !tasks.is_empty() {
        markdown.push_str("\n## Tasks\n\n");
        for task in tasks {
            markdown.push_str(&format!("- {} {}\n", if task["complete"] == true { "✓" } else { "○" }, ui::escape_markdown(&kit::short(text(task, "description")))));
        }
    }
    let comments: Vec<&Value> = kit::array(&story["comments"]).iter().filter(|c| c["deleted"] != true && !text(c, "text").is_empty()).collect();
    if !comments.is_empty() {
        markdown.push_str("\n## Comments\n");
        for comment in comments {
            let author = name_of(names, "members", &comment["author_id"]);
            markdown.push_str(&format!("\n**{}**, {}\n\n{}\n", ui::escape_markdown(author), kit::stamp(text(comment, "created_at")), kit::prose(text(comment, "text"))));
        }
    }
    let labels = kit::array(&story["labels"]).iter().map(|l| text(l, "name")).collect::<Vec<_>>().join(", ");
    let facts = [
        ("Team", name_of(names, "groups", &story["group_id"]).to_owned()),
        ("Status", name_of(names, "states", &story["workflow_state_id"]).to_owned()),
        ("Labels", labels),
        ("Project", name_of(names, "projects", &story["project_id"]).to_owned()),
        ("Epic", name_of(names, "epics", &story["epic_id"]).to_owned()),
        ("Iteration", name_of(names, "iterations", &story["iteration_id"]).to_owned()),
        ("Type", kit::title_case(text(story, "story_type"))),
        ("Requester", name_of(names, "members", &story["requested_by_id"]).to_owned()),
        ("Owners", owners(names, story)),
        ("Estimate", kit::show(&story["estimate"])),
        ("Deadline", time::field_date(text(story, "deadline"))),
    ];
    Page::new(format!("#{}", kit::id(&story["id"])), kit::detail(&markdown, &facts, actions))
}

fn form(names: &Value, screen: &Value, view: &mut View) -> Page {
    let story = &screen["item"];
    let edit = story.is_object();
    let send = view.submit(if edit { "Save Story" } else { "Create Story" }, "save", Value::Null);
    // The value a story has stays in the list, even if it is archived by now.
    let pick = |id: &str, title: &str, list: &str, none: &str| {
        let now = kit::id(&story[id]);
        let mut options: Vec<Value> = kit::array(&names[list]).iter().map(|row| json!([kit::id(&row["id"]), row["name"]])).collect();
        if !now.is_empty() && !options.iter().any(|o| o[0] == now.as_str()) {
            options.insert(0, json!([now, format!("Archived (#{now})")]));
        }
        if !none.is_empty() {
            options.insert(0, json!(["", none]));
        }
        kit::field("Dropdown", id, title, screen, json!(now), json!({"options": options}))
    };
    let mut fields = vec![
        kit::field("TextField", "name", "Title", screen, json!(text(story, "name")), json!({"required": true, "placeholder": "What has to be done"})),
        kit::field("TextArea", "description", "Description", screen, json!(text(story, "description")), json!({"placeholder": "Markdown works here"})),
    ];
    let types: Vec<Value> = TYPES.iter().map(|(id, _)| json!([id, kit::title_case(id)])).collect();
    let kind = if edit { text(story, "story_type") } else { "feature" };
    fields.push(kit::field("Dropdown", "story_type", "Type", screen, json!(kind), json!({"options": types})));
    let mut state = pick("workflow_state_id", "Status", "states", "");
    if !edit && screen["values"].is_null() {
        let first = kit::array(&names["states"]).iter().find(|s| s["first"] == true);
        state["props"]["defaultValue"] = json!(first.map(|s| kit::id(&s["id"])).unwrap_or_default());
    }
    fields.push(state);
    if !kit::array(&names["scale"]).is_empty() {
        let mut points = vec![json!(["", "None"])];
        points.extend(kit::array(&names["scale"]).iter().map(|n| json!([kit::id(n), kit::id(n)])));
        fields.push(kit::field("Dropdown", "estimate", "Estimate", screen, json!(kit::id(&story["estimate"])), json!({"options": points})));
    }
    for (id, title, list) in [("group_id", "Team", "groups"), ("project_id", "Project", "projects"), ("epic_id", "Epic", "epics"), ("iteration_id", "Iteration", "iterations")] {
        if !kit::array(&names[list]).is_empty() || !story[id].is_null() {
            fields.push(pick(id, title, list, "None"));
        }
    }
    let chosen: Vec<String> = kit::array(&story["owner_ids"]).iter().map(kit::id).collect();
    fields.push(kit::tag_field("owner_ids", "Owners", screen, &people(names, story), &chosen));
    Page::new(if edit { "Edit Story" } else { "New Story" }, kit::form(fields, vec![send]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Value {
        lists(
            [
                json!({"mention_name": "anna", "workspace2": {"estimate_scale": [0, 1, 2]}}),
                json!([{"id": "u1", "profile": {"name": "Анна"}}, {"id": "u2", "disabled": true, "profile": {"mention_name": "bob"}}]),
                json!([{"name": "Dev", "default_state_id": 12, "states": [{"id": 12, "name": "Готово", "position": 2}, {"id": 11, "name": "New", "position": 1}]}]),
                json!([{"id": "g", "name": "Core"}]),
                json!([{"id": 1, "name": "Old", "start_date": "2026-01-01"}, {"id": 2, "name": "New", "start_date": "2026-02-01"}]),
            ]
            .into_iter(),
        )
    }

    #[test]
    fn names_are_sorted_and_found() {
        let names = names();
        assert_eq!(names["states"][0]["name"], "Dev · New");
        assert_eq!(names["iterations"][0]["id"], 2);
        assert_eq!(name_of(&names, "states", &json!(12)), "Dev · Готово");
        assert_eq!(owners(&names, &json!({"owner_ids": ["u1", "u2", "x"]})), "Анна, bob");
        assert_eq!(names["epics"], json!([]));
    }

    #[test]
    fn owners_and_labels_are_switched() {
        let story = json!({"owner_ids": ["u1"], "labels": [{"name": "ui", "id": 4}]});
        assert_eq!(picked(&story, "owner_ids", &json!("u1"), ""), json!({"owner_ids": []}));
        assert_eq!(picked(&story, "owner_ids", &json!("u2"), ""), json!({"owner_ids": ["u1", "u2"]}));
        assert_eq!(picked(&story, "labels", &json!(9), "код"), json!({"labels": [{"name": "ui"}, {"name": "код"}]}));
        assert_eq!(picked(&story, "estimate", &Value::Null, "None"), json!({"estimate": null}));
        let shown = options(&names(), &story, "owner_ids", "members");
        assert_eq!((shown.len(), &shown[0]["on"]), (1, &json!(true)));
        assert_eq!(options(&names(), &json!({"estimate": 0}), "estimate", "")[1]["on"], true);
    }

    #[test]
    fn only_changes_of_a_story_are_sent() {
        let story = json!({"name": "A", "description": "d", "story_type": "bug", "owner_ids": ["u1"], "estimate": 2, "epic_id": 5, "workflow_state_id": 11, "group_id": null, "project_id": null, "iteration_id": null});
        let form = json!({"formValues": {"name": "Б", "description": "d", "story_type": "bug", "owner_ids": ["Анна"], "estimate": "2", "epic_id": "", "workflow_state_id": "12"}});
        assert_eq!(checked(&names(), &form, &mut json!({"item": story})).unwrap(), json!({"name": "Б", "epic_id": null, "workflow_state_id": 12}));
        assert_eq!(checked(&names(), &form, &mut json!({})).unwrap(), json!({"name": "Б", "description": "d", "story_type": "bug", "owner_ids": ["u1"], "estimate": 2, "workflow_state_id": 12}));
        let long = json!({"formValues": {"name": "ж".repeat(513)}});
        assert!(checked(&names(), &long, &mut json!({})).is_err());
    }
}
