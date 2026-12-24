//! Daytona: sandboxes, snapshots and code that runs in a sandbox of its own.
//!
//! A new sandbox or snapshot is ready some time after the request. Its screen is renewed until
//! then. Only what needs a running sandbox waits inside the call.
use crate::kit::{self, array, copy, danger, icon, note, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const DEFAULT_API: &str = "https://app.daytona.io/api";
const DOCS: &str = "https://www.daytona.io/docs";
/// The label by which Daytona knows the language of a sandbox.
const LANGUAGE_LABEL: &str = "code-toolbox-language";
const TERMINAL_PORT: u16 = 22222;
const LANGUAGES: [(&str, &str); 3] = [("python", "Python"), ("typescript", "TypeScript"), ("javascript", "JavaScript")];
const POLL: u64 = 2000;

struct Client {
    key: String,
    api: String,
    target: Option<&'static str>,
}

fn said(body: &Value) -> String {
    match &body["message"] {
        Value::Array(parts) => parts.iter().map(show).collect::<Vec<_>>().join("; "),
        other => show(other),
    }
}

fn api_address(preferences: &Value) -> Result<String, Fault> {
    let raw = Some(text(preferences, "apiUrl").trim()).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_API);
    kit::server_address(raw).map_err(|error| Fault::setup("Check the API URL", error, None))
}

/// The dashboard belongs to the same server as the API.
fn dashboard(api: &str, path: &str) -> String {
    let base = api.strip_suffix("/api").unwrap_or(api);
    format!("{base}/dashboard{path}")
}

impl Client {
    fn new(preferences: &Value) -> Result<Self, Fault> {
        let api = api_address(preferences)?;
        let keys = dashboard(&api, "/keys");
        Ok(Self {
            key: kit::setting(preferences, "apiKey", "API key", ("Get an API Key", &keys))?,
            api,
            target: match text(preferences, "target") {
                "us" => Some("us"),
                "eu" => Some("eu"),
                _ => None,
            },
        })
    }

    fn request(&self, method: Method, path: &str) -> web::Request {
        kit::reach(web::Request::new(method, format!("{}/{path}", self.api))).bearer(&self.key).timeout(30)
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let reply = kit::read(|| self.request(Method::GET, path)).await?;
        Ok(kit::accepted(reply, said)?.json()?)
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let mut request = self.request(method, path).timeout(60);
        if let Some(body) = body {
            request = request.body(web::Body::Json(body));
        }
        Ok(kit::accepted(kit::write(request).await?, said)?.json().unwrap_or_default())
    }

    async fn sandbox(&self, id: &str) -> Result<Value, Fault> {
        self.get(&format!("sandbox/{}", enc(id))).await
    }

    async fn create(&self, mut body: Value) -> Result<Value, Fault> {
        if let Some(target) = self.target {
            body["target"] = json!(target);
        }
        let made = self.send(Method::POST, "sandbox", Some(body)).await?;
        if text(&made, "id").is_empty() {
            return Err("Daytona did not say which sandbox it created. Look in the dashboard.".into());
        }
        Ok(made)
    }

    /// Waits until the sandbox reaches a state, for at most a minute.
    async fn wait(&self, mut sandbox: Value, wanted: &str) -> Result<Value, Fault> {
        let pause = Duration::from_millis(if cfg!(feature = "fixture-network") { 20 } else { 1000 });
        for _ in 0..60 {
            let state = state(&sandbox);
            if state == wanted {
                return Ok(sandbox);
            }
            if matches!(state.as_str(), "error" | "build_failed" | "destroyed") {
                let why = show(&sandbox["errorReason"]);
                return Err(Fault::titled("The Sandbox Failed", if why.is_empty() { format!("Its state is {}.", kit::title_case(&state)) } else { why }));
            }
            tokio::time::sleep(pause).await;
            sandbox = self.sandbox(&show(&sandbox["id"])).await?;
        }
        Err(Fault::titled("Still Waiting", format!("The sandbox is not {wanted} yet. Look again in a moment.")))
    }

