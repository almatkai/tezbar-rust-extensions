//! Processes of PM2: a list with details, and start, stop, restart, reload and delete.
//!
//! It talks to the PM2 daemon that is already running, over the socket that `pm2` itself uses. It
//! never starts a daemon: Tezbar ends everything an extension started when its command closes, and
//! the user's processes would end with it.
use crate::kit::{self, changed, fact, tag, tagged, text, After, App, Fact, Fault, Page, Row, View};
use crate::{places, process::{Job, Trouble}};
use serde_json::{json, Value};
use std::{io::{Error, ErrorKind}, path::{Path, PathBuf}, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const EXAMPLE: &str = "raycast-pm2-example";
const EXAMPLE_PAGE: &str = "http://127.0.0.1:3000";
/// A page that shows the time, to try PM2 out with.
const EXAMPLE_CODE: &str = r#"// Started by the PM2 extension of Tezbar. Delete the process "raycast-pm2-example" to end it.
const http = require("http");
http
  .createServer((_, answer) => {
    answer.setHeader("Content-Type", "text/plain; charset=utf-8");
    answer.end(`PM2 keeps this page running. It is ${new Date().toLocaleTimeString()}.\n`);
  })
  .listen(3000, "127.0.0.1");
"#;
/// The largest answer that is read. The daemon sends the whole environment of every process.
const LARGEST: usize = 32 * 1024 * 1024;
const REPLY_ID: &str = "tezbar:0";

/// One message of the daemon's protocol: a version and a count in one byte, then every part with
/// its length. A part is `j:` with JSON or `s:` with text.
fn message(method: &str, argument: &Value) -> Vec<u8> {
    let call = json!({"type": "call", "method": method, "args": [argument]});
    let parts = [format!("j:{call}"), format!("s:{REPLY_ID}")];
    let mut bytes = vec![0x10 | 2];
    for part in parts {
        bytes.extend(u32::try_from(part.len()).unwrap_or(0).to_be_bytes());
        bytes.extend(part.as_bytes());
    }
    bytes
}

async fn answer(stream: &mut (impl AsyncRead + Unpin)) -> Result<Value, Error> {
    let odd = || Error::from(ErrorKind::InvalidData);
    loop {
        let count = stream.read_u8().await? & 0x0f;
        let (mut parts, mut total) = (vec![], 0usize);
        for _ in 0..count {
            let length = usize::try_from(stream.read_u32().await?).map_err(|_| odd())?;
            total = total.saturating_add(length);
            if total > LARGEST {
                return Err(odd());
            }
            let mut part = vec![0; length];
            stream.read_exact(&mut part).await?;
            parts.push(part);
        }
        // Something else than the answer to our question is passed over.
        if parts.last().is_some_and(|id| id.strip_prefix(b"s:") == Some(REPLY_ID.as_bytes())) {
            let body = parts.first().and_then(|body| body.strip_prefix(b"j:")).ok_or_else(odd)?;
            return serde_json::from_slice(body).map_err(|_| odd());
        }
    }
}

async fn ask(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), method: &str, argument: &Value) -> Result<Value, Error> {
    stream.write_all(&message(method, argument)).await?;
    stream.flush().await?;
    answer(stream).await
}

#[cfg(unix)]
async fn connect(home: &Path) -> Result<tokio::net::UnixStream, Error> {
    tokio::net::UnixStream::connect(home.join("rpc.sock")).await
}

/// On Windows PM2 uses one fixed name, whatever its home folder is.
#[cfg(all(windows, not(feature = "fixture-network")))]
fn pipe() -> Option<String> {
    Some(r"\\.\pipe\rpc.sock".into())
}

/// Test builds never reach a real daemon.
#[cfg(all(windows, feature = "fixture-network"))]
fn pipe() -> Option<String> {
    std::env::var("TEZBAR_W17_PM2_PIPE").ok().filter(|name| name.starts_with(r"\\.\pipe\tezbar-"))
}

