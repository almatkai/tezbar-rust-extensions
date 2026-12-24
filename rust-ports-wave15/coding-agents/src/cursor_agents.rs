//! Grok Build Agents: starts, lists and follows up on Cursor's cloud background agents.
use crate::{
    kit::{self, Panel, Place},
    stream,
    tray::Menu,
};
use base64::Engine;
use chrono::{DateTime, Local, NaiveDate};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use url::Url;

pub const MENU: &str = "menu-bar";
const ROOT: &str = "https://api.cursor.com/v0";
const DASHBOARD: &str = "https://cursor.com/agents";
const PAGE: usize = 20;
const MAX_AGENTS: usize = 200;
const MAX_IMAGES: usize = 5;
const MAX_IMAGE_BYTES: u64 = 15 * 1024 * 1024;
const MAX_PROMPT: usize = 100_000;

enum Problem {
    Key,
    Other(String),
}

impl From<Problem> for String {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Key => "Cursor rejected the API key. Check it in the extension settings.".into(),
            Problem::Other(text) => text,
        }
    }
}

async fn call(key: &str, method: Method, path: &str, body: Option<Value>) -> Result<Value, Problem> {
    let mut request = web::Request::new(method, format!("{ROOT}{path}")).bearer(key).timeout(if body.is_some() { 60 } else { 15 });
    if let Some(body) = body {
        request = request.body(web::Body::Json(body));
    }
    let reply = request.send().await.map_err(Problem::Other)?;
    if matches!(reply.status, 401 | 403) {
        return Err(Problem::Key);
    }
    if !reply.ok() {
        let answer = reply.json().unwrap_or_default();
        let mut said = vec![stream::said(&answer)];
        said.extend(kit::list(&answer["details"]).iter().map(|d| ui::text(d, "message")));
        said.retain(|text| !text.is_empty());
        let said = ui::clean_line(&said.join(": "), 400).replace(key, "[key]");
        return Err(Problem::Other(match reply.status {
            404 if said.is_empty() => "This agent no longer exists".into(),
            400..=428 if !said.is_empty() => format!("Cursor refused the request: {said}"),
            _ => reply.success().err().unwrap_or_default(),
        }));
    }
    if reply.body.is_empty() {
        return Ok(json!({}));
    }
    reply.json().map_err(Problem::Other)
}

fn no_key(state: &mut Value) -> Value {
    kit::setup(state, "Add your API key", "Create a key on cursor.com under Dashboard, Integrations, and paste it into the extension settings.")
}

