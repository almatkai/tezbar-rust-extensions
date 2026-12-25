//! Nuxt development servers that run on this computer, as a menu.
use crate::{kit, tray::Menu};
use serde_json::{json, Value};
use std::{
    ops::RangeInclusive,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// The ports Nuxt takes, one after the other.
const PORTS: RangeInclusive<u16> = 3000..=3010;

/// A process that waits for connections.
#[derive(Clone, Debug, Default, PartialEq)]
struct Process {
    pid: u32,
    port: u16,
    /// Together with the id this names one process; an id alone can be given to another program.
    started: u64,
    command: Vec<String>,
    folder: Option<PathBuf>,
    memory: u64,
    cpu: f32,
}

/// Whether a command line starts Nuxt, its command line program or its server.
fn is_nuxt(command: &[String]) -> bool {
    let ours = |part: &str| {
        let part = part.to_ascii_lowercase();
        let stem = part.split('.').find(|piece| !piece.is_empty()).unwrap_or_default();
        ["nuxt", "nuxi", "nitro", "nitropack", "@nuxt", "nuxt-cli"].contains(&stem)
    };
    command.iter().any(|argument| argument.split(['/', '\\', ' ']).any(ours))
}

#[derive(Debug, Default, PartialEq)]
struct Project {
    name: String,
    version: String,
    repository: Option<String>,
}

/// The web page of a repository, from any way to write its address.
fn repository_page(address: &str) -> Option<String> {
    let address = address.trim().trim_start_matches("git+").trim_end_matches('/').trim_end_matches(".git");
    let page = if let Some(rest) = address.strip_prefix("git@") {
        format!("https://{}", rest.replacen(':', "/", 1))
    } else if let Some(rest) = address.strip_prefix("ssh://") {
        format!("https://{}", rest.rsplit_once('@').map_or(rest, |(_, rest)| rest))
    } else if let Some(rest) = address.strip_prefix("git://") {
        format!("https://{rest}")
    } else if let Some(rest) = address.strip_prefix("github:") {
        format!("https://github.com/{rest}")
    } else if !address.contains(':') && address.split('/').count() == 2 {
        format!("https://github.com/{address}")
    } else {
        // A saved name and password must not reach the browser.
        let mut url = url::Url::parse(address).ok()?;
        url.set_username("").ok()?;
        url.set_password(None).ok()?;
        url.into()
    };
    web::safe_link(&page)
}

fn origin(config: &str) -> Option<&str> {
    let mut inside = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[remote \"origin\"]";
        } else if let Some(address) = line.strip_prefix("url").filter(|_| inside).and_then(|rest| rest.trim_start().strip_prefix('=')) {
            return Some(address.trim());
        }
    }
    None
}

fn project(folder: &Path) -> Project {
    let small = |path: PathBuf| std::fs::metadata(&path).ok().filter(|info| info.len() < 1024 * 1024).and_then(|_| std::fs::read_to_string(path).ok()).unwrap_or_default();
    let package: Value = serde_json::from_str(&small(folder.join("package.json"))).unwrap_or_default();
    let listed = package["repository"].as_str().or_else(|| package["repository"]["url"].as_str()).and_then(repository_page);
    let folder_name = folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let name = ui::clean_line(ui::text(&package, "name"), 80);
    Project {
        name: if name.is_empty() { folder_name } else { name },
        version: ui::clean_line(ui::text(&package, "version"), 40),
        repository: listed.or_else(|| origin(&small(folder.join(".git/config"))).and_then(repository_page)),
    }
}

fn running() -> Result<Vec<(Process, Project)>, String> {
    let mut found: Vec<Process> = system::processes(PORTS)?.into_iter().filter(|process| is_nuxt(&process.command)).collect();
    found.sort_by_key(|process| (process.port, process.pid));
    found.dedup_by_key(|process| (process.port, process.pid));
    Ok(found.into_iter().map(|process| {
        let project = process.folder.as_deref().map(project).unwrap_or_default();
        (process, project)
    }).collect())
}

fn entry(menu: &mut Menu, process: &Process, project: &Project) {
    let name = if project.name.is_empty() { format!("Port {}", process.port) } else { project.name.clone() };
    let mut inner = Menu::new("", "");
    inner.label(&format!("Port: {}", process.port));
    if !project.version.is_empty() {
        inner.label(&format!("Version: {}", project.version));
    }
    inner.label(&format!("Memory: {} MB", process.memory / (1024 * 1024)));
    inner.label(&format!("CPU: {:.1}%", process.cpu));
    inner.separator();
    inner.link("Open in Browser", &format!("http://localhost:{}", process.port));
    if let Some(page) = &project.repository {
        inner.link("Open Repository", page);
    }
    if let Some(folder) = &process.folder {
        inner.separator();
        for (title, kind) in [("Create Component", "component"), ("Create Page", "page"), ("Create API Route", "api"), ("Create Composable", "composable")] {
            inner.action(title, json!({"create": kind, "path": folder}));
        }
    }
    inner.separator();
    inner.action(&format!("Stop Server (Process {})", process.pid), json!({"stop": process.pid, "started": process.started, "name": name, "port": process.port}));
    menu.submenu(&name, inner);
}

