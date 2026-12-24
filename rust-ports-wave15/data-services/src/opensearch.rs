//! OpenSearch: a request console, ready-made requests, index search, history and connections.
mod console;
mod wire;

use crate::{
    kit::{self, array, copy, danger, icon, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View},
    secrets,
};
use console::Request;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use wire::Connection;

const CONNECTIONS: &str = "connections";
const HISTORY: &str = "history";
const FROM_SETTINGS: &str = "preferences";
const KEPT: usize = 100;
const LONGEST_BODY: usize = 64 * 1024;

/// Group, title, path and what it tells.
const PRESETS: [(&str, &str, &str, &str); 13] = [
    ("Cluster", "Cluster Health", "/_cluster/health", "Is everything allocated"),
    ("Cluster", "Cluster Stats", "/_cluster/stats", "Size, versions and memory"),
    ("Cluster", "Cluster Settings", "/_cluster/settings?include_defaults=true", "Including defaults"),
    ("Cluster", "Nodes", "/_nodes", "Configuration of every node"),
    ("Cluster", "Tasks", "/_tasks?detailed=true", "What is running now"),
    ("Tables", "Cat Indices", "/_cat/indices?v&format=json&s=index", "Health, documents and size"),
    ("Tables", "Cat Shards", "/_cat/shards?v&format=json", "Which node holds which shard"),
    ("Tables", "Cat Nodes", "/_cat/nodes?v&format=json", "Load, heap and roles"),
    ("Indices", "Aliases", "/_alias", "Other names of indices"),
    ("Indices", "Index Templates", "/_index_template", "Applied to new indices"),
    ("Indices", "Component Templates", "/_component_template", "Parts of index templates"),
    ("Snapshots", "Snapshot Repositories", "/_snapshot", "Where backups go"),
    ("Plugins", "ISM Policies", "/_plugins/_ism/policies", "Index state management"),
];

struct OpenSearch {
    preferences: Value,
    command: String,
}

fn request_of(value: &Value) -> Request {
    Request { method: text(value, "method").into(), path: text(value, "path").into(), body: text(value, "body").into() }
}

fn status_color(status: u64) -> &'static str {
    match status {
        200..=299 => "green",
        300..=399 => "yellow",
        _ => "red",
    }
}

/// The entry goes to the front. Favorites are kept beyond the limit.
fn remember(list: &[Value], entry: Value) -> Vec<Value> {
    let mut plain = 0;
    std::iter::once(&entry)
        .chain(list)
        .filter(|e| {
            plain += usize::from(e["favorite"] != true);
            e["favorite"] == true || plain <= KEPT
        })
        .cloned()
        .collect()
}

/// Adds or replaces a connection, so that exactly one is the default.
fn put_connection(list: &[Value], saved: Value) -> Vec<Value> {
    let mut list = list.to_vec();
    if saved["isDefault"] == true {
        list.iter_mut().for_each(|c| c["isDefault"] = json!(false));
    }
    match list.iter_mut().find(|c| c["id"] == saved["id"]) {
        Some(place) => *place = saved,
        None => list.push(saved),
    }
    one_default(list)
}

fn one_default(mut list: Vec<Value>) -> Vec<Value> {
    if !list.iter().any(|c| c["isDefault"] == true) {
        if let Some(first) = list.first_mut() {
            first["isDefault"] = json!(true);
        }
    }
    list
}

impl OpenSearch {
    async fn connections(&self, ctx: &ExtensionContext) -> Result<Vec<Connection>, Fault> {
        let saved = secrets::load(ctx, CONNECTIONS).await?;
        let list: Vec<Connection> = array(&saved["list"]).iter().cloned().map(Connection).collect();
        Ok(if list.is_empty() { Connection::from_settings(&self.preferences).into_iter().collect() } else { list })
    }

    async fn connection(&self, ctx: &ExtensionContext, id: &str) -> Result<Connection, Fault> {
        let found = self.connections(ctx).await?.into_iter().find(|c| c.get("id") == id);
        found.ok_or_else(|| Fault::titled("Connection Not Found", "This connection was removed. Choose another one."))
    }

