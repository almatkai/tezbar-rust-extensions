use crate::{platform, text, ui, ACTION, REFRESH, RUN, SEARCH};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const SESSION_TAGS: &str = "session-tags";

const PROFILES: &str = r#"function run(argv) {
    ObjC.import("Foundation");
    const prefs = $.NSDictionary.dictionaryWithContentsOfFile(argv[0]);
    if (prefs.isNil()) return "[]";
    const profiles = prefs.objectForKey("New Bookmarks");
    if (profiles.isNil()) return "[]";
    const result = [];
    for (let i = 0; i < profiles.count; i++) {
        const profile = profiles.objectAtIndex(i);
        const Name = ObjC.unwrap(profile.objectForKey("Name"));
        const Guid = ObjC.unwrap(profile.objectForKey("Guid"));
        if (typeof Name === "string" && typeof Guid === "string") result.push({Name, Guid});
    }
    return JSON.stringify(result);
}"#;

const PROFILE: &str = r#"on run argv
set modeName to item 1 of argv
set profileName to item 2 of argv
if (modeName is "split-h" or modeName is "split-v") and application "iTerm" is not running then error "iTerm is not running"
tell application "iTerm"
if modeName is "window" or modeName is "tab" then
    launch
    if modeName is "window" or (count of windows) is 0 then
        if profileName is "" then
            create window with default profile
        else
            create window with profile profileName
        end if
    else
        tell current window
            if profileName is "" then
                create tab with default profile
            else
                create tab with profile profileName
            end if
        end tell
    end if
else
    if (count of windows) is 0 then error "No iTerm window is open"
    tell current session of current window
        if modeName is "split-v" then
            if profileName is "" then
                split vertically with default profile
            else
                split vertically with profile profileName
            end if
        else
            if profileName is "" then
                split horizontally with default profile
            else
                split horizontally with profile profileName
            end if
        end if
    end tell
end if
activate
end tell
end run"#;

const MOVE: &str = r#"on run argv
set destination to item 1 of argv
if application "iTerm" is not running then error "iTerm is not running"
tell application "iTerm" to activate
tell application "System Events" to tell process "iTerm2"
set destinationMenu to menu 1 of menu item "Move Session to Window" of menu 1 of menu bar item "Session" of menu bar 1
if destination is "new" then
    click menu item "New Window" of destinationMenu
else
    click menu item (destination as integer) of destinationMenu
end if
end tell
end run"#;

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
struct Session {
    name: String,
    id: String,
    window: String,
    tab: String,
}

fn sessions(hierarchy: &str) -> Vec<Session> {
    let (mut window, mut tab) = ("", "");
    let mut result = Vec::new();
    for line in hierarchy.lines().map(str::trim) {
        if let Some(id) = line.strip_prefix("Window id=") {
            window = id.split_whitespace().next().unwrap_or_default();
            tab = "";
        } else if let Some(id) = line.strip_prefix("Tab id=") {
            tab = id.split_whitespace().next().unwrap_or_default();
        } else if let Some((name, id)) = line
            .strip_prefix("Session \"")
            .and_then(|line| line.rsplit_once("\" id="))
        {
            let id = id.split_whitespace().next().unwrap_or_default();
            if !id.is_empty() && !tab.is_empty() && !window.is_empty() {
                result.push(Session {
                    name: name.into(),
                    id: id.into(),
                    window: window.into(),
                    tab: tab.into(),
                });
            }
        }
    }
    result
}

fn focused(reply: &str) -> Option<&str> {
    reply.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Active session is: Session \"")?
            .rsplit_once("\" id=")?
            .1
            .split_whitespace()
            .next()
    })
}

fn windows(sessions: &[Session]) -> Vec<(&str, usize)> {
    let mut result = Vec::new();
    for session in sessions {
        if let Some((_, count)) = result.iter_mut().find(|(id, _)| *id == session.window) {
            *count += 1;
        } else {
            result.push((session.window.as_str(), 1));
        }
    }
    result
}

