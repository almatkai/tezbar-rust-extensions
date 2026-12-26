//! Flows, scripts and apps of Windmill workspaces. The workspaces with their tokens are kept in
//! the protected store; a page knows only the id of a workspace, never its token.
use crate::{files, kit::{self, danger, given, key, text, After, App, Fault, Page, Row, View}, secrets};
use base64::Engine;
use chrono::DateTime;
use inputs::Input;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as encode, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Reply, Request}};

mod inputs;

const STORE: &str = "workspaces";
const RUNS: &str = "runs";
const KEPT_RUNS: usize = 500;
const CLOUD: &str = "https://app.windmill.dev/";
/// The command asks every two seconds, so this is about ten minutes.
const POLLS: u64 = 300;
const FILE: u64 = 5 * 1024 * 1024;

/// A workspace with its token. It is never printed and never put into a page.
#[derive(Clone)]
struct Space {
    id: String,
    name: String,
    /// The address of the server, with a slash at its end.
    server: String,
    slug: String,
    token: String,
}

impl Space {
    fn read(saved: &Value) -> Self {
        let get = |name: &str| text(saved, name).to_owned();
        Self { id: get("id"), name: get("workspaceName"), server: get("remoteURL"), slug: get("workspaceId"), token: get("workspaceToken") }
    }

    /// The fields and names of the original, which "Copy Config" also uses.
    fn json(&self) -> Value {
        json!({"remoteURL": self.server, "workspaceId": self.slug, "workspaceName": self.name, "workspaceToken": self.token})
    }

    fn api(&self, rest: &str) -> String {
        format!("{}api/w/{}/{rest}", self.server, encode(&self.slug))
    }

    fn signed(&self, request: Request) -> Request {
        // A server on the user's own network may have no certificate.
        request.bearer(&self.token).allow_http()
    }

    async fn get(&self, rest: &str) -> Result<Value, Fault> {
        let url = self.api(rest);
        self.judge(kit::read(|| self.signed(Request::get(&url))).await?)
    }

    fn judge(&self, reply: Reply) -> Result<Value, Fault> {
        let name = ui::clean_line(&self.name, 100);
        if reply.status == 401 {
            return Err(Fault::titled("Invalid Token", format!("The server of “{name}” did not accept the token. Enter a new one with the command Manage Workspaces.")));
        }
        kit::judge(reply, &format!("The server of “{name}”"))
    }
}

/// A path such as `u/me/my flow` for an address. Its parts cannot leave their place.
fn steps(path: &str) -> String {
    path.split('/').filter(|part| !matches!(*part, "." | "..")).map(encode).collect::<Vec<_>>().join("/")
}

async fn spaces(ctx: &ExtensionContext) -> Result<Vec<Space>, Fault> {
    let saved = secrets::load(ctx, STORE).await?;
    Ok(kit::array(&saved["list"]).iter().map(Space::read).collect())
}

async fn space(ctx: &ExtensionContext, id: &str) -> Result<Space, Fault> {
    let known = spaces(ctx).await?.into_iter().find(|space| space.id == id);
    known.ok_or_else(|| Fault::titled("Workspace Not Found", "This workspace was removed."))
}

fn capital(what: &str) -> &'static str {
    match what {
        "flow" => "Flow",
        "script" => "Script",
        _ => "App",
    }
}

/// One row for a flow, script or app. `runs` holds when this extension last started something.
fn item(space: &Space, what: &str, raw: &Value, runs: &Value) -> Option<Value> {
    let path = raw["path"].as_str().filter(|path| !path.is_empty())?;
    let edited = DateTime::parse_from_rfc3339(text(raw, "edited_at")).ok().map(|at| at.timestamp_millis());
    let ran = runs[run_key(&space.id, what, path)].as_i64();
    Some(json!({
        "space": space.id, "name": space.name, "path": path, "summary": ui::clean_line(text(raw, "summary"), 300),
        "starred": raw["starred"] == true, "draft": raw["draft_only"] == true, "newest": edited.map(|edited| edited.max(ran.unwrap_or(edited))),
    }))
}

fn run_key(space: &str, what: &str, path: &str) -> String {
    format!("{space}:{what}:{path}")
}

/// Starred ones first, then the newest. One without a date counts as new, as in the original.
fn arrange(rows: &mut [Value]) {
    rows.sort_by_key(|row| (row["starred"] != true, std::cmp::Reverse(row["newest"].as_i64().unwrap_or(i64::MAX))));
}

