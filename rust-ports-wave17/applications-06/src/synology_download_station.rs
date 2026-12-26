//! Synology Download Station: the tasks of a NAS, over its web interface.
//!
//! Every call is a POST, so that neither the password nor the session id is in an address. The
//! session lives in memory only and ends when the command closes.
use crate::kit::{self, array, field, form, text, After, App, Call, Fact, Fault, Page, Row, View};
use reqwest::{redirect, Client};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

const LIMIT: usize = 8 * 1024 * 1024;
const SHOWN: usize = 500;
const FILTERS: [(&str, &str); 6] =
    [("all", "All Tasks"), ("downloading", "Downloading"), ("finished", "Finished"), ("paused", "Paused"), ("waiting", "Waiting"), ("error", "Error")];
const TASKS: &str = "DownloadStation/task.cgi";
const REFUSED: &str = "Sign-In Failed";

#[derive(Clone, PartialEq)]
struct Nas {
    url: String,
    user: String,
    password: String,
    /// The user allowed a certificate that nobody has signed, for this address only.
    unverified: bool,
}

fn nas(preferences: &Value) -> Result<Nas, Fault> {
    let url = kit::server(preferences, "nasUrl", "NAS address", "", true)?;
    let (user, password) = (text(preferences, "username").trim(), text(preferences, "password"));
    if user.is_empty() || password.is_empty() {
        return Err(Fault::setup("Sign-In Missing", "Add the user name and the password of your Synology account in the extension settings."));
    }
    Ok(Nas { url, user: user.into(), password: password.into(), unverified: preferences["allowOwnCertificate"] == true })
}

