//! Checks a local folder that holds an Agent Skill or a plugin. Nothing in it is ever run.
use crate::{program, shared::{self, rx}, transform::{json as text_json, yaml}};
use serde_json::{json, Map, Value};
use std::{collections::HashSet, fs::Metadata, path::{Component, Path, PathBuf}};
use tezbar_port_kit::ui::escape_markdown;

const PLUGIN_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
const MCP_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";
const FILES: usize = 500;
/// A manifest is text that a person has written.
const TEXT: u64 = 4 * 1024 * 1024;

#[derive(Default)]
struct Skill {
    name: String,
    path: String,
    facts: Vec<(&'static str, String)>,
    files: Vec<String>,
    valid: bool,
}

#[derive(Default)]
pub struct Report {
    pub root: PathBuf,
    kind: &'static str,
    name: String,
    description: String,
    version: String,
    skills: Vec<Skill>,
    /// Name, transport and whether it is valid.
    servers: Vec<(String, String, bool)>,
    entries: Vec<String>,
    /// Whether it is an error, where and what.
    issues: Vec<(bool, String, String)>,
}

/// A path without the prefix that Windows puts before resolved ones.
pub fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").filter(|rest| !rest.starts_with("UNC")).unwrap_or(&text).to_owned()
}

/// Joins without looking at the disk. `None` means that the way leads above the start.
fn joined(root: &Path, value: &str) -> Option<PathBuf> {
    let mut out = root.to_path_buf();
    let mut depth = 0usize;
    for part in Path::new(value).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => {
                out.push(name);
                depth += 1;
            }
            Component::ParentDir => {
                depth = depth.checked_sub(1)?;
                out.pop();
            }
            _ => return None,
        }
    }
    Some(out)
}

impl Report {
    fn error(&mut self, path: &str, message: impl Into<String>) {
        self.issues.push((true, path.to_owned(), message.into()));
    }

    fn warning(&mut self, path: &str, message: impl Into<String>) {
        self.issues.push((false, path.to_owned(), message.into()));
    }

    fn errors(&self) -> usize {
        self.issues.iter().filter(|(error, ..)| *error).count()
    }

    fn relative(&self, path: &Path) -> String {
        let text = path.strip_prefix(&self.root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        if text.is_empty() { ".".into() } else { text }
    }

    /// What is at a path, unless a link leads out of the package.
    fn look(&mut self, path: &Path) -> Option<Metadata> {
        let name = self.relative(path);
        match std::fs::canonicalize(path) {
            Ok(real) if !real.starts_with(&self.root) => self.error(&name, "It leads out of the package"),
            Ok(real) => return std::fs::metadata(real).map_err(|_| self.error(&name, "It cannot be read")).ok(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if std::fs::symlink_metadata(path).is_ok() {
                    self.error(&name, "This link leads nowhere");
                }
            }
            Err(_) => self.error(&name, "It cannot be read"),
        }
        None
    }

    fn text(&mut self, path: &Path) -> Option<String> {
        let about = self.look(path)?;
        let name = self.relative(path);
        if !about.is_file() || about.len() > TEXT {
            self.error(&name, "It must be a file of normal size");
            return None;
        }
        match std::fs::read(path).ok().and_then(|bytes| String::from_utf8(bytes).ok()) {
            Some(text) => Some(text),
            None => {
                self.error(&name, "It is not readable as UTF-8 text");
                None
            }
        }
    }

    fn json(&mut self, path: &Path) -> Option<Map<String, Value>> {
        let text = self.text(path)?;
        match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
            Ok(Value::Object(map)) => Some(map),
            _ => {
                let name = self.relative(path);
                self.error(&name, "It must hold one JSON object");
                None
            }
        }
    }

    fn list(&mut self, folder: &Path) -> Vec<PathBuf> {
        let Ok(rows) = std::fs::read_dir(folder) else {
            let name = self.relative(folder);
            self.error(&name, "This folder cannot be read");
            return vec![];
        };
        let mut rows: Vec<PathBuf> = rows.filter_map(|row| Some(row.ok()?.path())).collect();
        rows.sort();
        rows
    }

