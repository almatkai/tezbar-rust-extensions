//! Docker: containers, Compose projects and images of the engine that this computer uses.
//!
//! The state holds a stack of screens, the search text and the number of rows to show. The app
//! polls every two seconds; a poll that finds nothing new leaves the screen alone.
mod engine;

use crate::{code_block, home, with_notice};
use chrono::{DateTime, Local};
use engine::{Engine, Fault};
use reqwest::Method;
use serde_json::{json, Value};
use std::hash::{Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const POLL_MS: u64 = 2000;
const PAGE: usize = 100;
const PROJECT: &str = "com.docker.compose.project";

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn words(value: &Value) -> Vec<&str> {
    match value {
        Value::String(text) => vec![text],
        other => list(other).iter().filter_map(Value::as_str).collect(),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Container {
    id: String,
    name: String,
    image: String,
    state: String,
    project: String,
}

impl Container {
    fn read(value: &Value) -> Self {
        let names: Vec<_> = words(&value["Names"]).iter().map(|name| name.trim_start_matches('/')).collect();
        let id = ui::text(value, "Id");
        let name = ui::clean_line(&names.join(", "), 200);
        Self {
            id: id.to_owned(),
            name: if name.is_empty() { short(id) } else { name },
            image: ui::clean_line(ui::text(value, "Image"), 200),
            state: ui::clean_line(ui::text(value, "State"), 40),
            project: ui::clean_line(ui::text(&value["Labels"], PROJECT), 200),
        }
    }

    fn running(&self) -> bool {
        self.state == "running"
    }

    /// Paused and restarting containers also hold a process that can be stopped.
    fn active(&self) -> bool {
        active(&self.state)
    }
}

fn active(state: &str) -> bool {
    matches!(state, "running" | "paused" | "restarting")
}

fn short(id: &str) -> String {
    id.trim_start_matches("sha256:").chars().take(12).collect()
}

fn image_title(image: &Value) -> String {
    let named = |key: &str| -> String {
        let names: Vec<_> = words(&image[key]).into_iter().filter(|name| !name.starts_with("<none>")).collect();
        ui::clean_line(&names.join(" "), 300)
    };
    [named("RepoTags"), named("RepoDigests"), short(ui::text(image, "Id"))]
        .into_iter()
        .find(|title| !title.is_empty())
        .unwrap_or_else(|| "Unnamed image".into())
}

fn size(bytes: f64) -> String {
    let mut value = bytes.max(0.0);
    let mut unit = "bytes";
    for next in ["KB", "MB", "GB", "TB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    let text = format!("{value:.2}");
    format!("{} {unit}", text.trim_end_matches('0').trim_end_matches('.'))
}

/// Hides values that look like credentials. The copy action still gives the real ones.
fn masked(variable: &str) -> String {
    let Some((name, value)) = variable.split_once('=') else {
        return variable.to_owned();
    };
    let upper = name.to_uppercase();
    let secret = ["PASS", "SECRET", "TOKEN", "KEY", "CREDENTIAL", "AUTH"].iter().any(|word| upper.contains(word))
        || value.split_once("://").is_some_and(|(_, rest)| rest.split('/').next().unwrap_or("").contains('@'));
    if secret && !value.is_empty() { format!("{name}=••••••") } else { variable.to_owned() }
}

fn environment(config: &Value) -> String {
    let lines: Vec<_> = words(&config["Env"]).into_iter().map(masked).collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("\n\n## Environment\n\n{}", code_block(&lines.join("\n"), 64_000))
}

fn act(view: &mut View, title: &str, verb: &str, data: Value, key: Option<(&[&str], &str)>) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        if title.contains("Remove") {
            action["style"] = json!("destructive");
        }
        if let Some((modifiers, key)) = key {
            let modifiers: Vec<_> = modifiers
                .iter()
                .map(|m| if *m == "cmd" && !cfg!(target_os = "macos") { "ctrl" } else { *m })
                .collect();
            action["shortcut"] = json!({"modifiers": modifiers, "key": key});
        }
    }
    id
}

/// The actions that fit the state of a container.
fn container_actions(view: &mut View, id: &str, name: &str, running: bool) -> Vec<String> {
    let data = json!({"id": id, "name": name});
    let mut add = |title: &str, verb: &str, key: Option<(&[&str], &str)>| act(view, title, verb, data.clone(), key);
    if running {
        vec![
            add("Stop Container", "stop", Some((&["cmd", "shift"], "w"))),
            add("Restart Container", "restart", Some((&["opt"], "r"))),
            add("Stop and Remove Container", "purge", None),
        ]
    } else {
        vec![
            add("Start Container", "start", Some((&["cmd", "shift"], "r"))),
            add("Remove Container", "remove", None),
        ]
    }
}

/// A list whose search and paging run here.
fn list_root(placeholder: &str, rows: Vec<Value>, more: bool) -> Value {
    ui::node(
        "List",
        json!({
            "searchBarPlaceholder": placeholder,
            "__hasServerSearch": true,
            "filtering": false,
            "pagination": {"hasMore": more, "pageSize": PAGE},
        }),
        rows,
    )
}

fn nothing(view: &mut View, what: &str, query: &str) -> Value {
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let text = if query.is_empty() { "Docker reports none." } else { "Nothing matches the search." };
    ui::empty("List.EmptyView", &format!("No {what}"), text, &[refresh])
}

struct Query {
    text: String,
    limit: usize,
    grouped: bool,
}

impl Query {
    fn hit(&self, texts: &[&str]) -> bool {
        let all = texts.join(" ").to_lowercase();
        self.text.split_whitespace().all(|word| all.contains(word))
    }
}

type Screen = Result<(View, String, Value), Fault>;

async fn containers(engine: &Engine, query: &Query, project: Option<&str>) -> Screen {
    let data = engine.get("/containers/json?all=1").await?;
    let mut found: Vec<_> = list(&data)
        .iter()
        .map(Container::read)
        .filter(|c| project.is_none_or(|project| c.project == project))
        // The project name counts too: the search text stays when a project is opened.
        .filter(|c| query.hit(&[&c.name, &c.image, &c.id, &c.project]))
        .collect();
    let order = |state: &str| {
        let known = ["running", "restarting", "paused", "created", "exited", "dead"];
        known.iter().position(|s| *s == state).unwrap_or(known.len())
    };
    if query.grouped {
        found.sort_by_key(|c| order(&c.state));
    }
    let mut view = View::default();
    let more = found.len() > query.limit;
    let mut rows = Vec::new();
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for container in found.iter().take(query.limit) {
        let mut actions = container_actions(&mut view, &container.id, &container.name, container.active());
        let screen = json!({"kind": "container", "id": container.id});
        actions.insert(1, act(&mut view, "Inspect", "push", screen, Some((&["cmd"], "i"))));
        actions.push(act(
            &mut view,
            "Copy Container ID",
            "copy",
            json!(container.id),
            Some((&["cmd", "shift"], "c")),
        ));
        let mut row = ui::list_item(&container.id, &container.name, "", Some(&container.image), actions);
        let colour = if container.running() { "green" } else { "secondaryText" };
        row["props"]["icon"] = json!({"source": "Circle", "tintColor": colour});
        if !query.grouped {
            row["props"]["subtitle"] = json!(container.state);
            rows.push(row);
        } else if let Some((_, rows)) = groups.last_mut().filter(|(state, _)| *state == container.state) {
            rows.push(row);
        } else {
            groups.push((container.state.clone(), vec![row]));
        }
    }
    rows.extend(groups.into_iter().map(|(state, rows)| ui::section(&state, rows)));
    if rows.is_empty() {
        rows.push(nothing(&mut view, "containers", &query.text));
    }
    Ok((view, project.unwrap_or("Containers").to_owned(), list_root("Search containers", rows, more)))
}

/// Compose projects with their containers, in the order Docker lists them.
fn projects_of(data: &Value) -> Vec<(String, Vec<Container>)> {
    let mut projects: Vec<(String, Vec<Container>)> = Vec::new();
    for container in list(data).iter().map(Container::read).filter(|c| !c.project.is_empty()) {
        match projects.iter_mut().find(|(name, _)| *name == container.project) {
            Some((_, members)) => members.push(container),
            None => projects.push((container.project.clone(), vec![container])),
        }
    }
    projects
}

async fn projects(engine: &Engine, query: &Query) -> Screen {
    let data = engine.get("/containers/json?all=1").await?;
    let mut found = projects_of(&data);
    found.retain(|(name, _)| query.hit(&[name]));
    let mut view = View::default();
    let more = found.len() > query.limit;
    let mut rows: Vec<_> = found
        .iter()
        .take(query.limit)
        .map(|(name, members)| {
            let running = members.iter().filter(|c| c.running()).count();
            let screen = json!({"kind": "containers", "project": name});
            let actions = vec![
                act(&mut view, "Show Containers", "push", screen, None),
                act(&mut view, "Start All Containers", "start-all", json!(name), Some((&["cmd", "shift"], "r"))),
                act(&mut view, "Stop All Containers", "stop-all", json!(name), Some((&["cmd", "shift"], "w"))),
            ];
            let subtitle = format!("{running} running, {} stopped", members.len() - running);
            let mut row = ui::list_item(name, name, &subtitle, None, actions);
            let colour = if running == members.len() { "green" } else { "secondaryText" };
            row["props"]["icon"] = json!({"source": "Circle", "tintColor": colour});
            row
        })
        .collect();
    if rows.is_empty() {
        rows.push(nothing(&mut view, "Compose projects", &query.text));
    }
    Ok((view, "Compose Projects".into(), list_root("Search projects", rows, more)))
}

async fn images(engine: &Engine, query: &Query) -> Screen {
    let data = engine.get("/images/json").await?;
    let found: Vec<_> = list(&data)
        .iter()
        .map(|image| (ui::text(image, "Id"), image_title(image), image["Size"].as_f64().unwrap_or(0.0)))
        .filter(|(id, title, _)| query.hit(&[id, title]))
        .collect();
    let mut view = View::default();
    let mut rows: Vec<_> = found
        .iter()
        .take(query.limit)
        .map(|(id, title, bytes)| {
            let screen = |kind: &str| json!({"kind": kind, "id": id});
            let actions = vec![
                act(&mut view, "Inspect", "push", screen("image"), Some((&["cmd"], "i"))),
                act(&mut view, "Create Container", "push", screen("create"), Some((&["cmd", "shift"], "c"))),
                act(&mut view, "Remove Image", "remove-image", json!({"id": id, "name": title}), None),
            ];
            let mut row = ui::list_item(id, title, "", Some(&size(*bytes)), actions);
            row["props"]["icon"] = json!("Square");
            row
        })
        .collect();
    if rows.is_empty() {
        rows.push(nothing(&mut view, "images", &query.text));
    }
    Ok((view, "Images".into(), list_root("Search images", rows, found.len() > query.limit)))
}

fn label(title: &str, text: &str) -> Value {
    ui::node("Detail.Metadata.Label", json!({"title": title, "text": ui::clean_line(text, 500)}), vec![])
}

fn tags(title: &str, texts: &[String], colour: Option<&str>) -> Value {
    let tag = |text: &String| {
        let mut props = json!({"text": ui::clean_line(text, 500)});
        if let Some(colour) = colour {
            props["color"] = json!(colour);
        }
        ui::node("Detail.Metadata.TagList.Item", props, vec![])
    };
    ui::node("Detail.Metadata.TagList", json!({"title": title}), texts.iter().map(tag).collect())
}

/// "80/tcp to 8080", or just the container port when it is not published.
fn ports(info: &Value) -> Vec<String> {
    let published = info["NetworkSettings"]["Ports"].as_object();
    let exposed = info["Config"]["ExposedPorts"].as_object();
    let mut names: Vec<&String> = published.into_iter().chain(exposed).flat_map(|ports| ports.keys()).collect();
    names.sort_by_key(|name| port_order(name));
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let mut hosts: Vec<_> =
                list(&info["NetworkSettings"]["Ports"][name]).iter().map(|b| ui::text(b, "HostPort")).collect();
            hosts.dedup();
            if hosts.is_empty() { name.clone() } else { format!("{name} to {}", hosts.join(", ")) }
        })
        .collect()
}

