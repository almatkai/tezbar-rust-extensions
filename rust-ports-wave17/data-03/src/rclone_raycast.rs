//! Remotes and file operations of rclone. Passwords go to rclone in the body of a request on this
//! computer, never as an argument, and are never shown. Whatever changes files asks first.
#[path = "rclone_raycast/daemon.rs"]
mod daemon;
#[path = "rclone_raycast/operations.rs"]
mod operations;
#[path = "rclone_raycast/options.rs"]
mod options;

use crate::chance;
use crate::kit::{
    array, aside, clean, confirm, copy, danger, describe, detail, field, form, given, key, nothing, row, serve, show, text, window, After, App, Call, Fault, Page, View,
};
use daemon::connect;
use operations::{Kind, Operation};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Long enough to sign in to a service in the browser, short enough for the limit of a command.
const SIGN_IN: u64 = 280;
const PRIVATE_NOTE: &str = "Closing this command ends the operation, because Tezbar ends the programs of a command together with it. For long transfers run your own daemon first; the Start Daemon command says how.";

struct Remotes<'a>(&'a str);

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        daemon::dispose(payload).await;
        return Ok(sdk::unchanged());
    }
    serve(&Remotes(command), ctx, op, payload, state).await
}

async fn launch(ctx: &ExtensionContext, command: &str, context: Value) -> Result<After, Fault> {
    let reply = ctx.host("host.window.launchCommand", json!({"commandName": command, "launchContext": context})).await?;
    ui::checked(reply, "Tezbar could not open the command")?;
    Ok(After::Stay)
}

fn gone(what: &str) -> Fault {
    Fault::new("Not Found", format!("rclone does not know this {what} anymore."))
}

async fn backend(rclone: &daemon::Rclone, name: &str) -> Result<Value, Fault> {
    let mut all = rclone.call("config/providers", json!({})).await?;
    all["providers"].as_array_mut().and_then(|all| all.iter_mut().find(|one| one["Name"] == name)).map(Value::take).ok_or_else(|| gone("backend"))
}

/// A name rclone accepts for a remote.
fn remote_name(raw: &str) -> Option<&str> {
    let fits = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '@' | ' ');
    (!raw.is_empty() && raw.len() <= 200 && raw.chars().all(fits) && !raw.starts_with(['-', ' ']) && !raw.ends_with(' ')).then_some(raw)
}

fn backend_title(one: &Value) -> String {
    let title = show(&one["Description"]).replace(" (this is not Google Drive)", "");
    if title.is_empty() { show(&one["Name"]) } else { title }
}

// ---- Loading ----

async fn load_remote(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let (rclone, name) = (connect(payload).await?, text(screen, "name").to_owned());
    let config = rclone.call("config/get", json!({"name": name})).await?;
    let Some(kind) = config["type"].as_str() else { return Err(gone("remote")) };
    // Names alone give away most secrets; the backend knows the rest.
    let known = backend(&rclone, kind).await.unwrap_or_default();
    let mut values = vec![];
    for (name, value) in config.as_object().into_iter().flatten().filter(|(name, _)| *name != "type") {
        let option = array(&known["Options"]).iter().find(|one| text(one, "Name") == name).unwrap_or(&Value::Null);
        let value = options::plain(value);
        let hidden = options::secret(name, option, &value);
        values.push(json!({"name": clean(name, 200), "hidden": hidden, "value": if hidden { String::new() } else { clean(&value, 1000) }}));
    }
    let mounts = rclone.call("mount/listmounts", json!({})).await.unwrap_or_default();
    let of_remote = |one: &&Value| text(one, "Fs") == name || text(one, "Fs").starts_with(&format!("{name}:"));
    let mounts: Vec<Value> = array(&mounts["mountPoints"])
        .iter()
        .filter(of_remote)
        .take(200)
        .map(|one| json!({"point": text(one, "MountPoint"), "fs": operations::visible(text(one, "Fs")), "since": show(&one["MountedOn"])}))
        .collect();
    screen["type"] = json!(clean(kind, 100));
    screen["values"] = json!(values);
    screen["mounts"] = json!(mounts);
    Ok(())
}

