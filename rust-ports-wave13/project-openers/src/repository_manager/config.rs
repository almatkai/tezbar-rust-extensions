//! The optional file a project keeps in `.raycast`: its name, addresses and what to open when
//! development starts.
use crate::git;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use tezbar_port_kit::{ui::text, web::safe_link};

const FOLDER: &str = ".raycast";
const FILE: &str = "repository-manager.json";
const OLD_FILE: &str = "project-manager.json";

pub struct Config {
    pub path: PathBuf,
    /// Still under the name an earlier version used.
    pub old: bool,
    /// The settings, or why they cannot be read.
    pub data: Result<Map<String, Value>, String>,
}

pub fn path(project: &str) -> PathBuf {
    Path::new(project).join(FOLDER).join(FILE)
}

pub fn read(project: &str) -> Option<Config> {
    let (new, old) = (path(project), Path::new(project).join(FOLDER).join(OLD_FILE));
    let (path, old) = if new.exists() { (new, false) } else { (Some(old).filter(|p| p.exists())?, true) };
    let data = match git::small_file(&path) {
        None => Err("The file cannot be read".to_owned()),
        Some(text) => match serde_json::from_str(&text) {
            Ok(Value::Object(data)) => Ok(data),
            Ok(_) => Err("The file has to contain a JSON object".to_owned()),
            Err(problem) => Err(problem.to_string()),
        },
    };
    Some(Config { path, old, data })
}

/// `(key, value)` for each dynamic placeholder.
fn placeholders(data: &Value) -> impl Iterator<Item = (&str, &str)> {
    data["dynamicUrlElements"].as_array().into_iter().flatten().map(|e| (text(e, "key"), text(e, "value"))).filter(|(key, _)| !key.is_empty())
}

/// A web address made from a template. `None` when the result is not one.
fn address(template: &str, name: &str, data: &Value) -> Option<String> {
    let mut url = template.trim().to_owned();
    if url.is_empty() {
        return None;
    }
    for (key, value) in placeholders(data) {
        url = url.replace(&format!("{{{key}}}"), value);
    }
    url = url.replace("{project}", name);
    safe_link(&if url.contains("://") { url } else { format!("http://{url}") })
}

/// The project's addresses by name. "local" comes first and always exists when the template in
/// the extension settings gives one.
pub fn addresses(name: &str, data: &Value, template: &str) -> Vec<(String, String)> {
    let own = data["urls"].as_object();
    let local = own.and_then(|urls| urls.get("local")).and_then(Value::as_str).filter(|t| !t.trim().is_empty()).unwrap_or(template);
    let others = own.into_iter().flatten().filter(|(key, _)| *key != "local").filter_map(|(key, value)| Some((key.as_str(), value.as_str()?)));
    std::iter::once(("local", local))
        .chain(others)
        .filter_map(|(key, template)| Some((key.to_owned(), address(template, name, data)?)))
        .collect()
}

#[derive(Debug, PartialEq)]
pub struct Development {
    pub editor: bool,
    pub terminal: bool,
    pub urls: Vec<String>,
}

pub fn development(name: &str, data: &Value, addresses: &[(String, String)]) -> Development {
    let find = |key: &str| addresses.iter().find(|(known, _)| known == key).map(|(_, url)| url.clone());
    let command = &data["developmentCommand"];
    if !command.is_object() {
        return Development { editor: true, terminal: false, urls: find("local").into_iter().collect() };
    }
    let list = |key: &str| command[key].as_array().into_iter().flatten().filter_map(Value::as_str);
    let urls = list("urls").filter_map(|raw| match raw.trim().strip_prefix("{urls.").and_then(|r| r.strip_suffix('}')) {
        Some(key) => find(key),
        None => address(raw, name, data),
    });
    Development { editor: list("apps").any(|a| a == "editor"), terminal: list("apps").any(|a| a == "terminal"), urls: urls.collect() }
}

/// What the form shows for a list of `key=value` pairs.
pub fn pairs_text<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    pairs.map(|(key, value)| format!("{key}={value}")).collect::<Vec<_>>().join("\n")
}

pub fn url_text(data: &Value) -> String {
    pairs_text(data["urls"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.as_str(), v.as_str()?))))
}

pub fn placeholder_text(data: &Value) -> String {
    pairs_text(placeholders(data))
}

