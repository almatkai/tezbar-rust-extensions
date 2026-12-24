use crate::*;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tezbar_extension_sdk::{BoxFuture, Extension};
use tokio::sync::Mutex;

const FAVORITES: &str = "drive-favorites";
const LIMIT: usize = 100;

#[derive(Default)]
pub struct Drive {
    cache: Mutex<Option<Cache>>,
}

#[derive(Clone, PartialEq)]
struct Options {
    root: PathBuf,
    excluded: Vec<PathBuf>,
    hidden: bool,
    folders: bool,
    interval: Duration,
}

struct Cache {
    options: Options,
    indexed_at: Instant,
    entries: Arc<Vec<Entry>>,
    partial: bool,
}

struct Entry {
    path: PathBuf,
    name: String,
    relative: String,
    search: String,
    modified: SystemTime,
    folder: bool,
}

impl Options {
    fn from_prefs(prefs: &Value) -> Result<Self, String> {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from);
        let configured = text(prefs, "googleDriveRootPath").trim();
        let root = if configured.is_empty() || configured == "~/Google Drive" {
            default_mount(home.as_deref())
        } else {
            Some(expand_home(configured, home.as_deref()))
        };
        let root = root.filter(|root| root.is_absolute() && root.is_dir()).ok_or(
            "Start Google Drive for desktop, then set Google Drive root path to the mounted or mirrored folder in extension preferences."
        )?;
        let excluded = text(prefs, "excludePaths")
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| expand_home(value, home.as_deref()))
            .filter(|path| path.is_absolute())
            .collect();
        let ms = text(prefs, "autoReindexingInterval")
            .parse::<u64>()
            .unwrap_or(604_800_000)
            .clamp(3_600_000, 2_592_000_000);
        Ok(Self {
            root,
            excluded,
            hidden: prefs["shouldShowHiddenFiles"].as_bool().unwrap_or(false),
            folders: prefs["shouldShowDirectories"].as_bool().unwrap_or(false),
            interval: Duration::from_millis(ms),
        })
    }
}

fn default_mount(home: Option<&Path>) -> Option<PathBuf> {
    let legacy = home
        .map(|home| home.join("Google Drive"))
        .filter(|path| path.is_dir());
    if legacy.is_some() {
        return legacy;
    }
    #[cfg(windows)]
    let mut candidates = ('D'..='Z')
        .map(|drive| PathBuf::from(format!("{drive}:\\My Drive")))
        .filter(|path| path.is_dir());
    #[cfg(target_os = "macos")]
    let mut candidates = fs::read_dir(home?.join("Library/CloudStorage"))
        .ok()?
        .flatten()
        .filter(|item| {
            item.file_name()
                .to_string_lossy()
                .starts_with("GoogleDrive-")
        })
        .map(|item| item.path().join("My Drive"))
        .filter(|path| path.is_dir());
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut candidates = std::iter::empty::<PathBuf>();
    let candidate = candidates.next()?;
    candidates.next().is_none().then_some(candidate)
}

fn expand_home(value: &str, home: Option<&Path>) -> PathBuf {
    match (
        value
            .strip_prefix("~/")
            .or_else(|| value.strip_prefix("~\\")),
        home,
    ) {
        (Some(relative), Some(home)) => home.join(relative),
        _ => PathBuf::from(value),
    }
}

fn path_prefix(path: &Path, prefix: &Path) -> bool {
    if cfg!(windows) {
        let fold = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
        Path::new(&fold(path)).starts_with(Path::new(&fold(prefix)))
    } else {
        path.starts_with(prefix)
    }
}

