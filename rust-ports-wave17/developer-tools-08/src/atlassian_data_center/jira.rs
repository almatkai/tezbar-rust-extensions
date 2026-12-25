//! Issues: search, boards, status changes and the fields shown for them.
use super::api::{self, Site, Trouble};
use super::query::{self, Language};
use super::{age, filter, heading, notices, page_size, panel, panel_action, pause, stamp};
use crate::kit::{self, array, text, After, Choice, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component, ExtensionContext};
use tezbar_port_kit::ui;

const FIELDS: &str = "issuetype,summary,status,priority,assignee,reporter,created,updated,duedate,timetracking";
/// The store with the fields that the user added to the search.
const CHOSEN: &str = "fields";
const UNMAPPED: &str = "Unmapped";
/// Keys go into the address of a request, and servers limit how long that may be.
const KEYS: usize = 200;

/// A field of the user the token belongs to.
pub async fn me(payload: &Value, field: &str) -> Option<String> {
    let me = Site::jira(payload).ok()?.get("/rest/api/2/myself", &[]).await.ok()?;
    me[field].as_str().filter(|name| !name.is_empty()).map(str::to_owned)
}

pub fn issue_path(key: &str) -> String {
    format!("/rest/api/2/issue/{}", encode_component(key))
}

fn is_number(input: &str) -> bool {
    !input.is_empty() && input.len() < 12 && input.bytes().all(|b| b.is_ascii_digit())
}

/// `DEV-123`, in capital letters whatever the user typed.
fn issue_key(input: &str) -> Option<String> {
    let (project, number) = input.rsplit_once('-')?;
    let project = project.to_ascii_uppercase();
    let named = project.starts_with(|c: char| c.is_ascii_uppercase()) && project.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (named && is_number(number)).then(|| format!("{project}-{number}"))
}

/// The query for what is typed and chosen, and the title of its results. A number is looked up in
/// each of `projects`.
fn ask(input: &str, filter: &query::Filter, projects: &[String]) -> (String, &'static str) {
    let input = input.trim();
    let all = filter.value == query::ALL;
    if input.is_empty() && !filter.alone && !all {
        return (String::new(), "Results");
    }
    // Without words and without a filter, show what changed in the last days.
    let filter = if input.is_empty() && all { query::chosen(&query::ISSUES, "updated_recently") } else { filter };
    let words = |words: &str, full: bool| {
        let clause = format!("{} ~ \"{words}\"", if full { "text" } else { "summary" });
        let keys = match issue_key(input) {
            Some(key) => vec![key],
            None if is_number(input) => projects.iter().map(|project| format!("{project}-{input}")).collect(),
            None => vec![],
        };
        if keys.is_empty() { clause } else { format!("({clause} OR issuekey in ({}))", keys.join(", ")) }
    };
    let title = if filter.alone { filter.title } else { "Results" };
    (query::build(input, filter, 0, Language::Jql, words), title)
}

fn projects(screen: &Value) -> Vec<String> {
    array(&screen["projects"]).iter().filter_map(|p| p.as_str().map(str::to_owned)).take(KEYS).collect()
}

/// The query on show for somebody else: for a number, only with the keys that exist.
pub fn shared_query(screen: &Value) -> String {
    let input = text(screen, "query").trim();
    if !is_number(input) {
        return text(screen, "asked").to_owned();
    }
    let ending = format!("-{input}");
    let found = |project: &String| array(&screen["rows"]).iter().any(|row| text(row, "key").strip_suffix(&ending) == Some(project));
    let there: Vec<String> = projects(screen).into_iter().filter(found).collect();
    ask(input, query::chosen(&query::ISSUES, text(screen, "filter")), &there).0
}