fn client(unverified: bool) -> Result<&'static Client, String> {
    static CLIENTS: [OnceLock<Result<Client, String>>; 2] = [const { OnceLock::new() }; 2];
    CLIENTS[usize::from(unverified)]
        .get_or_init(|| {
            let builder = Client::builder()
                // The password stays with the address the user entered.
                .redirect(redirect::Policy::none())
                .danger_accept_invalid_certs(unverified)
                .connect_timeout(Duration::from_secs(6))
                .user_agent("Tezbar-Extension/0.1");
            builder.build().map_err(|_| "Could not start the HTTP client".into())
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Tests only: every request goes to `<origin>/<real host>/<path>`, as in the shared kit.
#[cfg(feature = "fixture-network")]
fn route(real: Url) -> Result<Url, String> {
    let origin = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").map_err(|_| "The test gave no server")?;
    let mut routed = Url::parse(&origin).map_err(|_| "Invalid fixture origin")?;
    if routed.scheme() != "http" || routed.host_str() != Some("127.0.0.1") {
        return Err("Fixture origin must be http://127.0.0.1:<port>".into());
    }
    routed.set_path(&format!("/{}{}", real.host_str().unwrap_or_default(), real.path()));
    Ok(routed)
}

#[cfg(not(feature = "fixture-network"))]
fn route(real: Url) -> Result<Url, String> {
    Ok(real)
}

/// Whether the certificate is the reason why no connection was made.
fn is_certificate(error: &reqwest::Error) -> bool {
    let mut source = std::error::Error::source(error);
    while let Some(inner) = source {
        if inner.to_string().to_lowercase().contains("certificate") {
            return true;
        }
        source = inner.source();
    }
    false
}

/// What the NAS answered: the data, or the number of its error.
async fn post(nas: &Nas, path: &str, fields: &[(&str, &str)]) -> Result<Result<Value, u64>, Fault> {
    let real = Url::parse(&format!("{}/webapi/{path}", nas.url)).map_err(|_| "Invalid address")?;
    let request = client(nas.unverified)?.post(route(real)?).timeout(Duration::from_secs(15)).form(fields);
    let mut response = request.send().await.map_err(|error| {
        if is_certificate(&error) {
            return Fault::setup("Certificate Not Trusted", "The NAS uses a certificate that nobody has signed. If this is your own NAS in your own network, allow its certificate in the extension settings.");
        }
        let why = if error.is_timeout() { "The NAS took too long to answer." } else { "The NAS cannot be reached. Check that it is on, that you are in its network, and that the address with its port is right." };
        Fault::setup("No Connection", why)
    })?;
    let status = response.status();
    if status.is_redirection() {
        return Err(Fault::setup("Another Address", "The NAS sends requests on to another address. Enter that address in the extension settings, usually the one with https:// and port 5001."));
    }
    if !status.is_success() {
        return Err(Fault::setup("Not a Synology NAS?", format!("The server answered with HTTP {}. Check the address and that Download Station is installed.", status.as_u16())));
    }
    let mut body = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection to the NAS dropped")? {
        if body.len() + chunk.len() > LIMIT {
            return Err("The NAS sent more than Tezbar can show".into());
        }
        body.extend_from_slice(&chunk);
    }
    let answer: Value = serde_json::from_slice(&body).unwrap_or_default();
    match answer["success"].as_bool() {
        Some(true) => Ok(Ok(answer["data"].clone())),
        Some(false) => Ok(Err(answer["error"]["code"].as_u64().unwrap_or(100))),
        None => Err(Fault::setup("Not a Synology NAS?", "The server answered, but not like a Synology NAS. Check the address in the extension settings.")),
    }
}

fn sign_in_fault(code: u64) -> Fault {
    let reason = match code {
        400 => "The NAS does not know this user name and password. Check both in the extension settings.",
        401 => "This account is turned off on the NAS.",
        402 => "This account may not use Download Station.",
        403 | 404 | 406 => "This account needs a second code to sign in, which cannot be entered here. Use an account of its own for Download Station, without two-step sign-in.",
        407 => "The NAS has blocked this computer after too many failed sign-ins. Wait, or remove the block on the NAS.",
        408..=410 => "The password has expired. Set a new one on the NAS.",
        _ => return Fault::setup(REFUSED, format!("The NAS refused the sign-in (error {code}). Check that Download Station is installed.")),
    };
    Fault::setup(REFUSED, reason)
}

fn task_fault(code: u64) -> Fault {
    let reason = match code {
        101 => "The NAS did not understand the request.",
        102 => "Download Station is not installed or not running on the NAS.",
        103 | 104 => "The version of Download Station on the NAS does not offer this.",
        105 => "This account may not do that.",
        400 => "The file could not be uploaded.",
        401 => "The NAS has reached its number of tasks. Remove some first.",
        402 => "The NAS refuses this destination folder.",
        403 => "The destination folder does not exist on the NAS.",
        404 => "This task does not exist any more.",
        405 => "The task cannot do that at the moment.",
        406 => "No default destination folder is set in Download Station.",
        _ => return Fault::titled("The NAS Refused", format!("It gave the error number {code}.")),
    };
    Fault::titled("The NAS Refused", reason)
}

/// The session ids of the open commands and where they belong. They are never written to a file.
type Sessions = HashMap<String, (Nas, String)>;

fn sessions() -> MutexGuard<'static, Sessions> {
    static ALL: OnceLock<Mutex<Sessions>> = OnceLock::new();
    ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

async fn sign_in(nas: &Nas) -> Result<String, Fault> {
    let fields = [
        ("api", "SYNO.API.Auth"), ("version", "3"), ("method", "login"), ("account", nas.user.as_str()),
        ("passwd", nas.password.as_str()), ("session", "DownloadStation"), ("format", "sid"),
    ];
    let data = post(nas, "auth.cgi", &fields).await?.map_err(sign_in_fault)?;
    let sid = text(&data, "sid");
    if sid.is_empty() { Err(sign_in_fault(100)) } else { Ok(sid.to_owned()) }
}

async fn sign_out(session: &str) {
    let known = sessions().remove(session);
    if let Some((nas, sid)) = known {
        let fields = [("api", "SYNO.API.Auth"), ("version", "1"), ("method", "logout"), ("session", "DownloadStation"), ("_sid", &sid)];
        // The NAS ends a forgotten session by itself, so a failure here is not worth a message.
        let _ = tokio::time::timeout(Duration::from_secs(5), post(&nas, "auth.cgi", &fields)).await;
    }
}

/// Calls the task interface, signed in. An expired session is renewed once; the refused call had no
/// effect, so repeating it is safe.
async fn tasks(call: Call<'_>, version: &str, method: &str, fields: &[(&str, &str)]) -> Result<Value, Fault> {
    let nas = nas(call.preferences())?;
    let known = sessions().get(call.session()).filter(|(known, _)| *known == nas).map(|(_, sid)| sid.clone());
    let fresh = known.is_none();
    let mut sid = match known {
        Some(sid) => sid,
        None => sign_in(&nas).await?,
    };
    for last in [fresh, true] {
        sessions().insert(call.session().to_owned(), (nas.clone(), sid.clone()));
        let mut all = vec![("api", "SYNO.DownloadStation.Task"), ("version", version), ("method", method), ("_sid", sid.as_str())];
        all.extend_from_slice(fields);
        match post(&nas, TASKS, &all).await? {
            Ok(data) => return Ok(data),
            Err(105 | 106 | 107 | 119) if !last => {}
            Err(106 | 107 | 119) => break,
            Err(code) => return Err(task_fault(code)),
        }
        sessions().remove(call.session());
        sid = sign_in(&nas).await?;
    }
    sessions().remove(call.session());
    Err(Fault::titled("Session Ended", "The NAS ended the session. Try again."))
}

/// Numbers that some versions send as text.
fn number(value: &Value) -> u64 {
    value.as_u64().or_else(|| value.as_str()?.trim().parse().ok()).or_else(|| value.as_f64().filter(|n| *n > 0.0).map(|n| n as u64)).unwrap_or_default()
}

/// The parts of a task that are shown. The password of an archive is not one of them.
fn slim(raw: &Value) -> Option<Value> {
    let id = text(raw, "id");
    if id.is_empty() {
        return None;
    }
    let (detail, transfer) = (&raw["additional"]["detail"], &raw["additional"]["transfer"]);
    let line = |value: &Value| ui::clean_line(value.as_str().unwrap_or_default(), 600);
    let mut task = json!({
        "id": id, "title": line(&raw["title"]), "type": line(&raw["type"]), "status": line(&raw["status"]), "user": line(&raw["username"]),
        "size": number(&raw["size"]), "done": number(&transfer["size_downloaded"]), "pieces": number(&transfer["downloaded_pieces"]),
        "down": number(&transfer["speed_download"]), "up": number(&transfer["speed_upload"]),
        "destination": line(&detail["destination"]), "uri": ui::bounded(text(detail, "uri"), 8_000),
        "problem": line(&raw["status_extra"]["error_detail"]).replace('_', " "),
    });
    if let Some(task) = task.as_object_mut() {
        for name in ["create_time", "started_time", "completed_time", "waiting_seconds", "total_pieces", "connected_peers", "connected_seeders", "connected_leechers", "total_peers", "seedelapsed"] {
            task.insert(name.into(), json!(number(&detail[name])));
        }
    }
    Some(task)
}

fn status_name(status: &str) -> &str {
    match status {
        "waiting" => "Waiting",
        "downloading" => "Downloading",
        "paused" => "Paused",
        "finished" => "Finished",
        "finishing" => "Finishing",
        "extracting" => "Extracting",
        "error" => "Error",
        "seeding" => "Seeding",
        "hash_checking" => "Checking",
        "filehosting_waiting" => "Waiting for the File Host",
        _ => "Unknown",
    }
}

fn color(status: &str) -> &'static str {
    match status {
        "waiting" => "yellow",
        "downloading" => "blue",
        "paused" => "orange",
        "extracting" => "purple",
        "error" => "red",
        "finished" | "finishing" | "seeding" => "green",
        _ => "secondary-text",
    }
}