    /// All files of a skill besides its SKILL.md.
    fn files(&mut self, folder: &Path) -> Vec<String> {
        let (mut out, mut seen, mut count) = (vec![], HashSet::new(), 0);
        let mut waiting = vec![folder.to_path_buf()];
        while let Some(next) = waiting.pop() {
            // Links may lead round in a circle.
            if !std::fs::canonicalize(&next).is_ok_and(|real| seen.insert(real)) {
                continue;
            }
            for path in self.list(&next) {
                count += 1;
                if count > FILES {
                    let name = self.relative(folder);
                    self.warning(&name, format!("Only the first {FILES} files were looked at"));
                    out.sort();
                    return out;
                }
                match self.look(&path) {
                    Some(about) if about.is_dir() => waiting.push(path),
                    Some(about) if about.is_file() && path != folder.join("SKILL.md") => {
                        out.push(path.strip_prefix(folder).unwrap_or(&path).to_string_lossy().replace('\\', "/"));
                    }
                    _ => {}
                }
            }
        }
        out.sort();
        out
    }

    fn skill(&mut self, folder: &Path) {
        let path = folder.join("SKILL.md");
        if std::fs::symlink_metadata(&path).is_err() {
            return;
        }
        let before = self.errors();
        let Some(text) = self.text(&path) else { return };
        let (file, place) = (self.relative(&path), self.relative(folder));
        let own_name = folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let mut skill = Skill { name: own_name.clone(), path: place.clone(), ..Skill::default() };
        match head(&text) {
            Err(reason) => self.error(&file, reason),
            Ok(head) => {
                match head["name"].as_str() {
                    Some(name) if name == own_name && name.len() <= 64 && rx!("^[a-z0-9]+(?:-[a-z0-9]+)*$").is_match(name) => {}
                    _ => self.error(&file, "name must be the name of the folder, in small letters, digits and single hyphens"),
                }
                match head["description"].as_str() {
                    Some(text) if (1..=1024).contains(&text.chars().count()) => skill.facts.push(("Description", text.to_owned())),
                    _ => self.error(&file, "description must have 1 to 1024 characters"),
                }
                for (key, label, most) in [("license", "License", usize::MAX), ("compatibility", "Compatibility", 500), ("allowed-tools", "Allowed tools", usize::MAX)] {
                    match &head[key] {
                        Value::Null => {}
                        Value::String(text) if !text.is_empty() && text.chars().count() <= most => skill.facts.push((label, text.clone())),
                        _ if most == 500 => self.error(&place, "compatibility must have 1 to 500 characters"),
                        _ => self.error(&place, format!("{key} must be text")),
                    }
                }
                match &head["metadata"] {
                    Value::Null => {}
                    Value::Object(rows) if rows.values().all(Value::is_string) => {
                        let rows: Vec<String> = rows.iter().map(|(key, value)| format!("{key}: {}", value.as_str().unwrap_or_default())).collect();
                        skill.facts.push(("Metadata", rows.join("; ")));
                    }
                    _ => self.error(&place, "metadata must give each name a text"),
                }
            }
        }
        skill.files = self.files(folder);
        skill.valid = self.errors() == before;
        self.skills.push(skill);
    }

    fn skills_folder(&mut self) {
        let folder = self.root.join("skills");
        match self.look(&folder) {
            None => {}
            Some(about) if !about.is_dir() => self.error("skills", "It must be a folder"),
            Some(_) => {
                for path in self.list(&folder).into_iter().take(FILES) {
                    if self.look(&path).is_some_and(|about| about.is_dir()) {
                        self.skill(&path);
                    }
                }
            }
        }
    }

