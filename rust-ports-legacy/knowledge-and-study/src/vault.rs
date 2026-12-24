use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_yaml::{Mapping, Value as Yaml};
use std::{
    collections::{HashSet, VecDeque},
    ffi::{CStr, CString, OsString},
    fs::{File, Metadata},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use tezbar_knowledge_and_study_ports::{plain_markdown, text, web_url};

const NOTE_MAX: u64 = 256 * 1024;
const SCAN_MAX: usize = 20_000;
const STAGING_PREFIX: &str = ".tezbar-bookmark-stage-";
const SELECTED: &CStr = c"selected";
const UPDATED: &CStr = c"updated";
const STALE: &str = "Bookmark changed since it was opened. Refresh before editing.";
static TEMP_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Identity {
    device: u64,
    inode: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    length: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    links: u64,
    hash: [u8; 32],
}

impl Identity {
    fn new(info: &Metadata, hash: [u8; 32]) -> Self {
        Self {
            device: info.dev(),
            inode: info.ino(),
            mode: info.mode(),
            uid: info.uid(),
            gid: info.gid(),
            length: info.len(),
            modified: (info.mtime(), info.mtime_nsec()),
            changed: (info.ctime(), info.ctime_nsec()),
            links: info.nlink(),
            hash,
        }
    }

    fn after_move(&self, found: &Self, links: u64) -> bool {
        // Rename and link operations can change ctime. Compare all other fields
        // and require the link count expected for this step.
        let mut expected = self.clone();
        expected.changed = found.changed;
        expected.links = links;
        &expected == found
    }
}

struct Snapshot {
    // Keep the inode allocated across comparisons, even if its name is removed.
    _file: File,
    bytes: Vec<u8>,
    identity: Identity,
}

struct CheckedNote {
    dir: File,
    name: CString,
    selected: Snapshot,
    yaml: Mapping,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Bookmark {
    pub relative: PathBuf,
    pub title: String,
    pub source: String,
    pub favicon: String,
    pub tags: Vec<String>,
    pub saved: String,
    pub read: bool,
    pub favorite: Option<u64>,
    pub notes: String,
    identity: Identity,
}

pub struct Vault {
    root: File,
    path: PathBuf,
    search: PathBuf,
    save: PathBuf,
    ignored: Vec<PathBuf>,
    required: Vec<String>,
    recurse: bool,
    duplicates: bool,
    date_prefix: bool,
    favicon: String,
}

fn relative(input: &str) -> Result<PathBuf, String> {
    let raw = Path::new(input);
    if raw.as_os_str().is_empty()
        || input.contains('\\')
        || raw.components().count() > 24
        || !raw.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err("Use a folder path relative to the vault without parent traversal".into());
    }
    Ok(raw.to_path_buf())
}

fn cstr(path: impl AsRef<Path>) -> Result<CString, String> {
    CString::new(path.as_ref().as_os_str().as_bytes()).map_err(|_| "Invalid vault path".into())
}

fn open_child(parent: &File, name: &CStr, flags: libc::c_int) -> std::io::Result<File> {
    // Every name is opened relative to an already validated directory descriptor.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600,
        )
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn snapshot(parent: &File, name: &CStr) -> io::Result<Snapshot> {
    let open = || open_child(parent, name, libc::O_RDONLY | libc::O_NONBLOCK);
    let file = open()?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() > NOTE_MAX {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    (&file).take(NOTE_MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != before.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let hash = sha256(&bytes);
    let identity = Identity::new(&before, hash);
    // Read through the descriptor and then check that the same name still
    // denotes the same file and that its metadata stayed stable during the read.
    if identity != Identity::new(&file.metadata()?, hash)
        || identity != Identity::new(&open()?.metadata()?, hash)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Snapshot {
        _file: file,
        bytes,
        identity,
    })
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    extern "C" {
        // CommonCrypto is part of macOS libSystem.
        fn CC_SHA256(data: *const libc::c_void, len: u32, hash: *mut u8) -> *mut u8;
    }
    let mut hash = [0; 32];
    // Snapshots are limited to NOTE_MAX bytes.
    unsafe { CC_SHA256(bytes.as_ptr().cast(), bytes.len() as u32, hash.as_mut_ptr()) };
    hash
}

fn move_exclusive(from: &File, name: &CStr, to: &File, destination: &CStr) -> io::Result<()> {
    let result = unsafe {
        libc::renameatx_np(
            from.as_raw_fd(),
            name.as_ptr(),
            to.as_raw_fd(),
            destination.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn names(dir: &File) -> Result<Vec<OsString>, String> {
    let independent = open_child(dir, c".", libc::O_RDONLY | libc::O_DIRECTORY)
        .map_err(|_| "Could not read bookmark folder")?;
    use std::os::fd::IntoRawFd;
    let fd = independent.into_raw_fd();
    let handle = unsafe { libc::fdopendir(fd) };
    if handle.is_null() {
        unsafe { libc::close(fd) };
        return Err("Could not read bookmark folder".into());
    }
    let mut out = Vec::new();
    loop {
        let entry = unsafe { libc::readdir(handle) };
        if entry.is_null() {
            break;
        }
        let bytes = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if !matches!(bytes, b"." | b"..") {
            out.push(OsString::from_vec(bytes.to_vec()));
        }
        if out.len() > SCAN_MAX {
            unsafe { libc::closedir(handle) };
            return Err("Bookmark scan exceeded the entry limit".into());
        }
    }
    unsafe { libc::closedir(handle) };
    out.sort_unstable();
    Ok(out)
}

fn enabled(prefs: &Value, key: &str) -> bool {
    prefs[key].as_bool().unwrap_or(true)
}

pub fn tags(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    text.split(',')
        .map(|tag| tag.trim().trim_start_matches('#'))
        .filter(|tag| {
            !tag.is_empty()
                && tag.len() <= 128
                && !tag.chars().any(char::is_control)
                && seen.insert(tag.to_lowercase())
        })
        .take(64)
        .map(str::to_owned)
        .collect()
}

impl Vault {
    pub fn open(prefs: &Value) -> Result<Self, String> {
        let path = PathBuf::from(text(prefs, "vaultPath").trim());
        if !path.is_absolute() || path.parent().is_none() {
            return Err("Set an absolute Obsidian Vault Path in Extension Settings".into());
        }
        let root = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&path)
            .map_err(|_| "Could not open the vault directory")?;
        let path = path
            .canonicalize()
            .map_err(|_| "Could not resolve the vault directory")?;
        let search = text(prefs, "bookmarksPath").trim();
        let search = relative(if search.is_empty() {
            "Bookmarks"
        } else {
            search
        })?;
        let save = text(prefs, "saveSubfolder").trim();
        let save = if save.is_empty() {
            search.clone()
        } else {
            relative(save)?
        };
        let ignored = text(prefs, "ignoreSubfolders")
            .split(',')
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(relative)
            .collect::<Result<_, _>>()?;
        let favicon = text(prefs, "faviconField").trim();
        let favicon = if favicon.is_empty() {
            "favicon"
        } else {
            favicon
        };
        if matches!(
            favicon,
            "title" | "source" | "tags" | "read" | "saved" | "favorite"
        ) || favicon.chars().any(char::is_control)
            || favicon.len() > 100
        {
            return Err("The favicon field must have its own frontmatter key".into());
        }
        Ok(Self {
            root,
            path,
            search,
            save,
            ignored,
            required: tags(text(prefs, "requiredTags")),
            recurse: enabled(prefs, "searchRecursively"),
            duplicates: enabled(prefs, "checkDuplicates"),
            date_prefix: prefs["datePrefix"] == true,
            favicon: favicon.into(),
        })
    }

    fn directory(&self, relative: &Path, create: bool) -> Result<Option<File>, String> {
        let mut dir = self
            .root
            .try_clone()
            .map_err(|_| "Could not access the vault directory")?;
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err("Invalid vault folder path".into());
            };
            let name = cstr(Path::new(name))?;
            let flags = libc::O_DIRECTORY | libc::O_RDONLY;
            dir = match open_child(&dir, &name, flags) {
                Ok(child) => child,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if !create {
                        return Ok(None);
                    }
                    unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) };
                    open_child(&dir, &name, flags)
                        .map_err(|_| "Could not create the bookmark folder")?
                }
                Err(_) => {
                    return Err(
                        "Bookmark folder includes an inaccessible or unsafe directory".into(),
                    )
                }
            };
        }
        Ok(Some(dir))
    }

    pub fn scan(&self) -> Result<Vec<Bookmark>, String> {
        let mut notes = self.scan_from(&self.search, false)?;
        notes.retain(|note| {
            self.required.iter().all(|tag| {
                note.tags
                    .iter()
                    .any(|actual| actual.eq_ignore_ascii_case(tag))
            })
        });
        notes.sort_by(|a, b| {
            a.favorite
                .unwrap_or(u64::MAX)
                .cmp(&b.favorite.unwrap_or(u64::MAX))
                .then(b.saved.cmp(&a.saved))
                .then(a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                .then(a.relative.cmp(&b.relative))
        });
        Ok(notes)
    }

    fn scan_from(&self, start: &Path, for_duplicates: bool) -> Result<Vec<Bookmark>, String> {
        let Some(root) = self.directory(start, false)? else {
            return Ok(vec![]);
        };
        let mut folders = VecDeque::from([(start.to_path_buf(), root, 0)]);
        let mut notes = Vec::new();
        let mut visited = 0;
        while let Some((parent, dir, depth)) = folders.pop_front() {
            if !for_duplicates
                && self
                    .ignored
                    .iter()
                    .any(|ignored| parent.starts_with(ignored))
            {
                continue;
            }
            for name in names(&dir)? {
                if name.as_bytes().starts_with(STAGING_PREFIX.as_bytes()) {
                    continue;
                }
                visited += 1;
                if visited > SCAN_MAX {
                    return Err("Bookmark scan exceeded the entry limit".into());
                }
                let path = parent.join(&name);
                let key = cstr(Path::new(&name))?;
                if (for_duplicates || self.recurse) && depth < 12 {
                    if let Ok(child) = open_child(&dir, &key, libc::O_RDONLY | libc::O_DIRECTORY) {
                        folders.push_back((path, child, depth + 1));
                        continue;
                    }
                }
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
                    && path.to_str().is_some()
                {
                    if let Ok(Some((note, _))) = self.read(&dir, &key, path) {
                        notes.push(note);
                    }
                }
            }
        }
        Ok(notes)
    }

    fn read(
        &self,
        parent: &File,
        name: &CStr,
        relative: PathBuf,
    ) -> Result<Option<(Bookmark, Mapping)>, String> {
        let file = snapshot(parent, name).map_err(|_| "Could not read bookmark")?;
        if file.identity.links != 1 {
            return Ok(None);
        }
        let content = std::str::from_utf8(&file.bytes).map_err(|_| "Could not decode bookmark")?;
        Ok(self.parse(content, relative, file.identity))
    }

    fn parse(
        &self,
        content: &str,
        relative: PathBuf,
        identity: Identity,
    ) -> Option<(Bookmark, Mapping)> {
        let (yaml, body) = frontmatter(content)?;
        let fields = serde_yaml::from_str::<Mapping>(yaml).ok()?;
        let get = |key: &str| fields.get(key).and_then(Yaml::as_str).unwrap_or("");
        let url = web_url(get("source"))?;
        let title = get("title");
        let notes = if body.starts_with("# [") {
            body.split_once('\n')
                .map(|(_, note)| note.trim_start_matches(['\r', '\n']))
                .unwrap_or("")
        } else {
            body
        };
        let result = Bookmark {
            title: if title.is_empty() {
                relative
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("Untitled")
                    .to_owned()
            } else {
                title.to_owned()
            },
            source: url.to_string(),
            favicon: get(&self.favicon).to_owned(),
            tags: match fields.get("tags") {
                Some(Yaml::Sequence(items)) => items
                    .iter()
                    .filter_map(Yaml::as_str)
                    .take(64)
                    .map(str::to_owned)
                    .collect(),
                Some(Yaml::String(items)) => tags(items),
                _ => vec![],
            },
            saved: get("saved").to_owned(),
            read: fields.get("read").and_then(Yaml::as_bool).unwrap_or(false),
            favorite: fields.get("favorite").and_then(Yaml::as_u64),
            notes: notes.to_owned(),
            identity,
            relative,
        };
        Some((result, fields))
    }

    pub fn uri(&self, bookmark: &Bookmark) -> String {
        format!(
            "obsidian://open?path={}",
            tezbar_extension_sdk::encode_component(
                &self.path.join(&bookmark.relative).to_string_lossy()
            )
        )
    }

    pub fn inspect(&self) -> String {
        format!(
            "Vault: {}\n\nSearch folder: {}\n\nSave folder: {}\n\nRecursive search: {}",
            self.path.display(),
            self.search.display(),
            self.save.display(),
            self.recurse
        )
    }

    fn lock(&self) -> Result<VaultLock<'_>, String> {
        if unsafe { libc::flock(self.root.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("Another bookmark operation is running. Try again.".into());
        }
        Ok(VaultLock(&self.root))
    }

    fn checked_note(&self, old: &Bookmark) -> Result<CheckedNote, String> {
        let path = relative(old.relative.to_str().ok_or("Invalid bookmark path")?)?;
        if !path.starts_with(&self.search) {
            return Err("Bookmark is outside the configured search folder".into());
        }
        let parent = path.parent().ok_or("Invalid bookmark path")?;
        let dir = self
            .directory(parent, false)?
            .ok_or("Bookmark folder no longer exists")?;
        let name = cstr(path.file_name().ok_or("Invalid bookmark filename")?)?;
        let selected = snapshot(&dir, &name).map_err(|_| STALE)?;
        if selected.identity != old.identity {
            return Err(STALE.into());
        }
        let content =
            std::str::from_utf8(&selected.bytes).map_err(|_| "Could not decode bookmark")?;
        let (header, _) = frontmatter(content).ok_or("Bookmark metadata is missing")?;
        let yaml =
            serde_yaml::from_str(header).map_err(|_| "Could not decode bookmark metadata")?;
        Ok(CheckedNote {
            dir,
            name,
            selected,
            yaml,
        })
    }

    pub fn flag(&self, bookmark: &Bookmark, key: &str) -> Result<(), String> {
        let _lock = self.lock()?;
        let CheckedNote {
            dir,
            name,
            selected,
            mut yaml,
        } = self.checked_note(bookmark)?;
        match key {
            "read" => {
                yaml.insert(Yaml::from(key), Yaml::Bool(!bookmark.read));
            }
            "favorite" if bookmark.favorite.is_some() => {
                yaml.remove(key);
            }
            "favorite" => {
                let rank = self
                    .scan()?
                    .iter()
                    .filter_map(|note| note.favorite)
                    .max()
                    .unwrap_or(0)
                    .checked_add(1)
                    .ok_or("Favorite order limit reached")?;
                yaml.insert(Yaml::from(key), Yaml::from(rank));
            }
            _ => return Err("Invalid bookmark flag".into()),
        }
        let header =
            serde_yaml::to_string(&yaml).map_err(|_| "Could not encode bookmark metadata")?;
        let content =
            std::str::from_utf8(&selected.bytes).map_err(|_| "Could not decode bookmark")?;
        let (_, body) = frontmatter(content).ok_or("Bookmark metadata is missing")?;
        let updated = format!("---\n{header}---\n{body}");
        if updated.len() > NOTE_MAX as usize {
            return Err("Bookmark exceeds the size limit".into());
        }
        self.commit(&dir, &name, updated.as_bytes(), Some(&selected))?;
        Ok(())
    }

    pub fn trash(&self, bookmark: &Bookmark) -> Result<(), String> {
        let _lock = self.lock()?;
        let CheckedNote {
            dir,
            name,
            selected,
            ..
        } = self.checked_note(bookmark)?;
        let trash = self
            .directory(Path::new(".trash"), true)?
            .ok_or("Could not open vault trash")?;
        let destination = cstr(format!(
            "{}-{}-{}.md",
            chrono::Utc::now().timestamp_millis(),
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ))?;
        let stage = Staging::new(&dir)?;
        let original = stage.isolate(&name, &selected)?;
        stage
            .transfer_selected(&trash, &destination, &original, 1)
            .map_err(|_| {
                stage.recover(
                    &name,
                    Some(&original),
                    "Could not verify the move to vault trash",
                    "Selected bookmark",
                )
            })
    }

    pub fn save(&self, values: &Value, existing: Option<&Bookmark>) -> Result<Bookmark, String> {
        let source = web_url(text(values, "url"))
            .ok_or("Enter an HTTP or HTTPS URL without credentials")?
            .to_string();
        let title = text(values, "title").trim();
        let description = text(values, "notes");
        let icon = text(values, "favicon").trim();
        let submitted_tags = text(values, "tags");
        if title.is_empty() || title.len() > 400 || title.chars().any(char::is_control) {
            return Err("Enter a title of up to 400 bytes".into());
        }
        if description.len() > 64_000 || submitted_tags.len() > 8192 {
            return Err("The notes or tags are too large".into());
        }
        if !icon.is_empty() && web_url(icon).is_none() {
            return Err("The favicon must be an HTTP or HTTPS URL".into());
        }
        // The directory lock serializes duplicate checks and writes across sessions and processes.
        let _lock = self.lock()?;
        if self.duplicates {
            let mut candidate = self.scan_from(&self.search, true)?;
            if !self.save.starts_with(&self.search) {
                candidate.extend(self.scan_from(&self.save, true)?);
            }
            if candidate.iter().any(|note| {
                comparable(&note.source) == comparable(&source)
                    && existing.is_none_or(|old| old.relative != note.relative)
            }) {
                return Err("This URL is already bookmarked".into());
            }
        }
        let (dir, name, path, mut yaml, selected) = if let Some(old) = existing {
            let CheckedNote {
                dir,
                name,
                selected,
                yaml,
            } = self.checked_note(old)?;
            (dir, name, old.relative.clone(), yaml, Some(selected))
        } else {
            let dir = self
                .directory(&self.save, true)?
                .ok_or("Could not create bookmark folder")?;
            let stem: String = title
                .chars()
                .filter(|ch| !matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
                .take(45)
                .collect();
            let stem = stem.trim_matches(|ch: char| ch.is_whitespace() || ch == '.');
            if stem.is_empty() {
                return Err("The title cannot form a safe filename".into());
            }
            let date = if self.date_prefix {
                format!("{} ", chrono::Local::now().format("%Y-%m-%d"))
            } else {
                String::new()
            };
            let filename = format!("{date}{stem}.md");
            let mut yaml = Mapping::new();
            yaml.insert(
                Yaml::from("saved"),
                Yaml::from(chrono::Utc::now().to_rfc3339()),
            );
            yaml.insert(Yaml::from("read"), Yaml::Bool(false));
            (dir, cstr(&filename)?, self.save.join(filename), yaml, None)
        };
        let all_tags = tags(&format!("{},{}", submitted_tags, self.required.join(",")));
        for (key, value) in [
            ("title", Yaml::from(title)),
            ("source", Yaml::from(source.as_str())),
            (
                "tags",
                serde_yaml::to_value(&all_tags).map_err(|_| "Could not encode tags")?,
            ),
        ] {
            yaml.insert(Yaml::from(key), value);
        }
        if icon.is_empty() {
            yaml.remove(self.favicon.as_str());
        } else {
            yaml.insert(Yaml::from(self.favicon.as_str()), Yaml::from(icon));
        }
        let header =
            serde_yaml::to_string(&yaml).map_err(|_| "Could not encode bookmark metadata")?;
        let markdown = format!(
            "---\n{header}---\n# [{}](<{}>)\n\n{}\n",
            plain_markdown(title),
            source,
            description.trim_end()
        );
        if markdown.len() > NOTE_MAX as usize {
            return Err("The bookmark could not be encoded within the size limit".into());
        }
        let identity = self.commit(&dir, &name, markdown.as_bytes(), selected.as_ref())?;
        self.parse(&markdown, path, identity)
            .map(|(bookmark, _)| bookmark)
            .ok_or_else(|| "Could not decode the saved bookmark".into())
    }

    fn commit(
        &self,
        dir: &File,
        name: &CStr,
        content: &[u8],
        selected: Option<&Snapshot>,
    ) -> Result<Identity, String> {
        let stage = Staging::new(dir)?;
        let updated = stage.write(content)?;
        let result = (|| {
            let original = selected.map(|note| stage.isolate(name, note)).transpose()?;
            let published = stage.publish(name, &updated, original.as_ref());
            match (published, original) {
                (Ok(identity), None) => Ok(identity),
                (Ok(identity), Some(original)) => {
                    stage.remove_verified(SELECTED, &original, 1).map_err(|_| {
                        stage.recover(
                            name,
                            Some(&original),
                            "Bookmark edit could not be finalized",
                            "Selected bookmark",
                        )
                    })?;
                    Ok(identity)
                }
                (Err(error), Some(original)) => {
                    Err(stage.recover(name, Some(&original), error, "Selected bookmark"))
                }
                (Err(error), None) => Err(error.into()),
            }
        })();
        // On a conflict the uncommitted update may still be in staging.
        let _ = stage.remove_verified(UPDATED, &updated, 1);
        result
    }
}

struct Staging<'a> {
    parent: &'a File,
    name: CString,
    dir: File,
}