fn port_order(name: &str) -> (u32, String) {
    let number = name.split('/').next().and_then(|n| n.parse().ok()).unwrap_or(u32::MAX);
    (number, name.to_owned())
}

fn moment(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw)
        .map(|time| time.with_timezone(&Local).format("%b %-d, %Y, %H:%M").to_string())
        .unwrap_or_else(|_| "Unknown".into())
}

async fn container(engine: &Engine, id: &str) -> Screen {
    let info = engine.get(&format!("/containers/{}/json", sdk::encode_component(id))).await?;
    let mut view = View::default();
    let name = ui::clean_line(ui::text(&info, "Name").trim_start_matches('/'), 200);
    let state = ui::text(&info["State"], "Status");
    let mut actions = container_actions(&mut view, id, &name, active(state));
    let variables = words(&info["Config"]["Env"]).join("\n");
    if !variables.is_empty() {
        actions.push(act(&mut view, "Copy Environment", "copy", json!(variables), None));
    }
    actions.push(act(&mut view, "Copy Container ID", "copy", json!(id), Some((&["cmd", "shift"], "c"))));
    let mut rows = vec![
        label("Image", ui::text(&info["Config"], "Image")),
        tags("Status", &[state.to_owned()], Some(if state == "running" { "green" } else { "yellow" })),
    ];
    let command = words(&info["Config"]["Cmd"]).join(" ");
    if !command.is_empty() {
        rows.push(label("Command", &command));
    }
    let ports = ports(&info);
    if !ports.is_empty() {
        rows.push(tags("Ports", &ports, None));
    }
    rows.push(ui::node("Detail.Metadata.Separator", json!({}), vec![]));
    rows.push(label("Created", &moment(ui::text(&info, "Created"))));
    let markdown = format!("# {}{}", ui::escape_markdown(&name), environment(&info["Config"]));
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    Ok((view, name, root))
}

