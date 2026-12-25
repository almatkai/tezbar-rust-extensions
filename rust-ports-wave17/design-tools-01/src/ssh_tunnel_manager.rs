//! SSH Tunnel Manager: saved port forwardings, each kept up by one ssh program in the background.
mod process;

use crate::{
    files,
    kit::{self, text, After, App, Fault, View, SIDE},
};
use serde_json::{json, Value};
use std::{net::IpAddr, path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "tunnels";
/// How long a new ssh is watched for an early end, in steps of 100 ms.
const WATCHED: usize = 15;

struct Tunnels;

fn saved(store: &Value) -> Vec<Value> {
    kit::array(&store["tunnels"]).iter().filter(|t| t["id"].is_string() && t["name"].is_string()).cloned().collect()
}

async fn edit<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Value>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    kit::change(ctx, STORE, move |store| {
        let mut tunnels = saved(store);
        let answer = work(&mut tunnels)?;
        *store = json!({"tunnels": tunnels});
        Ok(answer)
    })
    .await
}

fn log_file(ctx: &ExtensionContext, id: &str) -> PathBuf {
    ctx.paths.data_dir.join(format!("{}.log", files::safe_stem(id)))
}

fn port(raw: &str) -> Option<u16> {
    let digits = !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit());
    raw.parse().ok().filter(|port| digits && *port > 0)
}

/// A name or an address. It never starts with "-", which ssh would read as an option.
fn is_host(raw: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    let name = raw.len() <= 253 && raw.starts_with(|c: char| c.is_ascii_alphanumeric()) && raw.chars().all(plain) && !raw.contains("..");
    // Four numbers with dots have to be a real address.
    let numbers = raw.chars().all(|c| c.is_ascii_digit() || c == '.');
    raw.parse::<IpAddr>().is_ok() || (name && !numbers)
}

