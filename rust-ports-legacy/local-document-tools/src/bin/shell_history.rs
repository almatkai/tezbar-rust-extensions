use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use wave11_local_document_tools::*;

const SHELLS: &[(&str, &str)] = &[
    ("all", "All Shells"),
    ("zsh", "Zsh"),
    ("bash", "Bash"),
    ("fish", "Fish"),
];
const PAGE: usize = 25;
const MAX_COMMAND: usize = 8192;
const MAX_READ: u64 = 512 * 1024;
const STORE: &str = "shell-history-options";

#[derive(Serialize, Deserialize)]
struct Entry {
    shell: String,
    command: String,
    timestamp: Option<i64>,
}

fn push(entries: &mut Vec<Entry>, shell: &str, command: String, timestamp: Option<i64>) {
    if command.len() <= MAX_COMMAND
        && !command.trim().is_empty()
        && !command
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
    {
        entries.push(Entry {
            shell: shell.into(),
            command,
            timestamp,
        });
    }
}

fn timestamp(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn zsh_prefix(line: &str) -> Option<(i64, &str)> {
    let (metadata, command) = line.strip_prefix(": ")?.split_once(';')?;
    let (seconds, duration) = metadata.split_once(':')?;
    timestamp(duration)?;
    Some((timestamp(seconds)?, command))
}

fn parse_zsh(text: &str, truncated: bool, display_time: bool) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut record = String::new();
    let mut time = None;
    // A truncated tail may begin in a continued command. Drop through the next boundary.
    let mut skip = truncated;
    let mut continuing = false;
    for line in text.lines() {
        let (line, prefix) = match zsh_prefix(line) {
            Some((seconds, command)) if !continuing || skip => {
                skip = false;
                (command, display_time.then_some(seconds))
            }
            _ => (line, None),
        };
        if !continuing {
            time = prefix;
        }
        continuing = line.ends_with('\\');
        if !skip {
            if continuing {
                record.push_str(line.strip_suffix('\\').unwrap());
                record.push('\n');
            } else {
                record.push_str(line);
                push(&mut out, "zsh", std::mem::take(&mut record), time);
            }
        } else if !continuing {
            skip = false;
        }
    }
    out
}

fn parse_bash(text: &str, truncated: bool) -> Vec<Entry> {
    let mut out = Vec::new();
    // Timestamp markers delimit literal multiline entries in Bash's lithist format.
    let has_timestamps = text
        .lines()
        .any(|line| line.strip_prefix('#').and_then(timestamp).is_some());
    let mut time = None;
    let mut record = String::new();
    let mut skip = truncated && has_timestamps;
    for line in text.lines() {
        if let Some(seconds) = line.strip_prefix('#').and_then(timestamp) {
            push(&mut out, "bash", std::mem::take(&mut record), time);
            skip = false;
            time = Some(seconds);
        } else if !skip && time.is_some() {
            if !record.is_empty() {
                record.push('\n');
            }
            record.push_str(line);
        } else if !skip {
            push(&mut out, "bash", line.into(), None);
        }
    }
    push(&mut out, "bash", record, time);
    out
}

fn fish_unescape(input: &str) -> String {
    let mut result = String::new();
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            result.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => result.push('\n'),
            Some('\\') => result.push('\\'),
            literal => {
                result.push('\\');
                result.extend(literal);
            }
        }
    }
    result
}

fn parse_fish(text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut command: Option<&str> = None;
    for line in text.lines() {
        if let Some(new_command) = line.strip_prefix("- cmd: ") {
            command = Some(new_command);
        } else if let Some(seconds) = line.strip_prefix("  when: ").and_then(timestamp) {
            if let Some(command) = command.take() {
                push(&mut entries, "fish", fish_unescape(command), Some(seconds));
            }
        }
    }
    entries
}

fn read_tail(mut file: File) -> Result<(Vec<u8>, bool), String> {
    let length = file.metadata().map_err(io_error)?.len();
    let start = length.saturating_sub(MAX_READ);
    file.seek(SeekFrom::Start(start)).map_err(io_error)?;
    let mut bytes = Vec::new();
    file.take(length - start)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if start > 0 {
        let next = bytes
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(bytes.len(), |i| i + 1);
        bytes.drain(..next);
    }
    // Avoid exposing incomplete text if the shell is still appending this record.
    if let Some(end) = bytes.iter().rposition(|&byte| byte == b'\n') {
        bytes.truncate(end + 1);
    } else {
        bytes.clear();
    }
    Ok((bytes, start > 0))
}

