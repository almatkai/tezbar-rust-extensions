use crate::{checked, list, node, row, text, View, ACTION, REFRESH, RUN, SEARCH};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

#[cfg(unix)]
#[path = "files_unix.rs"]
mod platform;

#[cfg(windows)]
#[path = "files_windows.rs"]
mod platform;

use platform::{canonical, move_to_trash_default, EntryIdentity, EntryStat, StagingDir, VerifiedDir};

const PAGE_SIZE: usize = 100;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DirRoute {
    parent_path: String,
    parent_identity: EntryIdentity,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EntryRoute {
    parent_path: String,
    parent_identity: EntryIdentity,
    name: String,
    entry_identity: EntryIdentity,
    #[serde(default)]
    target_identity: Option<EntryIdentity>,
    is_dir: bool,
    is_link: bool,
    is_broken: bool,
}

impl EntryRoute {
    fn entry_path(&self) -> PathBuf {
        Path::new(&self.parent_path).join(&self.name)
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    handle_with_hooks(
        ctx,
        operation,
        payload,
        state,
        route,
        |ctx, params| Box::pin(async move { ctx.host("host.dialog.confirm", params).await }),
        move_to_trash_default,
    )
    .await
}

async fn handle_with_hooks<C, F>(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    confirm_fn: C,
    trash_fn: F,
) -> CoreResult
where
    C: FnOnce(&ExtensionContext, Value) -> sdk::BoxFuture<'_, CoreResult>,
    F: FnOnce(&Path) -> Result<(), String>,
{
    if operation == RUN {
        let configured = text(&state["preferences"], "startDirectory");
        let start = payload["launchContext"]["path"]
            .as_str()
            .filter(|path| !path.is_empty())
            .unwrap_or(configured);
        let dir = open_directory_target(&expand(if start.is_empty() { "~" } else { start })?)?;
        state["directory"] = json!(dir.path());
        state["directoryIdentity"] = json!(dir.identity());
        state["start"] = state["directory"].clone();
        state["ancestors"] = json!([]);
        state["page"] = json!(1);
    }
    if operation == SEARCH {
        state["page"] = json!(1);
        if state["form"].is_object() {
            return Ok(sdk::unchanged());
        }
    }
    if operation == REFRESH && state["form"].is_object() {
        return Ok(sdk::unchanged());
    }
    if operation != ACTION {
        if state["picker"].is_object() {
            return render_picker(state);
        }
        return render(state);
    }

    let value = &route["value"];
    let verb = text(route, "verb");
    let current = PathBuf::from(text(state, "directory"));

    match verb {
        "browse" => {
            let entry = parse_entry_route(value)?;
            if !entry.is_dir {
                return Err("The selected item is not a directory".into());
            }
            let dir = verify_entry_route(&entry, true, "since listing")?;
            let next = open_directory_target(&dir.path().join(&entry.name))?;
            state["ancestors"]
                .as_array_mut()
                .ok_or("Missing navigation history")?
                .push(json!(current));
            navigate(state, next);
        }
        "parent" => {
            let ancestors = state["ancestors"]
                .as_array_mut()
                .ok_or("Missing navigation history")?;
            let previous = ancestors.pop();
            let parent = previous
                .as_ref()
                .and_then(Value::as_str)
                .map(Path::new)
                .or_else(|| current.parent())
                .ok_or("Already at the filesystem root")?;
            navigate(state, open_directory_target(parent)?);
        }
        "jump" => {
            state["form"] = json!({"verb": "jump", "name": ""});
            return form(state);
        }
        "create-file" | "create-directory" => {
            let dir_route = parse_dir_route(value)?;
            verify_dir_route(&dir_route, "since listing")?;
            state["form"] = json!({
                "verb": verb,
                "name": "",
                "dir": dir_route
            });
            return form(state);
        }
        "rename" => {
            let entry = parse_entry_route(value)?;
            verify_entry_route(&entry, false, "since listing")?;
            state["form"] = json!({
                "verb": "rename",
                "name": entry.name.clone(),
                "entry": entry
            });
            return form(state);
        }
        "submit" => {
            let form_verb = text(&state["form"], "verb").to_owned();
            let input = text(&payload["formValues"], "name").to_owned();
            match form_verb.as_str() {
                "jump" => {
                    let next = open_directory_target(&expand(&input)?)?;
                    state["ancestors"] = json!([]);
                    navigate(state, next);
                }
                "create-file" => {
                    leaf_name(&input)?;
                    let dir_route: DirRoute =
                        serde_json::from_value(state["form"]["dir"].clone())
                            .map_err(|_| "Missing directory binding for file creation")?;
                    let dir = verify_dir_route(&dir_route, "while the create form was open")?;
                    dir.create_file_exclusive(&input)?;
                }
                "create-directory" => {
                    leaf_name(&input)?;
                    let dir_route: DirRoute =
                        serde_json::from_value(state["form"]["dir"].clone())
                            .map_err(|_| "Missing directory binding for folder creation")?;
                    let dir = verify_dir_route(&dir_route, "while the create form was open")?;
                    dir.create_dir_exclusive(&input)?;
                }
                "rename" => {
                    leaf_name(&input)?;
                    let entry: EntryRoute =
                        serde_json::from_value(state["form"]["entry"].clone())
                            .map_err(|_| "Missing entry binding for rename")?;
                    let dir = verify_entry_route(&entry, false, "while the rename form was open")?;
                    if input != entry.name {
                        dir.rename_exclusive(&entry.name, &input, &entry.entry_identity)?;
                    }
                }
                _ => return Err("Unknown file form".into()),
            }
            state["form"] = Value::Null;
            state["query"] = json!("");
        }
        "cancel" => state["form"] = Value::Null,
        "cancel-picker" => {
            state["picker"] = Value::Null;
            state["query"] = json!("");
        }
        "pick-app" => {
            let entry = parse_entry_route(value)?;
            verify_entry_route(&entry, true, "since listing")?;
            let apps = ctx.host("host.apps.list", json!({})).await?;
            let apps = apps
                .as_array()
                .ok_or("Could not list installed applications")?;
            state["picker"] = json!({
                "entry": entry,
                "apps": apps
            });
            state["query"] = json!("");
            return render_picker(state);
        }
        "open-with" => {
            let app_path = value.as_str().ok_or("Invalid application path")?;
            let allowed_app = state["picker"]["apps"]
                .as_array()
                .is_some_and(|apps| apps.iter().any(|app| app["path"].as_str() == Some(app_path)));
            if !allowed_app || app_path.is_empty() {
                return Err("Selected application is no longer available".into());
            }
            let entry: EntryRoute = serde_json::from_value(state["picker"]["entry"].clone())
                .map_err(|_| "Missing entry binding for Open With")?;
            verify_entry_route(&entry, true, "while the application picker was open")?;
            let target = entry.entry_path();
            let reply = ctx
                .host(
                    "host.shell.openWithApp",
                    json!({
                        "path": target,
                        "appPath": app_path
                    }),
                )
                .await?;
            checked(reply, "Could not open the item with this application")?;
            state["picker"] = Value::Null;
            state["query"] = json!("");
        }
        "more" => state["page"] = json!(state["page"].as_u64().unwrap_or(1) + 1),
        "refresh" => (),
        "icloud" => {
            if !cfg!(target_os = "macos") {
                return Err("iCloud Drive requires macOS".into());
            }
            let cloud = home()?.join("Library/Mobile Documents/com~apple~CloudDocs");
            let next = open_directory_target(&cloud)?;
            state["ancestors"]
                .as_array_mut()
                .ok_or("Missing navigation history")?
                .push(json!(current));
            navigate(state, next);
        }
        "open-current" => {
            let dir_route = parse_dir_route(value)?;
            let dir = verify_dir_route(&dir_route, "since listing")?;
            return file_effect(ctx, "open-current", dir.path(), None).await;
        }
        "open" | "reveal" | "copy" | "copy-original" | "quicklink" => {
            let entry = parse_entry_route(value)?;
            let follow = matches!(verb, "open" | "copy-original" | "quicklink");
            if verb == "copy-original" && (!entry.is_link || entry.is_broken) {
                return Err("Original path is only available for valid symbolic links".into());
            }
            if verb == "quicklink" && !entry.is_dir {
                return Err("Quicklinks are only supported for directories".into());
            }
            let dir = verify_entry_route(&entry, follow, "since listing")?;
            let path = dir.path().join(&entry.name);
            return file_effect(ctx, verb, &path, entry.target_identity.as_ref()).await;
        }
        "preview" | "wallpaper" => {
            let entry = parse_entry_route(value)?;
            verify_entry_route(&entry, true, "since listing")?;
            return mac_file_effect(ctx, verb, &entry, confirm_fn).await;
        }
        "trash" | "delete" => {
            let entry = parse_entry_route(value)?;
            let to_trash = verb == "trash";
            if !to_trash && (entry.is_dir || entry.entry_identity.is_dir()) {
                return Err(
                    "Permanent recursive deletion of directories is not supported; use Move to Trash instead"
                        .into(),
                );
            }
            let confirmed = remove(ctx, &entry, to_trash, confirm_fn, trash_fn).await?;
            if !confirmed {
                return Ok(sdk::unchanged());
            }
            let mut result = render(state)?;
            result["message"] = json!(if to_trash {
                "Moved to Trash"
            } else {
                "Deleted"
            });
            return Ok(result);
        }
        _ => return Err("Unknown file action".into()),
    }
    render(state)
}

fn navigate(state: &mut Value, dir: VerifiedDir) {
    state["directory"] = json!(dir.path());
    state["directoryIdentity"] = json!(dir.identity());
    state["query"] = json!("");
    state["page"] = json!(1);
}

fn home() -> Result<PathBuf, String> {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "Could not locate the home directory".into())
}

fn expand(path: &str) -> Result<PathBuf, String> {
    if path == "~" {
        return home();
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return Ok(home()?.join(rest));
    }
    if path.is_empty() {
        return Err("Enter a directory path".into());
    }
    Ok(PathBuf::from(path))
}

fn open_directory_target(path: &Path) -> Result<VerifiedDir, String> {
    let resolved = canonical(path).map_err(|error| format!("Could not open directory: {error}"))?;
    if !resolved.is_dir() || resolved.to_str().is_none() {
        return Err("The path must be a directory with a Unicode name".into());
    }
    VerifiedDir::open_canonical(&resolved)
}

fn parse_dir_route(value: &Value) -> Result<DirRoute, String> {
    serde_json::from_value(value.clone())
        .map_err(|_| "Action route is missing directory identity binding".into())
}

fn parse_entry_route(value: &Value) -> Result<EntryRoute, String> {
    serde_json::from_value(value.clone())
        .map_err(|_| "Action route is missing entry identity binding".into())
}

fn verify_dir_route(route: &DirRoute, context: &str) -> Result<VerifiedDir, String> {
    VerifiedDir::open_verified(Path::new(&route.parent_path), &route.parent_identity, context)
}

fn verify_entry_route(
    route: &EntryRoute,
    follow_target: bool,
    context: &str,
) -> Result<VerifiedDir, String> {
    leaf_name(&route.name)?;
    let dir = VerifiedDir::open_verified(
        Path::new(&route.parent_path),
        &route.parent_identity,
        context,
    )?;
    dir.verify_entry(&route.name, &route.entry_identity, context)?;
    if follow_target && route.is_link {
        if route.is_broken {
            return Err("Cannot follow a broken symbolic link".into());
        }
        if let Some(expected_target) = &route.target_identity {
            dir.verify_target(&route.name, expected_target, context)?;
        }
    }
    Ok(dir)
}

fn leaf_name(name: &str) -> Result<(), String> {
    let mut components = Path::new(name).components();
    if components.next() != Some(Component::Normal(name.as_ref()))
        || components.next().is_some()
        || name.contains(['/', '\\', '\0'])
    {
        return Err("Enter a single file or folder name".into());
    }
    #[cfg(windows)]
    {
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let device = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            });
        if device
            || name.ends_with([' ', '.'])
            || name.contains([':', '<', '>', '"', '|', '?', '*'])
            || name.chars().any(char::is_control)
        {
            return Err("This name is reserved or invalid on Windows".into());
        }
    }
    Ok(())
}

