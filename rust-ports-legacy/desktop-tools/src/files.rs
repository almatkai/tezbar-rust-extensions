use crate::{checked, list, node, row, text, View, ACTION, REFRESH, RUN, SEARCH};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde_json::{json, Value};
use std::fs::{self, Metadata, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const PAGE_SIZE: usize = 100;

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if operation == RUN {
        let configured = text(&state["preferences"], "startDirectory");
        let start = payload["launchContext"]["path"]
            .as_str()
            .filter(|path| !path.is_empty())
            .unwrap_or(configured);
        state["directory"] = json!(directory(&expand(if start.is_empty() {
            "~"
        } else {
            start
        })?)?);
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
    let name = value.as_str().unwrap_or_default();
    let selected_path = || leaf(&current, name);
    match verb {
        "browse" => {
            let next = directory(&selected_path()?)?;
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
            navigate(state, directory(parent)?);
        }
        "jump" | "create-file" | "create-directory" | "rename" => {
            state["form"] = json!({"verb":verb,"name":name});
            return form(state);
        }
        "submit" => {
            let verb = text(&state["form"], "verb");
            let previous = text(&state["form"], "name");
            let input = text(&payload["formValues"], "name");
            let current = checked_directory(&current)?;
            match verb {
                "jump" => {
                    let next = directory(&expand(input)?)?;
                    state["ancestors"] = json!([]);
                    navigate(state, next);
                }
                "create-file" => {
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(leaf(&current, input)?)
                        .map_err(|error| format!("Could not create file: {error}"))?;
                }
                "create-directory" => {
                    fs::create_dir(leaf(&current, input)?)
                        .map_err(|error| format!("Could not create folder: {error}"))?;
                }
                "rename" if input != previous => {
                    let from = leaf(&current, previous)?;
                    let to = leaf(&current, input)?;
                    rename_exclusive(&from, &to)
                        .map_err(|error| format!("Could not rename: {error}"))?;
                }
                "rename" => (),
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
            let target = selected_path()?;
            let apps = ctx.host("host.apps.list", json!({})).await?;
            let apps = apps
                .as_array()
                .ok_or("Could not list installed applications")?;
            state["picker"] = json!({"target":target,"apps":apps});
            state["query"] = json!("");
            return render_picker(state);
        }
        "open-with" => {
            let app_path = value.as_str().ok_or("Invalid application path")?;
            let reply = ctx
                .host(
                    "host.shell.openWithApp",
                    json!({
                        "path":state["picker"]["target"],"appPath":app_path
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
            let cloud = home()?.join("Library/Mobile Documents/com~apple~CloudDocs");
            let next = directory(&cloud)?;
            state["ancestors"]
                .as_array_mut()
                .ok_or("Missing navigation history")?
                .push(json!(current));
            navigate(state, next);
        }
        "open" | "open-current" | "reveal" | "copy" | "copy-original" | "quicklink" => {
            let path = if verb == "open-current" {
                current
            } else {
                selected_path()?
            };
            return file_effect(ctx, verb, &path).await;
        }
        "preview" | "wallpaper" => return mac_file_effect(ctx, verb, &selected_path()?).await,
        "trash" | "delete" => {
            let path = selected_path()?;
            let confirmed = remove(ctx, &current, &path, verb == "trash").await?;
            if !confirmed {
                return Ok(sdk::unchanged());
            }
            let mut result = render(state)?;
            result["message"] = json!(if verb == "trash" {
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

fn navigate(state: &mut Value, next: PathBuf) {
    state["directory"] = json!(next);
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

fn canonical(path: &Path) -> io::Result<PathBuf> {
    let resolved = fs::canonicalize(path)?;
    #[cfg(windows)]
    if let Some(value) = resolved.to_str() {
        if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{unc}")));
        }
        if let Some(drive) = value
            .strip_prefix(r"\\?\")
            .filter(|p| p.as_bytes().get(1) == Some(&b':'))
        {
            return Ok(PathBuf::from(drive));
        }
    }
    Ok(resolved)
}

fn directory(path: &Path) -> Result<PathBuf, String> {
    let path = canonical(path).map_err(|error| format!("Could not open directory: {error}"))?;
    if !path.is_dir() || path.to_str().is_none() {
        return Err("The path must be a directory with a Unicode name".into());
    }
    Ok(path)
}

fn checked_directory(path: &Path) -> Result<PathBuf, String> {
    if directory(path)? != path {
        return Err("The current directory changed. Reopen it before modifying files".into());
    }
    Ok(path.to_owned())
}

fn leaf(parent: &Path, name: &str) -> Result<PathBuf, String> {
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
    Ok(parent.join(name))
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
        json!({"id":"name","title":field,"defaultValue":name,"required":true}),
        vec![],
    );
    Ok(view.finish(
        state,
        title,
        node("Form", json!({"submitActionId":submit}), vec![input]),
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
    metadata: Metadata,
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

#[cfg(windows)]
fn hidden(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 2 != 0
}

#[cfg(target_os = "macos")]
fn hidden(metadata: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    metadata.st_flags() & libc::UF_HIDDEN != 0
}

#[cfg(not(any(windows, target_os = "macos")))]
fn hidden(_: &Metadata) -> bool {
    false
}

#[cfg(unix)]
fn permissions(metadata: &Metadata) -> String {
    use std::os::unix::fs::PermissionsExt;
    format!("{:03o}", metadata.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn permissions(metadata: &Metadata) -> String {
    if metadata.permissions().readonly() {
        "Read-only"
    } else {
        "Writable"
    }
    .into()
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
    let query = text(state, "query").to_owned();
    let folded_query = query.to_lowercase();
    let prefs = &state["preferences"];
    let matchers = matchers(&current, prefs);
    let directory_entries =
        fs::read_dir(&current).map_err(|error| format!("Could not read directory: {error}"))?;
    let mut entries = Vec::new();
    for item in directory_entries.filter_map(Result::ok) {
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if prefs["showDots"] != true && name.starts_with('.') {
            continue;
        }
        let path = item.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if prefs["showHiddenFiles"] != true && hidden(&metadata) {
            continue;
        }
        let link = metadata.is_symlink();
        let target = link.then(|| fs::metadata(&path).ok()).flatten();
        let directory = target.as_ref().unwrap_or(&metadata).is_dir();
        let broken = link && target.is_none();
        if !(link || directory || metadata.is_file()) || ignored(&matchers, &path, directory) {
            continue;
        }
        if !name.to_lowercase().contains(&folded_query)
            && !(prefs["searchByPermissions"] == true
                && permissions(&metadata)
                    .to_lowercase()
                    .contains(&folded_query))
        {
            continue;
        }
        entries.push(Entry {
            name,
            path,
            metadata,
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

    let mut view = View::default();
    let mut navigation = vec![
        view.action("Create File", "create-file", Value::Null),
        view.action("Create Directory", "create-directory", Value::Null),
        view.action("Go to Directory", "jump", Value::Null),
        view.action("Open in File Browser", "open-current", Value::Null),
        view.action("Refresh", "refresh", Value::Null),
    ];
    if current.parent().is_some() || state["ancestors"].as_array().is_some_and(|v| !v.is_empty()) {
        navigation.insert(0, view.action("Go to Parent", "parent", Value::Null));
    }
    let mut rows = vec![row(
        "directory-tools",
        "Directory Actions",
        &current.to_string_lossy(),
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
            .map(|entry| entry_row(&mut view, entry, prefs)),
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
            rows.push(node("List.Item", json!({"id":"refine","title":"Refine Search","subtitle":"Showing the first 400 matches"}), vec![]));
        }
    }
    if entries.is_empty() {
        rows.push(node(
            "List.Item",
            json!({"id":"empty","title":"No matching files or folders"}),
            vec![],
        ));
    }
    let root = list(&format!("Search in {}", current.display()), &query, rows);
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

fn entry_row(view: &mut View, entry: &Entry, prefs: &Value) -> Value {
    let mut details = vec![];
    if entry.broken {
        details.push("Broken symbolic link".into());
    } else if entry.link {
        details.push("Symbolic link".into());
    } else if entry.directory {
        details.push("Directory".into());
    }
    if prefs["showFileSize"] != false && !entry.directory && !entry.broken {
        details.push(size(entry.metadata.len()));
    }
    if prefs["showFilePermissions"] == true {
        details.push(permissions(&entry.metadata));
    }
    let mut actions = Vec::new();
    if entry.directory {
        actions.push(view.action("Open Directory", "browse", json!(entry.name)));
    } else if !entry.broken {
        actions.push(view.action("Open File", "open", json!(entry.name)));
    }
    actions.push(view.action("Reveal in File Browser", "reveal", json!(entry.name)));
    actions.push(view.action("Copy Path", "copy", json!(entry.name)));
    if !entry.broken {
        actions.push(view.action("Open With", "pick-app", json!(entry.name)));
    }
    if cfg!(target_os = "macos") && !entry.broken {
        actions.push(view.action("Quick Look", "preview", json!(entry.name)));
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
            actions.push(view.action("Set as Wallpaper", "wallpaper", json!(entry.name)));
        }
    }
    if entry.link && !entry.broken {
        actions.push(view.action("Copy Original Path", "copy-original", json!(entry.name)));
    }
    if entry.directory {
        actions.push(view.action(
            "Create Quicklink to Directory",
            "quicklink",
            json!(entry.name),
        ));
    }
    actions.push(view.action("Rename", "rename", json!(entry.name)));
    actions.push(view.action("Move to Trash", "trash", json!(entry.name)));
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
    if prefs["showDeleteActions"] == true {
        actions.push(view.action("Permanently Delete", "delete", json!(entry.name)));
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

async fn file_effect(ctx: &ExtensionContext, verb: &str, path: &Path) -> CoreResult {
    let target = path.to_str().ok_or("The path is not Unicode")?;
    let reply = match verb {
        "open" | "open-current" => sdk::open(ctx, target).await?,
        "copy" => sdk::copy(ctx, target).await?,
        "copy-original" => {
            let original =
                canonical(path).map_err(|error| format!("Could not resolve link: {error}"))?;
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
            ctx.host(
                "host.quicklinks.create",
                json!({"name":format!("Open {name}"),"link":link.as_str()}),
            )
            .await?
        }
        "reveal" => {
            ctx.host("host.shell.reveal", json!({"path":target}))
                .await?
        }
        _ => return Err("Unknown file effect".into()),
    };
    checked(reply, "Tezbar could not complete the file action")?;
    Ok(sdk::unchanged())
}

async fn mac_file_effect(ctx: &ExtensionContext, verb: &str, path: &Path) -> CoreResult {
    if !cfg!(target_os = "macos") {
        return Err("This action requires macOS".into());
    }
    if verb == "wallpaper" {
        let reply = ctx.host("host.dialog.confirm", json!({
            "title":"Set as wallpaper?", "message":path, "buttons":["Cancel","Set Wallpaper"]
        })).await?;
        if reply["response"] != 1 {
            return Ok(sdk::unchanged());
        }
        const SCRIPT: &str = "on run argv\ntell application \"System Events\" to tell every desktop to set picture to (POSIX file (item 1 of argv))\nend run";
        crate::shottr::run_system(
            "/usr/bin/osascript",
            &[
                "-e".as_ref(),
                SCRIPT.as_ref(),
                "--".as_ref(),
                path.as_os_str(),
            ],
        )
        .await?;
    } else {
        tokio::process::Command::new("/usr/bin/qlmanage")
            .arg("-p")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|error| format!("Could not start Quick Look: {error}"))?;
    }
    Ok(sdk::unchanged())
}

async fn remove(
    ctx: &ExtensionContext,
    parent: &Path,
    path: &Path,
    to_trash: bool,
) -> Result<bool, String> {
    let checked_parent = checked_directory(parent)?;
    let parent_identity = identity(&checked_parent)
        .map_err(|error| format!("Could not inspect directory: {error}"))?;
    let item_identity =
        identity(path).map_err(|error| format!("Could not inspect item: {error}"))?;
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
    let reply = ctx.host("host.dialog.confirm", json!({
        "title":format!("{label}?"),"message":message,"type":"warning","buttons":["Cancel",label]
    })).await?;
    if reply["response"] != 1 {
        return Ok(false);
    }
    checked_directory(parent)?;
    if identity(parent).ok() != Some(parent_identity) || identity(path).ok() != Some(item_identity)
    {
        return Err("The selected item or its directory changed during confirmation".into());
    }
    if to_trash {
        move_to_trash(path).map_err(|error| {
            format!("Could not move item to the operating system Trash: {error}")
        })?;
    } else {
        let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
        if metadata.is_dir() {
            fs::remove_dir_all(path)
        } else {
            remove_leaf(path, &metadata)
        }
        .map_err(|error| format!("Could not permanently delete item: {error}"))?;
    }
    Ok(true)
}

fn move_to_trash(path: &Path) -> Result<(), trash::Error> {
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut context = trash::TrashContext::new();
        context.set_delete_method(DeleteMethod::NsFileManager);
        context.delete(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        trash::delete(path)
    }
}

fn remove_leaf(path: &Path, _metadata: &Metadata) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if _metadata.file_type().is_symlink_dir() {
            return fs::remove_dir(path);
        }
    }
    fs::remove_file(path)
}

#[cfg(unix)]
fn identity(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let info = fs::symlink_metadata(path)?;
    Ok((info.dev(), info.ino()))
}

#[cfg(windows)]
#[path = "files_windows.rs"]
mod windows;
#[cfg(windows)]
use windows::{identity, rename_exclusive};

#[cfg(unix)]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // Both arguments are absolute, NUL-terminated paths valid for the call.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
