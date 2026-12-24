use crate::{
    ghostty_config as config,
    ghostty_launch::{self, LaunchConfig},
    platform, text, ui, ACTION, REFRESH, RUN, SEARCH,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const CONFIGS: &str = "launch-configurations";
const SORT: &str = "workspace-sort";
const LAUNCH_LIST: &str = "open-ghostty-launch-configuration";

const NEW_WINDOW: &str = r#"set wasRunning to application "Ghostty" is running
tell application "Ghostty"
    if wasRunning then
        set createdWindow to new window
        activate
        activate window createdWindow
    else
        activate
    end if
end tell"#;

const NEW_TAB: &str = r#"tell application "Ghostty"
    activate
    if (count of windows) is 0 then
        new window
    else
        new tab in front window
    end if
end tell"#;

const FRONT_APP: &str = r#"function run() {
    ObjC.import("AppKit");
    const front = $.NSWorkspace.sharedWorkspace.frontmostApplication;
    return ObjC.unwrap(front.localizedName);
}"#;

const PATH_FINDER: &str = r#"use framework "Foundation"
use scripting additions
set selectedPaths to {}
tell application "Path Finder"
    repeat with selectedItem in (get selection)
        if (count of selectedPaths) is 128 then exit repeat
        set end of selectedPaths to POSIX path of selectedItem
    end repeat
end tell
set jsonData to current application's NSJSONSerialization's dataWithJSONObject:selectedPaths options:0 |error|:(missing value)
return (current application's NSString's alloc()'s initWithData:jsonData encoding:(current application's NSUTF8StringEncoding)) as text"#;

const MOUSE_CENTER: &str = r#"function run() {
    ObjC.import("CoreGraphics");
    const win = Application("System Events").processes.byName("Ghostty").windows[0];
    if (!win.exists()) return;
    const [x,y] = win.position();
    const [w,h] = win.size();
    $.CGWarpMouseCursorPosition($.CGPointMake(x + Math.floor(w/4), y + Math.floor(h/2)));
    $.CGAssociateMouseAndMouseCursorPosition(true);
}"#;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Surface {
    name: String,
    tab_name: String,
    id: String,
    pid: u32,
    cwd: String,
    tty: String,
    focused: bool,
    window: u32,
    tab: u32,
    pane: u32,
    #[serde(default)]
    process: String,
}

#[derive(Serialize)]
struct Repo {
    name: String,
    path: PathBuf,
    modified: u64,
}

fn ps_rows(raw: &str) -> HashMap<u32, &str> {
    let mut processes = HashMap::new();
    for line in raw.lines() {
        let mut fields = line.trim().splitn(2, char::is_whitespace);
        let Some(pid) = fields.next().and_then(|field| field.parse().ok()) else {
            continue;
        };
        let Some((status, command)) = fields
            .next()
            .map(str::trim_start)
            .and_then(|field| field.split_once(char::is_whitespace))
        else {
            continue;
        };
        if !status.contains('Z') {
            let app = command
                .trim_start()
                .trim_start_matches('-')
                .rsplit('/')
                .next()
                .unwrap_or_default();
            processes.insert(pid, app);
        }
    }
    processes
}

async fn surfaces() -> Result<Vec<Surface>, String> {
    let reply = platform::jxa(include_str!("ghostty_surfaces.js"), &[]).await?;
    let mut surfaces: Vec<Surface> =
        serde_json::from_str(&reply).map_err(|_| "Ghostty returned invalid surface data")?;
    let ids: BTreeSet<_> = surfaces
        .iter()
        .map(|surface| surface.pid)
        .filter(|&pid| pid > 0)
        .collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let pids = ids
        .into_iter()
        .map(|pid| pid.to_string())
        .collect::<Vec<_>>()
        .join(",");
    match platform::execute(
        "/bin/ps",
        ["-o", "pid=,stat=,comm=", "-p", &pids],
        5,
        "Ghostty processes",
    )
    .await
    {
        Ok(data) => {
            let processes = ps_rows(&data);
            surfaces.retain_mut(|surface| {
                if let Some(process) = processes.get(&surface.pid) {
                    surface.process = (*process).to_owned();
                    true
                } else {
                    false
                }
            });
        }
        // macOS ps can return status 1 if all the requested processes exited.
        Err(err) if err == "Ghostty processes: " => surfaces.clear(),
        Err(_) => surfaces.retain(|surface| surface.pid > 0),
    }
    Ok(surfaces)
}