fn active(status: &str) -> bool {
    matches!(status, "downloading" | "extracting" | "finishing" | "seeding" | "waiting" | "hash_checking" | "filehosting_waiting")
}

fn size(bytes: u64) -> String {
    let (mut value, mut unit) = (bytes as f64, "B");
    for next in ["KB", "MB", "GB", "TB", "PB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    let shown = format!("{value:.1}");
    format!("{} {unit}", shown.strip_suffix(".0").unwrap_or(&shown))
}

/// Whole percent; 100 only when nothing is missing.
fn percent(done: u64, total: u64) -> u64 {
    if total == 0 { 0 } else { (u128::from(done.min(total)) * 100 / u128::from(total)) as u64 }
}

/// How long the rest takes at this speed, or nothing when that is not known.
fn remaining(done: u64, total: u64, speed: u64) -> String {
    let Some(seconds) = total.saturating_sub(done).checked_div(speed).filter(|_| done < total) else { return String::new() };
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3_599 => format!("{}m", seconds / 60),
        3_600..=86_399 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// Addresses that Download Station takes, one on each line.
fn addresses(typed: &str) -> Result<Vec<String>, String> {
    let lines: Vec<&str> = typed.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    if lines.is_empty() {
        return Err("Enter an address".into());
    }
    let good = |line: &str| {
        let lower = line.to_lowercase();
        if lower.starts_with("magnet:?") {
            return lower.contains("xt=urn:") && !line.contains(char::is_whitespace);
        }
        let known = Url::parse(line).is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "ftp") && url.host_str().is_some());
        known && !line.contains(char::is_whitespace)
    };
    if let Some(bad) = lines.iter().position(|line| !good(line)) {
        return Err(if lines.len() == 1 { "Enter an address that starts with http://, https://, ftp:// or magnet:".into() } else { format!("Line {} is not a web, FTP or magnet address", bad + 1) });
    }
    Ok(lines.into_iter().map(str::to_owned).collect())
}

