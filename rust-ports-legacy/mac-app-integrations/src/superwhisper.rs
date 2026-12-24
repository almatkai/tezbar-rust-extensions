use crate::*;
use chrono::{DateTime, Local};
use std::{collections::BTreeSet, fs, io::Read, path::Path, time::SystemTime};

pub const COMMANDS: &[&str] = &[
    "toggle-record",
    "search-history",
    "copy-last-history",
    "paste-last-history",
    "select-mode",
    "open-settings",
];
const BUNDLES: &[&str] = &[
    "com.superduper.superwhisper",
    "com.superduper.superwhisper-setapp",
];
const INSTALL_URL: &str = "https://superwhisper.com";
const PAGE_SIZE: usize = 50;

struct RecordingRef {
    path: PathBuf,
    modified: SystemTime,
}

fn directory(state: &Value, modes: bool) -> Result<PathBuf, String> {
    let (preference, child) = if modes {
        ("modeDir", "modes")
    } else {
        ("recordingDir", "recordings")
    };
    match pref(state, preference).trim() {
        "" => Ok(home()?.join("Documents/superwhisper").join(child)),
        path => absolute(path),
    }
}

fn read_object(path: &Path) -> Option<Value> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = vec![];
    fs::File::open(path)
        .ok()?
        .take(524_289)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 524_288 {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.is_object().then_some(value)
}

fn refs(dir: &Path) -> Result<Vec<RecordingRef>, String> {
    let entries =
        fs::read_dir(dir).map_err(|error| format!("Cannot read recording directory: {error}"))?;
    let mut files = vec![];
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.is_empty()
            || !name.bytes().all(|byte| byte.is_ascii_digit())
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        let path = entry.path().join("meta.json");
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_file() {
            files.push(RecordingRef {
                path,
                modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            });
        }
    }
    files.sort_by(|left, right| {
        right
            .modified
            .cmp(&left.modified)
            .then_with(|| right.path.cmp(&left.path))
    });
    Ok(files)
}

fn primary(meta: &Value) -> &str {
    let processed = text(meta, "llmResult").trim();
    if processed.is_empty() {
        text(meta, "rawResult").trim()
    } else {
        processed
    }
}

fn latest(state: &Value) -> Result<String, String> {
    let directory = directory(state, false)?;
    let meta = refs(&directory)?
        .iter()
        .find_map(|entry| read_object(&entry.path))
        .ok_or("No valid recordings found. Make a recording in Superwhisper first.")?;
    let raw = pref(state, "transcriptVariant") == "unprocessed";
    let transcript = text(&meta, if raw { "rawResult" } else { "llmResult" }).trim();
    if transcript.is_empty() {
        return Err(if raw { "The latest recording has no unprocessed transcript." }
            else { "The latest recording has no AI processed transcript. Select Unprocessed in preferences." }.into());
    }
    Ok(transcript.into())
}

fn detail(row: &mut Value, markdown: String) {
    row["children"] = json!([node(
        "List.Item.Detail",
        json!({"markdown":markdown}),
        vec![]
    )]);
}

fn preview(value: &str, limit: usize) -> String {
    let shortened: String = value.chars().take(limit).collect();
    if shortened.len() < value.len() {
        format!("{shortened}…")
    } else {
        shortened
    }
}