fn troubled(state: &mut Value, problem: Problem) -> Value {
    match problem {
        Problem::Key => kit::setup(state, "The API key was rejected", "Check the key in the extension settings. Cursor may have revoked it."),
        Problem::Other(text) => kit::trouble(state, "Cursor could not be read", &text),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = kit::preference(payload, "apiKey");
    let launch = command == "launch-agent";
    match op {
        "extension:run-command" | "extension:invoke-action" if key.is_empty() => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match kit::common(ctx, &verb, &data).await {
                Some(done) if op == "extension:invoke-action" => done,
                _ => Ok(no_key(state)),
            }
        }
        "extension:run-command" if launch => launch_view(ctx, &key, state).await,
        "extension:run-command" => {
            mark_seen(ctx).await;
            load(&key, state).await
        }
        "extension:load-more" if !launch && state["screen"] == "list" => more(&key, state).await,
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = kit::common(ctx, &verb, &data).await {
                return done;
            }
            if launch {
                launch_action(ctx, &key, &verb, payload, state).await
            } else {
                list_action(ctx, &key, &verb, &data, payload, state).await
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

// The list of agents.

/// Agent ids go into addresses.
fn safe_id(id: &str) -> bool {
    (1..=100).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// Keeps what the screens need, so the saved state stays small.
fn trimmed(agent: &Value) -> Option<Value> {
    let id = ui::text(agent, "id");
    let name = ui::clean_line(ui::text(agent, "name"), 200);
    let target = &agent["target"];
    safe_id(id).then(|| {
        json!({
            "id": id,
            "name": if name.is_empty() { "New Background Agent" } else { &name },
            "status": ui::text(agent, "status"),
            "summary": kit::clip(ui::text(agent, "summary"), 3000),
            "at": agent["createdAt"],
            "repository": ui::clean_line(ui::text(&agent["source"], "repository"), 300),
            "ref": ui::clean_line(ui::text(&agent["source"], "ref"), 200),
            "branch": ui::clean_line(ui::text(target, "branchName"), 200),
            "url": web::safe_link(ui::text(target, "url")).unwrap_or_else(|| format!("{DASHBOARD}?id={id}")),
            "pr": web::safe_link(ui::text(target, "prUrl")),
        })
    })
}

async fn page(key: &str, cursor: &str, limit: usize) -> Result<(Vec<Value>, String), Problem> {
    let mut path = format!("/agents?limit={limit}");
    if !cursor.is_empty() {
        path.push_str(&format!("&cursor={}", sdk::encode_component(cursor)));
    }
    let answer = call(key, Method::GET, &path, None).await?;
    let agents = answer["agents"].as_array().ok_or_else(|| Problem::Other("Cursor sent a list Tezbar could not read".into()))?;
    Ok((agents.iter().filter_map(trimmed).collect(), ui::text(&answer, "nextCursor").to_owned()))
}

async fn load(key: &str, state: &mut Value) -> CoreResult {
    match page(key, "", PAGE).await {
        Ok((agents, cursor)) => {
            state["agents"] = json!(agents);
            state["cursor"] = json!(cursor);
            Ok(list(state))
        }
        Err(problem) => Ok(troubled(state, problem)),
    }
}

async fn more(key: &str, state: &mut Value) -> CoreResult {
    let cursor = ui::text(state, "cursor").to_owned();
    if cursor.is_empty() {
        return Ok(sdk::unchanged());
    }
    let (found, next) = page(key, &cursor, PAGE).await?;
    let mut agents = kit::list(&state["agents"]).to_vec();
    // An agent started meanwhile moves the pages, so the same one can come twice.
    let fresh: Vec<Value> = found.into_iter().filter(|a| !agents.iter().any(|old| old["id"] == a["id"])).collect();
    agents.extend(fresh);
    let full = agents.len() >= MAX_AGENTS;
    agents.truncate(MAX_AGENTS);
    state["agents"] = json!(agents);
    state["cursor"] = json!(if full || next == cursor { "" } else { &next });
    Ok(list(state))
}

fn created(agent: &Value) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(agent["at"].as_str()?).ok().map(|t| t.with_timezone(&Local))
}

fn group(day: Option<NaiveDate>, today: NaiveDate) -> &'static str {
    match day.map(|day| (today - day).num_days()) {
        Some(..=0) => "Today",
        Some(1) => "Yesterday",
        Some(2..=7) => "This Week",
        Some(8..=30) => "This Month",
        _ => "Older",
    }
}

const GROUPS: [&str; 5] = ["Today", "Yesterday", "This Week", "This Month", "Older"];

fn status(agent: &Value) -> (&'static str, &'static str, &'static str) {
    match ui::text(agent, "status") {
        "RUNNING" => ("Running", "CircleEllipsis", "blue"),
        "CREATING" => ("Starting", "CircleEllipsis", "yellow"),
        "FINISHED" => ("Finished", "CheckCircle", "green"),
        "ERROR" => ("Failed", "XMarkCircle", "red"),
        "EXPIRED" => ("Expired", "CircleDisabled", "secondaryText"),
        _ => ("Unknown", "CircleDisabled", "secondaryText"),
    }
}

/// `owner/name` of a repository address.
fn short(repository: &str) -> String {
    let path = repository.trim_start_matches("https://").trim_start_matches("http://");
    path.split_once('/').map_or(path, |(_, rest)| rest).trim_end_matches('/').to_owned()
}

/// `(owner/name, number)` of a GitHub pull request.
fn pull_request(address: &str) -> Option<(String, String)> {
    let url = Url::parse(address).ok()?;
    let parts: Vec<&str> = url.path_segments()?.collect();
    match (url.host_str()?, parts.as_slice()) {
        ("github.com", [owner, name, "pull", number, ..]) if !number.is_empty() => Some((format!("{owner}/{name}"), (*number).to_owned())),
        _ => None,
    }
}

fn list(state: &mut Value) -> Value {
    state["screen"] = json!("list");
    let agents = kit::list(&state["agents"]).to_vec();
    let details = state["details"] == true;
    let today = Local::now().date_naive();
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let settings = view.act("Open Settings", "settings", Value::Null);
    let launch = view.act("Launch New Agent", "launch", Value::Null);
    let toggle = view.act(if details { "Hide Details" } else { "Show Details" }, "details", !details);
    let mut groups: [Vec<Value>; 5] = Default::default();
    for agent in &agents {
        let id = ui::text(agent, "id");
        let mut actions = vec![view.act("Open in Browser", "open", agent["url"].clone())];
        actions.push(view.act("Open in Cursor", "app", id));
        let pr = agent["pr"].as_str();
        if let Some(pr) = pr {
            actions.push(view.act("Open Pull Request", "open", pr));
        }
        actions.push(view.act("Show Conversation", "conversation", id));
        actions.push(view.act("Send Follow-Up", "follow", id));
        actions.push(toggle.clone());
        actions.push(view.act("Copy Address", "copy", agent["url"].clone()));
        if let Some(pr) = pr {
            actions.push(view.act("Copy Pull Request Address", "copy", pr));
        }
        actions.push(view.act("Copy Agent ID", "copy", id));
        actions.push(launch.clone());
        actions.push(refresh.clone());
        actions.push(settings.clone());
        actions.push(view.danger("Delete Agent", "delete", id));
        let (word, icon, tint) = status(agent);
        let repository = short(ui::text(agent, "repository"));
        let mut row = ui::list_item(id, ui::text(agent, "name"), if details { "" } else { &repository }, None, actions);
        row["props"]["icon"] = json!({"source": icon, "tintColor": tint});
        row["props"]["keywords"] = json!([repository, word]);
        let mut accessories = vec![];
        if let Some((_, number)) = pr.and_then(pull_request) {
            accessories.push(json!({"text": format!("PR {number}")}));
        }
        if !details {
            accessories.push(json!({"tag": {"value": word, "color": tint}}));
            if let Some(at) = created(agent) {
                accessories.push(json!({"text": kit::ago(at.timestamp_millis(), kit::now_ms())}));
            }
        }
        row["props"]["accessories"] = json!(accessories);
        if details {
            row["children"] = json!([about(agent, &repository)]);
        }
        let name = group(created(agent).map(|t| t.date_naive()), today);
        if let Some(at) = GROUPS.iter().position(|g| *g == name) {
            groups[at].push(row);
        }
    }
    let mut rows: Vec<Value> = GROUPS.iter().zip(groups).filter(|(_, rows)| !rows.is_empty()).map(|(name, rows)| ui::section(name, rows)).collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No agents yet", "Launch one to let it work on a GitHub repository.", &[launch, refresh, settings]));
    }
    let props = json!({
        "searchBarPlaceholder": "Search agents", "isShowingDetail": details && !agents.is_empty(),
        "pagination": {"hasMore": !ui::text(state, "cursor").is_empty()},
    });
    view.finish(state, "Agents", ui::node("List", props, rows))
}

fn about(agent: &Value, repository: &str) -> Value {
    let place = Place::List;
    let (word, _, tint) = status(agent);
    let mut lines = vec![place.tags("Status", &[(word.to_owned(), tint)]), place.label("Repository", repository)];
    for (title, key) in [("From", "ref"), ("Branch", "branch")] {
        if !ui::text(agent, key).is_empty() {
            lines.push(place.label(title, ui::text(agent, key)));
        }
    }
    if let Some(pr) = agent["pr"].as_str() {
        let text = pull_request(pr).map_or("Open".to_owned(), |(name, number)| format!("{name} #{number}"));
        lines.push(place.link("Pull Request", &text, pr));
    }
    if let Some(at) = created(agent) {
        lines.push(place.label("Created", &at.format("%b %-d, %Y, %H:%M").to_string()));
    }
    lines.push(place.label("Agent ID", ui::text(agent, "id")));
    let summary = ui::text(agent, "summary").trim();
    kit::beside(&if summary.is_empty() { "No summary yet.".to_owned() } else { stream::answer_markdown(summary) }, lines)
}

fn agent_name(state: &Value, id: &str) -> String {
    let agent = kit::list(&state["agents"]).iter().find(|a| a["id"] == id);
    agent.map_or("this agent".into(), |a| ui::text(a, "name").to_owned())
}

async fn list_action(ctx: &ExtensionContext, key: &str, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let id = data.as_str().unwrap_or_default().to_owned();
    match verb {
        "app" if safe_id(&id) => {
            let target = format!("cursor://anysphere.cursor-deeplink/background-agent?bcId={id}");
            ui::checked(ctx.host("host.shell.open", json!({"target": target})).await?, "Tezbar could not open Cursor")?;
            Ok(sdk::unchanged())
        }
        "launch" => {
            ctx.host("host.window.launchCommand", json!({"commandName": "launch-agent"})).await?;
            Ok(sdk::unchanged())
        }
        "details" => {
            state["details"] = data.clone();
            Ok(list(state))
        }
        "conversation" if safe_id(&id) => {
            let answer = call(key, Method::GET, &format!("/agents/{id}/conversation"), None).await?;
            Ok(conversation(state, &id, &answer))
        }
        "follow" if safe_id(&id) => Ok(follow_form(state, &id)),
        "follow-send" if safe_id(&id) => {
            let number = state["form"].clone();
            let text = kit::field(payload, &format!("prompt-{number}")).trim().to_owned();
            if text.is_empty() {
                return Err("Type what the agent should do next".into());
            }
            let prompt = prompt(&text, &payload["formValues"][format!("images-{number}").as_str()]).await?;
            let title = format!("Send this to \"{}\"?", agent_name(state, &id));
            if !kit::confirm(ctx, &title, "The agent continues its work in your repository, which uses your Cursor plan.", "Send").await? {
                return Ok(sdk::unchanged());
            }
            call(key, Method::POST, &format!("/agents/{id}/followup"), Some(json!({"prompt": prompt}))).await?;
            Ok(kit::with_notice(load(key, state).await?, "Follow-up sent", true))
        }
        "delete" if safe_id(&id) => {
            let title = format!("Delete \"{}\"?", agent_name(state, &id));
            if !kit::confirm(ctx, &title, "Cursor deletes the agent and its conversation for good. Branches and pull requests stay.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            call(key, Method::DELETE, &format!("/agents/{id}"), None).await?;
            if let Some(agents) = state["agents"].as_array_mut() {
                agents.retain(|a| a["id"] != id.as_str());
            }
            Ok(kit::with_notice(list(state), "Agent deleted", true))
        }
        "back" => Ok(list(state)),
        _ => load(key, state).await,
    }
}

fn conversation(state: &mut Value, id: &str, answer: &Value) -> Value {
    state["screen"] = json!("conversation");
    let messages = kit::list(&answer["messages"]);
    let skipped = messages.len().saturating_sub(100);
    let mut parts = vec![];
    if skipped > 0 {
        parts.push(format!("*{skipped} earlier messages are not shown.*"));
    }
    let mut last = "";
    for message in messages.iter().skip(skipped) {
        let text = ui::text(message, "text").trim();
        if text.is_empty() {
            continue;
        }
        let who = if message["type"] == "user_message" { "You" } else { "Agent" };
        if who != last {
            parts.push(format!("### {who}"));
            last = who;
        }
        parts.push(stream::answer_markdown(&kit::clip(text, 12_000)));
    }
    if parts.is_empty() {
        parts.push("This conversation has no messages yet.".into());
    }
    let mut view = View::default();
    let url = kit::list(&state["agents"]).iter().find(|a| a["id"] == id).map(|a| a["url"].clone()).unwrap_or(json!(DASHBOARD));
    let actions = vec![
        view.act("Send Follow-Up", "follow", id),
        view.act("Refresh", "conversation", id),
        view.act("Open in Browser", "open", url),
    ];
    let title = agent_name(state, id);
    let props = json!({
        "markdown": format!("# {}\n\n{}", ui::escape_markdown(&title), parts.join("\n\n")),
        "actionIds": actions, "backActionId": view.hook("back", Value::Null),
    });
    view.finish(state, "Conversation", ui::node("Detail", props, vec![]))
}

fn next_form(state: &mut Value) -> u64 {
    let number = state["form"].as_u64().unwrap_or(0) + 1;
    state["form"] = json!(number);
    number
}

fn images_field(number: u64) -> Value {
    let info = "Up to five PNG or JPEG pictures";
    ui::node("Form.FilePicker", json!({"id": format!("images-{number}"), "title": "Images", "info": info, "allowMultipleSelection": true}), vec![])
}

fn follow_form(state: &mut Value, id: &str) -> Value {
    state["screen"] = json!("follow");
    let number = next_form(state);
    let mut view = View::default();
    let send = view.send("Send Follow-Up", "follow-send", id);
    let fields = vec![
        ui::node("Form.Description", json!({"title": "Agent", "text": agent_name(state, id)}), vec![]),
        ui::node("Form.TextArea", json!({"id": format!("prompt-{number}"), "title": "Message", "placeholder": "What should the agent do next?"}), vec![]),
        images_field(number),
    ];
    let props = json!({"navigationTitle": "Follow-Up", "actionIds": [send], "backActionId": view.hook("back", Value::Null)});
    view.finish(state, "Follow-Up", ui::node("Form", props, fields))
}

// Pictures.

/// Width and height from the first bytes of a PNG or JPEG file.
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let big = |at: usize, count: usize| bytes.get(at..at + count).map(|b| b.iter().fold(0u32, |sum, b| (sum << 8) | u32::from(*b)));
    let found = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        (big(16, 4)?, big(20, 4)?)
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        let mut at = 2;
        loop {
            while *bytes.get(at)? == 0xff && *bytes.get(at + 1)? == 0xff {
                at += 1;
            }
            if bytes[at] != 0xff {
                return None;
            }
            match bytes[at + 1] {
                // The start of a frame, in one of its codings.
                0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => break (big(at + 7, 2)?, big(at + 5, 2)?),
                0x01 | 0xd0..=0xd8 => at += 2,
                _ => at += 2 + big(at + 2, 2)?.max(2) as usize,
            }
        }
    } else {
        return None;
    };
    (found.0 > 0 && found.1 > 0).then_some(found)
}

