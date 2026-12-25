//! Codex's `config.toml`. Changes keep the comments, the order and every setting they do not name.
use super::secrets::{self, Vault};
use crate::{files, shared};
use serde_json::{json, Map, Value};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value as Toml};

/// Where the servers are, in the order they are looked for.
pub const BLOCKS: [&str; 3] = ["mcp_servers", "mcp", "mcpServers"];

#[derive(Debug)]
pub enum Problem {
    Missing,
    /// The text cannot be read as TOML. Says where, but never quotes the line, which can hold a key.
    Invalid(String),
    Unreadable(String),
}

impl Problem {
    pub fn text(&self) -> String {
        match self {
            Self::Missing => "config.toml not found".into(),
            Self::Invalid(reason) => format!("Invalid TOML: {reason}"),
            Self::Unreadable(reason) => format!("config.toml could not be read: {reason}"),
        }
    }
}

#[derive(Debug)]
pub struct Config {
    path: PathBuf,
    /// The text as it was read, to notice changes by other programs.
    before: Option<String>,
    document: DocumentMut,
}

fn to_json(item: &Item) -> Value {
    match item {
        Item::None => Value::Null,
        Item::Value(value) => plain(value),
        Item::Table(table) => fields(table),
        Item::ArrayOfTables(tables) => tables.iter().map(|table| fields(table)).collect(),
    }
}

fn plain(value: &Toml) -> Value {
    match value {
        Toml::String(text) => json!(text.value()),
        Toml::Integer(number) => json!(number.value()),
        Toml::Float(number) => json!(number.value()),
        Toml::Boolean(yes) => json!(yes.value()),
        Toml::Datetime(moment) => json!(moment.value().to_string()),
        Toml::Array(items) => items.iter().map(plain).collect(),
        Toml::InlineTable(table) => fields(table),
    }
}

fn fields(table: &dyn TableLike) -> Value {
    Value::Object(table.iter().map(|(name, item)| (name.to_owned(), to_json(item))).collect())
}

/// Nothing for `null`, which TOML does not have.
fn from_json(value: &Value) -> Option<Item> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(yes) => toml_edit::value(*yes),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => toml_edit::value(whole),
            None => toml_edit::value(number.as_f64()?),
        },
        Value::String(text) => toml_edit::value(text.as_str()),
        Value::Array(items) => {
            let mut array = Array::new();
            for item in items.iter().filter_map(from_json) {
                array.push(item.into_value().ok()?);
            }
            toml_edit::value(array)
        }
        Value::Object(fields) => {
            let mut table = Table::new();
            for (name, value) in fields {
                if let Some(item) = from_json(value) {
                    table.insert(name, item);
                }
            }
            Item::Table(table)
        }
    })
}

/// Makes the table hold exactly these fields. What is equal already stays as it was written.
fn merge(table: &mut dyn TableLike, new: &Map<String, Value>) {
    let gone: Vec<String> = table.iter().map(|(name, _)| name.to_owned()).filter(|name| !new.contains_key(name)).collect();
    for name in gone {
        table.remove(&name);
    }
    for (name, value) in new {
        if table.get(name).is_some_and(|item| to_json(item) == *value) {
            continue;
        }
        let inner = table.get_mut(name).and_then(Item::as_table_like_mut).zip(value.as_object());
        if let Some((inner, fields)) = inner {
            merge(inner, fields);
        } else if let Some(item) = from_json(value) {
            table.insert(name, item);
        }
    }
}

impl Config {
    pub fn read(path: &Path) -> Result<Self, Problem> {
        let text = match fs::read(path) {
            Ok(bytes) => String::from_utf8(bytes).map_err(|_| Problem::Invalid("the file is not UTF-8 text".into()))?,
            Err(error) if error.kind() == ErrorKind::NotFound => return Err(Problem::Missing),
            Err(error) => return Err(Problem::Unreadable(files::reason(&error))),
        };
        let document = parse(&text).map_err(Problem::Invalid)?;
        Ok(Self { path: path.to_owned(), before: Some(text), document })
    }