fn is_user(raw: &str) -> bool {
    raw.len() <= 64 && raw.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && raw.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// The form as a tunnel, or what is wrong with it.
fn tunnel(values: &Value, others: &[Value]) -> Result<Value, Vec<(&'static str, String)>> {
    let line = |id: &str| text(values, id).trim().to_owned();
    let or = |id: &str, default: &str| Some(line(id)).filter(|v| !v.is_empty()).unwrap_or(default.to_owned());
    let (name, local) = (ui::clean_line(text(values, "name"), 100), line("localPort"));
    let (user, host, ssh_port) = (line("user"), line("sshHost"), or("sshPort", "22"));
    let (target, target_port) = (or("remoteHost", "localhost"), line("remotePort"));
    let kind = if values["type"] == "remote" { "remote" } else { "local" };
    let key = match &values["identityFile"] {
        Value::String(path) => path.clone(),
        paths => kit::strings(paths).into_iter().next().unwrap_or_default(),
    };
    let taken = |id: &str, value: &str| others.iter().any(|t| text(t, id) == value);
    let needed = |value: &str| value.is_empty().then(|| "This is needed".to_owned());
    let number = |value: &str| port(value).is_none().then(|| "This has to be a number from 1 to 65535".to_owned());
    let address = |value: &str| (!is_host(value)).then(|| "This is not a host name or an address".to_owned());
    let found = [
        ("name", needed(&name).or_else(|| taken("name", &name).then(|| "Another tunnel has this name".into()))),
        ("localPort", needed(&local).or_else(|| number(&local)).or_else(|| taken("localPort", &local).then(|| "Another tunnel uses this port".into()))),
        ("user", needed(&user).or_else(|| (!is_user(&user)).then(|| "This is not a user name".into()))),
        ("sshHost", needed(&host).or_else(|| address(&host))),
        ("sshPort", number(&ssh_port)),
        ("remoteHost", address(&target)),
        ("remotePort", needed(&target_port).or_else(|| number(&target_port))),
        ("identityFile", (!key.is_empty() && !PathBuf::from(&key).is_absolute()).then(|| "Choose the file again".into())),
    ];
    let problems: Vec<_> = found.into_iter().filter_map(|(id, problem)| Some((id, problem?))).collect();
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(json!({
        "name": name, "localPort": local, "user": user, "sshHost": host, "sshPort": ssh_port,
        "remoteHost": target, "remotePort": target_port, "type": kind, "identityFile": key,
    }))
}

/// What ssh is started with. Nobody can answer a question of a program without a window, so it
/// may not ask any; and a forwarding that fails ends it, which makes the failure visible.
fn arguments(tunnel: &Value, log: &str) -> Vec<String> {
    let mut words: Vec<String> = ["-N", "-n"].map(String::from).into();
    for option in ["ServerAliveInterval=60", "ConnectTimeout=20", "ExitOnForwardFailure=yes", "BatchMode=yes"] {
        words.extend(["-o".into(), option.into()]);
    }
    words.extend(["-E".into(), log.into()]);
    let key = text(tunnel, "identityFile");
    if !key.is_empty() {
        words.extend(["-i".into(), key.into()]);
    }
    let target = text(tunnel, "remoteHost");
    let target = if target.contains(':') { format!("[{target}]") } else { target.to_owned() };
    words.extend([
        "-p".into(),
        text(tunnel, "sshPort").into(),
        if tunnel["type"] == "remote" { "-R" } else { "-L" }.into(),
        format!("{}:{target}:{}", text(tunnel, "localPort"), text(tunnel, "remotePort")),
        format!("{}@{}", text(tunnel, "user"), text(tunnel, "sshHost")),
    ]);
    words
}

/// The last thing ssh wrote before it ended.
fn last_words(log: &str) -> String {
    let line = log.lines().rev().map(|line| ui::clean_line(line, 400)).find(|line| !line.is_empty()).unwrap_or_default();
    if line.contains("Host key verification failed") {
        return format!("{line} Connect once with ssh in a terminal to accept the key of this host.");
    }
    if line.contains("Permission denied") {
        return format!("{line} This host needs a key that works without a password.");
    }
    line
}

async fn said(ctx: &ExtensionContext, id: &str) -> String {
    let path = log_file(ctx, id);
    let read = files::blocking(move || Ok(std::fs::read(path).unwrap_or_default())).await.unwrap_or_default();
    let tail = &read[read.len().saturating_sub(4000)..];
    last_words(&String::from_utf8_lossy(tail))
}

fn pid(tunnel: &Value) -> Option<u32> {
    tunnel["pid"].as_u64()?.try_into().ok()
}

/// Marks which tunnels have their ssh running.
async fn look(mut tunnels: Vec<Value>) -> Result<Vec<Value>, String> {
    files::blocking(move || {
        let pids: Vec<u32> = tunnels.iter().filter_map(pid).collect();
        let births = process::births(&pids)?;
        for tunnel in &mut tunnels {
            let running = births.iter().any(|(number, birth)| Some(*number) == pid(tunnel) && birth == text(tunnel, "birth"));
            tunnel["running"] = json!(running);
        }
        Ok(tunnels)
    })
    .await
}

async fn all(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    look(saved(&sdk::read_store(ctx, STORE).await?)).await
}

async fn one(ctx: &ExtensionContext, id: &str) -> Result<Value, Fault> {
    let found = all(ctx).await?.into_iter().find(|t| t["id"] == id);
    found.ok_or_else(|| Fault::titled("Not Found", "This tunnel does not exist any more"))
}

/// Remembers the ssh of a tunnel, or that it has none.
async fn remember(ctx: &ExtensionContext, id: &str, ssh: Option<(u32, String)>) -> Result<(), String> {
    let id = id.to_owned();
    edit(ctx, move |tunnels| {
        let tunnel = tunnels.iter_mut().find(|t| t["id"] == id.as_str()).ok_or("This tunnel does not exist any more")?;
        (tunnel["pid"], tunnel["birth"]) = ssh.map_or((Value::Null, Value::Null), |(pid, birth)| (json!(pid), json!(birth)));
        Ok(())
    })
    .await
}

async fn connect(ctx: &ExtensionContext, tunnel: &Value) -> Result<(), Fault> {
    let failed = |reason: String| Fault::titled("The Tunnel Did Not Open", if reason.is_empty() { "ssh ended without a message".into() } else { reason });
    let id = text(tunnel, "id");
    if tunnel["running"] == true {
        return Ok(());
    }
    let key = text(tunnel, "identityFile").to_owned();
    let log = log_file(ctx, id);
    let words = arguments(tunnel, &log.to_string_lossy());
    let started = files::blocking(move || {
        if !key.is_empty() && !PathBuf::from(&key).is_file() {
            return Err("The identity file of this tunnel does not exist any more".into());
        }
        let ssh = process::ssh().ok_or("The ssh program was not found. On Windows it is the optional feature OpenSSH Client.")?;
        std::fs::write(&log, "").map_err(|_| "The folder of this extension cannot be written")?;
        process::start(ssh, words)
    });
    let (number, birth) = started.await.map_err(|reason| failed(ui::clean_line(&reason, 400)))?;
    let Some(birth) = birth else {
        // Without a start time it never counts as running, but the list shows its last message.
        remember(ctx, id, Some((number, String::new()))).await?;
        return Err(failed(said(ctx, id).await));
    };
    // Saved before anything else, so that this ssh can always be stopped from here.
    if let Err(error) = remember(ctx, id, Some((number, birth.clone()))).await {
        let _ = files::blocking(move || process::stop(number, &birth)).await;
        return Err(error.into());
    }
    for _ in 0..WATCHED {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let births = files::blocking(move || process::births(&[number])).await?;
        if !births.iter().any(|(_, known)| *known == birth) {
            return Err(failed(said(ctx, id).await));
        }
    }
    Ok(())
}

async fn disconnect(ctx: &ExtensionContext, tunnel: &Value) -> Result<(), Fault> {
    if let (true, Some(pid)) = (tunnel["running"] == true, pid(tunnel)) {
        let birth = text(tunnel, "birth").to_owned();
        files::blocking(move || process::stop(pid, &birth)).await.map_err(|reason| Fault::titled("The Tunnel Is Still Open", reason))?;
    }
    Ok(remember(ctx, text(tunnel, "id"), None).await?)
}

async fn hide(ctx: &ExtensionContext) -> Result<(), Fault> {
    let reply = ctx.host("host.window.visibility", json!({"visible": false})).await?;
    ui::checked(reply, "Tezbar could not close its window")?;
    Ok(())
}

impl Tunnels {
    fn row(&self, tunnel: &Value, view: &mut View) -> Value {
        let (id, running) = (text(tunnel, "id"), tunnel["running"] == true);
        let (verb, plain, exit) = if running { ("disconnect", "Disconnect", "Disconnect and Exit") } else { ("connect", "Connect", "Connect and Exit") };
        let mut actions = vec![view.action(plain, verb, json!({"id": id})), view.action(exit, verb, json!({"id": id, "exit": true}))];
        actions.extend(self.general(view));
        actions.push(view.action("Delete Tunnel", "delete", json!({"id": id})));
        kit::key(view, &["cmd"], "d");
        let mut row = kit::row(id, text(tunnel, "name"), "", "", &[if running { "Running" } else { "Stopped" }], actions);
        let (icon, colour) = if running { ("raycast-checkmark", "green") } else { ("raycast-xmark", "red") };
        row["props"]["icon"] = json!({"source": icon, "tintColor": colour});
        let number = pid(tunnel).filter(|_| running).map(|pid| pid.to_string()).unwrap_or_default();
        let mut lines = vec![kit::fact(SIDE, "Pid", &number)];
        let names = [("Local Port", "localPort"), ("Username", "user"), ("SSH Host", "sshHost"), ("SSH Port", "sshPort"), ("Target Host", "remoteHost"), ("Target Port", "remotePort")];
        lines.extend(names.map(|(title, id)| kit::fact(SIDE, title, text(tunnel, id))));
        lines.push(ui::node(&format!("{SIDE}.Separator"), json!({}), vec![]));
        lines.push(kit::fact(SIDE, "Type", if tunnel["type"] == "remote" { "Remote" } else { "Local" }));
        for (title, id) in [("Identity File", "identityFile"), ("Last Message", "message")] {
            if !text(tunnel, id).is_empty() {
                lines.push(kit::fact(SIDE, title, text(tunnel, id)));
            }
        }
        kit::aside(&mut row, "", lines);
        row
    }

    fn general(&self, view: &mut View) -> Vec<String> {
        let create = view.action("Create Tunnel", "push", json!({"kind": "form"}));
        kit::key(view, &["cmd"], "n");
        let refresh = view.action("Refresh List", "refresh", Value::Null);
        kit::key(view, &["cmd", "shift"], "r");
        vec![create, refresh]
    }

    fn list(&self, screen: &Value, view: &mut View) -> Value {
        let mut rows: Vec<Value> = kit::array(&screen["tunnels"]).iter().map(|tunnel| self.row(tunnel, view)).collect();
        let detail = !rows.is_empty();
        if rows.is_empty() {
            let ids = self.general(view);
            rows.push(ui::empty("List.EmptyView", "No Tunnels Found", "Create the first one with “Create Tunnel”.", &ids));
        }
        ui::node("List", json!({"searchBarPlaceholder": "Search Tunnels", "isShowingDetail": detail}), rows)
    }

    fn form(&self, screen: &Value, view: &mut View) -> Value {
        let ids = [view.submit("Create And Establish Tunnel", "create", json!({"connect": true})), view.submit("Create Tunnel", "create", json!({"connect": false}))];
        let line = |id: &str, title: &str, hint: &str| kit::field("TextField", id, title, screen, "", json!({"placeholder": hint}));
        let fields = vec![
            line("name", "Name", "What you call this tunnel"),
            line("localPort", "Local Port", "8080"),
            line("user", "Username", "Your user name on the SSH host"),
            line("sshHost", "SSH Host", "server.example.com"),
            line("sshPort", "SSH Port", "22"),
            line("remoteHost", "Target Host", "localhost"),
            line("remotePort", "Target Port", "5432"),
            ui::node("Form.Separator", json!({}), vec![]),
            kit::field("Dropdown", "type", "Tunnel Type", screen, "local", json!({"options": [["local", "Local"], ["remote", "Remote"]]})),
            kit::describe("", "Local: the port opens on this computer and leads to the target as the SSH host sees it. Remote: the port opens on the SSH host and leads to the target as this computer sees it."),
            kit::field("FilePicker", "identityFile", "Identity File", screen, json!([]), json!({"allowMultipleSelection": false})),
            kit::describe("", "The host must be known to ssh already, and the key must work without a password prompt."),
        ];
        ui::node("Form", json!({"actionIds": ids}), fields)
    }

    async fn create(&self, ctx: &ExtensionContext, values: &Value, establish: bool, screen: &mut Value) -> Result<After, Fault> {
        let others = saved(&sdk::read_store(ctx, STORE).await?);
        let mut new = match tunnel(values, &others) {
            Ok(tunnel) => tunnel,
            Err(problems) => return kit::wrong(screen, problems).map(|()| After::Redraw),
        };
        new["id"] = json!(kit::fresh_id());
        let entry = new.clone();
        edit(ctx, move |tunnels| {
            tunnels.push(entry);
            Ok(())
        })
        .await?;
        let name = text(&new, "name").to_owned();
        if !establish {
            return Ok(After::Return("Tunnel Created".into(), name));
        }
        Ok(match connect(ctx, &new).await {
            Ok(()) => After::Return("Tunnel Created and Started".into(), name),
            // The tunnel is saved, so the list is the place to go on.
            Err(fault) => After::Return("Tunnel Created, but Not Open".into(), fault.message),
        })
    }
}

impl App for Tunnels {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "list"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "list" {
            let mut tunnels = all(ctx).await.map_err(|error| Fault::titled("The Tunnels Cannot Be Read", error))?;
            for tunnel in tunnels.iter_mut().filter(|t| t["running"] != true && t["pid"].is_u64()) {
                tunnel["message"] = json!(said(ctx, text(tunnel, "id")).await);
            }
            screen["tunnels"] = Value::Array(tunnels);
        }
        Ok(())
    }

    async fn tick(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        let before = screen.clone();
        // A problem while looking by the clock is not worth a message every few seconds.
        let changed = self.load(ctx, screen).await.is_ok() && *screen != before;
        Ok(if changed { After::Redraw } else { After::Stay })
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "form" { ("Create Tunnel".into(), self.form(screen, view)) } else { ("SSH Tunnels".into(), self.list(screen, view)) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "create" {
            let values = kit::typed(payload, screen);
            return self.create(ctx, &values, data["connect"] == true, screen).await;
        }
        let tunnel = one(ctx, text(&data, "id")).await?;
        let name = text(&tunnel, "name").to_owned();
        let running = tunnel["running"] == true;
        let done = match verb {
            "connect" => connect(ctx, &tunnel).await.map(|()| "Tunnel Started"),
            "disconnect" => {
                if running && !kit::confirm(ctx, &format!("Close the tunnel {name}?"), "Connections through it end at once.", "Close").await? {
                    return Ok(After::Reload);
                }
                disconnect(ctx, &tunnel).await.map(|()| "Tunnel Closed")
            }
            "delete" => {
                let message = if running { "It is open now and will be closed." } else { "It is removed from this list." };
                if !kit::confirm(ctx, &format!("Delete the tunnel {name}?"), message, "Delete").await? {
                    return Ok(After::Redraw);
                }
                // The question may have been open for a while.
                let tunnel = one(ctx, text(&data, "id")).await?;
                disconnect(ctx, &tunnel).await?;
                let id = text(&tunnel, "id").to_owned();
                let log = log_file(ctx, &id);
                edit(ctx, move |tunnels| {
                    tunnels.retain(|t| t["id"] != id.as_str());
                    Ok(())
                })
                .await?;
                // A log that was never written cannot be removed, which is fine.
                files::blocking(move || Ok(std::fs::remove_file(log).is_ok())).await?;
                Ok("Tunnel Deleted")
            }
            _ => return Ok(After::Redraw),
        };
        // The list shows the new state in any case.
        self.load(ctx, screen).await?;
        let title = done?;
        if data["exit"] == true {
            hide(ctx).await?;
        }
        Ok(After::Said(title.into(), name))
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Tunnels, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values() -> Value {
        json!({"name": " База ", "localPort": "8080", "user": "me", "sshHost": "a.example", "sshPort": "", "remoteHost": "", "remotePort": "5432", "type": "local", "identityFile": []})
    }

    #[test]
    fn hosts_users_and_ports() {
        for good in ["a", "a-b.example.com", "my_alias", "10.0.0.1", "::1", "fe80::1"] {
            assert!(is_host(good), "{good}");
        }
        for bad in ["", "-oProxyCommand=x", "a b", "a..b", "1.2.3", "300.1.1.1", "a;b", "a@b", "хост"] {
            assert!(!is_host(bad), "{bad}");
        }
        assert!(is_user("_a.b-c") && is_user("Admin") && !is_user("-l") && !is_user("a b") && !is_user("1a") && !is_user(""));
        assert_eq!((port("22"), port("0"), port("65536"), port("+5"), port("٣"), port("")), (Some(22), None, None, None, None, None));
    }

    #[test]
    fn a_form_becomes_a_tunnel() {
        let made = tunnel(&values(), &[]).unwrap();
        assert_eq!((&made["name"], &made["sshPort"], &made["remoteHost"], &made["identityFile"]), (&json!("База"), &json!("22"), &json!("localhost"), &json!("")));
        let problems = tunnel(&values(), std::slice::from_ref(&made)).unwrap_err();
        assert_eq!(problems.iter().map(|(id, _)| *id).collect::<Vec<_>>(), ["name", "localPort"]);
        let problems = tunnel(&json!({"sshPort": "x", "remoteHost": "-R", "identityFile": ["key"]}), &[]).unwrap_err();
        assert_eq!(problems.iter().map(|(id, _)| *id).collect::<Vec<_>>(), ["name", "localPort", "user", "sshHost", "sshPort", "remoteHost", "remotePort", "identityFile"]);
    }

    #[test]
    fn ssh_gets_a_list_of_arguments() {
        let mut made = tunnel(&values(), &[]).unwrap();
        let words = arguments(&made, "l o g").join("|");
        assert!(words.starts_with("-N|-n|-o|ServerAliveInterval=60|") && words.ends_with("|-E|l o g|-p|22|-L|8080:localhost:5432|me@a.example"), "{words}");
        (made["type"], made["remoteHost"], made["identityFile"]) = (json!("remote"), json!("::1"), json!("/k e y"));
        let words = arguments(&made, "log").join("|");
        assert!(words.ends_with("|-i|/k e y|-p|22|-R|8080:[::1]:5432|me@a.example"), "{words}");
    }

    #[test]
    fn the_last_message_of_ssh() {
        assert_eq!(last_words("first\r\nbind: Address already in use\r\n\r\n"), "bind: Address already in use");
        assert!(last_words("Host key verification failed.").contains("terminal"));
        assert!(last_words("me@a: Permission denied (publickey).").contains("key that works"));
        assert_eq!(last_words(""), "");
    }
}