async fn prompt(text: &str, images: &Value) -> CoreResult {
    if text.len() > MAX_PROMPT {
        return Err("This message is too long. Shorten it to about 100,000 characters.".into());
    }
    let mut prompt = json!({"text": text});
    let files: Vec<PathBuf> = kit::list(images).iter().filter_map(Value::as_str).filter(|p| !p.trim().is_empty()).map(PathBuf::from).collect();
    if files.len() > MAX_IMAGES {
        return Err("Choose at most five images".into());
    }
    if files.is_empty() {
        return Ok(prompt);
    }
    let read = move || {
        let one = |file: &PathBuf| {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let about = std::fs::metadata(file).map_err(|_| format!("{name} could not be read"))?;
            if about.len() > MAX_IMAGE_BYTES {
                return Err(format!("{name} is larger than 15 MB"));
            }
            let bytes = std::fs::read(file).map_err(|_| format!("{name} could not be read"))?;
            let (width, height) = dimensions(&bytes).ok_or_else(|| format!("{name} is not a PNG or JPEG picture"))?;
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            Ok(json!({"data": data, "dimension": {"width": width, "height": height}}))
        };
        files.iter().map(one).collect::<Result<Vec<Value>, String>>()
    };
    prompt["images"] = json!(tokio::task::spawn_blocking(read).await.map_err(|_| "The images could not be read")??);
    Ok(prompt)
}