    /// Sends the request once, writes it down and answers with a result screen. The user is
    /// asked first if it may change something; `None` means they declined.
    async fn run(&self, ctx: &ExtensionContext, id: &str, request: Request) -> Result<Option<Value>, Fault> {
        let connection = self.connection(ctx, id).await?;
        if request.changes() {
            let message = format!("This can change or delete data in {}.", connection.get("name"));
            if !kit::confirm(ctx, &format!("Send {}?", ui::clean_line(&request.title(), 150)), &message, "Send").await? {
                return Ok(None);
            }
        }
        let mut screen = json!({
            "name": "result", "connection": connection.brief(), "method": request.method, "path": request.path, "body": request.body,
        });
        match connection.send(&request.method, &request.path, request.body()).await {
            Ok(answer) => {
                let entry = json!({
                    "id": format!("h{}", chrono::Utc::now().timestamp_micros()), "at": chrono::Utc::now().to_rfc3339(),
                    "connection": id, "connectionName": connection.get("name"),
                    "method": request.method, "path": request.path, "body": request.body, "status": answer.status, "favorite": false,
                });
                screen["status"] = json!(answer.status);
                screen["millis"] = json!(answer.millis);
                screen["text"] = json!(answer.text);
                if request.body.len() <= LONGEST_BODY {
                    // The answer is here; a full disk must not hide it.
                    let _ = sdk::update_store(ctx, HISTORY, move |store| {
                        store["list"] = json!(remember(array(&store["list"]), entry));
                        Ok(())
                    })
                    .await;
                }
            }
            Err(error) => screen["error"] = json!(error),
        }
        Ok(Some(screen))
    }

    async fn show(&self, ctx: &ExtensionContext, id: &str, request: Request) -> Result<After, Fault> {
        Ok(self.run(ctx, id, request).await?.map_or(After::Stay, After::Push))
    }

    fn none(view: &mut View, title: &str) -> Page {
        let actions = [
            view.action("Add Connection", "push", json!({"name": "connection"})),
            view.action("Open Settings", "settings", Value::Null),
        ];
        let empty = ui::empty("List.EmptyView", "Connect a Cluster", "Add a connection, or enter an address in the extension settings.", &actions);
        Page::new(title, kit::list(vec![empty], json!({})))
    }

    fn chosen(screen: &Value) -> &str {
        let list = array(&screen["connections"]);
        let picked = list.iter().find(|c| c["id"] == screen["connection"]);
        picked.or(list.iter().find(|c| c["isDefault"] == true)).or(list.first()).map(|c| text(c, "id")).unwrap_or_default()
    }

    fn picker(screen: &Value, view: &mut View, reload: bool) -> Value {
        let options: Vec<(&str, &str)> = array(&screen["connections"]).iter().map(|c| (text(c, "id"), text(c, "name"))).collect();
        kit::choice(view, "Connection", "connection", Self::chosen(screen), reload, &options)
    }

    fn connection_field(screen: &Value) -> Value {
        let options: Vec<Value> = array(&screen["connections"]).iter().map(|c| json!([c["id"], c["name"]])).collect();
        kit::field("Dropdown", "connectionId", "Connection", screen, json!(Self::chosen(screen)), json!({"options": options}))
    }

    fn draw_console(screen: &Value, view: &mut View) -> Page {
        let send = view.submit("Send Request", "console", Value::Null);
        let extra = json!({
            "placeholder": "GET posts/_search\n{\n  \"query\": { \"match_all\": {} }\n}", "required": true,
            "info": "The first line is a method and a path. A JSON body may follow.",
        });
        let fields = vec![Self::connection_field(screen), kit::field("TextArea", "request", "Request", screen, json!(""), extra)];
        Page::new("Console", kit::form(fields, vec![send]))
    }

