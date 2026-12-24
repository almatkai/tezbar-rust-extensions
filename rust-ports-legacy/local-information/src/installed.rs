use crate::{copy, effect, list, route, row, text, View, ACTION, REFRESH, RUN, SEARCH};
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    io::{ErrorKind, Read},
    path::Path,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const TITLE: &str = "Installed Extensions";

pub struct Adapter;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    link: String,
    #[serde(default)]
    command_count: Option<u32>,
    #[serde(default)]
    updated_at: Option<i64>,
}

// Beta.24 sends <profile>/external-extensions/<id> as dataDir.
fn inventory(data_dir: &Path) -> Result<Vec<Entry>, String> {
    const MAX_BYTES: u64 = 32 * 1024 * 1024;
    let profile = data_dir
        .parent()
        .filter(|path| path.ends_with("external-extensions"))
        .and_then(Path::parent)
        .filter(|_| {
            data_dir.is_absolute()
                && data_dir
                    .file_name()
                    .is_some_and(|name| name == "com.tezbar.native.installed-extensions")
                && !data_dir
                    .components()
                    .any(|component| component == std::path::Component::ParentDir)
        })
        .ok_or("Expected the extension data path from Tezbar beta.24")?;

    // The host selects the profile root. Descendants must be ordinary,
    // and only the fixed installed metadata file is opened for reading.
    let profile = Dir::open_ambient_dir(profile, cap_std::ambient_authority())
        .map_err(crate::safe_fs::err)?;
    let extensions = match profile.open_dir_nofollow("extensions") {
        Ok(dir) => dir,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.to_string()),
    };
    crate::safe_fs::ordinary(&extensions.dir_metadata().map_err(crate::safe_fs::err)?)?;
    let metadata = match extensions.symlink_metadata("installed.json") {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.to_string()),
    };
    check_index(&metadata)?;
    let file = extensions
        .open_with("installed.json", &crate::safe_fs::options(false, false))
        .map_err(crate::safe_fs::err)?;
    check_index(&file.metadata().map_err(crate::safe_fs::err)?)?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(crate::safe_fs::err)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Installed extension index exceeds 32 MiB".into());
    }
    let index: Value =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid Tezbar installed extension index")?;
    let records = index["installed"]
        .as_array()
        .ok_or("Invalid Tezbar installed extension index")?;
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for record in records {
        let id = text(record, "id");
        let name = text(record, "name");
        let title = if name.trim().is_empty() {
            text(record, "title")
        } else {
            name
        };
        if !valid_text(id) || !seen.insert(id.to_ascii_lowercase()) {
            continue;
        }
        let native_author = text(&record["nativeV2"], "author");
        let author = if valid_text(native_author) {
            native_author
        } else {
            text(record, "author")
        };
        let owner = text(record, "owner");
        let link = id
            .strip_prefix("raycast.")
            .zip(valid_text(owner).then_some(owner))
            .map(|(slug, owner)| format!("https://www.raycast.com/{owner}/{slug}"))
            .filter(|link| raycast_link(link).is_some())
            .unwrap_or_default();
        entries.push(Entry {
            id: id.into(),
            title: if valid_text(title) { title } else { id }.into(),
            author: if valid_text(author) { author } else { "" }.into(),
            link,
            command_count: record["commands"]
                .as_array()
                .map(|commands| commands.len() as u32),
            updated_at: record["updatedAt"]
                .as_i64()
                .or_else(|| record["installedAt"].as_i64()),
        });
    }
    Ok(entries)
}

fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

fn check_index(metadata: &cap_std::fs::Metadata) -> Result<(), String> {
    crate::safe_fs::ordinary(metadata)?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err("Installed extension index must be an ordinary, unaliased file".into());
    }
    Ok(())
}

fn refresh(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    match inventory(&ctx.paths.data_dir) {
        Ok(entries) => {
            state["inventory"] = json!(entries);
            state["status"] = Value::Null;
        }
        Err(_) => {
            state["inventory"] = json!([]);
            state["status"] = json!("Could not read the Tezbar installed extension index");
        }
    }
    render(state)
}

fn format_item(format: &str, entry: &Entry) -> String {
    // Substitute the original template only. Metadata can itself contain braces.
    let mut result = String::new();
    let mut rest = format;
    while let Some(start) = rest.find('{') {
        result.push_str(&rest[..start]);
        rest = &rest[start..];
        if let Some((slot, value)) = [
            ("{title}", &entry.title),
            ("{link}", &entry.link),
            ("{author}", &entry.author),
        ]
        .into_iter()
        .find(|(slot, _)| rest.starts_with(slot))
        {
            result.push_str(value);
            rest = &rest[slot.len()..];
        } else {
            result.push('{');
            rest = &rest[1..];
        }
    }
    result.push_str(rest);
    result
}