async fn load_form(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let rclone = connect(payload).await?;
    let (current, kind) = if screen["kind"] == "edit" {
        let config = rclone.call("config/get", json!({"name": screen["name"]})).await?;
        let kind = config["type"].as_str().ok_or_else(|| gone("remote"))?.to_owned();
        (config, kind)
    } else {
        (Value::Null, text(screen, "backend").to_owned())
    };
    let known = backend(&rclone, &kind).await?;
    let provider = current["provider"].as_str().unwrap_or(text(screen, "provider")).to_owned();
    let mut offered = options::offered(&known["Options"], &provider);
    if screen["kind"] == "create" {
        // Chosen on the screen before.
        offered.retain(|one| !options::is_provider(one));
    }
    screen["title"] = json!(backend_title(&known));
    screen["options"] = json!(offered);
    screen["current"] = current;
    Ok(())
}

async fn load_job(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let rclone = connect(payload).await?;
    if rclone.private() != (screen["private"] == true) {
        screen["live"] = json!(false);
        screen["result"] = json!("failed");
        screen["error"] = json!("The rclone that ran this operation has ended. Look at the target to see how far it came.");
        return Ok(());
    }
    let status = rclone.call("job/status", json!({"jobid": screen["job"]})).await?;
    let stats = rclone.call("core/stats", json!({"group": screen["group"]})).await.unwrap_or_default();
    let hide: Vec<String> = array(&screen["hide"]).iter().map(options::plain).collect();
    let done = status["finished"] == true;
    screen["facts"] = json!(operations::facts(&stats));
    screen["error"] = json!(daemon::scrub(text(&status, "error"), &hide));
    screen["result"] = json!(match (done, status["success"] == true) {
        (false, _) => "running",
        (true, true) => "done",
        (true, false) if screen["stopped"] == true => "stopped",
        _ => "failed",
    });
    screen["live"] = json!(!done);
    Ok(())
}

// ---- Views ----

fn draw_remotes(screen: &Value, view: &mut View) -> Page {
    let (found, more) = window(screen, array(&screen["remotes"]).iter(), |one| format!("{} {}", text(one, "name"), text(one, "type")));
    let refresh = view.action("Refresh Remotes", "refresh", Value::Null);
    key(view, "r");
    let create = view.action("Create Remote", "new", Value::Null);
    let mut rows = vec![];
    for one in found {
        let name = text(one, "name");
        let mut ids = vec![view.action("View Remote", "push", json!({"kind": "remote", "list": true, "name": name}))];
        ids.extend([refresh.clone(), create.clone(), danger(view, "Remove Remote", "remove", name)]);
        rows.push(row(&format!("remote-{name}"), name, "", "☁️", &[text(one, "type").into()], &ids));
    }
    if rows.is_empty() {
        rows.push(nothing("List", screen, "No Remotes Found", "Create one to reach your cloud storage or server.", &[create, refresh]));
    }
    Page { title: "Remotes".into(), root: ui::node("List", json!({"searchBarPlaceholder": "Search remotes"}), rows), more }
}