pub async fn load_issues(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let site = Site::jira(payload)?;
    let filter = filter(ctx, screen, &query::ISSUES).await;
    let input = text(screen, "query").trim().to_owned();
    pause(screen, &input).await;
    screen["asked"] = json!("");
    if is_number(&input) && (screen["projects"].is_null() || screen["again"] == true) {
        // Without the projects a number is still searched in the summaries.
        if let Ok(answer) = site.get("/rest/api/2/project", &[]).await {
            screen["projects"] = array(&answer).iter().filter(|p| issue_key(&format!("{}-1", text(p, "key"))).is_some()).map(|p| p["key"].clone()).collect();
        }
    }
    let (jql, title) = ask(&input, filter, &projects(screen));
    for (field, value) in [("asked", json!(jql)), ("title", json!(title)), ("rows", json!([])), ("total", json!(0)), ("next", Value::Null)] {
        screen[field] = value;
    }
    if screen["unread"].is_null() || screen["again"] == true {
        screen["unread"] = json!(notices::unread(ctx, &site).await);
    }
    if jql.is_empty() { Ok(()) } else { fetch_issues(ctx, payload, screen, 0).await }
}

/// The names of the default fields and of those the user added.
async fn field_ids(ctx: &ExtensionContext) -> Result<String, Fault> {
    let mut all = FIELDS.to_owned();
    for field in kit::saved(ctx, CHOSEN).await? {
        all.push(',');
        all.push_str(text(&field, "id"));
    }
    Ok(all)
}

/// Adds the issues from `start` on.
pub async fn fetch_issues(ctx: &ExtensionContext, payload: &Value, screen: &mut Value, start: u64) -> Result<(), Fault> {
    let query = vec![("jql", text(screen, "asked").to_owned()), ("validateQuery", "false".to_owned())];
    fetch(ctx, payload, screen, "/rest/api/2/search", query, start).await
}

pub async fn fetch_board(ctx: &ExtensionContext, payload: &Value, screen: &mut Value, start: u64) -> Result<(), Fault> {
    let path = format!("/rest/agile/1.0/board/{}/issue", encode_component(text(screen, "board")));
    let query = vec![("jql", "order by updated DESC, priority DESC, created DESC".to_owned())];
    fetch(ctx, payload, screen, &path, query, start).await
}

async fn fetch(ctx: &ExtensionContext, payload: &Value, screen: &mut Value, path: &str, mut query: Vec<(&str, String)>, start: u64) -> Result<(), Fault> {
    let site = Site::jira(payload)?;
    query.extend([("startAt", start.to_string()), ("maxResults", page_size(payload).to_string()), ("fields", field_ids(ctx).await?), ("expand", "names".to_owned())]);
    let answer = site.get(path, &query).await?;
    let found = api::rows(&answer, "issues")?;
    let end = answer["startAt"].as_u64().unwrap_or(start).saturating_add(found.len() as u64);
    let total = answer["total"].as_u64().unwrap_or(end);
    let rows = found.iter().map(|row| issue(&site, row, &answer["names"])).collect();
    api::append(&mut screen["rows"], rows, "id");
    screen["total"] = json!(total);
    screen["next"] = if !found.is_empty() && end < total { json!(end) } else { Value::Null };
    Ok(())
}

/// All pages of a list with `isLast` or `total`, up to a limit.
async fn every(site: &Site, path: &str, query: &[(&str, String)], key: &str, names: &mut Value) -> Result<Vec<Value>, Fault> {
    let mut all = vec![];
    while all.len() < kit::MOST {
        let mut query = query.to_vec();
        query.push(("startAt", all.len().to_string()));
        let answer = site.get(path, &query).await?;
        let page = api::rows(&answer, key)?;
        let empty = page.is_empty();
        all.extend(page);
        if names.is_null() {
            *names = answer["names"].clone();
        }
        let more = answer["isLast"] == false || answer["total"].as_u64().is_some_and(|total| (all.len() as u64) < total);
        if empty || !more {
            break;
        }
    }
    Ok(all)
}