pub async fn menu() -> Menu {
    let found = kit::blocking(running).await;
    let title = match &found {
        Ok(servers) if !servers.is_empty() => servers.len().to_string(),
        _ => String::new(),
    };
    let mut menu = Menu::new(&title, "Nuxt Dev Server");
    match &found {
        Ok(servers) if servers.is_empty() => menu.label("No Nuxt servers are running"),
        Ok(servers) => {
            menu.label("Running Servers");
            servers.iter().for_each(|(process, project)| entry(&mut menu, process, project));
        }
        Err(reason) => menu.label(reason),
    }
    menu.separator();
    menu.command("Quick Create", "quick-create");
    menu.command("Nuxt Documentation", "search-nuxt-docs");
    menu.command("Nuxt UI Components", "search-components");
    menu.command("Nuxt Modules", "search-modules");
    menu
}

/// Runs an entry of the menu.
pub async fn clicked(ctx: &ExtensionContext, data: &Value) -> CoreResult {
    if let Some(kind) = data["create"].as_str() {
        let launch = json!({"commandName": "quick-create", "launchContext": {"type": kind, "projectPath": data["path"]}});
        return ctx.host("host.window.launchCommand", launch).await;
    }
    let wrong = "That menu entry is no longer available";
    let pid = data["stop"].as_u64().and_then(|pid| u32::try_from(pid).ok()).ok_or(wrong)?;
    let started = data["started"].as_u64().ok_or(wrong)?;
    let question = format!("Stop the server of {}?", ui::text(data, "name"));
    let body = format!("The development server on port {} ends at once.", data["port"]);
    if kit::confirm(ctx, &question, &body, "Stop Server").await? {
        kit::blocking(move || stop(pid, started)).await?;
    }
    Ok(json!(true))
}

fn stop(pid: u32, started: u64) -> Result<(), String> {
    let same = |process: &Process| process.pid == pid && process.started == started && is_nuxt(&process.command);
    if !system::processes(PORTS)?.iter().any(same) {
        return Err("This server is no longer running".into());
    }
    system::end(pid, started)
}

/// Tests describe the processes in a file. They can never see or end a real one.
#[cfg(feature = "fixture-network")]
mod system {
    use super::Process;
    use serde_json::{json, Value};
    use std::{ops::RangeInclusive, path::PathBuf};

    fn file() -> Result<PathBuf, String> {
        std::env::var_os("TEZBAR_PORT_FIXTURE_SERVERS").map(PathBuf::from).ok_or_else(|| "The running programs cannot be listed".into())
    }

    fn read() -> Result<Vec<Value>, String> {
        let text = std::fs::read_to_string(file()?).map_err(|_| "The running programs cannot be listed")?;
        serde_json::from_str(&text).map_err(|_| "The running programs cannot be listed".into())
    }

    pub fn processes(ports: RangeInclusive<u16>) -> Result<Vec<Process>, String> {
        let number = |value: &Value| value.as_u64().unwrap_or_default();
        let process = |value: &Value| Process {
            pid: u32::try_from(number(&value["pid"])).unwrap_or_default(),
            port: u16::try_from(number(&value["port"])).unwrap_or_default(),
            started: number(&value["started"]),
            command: crate::kit::list(&value["command"]).iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            folder: value["folder"].as_str().map(PathBuf::from),
            memory: number(&value["memory"]),
            cpu: 1.25,
        };
        Ok(read()?.iter().map(process).filter(|process| ports.contains(&process.port)).collect())
    }

    pub fn end(pid: u32, _started: u64) -> Result<(), String> {
        let left: Vec<Value> = read()?.into_iter().filter(|value| value["pid"] != pid).collect();
        std::fs::write(file()?, json!(left).to_string()).map_err(|_| "The server could not be stopped".into())
    }
}

#[cfg(not(feature = "fixture-network"))]
use real as system;

