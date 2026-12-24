use crate::{platform, text, ui};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

#[derive(Deserialize)]
struct KnownOption {
    key: String,
    group: String,
    description: String,
    #[serde(default, rename = "defaultValue")]
    default_value: String,
}

fn options() -> &'static [KnownOption] {
    static OPTIONS: OnceLock<Vec<KnownOption>> = OnceLock::new();
    OPTIONS.get_or_init(|| {
        serde_json::from_str(include_str!("../ghostty-options.json"))
            .expect("pinned option catalog")
    })
}

pub fn path() -> Result<PathBuf, String> {
    platform::expand_path("~/.config/ghostty/config")
}

fn read(path: &Path) -> Result<String, String> {
    match fs::read(path) {
        Ok(bytes) if bytes.len() <= 256 * 1024 => {
            String::from_utf8(bytes).map_err(|_| "Ghostty config is not UTF-8".into())
        }
        Ok(_) => Err("Ghostty config exceeds 256 KiB".into()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(format!("Cannot read Ghostty config: {err}")),
    }
}

fn entries(raw: &str) -> impl Iterator<Item = (usize, &str, &str)> {
    raw.lines().enumerate().filter_map(|(index, line)| {
        if line.trim_start().starts_with('#') {
            return None;
        }
        let (key, value) = line.split_once('=')?;
        let key = key.trim();
        (!key.is_empty()).then_some((index, key, value.trim()))
    })
}

pub fn fresh(state: &mut Value) -> Result<(), String> {
    state["raw"] = json!(read(&path()?)?);
    Ok(())
}

pub fn render(title: &str, state: &mut Value) -> Value {
    let raw = text(state, "raw");
    let all = state["all"] == true;
    let mut list = ui::List::new(state);
    let toggle = if all {
        "Show My Config"
    } else {
        "Show All Options"
    };
    let controls = || {
        vec![
            (toggle, json!({"kind":"toggle"})),
            ("Open Config in Editor", json!({"kind":"editor"})),
            ("Reload Config", json!({"kind":"refresh"})),
        ]
    };
    if text(state, "query").is_empty() {
        list.row(
            "Ghostty Config",
            if all { "All Options" } else { "My Config" },
            "",
            controls(),
        );
    }
    let current: Vec<_> = entries(raw).collect();
    let mut configured = HashSet::new();
    for (line, key, value) in &current {
        configured.insert(*key);
        let group = options()
            .iter()
            .find(|entry| entry.key == *key)
            .map_or("", |entry| &entry.group);
        list.row(
            key,
            value,
            group,
            vec![
                (
                    "Edit Value",
                    json!({"kind":"configForm","line":line,"key":key,"value":value}),
                ),
                ("Copy Value", json!({"kind":"copy","value":value})),
                (
                    "Copy Key = Value",
                    json!({"kind":"copy","value":format!("{key} = {value}")}),
                ),
                ("Open Config in Editor", json!({"kind":"editor"})),
            ],
        );
    }
    if all {
        for opt in options() {
            if !configured.contains(opt.key.as_str()) {
                list.row(
                    &opt.key,
                    &opt.default_value,
                    &format!("{} {}", opt.group, opt.description),
                    vec![
                        (
                            "Add to Config",
                            json!({"kind":"configForm","key":opt.key,"value":opt.default_value}),
                        ),
                        ("Open Config in Editor", json!({"kind":"editor"})),
                    ],
                );
            }
        }
    }
    list.finish(title, state, "No configured values", controls())
}

fn rewrite(raw: &str, key: &str, line: Option<usize>, value: &str) -> Result<String, String> {
    if raw.len() > 256 * 1024 || value.len() > 16 * 1024 || value.contains(['\r', '\n', '\0']) {
        return Err("Config values must be a single line of at most 16 KiB".into());
    }
    let separator = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let replacement = format!("{key} = {value}");
    let Some(index) = line else {
        if !options().iter().any(|option| option.key == key) {
            return Err("Unknown Ghostty option".into());
        }
        return Ok(format!(
            "{}{replacement}{separator}",
            if raw.is_empty() || raw.ends_with('\n') {
                raw.to_owned()
            } else {
                format!("{raw}{separator}")
            }
        ));
    };
    if !entries(raw).any(|(number, candidate, _)| number == index && candidate == key) {
        return Err("This Ghostty config entry changed".into());
    }
    let mut lines: Vec<_> = raw.split_inclusive('\n').map(str::to_owned).collect();
    let ending = if lines[index].ends_with("\r\n") {
        "\r\n"
    } else if lines[index].ends_with('\n') {
        "\n"
    } else {
        ""
    };
    lines[index] = format!("{replacement}{ending}");
    Ok(lines.concat())
}

pub fn save(
    path: &Path,
    snapshot: &str,
    key: &str,
    line: Option<usize>,
    value: &str,
) -> Result<(), String> {
    static WRITE: Mutex<()> = Mutex::new(());
    let _lock = WRITE
        .lock()
        .map_err(|_| "Ghostty config write lock is unavailable")?;
    let path = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            fs::canonicalize(path).map_err(|err| err.to_string())?
        }
        _ => path.to_owned(),
    };
    if read(&path)? != snapshot {
        return Err("Ghostty config changed outside Tezbar. Reload it before editing.".into());
    }
    let changed = rewrite(snapshot, key, line, value)?;
    let parent = path
        .parent()
        .ok_or("Cannot locate Ghostty config directory")?;
    fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|err| err.to_string())?;
    if let Ok(metadata) = fs::metadata(&path) {
        temp.as_file()
            .set_permissions(metadata.permissions())
            .map_err(|err| err.to_string())?;
    }
    temp.write_all(changed.as_bytes())
        .map_err(|err| err.to_string())?;
    temp.as_file().sync_all().map_err(|err| err.to_string())?;
    if read(&path)? != snapshot {
        return Err("Ghostty config changed outside Tezbar. Reload it before editing.".into());
    }
    temp.persist(&path)
        .map_err(|err| format!("Cannot save Ghostty config: {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_preserves_comments_repeated_keys_and_line_endings() {
        let fixture = "# Synthetic\r\nkeybind = a=b\r\nkeybind = c=d\r\n";
        let expected = "# Synthetic\r\nkeybind = a=b\r\nkeybind = c=x\r\n";
        assert_eq!(
            rewrite(fixture, "keybind", Some(2), "c=x"),
            Ok(expected.into())
        );
        assert!(rewrite(fixture, "keybind", Some(2), "c=x\ncommand = invalid").is_err());
        assert_eq!(
            rewrite("", "font-size", None, "12"),
            Ok("font-size = 12\n".into())
        );
    }

    #[test]
    fn save_rejects_stale_config_snapshots() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("fixture config");
        fs::write(&path, "font-size = 11\n").unwrap();
        assert!(save(&path, "font-size = 10\n", "font-size", Some(0), "12").is_err());
        save(&path, "font-size = 11\n", "font-size", Some(0), "12").unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "font-size = 12\n");
    }
}