    async fn started(&self, sandbox: Value) -> Result<Value, Fault> {
        if state(&sandbox) == "started" {
            return Ok(sandbox);
        }
        let id = show(&sandbox["id"]);
        if !busy(&state(&sandbox)) {
            self.send(Method::POST, &format!("sandbox/{}/start", enc(&id)), None).await?;
        }
        self.wait(self.sandbox(&id).await?, "started").await
    }

    /// A signed address of the web terminal. Whoever has it can use the terminal.
    async fn terminal(&self, id: &str, seconds: u64) -> Result<String, Fault> {
        let path = format!("sandbox/{}/ports/{TERMINAL_PORT}/signed-preview-url?expiresInSeconds={seconds}", enc(id));
        let url = show(&self.get(&path).await?["url"]);
        web::safe_link(&url).ok_or_else(|| "Daytona sent no usable address for the terminal.".into())
    }

    async fn run(&self, sandbox: &Value, code: &str, language: &str) -> Result<Value, Fault> {
        let id = text(sandbox, "id");
        let mut proxy = text(sandbox, "toolboxProxyUrl").to_owned();
        if proxy.is_empty() {
            proxy = show(&self.get(&format!("sandbox/{}/toolbox-proxy-url", enc(id))).await?["url"]);
        }
        let proxy = kit::server_address(&proxy).map_err(|_| "Daytona sent no usable address for running code.")?;
        // The key goes along, so an encrypted connection must not become an open one.
        if proxy.starts_with("http://") && !self.api.starts_with("http://") {
            return Err("Daytona sent an address without encryption for running code.".into());
        }
        let request = web::Request::post(format!("{proxy}/{}/process/code-run", enc(id)), json!({"code": code, "language": language}));
        let reply = kit::write(kit::reach(request).bearer(&self.key).timeout(150)).await?;
        Ok(kit::accepted(reply, said)?.json()?)
    }
}

fn state(sandbox: &Value) -> String {
    let state = text(sandbox, "state").to_lowercase();
    if state.is_empty() { "unknown".into() } else { state }
}

/// The states that end on their own.
fn busy(state: &str) -> bool {
    matches!(
        state,
        "creating" | "restoring" | "destroying" | "starting" | "stopping" | "pending_build" | "building_snapshot" | "pulling_snapshot" | "archiving"
            | "resizing" | "snapshotting" | "forking" | "pausing" | "resuming" | "building" | "pending" | "pulling" | "removing"
    )
}

fn state_tag(state: &str) -> Value {
    tag(kit::title_case(state), match state {
        "started" | "active" => "green",
        "error" | "build_failed" => "red",
        "stopped" => "orange",
        s if busy(s) => "yellow",
        _ => "blue",
    })
}

fn title(thing: &Value) -> &str {
    Some(text(thing, "name")).filter(|n| !n.is_empty()).unwrap_or(text(thing, "id"))
}

fn last_used(sandbox: &Value) -> &Value {
    ["lastActivityAt", "updatedAt", "createdAt"].iter().map(|key| &sandbox[*key]).find(|v| v.is_string()).unwrap_or(&Value::Null)
}

/// The word after `keyword`, if `keyword` stands on its own in the line.
fn word_after<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let (before, after) = line.split_once(keyword)?;
    let alone = !before.ends_with(|c: char| c.is_alphanumeric() || c == '_') && after.starts_with(char::is_whitespace);
    alone.then(|| after.trim_start().split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default()).filter(|w| !w.is_empty())
}