fn scan_repos(root: &Path, depth: usize) -> Result<Vec<Repo>, String> {
    if !root.is_dir() {
        return Err("The configured workspaces directory is unavailable".into());
    }
    let root = fs::canonicalize(root).map_err(|err| err.to_string())?;
    let mut repos = Vec::new();
    let mut pending = vec![(root, depth)];
    for _ in 0..6000 {
        let Some((path, depth)) = pending.pop() else {
            break;
        };
        if path.join(".git").exists() {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_owned();
            let modified = fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|time| time.as_secs())
                .unwrap_or_default();
            repos.push(Repo {
                name,
                path,
                modified,
            });
        } else if depth > 0 {
            let mut children = fs::read_dir(&path)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| (entry.path(), depth - 1))
                .collect::<Vec<_>>();
            children.sort_unstable_by(|left, right| right.0.cmp(&left.0));
            pending.extend(children);
        }
    }
    Ok(repos)
}

async fn open_selected(ctx: &ExtensionContext, prefs: &Value) -> Result<(), String> {
    let paths = match platform::jxa(FRONT_APP, &[]).await {
        Ok(name) if name == "Path Finder" => {
            let value = platform::apple(PATH_FINDER, &[]).await?;
            let paths: Vec<String> =
                serde_json::from_str(&value).map_err(|_| "Path Finder returned invalid paths")?;
            paths
                .iter()
                .map(|path| platform::expand_path(path))
                .collect::<Result<Vec<_>, _>>()?
        }
        _ => platform::selection(ctx, true).await?,
    };
    let tab = prefs["openWithGhosttyMode"] == "tab";
    let mut seen = HashSet::new();
    let mut directories = Vec::new();
    for path in &paths {
        let dir = platform::directory(path)?;
        if seen.insert(dir) {
            directories.push(dir);
        }
    }
    if directories.is_empty() {
        return Err("Select a Finder or Path Finder item, or open a Finder window".into());
    }
    for dir in directories {
        ghostty_launch::open_at(dir, tab).await?;
    }
    Ok(())
}

fn configs(state: &Value) -> Vec<(&str, &str, LaunchConfig)> {
    let mut configs: Vec<_> = state["configs"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, data)| {
            let yaml = data.as_str()?;
            Some((key.as_str(), yaml, LaunchConfig::parse(yaml).ok()?))
        })
        .collect();
    configs.sort_by_cached_key(|(_, _, config)| config.name.to_lowercase());
    configs
}

fn settings() -> Value {
    json!({"kind":"settings"})
}

fn refresh_action() -> Value {
    json!({"kind":"refresh"})
}