fn form(state: &mut Value) -> CoreResult {
    let verb = text(&state["form"], "verb");
    let name = text(&state["form"], "name");
    let (title, field) = match verb {
        "jump" => ("Go to Directory", "Directory Path"),
        "create-file" => ("Create File", "File Name"),
        "create-directory" => ("Create Directory", "Directory Name"),
        "rename" => ("Rename", "New Name"),
        _ => return Err("Unknown file form".into()),
    };
    let mut view = View::default();
    let submit = view.action_with_kind(title, "submit-form", "submit", Value::Null);
    view.action("Cancel", "cancel", Value::Null);
    let input = node(
        "Form.TextField",
        json!({"id": "name", "title": field, "defaultValue": name, "required": true}),
        vec![],
    );
    Ok(view.finish(
        state,
        title,
        node("Form", json!({"submitActionId": submit}), vec![input]),
    ))
}

fn render_picker(state: &mut Value) -> CoreResult {
    let query = text(state, "query").to_owned();
    let folded = query.to_lowercase();
    let mut view = View::default();
    let cancel = view.action("Back to Files", "cancel-picker", Value::Null);
    let mut rows = vec![row("back", "Back to Files", "", vec![cancel])];
    let apps = state["picker"]["apps"]
        .as_array()
        .ok_or("No application list")?;
    for (index, app) in apps
        .iter()
        .enumerate()
        .filter(|(_, app)| {
            !text(app, "path").is_empty() && text(app, "name").to_lowercase().contains(&folded)
        })
        .take(PAGE_SIZE)
    {
        let open = view.action("Open With", "open-with", app["path"].clone());
        rows.push(row(
            &format!("app:{index}"),
            text(app, "name"),
            "",
            vec![open],
        ));
    }
    let root = list("Search applications", &query, rows);
    Ok(view.finish(state, "Open With", root))
}