fn pairs(text: &str, field: &str) -> Result<Vec<(String, String)>, String> {
    let lines = text.lines().enumerate().map(|(n, line)| (n, line.trim())).filter(|(_, line)| !line.is_empty());
    lines
        .map(|(n, line)| {
            let (key, value) = line.split_once('=').unwrap_or_default();
            if key.trim().is_empty() {
                return Err(format!("{field}, line {}: write it as name=value", n + 1));
            }
            Ok((key.trim().to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// The settings after the form was sent. Entries this extension does not know are kept.
pub fn edited(mut data: Map<String, Value>, form: &Value) -> Result<Map<String, Value>, String> {
    let field = |key: &str| text(form, key).trim();
    let urls = pairs(field("urls"), "URLs")?;
    let dynamic = pairs(field("dynamicUrlElements"), "Dynamic placeholders")?;
    let development: Vec<&str> = field("developmentUrls").lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let apps: Vec<&str> = [("openInEditor", "editor"), ("openInTerminal", "terminal")]
        .into_iter()
        .filter(|(key, _)| form[*key] == true)
        .map(|(_, app)| app)
        .collect();
    let mut set = |key: &str, value: Option<Value>| match value {
        Some(value) => drop(data.insert(key.to_owned(), value)),
        None => drop(data.remove(key)),
    };
    let filled = |text: &str| (!text.is_empty()).then(|| json!(text));
    set("name", filled(field("name")));
    set("description", filled(field("description")));
    set("urls", (!urls.is_empty()).then(|| Value::Object(urls.into_iter().map(|(k, v)| (k, json!(v))).collect())));
    let dynamic: Vec<Value> = dynamic.into_iter().map(|(key, value)| json!({"key": key, "value": value})).collect();
    set("dynamicUrlElements", (!dynamic.is_empty()).then(|| json!(dynamic)));
    let any = !apps.is_empty() || !development.is_empty();
    set("developmentCommand", any.then(|| json!({"apps": apps, "urls": development})));
    Ok(data)
}

/// Replaces the file in one step, so a failure cannot leave half of it.
pub fn save(project: &str, data: &Map<String, Value>) -> Result<(), String> {
    use std::io::Write;
    let target = path(project);
    let work = || -> std::io::Result<()> {
        let folder = Path::new(project).join(FOLDER);
        std::fs::create_dir_all(&folder)?;
        let mut file = tempfile::NamedTempFile::new_in(&folder)?;
        serde_json::to_writer_pretty(&mut file, data)?;
        file.write_all(b"\n")?;
        file.persist(&target).map_err(|e| e.error)?;
        ignore(project)
    };
    work().map_err(|e| format!("Could not save {}: {e}", target.display()))
}

/// Keeps `.raycast` out of the repository, if the project ignores files at all.
fn ignore(project: &str) -> std::io::Result<()> {
    use std::io::Write;
    let path = Path::new(project).join(".gitignore");
    let Some(text) = git::small_file(&path) else { return Ok(()) };
    if text.lines().any(|line| matches!(line.trim().trim_matches('/'), ".raycast")) {
        return Ok(());
    }
    let gap = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
    std::fs::OpenOptions::new().append(true).open(path)?.write_all(format!("{gap}\n# Repository Manager settings\n.raycast\n").as_bytes())
}

/// Gives the file its present name. Never replaces another file.
pub fn rename_old(config: &Config, project: &str) -> Result<(), String> {
    let target = path(project);
    if !config.old || target.exists() {
        return Err("There is nothing to rename".into());
    }
    std::fs::rename(&config.path, &target).map_err(|e| format!("Could not rename {}: {e}", config.path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_come_from_templates() {
        let data = json!({
            "urls": {"staging": "https://{env}.{project}.com", "bad": "javascript:alert(1)", "n": 4, "ftp": "ftp://x"},
            "dynamicUrlElements": [{"key": "env", "value": "stage"}, {"value": "x"}],
        });
        let found = addresses("shop", &data, "{project}.test");
        let shown: Vec<_> = found.iter().map(|(k, u)| (k.as_str(), u.as_str())).collect();
        assert_eq!(shown, [("local", "http://shop.test/"), ("staging", "https://stage.shop.com/")]);
        assert!(addresses("a b", &Value::Null, "{project}.test").is_empty());
        assert!(addresses("a", &json!({"urls": 7}), "").is_empty());
    }

    #[test]
    fn development_follows_the_file_or_opens_the_editor() {
        let known = [("local".to_owned(), "http://a.test/".to_owned())];
        let usual = development("a", &Value::Null, &known);
        assert_eq!(usual, Development { editor: true, terminal: false, urls: vec!["http://a.test/".into()] });
        let data = json!({"developmentCommand": {"apps": ["terminal"], "urls": ["{urls.local}", "{urls.none}", "localhost:3000/{project}"]}});
        let own = development("a", &data, &known);
        assert_eq!(own, Development { editor: false, terminal: true, urls: vec!["http://a.test/".into(), "http://localhost:3000/a".into()] });
    }

    #[test]
    fn the_form_keeps_unknown_entries_and_names_bad_lines() {
        let old = json!({"custom": 1, "description": "x"}).as_object().cloned().unwrap();
        let form = json!({"name": " Сайт ", "urls": "a = b=c\n\nlocal=x", "openInTerminal": true});
        let new = Value::Object(edited(old.clone(), &form).unwrap());
        assert_eq!(new, json!({"custom": 1, "name": "Сайт", "urls": {"a": "b=c", "local": "x"}, "developmentCommand": {"apps": ["terminal"], "urls": []}}));
        assert!(edited(old, &json!({"urls": "ok=1\nbroken"})).unwrap_err().contains("line 2"));
    }

    #[test]
    fn saving_ignores_the_folder_once() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().to_str().unwrap();
        std::fs::write(temp.path().join(".gitignore"), "target").unwrap();
        for _ in 0..2 {
            save(project, &Map::new()).unwrap();
        }
        let text = std::fs::read_to_string(temp.path().join(".gitignore")).unwrap();
        assert!(text.starts_with("target\n") && text.matches(".raycast").count() == 1, "{text}");
        std::fs::write(path(project), "[1]").unwrap();
        assert!(read(project).unwrap().data.is_err());
        std::fs::rename(path(project), temp.path().join(".raycast/project-manager.json")).unwrap();
        let old = read(project).unwrap();
        assert!(old.old);
        rename_old(&old, project).unwrap();
        assert!(!read(project).unwrap().old);
    }
}