/// Guesses the language by a few telling lines. Python if nothing tells.
fn detect(code: &str) -> &'static str {
    let typed = |line: &str| {
        let kinds = ["string", "number", "boolean", "unknown", "any", "void", "never", "Record<", "Array<"];
        line.split(':').skip(1).any(|rest| kinds.iter().any(|k| rest.trim_start().starts_with(k)))
    };
    let capital = |word: Option<&str>| word.is_some_and(|w| w.starts_with(char::is_uppercase));
    let lines = || code.lines().map(str::trim);
    if lines().any(|l| capital(word_after(l, "interface")) || (capital(word_after(l, "type")) && l.contains('=')) || typed(l) || l.contains(" as const") || l.contains(" satisfies ")) {
        return "typescript";
    }
    let script = |l: &str| {
        ["const", "let", "var", "function"].iter().any(|k| word_after(l, k).is_some()) || l.contains("console.log") || l.contains("require(") || l.contains("module.exports")
            || (l.starts_with("import ") && l.contains(['"', '\'']))
    };
    if lines().any(script) { "javascript" } else { "python" }
}

fn whole(form: &Value, key: &'static str, highest: u64) -> Result<Option<u64>, (&'static str, String)> {
    let raw = text(form, key).trim();
    if raw.is_empty() {
        return Ok(None);
    }
    match raw.parse::<u64>() {
        Ok(n) if (1..=highest).contains(&n) => Ok(Some(n)),
        _ => Err((key, format!("Enter a whole number from 1 to {highest}, or leave it empty"))),
    }
}

fn snapshot_name() -> String {
    let mut random = [0u8; 3];
    // Without random bytes the time alone still makes a new name.
    let _ = getrandom::fill(&mut random);
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    format!("snapshot-{}-{suffix}", chrono::Utc::now().timestamp_millis())
}

fn choices(options: &[(&str, &str)]) -> Vec<Value> {
    options.iter().map(|(value, label)| json!([value, label])).collect()
}

struct Daytona {
    preferences: Value,
    command: String,
}

impl Daytona {
    fn api(&self) -> String {
        api_address(&self.preferences).unwrap_or_else(|_| DEFAULT_API.into())
    }

    fn sandbox_link(&self, id: &str) -> String {
        dashboard(&self.api(), &format!("/sandboxes?sandboxId={}", enc(id)))
    }

    async fn all_sandboxes(&self, client: &Client) -> Result<Vec<Value>, Fault> {
        let (mut rows, mut cursor) = (vec![], String::new());
        while rows.len() < kit::MOST {
            let next = if cursor.is_empty() { String::new() } else { format!("&cursor={}", enc(&cursor)) };
            let page = client.get(&format!("sandbox?limit=100{next}")).await?;
            // Older servers answer with a plain list.
            let items = if page.is_array() { &page } else { &page["items"] };
            rows.extend(array(items).iter().cloned());
            let next = show(&page["nextCursor"]);
            if next.is_empty() || next == cursor {
                break;
            }
            cursor = next;
        }
        rows.sort_by(|a, b| last_used(b).as_str().cmp(&last_used(a).as_str()));
        Ok(rows)
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let rows = array(&screen["rows"]);
        let mut children: Vec<Value> = kit::cut_note(rows.len()).into_iter().collect();
        for sandbox in rows.iter().take(kit::MOST) {
            let (id, name, state) = (text(sandbox, "id"), title(sandbox), state(sandbox));
            let to = |verb: &str| json!({"act": verb, "id": id, "title": name});
            let mut actions = vec![];
            if state == "started" {
                actions.push(view.action("Stop Sandbox", "sandbox", to("stop")));
            } else if !busy(&state) {
                actions.push(view.action("Start Sandbox", "sandbox", to("start")));
            }
            actions.push(view.action("Open Web Terminal", "terminal", to("")));
            actions.push(view.action("Open in Dashboard", "open", self.sandbox_link(id)));
            actions.push(copy(view, "Copy Sandbox ID", id, "Sandbox ID copied"));
            if matches!(state.as_str(), "started" | "stopped") {
                actions.push(view.action("Archive Sandbox", "sandbox", to("archive")));
            }
            actions.push(danger(view, "Delete Sandbox", "sandbox", to("delete")));
            actions.push(again.clone());
            let keyword = |key: &str, unit: &str| format!("{}{unit}", show(&sandbox[key]));
            children.push(
                Row {
                    id,
                    title: name,
                    subtitle: if name == id { "" } else { id },
                    icon: icon("box", "blue"),
                    accessories: vec![note(stamp(last_used(sandbox))), state_tag(&state)],
                    keywords: vec![text(sandbox, "target").into(), keyword("cpu", "cpu"), keyword("memory", "gib"), keyword("disk", "gib")],
                    actions,
                }
                .build(),
            );
        }
        if children.is_empty() {
            let new = view.action("Create Sandbox", "push", json!({"name": "sandbox-form"}));
            children.push(ui::empty("List.EmptyView", "No Sandboxes", "Create one to see it here.", &[new, again]));
        }
        let mut page = Page::new("Daytona Sandboxes", kit::list(children, json!({"searchBarPlaceholder": "Search by name or ID"})));
        page.poll = rows.iter().any(|s| busy(&state(s))).then_some(POLL);
        page
    }

