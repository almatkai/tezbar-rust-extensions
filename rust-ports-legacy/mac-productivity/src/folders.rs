use super::*;
use std::{cmp::Reverse, fs, time::SystemTime};

pub const COMMANDS: &[&str] = &[
    "listFolders",
    "listDownloads",
    "fileSpeedDial",
    "folderSpeedDial",
    "mostRecent",
    "downloads",
    "documents",
    "desktop",
    "projects",
    "trash",
    "recentFolders",
];
const STORE: &str = "folders";
const SLOTS: &[&str] = &[
    "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight",
];
const CURRENT_TAB: &str = r#"on run argv
    set targetFolder to POSIX file (item 1 of argv) as alias
    tell application "Finder"
        if (count of Finder windows) is 0 then
            open targetFolder
        else
            set target of Finder window 1 to targetFolder
        end if
        activate
    end tell
end run"#;
const NEW_TAB: &str = r#"on run argv
    set targetFolder to POSIX file (item 1 of argv) as alias
    tell application "Finder"
        if (count of Finder windows) is 0 then
            open targetFolder
            activate
            return
        end if
        activate
        set originalWindowCount to count of Finder windows
    end tell
    tell application "System Events"
        repeat 40 times
            if frontmost of process "Finder" then exit repeat
            delay 0.05
        end repeat
        if not (frontmost of process "Finder") then error "Finder is not frontmost"
        keystroke "t" using command down
    end tell
    tell application "Finder"
        repeat 40 times
            if (count of Finder windows) > originalWindowCount then exit repeat
            delay 0.05
        end repeat
        if (count of Finder windows) is not greater than originalWindowCount then error "Finder did not open a tab"
        set target of Finder window 1 to targetFolder
    end tell
end run"#;
const TRASH_FILE: &str = r#"on run argv
    set targetFile to POSIX file (item 1 of argv) as alias
    tell application "Finder" to delete targetFile
end run"#;

fn entries(dir: &Path, folders: bool) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)
        .map_err(|e| format!("Could not read folder: {e}"))?
        .flatten()
    {
        let entry_path = entry.path();
        if name(&entry_path).is_empty() || name(&entry_path).starts_with('.') {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if (folders && kind.is_dir()) || (!folders && kind.is_file()) {
            paths.push(entry_path);
        }
    }
    if folders {
        paths.sort_by_cached_key(|p| (name(p).to_lowercase(), p.clone()));
    } else {
        paths.sort_by_cached_key(|p| {
            let created = fs::metadata(p)
                .and_then(|m| m.created())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (Reverse(created), p.clone())
        });
    }
    Ok(paths)
}

fn saved_paths(store: &Value, key: &str) -> Vec<String> {
    store[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|target| Path::new(target).is_dir())
        .map(str::to_owned)
        .collect()
}

async fn remember(
    ctx: &ExtensionContext,
    key: &'static str,
    target: &str,
    toggle: bool,
) -> CoreResult {
    let target = target.to_owned();
    sdk::update_store(ctx, STORE, move |store| {
        let mut values = saved_paths(store, key);
        let existed = values.iter().any(|value| value == &target);
        values.retain(|value| value != &target);
        if !toggle || !existed {
            values.insert(0, target);
        }
        if key == "recent" {
            values.truncate(20);
        }
        store[key] = json!(values);
        Ok(())
    })
    .await
}

async fn show_folder(
    ctx: &ExtensionContext,
    target: &str,
    prefs: &Value,
    record: bool,
) -> CoreResult {
    if !path(target)?.is_dir() {
        return Err("Folder is unavailable".into());
    }
    let script = match text(prefs, "openFoldersIn") {
        "currentTab" => Some(CURRENT_TAB),
        "newTab" => Some(NEW_TAB),
        _ => None,
    };
    let mut fallback = false;
    if let Some(script) = script {
        let _ = ctx
            .host("host.window.visibility", json!({"visible":false}))
            .await;
        if system("/usr/bin/osascript", &["-e", script, target])
            .await
            .is_err()
        {
            fallback = true;
            open(ctx, target).await?;
        }
    } else {
        open(ctx, target).await?;
    }
    if record {
        remember(ctx, "recent", target, false).await?;
    }
    Ok(sdk::no_view(if fallback {
        "Finder tab control failed. Opened the folder in Finder."
    } else {
        "Opened folder"
    }))
}

fn setting(prefs: &Value, key: &str, default: &str) -> Result<PathBuf, String> {
    let value = text(prefs, key);
    path(if value.is_empty() { default } else { value })
}

