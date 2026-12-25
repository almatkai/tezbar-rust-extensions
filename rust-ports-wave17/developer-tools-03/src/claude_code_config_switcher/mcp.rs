//! MCP servers of Claude Code for the whole user account. Claude Code reads them from the file
//! `.claude.json`, not from `settings.json`, and it has no switch to turn such a server off. A
//! server that is off is therefore taken out of the file and kept in protected storage.
use super::json_file;
use crate::kit;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub const TYPES: [(&str, &str); 3] = [("stdio", "Local Program (stdio)"), ("http", "HTTP"), ("sse", "SSE")];

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    pub config: Value,
    pub on: bool,
}

/// Where Claude Code keeps the servers that belong to the given `settings.json`.
pub fn file(settings: &Path, home: Option<&Path>) -> PathBuf {
    let folder = settings.parent().unwrap_or(settings);
    match home {
        Some(home) if folder == home.join(".claude") => home.join(".claude.json"),
        _ => folder.join(".claude.json"),
    }
}

pub fn kind(config: &Value) -> &'static str {
    match config["type"].as_str() {
        Some("http" | "streamable-http") => "http",
        Some("sse") => "sse",
        _ if config["command"].is_null() && config["url"].is_string() => "http",
        _ => "stdio",
    }
}

fn servers(root: &Value) -> Result<Map<String, Value>, String> {
    match &root["mcpServers"] {
        Value::Null => Ok(Map::new()),
        Value::Object(map) => Ok(map.clone()),
        _ => Err("The list of MCP servers in .claude.json is damaged. Nothing was changed.".into()),
    }
}

/// `parked` are the servers that are off, by name.
pub fn list(file: &Path, parked: &Value) -> Result<Vec<Server>, String> {
    let on = servers(&json_file::read(file)?)?;
    let off = parked.as_object().into_iter().flatten().filter(|(name, _)| !on.contains_key(*name));
    let mut all: Vec<Server> = off.map(|(name, config)| Server { name: name.clone(), config: config.clone(), on: false }).collect();
    all.extend(on.iter().map(|(name, config)| Server { name: name.clone(), config: config.clone(), on: true }));
    all.sort_by_key(|server| server.name.to_lowercase());
    Ok(all)
}

/// Puts one server into the file, or takes it out with `None`. `before` is its older name.
pub fn write(file: &Path, before: Option<&str>, name: &str, config: Option<&Value>) -> Result<(), String> {
    json_file::change(file, |root| {
        let mut map = servers(root)?;
        if let Some(before) = before.filter(|before| *before != name) {
            map.shift_remove(before);
        }
        match config {
            Some(config) => {
                map.insert(name.to_owned(), config.clone());
            }
            None => {
                map.shift_remove(name);
            }
        }
        root["mcpServers"] = Value::Object(map);
        Ok(())
    })
}

fn pairs(text: &str, separator: char, what: &str) -> Result<Map<String, Value>, String> {
    let mut map = Map::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (key, value) = line.split_once(separator).ok_or_else(|| format!("Write each {what} as NAME{separator}value on its own line"))?;
        let key = key.trim();
        if key.is_empty() || key.contains(char::is_whitespace) {
            return Err(format!("One {what} has no valid name"));
        }
        map.insert(key.into(), json!(value.trim()));
    }
    Ok(map)
}

/// The names in a map of the server; their values can be secret.
pub fn names(value: &Value) -> Vec<&str> {
    value.as_object().into_iter().flat_map(Map::keys).map(String::as_str).collect()
}