fn render(command: &str, title: &str, state: &mut Value) -> Value {
    if command == "view-ghostty-config" && state["issue"].is_null() {
        return config::render(title, state);
    }
    let mut list = ui::List::new(state);
    let mut empty = state["issue"].as_str().unwrap_or("No results").to_owned();
    let mut actions = vec![("Refresh", refresh_action())];
    if state["issue"].is_null() {
        match command {
            "search-ghostty-tab" => {
                let entries: Vec<Surface> =
                    serde_json::from_value(state["surfaces"].clone()).unwrap_or_default();
                for surface in entries {
                    list.row(
                        &surface.name,
                        &format!(
                            "W{} · T{} · Pane {} · {} · {}{}",
                            surface.window,
                            surface.tab,
                            surface.pane,
                            surface.cwd,
                            surface.process,
                            if surface.focused { " · Focused" } else { "" }
                        ),
                        &format!("{} {}", surface.tty, surface.tab_name),
                        vec![
                            ("Focus Surface", json!({"kind":"focus","id":surface.id})),
                            (
                                "Rename Surface",
                                json!({"kind":"renameForm","id":surface.id,"name":surface.name}),
                            ),
                            (
                                "Copy Working Directory",
                                json!({"kind":"copy","value":surface.cwd}),
                            ),
                        ],
                    );
                }
                empty = "No open Ghostty surfaces".into();
            }
            LAUNCH_LIST => {
                for (key, _, config) in configs(state) {
                    list.row(
                        &config.name,
                        "",
                        "",
                        vec![
                            (
                                "Run Launch Configuration",
                                json!({"kind":"launch","key":key}),
                            ),
                            ("Preview YAML", json!({"kind":"preview","key":key})),
                            ("Edit YAML", json!({"kind":"yamlForm","key":key})),
                            (
                                "Remove Configuration",
                                json!({"kind":"removeForm","key":key}),
                            ),
                            ("Create Launch Configuration", json!({"kind":"yamlForm"})),
                        ],
                    );
                }
                empty = "No Launch Configurations".into();
                actions.insert(
                    0,
                    ("Create Launch Configuration", json!({"kind":"yamlForm"})),
                );
            }
            "open-ghostty-workspace" => {
                let configs = configs(state);
                let compatible: Vec<_> = configs
                    .iter()
                    .filter(|(_, _, config)| config.supports_override())
                    .take(12)
                    .collect();
                let mut repos: Vec<_> = state["repos"].as_array().into_iter().flatten().collect();
                repos.sort_by_cached_key(|repo| match text(state, "sort") {
                    "path" => (0, text(repo, "path").to_lowercase()),
                    "modified" => (
                        u64::MAX - repo["modified"].as_u64().unwrap_or(0),
                        text(repo, "name").to_lowercase(),
                    ),
                    _ => (0, text(repo, "name").to_lowercase()),
                });
                let editor = text(&state["preferences"], "editorApplication").trim();
                for repo in repos {
                    let path = text(repo, "path");
                    let mut actions: Vec<_> = compatible
                        .iter()
                        .map(|(key, _, config)| {
                            (
                                config.name.as_str(),
                                json!({"kind":"launch","key":key,"path":path}),
                            )
                        })
                        .collect();
                    if actions.is_empty() {
                        actions.push((
                            "Create Launch Configuration",
                            json!({"kind":"configCommand"}),
                        ));
                    }
                    if !editor.is_empty() {
                        actions.push(("Open in Editor", json!({"kind":"repoEditor","path":path})));
                    }
                    actions.extend([
                        ("Sort by Name", json!({"kind":"sort","value":"name"})),
                        (
                            "Sort by Last Modified",
                            json!({"kind":"sort","value":"modified"}),
                        ),
                        ("Sort by Path", json!({"kind":"sort","value":"path"})),
                        ("Refresh", refresh_action()),
                        ("Open Preferences", settings()),
                    ]);
                    list.row(text(repo, "name"), path, "", actions);
                }
                empty = "No git repositories found".into();
            }
            _ => {}
        }
    }
    if command == "open-ghostty-workspace" {
        actions.push(("Open Preferences", settings()));
    }
    list.finish(title, state, &empty, actions)
}

async fn refresh(
    ctx: &ExtensionContext,
    command: &str,
    title: &str,
    state: &mut Value,
) -> CoreResult {
    async fn load(ctx: &ExtensionContext, command: &str, state: &mut Value) -> Result<(), String> {
        match command {
            "search-ghostty-tab" => state["surfaces"] = json!(surfaces().await?),
            "view-ghostty-config" => config::fresh(state)?,
            LAUNCH_LIST => state["configs"] = sdk::read_store(ctx, CONFIGS).await?,
            "open-ghostty-workspace" => {
                let prefs = &state["preferences"];
                let root = text(prefs, "workspaceParentDirectory").trim();
                if root.is_empty() {
                    return Err("Set Workspaces Parent Directory in the Ghostty preferences".into());
                }
                let depth = text(prefs, "workspaceScanDepth")
                    .parse::<usize>()
                    .unwrap_or(3)
                    .clamp(2, 6);
                let repos = scan_repos(&platform::expand_path(root)?, depth)?;
                state["repos"] = json!(repos);
                state["configs"] = sdk::read_store(ctx, CONFIGS).await?;
                let sort = sdk::read_store(ctx, SORT).await?;
                state["sort"] = sort["key"].clone();
            }
            _ => {}
        }
        Ok(())
    }
    state["issue"] = load(ctx, command, state)
        .await
        .err()
        .map(Value::String)
        .unwrap_or_default();
    Ok(render(command, title, state))
}

fn stored<'a>(state: &'a Value, key: &str) -> Result<&'a str, String> {
    state["configs"]
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| "This launch configuration no longer exists".into())
}

