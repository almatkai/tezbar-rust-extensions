//! An HTTP client: collections of requests, environments with variables, chains of requests, the
//! history, and a browser for JSON answers.
mod cookies;
mod curl;
mod forms;
mod model;
mod run;

use crate::kit::{self, fact, tagged, text, After, App, Fault, Page, Row, View};
use forms::Panel;
use model::{Collection, Request};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::{Path, PathBuf}, sync::{atomic::{AtomicU64, Ordering}, Arc, Mutex, MutexGuard}, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Notify;

/// What the answer screen shows of a body.
const PREVIEW: usize = 5000;
/// Larger answers are not taken apart.
const EXPLORED: u64 = 1000 * 1024;
const SORTS: [(&str, &str); 5] = [("name-asc", "By Name (A-Z)"), ("name-desc", "By Name (Z-A)"), ("method", "By Method"), ("url", "By URL"), ("manual", "Original Order")];

/// A chain of requests on its way. It goes on when the command has answered, so it can be stopped.
#[derive(Default)]
struct Job {
    result: Mutex<Option<Result<Value, Fault>>>,
    step: Mutex<String>,
    done: Notify,
    stop: Notify,
}

static JOBS: Mutex<BTreeMap<u64, Arc<Job>>> = Mutex::new(BTreeMap::new());

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Client {
    /// The user turned the certificate check off.
    careless: bool,
    editor: String,
}

fn answer_screen(request: Value, response: Value) -> Value {
    json!({"kind": "response", "request": request, "response": response, "heads": false})
}

fn status_color(status: u64) -> &'static str {
    match status {
        400.. => "red",
        300.. => "orange",
        200.. => "green",
        _ => "primary-text",
    }
}

fn header<'a>(response: &'a Value, name: &str) -> &'a str {
    text(&response["headers"], name)
}

/// The kind of a body, for its heading, its colors and the ending of its file.
fn body_kind(response: &Value) -> (&'static str, &'static str, &'static str) {
    let kind = header(response, "content-type").to_lowercase();
    if kind.contains("text/html") {
        ("HTML Preview", "html", "html")
    } else if kind.contains("text/csv") || kind.contains("application/csv") {
        ("CSV Data", "", "csv")
    } else if response["json"] == true {
        ("JSON Body", "json", "json")
    } else {
        ("Body", "", "txt")
    }
}

fn shortened(body: &str, most: usize) -> String {
    match body.char_indices().nth(most) {
        Some((at, _)) => format!("{}\n\n… (cut here)", &body[..at]),
        None => body.to_owned(),
    }
}

/// The part of a JSON value that the explorer is in.
fn node(screen: &Value) -> &Value {
    kit::array(&screen["path"]).iter().filter_map(Value::as_str).fold(&screen["root"], |value, key| match value {
        Value::Array(all) => key.parse::<usize>().ok().and_then(|at| all.get(at)).unwrap_or(&Value::Null),
        _ => &value[key],
    })
}

fn child<'a>(value: &'a Value, key: &str) -> &'a Value {
    match value {
        Value::Array(all) => key.parse::<usize>().ok().and_then(|at| all.get(at)).unwrap_or(&Value::Null),
        _ => &value[key],
    }
}

fn kind_of(value: &Value) -> (&'static str, String) {
    match value {
        Value::Null => ("null", String::new()),
        Value::Bool(_) => ("boolean", String::new()),
        Value::Number(_) => ("number", String::new()),
        Value::String(_) => ("string", String::new()),
        Value::Array(all) => ("array", kit::plural(all.len(), "item")),
        Value::Object(all) => ("object", kit::plural(all.len(), "key")),
    }
}

/// Text on the clipboard.
async fn clipboard(ctx: &ExtensionContext) -> Result<String, Fault> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.map_err(|_| Fault::titled("Import Failed", "Tezbar could not read the clipboard."))?;
    Ok(reply.as_str().or(reply["text"].as_str()).unwrap_or_default().to_owned())
}

async fn give(ctx: &ExtensionContext, text: &str, title: &str, message: impl Into<String>) -> Result<After, Fault> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard")?;
    kit::said(title, message)
}

/// Writes a new file into a folder of the extension.
fn write_file(folder: &Path, name: &str, body: &str) -> Result<PathBuf, Fault> {
    let path = folder.join(name);
    let write = std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, body));
    write.map(|()| path).map_err(|_| Fault::titled("Not Saved", "The file could not be written. Is there space left?"))
}

