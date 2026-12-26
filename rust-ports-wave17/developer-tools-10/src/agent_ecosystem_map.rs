//! Agent Ecosystem Map: lists the commands, agents, MCP servers, rules and instructions that the
//! coding assistants on this computer are set up with. It only reads files.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use crate::places;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// No file of instructions is bigger than this; a settings file can be.
const TEXT: u64 = 512 * 1024;
const SETTINGS: u64 = 8 * 1024 * 1024;
const FILES: usize = 3000;
const DEPTH: usize = 8;

/// Files that explain a folder and are no command or rule themselves.
const SKIPPED: [&str; 6] = ["INDEX", "README", "EXAMPLES", "QUICK-REFERENCE", "AGENTS", "CHANGELOG"];
const KINDS: [(&str, &str, &str, &str); 5] = [
    ("skill", "Skill", "Skills", "terminal"),
    ("agent", "Agent", "Agents", "person"),
    ("mcp", "MCP Server", "MCP Servers", "globe"),
    ("rule", "Rule", "Rules", "square"),
    ("instruction", "Instruction", "Instructions", "document"),
];

fn colour(provider: &str) -> &'static str {
    match provider {
        "Claude" => "#d4a0ff",
        "Codex" => "#10a37f",
        "Gemini" => "#4285f4",
        "Cursor" => "#00d4aa",
        "Windsurf" => "#06b6d4",
        "Continue" => "#f97316",
        _ => "#8b949e",
    }
}

/// Reads a file, but no device, pipe or giant.
fn read(path: &Path, limit: u64) -> Option<String> {
    let facts = std::fs::metadata(path).ok()?;
    let bytes = (facts.is_file() && facts.len() <= limit).then(|| std::fs::read(path).ok())??;
    Some(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_owned())
}

/// The part between the first two lines of dashes, and what follows it.
fn split(content: &str) -> (&str, &str) {
    let inside = content.strip_prefix("---").and_then(|rest| rest.split_once('\n')).filter(|(first, _)| first.trim().is_empty()).map(|(_, rest)| rest);
    let Some(inside) = inside else { return ("", content) };
    let mut at = 0;
    for line in inside.split_inclusive('\n') {
        if line.trim() == "---" {
            return (&inside[..at], &inside[at + line.len()..]);
        }
        at += line.len();
    }
    ("", content)
}

/// A simple `key: value` of the part between the dashes.
fn property(front: &str, wanted: &str) -> Option<String> {
    let value = front.lines().find_map(|line| line.split_once(':').filter(|(key, _)| key.trim() == wanted).map(|(_, value)| value.trim()))?;
    let bare = ['"', '\''].into_iter().find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote)).unwrap_or(value);
    let value = ui::clean_line(bare, 500);
    (!value.is_empty() && !matches!(value.as_str(), "|" | ">" | "|-" | ">-")).then_some(value)
}

/// The first line that is neither empty nor a headline.
fn first_line(body: &str) -> Option<String> {
    let line = body.lines().map(str::trim).find(|line| !line.is_empty() && *line != "---" && !line.starts_with('#'))?;
    Some(ui::clean_line(line, 200)).filter(|line| !line.is_empty())
}

fn asset(kind: &str, name: String, about: String, providers: &[&str], path: &Path) -> Value {
    json!({"kind": kind, "name": name, "about": about, "providers": providers, "path": path.to_string_lossy()})
}

struct Scan {
    found: Vec<Value>,
}

impl Scan {
    /// Every Markdown file below a folder. The folders become part of the name: `git:commit`.
    fn folder(&mut self, folder: &Path, prefix: &str, depth: usize, kind: &str, provider: &str) {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        let mut entries: Vec<_> = entries.flatten().take(FILES).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let Ok(name) = entry.file_name().into_string() else { continue };
            if name.starts_with(['.', '_']) || self.found.len() >= FILES {
                continue;
            }
            let path = entry.path();
            // Follows links, as the assistants do; the depth ends a circle of them.
            if path.is_dir() {
                if depth < DEPTH {
                    self.folder(&path, &format!("{prefix}{name}:"), depth + 1, kind, provider);
                }
            } else if let Some(stem) = name.strip_suffix(".md").filter(|stem| !SKIPPED.contains(stem)) {
                let content = read(&path, TEXT).unwrap_or_default();
                let (front, body) = split(&content);
                let title = property(front, "name").unwrap_or_else(|| format!("{prefix}{stem}"));
                let about = property(front, "description").or_else(|| first_line(body)).unwrap_or_else(|| format!("{kind}: {title}"));
                self.found.push(asset(kind, title, about, &[provider], &path));
            }
        }
    }

    /// One file of instructions, if it exists.
    fn file(&mut self, path: PathBuf, name: &str, otherwise: &str, providers: &[&str]) {
        if path.is_file() {
            let content = read(&path, TEXT).unwrap_or_default();
            let about = first_line(split(&content).1).unwrap_or_else(|| otherwise.into());
            self.found.push(asset("instruction", name.into(), about, providers, &path));
        }
    }

    /// The MCP servers of a settings file. A server that several files name is listed once.
    fn servers(&mut self, path: &Path, providers: &[&str]) {
        let Some(settings) = read(path, SETTINGS).and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) else { return };
        let servers = settings["mcpServers"].as_object().or_else(|| settings["servers"].as_object());
        for (name, server) in servers.into_iter().flatten().take(FILES) {
            let name = ui::clean_line(name, 200);
            if let Some(known) = self.found.iter_mut().find(|known| known["kind"] == "mcp" && known["name"] == json!(name)) {
                if let Some(all) = known["providers"].as_array_mut() {
                    all.extend(providers.iter().filter(|new| !kit_has(all, new)).map(|new| json!(new)).collect::<Vec<_>>());
                }
                continue;
            }
            let text = |key: &str, otherwise: &str| Some(kit::line(&server[key])).filter(|text| !text.is_empty()).unwrap_or_else(|| otherwise.into());
            let mut found = asset("mcp", name.clone(), text("description", &format!("MCP server: {name}")), providers, path);
            // Only the program is shown: its arguments and variables often hold keys.
            found["transport"] = json!(text("type", "stdio"));
            found["command"] = json!(text("command", ""));
            self.found.push(found);
        }
    }
}