/// A server from the form. Settings the form does not know stay. Values of variables and headers
/// are never shown, so an empty field keeps them; a line with only a name removes that one.
pub fn from_form(payload: &Value, old: Option<&Value>) -> Result<(String, Value), String> {
    let name = kit::field(payload, "name").trim().to_owned();
    if name.is_empty() || name.len() > 64 || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
        return Err("The name may have letters, digits, - and _ only".into());
    }
    let mut config = old.and_then(Value::as_object).cloned().unwrap_or_default();
    let kind = TYPES.iter().map(|(id, _)| *id).find(|id| *id == kit::field(payload, "transportType")).unwrap_or("stdio");
    config.insert("type".into(), json!(kind));
    let secret = |config: &Map<String, Value>, key: &str, separator: char, what: &str| -> Result<Map<String, Value>, String> {
        let mut known = config.get(key).and_then(Value::as_object).cloned().unwrap_or_default();
        let (removed, given): (Vec<&str>, Vec<&str>) = kit::field(payload, key).lines().map(str::trim).filter(|l| !l.is_empty()).partition(|line| known.contains_key(*line));
        known.retain(|name, _| !removed.contains(&name.as_str()));
        known.extend(pairs(&given.join("\n"), separator, what)?);
        Ok(known)
    };
    if kind == "stdio" {
        let command = kit::field(payload, "command").trim();
        if command.is_empty() {
            return Err("Enter the program that starts the server".into());
        }
        let args: Vec<&str> = kit::field(payload, "args").lines().map(str::trim).filter(|arg| !arg.is_empty()).collect();
        let env = secret(&config, "env", '=', "variable")?;
        config.insert("command".into(), json!(command));
        config.insert("args".into(), json!(args));
        config.insert("env".into(), Value::Object(env));
        for other in ["url", "headers"] {
            config.shift_remove(other);
        }
    } else {
        let address = tezbar_port_kit::web::safe_link(kit::field(payload, "url").trim()).ok_or("Enter the web address of the server")?;
        let headers = secret(&config, "headers", ':', "header")?;
        config.insert("url".into(), json!(address));
        config.insert("headers".into(), Value::Object(headers));
        for other in ["command", "args", "env"] {
            config.shift_remove(other);
        }
    }
    config.retain(|key, value| !((key == "env" || key == "headers") && value.as_object().is_some_and(Map::is_empty)));
    Ok((name, Value::Object(config)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(values: Value) -> Value {
        json!({"formValues": values})
    }

    #[test]
    fn the_file_belongs_to_the_settings() {
        let home = Path::new("/home/a");
        assert_eq!(file(&home.join(".claude/settings.json"), Some(home)), home.join(".claude.json"));
        assert_eq!(file(Path::new("/work/claude/settings.json"), Some(home)), Path::new("/work/claude/.claude.json"));
    }

    #[test]
    fn servers_are_written_next_to_everything_else() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(".claude.json");
        std::fs::write(&file, "{\"projects\":{\"/a\":{}},\"mcpServers\":{\"Zed\":{\"command\":\"z\"}}}").unwrap();
        write(&file, None, "new", Some(&json!({"type": "http", "url": "https://a.example/"}))).unwrap();
        write(&file, Some("Zed"), "zed-2", Some(&json!({"command": "z"}))).unwrap();
        let all = list(&file, &json!({"alpha": {"command": "a"}, "new": {}})).unwrap();
        let shown: Vec<(&str, bool, &str)> = all.iter().map(|s| (s.name.as_str(), s.on, kind(&s.config))).collect();
        assert_eq!(shown, [("alpha", false, "stdio"), ("new", true, "http"), ("zed-2", true, "stdio")]);
        write(&file, None, "new", None).unwrap();
        assert_eq!(json_file::read(&file).unwrap(), json!({"projects": {"/a": {}}, "mcpServers": {"zed-2": {"command": "z"}}}));
        std::fs::write(&file, "{\"mcpServers\":[]}").unwrap();
        assert!(list(&file, &json!({})).is_err() && write(&file, None, "a", None).is_err());
    }

    #[test]
    fn hidden_values_are_kept_replaced_and_removed() {
        let old = json!({"command": "a", "env": {"KEEP": "1", "GONE": "2", "NEW": "3"}, "timeout": 5});
        let values = json!({"name": "a", "transportType": "stdio", "command": " npx ", "args": "-y\n@scope/pkg\n\nс пробелом", "env": "GONE\nNEW=x=y\n"});
        let (_, config) = from_form(&form(values), Some(&old)).unwrap();
        assert_eq!(config, json!({"type": "stdio", "command": "npx", "args": ["-y", "@scope/pkg", "с пробелом"], "env": {"KEEP": "1", "NEW": "x=y"}, "timeout": 5}));
        let web = json!({"name": "a", "transportType": "http", "url": "https://a.example/mcp", "headers": "Authorization: Bearer t:1"});
        let (_, config) = from_form(&form(web), Some(&old)).unwrap();
        assert_eq!(config, json!({"type": "http", "url": "https://a.example/mcp", "headers": {"Authorization": "Bearer t:1"}, "timeout": 5}));
    }

    #[test]
    fn mistakes_are_explained() {
        for bad in [
            json!({"name": "", "command": "a"}),
            json!({"name": "имя", "command": "a"}),
            json!({"name": "a", "command": " "}),
            json!({"name": "a", "command": "a", "env": "NOTHING"}),
            json!({"name": "a", "transportType": "sse", "url": "javascript:1"}),
        ] {
            assert!(from_form(&form(bad.clone()), None).is_err(), "{bad}");
        }
    }
}