fn zsh_text(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            // zsh can store high bytes using its Meta byte followed by byte XOR 32.
            let bytes = error.into_bytes();
            let mut decoded = Vec::with_capacity(bytes.len());
            let mut iter = bytes.into_iter();
            while let Some(byte) = iter.next() {
                if byte == 0x83 {
                    decoded.extend(iter.next().map(|next| next ^ 32));
                } else {
                    decoded.push(byte);
                }
            }
            String::from_utf8_lossy(&decoded).into_owned()
        }
    }
}

fn absolute_env(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

fn history_paths() -> Result<Vec<(&'static str, PathBuf)>, String> {
    let home = absolute_env("HOME").ok_or("Home directory is unavailable.")?;
    let current_shell = absolute_env("SHELL");
    let histfile = absolute_env("HISTFILE");
    let fish = absolute_env("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    Ok(vec![
        ("zsh", home.join(".zsh_history")),
        ("bash", home.join(".bash_history")),
        ("fish", fish.join("fish/fish_history")),
    ]
    .into_iter()
    .map(|(shell, default)| {
        let exported = current_shell
            .as_ref()
            .and_then(|p| p.file_name())
            .filter(|name| *name == shell)
            .and(histfile.as_ref());
        (shell, exported.cloned().unwrap_or(default))
    })
    .collect())
}

fn load(settings: &Value) -> Result<(Vec<Entry>, Vec<String>), String> {
    let mut all = Vec::new();
    let mut unavailable = Vec::new();
    let limit = settings["maxLines"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or(500_usize)
        .clamp(1, 5000);
    for (shell, path) in history_paths()? {
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            _ => {}
        }
        let (bytes, truncated) = match open_regular(&path).and_then(read_tail) {
            Ok(result) => result,
            Err(_) => {
                unavailable.push(shell.to_owned());
                continue;
            }
        };
        let mut entries = match shell {
            "zsh" => parse_zsh(
                &zsh_text(bytes),
                truncated,
                settings["historyTimestamp"] != false,
            ),
            "bash" => parse_bash(&String::from_utf8_lossy(&bytes), truncated),
            _ => parse_fish(&String::from_utf8_lossy(&bytes)),
        };
        entries.reverse();
        entries.truncate(limit);
        if settings["removeDuplicates"] != false {
            let mut seen = HashSet::new();
            entries.retain(|entry| seen.insert(entry.command.clone()));
        }
        if settings["displayOrder"] == "oldest-first" {
            entries.reverse();
        }
        all.extend(entries);
    }
    Ok((all, unavailable))
}

fn shell_valid(value: &str) -> bool {
    SHELLS.iter().any(|(shell, _)| *shell == value)
}

fn markdown(command: &str) -> String {
    let longest = command.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}text\n{command}\n{fence}")
}

fn date(epoch: i64) -> Option<String> {
    let mut parts = std::mem::MaybeUninit::<libc::tm>::uninit();
    if unsafe { libc::gmtime_r(&epoch, parts.as_mut_ptr()) }.is_null() {
        return None;
    }
    let tm = unsafe { parts.assume_init() };
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        i64::from(tm.tm_year) + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    ))
}