fn preview(state: &mut Value, key: &str) -> CoreResult {
    let yaml = stored(state, key)?.to_owned();
    let revision = state["revision"].as_u64().unwrap_or_default() + 1;
    let ids = ["edit", "copy", "back"].map(|action| format!("{action}-{revision}"));
    state["revision"] = json!(revision);
    state["routes"] = json!({
        (&ids[0]):{"kind":"yamlForm","key":key},
        (&ids[1]):{"kind":"copy","value":yaml},
        (&ids[2]):{"kind":"back"}
    });
    let fence_len = yaml
        .split(|ch| ch != '\x60')
        .map(str::len)
        .max()
        .unwrap_or(0)
        .max(2)
        + 1;
    let fence = "\x60".repeat(fence_len);
    Ok(sdk::view(
        "Launch Configuration Preview",
        json!({"type":"Detail","props":{
            "markdown":format!("{fence}yaml\n{yaml}\n{fence}"),"actionIds":ids
        }}),
        ids.into_iter()
            .zip(["Edit YAML", "Copy YAML", "Back"])
            .map(|(id, title)| json!({"id":id,"kind":"Action","title":title}))
            .collect(),
    ))
}

async fn pointer_if_enabled(state: &Value) {
    if state["preferences"]["autoFocusGhostty"] == true {
        let _ = platform::jxa(MOUSE_CENTER, &[]).await;
    }
}