async fn inspect_image(engine: &Engine, id: &str) -> Result<Value, Fault> {
    engine.get(&format!("/images/{}/json", sdk::encode_component(id))).await
}

async fn image(engine: &Engine, id: &str) -> Screen {
    let info = inspect_image(engine, id).await?;
    let mut view = View::default();
    let title = image_title(&info);
    let create = json!({"kind": "create", "id": id});
    let actions = [
        act(&mut view, "Create Container", "push", create, Some((&["cmd", "shift"], "c"))),
        act(&mut view, "Copy Image ID", "copy", json!(id), None),
    ];
    let config = &info["Config"];
    let line = |key: &str| Some(words(&config[key]).join(" ")).filter(|t| !t.is_empty()).unwrap_or("None".into());
    let rows = vec![
        label("ID", &short(id)),
        label("Size", &size(info["Size"].as_f64().unwrap_or(0.0))),
        label("System", &format!("{} / {}", ui::text(&info, "Os"), ui::text(&info, "Architecture"))),
        label("Command", &line("Cmd")),
        label("Entrypoint", &line("Entrypoint")),
        label("Created", &moment(ui::text(&info, "Created"))),
    ];
    let markdown = format!("# {}{}", ui::escape_markdown(&title), environment(config));
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    Ok((view, title, root))
}