fn scan(options: &Options) -> Result<(Vec<Entry>, bool), String> {
    let mut pending = vec![(options.root.clone(), 0)];
    let mut entries = Vec::new();
    let mut visited = 0;
    let mut partial = false;
    let deadline = Instant::now() + Duration::from_secs(12);
    'tree: while let Some((dir, depth)) = pending.pop() {
        let children = match fs::read_dir(&dir) {
            Ok(children) => children,
            Err(_) if depth == 0 => return Err("The Google Drive root cannot be read. Check that Drive for desktop is mounted and accessible.".into()),
            Err(_) => {
                partial = true;
                continue;
            }
        };
        for item in children {
            visited += 1;
            if visited > 250_000 || Instant::now() >= deadline {
                partial = true;
                break 'tree;
            }
            let Ok(item) = item else {
                partial = true;
                continue;
            };
            let path = item.path();
            if options
                .excluded
                .iter()
                .any(|excluded| path_prefix(&path, excluded))
            {
                continue;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            let Ok(meta) = item.metadata() else {
                partial = true;
                continue;
            };
            #[cfg(windows)]
            let attrs = std::os::windows::fs::MetadataExt::file_attributes(&meta);
            #[cfg(not(windows))]
            let attrs = 0;
            if !options.hidden && (name.starts_with('.') || attrs & 2 != 0) {
                continue;
            }
            if meta.file_type().is_symlink() || (meta.is_dir() && attrs & 0x400 != 0) {
                continue;
            }
            if meta.is_dir() && depth < 64 {
                pending.push((path.clone(), depth + 1));
            } else if meta.is_dir() {
                partial = true;
            }
            if meta.is_file() || (meta.is_dir() && options.folders) {
                let relative = path
                    .strip_prefix(&options.root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                entries.push(Entry {
                    search: relative.to_lowercase(),
                    relative,
                    path,
                    name,
                    modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    folder: meta.is_dir(),
                });
            }
        }
    }
    entries.sort_unstable_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.search.cmp(&b.search))
    });
    Ok((entries, partial))
}

fn score(value: &str, query: &str) -> Option<usize> {
    if let Some(start) = value.find(query) {
        return Some(start);
    }
    let mut rest = value.char_indices();
    let mut end = 0;
    for needle in query.chars() {
        end = rest.find(|(_, ch)| *ch == needle)?.0;
    }
    Some(10_000 + end)
}

impl Extension for Drive {
    fn id(&self) -> &'static str {
        "com.tezbar.native.google-drive"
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
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let mut rebuild = false;
            match operation {
                RUN => *state = json!({"prefs":payload["preferences"],"query":""}),
                SEARCH => {
                    state["query"] = json!(text(payload, "searchText")
                        .chars()
                        .take(512)
                        .collect::<String>())
                }
                REFRESH => (),
                DISPOSE => return Ok(sdk::unchanged()),
                ACTION => {
                    let id = text(payload, "actionId");
                    match id {
                        "settings" => {
                            host(
                                ctx,
                                "host.settings.open",
                                json!({"section":"settings-extensions"}),
                            )
                            .await?;
                            return Ok(sdk::unchanged());
                        }
                        "reindex" => rebuild = true,
                        "back" => (),
                        _ => {
                            if let Some(reply) = file_action(ctx, state, id).await? {
                                return Ok(reply);
                            }
                        }
                    }
                }
                _ => return Ok(sdk::unchanged()),
            }
            self.view(ctx, state, rebuild).await
        })
    }
}