struct Entry {
    name: String,
    path: PathBuf,
    stat: EntryStat,
    target_identity: Option<EntryIdentity>,
    directory: bool,
    link: bool,
    broken: bool,
}

fn matchers(current: &Path, prefs: &Value) -> Vec<Gitignore> {
    let mut matchers = Vec::new();
    let mut parents: Vec<_> = current.ancestors().collect();
    parents.reverse();
    for parent in parents {
        let mut builder = GitignoreBuilder::new(parent);
        if parent.parent().is_none() && prefs["respectGitignore"] == true {
            if let Ok(home) = home() {
                let global = home.join(".config/git/ignore");
                if global.is_file() {
                    builder.add(global);
                }
            }
        }
        for (key, filename) in [
            ("respectGitignore", ".gitignore"),
            ("respectRayignore", ".rayignore"),
        ] {
            let file = parent.join(filename);
            if prefs[key] == true && file.is_file() {
                builder.add(file);
            }
        }
        if let Ok(matcher) = builder.build() {
            if !matcher.is_empty() {
                matchers.push(matcher);
            }
        }
    }
    matchers
}

fn ignored(matchers: &[Gitignore], path: &Path, directory: bool) -> bool {
    for matcher in matchers.iter().rev() {
        let decision = matcher.matched_path_or_any_parents(path, directory);
        if !decision.is_none() {
            return decision.is_ignore();
        }
    }
    false
}

fn size(bytes: u64) -> String {
    let mut count = bytes as f64;
    for label in ["B", "KB", "MB", "GB", "TB"] {
        if count < 1000.0 || label == "TB" {
            return format!("{count:.0} {label}");
        }
        count /= 1000.0;
    }
    unreachable!()
}