fn draw_remote(screen: &Value, view: &mut View) -> Page {
    let name = text(screen, "name");
    let edit = view.action("Edit Remote", "push", json!({"kind": "edit", "name": name}));
    let run = view.action("Run Operation", "operate", name);
    let remove = danger(view, "Remove Remote", "remove-this", name);
    let common = [edit.clone(), run.clone(), remove.clone()];
    let mut children = vec![];
    let (values, _) = window(screen, array(&screen["values"]).iter(), |one| format!("{} {}", text(one, "name"), text(one, "value")));
    let mut rows = vec![];
    if text(screen, "query").is_empty() {
        rows.push(row("type", "type", text(screen, "type"), "☁️", &[], &common));
    }
    for one in values {
        let (title, value) = (text(one, "name"), text(one, "value"));
        let hidden = one["hidden"] == true;
        let mut ids = vec![];
        if !hidden {
            ids.push(copy(view, "Copy Value", value, "Value copied"));
        }
        ids.extend(common.iter().cloned());
        rows.push(row(&format!("value-{title}"), title, if hidden { "Set, not shown" } else { value }, if hidden { "🔒" } else { "" }, &[], &ids));
    }
    if !rows.is_empty() {
        children.push(ui::section("Details", rows));
    }
    let (mounts, _) = window(screen, array(&screen["mounts"]).iter(), |one| format!("{} {}", text(one, "point"), text(one, "fs")));
    let mut rows = vec![];
    for (index, one) in mounts.into_iter().enumerate() {
        let ids = [danger(view, "Unmount", "unmount", text(one, "point"))];
        rows.push(row(&format!("mount-{index}"), text(one, "point"), text(one, "fs"), "💽", &[text(one, "since").chars().take(16).collect()], &ids));
    }
    if !rows.is_empty() {
        children.push(ui::section("Mount Points", rows));
    }
    if text(screen, "query").is_empty() {
        let actions = [("Edit Remote", "✏️", edit), ("Run Operation", "▶️", run), ("Remove Remote", "🗑", remove)];
        children.push(ui::section("Actions", actions.into_iter().map(|(title, icon, id)| row(title, title, "", icon, &[], &[id])).collect()));
    }
    if children.is_empty() {
        children.push(nothing("List", screen, "No Options", "", &common));
    }
    Page::new(format!("{name} Options"), ui::node("List", json!({"searchBarPlaceholder": "Search options"}), children))
}

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let (edit, name, all) = (screen["kind"] == "edit", text(screen, "name"), array(&screen["options"]));
    let mut children = vec![];
    if edit {
        children.push(describe("Remote", name));
    } else {
        children.push(field("TextField", "name", "Name", screen, json!(""), "my-remote"));
    }
    children.push(describe("Type", text(screen, "title")));
    if !text(screen, "provider").is_empty() {
        children.push(describe("Provider", text(screen, "provider")));
    }
    children.extend(options::fields(all, screen, &screen["current"]));
    if !edit {
        children.push(describe("", "For some services rclone opens your browser to sign in and waits there for a few minutes."));
    }
    let mut ids = vec![view.submit(if edit { "Save Changes" } else { "Create Remote" }, if edit { "save" } else { "create" }, Value::Null)];
    if all.iter().any(|one| one["Advanced"] == true) {
        let title = if screen["advanced"] == true { "Hide Advanced Options" } else { "Show Advanced Options" };
        ids.push(view.submit(title, "advanced", Value::Null));
    }
    Page::new(if edit { format!("Edit {name}") } else { "Create Remote".into() }, form(children, ids))
}

fn draw_backends(screen: &Value, view: &mut View) -> Page {
    let choose_provider = screen["kind"] == "provider";
    let (found, more) = window(screen, array(&screen["found"]).iter(), |one| format!("{} {}", text(one, "title"), text(one, "name")));
    let mut rows = vec![];
    for one in found {
        let name = text(one, "name");
        let next = if choose_provider {
            json!({"kind": "create", "backend": screen["backend"], "provider": name})
        } else if one["providers"] == true {
            json!({"kind": "provider", "list": true, "backend": name})
        } else {
            json!({"kind": "create", "backend": name})
        };
        let id = view.action(if choose_provider { "Select Provider" } else { "Select Backend" }, "push", next);
        rows.push(row(&format!("choice-{name}"), text(one, "title"), name, "🗄", &[], &[id]));
    }
    if rows.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        rows.push(nothing("List", screen, "Nothing to Choose From", "rclone named no backends.", &[refresh]));
    }
    let hint = if choose_provider { "Select a provider" } else { "Select a backend" };
    Page { title: "Create Remote".into(), root: ui::node("List", json!({"searchBarPlaceholder": hint}), rows), more }
}

fn draw_operations(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for one in operations::ALL.iter().filter(|one| crate::kit::matches(text(screen, "query"), &format!("{} {}", one.id, one.about))) {
        let id = view.action(&format!("Open {}", one.id), "push", json!({"kind": "operation", "op": one.id, "remote": screen["remote"]}));
        let mut item = row(one.id, one.id, "", "", &[], &[id]);
        aside(&mut item, &format!("### {}\n\n{}", one.id, one.about), &[]);
        rows.push(item);
    }
    let children = if rows.is_empty() { vec![nothing("List", screen, "", "", &[])] } else { vec![ui::section("Operations", rows)] };
    Page::new("Run Operation", ui::node("List", json!({"searchBarPlaceholder": "Search operations", "isShowingDetail": true}), children))
}