    /// The file, or an empty one with a place for servers if there is none yet.
    pub fn read_or_new(path: &Path) -> Result<Self, String> {
        match Self::read(path) {
            Ok(config) => Ok(config),
            Err(Problem::Missing) => {
                let document = parse("[mcp_servers]\n")?;
                Ok(Self { path: path.to_owned(), before: None, document })
            }
            Err(problem) => Err(problem.text()),
        }
    }

    pub fn is_new(&self) -> bool {
        self.before.is_none()
    }

    pub fn block(&self) -> Option<&'static str> {
        BLOCKS.into_iter().find(|name| self.document.get(name).is_some_and(Item::is_table_like))
    }

    pub fn servers(&self) -> Vec<(String, Value)> {
        let table = self.block().and_then(|name| self.document.get(name)).and_then(Item::as_table_like);
        table.into_iter().flat_map(|table| table.iter()).map(|(name, item)| (name.to_owned(), to_json(item))).collect()
    }

    pub fn server(&self, name: &str) -> Option<Value> {
        self.servers().into_iter().find(|(known, _)| known == name).map(|(_, server)| server)
    }

    fn table(&mut self) -> Result<&mut dyn TableLike, String> {
        let name = self.block().unwrap_or(BLOCKS[0]);
        let item = self.document.entry(name).or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        });
        item.as_table_like_mut().ok_or_else(|| format!("\"{name}\" in config.toml is not a table"))
    }

    pub fn remove(&mut self, name: &str) -> Result<(), String> {
        self.table()?.remove(name).map(drop).ok_or_else(|| format!("{name} is no longer in config.toml"))
    }

    /// Replaces a server or adds it.
    pub fn put(&mut self, name: &str, server: &Value) -> Result<(), String> {
        let item = from_json(server).ok_or("The server has no settings")?;
        self.table()?.insert(name, item);
        Ok(())
    }

    /// Changes a server, and its name if that is a new one.
    pub fn change(&mut self, old: &str, name: &str, server: &Value) -> Result<(), String> {
        let table = self.table()?;
        if old != name {
            let item = table.remove(old).ok_or_else(|| format!("{old} is no longer in config.toml"))?;
            table.insert(name, item);
        }
        let known = table.get_mut(name).and_then(Item::as_table_like_mut);
        merge(known.ok_or_else(|| format!("{name} is no longer in config.toml"))?, server.as_object().ok_or("The server has no settings")?);
        Ok(())
    }

    /// Writes the file whole, after a copy of the old one if that is wanted. Writes nothing when
    /// another program changed the file since it was read.
    pub fn save(&self, backup: bool) -> Result<(), String> {
        let mut text = self.document.to_string();
        // Writing the document makes every line end the same way; keep the way of the file.
        if self.before.as_ref().is_some_and(|before| before.contains("\r\n")) {
            text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        }
        if parse(&text).map(|again| fields(again.as_table()))? != fields(self.document.as_table()) {
            return Err("The new config.toml would not be correct, so nothing was written".into());
        }
        let failed = |error: std::io::Error| format!("config.toml could not be saved: {}", files::reason(&error));
        let now = match fs::read(&self.path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(failed(error)),
        };
        if now.as_deref() != self.before.as_deref().map(str::as_bytes) {
            return Err("Another program changed config.toml meanwhile, so nothing was written. Try again.".into());
        }
        if self.before.is_none() {
            fs::create_dir_all(self.path.parent().ok_or("The path of config.toml is not complete")?).map_err(failed)?;
            return files::create(&self.path, text.as_bytes()).map_err(failed);
        }
        // Where a link leads to, so that the link stays one.
        let real = self.path.canonicalize().map_err(failed)?;
        if backup {
            keep(&self.path, &real).map_err(|error| format!("The backup could not be made, so nothing was changed: {}", files::reason(&error)))?;
        }
        files::write(&real, text.as_bytes()).map_err(failed)
    }
}