fn exposed(image: &Value) -> Vec<String> {
    let mut ports: Vec<String> =
        image["Config"]["ExposedPorts"].as_object().map(|ports| ports.keys().cloned().collect()).unwrap_or_default();
    ports.sort_by_key(|name| port_order(name));
    ports
}

async fn create_form(engine: &Engine, id: &str) -> Screen {
    let info = inspect_image(engine, id).await?;
    let mut view = View::default();
    let title = image_title(&info);
    let actions = [view.submit("Create and Start Container", "create", json!(id))];
    let ports = exposed(&info);
    let numbers: Vec<_> = ports.iter().map(|p| p.split('/').next().unwrap_or(p)).collect();
    let field = |id: &str, title: &str, placeholder: &str, info: &str| {
        ui::node(
            "Form.TextField",
            json!({"id": id, "title": title, "placeholder": placeholder, "info": info, "defaultValue": ""}),
            vec![],
        )
    };
    let hint = if ports.is_empty() {
        "This image exposes no ports, so leave Port empty.".to_owned()
    } else {
        format!("Host ports for {}, in this order. Leave empty to use the same numbers.", ports.join(", "))
    };
    let fields = vec![
        ui::node("Form.Description", json!({"title": "Image", "text": title}), vec![]),
        field("name", "Name", "Container name", "Docker picks a name when this is empty"),
        field("port", "Port", &numbers.join(","), &hint),
        ui::node("Form.Description", json!({"title": "", "text": hint}), vec![]),
        field("volume", "Volume", "/data:/data", "Separate several volumes with commas"),
        field("env", "Env", "key=value", "Separate several variables with commas"),
    ];
    Ok((view, "Create Container".into(), ui::node("Form", json!({"actionIds": actions}), fields)))
}