    fn draw_sandbox_form(screen: &Value, view: &mut View) -> Page {
        let on_off = || choices(&[("true", "Enabled"), ("false", "Disabled")]);
        let fields = vec![
            kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Optional"})),
            kit::field("Dropdown", "language", "Language", screen, json!("python"), json!({"options": choices(&LANGUAGES)})),
            kit::field("TextField", "snapshot", "Snapshot", screen, json!(""), json!({"placeholder": "Optional; name of a snapshot to start from"})),
            kit::field("Dropdown", "publicPreview", "Public Preview", screen, json!("false"), json!({"options": on_off(), "info": "Lets anyone open the web pages served in the sandbox."})),
            kit::field("Dropdown", "ephemeral", "Ephemeral", screen, json!("false"), json!({"options": on_off(), "info": "The sandbox is deleted as soon as it stops."})),
        ];
        let actions = vec![view.submit("Create Sandbox", "sandbox-create", Value::Null)];
        Page::new("Create Sandbox", kit::form(fields, actions))
    }

    fn draw_snapshot_form(screen: &Value, view: &mut View) -> Page {
        let number = |id: &str, title: &str, hint: &str| kit::field("TextField", id, title, screen, json!(""), json!({"placeholder": hint}));
        let fields = vec![
            kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Optional; a name is made up otherwise"})),
            kit::field("TextField", "image", "Base Image", screen, json!("daytonaio/sandbox:0.6.0"), json!({"required": true, "info": "A container image with a version, not \"latest\"."})),
            number("cpu", "CPU Cores", "Optional, such as 2"),
            number("memory", "Memory (GiB)", "Optional, such as 4"),
            number("disk", "Disk (GiB)", "Optional, such as 8"),
            kit::field("TextField", "entrypoint", "Entrypoint", screen, json!(""), json!({"placeholder": "Optional, separated by commas: /bin/bash,-lc,sleep infinity"})),
        ];
        let actions = vec![view.submit("Create Snapshot", "snapshot-create", Value::Null)];
        Page::new("Create Snapshot", kit::form(fields, actions))
    }

    fn draw_code_form(screen: &Value, view: &mut View) -> Page {
        let mut languages = vec![json!(["auto", "Detect"])];
        languages.extend(choices(&LANGUAGES));
        let fields = vec![
            kit::field("TextArea", "code", "Code", screen, json!(""), json!({"placeholder": "print(\"Hello\")", "required": true})),
            kit::field("Dropdown", "language", "Language", screen, json!("auto"), json!({"options": languages})),
            kit::describe("How it runs", "A new sandbox is created for this code and deleted afterwards."),
        ];
        let actions = vec![view.submit("Run Code", "code-run", Value::Null)];
        Page::new("Run Code", kit::form(fields, actions))
    }

