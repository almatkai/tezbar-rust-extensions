//! Issues of a YouTrack server, through its REST API and the user's permanent token.
use crate::kit;
use chrono::{DateTime, Local, NaiveDate};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web::{Body, Request};
use url::Url;

const LIST_FIELDS: &str = "idReadable,summary,updated,resolved,project(id),customFields(name,value(name))";
const ISSUE_FIELDS: &str = "idReadable,summary,description,created,updated,resolved,project(id,name),reporter(fullName,login),\
    updater(fullName,login),tags(name),attachments(name,url),customFields(name,value(name,fullName,login,presentation,text))";

struct Api {
    base: Url,
    token: String,
}

/// A failed call: the HTTP status, or 0 when there was no answer.
#[derive(Debug)]
struct Fault(u16, String);

impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        fault.1
    }
}

/// The address of the server without `/api` at its end.
fn server(typed: &str) -> Option<Url> {
    let typed = Some(typed.trim()).filter(|t| !t.ends_with("://"))?.trim_end_matches('/');
    let typed = typed.strip_suffix("/api").unwrap_or(typed);
    let full = if typed.contains("://") { typed.to_owned() } else { format!("https://{typed}") };
    let mut url = Url::parse(&full).ok()?;
    let good = matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|h| !h.is_empty()) && url.username().is_empty() && url.password().is_none();
    (url.query(), url.fragment()).eq(&(None, None)).then_some(())?;
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    good.then_some(url)
}

impl Api {
    /// `Err` says what is missing in the settings.
    fn new(payload: &Value) -> Result<Self, String> {
        let settings = &payload["preferences"];
        let (instance, token) = (ui::text(settings, "instance"), ui::text(settings, "token").trim());
        if instance.trim().is_empty() || token.is_empty() {
            return Err("Add the address of your YouTrack server and a permanent token. You make a token in YouTrack under Profile, Account Security, New token, with the scope YouTrack.".into());
        }
        let base = server(instance).ok_or("The server address in the extension settings is not valid. It looks like https://example.youtrack.cloud.")?;
        if !token.chars().all(|c| c.is_ascii_graphic()) {
            return Err("The token in the extension settings has characters that no token has. Copy it again.".into());
        }
        Ok(Self { base, token: token.into() })
    }

    async fn call(&self, method: Method, path: &[&str], query: &[(&str, &str)], body: Option<Value>) -> Result<Value, Fault> {
        let mut url = self.base.clone();
        if let Ok(mut parts) = url.path_segments_mut() {
            parts.pop_if_empty().push("api").extend(path);
        }
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = Request::new(method, url).bearer(&self.token).header("Accept", "application/json").allow_http().limit(24 * 1024 * 1024).timeout(15);
        if let Some(body) = body {
            request = request.body(Body::Json(body));
        }
        let reply = request.send().await.map_err(|reason| Fault(0, reason))?;
        let status = reply.status;
        if reply.ok() {
            // Deleting and commands answer without a text.
            return if reply.body.iter().all(u8::is_ascii_whitespace) { Ok(Value::Null) } else { reply.json().map_err(|reason| Fault(status, reason)) };
        }
        let said = reply.json().ok().map(|e| ui::clean_line(ui::text(&e, "error_description"), 300)).filter(|t| !t.is_empty());
        let reason = reply.success().err().unwrap_or_default();
        Err(Fault(status, said.filter(|_| !matches!(status, 401 | 429 | 500..)).map_or(reason, |said| format!("YouTrack: {said}"))))
    }

    async fn get(&self, path: &[&str], query: &[(&str, &str)]) -> Result<Value, Fault> {
        self.call(Method::GET, path, query, None).await
    }

    fn page(&self, issue: &str) -> String {
        let mut url = self.base.clone();
        if let Ok(mut parts) = url.path_segments_mut() {
            parts.pop_if_empty().extend(["issue", issue]);
        }
        url.into()
    }
}

// ------------------------------------------------------------------ reading what YouTrack sends

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn name(value: &Value) -> String {
    match value {
        Value::String(text) => ui::clean_line(text, 300),
        Value::Number(number) => number.to_string(),
        Value::Array(list) => list.iter().map(name).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Object(_) => ["name", "fullName", "presentation", "login", "text"].iter().map(|key| name(&value[*key])).find(|t| !t.is_empty()).unwrap_or_default(),
        _ => String::new(),
    }
}