#[cfg_attr(feature = "fixture-network", allow(dead_code))]
mod real {
    use super::Process;
    use std::{ops::RangeInclusive, time::Duration};
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind, MINIMUM_CPU_UPDATE_INTERVAL};

    pub fn processes(ports: RangeInclusive<u16>) -> Result<Vec<Process>, String> {
        let listeners = listeners(ports)?;
        if listeners.is_empty() {
            return Ok(vec![]);
        }
        let ids: Vec<Pid> = listeners.iter().map(|(pid, _)| Pid::from_u32(*pid)).collect();
        let wanted = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always).with_cwd(UpdateKind::Always).with_memory().with_cpu();
        let mut system = System::new();
        // The use of the processor is a difference between two moments.
        for round in 0..2 {
            if round == 1 {
                std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL);
            }
            system.refresh_processes_specifics(ProcessesToUpdate::Some(&ids), true, wanted);
        }
        let process = |(pid, port): (u32, u16)| {
            let process = system.process(Pid::from_u32(pid))?;
            Some(Process {
                pid,
                port,
                started: process.start_time(),
                command: process.cmd().iter().map(|part| part.to_string_lossy().into_owned()).collect(),
                folder: process.cwd().map(|path| path.to_owned()).filter(|path| path.is_absolute()),
                memory: process.memory(),
                cpu: process.cpu_usage(),
            })
        };
        Ok(listeners.into_iter().filter_map(process).collect())
    }

    fn is_same(pid: u32, started: u64) -> bool {
        let mut system = System::new();
        let id = Pid::from_u32(pid);
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, ProcessRefreshKind::nothing());
        system.process(id).is_some_and(|process| process.start_time() == started && process.status() != sysinfo::ProcessStatus::Zombie)
    }

    /// Ends the process, with the ones it started, if it still is the one from the menu.
    pub fn end(pid: u32, started: u64) -> Result<(), String> {
        if !is_same(pid, started) {
            return Err("This server is no longer running".into());
        }
        signal(pid)?;
        for _ in 0..30 {
            if !is_same(pid, started) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("The server does not stop. End it in its terminal.".into())
    }

    #[cfg(windows)]
    fn signal(pid: u32) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let program = std::path::Path::new(&windows).join(r"System32\taskkill.exe");
        // Node.js has no window that could be asked to close, so the end is forced.
        let done = std::process::Command::new(program).args(["/PID", &pid.to_string(), "/T", "/F"]).creation_flags(0x0800_0000).output();
        if done.is_ok_and(|done| done.status.success()) { Ok(()) } else { Err("Windows did not let Tezbar stop the server".into()) }
    }

    #[cfg(not(windows))]
    fn signal(pid: u32) -> Result<(), String> {
        let mut system = System::new();
        let id = Pid::from_u32(pid);
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, ProcessRefreshKind::nothing());
        let sent = system.process(id).and_then(|process| process.kill_with(sysinfo::Signal::Term));
        if sent == Some(true) { Ok(()) } else { Err("The system did not let Tezbar stop the server".into()) }
    }

    /// Process ids with the ports they listen on.
    #[cfg(windows)]
    pub fn listeners(ports: RangeInclusive<u16>) -> Result<Vec<(u32, u16)>, String> {
        use windows_sys::Win32::{
            NetworkManagement::IpHelper::{MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID},
            Networking::WinSock::{AF_INET, AF_INET6},
        };
        // The low half of the field holds the port in network byte order.
        let port = |raw: u32| u16::from_be_bytes([raw.to_le_bytes()[0], raw.to_le_bytes()[1]]);
        let mut all: Vec<(u32, u16)> = table::<MIB_TCPROW_OWNER_PID>(AF_INET.into())?.iter().map(|row| (row.dwOwningPid, port(row.dwLocalPort))).collect();
        all.extend(table::<MIB_TCP6ROW_OWNER_PID>(AF_INET6.into())?.iter().map(|row| (row.dwOwningPid, port(row.dwLocalPort))));
        all.retain(|(_, port)| ports.contains(port));
        all.sort_unstable();
        all.dedup();
        Ok(all)
    }

    /// The table of listening TCP sockets: a row count followed by the rows.
    #[cfg(windows)]
    fn table<R: Copy>(family: u32) -> Result<Vec<R>, String> {
        use windows_sys::Win32::{
            Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
            NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER},
        };
        let mut buffer: Vec<u32> = vec![0; 2048];
        // The table can grow between two calls.
        for _ in 0..8 {
            let mut size = u32::try_from(buffer.len() * 4).unwrap_or(u32::MAX);
            // SAFETY: the buffer is as large as `size` says, and Windows writes no more than that.
            let code = unsafe { GetExtendedTcpTable(buffer.as_mut_ptr().cast(), &mut size, 0, family, TCP_TABLE_OWNER_PID_LISTENER, 0) };
            match code {
                NO_ERROR => {
                    let Some((&count, rows)) = buffer.split_first() else { return Ok(vec![]) };
                    let room = std::mem::size_of_val(rows) / std::mem::size_of::<R>();
                    let first = rows.as_ptr().cast::<R>();
                    let count = usize::try_from(count).unwrap_or(0).min(room);
                    // SAFETY: `room` keeps each row inside the buffer that Windows filled, and the
                    // row types hold plain integers only.
                    return Ok((0..count).map(|index| unsafe { first.add(index).read_unaligned() }).collect());
                }
                ERROR_INSUFFICIENT_BUFFER => buffer = vec![0; usize::try_from(size).unwrap_or(0) / 4 + 1024],
                _ => break,
            }
        }
        Err("The open ports cannot be read".into())
    }

    #[cfg(not(windows))]
    pub fn listeners(ports: RangeInclusive<u16>) -> Result<Vec<(u32, u16)>, String> {
        let range = format!("-iTCP:{}-{}", ports.start(), ports.end());
        let program = tezbar_port_kit::tool::system("/usr/sbin/lsof");
        let done = std::process::Command::new(program).args(["-nP", "-w", &range, "-sTCP:LISTEN", "-Fpn"]).output();
        // Without a match the program ends with a failure and says nothing.
        let done = done.map_err(|_| "The open ports cannot be read")?;
        Ok(parse_lsof(&String::from_utf8_lossy(&done.stdout)).into_iter().filter(|(_, port)| ports.contains(port)).collect())
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub fn parse_lsof(text: &str) -> Vec<(u32, u16)> {
        let (mut pid, mut all) = (None, vec![]);
        for line in text.lines() {
            if let Some(id) = line.strip_prefix('p') {
                pid = id.parse().ok();
            } else if let Some(address) = line.strip_prefix('n') {
                let port = address.rsplit(':').next().and_then(|port| port.parse().ok());
                all.extend(pid.zip(port));
            }
        }
        all.sort_unstable();
        all.dedup();
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn only_nuxt_counts() {
        for line in [
            "node /a/node_modules/.bin/nuxt dev",
            "node /a/node_modules/@nuxt/cli/bin/nuxi.mjs dev",
            r"C:\nodejs\node.exe C:\a\node_modules\nuxi\bin\nuxi.mjs dev",
            "node /a/.nuxt/dev/index.mjs",
        ] {
            assert!(is_nuxt(&words(line)), "{line}");
        }
        for line in ["node /a/nuxt-notes-app/server.js", "node server.js", "", "python -m http.server 3000"] {
            assert!(!is_nuxt(&words(line)), "{line}");
        }
    }

    #[test]
    fn repositories_become_web_pages() {
        for address in ["git+https://github.com/a/b.git", "git@github.com:a/b.git", "ssh://git@github.com/a/b", "git://github.com/a/b.git", "github:a/b", "a/b", "https://user:secret@github.com/a/b.git"] {
            assert_eq!(repository_page(address).as_deref(), Some("https://github.com/a/b"), "{address}");
        }
        for address in ["", "file:///a/b", "/srv/git/b.git", "C:/a/b"] {
            assert_eq!(repository_page(address), None, "{address}");
        }
        let config = "[core]\n\turl = x\n[remote \"up\"]\n\turl = no\n[remote \"origin\"]\n\turl = git@github.com:a/b.git\n";
        assert_eq!(origin(config), Some("git@github.com:a/b.git"));
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join(".git")).unwrap();
        std::fs::write(folder.path().join(".git/config"), config).unwrap();
        std::fs::write(folder.path().join("package.json"), "{\"name\":\"сайт\",\"version\":\"1.2\",\"repository\":5}").unwrap();
        assert_eq!(project(folder.path()), Project { name: "сайт".into(), version: "1.2".into(), repository: Some("https://github.com/a/b".into()) });
    }

    #[test]
    fn the_output_of_lsof_is_read() {
        let text = "p12\nf20\nn*:3000\nf21\nn[::1]:3000\np7\nf3\nn127.0.0.1:3001\npx\nn*:3002\n";
        assert_eq!(real::parse_lsof(text), [(7, 3001), (12, 3000)]);
        assert!(real::parse_lsof("").is_empty());
    }

    /// Reads only this test itself and a port it opened.
    #[cfg(windows)]
    #[test]
    fn a_listening_process_is_found() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let found = real::processes(port..=port).unwrap();
        assert_eq!((found.len(), found[0].pid), (1, std::process::id()));
        assert!(!found[0].command.is_empty() && found[0].started > 0 && found[0].memory > 0);
        assert_eq!(found[0].folder.as_deref().map(|f| f.file_name().is_some()), Some(true));
        assert!(real::end(std::process::id(), 1).unwrap_err().contains("no longer"));
    }

    /// Ends a process that the test itself started.
    #[test]
    fn a_stopped_process_is_gone() {
        let mut child = if cfg!(windows) {
            std::process::Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap()
        } else {
            std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap()
        };
        let pid = sysinfo::Pid::from_u32(child.id());
        let mut system = sysinfo::System::new();
        system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::Some(&[pid]), true, sysinfo::ProcessRefreshKind::nothing());
        let started = system.process(pid).map(|process| process.start_time());
        let ended = started.map(|started| real::end(child.id(), started));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(ended, Some(Ok(())));
    }
}