    fn draw_terminal_form(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let options: Vec<Value> = array(&screen["rows"])
            .iter()
            .take(kit::MOST)
            .map(|s| json!([s["id"], format!("{} ({})", ui::clean_line(title(s), 100), kit::title_case(&state(s)))]))
            .collect();
        let Some(first) = options.first().map(|o| o[0].clone()) else {
            let new = view.action("Create Sandbox", "push", json!({"name": "sandbox-form"}));
            return Page::new("Web Terminal", kit::list(vec![ui::empty("List.EmptyView", "No Sandboxes", "Create a sandbox first.", &[new, again])], json!({})));
        };
        let fields = vec![
            kit::field("Dropdown", "sandboxId", "Sandbox", screen, first, json!({"options": options})),
            kit::field("Checkbox", "autoStart", "Start", screen, json!(true), json!({"label": "Start the sandbox if it is not running"})),
            kit::field("TextField", "expiresInSeconds", "Link Expires After (Seconds)", screen, json!("3600"), json!({"placeholder": "1 to 86400", "info": "Whoever has the link can use the terminal until then."})),
        ];
        let mut actions = vec![view.submit("Open Web Terminal", "terminal-open", Value::Null)];
        if let Some(url) = screen["url"].as_str() {
            actions.push(copy(view, "Copy Last Link", url, "Terminal link copied"));
        }
        actions.push(again);
        Page::new("Web Terminal", kit::form(fields, actions))
    }

    /// A new sandbox or snapshot, until it is ready.
    fn draw_made(&self, screen: &Value, view: &mut View) -> Page {
        let made = &screen["made"];
        let sandbox = screen["name"] == "made-sandbox";
        let (id, name, state) = (text(made, "id"), title(made), state(made));
        let link = if sandbox { self.sandbox_link(id) } else { dashboard(&self.api(), &format!("/snapshots?snapshotId={}", enc(id))) };
        let what = if sandbox { "Sandbox" } else { "Snapshot" };
        let mut actions = vec![view.action("Open in Dashboard", "open", link)];
        if sandbox {
            actions.push(view.action("Open Web Terminal", "terminal", json!({"id": id, "title": name})));
        }
        actions.push(copy(view, &format!("Copy {what} ID"), id, &format!("{what} ID copied")));
        actions.push(refresh(view));
        let why = show(&made["errorReason"]);
        let about = match state.as_str() {
            "started" | "active" => format!("The {} is ready.", what.to_lowercase()),
            s if busy(s) => format!("The {} is being prepared. This page is renewed until it is ready.", what.to_lowercase()),
            _ if !why.is_empty() => ui::escape_markdown(&why),
            other => format!("Its state is {}.", kit::title_case(other)),
        };
        let markdown = format!("# {}\n\n{about}", ui::escape_markdown(name));
        let mut rows = vec![("State", kit::title_case(&state)), ("ID", id.into())];
        let unit = |key: &str, unit: &str| Some(show(&made[key])).filter(|v| !v.is_empty()).map(|v| format!("{v}{unit}")).unwrap_or_default();
        rows.extend([
            (if sandbox { "Snapshot" } else { "Image" }, show(&made[if sandbox { "snapshot" } else { "imageName" }])),
            ("Target", show(&made["target"])),
            ("Processors", unit("cpu", " CPU")),
            ("Memory", unit(if sandbox { "memory" } else { "mem" }, " GiB")),
            ("Disk", unit("disk", " GiB")),
        ]);
        let mut page = Page::new(format!("New {what}"), kit::detail(&markdown, &rows, actions));
        page.poll = busy(&state).then_some(POLL);
        page
    }