/// The pages of the server for an item.
fn links(view: &mut View, ids: &mut Vec<String>, screen: &Value) {
    let (what, path) = (text(screen, "what"), steps(text(screen, "path")));
    let server = text(screen, "server");
    for (verb, title) in [("get", "Open"), ("edit", "Edit")] {
        kit::link(view, ids, &format!("{title} {}", capital(what)), &format!("{server}{what}s/{verb}/{path}"));
    }
    kit::link(view, ids, "Open Past Runs", &format!("{server}runs/{path}"));
}

fn star(view: &mut View, row: &Value, what: &str) -> String {
    let starred = row["starred"] == true;
    let data = json!({"space": row["space"], "path": row["path"], "what": what, "starred": starred});
    view.action(if starred { "Remove Star" } else { "Add Star" }, "star", data)
}

/// Replaces values whose name says that they are private.
fn masked(value: &Value) -> Value {
    let private = |name: &str| ["secret", "token", "key", "password", "webhook"].iter().any(|word| name.to_lowercase().contains(word));
    match value {
        Value::Object(all) => {
            let one = |(name, value): (&String, &Value)| {
                let hidden = private(name) && !value.is_null() && !value.is_boolean();
                (name.clone(), if hidden { json!("(hidden)") } else { masked(value) })
            };
            Value::Object(all.iter().map(one).collect())
        }
        Value::Array(all) => all.iter().map(masked).collect(),
        other => other.clone(),
    }
}

fn settings_table(answer: &Value) -> String {
    let code = |raw: &str| format!("`{}`", ui::clean_line(raw, 2000).replace('`', "'").replace('|', "\\|"));
    let rows: String = masked(answer).as_object().into_iter().flatten().take(300).map(|(name, value)| format!("| {} | {} |\n", code(name), code(&value.to_string()))).collect();
    format!("| Setting | Value |\n| --- | --- |\n{rows}")
}

/// What is wrong with the address of a server.
fn server_error(raw: &str) -> Option<&'static str> {
    if raw.is_empty() {
        return Some("The item is required");
    }
    let Some(url) = url::Url::parse(raw).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && url.username().is_empty() && url.password().is_none()) else {
        return Some("Invalid URL");
    };
    if url.query().is_some() || url.fragment().is_some() {
        return Some("URL must not have any query or hashes.");
    }
    (!raw.ends_with('/')).then_some("URL must end with a trailing slash.")
}

fn slug(name: &str) -> String {
    name.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-")
}