fn render(state: &mut Value) -> CoreResult {
    let mut entries: Vec<Entry> =
        serde_json::from_value(state["inventory"].clone()).map_err(|e| e.to_string())?;
    let prefs = &state["preferences"];
    let query = text(state, "query").to_owned();
    let lower = query.to_lowercase();
    let updated = prefs["sortBy"] == "updated";
    entries.sort_by_cached_key(|entry| {
        (
            std::cmp::Reverse(if updated { entry.updated_at } else { None }),
            entry.title.to_lowercase(),
        )
    });
    let format = match text(prefs, "format") {
        "" => "{title} ({link})",
        format => format,
    };
    let separator = if prefs["separator"] == "comma" {
        ", "
    } else {
        "\n"
    };
    let prepend = prefs["prepend"]
        .as_str()
        .unwrap_or("{count} installed extensions");
    let mut view = View::default();
    let all = view.action("Copy Extension List", "copy-all", Value::Null);
    let settings = view.action("Open Tezbar Extensions Settings", "settings", Value::Null);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut formatted = Vec::new();
    let mut rows = Vec::new();
    for entry in &entries {
        let item = if entry.link.is_empty() && format == "{title} ({link})" {
            entry.title.clone()
        } else {
            format_item(format, entry)
        };
        formatted.push(item.clone());
        if !entry.title.to_lowercase().contains(&lower)
            && !entry.author.to_lowercase().contains(&lower)
        {
            continue;
        }
        let copy = view.action("Copy Item", "copy", json!(item));
        let mut actions = vec![copy, all.clone(), settings.clone(), refresh.clone()];
        if let Some(link) = raycast_link(&entry.link) {
            actions.push(view.action("Open Store Page", "open", json!(link)));
        }
        let commands = entry
            .command_count
            .map_or_else(String::new, |count| format!("{count} commands"));
        let subtitle = [entry.author.as_str(), &commands]
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let mut item = row(&entry.id, &entry.title, &subtitle, actions);
        if let Some(date) = entry.updated_at {
            // Beta.24's renderer accepts string timestamps and assumes small values are seconds.
            let timestamp = if date.unsigned_abs() < 100_000_000_000 {
                format!("{:.3}", date as f64 / 1000.0)
            } else {
                date.to_string()
            };
            item["props"]["accessories"] = json!([{"date":timestamp}]);
        }
        rows.push(item);
    }
    if rows.is_empty() {
        let status = state["status"].as_str().unwrap_or(if entries.is_empty() {
            "No installed extensions in this Tezbar profile"
        } else {
            "No matching extensions"
        });
        rows.push(row("status", status, "", vec![refresh, settings]));
    }
    let mut output = prepend.replace("{count}", &entries.len().to_string());
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str(&formatted.join(separator));
    if output.len() > 2 * 1024 * 1024 {
        return Err("Formatted clipboard output exceeds 2 MiB".into());
    }
    state["output"] = json!(output);
    Ok(view.finish(
        state,
        TITLE,
        list(&query, "Filter extensions by name or author", rows),
    ))
}

fn raycast_link(value: &str) -> Option<&str> {
    let (author, slug) = value
        .strip_prefix("https://www.raycast.com/")?
        .split_once('/')?;
    [author, slug]
        .into_iter()
        .all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        .then_some(value)
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.installed-extensions"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        op: &'a str,
        request: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match op {
                RUN => {
                    let prefs = &request["preferences"];
                    if ["format", "prepend"]
                        .iter()
                        .any(|key| text(prefs, key).len() > 512)
                    {
                        return Err("Format preferences must be at most 512 bytes each".into());
                    }
                    *state = json!({"preferences":prefs,"query":""});
                    refresh(ctx, state)
                }
                SEARCH if state["inventory"].is_array() => {
                    let query = text(request, "searchText");
                    if query.len() > 512 {
                        return Err("Search text is too long".into());
                    }
                    state["query"] = json!(query);
                    render(state)
                }
                REFRESH => refresh(ctx, state),
                ACTION => {
                    let action = route(state, request)?;
                    match text(action, "operation") {
                        "refresh" => refresh(ctx, state),
                        "copy" => copy(ctx, &action["data"]).await,
                        "copy-all" => copy(ctx, &state["output"]).await,
                        "open" => {
                            effect(ctx, "host.shell.open", json!({"target":action["data"]})).await
                        }
                        "settings" => {
                            effect(
                                ctx,
                                "host.settings.open",
                                json!({"section":"settings-extensions"}),
                            )
                            .await
                        }
                        _ => Err("Unknown inventory action".into()),
                    }
                }
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}