// Launching.

/// Accepts the address of a repository, or `owner/name`.
fn repository(text: &str) -> Option<String> {
    let text = text.trim();
    let path = text.strip_prefix("https://github.com/").or_else(|| text.strip_prefix("github.com/")).unwrap_or(text);
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let (owner, name) = path.split_once('/')?;
    // Without this, the address of another host would pass as an owner.
    if owner.contains('.') {
        return None;
    }
    let good = |part: &str| (1..=100).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && part != "." && part != "..";
    (good(owner) && good(name)).then(|| format!("https://github.com/{owner}/{name}"))
}

async fn saved(ctx: &ExtensionContext) -> Value {
    sdk::read_store(ctx, "launch").await.unwrap_or_default()
}

async fn launch_view(ctx: &ExtensionContext, key: &str, state: &mut Value) -> CoreResult {
    let store = saved(ctx).await;
    let (models, problem) = match call(key, Method::GET, "/models", None).await {
        Ok(answer) => {
            let names: Vec<String> = kit::list(&answer["models"]).iter().filter_map(Value::as_str).filter(|m| *m != "auto" && m.len() <= 200).map(str::to_owned).collect();
            (names, None)
        }
        Err(Problem::Key) => return Ok(troubled(state, Problem::Key)),
        Err(Problem::Other(reason)) => (vec![], Some(reason)),
    };
    state["models"] = json!(models);
    state["problem"] = json!(problem);
    if kit::list(&store["repositories"]).is_empty() {
        return Ok(repository_form(state, "", true));
    }
    state["draft"] = store["last"].clone();
    Ok(launch_form(state, &store))
}

