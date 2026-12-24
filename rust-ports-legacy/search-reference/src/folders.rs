use super::*;
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};
use walkdir::{DirEntry, WalkDir};

const STORE: &str = "folder-pins";
const SCOPES: [(&str, &str); 2] = [("root", "Search Root"), ("pinned", "Pinned")];

struct ScanCancellation(Arc<AtomicBool>);

impl Drop for ScanCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn folder_root(prefs: &Value) -> Result<PathBuf, String> {
    let configured = text(prefs, "searchRoot").trim();
    let root = if configured.is_empty() {
        dirs::home_dir().ok_or("Set a search root in Folder Search preferences")?
    } else {
        PathBuf::from(configured)
    };
    if !root.is_absolute() || !root.is_dir() {
        return Err("Search root must be an existing absolute directory".into());
    }
    Ok(root)
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn searchable(entry: &DirEntry, library: &Path, filter_library: bool, clouds: &[PathBuf]) -> bool {
    if entry.depth() == 0 {
        return true;
    }
    if !entry.file_type().is_dir() || entry.metadata().is_ok_and(|m| is_link(&m)) {
        return false;
    }
    let name = entry.file_name().to_string_lossy();
    if name.starts_with('.') {
        return false;
    }
    if filter_library && entry.path().starts_with(library) {
        return entry.path() == library || clouds.iter().any(|p| entry.path().starts_with(p));
    }
    true
}

fn scan(
    root: PathBuf,
    query: String,
    browse: bool,
    filter_library: bool,
    limit: usize,
    cancelled: &AtomicBool,
) -> (Vec<String>, bool) {
    let library = root.join("Library");
    let clouds = [
        library.join("CloudStorage"),
        library.join("Mobile Documents"),
    ];
    let max_depth = if browse { 1 } else { usize::MAX };
    let walker = WalkDir::new(&root)
        .follow_links(false)
        .follow_root_links(false)
        .sort_by_file_name()
        .max_depth(max_depth)
        .into_iter()
        .filter_entry(|entry| searchable(entry, &library, filter_library, &clouds));
    let tokens: Vec<_> = query.split_whitespace().collect();
    let start = Instant::now();
    let mut result = Vec::new();
    for (i, entry) in walker.enumerate() {
        if cancelled.load(Ordering::Relaxed)
            || i >= 100_000
            || start.elapsed() > Duration::from_secs(5)
        {
            return (result, true);
        }
        let Ok(entry) = entry else {
            continue;
        };
        if entry.depth() == 0 || entry.path() == library && filter_library {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if tokens.iter().all(|token| name.contains(token)) {
            if result.len() == limit {
                return (result, true);
            }
            if let Some(path) = entry.path().to_str() {
                result.push(path.to_owned());
            }
        }
    }
    (result, false)
}

fn name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    (act, value): Action,
) -> CoreResult {
    let prefs = &payload["preferences"];
    if operation == RUN {
        state["root"] = json!(folder_root(prefs)?);
        state["query"] = json!(text(payload, "searchText"));
        state["scope"] = json!("root");
        state["parents"] = json!([]);
    } else if operation == SEARCH {
        state["query"] = payload["searchText"].clone();
    } else {
        match act.as_str() {
            "open" | "copy" | "reveal" => return effect(ctx, &act, &value).await,
            "quicklink" => {
                ctx.host(
                    "host.quicklinks.create",
                    json!({"link":value,"name":name(&value)}),
                )
                .await?;
                return Ok(sdk::unchanged());
            }
            "move" => {
                return move_selection(ctx, &value, prefs["openFolderAfterMove"] != false).await
            }
            "scope" => {
                let scope = text(&payload["formValues"], "value");
                if !SCOPES.iter().any(|(id, _)| *id == scope) {
                    return Err("Unknown folder scope".into());
                }
                state["scope"] = json!(scope);
                state["parents"] = json!([]);
            }
            "enter" => {
                let previous_query = state["query"].clone();
                let parents = state["parents"]
                    .as_array_mut()
                    .ok_or("Missing folder navigation")?;
                if parents.len() >= 32 {
                    return Err("Folder navigation limit reached".into());
                }
                parents.push(json!({"path":value,"previousQuery":previous_query}));
                state["query"] = json!("");
            }
            "back" => {
                let previous = state["parents"]
                    .as_array_mut()
                    .ok_or("Missing folder navigation")?
                    .pop()
                    .ok_or("No parent view")?;
                state["query"] = previous["previousQuery"].clone();
            }
            "details" => state["details"] = json!(state["details"] != true),
            "pin" | "unpin" | "up" | "down" => {
                sdk::update_store(ctx, STORE, move |data| {
                    let mut pins = strings(&data["paths"]);
                    match act.as_str() {
                        "pin" if !pins.contains(&value) => {
                            if pins.len() >= 100 {
                                return Err("Unpin a folder before adding another".into());
                            }
                            pins.push(value);
                        }
                        "unpin" => pins.retain(|path| path != &value),
                        "up" | "down" => {
                            if let Some(i) = pins.iter().position(|path| path == &value) {
                                let next = if act == "up" {
                                    i.saturating_sub(1)
                                } else {
                                    (i + 1).min(pins.len() - 1)
                                };
                                pins.swap(i, next);
                            }
                        }
                        _ => {}
                    }
                    data["paths"] = json!(pins);
                    Ok(())
                })
                .await?;
            }
            _ => return Err("Unsupported Folder Search action".into()),
        }
    }

    let pins = strings(&sdk::read_store(ctx, STORE).await?["paths"]);
    let parents = state["parents"]
        .as_array()
        .ok_or("Missing folder navigation")?;
    let browse = !parents.is_empty();
    let query = text(state, "query").trim().to_lowercase();
    let pinned = !browse && (state["scope"] == "pinned" || query.is_empty());
    let (matches, limited) = if pinned {
        (
            pins.iter()
                .filter(|path| name(path).to_lowercase().contains(&query))
                .cloned()
                .collect(),
            false,
        )
    } else {
        let root = PathBuf::from(
            parents
                .last()
                .and_then(|entry| entry["path"].as_str())
                .unwrap_or_else(|| text(state, "root")),
        );
        let limit = text(prefs, "maxResults")
            .parse::<usize>()
            .unwrap_or(250)
            .clamp(1, 250);
        let filter = prefs["filterLibraryFolders"] != false && !browse && cfg!(target_os = "macos");
        let cancellation = ScanCancellation(Arc::new(AtomicBool::new(false)));
        let token = cancellation.0.clone();
        tokio::task::spawn_blocking(move || scan(root, query, browse, filter, limit, &token))
            .await
            .map_err(|_| "Folder scan stopped unexpectedly")?
    };

    let mut view = View::default();
    let mut props = list_props("Search folders…", text(state, "query"));
    let scope = view.callback("scope", "");
    props["searchBarAccessory"] = node(
        "List.Dropdown",
        json!({"tooltip":"Scope","value":state["scope"],"actionId":scope}),
        SCOPES
            .iter()
            .map(|(id, title)| option("List.Dropdown.Item", id, title))
            .collect(),
    );
    let mut rows = Vec::new();
    if browse {
        let back = view.action("Back to Parent View", "back", "");
        props["backActionId"] = json!(back);
        rows.push(row("List", "back", "Back to Parent View", "", vec![back]));
    }
    let details = state["details"] != false;
    for path in matches {
        let folder = name(&path);
        let move_items = view.action("Move Selected Files Here", "move", &path);
        let open = view.action("Open Folder", "open", &path);
        let mut ids = if command == "move" {
            vec![move_items, open]
        } else {
            vec![open, move_items]
        };
        ids.extend([
            view.action("Enter Folder", "enter", &path),
            view.action("Reveal in File Manager", "reveal", &path),
            view.action("Copy Path", "copy", &path),
            view.action("Copy Name", "copy", folder),
            view.action("Create Quicklink", "quicklink", &path),
            view.action("Toggle Path Details", "details", ""),
        ]);
        if let Some(parent) = Path::new(&path).parent().and_then(Path::to_str) {
            ids.push(view.action("Enclosing Folder", "enter", parent));
        }
        if let Some(index) = pins.iter().position(|pin| pin == &path) {
            ids.push(view.action("Unpin", "unpin", &path));
            if pinned && index > 0 {
                ids.push(view.action("Move Pin Up", "up", &path));
            }
            if pinned && index + 1 < pins.len() {
                ids.push(view.action("Move Pin Down", "down", &path));
            }
        } else {
            ids.push(view.action("Pin", "pin", &path));
        }
        rows.push(row(
            "List",
            &path,
            folder,
            if details { &path } else { "" },
            ids,
        ));
    }
    if rows.is_empty() {
        rows.push(empty(
            "List",
            if pinned && text(state, "query").trim().is_empty() {
                "No pinned folders. Search to find a folder."
            } else {
                "No matching folders"
            },
        ));
    }
    if limited {
        rows.push(row(
            "List",
            "limit",
            "Search limit reached",
            "Narrow the query or choose a smaller search root",
            vec![],
        ));
    }
    let title = if command == "move" {
        "Move to a Folder"
    } else {
        "Search Folders"
    };
    Ok(view.finish(state, title, node("List", props, rows)))
}

async fn move_selection(ctx: &ExtensionContext, path: &str, open_after: bool) -> CoreResult {
    let selected = ctx
        .host(
            "host.selection.read",
            json!({"kind":"files","includeDirectories":true}),
        )
        .await?;
    let selected = selected
        .as_array()
        .ok_or("Invalid file selection response")?;
    if selected.is_empty() || selected.len() > 128 || selected.iter().any(|path| !path.is_string())
    {
        return Err("Select up to 128 files or folders in your file manager".into());
    }
    let sources = strings(&Value::Array(selected.clone()));
    let target = path.to_owned();
    let count = sources.len();
    tokio::task::spawn_blocking(move || move_paths(&sources, Path::new(&target)))
        .await
        .map_err(|_| "Move operation stopped unexpectedly")??;
    if open_after {
        effect(ctx, "open", path).await.map_err(|error| {
            format!("Moved {count} item(s). Could not open the destination: {error}")
        })?;
    }
    Ok(sdk::no_view(&format!("Moved {count} item(s)")))
}

fn move_paths(sources: &[String], target: &Path) -> Result<(), String> {
    fn comparable(path: &Path) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(path.to_string_lossy().to_lowercase())
        } else {
            path.to_owned()
        }
    }
    if !target.is_dir() || fs::symlink_metadata(target).is_ok_and(|m| is_link(&m)) {
        return Err("Select an existing destination directory".into());
    }
    let target = target.canonicalize().map_err(|e| e.to_string())?;
    let mut moves = Vec::new();
    let mut seen = HashSet::new();
    for source in sources {
        let source = Path::new(source);
        if !source.is_absolute() {
            return Err("File manager returned a relative source path".into());
        }
        let meta = fs::symlink_metadata(source).map_err(|e| e.to_string())?;
        if is_link(&meta) {
            return Err("Select regular files or directories to move".into());
        }
        let source = source.canonicalize().map_err(|e| e.to_string())?;
        let name = source.file_name().ok_or("A volume root cannot be moved")?;
        let destination = target.join(name);
        if comparable(&destination) == comparable(&source)
            || comparable(&target).starts_with(comparable(&source))
        {
            return Err("An item is already in the destination or contains it".into());
        }
        match fs::symlink_metadata(&destination) {
            Ok(_) => {
                return Err(format!(
                    "Destination already contains {}",
                    name.to_string_lossy()
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        if !seen.insert(comparable(&destination)) {
            return Err("Selected items have conflicting names".into());
        }
        moves.push((source, destination));
    }
    for (i, (source, _)) in moves.iter().enumerate() {
        if moves
            .iter()
            .enumerate()
            .any(|(j, (other, _))| i != j && comparable(other).starts_with(comparable(source)))
        {
            return Err("Selection contains both an ancestor and a descendant".into());
        }
    }
    for (i, (source, destination)) in moves.iter().enumerate() {
        if let Err(error) = rename_no_replace(source, destination) {
            let mut failed = 0;
            for (old, new) in moves[..i].iter().rev() {
                if rename_no_replace(new, old).is_err() {
                    failed += 1;
                }
            }
            return Err(if failed == 0 {
                format!("Move failed: {error}. Earlier moves were rolled back.")
            } else {
                format!("Move failed: {error}. {failed} item(s) could not be moved back.")
            });
        }
    }
    Ok(())
}

#[cfg(windows)]
fn rename_no_replace(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileW(source: *const u16, target: *const u16) -> i32;
    }
    let source: Vec<_> = source.as_os_str().encode_wide().chain([0]).collect();
    let target: Vec<_> = target.as_os_str().encode_wide().chain([0]).collect();
    // Both arguments are live, NUL-terminated buffers. MoveFileW fails if the destination exists.
    if unsafe { MoveFileW(source.as_ptr(), target.as_ptr()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn rename_no_replace(source: &Path, target: &Path) -> io::Result<()> {
    use std::{
        ffi::{c_char, CString},
        os::unix::ffi::OsStrExt,
    };
    extern "C" {
        fn renamex_np(source: *const c_char, target: *const c_char, flags: u32) -> i32;
    }
    const RENAME_EXCL: u32 = 4;
    let source = CString::new(source.as_os_str().as_bytes())?;
    let target = CString::new(target.as_os_str().as_bytes())?;
    // Both paths are live C strings. RENAME_EXCL prevents a replacement at the destination.
    if unsafe { renamex_np(source.as_ptr(), target.as_ptr(), RENAME_EXCL) } != 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn rename_no_replace(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Move is supported on Windows and macOS",
    ))
}