fn draw_operation(one: &Operation, screen: &Value, view: &mut View) -> Page {
    let mut children = vec![describe(one.id, &one.about.replace("**", ""))];
    let remote = text(screen, "remote");
    let start = if remote.is_empty() { String::new() } else { format!("{remote}:/") };
    let first = if one.kind == Kind::Address { "destination" } else { "source" };
    for (id, title, hint) in operations::inputs(one.kind) {
        children.push(field("TextField", id, title, screen, json!(if *id == first { start.as_str() } else { "" }), hint));
    }
    if screen["private"] == true {
        children.push(describe("", if one.kind == Kind::Mount { MOUNT_NOTE } else { PRIVATE_NOTE }));
    }
    let shown = screen["flags"] == true;
    if shown {
        children.extend(options::flag_fields(array(&screen["options"]), screen));
    }
    let ids = vec![view.submit("Run", "run", Value::Null), view.submit(if shown { "Hide Flags" } else { "Show Flags" }, "flags", Value::Null)];
    Page::new(one.id, form(children, ids))
}

const MOUNT_NOTE: &str = "A mount lives as long as the rclone that made it, and Tezbar ends the programs of a command together with it. Run your own daemon first; the Start Daemon command says how.";

fn draw_job(screen: &Value, view: &mut View) -> Page {
    let (name, error) = (text(screen, "op"), text(screen, "error"));
    let (heading, mut body) = match text(screen, "result") {
        "running" => ("Running", String::new()),
        "done" => ("Finished", "rclone reports no errors.".into()),
        "stopped" => ("Stopped", "The operation was stopped. What was done before stays done.".into()),
        _ => ("Failed", "The operation did not finish. What was done before stays done.".into()),
    };
    if !error.is_empty() && screen["result"] == "failed" {
        body = format!("{body}\n\n{}", ui::escape_markdown(error));
    }
    let mut ids = vec![];
    if screen["result"] == "running" {
        if screen["private"] == true {
            body = PRIVATE_NOTE.into();
        }
        ids.push(danger(view, "Stop", "stop", Value::Null));
    }
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let pair = |one: &Value| (text(&json!({"a": one[0]}), "a").to_owned(), text(&json!({"a": one[1]}), "a").to_owned());
    let facts: Vec<(String, String)> = array(&screen["places"]).iter().chain(array(&screen["facts"])).map(pair).collect();
    Page::new(format!("{name}: {heading}"), detail(&format!("# {name}: {heading}\n\n{body}"), &facts, ids))
}

fn draw_daemon(screen: &Value, view: &mut View) -> Page {
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    let body = if let Some(pid) = screen["pid"].as_u64() {
        ids.push(danger(view, "Stop Daemon", "quit", Value::Null));
        format!("# rclone Daemon Is Running\n\nThe other commands use it, and what they start goes on after you close them.\n\nProcess: {pid}")
    } else {
        ids.insert(0, copy(view, "Copy Start Command", daemon::START, "Command copied"));
        format!(
            "# No rclone Daemon Is Running\n\nTezbar ends the programs of a command together with it, so a daemon started here would not stay. Start it in a terminal:\n\n```\n{}\n```\n\nThe other commands work without it: they start an rclone of their own and end it when you close them. Mounts and long transfers need the daemon.",
            daemon::START
        )
    };
    Page::new("rclone Daemon", detail(&body, &[], ids))
}