/// The answer to "run this": the id of the job.
fn job_id(raw: &str) -> Option<&str> {
    let id = raw.trim().trim_matches('"');
    (id.len() >= 8 && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then_some(id)
}

struct Windmill;

impl Windmill {
    async fn list(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let what = text(screen, "what").to_owned();
        let known = spaces(ctx).await?;
        screen["spaces"] = known.iter().map(|space| json!([space.id, space.name])).collect();
        if screen["space"].is_null() {
            screen["space"] = json!(kit::remembered(ctx, &what).await);
        }
        let runs = sdk::read_store(ctx, RUNS).await.unwrap_or_default();
        let mut tasks = tokio::task::JoinSet::new();
        for (index, space) in known.iter().cloned().enumerate() {
            let rest = format!("{what}s/list");
            tasks.spawn(async move { (index, space.get(&rest).await.and_then(|answer| kit::listed(answer, "The server"))) });
        }
        let mut answers = vec![];
        while let Some(answer) = tasks.join_next().await {
            answers.push(answer.map_err(|_| "The work was interrupted")?);
        }
        answers.sort_by_key(|(index, _)| *index);
        let (mut rows, mut failed, mut first) = (vec![], vec![], None);
        for (index, answer) in answers {
            let space = &known[index];
            match answer {
                Ok(found) => rows.extend(found.iter().filter_map(|raw| item(space, &what, raw, &runs).map(|row| kit::with(row, json!({"server": space.server}))))),
                Err(fault) => {
                    failed.push(json!({"space": space.id, "name": space.name, "message": fault.message}));
                    first = first.or(Some(fault));
                }
            }
        }
        // One server that does not answer does not take the others away.
        if let Some(fault) = first.filter(|_| failed.len() == known.len()) {
            return Err(fault);
        }
        arrange(&mut rows);
        (screen["rows"], screen["failed"]) = (rows.into(), failed.into());
        Ok(())
    }

    /// Reads the inputs of a script or flow, and the resources that they can use.
    async fn form(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let space = space(ctx, text(screen, "space")).await?;
        let (what, path) = (text(screen, "what"), steps(text(screen, "path")));
        let place = if what == "script" { "p/" } else { "" };
        let about = space.get(&format!("{what}s/get/{place}{path}")).await?;
        if !about.is_object() {
            return Err(kit::unreadable("The server"));
        }
        let mut fields = inputs::fields(&about["schema"]);
        let types = inputs::resource_types(&fields);
        if !types.is_empty() {
            let address = kit::address("resources/list", &[("resource_type", &types.join(",")), ("per_page", "100")]);
            inputs::offer(&mut fields, &kit::listed(space.get(&address).await?, "The server")?);
        }
        screen["fields"] = fields.into();
        Ok(())
    }

    async fn submit(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let space = space(ctx, text(screen, "space")).await?;
        let values = inputs::collect(kit::array(&screen["fields"]), payload).map_err(|errors| {
            let errors: Vec<(&str, String)> = errors.iter().map(|(field, error)| (field.as_str(), error.clone())).collect();
            kit::invalid(screen, payload, &errors)
        })?;
        kit::typed(screen, payload);
        let mut body = Map::new();
        for (name, value) in values {
            let value = match value {
                Input::Ready(value) => value,
                Input::Resource(path) => space.get(&format!("resources/get_value/{}", steps(&path))).await?,
                Input::File(path) => {
                    let bytes = kit::blocking(move || files::read_bytes(&files::expand(&path), FILE)).await?;
                    let bytes = bytes.map_err(|error| Fault::titled("File Not Read", format!("{}: {error}", ui::clean_line(&name, 100))))?;
                    json!(base64::engine::general_purpose::STANDARD.encode(bytes))
                }
            };
            body.insert(name, value);
        }
        let (what, path) = (text(screen, "what").to_owned(), text(screen, "path").to_owned());
        let place = if what == "flow" { "f" } else { "p" };
        let request = Request::post(space.api(&format!("jobs/run/{place}/{}", steps(&path))), body.into());
        // Sent once: a second request would start a second job.
        let reply = kit::write(space.signed(request)).await?;
        let answer = reply.text();
        if !reply.ok() {
            space.judge(reply)?;
            return Err(kit::unreadable("The server"));
        }
        let job = job_id(&answer).ok_or_else(|| Fault::titled("No Clear Answer", "The server did not name the job. It may have started; look at the past runs before trying again."))?;
        let (name, now) = (run_key(&space.id, &what, &path), chrono::Utc::now().timestamp_millis());
        // Only the order of the list depends on this.
        let _ = sdk::update_store(ctx, RUNS, move |store| {
            let mut runs = store.as_object().cloned().unwrap_or_default();
            runs.insert(name, json!(now));
            let mut all: Vec<(String, Value)> = runs.into_iter().collect();
            all.sort_by_key(|(_, at)| std::cmp::Reverse(at.as_i64()));
            *store = Value::Object(all.into_iter().take(KEPT_RUNS).collect());
            Ok(())
        })
        .await;
        Ok(After::Push(json!({"kind": "job", "space": space.id, "server": space.server, "path": path, "job": job})))
    }

    async fn poll(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["live"] != true {
            return Ok(());
        }
        let space = space(ctx, text(screen, "space")).await?;
        let answer = space.get(&format!("jobs_u/completed/get_result_maybe/{}", encode(text(screen, "job")))).await?;
        let polls = screen["polls"].as_u64().unwrap_or(0).saturating_add(1);
        screen["polls"] = json!(polls);
        if answer["completed"] == true {
            screen["live"] = json!(false);
            screen["failed"] = json!(answer["success"] == false);
            screen["result"] = match &answer["result"] {
                Value::String(text) => json!(ui::bounded(text, 200_000)),
                other => json!(kit::fenced("json", &ui::bounded(&serde_json::to_string_pretty(other).unwrap_or_default(), 200_000))),
            };
        } else if polls >= POLLS {
            screen["live"] = json!(false);
        }
        Ok(())
    }

    /// Checks a workspace with its server and saves it.
    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let known = spaces(ctx).await?;
        let old = known.iter().find(|space| !space.id.is_empty() && space.id == text(screen, "id")).cloned();
        let server = given(payload, "remoteURL").to_owned();
        // The token never goes back into the form, so an empty field means the one from before.
        // A token belongs to its server: another address asks for it again.
        let mut token = given(payload, "workspaceToken").to_owned();
        if token.is_empty() && text(screen, "tokenServer") == server {
            token = text(screen, "token").to_owned();
        }
        if token.is_empty() {
            token = old.as_ref().filter(|old| old.server == server).map(|old| old.token.clone()).unwrap_or_default();
        }
        (screen["token"], screen["tokenServer"]) = (json!(token), json!(server));
        let mut payload = payload.clone();
        if let Some(values) = payload["formValues"].as_object_mut() {
            values.remove("workspaceToken");
        }
        let mut fresh = Space { id: old.as_ref().map(|old| old.id.clone()).unwrap_or_default(), name: given(&payload, "workspaceName").into(), server, slug: given(&payload, "workspaceId").into(), token };
        let mut errors = vec![];
        for (field, value) in [("workspaceName", &fresh.name), ("workspaceId", &fresh.slug), ("workspaceToken", &fresh.token)] {
            if value.is_empty() {
                errors.push((field, "The item is required".to_owned()));
            }
        }
        if !fresh.token.bytes().all(|b| b.is_ascii_graphic()) {
            errors.push(("workspaceToken", "Invalid Token".into()));
        }
        if let Some(error) = server_error(&fresh.server) {
            errors.push(("remoteURL", error.into()));
        }
        if errors.is_empty() && old.is_none() && known.iter().any(|space| space.slug == fresh.slug && space.server == fresh.server) {
            errors.push(("workspaceId", "Workspace already exists".into()));
        }
        if errors.is_empty() {
            let request = Request::post(format!("{}api/workspaces/exists", fresh.server), json!({"id": fresh.slug}));
            let problem = match fresh.signed(request).send().await {
                Err(error) => Some(("remoteURL", format!("Invalid URL. {error}"))),
                Ok(reply) if reply.status == 401 => Some(("workspaceToken", "Invalid Token".into())),
                Ok(reply) if reply.status != 200 => Some(("remoteURL", format!("Invalid URL. The server answered with HTTP {}.", reply.status))),
                Ok(reply) if reply.text().trim() != "true" => Some(("workspaceId", "Invalid Workspace".into())),
                Ok(_) => None,
            };
            errors.extend(problem);
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, &payload, &errors));
        }
        if fresh.id.is_empty() {
            let mut bytes = [0u8; 12];
            getrandom::fill(&mut bytes).map_err(|_| "This computer gave no random number")?;
            fresh.id = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        }
        let (name, title) = (fresh.name.clone(), if old.is_some() { "Workspace Edited" } else { "Workspace Saved" });
        let saved = secrets::update(ctx, STORE, move |store| {
            let entry = kit::with(fresh.json(), json!({"id": fresh.id}));
            let mut list = kit::array(&store["list"]).to_vec();
            match list.iter_mut().find(|space| text(space, "id") == fresh.id) {
                Some(place) => *place = entry,
                None => list.push(entry),
            }
            store["list"] = list.into();
            Ok(())
        });
        saved.await.map_err(|error| Fault::titled("Workspace Not Saved", error))?;
        kit::done(title, name)
    }

    async fn delete(&self, ctx: &ExtensionContext, id: String) -> Result<After, Fault> {
        let name = space(ctx, &id).await?.name;
        if !kit::confirm(ctx, "Delete Workspace?", &format!("“{name}” and its token are removed from Tezbar. Nothing changes on the server."), "Delete").await? {
            return Ok(After::Stay);
        }
        let removed = secrets::update(ctx, STORE, move |store| {
            let list = kit::array(&store["list"]).iter().filter(|space| text(space, "id") != id).cloned().collect();
            store["list"] = list;
            Ok(())
        });
        removed.await.map_err(|error| Fault::titled("Workspace Not Removed", error))?;
        kit::done("Workspace Removed", name)
    }

    fn items(&self, screen: &Value, view: &mut View) -> Page {
        let what = text(screen, "what");
        let title = format!("Windmill {}s", capital(what));
        if kit::array(&screen["spaces"]).is_empty() {
            let ids = [view.action("Add Workspace", "push", json!({"kind": "space"}))];
            return Page::new(title, kit::searchable(screen, "Search", false, vec![ui::empty("List.EmptyView", "No Workspaces Found", "Press Enter to add a new workspace.", &ids)]));
        }
        let chosen = self.current(screen);
        let here = |row: &&Value| chosen == "All" || text(row, "space") == chosen;
        let mut rows = vec![];
        for failed in kit::array(&screen["failed"]).iter().filter(here) {
            let actions = vec![reload(view)];
            let id = format!("failed-{}", text(failed, "space"));
            rows.push(("Not Available".to_owned(), Row { id: &id, title: text(failed, "name"), subtitle: text(failed, "message"), icon: kit::icon("raycast-exclamation-mark", "red"), actions, ..Row::default() }.build()));
        }
        let words = |row: &&Value| format!("{} {} {}", text(row, "path"), text(row, "summary"), text(row, "name"));
        let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter().filter(here), words);
        let look = match what {
            "flow" => "raycast-store",
            "script" => "raycast-code",
            _ => "raycast-app-window",
        };
        for row in found {
            let path = text(row, "path");
            let place = json!({"what": what, "path": path, "space": row["space"], "server": row["server"], "starred": row["starred"]});
            let mut actions = vec![];
            if what != "app" {
                actions.push(view.action(&format!("Open {} Form", capital(what)), "push", kit::with(json!({"kind": "form"}), place.clone())));
            }
            links(view, &mut actions, &place);
            actions.push(star(view, row, what));
            actions.push(reload(view));
            let title = format!("{path}{}{}", if row["starred"] == true { " ⭐️" } else { "" }, if row["draft"] == true { " 📝" } else { "" });
            let id = format!("{}:{path}", text(row, "space"));
            let accessories = vec![kit::tag(text(row, "name"), "blue")];
            rows.push((String::new(), Row { id: &id, title: &title, subtitle: text(row, "summary"), icon: kit::icon(look, "primary-text"), accessories, actions }.build()));
        }
        let mut children = if rows.is_empty() {
            let ids = [reload(view)];
            vec![kit::nothing(screen, &format!("No {}s", capital(what)), "", &ids)]
        } else {
            kit::sections(rows)
        };
        children.extend(self.menu(screen, view));
        Page::new(title, kit::searchable(screen, "Search by path, summary or workspace", hidden, children))
    }

    /// The chosen workspace, or all of them when it was removed.
    fn current<'a>(&self, screen: &'a Value) -> &'a str {
        let chosen = text(screen, "space");
        if kit::array(&screen["spaces"]).iter().any(|space| space[0] == chosen) { chosen } else { "All" }
    }

    fn form_page(&self, screen: &Value, view: &mut View) -> Page {
        let what = text(screen, "what");
        let mut ids = vec![view.submit(&format!("Submit {}", capital(what)), "submit", Value::Null)];
        links(view, &mut ids, screen);
        ids.push(star(view, screen, what));
        let mut fields = inputs::draw(screen);
        if fields.is_empty() {
            fields.push(kit::describe("", &format!("This {what} has no inputs.")));
        }
        Page::new(text(screen, "path"), kit::form(fields, ids))
    }

    fn job_page(&self, screen: &Value, view: &mut View) -> Page {
        let (server, job, live) = (text(screen, "server"), text(screen, "job"), screen["live"] == true);
        let url = format!("{server}run/{job}");
        let mut ids = vec![];
        kit::link(view, &mut ids, "Open Job", &url);
        if !live {
            ids.push(view.action("Poll Result", "poll", Value::Null));
        }
        kit::link(view, &mut ids, "Open Past Runs", &format!("{server}runs/{}", steps(text(screen, "path"))));
        let polls = screen["polls"].as_u64().unwrap_or(0);
        let state = match (screen["result"].as_str(), polls) {
            (Some(result), _) if screen["failed"] == true => format!("**The job failed.**\n\n{result}"),
            (Some(result), _) => result.to_owned(),
            (None, 0) => "The job was started. Poll its result here, or open the job in the browser.".into(),
            (None, _) if live => format!("⌛ Polled {polls} times..."),
            (None, _) => "The job is still running. Poll again, or open the job in the browser.".into(),
        };
        Page::new("Job", kit::detail(&format!("## Job URL: [Job {job}]({url})\n\n{state}"), vec![], ids))
    }

    fn manage(&self, screen: &Value, view: &mut View) -> Page {
        let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {}", text(row, "name"), text(row, "server")));
        let mut rows = vec![];
        for space in found {
            let id = text(space, "id");
            let mut actions = vec![view.action("Edit Workspace", "push", kit::with(json!({"kind": "space"}), space.clone()))];
            actions.push(view.action("View Workspace Settings", "push", json!({"kind": "settings", "space": id, "name": space["name"]})));
            actions.push(view.action("Add Workspace", "push", json!({"kind": "space"})));
            key(view, &["cmd"], "n");
            actions.push(view.action("Copy Config to Clipboard", "config", id));
            key(view, &["cmd", "shift"], "c");
            rows.push(Row { id, title: text(space, "name"), subtitle: text(space, "server"), icon: kit::icon("raycast-building", "blue"), actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let name = text(screen, "query");
            let ids = [view.action("Add Workspace", "push", json!({"kind": "space", "name": name, "slug": slug(name)}))];
            key(view, &["cmd"], "n");
            let hint = if name.is_empty() { "Type the name of your workspace to create one" } else { "Press Enter to add your workspace" };
            rows.push(ui::empty("List.EmptyView", "No Workspaces Found", hint, &ids));
        }
        Page::new("Windmill Workspaces", kit::searchable(screen, "Search workspaces", hidden, rows))
    }

    fn space_page(&self, screen: &Value, view: &mut View) -> Page {
        let (id, kept) = (text(screen, "id"), !text(screen, "id").is_empty() || !text(screen, "token").is_empty());
        let server = if text(screen, "server").is_empty() { CLOUD } else { text(screen, "server") };
        let hint = if kept { "Leave empty to keep the token" } else { "xXX...xxx" };
        let fields = vec![
            kit::field("TextField", "workspaceName", "Workspace Name", screen, json!(text(screen, "name")), json!({"placeholder": "Displayable name"})),
            kit::field("TextField", "workspaceId", "Workspace Id", screen, json!(text(screen, "slug")), json!({"placeholder": "Slug to uniquely identify your workspace"})),
            kit::field("TextField", "remoteURL", "Workspace Remote URL", screen, json!(server), json!({"placeholder": CLOUD})),
            kit::field("PasswordField", "workspaceToken", "Workspace Token", screen, json!(""), json!({"placeholder": hint})),
        ];
        let mut ids = vec![view.submit("Save Workspace", "save", Value::Null)];
        if !id.is_empty() {
            ids.push(danger(view, "Delete Workspace", "delete", id));
        }
        Page::new(if id.is_empty() { "Add Workspace" } else { "Edit Workspace" }, kit::form(fields, ids))
    }
}

fn reload(view: &mut View) -> String {
    let id = view.action("Reload", "refresh", Value::Null);
    key(view, &["cmd"], "r");
    id
}

impl App for Windmill {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "viewFlows" => kit::listing("items", json!({"what": "flow"})),
            "viewScripts" => kit::listing("items", json!({"what": "script"})),
            "viewApps" => kit::listing("items", json!({"what": "app"})),
            _ => kit::listing("spaces", json!({})),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "items" => self.list(ctx, screen).await,
            "form" => self.form(ctx, screen).await,
            "job" => self.poll(ctx, screen).await,
            "spaces" => {
                // Without the token: pages are kept in the session.
                let known = spaces(ctx).await?;
                screen["rows"] = known.iter().map(|space| json!({"id": space.id, "name": space.name, "server": space.server, "slug": space.slug})).collect();
                Ok(())
            }
            "settings" => {
                let answer = space(ctx, text(screen, "space")).await?.get("workspaces/get_settings").await?;
                screen["markdown"] = json!(settings_table(&answer));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "items" => self.items(screen, view),
            "form" => self.form_page(screen, view),
            "job" => self.job_page(screen, view),
            "space" => self.space_page(screen, view),
            "settings" => {
                let ids = vec![kit::refresh(view)];
                Page::new(format!("Settings of {}", text(screen, "name")), kit::detail(text(screen, "markdown"), vec![], ids))
            }
            _ => self.manage(screen, view),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let spaces = kit::array(&screen["spaces"]);
        if text(screen, "kind") != "items" || spaces.is_empty() {
            return None;
        }
        let options = std::iter::once(("All", "All")).chain(spaces.iter().map(|space| (space[0].as_str().unwrap_or_default(), space[1].as_str().unwrap_or_default())));
        Some(view.dropdown("Select Workspace", self.current(screen), "choose", options))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "choose" => {
                let choice = given(payload, "value").to_owned();
                if choice.is_empty() || self.current(screen) == choice {
                    return Ok(After::Stay);
                }
                screen["space"] = json!(choice);
                screen["shown"] = json!(kit::ROWS);
                kit::remember(ctx, text(screen, "what"), &choice).await?;
                Ok(After::Redraw)
            }
            "star" => {
                let space = space(ctx, text(&data, "space")).await?;
                let starred = data["starred"] == true;
                let verb = if starred { "unstar" } else { "star" };
                let request = Request::post(space.api(&format!("favorites/{verb}")), json!({"favorite_kind": data["what"], "path": data["path"]}));
                let reply = kit::write(space.signed(request)).await?;
                // The answer is a word or nothing, not JSON.
                if !reply.ok() {
                    space.judge(reply)?;
                    return Err(kit::unreadable("The server"));
                }
                if screen["kind"] == "form" {
                    kit::typed(screen, payload);
                }
                screen["starred"] = json!(!starred);
                kit::changed(if starred { "Star Removed" } else { "Star Added" }, text(&data, "path"))
            }
            "submit" => self.submit(ctx, payload, screen).await,
            "poll" => {
                (screen["live"], screen["polls"]) = (json!(true), json!(0));
                Ok(After::Reload)
            }
            "save" => self.save(ctx, payload, screen).await,
            "delete" => self.delete(ctx, data.as_str().unwrap_or_default().to_owned()).await,
            "config" => {
                let space = space(ctx, data.as_str().unwrap_or_default()).await?;
                Ok(After::Reply(ui::copy_text(ctx, &space.json().to_string(), "Copied with its token").await?))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let payload = kit::with(payload.clone(), json!({"command": command}));
    kit::serve(&Windmill, ctx, op, &payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_in_order_and_addresses_are_safe() {
        let space = Space::read(&json!({"id": "s1", "workspaceName": "Мой", "remoteURL": CLOUD, "workspaceId": "my team", "workspaceToken": "made-up"}));
        assert_eq!(space.api("x"), "https://app.windmill.dev/api/w/my%20team/x");
        let runs = json!({"s1:flow:f/old": 1_900_000_000_000i64});
        let raw = json!([{"path": "f/new", "edited_at": "2026-05-01T00:00:00Z"}, {"path": "f/old", "edited_at": "2020-01-01T00:00:00Z"}, {"path": "f/none", "draft_only": true}, {"path": "f/star", "starred": true, "edited_at": "2019-01-01T00:00:00Z"}, {}, null]);
        let mut rows: Vec<Value> = kit::array(&raw).iter().filter_map(|raw| item(&space, "flow", raw, &runs)).collect();
        arrange(&mut rows);
        assert_eq!(rows.iter().map(|row| text(row, "path")).collect::<Vec<_>>(), ["f/star", "f/none", "f/old", "f/new"]);
        assert!(!json!(rows).to_string().contains("made-up"));
        assert_eq!((steps("u/me/мой flow?x#y"), steps("../../a/./b")), ("u/me/%D0%BC%D0%BE%D0%B9%20flow%3Fx%23y".into(), "a/b".to_owned()));
    }

    #[test]
    fn server_addresses_are_checked() {
        for good in [CLOUD, "http://10.0.0.5:8000/", "https://a.example/windmill/"] {
            assert_eq!(server_error(good), None, "{good}");
        }
        for (bad, part) in [("", "required"), ("app.windmill.dev/", "Invalid"), ("file:///x/", "Invalid"), ("https://u:p@a.example/", "Invalid"), ("https://a.example/?q=/", "query"), ("https://a.example/#/", "query"), ("https://a.example", "slash")] {
            assert!(server_error(bad).unwrap().contains(part), "{bad}");
        }
        assert_eq!(slug(" My  New Team "), "my-new-team");
        assert_eq!((job_id("\"018f-aaaa-bbbb\"\n"), job_id("<html>"), job_id("")), (Some("018f-aaaa-bbbb"), None, None));
    }

    #[test]
    fn private_settings_are_hidden() {
        let table = settings_table(&json!({"workspace_id": "team", "slack_oauth_client_secret": "abc", "openai": {"api_Key": "abc", "on": true}, "list": [{"Token": "abc"}], "key_required": false, "webhook": null, "odd|name": "`x`"}));
        assert!(!table.contains("abc") && table.contains("| `workspace_id` | `\"team\"` |") && table.contains("| `key_required` | `false` |") && table.contains("odd\\|name"), "{table}");
    }
}