    fn draw_explorer(screen: &Value, view: &mut View) -> Page {
        let send = view.submit("Send Request", "explore", Value::Null);
        let methods: Vec<Value> = console::METHODS.iter().map(|m| json!([m, m])).collect();
        let fields = vec![
            Self::connection_field(screen),
            kit::field("Dropdown", "method", "Method", screen, json!("GET"), json!({"options": methods})),
            kit::field("TextField", "path", "Path", screen, json!(""), json!({"placeholder": "/_cluster/health", "required": true})),
            kit::field("TextArea", "body", "Body", screen, json!(""), json!({"placeholder": "{\n  \"query\": { \"match_all\": {} }\n}"})),
        ];
        Page::new("API Explorer", kit::form(fields, vec![send]))
    }

    fn draw_palette(screen: &Value, view: &mut View) -> Page {
        let mut groups: Vec<(&str, Vec<Value>)> = vec![];
        for (group, title, path, about) in PRESETS {
            let to = json!({"method": "GET", "path": path, "body": "", "connection": Self::chosen(screen)});
            let actions = vec![
                view.action("Run", "run", to),
                copy(view, "Copy for Dev Tools", &format!("GET {path}"), "Request copied"),
            ];
            let row = Row { id: path, title, subtitle: about, icon: icon("terminal", "blue"), keywords: vec![path.into()], actions, ..Row::default() }.build();
            match groups.last_mut().filter(|(name, _)| *name == group) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((group, vec![row])),
            }
        }
        let sections = groups.into_iter().map(|(name, rows)| ui::section(name, rows)).collect();
        let picker = Self::picker(screen, view, false);
        Page::new("Command Palette", kit::list(sections, json!({"searchBarAccessory": picker, "searchBarPlaceholder": "Find a request"})))
    }

    fn draw_indices(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let id = Self::chosen(screen);
        let mut children: Vec<Value> = array(&screen["indices"])
            .iter()
            .filter_map(Value::as_str)
            .take(2000)
            .map(|index| {
                let actions = vec![
                    view.action("Search Index", "push", json!({"name": "query", "connection": id, "index": index})),
                    view.action("Show Mapping", "run", json!({"method": "GET", "path": format!("/{}/_mapping", enc(index)), "body": "", "connection": id})),
                    copy(view, "Copy Name", index, "Name copied"),
                    again.clone(),
                ];
                Row { id: index, title: index, icon: icon("layers", "blue"), actions, ..Row::default() }.build()
            })
            .collect();
        if children.is_empty() {
            let problem = text(screen, "problem");
            let (title, about) = if problem.is_empty() { ("No Indices", "This cluster has no indices yet.") } else { ("Could Not Read the Indices", problem) };
            children.push(ui::empty("List.EmptyView", title, about, &[again]));
        }
        let picker = Self::picker(screen, view, true);
        Page::new("Search", kit::list(children, json!({"searchBarAccessory": picker, "searchBarPlaceholder": "Find an index"})))
    }

    fn draw_query(screen: &Value, view: &mut View) -> Page {
        let index = text(screen, "index");
        let send = view.submit("Run Search", "query", Value::Null);
        let info = "The value of \"query\" in the request.";
        let mut fields = vec![
            kit::field("TextArea", "query", "Query", screen, json!("{ \"match_all\": {} }"), json!({"info": info})),
            kit::field("TextField", "size", "Results", screen, json!("10"), json!({})),
        ];
        if !text(screen, "fields").is_empty() {
            fields.push(kit::describe("Fields", text(screen, "fields")));
        }
        Page::new(format!("Search {index}"), kit::form(fields, vec![send]))
    }

    fn draw_result(screen: &Value, view: &mut View) -> Page {
        let request = request_of(screen);
        let mut actions = vec![];
        let mut rows = vec![("Request", request.title()), ("Connection", show(&screen["connection"]["name"]))];
        let raw = screen["raw"] == true;
        let markdown = if let Some(error) = screen["error"].as_str() {
            format!("# No Answer\n\n{}", ui::escape_markdown(error))
        } else {
            let status = screen["status"].as_u64().unwrap_or(0);
            rows.insert(0, ("Status", status.to_string()));
            rows.insert(1, ("Duration", format!("{} ms", show(&screen["millis"]))));
            let answer = text(screen, "text");
            let failed = if status_color(status) == "red" { format!("# The Cluster Answered With an Error ({status})\n\n") } else { String::new() };
            if answer.trim().is_empty() {
                format!("{failed}The answer has no content.")
            } else {
                actions.push(view.action(if raw { "Show Formatted" } else { "Show Raw" }, "raw", Value::Null));
                actions.push(view.action("Copy Formatted", "copy-result", "pretty"));
                actions.push(view.action("Copy Raw", "copy-result", "raw"));
                let shown = if raw { answer.to_owned() } else { console::pretty(answer) };
                format!("{failed}{}", kit::code(&shown, 300_000))
            }
        };
        let again = json!({"method": request.method, "path": request.path, "body": request.body, "connection": screen["connection"]["id"]});
        actions.push(view.action("Run Again", "again", again));
        kit::key(view, "r");
        actions.push(view.action("Copy as curl", "copy-result", "curl"));
        actions.push(copy(view, "Copy for Dev Tools", &request.dev_tools(), "Request copied"));
        Page::new(ui::clean_line(&request.title(), 120), kit::detail(&markdown, &rows, actions))
    }

    fn draw_history(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let clear = danger(view, "Clear History", "history-clear", Value::Null);
        let (mut liked, mut recent) = (vec![], vec![]);
        for e in array(&screen["history"]) {
            let request = request_of(e);
            let favorite = e["favorite"] == true;
            let status = e["status"].as_u64().unwrap_or(0);
            let to = json!({"method": request.method, "path": request.path, "body": request.body, "connection": e["connection"]});
            let actions = vec![
                view.action("Run Again", "run", to),
                view.action(if favorite { "Remove From Favorites" } else { "Add to Favorites" }, "history-like", e["id"].clone()),
                copy(view, "Copy for Dev Tools", &request.dev_tools(), "Request copied"),
                danger(view, "Delete Entry", "history-delete", e["id"].clone()),
                clear.clone(),
                again.clone(),
            ];
            let row = Row {
                id: text(e, "id"),
                title: &request.title(),
                subtitle: &ui::clean_line(&request.body, 120),
                icon: icon(if favorite { "star" } else { "clock" }, if favorite { "yellow" } else { "gray" }),
                accessories: vec![kit::note(text(e, "connectionName")), tag(status.to_string(), status_color(status)), kit::note(stamp(text(e, "at")))],
                actions,
                ..Row::default()
            }
            .build();
            if favorite { liked.push(row) } else { recent.push(row) }
        }
        let mut children = vec![];
        for (title, rows) in [("Favorites", liked), ("Recent", recent)] {
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Requests Yet", "Requests you send with the other commands appear here.", &[again]));
        }
        Page::new("Query History", kit::list(children, json!({"searchBarPlaceholder": "Find a request"})))
    }

    fn draw_connections(screen: &Value, view: &mut View) -> Page {
        let add = view.action("Add Connection", "push", json!({"name": "connection"}));
        kit::key(view, "n");
        let mut children = vec![];
        for c in array(&screen["connections"]) {
            let (id, usual) = (text(c, "id"), c["isDefault"] == true);
            let fixed = id == FROM_SETTINGS;
            let mut actions = vec![];
            if fixed {
                actions.push(view.action("Open Settings", "settings", Value::Null));
            } else {
                actions.push(view.action("Edit Connection", "push", json!({"name": "connection", "old": c, "auth": c["auth"]})));
            }
            actions.push(view.action("Check Connection", "check", json!(id)));
            if !usual {
                actions.push(view.action("Use as Default", "connection-default", c.clone()));
            }
            actions.push(add.clone());
            if !fixed {
                actions.push(danger(view, "Remove Connection", "connection-remove", c.clone()));
            }
            children.push(
                Row {
                    id,
                    title: text(c, "name"),
                    subtitle: text(c, "url"),
                    icon: icon("plug", if usual { "green" } else { "gray" }),
                    accessories: vec![
                        tag(if usual { "Default" } else { "" }, "green"),
                        tag(if fixed { "From Settings" } else { "" }, "blue"),
                        tag(if c["ignoreCerts"] == true { "Certificate Not Checked" } else { "" }, "orange"),
                        kit::note(if c["auth"] == "sigv4" { "AWS SigV4" } else { "Basic" }),
                    ],
                    actions,
                    ..Row::default()
                }
                .build(),
            );
        }
        if children.is_empty() {
            return Self::none(view, "Connections");
        }
        Page::new("Connections", kit::list(children, json!({"searchBarPlaceholder": "Find a connection"})))
    }

    fn draw_connection_form(screen: &Value, view: &mut View) -> Page {
        let old = &screen["old"];
        let edit = old.is_object();
        let actions = vec![view.submit("Save Connection", "connection-save", Value::Null), view.submit("Test Connection", "connection-test", Value::Null)];
        let aws = screen["auth"] == "sigv4";
        let was = |key: &str| json!(text(old, key));
        let secret = if edit { "Leave empty to keep the saved one." } else { "" };
        let switch = view.callback("set", json!({"key": "auth"}));
        let auth = if aws { "sigv4" } else { "basic" };
        let mut fields = vec![
            kit::field("TextField", "name", "Name", screen, was("name"), json!({"placeholder": "Optional; the host name otherwise"})),
            kit::field("TextField", "url", "Address", screen, was("url"), json!({"placeholder": "https://search.example.com", "required": true})),
            ui::node(
                "Form.Dropdown",
                json!({"id": "auth", "title": "Sign-in", "value": auth, "actionId": switch}),
                [("basic", "User Name and Password"), ("sigv4", "AWS SigV4")]
                    .iter()
                    .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
                    .collect(),
            ),
        ];
        if aws {
            let services = json!({"options": [["es", "Managed OpenSearch"], ["aoss", "Serverless"]]});
            let service = if old["awsService"] == "aoss" { "aoss" } else { "es" };
            fields.push(kit::field("TextField", "awsRegion", "Region", screen, was("awsRegion"), json!({"placeholder": "us-east-1"})));
            fields.push(kit::field("Dropdown", "awsService", "Service", screen, json!(service), services));
            fields.push(kit::field("TextField", "awsAccessKeyId", "Access Key ID", screen, was("awsAccessKeyId"), json!({})));
            fields.push(kit::field("PasswordField", "awsSecretAccessKey", "Secret Access Key", screen, json!(""), json!({"info": secret})));
            fields.push(kit::field("PasswordField", "awsSessionToken", "Session Token", screen, json!(""), json!({"info": "Only for temporary keys. It is replaced together with the secret key."})));
        } else {
            fields.push(kit::field("TextField", "username", "User Name", screen, was("username"), json!({"placeholder": "Optional"})));
            fields.push(kit::field("PasswordField", "password", "Password", screen, json!(""), json!({"info": secret})));
        }
        let flag = |key: &str| json!(old[key] == true);
        fields.push(kit::field("Checkbox", "ignoreCerts", "", screen, flag("ignoreCerts"), json!({"label": "Do not check the certificate (not recommended)"})));
        fields.push(kit::field("Checkbox", "isDefault", "", screen, flag("isDefault"), json!({"label": "Use as default connection"})));
        Page::new(if edit { "Edit Connection" } else { "Add Connection" }, kit::form(fields, actions))
    }

    /// The connection in the form, completed with the saved secrets of the one being edited.
    async fn form_connection(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<Connection, Fault> {
        let form = &payload["formValues"];
        let get = |key: &str| text(form, key).trim().to_owned();
        let old = match screen["old"]["id"].as_str() {
            Some(id) => self.connection(ctx, id).await?.0,
            None => Value::Null,
        };
        let aws = get("auth") == "sigv4";
        let url = get("url");
        let mut errors = vec![];
        let host = match wire::address(&url) {
            Ok(url) => url.host_str().unwrap_or_default().to_owned(),
            Err(error) => {
                errors.push(("url", error.to_owned()));
                String::new()
            }
        };
        let name = ui::clean_line(&get("name"), 100);
        let id = old["id"].as_str().map_or_else(|| format!("c{}", chrono::Utc::now().timestamp_micros()), str::to_owned);
        let mut made = json!({
            "id": id, "name": if name.is_empty() { host } else { name }, "url": url, "auth": if aws { "sigv4" } else { "basic" },
            "ignoreCerts": form["ignoreCerts"] == true, "isDefault": form["isDefault"] == true,
        });
        // Passwords may have spaces at their ends.
        let typed = |key: &str| text(form, key).to_owned();
        if aws {
            for key in ["awsRegion", "awsAccessKeyId"] {
                if get(key).is_empty() {
                    errors.push((key, "This is needed for AWS SigV4".into()));
                }
                made[key] = json!(get(key));
            }
            made["awsService"] = json!(if get("awsService") == "aoss" { "aoss" } else { "es" });
            let keep = typed("awsSecretAccessKey").is_empty();
            made["awsSecretAccessKey"] = if keep { json!(text(&old, "awsSecretAccessKey")) } else { json!(get("awsSecretAccessKey")) };
            // A session token belongs to one secret key.
            made["awsSessionToken"] = if keep && get("awsSessionToken").is_empty() { json!(text(&old, "awsSessionToken")) } else { json!(get("awsSessionToken")) };
            if text(&made, "awsSecretAccessKey").is_empty() {
                errors.push(("awsSecretAccessKey", "Enter the secret key".into()));
            }
        } else {
            made["username"] = json!(get("username"));
            let keep = typed("password").is_empty() && !get("username").is_empty();
            made["password"] = if keep { json!(text(&old, "password")) } else { json!(typed("password")) };
        }
        screen["auth"] = made["auth"].clone();
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        Ok(Connection(made))
    }

    async fn check(connection: &Connection) -> Result<After, Fault> {
        let answer = connection.send("GET", "/", None).await.map_err(|e| Fault::titled("No Connection", e))?;
        if !(200..300).contains(&answer.status) {
            let why = if matches!(answer.status, 401 | 403) { "The cluster refused the sign-in" } else { "The cluster answered with an error" };
            return Err(Fault::titled("No Connection", format!("{why} (HTTP {}).", answer.status)));
        }
        let info: Value = serde_json::from_str(&answer.text).unwrap_or_default();
        let facts = [show(&info["cluster_name"]), show(&info["version"]["number"])];
        let facts: Vec<&str> = facts.iter().map(String::as_str).filter(|s| !s.is_empty()).collect();
        Ok(After::Said("Connected".into(), if facts.is_empty() { connection.get("name").into() } else { facts.join(", ") }))
    }

    async fn change_connections(ctx: &ExtensionContext, change: impl FnOnce(&[Value]) -> Vec<Value> + Send + 'static) -> Result<(), Fault> {
        secrets::update(ctx, CONNECTIONS, move |store| {
            let list = change(array(&store["list"]));
            store["list"] = json!(list);
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn change_history(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), Fault> {
        sdk::update_store(ctx, HISTORY, move |store| {
            let mut list = array(&store["list"]).to_vec();
            change(&mut list);
            store["list"] = json!(list);
            Ok(())
        })
        .await?;
        Ok(())
    }
}

impl App for OpenSearch {
    fn home(&self, _payload: &Value) -> Value {
        let name = match self.command.as_str() {
            "api-explorer" => "explorer",
            "command-palette" => "palette",
            "search" => "indices",
            "query-history" => "history",
            "manage-connections" => "connections",
            _ => "console",
        };
        json!({"name": name})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let name = text(screen, "name").to_owned();
        if matches!(name.as_str(), "console" | "explorer" | "palette" | "indices" | "connections") {
            screen["connections"] = self.connections(ctx).await?.iter().map(Connection::brief).collect();
        }
        match name.as_str() {
            "indices" if !array(&screen["connections"]).is_empty() => {
                screen["problem"] = json!("");
                screen["indices"] = json!([]);
                let connection = self.connection(ctx, Self::chosen(screen)).await?;
                // The list stays, so that another connection can be chosen.
                match connection.send("GET", "/_cat/indices?format=json&h=index&s=index", None).await {
                    Ok(answer) if (200..300).contains(&answer.status) => match serde_json::from_str::<Value>(&answer.text) {
                        Ok(Value::Array(rows)) => screen["indices"] = rows.iter().map(|r| r["index"].clone()).filter(|n| !show(n).is_empty()).collect(),
                        _ => screen["problem"] = json!("The answer is not a list of indices. Check the address."),
                    },
                    Ok(answer) if matches!(answer.status, 401 | 403) => screen["problem"] = json!(format!("The cluster refused the sign-in (HTTP {}).", answer.status)),
                    Ok(answer) => screen["problem"] = json!(format!("The cluster answered with HTTP {}.", answer.status)),
                    Err(error) => screen["problem"] = json!(error),
                }
            }
            "query" => {
                // Only a hint; the search works without it.
                let connection = self.connection(ctx, text(screen, "connection")).await?;
                if let Ok(answer) = connection.send("GET", &format!("/{}/_mapping", enc(text(screen, "index"))), None).await {
                    let fields = console::fields(&serde_json::from_str(&answer.text).unwrap_or_default());
                    let more = if fields.len() > 40 { format!(" and {} more", fields.len() - 40) } else { String::new() };
                    let names: Vec<String> = fields.iter().take(40).map(|(name, kind)| format!("{name} ({kind})")).collect();
                    screen["fields"] = json!(format!("{}{more}", names.join(", ")));
                }
            }
            "history" => screen["history"] = sdk::read_store(ctx, HISTORY).await?["list"].take(),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let name = text(screen, "name");
        if matches!(name, "console" | "explorer" | "palette" | "indices") && array(&screen["connections"]).is_empty() {
            return Self::none(view, "OpenSearch");
        }
        match name {
            "explorer" => Self::draw_explorer(screen, view),
            "palette" => Self::draw_palette(screen, view),
            "indices" => Self::draw_indices(screen, view),
            "query" => Self::draw_query(screen, view),
            "result" => Self::draw_result(screen, view),
            "history" => Self::draw_history(screen, view),
            "connections" => Self::draw_connections(screen, view),
            "connection" => Self::draw_connection_form(screen, view),
            _ => Self::draw_console(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let name = text(&data, "name").to_owned();
        match verb {
            "console" => match Request::parse(text(form, "request")) {
                Ok(request) => {
                    kit::typed(screen, payload);
                    self.show(ctx, text(form, "connectionId"), request).await
                }
                Err(error) => Err(kit::invalid(screen, payload, &[("request", error)])),
            },
            "explore" => match Request::new(text(form, "method"), text(form, "path"), text(form, "body")) {
                Ok(request) => {
                    kit::typed(screen, payload);
                    self.show(ctx, text(form, "connectionId"), request).await
                }
                Err(error) => Err(kit::invalid(screen, payload, &[(if error.contains("body") { "body" } else { "path" }, error)])),
            },
            "query" => {
                let query = match text(form, "query").trim() {
                    "" => Ok(json!({"match_all": {}})),
                    raw => serde_json::from_str::<Value>(raw).ok().filter(Value::is_object).ok_or("The query must be a JSON object"),
                };
                let size = text(form, "size").trim();
                let size = if size.is_empty() { Ok(10) } else { size.parse::<u32>().ok().filter(|n| *n <= 10_000).ok_or("Enter a number up to 10000") };
                let (query, size) = match (query, size) {
                    (Ok(query), Ok(size)) => (query, size),
                    (Err(error), _) => return Err(kit::invalid(screen, payload, &[("query", error.into())])),
                    (_, Err(error)) => return Err(kit::invalid(screen, payload, &[("size", error.into())])),
                };
                kit::typed(screen, payload);
                let body = json!({"query": query, "size": size}).to_string();
                let request = Request::new("POST", &format!("/{}/_search", enc(text(screen, "index"))), &body)?;
                self.show(ctx, text(screen, "connection"), request).await
            }
            "run" => self.show(ctx, text(&data, "connection"), request_of(&data)).await,
            "again" => {
                if let Some(result) = self.run(ctx, text(&data, "connection"), request_of(&data)).await? {
                    *screen = result;
                    return Ok(After::Redraw);
                }
                Ok(After::Stay)
            }
            "raw" => {
                screen["raw"] = json!(screen["raw"] != true);
                Ok(After::Redraw)
            }
            "copy-result" => {
                let (copied, said) = match data.as_str() {
                    Some("curl") => (request_of(screen).curl(&self.connection(ctx, text(&screen["connection"], "id")).await?), "curl command copied, without the password"),
                    Some("raw") => (text(screen, "text").to_owned(), "Answer copied"),
                    _ => (console::pretty(text(screen, "text")), "Answer copied"),
                };
                Ok(After::Reply(ui::copy_text(ctx, &copied, said).await?))
            }
            "history-like" => {
                Self::change_history(ctx, move |list| {
                    if let Some(entry) = list.iter_mut().find(|e| e["id"] == data) {
                        entry["favorite"] = json!(entry["favorite"] != true);
                    }
                })
                .await?;
                Ok(After::Reload)
            }
            "history-delete" => {
                if !kit::confirm(ctx, "Delete this entry?", "The request disappears from the history. Nothing is sent to the cluster.", "Delete").await? {
                    return Ok(After::Stay);
                }
                Self::change_history(ctx, move |list| list.retain(|e| e["id"] != data)).await?;
                Ok(After::Reload)
            }
            "history-clear" => {
                if !kit::confirm(ctx, "Clear the history?", "All requests except favorites are deleted from this list.", "Clear").await? {
                    return Ok(After::Stay);
                }
                Self::change_history(ctx, |list| list.retain(|e| e["favorite"] == true)).await?;
                Ok(After::Reload)
            }
            "check" => Self::check(&self.connection(ctx, data.as_str().unwrap_or_default()).await?).await,
            "connection-test" => Self::check(&self.form_connection(ctx, payload, screen).await?).await,
            "connection-save" => {
                let made = self.form_connection(ctx, payload, screen).await?;
                let name = made.get("name").to_owned();
                Self::change_connections(ctx, move |list| put_connection(list, made.0)).await?;
                Ok(After::Done("Connection Saved".into(), name))
            }
            "connection-default" => {
                Self::change_connections(ctx, move |list| {
                    let mut list = list.to_vec();
                    list.iter_mut().for_each(|c| c["isDefault"] = json!(c["id"] == data["id"]));
                    one_default(list)
                })
                .await?;
                Ok(After::Changed("Default Connection".into(), name))
            }
            "connection-remove" => {
                if !kit::confirm(ctx, &format!("Remove {name}?"), "Its address and sign-in are deleted from this computer. The cluster is not touched.", "Remove").await? {
                    return Ok(After::Stay);
                }
                Self::change_connections(ctx, move |list| one_default(list.iter().filter(|c| c["id"] != data["id"]).cloned().collect())).await?;
                Ok(After::Changed("Connection Removed".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = OpenSearch { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_is_limited_but_keeps_favorites() {
        let mut list: Vec<Value> = (0..KEPT).map(|i| json!({"id": i})).collect();
        list.push(json!({"id": "liked", "favorite": true}));
        let kept = remember(&list, json!({"id": "new"}));
        assert_eq!(kept.len(), KEPT + 1);
        assert_eq!((&kept[0]["id"], &kept[KEPT]["id"], &kept[KEPT - 1]["id"]), (&json!("new"), &json!("liked"), &json!(98)));
    }

    #[test]
    fn there_is_always_one_default_connection() {
        let defaults = |list: &[Value]| list.iter().filter(|c| c["isDefault"] == true).map(|c| c["id"].to_string()).collect::<String>();
        let one = put_connection(&[], json!({"id": 1}));
        assert_eq!(defaults(&one), "1");
        let two = put_connection(&one, json!({"id": 2, "isDefault": true}));
        assert_eq!(defaults(&two), "2");
        let two = put_connection(&two, json!({"id": 2, "isDefault": false, "name": "x"}));
        assert_eq!((defaults(&two), two.len()), ("1".into(), 2));
        assert!(one_default(vec![]).is_empty());
    }
}