impl<'a> Staging<'a> {
    fn new(parent: &'a File) -> Result<Self, String> {
        let mut nonce = 0u64;
        unsafe { libc::arc4random_buf((&mut nonce as *mut u64).cast(), size_of::<u64>()) };
        let name = cstr(format!("{STAGING_PREFIX}{nonce:016x}"))?;
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
            return Err("Could not create a private bookmark staging folder".into());
        }
        let dir = open_child(parent, &name, libc::O_RDONLY | libc::O_DIRECTORY)
            .map_err(|_| "Could not open the bookmark staging folder")?;
        let info = dir
            .metadata()
            .map_err(|_| "Could not inspect the staging folder")?;
        if info.mode() & 0o777 != 0o700 || info.uid() != unsafe { libc::geteuid() } {
            return Err("Bookmark staging folder is not private".into());
        }
        Ok(Self { parent, name, dir })
    }

    fn write(&self, content: &[u8]) -> Result<Snapshot, String> {
        let mut file = open_child(
            &self.dir,
            UPDATED,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        )
        .map_err(|_| "Could not create a temporary bookmark")?;
        if file
            .write_all(content)
            .and_then(|_| file.sync_all())
            .is_err()
        {
            // This name was created exclusively in the private directory.
            unsafe { libc::unlinkat(self.dir.as_raw_fd(), UPDATED.as_ptr(), 0) };
            return Err("Could not write the bookmark".into());
        }
        let expected = Identity::new(
            &file
                .metadata()
                .map_err(|_| "Could not inspect the update")?,
            sha256(content),
        );
        let updated = snapshot(&self.dir, UPDATED).map_err(|_| "Could not verify the update")?;
        if updated.identity != expected || expected.links != 1 {
            return Err("Could not verify the update".into());
        }
        Ok(updated)
    }

    fn isolate(&self, name: &CStr, selected: &Snapshot) -> Result<Snapshot, String> {
        let current = snapshot(self.parent, name).map_err(|_| STALE)?;
        if current.identity != selected.identity {
            return Err(STALE.into());
        }
        #[cfg(test)]
        tests::checkpoint("before-isolate");
        move_exclusive(self.parent, name, &self.dir, SELECTED).map_err(|_| {
            "Could not move the bookmark into private staging. Refresh and try again."
        })?;
        #[cfg(test)]
        tests::checkpoint("after-isolate");
        match snapshot(&self.dir, SELECTED) {
            Ok(found) if selected.identity.after_move(&found.identity, 1) => Ok(found),
            // A directory entry observed after the move may belong to another writer.
            _ => Err(self.recover(name, None, STALE, "Selected bookmark")),
        }
    }

    fn publish(
        &self,
        name: &CStr,
        update: &Snapshot,
        original: Option<&Snapshot>,
    ) -> Result<Identity, &'static str> {
        self.verify(UPDATED, update, 1)
            .map_err(|_| "Could not verify the staged bookmark update.")?;
        if let Some(original) = original {
            let staged = snapshot(&self.dir, SELECTED).map_err(|_| STALE)?;
            if staged.identity != original.identity {
                return Err(STALE);
            }
        }
        move_exclusive(&self.dir, UPDATED, self.parent, name).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                "A note with that filename already exists."
            } else {
                "Could not commit the bookmark."
            }
        })?;
        #[cfg(test)]
        tests::checkpoint("after-publish");
        let found =
            snapshot(self.parent, name).map_err(|_| "Could not verify the published bookmark.")?;
        if !update.identity.after_move(&found.identity, 1) {
            return Err("Could not verify the published bookmark.");
        }
        Ok(found.identity)
    }

    fn verify(&self, name: &CStr, expected: &Snapshot, links: u64) -> io::Result<()> {
        let found = snapshot(&self.dir, name)?;
        if !expected.identity.after_move(&found.identity, links) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn remove_verified(&self, name: &CStr, expected: &Snapshot, links: u64) -> io::Result<()> {
        self.verify(name, expected, links)?;
        if unsafe { libc::unlinkat(self.dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn transfer_selected(
        &self,
        to: &File,
        name: &CStr,
        expected: &Snapshot,
        links: u64,
    ) -> io::Result<()> {
        self.verify(SELECTED, expected, links)?;
        // linkat exclusively publishes the exact staged inode. Keep the
        // staged name until the destination has been verified, so a replacement
        // at the destination does not destroy the recovery copy.
        if unsafe {
            libc::linkat(
                self.dir.as_raw_fd(),
                SELECTED.as_ptr(),
                to.as_raw_fd(),
                name.as_ptr(),
                0,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        #[cfg(test)]
        tests::checkpoint("after-transfer");
        let found = snapshot(to, name)?;
        if !expected.identity.after_move(&found.identity, links + 1) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.remove_verified(SELECTED, expected, links + 1)
    }

    fn recover(
        &self,
        name: &CStr,
        expected: Option<&Snapshot>,
        error: &str,
        label: &str,
    ) -> String {
        if let Some(expected) = expected {
            if snapshot(&self.dir, SELECTED).is_ok_and(|current| {
                self.transfer_selected(self.parent, name, expected, current.identity.links)
                    .is_ok()
            }) {
                return format!("{error} {label} restored and verified at its previous filename.");
            }
            if let Some(path) = descriptor_path(&self.dir) {
                let verified = std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
                    .open(&path)
                    .and_then(|dir| snapshot(&dir, SELECTED))
                    .is_ok_and(|found| {
                        expected
                            .identity
                            .after_move(&found.identity, found.identity.links)
                    });
                if verified {
                    return format!(
                        "{error} {label} preserved and verified at {}.",
                        path.join("selected").display()
                    );
                }
            }
        }
        match descriptor_path(&self.dir) {
            Some(path) => format!(
                "{error} Recovery could not be verified. Check {}.",
                path.display()
            ),
            None => format!("{error} Recovery location could not be verified."),
        }
    }
}

impl Drop for Staging<'_> {
    fn drop(&mut self) {
        let same_directory =
            open_child(self.parent, &self.name, libc::O_RDONLY | libc::O_DIRECTORY)
                .and_then(|entry| Ok((entry.metadata()?, self.dir.metadata()?)))
                .is_ok_and(|(entry, staged)| {
                    (entry.dev(), entry.ino()) == (staged.dev(), staged.ino())
                });
        if same_directory {
            // Only remove an empty directory. Leave retained recovery entries intact.
            unsafe {
                libc::unlinkat(
                    self.parent.as_raw_fd(),
                    self.name.as_ptr(),
                    libc::AT_REMOVEDIR,
                )
            };
        }
    }
}

fn descriptor_path(dir: &File) -> Option<PathBuf> {
    let mut bytes = [0; libc::MAXPATHLEN as usize];
    let result = unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_GETPATH, bytes.as_mut_ptr()) };
    if result != 0 {
        return None;
    }
    let path = CStr::from_bytes_until_nul(&bytes).ok()?;
    Some(PathBuf::from(OsString::from_vec(path.to_bytes().to_vec())))
}

#[cfg(test)]
#[path = "vault_tests.rs"]
mod tests;

struct VaultLock<'a>(&'a File);

impl Drop for VaultLock<'_> {
    fn drop(&mut self) {
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn frontmatter(content: &str) -> Option<(&str, &str)> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let (opening, body) = content.split_once('\n')?;
    if opening.trim_end_matches('\r') != "---" {
        return None;
    }
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return Some((&body[..offset], &body[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

fn comparable(input: &str) -> String {
    let Some(mut url) = web_url(input) else {
        return input.to_owned();
    };
    url.set_fragment(None);
    url.to_string()
}