    fn manifest(&mut self, manifest: &Map<String, Value>) {
        const FILE: &str = "plugin.json";
        let get = |key: &str| manifest.get(key).unwrap_or(&Value::Null);
        if get("$schema") != PLUGIN_SCHEMA {
            self.error(FILE, "$schema is missing or not supported");
        }
        let name = get("name").as_str().unwrap_or_default();
        if name.len() > 64 || !rx!("^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$").is_match(name) || name.contains("--") || name.contains("..") {
            self.error(FILE, "name is not a valid plugin name");
        }
        for key in ["version", "description", "homepage", "repository", "license"] {
            if !get(key).is_null() && !get(key).is_string() {
                self.error(FILE, format!("{key} must be text"));
            }
        }
        let author = |author: &Map<String, Value>| author.iter().all(|(key, value)| matches!(key.as_str(), "name" | "email" | "url") && value.is_string());
        if !get("author").is_null() && !get("author").as_object().is_some_and(author) {
            self.error(FILE, "author may hold only name, email and url as text");
        }
        if !get("keywords").is_null() && !get("keywords").as_array().is_some_and(|rows| rows.iter().all(Value::is_string)) {
            self.error(FILE, "keywords must be a list of texts");
        }
        if !get("extensions").is_null() && !get("extensions").is_object() {
            self.warning(FILE, "extensions is not an object and is ignored");
        }
        const KNOWN: &[&str] = &["$schema", "name", "version", "description", "author", "homepage", "repository", "license", "keywords", "extensions"];
        for key in manifest.keys().filter(|key| !KNOWN.contains(&key.as_str())) {
            self.warning(FILE, format!("{} is not a known field and is ignored", shared::glimpse(key, 100)));
        }
    }