fn kit_has(all: &[Value], wanted: &str) -> bool {
    all.iter().any(|known| known == wanted)
}

fn scan(home: &Path, project: &Path) -> Vec<Value> {
    let mut scan = Scan { found: vec![] };
    let [claude, codex, gemini, windsurf] = [".claude", ".codex", ".gemini", ".windsurf"].map(|name| home.join(name));
    let more = home.join(".continue").join("config.json");
    for (folder, kind, provider) in [
        (claude.join("commands"), "skill", "Claude"),
        (claude.join("agents"), "agent", "Claude"),
        (claude.join("rules"), "rule", "Claude"),
        (codex.join("skills").join("public"), "skill", "Codex"),
        (codex.join("agents"), "agent", "Codex"),
        (gemini.join("skills"), "skill", "Gemini"),
        (project.join(".cursor").join("rules"), "rule", "Cursor"),
        (project.join(".windsurf").join("rules"), "rule", "Windsurf"),
    ] {
        scan.folder(&folder, "", 0, kind, provider);
    }
    for (path, name, otherwise, providers) in [
        (claude.join("CLAUDE.md"), "CLAUDE.md (global)", "Instructions for every project", &["Claude"][..]),
        (project.join("CLAUDE.md"), "CLAUDE.md (project)", "Instructions for this project", &["Claude"]),
        (codex.join("instructions.md"), "codex-instructions", "Instructions for every project", &["Codex"]),
        (project.join("AGENTS.md"), "AGENTS.md", "Instructions that several assistants share", &["Codex", "Copilot", "Cursor", "Windsurf"]),
        (gemini.join("instructions.md"), "gemini-instructions", "Instructions for every project", &["Gemini"]),
        (gemini.join("GEMINI.md"), "gemini-gemini", "Instructions for every project", &["Gemini"]),
        (project.join("GEMINI.md"), "GEMINI.md", "Instructions for this project", &["Gemini"]),
        (project.join(".cursorrules"), ".cursorrules", "Instructions for this project", &["Cursor"]),
        (project.join(".windsurfrules"), ".windsurfrules", "Instructions for this project", &["Windsurf"]),
        (project.join(".github").join("copilot-instructions.md"), "copilot-instructions", "Instructions for this project", &["Copilot"]),
    ] {
        scan.file(path, name, otherwise, providers);
    }
    if more.is_file() {
        // It holds settings and keys, so nothing of its content is shown.
        scan.found.push(asset("instruction", "continue-config".into(), "Settings of Continue".into(), &["Continue"], &more));
    }
    for (path, providers) in [
        (claude.join(".mcp.json"), &["Claude"][..]),
        (claude.join("mcp.json"), &["Claude"]),
        (codex.join("mcp.json"), &["Codex"]),
        (gemini.join("mcp.json"), &["Gemini"]),
        (windsurf.join("mcp.json"), &["Windsurf"]),
        (project.join(".mcp.json"), &["Claude", "Cursor"]),
        (project.join("mcp.json"), &["Claude", "Cursor"]),
        (more, &["Continue"]),
    ] {
        scan.servers(&path, providers);
    }
    scan.found
}

struct Map;