    fn draw_result(screen: &Value, view: &mut View) -> Page {
        let output = text(screen, "output");
        let shown = if output.trim().is_empty() { "The code printed nothing.".into() } else { kit::code(output, 200_000) };
        let mut markdown = format!("# Output\n\n{shown}");
        if let Some(problem) = screen["leftover"].as_str() {
            markdown.push_str(&format!("\n\n**The sandbox could not be deleted.** {}", ui::escape_markdown(problem)));
        }
        let mut actions = vec![];
        if !output.is_empty() {
            actions.push(copy(view, "Copy Output", output, "Output copied"));
        }
        let language = LANGUAGES.iter().find(|l| screen["language"] == l.0).map(|l| l.1).unwrap_or_default();
        let rows = [("Exit Code", show(&screen["exit"])), ("Language", language.into()), ("Sandbox", show(&screen["sandbox"]))];
        Page::new("Result", kit::detail(&markdown, &rows, actions))
    }

    /// Runs the code and always tries to delete the sandbox, also after a failure.
    async fn run_code(client: &Client, form: &Value) -> Result<After, Fault> {
        let code = text(form, "code");
        let language = LANGUAGES.iter().map(|l| l.0).find(|l| form["language"] == *l).unwrap_or_else(|| detect(code));
        // Should this end before the clean-up, the sandbox stops after five idle minutes and is deleted.
        let sandbox = client.create(json!({"env": {}, "labels": {LANGUAGE_LABEL: language}, "autoStopInterval": 5, "autoDeleteInterval": 0})).await?;
        let id = show(&sandbox["id"]);
        let result = match client.wait(sandbox, "started").await {
            Ok(sandbox) => client.run(&sandbox, code, language).await,
            Err(fault) => Err(fault),
        };
        let cleanup = client.send(Method::DELETE, &format!("sandbox/{}", enc(&id)), None).await;
        let leftover = cleanup.err().map(|fault| fault.message);
        match result {
            Ok(result) => Ok(After::Push(json!({
                "name": "result", "language": language, "sandbox": id, "exit": result["exitCode"],
                "output": ui::bounded(text(&result, "result"), 1_000_000), "leftover": leftover,
            }))),
            Err(mut fault) => {
                if leftover.is_some() {
                    fault.message = format!("{} The sandbox {id} could not be deleted; delete it in the dashboard.", fault.message);
                }
                Err(fault)
            }
        }
    }

    async fn change(ctx: &ExtensionContext, client: &Client, data: &Value) -> Result<After, Fault> {
        let (act, id, name) = (text(data, "act"), text(data, "id"), text(data, "title"));
        let (question, about, done) = match act {
            "start" => ("", "", "Sandbox Starting"),
            "stop" => ("Stop", "Programs running in it are ended.", "Sandbox Stopping"),
            "archive" => ("Archive", "It is stopped first if it is running. Starting it again takes longer afterwards.", "Archiving Sandbox"),
            "delete" => ("Delete", "The sandbox and its files are deleted. This cannot be undone.", "Sandbox Deleted"),
            _ => return Err("Unknown action".into()),
        };
        if !question.is_empty() && !kit::confirm(ctx, &format!("{question} {name}?"), about, question).await? {
            return Ok(After::Stay);
        }
        let path = format!("sandbox/{}", enc(id));
        if act == "delete" {
            client.send(Method::DELETE, &path, None).await?;
            return Ok(After::Changed(done.into(), name.into()));
        }
        if act == "archive" {
            let sandbox = client.sandbox(id).await?;
            if state(&sandbox) == "started" {
                client.send(Method::POST, &format!("{path}/stop"), None).await?;
                client.wait(client.sandbox(id).await?, "stopped").await?;
            }
        }
        client.send(Method::POST, &format!("{path}/{act}"), None).await?;
        Ok(After::Changed(done.into(), name.into()))
    }

    async fn open_terminal(ctx: &ExtensionContext, client: &Client, id: &str, start: bool, seconds: u64) -> Result<(String, String), Fault> {
        let mut sandbox = client.sandbox(id).await?;
        if start {
            sandbox = client.started(sandbox).await?;
        } else if state(&sandbox) != "started" {
            return Err("The sandbox is not running. Tick the box to start it.".into());
        }
        let url = client.terminal(id, seconds).await?;
        ui::open_url(ctx, &url).await?;
        Ok((url, title(&sandbox).to_owned()))
    }
}