async fn it2api(ctx: &ExtensionContext, args: &[&str]) -> Result<String, String> {
    let app = platform::app(ctx, "iTerm", &["com.googlecode.iterm2"]).await?;
    let cli = app.join("Contents/Resources/utilities/it2api");
    if !cli.is_file() {
        return Err("This iTerm2 build does not include the it2api utility".into());
    }
    let path = python_paths()?;
    platform::execute_with_path(&cli, args, 12, "iTerm2 it2api", &path).await
        .map_err(|err| format!("{err}. Enable Python API in iTerm2 Settings → General → Magic and make the iterm2 Python package available."))
}

fn python_paths() -> Result<std::ffi::OsString, String> {
    let mut paths = Vec::new();
    if let Some(home) = dirs::home_dir() {
        paths.push(home.join(".local/share/mise/shims"));
    }
    paths.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    if let Some(inherited) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&inherited));
    }
    std::env::join_paths(paths).map_err(|error| error.to_string())
}

async fn open_custom(mode: &str, path: &Path, editing: bool) -> Result<(), String> {
    if mode.starts_with("split-") {
        platform::apple(
            r#"if application "iTerm" is not running then error "iTerm is not running""#,
            &[],
        )
        .await?;
    } else {
        platform::apple(r#"tell application "iTerm" to launch"#, &[]).await?;
    }
    let python_path = python_paths()?;
    platform::execute_with_path(
        "/usr/bin/env",
        ["python3", "-c", include_str!("iterm_open.py"), mode, platform::path_text(path)?, if editing {"editor"} else {"directory"}],
        16, "iTerm2 Python API", &python_path,
    ).await.map_err(|err| format!("{err}. Install the iterm2 Python package and enable Python API in iTerm2 Settings → General → Magic."))?;
    Ok(())
}

pub async fn open_directory(
    _ctx: &ExtensionContext,
    mode: &str,
    path: &Path,
) -> Result<(), String> {
    if !path.is_dir() {
        return Err("The requested iTerm working directory no longer exists".into());
    }
    open_custom(mode, path, false).await
}

async fn edit(ctx: &ExtensionContext, mode: &str) -> Result<(), String> {
    let files = platform::selection(ctx, false).await?;
    let files: Vec<_> = files.iter().filter(|path| path.is_file()).collect();
    if files.is_empty() {
        return Err("Select one or more files in Finder".into());
    }
    let request = tempfile::Builder::new()
        .prefix("tezbar-iterm-edit-")
        .tempdir()
        .map_err(|err| err.to_string())?;
    let file_data = serde_json::to_vec(&files).map_err(|err| err.to_string())?;
    fs::write(request.path().join("files.json"), file_data).map_err(|err| err.to_string())?;
    fs::write(
        request.path().join("edit.py"),
        include_str!("iterm_edit.py"),
    )
    .map_err(|err| err.to_string())?;
    open_custom(mode, request.path(), true).await?;
    // The editor process owns cleanup once iTerm has accepted the new session.
    let _ = request.keep();
    Ok(())
}

async fn projects(prefs: &Value) -> Result<Vec<Value>, String> {
    let pref = text(prefs, "projectsDirectory").trim();
    let root = platform::expand_path(if pref.is_empty() { "~/Projects" } else { pref })?;
    let entries =
        fs::read_dir(&root).map_err(|err| format!("Cannot read {}: {err}", root.display()))?;
    let mut dirs: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (!name.starts_with('.') && entry.file_type().ok()?.is_dir())
                .then_some((name, entry.path()))
        })
        .collect();
    dirs.sort_by_cached_key(|(name, _)| name.to_lowercase());
    let mut result = Vec::new();
    for (name, path) in dirs.into_iter().take(500) {
        result.push(json!({"name":name,"path":path}));
    }
    Ok(result)
}