/// What a row needs of an issue.
fn issue(site: &Site, row: &Value, names: &Value) -> Value {
    let (key, id, fields) = (text(row, "key"), api::id(&row["id"]), &row["fields"]);
    let own: Vec<&str> = FIELDS.split(',').chain(["epic"]).collect();
    // The added fields hold people.
    let added = fields.as_object().into_iter().flatten().filter(|(name, _)| !own.contains(&name.as_str()));
    let people: Vec<Value> = added.filter_map(|(name, value)| Some(json!([names[name].as_str().unwrap_or(name), value["displayName"].as_str()?]))).collect();
    let time = &fields["timetracking"];
    json!({
        "id": id,
        "key": key,
        "title": fields["summary"],
        "type": fields["issuetype"]["name"],
        "status": fields["status"]["name"],
        "statusId": api::id(&fields["status"]["id"]),
        "priority": fields["priority"]["name"],
        "assignee": fields["assignee"]["displayName"].as_str().unwrap_or("Unassigned"),
        "reporter": fields["reporter"]["displayName"],
        "created": fields["created"],
        "updated": fields["updated"],
        "due": fields["duedate"],
        "estimated": time["originalEstimate"],
        "remaining": time["remainingEstimate"],
        "logged": time["timeSpent"],
        "epic": fields["epic"]["name"],
        "people": people,
        "url": site.link(&format!("/browse/{}", encode_component(key))),
        "edit": site.link(&format!("/secure/EditIssue!default.jspa?id={}", encode_component(&id))),
    })
}

pub fn type_icon(name: &str) -> Value {
    let name = name.to_lowercase();
    let (sign, color) = [
        ("bug", "●", "red"),
        ("sub-task", "⧉", "blue"),
        ("task", "✓", "blue"),
        ("story", "▮", "green"),
        ("epic", "ϟ", "purple"),
        ("test", "△", "blue"),
        ("suggestion", "▮", "green"),
        ("improvement", "↑", "green"),
        ("new feature", "+", "green"),
    ]
    .iter()
    .find_map(|(part, sign, color)| name.contains(part).then_some((*sign, *color)))
    .unwrap_or(("○", "secondarytext"));
    kit::glyph(sign, color)
}

pub fn priority_color(name: &str) -> &'static str {
    match name.to_lowercase().as_str() {
        "blocker" | "critical" | "highest" | "major" | "high" => "red",
        "medium" => "orange",
        _ => "secondarytext",
    }
}

fn issue_row(screen: &Value, row: &Value, view: &mut View) -> Value {
    let (board, sprint) = (screen["kind"] == "board", screen["sprint"].is_string());
    let (key, url) = (text(row, "key"), text(row, "url"));
    let mut actions = vec![view.action("Open in Browser", "open", url), view.action("Edit in Browser", "open", text(row, "edit"))];
    kit::key(view, "e");
    if !board {
        actions.push(view.action("Create Worklog", "push", json!({"kind": "worklog", "key": key})));
    }
    actions.push(view.action("Transition Status", "push", json!({"kind": "transition", "key": key})));
    kit::key(view, "t");
    actions.push(kit::copy(view, "Copy URL", url, "URL Copied"));
    actions.push(kit::copy(view, "Copy Key", key, "Key Copied"));
    if !board {
        actions.push(view.action("Copy JQL", "copy-jql", Value::Null));
    }
    actions.push(panel_action(view, screen));
    actions.push(kit::refresh(view));
    let (epic, priority) = (text(row, "epic"), text(row, "priority"));
    let first = if sprint { kit::note(if epic.is_empty() { "No Epic" } else { epic }) } else { age(if row["updated"].is_null() { &row["created"] } else { &row["updated"] }) };
    let accessories = vec![first, kit::tag(priority, priority_color(priority)), kit::tag(text(row, "status"), "blue")];
    let subtitle = format!("{key}@{}", text(row, "assignee"));
    let mut item = Row { id: text(row, "id"), title: text(row, "title"), subtitle: &subtitle, icon: type_icon(text(row, "type")), accessories, actions }.build();
    let field = |name: &str| text(row, name).to_owned();
    let mut facts = vec![("Key", field("key")), ("Type", field("type")), ("Status", field("status")), ("Priority", field("priority")), ("Reporter", field("reporter")), ("Assignee", field("assignee"))];
    facts.extend(array(&row["people"]).iter().map(|pair| (pair[0].as_str().unwrap_or_default(), pair[1].as_str().unwrap_or_default().to_owned())));
    facts.extend([("Epic", field("epic")), ("Created", stamp(&row["created"])), ("Updated", stamp(&row["updated"])), ("Due", field("due"))]);
    facts.extend([("Estimated", field("estimated")), ("Remaining", field("remaining")), ("Logged", field("logged"))]);
    panel(screen, &mut item, text(row, "title"), &facts);
    item
}