impl App for Daytona {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": match self.command.as_str() {
            "create-sandbox" => "sandbox-form",
            "create-snapshot" => "snapshot-form",
            "run-code" => "code-form",
            "web-terminal" => "terminal-form",
            _ => "list",
        }})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let client = Client::new(&self.preferences)?;
        match text(screen, "name") {
            "list" | "terminal-form" => screen["rows"] = json!(self.all_sandboxes(&client).await?),
            // The answer to the request is shown first; only a refresh asks again.
            name @ ("made-sandbox" | "made-snapshot") => {
                let kind = if name == "made-sandbox" { "sandbox" } else { "snapshots" };
                if screen["fresh"].take() != true {
                    screen["made"] = client.get(&format!("{kind}/{}", enc(text(&screen["made"], "id")))).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "sandbox-form" => Self::draw_sandbox_form(screen, view),
            "snapshot-form" => Self::draw_snapshot_form(screen, view),
            "code-form" => Self::draw_code_form(screen, view),
            "terminal-form" => Self::draw_terminal_form(screen, view),
            "made-sandbox" | "made-snapshot" => self.draw_made(screen, view),
            "result" => Self::draw_result(screen, view),
            _ => self.draw_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let client = Client::new(&self.preferences)?;
        let form = &payload["formValues"];
        kit::typed(screen, payload);
        match verb {
            "sandbox-create" => {
                let language = LANGUAGES.iter().map(|l| l.0).find(|l| form["language"] == *l).unwrap_or("python");
                let mut body = json!({"env": {}, "labels": {LANGUAGE_LABEL: language}, "public": form["publicPreview"] == "true"});
                for key in ["name", "snapshot"] {
                    let value = text(form, key).trim();
                    if !value.is_empty() {
                        body[key] = json!(value);
                    }
                }
                if form["ephemeral"] == "true" {
                    body["autoDeleteInterval"] = json!(0);
                }
                let made = client.create(body).await?;
                screen["values"] = Value::Null;
                Ok(After::Push(json!({"name": "made-sandbox", "made": made, "fresh": true, "changed": true})))
            }
            "snapshot-create" => {
                let mut errors = vec![];
                let image = text(form, "image").trim();
                if image.is_empty() {
                    errors.push(("image", "Enter a base image".to_owned()));
                }
                let name = Some(text(form, "name").trim().to_owned()).filter(|n| !n.is_empty()).unwrap_or_else(snapshot_name);
                let mut body = json!({"name": name, "imageName": image});
                for key in ["cpu", "memory", "disk"] {
                    match whole(form, key, 100_000) {
                        Ok(Some(number)) => body[key] = json!(number),
                        Ok(None) => {}
                        Err(error) => errors.push(error),
                    }
                }
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                let entry: Vec<&str> = text(form, "entrypoint").split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
                if !entry.is_empty() {
                    body["entrypoint"] = json!(entry);
                }
                let made = client.send(Method::POST, "snapshots", Some(body)).await?;
                screen["values"] = Value::Null;
                Ok(After::Push(json!({"name": "made-snapshot", "made": made, "fresh": true, "changed": true})))
            }
            "code-run" => {
                if text(form, "code").trim().is_empty() {
                    return Err(kit::invalid(screen, payload, &[("code", "Enter some code".into())]));
                }
                Self::run_code(&client, form).await
            }
            "terminal-open" => {
                let id = text(form, "sandboxId");
                let seconds = match whole(form, "expiresInSeconds", 86_400) {
                    Ok(seconds) => seconds.unwrap_or(3600),
                    Err(error) => return Err(kit::invalid(screen, payload, &[error])),
                };
                if id.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("sandboxId", "Choose a sandbox".into())]));
                }
                let (url, name) = Self::open_terminal(ctx, &client, id, kit::ticked(form, "autoStart"), seconds).await?;
                screen["url"] = json!(url);
                Ok(After::Said("Web Terminal Opened".into(), name))
            }
            "terminal" => {
                let (_, name) = Self::open_terminal(ctx, &client, text(&data, "id"), true, 3600).await?;
                let done = ("Web Terminal Opened".to_owned(), name);
                // The sandbox may have been started for this.
                Ok(if screen["name"] == "list" { After::Changed(done.0, done.1) } else { After::Said(done.0, done.1) })
            }
            "sandbox" => Self::change(ctx, &client, &data).await,
            _ => Ok(After::Redraw),
        }
    }
}