struct DownloadStation<'a>(&'a str);

impl DownloadStation<'_> {
    async fn fetch(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let data = tasks(call, "1", "list", &[("additional", "detail,transfer")]).await?;
        let rows: Vec<Value> = array(&data["tasks"]).iter().filter_map(slim).collect();
        screen["total"] = json!(rows.len());
        screen["tasks"] = json!(rows);
        Ok(())
    }
}

impl App for DownloadStation<'_> {
    fn home(&self, _call: Call) -> Value {
        json!({"kind": if self.0 == "add-task" { "add" } else { "list" }})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "add" {
            // Says at once what is missing in the settings, before anything is typed.
            return nas(call.preferences()).map(|_| ());
        }
        if screen["filter"].is_null() {
            let store = sdk::read_store(call.ctx, "view").await?;
            let filter = text(&store, "filter");
            screen["filter"] = json!(if FILTERS.iter().any(|(value, _)| *value == filter) { filter } else { "all" });
        }
        self.fetch(call, screen).await
    }

    async fn tick(&self, call: Call<'_>, screen: &mut Value) -> Result<After, Fault> {
        let moving = screen["kind"] == "list" && array(&screen["tasks"]).iter().any(|task| active(text(task, "status")));
        // A refused sign-in is not repeated by itself: the NAS would block this computer.
        if !moving || screen["offline"] == "refused" {
            return Ok(After::Stay);
        }
        let before = screen["tasks"].clone();
        match self.fetch(call, screen).await {
            Ok(()) => {
                let news = screen["tasks"] != before || !screen["offline"].is_null();
                screen["offline"] = Value::Null;
                Ok(if news { After::Redraw } else { After::Stay })
            }
            // The list stays; one notice is enough until the NAS answers again.
            Err(fault) if fault.title == REFUSED => {
                screen["offline"] = json!("refused");
                Err(fault)
            }
            Err(_) if screen["offline"] == true => Ok(After::Stay),
            Err(fault) => {
                screen["offline"] = json!(true);
                Err(fault)
            }
        }
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "add" { add_form(screen, view) } else { list_page(screen, view) }
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        let (id, title) = (text(&data, "id"), text(&data, "title"));
        match verb {
            "filter" => {
                let filter = call.field("value").to_owned();
                if FILTERS.iter().any(|(value, _)| *value == filter) {
                    screen["filter"] = json!(filter);
                    let keep = move |store: &mut Value| {
                        *store = json!({"filter": filter});
                        Ok(())
                    };
                    kit::change(call.ctx, "view", keep).await?;
                }
                Ok(After::Redraw)
            }
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "pause" | "resume" => {
                judge(&tasks(call, "1", verb, &[("id", id)]).await?)?;
                Ok(After::Changed(format!("{}: {title}", if verb == "pause" { "Paused" } else { "Resumed" })))
            }
            "delete" => {
                let question = format!("Download Station removes the task \"{title}\". A download that is not finished is lost.");
                if !kit::confirm(call.ctx, "Delete this task?", &question, "Delete").await? {
                    return Ok(After::Stay);
                }
                judge(&tasks(call, "1", "delete", &[("id", id)]).await?)?;
                Ok(After::Changed(format!("Deleted: {title}")))
            }
            "create" => {
                let kept = ["url", "destination"];
                let destination = call.field("destination").trim().trim_matches('/').to_owned();
                let mut errors = vec![];
                let found = addresses(call.field("url")).map_err(|error| errors.push(("url", error))).unwrap_or_default();
                if destination.chars().count() > 200 {
                    errors.push(("destination", "This folder path is too long".to_owned()));
                }
                if !errors.is_empty() {
                    return Err(kit::invalid(call, screen, &kept, &errors));
                }
                kit::keep(call, screen, &kept);
                let joined = found.join(",");
                // Several addresses go in one field with commas between them, so a comma inside one is encoded.
                let uri = if found.len() == 1 { joined } else { found.iter().map(|one| one.replace(',', "%2C")).collect::<Vec<_>>().join(",") };
                let mut fields = vec![("uri", uri.as_str())];
                if !destination.is_empty() {
                    fields.push(("destination", &destination));
                }
                tasks(call, "3", "create", &fields).await?;
                *screen = json!({"kind": "add"});
                if self.0 == "add-task" { Ok(After::Opened(json!({"kind": "list"}), "Task created".into())) } else { Ok(After::Done("Task created".into())) }
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// The NAS answers for every task by itself, also when it refused.
fn judge(data: &Value) -> Result<(), Fault> {
    match array(data).iter().map(|row| number(&row["error"])).find(|code| *code != 0) {
        Some(code) => Err(task_fault(code)),
        None => Ok(()),
    }
}

fn add_form(screen: &Value, view: &mut View) -> Page {
    let add = view.submit("Add Task", "create", Value::Null);
    let fields = vec![
        field("TextArea", "url", "Address", screen, json!(""), json!({"placeholder": "https://…, ftp://… or magnet:…", "info": "Several addresses go on lines of their own."})),
        field("TextField", "destination", "Destination Folder", screen, json!(""), json!({"placeholder": "Empty: the default folder", "info": "A shared folder of the NAS, for example video/new."})),
    ];
    Page::new("Add New Download Task", form(fields, vec![add]))
}

fn facts(task: &Value) -> Vec<Fact> {
    let get = |name: &str| number(&task[name]);
    let some = |name: &str| Some(get(name)).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default();
    let time = |name: &str| i64::try_from(get(name)).ok().and_then(|seconds| seconds.checked_mul(1000)).map(kit::local).unwrap_or_default();
    let (status, done, total) = (text(task, "status"), get("done"), get("size"));
    let progress = if total == 0 { String::new() } else { format!("{}% ({} of {})", percent(done, total), size(done), size(total)) };
    let waiting = get("waiting_seconds");
    let mut facts = vec![
        Fact::label("Name", text(task, "title")),
        Fact::label("Destination", text(task, "destination")),
        Fact::label("Size", size(total)),
        Fact::Line,
        Fact::Tags("Status".into(), vec![status_name(status).into()]),
        Fact::label("Problem", text(task, "problem")),
        Fact::label("Progress", progress),
        Fact::label("Download Speed", format!("{}/s", size(get("down")))),
        Fact::label("Upload Speed", format!("{}/s", size(get("up")))),
        Fact::label("Time Remaining", if status == "downloading" { remaining(done, total, get("down")) } else { String::new() }),
        Fact::Line,
        Fact::Tags("Type".into(), vec![text(task, "type").to_uppercase()]),
        Fact::label("User", text(task, "user")),
        Fact::label("Created", time("create_time")),
        Fact::label("Started", time("started_time")),
        Fact::label("Completed", time("completed_time")),
        Fact::label("Waiting Time", if waiting > 0 { kit::count(usize::try_from(waiting).unwrap_or(usize::MAX), "second") } else { String::new() }),
    ];
    if text(task, "type") == "bt" {
        facts.push(Fact::Line);
        let names = [
            ("Total Pieces", "total_pieces"), ("Downloaded Pieces", "pieces"), ("Connected Peers", "connected_peers"),
            ("Connected Seeders", "connected_seeders"), ("Connected Leechers", "connected_leechers"), ("Total Peers", "total_peers"),
        ];
        facts.extend(names.iter().map(|(title, name)| Fact::label(title, some(name))));
        let seeded = get("seedelapsed");
        facts.push(Fact::label("Seeding Time", if seeded > 0 { format!("{}h {}m", seeded / 3600, seeded % 3600 / 60) } else { String::new() }));
    }
    facts
}

fn row(task: &Value, details: bool, shared: &[String], view: &mut View) -> Value {
    let (id, title, status) = (text(task, "id"), text(task, "title"), text(task, "status"));
    let data = json!({"id": id, "title": title});
    let mut actions = vec![shared[0].clone()];
    if matches!(status, "downloading" | "waiting" | "seeding") {
        actions.push(view.action("Pause Task", "pause", data.clone()));
        kit::shortcut(view, "ctrl+r");
    }
    if matches!(status, "paused" | "error") {
        actions.push(view.action("Resume Task", "resume", data.clone()));
        kit::shortcut(view, "ctrl+r");
    }
    actions.push(view.action("Delete Task", "delete", data));
    kit::danger(view);
    kit::shortcut(view, "ctrl+x");
    actions.push(view.action("Copy Task Title", "copy", title));
    kit::shortcut(view, "cmd+c");
    if !text(task, "uri").is_empty() {
        actions.push(view.action("Copy Download URL", "copy", text(task, "uri")));
        kit::shortcut(view, "cmd+shift+c");
    }
    actions.extend_from_slice(&shared[1..]);
    let (done, total, down, up) = (number(&task["done"]), number(&task["size"]), number(&task["down"]), number(&task["up"]));
    let mut accessories = vec![];
    if status == "downloading" && total > 0 && !details {
        accessories.push(kit::note(format!("{}%", percent(done, total))));
        accessories.push(kit::note(if up > 0 { format!("↑ {}/s", size(up)) } else { String::new() }));
        accessories.push(kit::note(if down > 0 { format!("↓ {}/s", size(down)) } else { String::new() }));
        accessories.push(kit::note(remaining(done, total, down)));
    }
    let glyph = match text(task, "type") {
        "bt" => "◎",
        "http" | "https" => "↗",
        "ftp" => "▱",
        _ => "▤",
    };
    let size = if details { String::new() } else { size(total) };
    let mut item = Row { id, title, subtitle: &size, icon: kit::icon(glyph, color(status)), accessories, actions, ..Row::default() }.build();
    if details {
        kit::aside(&mut item, "", facts(task));
    }
    item
}

fn list_page(screen: &Value, view: &mut View) -> Page {
    let (filter, details) = (text(screen, "filter"), screen["details"] == true);
    let toggle = view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null);
    let add = view.action("Add New Task", "push", json!({"kind": "add"}));
    kit::shortcut(view, "cmd+n");
    let refresh = kit::refresh(view, "Refresh Tasks");
    let shared = [toggle, add.clone(), refresh.clone()];
    let wanted: Vec<&Value> = array(&screen["tasks"]).iter().filter(|task| filter == "all" || task["status"] == filter).collect();
    let mut groups: Vec<(&str, Vec<Value>)> = vec![];
    for task in wanted.iter().take(SHOWN) {
        let status = text(task, "status");
        let item = row(task, details, &shared, view);
        match groups.iter_mut().find(|(name, _)| *name == status) {
            Some((_, rows)) => rows.push(item),
            None => groups.push((status, vec![item])),
        }
    }
    let mut children: Vec<Value> = groups
        .into_iter()
        .map(|(status, rows)| {
            let count = kit::count(rows.len(), "task");
            let mut section = ui::section(status_name(status), rows);
            section["props"]["subtitle"] = json!(count);
            section
        })
        .collect();
    if children.is_empty() {
        let name = FILTERS.iter().find(|(value, _)| *value == filter).map_or("", |(_, name)| name);
        let (title, about) = if filter == "all" { ("No Download Tasks".to_owned(), "Add an address, and the NAS downloads it.") } else { (format!("No {name} Tasks"), "Choose another status, or add a task.") };
        children = vec![ui::empty("List.EmptyView", &title, about, &[add, refresh])];
    }
    if wanted.len() > SHOWN {
        children.push(ui::section(&format!("The first {SHOWN} of {} tasks", wanted.len()), vec![]));
    }
    let any = !wanted.is_empty();
    let menu = view.dropdown("Filter Tasks by Status", filter, "filter", FILTERS.into_iter());
    let props = json!({"searchBarPlaceholder": "Search download tasks", "searchBarAccessory": menu, "isShowingDetail": details && any});
    Page::new("Download Tasks", kit::list(children, props))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let reply = kit::serve(&DownloadStation(command), ctx, op, payload, state).await;
    if op == "extension:dispose-session" {
        sign_out(text(payload, "sessionId")).await;
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_for_numbers() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(1 << 30), "1 GB");
        assert!(size(u64::MAX).ends_with(" PB"));
        assert_eq!((percent(999, 1000), percent(5, 0), percent(u64::MAX, u64::MAX), percent(7, 5)), (99, 0, 100, 100));
        assert_eq!(remaining(0, 600, 10), "1m");
        assert_eq!((remaining(0, 600, 0), remaining(600, 600, 5)), (String::new(), String::new()));
    }

    #[test]
    fn addresses_are_checked() {
        assert_eq!(addresses(" https://a.example/x?y=1,2 \n\nftp://b.example/f").unwrap().len(), 2);
        let magnet = format!("magnet:?dn=x&xt=urn:btih:{}", "a".repeat(40));
        assert!(addresses(&magnet).is_ok());
        for bad in ["", " \n", "file:///etc/passwd", "a.example/x", "magnet:?dn=x", "https://a.example/a b", "https://"] {
            assert!(addresses(bad).is_err(), "{bad}");
        }
        assert!(addresses("https://a.example\nnope").unwrap_err().contains("Line 2"));
    }

    #[test]
    fn a_task_loses_its_archive_password() {
        let raw = json!({"id": "dbid_1", "title": "Файл\n.iso", "size": "2048", "status": "downloading", "type": "bt", "username": "u",
            "additional": {"detail": {"unzip_password": "hunter2", "uri": "magnet:?x"}, "transfer": {"size_downloaded": 1024, "speed_download": 1.5}}});
        let task = slim(&raw).unwrap();
        assert_eq!((task["title"].as_str(), task["size"].as_u64(), task["down"].as_u64()), (Some("Файл .iso"), Some(2048), Some(1)));
        assert!(!task.to_string().contains("hunter2"));
        assert!(slim(&json!({"title": "x"})).is_none() && slim(&json!(5)).is_none());
        assert_eq!(slim(&json!({"id": "a", "additional": 5})).unwrap()["size"], 0);
    }

    #[test]
    fn a_refusal_for_one_task_counts() {
        assert!(judge(&json!([{"id": "a", "error": 0}])).is_ok() && judge(&Value::Null).is_ok());
        assert!(judge(&json!([{"id": "a", "error": 405}])).unwrap_err().message.contains("at the moment"));
        assert!(sign_in_fault(400).settings && sign_in_fault(403).message.contains("two-step"));
    }
}