/// The request body for a new container.
fn creation(info: &Value, id: &str, values: &Value) -> Result<Value, String> {
    let split = |key: &str| -> Vec<&str> {
        ui::text(values, key).split(',').map(str::trim).filter(|part| !part.is_empty()).collect()
    };
    let ports = exposed(info);
    let wanted = split("port");
    if wanted.len() > ports.len() {
        return Err(format!("This image exposes {} port(s), but {} were given.", ports.len(), wanted.len()));
    }
    let mut bindings = json!({});
    for (index, port) in ports.iter().enumerate() {
        let host = match wanted.get(index) {
            Some(host) => host,
            None if wanted.is_empty() => port.split('/').next().unwrap_or(port),
            None => break,
        };
        if !host.parse::<u16>().is_ok_and(|number| number > 0) {
            return Err(format!("\"{}\" is not a port from 1 to 65535.", ui::clean_line(host, 40)));
        }
        bindings[port] = json!([{"HostPort": host}]);
    }
    let tag = words(&info["RepoTags"]).into_iter().find(|tag| !tag.starts_with("<none>")).unwrap_or(id);
    let mut body = json!({"Image": tag, "HostConfig": {"PortBindings": bindings}});
    let (volumes, variables) = (split("volume"), split("env"));
    if let Some(volume) = volumes.iter().find(|volume| !volume.contains(':')) {
        return Err(format!("Write the volume \"{}\" as host:container.", ui::clean_line(volume, 80)));
    }
    if !volumes.is_empty() {
        body["HostConfig"]["Binds"] = json!(volumes);
    }
    if !variables.is_empty() {
        body["Env"] = json!(variables);
    }
    Ok(body)
}

fn trouble(fault: &Fault) -> (View, String, Value) {
    let mut view = View::default();
    let mut actions = Vec::new();
    let text = ui::escape_markdown(fault.text());
    let markdown = if matches!(fault, Fault::Offline(_)) {
        actions.push(view.action("Launch Docker", "launch", Value::Null));
        format!("# Docker is not running\n\n{text}\n\nStart Docker and this screen updates by itself. If Docker uses another address, set the socket path in the settings.")
    } else {
        format!("# Docker reported a problem\n\n{text}")
    };
    actions.push(view.action("Refresh", "refresh", Value::Null));
    actions.push(view.action("Open Settings", "settings", Value::Null));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    (view, "Docker".into(), root)
}

async fn connect(payload: &Value) -> Result<Engine, Fault> {
    let preference = ui::text(&payload["preferences"], "socketPath").to_owned();
    tokio::task::spawn_blocking(move || Engine::open(&preference, &home().unwrap_or_default()))
        .await
        .map_err(|_| Fault::Other("The Docker connection could not be prepared".into()))?
        .map_err(Fault::Other)
}

fn top(state: &Value) -> Value {
    list(&state["stack"]).last().cloned().unwrap_or_default()
}

fn pop(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|stack| stack.len() > 1) {
        stack.pop();
    }
}

/// A digest of what is on screen, without the action ids, which are new on every render.
fn digest(root: &Value) -> String {
    fn feed(value: &Value, hasher: &mut impl Hasher) {
        match value {
            Value::Object(map) => {
                for (key, value) in map.iter().filter(|(key, _)| !matches!(key.as_str(), "actionIds" | "backActionId")) {
                    key.hash(hasher);
                    feed(value, hasher);
                }
            }
            Value::Array(items) => {
                items.len().hash(hasher);
                items.iter().for_each(|item| feed(item, hasher));
            }
            other => other.to_string().hash(hasher),
        }
    }
    let mut hasher = std::hash::DefaultHasher::new();
    feed(root, &mut hasher);
    format!("{:x}", hasher.finish())
}

async fn draw(payload: &Value, state: &Value) -> Screen {
    let engine = connect(payload).await?;
    let query = Query {
        text: ui::text(state, "query").trim().to_lowercase(),
        limit: state["limit"].as_u64().map_or(PAGE, |n| n as usize),
        grouped: payload["preferences"]["groupContainersByState"] == true,
    };
    let screen = top(state);
    let id = ui::text(&screen, "id");
    match ui::text(&screen, "kind") {
        "projects" => projects(&engine, &query).await,
        "images" => images(&engine, &query).await,
        "image" => image(&engine, id).await,
        "create" => create_form(&engine, id).await,
        "container" => container(&engine, id).await,
        _ => containers(&engine, &query, screen["project"].as_str()).await,
    }
}

async fn render(payload: &Value, state: &mut Value) -> Value {
    let (mut view, title, mut root) = draw(payload, state).await.unwrap_or_else(|fault| trouble(&fault));
    state["shown"] = json!(digest(&root));
    state["form"] = json!(root["type"] == "Form");
    if list(&state["stack"]).len() > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let mut reply = view.finish(state, &title, root);
    reply["refreshMs"] = json!(POLL_MS);
    reply
}

async fn confirmed(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let request = json!({"title": title, "message": message, "type": "warning", "buttons": ["Cancel", button]});
    let reply = ctx.host("host.dialog.confirm", request).await?;
    Ok(reply == true || reply["response"] == 1 || reply["confirmed"] == true)
}