    /// Whether a path of a server stays in the package and is of the wanted kind.
    fn part(&mut self, value: &str, folder: bool) -> Result<(), &'static str> {
        let path = joined(&self.root, value).ok_or("It leads out of the package")?;
        // A folder on the way may be a link to somewhere else.
        let near = path.ancestors().find_map(|path| std::fs::canonicalize(path).ok());
        if !near.is_some_and(|near| near.starts_with(&self.root)) {
            return Err("It leads out of the package");
        }
        let right = self.look(&path).is_some_and(|about| if folder { about.is_dir() } else { about.is_file() });
        if right { Ok(()) } else { Err(if folder { "cwd must be a folder of the package" } else { "command must be a file of the package" }) }
    }

    fn server(&mut self, name: &str, value: &Value) {
        let kind = value["type"].as_str().unwrap_or("unknown").to_owned();
        let mut wrong: Vec<String> = vec![];
        let texts = |value: &Value| value.is_null() || value.as_object().is_some_and(|rows| rows.values().all(Value::is_string));
        let only = |known: &[&str]| value.as_object().is_some_and(|rows| rows.keys().all(|key| known.contains(&key.as_str())));
        match kind.as_str() {
            "stdio" => {
                let command = value["command"].as_str().unwrap_or_default();
                if command.starts_with("./") {
                    wrong.extend(self.part(command, false).err().map(str::to_owned));
                } else if command.is_empty() || command.contains(|c: char| c.is_whitespace() || matches!(c, '/' | '\\')) {
                    wrong.push("command must be a program name or a path that begins with ./".into());
                }
                match &value["cwd"] {
                    Value::Null => {}
                    Value::String(cwd) => {
                        let data = cwd.strip_prefix("${PLUGIN_DATA}").filter(|rest| rest.is_empty() || rest.starts_with('/'));
                        let root = cwd.strip_prefix("${PLUGIN_ROOT}").filter(|rest| rest.is_empty() || rest.starts_with('/'));
                        if let Some(rest) = data {
                            if joined(Path::new("data"), rest.trim_start_matches('/')).is_none() {
                                wrong.push("cwd leads out of PLUGIN_DATA".into());
                            }
                        } else if let Some(rest) = root.map(|rest| rest.trim_start_matches('/')).or_else(|| cwd.strip_prefix("./")) {
                            wrong.extend(self.part(rest, true).err().map(str::to_owned));
                        } else {
                            wrong.push("cwd must begin with ./ or a plugin folder".into());
                        }
                    }
                    _ => wrong.push("cwd must be text".into()),
                }
                if !value["args"].is_null() && !value["args"].as_array().is_some_and(|rows| rows.iter().all(Value::is_string)) {
                    wrong.push("args must be a list of texts".into());
                }
                if !texts(&value["env"]) {
                    wrong.push("env must give each name a text".into());
                } else if value["env"].as_object().is_some_and(|rows| rows.keys().any(|key| matches!(key.to_uppercase().as_str(), "PLUGIN_ROOT" | "PLUGIN_DATA"))) {
                    wrong.push("env must not change PLUGIN_ROOT or PLUGIN_DATA".into());
                }
                if !only(&["type", "command", "args", "env", "cwd"]) {
                    wrong.push("It has a field that is not known".into());
                }
            }
            "streamable-http" | "sse" => {
                if !value["url"].as_str().is_some_and(safe_address) {
                    wrong.push("url must be a secure address without a password".into());
                }
                let mut names = HashSet::new();
                if !texts(&value["headers"]) {
                    wrong.push("headers must give each name a text".into());
                }
                let token = rx!(r"^[!#$%&'*+.^_`|~0-9A-Za-z-]+$");
                for (name, text) in value["headers"].as_object().into_iter().flatten() {
                    let plain = token.is_match(name) && !text.as_str().unwrap_or_default().contains(['\r', '\n', '\0']);
                    if !plain || !names.insert(name.to_lowercase()) {
                        wrong.push("A header is not valid or is there twice".into());
                    }
                }
                if !only(&["type", "url", "headers"]) {
                    wrong.push("It has a field that is not known".into());
                }
            }
            _ => wrong.push("type must be stdio, streamable-http or sse".into()),
        }
        self.servers.push((name.to_owned(), kind, wrong.is_empty()));
        for message in wrong {
            self.error(&format!("mcp.json: {name}"), message);
        }
    }

    fn servers_file(&mut self) {
        let path = self.root.join("mcp.json");
        if std::fs::symlink_metadata(&path).is_err() {
            return;
        }
        let Some(config) = self.json(&path) else { return };
        let known = config.keys().all(|key| matches!(key.as_str(), "$schema" | "mcpServers"));
        match config.get("mcpServers").and_then(Value::as_object) {
            Some(servers) if known && config.get("$schema").is_some_and(|schema| schema == MCP_SCHEMA) => {
                for (name, value) in servers.iter().take(FILES) {
                    self.server(name, value);
                }
            }
            _ => self.error("mcp.json", "It does not follow the schema of MCP configurations"),
        }
    }

    pub fn markdown(&self) -> String {
        let line = |text: &str| escape_markdown(&shared::glimpse(text, 2000));
        let foreign = matches!(self.kind, "Claude Code plugin" | "Codex plugin");
        let verdict = match (self.errors(), self.issues.len()) {
            _ if foreign => "Not checked fully, because this format belongs to one program",
            (0, 0) => "Passed",
            (0, _) => "Passed with warnings",
            _ => "Problems found",
        };
        let name = if self.name.is_empty() { "Agent Package" } else { &self.name };
        let mut out = vec![format!("# {}", line(name)), format!("**Format:** {}  \n**Check:** {verdict}", self.kind)];
        if !self.description.is_empty() {
            out.push(line(&self.description));
        }
        if !self.version.is_empty() {
            out.push(format!("**Version:** {}", line(&self.version)));
        }
        if !self.issues.is_empty() {
            out.push("## Problems".into());
            let rows = self.issues.iter().take(200).map(|(error, path, message)| format!("- **{}** in {}: {}", if *error { "Error" } else { "Warning" }, line(path), line(message)));
            out.push(rows.collect::<Vec<_>>().join("\n"));
        }
        out.push("## Skills".into());
        if self.skills.is_empty() {
            out.push("No skills were found.".into());
        }
        for skill in self.skills.iter().take(100) {
            out.push(format!("### {} {}", line(&skill.name), if skill.valid { "✓" } else { "⚠" }));
            let facts = [("Path", skill.path.clone())].into_iter().chain(skill.facts.iter().map(|(label, text)| (*label, text.clone())));
            out.push(facts.map(|(label, text)| format!("- {label}: {}", line(&text))).collect::<Vec<_>>().join("\n"));
            if !skill.files.is_empty() {
                out.push(format!("Files:\n\n{}", skill.files.iter().map(|file| format!("- {}", line(file))).collect::<Vec<_>>().join("\n")));
            }
        }
        if self.kind == "Agent plugin" {
            out.push("## MCP Servers".into());
            let rows = self.servers.iter().map(|(name, kind, valid)| format!("- {} ({}): {}", line(name), line(kind), if *valid { "valid" } else { "not valid" }));
            let rows = rows.collect::<Vec<_>>().join("\n");
            out.push(if rows.is_empty() { "No MCP servers were found.".into() } else { rows });
        }
        if self.kind != "Agent skill" {
            out.push(format!("## Content\n\n{}", self.entries.iter().take(300).map(|name| format!("- {}", line(name))).collect::<Vec<_>>().join("\n")));
        }
        out.push("---\n\nThe files were only read. Nothing was run or installed.".into());
        out.join("\n\n")
    }
}