fn favorites(value: &Value) -> BTreeSet<String> {
    value["paths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

async fn file_action(
    ctx: &ExtensionContext,
    state: &Value,
    id: &str,
) -> Result<Option<Value>, String> {
    let (verb, slot) = id.split_once(':').ok_or("This action has expired.")?;
    let (revision, slot) = slot.split_once(':').ok_or("This action has expired.")?;
    if text(state, "revision") != revision {
        return Err("This action has expired.".into());
    }
    let value = state["items"]
        .get(
            slot.parse::<usize>()
                .map_err(|_| "This action has expired.")?,
        )
        .and_then(Value::as_str)
        .ok_or("This file result has expired.")?;
    let path = Path::new(value);
    let options = Options::from_prefs(&state["prefs"])?;
    let real = path
        .canonicalize()
        .map_err(|_| "This item is no longer accessible. Reindex Files and try again.")?;
    let root = options
        .root
        .canonicalize()
        .map_err(|_| "The Google Drive mount is no longer accessible.")?;
    if !path_prefix(&real, &root) {
        return Err("This item is outside the configured Drive folder.".into());
    }
    match verb {
        "open" => {
            host(ctx, "host.shell.open", json!({"target":value})).await?;
        }
        "reveal" => {
            host(ctx, "host.shell.reveal", json!({"path":value})).await?;
        }
        "copy" | "copy-folder" => {
            let copied = if verb == "copy" {
                path
            } else {
                path.parent().unwrap_or(path)
            };
            host(ctx, "host.clipboard.write", json!({"text":copied})).await?;
        }
        "favorite" => {
            let value = value.to_owned();
            sdk::update_store(ctx, FAVORITES, move |stored| {
                let mut paths = favorites(stored);
                if !paths.remove(&value) {
                    paths.insert(value);
                }
                *stored = json!({"paths":paths});
                Ok(())
            })
            .await?;
            return Ok(None);
        }
        "detail" => {
            let meta = fs::metadata(path).map_err(|_| "Could not read item details.")?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Item");
            let rows = vec![
                node(
                    "Detail.Metadata.Label",
                    json!({"title":"Path","text":value}),
                    vec![],
                ),
                node(
                    "Detail.Metadata.Label",
                    json!({"title":"Size","text":if meta.is_dir() {"Folder".to_owned()} else {format!("{} bytes",meta.len())}}),
                    vec![],
                ),
            ];
            return Ok(Some(sdk::view(
                name,
                node(
                    "Detail",
                    json!({"markdown":""}),
                    vec![node("Detail.Metadata", json!({}), rows)],
                ),
                vec![action("back", "Back to Files")],
            )));
        }
        _ => return Err("Unknown file action.".into()),
    }
    Ok(Some(sdk::unchanged()))
}

impl Drive {
    async fn view(&self, ctx: &ExtensionContext, state: &mut Value, rebuild: bool) -> CoreResult {
        let options = match Options::from_prefs(&state["prefs"]) {
            Ok(options) => options,
            Err(message) => {
                return Ok(detail(
                    "Google Drive Folder",
                    &message,
                    vec![action("settings", "Open Extension Settings")],
                ))
            }
        };
        let (entries, partial) = {
            let mut cache = self.cache.lock().await;
            if rebuild
                || cache.as_ref().is_none_or(|cache| {
                    cache.options != options || cache.indexed_at.elapsed() >= options.interval
                })
            {
                let scan_options = options.clone();
                let (entries, partial) = tokio::task::spawn_blocking(move || scan(&scan_options))
                    .await
                    .map_err(|_| "Google Drive scan failed.")??;
                *cache = Some(Cache {
                    options,
                    indexed_at: Instant::now(),
                    entries: Arc::new(entries),
                    partial,
                });
            }
            let cache = cache.as_ref().unwrap();
            (Arc::clone(&cache.entries), cache.partial)
        };
        let favorites = favorites(&sdk::read_store(ctx, FAVORITES).await?);
        let query = text(state, "query").trim().to_lowercase();
        let mut matches = entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let weight = if query.is_empty() {
                    usize::from(!favorites.contains(entry.path.to_string_lossy().as_ref()))
                } else {
                    score(&entry.search, &query)?
                };
                Some((weight, index))
            })
            .collect::<Vec<_>>();
        matches.sort_unstable();
        let mut actions = vec![
            action("reindex", "Reindex Files"),
            action("settings", "Open Extension Settings"),
        ];
        let revision = uuid::Uuid::new_v4().simple().to_string();
        state["revision"] = json!(revision);
        let mut files = Vec::new();
        let mut rows = Vec::new();
        for (_, index) in matches.into_iter().take(LIMIT) {
            let entry = &entries[index];
            let slot = files.len();
            let value = entry.path.to_string_lossy();
            let labels = [
                (
                    "open",
                    if entry.folder {
                        "Open Folder"
                    } else {
                        "Open File"
                    },
                ),
                ("reveal", "Reveal in File Manager"),
                ("copy", "Copy Path"),
                ("copy-folder", "Copy Parent Folder Path"),
                ("detail", "Show Details"),
                (
                    "favorite",
                    if favorites.contains(value.as_ref()) {
                        "Remove from Favorites"
                    } else {
                        "Add to Favorites"
                    },
                ),
            ];
            let ids = labels
                .into_iter()
                .map(|(verb, label)| {
                    let id = format!("{verb}:{revision}:{slot}");
                    actions.push(action(&id, label));
                    id
                })
                .collect();
            rows.push(row(&slot.to_string(), &entry.name, &entry.relative, ids));
            files.push(value);
        }
        state["items"] = json!(files);
        if rows.is_empty() {
            rows.push(node("List.EmptyView",json!({"title":"No files found","description":"Try another search or reindex the mounted folder."}),vec![]));
        }
        if partial {
            rows.push(row(
                "partial",
                "Some files were skipped",
                "Check permissions or narrow the configured Google Drive folder.",
                vec!["reindex".into()],
            ));
        }
        Ok(sdk::view(
            "Google Drive",
            node(
                "List",
                json!({
                    "searchText":state["query"],"searchBarPlaceholder":"Search Google Drive files",
                    "filtering":false,"__hasServerSearch":true
                }),
                rows,
            ),
            actions,
        ))
    }
}
