use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, Metadata, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};
use tezbar_extension_sdk::{no_view, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_system_port_support::{action, item, list, load, save, serve, unsupported};

const MANAGE: &str = "manage-downloads";
const COMMANDS: &[&str] = &[
    MANAGE,
    "open-latest-download",
    "copy-latest-download",
    "paste-latest-download",
    "show-latest-download",
    "delete-latest-download",
    "toggle-deletion-behavior",
];
const LIMIT: usize = 150;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Entry {
    name: String,
    directory: bool,
    length: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    accessed: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl Entry {
    fn from_metadata(name: String, meta: Metadata) -> Option<Self> {
        if meta.file_type().is_symlink() || !(meta.is_file() || meta.is_dir()) {
            return None;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return None;
            }
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            name,
            directory: meta.is_dir(),
            length: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            accessed: meta.accessed().ok(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino()),
        })
    }

    fn checked_path(&self, root: &Path) -> Result<PathBuf, String> {
        let path = root.join(&self.name);
        let metadata = fs::symlink_metadata(&path).map_err(|_| "Download no longer exists")?;
        let mut current = Self::from_metadata(self.name.clone(), metadata);
        if let Some(current) = &mut current {
            // A file can be read between listing and action without being replaced.
            current.accessed = self.accessed;
        }
        if current.as_ref() != Some(self) || canonical(&path)?.parent() != Some(root) {
            return Err("The download changed. Refresh before trying again.".into());
        }
        Ok(path)
    }
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    dunce::canonicalize(path).map_err(|error| format!("Cannot resolve the downloads path: {error}"))
}

fn root(prefs: &Value) -> Result<PathBuf, String> {
    let provided = prefs["downloadsFolder"].as_str().filter(|p| !p.is_empty());
    let path = match provided {
        Some(path) => PathBuf::from(path),
        None => dirs::download_dir().ok_or("Set the Downloads Folder preference")?,
    };
    if !path.is_absolute() {
        return Err("Downloads Folder must be an absolute path".into());
    }
    let root = canonical(&path)?;
    if !root.is_dir() {
        return Err("Downloads Folder must be a directory".into());
    }
    Ok(root)
}

#[derive(Clone, Copy)]
enum Order {
    Modified,
    Created,
    Accessed,
}
impl Order {
    fn parse(value: &Value) -> Result<Self, String> {
        match value.as_str() {
            None | Some("modifiedTime") => Ok(Self::Modified),
            Some("createTime" | "birthTime") => Ok(Self::Created),
            Some("addTime") => Ok(Self::Accessed),
            Some(_) => Err("Unknown file order".into()),
        }
    }

    fn time(self, entry: &Entry) -> Option<SystemTime> {
        match self {
            Self::Modified => entry.modified,
            Self::Created => entry.created,
            Self::Accessed => entry.accessed,
        }
    }
}

fn scan(root: &Path, query: &str, show_hidden: bool, order: Order) -> Result<Vec<Entry>, String> {
    let query = query.trim().to_lowercase();
    let mut entries = Vec::new();
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if (!show_hidden && name.starts_with('.')) || !name.to_lowercase().contains(&query) {
            continue;
        }
        let metadata = match fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.to_string()),
        };
        #[cfg(windows)]
        if !show_hidden {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 2 != 0 {
                continue;
            }
        }
        if let Some(value) = Entry::from_metadata(name, metadata) {
            entries.push(value);
        }
    }
    if !entries.is_empty() && entries.iter().all(|entry| order.time(entry).is_none()) {
        return Err("The selected timestamp is unavailable for this folder".into());
    }
    entries.sort_unstable_by(|a, b| {
        order
            .time(b)
            .cmp(&order.time(a))
            .then_with(|| a.name.cmp(&b.name))
    });
    entries.truncate(LIMIT);
    Ok(entries)
}

#[derive(Default, Deserialize, Serialize)]
struct Settings {
    permanently_delete: Option<bool>,
}

fn deletion_mode(ctx: &ExtensionContext, prefs: &Value, toggle: bool) -> Result<bool, String> {
    let dir = &ctx.paths.data_dir;
    let configured = prefs["deletionBehavior"] == "permaDel";
    let path = dir.join("deletion.json");
    if !toggle {
        let current: Settings = load(&path)?;
        return Ok(current.permanently_delete.unwrap_or(configured));
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("deletion.lock"))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    let previous: Settings = load(&path)?;
    let updated = !previous.permanently_delete.unwrap_or(configured);
    save(
        &path,
        &Settings {
            permanently_delete: Some(updated),
        },
    )?;
    Ok(updated)
}