pub fn draw_issues(screen: &Value, view: &mut View) -> Page {
    let rows: Vec<Value> = array(&screen["rows"]).iter().map(|row| issue_row(screen, row, view)).collect();
    let mut children = vec![];
    let details = screen["panel"] == true && !rows.is_empty();
    if let Some(unread) = screen["unread"].as_u64().filter(|n| *n > 0) {
        let title = format!("You have {}", kit::count(unread, "unread notification"));
        let actions = vec![view.action("View More", "notices", Value::Null), kit::refresh(view)];
        let mut row = Row { id: "unread-notifications", title: &title, icon: kit::glyph("●", "red"), accessories: vec![kit::tag(unread.to_string(), "red")], actions, ..Row::default() }.build();
        panel(screen, &mut row, &title, &[]);
        children.push(ui::section("Notifications", vec![row]));
    }
    if !rows.is_empty() {
        children.push(ui::section(&heading(text(screen, "title"), screen), rows));
    } else if text(screen, "asked").is_empty() {
        children.push(ui::empty("List.EmptyView", "Search Issues", "Type a part of the summary, an issue key or number, or a query in JQL.", &[]));
    } else {
        let actions = [view.action("Copy JQL", "copy-jql", Value::Null), kit::refresh(view)];
        children.push(ui::empty("List.EmptyView", "No Results", "Try other words or another filter. If you typed a query, check its JQL.", &actions));
    }
    let mut props = kit::searched("Search by summary, key or number", screen, !screen["next"].is_null());
    props["isShowingDetail"] = json!(details);
    Page::new("Search Issues", kit::list(children, props))
}