/// The head of a SKILL.md as an object.
fn head(text: &str) -> Result<Value, String> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let found = rx!(r"(?s)\A---[ \t]*\n(.*?)\n---[ \t]*(?:\n|\z)").captures(&text).ok_or("It must begin with a YAML part between two lines of ---")?;
    let value = yaml::parse(&found[1])?;
    match serde_json::from_str(&text_json::to_json(&value)) {
        Ok(Value::Object(map)) => Ok(json!(map)),
        _ => Err("The YAML part must give names and values".into()),
    }
}

/// https, or http to this very computer.
fn safe_address(text: &str) -> bool {
    let Ok(url) = url::Url::parse(text) else { return false };
    let own = match url.host() {
        Some(url::Host::Domain(name)) => name == "localhost",
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => return false,
    };
    (url.scheme() == "https" || (url.scheme() == "http" && own)) && url.username().is_empty() && url.password().is_none() && url.fragment().is_none()
}

pub fn inspect(input: &str) -> Result<Report, String> {
    let input = input.trim().trim_matches('"');
    if input.is_empty() {
        return Err("Enter the folder of a skill or plugin".into());
    }
    let path = program::expanded(input);
    if !path.is_absolute() {
        return Err("Enter the full path of the folder, or one that begins with ~/".into());
    }
    let root = std::fs::canonicalize(path).map_err(|_| "This folder was not found")?;
    if !root.is_dir() {
        return Err("This is a file. Enter the folder it is in.".into());
    }
    let mut report = Report { root: root.clone(), kind: "Unknown", ..Report::default() };
    let entries = report.list(&root);
    report.entries = entries.iter().filter_map(|path| Some(format!("{}{}", path.file_name()?.to_string_lossy(), if path.is_dir() { "/" } else { "" }))).collect();
    let there = |path: &str| std::fs::symlink_metadata(root.join(path)).is_ok();
    let foreign = [("Claude Code plugin", ".claude-plugin/plugin.json"), ("Codex plugin", ".codex-plugin/plugin.json")];
    let take = |report: &mut Report, manifest: &Map<String, Value>| {
        let text = |key: &str| manifest.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        (report.name, report.description, report.version) = (text("name"), text("description"), text("version"));
    };
    if there("plugin.json") {
        report.kind = "Agent plugin";
        if let Some(manifest) = report.json(&root.join("plugin.json")) {
            take(&mut report, &manifest);
            report.manifest(&manifest);
            if report.errors() == 0 {
                report.skills_folder();
                report.servers_file();
            }
        }
    } else if there("SKILL.md") {
        report.kind = "Agent skill";
        report.skill(&root);
        report.name = report.skills.first().map(|skill| skill.name.clone()).unwrap_or_default();
    } else if let Some((kind, path)) = foreign.into_iter().find(|(_, path)| there(path)) {
        report.kind = kind;
        if let Some(manifest) = report.json(&root.join(path)) {
            take(&mut report, &manifest);
        }
        report.skills_folder();
        report.warning(path, "Only the skills of this format are checked");
    } else {
        report.error(".", "There is no SKILL.md and no plugin.json in this folder");
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(files: &[(&str, &str)]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = folder.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        folder
    }

    fn look(folder: &Path) -> Report {
        inspect(folder.to_str().unwrap()).unwrap()
    }

    #[test]
    fn a_good_plugin_passes() {
        let manifest = format!(r#"{{"$schema":"{PLUGIN_SCHEMA}","name":"my.kit","version":"1.0","description":"Мой набор","keywords":["a"]}}"#);
        let servers = format!(
            r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"a":{{"type":"stdio","command":"./bin/run","cwd":"${{PLUGIN_ROOT}}/bin","env":{{"A":"b"}}}},"b":{{"type":"sse","url":"http://localhost:1/x"}}}}}}"#
        );
        let folder = package(&[
            ("plugin.json", &manifest),
            ("mcp.json", &servers),
            ("bin/run", "x"),
            ("skills/tidy-up/SKILL.md", "---\nname: tidy-up\ndescription: Tidies up\nlicense: MIT\nmetadata:\n  by: me\n---\n# Hi\n"),
            ("skills/tidy-up/scripts/a.sh", "x"),
        ]);
        let report = look(folder.path());
        assert_eq!(report.issues, []);
        let text = report.markdown();
        for part in ["# my\\.kit", "**Check:** Passed", "tidy\\-up ✓", "scripts/a\\.sh", "(stdio): valid", "Мой набор"] {
            assert!(text.contains(part) || text.replace('\\', "").contains(&part.replace('\\', "")), "{part}: {text}");
        }
    }

    #[test]
    fn mistakes_are_named() {
        let folder = package(&[("SKILL.md", "---\nname: Wrong Name\ndescription: ''\nallowed-tools: [a]\n---\n")]);
        let report = look(folder.path());
        assert_eq!((report.errors(), report.skills[0].valid), (3, false));
        assert!(report.markdown().contains("Problems found"));

        let servers = format!(
            r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"a":{{"type":"stdio","command":"./../x"}},"b":{{"type":"stdio","command":"a b"}},"c":{{"type":"sse","url":"http://a.b"}},"d":5,"e":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/../x"}},"f":{{"type":"sse","url":"https://a.b","headers":{{"A":"1","a":"2"}}}}}}}}"#
        );
        let manifest = format!(r#"{{"$schema":"{PLUGIN_SCHEMA}","name":"kit","extra":1}}"#);
        let folder = package(&[("plugin.json", &manifest), ("mcp.json", &servers)]);
        let report = look(folder.path());
        assert!(report.servers.len() == 6 && report.servers.iter().all(|(.., valid)| !valid), "{:?}", report.issues);
        assert_eq!(report.issues.iter().filter(|(error, ..)| !error).count(), 1);

        for (files, kind) in [(vec![("x", "")], "Unknown"), (vec![(".codex-plugin/plugin.json", "{\"name\":\"c\"}")], "Codex plugin"), (vec![("plugin.json", "[")], "Agent plugin")] {
            let folder = package(&files);
            let report = look(folder.path());
            assert_eq!((report.kind, report.errors() > 0), (kind, kind != "Codex plugin"));
            report.markdown();
        }
        assert!(inspect("").is_err() && inspect("no/such").is_err());
    }

    #[test]
    fn paths_stay_inside() {
        let root = Path::new("root");
        assert_eq!(joined(root, "./a/../b"), Some(root.join("b")));
        for out in ["..", "a/../../b", "/etc"] {
            assert_eq!(joined(root, out), None, "{out}");
        }
        assert!(safe_address("https://a.b/c") && safe_address("http://127.0.0.1:5") && safe_address("http://[::1]/"));
        assert!(!safe_address("http://127.0.0.1.evil.com") && !safe_address("https://u:p@a.b") && !safe_address("x"));
    }
}