fn launch_form(state: &mut Value, store: &Value) -> Value {
    state["screen"] = json!("launch");
    let number = next_form(state);
    let id = |name: &str| format!("{name}-{number}");
    let draft = state["draft"].clone();
    let mut view = View::default();
    let actions = vec![
        view.send("Launch Agent", "launch", Value::Null),
        view.send("Add Repository", "add", Value::Null),
        view.send("Forget This Repository", "forget", Value::Null),
        view.act("Open Settings", "settings", Value::Null),
    ];
    let repositories: Vec<(String, String)> = kit::list(&store["repositories"]).iter().filter_map(Value::as_str).map(|r| (r.to_owned(), short(r))).collect();
    let chosen = |key: &str, options: &[(String, String)]| {
        let wanted = ui::text(&draft, key);
        let known = options.iter().find(|(value, _)| value == wanted).or(options.first());
        known.map(|(value, _)| value.clone()).unwrap_or_default()
    };
    let mut models = vec![("auto".to_owned(), "Choose Automatically".to_owned())];
    models.extend(kit::list(&state["models"]).iter().filter_map(Value::as_str).map(|m| (m.to_owned(), m.to_owned())));
    let field = |name: &str, title: &str, hint: &str| {
        ui::node("Form.TextField", json!({"id": id(name), "title": title, "placeholder": hint, "defaultValue": ui::text(&draft, name)}), vec![])
    };
    let mut fields = vec![
        ui::node("Form.TextArea", json!({"id": id("prompt"), "title": "Task", "placeholder": "What should the agent do?", "defaultValue": ui::text(&draft, "prompt")}), vec![]),
        images_field(number),
        kit::choice(&id("repository"), "Repository", &chosen("repository", &repositories), &repositories),
        kit::choice(&id("model"), "Model", &chosen("model", &models), &models),
    ];
    if let Some(problem) = state["problem"].as_str() {
        fields.push(ui::node("Form.Description", json!({"text": format!("The models could not be loaded: {problem}")}), vec![]));
    }
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    fields.push(field("ref", "Start From", "Branch, tag or commit; empty for the default branch"));
    fields.push(field("branchName", "New Branch", "Empty for a name chosen by Cursor"));
    fields.push(ui::node(
        "Form.Checkbox",
        json!({"id": id("autoCreatePR"), "label": "Create a pull request when done", "defaultValue": draft["autoCreatePR"] == true}),
        vec![],
    ));
    view.finish(state, "Launch Agent", ui::node("Form", json!({"navigationTitle": "Launch Agent", "actionIds": actions}), fields))
}