fn custom(issue: &Value, wanted: &str) -> String {
    rows(&issue["customFields"]).find(|field| field["name"] == wanted).map_or(String::new(), |field| name(&field["value"]))
}

fn time(value: &Value, format: &str) -> String {
    let time = value.as_i64().filter(|ms| *ms > 0).and_then(DateTime::from_timestamp_millis);
    time.map_or(String::new(), |t| t.with_timezone(&Local).format(format).to_string())
}

/// Only what the list shows, so that a long list stays small.
fn compact(issue: &Value) -> Option<Value> {
    let id = name(&issue["idReadable"]);
    let summary = name(&issue["summary"]);
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "summary": if summary.is_empty() { "Untitled".into() } else { summary }, "project": name(&issue["project"]["id"]),
            "resolved": issue["resolved"].is_i64(), "date": time(&issue["updated"], "%Y-%m-%d"),
            "state": custom(issue, "State"), "priority": custom(issue, "Priority"), "type": custom(issue, "Type"),
        })
    })
}

/// The query with a suggestion put in. YouTrack counts in UTF-16 units.
fn completed(query: &str, suggestion: &Value) -> Option<String> {
    let units: Vec<u16> = query.encode_utf16().collect();
    let place = |key: &str| usize::try_from(suggestion[key].as_u64()?).ok().map(|at| at.min(units.len()));
    let (start, end) = (place("completionStart")?, place("completionEnd")?);
    let option = suggestion["option"].as_str()?;
    let after = units.get(end.max(start)..)?;
    let text = [ui::text(suggestion, "prefix"), option, ui::text(suggestion, "suffix")].concat();
    Some(ui::bounded(&format!("{}{text}{}", String::from_utf16_lossy(&units[..start]), String::from_utf16_lossy(after)), 1000))
}

/// Lets images refer to the attachments of the issue: YouTrack writes only a file name.
fn with_images(text: &str, attachments: &Value, base: &Url) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(start) = rest.find("![") {
        let (before, from) = rest.split_at(start);
        out.push_str(before);
        let found = from.find("](").and_then(|middle| {
            let length = from[middle + 2..].find(')')?;
            let target = &from[middle + 2..middle + 2 + length];
            let file = target.split('{').next().unwrap_or_default().trim().rsplit('/').next().unwrap_or_default();
            let address = rows(attachments).find(|a| a["name"] == file).and_then(|a| base.join(a["url"].as_str()?).ok())?;
            let mut after = &from[middle + 2 + length + 1..];
            // A size such as {width=70%} belongs to the image.
            if let Some(end) = after.strip_prefix('{').and_then(|a| a.find('}')) {
                after = &after[end + 2..];
            }
            Some((format!("![{}]({})", ui::escape_markdown(file), String::from(address).replace(')', "%29")), after))
        });
        match found {
            Some((image, after)) => {
                out.push_str(&image);
                rest = after;
            }
            None => {
                out.push_str("![");
                rest = &from[2..];
            }
        }
    }
    out + rest
}