pub async fn load_board(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let site = Site::jira(payload)?;
    if screen["boards"].is_null() || screen["again"] == true {
        let boards = every(&site, "/rest/agile/1.0/board", &[("maxResults", "100".into())], "values", &mut Value::Null).await?;
        screen["boards"] = boards.iter().map(|b| json!({"id": api::id(&b["id"]), "name": b["name"], "type": b["type"]})).collect();
    }
    for (field, value) in [("rows", json!([])), ("total", json!(0)), ("next", Value::Null), ("sprint", Value::Null), ("columns", Value::Null)] {
        screen[field] = value;
    }
    if screen["board"].is_null() {
        screen["board"] = json!(kit::remembered(ctx, "board").await);
    }
    let boards = array(&screen["boards"]);
    let Some(board) = boards.iter().find(|b| b["id"] == screen["board"]).or(boards.first()).cloned() else { return Ok(()) };
    screen["board"] = board["id"].clone();
    screen["boardType"] = board["type"].clone();
    if board["type"] == "kanban" {
        return fetch_board(ctx, payload, screen, 0).await;
    }
    let path = format!("/rest/agile/1.0/board/{}", encode_component(text(&board, "id")));
    let (setup, sprints) = (format!("{path}/configuration"), format!("{path}/sprint"));
    let active = [("state", "active".to_owned())];
    let (setup, sprints) = tokio::join!(site.get(&setup, &[]), site.get(&sprints, &active));
    let (setup, sprints) = (setup?, sprints?);
    let Some(sprint) = array(&sprints["values"]).first() else { return Ok(()) };
    screen["sprint"] = json!(text(sprint, "name"));
    let columns = array(&setup["columnConfig"]["columns"]);
    let query = [
        ("jql", "order by priority DESC, updated DESC, created DESC".to_owned()),
        ("fields", format!("{},epic", field_ids(ctx).await?)),
        ("maxResults", "200".to_owned()),
        ("expand", "names".to_owned()),
    ];
    let mut names = Value::Null;
    let found = every(&site, &format!("{path}/sprint/{}/issue", encode_component(&api::id(&sprint["id"]))), &query, "issues", &mut names).await?;
    let mut rows = vec![];
    for row in &found {
        let mut row = issue(&site, row, &names);
        let holds = |column: &&Value| array(&column["statuses"]).iter().any(|status| api::id(&status["id"]) == text(&row, "statusId"));
        let column = columns.iter().find(holds).map_or(UNMAPPED, |column| text(column, "name")).to_owned();
        row["column"] = json!(column);
        rows.push(row);
    }
    api::append(&mut screen["rows"], rows, "id");
    screen["columns"] = columns.iter().map(|column| column["name"].clone()).chain([json!(UNMAPPED)]).collect();
    Ok(())
}

/// The dropdown of the boards.
pub fn boards(screen: &Value, view: &mut View) -> Option<Value> {
    let boards: Vec<(String, String)> = array(&screen["boards"]).iter().map(|b| (text(b, "id").to_owned(), text(b, "name").to_owned())).collect();
    let choice = Choice { tooltip: "Board", key: "board", selected: text(screen, "board"), reload: true, keep: Some("board") };
    (!boards.is_empty()).then(|| choice.build(view, &boards))
}

pub fn draw_board(screen: &Value, view: &mut View) -> Page {
    let words = |row: &Value| ["title", "key", "assignee", "epic", "status", "column", "type"].map(|field| text(row, field)).join(" ") + if text(row, "epic").is_empty() { " No Epic" } else { "" };
    let (found, more) = kit::matching(screen, words);
    let kanban = screen["boardType"] == "kanban";
    let mut children = vec![];
    if kanban && !found.is_empty() {
        let rows = found.iter().map(|row| issue_row(screen, row, view)).collect();
        children.push(ui::section(&heading("Results", screen), rows));
    } else if !found.is_empty() {
        let mut done: Vec<&str> = vec![];
        for column in array(&screen["columns"]).iter().filter_map(Value::as_str) {
            if done.contains(&column) {
                continue;
            }
            done.push(column);
            let rows: Vec<Value> = found.iter().filter(|row| row["column"] == column).map(|row| issue_row(screen, row, view)).collect();
            children.push(ui::section(&format!("{column} ({})", rows.len()), rows));
        }
    }
    let details = screen["panel"] == true && !children.is_empty();
    if children.is_empty() {
        let (title, message) = if array(&screen["boards"]).is_empty() {
            ("No Boards", "Your account sees no board on this Jira server.")
        } else if !array(&screen["rows"]).is_empty() {
            ("No Results", "No issue on this board has these words.")
        } else if !kanban && screen["sprint"].is_null() {
            ("No Active Sprint", "This board does not have an active sprint.")
        } else {
            ("No Issues", "There are no issues on this board.")
        };
        children.push(ui::empty("List.EmptyView", title, message, &[kit::refresh(view)]));
    }
    let mut props = kit::searched("Filter by summary, key, assignee, epic or status", screen, more || !screen["next"].is_null());
    props["isShowingDetail"] = json!(details);
    let sprint = text(screen, "sprint");
    Page::new(if sprint.is_empty() { "Board View".to_owned() } else { format!("Board View: {}", ui::clean_line(sprint, 100)) }, kit::list(children, props))
}