fn repository_form(state: &mut Value, error: &str, first: bool) -> Value {
    state["screen"] = json!("repository");
    let mut view = View::default();
    let save = view.send("Add Repository", "add-save", Value::Null);
    let mut field = json!({"id": "url", "title": "Repository", "placeholder": "https://github.com/owner/name"});
    if !error.is_empty() {
        field["error"] = json!(error);
    }
    let text = "Cursor needs access to this GitHub repository. You choose it in the launch form afterwards.";
    let fields = vec![ui::node("Form.TextField", field, vec![]), ui::node("Form.Description", json!({"text": text}), vec![])];
    let mut props = json!({"navigationTitle": "Add Repository", "actionIds": [save]});
    if !first {
        props["backActionId"] = json!(view.hook("back", Value::Null));
    }
    state["first"] = json!(first);
    view.finish(state, "Add Repository", ui::node("Form", props, fields))
}

/// The typed values, without the number of the form in their names.
fn typed(payload: &Value, state: &Value) -> Value {
    let end = format!("-{}", state["form"]);
    let mut draft = json!({});
    for (name, value) in payload["formValues"].as_object().into_iter().flatten() {
        if let Some(name) = name.strip_suffix(&end) {
            draft[name] = value.clone();
        }
    }
    draft
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Value) + Send + 'static) -> CoreResult {
    let changed = sdk::update_store(ctx, "launch", move |store| {
        edit(store);
        Ok(())
    });
    changed.await.map_err(|_| "The change could not be saved".into())
}

async fn launch_action(ctx: &ExtensionContext, key: &str, verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "add" => {
            state["draft"] = typed(payload, state);
            Ok(repository_form(state, "", false))
        }
        "add-save" => {
            let first = state["first"] == true;
            let Some(added) = repository(kit::field(payload, "url")) else {
                return Ok(repository_form(state, "Enter a GitHub address such as https://github.com/owner/name", first));
            };
            if !state["draft"].is_object() {
                state["draft"] = json!({});
            }
            state["draft"]["repository"] = json!(added);
            let store = change(ctx, move |store| {
                let mut all = kit::list(&store["repositories"]).to_vec();
                all.retain(|r| *r != added.as_str());
                all.insert(0, json!(added));
                all.truncate(100);
                store["repositories"] = json!(all);
            })
            .await?;
            Ok(kit::with_notice(launch_form(state, &store), "Repository added", true))
        }
        "forget" => {
            state["draft"] = typed(payload, state);
            let gone = ui::text(&state["draft"], "repository").to_owned();
            let store = change(ctx, move |store| {
                if let Some(all) = store["repositories"].as_array_mut() {
                    all.retain(|r| *r != gone.as_str());
                }
            })
            .await?;
            if kit::list(&store["repositories"]).is_empty() {
                return Ok(repository_form(state, "", true));
            }
            Ok(kit::with_notice(launch_form(state, &store), "Repository removed from this list", true))
        }
        "launch" => launch(ctx, key, payload, state).await,
        "back" => Ok(launch_form(state, &saved(ctx).await)),
        _ => launch_view(ctx, key, state).await,
    }
}