fn natural(left: &[u8], right: &[u8]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut a, mut b) = (left, right);
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let x_end = a
                .iter()
                .position(|c| !c.is_ascii_digit())
                .unwrap_or(a.len());
            let y_end = b
                .iter()
                .position(|c| !c.is_ascii_digit())
                .unwrap_or(b.len());
            let x_len = a[..x_end].iter().position(|c| *c != b'0').unwrap_or(x_end);
            let y_len = b[..y_end].iter().position(|c| *c != b'0').unwrap_or(y_end);
            let (x_digits, y_digits) = (&a[x_len..x_end], &b[y_len..y_end]);
            let order = x_digits
                .len()
                .cmp(&y_digits.len())
                .then(x_digits.cmp(y_digits));
            if order != Ordering::Equal {
                return order;
            }
            a = &a[x_end..];
            b = &b[y_end..];
        } else {
            let order = x.cmp(y);
            if order != Ordering::Equal {
                return order;
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}

fn render(state: &mut Value) -> CoreResult {
    let current = PathBuf::from(text(state, "directory"));
    let dir = VerifiedDir::open_canonical(&current)?;
    state["directory"] = json!(dir.path());
    state["directoryIdentity"] = json!(dir.identity());

    let query = text(state, "query").to_owned();
    let folded_query = query.to_lowercase();
    let prefs = &state["preferences"];
    let matchers = matchers(dir.path(), prefs);
    let directory_entries =
        fs::read_dir(dir.path()).map_err(|error| format!("Could not read directory: {error}"))?;
    let mut entries = Vec::new();
    for item in directory_entries.filter_map(Result::ok) {
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if name.starts_with(".tezbar-trash-") || leaf_name(&name).is_err() {
            continue;
        }
        if prefs["showDots"] != true && name.starts_with('.') {
            continue;
        }
        let Ok(stat) = dir.stat_at(&name, false) else {
            continue;
        };
        if prefs["showHiddenFiles"] != true && stat.hidden {
            continue;
        }
        let link = stat.identity.is_symlink();
        let target = link.then(|| dir.stat_at(&name, true).ok()).flatten();
        let directory = target
            .as_ref()
            .map(|t| t.identity.is_dir())
            .unwrap_or_else(|| stat.identity.is_dir());
        let broken = link && target.is_none();
        if !(link || directory || stat.identity.is_file()) {
            continue;
        }
        let path = dir.path().join(&name);
        if ignored(&matchers, &path, directory) {
            continue;
        }
        if !name.to_lowercase().contains(&folded_query)
            && !(prefs["searchByPermissions"] == true
                && stat
                    .permissions_string()
                    .to_lowercase()
                    .contains(&folded_query))
        {
            continue;
        }
        entries.push(Entry {
            name,
            path,
            stat,
            target_identity: target.map(|t| t.identity),
            directory,
            link,
            broken,
        });
    }
    entries.sort_by_cached_key(|e| {
        let priority = prefs["directoriesFirst"] == true && !e.directory;
        let key = if prefs["caseSensitive"] == true {
            e.name.clone()
        } else {
            e.name.to_lowercase()
        };
        (priority, NaturalKey(key), e.name.clone())
    });

    let dir_route_val = json!(DirRoute {
        parent_path: dir.path().to_string_lossy().into_owned(),
        parent_identity: dir.identity().clone(),
    });

    let mut view = View::default();
    let mut navigation = vec![
        view.action("Create File", "create-file", dir_route_val.clone()),
        view.action("Create Directory", "create-directory", dir_route_val.clone()),
        view.action("Go to Directory", "jump", Value::Null),
        view.action("Open in File Browser", "open-current", dir_route_val.clone()),
        view.action("Refresh", "refresh", Value::Null),
    ];
    if dir.path().parent().is_some()
        || state["ancestors"].as_array().is_some_and(|v| !v.is_empty())
    {
        navigation.insert(0, view.action("Go to Parent", "parent", Value::Null));
    }
    let mut rows = vec![row(
        "directory-tools",
        "Directory Actions",
        &dir.path().to_string_lossy(),
        navigation,
    )];
    if cfg!(target_os = "macos")
        && prefs["showiCloudDrive"] == true
        && state["directory"] == state["start"]
        && (query.is_empty() || "icloud drive".contains(&folded_query))
    {
        rows.push(row(
            "icloud",
            "iCloud Drive",
            "",
            vec![view.action("Open iCloud", "icloud", Value::Null)],
        ));
    }
    let limit = PAGE_SIZE.saturating_mul(state["page"].as_u64().unwrap_or(1) as usize);
    rows.extend(
        entries
            .iter()
            .take(limit)
            .map(|entry| entry_row(&mut view, dir.path(), dir.identity(), entry, prefs)),
    );
    if entries.len() > limit {
        if limit < 400 {
            rows.push(row(
                "more",
                "Show More",
                &format!("{} more matches", entries.len() - limit),
                vec![view.action("Show More", "more", Value::Null)],
            ));
        } else {
            rows.push(node(
                "List.Item",
                json!({
                    "id": "refine",
                    "title": "Refine Search",
                    "subtitle": "Showing the first 400 matches"
                }),
                vec![],
            ));
        }
    }
    if entries.is_empty() {
        rows.push(node(
            "List.Item",
            json!({"id": "empty", "title": "No matching files or folders"}),
            vec![],
        ));
    }
    let root = list(&format!("Search in {}", dir.path().display()), &query, rows);
    Ok(view.finish(state, "Manage Files", root))
}

#[derive(Eq, PartialEq)]
struct NaturalKey(String);
impl Ord for NaturalKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        natural(self.0.as_bytes(), other.0.as_bytes()).then_with(|| self.0.cmp(&other.0))
    }
}
impl PartialOrd for NaturalKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn entry_row(
    view: &mut View,
    parent_path: &Path,
    parent_identity: &EntryIdentity,
    entry: &Entry,
    prefs: &Value,
) -> Value {
    let mut details = vec![];
    if entry.broken {
        details.push("Broken symbolic link".into());
    } else if entry.link {
        details.push("Symbolic link".into());
    } else if entry.directory {
        details.push("Directory".into());
    }
    if prefs["showFileSize"] != false && !entry.directory && !entry.broken {
        details.push(size(entry.stat.size));
    }
    if prefs["showFilePermissions"] == true {
        details.push(entry.stat.permissions_string());
    }
    let route_val = json!(EntryRoute {
        parent_path: parent_path.to_string_lossy().into_owned(),
        parent_identity: parent_identity.clone(),
        name: entry.name.clone(),
        entry_identity: entry.stat.identity.clone(),
        target_identity: entry.target_identity.clone(),
        is_dir: entry.directory,
        is_link: entry.link,
        is_broken: entry.broken,
    });

    let mut actions = Vec::new();
    if entry.directory {
        actions.push(view.action("Open Directory", "browse", route_val.clone()));
    } else if !entry.broken {
        actions.push(view.action("Open File", "open", route_val.clone()));
    }
    actions.push(view.action("Reveal in File Browser", "reveal", route_val.clone()));
    actions.push(view.action("Copy Path", "copy", route_val.clone()));
    if !entry.broken {
        actions.push(view.action("Open With", "pick-app", route_val.clone()));
    }
    if cfg!(target_os = "macos") && !entry.broken {
        actions.push(view.action("Quick Look", "preview", route_val.clone()));
        if !entry.directory
            && entry
                .path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| {
                    [
                        "jpg", "jpeg", "png", "gif", "bmp", "tiff", "webp", "heic", "heif",
                    ]
                    .contains(&ext.to_ascii_lowercase().as_str())
                })
        {
            actions.push(view.action("Set as Wallpaper", "wallpaper", route_val.clone()));
        }
    }
    if entry.link && !entry.broken {
        actions.push(view.action("Copy Original Path", "copy-original", route_val.clone()));
    }
    if entry.directory {
        actions.push(view.action(
            "Create Quicklink to Directory",
            "quicklink",
            route_val.clone(),
        ));
    }
    actions.push(view.action("Rename", "rename", route_val.clone()));
    actions.push(view.action("Move to Trash", "trash", route_val.clone()));
    let standard = prefs["standardShortcuts"] == true;
    let primary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    if standard {
        view.shortcut("x", &["ctrl"]);
    } else {
        view.shortcut("t", &[primary]);
    }
    // Permanent recursive deletion of directories is intentionally not offered because
    // recursive removal cannot assure safe per-entry identity binding across descendants.
    if prefs["showDeleteActions"] == true && !entry.directory {
        actions.push(view.action("Permanently Delete", "delete", route_val));
        if standard {
            view.shortcut("x", &["ctrl", "shift"]);
        } else {
            view.shortcut("d", &[primary]);
        }
    }
    row(
        &format!("file:{}", entry.name),
        &entry.name,
        &details.join(" · "),
        actions,
    )
}