#[derive(Clone, Copy)]
enum Effect {
    Open,
    Copy,
    Paste,
    Reveal,
    Delete,
}
impl Effect {
    fn parse(id: &str) -> Result<Self, String> {
        match id {
            "open" | "open-latest-download" => Ok(Self::Open),
            "copy" | "copy-latest-download" => Ok(Self::Copy),
            "paste" | "paste-latest-download" => Ok(Self::Paste),
            "reveal" | "show-latest-download" => Ok(Self::Reveal),
            "delete" | "delete-latest-download" => Ok(Self::Delete),
            _ => Err("Unknown downloads action".into()),
        }
    }

    fn actions() -> [(&'static str, &'static str); 5] {
        [
            ("open", "Open"),
            ("copy", "Copy File"),
            ("paste", "Paste File"),
            ("reveal", "Reveal in File Manager"),
            ("delete", "Delete"),
        ]
    }
}

async fn host_effect(ctx: &ExtensionContext, method: &str, args: Value) -> Result<(), String> {
    let reply = ctx.host(method, args).await?;
    if reply == true || reply["ok"] == true {
        return Ok(());
    }
    Err(reply["error"]
        .as_str()
        .or_else(|| reply["message"].as_str())
        .unwrap_or("Desktop action did not succeed")
        .into())
}