async fn launch(ctx: &ExtensionContext, key: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let draft = typed(payload, state);
    let of = |name: &str| ui::text(&draft, name).trim().to_owned();
    let (text, target) = (of("prompt"), repository(&of("repository")).ok_or("Choose a repository")?);
    if text.is_empty() {
        return Err("Describe the task first".into());
    }
    let prompt = prompt(&text, &draft["images"]).await?;
    let (model, base, branch, auto) = (of("model"), of("ref"), of("branchName"), draft["autoCreatePR"] == true);
    let mut body = json!({"prompt": prompt, "source": {"repository": target}, "target": {"autoCreatePr": auto}});
    if !base.is_empty() {
        body["source"]["ref"] = json!(base);
    }
    if !branch.is_empty() {
        body["target"]["branchName"] = json!(branch);
    }
    if !model.is_empty() && model != "auto" {
        body["model"] = json!(model);
    }
    let after = if auto { "and opens a pull request when it is done" } else { "and pushes to a new branch" };
    let detail = format!("It works on {} {after}. This uses your Cursor plan.", short(&target));
    if !kit::confirm(ctx, "Launch this agent?", &detail, "Launch").await? {
        return Ok(sdk::unchanged());
    }
    let answer = call(key, Method::POST, "/agents", Some(body)).await?;
    let last = json!({"repository": target, "model": model, "ref": base, "branchName": branch, "autoCreatePR": auto});
    // The agent runs already; failing to remember the choices is no reason to report an error.
    let _ = change(ctx, move |store| store["last"] = last).await;
    let id = ui::text(&answer, "id");
    let url = web::safe_link(ui::text(&answer["target"], "url")).unwrap_or_else(|| DASHBOARD.into());
    let mut view = View::default();
    let mut actions = vec![view.act("Open in Browser", "open", url.as_str()), view.act("Copy Address", "copy", url.as_str())];
    if safe_id(id) {
        actions.push(view.act("Copy Agent ID", "copy", id));
    }
    actions.push(view.act("Launch Another", "refresh", Value::Null));
    state["screen"] = json!("done");
    let markdown = format!("# The agent is starting\n\nIt works on **{}**. List Agents shows its progress.", ui::escape_markdown(&short(&target)));
    let props = json!({"markdown": markdown, "actionIds": actions, "backActionId": view.hook("refresh", Value::Null)});
    Ok(view.finish(state, "Agent Launched", ui::node("Detail", props, vec![])))
}

// The menu bar item.

/// Finished and failed agents known when the menu was last drawn count as seen.
pub async fn mark_seen(ctx: &ExtensionContext) {
    let _ = sdk::update_store(ctx, "seen", |store| {
        if store["latest"].is_array() {
            store["seen"] = store["latest"].clone();
        }
        Ok(())
    })
    .await;
}

fn count(agents: &[Value], seen: &[Value]) -> Option<String> {
    let of = |wanted: &[&str], fresh: bool| {
        agents.iter().filter(|a| wanted.contains(&ui::text(a, "status")) && !(fresh && seen.contains(&a["id"]))).count()
    };
    [of(&["RUNNING", "CREATING"], false), of(&["ERROR"], true), of(&["FINISHED"], true)].into_iter().find(|n| *n > 0).map(|n| n.to_string())
}