impl App for Remotes<'_> {
    fn home(&self, payload: &Value) -> Value {
        let remote = remote_name(text(&payload["launchContext"], "remote")).unwrap_or_default();
        match self.0 {
            "list-remotes" => json!({"kind": "remotes", "list": true}),
            "create-remote" => json!({"kind": "backends", "list": true}),
            "run-operation" => json!({"kind": "operations", "list": true, "remote": remote}),
            _ => json!({"kind": "daemon"}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "remotes" => {
                let rclone = connect(payload).await?;
                let names = rclone.call("config/listremotes", json!({})).await?;
                let dump = rclone.call("config/dump", json!({})).await?;
                let all = array(&names["remotes"]).iter().filter_map(Value::as_str).take(5000);
                screen["remotes"] = json!(all.map(|name| json!({"name": name, "type": show(&dump[name]["type"])})).collect::<Vec<_>>());
            }
            "remote" => load_remote(payload, screen).await?,
            "edit" | "create" => load_form(payload, screen).await?,
            "backends" => {
                let all = connect(payload).await?.call("config/providers", json!({})).await?;
                let one = |one: &Value| json!({"name": text(one, "Name"), "title": backend_title(one), "providers": array(&one["Options"]).iter().any(options::is_provider)});
                let mut found: Vec<Value> = array(&all["providers"]).iter().filter(|one| !text(one, "Name").is_empty() && one["Hide"] != true).map(one).collect();
                found.sort_by(|a, b| text(a, "name").cmp(text(b, "name")));
                screen["found"] = json!(found);
            }
            "provider" => {
                let known = backend(&connect(payload).await?, text(screen, "backend")).await?;
                let option = array(&known["Options"]).iter().find(|one| options::is_provider(one)).ok_or_else(|| gone("backend"))?;
                let one = |one: &Value| json!({"name": show(&one["Value"]), "title": if show(&one["Help"]).is_empty() { show(&one["Value"]) } else { show(&one["Help"]) }});
                screen["found"] = json!(array(&option["Examples"]).iter().map(one).filter(|one| !text(one, "name").is_empty()).collect::<Vec<_>>());
            }
            "operation" => {
                let rclone = connect(payload).await?;
                screen["private"] = json!(rclone.private());
                let Some(one) = operations::find(text(screen, "op")).filter(|_| screen["flags"] == true && screen["options"].is_null()) else { return Ok(()) };
                let info = rclone.call("options/info", json!({})).await?;
                let now = rclone.call("options/get", json!({})).await?;
                screen["options"] = json!(options::flags(&info, &now, &one.main_groups(), one.blocks));
            }
            "job" => load_job(payload, screen).await?,
            "daemon" => screen["pid"] = json!(daemon::running().await),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "remotes" => draw_remotes(screen, view),
            "remote" => draw_remote(screen, view),
            "edit" | "create" => draw_form(screen, view),
            "backends" | "provider" => draw_backends(screen, view),
            "job" => draw_job(screen, view),
            "created" => {
                let name = text(screen, "name");
                let ids = vec![view.action("Run Operation", "operate", name), copy(view, "Copy Name", name, "Name copied")];
                Page::new("Remote Created", detail(&format!("# {} Created\n\nThe remote is ready to use.", ui::escape_markdown(name)), &[], ids))
            }
            "operation" => match operations::find(text(screen, "op")) {
                Some(one) => draw_operation(one, screen, view),
                None => draw_operations(screen, view),
            },
            "operations" => draw_operations(screen, view),
            _ => draw_daemon(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, call: Call<'_>, screen: &mut Value) -> Result<After, Fault> {
        let payload = call.payload;
        let named = call.data.as_str().unwrap_or_default();
        match call.verb {
            "new" => launch(ctx, "create-remote", json!({})).await,
            "operate" => launch(ctx, "run-operation", json!({"remote": named})).await,
            "remove" | "remove-this" => {
                let question = "rclone forgets the settings and the sign-in of this remote. The files stored there stay. This cannot be undone.";
                if !confirm(ctx, &format!("Remove {named}?"), question, "Remove").await? {
                    return Ok(After::Stay);
                }
                connect(payload).await?.call("config/delete", json!({"name": named})).await?;
                let said = format!("{} removed", clean(named, 200));
                Ok(if call.verb == "remove" { After::Changed(said) } else { After::Done(said) })
            }
            "unmount" => {
                connect(payload).await?.call("mount/unmount", json!({"mountPoint": named})).await?;
                Ok(After::Changed("Unmounted".into()))
            }
            "advanced" => {
                screen["values"] = options::without_secrets(array(&screen["options"]), &payload["formValues"]);
                screen["advanced"] = json!(screen["advanced"] != true);
                Ok(After::Redraw)
            }
            "create" => create(payload, screen).await,
            "save" => save(payload, screen).await,
            "flags" => {
                screen["values"] = payload["formValues"].clone();
                screen["flags"] = json!(screen["flags"] != true);
                Ok(After::Reload)
            }
            "run" => run(ctx, payload, screen).await,
            "stop" => {
                connect(payload).await?.call("job/stop", json!({"jobid": screen["job"]})).await?;
                screen["stopped"] = json!(true);
                Ok(After::Reload)
            }
            "quit" => {
                let question = "Everything this rclone still does ends: transfers stop and mounted folders disappear.";
                if !confirm(ctx, "Stop the rclone Daemon?", question, "Stop Daemon").await? {
                    return Ok(After::Stay);
                }
                daemon::quit().await?;
                screen["pid"] = Value::Null;
                Ok(After::Said("Daemon stopped".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

async fn create(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let all = array(&screen["options"]).to_vec();
    screen["values"] = options::without_secrets(&all, &payload["formValues"]);
    let name = remote_name(given(payload, "name")).ok_or_else(|| Fault::new("Check the Name", "Use letters, digits, spaces and the characters _ - . + @ for the name of the remote."))?;
    let (mut parameters, secrets) = options::changes(&all, &payload["formValues"], &Value::Null)?;
    if !text(screen, "provider").is_empty() {
        parameters.insert("provider".into(), screen["provider"].clone());
    }
    let rclone = connect(payload).await?;
    // rclone would silently replace a remote of the same name.
    let known = rclone.call("config/listremotes", json!({})).await?;
    if array(&known["remotes"]).iter().any(|one| one == name) {
        return Err(Fault::new("Name Already Used", format!("There is a remote called {name}. Choose another name.")));
    }
    let body = json!({"name": name, "type": screen["backend"], "parameters": parameters, "opt": {"obscure": true}});
    rclone.send("config/create", body, SIGN_IN, &secrets).await.map_err(|fault| {
        Fault::new("Remote Not Finished", format!("{} List Remotes shows whether an unfinished remote was left behind.", fault.message))
    })?;
    Ok(After::Next(json!({"kind": "created", "name": name})))
}

async fn save(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let all = array(&screen["options"]).to_vec();
    screen["values"] = options::without_secrets(&all, &payload["formValues"]);
    let (mut parameters, secrets) = options::changes(&all, &payload["formValues"], &screen["current"])?;
    if parameters.is_empty() {
        return Ok(After::Said("No changes to save".into()));
    }
    if !screen["current"]["token"].is_null() && !parameters.contains_key("token") {
        // Otherwise rclone would ask to sign in again after every change.
        parameters.insert("config_refresh_token".into(), json!("false"));
    }
    let name = text(screen, "name");
    let body = json!({"name": name, "parameters": parameters, "opt": {"obscure": true}});
    connect(payload).await?.send("config/update", body, SIGN_IN, &secrets).await?;
    Ok(After::Done(format!("{} updated", clean(name, 200))))
}

async fn run(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let one = operations::find(text(screen, "op")).ok_or_else(|| gone("operation"))?;
    screen["values"] = payload["formValues"].clone();
    let flags = if screen["flags"] == true { array(&screen["options"]) } else { &[] };
    let plan = one.plan(payload, options::changed(flags, &payload["formValues"])?)?;
    let rclone = connect(payload).await?;
    if one.kind == Kind::Mount && rclone.private() {
        return Err(Fault::new("Start Your Own Daemon First", MOUNT_NOTE));
    }
    if !confirm(ctx, &format!("Run {}?", one.id), &plan.question, one.button).await? {
        return Ok(After::Stay);
    }
    let mut body = plan.body;
    if one.kind == Kind::Mount {
        rclone.send(&plan.path, Value::Object(body), 60, &plan.secrets).await?;
        return Ok(After::Said("Mounted".into()));
    }
    let group = format!("tezbar-{}", chance::hex(8)?);
    body.insert("_async".into(), json!(true));
    body.insert("_group".into(), json!(group));
    let reply = rclone.send(&plan.path, Value::Object(body), 60, &plan.secrets).await?;
    let job = reply["jobid"].as_u64().ok_or_else(|| Fault::new("No Answer About the Start", "It is not known whether rclone started. Look at the target before you run this again."))?;
    let places: Vec<Value> = plan.places.iter().map(|(title, place)| json!([title, place])).collect();
    Ok(After::Push(json!({
        "kind": "job", "live": true, "op": one.id, "job": job, "group": group, "private": rclone.private(), "places": places, "hide": plan.secrets,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_remotes() {
        for good in ["drive", "Мой диск", "a_b-c.d+e@f"] {
            assert_eq!(remote_name(good), Some(good));
        }
        for bad in ["", "-a", " a", "a ", "a:b", "a/b", "a\nb", "a,b"] {
            assert_eq!(remote_name(bad), None, "{bad}");
        }
    }
}