async fn load(ctx: &ExtensionContext, command: &str, state: &mut Value) -> Result<(), String> {
    let data = match command {
        "open-iterm-profile" => {
            let path = platform::expand_path("~/Library/Preferences/com.googlecode.iterm2.plist")?;
            let result = platform::jxa(PROFILES, &[platform::path_text(&path)?]).await?;
            serde_json::from_str(&result).map_err(|_| "iTerm returned invalid profile data")?
        }
        "switch-tab" | "move-session" => {
            let result = it2api(ctx, &["show-hierarchy"]).await?;
            state["tags"] = sdk::read_store(ctx, SESSION_TAGS).await?;
            json!(sessions(&result))
        }
        "switch-color-preset" => {
            let result = it2api(ctx, &["list-color-presets"]).await?;
            let focus = it2api(ctx, &["show-focus"]).await?;
            let profile = if let Some(id) = focused(&focus) {
                it2api(ctx, &["get-profile-property", id, "name"]).await?
            } else {
                "Default".into()
            };
            state["profile"] = json!(profile.trim());
            json!(result
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>())
        }
        "search-projects" => json!(projects(&state["preferences"]).await?),
        _ => return Err("Unknown iTerm list".into()),
    };
    state["data"] = data;
    Ok(())
}

fn open_actions(name: &str, kind: &str) -> Vec<(&'static str, Value)> {
    [
        ("Open in New Tab", "tab"),
        ("Open in New Window", "window"),
        ("Open in Horizontal Split", "split-h"),
        ("Open in Vertical Split", "split-v"),
    ]
    .into_iter()
    .map(|(title, mode)| (title, json!({"kind":kind,"value":name,"mode":mode})))
    .collect()
}

