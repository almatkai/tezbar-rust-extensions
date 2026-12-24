use regex::{NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ffi::{CStr, CString, OsStr};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::Mutex;
use wave11_local_document_tools::*;

const LIMIT: usize = 64;
const JOURNAL_LIMIT: u64 = 1024 * 1024;
const COMMANDS: &[&str] = &[
    "index",
    "replace",
    "advanced-rename",
    "history",
    "rename-folders",
    "replace-folders",
];
static EDIT: Mutex<()> = Mutex::const_new(());
static NEXT_PREVIEW: AtomicU64 = AtomicU64::new(1);

fn title(command: &str) -> &'static str {
    match command {
        "index" => "Rename File(s)",
        "replace" => "Replace in File Names",
        "advanced-rename" => "Advanced Batch Rename",
        "rename-folders" => "Rename Folder(s)",
        "replace-folders" => "Replace in Folder Names",
        _ => "Rename History",
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    birth_seconds: i64,
    birth_nanos: i64,
    directory: bool,
}

impl Identity {
    fn from_stat(stat: &libc::stat) -> Self {
        Self {
            device: stat.st_dev as u64,
            inode: stat.st_ino,
            birth_seconds: stat.st_birthtime,
            birth_nanos: stat.st_birthtime_nsec,
            directory: stat.st_mode & libc::S_IFMT == libc::S_IFDIR,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    identity: Identity,
    kind: libc::mode_t,
}

impl Entry {
    fn item(self) -> Option<Identity> {
        matches!(self.kind, libc::S_IFREG | libc::S_IFDIR).then_some(self.identity)
    }
}

fn name(path: &Path) -> Result<&str, String> {
    path.file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "Expected a Unicode file name.".into())
}

fn c_name(name: &str) -> Result<CString, String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', ':'])
        || name.chars().any(char::is_control)
        || name.len() > 255
    {
        return Err(
            "A name must be 1–255 bytes and contain no separators or control characters.".into(),
        );
    }
    CString::new(name).map_err(|_| "Invalid file name.".into())
}

struct Directory {
    fd: File,
    identity: Identity,
}

impl Directory {
    fn open(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() || fs::canonicalize(path).map_err(io_error)? != path {
            return Err(
                "The selected parent directory moved or resolves through a different path.".into(),
            );
        }
        let fd = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(path)
            .map_err(io_error)?;
        // fstat and fstatat initialize the record on success.
        let mut stat = std::mem::MaybeUninit::uninit();
        if unsafe { libc::fstat(fd.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            return Err(io_error(std::io::Error::last_os_error()));
        }
        Ok(Self {
            fd,
            identity: Identity::from_stat(&unsafe { stat.assume_init() }),
        })
    }

    fn lookup(&self, name: &CString) -> Result<Option<Entry>, String> {
        let mut stat = std::mem::MaybeUninit::uninit();
        if unsafe {
            libc::fstatat(
                self.fd.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } == 0
        {
            let stat = unsafe { stat.assume_init() };
            return Ok(Some(Entry {
                identity: Identity::from_stat(&stat),
                kind: stat.st_mode & libc::S_IFMT,
            }));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::NotFound {
            return Ok(None);
        }
        Err(io_error(error))
    }

    fn rename(&self, original: &CString, target: &CString) -> Result<(), String> {
        let fd = self.fd.as_raw_fd();
        // The kernel refuses an occupied destination, including one created after validation.
        if unsafe {
            libc::renameatx_np(
                fd,
                original.as_ptr(),
                fd,
                target.as_ptr(),
                libc::RENAME_EXCL,
            )
        } != 0
        {
            return Err(io_error(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    fn contains_item(&self, name: &CString, item: Identity) -> Result<bool, String> {
        Ok(self.lookup(name)?.and_then(Entry::item) == Some(item))
    }

    fn recovery_path(&self, name: &CString, item: Identity) -> Option<PathBuf> {
        let mut path = [0; libc::PATH_MAX as usize];
        // F_GETPATH resolves the retained directory descriptor even if its old path moved.
        if unsafe { libc::fcntl(self.fd.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } == -1 {
            return None;
        }
        let bytes = unsafe { CStr::from_ptr(path.as_ptr()) }.to_bytes();
        let directory = Path::new(OsStr::from_bytes(bytes));
        let current = Self::open(directory).ok()?;
        if current.identity != self.identity || !current.contains_item(name, item).ok()? {
            return None;
        }
        Some(directory.join(OsStr::from_bytes(name.as_bytes())))
    }

    fn recovery_message(&self, from: &CString, to: &CString, item: Identity) -> String {
        if let Some(path) = [to, from]
            .into_iter()
            .find_map(|name| self.recovery_path(name, item))
        {
            return format!(
                "Recovery location for the selected item: {}",
                path.display()
            );
        }
        "The selected item's location could not be verified.".into()
    }

    fn roll_back(&self, from: &CString, to: &CString, item: Identity) -> String {
        // Roll back only the authorized item. The exclusive rename leaves both
        // entries in place if the original name is occupied.
        if self.contains_item(to, item) == Ok(true) && self.rename(to, from).is_ok() {
            if let Some(path) = self.recovery_path(from, item) {
                return format!("The selected item was restored to {}.", path.display());
            }
        }
        self.recovery_message(from, to, item)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Change {
    directory: PathBuf,
    parent: Identity,
    item: Identity,
    original: String,
    target: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangeStatus {
    Renamed,
    OriginalOccupied,
    Original,
    Conflict,
}

impl ChangeStatus {
    fn is_renamed(self) -> bool {
        matches!(self, Self::Renamed | Self::OriginalOccupied)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Renamed => "Renamed",
            Self::OriginalOccupied => "Renamed · original name occupied",
            Self::Original => "Original name present",
            Self::Conflict => "Moved or conflicting",
        }
    }
}

impl Change {
    fn open_parent(&self) -> Result<Directory, String> {
        let parent = Directory::open(&self.directory)?;
        if parent.identity != self.parent {
            return Err("Parent directory changed.".into());
        }
        Ok(parent)
    }

    fn check(&self, undo: bool) -> Result<(Directory, CString, CString), String> {
        let parent = self.open_parent()?;
        let (from, to) = if undo {
            (&self.target, &self.original)
        } else {
            (&self.original, &self.target)
        };
        let from = c_name(from)?;
        let to = c_name(to)?;
        if !parent.contains_item(&from, self.item)? {
            return Err("Source moved or has a different identity.".into());
        }
        if parent.lookup(&to)?.is_some() {
            return Err(format!(
                "Destination already exists: {}",
                to.to_string_lossy()
            ));
        }
        Ok((parent, from, to))
    }

    fn apply(&self, undo: bool) -> Result<(), String> {
        self.apply_with(undo, Directory::rename)
    }

    fn apply_with(
        &self,
        undo: bool,
        rename: impl FnOnce(&Directory, &CString, &CString) -> Result<(), String>,
    ) -> Result<(), String> {
        let (parent, from, to) = self.check(undo)?;
        rename(&parent, &from, &to)?;
        if parent.contains_item(&to, self.item) != Ok(true) {
            return Err(format!(
                "The destination did not verify as the selected item after the move. {}",
                parent.recovery_message(&from, &to, self.item)
            ));
        }
        if self.open_parent().is_err() {
            return Err(format!(
                "The parent directory changed during the move. {}",
                parent.roll_back(&from, &to, self.item)
            ));
        }
        Ok(())
    }

    fn read_status(&self) -> Result<ChangeStatus, String> {
        let parent = self.open_parent()?;
        let original = parent.lookup(&c_name(&self.original)?)?;
        let target = parent.lookup(&c_name(&self.target)?)?;
        let selected = Some(self.item);
        Ok(match (original, target) {
            (None, Some(entry)) if entry.item() == selected => ChangeStatus::Renamed,
            (Some(other), Some(entry)) if entry.item() == selected && other.item() != selected => {
                ChangeStatus::OriginalOccupied
            }
            (Some(entry), None) if entry.item() == selected => ChangeStatus::Original,
            _ => ChangeStatus::Conflict,
        })
    }

    fn status(&self) -> ChangeStatus {
        self.read_status().unwrap_or(ChangeStatus::Conflict)
    }
}

fn selection_scope(command: &str, form: &Value) -> Result<&'static str, String> {
    match command {
        "rename-folders" | "replace-folders" => Ok("folders"),
        "advanced-rename" => match form["scope"].as_str().unwrap_or("files") {
            "files" => Ok("files"),
            "folders" => Ok("folders"),
            "both" => Ok("both"),
            _ => Err("Unknown rename scope.".into()),
        },
        _ => Ok("files"),
    }
}

fn field_text<'a>(form: &'a Value, key: &str) -> Result<&'a str, String> {
    let value = form[key].as_str().unwrap_or("");
    if value.len() > 255 || value.chars().any(char::is_control) {
        return Err(format!("Invalid {key} field."));
    }
    Ok(value)
}

struct Rules<'a> {
    base: &'a str,
    find: Option<Regex>,
    replacement: &'a str,
    prefix: &'a str,
    suffix: &'a str,
    separator: &'a str,
    case: &'a str,
    numbered: bool,
}

impl<'a> Rules<'a> {
    fn new(command: &str, form: &'a Value) -> Result<Self, String> {
        let advanced = command == "advanced-rename";
        let replace = matches!(command, "replace" | "replace-folders");
        let find = if replace || advanced {
            field_text(form, "find")?
        } else {
            ""
        };
        if replace && find.is_empty() {
            return Err("Enter text to find.".into());
        }
        let find = if find.is_empty() {
            None
        } else {
            let pattern = if advanced && form["regex"] == true {
                find.to_owned()
            } else {
                regex::escape(find)
            };
            Some(
                RegexBuilder::new(&pattern)
                    .case_insensitive(form["ignoreCase"] == true)
                    .size_limit(256 * 1024)
                    .build()
                    .map_err(|error| error.to_string())?,
            )
        };
        let case = if advanced {
            form["case"].as_str().unwrap_or("keep")
        } else {
            "keep"
        };
        if !matches!(case, "keep" | "upper" | "lower") {
            return Err("Unknown case transform.".into());
        }
        Ok(Self {
            base: if advanced || replace {
                ""
            } else {
                field_text(form, "base")?
            },
            find,
            replacement: if replace || advanced {
                field_text(form, "replacement")?
            } else {
                ""
            },
            prefix: if replace {
                ""
            } else {
                field_text(form, "prefix")?
            },
            suffix: if replace {
                ""
            } else {
                field_text(form, "suffix")?
            },
            separator: if replace {
                ""
            } else {
                form["separator"].as_str().unwrap_or("-")
            },
            case,
            numbered: advanced && form["numbered"] == true,
        })
    }

    fn target(
        &self,
        original: &str,
        directory: bool,
        index: usize,
        total: usize,
    ) -> Result<String, String> {
        if self.separator.len() > 16 {
            return Err("Separator is too long.".into());
        }
        let path = Path::new(original);
        let stem = if directory {
            original
        } else {
            path.file_stem()
                .and_then(|item| item.to_str())
                .unwrap_or(original)
        };
        let mut stem = if self.base.is_empty() {
            stem.to_owned()
        } else {
            self.base.to_owned()
        };
        if let Some(find) = &self.find {
            stem = find
                .replace_all(&stem, NoExpand(self.replacement))
                .into_owned();
        }
        stem = match self.case {
            "upper" => stem.to_uppercase(),
            "lower" => stem.to_lowercase(),
            _ => stem,
        };
        let mut parts = Vec::new();
        if !self.prefix.is_empty() {
            parts.push(self.prefix.to_owned());
        }
        parts.push(stem);
        if self.numbered || !self.base.is_empty() && total > 1 {
            parts.push((index + 1).to_string());
        }
        if !self.suffix.is_empty() {
            parts.push(self.suffix.to_owned());
        }
        let mut target = parts.join(self.separator);
        if target.trim().is_empty() {
            return Err("A new base name cannot be blank.".into());
        }
        if !directory {
            if let Some(extension) = path.extension().and_then(|item| item.to_str()) {
                target.push('.');
                target.push_str(extension);
            }
        }
        c_name(&target)?;
        Ok(target)
    }
}

fn plan(command: &str, paths: &[PathBuf], form: &Value) -> Result<Vec<Change>, String> {
    let scope = selection_scope(command, form)?;
    let rules = Rules::new(command, form)?;
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for path in paths {
        let directory = path.parent().ok_or("Path has no parent.")?;
        let parent = Directory::open(directory)?;
        let original = name(path)?;
        let item = parent
            .lookup(&c_name(original)?)?
            .ok_or("Selected item no longer exists.")?
            .item()
            .ok_or("Choose regular files or folders. Symbolic links are unsupported.")?;
        if scope == "files" && item.directory || scope == "folders" && !item.directory {
            continue;
        }
        if !seen.insert((item.device, item.inode)) {
            return Err("The selection contains the same item more than once.".into());
        }
        items.push((path, directory, parent.identity, original, item));
    }
    let total = items.len();
    let mut targets = HashSet::new();
    let mut changes = Vec::new();
    for (index, &(path, directory, parent, original, item)) in items.iter().enumerate() {
        let target = rules.target(original, item.directory, index, total)?;
        if target == original {
            continue;
        }
        if item.directory
            && items
                .iter()
                .any(|(other, ..)| other != &path && other.starts_with(path))
        {
            return Err(
                "Choose either a folder or its selected descendants for each batch.".into(),
            );
        }
        if !targets.insert((directory, target.to_lowercase())) {
            return Err(format!(
                "More than one selected item would become {target}."
            ));
        }
        let change = Change {
            directory: directory.into(),
            parent,
            item,
            original: original.into(),
            target,
        };
        change.check(false)?;
        changes.push(change);
    }
    if changes.is_empty() {
        return Err("No matching items would change. Check the scope and rename rules.".into());
    }
    Ok(changes)
}

fn journal_dir(ctx: &ExtensionContext) -> Result<PathBuf, String> {
    if !ctx.paths.data_dir.is_absolute() {
        return Err("Extension data directory is unavailable.".into());
    }
    Ok(ctx.paths.data_dir.join("rename-journal"))
}

fn save_journal(ctx: &ExtensionContext, changes: &[Change]) -> Result<String, String> {
    let dir = journal_dir(ctx)?;
    fs::create_dir_all(&dir).map_err(io_error)?;
    let mut file = tempfile::Builder::new()
        .prefix(".plan-")
        .tempfile_in(&dir)
        .map_err(io_error)?;
    let serial = name(file.path())?.trim_start_matches(".plan-");
    let created = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    let journal = format!("journal-{created:016}-{serial}.json");
    let bytes = serde_json::to_vec(changes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > JOURNAL_LIMIT {
        return Err("Rename plan is too large for the history journal.".into());
    }
    file.write_all(&bytes).map_err(io_error)?;
    file.as_file().sync_all().map_err(io_error)?;
    file.persist_noclobber(dir.join(&journal))
        .map_err(|e| io_error(e.error))?;
    File::open(&dir)
        .and_then(|fd| fd.sync_all())
        .map_err(io_error)?;
    Ok(journal)
}

fn read_journal(ctx: &ExtensionContext, id: &str) -> Result<Vec<Change>, String> {
    if !id.starts_with("journal-")
        || !id.ends_with(".json")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b))
    {
        return Err("Invalid rename history entry.".into());
    }
    let mut bytes = Vec::new();
    open_regular(&journal_dir(ctx)?.join(id))?
        .take(JOURNAL_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    let changes: Vec<Change> =
        serde_json::from_slice(&bytes).map_err(|_| "Unreadable rename history.")?;
    if bytes.len() as u64 > JOURNAL_LIMIT || changes.is_empty() || changes.len() > LIMIT {
        return Err("Invalid rename journal size.".into());
    }
    Ok(changes)
}

fn form_view(command: &str, selected: &Value, saved: &Value) -> Value {
    let files = !command.ends_with("-folders");
    let advanced = command == "advanced-rename";
    let replace = matches!(command, "replace" | "replace-folders");
    let mut fields = vec![
        description(&format!(
            "{} Finder items selected. Use the picker to choose different items.",
            selected.as_array().map_or(0, Vec::len)
        )),
        picker("items", "Choose Items", files, !files || advanced, true),
    ];
    if advanced {
        fields.push(dropdown(
            "scope",
            "Apply To",
            "files",
            &[
                ("files", "Files"),
                ("folders", "Folders"),
                ("both", "Files & Folders"),
            ],
        ));
    }
    if replace || advanced {
        fields.extend([
            field("find", "Find", ""),
            field("replacement", "Replace With", ""),
            checkbox("ignoreCase", "Ignore case"),
        ]);
    } else {
        fields.push(field("base", "New Base Name (optional)", ""));
    }
    if advanced {
        fields.extend([
            checkbox("regex", "Treat Find as a regular expression"),
            dropdown(
                "case",
                "Case",
                "keep",
                &[
                    ("keep", "Keep"),
                    ("upper", "Uppercase"),
                    ("lower", "Lowercase"),
                ],
            ),
            checkbox("numbered", "Append sequence numbers"),
        ]);
    }
    if !replace {
        fields.extend([
            field("prefix", "Prefix", ""),
            field("suffix", "Suffix", ""),
            field("separator", "Separator", "-"),
        ]);
    }
    for field in &mut fields {
        if let Some(value) = field["props"]["id"].as_str().and_then(|id| saved.get(id)) {
            field["props"]["defaultValue"] = value.clone();
        }
    }
    sdk::view(
        title(command),
        node("Form", json!({}), fields),
        vec![
            action("preview", "Preview Rename", "submit-form"),
            action("history", "View Rename History", "action"),
        ],
    )
}

fn checkbox(id: &str, label: &str) -> Value {
    node(
        "Form.Checkbox",
        json!({"id":id,"label":label,"defaultValue":false}),
        vec![],
    )
}

fn preview(state: &Value, changes: &[Change]) -> Value {
    let id = state["apply"].as_str().unwrap_or("");
    let rows = changes
        .iter()
        .enumerate()
        .map(|(index, change)| {
            row(
                &format!("change-{index}"),
                &format!("{} → {}", change.original, change.target),
                &change.directory.to_string_lossy(),
                &[id, "edit"],
            )
        })
        .collect();
    sdk::view(
        "Rename Preview",
        node("List", json!({}), rows),
        vec![
            action(id, "Apply Rename", "action"),
            action("edit", "Edit Rename Rules", "action"),
        ],
    )
}

fn history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let mut ids = Vec::new();
    match fs::read_dir(journal_dir(ctx)?) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(io_error)?;
                let file_name = entry.file_name();
                if let Some(id) = file_name
                    .to_str()
                    .filter(|id| id.starts_with("journal-") && id.ends_with(".json"))
                {
                    ids.push(id.to_owned());
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(error)),
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.truncate(25);
    let mut rows = Vec::new();
    let mut actions = Vec::new();
    for id in &ids {
        let changes = read_journal(ctx, id)?;
        let action_id = format!("show:{id}");
        let renamed = changes
            .iter()
            .filter(|change| change.status().is_renamed())
            .count();
        rows.push(row(
            id,
            &format!("{} → {}", changes[0].original, changes[0].target),
            &format!("{renamed} of {} currently renamed", changes.len()),
            &[&action_id],
        ));
        actions.push(action(&action_id, "Inspect Rename", "action"));
    }
    if rows.is_empty() {
        rows.push(node(
            "List.EmptyView",
            json!({"title":"No rename history"}),
            vec![],
        ));
    }
    state["screen"] = json!("history");
    state["visible"] = json!(ids);
    Ok(sdk::view(
        "Rename History",
        node("List", json!({}), rows),
        actions,
    ))
}

fn detail(ctx: &ExtensionContext, state: &mut Value, id: &str, notice: &str) -> CoreResult {
    let changes = read_journal(ctx, id)?;
    let mut actions = vec![action("history", "View Rename History", "action")];
    let mut rows = Vec::new();
    if !notice.is_empty() {
        rows.push(row("notice", notice, "", &["history"]));
    }
    let mut undoable = false;
    for (index, change) in changes.iter().enumerate() {
        let status = change.status();
        let undo = format!("undo:{id}:{index}");
        let ids = if status == ChangeStatus::Renamed {
            undoable = true;
            actions.push(action(&undo, "Undo This Rename", "action"));
            vec![undo.as_str(), "history"]
        } else {
            vec!["history"]
        };
        rows.push(row(
            &format!("change-{index}"),
            &format!("{} → {}", change.original, change.target),
            status.label(),
            &ids,
        ));
    }
    if undoable {
        let undo = format!("undo:{id}:all");
        actions.push(action(&undo, "Undo Batch", "action"));
        rows.push(row(
            "batch",
            "Undo Batch",
            "Restore every available original name",
            &[&undo, "history"],
        ));
    }
    state["screen"] = json!("detail");
    state["journal"] = json!(id);
    Ok(sdk::view(
        "Rename History",
        node("List", json!({}), rows),
        actions,
    ))
}

async fn apply(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let changes: Vec<Change> =
        serde_json::from_value(state["plan"].clone()).map_err(|_| "Preview expired.")?;
    if !confirm(
        ctx,
        "Apply Rename",
        &format!("Rename {} selected items using the preview?", changes.len()),
        "Rename",
        true,
    )
    .await?
    {
        return Ok(preview(state, &changes));
    }
    let _guard = EDIT.lock().await;
    for change in &changes {
        change.check(false)?;
    }
    cancellation_point(ctx).await?;
    // Persist the full plan before the first rename. History can then recover
    // from an interruption in either direction by reading the current names.
    let id = save_journal(ctx, &changes)?;
    let mut applied = 0;
    for change in &changes {
        cancellation_point(ctx).await?;
        if let Err(error) = change.apply(false) {
            return detail(
                ctx,
                state,
                &id,
                &format!("Renamed {applied} of {}. {}", changes.len(), error),
            );
        }
        applied += 1;
    }
    detail(ctx, state, &id, &format!("Renamed {applied} items"))
}

async fn undo(ctx: &ExtensionContext, state: &mut Value, id: &str, target: &str) -> CoreResult {
    let changes = read_journal(ctx, id)?;
    let item = if target == "all" {
        None
    } else {
        let index = target.parse::<usize>().map_err(|_| "Unknown undo item.")?;
        changes.get(index).ok_or("Unknown undo item.")?;
        Some(index)
    };
    if !confirm(
        ctx,
        "Undo Rename",
        "Restore the available original names?",
        "Undo",
        true,
    )
    .await?
    {
        return detail(ctx, state, id, "Undo cancelled");
    }
    let _guard = EDIT.lock().await;
    let changes = read_journal(ctx, id)?;
    let indices = match item {
        Some(index) => vec![index],
        None => (0..changes.len())
            .rev()
            .filter(|&index| changes[index].status().is_renamed())
            .collect(),
    };
    let mut restored = 0;
    let mut errors = Vec::new();
    for index in &indices {
        cancellation_point(ctx).await?;
        let change = changes.get(*index).ok_or("Unknown undo item.")?;
        if change.status() != ChangeStatus::Renamed {
            continue;
        }
        match change.apply(true) {
            Ok(()) => restored += 1,
            Err(error) => errors.push(format!("{}: {error}", change.target)),
        }
    }
    let mut notice = format!("Restored {restored} of {} items", indices.len());
    if !errors.is_empty() {
        notice.push_str(". ");
        notice.push_str(&errors.join(" "));
    }
    detail(ctx, state, id, &notice)
}

struct Renaming;

impl Extension for Renaming {
    fn id(&self) -> &'static str {
        "com.tezbar.native.renaming"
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
        cmd: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:run-command" if cmd == "history" => history(ctx, state),
                "extension:run-command" => {
                    let selected = ctx.host("host.selection.read", json!({"kind":"files",
                        "includeDirectories":cmd.ends_with("-folders") || cmd == "advanced-rename"})).await;
                    state["selected"] = selected
                        .ok()
                        .filter(Value::is_array)
                        .unwrap_or_else(|| json!([]));
                    state["screen"] = json!("form");
                    Ok(form_view(cmd, &state["selected"], &Value::Null))
                }
                "extension:invoke-action" => {
                    let id = payload["actionId"]
                        .as_str()
                        .ok_or("Missing rename action.")?;
                    let screen = state["screen"].as_str().unwrap_or("");
                    match (screen, id) {
                        (_, "history") => history(ctx, state),
                        ("preview", "edit") => {
                            state["screen"] = json!("form");
                            Ok(form_view(cmd, &state["selected"], &state["form"]))
                        }
                        ("form", "preview") => {
                            let form = &payload["formValues"];
                            let picked = &form["items"];
                            let use_picker =
                                picked.as_array().is_some_and(|items| !items.is_empty());
                            let paths = input_paths(
                                if use_picker {
                                    picked
                                } else {
                                    &state["selected"]
                                },
                                LIMIT,
                            )?;
                            let changes = plan(cmd, &paths, form)?;
                            state["form"] = form.clone();
                            state["plan"] = json!(changes);
                            state["apply"] = json!(format!(
                                "apply:{}",
                                NEXT_PREVIEW.fetch_add(1, Ordering::Relaxed)
                            ));
                            state["screen"] = json!("preview");
                            Ok(preview(state, &changes))
                        }
                        ("preview", id) if state["apply"].as_str() == Some(id) => {
                            apply(ctx, state).await
                        }
                        ("history", id) if id.starts_with("show:") => {
                            let journal = &id[5..];
                            if !state["visible"].as_array().is_some_and(|ids| {
                                ids.iter().any(|value| value.as_str() == Some(journal))
                            }) {
                                return Err("History entry is no longer visible.".into());
                            }
                            detail(ctx, state, journal, "")
                        }
                        ("detail", id) if id.starts_with("undo:") => {
                            let (journal, target) =
                                id[5..].split_once(':').ok_or("Invalid undo action.")?;
                            if state["journal"].as_str() != Some(journal) {
                                return Err("Undo action expired.".into());
                            }
                            undo(ctx, state, journal, target).await
                        }
                        _ => Err("Rename action expired.".into()),
                    }
                }
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Renaming).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Change) {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap().join("files");
        fs::create_dir(&directory).unwrap();
        let original = directory.join("old.txt");
        fs::write(&original, "original").unwrap();
        let change = plan("index", &[original], &json!({"base":"new"}))
            .unwrap()
            .remove(0);
        (temp, change)
    }

    #[test]
    fn replacements_preserve_extensions_and_dots_in_folder_names() {
        let fields = json!({"find":"old","replacement":"new","case":"upper","numbered":true});
        let rules = Rules::new("advanced-rename", &fields).unwrap();
        assert_eq!(
            rules.target("old.name.pdf", false, 1, 2).unwrap(),
            "NEW.NAME-2.pdf"
        );
        assert_eq!(rules.target("old.name", true, 0, 2).unwrap(), "NEW.NAME-1");
        assert!(
            Rules::new("replace", &json!({"find":"old","replacement":"../new"}))
                .unwrap()
                .target("old.txt", false, 0, 1)
                .is_err()
        );
    }

    #[test]
    fn rename_kernel_refuses_late_collision_and_undo_checks_identity() {
        let (_temp, change) = fixture();
        let dir = &change.directory;
        let original = dir.join("old.txt");
        let target = dir.join("new.txt");
        let (fd, from, to) = change.check(false).unwrap();
        fs::write(&target, "other").unwrap();
        assert!(fd.rename(&from, &to).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "other");
        fs::remove_file(&target).unwrap();
        change.apply(false).unwrap();
        fs::rename(&target, dir.join("moved.txt")).unwrap();
        fs::write(&target, "different").unwrap();
        assert!(change.apply(true).is_err());
        assert!(!original.exists());
    }

    #[test]
    fn leaf_substitution_between_check_and_syscall_is_rejected_in_both_directions() {
        for undo in [false, true] {
            let (_temp, change) = fixture();
            if undo {
                change.apply(false).unwrap();
            }
            let dir = &change.directory;
            let held = dir.join("held.txt");
            let (from_name, to_name) = if undo {
                (&change.target, &change.original)
            } else {
                (&change.original, &change.target)
            };
            let source = dir.join(from_name);
            let destination = dir.join(to_name);
            let error = change
                .apply_with(undo, |parent, from, to| {
                    fs::rename(&source, &held).unwrap();
                    std::os::unix::fs::symlink(&held, &source).unwrap();
                    parent.rename(from, to)
                })
                .unwrap_err();
            assert!(error.contains("location could not be verified"), "{error}");
            assert_eq!(fs::read_link(&destination).unwrap(), held);
            assert_eq!(fs::read_to_string(held).unwrap(), "original");
            assert!(!source.exists());
            assert_eq!(change.status(), ChangeStatus::Conflict);
        }
    }

    #[test]
    fn post_move_target_substitution_leaves_replacement_in_place_in_both_directions() {
        for undo in [false, true] {
            let (_temp, change) = fixture();
            if undo {
                change.apply(false).unwrap();
            }
            let dir = &change.directory;
            let held = dir.join("held.txt");
            let (from_name, to_name) = if undo {
                (&change.target, &change.original)
            } else {
                (&change.original, &change.target)
            };
            let source = dir.join(from_name);
            let destination = dir.join(to_name);
            let error = change
                .apply_with(undo, |parent, from, to| {
                    parent.rename(from, to)?;
                    assert!(parent.contains_item(to, change.item).unwrap());
                    fs::rename(&destination, &held).unwrap();
                    fs::write(&destination, "original").unwrap();
                    Ok(())
                })
                .unwrap_err();
            assert!(error.contains("location could not be verified"), "{error}");
            assert!(!source.exists());
            let parent = change.open_parent().unwrap();
            assert_eq!(fs::read_to_string(destination).unwrap(), "original");
            assert!(!parent
                .contains_item(&c_name(to_name).unwrap(), change.item)
                .unwrap());
            assert!(parent
                .contains_item(&c_name("held.txt").unwrap(), change.item)
                .unwrap());
            assert_eq!(change.status(), ChangeStatus::Conflict);
        }
    }

    #[test]
    fn destination_mismatch_reports_verified_selected_item_at_source() {
        let (_temp, change) = fixture();
        let source = change.directory.join(&change.original);
        let destination = change.directory.join(&change.target);
        let error = change
            .apply_with(false, |parent, from, to| {
                parent.rename(from, to)?;
                parent.rename(to, from)?;
                fs::write(&destination, "replacement").unwrap();
                Ok(())
            })
            .unwrap_err();
        assert!(
            error.contains("Recovery location for the selected item"),
            "{error}"
        );
        assert!(error.ends_with(source.to_str().unwrap()), "{error}");
        assert_eq!(fs::read_to_string(source).unwrap(), "original");
        assert_eq!(fs::read_to_string(destination).unwrap(), "replacement");
    }

    #[test]
    fn parent_move_rolls_back_only_selected_item_and_preserves_occupied_source() {
        for undo in [false, true] {
            for occupied in [false, true] {
                let (_temp, change) = fixture();
                if undo {
                    change.apply(false).unwrap();
                }
                let relocated = change.directory.with_file_name("relocated");
                let (from_name, to_name) = if undo {
                    (&change.target, &change.original)
                } else {
                    (&change.original, &change.target)
                };
                let source = relocated.join(from_name);
                let destination = relocated.join(to_name);
                let error = change
                    .apply_with(undo, |parent, from, to| {
                        parent.rename(from, to)?;
                        fs::rename(&change.directory, &relocated).unwrap();
                        if occupied {
                            fs::write(&source, "occupant").unwrap();
                        }
                        Ok(())
                    })
                    .unwrap_err();
                assert!(error.contains("parent directory changed"), "{error}");
                if occupied {
                    assert!(error.contains("Recovery location"), "{error}");
                    assert!(error.ends_with(destination.to_str().unwrap()), "{error}");
                    assert_eq!(fs::read_to_string(&source).unwrap(), "occupant");
                    assert_eq!(fs::read_to_string(&destination).unwrap(), "original");
                } else {
                    assert!(
                        error.contains(&format!("restored to {}", source.display())),
                        "{error}"
                    );
                    assert_eq!(fs::read_to_string(&source).unwrap(), "original");
                    assert!(!destination.exists());
                }
            }
        }
    }

    #[test]
    fn history_recovers_a_kernel_move_with_a_stale_legacy_journal() {
        let (_temp, change) = fixture();
        let mut record = serde_json::to_value(&change).unwrap();
        record["applied"] = json!(false);
        let journal = change.directory.join("journal.json");
        fs::write(&journal, serde_json::to_vec(&record).unwrap()).unwrap();
        change.apply(false).unwrap();
        // An old worker's replacement journal never reached disk.
        let missing_update = change.directory.join("missing-update");
        assert!(fs::rename(missing_update, &journal).is_err());
        let reopened: Change = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        assert_eq!(reopened.status(), ChangeStatus::Renamed);
        let original = reopened.directory.join(&reopened.original);
        fs::write(&original, "occupant").unwrap();
        assert_eq!(reopened.status(), ChangeStatus::OriginalOccupied);
        assert!(reopened.apply(true).is_err());
        fs::remove_file(&original).unwrap();
        reopened.apply(true).unwrap();
        assert_eq!(reopened.status(), ChangeStatus::Original);
        assert_eq!(fs::read_to_string(original).unwrap(), "original");
    }
}