fn recordings(state: &Value, view: &mut View, offset: usize) -> Result<(Vec<Value>, bool), String> {
    let directory = directory(state, false)?;
    let refs = refs(&directory)?;
    let mut latest_text = None;
    let mut rows = vec![];
    let mut matching = 0;
    for entry in refs {
        let Some(meta) = read_object(&entry.path) else {
            continue;
        };
        latest_text.get_or_insert_with(|| primary(&meta).to_owned());
        let title = DateTime::<Local>::from(entry.modified)
            .format("%Y/%m/%d %H:%M:%S")
            .to_string();
        let raw = text(&meta, "rawResult").trim();
        let processed = text(&meta, "llmResult").trim();
        if !matches_query(text(state, "query"), &[&title, raw, processed]) {
            continue;
        }
        matching += 1;
        if matching <= offset {
            continue;
        }
        if rows.len() == PAGE_SIZE {
            return Ok((rows, true));
        }
        let folder = entry.path.parent().ok_or("Invalid recording path")?;
        let id = stable_id(folder);
        let mut actions = vec![];
        let result = primary(&meta);
        if !result.is_empty() {
            actions.push(view.action(&id, "Paste Result", "paste", result));
            actions.push(view.action(&id, "Copy Result", "copy", result));
        }
        if !processed.is_empty() && !raw.is_empty() {
            actions.push(view.action(&id, "Paste Raw Result", "paste-raw", raw));
            actions.push(view.action(&id, "Copy Raw Result", "copy-raw", raw));
        }
        if let Some(latest) = latest_text.as_deref().filter(|text| !text.is_empty()) {
            actions.push(view.action("latest", "Copy Last History", "copy", latest));
        }
        if let Some(path) = folder.to_str() {
            actions.push(view.action(&id, "Show in Finder", "reveal", path));
        }
        let mut row = item(
            &id,
            &title,
            &preview(result.lines().next().unwrap_or(""), 100),
            actions,
        );
        let raw = if raw.is_empty() {
            "No raw result available."
        } else {
            raw
        };
        let mut markdown = String::new();
        if !processed.is_empty() {
            markdown.push_str("### AI Processed\n\n");
            markdown.push_str(&plain_markdown(&preview(processed, 3500)));
            markdown.push('\n');
        }
        markdown.push_str("### Raw Result\n\n");
        markdown.push_str(&plain_markdown(&preview(raw, 3500)));
        detail(&mut row, markdown);
        rows.push(row);
    }
    Ok((rows, false))
}