async fn render(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    let prefs = &state["prefs"];
    let store = sdk::read_store(ctx, STORE).await?;
    let pins = saved_paths(&store, "pinned");
    let (title, mut targets) = match command {
        "listFolders" => {
            let browse = text(state, "browse");
            let directory = if browse.is_empty() {
                setting(prefs, "homedir", "~")?
            } else {
                path(browse)?
            };
            ("List User Folders", entries(&directory, true)?)
        }
        "listDownloads" => (
            "List Downloads",
            entries(&setting(prefs, "downloadedFilesdir", "~/Downloads")?, false)?,
        ),
        "recentFolders" => (
            "Recent Folders",
            saved_paths(&store, "recent")
                .into_iter()
                .map(PathBuf::from)
                .collect(),
        ),
        "fileSpeedDial" | "folderSpeedDial" => {
            let file = command == "fileSpeedDial";
            let prefix = if file { "file" } else { "dir" };
            let targets = SLOTS
                .iter()
                .filter_map(|number| path(text(prefs, &format!("{prefix}{number}"))).ok())
                .filter(|p| if file { p.is_file() } else { p.is_dir() })
                .collect();
            (
                if file {
                    "Open File Speed Dial"
                } else {
                    "Open Folder Speed Dial"
                },
                targets,
            )
        }
        _ => return Err("Unknown folder command".into()),
    };
    let can_pin = matches!(command, "listFolders" | "recentFolders");
    if can_pin {
        targets.sort_by_key(|p| !pins.iter().any(|pinned| p.to_str() == Some(pinned)));
    }
    let query = text(state, "query");
    let lower = query.to_lowercase();
    let mut view = View::default();
    let grid = if prefs["layout"] == "List"
        || !text(state, "browse").is_empty()
        || command == "recentFolders"
    {
        None
    } else {
        Some(
            text(prefs, "layout")
                .parse::<u64>()
                .unwrap_or(5)
                .clamp(3, 8),
        )
    };
    let row_kind = if grid.is_some() {
        "Grid.Item"
    } else {
        "List.Item"
    };
    let mut rows = Vec::new();
    for target in targets {
        let Some(path) = target.to_str() else {
            continue;
        };
        let label = name(&target);
        if !label.to_lowercase().contains(&lower) {
            continue;
        }
        let is_folder = target.is_dir();
        let mut actions = vec![view.button(
            &format!("Open {label}"),
            if is_folder { "folder" } else { "open" },
            path,
        )];
        if command == "listFolders" && is_folder {
            actions.push(view.button("Browse Subfolder", "browse", path));
        }
        actions.push(view.button("Show in Finder", "reveal", path));
        actions.push(view.button("Copy Path", "copy", path));
        if can_pin && is_folder {
            actions.push(view.button("Toggle Pin", "pin", path));
        }
        if command == "listDownloads" && target.is_file() {
            actions.push(view.button("Move to Trash", "trash-file", path));
        }
        let subtitle = if pins.iter().any(|pin| pin == path) {
            "Pinned"
        } else {
            path
        };
        rows.push(row(
            row_kind,
            &format!("file-{}", rows.len()),
            label,
            subtitle,
            actions,
        ));
        if rows.len() >= 150 {
            break;
        }
    }
    if !text(state, "browse").is_empty() {
        view.button("Back to User Folders", "browse", "");
    }
    let root = collection(
        grid,
        query,
        "Search files and folders",
        rows,
        "No matching items",
    );
    Ok(view.finish(state, title, root))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let prefs = &state["prefs"];
    let immediate = matches!(
        command,
        "mostRecent" | "downloads" | "documents" | "desktop" | "projects" | "trash"
    );
    if immediate {
        if op != RUN {
            return Ok(sdk::unchanged());
        }
        let directory = match command {
            "downloads" | "mostRecent" => setting(prefs, "downloadsdir", "~/Downloads")?,
            "documents" => setting(prefs, "documentsdir", "~/Documents")?,
            "desktop" => setting(prefs, "desktopdir", "~/Desktop")?,
            "projects" => setting(prefs, "projectsdir", "")?,
            "trash" => home()?.join(".Trash"),
            _ => unreachable!(),
        };
        if command == "mostRecent" {
            let paths = entries(&directory, false)?;
            let target = paths
                .first()
                .and_then(|p| p.to_str())
                .ok_or("No downloads found")?;
            open(ctx, target).await?;
            return Ok(sdk::no_view("Opened the most recent download"));
        }
        return show_folder(
            ctx,
            directory.to_str().ok_or("Folder path is not Unicode")?,
            prefs,
            command != "trash",
        )
        .await;
    }
    let target = text(route, "value");
    match text(route, "verb") {
        "folder" => return show_folder(ctx, target, prefs, true).await,
        "browse" => {
            state["browse"] = json!(target);
            state["query"] = json!("");
        }
        "pin" => {
            remember(ctx, "pinned", target, true).await?;
        }
        "trash-file" => {
            let file = path(target)?;
            if !file.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
                return Err("This download is unavailable".into());
            }
            let reply = effect(
                ctx,
                "host.dialog.confirm",
                json!({"title":"Move Download to Trash?",
                "message":target,"buttons":["Cancel","Move to Trash"],"defaultId":0,"cancelId":0}),
            )
            .await?;
            if reply["response"] != 1 {
                return Ok(sdk::unchanged());
            }
            system("/usr/bin/osascript", &["-e", TRASH_FILE, target]).await?;
        }
        _ => (),
    }
    render(ctx, command, state).await
}