pub async fn menu(ctx: &ExtensionContext, preferences: &Value) -> Menu {
    let key = ui::text(preferences, "apiKey").trim();
    if key.is_empty() {
        let mut menu = Menu::new("", "Grok Build Agents: not connected");
        menu.label("Set the API key, then run Menu Bar Overview again");
        return menu;
    }
    let agents = match page(key, "", 50).await {
        Ok((agents, _)) => agents,
        Err(problem) => {
            let reason = String::from(problem);
            let mut menu = Menu::new("", "Grok Build Agents could not be read");
            menu.label(&reason);
            menu.link("Open Dashboard", DASHBOARD);
            return menu;
        }
    };
    let done: Vec<Value> = agents.iter().filter(|a| matches!(ui::text(a, "status"), "FINISHED" | "ERROR")).map(|a| a["id"].clone()).collect();
    let store = sdk::update_store(ctx, "seen", move |store| {
        // The first drawing has nothing to announce.
        if !store["seen"].is_array() {
            store["seen"] = json!(done);
        }
        store["latest"] = json!(done);
        Ok(())
    });
    let store = store.await.unwrap_or_default();
    let title = count(&agents, kit::list(&store["seen"])).unwrap_or_default();
    let mut menu = Menu::new(&title, "Grok Build Agents");
    let today = Local::now().date_naive();
    let mut any = false;
    for name in &GROUPS[..3] {
        let members: Vec<&Value> = agents.iter().filter(|a| group(created(a).map(|t| t.date_naive()), today) == *name).take(12).collect();
        if members.is_empty() {
            continue;
        }
        any = true;
        menu.label(name);
        for agent in members {
            menu.link(&format!("{} ({})", ui::text(agent, "name"), status(agent).0.to_lowercase()), ui::text(agent, "url"));
            if let Some(pr) = agent["pr"].as_str() {
                let text = pull_request(pr).map_or("Pull request".to_owned(), |(name, number)| format!("PR {number} in {name}"));
                menu.link(&text, pr);
            }
        }
    }
    if !any {
        menu.label("No agents this week");
    }
    menu.separator();
    menu.command("View All Agents", "list-agents");
    menu.command("Launch Agent", "launch-agent");
    menu.link("Open Dashboard", DASHBOARD);
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_sizes_come_from_the_header() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend([0, 0, 1, 0, 0, 0, 0, 200, 8]);
        assert_eq!(dimensions(&png), Some((256, 200)));
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xff, 0xc2, 0, 17, 8, 0, 100, 1, 44, 3];
        assert_eq!(dimensions(&jpeg), Some((300, 100)));
        for end in 0..jpeg.len() - 1 {
            assert_eq!(dimensions(&jpeg[..end]), None, "{end}");
        }
        for bad in [&b""[..], b"GIF89a", &png[..20], &[0xff, 0xd8, 1, 2], &[0xff, 0xd8, 0xff, 0xe0, 0xff, 0xff, 0]] {
            assert_eq!(dimensions(bad), None);
        }
    }

    #[test]
    fn repositories_are_normalised() {
        for good in ["https://github.com/a/b.c", "a/b.c", " github.com/a/b.c/ ", "https://github.com/a/b.c.git"] {
            assert_eq!(repository(good).as_deref(), Some("https://github.com/a/b.c"), "{good}");
        }
        for bad in ["", "a", "gitlab.com/a", "https://gitlab.com/a/b", "a/b/c", "a/..", "а/б", "https://github.com/a"] {
            assert_eq!(repository(bad), None, "{bad}");
        }
        assert_eq!((short("github.com/a/b"), short("https://github.com/a/b/"), short("")), ("a/b".into(), "a/b".into(), String::new()));
    }

    #[test]
    fn agents_are_grouped_by_day() {
        let today: NaiveDate = "2026-03-20".parse().unwrap();
        let of = |day: &str| group(day.parse().ok(), today);
        assert_eq!([of("2026-03-20"), of("2026-03-19"), of("2026-03-13"), of("2026-03-12"), of("2026-02-01"), of("?")], ["Today", "Yesterday", "This Week", "This Month", "Older", "Older"]);
    }

    #[test]
    fn unusable_agents_and_links_are_dropped() {
        assert!(trimmed(&json!({"id": "../x"})).is_none());
        let agent = trimmed(&json!({"id": "bc_1", "target": {"url": "javascript:1", "prUrl": "https://github.com/a/b/pull/7/files"}})).unwrap();
        assert_eq!((&agent["name"], ui::text(&agent, "url")), (&json!("New Background Agent"), "https://cursor.com/agents?id=bc_1"));
        assert_eq!(pull_request(ui::text(&agent, "pr")), Some(("a/b".into(), "7".into())));
        assert_eq!(pull_request("https://github.com/a/b/issues/7"), None);
    }

    #[test]
    fn running_agents_come_first_in_the_count() {
        let agent = |id: &str, status: &str| json!({"id": id, "status": status});
        let mut agents = vec![agent("a", "FINISHED"), agent("b", "ERROR"), agent("c", "FINISHED")];
        assert_eq!(count(&agents, &[]).as_deref(), Some("1"));
        assert_eq!(count(&agents, &[json!("b")]).as_deref(), Some("2"));
        assert_eq!(count(&agents, &[json!("a"), json!("b"), json!("c")]), None);
        agents.extend([agent("d", "RUNNING"), agent("e", "CREATING"), agent("f", "RUNNING")]);
        assert_eq!(count(&agents, &[]).as_deref(), Some("3"));
    }
}