/// The issue on top of a form, with a remark if it belongs to somebody else.
pub fn summary(issue: &Value, me: Result<Value, Trouble>) -> Value {
    let (fields, time) = (&issue["fields"], &issue["fields"]["timetracking"]);
    let owner = &fields["assignee"];
    let mut assignee = owner["displayName"].as_str().unwrap_or("Unassigned").to_owned();
    let me = me.unwrap_or_default();
    if me["key"].is_string() && me["key"] != owner["key"] {
        assignee.push_str(" (not assigned to you)");
    }
    json!({
        "id": api::id(&issue["id"]), "key": issue["key"], "title": fields["summary"], "assignee": assignee, "me": me["key"],
        "status": fields["status"]["name"], "estimated": time["originalEstimate"], "logged": time["timeSpent"], "remaining": time["remainingEstimateSeconds"],
    })
}

pub fn describe(issue: &Value) -> Vec<Value> {
    [("Issue Key", "key"), ("Summary", "title"), ("Assignee", "assignee")].iter().map(|(title, field)| kit::describe(title, &ui::clean_line(text(issue, field), 1000))).collect()
}

pub async fn load_transition(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let site = Site::jira(payload)?;
    let path = issue_path(text(screen, "key"));
    let list = format!("{path}/transitions");
    let (issue, me, steps) = tokio::join!(site.get(&path, &[]), site.get("/rest/api/2/myself", &[]), site.get(&list, &[]));
    let (issue, steps) = (issue?, api::rows(&steps?, "transitions")?);
    let now = &issue["fields"]["status"];
    let other = steps.iter().filter(|step| api::id(&step["to"]["id"]) != api::id(&now["id"]));
    screen["steps"] = other.map(|step| json!([api::id(&step["id"]), format!("{} ({} → {})", text(step, "name"), text(now, "name"), text(&step["to"], "name"))])).collect();
    screen["allowed"] = json!(!steps.is_empty());
    screen["issue"] = summary(&issue, me);
    Ok(())
}

pub fn draw_transition(screen: &Value, view: &mut View) -> Page {
    let mut fields = describe(&screen["issue"]);
    fields.push(kit::describe("Status", text(&screen["issue"], "status")));
    let steps = array(&screen["steps"]);
    let mut actions = vec![];
    if steps.is_empty() {
        let message = if screen["allowed"] == true { "There is no other status this issue can move to." } else { "You are not allowed to change the status of this issue." };
        fields.push(kit::describe("Note", message));
    } else {
        actions.push(view.submit("Change Status", "transition", Value::Null));
        let options: Vec<Value> = [json!(["", "Choose what happens"])].into_iter().chain(steps.iter().cloned()).collect();
        fields.push(kit::field("Dropdown", "step", "Action", screen, json!(""), json!({"options": options})));
    }
    actions.push(kit::refresh(view));
    Page::new("Transition Status", kit::form(fields, actions))
}

pub async fn transition(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let step = kit::entry(payload, "step").to_owned();
    if !array(&screen["steps"]).iter().any(|known| known[0] == step.as_str()) {
        return Err(kit::invalid(screen, payload, &[("step", "Choose what should happen with the issue".into())]));
    }
    kit::typed(screen, payload);
    let key = text(screen, "key");
    let path = format!("{}/transitions", issue_path(key));
    Site::jira(payload)?.change(Method::POST, &path, Some(json!({"transition": {"id": step}})), false).await?;
    Ok(After::Done("Status Changed".into(), key.to_owned()))
}