#[cfg(windows)]
async fn connect(_home: &Path) -> Result<tokio::net::windows::named_pipe::NamedPipeClient, Error> {
    const BUSY: i32 = 231;
    let name = pipe().ok_or(ErrorKind::NotFound)?;
    let mut tries = 0;
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(&name) {
            Err(error) if error.raw_os_error() == Some(BUSY) && tries < 40 => tries += 1,
            result => return result,
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct Daemon {
    home: PathBuf,
}

impl Daemon {
    /// Calls one method of the daemon. It is called once; a change is never repeated.
    async fn call(&self, method: &str, argument: Value, seconds: u64) -> Result<Value, Fault> {
        let work = async {
            let mut stream = connect(&self.home).await.map_err(|error| self.absent(&error))?;
            ask(&mut stream, method, &argument).await.map_err(|error| match error.kind() {
                ErrorKind::InvalidData => Fault::titled("Unreadable Answer", "The PM2 daemon answered in a form that is not known, or with too much data."),
                _ => Fault::titled("Connection Lost", "The PM2 daemon closed the connection before it answered. Refresh and look at the processes."),
            })
        };
        let late = |_| Fault::titled("No Answer From PM2", format!("The PM2 daemon did not answer within {seconds} seconds. What was asked may still happen; refresh and look."));
        let reply = tokio::time::timeout(Duration::from_secs(seconds), work).await.map_err(late)??;
        match &reply["error"] {
            Value::Null => Ok(reply["args"][0].clone()),
            Value::String(why) => Err(Fault::titled("PM2 Reported a Problem", ui::clean_line(why, 300))),
            other => {
                let why = ui::clean_line(text(other, "message"), 300);
                Err(Fault::titled("PM2 Reported a Problem", if why.is_empty() { "The daemon gave no reason.".into() } else { why }))
            }
        }
    }

    fn absent(&self, error: &Error) -> Fault {
        if error.kind() == ErrorKind::PermissionDenied {
            return Fault::titled("PM2 Belongs to Another User", "A PM2 daemon is running, but this user may not talk to it. It was probably started by an administrator.");
        }
        let place = if cfg!(windows) { String::new() } else { format!(" for the folder {}", self.home.display()) };
        Fault::setup(
            "PM2 Is Not Running",
            format!("No PM2 daemon is running{place}. Start one in a terminal, for example with “pm2 resurrect” or “pm2 start app.js”, then press Refresh. Tezbar does not start it for you: it ends everything an extension started when the command closes, and your processes would stop with it."),
            None,
        )
    }
}

/// What is shown of a process. The daemon also sends all environment variables, which may hold
/// passwords; they are dropped here.
fn process(raw: &Value) -> Option<Value> {
    let env = &raw["pm2_env"];
    let id = raw["pm_id"].as_u64()?;
    let line = |value: &Value| match value {
        Value::String(s) => ui::clean_line(s, 500),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    };
    Some(json!({
        "id": id, "name": line(&raw["name"]), "pid": line(&raw["pid"]), "namespace": line(&env["namespace"]), "version": line(&env["version"]),
        "mode": line(&env["exec_mode"]), "program": line(&env["_"]), "pidFile": line(&env["pm_pid_path"]), "script": line(&env["pm_exec_path"]),
        "since": env["pm_uptime"].as_i64(), "user": line(&env["username"]), "watch": line(&env["watch"]), "status": line(&env["status"]),
        "cpu": raw["monit"]["cpu"].as_f64(), "memory": raw["monit"]["memory"].as_u64(),
    }))
}

fn status_color(status: &str) -> &'static str {
    match status {
        "online" => "green",
        "stopping" => "yellow",
        "launching" => "blue",
        "errored" => "orange",
        "one-launch-status" => "magenta",
        _ => "secondary-text",
    }
}

fn cpu(process: &Value) -> String {
    process["cpu"].as_f64().map(|share| format!("CPU {share}%")).unwrap_or_default()
}

/// With one decimal, counted as the original does: a megabyte is 1024 × 1000 bytes.
fn memory(process: &Value) -> String {
    let Some(tenths) = process["memory"].as_u64().map(|bytes| bytes.saturating_add(51_200) / 102_400) else { return String::new() };
    if tenths % 10 == 0 { format!("Memory {} MB", tenths / 10) } else { format!("Memory {}.{} MB", tenths / 10, tenths % 10) }
}

/// How long something runs, in its largest unit.
fn span(milliseconds: i64) -> String {
    let minutes = milliseconds.max(0) / 60_000;
    let (count, unit) = match minutes {
        0 => return "less than a minute".into(),
        1..=59 => (minutes, "minute"),
        60..=1439 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// The `pm2` program that belongs to a Node.js.
fn program(node: &Path) -> Option<PathBuf> {
    let folder = node.parent()?;
    let mut roots = vec![folder.join("node_modules")];
    roots.extend(folder.parent().map(|above| above.join("lib").join("node_modules")));
    if !cfg!(feature = "fixture-network") {
        roots.push(places::roaming_data().join("npm").join("node_modules"));
        roots.push(places::home().join(".npm-global").join("lib").join("node_modules"));
        roots.extend(["/opt/homebrew/lib/node_modules", "/usr/local/lib/node_modules"].map(PathBuf::from));
    }
    roots.into_iter().map(|root| root.join("pm2").join("bin").join("pm2")).find(|path| path.is_file())
}

struct Manager {
    daemon: Daemon,
    /// The folder comes from the settings, so the `pm2` program has to be told.
    chosen_home: bool,
    node: String,
}

impl Manager {
    /// Runs `pm2 start` on a small script. The daemon runs already, so the new process is its child
    /// and not one of ours.
    async fn start_example(&self, ctx: &ExtensionContext) -> Result<After, Fault> {
        let node = if self.node.trim().is_empty() { places::program("node", &[]) } else { Some(places::expand(&self.node)) };
        let node = node.filter(|path| path.is_absolute() && path.is_file()).ok_or_else(|| {
            Fault::setup("Node.js Not Found", "Enter the full path of your Node.js program in the extension settings, for example /opt/homebrew/bin/node.", None)
        })?;
        let pm2 = program(&node).ok_or_else(|| Fault::titled("PM2 Program Not Found", "The example is started with the pm2 program, which was not found beside this Node.js. Install it with “npm install -g pm2”."))?;
        let script = ctx.paths.data_dir.join("raycast-pm2-example.js");
        std::fs::create_dir_all(&ctx.paths.data_dir).and_then(|()| std::fs::write(&script, EXAMPLE_CODE)).map_err(|_| "The example could not be written to the extension's folder")?;
        // Without a running daemon the program would start one here, and it would end with this command.
        self.daemon.call("ping", json!({}), 10).await?;
        let args = [pm2.as_os_str(), "start".as_ref(), script.as_os_str(), "--name".as_ref(), EXAMPLE.as_ref()];
        let mut job = Job::new(&node, &args, &ctx.paths.data_dir).seconds(60);
        if self.chosen_home {
            job = job.set("PM2_HOME", self.daemon.home.as_os_str());
        }
        let done = job.run().await.map_err(|trouble| match trouble {
            Trouble::Start(why) => Fault::titled("PM2 Did Not Start", why),
            Trouble::Late(seconds) => Fault::titled("No Answer From PM2", format!("pm2 did not finish within {seconds} seconds and was stopped. Refresh and look for the example.")),
        })?;
        if !done.success {
            return Err(Fault::titled("The Example Did Not Start", done.reason()));
        }
        if kit::confirm(ctx, "Open the Example in the Browser?", &format!("The example answers at {EXAMPLE_PAGE} as long as nothing else uses that port."), "Open").await? {
            ui::open_url(ctx, EXAMPLE_PAGE).await?;
        }
        changed("Example Started", EXAMPLE)
    }

    fn actions(process: &Value, view: &mut View) -> Vec<String> {
        let status = text(process, "status");
        let target = json!({"id": process["id"], "name": process["name"]});
        let mut ids = vec![view.action("Toggle Detail", "detail", Value::Null)];
        if status != "online" {
            ids.push(view.action("Start", "start", target.clone()));
        }
        if !matches!(status, "stopping" | "stopped") {
            ids.push(view.action("Stop", "stop", target.clone()));
        }
        ids.push(view.action("Restart", "restart", target.clone()));
        ids.push(view.action("Reload", "reload", target.clone()));
        ids.push(kit::refresh(view));
        ids.push(kit::danger(view, "Delete", "delete", target));
        ids
    }

    fn facts(process: &Value) -> Vec<Fact> {
        let since = process["since"].as_i64().map(|since| span(chrono::Utc::now().timestamp_millis().saturating_sub(since))).unwrap_or_default();
        let labels = [("name", "name"), ("pm_id", "id"), ("pid", "pid"), ("namespace", "namespace"), ("version", "version"), ("exec_mode", "mode"), ("env._", "program"), ("pm_pid_path", "pidFile"), ("pm_exec_path", "script")];
        let mut facts: Vec<Fact> = labels.into_iter().map(|(title, key)| fact(title, kit::id(&process[key]))).collect();
        facts.extend([fact("pm_uptime", since), fact("username", text(process, "user")), fact("watch", text(process, "watch")), Fact::Line]);
        let status = text(process, "status");
        facts.extend([tagged("status", status, status_color(status)), tagged("cpu", cpu(process), "blue"), tagged("memory", memory(process), "blue")]);
        facts
    }
}

impl App for Manager {
    fn home(&self, _payload: &Value) -> Value {
        kit::listing("processes", Value::Null)
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let all = self.daemon.call("getMonitorData", json!({}), 15).await?;
        let all = all.as_array().ok_or_else(|| Fault::titled("Unreadable Answer", "The PM2 daemon sent no list of processes."))?;
        screen["processes"] = all.iter().filter_map(process).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let all = kit::array(&screen["processes"]);
        let example = (!all.iter().any(|p| p["name"] == EXAMPLE)).then(|| view.action("Start Example Process", "example", Value::Null));
        let detail = screen["detail"] == true;
        let (found, hidden) = kit::window(screen, all.iter(), |p| format!("{} {} {} {}", text(p, "name"), text(p, "namespace"), text(p, "status"), p["id"]));
        let mut rows = vec![];
        for process in found {
            let mut actions = Self::actions(process, view);
            actions.extend(example.clone());
            let status = text(process, "status");
            let mut accessories = vec![tag(status, status_color(status))];
            if !detail {
                accessories.extend([tag(cpu(process), "blue"), tag(memory(process), "blue")]);
            }
            let title = if text(process, "name").is_empty() { "UNTITLED" } else { text(process, "name") };
            let mut row = Row { id: &process["id"].to_string(), title, accessories, actions, ..Row::default() }.build();
            kit::aside(&mut row, "", Self::facts(process));
            rows.push(row);
        }
        let empty = rows.is_empty();
        if empty {
            let ids: Vec<String> = example.into_iter().chain([kit::refresh(view)]).collect();
            rows.push(kit::nothing(screen, "No Processes", "PM2 is running, but manages no process yet.", &ids));
        }
        let mut root = kit::searchable(screen, "Search processes", hidden, rows);
        root["props"]["isShowingDetail"] = json!(detail && !empty);
        Page::new("PM2", root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (id, name) = (data["id"].clone(), text(&data, "name"));
        let label = format!("“{name}” (pm_id {id})");
        let (method, argument, said) = match verb {
            "detail" => {
                screen["detail"] = json!(screen["detail"] != true);
                return Ok(After::Redraw);
            }
            "example" => return self.start_example(ctx).await,
            // The daemon keeps the environment of the process, so nothing gets lost by starting it here.
            "start" => ("restartProcessId", json!({"id": id, "env": {}}), "Started"),
            "restart" => ("restartProcessId", json!({"id": id, "env": {}}), "Restarted"),
            "reload" => ("reloadProcessId", json!({"id": id, "env": {}}), "Reloaded"),
            "stop" => {
                if !kit::confirm(ctx, "Stop This Process?", &format!("{label} is ended. It stays in the list and can be started again."), "Stop").await? {
                    return Ok(After::Stay);
                }
                ("stopProcessId", id, "Stopped")
            }
            "delete" => {
                if !kit::confirm(ctx, "Delete This Process From PM2?", &format!("{label} is ended and removed from the list of PM2. Its files and logs stay."), "Delete").await? {
                    return Ok(After::Stay);
                }
                ("deleteProcessId", id, "Deleted")
            }
            _ => return Ok(After::Redraw),
        };
        let reply = self.daemon.call(method, argument, 60).await?;
        // The daemon reports some failures inside a good answer.
        if reply["error"] == true {
            return Err(Fault::titled("PM2 Reported a Problem", ui::clean_line(text(&reply, "message"), 300)));
        }
        changed(said, name)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "api" {
        if op != "extension:run-command" {
            return Ok(tezbar_extension_sdk::unchanged());
        }
        return Err("Other extensions use this command to pass instructions to PM2, and Tezbar does not hand those over. Open “PM2 List” to manage your processes.".into());
    }
    let preferences = &payload["preferences"];
    let chosen = text(preferences, "pm2Home").trim();
    let home = if chosen.is_empty() { places::home().join(".pm2") } else { places::expand(chosen) };
    let app = Manager { daemon: Daemon { home }, chosen_home: !chosen.is_empty(), node: text(preferences, "nodePath").to_owned() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(parts: &[&str]) -> Vec<u8> {
        let mut bytes = vec![0x10 | u8::try_from(parts.len()).unwrap()];
        for part in parts {
            bytes.extend(u32::try_from(part.len()).unwrap().to_be_bytes());
            bytes.extend(part.as_bytes());
        }
        bytes
    }

    #[test]
    fn messages_have_the_form_pm2_reads() {
        let bytes = message("ping", &json!({}));
        assert_eq!(bytes[0], 0x12);
        let length = usize::try_from(u32::from_be_bytes(bytes[1..5].try_into().unwrap())).unwrap();
        assert_eq!(&bytes[5..7], b"j:");
        let call: Value = serde_json::from_slice(&bytes[7..5 + length]).unwrap();
        assert_eq!(call, json!({"type": "call", "method": "ping", "args": [{}]}));
        assert_eq!(&bytes[5 + length..], b"\0\0\0\x0as:tezbar:0");
    }

    #[tokio::test]
    async fn answers_are_read_and_limited() {
        let good = [framed(&["j:1", "s:other:4"]), framed(&["j:{\"args\":[\"да\"]}", "s:tezbar:0"])].concat();
        assert_eq!(answer(&mut good.as_slice()).await.unwrap()["args"][0], "да");
        for bad in [vec![0x12, 0xff, 0xff, 0xff, 0xff], framed(&["x", "s:tezbar:0"]), framed(&["j:{", "s:tezbar:0"])] {
            assert_eq!(answer(&mut bad.as_slice()).await.unwrap_err().kind(), ErrorKind::InvalidData);
        }
        for cut in [vec![], vec![0x11, 0, 0], good[..good.len() - 1].to_vec()] {
            assert_eq!(answer(&mut cut.as_slice()).await.unwrap_err().kind(), ErrorKind::UnexpectedEof);
        }
    }

    #[test]
    fn a_process_is_kept_without_its_environment() {
        let raw = json!({"pm_id": 0, "pid": 12, "name": "сайт", "monit": {"cpu": 1.5, "memory": 50_000_000}, "pm2_env": {"DB_PASSWORD": "s3", "env": {"KEY": "s3"}, "status": "online", "watch": false}});
        let kept = process(&raw).unwrap();
        assert!(!kept.to_string().contains("s3"));
        assert_eq!([cpu(&kept), memory(&kept), text(&kept, "watch").into()], ["CPU 1.5%", "Memory 48.8 MB", "false"]);
        assert_eq!((process(&json!({"name": "x"})), memory(&json!({"memory": 0})), memory(&json!({}))), (None, "Memory 0 MB".into(), String::new()));
    }

    #[test]
    fn spans_use_one_unit() {
        assert_eq!([span(-5), span(60_000), span(7_300_000), span(172_800_000)], ["less than a minute", "1 minute", "2 hours", "2 days"]);
        assert!(span(i64::MAX).ends_with(" days"));
    }
}
