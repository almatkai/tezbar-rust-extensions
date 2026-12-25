//! Key Value: pairs from a JSON object, searchable from both sides, and loading them from a URL.
use crate::{files, kit::{self, array, heading, text, After, App, Fault, Page, Row, Setup, View, ROWS}};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{json, Value};
use std::{collections::HashMap, fmt, io::Write, path::{Path, PathBuf}};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

/// The name that the original gives the downloaded pairs. They come before the file in the settings.
const DOWNLOADED: &str = "raycast_key_value.json";
const LIMIT: usize = 16_000_000;

/// The members of a JSON object in the order of the file. A repeated key keeps its first place and
/// gets its last value.
#[derive(Debug, Default, PartialEq)]
struct Pairs(Vec<(String, Value)>);

impl Pairs {
    fn collect(all: impl Iterator<Item = (String, Value)>) -> Self {
        let (mut pairs, mut places) = (vec![], HashMap::new());
        for (key, value) in all {
            match places.get(&key) {
                Some(&place) => {
                    let pair: Option<&mut (String, Value)> = pairs.get_mut(place);
                    if let Some(pair) = pair {
                        pair.1 = value;
                    }
                }
                None => {
                    places.insert(key.clone(), pairs.len());
                    pairs.push((key, value));
                }
            }
        }
        Self(pairs)
    }

    fn write(&self) -> String {
        let lines: Vec<String> = self.0.iter().map(|(key, value)| format!("  {}: {value}", json!(key))).collect();
        if lines.is_empty() { "{}\n".into() } else { format!("{{\n{}\n}}\n", lines.join(",\n")) }
    }
}

impl<'de> Deserialize<'de> for Pairs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Pairs;

            fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                out.write_str("an object with keys and values")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs, A::Error> {
                let mut all = vec![];
                while let Some(pair) = map.next_entry()? {
                    all.push(pair);
                }
                Ok(Pairs::collect(all.into_iter()))
            }
        }
        deserializer.deserialize_map(Members)
    }
}

/// A value as it is shown and copied.
fn plain(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

fn parse(bytes: &[u8]) -> Option<Pairs> {
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).ok()
}

fn read(path: &Path) -> Result<Pairs, Fault> {
    let bytes = files::load(path, LIMIT as u64).map_err(|error| Fault::setup("File Not Read", error, None))?;
    parse(&bytes).ok_or_else(|| Fault::setup("Not a Key Value File", format!("{} has to hold one JSON object, such as {{\"key\": \"value\"}}.", path.display()), None))
}

/// One pair from each object that has both members. Empty values are left out, as in the original.
fn pick(list: &[Value], key: &str, value: &str) -> Pairs {
    let there = |v: &Value| !(v.is_null() || v == false || v == "" || v.as_f64() == Some(0.0));
    let fits = list.iter().filter(|item| there(&item[key]) && there(&item[value]));
    Pairs::collect(fits.map(|item| (plain(&item[key]), item[value].clone())))
}