pub async fn load_fields(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let answer = Site::jira(payload)?.get("/rest/api/2/field", &[]).await?;
    let mut rows: Vec<Value> = api::rows(&answer, "")?
        .iter()
        .map(|f| json!({"id": f["id"], "title": f["name"], "custom": f["custom"] == true, "type": f["schema"]["type"].as_str().unwrap_or("unknown")}))
        .collect();
    rows.sort_by_key(|row| row["custom"] != true);
    screen["rows"] = rows.into();
    screen["chosen"] = kit::saved(ctx, CHOSEN).await?.iter().map(|field| field["id"].clone()).collect();
    Ok(())
}

pub fn draw_fields(screen: &Value, view: &mut View) -> Page {
    let is_chosen = |row: &Value| array(&screen["chosen"]).contains(&row["id"]);
    let fits = |row: &Value| kit::fits(text(screen, "query"), &[text(row, "title"), text(row, "id"), text(row, "type")].join(" "));
    let all: Vec<&Value> = array(&screen["rows"]).iter().filter(|row| fits(row)).collect();
    let (found, more) = kit::chosen(screen, fits);
    let mut draw = |row: &Value, added: bool| {
        let (id, custom, on) = (text(row, "id"), row["custom"] == true, is_chosen(row));
        let mut actions = vec![];
        if row["type"] == "user" && (custom || added) {
            actions.push(view.action(if on { "Remove from Search" } else { "Add to Search" }, "toggle-field", json!({"id": id, "name": row["title"]})));
        }
        actions.push(kit::copy(view, "Copy Field ID", id, "Field ID Copied"));
        actions.push(kit::refresh(view));
        let accessories = vec![kit::note(if on { "✓" } else { "" }), kit::note(text(row, "type")), kit::note(if custom { "Custom" } else { "System" })];
        let place = if added { format!("added:{id}") } else { id.to_owned() };
        Row { id: &place, title: text(row, "title"), subtitle: id, accessories, actions, ..Row::default() }.build()
    };
    let mut children = vec![];
    let added: Vec<Value> = all.iter().filter(|row| is_chosen(row)).map(|row| draw(row, true)).collect();
    if !added.is_empty() {
        children.push(ui::section(&format!("Added Fields ({})", added.len()), added));
    }
    for (title, custom) in [("Custom Fields", true), ("System Fields", false)] {
        let total = all.iter().filter(|row| row["custom"] == custom).count();
        let rows: Vec<Value> = found.iter().filter(|row| row["custom"] == custom).map(|row| draw(row, false)).collect();
        if !rows.is_empty() {
            children.push(ui::section(&format!("{title} ({total})"), rows));
        }
    }
    if children.is_empty() {
        let none = array(&screen["rows"]).is_empty();
        let message = if none { "The server did not name any field." } else { "No field has these words in its name, ID or type." };
        children.push(ui::empty("List.EmptyView", if none { "No Fields" } else { "No Results" }, message, &[kit::refresh(view)]));
    }
    Page::new("Manage Fields", kit::list(children, kit::searched("Filter by name, ID or type", screen, more)))
}