/// Copies the file to `config.toml.bak.20260131-235959` next to it.
fn keep(path: &Path, real: &Path) -> std::io::Result<()> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    for attempt in 1..100 {
        let more = if attempt == 1 { String::new() } else { format!("-{attempt}") };
        let copy = path.with_file_name(format!("{}.bak.{stamp}{more}", files::name(path)));
        match files::create(&copy, b"") {
            Ok(()) => return fs::copy(real, &copy).map(drop).inspect_err(|_| drop(fs::remove_file(&copy))),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

fn parse(text: &str) -> Result<DocumentMut, String> {
    text.parse::<DocumentMut>().map_err(|error| {
        let line = error.span().and_then(|at| text.get(..at.start)).map(|before| before.matches('\n').count() + 1);
        let said = secrets::scan(&shared::line(error.message()), &mut Vault::default());
        line.map_or(said.clone(), |line| format!("{said} in line {line}"))
    })
}

// ---- Rules for servers ----

pub fn valid_name(name: &str) -> bool {
    let rest = name.strip_prefix(|c: char| c.is_ascii_alphanumeric());
    rest.is_some_and(|rest| rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

/// What is wrong with a server. Never quotes a value.
pub fn problems(name: &str, server: &Value) -> Vec<String> {
    let mut found = vec![];
    if !valid_name(name) {
        found.push("Invalid MCP server name.".to_owned());
    }
    let some = |key: &str| server[key].as_str().is_some_and(|text| !text.trim().is_empty());
    // A server on the web has an address in place of a command.
    if !some("command") && !some("url") {
        found.push("Command is required.".into());
    }
    if !server["args"].is_null() && !server["args"].as_array().is_some_and(|args| args.iter().all(Value::is_string)) {
        found.push("Args must be an array of strings.".into());
    }
    match &server["env"] {
        Value::Null => {}
        Value::Object(env) => {
            let wrong = env.iter().filter(|(_, value)| !value.is_string());
            found.extend(wrong.map(|(name, _)| format!("Env value for {} must be a string.", shared::line(name))));
        }
        _ => found.push("Env must be an object of string values.".into()),
    }
    if !server["cwd"].is_null() && !server["cwd"].is_string() {
        found.push("Cwd must be a string.".into());
    }
    if !server["enabled"].is_null() && !server["enabled"].is_boolean() {
        found.push("Enabled must be a boolean.".into());
    }
    found
}

/// `name-copy`, `name-copy-2` and so on.
pub fn copy_name(known: &[String], name: &str) -> String {
    let free = |candidate: &String| !known.iter().any(|known| known.eq_ignore_ascii_case(candidate));
    let numbered = (2..).map(|number| format!("{name}-copy-{number}"));
    std::iter::once(format!("{name}-copy")).chain(numbered).find(free).unwrap_or_default()
}

/// The servers in JSON as other programs write it: many under one key, or a single one.
pub fn from_text(text: &str) -> Result<Vec<(String, Value)>, String> {
    let parsed: Value = serde_json::from_str(text.trim()).map_err(|error| format!("Invalid JSON in line {}, column {}", error.line(), error.column()))?;
    let root = parsed.as_object().ok_or("JSON must be an object")?;
    if secrets::has_marks(&parsed) {
        return Err("This JSON has marks in place of hidden values. Put the real values in first.".into());
    }
    let many = |servers: &Map<String, Value>| servers.iter().map(|(name, server)| (name.clone(), server.clone())).collect::<Vec<_>>();
    let one = |name: &str, server: &Value| Ok(vec![(name.trim().to_owned(), server.clone())]);
    if let Some(servers) = ["mcp_servers", "mcpServers", "mcp"].iter().find_map(|key| root.get(*key)?.as_object()) {
        if servers.is_empty() {
            return Err("The JSON has no servers".into());
        }
        return Ok(many(servers));
    }
    const FIELDS: [&str; 7] = ["command", "args", "env", "cwd", "enabled", "description", "url"];
    let server_like = root.keys().any(|key| FIELDS.contains(&key.as_str()));
    if root.len() > 1 && root.values().all(Value::is_object) && !server_like {
        return Ok(many(root));
    }
    if let Some(name) = root.get("name").and_then(Value::as_str) {
        if let Some(server) = root.get("server").filter(|server| server.is_object()) {
            return one(name, server);
        }
        let rest: Map<String, Value> = root.iter().filter(|(key, _)| *key != "name").map(|(key, value)| (key.clone(), value.clone())).collect();
        return one(name, &Value::Object(rest));
    }
    match root.iter().next() {
        Some((name, server)) if root.len() == 1 && server.is_object() && !server_like => one(name, server),
        _ => Err("Name is required: put the server under its name, or add \"name\"".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"# мои настройки
model = "gpt" # the model

[mcp_servers.playwright]
command = "npx" # runner
args = ["-y", "@playwright/mcp"]
startup_timeout_sec = 20

[mcp_servers.playwright.env]
TOKEN = "значение"

# about docs
[mcp_servers.docs]
url = "https://example.com/mcp"

[other]
date = 2026-01-01
"#;

    fn config(text: &str) -> (tempfile::TempDir, Config) {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("config.toml"), text).unwrap();
        let config = Config::read(&folder.path().join("config.toml")).unwrap();
        (folder, config)
    }

    #[test]
    fn a_change_leaves_everything_else_alone() {
        let (folder, mut config) = config(TEXT);
        let mut server = config.server("playwright").unwrap();
        server["args"] = json!(["-y", "@playwright/mcp", "--headless"]);
        config.change("playwright", "playwright", &server).unwrap();
        config.save(true).unwrap();
        let text = fs::read_to_string(folder.path().join("config.toml")).unwrap();
        assert_eq!(text, TEXT.replace("\"@playwright/mcp\"]", "\"@playwright/mcp\", \"--headless\"]"));
        let copies: Vec<_> = fs::read_dir(folder.path()).unwrap().map(|entry| entry.unwrap().path()).filter(|path| files::name(path).contains(".bak.")).collect();
        assert_eq!((copies.len(), fs::read_to_string(&copies[0]).unwrap().as_str()), (1, TEXT));
    }

    #[test]
    fn servers_are_renamed_added_and_removed() {
        let (folder, mut config) = config(TEXT);
        let server = config.server("playwright").unwrap();
        config.change("playwright", "browser", &server).unwrap();
        config.put("новый 1", &json!({"command": "x", "env": {"A": "1"}, "gone": null, "list": [{"a": 1}]})).unwrap();
        config.remove("docs").unwrap();
        assert!(config.remove("docs").is_err());
        config.save(false).unwrap();
        let again = Config::read(&folder.path().join("config.toml")).unwrap();
        let mut names: Vec<String> = again.servers().into_iter().map(|(name, _)| name).collect();
        names.sort();
        assert_eq!(names, ["browser", "новый 1"]);
        assert_eq!(again.server("browser").unwrap(), server);
        assert_eq!(again.server("новый 1").unwrap(), json!({"command": "x", "env": {"A": "1"}, "list": [{"a": 1}]}));
        assert!(again.before.unwrap().contains("# мои настройки") && fs::read_dir(folder.path()).unwrap().count() == 1);
    }

    #[test]
    fn a_change_by_another_program_is_not_undone() {
        let (folder, mut config) = config(TEXT);
        fs::write(folder.path().join("config.toml"), "model = \"new\"\n").unwrap();
        config.remove("docs").unwrap();
        assert!(config.save(true).unwrap_err().contains("Another program"));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn servers_can_also_be_written_in_one_line() {
        let (folder, mut config) = config("mcp = { a = { command = \"x\" } }\n");
        config.put("b", &json!({"command": "y", "env": {"K": "v"}})).unwrap();
        config.save(false).unwrap();
        let again = Config::read(&folder.path().join("config.toml")).unwrap();
        assert_eq!((again.block(), again.servers().len()), (Some("mcp"), 2));
        assert_eq!(again.server("b").unwrap()["env"]["K"], "v");
    }

    #[test]
    fn line_ends_stay_as_they_are() {
        let text = TEXT.replace('\n', "\r\n");
        let (folder, mut config) = config(&text);
        config.remove("docs").unwrap();
        config.save(false).unwrap();
        let new = fs::read_to_string(folder.path().join("config.toml")).unwrap();
        assert_eq!(new.matches('\n').count(), new.matches("\r\n").count());
        assert!(new.contains("command = \"npx\" # runner\r\n") && !new.contains("example.com"));
    }

    #[test]
    fn a_new_file_gets_its_folder() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(".codex").join("config.toml");
        assert!(matches!(Config::read(&path), Err(Problem::Missing)));
        let mut new = Config::read_or_new(&path).unwrap();
        new.put("a", &json!({"command": "x"})).unwrap();
        new.save(true).unwrap();
        assert_eq!(Config::read(&path).unwrap().servers().len(), 1);
        assert!(new.save(true).is_err());
    }

    #[test]
    fn a_damaged_file_is_described_without_its_text() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        fs::write(&path, "a = 1\nKEY = \"hunter2\nb = 2\n").unwrap();
        let Err(Problem::Invalid(reason)) = Config::read(&path) else { panic!() };
        assert!(reason.contains("line 2") && !reason.contains("hunter2"), "{reason}");
        fs::write(&path, [0xff, 0xfe]).unwrap();
        assert!(matches!(Config::read(&path), Err(Problem::Invalid(_))));
    }

    #[test]
    fn wrong_servers_are_described() {
        assert_eq!(problems("ok-1", &json!({"command": "x", "args": [], "env": {}, "cwd": "/", "enabled": true})), [] as [String; 0]);
        assert_eq!(problems("ok", &json!({"url": "https://example.com"})), [] as [String; 0]);
        let wrong = json!({"command": " ", "args": [1], "env": {"PIN": 1234}, "cwd": 1, "enabled": "yes"});
        let found = problems("-a b", &wrong);
        assert!(found.len() == 6 && !found.join(" ").contains("1234"), "{found:?}");
        assert_eq!(problems("a", &json!({"command": "x", "args": "y", "env": []})).len(), 2);
        assert!(!valid_name("") && !valid_name("é") && valid_name("A_b-1"));
        assert_eq!(copy_name(&["A-Copy".into(), "a-copy-2".into()], "a"), "a-copy-3");
    }

    #[test]
    fn json_is_understood_in_every_form() {
        let names = |text: &str| from_text(text).map(|found| found.into_iter().map(|(name, _)| name).collect::<Vec<_>>());
        assert_eq!(names(r#"{"mcpServers": {"a": {"command": "x"}, "b": {}}}"#).unwrap(), ["a", "b"]);
        assert_eq!(names(r#"{"a": {"command": "x"}, "b": {"command": "y"}}"#).unwrap(), ["a", "b"]);
        assert_eq!(names(r#"{"a": {"command": "x"}}"#).unwrap(), ["a"]);
        assert_eq!(from_text(r#"{"name": "a", "command": "x"}"#).unwrap(), [("a".into(), json!({"command": "x"}))]);
        assert_eq!(from_text(r#"{"name": "a", "server": {"command": "x"}}"#).unwrap(), [("a".into(), json!({"command": "x"}))]);
        for bad in ["", "[]", "{", "{}", r#"{"command": "x"}"#, r#"{"a": 1}"#, r#"{"mcp": {}}"#, r#"{"a": {"env": {"K": "‹hidden 1›"}}}"#] {
            assert!(names(bad).is_err(), "{bad}");
        }
    }
}
