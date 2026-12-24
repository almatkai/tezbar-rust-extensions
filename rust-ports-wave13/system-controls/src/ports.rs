//! Port Manager: which program listens on which port, and stopping it.
//!
//! A row remembers the program's start time. Windows reuses process ids, so before anything
//! is stopped the id must still belong to the same program and still hold the same port.
use crate::shared::{blocking, confirm, with_notice, word};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

#[cfg(feature = "fixture-network")]
#[path = "ports/fake.rs"]
mod system;
#[cfg(not(feature = "fixture-network"))]
#[path = "ports/windows.rs"]
mod system;

const ROW_LIMIT: usize = 100;
const REFRESH_MS: u64 = 30_000;
/// Ports of remote access, web, mail, name and file services. Kill Port leaves them alone.
const SERVICE_PORTS: [u16; 11] = [21, 22, 25, 53, 80, 110, 135, 443, 445, 993, 995];
/// Windows stops working, or restarts, without these.
const WINDOWS_PROCESSES: [&str; 14] = [
    "system", "secure system", "registry", "memory compression", "smss.exe", "csrss.exe",
    "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "lsaiso.exe", "svchost.exe",
    "fontdrvhost.exe", "dwm.exe",
];

/// An open port. `address` is written the way it appears before `:port`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Socket {
    port: u16,
    udp: bool,
    address: String,
    pid: u32,
}

impl Socket {
    fn protocol(&self) -> &'static str {
        if self.udp { "UDP" } else { "TCP" }
    }

    fn place(&self) -> String {
        format!("{}:{}", self.address, self.port)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Process {
    name: String,
    /// Creation time as Windows reports it; `None` when Windows hides it from us.
    started: Option<u64>,
    /// Windows itself marks the process as one it cannot live without.
    critical: bool,
}

/// What the user agreed to stop.
#[derive(Clone, Debug, PartialEq)]
struct Target {
    socket: Socket,
    process: Process,
}

impl Target {
    fn to_json(&self) -> Value {
        json!({
            "port": self.socket.port, "udp": self.socket.udp, "address": self.socket.address,
            "pid": self.socket.pid, "name": self.process.name, "started": self.process.started,
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            socket: Socket {
                port: u16::try_from(value["port"].as_u64()?).ok()?,
                udp: value["udp"].as_bool()?,
                address: value["address"].as_str()?.into(),
                pid: u32::try_from(value["pid"].as_u64()?).ok()?,
            },
            process: Process {
                name: value["name"].as_str()?.into(),
                started: value["started"].as_u64(),
                critical: false,
            },
        })
    }
}

/// Why a process must be left running, if it must.
fn protected(pid: u32, process: &Process) -> Option<String> {
    if pid == std::process::id() {
        return Some("This is Tezbar's own Port Manager".into());
    }
    let system = pid <= 4
        || process.critical
        || WINDOWS_PROCESSES.contains(&process.name.to_lowercase().as_str());
    system.then(|| format!("{} is part of Windows and must keep running", process.name))
}

/// Stops the process if it is still the one the user agreed to stop.
fn stop(target: &Target) -> Result<(), String> {
    let (pid, name) = (target.socket.pid, &target.process.name);
    if !system::sockets()?.contains(&target.socket) {
        return Err(format!("{name} no longer uses {}. Nothing was stopped.", target.socket.place()));
    }
    let now = system::processes()?
        .remove(&pid)
        .ok_or_else(|| format!("{name} has already ended"))?;
    if let Some(reason) = protected(pid, &now) {
        return Err(reason);
    }
    let (Some(agreed), Some(current)) = (target.process.started, now.started) else {
        return Err(format!(
            "Windows does not let Tezbar manage {name}. Start Tezbar as administrator and try again."
        ));
    };
    if agreed != current || *name != now.name {
        return Err(format!("Process {pid} is a different program now. Nothing was stopped."));
    }
    system::terminate(pid, agreed)
}

fn unknown() -> Process {
    Process { name: "Unknown process".into(), started: None, critical: false }
}

fn read() -> Result<Vec<Target>, String> {
    let mut sockets = system::sockets()?;
    let processes: HashMap<u32, Process> = system::processes()?;
    sockets.sort();
    sockets.dedup();
    Ok(sockets
        .into_iter()
        .filter(|socket| socket.pid != 0)
        .map(|socket| Target {
            process: processes.get(&socket.pid).cloned().unwrap_or_else(unknown),
            socket,
        })
        .collect())
}

fn matches(target: &Target, query: &str, protocol: &str) -> bool {
    let shown = target.socket.protocol();
    (protocol.is_empty() || protocol == "all" || protocol.eq_ignore_ascii_case(shown))
        && (query.is_empty()
            || target.socket.place().to_lowercase().contains(query)
            || target.socket.pid.to_string().contains(query)
            || target.process.name.to_lowercase().contains(query)
            || shown.to_lowercase() == query)
}

fn row(view: &mut ui::View, target: &Target) -> Value {
    let socket = &target.socket;
    let (place, name) = (socket.place(), ui::clean_line(&target.process.name, 200));
    let mut actions = vec![];
    let mut tags = vec![json!({"text": name}), json!({"text": socket.protocol()})];
    if protected(socket.pid, &target.process).is_some() {
        tags.push(json!({"text": "Windows"}));
    } else {
        actions.push(view.action("Kill Process", "kill", target.to_json()));
    }
    if socket.port < 1024 {
        tags.push(json!({"text": "Reserved"}));
    }
    actions.extend([
        view.action("Copy Port Address", "copy", place.as_str()),
        view.action("Copy PID", "copy", socket.pid.to_string()),
        view.action("Copy Process Name", "copy", name.as_str()),
        view.action("Refresh List", "refresh", Value::Null),
    ]);
    let id = format!("{}-{place}-{}", socket.protocol(), socket.pid);
    let mut item = ui::list_item(&id, &place, &format!("PID: {}", socket.pid), None, actions);
    item["props"]["accessories"] = tags.into();
    item
}

async fn show(state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let protocol = match ui::text(state, "protocol") {
        "" => "all".to_owned(),
        chosen => chosen.to_owned(),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let body = match blocking(read).await {
        Err(error) => ui::empty("List.EmptyView", "Could not read the open ports", &error, &[refresh]),
        Ok(targets) => {
            let wanted = query.trim().to_lowercase();
            let found: Vec<_> = targets.iter().filter(|t| matches(t, &wanted, &protocol)).collect();
            if found.is_empty() {
                let text = if wanted.is_empty() {
                    "Nothing is listening right now.".to_owned()
                } else {
                    format!("No port, PID or process name contains \"{}\".", ui::clean_line(&query, 100))
                };
                ui::empty("List.EmptyView", "No ports found", &text, &[refresh])
            } else {
                let title = if found.len() > ROW_LIMIT {
                    format!("{ROW_LIMIT} of {} open ports. Search to narrow them down.", found.len())
                } else {
                    format!("{} open ports", found.len())
                };
                let rows = found.iter().take(ROW_LIMIT).map(|t| row(&mut view, t)).collect();
                ui::section(&title, rows)
            }
        }
    };
    let choices = [("all", "TCP and UDP"), ("tcp", "TCP"), ("udp", "UDP")];
    let dropdown = view.dropdown("Protocol", &protocol, "protocol", choices.into_iter());
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search ports, PIDs or process names",
            "searchText": query, "__hasServerSearch": true, "filtering": false,
            "searchBarAccessory": dropdown,
        }),
        vec![body],
    );
    let mut reply = view.finish(state, "Open Ports", root);
    reply["refreshMs"] = REFRESH_MS.into();
    reply
}