async fn invoke(
    ctx: &ExtensionContext,
    command: &str,
    title: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let route = ui::route(state, payload)?;
    let kind = text(&route, "kind");
    let key = text(&route, "key");
    let value = text(&route, "value");
    let form_value = text(&payload["formValues"], "value");
    let back = || json!({"kind":"back"});
    match kind {
        "refresh" => return refresh(ctx, command, title, state).await,
        "back" => {}
        "settings" => {
            platform::host(
                ctx,
                "host.settings.open",
                json!({"extensionId":"com.tezbar.native.ghostty"}),
            )
            .await?;
            return Ok(sdk::unchanged());
        }
        "focus" => {
            let id = text(&route, "id");
            platform::apple(include_str!("ghostty_surface.applescript"), &["focus", id]).await?;
            pointer_if_enabled(state).await;
            platform::hide(ctx).await;
            return Ok(sdk::unchanged());
        }
        "renameForm" => {
            return Ok(ui::form(
                state,
                "Rename Ghostty Surface",
                "Alias",
                text(&route, "name"),
                false,
                json!({"kind":"rename","id":route["id"]}),
                back(),
            ));
        }
        "rename" => {
            if form_value.len() > 512 || form_value.contains('\0') {
                return Err("Use an alias of at most 512 bytes".into());
            }
            platform::apple(
                include_str!("ghostty_surface.applescript"),
                &["rename", text(&route, "id"), form_value.trim()],
            )
            .await?;
            return refresh(ctx, command, title, state).await;
        }
        "copy" => {
            platform::copy(ctx, value).await?;
            return Ok(sdk::unchanged());
        }
        "editor" => {
            let path = config::path()?;
            if !path.exists() {
                return Err("The config file does not exist yet. Add an option first.".into());
            }
            platform::host(
                ctx,
                "host.shell.open",
                json!({"target":platform::path_text(&path)?}),
            )
            .await?;
            return Ok(sdk::unchanged());
        }
        "toggle" => state["all"] = json!(state["all"] != true),
        "configForm" => {
            return Ok(ui::form(
                state,
                key,
                "Value",
                value,
                false,
                json!({"kind":"configSave","key":key,"line":route["line"]}),
                back(),
            ))
        }
        "configSave" => {
            config::save(
                &config::path()?,
                text(state, "raw"),
                key,
                route["line"].as_u64().map(|line| line as usize),
                form_value,
            )?;
            return refresh(ctx, command, title, state).await;
        }
        "configCommand" => {
            platform::host(
                ctx,
                "host.window.launchCommand",
                json!({"commandName":LAUNCH_LIST}),
            )
            .await?;
            return Ok(sdk::unchanged());
        }
        "launch" => {
            let yaml = stored(state, key)?;
            let launch = LaunchConfig::parse(yaml)?;
            let dir = route["path"].as_str().map(Path::new);
            launch
                .run(dir, state["preferences"]["autoFocusGhostty"] == true)
                .await?;
            pointer_if_enabled(state).await;
            platform::hide(ctx).await;
            return Ok(sdk::unchanged());
        }
        "preview" => return preview(state, key),
        "yamlForm" => {
            let current = if key.is_empty() {
                "name: New Configuration\nwindows:\n  - tabs:\n      - layout: {}\n"
            } else {
                stored(state, key)?
            };
            let current = current.to_owned();
            return Ok(ui::form(
                state,
                "Ghostty Launch Configuration",
                "YAML",
                &current,
                true,
                json!({"kind":"yamlSave","key":key}),
                back(),
            ));
        }
        "yamlSave" => {
            let next_key = LaunchConfig::parse(form_value)?.key();
            let old = if key.is_empty() {
                None
            } else {
                Some(stored(state, key)?.to_owned())
            };
            let key = key.to_owned();
            let form_value = form_value.to_owned();
            state["configs"] = sdk::update_store(ctx, CONFIGS, move |store| {
                if let Some(snapshot) = &old {
                    if store[&key].as_str() != Some(snapshot) {
                        return Err(
                            "This launch configuration changed. Reopen it before editing.".into(),
                        );
                    }
                }
                if next_key != key && !store[&next_key].is_null() {
                    return Err("A launch configuration with this name already exists".into());
                }
                if old.is_none() && store.as_object().is_some_and(|items| items.len() >= 64) {
                    return Err("Remove a configuration before creating another".into());
                }
                if next_key != key {
                    if let Some(items) = store.as_object_mut() {
                        items.remove(&key);
                    }
                }
                store[&next_key] = json!(form_value);
                Ok(())
            })
            .await?;
        }
        "removeForm" => {
            return Ok(ui::form(
                state,
                "Remove Launch Configuration",
                "Type REMOVE to confirm",
                "",
                false,
                json!({"kind":"remove","key":key}),
                back(),
            ))
        }
        "remove" => {
            if form_value != "REMOVE" {
                return Err("Type REMOVE to delete this launch configuration".into());
            }
            let old = stored(state, key)?.to_owned();
            let key = key.to_owned();
            state["configs"] = sdk::update_store(ctx, CONFIGS, move |store| {
                if store[&key] != old {
                    return Err(
                        "This launch configuration changed. Reopen it before deleting.".into(),
                    );
                }
                if let Some(items) = store.as_object_mut() {
                    items.remove(&key);
                }
                Ok(())
            })
            .await?;
        }
        "repoEditor" => {
            let chosen = text(&state["preferences"], "editorApplication").trim();
            let app = if Path::new(chosen).is_absolute() {
                platform::expand_path(chosen)?
            } else {
                platform::app(ctx, chosen, &[]).await?
            };
            platform::open_with(ctx, Path::new(text(&route, "path")), &app).await?;
            return Ok(sdk::unchanged());
        }
        "sort" => {
            let sort = value.to_owned();
            sdk::update_store(ctx, SORT, move |store| {
                store["key"] = json!(sort);
                Ok(())
            })
            .await?;
            state["sort"] = json!(value);
        }
        _ => return Err("Unknown Ghostty action".into()),
    }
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
    match (command, operation) {
        ("new-ghostty-window" | "new-ghostty-tab" | "open-with-ghostty", RUN) => {
            match command {
                "new-ghostty-window" => {
                    platform::apple(NEW_WINDOW, &[]).await?;
                }
                "new-ghostty-tab" => {
                    platform::apple(NEW_TAB, &[]).await?;
                }
                _ => open_selected(ctx, &state["preferences"]).await?,
            }
            platform::hide(ctx).await;
            Ok(sdk::no_view(title))
        }
        (_, RUN | REFRESH) => refresh(ctx, command, title, state).await,
        (_, SEARCH) => {
            ui::changed(state, payload);
            Ok(render(command, title, state))
        }
        (_, ACTION) => invoke(ctx, command, title, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_fixture_keeps_live_processes() {
        let result = ps_rows(" 2  S   -/bin/zsh\n 123  Z+  synthetic\n 57 R+ /tmp/a b\n");
        assert_eq!(result.get(&2), Some(&"zsh"));
        assert_eq!(result.get(&57), Some(&"a b"));
        assert!(!result.contains_key(&123));
    }

    #[test]
    fn workspace_scan_includes_git_worktrees_and_obeys_depth() {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().join("A space");
        let nested = root.path().join("group").join("worktree");
        fs::create_dir_all(top.join(".git")).unwrap();
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join(".git"), "gitdir: /fixture/other").unwrap();
        assert_eq!(scan_repos(root.path(), 1).unwrap().len(), 1);
        assert_eq!(scan_repos(root.path(), 2).unwrap().len(), 2);
    }
}