async fn instant(ctx: &ExtensionContext, preferences: &Value) -> Result<Value, Fault> {
    let client = Client::new(preferences)?;
    let made = client.create(json!({"env": {}, "labels": {LANGUAGE_LABEL: "python"}})).await?;
    let id = show(&made["id"]);
    // The ID is worth having even if the start takes longer.
    ui::copy_text(ctx, &id, "").await?;
    Ok(sdk::no_view(&match client.wait(made, "started").await {
        Ok(_) => "Sandbox ready. Its ID was copied.".to_owned(),
        Err(fault) => format!("Sandbox created and its ID copied, but: {}", fault.message),
    }))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = payload["preferences"].clone();
    if matches!(command, "instant-sandbox" | "read-documentation" | "open-dashboard") {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        return match command {
            "instant-sandbox" => instant(ctx, &preferences).await.map_err(|fault| fault.message),
            "read-documentation" => ui::open_url(ctx, DOCS).await.map(|_| sdk::no_view("Documentation opened")),
            _ => {
                let api = api_address(&preferences).map_err(|fault| fault.message)?;
                ui::open_url(ctx, &dashboard(&api, "")).await.map(|_| sdk::no_view("Dashboard opened"))
            }
        };
    }
    kit::serve(&Daytona { preferences, command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_are_told_apart() {
        for (code, language) in [
            ("import os\nprint(os.getcwd())", "python"),
            ("def f(x):\n  return x", "python"),
            ("print('привет 🐍')", "python"),
            ("", "python"),
            ("const x = 1", "javascript"),
            ("import fs from 'fs'", "javascript"),
            ("console.log('hi')", "javascript"),
            ("interface User { name: string }", "typescript"),
            ("type Id = 'a' | 'b'", "typescript"),
            ("const x: number = 1", "typescript"),
        ] {
            assert_eq!(detect(code), language, "{code}");
        }
        // Words inside other words do not count.
        assert_eq!(detect("outlet = 1\ncharacters = 2\ninvariant = 3"), "python");
    }

    #[test]
    fn the_dashboard_follows_the_api() {
        assert_eq!(dashboard(DEFAULT_API, ""), "https://app.daytona.io/dashboard");
        let api = api_address(&json!({"apiUrl": " http://daytona.local:3000/x/api/ "})).unwrap();
        assert_eq!(dashboard(&api, "/sandboxes?sandboxId=1"), "http://daytona.local:3000/x/dashboard/sandboxes?sandboxId=1");
        assert_eq!(api_address(&json!({})).unwrap(), DEFAULT_API);
        assert!(api_address(&json!({"apiUrl": "daytona"})).is_err_and(|f| f.settings));
    }

    #[test]
    fn numbers_are_whole_and_positive() {
        for (raw, wanted) in [("", Some(None)), (" 4 ", Some(Some(4))), ("0", None), ("-1", None), ("1.5", None), ("四", None), ("99999999999999999999", None)] {
            assert_eq!(whole(&json!({"cpu": raw}), "cpu", 100).ok(), wanted, "{raw}");
        }
        assert_ne!(snapshot_name(), snapshot_name());
    }
}