async fn kill_row(ctx: &ExtensionContext, state: &mut Value, data: &Value) -> CoreResult {
    let Some(target) = Target::from_json(data) else {
        return Ok(show(state).await);
    };
    let (name, place) = (target.process.name.clone(), target.socket.place());
    let message = format!(
        "{name} (PID {}) uses {} {place}. It closes at once, and unsaved work in it is lost.",
        target.socket.pid,
        target.socket.protocol(),
    );
    if !confirm(ctx, &format!("Kill {name}?"), &message, "Kill Process").await? {
        return Ok(sdk::unchanged());
    }
    let outcome = blocking(move || stop(&target)).await;
    let outcome = outcome.map(|()| format!("Stopped {name}. {place} is free."));
    Ok(with_notice(show(state).await, outcome))
}

/// Accepts `3000` and `:3000`.
fn parse_port(raw: &str) -> Result<u16, String> {
    let digits = raw.trim().trim_start_matches(':');
    digits
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0 && digits.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| {
            format!("\"{}\" is not a port. Enter a number from 1 to 65535.", ui::clean_line(raw, 40))
        })
}

async fn kill_port(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let port = parse_port(&word(&payload["argumentValues"]["portNumber"]))?;
    if SERVICE_PORTS.contains(&port) {
        return Err(format!("Port {port} belongs to a system service, so Kill Port leaves it alone."));
    }
    let all = blocking(read).await?;
    // One process can listen on the port several times, for example over IPv4 and IPv6.
    let mut targets: BTreeMap<u32, Target> = BTreeMap::new();
    for target in all.iter().filter(|t| t.socket.port == port && !t.socket.udp) {
        targets.entry(target.socket.pid).or_insert_with(|| target.clone());
    }
    if targets.is_empty() {
        let udp = all.iter().find(|t| t.socket.port == port);
        return Ok(sdk::no_view(&match udp {
            Some(t) => format!(
                "No TCP program uses port {port}. {} uses it for UDP; open Manage Open Ports to stop it.",
                t.process.name
            ),
            None => format!("Port {port} is already free"),
        }));
    }
    if let Some(reason) = targets.values().find_map(|t| protected(t.socket.pid, &t.process)) {
        return Err(format!("{reason}. Port {port} was left alone."));
    }
    let names: Vec<_> = targets
        .values()
        .map(|t| format!("{} (PID {})", t.process.name, t.socket.pid))
        .collect();
    let names = names.join(", ");
    let message = format!("Port {port} is used by {names}. It closes at once, and unsaved work in it is lost.");
    if !confirm(ctx, &format!("Free port {port}?"), &message, "Kill Process").await? {
        return Ok(sdk::no_view(&format!("Port {port} was left alone")));
    }
    blocking(move || targets.values().try_for_each(stop)).await?;
    Ok(sdk::no_view(&format!("Port {port} is free. Stopped {names}.")))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == "kill-port" {
        return match op {
            "extension:run-command" => kill_port(ctx, payload).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    match op {
        "extension:run-command" | "extension:search-text-changed" => {
            state["query"] = ui::bounded(ui::text(payload, "searchText"), 500).into();
            Ok(show(state).await)
        }
        "extension:refresh-session" => Ok(show(state).await),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "kill" => kill_row(ctx, state, &data).await,
            Some((verb, data)) if verb == "copy" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await
            }
            Some((verb, _)) if verb == "protocol" => {
                state["protocol"] = word(&payload["formValues"]["value"]).into();
                Ok(show(state).await)
            }
            _ => Ok(show(state).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(name: &str, pid: u32) -> Target {
        Target {
            socket: Socket { port: 3000, udp: false, address: "127.0.0.1".into(), pid },
            process: Process { name: name.into(), started: Some(u64::MAX - 1), critical: false },
        }
    }

    #[test]
    fn ports_are_parsed_strictly() {
        assert_eq!(parse_port(" 3000 "), Ok(3000));
        assert_eq!(parse_port(":65535"), Ok(65535));
        for bad in ["", "0", "65536", "80.5", "-1", "+80", "порт", "3000; rm", "🙂", &"9".repeat(5000)] {
            assert!(parse_port(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn windows_processes_are_protected() {
        for name in ["svchost.exe", "LSASS.EXE", "System", "csrss.exe"] {
            assert!(protected(900, &target(name, 900).process).is_some(), "{name}");
        }
        assert!(protected(4, &target("anything", 4).process).is_some());
        assert!(protected(std::process::id(), &target("me", 1).process).is_some());
        assert!(protected(900, &Process { critical: true, ..target("antivirus.exe", 900).process }).is_some());
        assert!(protected(900, &target("node.exe", 900).process).is_none());
    }

    #[test]
    fn a_target_survives_the_session_state() {
        let original = target("сервер 🙂.exe", 42);
        assert_eq!(Target::from_json(&original.to_json()), Some(original));
        assert_eq!(Target::from_json(&json!({"port": 99999})), None);
    }

    #[test]
    fn search_covers_every_shown_field() {
        let t = target("Node.exe", 4242);
        for query in ["", "3000", "127.0", "424", "node", "tcp"] {
            assert!(matches(&t, query, "all"), "{query}");
        }
        assert!(!matches(&t, "python", "all"));
        assert!(!matches(&t, "", "udp"));
    }

    /// Reads the real tables, and finds a listener this test opened itself.
    #[test]
    fn windows_tables_show_our_own_listener() {
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let own = std::process::id();
        let mut expected = vec![
            (false, "127.0.0.1", tcp.local_addr().unwrap().port()),
            (true, "127.0.0.1", udp.local_addr().unwrap().port()),
        ];
        let tcp6 = std::net::TcpListener::bind("[::1]:0").ok();
        if let Some(listener) = &tcp6 {
            expected.push((false, "[::1]", listener.local_addr().unwrap().port()));
        }
        let sockets = system::sockets().unwrap();
        for (udp, address, port) in expected {
            let wanted = Socket { port, udp, address: address.into(), pid: own };
            assert!(sockets.contains(&wanted), "{wanted:?}");
        }
        let process = system::processes().unwrap().remove(&own).unwrap();
        assert!(process.started.is_some() && !process.critical && process.name.ends_with(".exe"));
    }
}