async fn file_effect(
    ctx: &ExtensionContext,
    verb: &str,
    path: &Path,
    expected_target: Option<&EntryIdentity>,
) -> CoreResult {
    let target = path.to_str().ok_or("The path is not Unicode")?;
    let reply = match verb {
        "open" | "open-current" => sdk::open(ctx, target).await?,
        "copy" => sdk::copy(ctx, target).await?,
        "copy-original" => {
            let original =
                canonical(path).map_err(|error| format!("Could not resolve link: {error}"))?;
            if let Some(expected) = expected_target {
                let actual_parent = original.parent().ok_or("Could not inspect link target")?;
                let actual_name = original
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("The original path is not Unicode")?;
                let target_dir = VerifiedDir::open_canonical(actual_parent)?;
                target_dir.verify_entry(actual_name, expected, "before copying original path")?;
            }
            sdk::copy(
                ctx,
                original
                    .to_str()
                    .ok_or("The original path is not Unicode")?,
            )
            .await?
        }
        "quicklink" => {
            let link = url::Url::from_directory_path(path)
                .map_err(|_| "Could not create directory URL")?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Directory");
            let reply = ctx
                .host(
                    "host.quicklinks.create",
                    json!({"name": format!("Open {name}"), "link": link.as_str()}),
                )
                .await?;
            checked(reply.clone(), "Tezbar could not complete the file action")?;
            if reply["status"] == "cancelled" {
                return Ok(sdk::unchanged());
            }
            return Ok(sdk::unchanged());
        }
        "reveal" => {
            ctx.host("host.shell.reveal", json!({"path": target}))
                .await?
        }
        _ => return Err("Unknown file effect".into()),
    };
    checked(reply, "Tezbar could not complete the file action")?;
    Ok(sdk::unchanged())
}

async fn mac_file_effect<C>(
    ctx: &ExtensionContext,
    verb: &str,
    entry: &EntryRoute,
    confirm_fn: C,
) -> CoreResult
where
    C: FnOnce(&ExtensionContext, Value) -> sdk::BoxFuture<'_, CoreResult>,
{
    if !cfg!(target_os = "macos") {
        return Err("This action requires macOS".into());
    }
    let path = entry.entry_path();
    if verb == "wallpaper" {
        let reply = confirm_fn(
            ctx,
            json!({
                "title": "Set as wallpaper?",
                "message": path,
                "buttons": ["Cancel", "Set Wallpaper"]
            }),
        )
        .await?;
        if reply["response"] != 1 {
            return Ok(sdk::unchanged());
        }
        let dir = verify_entry_route(entry, true, "during confirmation")?;
        let verified_path = dir.path().join(&entry.name);
        #[cfg(not(any(feature = "fixture-desktop", test)))]
        {
            const SCRIPT: &str = "on run argv\ntell application \"System Events\" to tell every desktop to set picture to (POSIX file (item 1 of argv))\nend run";
            let output = tokio::process::Command::new("/usr/bin/osascript")
                .args([
                    "-e".as_ref(),
                    SCRIPT.as_ref(),
                    "--".as_ref(),
                    verified_path.as_os_str(),
                ])
                .kill_on_drop(true)
                .output()
                .await
                .map_err(|error| format!("Could not run /usr/bin/osascript: {error}"))?;
            if !output.status.success() {
                let error = String::from_utf8_lossy(&output.stderr);
                return Err(format!("/usr/bin/osascript failed: {}", error.trim()));
            }
        }
        #[cfg(any(feature = "fixture-desktop", test))]
        let _ = verified_path;
    } else {
        #[cfg(not(any(feature = "fixture-desktop", test)))]
        {
            tokio::process::Command::new("/usr/bin/qlmanage")
                .arg("-p")
                .arg(&path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|error| format!("Could not start Quick Look: {error}"))?;
        }
    }
    Ok(sdk::unchanged())
}