fn modes(state: &Value, view: &mut View) -> Result<Vec<Value>, String> {
    let directory = directory(state, true)?;
    let mut files: Vec<_> = fs::read_dir(directory)
        .map_err(|error| format!("Cannot read mode directory: {error}"))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    let mut seen = BTreeSet::new();
    let mut rows = vec![];
    for path in files {
        let Some(mode) = read_object(&path) else {
            continue;
        };
        let key = text(&mode, "key").trim();
        if key.is_empty() || key.len() > 1024 || !seen.insert(key.to_owned()) {
            continue;
        }
        let name = mode["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or("Default");
        let language = text(&mode, "language");
        let description = text(&mode, "description");
        if !matches_query(text(state, "query"), &[name, key, description, language]) {
            continue;
        }
        let target = url_with_query("superwhisper://mode", &[("key", key)]);
        let id = stable_id(key);
        let action = view.action(&id, &format!("Select {name} Mode"), "mode", &target);
        let mut row = item(&id, name, language, vec![action]);
        let mut markdown = plain_markdown(&preview(description, 2000));
        if !markdown.is_empty() {
            markdown.push('\n');
        }
        for (label, key) in [
            ("Key", "key"),
            ("Language", "language"),
            ("Language Model ID", "languageModelID"),
            ("Voice Model ID", "voiceModelID"),
        ] {
            let value = text(&mode, key);
            if !value.is_empty() {
                markdown.push_str(&plain_markdown(&format!(
                    "{label}  {}",
                    preview(value, 350)
                )));
            }
        }
        for (label, key) in [
            ("Adjust Output Volume", "adjustOutputVolume"),
            ("Use System Audio", "useSystemAudio"),
            ("Diarize", "diarize"),
            ("Literal Punctuation", "literalPunctuation"),
            ("Context From Clipboard", "contextFromClipboard"),
            ("Translate To English", "translateToEnglish"),
            ("Realtime Output", "realtimeOutput"),
            (
                "Context From Active Application",
                "contextFromActiveApplication",
            ),
        ] {
            let value = if mode[key] == true { "Yes" } else { "No" };
            markdown.push_str(&format!("    {label}  {value}\n"));
        }
        detail(&mut row, markdown);
        rows.push(row);
    }
    Ok(rows)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let is_view = matches!(command, "select-mode" | "search-history");
    if !is_view {
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        if !installed(ctx, BUNDLES).await? {
            return Err("Superwhisper is not installed. Download it from superwhisper.com.".into());
        }
        return match command {
            "toggle-record" | "open-settings" => {
                let target = if command == "toggle-record" {
                    "superwhisper://record"
                } else {
                    "superwhisper://settings"
                };
                open(ctx, target).await?;
                Ok(sdk::no_view("Opened Superwhisper"))
            }
            "copy-last-history" => {
                copy(ctx, &latest(state)?).await?;
                Ok(sdk::no_view("Copied last transcript"))
            }
            "paste-last-history" => {
                let text = latest(state)?;
                visibility(ctx, false).await?;
                tokio::time::sleep(Duration::from_millis(150)).await;
                if paste(ctx, &text).await.is_ok() {
                    Ok(sdk::no_view("Pasted last transcript"))
                } else {
                    copy(ctx, &text).await?;
                    Ok(sdk::no_view("Copied last transcript after paste failed"))
                }
            }
            _ => Err("Unknown Superwhisper command".into()),
        };
    }
    let value = text(route, "value");
    let verb = text(route, "verb");
    match verb {
        "mode" => {
            open(ctx, value).await?;
            return Ok(sdk::no_view("Selected Superwhisper mode"));
        }
        "install" => {
            open(ctx, value).await?;
            return Ok(sdk::unchanged());
        }
        "copy" | "copy-raw" => {
            copy(ctx, value).await?;
            return Ok(sdk::no_view("Copied transcript"));
        }
        "paste" | "paste-raw" => {
            paste(ctx, value).await?;
            return Ok(sdk::no_view("Pasted transcript"));
        }
        "reveal" => {
            effect(ctx, "host.shell.reveal", json!({"path":value})).await?;
            return Ok(sdk::unchanged());
        }
        _ => {}
    }
    let modes_view = command == "select-mode";
    let offset = state["offset"].as_u64().unwrap_or(0) as usize;
    let offset = match (operation, verb) {
        (MORE, _) | (_, "next") if state["hasMore"] == true => offset.saturating_add(PAGE_SIZE),
        (_, "previous") => offset.saturating_sub(PAGE_SIZE),
        (SEARCH | REFRESH, _) => 0,
        _ => offset,
    };
    state["offset"] = json!(offset);
    if matches!(operation, RUN | REFRESH) {
        state["installed"] = json!(installed(ctx, BUNDLES).await?);
    }
    let available = state["installed"] == true;
    let mut view = View::default();
    let (mut rows, more) = if !available {
        let action = view.action(
            "install",
            "Open Superwhisper Website",
            "install",
            INSTALL_URL,
        );
        let mut row = empty(
            "Superwhisper is not installed",
            "Install Superwhisper to access modes and transcripts.",
        );
        row["props"]["actionIds"] = json!([action]);
        (vec![row], false)
    } else {
        let data = if modes_view {
            modes(state, &mut view).map(|rows| (rows, false))
        } else {
            recordings(state, &mut view, offset)
        };
        match data {
            Ok((rows, more)) if !rows.is_empty() => (rows, more),
            Ok(_) => (
                vec![empty(
                    "No matches",
                    "Check the search or the configured Superwhisper directory.",
                )],
                false,
            ),
            Err(error) => (
                vec![empty("Could not read Superwhisper data", &error)],
                false,
            ),
        }
    };
    state["hasMore"] = json!(more);
    if offset != 0 || more {
        let mut controls = vec![];
        if more {
            let route = view.action("next", "Next Recordings", "next", &offset.to_string());
            controls.push(item("next", "Next Recordings", "", vec![route]));
        }
        if offset != 0 {
            let route = view.action(
                "previous",
                "Previous Recordings",
                "previous",
                &offset.to_string(),
            );
            controls.push(item("previous", "Previous Recordings", "", vec![route]));
        }
        rows.push(section("Pages", controls));
    }
    let title = if modes_view {
        "Select Mode"
    } else {
        "Search History"
    };
    let mut root = list(
        if modes_view {
            "Search modes…"
        } else {
            "Search transcripts…"
        },
        state,
        rows,
    );
    root["props"]["isShowingDetail"] = json!(available);
    Ok(view.finish(title, root, state))
}