/// Turns a failed container action into a sentence about that container.
fn explain(fault: &Fault, name: &str, verb: &str) -> String {
    match fault {
        Fault::Api(304, _) if verb == "start" => format!("{name} was already running"),
        Fault::Api(304, _) => format!("{name} was already stopped"),
        other => format!("{name}: {}", other.text()),
    }
}

async fn post(engine: &Engine, id: &str, verb: &str) -> Result<Value, Fault> {
    engine.change(Method::POST, &format!("/containers/{}/{verb}", sdk::encode_component(id)), None).await
}

async fn remove(engine: &Engine, id: &str) -> Result<Value, Fault> {
    engine.change(Method::DELETE, &format!("/containers/{}", sdk::encode_component(id)), None).await
}

/// Runs one container or image action. `Ok(None)` means the user declined.
async fn operate(
    ctx: &ExtensionContext,
    payload: &Value,
    verb: &str,
    id: &str,
    name: &str,
) -> Result<Option<Result<String, String>>, String> {
    let question = match verb {
        "stop" => Some(("Stop Container", format!("Stop {name}?"), "Stop")),
        "restart" => Some(("Restart Container", format!("Restart {name}? It is unavailable meanwhile."), "Restart")),
        "remove" => Some(("Remove Container", format!("Remove {name}? Data outside its volumes is lost."), "Remove")),
        "purge" => Some((
            "Stop and Remove Container",
            format!("Stop and remove {name}? Data outside its volumes is lost."),
            "Stop and Remove",
        )),
        "remove-image" => Some(("Remove Image", format!("Remove the image {name}?"), "Remove")),
        _ => None,
    };
    if let Some((title, message, button)) = question {
        if !confirmed(ctx, title, &message, button).await? {
            return Ok(None);
        }
    }
    let engine = match connect(payload).await {
        Ok(engine) => engine,
        Err(fault) => return Ok(Some(Err(fault.text().to_owned()))),
    };
    let (result, done) = match verb {
        "remove" => (remove(&engine, id).await, "Removed"),
        "remove-image" => {
            let path = format!("/images/{}", sdk::encode_component(id));
            (engine.change(Method::DELETE, &path, None).await, "Removed")
        }
        "purge" => match post(&engine, id, "stop").await {
            // Already stopped is as good as stopped.
            Ok(_) | Err(Fault::Api(304, _)) => (remove(&engine, id).await, "Stopped and removed"),
            Err(fault) => (Err(fault), ""),
        },
        "restart" => (post(&engine, id, verb).await, "Restarted"),
        "stop" => (post(&engine, id, verb).await, "Stopped"),
        _ => (post(&engine, id, "start").await, "Started"),
    };
    Ok(Some(match result {
        Ok(_) => Ok(format!("{done} {name}")),
        Err(fault) => Err(explain(&fault, name, verb)),
    }))
}

/// Starts or stops every container of a project that needs it, all at the same time.
async fn whole_project(payload: &Value, verb: &'static str, name: &str) -> Result<String, String> {
    let engine = std::sync::Arc::new(connect(payload).await.map_err(|fault| fault.text().to_owned())?);
    let data = engine.get("/containers/json?all=1").await.map_err(|fault| fault.text().to_owned())?;
    let members = projects_of(&data).into_iter().find(|(project, _)| project == name).map(|(_, members)| members);
    let mut jobs = tokio::task::JoinSet::new();
    for container in members.unwrap_or_default().into_iter().filter(|c| c.active() == (verb == "stop")) {
        let engine = engine.clone();
        jobs.spawn(async move {
            match post(&engine, &container.id, verb).await {
                Ok(_) | Err(Fault::Api(304, _)) => Ok(()),
                Err(fault) => Err(explain(&fault, &container.name, verb)),
            }
        });
    }
    let total = jobs.len();
    let mut failures = Vec::new();
    while let Some(result) = jobs.join_next().await {
        if let Err(reason) = result.unwrap_or_else(|_| Err("An action was interrupted".into())) {
            failures.push(reason);
        }
    }
    let done = if verb == "stop" { "Stopped" } else { "Started" };
    match (total, failures.first()) {
        (0, _) => Ok(format!("Every container of {name} is already {}", done.to_lowercase())),
        (_, None) => Ok(format!("{done} {total} container(s) of {name}")),
        (_, Some(reason)) => Err(format!("{} of {total} containers failed. {reason}", failures.len())),
    }
}