fn render(state: &mut Value) -> CoreResult {
    let entries = state["entries"]
        .as_array()
        .ok_or("Shell history is unavailable.")?;
    let query = state["query"].as_str().unwrap_or("").to_lowercase();
    let shell = state["shell"].as_str().unwrap_or("all");
    let page = state["page"].as_u64().unwrap_or(0) as usize;
    let generation = state["generation"].as_u64().unwrap_or(0);
    let offset = page.saturating_mul(PAGE);
    let mut matches = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            (shell == "all" || entry["shell"] == shell)
                && entry["command"]
                    .as_str()
                    .is_some_and(|text| text.to_lowercase().contains(&query))
        })
        .skip(offset)
        .peekable();
    let mut rows = Vec::new();
    let mut actions = Vec::new();
    let mut visible = Vec::new();
    for (index, entry) in matches.by_ref().take(PAGE) {
        let entry: Entry = serde_json::from_value(entry.clone()).map_err(|e| e.to_string())?;
        let id = format!("copy:{generation}:{index}");
        let title: String = entry
            .command
            .replace(['\n', '\t'], " ")
            .chars()
            .take(240)
            .collect();
        let subtitle = match entry.timestamp.and_then(date) {
            Some(date) => format!("{} · {date}", entry.shell),
            None => entry.shell.clone(),
        };
        let mut item = row(
            &format!("history-{index}"),
            &title,
            &subtitle,
            &[&id, "reload", "options"],
        );
        item["props"]["icon"] = json!(format!("resources/{}.png", entry.shell));
        item["children"] = json!([node(
            "List.Item.Detail",
            json!({"markdown":markdown(&entry.command)}),
            vec![]
        )]);
        actions.push(action(&id, "Copy Command", "action"));
        rows.push(item);
        visible.push(index);
    }
    let has_next = matches.peek().is_some();
    if visible.is_empty() {
        rows.push(node(
            "List.EmptyView",
            json!({"title":"No matching commands",
            "description":"Try another search or choose All Shells."}),
            vec![],
        ));
    }
    for (show, id, title) in [
        (page > 0, "previous", "Previous Page"),
        (has_next, "next", "Next Page"),
    ] {
        if show {
            rows.push(row(id, title, "", &[id]));
            actions.push(action(id, title, "action"));
        }
    }
    let unavailable = state["unavailable"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let label = if unavailable.is_empty() {
        ""
    } else {
        &format!("Could not read {unavailable} history")
    };
    rows.push(row(
        "controls",
        "History Options",
        label,
        &["options", "reload"],
    ));
    actions.extend([
        action("options", "History Options", "action"),
        action("reload", "Reload History", "action"),
    ]);
    let accessory = node(
        "List.Dropdown",
        json!({"tooltip":"Shell","value":shell,"actionId":"shell"}),
        SHELLS
            .iter()
            .map(|(value, title)| {
                node(
                    "List.Dropdown.Item",
                    json!({"value":value,"title":title}),
                    vec![],
                )
            })
            .collect(),
    );
    state["next"] = json!(has_next);
    state["visible"] = json!(visible);
    state["screen"] = json!("list");
    Ok(sdk::view(
        "Search Shell History",
        node(
            "List",
            json!({"filtering":false,
        "__hasServerSearch":true, "searchBarPlaceholder":"Search shell history",
        "isShowingDetail":true,"searchBarAccessory":accessory}),
            rows,
        ),
        actions,
    ))
}

fn options(settings: &Value) -> Value {
    let fields = vec![
        dropdown(
            "maxLines",
            "Recent Commands per Shell",
            settings["maxLines"].as_str().unwrap_or("500"),
            &[
                ("100", "100"),
                ("300", "300"),
                ("500", "500"),
                ("1000", "1000"),
                ("3000", "3000"),
                ("5000", "5000"),
            ],
        ),
        dropdown(
            "displayOrder",
            "Display Order",
            settings["displayOrder"].as_str().unwrap_or("newest-first"),
            &[
                ("newest-first", "Newest First"),
                ("oldest-first", "Oldest First"),
            ],
        ),
        node(
            "Form.Checkbox",
            json!({"id":"removeDuplicates","label":"Remove duplicates","defaultValue":settings["removeDuplicates"] != false}),
            vec![],
        ),
        node(
            "Form.Checkbox",
            json!({"id":"historyTimestamp","label":"Show Zsh timestamps","defaultValue":settings["historyTimestamp"] != false}),
            vec![],
        ),
        node(
            "Form.Checkbox",
            json!({"id":"rememberShellTag","label":"Remember shell filter","defaultValue":settings["rememberShellTag"] != false}),
            vec![],
        ),
    ];
    sdk::view(
        "History Options",
        node("Form", json!({}), fields),
        vec![
            action("save", "Save History Options", "submit-form"),
            action("back", "Back to History", "action"),
        ],
    )
}

fn refresh(state: &mut Value) -> CoreResult {
    let (entries, unavailable) = load(&state["settings"])?;
    state["entries"] = json!(entries);
    state["unavailable"] = json!(unavailable);
    state["generation"] = json!(state["generation"].as_u64().unwrap_or(0) + 1);
    state["page"] = json!(0);
    render(state)
}

struct ShellHistory;