async fn apply(
    ctx: &ExtensionContext,
    root: &Path,
    entry: &Entry,
    effect: Effect,
    prefs: &Value,
) -> Result<&'static str, String> {
    let path = entry.checked_path(root)?;
    match effect {
        Effect::Open => host_effect(ctx, "host.shell.open", json!({"target":path})).await?,
        Effect::Reveal => host_effect(ctx, "host.shell.reveal", json!({"path":path})).await?,
        Effect::Copy | Effect::Paste => {
            if entry.directory {
                return Err("File clipboard actions require a regular file".into());
            }
            host_effect(ctx, "host.clipboard.writeFiles", json!({"paths":[path]})).await?;
            if matches!(effect, Effect::Paste) {
                host_effect(ctx, "host.clipboard.paste", json!({})).await?;
            }
        }
        Effect::Delete => {
            let permanent = deletion_mode(ctx, prefs, false)?;
            if permanent && entry.directory {
                return Err("Use Trash mode to delete a folder".into());
            }
            let name = if prefs["showDeletingFilename"] == false {
                "this download"
            } else {
                &entry.name
            };
            let prompt = if permanent {
                "Permanently delete"
            } else {
                "Move to Trash"
            };
            let reply = ctx.host("host.dialog.confirm", json!({
                "title":prompt,"message":format!("{prompt} {name}?"),"buttons":["Cancel",prompt],"type":"warning"
            })).await?;
            match reply["response"].as_u64() {
                Some(0) => return Ok("Cancelled"),
                Some(1) => {}
                _ => return Err("Missing explicit deletion confirmation".into()),
            }
            let path = entry.checked_path(root)?;
            if permanent {
                fs::remove_file(&path).map_err(|e| e.to_string())?;
            } else {
                trash::delete(path).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(match effect {
        Effect::Open => "Opened download",
        Effect::Reveal => "Revealed download",
        Effect::Copy => "Copied download",
        Effect::Paste => "Pasted download",
        Effect::Delete => "Deleted download",
    })
}

#[derive(Deserialize, Serialize)]
struct Listing {
    root: PathBuf,
    entries: Vec<Entry>,
    query: String,
    generation: u64,
}

impl Listing {
    fn render(&self, prefs: &Value, message: Option<&str>) -> Value {
        let mut actions = Vec::new();
        let mut rows = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let mut ids = Vec::new();
            let mut available = Effect::actions();
            if prefs["primaryAction"] == "copy" && !entry.directory {
                available.swap(0, 1);
            }
            for (verb, label) in available {
                if entry.directory && matches!(verb, "copy" | "paste") {
                    continue;
                }
                let id = format!("{}:{index}:{verb}", self.generation);
                actions.push(action(&id, label));
                ids.push(id);
            }
            rows.push(item(
                &format!("download-{index}"),
                &entry.name,
                if entry.directory { "Folder" } else { "File" },
                &ids.iter().map(String::as_str).collect::<Vec<_>>(),
            ));
        }
        if rows.is_empty() {
            rows.push(item("empty", "No Downloads Found", "", &[]));
        }
        let mut view = list("Manage Downloads", rows, actions, None);
        view["root"]["props"]["searchBarPlaceholder"] = json!("Search downloads");
        if let Some(message) = message {
            view["message"] = json!(message);
        }
        view
    }

    async fn handle(
        ctx: &ExtensionContext,
        op: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        let prefs = &payload["preferences"];
        let root = root(prefs)?;
        let old: Option<Self> = if op == "extension:run-command" {
            None
        } else {
            Some(serde_json::from_value(state.clone()).map_err(|e| e.to_string())?)
        };
        let mut message = None;
        if op == "extension:invoke-action" {
            let old = old.as_ref().ok_or("No downloads were listed")?;
            if old.root != root {
                return Err("Downloads Folder changed. Reopen the command.".into());
            }
            let id = payload["actionId"]
                .as_str()
                .ok_or("Missing downloads action")?;
            let prefix = format!("{}:", old.generation);
            let (index, verb) = id
                .strip_prefix(&prefix)
                .and_then(|s| s.split_once(':'))
                .ok_or("Stale downloads action")?;
            let index = index
                .parse::<usize>()
                .map_err(|_| "Invalid download index")?;
            let entry = old
                .entries
                .get(index)
                .ok_or("Download was not in this listing")?;
            let effect = Effect::parse(verb)?;
            let result = apply(ctx, &root, entry, effect, prefs).await?;
            if !matches!(effect, Effect::Delete) || result == "Cancelled" {
                return Ok(old.render(prefs, Some(result)));
            }
            message = Some(result);
        }
        let query = payload["searchText"]
            .as_str()
            .unwrap_or_else(|| old.as_ref().map_or("", |v| v.query.as_str()));
        let entries = scan(
            &root,
            query,
            prefs["showHiddenFiles"] == true,
            Order::parse(&prefs["fileOrder"])?,
        )?;
        let listing = Listing {
            root,
            entries,
            query: query.into(),
            generation: old.map_or(1, |previous| previous.generation + 1),
        };
        let view = listing.render(prefs, message);
        *state = serde_json::to_value(listing).map_err(|e| e.to_string())?;
        Ok(view)
    }
}

struct Downloads;

impl Extension for Downloads {
    fn id(&self) -> &'static str {
        "com.tezbar.native.downloads-manager"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let prefs = &payload["preferences"];
            match (command, operation) {
                (_, "extension:dispose-session") => Ok(tezbar_extension_sdk::unchanged()),
                (
                    MANAGE,
                    "extension:run-command"
                    | "extension:refresh-session"
                    | "extension:invoke-action"
                    | "extension:search-text-changed",
                ) => Listing::handle(ctx, operation, payload, state).await,
                ("toggle-deletion-behavior", "extension:run-command") => {
                    let enabled = deletion_mode(ctx, prefs, true)?;
                    Ok(no_view(if enabled {
                        "Permanent deletion selected"
                    } else {
                        "Move to Trash selected"
                    }))
                }
                (_, "extension:run-command") => {
                    let root = root(prefs)?;
                    let items = scan(
                        &root,
                        "",
                        false,
                        Order::parse(&prefs["lastestDownloadOrder"])?,
                    )?;
                    let Some(entry) = items.first() else {
                        return Ok(no_view("No downloads found"));
                    };
                    let message = apply(ctx, &root, entry, Effect::parse(command)?, prefs).await?;
                    Ok(no_view(message))
                }
                _ => unsupported(operation),
            }
        })
    }
}

fn main() {
    serve(Downloads);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_visible_entries_and_stale_actions_are_rejected() {
        let fixture = tempfile::tempdir().unwrap();
        let root = canonical(fixture.path()).unwrap();
        fs::create_dir(root.join("directory")).unwrap();
        fs::write(root.join("directory/nested.txt"), "synthetic").unwrap();
        fs::write(root.join("A.TXT"), "abc").unwrap();
        fs::write(root.join(".hidden.txt"), "abc").unwrap();
        let visible = scan(&root, ".txt", false, Order::Modified).unwrap();
        assert_eq!(
            visible.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["A.TXT"]
        );
        assert_eq!(scan(&root, ".txt", true, Order::Modified).unwrap().len(), 2);
        fs::write(root.join("A.TXT"), "changed before action").unwrap();
        assert!(visible[0].checked_path(&root).is_err());
    }
}