/// Creates a container and starts it. A container that does not start is kept and named.
async fn create(payload: &Value, id: &str) -> Result<String, String> {
    let text = |fault: Fault| fault.text().to_owned();
    let engine = connect(payload).await.map_err(text)?;
    let info = inspect_image(&engine, id).await.map_err(text)?;
    let values = &payload["formValues"];
    let body = creation(&info, id, values)?;
    let name = ui::text(values, "name").trim();
    let query = if name.is_empty() { String::new() } else { format!("?name={}", sdk::encode_component(name)) };
    let made = engine
        .change(Method::POST, &format!("/containers/create{query}"), Some(&body))
        .await
        .map_err(|fault| format!("Not created. {}", fault.text()))?;
    let made = ui::text(&made, "Id");
    let title = if name.is_empty() { short(made) } else { name.to_owned() };
    match post(&engine, made, "start").await {
        Ok(_) => Ok(format!("Created and started {title}")),
        Err(fault) => Err(format!("{title} was created but did not start. {}", fault.text())),
    }
}

async fn launch(ctx: &ExtensionContext) -> CoreResult {
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let path = list(&apps)
        .iter()
        .find(|app| {
            app["bundleId"] == "com.docker.docker"
                || matches!(ui::text(app, "name").to_lowercase().as_str(), "docker" | "docker desktop")
        })
        .and_then(|app| app["path"].as_str());
    let Some(path) = path else {
        return Ok(sdk::no_view("Docker Desktop is not installed on this computer"));
    };
    ui::checked(sdk::open(ctx, path).await?, "Tezbar could not start Docker")?;
    Ok(sdk::no_view("Starting Docker. This can take a minute."))
}