/// Adds a field to the search, or takes it out.
pub async fn toggle_field(ctx: &ExtensionContext, screen: &mut Value, data: &Value) -> Result<After, Fault> {
    let (id, name) = (text(data, "id").to_owned(), text(data, "name").to_owned());
    let on = !array(&screen["chosen"]).iter().any(|known| *known == id.as_str());
    let field = json!({"id": id, "name": name});
    kit::change(ctx, CHOSEN, move |rows| {
        rows.retain(|row| row["id"] != field["id"]);
        if on {
            rows.push(field);
        }
        Ok(())
    })
    .await?;
    screen["chosen"] = kit::saved(ctx, CHOSEN).await?.iter().map(|field| field["id"].clone()).collect();
    Ok(After::Said(if on { "Added to Search" } else { "Removed from Search" }.into(), name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jql(input: &str, filter: &str, projects: &[&str]) -> String {
        let projects: Vec<String> = projects.iter().map(|p| (*p).to_owned()).collect();
        ask(input, query::chosen(&query::ISSUES, filter), &projects).0
    }

    #[test]
    fn keys_and_numbers_are_also_looked_up() {
        let order = " ORDER BY updated DESC, created DESC";
        assert_eq!(jql("dev-12", query::ALL, &[]), format!("(summary ~ \"dev-12\" OR issuekey in (DEV-12)){order}"));
        assert_eq!(jql("12", query::ALL, &["A", "B_2"]), format!("(summary ~ \"12\" OR issuekey in (A-12, B_2-12)){order}"));
        assert_eq!(jql("12", query::ALL, &[]), format!("summary ~ \"12\"{order}"));
        assert_eq!(jql("12", "full_text_search", &["A"]), format!("(text ~ \"12\" OR issuekey in (A-12)){order}"));
        assert_eq!(jql("вход", "my_open_issues", &[]), "(summary ~ \"вход\") AND (assignee = currentUser() AND resolution = Unresolved) ORDER BY priority DESC, updated DESC, created DESC");
        assert_eq!(jql("", "full_text_search", &[]), "");
        assert_eq!(jql("", query::ALL, &[]), "updated >= -1w ORDER BY updated DESC");
        for no in ["", "-1", "1-1", "A-", "A-б", "A B-1", "Ж-1", "x\") OR (1-1"] {
            assert_eq!(issue_key(no), None, "{no}");
        }
    }

    #[test]
    fn a_shared_query_names_only_issues_that_exist() {
        let mut screen = json!({"query": "7", "projects": ["A", "B", "AB"], "rows": [{"key": "AB-7"}, {"key": "X-17"}], "filter": "default", "asked": "?"});
        assert_eq!(shared_query(&screen), "(summary ~ \"7\" OR issuekey in (AB-7)) ORDER BY updated DESC, created DESC");
        screen["rows"] = json!([]);
        assert_eq!(shared_query(&screen), "summary ~ \"7\" ORDER BY updated DESC, created DESC");
        screen["query"] = json!("words");
        assert_eq!(shared_query(&screen), "?");
    }

    #[test]
    fn odd_answers_still_make_rows() {
        let site = Site::jira(&json!({"preferences": {"jiraBaseUrl": "https://j.example.com", "jiraPAT": "t"}})).ok().unwrap();
        let odd = json!({"id": 5, "key": "A-1", "fields": {"summary": "Ёлка \u{1F680}", "customfield_1": {"displayName": "Ann"}, "customfield_2": "x", "status": []}});
        let row = issue(&site, &odd, &json!({"customfield_1": "Tester"}));
        assert_eq!(row["people"], json!([["Tester", "Ann"]]));
        assert_eq!(row["assignee"], "Unassigned");
        for row in [row, issue(&site, &json!({}), &Value::Null), issue(&site, &json!(["x"]), &json!([]))] {
            issue_row(&json!({"kind": "issues", "panel": true}), &row, &mut View::default());
        }
        assert_eq!(type_icon("Technical Sub-Task")["source"], "⧉");
    }

    #[test]
    fn a_full_list_stays_below_the_limit_of_a_view() {
        let site = Site::jira(&json!({"preferences": {"jiraBaseUrl": "https://jira.example.com", "jiraPAT": "t"}})).ok().unwrap();
        let fields = json!({"summary": "Длинное описание ".repeat(15), "assignee": {"displayName": "x".repeat(80)}, "status": {"name": "In Progress"}, "priority": {"name": "Major"}});
        let rows: Vec<Value> = (0..kit::MOST).map(|n| issue(&site, &json!({"id": n, "key": format!("DEV-{n}"), "fields": fields}), &Value::Null)).collect();
        let mut view = View::default();
        let page = draw_issues(&json!({"kind": "issues", "panel": true, "asked": "x", "rows": rows}), &mut view);
        let size = serde_json::to_vec(&page.root).unwrap().len() + serde_json::to_vec(&view.actions).unwrap().len();
        assert!(size < 2_000_000, "{size}");
    }
}
