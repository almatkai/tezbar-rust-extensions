//! Plexus: the web servers that run on this computer, and ending them.
//!
//! Every port that listens is asked for its first page. Only those that answer with HTML are
//! shown. A row remembers when its program started: before anything is ended, the port has to
//! belong to the same program that was started at the same moment.
use crate::{
    kit::{self, After, App, Fact, Fault, Row, View},
    markup,
};
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpStream, time::timeout};

#[cfg(feature = "fixture-network")]
#[path = "plexus/fake.rs"]
mod system;
#[cfg(all(not(feature = "fixture-network"), target_os = "macos"))]
#[path = "plexus/macos.rs"]
mod system;
#[cfg(all(not(feature = "fixture-network"), windows))]
#[path = "plexus/windows.rs"]
mod system;

/// A development server may need a second for its first answer.
const PATIENCE: Duration = Duration::from_millis(2500);
const LONGEST: Duration = Duration::from_secs(10);
/// The title of a page is near its start.
const READ: usize = 64 * 1024;
const PORTS: usize = 500;

/// A program behind a port.
#[derive(Debug, Clone, Default, PartialEq)]
struct Program {
    name: String,
    /// When it started, in the words of the system. Two programs with one id differ here.
    started: String,
    command: String,
    folder: String,
    /// Why it has to be left alone, if it has to.
    guard: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct Listener {
    port: u16,
    pid: u32,
    /// The Linux distribution under Windows that it runs in.
    distro: Option<String>,
    /// Known at once for programs in a distribution.
    program: Option<Program>,
}

/// One row for each port. A program in a distribution hides the Windows program that only passes
/// its port on.
fn unique(listeners: Vec<Listener>) -> Vec<Listener> {
    let mut ports: std::collections::BTreeMap<u16, Listener> = Default::default();
    for one in listeners.into_iter().filter(|one| one.port > 0 && one.pid > 0) {
        if ports.get(&one.port).is_none_or(|old| old.distro.is_none() && one.distro.is_some()) {
            ports.insert(one.port, one);
        }
    }
    ports.into_values().take(PORTS).collect()
}

const FRAMEWORKS: [(&str, &str, &str); 15] = [
    ("artisan", "Laravel", "red"),
    ("vite", "Vite", "purple"),
    ("next", "Next.js", "primarytext"),
    ("nuxt", "Nuxt", "green"),
    ("react-scripts", "Create React App", "blue"),
    ("webpack", "Webpack Dev Server", "blue"),
    ("express", "Express", "yellow"),
    ("nodemon", "Nodemon", "green"),
    ("manage.py", "Django", "green"),
    ("flask", "Flask", "secondarytext"),
    ("uvicorn", "Uvicorn", "orange"),
    ("gunicorn", "Gunicorn", "orange"),
    ("rails", "Rails", "red"),
    ("php", "PHP", "purple"),
    ("nginx", "Nginx", "green"),
];

fn framework(command: &str) -> (&'static str, &'static str) {
    FRAMEWORKS.iter().find(|(mark, ..)| command.contains(mark)).map_or(("", "secondarytext"), |(_, name, color)| (name, color))
}

/// The first word of a command line, which may be in quotes, and what follows it.
fn word(line: &str) -> (&str, &str) {
    let line = line.trim();
    match line.strip_prefix('"') {
        Some(rest) => rest.split_once('"').unwrap_or((rest, "")),
        None => line.split_once(' ').unwrap_or((line, "")),
    }
}

/// The folder of the project that a command line starts a script of.
fn project(command: &str) -> String {
    let script = word(word(command).1).0;
    let modules = ["/node_modules/", "\\node_modules\\"].iter().find_map(|part| script.split_once(part));
    match modules {
        Some((folder, _)) => folder.to_owned(),
        None => script.rfind(['/', '\\']).map(|at| script[..at].to_owned()).unwrap_or_default(),
    }
}

fn is_absolute(path: &str) -> bool {
    let mut start = path.chars();
    match (start.next(), start.next(), start.next()) {
        (Some('/'), ..) | (Some('\\'), Some('\\'), _) => true,
        (Some(drive), Some(':'), Some('/' | '\\')) => drive.is_ascii_alphabetic(),
        _ => false,
    }
}

/// What a project calls itself, or its folder.
fn project_name(folder: &str) -> String {
    if !is_absolute(folder) {
        return "Localhost".into();
    }
    let file = Path::new(folder).join("package.json");
    if std::fs::metadata(&file).is_ok_and(|about| about.is_file() && about.len() < 1_000_000) {
        let package = std::fs::read(&file).ok().and_then(|raw| serde_json::from_slice::<Value>(&raw).ok()).unwrap_or_default();
        let name = kit::show(&package["name"]);
        if !name.is_empty() {
            return name;
        }
    }
    let mut parts = folder.split(['/', '\\']).filter(|part| !part.is_empty()).rev();
    let last = parts.next().unwrap_or("Localhost");
    // A site is often served from a folder inside the project.
    let inner = ["public", "public_html", "web", "dist", "build", "html", "wwwroot"].contains(&last.to_lowercase().as_str());
    ui::clean_line(if inner { parts.next().unwrap_or(last) } else { last }, 200)
}

/// Does this answer start a web page? `None` while its head is not complete.
fn is_page(answer: &str) -> Option<bool> {
    let head = match answer.split_once("\r\n\r\n") {
        Some((head, _)) => head,
        None if answer.len() > 8192 => answer,
        None => return None,
    };
    let head = head.to_ascii_lowercase();
    let status = head.strip_prefix("http/").and_then(|rest| rest.split_whitespace().nth(1)).and_then(|code| code.parse::<u16>().ok());
    let html = head.lines().any(|line| line.strip_prefix("content-type:").is_some_and(|kind| kind.contains("html")));
    Some(status.is_some_and(|code| (200..400).contains(&code)) && html)
}

fn title(page: &str) -> String {
    // Lower case letters of this kind have as many bytes as the upper case ones.
    let lower = page.to_ascii_lowercase();
    let read = || {
        let start = lower.find("<title")?;
        let start = start + lower[start..].find('>')? + 1;
        let end = start + lower[start..].find("</title")?;
        page.get(start..end)
    };
    read().map(|title| ui::clean_line(&markup::decode(title), 300)).unwrap_or_default()
}

/// Asks a port for its first page. `None` when no web page comes back.
async fn probe(port: u16) -> Option<String> {
    let mut stream = None;
    for address in ["127.0.0.1", "::1"] {
        if let Ok(Ok(open)) = timeout(PATIENCE, TcpStream::connect((address, port))).await {
            stream = Some(open);
            break;
        }
    }
    let mut stream = stream?;
    stream.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n").await.ok()?;
    let (mut raw, mut buffer, mut page) = (vec![], vec![0_u8; 8192], false);
    let read = async {
        while let Ok(Ok(count @ 1..)) = timeout(PATIENCE, stream.read(&mut buffer)).await {
            raw.extend_from_slice(&buffer[..count]);
            let text = String::from_utf8_lossy(&raw);
            if !page {
                match is_page(&text) {
                    // The rest of the head is still on its way.
                    None => continue,
                    Some(false) => break,
                    Some(true) => page = true,
                }
            }
            if raw.len() > READ || text.to_ascii_lowercase().contains("</title") {
                break;
            }
        }
    };
    let _ = timeout(LONGEST, read).await;
    page.then(|| title(&String::from_utf8_lossy(&raw)))
}

fn address(server: &Value) -> String {
    format!("http://localhost:{}", server["port"])
}

fn describe(one: Listener, program: Program, title: String) -> Value {
    let folder = if program.folder.is_empty() { project(&program.command) } else { program.folder.clone() };
    let (framework, color) = framework(&program.command);
    json!({
        "port": one.port, "pid": one.pid, "distro": one.distro, "program": ui::clean_line(&program.name, 200), "started": program.started, "guard": program.guard,
        "title": title, "project": project_name(&folder), "folder": ui::clean_line(&folder, 1000), "framework": framework, "color": color,
    })
}

struct Plexus;

impl Plexus {
    async fn end(ctx: &ExtensionContext, server: &Value) -> Result<After, Fault> {
        let number = |name: &str| server[name].as_u64().unwrap_or_default();
        let (Ok(port), Ok(pid)) = (u16::try_from(number("port")), u32::try_from(number("pid"))) else {
            return Ok(After::Reload);
        };
        let (name, started) = (kit::text(server, "program").to_owned(), kit::text(server, "started").to_owned());
        let distro = server["distro"].as_str().map(str::to_owned);
        let place = distro.as_ref().map(|distro| format!(" in {distro}")).unwrap_or_default();
        let message = format!("{name} (process {pid}{place}) serves http://localhost:{port}. It ends at once, and unsaved work in it is lost.");
        if !kit::confirm(ctx, &format!("End {name} on port {port}?"), &message, "Kill Process").await? {
            return Ok(After::Stay);
        }
        let listeners = system::listeners().await?;
        let Some(now) = listeners.into_iter().find(|one| one.port == port && one.pid == pid && one.distro == distro) else {
            return Err(Fault::titled("Nothing Was Ended", format!("{name} does not use port {port} any more. Refresh the list.")));
        };
        let program = match now.program {
            Some(program) => program,
            None => system::programs(vec![pid]).await.remove(&pid).unwrap_or_default(),
        };
        if let Some(guard) = program.guard {
            return Err(Fault::titled("Nothing Was Ended", guard));
        }
        if started.is_empty() || program.started != started || ui::clean_line(&program.name, 200) != name {
            return Err(Fault::titled("Nothing Was Ended", format!("Process {pid} is a different program now. Refresh the list.")));
        }
        system::end(pid, &started, distro.as_deref()).await?;
        Ok(After::Done(format!("Ended {name} on port {port}")))
    }
}

impl App for Plexus {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"kind": "servers"})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let found = unique(system::listeners().await?);
        let probed = kit::fan_out(found, 64, |one| async move { probe(one.port).await.map(|title| (one, title)) }).await;
        let pages: Vec<(Listener, String)> = probed.into_iter().flatten().collect();
        let unknown = pages.iter().filter(|(one, _)| one.program.is_none()).map(|(one, _)| one.pid).collect();
        let programs: HashMap<u32, Program> = system::programs(unknown).await;
        let mut described = vec![];
        for (mut one, title) in pages {
            let program = one.program.take().or_else(|| programs.get(&one.pid).cloned());
            // A program that just ended is no longer worth a row.
            described.extend(program.map(|program| (one, program, title)));
        }
        let rows = kit::blocking(move || Ok(described.into_iter().map(|(one, program, title)| describe(one, program, title)).collect::<Vec<_>>())).await?;
        screen["servers"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let details = screen["details"] == true;
        let mut rows = vec![];
        for server in kit::array(&screen["servers"]) {
            let word = |name: &str| kit::text(server, name).to_owned();
            let (url, port, pid) = (address(server), server["port"].to_string(), server["pid"].to_string());
            let name = if word("title").is_empty() { word("project") } else { word("title") };
            let mut actions = vec![view.action("Open in Browser", "browse", json!(url)), kit::copy(view, "Copy URL", &url, "URL copied"), kit::copy(view, "Copy Process ID", &pid, "Process ID copied"), view.action("Toggle Details", "details", Value::Null), kit::refresh(view)];
            let guard = word("guard");
            if guard.is_empty() {
                actions.push(kit::danger(view, "Kill Process", "end", server.clone()));
            }
            let distro = server["distro"].as_str().map(|distro| format!("WSL: {distro}")).unwrap_or_default();
            let extras = if details { vec![] } else { vec![distro.clone(), word("framework"), port.clone()] };
            let mut row = Row { id: &format!("{port}-{pid}"), title: &name, subtitle: if details { "" } else { &url }, icon: kit::icon("globe", kit::text(server, "color")), extras, actions }.build();
            if details {
                let framework = if word("framework").is_empty() { vec![] } else { vec![word("framework")] };
                let facts = vec![
                    Fact::Label("Name", name),
                    Fact::Tags("Framework", framework),
                    Fact::Line,
                    Fact::Link("URL", url.clone(), url),
                    Fact::Label("Port", port),
                    Fact::Label("Process ID", pid),
                    Fact::Label("Program", word("program")),
                    Fact::Line,
                    Fact::Label("Source", if distro.is_empty() { "This computer".into() } else { distro }),
                    Fact::Label("Project Path", word("folder")),
                    Fact::Label("Page Title", word("title")),
                    Fact::Label("Kill Process", guard),
                ];
                kit::aside(&mut row, "", facts);
            }
            rows.push(row);
        }
        if rows.is_empty() {
            let again = kit::refresh(view);
            rows.push(kit::nothing("No Local Web Servers", "Start a development server, then refresh.", &[again]));
        }
        ("Localhost".into(), kit::list(rows, json!({"isShowingDetail": details, "searchBarPlaceholder": "Search local servers"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "browse" => {
                let url = data.as_str().unwrap_or_default();
                match kit::chosen(payload, "browserApp") {
                    Some(browser) => kit::open_with(ctx, &browser, url).await?,
                    None => ui::open_url(ctx, url).await.map(|_| ())?,
                }
                Ok(After::Stay)
            }
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "end" => Self::end(ctx, &data).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Plexus, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_has_one_row_and_linux_wins() {
        let one = |port, pid, distro: Option<&str>| Listener { port, pid, distro: distro.map(str::to_owned), program: None };
        let found = unique(vec![one(3000, 5, None), one(80, 4, None), one(3000, 9, Some("Ubuntu")), one(3000, 6, None), one(0, 1, None)]);
        assert_eq!(found.iter().map(|one| (one.port, one.pid)).collect::<Vec<_>>(), [(80, 4), (3000, 9)]);
    }

    #[test]
    fn command_lines_tell_the_project() {
        for (command, folder) in [
            (r#""C:\Program Files\nodejs\node.exe" "D:\my work\shop\node_modules\vite\bin\vite.js" --port 1"#, r"D:\my work\shop"),
            ("node /Users/a/shop/server.js", "/Users/a/shop"),
            ("node server.js", ""),
            ("node", ""),
            ("\"C:\\node.exe", ""),
            ("", ""),
        ] {
            assert_eq!(project(command), folder, "{command}");
        }
        assert_eq!((framework("php artisan serve").0, framework("node vite").0, framework("ruby").0), ("Laravel", "Vite", ""));
    }

    #[test]
    fn projects_have_names() {
        let temp = tempfile::tempdir().unwrap();
        let folder = |name: &str| temp.path().join(name).to_string_lossy().into_owned();
        assert_eq!((project_name(&folder("shop")), project_name(&folder("магазин/public"))), ("shop".into(), "магазин".into()));
        std::fs::write(temp.path().join("package.json"), "{\"name\": \"@a/🚀\"}").unwrap();
        assert_eq!(project_name(&temp.path().to_string_lossy()), "@a/🚀");
        std::fs::write(temp.path().join("package.json"), "junk").unwrap();
        assert_ne!(project_name(&temp.path().to_string_lossy()), "");
        assert_eq!((project_name("."), project_name(""), project_name("ж:")), ("Localhost".into(), "Localhost".into(), "Localhost".into()));
    }

    #[test]
    fn only_pages_count() {
        assert_eq!(is_page("HTTP/1.1 200 OK\r\nContent-Type: text/HTML\r\n\r\n<p>"), Some(true));
        assert_eq!(is_page("HTTP/1.0 302 Found\r\ncontent-type: text/html\r\n\r\n"), Some(true));
        assert_eq!(is_page("HTTP/1.1 404 No\r\nContent-Type: text/html\r\n\r\n"), Some(false));
        assert_eq!(is_page("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n"), Some(false));
        assert_eq!((is_page("HTTP/1.1 200 OK\r\nCont"), is_page(&"x".repeat(9000))), (None, Some(false)));
        assert_eq!(title("<TITLE lang=en>\n Shop &amp; İ \n</TITLE>"), "Shop & İ");
        assert_eq!((title("<title"), title("</title><title>x")), (String::new(), String::new()));
    }

    #[tokio::test]
    async fn a_server_that_answers_in_pieces_is_found() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            for page in [true, false] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buffer = [0; 1024];
                let _ = stream.read(&mut buffer).await;
                let parts: &[&str] = if page { &["HTTP/1.1 200 OK\r\nContent-", "Type: text/html\r\n\r\n<tit", "le>Ж</title>"] } else { &["-ERR unknown\r\n\r\n"] };
                for part in parts {
                    let _ = stream.write_all(part.as_bytes()).await;
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            }
        });
        assert_eq!(probe(port).await.as_deref(), Some("Ж"));
        assert_eq!(probe(port).await, None);
    }
}