async fn invoke(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let outcome = match verb.as_str() {
        "push" => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(data);
            }
            state["limit"] = json!(PAGE);
            None
        }
        "back" => {
            pop(state);
            None
        }
        "copy" => {
            ui::checked(
                sdk::copy(ctx, data.as_str().unwrap_or_default()).await?,
                "Tezbar could not write to the clipboard",
            )?;
            return Ok(sdk::no_view("Copied to the clipboard"));
        }
        "launch" => return launch(ctx).await,
        "settings" => {
            ctx.host("host.settings.open", json!({"section": "settings-extensions"})).await?;
            return Ok(sdk::unchanged());
        }
        "create" => match create(payload, data.as_str().unwrap_or_default()).await {
            Ok(text) => {
                pop(state);
                Some(Ok(text))
            }
            // The form stays as it was filled in.
            Err(reason) => return Ok(sdk::no_view(&reason)),
        },
        "start-all" | "stop-all" => {
            let name = data.as_str().unwrap_or_default();
            let stop = verb == "stop-all";
            let question = format!("Stop every running container of {name}?");
            if stop && !confirmed(ctx, "Stop All Containers", &question, "Stop All").await? {
                return Ok(sdk::unchanged());
            }
            Some(whole_project(payload, if stop { "stop" } else { "start" }, name).await)
        }
        "start" | "stop" | "restart" | "remove" | "purge" | "remove-image" => {
            let (id, name) = (ui::text(&data, "id"), ui::text(&data, "name"));
            let Some(outcome) = operate(ctx, payload, &verb, id, name).await? else {
                return Ok(sdk::unchanged());
            };
            if outcome.is_ok() && matches!(verb.as_str(), "remove" | "purge") && top(state)["kind"] == "container" {
                pop(state);
            }
            Some(outcome)
        }
        _ => None,
    };
    let reply = render(payload, state).await;
    Ok(match outcome {
        None => reply,
        Some(Ok(text)) => with_notice(reply, &text, true),
        Some(Err(text)) => with_notice(reply, &text, false),
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            let kind = match command {
                "projects_list" => "projects",
                "image_list" => "images",
                _ => "containers",
            };
            *state = json!({"stack": [{"kind": kind}], "query": ui::text(payload, "searchText"), "limit": PAGE});
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::text(payload, "searchText"));
            state["limit"] = json!(PAGE);
        }
        "extension:load-more" => {
            state["limit"] = json!(state["limit"].as_u64().unwrap_or(0) + PAGE as u64);
        }
        "extension:refresh-session" => {
            // Never disturb a form that is being filled in.
            if state["form"] == true {
                return Ok(sdk::unchanged());
            }
            let mut fresh = state.clone();
            let reply = render(payload, &mut fresh).await;
            if fresh["shown"] == state["shown"] {
                return Ok(sdk::unchanged());
            }
            *state = fresh;
            return Ok(reply);
        }
        "extension:invoke-action" => return invoke(ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(render(payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers_and_projects_are_read() {
        let data = json!([
            {"Id": "a1", "Names": ["/web", "/alias"], "Image": "nginx", "State": "running", "Labels": {PROJECT: "shop"}},
            {"Id": "b2", "Names": ["/solo"], "State": "exited", "Labels": null},
            {"Id": "c3", "Names": [], "State": "paused", "Labels": {PROJECT: "shop"}},
            {},
        ]);
        let projects = projects_of(&data);
        assert_eq!(projects.len(), 1);
        let names: Vec<_> = projects[0].1.iter().map(|c| (c.name.as_str(), c.running(), c.active())).collect();
        assert_eq!(names, [("web, alias", true, true), ("c3", false, true)]);
    }

    #[test]
    fn images_without_a_tag_get_a_title() {
        assert_eq!(image_title(&json!({"RepoTags": ["a:1", "a:2"]})), "a:1 a:2");
        assert_eq!(image_title(&json!({"RepoTags": ["<none>:<none>"], "RepoDigests": ["a@sha256:1"]})), "a@sha256:1");
        assert_eq!(image_title(&json!({"RepoTags": null, "Id": "sha256:0123456789abcdef"})), "0123456789ab");
        assert_eq!(image_title(&json!({})), "Unnamed image");
    }

    #[test]
    fn sizes() {
        for (bytes, text) in [(0.0, "0 bytes"), (1023.0, "1023 bytes"), (1536.0, "1.5 KB"), (141_557_760.0, "135 MB"), (-5.0, "0 bytes")] {
            assert_eq!(size(bytes), text);
        }
    }

    #[test]
    fn credentials_are_masked() {
        for (variable, shown) in [
            ("PATH=/usr/bin", "PATH=/usr/bin"),
            ("DB_PASSWORD=hunter2", "DB_PASSWORD=••••••"),
            ("api_key=abc=def", "api_key=••••••"),
            ("DATABASE_URL=postgres://me:pw@db/x", "DATABASE_URL=••••••"),
            ("SITE=https://example.com/@me", "SITE=https://example.com/@me"),
            ("EMPTY_TOKEN=", "EMPTY_TOKEN="),
            ("FLAG", "FLAG"),
        ] {
            assert_eq!(masked(variable), shown);
        }
    }

    #[test]
    fn published_ports_are_paired() {
        let info = json!({
            "Config": {"ExposedPorts": {"9000/tcp": {}, "80/tcp": {}}},
            "NetworkSettings": {"Ports": {"80/tcp": [{"HostPort": "8080"}, {"HostPort": "8080"}], "9000/tcp": null}},
        });
        assert_eq!(ports(&info), ["80/tcp to 8080", "9000/tcp"]);
        assert!(ports(&json!({})).is_empty());
    }

    #[test]
    fn a_new_container_is_described() {
        let image = json!({"RepoTags": ["app:1"], "Config": {"ExposedPorts": {"443/tcp": {}, "80/tcp": {}}}});
        let make = |values: Value| creation(&image, "sha256:1", &values);
        assert_eq!(
            make(json!({"port": "8080", "volume": "C:\\data:/data, b:/b", "env": "A=1, B=2,"})).unwrap(),
            json!({
                "Image": "app:1", "Env": ["A=1", "B=2"],
                "HostConfig": {"PortBindings": {"80/tcp": [{"HostPort": "8080"}]}, "Binds": ["C:\\data:/data", "b:/b"]},
            })
        );
        let default = make(json!({})).unwrap();
        assert_eq!(default["HostConfig"]["PortBindings"]["443/tcp"][0]["HostPort"], "443");
        assert!(default.get("Env").is_none());
        for bad in [json!({"port": "0"}), json!({"port": "http"}), json!({"port": "70000"}), json!({"port": "1,2,3"}), json!({"volume": "data"})] {
            assert!(make(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(creation(&json!({}), "sha256:1", &json!({})).unwrap()["Image"], "sha256:1");
    }

    #[test]
    fn a_digest_ignores_action_ids_only() {
        let root = |action: &str, title: &str| ui::list_item("a", title, "", None, vec![action.to_owned()]);
        assert_eq!(digest(&root("a-1", "web")), digest(&root("a-2", "web")));
        assert_ne!(digest(&root("a-1", "web")), digest(&root("a-1", "db")));
    }
}