/// Answers written for an editor or a browser are of use for a day.
fn sweep(folder: &Path) {
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let old = file.metadata().and_then(|about| about.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > Duration::from_secs(86_400)));
        if old {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

impl Client {
    /// Starts a request. A quick answer is shown at once, others after a screen that can stop it.
    async fn start(&self, ctx: &ExtensionContext, request: Request, collection: Collection) -> Result<After, Fault> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if let Some((_, problem)) = request.problems().first() {
            return Err(Fault::titled("The Request Is Not Valid", format!("{problem}.")));
        }
        let (number, job) = (NEXT.fetch_add(1, Ordering::Relaxed), Arc::new(Job::default()));
        let screen = json!({"kind": "running", "live": true, "job": number, "request": request});
        locked(&JOBS).insert(number, job.clone());
        let (session, work, careless) = (ctx.clone(), job.clone(), self.careless);
        ctx.spawn(async move {
            let step = |step| {
                *locked(&work.step) = step;
                let _ = session.invalidate();
            };
            let result = tokio::select! {
                result = run::chain(&session, &request, &collection, careless, step) => result,
                () = work.stop.notified() => return,
            };
            *locked(&work.result) = Some(result);
            work.done.notify_one();
            let _ = session.invalidate();
        })?;
        let _ = tokio::time::timeout(Duration::from_millis(800), job.done.notified()).await;
        Ok(After::Push(screen))
    }

    /// Puts the answer in the place of the waiting screen when it is there.
    fn look(screen: &mut Value) {
        let number = screen["job"].as_u64().unwrap_or(0);
        let Some(job) = locked(&JOBS).get(&number).cloned() else {
            *screen = json!({"kind": "failed", "title": "No Answer", "message": "This request was stopped."});
            return;
        };
        let result = locked(&job.result).take();
        let Some(result) = result else {
            screen["step"] = json!(*locked(&job.step));
            return;
        };
        locked(&JOBS).remove(&number);
        *screen = match result {
            Ok(response) => {
                let request = if response["request"].is_object() { &response["request"] } else { &screen["request"] };
                answer_screen(request.clone(), response)
            }
            Err(fault) => json!({"kind": "failed", "title": fault.title, "message": fault.message}),
        };
    }

    fn note(&self) -> &'static str {
        if self.careless { " · certificates not checked" } else { "" }
    }

    async fn load_requests(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let vault = model::open(ctx).await?;
        let (data, variables) = (&vault.data, vault.variables());
        let shown = |text: &str| ui::clean_line(&variables.shown(text), 300);
        let current = data.current();
        let rows = current.map(|one| data.sorted(one)).unwrap_or_default();
        let rows = rows.iter().map(|one| json!({"id": one.id, "method": one.method, "title": shown(one.name()), "subtitle": if one.title.trim().is_empty() { String::new() } else { shown(&one.url) }}));
        screen["rows"] = rows.collect();
        screen["collections"] = data.collections.iter().map(|one| json!([one.id, one.title])).collect();
        screen["collection"] = json!(current.map(|one| &one.id));
        screen["plain"] = json!(current.is_some_and(|one| one.title == "default"));
        screen["environment"] = json!(data.active().map(|one| &one.name));
        Ok(())
    }

    async fn load_history(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let vault = model::open(ctx).await?;
        let variables = vault.variables();
        let rows = model::history(ctx).await?.into_iter().map(|entry| {
            let (request, response) = (&entry["requestSnapshot"], &entry["response"]);
            let title = Some(text(request, "title")).filter(|title| !title.trim().is_empty()).unwrap_or(text(request, "url"));
            let collection = vault.data.owner(text(&entry, "sourceRequestId")).map_or("Unsaved Request", |one| &one.title);
            let environment = vault.data.environments.iter().find(|one| entry["activeEnvironmentId"] == *one.id).map(|one| format!(" ({})", one.name)).unwrap_or_default();
            json!({
                "id": entry["id"], "title": ui::clean_line(&variables.shown(title), 300), "method": request["method"], "status": response["status"],
                "subtitle": format!("{collection}{environment} | {}", kit::moment(text(&entry, "createdAt"), "%a %b %-d, %Y %H:%M:%S")),
            })
        });
        screen["rows"] = rows.collect();
        Ok(())
    }

    fn draw_requests(&self, screen: &Value, view: &mut View) -> Page {
        let title = screen["environment"].as_str().unwrap_or("No Environment Selected");
        let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {} {}", text(row, "title"), text(row, "subtitle"), text(row, "method")));
        let mut children: Vec<Value> = rows
            .into_iter()
            .map(|row| {
                let (id, method) = (text(row, "id"), text(row, "method"));
                let mut panel = Panel::new(view, false);
                panel.add("Open Request", "open-request", id);
                panel.add("Run Request", "run-saved", id);
                panel.add("Copy as cURL", "curl", id).key(&["cmd"], "c");
                self.common(screen, &mut panel);
                panel.add("Move Request to Another Collection", "go", json!({"kind": "pick", "what": "move", "request": id})).key(&["cmd"], "m");
                panel.danger("Delete Request", "delete-request", id).key(&["ctrl"], "x");
                forms::globals(screen, &mut panel);
                Row { id, title: text(row, "title"), subtitle: text(row, "subtitle"), accessories: vec![kit::tag(method, model::color(method))], actions: panel.ids, ..Row::default() }.build()
            })
            .collect();
        if children.is_empty() {
            let mut panel = Panel::new(view, false);
            self.common(screen, &mut panel);
            forms::globals(screen, &mut panel);
            let (title, message) = if screen["collection"].is_null() { ("No Collection Selected", "Choose a collection in the menu beside the search field.") } else { ("No Requests", "Make a new one, or copy a cURL command and import it.") };
            children.push(kit::nothing(screen, title, message, &panel.ids));
        }
        children.extend(self.menu(screen, view));
        Page::new(format!("{title}{}", self.note()), kit::searchable(screen, "Search requests...", hidden, children))
    }

    /// Actions for the collection, on every row and on the empty list.
    fn common(&self, screen: &Value, panel: &mut Panel) {
        let current = &screen["collection"];
        if !current.is_null() {
            panel.add("New Request", "new-request", Value::Null).key(&["cmd"], "n");
            panel.add("New Request from cURL", "from-curl", Value::Null).key(&["cmd", "shift"], "u");
            panel.add("Sort Requests", "go", json!({"kind": "pick", "what": "sort"})).key(&["cmd", "shift"], "s");
            if screen["plain"] != true {
                panel.add("Edit Collection", "edit-collection", current.clone()).key(&["cmd", "shift"], "e");
            }
            panel.add("Export Collection", "export", current.clone());
        }
        panel.add("Import Collection from Clipboard", "import", Value::Null);
        panel.add("Create Collection", "go", forms::collection_screen(None)).key(&["cmd", "shift"], "n");
        if !current.is_null() {
            panel.danger("Delete Collection", "delete-collection", current.clone()).key(&["ctrl", "shift"], "x");
        }
    }

    fn draw_response(&self, screen: &Value, view: &mut View) -> Page {
        let (response, heads) = (&screen["response"], screen["heads"] == true);
        let (title, language, ending) = body_kind(response);
        let (body, size) = (text(response, "body"), response["size"].as_u64().unwrap_or(0));
        let mut markdown = String::new();
        if let Some(name) = response["stopped"].as_str() {
            markdown.push_str(&format!("**“{}” runs first and got this answer, so the request itself was not sent.**\n\n", ui::escape_markdown(name)));
        }
        if let Some(trouble) = response["trouble"].as_str() {
            markdown.push_str(&format!("**Not everything of this answer could be saved:** {}\n\n", ui::escape_markdown(trouble)));
        }
        if response["cut"] == true {
            markdown.push_str("*Only the beginning of this answer was kept.*\n\n");
        }
        if heads {
            markdown.push_str(&format!("## Response Headers\n{}", kit::fenced("json", &run::pretty(&response["headers"].to_string()))));
        } else if response["binary"] == true {
            markdown.push_str(&format!("## Body\n{size} bytes that are not text."));
        } else {
            markdown.push_str(&format!("## {title}\n{}", kit::fenced(language, &shortened(body, PREVIEW))));
        }
        let mut panel = Panel::new(view, false);
        panel.add(if heads { "Show Body" } else { "Show Headers" }, "heads", Value::Null);
        if ending == "html" {
            panel.add("Open in Browser", "browse", Value::Null);
        }
        if response["json"] == true && size <= EXPLORED && !heads {
            panel.add("Explore Full Body", "explore", Value::Null);
        }
        if response["binary"] != true {
            panel.add("Open Response in Editor", "edit", Value::Null).key(&["cmd"], "o");
            panel.add("Copy Full Body", "copy-body", Value::Null).key(&["cmd"], "c");
        }
        panel.add("Copy Headers", "copy-headers", Value::Null).key(&["cmd", "shift"], "c");
        panel.add("Save to History", "remember", Value::Null);
        let ids = panel.ids;
        let (method, status, url) = (text(response, "requestMethod"), response["status"].as_u64().unwrap_or(0), text(response, "requestUrl"));
        let mut facts = vec![
            if web::safe_link(url).is_some() { kit::linked("URL", url, url) } else { fact("URL", url) },
            kit::Fact::Line, tagged("Method", method, model::color(method)), tagged("Status", format!("{status} {}", text(response, "statusText")), status_color(status)),
            tagged("Certificate", if response["unchecked"] == true { "Not checked" } else { "" }, "red"),
            fact("Time", response["ms"].as_u64().map(|ms| format!("{ms} ms")).unwrap_or_default()), kit::Fact::Line,
        ];
        for (name, value) in response["headers"].as_object().into_iter().flatten() {
            let value = value.as_str().map_or_else(|| kit::strings(value).join(" · "), str::to_owned);
            facts.push(fact(name, value));
        }
        Page::new("Response", kit::detail(&markdown, facts, ids))
    }

    fn draw_explorer(&self, screen: &Value, view: &mut View) -> Page {
        let (here, path) = (node(screen), kit::strings(&screen["path"]));
        let keys: Vec<String> = match here {
            Value::Array(all) => (0..all.len()).map(|at| at.to_string()).collect(),
            Value::Object(all) => all.keys().cloned().collect(),
            _ => vec![],
        };
        let (keys, hidden) = kit::window(screen, keys.into_iter(), Clone::clone);
        let mut rows: Vec<Value> = keys
            .iter()
            .enumerate()
            .map(|(at, key)| {
                let value = child(here, key);
                let (kind, size) = kind_of(value);
                let mut panel = Panel::new(view, false);
                if matches!(value, Value::Array(_) | Value::Object(_)) {
                    panel.add("Open Node", "enter", key.as_str());
                }
                if !path.is_empty() {
                    panel.add("Up One Level", "up", Value::Null).key(&["cmd"], "arrowUp");
                }
                panel.add("Copy Node", "copy-node", Value::Null).key(&["cmd"], "c");
                panel.add("Copy Key", "copy-key", key.as_str()).key(&["cmd", "shift"], "c");
                panel.add("Copy Value", "copy-value", key.as_str());
                panel.add("Save Node to File", "save-node", key.as_str());
                let shown = serde_json::to_string_pretty(value).unwrap_or_default();
                let mut row = Row { id: &format!("{}:{at}", path.len()), title: key, subtitle: kind, accessories: vec![kit::tag(size, "secondary-text")], actions: panel.ids, ..Row::default() }.build();
                kit::aside(&mut row, &kit::fenced("json", &shortened(&shown, 1000)), vec![]);
                row
            })
            .collect();
        if rows.is_empty() {
            let mut panel = Panel::new(view, false);
            if !path.is_empty() {
                panel.add("Up One Level", "up", Value::Null);
            }
            panel.add("Copy Node", "copy-node", Value::Null);
            rows.push(kit::nothing(screen, "Nothing Inside", "This value has no parts.", &panel.ids));
        }
        let hint = format!("Browse Response Body — /{}", ui::clean_line(&path.join("/"), 200));
        let mut root = kit::searchable(screen, &hint, hidden, rows);
        root["props"]["isShowingDetail"] = json!(true);
        Page::new("Explore JSON", root)
    }

    fn draw_history(&self, screen: &Value, view: &mut View) -> Page {
        let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {} {} {}", text(row, "title"), text(row, "subtitle"), text(row, "method"), row["status"]));
        let mut children: Vec<Value> = rows
            .into_iter()
            .map(|row| {
                let (id, method, status) = (text(row, "id"), text(row, "method"), row["status"].as_u64().unwrap_or(0));
                let mut panel = Panel::new(view, false);
                panel.add("View Full Response", "past-response", id);
                panel.add("View Request", "past-request", id);
                panel.add("Re-Run Request", "past-run", id);
                panel.danger("Delete Entry", "delete-entry", id).key(&["ctrl"], "x");
                panel.danger("Clear All History", "clear-history", Value::Null).key(&["cmd", "shift"], "x");
                let accessories = vec![kit::tag(method, model::color(method)), kit::tag(status.to_string(), status_color(status))];
                Row { id, title: text(row, "title"), subtitle: text(row, "subtitle"), accessories, actions: panel.ids, ..Row::default() }.build()
            })
            .collect();
        if children.is_empty() {
            children.push(kit::nothing(screen, "No History Found", "Requests you run appear here.", &[]));
        }
        Page::new("Request History", kit::searchable(screen, "Search history", hidden, children))
    }

    /// An entry of the history with its request, and the collection the request came from.
    async fn past(&self, ctx: &ExtensionContext, id: &str) -> Result<(Value, Request, Option<Collection>), Fault> {
        let entry = model::history(ctx).await?.into_iter().find(|entry| entry["id"] == *id).ok_or("This entry does not exist any more.")?;
        let request: Request = serde_json::from_value(entry["requestSnapshot"].clone()).map_err(|_| "The request of this entry cannot be read.")?;
        let owner = model::open(ctx).await?.data.owner(text(&entry, "sourceRequestId")).cloned();
        Ok((entry, request, owner))
    }

    /// A saved request with its collection.
    async fn saved(&self, ctx: &ExtensionContext, id: &str) -> Result<(model::Vault, Request, Collection), Fault> {
        let vault = model::open(ctx).await?;
        let owner = vault.data.owner(id).cloned().ok_or("This request does not exist any more. Refresh the list.")?;
        let request = owner.requests.iter().find(|one| one.id == id).cloned().ok_or("This request does not exist any more. Refresh the list.")?;
        Ok((vault, request, owner))
    }

    async fn copy_curl(&self, ctx: &ExtensionContext, id: &str) -> Result<After, Fault> {
        let (vault, request, collection) = self.saved(ctx, id).await?;
        let (variables, jar) = (vault.variables(), cookies::load(ctx).await);
        let parts = run::parts(&request, &collection.headers, &variables, &jar)?;
        let command = curl::write(&parts);
        let open = command.split("{{").skip(1).any(|part| part.contains("}}"));
        let message = "The command still has variables without a value, such as those that a request before this one would set. cURL does not know them.";
        if open && !kit::confirm(ctx, "The Command Has Open Variables", message, "Copy Anyway").await? {
            return Ok(After::Stay);
        }
        // Whoever pastes the command somewhere should know what is in it.
        let typed = [&request.url, &request.body, &request.params, &request.query, &request.variables];
        let private = typed.into_iter().chain(collection.headers.iter().chain(&request.headers).map(|pair| &pair.value)).any(|text| variables.uses_secret(text));
        let cookies = url::Url::parse(&parts.url).is_ok_and(|url| cookies::header(&jar, &url, chrono::Utc::now()).is_some());
        let about = match (private || cookies, open) {
            (true, _) => "It holds secret values. Take care where you paste it",
            (_, true) => "Replace the open variables yourself",
            _ => "",
        };
        give(ctx, &command, "Copied to Clipboard", about).await
    }

    async fn open_file(&self, ctx: &ExtensionContext, path: &Path, editor: &str) -> Result<After, Fault> {
        let path = path.to_string_lossy();
        if editor.is_empty() {
            ui::checked(sdk::open(ctx, &path).await?, "Tezbar could not open the file")?;
            return Ok(After::Stay);
        }
        let apps = ctx.host("host.apps.list", json!({})).await?;
        let wanted = editor.to_lowercase();
        let name = |app: &&Value| text(app, "name").trim_end_matches(".app").to_lowercase();
        let all = kit::array(&apps);
        let found = all.iter().find(|app| name(app) == wanted || text(app, "path").to_lowercase() == wanted).or_else(|| all.iter().find(|app| name(app).contains(&wanted)));
        let app = found.map(|app| text(app, "path")).filter(|path| !path.is_empty());
        let app = app.ok_or_else(|| Fault::titled("Editor Not Found", format!("No installed app is called “{}”. Change the name in the extension settings, or leave it empty.", ui::clean_line(editor, 80))))?;
        ui::checked(ctx.host("host.shell.openWithApp", json!({"path": path, "appPath": app})).await?, "Tezbar could not open the file with this app")?;
        Ok(After::Stay)
    }

    async fn answer_act(&self, ctx: &ExtensionContext, verb: &str, data: &Value, screen: &mut Value) -> Result<After, Fault> {
        let response = &screen["response"];
        let written = |ending: &str| {
            let folder = ctx.paths.temp_dir.join("rhttp-responses");
            sweep(&folder);
            write_file(&folder, &format!("response-{}.{ending}", model::uuid()?), text(response, "body"))
        };
        match verb {
            "heads" => {
                screen["heads"] = json!(screen["heads"] != true);
                Ok(After::Redraw)
            }
            "browse" => self.open_file(ctx, &written("html")?, "").await,
            "edit" => self.open_file(ctx, &written(body_kind(response).2)?, &self.editor).await,
            "copy-body" => give(ctx, text(response, "body"), "Copied Body", "").await,
            "copy-headers" => give(ctx, &run::pretty(&response["headers"].to_string()), "Copied Headers", "").await,
            "explore" => {
                let root: Value = serde_json::from_str(text(response, "body")).map_err(|_| "This answer is not valid JSON.")?;
                Ok(After::Push(kit::listing("explore", json!({"root": root, "path": []}))))
            }
            "remember" => {
                let request: Request = serde_json::from_value(screen["request"].clone()).map_err(|_| "The request cannot be read.")?;
                let vault = model::open(ctx).await?;
                run::remember(ctx, run::entry(&request, response, vault.data.environment.as_deref(), &vault.variables())?).await?;
                kit::said("Saved to History", "")
            }
            _ => self.node_act(ctx, verb, data.as_str().unwrap_or_default(), screen).await,
        }
    }

    async fn node_act(&self, ctx: &ExtensionContext, verb: &str, key: &str, screen: &mut Value) -> Result<After, Fault> {
        let laid_out = |value: &Value| serde_json::to_string_pretty(value).map_err(|error| Fault::from(error.to_string()));
        match verb {
            "enter" | "up" => {
                let mut path = kit::strings(&screen["path"]);
                if verb == "enter" { path.push(key.into()) } else { drop(path.pop()) }
                (screen["path"], screen["query"], screen["shown"]) = (json!(path), json!(""), Value::Null);
                Ok(After::Redraw)
            }
            "copy-node" => give(ctx, &laid_out(node(screen))?, "Copied Node", "").await,
            "copy-key" => give(ctx, key, "Copied Key", "").await,
            "copy-value" => give(ctx, &laid_out(child(node(screen), key))?, "Copied Value", "").await,
            "save-node" => {
                let name = format!("json-node-{}.json", chrono::Local::now().format("%Y%m%d-%H%M%S-%3f"));
                let path = write_file(&ctx.paths.data_dir.join("json-nodes"), &name, &laid_out(child(node(screen), key))?)?;
                let path = path.to_string_lossy();
                let _ = ctx.host("host.shell.reveal", json!({"path": path})).await;
                kit::said("Saved Node to File", path)
            }
            _ => Ok(After::Redraw),
        }
    }

    async fn history_act(&self, ctx: &ExtensionContext, verb: &str, id: &str) -> Result<After, Fault> {
        let gone = || Fault::titled("The Collection Is Gone", "The collection of this request does not exist any more, and its headers are part of the request.");
        match verb {
            "past-response" => {
                let (entry, ..) = self.past(ctx, id).await?;
                Ok(After::Push(answer_screen(entry["requestSnapshot"].clone(), entry["response"].clone())))
            }
            "past-request" => {
                let (_, request, owner) = self.past(ctx, id).await?;
                Ok(After::Push(forms::request_screen(&owner.ok_or_else(gone)?.id, &request)?))
            }
            "past-run" => {
                let (_, request, owner) = self.past(ctx, id).await?;
                self.start(ctx, request, owner.ok_or_else(gone)?).await
            }
            "delete-entry" => {
                if !kit::confirm(ctx, "Delete This Entry?", "The request and its answer are removed from the history.", "Delete").await? {
                    return Ok(After::Stay);
                }
                let id = id.to_owned();
                model::edit_history(ctx, move |all| all.retain(|entry| entry["id"] != *id)).await?;
                kit::changed("Entry Deleted", "")
            }
            _ => {
                if !kit::confirm(ctx, "Clear All History?", "All saved requests and answers of the history are deleted for good. Your collections stay.", "Clear History").await? {
                    return Ok(After::Stay);
                }
                model::edit_history(ctx, Vec::clear).await?;
                kit::changed("History Cleared", "")
            }
        }
    }

    async fn collection_act(&self, ctx: &ExtensionContext, verb: &str, id: &str, screen: &Value) -> Result<After, Fault> {
        match verb {
            "open-request" => {
                let (_, request, collection) = self.saved(ctx, id).await?;
                Ok(After::Push(forms::request_screen(&collection.id, &request)?))
            }
            "run-saved" => {
                let (_, request, collection) = self.saved(ctx, id).await?;
                self.start(ctx, request, collection).await
            }
            "curl" => self.copy_curl(ctx, id).await,
            "new-request" => Ok(After::Push(forms::request_screen(text(screen, "collection"), &Request::default())?)),
            "from-curl" => {
                let request = curl::read(clipboard(ctx).await?.trim()).map_err(|error| Fault::titled("Import Failed", error))?;
                Ok(After::Push(forms::request_screen(text(screen, "collection"), &request)?))
            }
            "edit-collection" => {
                let vault = model::open(ctx).await?;
                Ok(After::Push(forms::collection_screen(Some(vault.data.find(id).ok_or("This collection does not exist any more.")?))))
            }
            "export" => {
                let vault = model::open(ctx).await?;
                give(ctx, &vault.data.find(id).ok_or("This collection does not exist any more.")?.exported()?, "Collection Copied to Clipboard", "").await
            }
            "import" => {
                let new = model::import_collection(&clipboard(ctx).await?).map_err(|error| Fault::titled("Import Failed", error))?;
                let said = format!("{}, {}", ui::clean_line(&new.title, 100), kit::plural(new.requests.len(), "request"));
                model::edit(ctx, move |data| data.add_collection(new)).await?;
                kit::changed("Collection Imported", said)
            }
            "delete-collection" => {
                let vault = model::open(ctx).await?;
                let one = vault.data.find(id).ok_or("This collection does not exist any more.")?;
                let message = format!("{} in this collection will also be deleted. This cannot be undone.", kit::plural(one.requests.len(), "request"));
                if !kit::confirm(ctx, &format!("Delete “{}”?", one.title), &message, "Delete").await? {
                    return Ok(After::Stay);
                }
                let id = id.to_owned();
                model::edit(ctx, move |data| data.remove_collection(&id)).await?;
                kit::changed("Collection Deleted", "")
            }
            _ => {
                let (_, request, _) = self.saved(ctx, id).await?;
                let message = format!("{} {}\n\nThis cannot be undone.", request.method, request.name());
                if !kit::confirm(ctx, "Delete This Request?", &message, "Delete").await? {
                    return Ok(After::Stay);
                }
                let id = id.to_owned();
                model::edit(ctx, move |data| {
                    data.collections.iter_mut().for_each(|one| one.requests.retain(|request| request.id != id));
                    Ok(())
                })
                .await?;
                kit::changed("Request Deleted", "")
            }
        }
    }
}