/// `1w 2d 3h 4m` in this order, each part optional, but at least one.
fn duration(typed: &str) -> Option<String> {
    let (mut units, mut parts) = ("wdhm", vec![]);
    let mut rest = typed.trim();
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit()).filter(|n| (1..=6).contains(n))?;
        let (number, after) = rest.split_at(digits);
        let unit = after.trim_start().chars().next()?;
        units = &units[units.find(unit)? + 1..];
        parts.push(format!("{number}{unit}"));
        rest = after.trim_start()[1..].trim_start();
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The description of a command without the HTML that YouTrack puts around names.
fn untagged(html: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in html.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

fn number(payload: &Value, key: &str, usual: u64, most: u64) -> String {
    let value = &payload["preferences"][key];
    value.as_u64().or_else(|| value.as_str()?.trim().parse().ok()).unwrap_or(usual).clamp(1, most).to_string()
}

// ------------------------------------------------------------------ browsing

fn put(state: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(state) = state.as_object_mut() {
        state.insert(key.into(), value.into());
    }
}

async fn load(api: &Api, payload: &Value, state: &mut Value) {
    let typed = ui::text(state, "query").to_owned();
    let searching = !typed.trim().is_empty();
    let query = if searching { typed.as_str() } else { ui::text(&payload["preferences"], "query") };
    let most = number(payload, "maxIssues", 50, 1000);
    let asked = [("fields", LIST_FIELDS), ("query", query), ("$top", most.as_str())];
    let issues = api.get(&["issues"], &asked);
    let suggestions = async {
        if !searching {
            return Ok(Value::Null);
        }
        let fields = "suggestions(completionStart,completionEnd,description,group,option,prefix,suffix)";
        let body = json!({"query": typed, "caret": typed.encode_utf16().count()});
        api.call(Method::POST, &["search", "assist"], &[("fields", fields)], Some(body)).await
    };
    let (issues, suggestions) = tokio::join!(issues, suggestions);
    let mut error = None;
    let found: Vec<Value> = match issues {
        Ok(list) => rows(&list).filter_map(compact).collect(),
        // A half-typed query is often not valid yet.
        Err(Fault(400, _)) if searching => vec![],
        Err(fault) => {
            error = Some(fault.1);
            vec![]
        }
    };
    let offered: Vec<Value> = match suggestions {
        Ok(list) => rows(&list["suggestions"])
            .filter_map(|s| Some(json!({"query": completed(&typed, s)?, "about": name(&s["description"]), "group": name(&s["group"])})))
            .take(25)
            .collect(),
        Err(fault) => {
            if found.is_empty() {
                error = error.or(Some(fault.1));
            }
            vec![]
        }
    };
    put(state, "issues", found);
    put(state, "offers", offered);
    put(state, "error", error);
    put(state, "shown", kit::PAGE);
}

fn list(state: &mut Value) -> Value {
    let mut view = View::default();
    let common = [view.action("Refresh", "reload", Value::Null), view.action("Open Settings", "settings", Value::Null)];
    let mut sections = vec![];
    let offers: Vec<Value> = rows(&state["offers"]).enumerate().map(|(index, offer)| {
        let query = ui::text(offer, "query");
        let actions = vec![view.action("Apply Search Suggestion", "apply", query), common[0].clone()];
        kit::row(&format!("s{index}"), query, ui::text(offer, "about"), "MagnifyingGlass", &[ui::text(offer, "group")], actions)
    }).collect();
    if !offers.is_empty() {
        sections.push(ui::section("Search Suggestions", offers));
    }
    let total = rows(&state["issues"]).count();
    let shown = state["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(kit::PAGE);
    let issues: Vec<Value> = rows(&state["issues"]).take(shown).map(|issue| {
        let id = ui::text(issue, "id");
        let mut actions = issue_actions(&mut view, issue, true);
        if total > shown {
            actions.push(view.action("Show More Issues", "more", Value::Null));
        }
        actions.extend(common.iter().cloned());
        let icon = if issue["resolved"] == true { "CheckmarkCircle" } else { "Circle" };
        let notes = ["type", "state", "priority", "date"].map(|key| ui::text(issue, key));
        kit::row(id, ui::text(issue, "summary"), id, icon, &notes, actions)
    }).collect();
    if !issues.is_empty() {
        let head = if total > shown { format!("First {shown} of {total} Issues") } else { kit::plural(total, "Issue", "Issues") };
        sections.push(ui::section(&head, issues));
    }
    if sections.is_empty() {
        sections.push(match state["error"].as_str() {
            Some(reason) => kit::nothing("The issues cannot be shown", reason, &common),
            None if ui::text(state, "query").trim().is_empty() => kit::nothing("No issues", "Nothing matches the query in the command's settings.", &common),
            None => kit::nothing("No issues", "Try another YouTrack search, such as #Unresolved or project: DEMO.", &common),
        });
    }
    let mut root = kit::list("Search with a YouTrack query", sections);
    kit::set(&mut root, "searchText", ui::text(state, "query"));
    kit::set(&mut root, "pagination", json!({"hasMore": total > shown, "pageSize": kit::PAGE}));
    put(state, "screen", "list");
    view.finish(state, "YouTrack Issues", root)
}

fn issue_actions(view: &mut View, issue: &Value, in_list: bool) -> Vec<String> {
    let mut actions = vec![];
    if in_list {
        actions.push(view.action("Show Details", "details", issue.clone()));
    }
    actions.push(view.action("Open in Browser", "open", issue.clone()));
    actions.push(view.action("Copy ID", "copy-id", issue.clone()));
    actions.push(view.action("Copy Link", "copy-link", issue.clone()));
    actions.push(view.action("Add Work", "work", issue.clone()));
    actions.push(view.action("Apply Command", "command", issue.clone()));
    actions.push(view.action("Show Last Comment", "comment", issue.clone()));
    actions.push(view.action("Delete Issue", "delete", issue.clone()));
    actions
}

async fn details(api: &Api, issue: &Value, state: &mut Value) -> CoreResult {
    let id = ui::text(issue, "id");
    let data = api.get(&["issues", id], &[("fields", ISSUE_FIELDS)]).await?;
    let title = ui::escape_markdown(&name(&data["summary"]));
    let text = with_images(&ui::bounded(ui::text(&data, "description"), 200_000), &data["attachments"], &api.base);
    let text = if text.trim().is_empty() { "*No description*" } else { &text };
    let mut view = View::default();
    let actions = issue_actions(&mut view, issue, false);
    let when = |key: &str| time(&data[key], "%Y-%m-%d %H:%M");
    let fields: Vec<(String, String)> = rows(&data["customFields"]).take(60).map(|f| (name(&f["name"]), name(&f["value"]))).collect();
    let mut facts = vec![("ID", id.to_owned()), ("Project", name(&data["project"]))];
    facts.extend(fields.iter().map(|(title, value)| (title.as_str(), value.clone())));
    facts.extend([
        ("Tags", name(&data["tags"])),
        ("Reporter", name(&data["reporter"])),
        ("Updated by", name(&data["updater"])),
        ("Created", when("created")),
        ("Updated", when("updated")),
        ("Resolved", when("resolved")),
    ]);
    let mut root = kit::with_facts(kit::detail(&format!("## {title}\n\n{text}"), &actions), &facts);
    kit::back(&mut view, &mut root);
    put(state, "screen", "details");
    Ok(view.finish(state, id, root))
}

async fn last_comment(api: &Api, issue: &Value, state: &mut Value) -> CoreResult {
    let id = ui::text(issue, "id");
    let mut last: Option<Value> = None;
    // The server gives a limited number at once, oldest first.
    for page in 0..50 {
        let skip = (page * 100).to_string();
        let asked = [("fields", "id,text,created,deleted,author(fullName,login),attachments(name,url)"), ("$top", "100"), ("$skip", skip.as_str())];
        let list = api.get(&["issues", id, "comments"], &asked).await?;
        last = rows(&list).filter(|c| c["deleted"] != true).last().cloned().or(last);
        if rows(&list).count() < 100 {
            break;
        }
    }
    let Some(comment) = last else { return Ok(ui::toast("This issue has no comments", "", false)) };
    let link = format!("{}#focus=Comments-{}.0-0", api.page(id), name(&comment["id"]));
    let text = with_images(&ui::bounded(ui::text(&comment, "text"), 200_000), &comment["attachments"], &api.base);
    let mut view = View::default();
    let actions = view.link_actions("Open in Browser", "Copy Link", &link);
    let facts = [("Issue", id.to_owned()), ("Author", name(&comment["author"])), ("Written", time(&comment["created"], "%Y-%m-%d %H:%M"))];
    let mut root = kit::with_facts(kit::detail(&text, &actions), &facts);
    kit::back(&mut view, &mut root);
    put(state, "screen", "comment");
    Ok(view.finish(state, "Last Comment", root))
}

fn about(issue: &Value) -> Value {
    kit::note(&format!("{} · {}", ui::text(issue, "id"), ui::text(issue, "summary")))
}

async fn work_form(api: &Api, issue: &Value, state: &mut Value) -> CoreResult {
    let project = ui::text(issue, "project");
    let path = ["admin", "projects", project, "timeTrackingSettings", "workItemTypes"];
    // Work can be added without a type when the user may not read them.
    let kinds = if project.is_empty() { Value::Null } else { api.get(&path, &[("fields", "id,name")]).await.unwrap_or_default() };
    let mut options = vec![(String::new(), "No type".to_owned())];
    options.extend(rows(&kinds).map(|k| (name(&k["id"]), name(&k["name"]))).filter(|(id, _)| !id.is_empty()));
    let mut view = View::default();
    let submit = view.submit("Add Work", "add-work", issue.clone());
    let today = Local::now().format("%Y-%m-%d").to_string();
    let mut spent = kit::field("Form.TextField", "time", "Spent time", "", "1h 15m");
    kit::set(&mut spent, "required", true);
    let mut root = kit::form(
        vec![
            about(issue),
            kit::field("Form.DatePicker", "date", "Date", &today, "YYYY-MM-DD"),
            spent,
            kit::choice("workTypeId", "Type of work", "", &options),
            kit::field("Form.TextArea", "comment", "Comment", "", ""),
        ],
        &[submit],
    );
    kit::back(&mut view, &mut root);
    put(state, "screen", "work");
    Ok(view.finish(state, "Add Work", root))
}

async fn add_work(api: &Api, issue: &Value, form: &Value) -> Result<(), String> {
    let spent = duration(ui::text(form, "time")).ok_or("Type the time like 1w 2d 3h 15m; any part can be left out.")?;
    let day = ui::text(form, "date").trim();
    let day = NaiveDate::parse_from_str(day.get(..10).unwrap_or(day), "%Y-%m-%d").map_err(|_| "Type the date like 2026-01-31.")?;
    let midnight = day.and_hms_opt(0, 0, 0).ok_or("This date is not possible")?.and_utc().timestamp_millis();
    let mut body = json!({"duration": {"presentation": spent}, "date": midnight, "text": ui::text(form, "comment")});
    let kind = ui::text(form, "workTypeId");
    if let Some(body) = body.as_object_mut().filter(|_| !kind.is_empty()) {
        body.insert("type".into(), json!({"id": kind}));
    }
    api.call(Method::POST, &["issues", ui::text(issue, "id"), "timeTracking", "workItems"], &[("fields", "id")], Some(body)).await?;
    Ok(())
}

/// The form for a command. `form` holds what was typed, `preview` what the command would do.
fn command_form(issue: &Value, form: &Value, preview: Option<Result<String, String>>, state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [view.submit("Apply Command", "apply-command", issue.clone()), view.submit("Check Command", "check-command", issue.clone())];
    let mut command = kit::field("Form.TextField", "command", "Command", ui::text(form, "command"), "for me State In Progress");
    kit::set(&mut command, "required", true);
    let text = match preview {
        Some(Ok(text)) => format!("The command will do this:\n{text}"),
        Some(Err(reason)) => {
            kit::set(&mut command, "error", reason.as_str());
            "YouTrack does not understand the command.".into()
        }
        None => "Check Command shows what a command does without running it.".into(),
    };
    let fields = vec![
        about(issue),
        command,
        kit::note(&text),
        kit::field("Form.TextArea", "comment", "Comment", ui::text(form, "comment"), ""),
        kit::checkbox("silent", "Do not notify watchers", form["silent"] != false),
    ];
    let mut root = kit::form(fields, &actions);
    kit::back(&mut view, &mut root);
    put(state, "screen", "command");
    view.finish(state, "Apply Command", root)
}

fn typed_command(form: &Value) -> Result<&str, String> {
    Some(ui::text(form, "command").trim()).filter(|c| !c.is_empty()).ok_or_else(|| "Type a command first.".into())
}

async fn check_command(api: &Api, issue: &Value, form: &Value) -> Result<Result<String, String>, String> {
    let body = json!({"issues": [{"idReadable": issue["id"]}], "query": typed_command(form)?});
    let reply = api.call(Method::POST, &["commands", "assist"], &[("fields", "commands(error,description)")], Some(body)).await?;
    let lines = |bad: bool| rows(&reply["commands"]).filter(|c| (c["error"] == true) == bad).map(|c| ui::clean_line(&untagged(ui::text(c, "description")), 400)).filter(|t| !t.is_empty()).collect::<Vec<_>>();
    let wrong = lines(true);
    if rows(&reply["commands"]).any(|c| c["error"] == true) {
        return Ok(Err(if wrong.is_empty() { "The command has an error".into() } else { wrong.join("; ") }));
    }
    let good = lines(false);
    Ok(if good.is_empty() { Err("YouTrack knows no such command".into()) } else { Ok(good.join("\n")) })
}

// ------------------------------------------------------------------ creating

async fn create_form(api: &Api, payload: &Value, state: &mut Value) -> CoreResult {
    let settings = &payload["preferences"];
    let (most_tags, most) = (number(payload, "maxTags", 25, 1000), number(payload, "maxProjects", 10, 1000));
    let tag_query = [("fields", "id,name"), ("$top", most_tags.as_str())];
    let tags = api.get(&["tags"], &tag_query);
    let fields = "id,name,shortName";
    let projects = async {
        if ui::text(settings, "mode") != "favorite" {
            return Ok((api.get(&["admin", "projects"], &[("fields", fields), ("$top", most.as_str())]).await?, vec![]));
        }
        let (mut found, mut missing) = (vec![], vec![]);
        for id in ui::text(settings, "favorite").split(',').map(str::trim).filter(|id| !id.is_empty()).take(50) {
            match api.get(&["admin", "projects", id], &[("fields", fields)]).await {
                Ok(project) => found.push(project),
                Err(Fault(404 | 400 | 403, _)) => missing.push(ui::clean_line(id, 60)),
                Err(fault) => return Err(fault),
            }
        }
        Ok((Value::Array(found), missing))
    };
    let (tags, projects) = tokio::join!(tags, projects);
    let (tags, (projects, missing)) = (tags?, projects?);
    let options = |list: &Value, short: bool| -> Vec<(String, String)> {
        let title = |v: &Value| if short { format!("{} ({})", name(&v["name"]), name(&v["shortName"])) } else { name(&v["name"]) };
        rows(list).map(|v| (name(&v["id"]), title(v))).filter(|(id, _)| !id.is_empty()).collect()
    };
    let projects = options(&projects, true);
    if projects.is_empty() {
        return Err(match (ui::text(settings, "mode"), missing.is_empty()) {
            ("favorite", true) => "List your favorite project IDs in the command's settings, separated by commas.".into(),
            ("favorite", _) => format!("YouTrack has no projects {}. Check the favorite project IDs in the command's settings.", missing.join(", ")),
            _ => "Your account sees no projects.".into(),
        });
    }
    let mut tags = options(&tags, false);
    tags.retain(|(_, name)| name != "Star");
    let mut view = View::default();
    let submit = view.submit("Create Issue", "create", json!(tags));
    let first = projects.first().map_or(String::new(), |(id, _)| id.clone());
    let mut summary = kit::field("Form.TextField", "summary", "Summary", "", "What is it about?");
    kit::set(&mut summary, "required", true);
    let mut fields = vec![
        kit::choice("projectId", "Project", &first, &projects),
        summary,
        kit::field("Form.TextArea", "description", "Description", "", "Markdown works here"),
    ];
    if !tags.is_empty() {
        let items = tags.iter().map(|(id, name)| ui::node("Form.TagPicker.Item", json!({"value": id, "title": name}), vec![])).collect();
        fields.push(ui::node("Form.TagPicker", json!({"id": "tags", "title": "Tags", "defaultValue": []}), items));
    }
    if !missing.is_empty() {
        fields.push(kit::note(&format!("Not found: {}. Check the favorite project IDs in the command's settings.", missing.join(", "))));
    }
    put(state, "screen", "create");
    Ok(view.finish(state, "Create Issue", kit::form(fields, &[submit])))
}

async fn create(api: &Api, payload: &Value, tags: &Value, state: &mut Value) -> CoreResult {
    let form = &payload["formValues"];
    let (project, summary) = (ui::text(form, "projectId"), ui::text(form, "summary").trim());
    if project.is_empty() || summary.is_empty() {
        return Err("Choose a project and type a summary.".into());
    }
    let chosen: Vec<Value> = rows(tags).filter(|tag| rows(&form["tags"]).any(|id| *id == tag[0])).map(|tag| json!({"id": tag[0], "name": tag[1]})).collect();
    let body = json!({"summary": summary, "description": ui::text(form, "description"), "project": {"id": project}, "tags": chosen});
    let made = api.call(Method::POST, &["issues"], &[("fields", "idReadable,summary")], Some(body)).await?;
    let id = name(&made["idReadable"]);
    if id.is_empty() {
        return Err("YouTrack did not say which issue it made. Look for it in the browser before you try again.".into());
    }
    let link = api.page(&id);
    let copied = if ui::text(&payload["preferences"], "linkAs") == "text" { link.clone() } else { format!("[{id}]({link})") };
    let mut view = View::default();
    let actions = [
        view.action("Open in Browser", "open-link", link.as_str()),
        view.action("Copy Link", "copy", copied),
        view.action("Copy ID", "copy", id.as_str()),
        view.action("Create Another Issue", "reload", Value::Null),
    ];
    let root = kit::detail(&format!("# {} is created\n\n{}", ui::escape_markdown(&id), ui::escape_markdown(summary)), &actions);
    put(state, "screen", "created");
    let reply = view.finish(state, "Issue Created", root);
    Ok(kit::with_notice(reply, &format!("{id} is created"), true))
}

/// A page that says what is wrong, with a way to try again.
fn trouble(command: &str, reason: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [view.action("Try Again", "reload", Value::Null), view.action("Open Settings", "settings", Value::Null)];
    if command == "browse" {
        put(state, "screen", "trouble");
        let root = kit::list("Search with a YouTrack query", vec![kit::nothing("YouTrack is not ready", reason, &actions)]);
        return view.finish(state, "YouTrack Issues", root);
    }
    let root = kit::detail(&format!("# YouTrack is not ready\n\n{}", ui::escape_markdown(reason)), &actions);
    view.finish(state, "Create Issue", root)
}

async fn open(command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let api = match Api::new(payload) {
        Ok(api) => api,
        Err(reason) => return Ok(trouble(command, &reason, state)),
    };
    if command == "create" {
        return Ok(match create_form(&api, payload, state).await {
            Ok(form) => form,
            Err(reason) => trouble(command, &reason, state),
        });
    }
    load(&api, payload, state).await;
    Ok(list(state))
}

async fn act(ctx: &ExtensionContext, command: &str, verb: &str, data: Value, payload: &Value, state: &mut Value) -> CoreResult {
    let text = data.as_str().unwrap_or_default();
    match verb {
        "settings" => return kit::open_settings(ctx).await,
        "reload" => return open(command, payload, state).await,
        "back" => return Ok(list(state)),
        "open-link" => return ui::open_url(ctx, text).await,
        "copy" => return ui::copy_text(ctx, text, "Copied").await,
        "open" if data.is_string() => return ui::open_url(ctx, text).await,
        "more" => {
            let shown = state["shown"].as_u64().unwrap_or(0).saturating_add(kit::PAGE as u64);
            put(state, "shown", shown);
            return Ok(list(state));
        }
        "apply" => {
            put(state, "query", text);
            return open(command, payload, state).await;
        }
        _ => {}
    }
    let api = Api::new(payload)?;
    let (id, form) = (ui::text(&data, "id"), &payload["formValues"]);
    match verb {
        "open" => ui::open_url(ctx, &api.page(id)).await,
        "copy-link" => ui::copy_text(ctx, &api.page(id), "Link copied").await,
        "copy-id" => ui::copy_text(ctx, id, "ID copied").await,
        "details" => details(&api, &data, state).await,
        "comment" => last_comment(&api, &data, state).await,
        "work" => work_form(&api, &data, state).await,
        "command" => Ok(command_form(&data, &json!({}), None, state)),
        "check-command" => {
            let preview = check_command(&api, &data, form).await?;
            Ok(command_form(&data, form, Some(preview), state))
        }
        "add-work" => {
            add_work(&api, &data, form).await?;
            Ok(kit::with_notice(list(state), &format!("Work is added to {id}"), true))
        }
        "apply-command" => {
            let body = json!({
                "issues": [{"idReadable": id}], "query": typed_command(form)?, "comment": ui::text(form, "comment"), "silent": form["silent"] != false,
            });
            api.call(Method::POST, &["commands"], &[], Some(body)).await?;
            load(&api, payload, state).await;
            Ok(kit::with_notice(list(state), &format!("The command is applied to {id}"), true))
        }
        "delete" => {
            let title = format!("Delete {id}?");
            if !kit::confirm(ctx, &title, &format!("YouTrack removes \"{}\" with its comments for everyone.", ui::text(&data, "summary")), "Delete").await? {
                return Ok(sdk::unchanged());
            }
            api.call(Method::DELETE, &["issues", id], &[], None).await?;
            let left: Vec<Value> = rows(&state["issues"]).filter(|issue| issue["id"] != id).cloned().collect();
            put(state, "issues", left);
            Ok(kit::with_notice(list(state), &format!("{id} is deleted"), true))
        }
        "create" => create(&api, payload, &data, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({});
            open(command, payload, state).await
        }
        "extension:search-text-changed" if state["screen"] == "list" => {
            let query = ui::bounded(ui::text(payload, "searchText"), 1000);
            // The app reports the text that a suggestion has just put there.
            if query == ui::text(state, "query") && state["error"].is_null() {
                return Ok(sdk::unchanged());
            }
            put(state, "query", query);
            tokio::time::sleep(Duration::from_millis(250)).await;
            open(command, payload, state).await
        }
        "extension:load-more" if state["screen"] == "list" => act(ctx, command, "more", Value::Null, payload, state).await,
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, command, &verb, data, payload, state).await,
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_addresses_are_cleaned() {
        for (typed, base) in [
            ("https://a.youtrack.cloud/", "https://a.youtrack.cloud/"),
            (" https://a.org/youtrack/api/ ", "https://a.org/youtrack"),
            ("a.youtrack.cloud", "https://a.youtrack.cloud/"),
            ("http://localhost:8080", "http://localhost:8080/"),
        ] {
            assert_eq!(server(typed).map(String::from).as_deref(), Some(base), "{typed}");
        }
        for wrong in ["", "ftp://x.y", "https://u:p@x.y", "https://", "https://x.y/?a=b"] {
            assert!(server(wrong).is_none(), "{wrong}");
        }
        let api = Api { base: server("https://a.org/youtrack").unwrap(), token: "t".into() };
        assert_eq!(api.page("DEMO-1"), "https://a.org/youtrack/issue/DEMO-1");
    }

    #[test]
    fn durations_follow_the_order_of_units() {
        assert_eq!(duration(" 1w 2 d3h  15m ").as_deref(), Some("1w 2d 3h 15m"));
        assert_eq!(duration("15m").as_deref(), Some("15m"));
        for wrong in ["", " ", "15", "h", "1m 2h", "1h 1h", "-1h", "1ч", "1h x", "9999999h", "1.5h"] {
            assert_eq!(duration(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn suggestions_count_in_utf16() {
        let offer = |start: u64, end: u64| json!({"completionStart": start, "completionEnd": end, "option": "State", "prefix": "", "suffix": ": "});
        assert_eq!(completed("🚀 St", &offer(3, 5)).as_deref(), Some("🚀 State: "));
        assert_eq!(completed("for", &offer(90, 99)).as_deref(), Some("forState: "));
        assert_eq!(completed("abc", &offer(2, 1)).as_deref(), Some("abState: c"));
        assert_eq!(completed("abc", &json!({"option": "x"})), None);
    }

    #[test]
    fn attachments_become_images() {
        let files = json!([{"name": "схема 1.png", "url": "/api/files/1?sign=a"}, {"name": "b.png", "url": null}]);
        let base = server("https://a.org/youtrack").unwrap();
        assert_eq!(with_images("x ![](схема 1.png){width=70%} y", &files, &base), "x ![схема 1\\.png](https://a.org/api/files/1?sign=a) y");
        for same in ["![a](b.png)", "![a](https://x.y/z.png)", "![", "![]", "![a](", "нет 🚀"] {
            assert_eq!(with_images(same, &files, &base), same);
        }
    }

    #[test]
    fn values_of_every_kind_are_read() {
        let issue = json!({"idReadable": "A-1", "customFields": [{"name": "State", "value": {"name": "Open"}}, {"name": "Priority", "value": null}, {"name": "Type", "value": [{"name": "Bug"}, {"name": "UI"}]}]});
        let row = compact(&issue).unwrap();
        assert_eq!((&row["state"], &row["priority"], &row["type"], &row["summary"]), (&json!("Open"), &json!(""), &json!("Bug, UI"), &json!("Untitled")));
        assert!(compact(&json!({"summary": "x"})).is_none() && compact(&json!(7)).is_none());
        assert_eq!(untagged("<b>State</b>: a &lt; b"), "State: a < b");
        assert_eq!(time(&json!(i64::MAX), "%Y"), "");
    }
}