fn render(command: &str, title: &str, state: &mut Value) -> Value {
    let mut list = ui::List::new(state);
    let entries = state["data"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    match command {
        "open-iterm-profile" => {
            for entry in entries {
                let name = text(entry, "Name");
                if !name.is_empty() && !text(entry, "Guid").is_empty() {
                    list.row(name, "", "", open_actions(name, "profile"));
                }
            }
        }
        "switch-tab" => {
            let sessions: Vec<Session> =
                serde_json::from_value(state["data"].clone()).unwrap_or_default();
            let windows = windows(&sessions);
            for session in &sessions {
                let number = windows
                    .iter()
                    .position(|(id, _)| *id == session.window)
                    .unwrap_or(0)
                    + 1;
                let tag = text(&state["tags"], &session.id);
                list.row(
                    &session.name,
                    &format!("Window {number} · Tab {} · {tag}", session.tab),
                    &session.id,
                    vec![
                        (
                            "Switch to Session",
                            json!({"kind":"activate","value":session.id}),
                        ),
                        (
                            "Tag Session",
                            json!({"kind":"tagForm","value":session.id,"name":session.name}),
                        ),
                    ],
                );
            }
        }
        "move-session" if state["issue"].is_null() => {
            list.row(
                "New Window",
                "Detach the current pane",
                "",
                vec![("Move to New Window", json!({"kind":"newWindow"}))],
            );
            let sessions: Vec<Session> =
                serde_json::from_value(state["data"].clone()).unwrap_or_default();
            let windows = windows(&sessions);
            if windows.len() > 1 {
                for (index, (id, count)) in windows.into_iter().enumerate() {
                    list.row(
                        &format!("Window {}", index + 1),
                        &format!("{count} sessions"),
                        id,
                        vec![(
                            "Move Current Session Here",
                            json!({"kind":"move","value":id,"index":index}),
                        )],
                    );
                }
            }
        }
        "switch-color-preset" => {
            let profile = text(state, "profile");
            for preset in entries.iter().filter_map(Value::as_str) {
                list.row(
                    preset,
                    profile,
                    "",
                    vec![(
                        "Apply Color Preset",
                        json!({"kind":"preset","value":preset,"profile":profile}),
                    )],
                );
            }
        }
        "search-projects" => {
            for item in entries {
                let path = text(item, "path");
                list.row(text(item, "name"), path, "", open_actions(path, "project"));
            }
        }
        _ => {}
    }
    let empty = state["issue"].as_str().unwrap_or("No results").to_owned();
    list.finish(
        title,
        state,
        &empty,
        vec![("Refresh", json!({"kind":"refresh"}))],
    )
}

async fn refresh(
    ctx: &ExtensionContext,
    command: &str,
    title: &str,
    state: &mut Value,
) -> CoreResult {
    state["data"] = Value::Null;
    state["issue"] = load(ctx, command, state)
        .await
        .err()
        .map(Value::String)
        .unwrap_or_default();
    Ok(render(command, title, state))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    title: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if operation == RUN {
        let mode = match command {
            "new-iterm-tab" => "tab",
            "new-iterm-window" => "window",
            "split-iterm-horizontally" => "split-h",
            "split-iterm-vertically" => "split-v",
            _ => "",
        };
        if !mode.is_empty() {
            platform::apple(PROFILE, &[mode, ""]).await?;
            platform::hide(ctx).await;
            return Ok(sdk::no_view(title));
        }
        let mode = if state["preferences"]["windowOrTab"] == "new-tab" {
            "tab"
        } else {
            "window"
        };
        if command == "edit-in-iterm" {
            edit(ctx, mode).await?;
            platform::hide(ctx).await;
            return Ok(sdk::no_view(title));
        }
        if command == "open-iterm-here" {
            let mut unique = HashSet::new();
            for path in platform::selection(ctx, true).await? {
                let dir = platform::directory(&path)?;
                if unique.insert(dir.to_owned()) {
                    open_directory(ctx, mode, dir).await?;
                }
            }
            if unique.is_empty() {
                return Err("Select an item or open a directory in Finder".into());
            }
            platform::hide(ctx).await;
            return Ok(sdk::no_view(title));
        }
    }
    match operation {
        RUN | REFRESH => refresh(ctx, command, title, state).await,
        SEARCH => {
            ui::changed(state, payload);
            Ok(render(command, title, state))
        }
        ACTION => {
            let action = ui::route(state, payload)?;
            let value = text(&action, "value");
            match text(&action, "kind") {
                "refresh" => return refresh(ctx, command, title, state).await,
                "back" => return Ok(render(command, title, state)),
                "tagForm" => {
                    let prefill = text(&state["tags"], value).to_owned();
                    return Ok(ui::form(
                        state,
                        text(&action, "name"),
                        "Tag",
                        &prefill,
                        false,
                        json!({"kind":"tag","value":value}),
                        json!({"kind":"back"}),
                    ));
                }
                "tag" => {
                    let tag = text(&payload["formValues"], "value").trim().to_owned();
                    if tag.chars().count() > 128 {
                        return Err("Use a tag of at most 128 characters".into());
                    }
                    let value = value.to_owned();
                    state["tags"] = sdk::update_store(ctx, SESSION_TAGS, move |store| {
                        if tag.is_empty() {
                            if let Some(tags) = store.as_object_mut() {
                                tags.remove(&value);
                            }
                        } else {
                            store[&value] = json!(tag);
                        }
                        Ok(())
                    })
                    .await?;
                    return Ok(render(command, title, state));
                }
                "activate" => {
                    it2api(ctx, &["activate", "session", value]).await?;
                }
                "profile" => {
                    platform::apple(PROFILE, &[text(&action, "mode"), value]).await?;
                }
                "project" => {
                    open_directory(ctx, text(&action, "mode"), Path::new(value)).await?;
                }
                "newWindow" => {
                    platform::apple(MOVE, &["new"]).await?;
                }
                "move" => {
                    let live = sessions(&it2api(ctx, &["show-hierarchy"]).await?);
                    let index = action["index"].as_u64().ok_or("Missing destination")? as usize;
                    if windows(&live).get(index).is_none_or(|(id, _)| *id != value) {
                        return Err(
                            "The destination windows changed. Refresh before moving the session."
                                .into(),
                        );
                    }
                    platform::apple(MOVE, &[&(index + 1).to_string()]).await?;
                }
                "preset" => {
                    it2api(ctx, &["set-color-preset", text(&action, "profile"), value]).await?;
                }
                _ => return Err("Unknown iTerm action".into()),
            }
            platform::hide(ctx).await;
            Ok(sdk::unchanged())
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_it2api_hierarchy_and_focus() {
        let hierarchy = "Window id=abc\n  Tab id=1\n    Session \"A \\\"b\\\" $ こんにちは\" id=abc1\nWindow id=def\n  Tab id=2\n    Session \"Other\" id=def1 extra";
        let entries = sessions(hierarchy);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "abc1");
        assert_eq!(entries[1].tab, "2");
        assert_eq!(windows(&entries), [("abc", 1), ("def", 1)]);
        assert_eq!(
            focused("Active session is: Session \"Some \\\"title\\\"\" id=abc1 "),
            Some("abc1")
        );
    }
}