fn replace(path: &Path, content: &str) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(content.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

struct KeyValue(Setup);

impl KeyValue {
    fn file(&self) -> Result<PathBuf, Fault> {
        let downloaded = files::downloads().map(|folder| folder.join(DOWNLOADED)).filter(|path| path.exists());
        downloaded.or_else(|| self.0.path("jsonFilePath")).ok_or_else(|| Fault::setup("Choose a File", "Choose a JSON file with keys and values in the settings.", None))
    }

    async fn download(&self, screen: &mut Value) -> Result<(), Fault> {
        let (url, key, value) = (self.0.text("jsonURLPath"), self.0.text("jsonKeyForKey"), self.0.text("jsonKeyForValue"));
        if url.is_empty() || key.is_empty() || value.is_empty() {
            return Err(Fault::setup("Enter the Address", "Enter the URL of the JSON file and the names of its key and value in the settings of this command.", None));
        }
        let reply = kit::read(|| Request::get(url).follow().allow_http().limit(LIMIT).timeout(30)).await?;
        let list = kit::judge(reply, "The server")?;
        let list = list.as_array().ok_or_else(|| Fault::setup("Not a List", "The address has to lead to a JSON list of objects.", None))?;
        let pairs = pick(list, key, value);
        if pairs.0.is_empty() {
            return Err(Fault::setup("Nothing Found", format!("No object in the list has both “{key}” and “{value}”. The saved pairs were not changed."), None));
        }
        let folder = files::downloads().ok_or("There is no Downloads folder on this computer")?;
        let (path, count) = (folder.join(DOWNLOADED), pairs.0.len());
        let target = path.clone();
        kit::blocking(move || replace(&target, &pairs.write())).await?.map_err(|_| format!("{} cannot be written to", path.display()))?;
        screen["path"] = json!(path.to_string_lossy());
        screen["count"] = json!(count);
        Ok(())
    }
}

impl App for KeyValue {
    fn home(&self, payload: &Value) -> Value {
        json!({"server": self.0.command == "index", "query": text(payload, "searchText")})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.0.command != "index" {
            return self.download(screen).await;
        }
        if screen["searching"] == true && screen["pairs"].is_array() {
            return Ok(());
        }
        let path = self.file()?;
        let pairs = kit::blocking(move || read(&path)).await??;
        screen["pairs"] = pairs.0.iter().map(|(key, value)| json!([key, plain(value)])).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if self.0.command != "index" {
            let count = screen["count"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or_default();
            let path = text(screen, "path");
            let ids = vec![view.action(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }, "reveal", path), kit::refresh(view)];
            let markdown = format!("# Pairs Loaded\n\n{} saved to {}. “Find Value by Key” shows them.", kit::plural(count, "pair"), ui::escape_markdown(path));
            return Page::new("Reload from URL", kit::detail(&markdown, vec![], ids));
        }
        let (query, pairs) = (text(screen, "query"), array(&screen["pairs"]));
        let again = kit::refresh(view);
        let mut children = vec![];
        for (side, title) in [(0, "Key -> Value"), (1, "Value -> Key")] {
            let fits: Vec<(usize, &Value)> = pairs.iter().enumerate().filter(|(_, pair)| kit::matches(query, &[pair[side].as_str().unwrap_or_default()])).collect();
            let rows: Vec<Value> = fits.iter().take(ROWS).map(|(place, pair)| {
                let (from, to) = (pair[side].as_str().unwrap_or_default(), pair[1 - side].as_str().unwrap_or_default());
                let ids = vec![kit::copy(view, if side == 0 { "Copy Value" } else { "Copy Key" }, to, "Copied to clipboard"), again.clone()];
                Row { id: &format!("{side}-{place}"), title: from, subtitle: to, actions: ids, ..Row::default() }.build()
            }).collect();
            if !rows.is_empty() {
                children.push(ui::section(&heading(title, rows.len(), fits.len()), rows));
            }
        }
        if children.is_empty() {
            let message = if pairs.is_empty() { "The file has no pairs yet." } else { "No key or value has these words." };
            children.push(ui::empty("List.EmptyView", "Nothing Found", message, &[again]));
        }
        Page::new("Find Value by Key", kit::list(children, kit::searchable(screen, json!({"searchBarPlaceholder": "Search keys and values"}))))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        files::reveal(ctx, Path::new(data.as_str().unwrap_or_default())).await?;
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&KeyValue(Setup::new(command, op, payload, state)), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_keep_the_order_of_the_file() {
        let pairs = parse("\u{feff}{\"б\": \"1\", \"a\": 2, \"б\": {\"x\": [1]}}".as_bytes()).unwrap();
        assert_eq!(pairs.0, [("б".to_owned(), json!({"x": [1]})), ("a".to_owned(), json!(2))]);
        assert_eq!(plain(&pairs.0[0].1), "{\"x\":[1]}");
        assert_eq!(parse(pairs.write().as_bytes()).unwrap(), pairs);
        assert_eq!(parse(Pairs::default().write().as_bytes()).unwrap(), Pairs::default());
        for bad in ["", "[]", "[{\"a\": 1}]", "{", "\"x\""] {
            assert!(parse(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn objects_become_pairs() {
        let list = [json!({"id": "1", "name": "Кот"}), json!({"id": 7, "name": "b"}), json!({"id": "", "name": "c"}), json!({"id": "2"}), json!(5), json!({"id": "1", "name": "Кит"})];
        assert_eq!(pick(&list, "id", "name").0, [("1".to_owned(), json!("Кит")), ("7".to_owned(), json!("b"))]);
        assert!(pick(&list, "none", "name").0.is_empty());
    }
}