impl Extension for ShellHistory {
    fn id(&self) -> &'static str {
        "com.tezbar.native.shell-history"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:run-command" => {
                    let saved = sdk::read_store(ctx, STORE).await?;
                    let settings = saved["settings"]
                        .as_object()
                        .map(|_| saved["settings"].clone())
                        .unwrap_or_else(|| payload["preferences"].clone());
                    let shell = saved["shell"]
                        .as_str()
                        .filter(|shell| shell_valid(shell) && settings["rememberShellTag"] != false)
                        .unwrap_or("all");
                    *state = json!({"settings":settings,"shell":shell,"query":"","page":0});
                    refresh(state)
                }
                "extension:search-text-changed" if state["screen"] == "list" => {
                    let query = payload["searchText"]
                        .as_str()
                        .filter(|query| query.len() <= 1024)
                        .ok_or("Invalid search query.")?;
                    state["query"] = json!(query);
                    state["page"] = json!(0);
                    render(state)
                }
                "extension:invoke-action" => {
                    let id = payload["actionId"]
                        .as_str()
                        .ok_or("Missing history action.")?;
                    let screen = state["screen"].as_str().unwrap_or("");
                    let form = &payload["formValues"];
                    match (screen, id) {
                        ("list", "reload") => refresh(state),
                        ("list", "options") => {
                            state["screen"] = json!("options");
                            Ok(options(&state["settings"]))
                        }
                        ("options", "back") => render(state),
                        ("options", "save") => {
                            let lines = form["maxLines"]
                                .as_str()
                                .filter(|s| {
                                    ["100", "300", "500", "1000", "3000", "5000"].contains(s)
                                })
                                .ok_or("Invalid history limit.")?;
                            let order = form["displayOrder"]
                                .as_str()
                                .filter(|s| ["newest-first", "oldest-first"].contains(s))
                                .ok_or("Invalid display order.")?;
                            let settings = json!({"maxLines":lines,"displayOrder":order,"removeDuplicates":form["removeDuplicates"] != false,
                                "historyTimestamp":form["historyTimestamp"] != false,"rememberShellTag":form["rememberShellTag"] != false});
                            let saved = settings.clone();
                            sdk::update_store(ctx, STORE, move |store| {
                                if saved["rememberShellTag"] == false {
                                    store["shell"] = json!("all");
                                }
                                store["settings"] = saved;
                                Ok(())
                            })
                            .await?;
                            state["settings"] = settings;
                            refresh(state)
                        }
                        ("list", "shell") => {
                            let shell = form["value"]
                                .as_str()
                                .filter(|shell| shell_valid(shell))
                                .ok_or("Invalid shell filter.")?;
                            if state["settings"]["rememberShellTag"] != false {
                                let value = shell.to_owned();
                                sdk::update_store(ctx, STORE, move |store| {
                                    store["shell"] = json!(value);
                                    Ok(())
                                })
                                .await?;
                            }
                            state["shell"] = json!(shell);
                            state["page"] = json!(0);
                            render(state)
                        }
                        ("list", "next") if state["next"] == true => {
                            state["page"] = json!(state["page"].as_u64().unwrap_or(0) + 1);
                            render(state)
                        }
                        ("list", "previous") if state["page"].as_u64().unwrap_or(0) > 0 => {
                            state["page"] = json!(state["page"].as_u64().unwrap() - 1);
                            render(state)
                        }
                        ("list", id) if id.starts_with("copy:") => {
                            let (generation, index) =
                                id[5..].split_once(':').ok_or("History action expired.")?;
                            let index = index
                                .parse::<usize>()
                                .map_err(|_| "History action expired.")?;
                            if state["generation"].as_u64() != generation.parse().ok()
                                || !state["visible"].as_array().is_some_and(|rows| {
                                    rows.iter().any(|row| row.as_u64() == Some(index as u64))
                                })
                            {
                                return Err("History action expired.".into());
                            }
                            let command = state["entries"][index]["command"]
                                .as_str()
                                .ok_or("History action expired.")?;
                            if sdk::copy(ctx, command).await?["ok"] != true {
                                return Err("Tezbar could not copy the command.".into());
                            }
                            let mut view = render(state)?;
                            view["effects"] = json!([{"kind":"hud","title":"Command Copied"}]);
                            Ok(view)
                        }
                        _ => Err("History action expired.".into()),
                    }
                }
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(ShellHistory).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zsh_keeps_both_formats_and_decodes_continuations() {
        let entries = parse_zsh(": 1700000000:2;one\\\ntwo\nplain\n", false, true);
        assert_eq!(entries[0].command, "one\ntwo");
        assert_eq!(entries[0].timestamp, Some(1700000000));
        assert_eq!(entries[1].command, "plain");
        assert_eq!(entries[1].timestamp, None);
    }

    #[test]
    fn bash_and_fish_multiline_and_literal_backslashes() {
        let bash = parse_bash("#1700000000\necho one\necho two\n", false);
        let fish = parse_fish("- cmd: echo one\\necho two\\\\thing\n  when: 1700000001\n");
        assert_eq!(bash[0].command, "echo one\necho two");
        assert_eq!(fish[0].command, "echo one\necho two\\thing");
    }

    #[test]
    fn reads_bounded_complete_tail_and_escapes_code_fences() {
        let mut file = tempfile::tempfile().unwrap();
        use std::io::Write;
        file.write_all(&vec![b'a'; MAX_READ as usize]).unwrap();
        file.write_all(b"\nshow me\nunfinished").unwrap();
        let (bytes, truncated) = read_tail(file).unwrap();
        assert!(truncated);
        assert_eq!(bytes, b"show me\n");
        assert!(markdown("```\n<img>").starts_with("````text\n"));
    }
}