async fn remove<C, F>(
    ctx: &ExtensionContext,
    entry: &EntryRoute,
    to_trash: bool,
    confirm_fn: C,
    trash_fn: F,
) -> Result<bool, String>
where
    C: FnOnce(&ExtensionContext, Value) -> sdk::BoxFuture<'_, CoreResult>,
    F: FnOnce(&Path) -> Result<(), String>,
{
    verify_entry_route(entry, false, "since listing")?;
    let path = entry.entry_path();
    let label = if to_trash {
        "Move to Trash"
    } else {
        "Permanently Delete"
    };
    let message = if to_trash {
        path.display().to_string()
    } else {
        format!("{}\nThis action cannot be undone.", path.display())
    };
    let reply = confirm_fn(
        ctx,
        json!({
            "title": format!("{label}?"),
            "message": message,
            "type": "warning",
            "buttons": ["Cancel", label]
        }),
    )
    .await?;
    if reply["response"] != 1 {
        return Ok(false);
    }

    let dir = verify_entry_route(entry, false, "during confirmation")?;
    let staged = StagingDir::stage_entry(&dir, &entry.name, &entry.entry_identity, "during confirmation")?;
    if to_trash {
        staged.trash_with(trash_fn)?;
    } else {
        staged.unlink_leaf()?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use tezbar_extension_sdk::{ExtensionPaths, TestContext};

    const ALL_CAPS: &[&str] = &[
        "clipboard.write",
        "shell.open",
        "shell.reveal",
        "dialog.confirm",
        "host.quicklinks.create",
        "apps.list",
        "shell.openWithApp",
    ];

    fn make_test_ctx() -> TestContext {
        TestContext::new(ExtensionPaths::default(), ALL_CAPS)
    }

    fn no_confirm(_: &ExtensionContext, _: Value) -> sdk::BoxFuture<'_, CoreResult> {
        Box::pin(async { Ok(json!({"response": 0})) })
    }

    fn yes_confirm(_: &ExtensionContext, _: Value) -> sdk::BoxFuture<'_, CoreResult> {
        Box::pin(async { Ok(json!({"response": 1})) })
    }

    fn action_id(view: &Value, title: &str, item_title: Option<&str>) -> String {
        if let Some(target_title) = item_title {
            let items = view["root"]["children"].as_array().unwrap();
            let item = items
                .iter()
                .find(|item| item["props"]["title"].as_str() == Some(target_title))
                .unwrap_or_else(|| panic!("missing item {target_title} in {view}"));
            let ids: Vec<&str> = item["props"]["actionIds"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let action = view["actions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| {
                    a["title"].as_str() == Some(title)
                        && ids.contains(&a["id"].as_str().unwrap_or_default())
                })
                .unwrap_or_else(|| panic!("missing action {title} on {target_title}"));
            action["id"].as_str().unwrap().to_owned()
        } else {
            let action = view["actions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["title"].as_str() == Some(title))
                .unwrap_or_else(|| panic!("missing action {title}"));
            action["id"].as_str().unwrap().to_owned()
        }
    }

    fn invoke_route(state: &Value, id: &str) -> Value {
        state["actions"].get(id).cloned().unwrap()
    }

    #[tokio::test]
    async fn rejects_replacement_before_click_for_read_and_write_routes() {
        let tmp = TempDir::new().unwrap();
        let root = canonical(tmp.path()).unwrap();
        let target = root.join("victim.txt");
        fs::write(&target, "original").unwrap();
        let folder = root.join("subdir");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inner.txt"), "inside").unwrap();

        let test_ctx = make_test_ctx();
        let mut state =
            json!({"preferences": {"startDirectory": root, "showDeleteActions": true}, "query": ""});
        let view = test_ctx
            .run(handle(&test_ctx.context, RUN, &json!({}), &mut state, &Value::Null))
            .await
            .unwrap();

        let rename_route = invoke_route(&state, &action_id(&view, "Rename", Some("victim.txt")));
        let trash_route =
            invoke_route(&state, &action_id(&view, "Move to Trash", Some("victim.txt")));
        let delete_route = invoke_route(
            &state,
            &action_id(&view, "Permanently Delete", Some("victim.txt")),
        );
        let open_route = invoke_route(&state, &action_id(&view, "Open File", Some("victim.txt")));
        let reveal_route = invoke_route(
            &state,
            &action_id(&view, "Reveal in File Browser", Some("victim.txt")),
        );
        let copy_route = invoke_route(&state, &action_id(&view, "Copy Path", Some("victim.txt")));
        let pick_route = invoke_route(&state, &action_id(&view, "Open With", Some("victim.txt")));
        let browse_route =
            invoke_route(&state, &action_id(&view, "Open Directory", Some("subdir")));

        // Replace victim.txt and subdir before any click occurs.
        fs::remove_file(&target).unwrap();
        fs::write(&target, "impostor").unwrap();
        fs::remove_dir_all(&folder).unwrap();
        fs::create_dir(&folder).unwrap();

        for route in [
            rename_route,
            trash_route,
            delete_route,
            open_route,
            reveal_route,
            copy_route,
            pick_route,
            browse_route,
        ] {
            let err = test_ctx
                .run(handle(&test_ctx.context, ACTION, &json!({}), &mut state, &route))
                .await
                .unwrap_err();
            assert!(err.contains("changed"), "unexpected error: {err}");
        }
        assert!(
            test_ctx.calls().is_empty(),
            "host should not be called on stale routes"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "impostor");
    }

    #[tokio::test]
    async fn rejects_replacement_while_rename_form_or_app_picker_open() {
        let tmp = TempDir::new().unwrap();
        let root = canonical(tmp.path()).unwrap();
        let target = root.join("doc.txt");
        fs::write(&target, "v1").unwrap();

        let test_ctx = make_test_ctx();
        test_ctx.reply(Ok(json!([{"name": "Fixture App", "path": "/Applications/Fixture.app"}])));
        let mut state = json!({"preferences": {"startDirectory": root}, "query": ""});
        let view = test_ctx
            .run(handle(&test_ctx.context, RUN, &json!({}), &mut state, &Value::Null))
            .await
            .unwrap();

        // Open Rename form while original doc.txt is present
        let rename_route = invoke_route(&state, &action_id(&view, "Rename", Some("doc.txt")));
        let form = test_ctx
            .run(handle(
                &test_ctx.context,
                ACTION,
                &json!({}),
                &mut state,
                &rename_route,
            ))
            .await
            .unwrap();
        let submit_route = invoke_route(&state, &action_id(&form, "Rename", None));

        // Replace doc.txt while form is open
        fs::remove_file(&target).unwrap();
        fs::write(&target, "v2-impostor").unwrap();

        let err = test_ctx
            .run(handle(
                &test_ctx.context,
                ACTION,
                &json!({"formValues": {"name": "renamed.txt"}}),
                &mut state,
                &submit_route,
            ))
            .await
            .unwrap_err();
        assert!(err.contains("while the rename form was open"), "{err}");
        assert!(!root.join("renamed.txt").exists());
        assert_eq!(fs::read_to_string(&target).unwrap(), "v2-impostor");

        // Cancel form and refresh so we bind to v2-impostor, then open Open With picker
        let cancel_route = invoke_route(&state, &action_id(&form, "Cancel", None));
        let view2 = test_ctx
            .run(handle(
                &test_ctx.context,
                ACTION,
                &json!({}),
                &mut state,
                &cancel_route,
            ))
            .await
            .unwrap();
        let pick_route = invoke_route(&state, &action_id(&view2, "Open With", Some("doc.txt")));
        let picker = test_ctx
            .run(handle(
                &test_ctx.context,
                ACTION,
                &json!({}),
                &mut state,
                &pick_route,
            ))
            .await
            .unwrap();
        let open_with_route =
            invoke_route(&state, &action_id(&picker, "Open With", Some("Fixture App")));

        // Replace doc.txt while app picker is open
        fs::remove_file(&target).unwrap();
        fs::write(&target, "v3-impostor").unwrap();

        let err = test_ctx
            .run(handle(
                &test_ctx.context,
                ACTION,
                &json!({}),
                &mut state,
                &open_with_route,
            ))
            .await
            .unwrap_err();
        assert!(
            err.contains("while the application picker was open"),
            "{err}"
        );
        assert!(
            !test_ctx
                .calls()
                .iter()
                .any(|c| c["method"].as_str() == Some("host.shell.openWithApp")),
            "openWithApp must not fire for replaced file"
        );
    }

    #[tokio::test]
    async fn rejects_replacement_while_trash_delete_and_wallpaper_confirmation_open() {
        let tmp = TempDir::new().unwrap();
        let root = canonical(tmp.path()).unwrap();
        let trash_dir = root.join("_fixture_trash");
        fs::create_dir(&trash_dir).unwrap();
        let victim = root.join("swap.txt");
        let relocated = root.join("moved-original.txt");
        fs::write(&victim, "original").unwrap();
        let pic = root.join("pic.png");
        fs::write(&pic, "png-v1").unwrap();

        let test_ctx = make_test_ctx();
        let mut state =
            json!({"preferences": {"startDirectory": root, "showDeleteActions": true}, "query": ""});
        let view = test_ctx
            .run(handle(&test_ctx.context, RUN, &json!({}), &mut state, &Value::Null))
            .await
            .unwrap();

        let trash_route =
            invoke_route(&state, &action_id(&view, "Move to Trash", Some("swap.txt")));
        let trash_dir_clone = trash_dir.clone();
        let victim_clone = victim.clone();
        let relocated_clone = relocated.clone();
        let err = handle_with_hooks(
            &test_ctx.context,
            ACTION,
            &json!({}),
            &mut state,
            &trash_route,
            move |_, _| {
                Box::pin(async move {
                    fs::rename(&victim_clone, &relocated_clone).unwrap();
                    fs::write(&victim_clone, "impostor").unwrap();
                    Ok(json!({"response": 1}))
                })
            },
            move |p| platform::move_to_fixture_trash(p, &trash_dir_clone),
        )
        .await
        .unwrap_err();
        assert!(err.contains("during confirmation"), "{err}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "impostor");
        assert_eq!(fs::read_to_string(&relocated).unwrap(), "original");
        assert_eq!(fs::read_dir(&trash_dir).unwrap().count(), 0);

        // Refresh and test replacement during Permanently Delete confirmation
        let view2 = test_ctx
            .run(handle(
                &test_ctx.context,
                REFRESH,
                &json!({}),
                &mut state,
                &Value::Null,
            ))
            .await
            .unwrap();
        let delete_route = invoke_route(
            &state,
            &action_id(&view2, "Permanently Delete", Some("swap.txt")),
        );
        let victim_clone2 = victim.clone();
        let err = handle_with_hooks(
            &test_ctx.context,
            ACTION,
            &json!({}),
            &mut state,
            &delete_route,
            move |_, _| {
                Box::pin(async move {
                    fs::remove_file(&victim_clone2).unwrap();
                    fs::write(&victim_clone2, "impostor-2").unwrap();
                    Ok(json!({"response": 1}))
                })
            },
            |_| Ok(()),
        )
        .await
        .unwrap_err();
        assert!(err.contains("during confirmation"), "{err}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "impostor-2");

        // On macOS, test replacement during Set as Wallpaper confirmation
        if cfg!(target_os = "macos") {
            let wall_route =
                invoke_route(&state, &action_id(&view2, "Set as Wallpaper", Some("pic.png")));
            let pic_clone = pic.clone();
            let err = handle_with_hooks(
                &test_ctx.context,
                ACTION,
                &json!({}),
                &mut state,
                &wall_route,
                move |_, _| {
                    Box::pin(async move {
                        fs::remove_file(&pic_clone).unwrap();
                        fs::write(&pic_clone, "png-impostor").unwrap();
                        Ok(json!({"response": 1}))
                    })
                },
                |_| Ok(()),
            )
            .await
            .unwrap_err();
            assert!(err.contains("during confirmation"), "{err}");
            assert_eq!(fs::read_to_string(&pic).unwrap(), "png-impostor");
        }
    }

    #[tokio::test]
    async fn trash_stages_atomically_rolls_back_on_error_and_omits_dir_permanent_delete() {
        let tmp = TempDir::new().unwrap();
        let root = canonical(tmp.path()).unwrap();
        let trash_dir = root.join("_fixture_trash");
        fs::create_dir(&trash_dir).unwrap();
        let file = root.join("note.txt");
        fs::write(&file, "keep me").unwrap();
        let dir = root.join("folder");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("child.txt"), "nested").unwrap();

        let test_ctx = make_test_ctx();
        let mut state =
            json!({"preferences": {"startDirectory": root, "showDeleteActions": true}, "query": ""});
        let view = test_ctx
            .run(handle(&test_ctx.context, RUN, &json!({}), &mut state, &Value::Null))
            .await
            .unwrap();

        // Directory must NOT offer Permanently Delete even with showDeleteActions=true
        let folder_item = view["root"]["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["props"]["title"].as_str() == Some("folder"))
            .unwrap();
        let folder_action_ids: Vec<&str> = folder_item["props"]["actionIds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            !view["actions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["title"].as_str() == Some("Permanently Delete")
                    && folder_action_ids.contains(&a["id"].as_str().unwrap_or_default())),
            "Directory must not expose Permanently Delete"
        );

        // Even if a directory route is manually invoked with verb=delete, fail closed
        let mut fake_dir_delete =
            invoke_route(&state, &action_id(&view, "Move to Trash", Some("folder")));
        fake_dir_delete["verb"] = json!("delete");
        let dir_err = handle_with_hooks(
            &test_ctx.context,
            ACTION,
            &json!({}),
            &mut state,
            &fake_dir_delete,
            no_confirm,
            |_| Ok(()),
        )
        .await
        .unwrap_err();
        assert!(dir_err.contains("Permanent recursive deletion"), "{dir_err}");

        // Simulated Trash failure rolls back staging directory cleanly
        let trash_route =
            invoke_route(&state, &action_id(&view, "Move to Trash", Some("note.txt")));
        let err = handle_with_hooks(
            &test_ctx.context,
            ACTION,
            &json!({}),
            &mut state,
            &trash_route,
            yes_confirm,
            |staged| {
                assert!(staged
                    .parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with(".tezbar-trash-"));
                Err("simulated trash failure".into())
            },
        )
        .await
        .unwrap_err();
        assert!(err.contains("simulated trash failure"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "keep me");
        assert!(!fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().starts_with(".tezbar-trash-")));

        // Confirmed Trash moves staged item into disposable fixture trash with original name
        let trash_dir_clone = trash_dir.clone();
        let res = handle_with_hooks(
            &test_ctx.context,
            ACTION,
            &json!({}),
            &mut state,
            &trash_route,
            yes_confirm,
            move |p| platform::move_to_fixture_trash(p, &trash_dir_clone),
        )
        .await
        .unwrap();
        assert_eq!(res["message"], "Moved to Trash");
        assert!(!file.exists());
        assert_eq!(
            fs::read_to_string(trash_dir.join("note.txt")).unwrap(),
            "keep me"
        );
        assert!(!fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().starts_with(".tezbar-trash-")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn no_follow_symlink_trash_and_single_leaf_delete_preserve_target() {
        use std::os::unix::fs::symlink;
        let tmp = TempDir::new().unwrap();
        let root = canonical(tmp.path()).unwrap();
        let trash_dir = root.join("_fixture_trash");
        fs::create_dir(&trash_dir).unwrap();
        let real_file = root.join("real.txt");
        fs::write(&real_file, "keep target").unwrap();
        let link1 = root.join("link-trash");
        let link2 = root.join("link-delete");
        symlink("real.txt", &link1).unwrap();
        symlink("real.txt", &link2).unwrap();

        let test_ctx = make_test_ctx();
        let mut state =
            json!({"preferences": {"startDirectory": root, "showDeleteActions": true}, "query": ""});
        let view = test_ctx
            .run(handle(&test_ctx.context, RUN, &json!({}), &mut state, &Value::Null))
            .await
            .unwrap();

        let trash_route =
            invoke_route(&state, &action_id(&view, "Move to Trash", Some("link-trash")));
        let trash_dir_clone = trash_dir.clone();
        let view2 = handle_with_hooks(
            &test_ctx.context,
            ACTION,
            &json!({}),
            &mut state,
            &trash_route,
            yes_confirm,
            move |p| platform::move_to_fixture_trash(p, &trash_dir_clone),
        )
        .await
        .unwrap();
        assert!(!link1.is_symlink());
        assert!(trash_dir.join("link-trash").is_symlink());
        assert_eq!(fs::read_to_string(&real_file).unwrap(), "keep target");

        let delete_route = invoke_route(
            &state,
            &action_id(&view2, "Permanently Delete", Some("link-delete")),
        );
        let res = handle_with_hooks(
            &test_ctx.context,
            ACTION,
            &json!({}),
            &mut state,
            &delete_route,
            yes_confirm,
            |_| Ok(()),
        )
        .await
        .unwrap();
        assert_eq!(res["message"], "Deleted");
        assert!(!link2.is_symlink());
        assert_eq!(fs::read_to_string(&real_file).unwrap(), "keep target");
    }

    #[tokio::test]
    async fn rejects_parent_directory_swap_during_confirmation() {
        let tmp = TempDir::new().unwrap();
        let root = canonical(tmp.path()).unwrap();
        let subdir = root.join("work");
        fs::create_dir(&subdir).unwrap();
        let victim = subdir.join("target.txt");
        fs::write(&victim, "original-dir-file").unwrap();
        let moved_subdir = root.join("work-moved");

        let test_ctx = make_test_ctx();
        let mut state = json!({"preferences": {"startDirectory": subdir}, "query": ""});
        let view = test_ctx
            .run(handle(&test_ctx.context, RUN, &json!({}), &mut state, &Value::Null))
            .await
            .unwrap();

        let trash_route =
            invoke_route(&state, &action_id(&view, "Move to Trash", Some("target.txt")));
        let subdir_clone = subdir.clone();
        let moved_clone = moved_subdir.clone();
        let err = handle_with_hooks(
            &test_ctx.context,
            ACTION,
            &json!({}),
            &mut state,
            &trash_route,
            move |_, _| {
                Box::pin(async move {
                    fs::rename(&subdir_clone, &moved_clone).unwrap();
                    fs::create_dir(&subdir_clone).unwrap();
                    fs::write(subdir_clone.join("target.txt"), "impostor-in-new-dir").unwrap();
                    Ok(json!({"response": 1}))
                })
            },
            |_| panic!("trash should never be called when parent directory changed"),
        )
        .await
        .unwrap_err();
        assert!(err.contains("changed"), "{err}");
        assert_eq!(
            fs::read_to_string(subdir.join("target.txt")).unwrap(),
            "impostor-in-new-dir"
        );
        assert_eq!(
            fs::read_to_string(moved_subdir.join("target.txt")).unwrap(),
            "original-dir-file"
        );
    }
}