impl App for Map {
    fn home(&self, command: &str, _: &Value) -> Value {
        let only = match command {
            "agents" => "agent",
            "rules" => "rule",
            _ => "",
        };
        json!({"search": "here", "query": "", "only": only})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let home = places::home();
        let project = kit::setting(payload, "projectPath").map_or_else(|| home.clone(), places::expand);
        if !project.is_absolute() || !project.is_dir() {
            return Err(Fault::setup("Project Folder Not Found", "The project directory in the extension settings does not exist."));
        }
        let mut found = kit::blocking(move || Ok(scan(&home, &project))).await?;
        let place = |row: &Value| KINDS.iter().position(|kind| row["kind"] == kind.0);
        found.sort_by_key(place);
        screen["rows"] = found.into_iter().filter(|row| screen["only"] == "" || row["kind"] == screen["only"]).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let all = kit::array(&screen["rows"]);
        let words = |row: &Value| format!("{} {} {}", kit::text(row, "name"), kit::text(row, "about"), row["providers"]);
        let (found, more) = kit::visible(screen, all.iter(), words);
        let only = kit::text(screen, "only");
        let title = KINDS.iter().find(|kind| kind.0 == only).map_or("Agent Ecosystem", |kind| kind.2);
        let mut sections = vec![];
        for (kind, label, plural, icon) in KINDS {
            let mut rows = vec![];
            for (at, row) in found.iter().enumerate().filter(|(_, row)| row["kind"] == kind) {
                let (name, about, path) = (kit::text(row, "name"), kit::text(row, "about"), kit::text(row, "path"));
                let actions = vec![
                    view.action("Open File", "open-file", path),
                    kit::copy(view, "Copy Path", path, "Path copied"),
                    kit::copy(view, "Copy Name", name, "Name copied"),
                    view.action(if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Folder" }, "reveal", path),
                    kit::refresh(view),
                ];
                let providers: Vec<&str> = kit::array(&row["providers"]).iter().filter_map(Value::as_str).collect();
                let first = providers.first().copied().unwrap_or_default();
                let extra = if providers.len() > 1 { format!("{first} +{}", providers.len() - 1) } else { first.into() };
                let icon = kit::icon(icon, colour(first));
                let mut item = Row { id: &at.to_string(), title: name, icon, extras: vec![extra], actions, ..Row::default() }.build();
                let facts = vec![
                    Fact::Label("Type", label.into()),
                    Fact::Tags("Providers", providers.iter().map(|name| ((*name).into(), colour(name).into())).collect()),
                    Fact::Label("Path", places::short(Path::new(path))),
                    Fact::Label("Transport", kit::text(row, "transport").into()),
                    Fact::Label("Command", kit::text(row, "command").into()),
                ];
                kit::aside(&mut item, &format!("# {}\n\n{}", ui::escape_markdown(name), ui::escape_markdown(about)), facts);
                rows.push(item);
            }
            if !rows.is_empty() {
                sections.push(ui::section(plural, rows));
            }
        }
        let providers: std::collections::BTreeSet<&str> = all.iter().flat_map(|row| kit::array(&row["providers"])).filter_map(Value::as_str).collect();
        let hint = format!("Search {} entries of {} assistants", all.len(), providers.len());
        let mut props = kit::props(screen, &hint, more);
        if sections.is_empty() {
            let refresh = kit::refresh(view);
            let settings = view.action("Open Settings", "settings", Value::Null);
            sections.push(kit::nothing("Nothing Found", "No assistant is set up in your home folder or in the project folder from the extension settings.", &[refresh, settings]));
        } else {
            props["isShowingDetail"] = json!(true);
        }
        (title.into(), kit::list(sections, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        let path = data.as_str().unwrap_or_default();
        if !Path::new(path).is_file() {
            return Err(Fault::titled("File Not Found", "It was moved or deleted. Refresh the list."));
        }
        let reply = match verb {
            "open-file" => sdk::open(ctx, path).await?,
            _ => ctx.host("host.shell.reveal", json!({"path": path})).await?,
        };
        ui::checked(reply, "Tezbar could not open the file")?;
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Map, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_are_found() {
        let (front, body) = split("---\r\nname: \"Обзор 🚀\"\r\ndescription: >\r\n---\r\n# Title\r\n\r\nFirst words\r\n");
        assert_eq!((property(front, "name"), property(front, "description"), first_line(body)), (Some("Обзор 🚀".into()), None, Some("First words".into())));
        for text in ["", "---", "---\n", "--- x\na: b\n---\n", "no dashes", "---\nopen: end"] {
            assert_eq!(split(text), ("", text));
        }
        assert_eq!(property("name: '\nx", "name"), Some("'".into()));
    }

    #[test]
    fn a_folder_is_scanned() {
        let temp = tempfile::tempdir().unwrap();
        let write = |path: &str, content: &str| {
            let path = temp.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write(".claude/commands/git/commit.md", "Write a commit");
        write(".claude/commands/README.md", "no command");
        write(".claude/commands/_draft.md", "no command");
        write(".claude/mcp.json", r#"{"mcpServers": {"files": {"command": "npx", "env": {"KEY": "secret-1"}}, "odd": 5}}"#);
        write("work/.mcp.json", r#"{"servers": {"files": {}, "web": {"type": "sse"}}}"#);
        write("work/AGENTS.md", "# T\n\nBe kind");
        write(".gemini/mcp.json", "broken");
        let found = scan(temp.path(), &temp.path().join("work"));
        let names: Vec<_> = found.iter().map(|row| (kit::text(row, "kind"), kit::text(row, "name"))).collect();
        assert_eq!(names, [("skill", "git:commit"), ("instruction", "AGENTS.md"), ("mcp", "files"), ("mcp", "odd"), ("mcp", "web")]);
        assert_eq!(found[2]["providers"], json!(["Claude", "Cursor"]));
        assert!(!json!(found).to_string().contains("secret-1"));
    }
}