impl App for Client {
    fn home(&self, _payload: &Value) -> Value {
        kit::listing("requests", json!({}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "requests" => self.load_requests(ctx, screen).await?,
            "history" => self.load_history(ctx, screen).await?,
            "running" => {
                Self::look(screen);
                return Ok(());
            }
            "response" | "failed" | "explore" => return Ok(()),
            _ => forms::load(ctx, screen).await?,
        }
        // Read last: the screens above make the first collection.
        screen["history_off"] = kit::saved(ctx, model::STORE).await?["historyOff"].take();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "requests" => self.draw_requests(screen, view),
            "history" => self.draw_history(screen, view),
            "response" => self.draw_response(screen, view),
            "explore" => self.draw_explorer(screen, view),
            "running" => {
                let (request, step) = (&screen["request"], text(screen, "step"));
                let name = Some(text(request, "title")).filter(|title| !title.trim().is_empty()).unwrap_or(text(request, "url"));
                let markdown = format!("# Running Request…\n\n{} {}\n\n{}", text(request, "method"), ui::escape_markdown(&ui::clean_line(name, 300)), ui::escape_markdown(step));
                let stop = kit::danger(view, "Cancel Request", "cancel", Value::Null);
                Page::new(format!("Running{}", self.note()), kit::detail(&markdown, vec![], vec![stop]))
            }
            "failed" => {
                let (title, message) = (text(screen, "title"), text(screen, "message"));
                let mut ids = vec![kit::copy(view, "Copy Error Message", &format!("{title}: {message}"), "Copied Message")];
                if title.starts_with("Certificate") || title.starts_with("Editor") {
                    ids.insert(0, view.action("Open Settings", "settings", Value::Null));
                }
                Page::new(title, kit::detail(&format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message)), vec![], ids))
            }
            _ => forms::draw(screen, self.note(), view),
        }
    }

    /// The collections, or the environments on their own screen.
    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let (tip, verb, all, chosen) = match text(screen, "kind") {
            "requests" => ("Select Collection", "collection", &screen["collections"], text(screen, "collection")),
            "environments" => ("Select Environment", "environment", &screen["environments"], text(screen, "environment")),
            _ => return None,
        };
        let options = kit::array(all).iter().map(|one| (one[0].as_str().unwrap_or_default(), one[1].as_str().unwrap_or_default()));
        let none = chosen.is_empty().then_some(("", "Choose…"));
        (!kit::array(all).is_empty()).then(|| view.dropdown(tip, chosen, verb, none.into_iter().chain(options)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        forms::absorb(screen, payload);
        let id = data.as_str().unwrap_or_default();
        match verb {
            // Also from a form: what was typed there is in its screen now.
            "go" => Ok(After::Push(data)),
            "cancel" => {
                let job = locked(&JOBS).remove(&screen["job"].as_u64().unwrap_or(0));
                if let Some(job) = &job {
                    job.stop.notify_one();
                }
                let changes = screen["request"]["method"] != "GET";
                kit::done("Request Cancelled", if changes { "The server may have received it already" } else { "" })
            }
            "run" => {
                let (request, collection) = (forms::typed_request(screen)?, text(screen, "collection").to_owned());
                let vault = model::open(ctx).await?;
                let collection = vault.data.find(&collection).cloned().ok_or("The collection of this request does not exist any more.")?;
                self.start(ctx, request, collection).await
            }
            "collection" => {
                let id = kit::given(payload, "value").to_owned();
                if id.is_empty() || screen["collection"] == *id {
                    return Ok(After::Redraw);
                }
                model::edit(ctx, move |data| {
                    data.environment = data.find(&id).ok_or("This collection does not exist any more.")?.last_active_environment_id.clone();
                    data.collection = Some(id);
                    Ok(())
                })
                .await?;
                Ok(After::Reload)
            }
            "heads" | "browse" | "edit" | "copy-body" | "copy-headers" | "explore" | "remember" | "enter" | "up" | "copy-node" | "copy-key" | "copy-value" | "save-node" => self.answer_act(ctx, verb, &data, screen).await,
            "past-response" | "past-request" | "past-run" | "delete-entry" | "clear-history" => self.history_act(ctx, verb, id).await,
            "open-request" | "run-saved" | "curl" | "new-request" | "from-curl" | "edit-collection" | "export" | "import" | "delete-collection" | "delete-request" => self.collection_act(ctx, verb, id, screen).await,
            _ => forms::act(ctx, verb, &data, payload, screen).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let client = Client { careless: preferences["disableSSLVerification"] == true, editor: text(preferences, "preferredEditor").trim().to_owned() };
    kit::serve(&client, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_explorer_finds_its_place() {
        let screen = json!({"root": {"a": [{"b": 1}, "x"], "1": true}, "path": ["a", "0"]});
        assert_eq!((node(&screen), child(&screen["root"], "1"), child(&screen["root"]["a"], "1")), (&json!({"b": 1}), &json!(true), &json!("x")));
        assert_eq!(node(&json!({"root": [1], "path": ["9", "z"]})), &Value::Null);
        assert_eq!(kind_of(&json!([1])), ("array", "1 item".into()));
        assert_eq!((shortened("абв", 2), shortened("абв", 3)), ("аб\n\n… (cut here)".into(), "абв".into()));
    }

    #[test]
    fn bodies_are_told_apart() {
        let of = |kind: &str, json: bool| body_kind(&json!({"headers": {"content-type": kind}, "json": json})).2;
        assert_eq!([of("text/html; charset=utf-8", false), of("application/csv", false), of("text/plain", true), of("", false)], ["html", "csv", "json", "txt"]);
        assert_eq!([status_color(204), status_color(302), status_color(404), status_color(500), status_color(100)], ["green", "orange", "red", "red", "primary-text"]);
    }
}
