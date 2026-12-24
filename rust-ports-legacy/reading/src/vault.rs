use tezbar_reading_ports::{plain_markdown, text, web_url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_yaml::{Mapping, Value as Yaml};
use std::{
    collections::{HashSet, VecDeque},
    ffi::{CStr, CString, OsString},
    fs::File,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Write},
    os::{fd::{AsRawFd, FromRawFd}, unix::{ffi::{OsStrExt, OsStringExt}, fs::{MetadataExt, OpenOptionsExt}}},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const NOTE_MAX: u64 = 256 * 1024;
const SCAN_MAX: usize = 20_000;
static TEMP_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Deserialize, Serialize)]
pub struct Bookmark {
    pub relative: PathBuf,
    pub title: String,
    pub source: String,
    pub favicon: String,
    pub tags: Vec<String>,
    pub saved: String,
    pub read: bool,
    pub notes: String,
    stamp: u64,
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
    if raw.as_os_str().is_empty() || input.contains('\\') || raw.components().count() > 24
        || !raw.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err("Use a folder path relative to the vault without parent traversal".into());
    }
    Ok(raw.to_path_buf())
}

fn cstr(path: impl AsRef<Path>) -> Result<CString, String> {
    CString::new(path.as_ref().as_os_str().as_bytes()).map_err(|_| "Invalid vault path".into())
}

fn open_child(parent: &File, name: &CStr, flags: libc::c_int) -> std::io::Result<File> {
    // Every name is opened relative to an already validated directory descriptor.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags | libc::O_CLOEXEC | libc::O_NOFOLLOW, 0o600) };
    if fd < 0 { Err(std::io::Error::last_os_error()) }
    else { Ok(unsafe { File::from_raw_fd(fd) }) }
}

fn names(dir: &File) -> Result<Vec<OsString>, String> {
    let independent = open_child(dir, c".", libc::O_RDONLY | libc::O_DIRECTORY).map_err(|_| "Could not read bookmark folder")?;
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
        if entry.is_null() { break; }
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
    text.split(',').map(|tag| tag.trim().trim_start_matches('#')).filter(|tag| {
        !tag.is_empty() && tag.len() <= 128 && !tag.chars().any(char::is_control)
            && seen.insert(tag.to_lowercase())
    }).take(64).map(str::to_owned).collect()
}

impl Vault {
    pub fn open(prefs: &Value) -> Result<Self, String> {
        let path = PathBuf::from(text(prefs,"vaultPath").trim());
        if !path.is_absolute() || path.parent().is_none() {
            return Err("Set an absolute Obsidian Vault Path in Extension Settings".into());
        }
        let root = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&path).map_err(|_| "Could not open the vault directory")?;
        let path = path.canonicalize().map_err(|_| "Could not resolve the vault directory")?;
        let search = text(prefs,"bookmarksPath").trim();
        let search = relative(if search.is_empty() { "Bookmarks" } else { search })?;
        let save = text(prefs,"saveSubfolder").trim();
        let save = if save.is_empty() { search.clone() } else { relative(save)? };
        let ignored = text(prefs,"ignoreSubfolders").split(',').map(str::trim).filter(|path| !path.is_empty())
            .map(relative).collect::<Result<_,_>>()?;
        let favicon = text(prefs,"faviconField").trim();
        let favicon = if favicon.is_empty() { "favicon" } else { favicon };
        if matches!(favicon, "title"|"source"|"tags"|"read"|"saved") || favicon.chars().any(char::is_control) || favicon.len() > 100 {
            return Err("The favicon field must have its own frontmatter key".into());
        }
        Ok(Self {
            root, path, search, save, ignored, required: tags(text(prefs,"requiredTags")),
            recurse: enabled(prefs,"searchRecursively"), duplicates: enabled(prefs,"checkDuplicates"),
            date_prefix: prefs["datePrefix"] == true, favicon: favicon.into(),
        })
    }

    fn directory(&self, relative: &Path, create: bool) -> Result<Option<File>, String> {
        let mut dir = self.root.try_clone().map_err(|_| "Could not access the vault directory")?;
        for component in relative.components() {
            let Component::Normal(name) = component else { return Err("Invalid vault folder path".into()); };
            let name = cstr(Path::new(name))?;
            let flags = libc::O_DIRECTORY | libc::O_RDONLY;
            dir = match open_child(&dir,&name,flags) {
                Ok(child) => child,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if !create { return Ok(None); }
                    unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) };
                    open_child(&dir,&name,flags).map_err(|_| "Could not create the bookmark folder")?
                }
                Err(_) => return Err("Bookmark folder includes an inaccessible or unsafe directory".into()),
            };
        }
        Ok(Some(dir))
    }

    pub fn scan(&self) -> Result<Vec<Bookmark>, String> {
        let mut notes = self.scan_from(&self.search,false)?;
        notes.retain(|note| self.required.iter().all(|tag| note.tags.iter().any(|actual| actual.eq_ignore_ascii_case(tag))));
        notes.sort_by(|a,b| b.saved.cmp(&a.saved).then(a.title.to_lowercase().cmp(&b.title.to_lowercase())).then(a.relative.cmp(&b.relative)));
        Ok(notes)
    }

    fn scan_from(&self, start: &Path, for_duplicates: bool) -> Result<Vec<Bookmark>, String> {
        let Some(root) = self.directory(start,false)? else { return Ok(vec![]); };
        let mut folders = VecDeque::from([(start.to_path_buf(), root, 0)]);
        let mut notes = Vec::new();
        let mut visited = 0;
        while let Some((parent, dir, depth)) = folders.pop_front() {
            if !for_duplicates && self.ignored.iter().any(|ignored| parent.starts_with(ignored)) { continue; }
            for name in names(&dir)? {
                visited += 1;
                if visited > SCAN_MAX { return Err("Bookmark scan exceeded the entry limit".into()); }
                let path = parent.join(&name);
                let key = cstr(Path::new(&name))?;
                if (for_duplicates || self.recurse) && depth < 12 {
                    if let Ok(child) = open_child(&dir,&key,libc::O_RDONLY | libc::O_DIRECTORY) {
                        folders.push_back((path,child,depth + 1));
                        continue;
                    }
                }
                if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("md")) && path.to_str().is_some() {
                    if let Ok(Some((note,_))) = self.read(&dir,&key,path) {
                        notes.push(note);
                    }
                }
            }
        }
        Ok(notes)
    }

    fn read(&self, parent: &File, name: &CStr, relative: PathBuf) -> Result<Option<(Bookmark, Mapping)>, String> {
        let file = open_child(parent,name,libc::O_RDONLY | libc::O_NONBLOCK).map_err(|_| "Could not read bookmark")?;
        let info = file.metadata().map_err(|_| "Could not inspect bookmark")?;
        if !info.is_file() || info.len() > NOTE_MAX || info.nlink() != 1 { return Ok(None); }
        let mut content = String::new();
        file.take(NOTE_MAX + 1).read_to_string(&mut content).map_err(|_| "Could not decode bookmark")?;
        Ok(self.parse(&content, relative))
    }

    fn parse(&self, content: &str, relative: PathBuf) -> Option<(Bookmark, Mapping)> {
        if content.len() as u64 > NOTE_MAX { return None; }
        let (yaml,body) = frontmatter(content)?;
        let fields = serde_yaml::from_str::<Mapping>(yaml).ok()?;
        let get = |key: &str| fields.get(key).and_then(Yaml::as_str).unwrap_or("");
        let url = web_url(get("source"))?;
        let title = get("title");
        let notes = if body.starts_with("# [") {
            body.split_once('\n').map(|(_,note)| note.trim_start_matches(['\r','\n'])).unwrap_or("")
        } else { body };
        let mut hash = DefaultHasher::new();
        content.hash(&mut hash);
        let result = Bookmark {
            title: if title.is_empty() { relative.file_stem().and_then(|name| name.to_str()).unwrap_or("Untitled").to_owned() } else { title.to_owned() },
            source: url.to_string(),
            favicon: get(&self.favicon).to_owned(),
            tags: match fields.get("tags") {
                Some(Yaml::Sequence(items)) => items.iter().filter_map(Yaml::as_str).take(64).map(str::to_owned).collect(),
                Some(Yaml::String(items)) => tags(items),
                _ => vec![],
            },
            saved: get("saved").to_owned(), read: fields.get("read").and_then(Yaml::as_bool).unwrap_or(false),
            notes: notes.to_owned(), stamp: hash.finish(), relative,
        };
        Some((result,fields))
    }

    pub fn uri(&self, bookmark: &Bookmark) -> String {
        format!("obsidian://open?path={}",tezbar_extension_sdk::encode_component(&self.path.join(&bookmark.relative).to_string_lossy()))
    }

    pub fn save(&self, values: &Value, existing: Option<&Bookmark>) -> Result<Bookmark, String> {
        let source = web_url(text(values,"url")).ok_or("Enter an HTTP or HTTPS URL without credentials")?.to_string();
        let title = text(values,"title").trim();
        let description = text(values,"notes");
        let icon = text(values,"favicon").trim();
        let submitted_tags = text(values,"tags");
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
        if unsafe { libc::flock(self.root.as_raw_fd(),libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("Another bookmark operation is running. Try again.".into());
        }
        let _lock = VaultLock(&self.root);
        if self.duplicates {
            let mut candidate = self.scan_from(&self.search,true)?;
            if !self.save.starts_with(&self.search) {
                candidate.extend(self.scan_from(&self.save,true)?);
            }
            if candidate.iter().any(|note| comparable(&note.source) == comparable(&source)
                && existing.is_none_or(|old| old.relative != note.relative)) {
                return Err("This URL is already bookmarked".into());
            }
        }
        let (dir, name, path, mut yaml) = if let Some(old) = existing {
            relative(old.relative.to_str().ok_or("Invalid bookmark path")?)?;
            let parent = old.relative.parent().ok_or("Invalid bookmark path")?;
            let dir = self.directory(parent,false)?.ok_or("Bookmark folder no longer exists")?;
            let name = cstr(old.relative.file_name().ok_or("Invalid bookmark filename")?)?;
            let (present,yaml) = self.read(&dir,&name,old.relative.clone())?.ok_or("Bookmark no longer exists")?;
            if present.stamp != old.stamp { return Err("Bookmark changed since it was opened. Refresh before editing.".into()); }
            (dir,name,old.relative.clone(),yaml)
        } else {
            let dir = self.directory(&self.save,true)?.ok_or("Could not create bookmark folder")?;
            let stem: String = title.chars().filter(|ch| !matches!(ch,'/'|'\\'|':'|'*'|'?'|'"'|'<'|'>'|'|')).take(45).collect();
            let stem = stem.trim_matches(|ch: char| ch.is_whitespace() || ch == '.');
            if stem.is_empty() { return Err("The title cannot form a safe filename".into()); }
            let date = if self.date_prefix { format!("{} ",chrono::Local::now().format("%Y-%m-%d")) } else { String::new() };
            let filename = format!("{date}{stem}.md");
            let mut yaml = Mapping::new();
            yaml.insert(Yaml::from("saved"),Yaml::from(chrono::Utc::now().to_rfc3339()));
            yaml.insert(Yaml::from("read"),Yaml::Bool(false));
            (dir,cstr(&filename)?,self.save.join(filename),yaml)
        };
        let all_tags = tags(&format!("{},{}",submitted_tags,self.required.join(",")));
        for (key,value) in [("title",Yaml::from(title)),("source",Yaml::from(source.as_str())),
            ("tags",serde_yaml::to_value(&all_tags).map_err(|_| "Could not encode tags")?)] {
            yaml.insert(Yaml::from(key),value);
        }
        if icon.is_empty() { yaml.remove(self.favicon.as_str()); }
        else { yaml.insert(Yaml::from(self.favicon.as_str()),Yaml::from(icon)); }
        let header = serde_yaml::to_string(&yaml).map_err(|_| "Could not encode bookmark metadata")?;
        let markdown = format!("---\n{header}---\n# [{}](<{}>)\n\n{}\n",plain_markdown(title),source,description.trim_end());
        let (bookmark, _) = self.parse(&markdown, path).ok_or("The bookmark could not be encoded within the size limit")?;
        self.commit(&dir,&name,markdown.as_bytes(),existing.is_some())?;
        Ok(bookmark)
    }

    fn commit(&self, dir: &File, name: &CStr, content: &[u8], replace: bool) -> Result<(), String> {
        let temporary = cstr(format!(".tezbar-bookmark-{}-{}",std::process::id(),TEMP_ID.fetch_add(1,Ordering::Relaxed)))?;
        let fd = dir.as_raw_fd();
        let mut file = open_child(dir,&temporary,libc::O_WRONLY|libc::O_CREAT|libc::O_EXCL).map_err(|_| "Could not create a temporary note")?;
        let result = (|| {
            file.write_all(content).and_then(|_| file.sync_all()).map_err(|_| "Could not write the bookmark")?;
            let status = if replace {
                unsafe { libc::renameat(fd,temporary.as_ptr(),fd,name.as_ptr()) }
            } else {
                unsafe { libc::linkat(fd,temporary.as_ptr(),fd,name.as_ptr(),0) }
            };
            if status != 0 {
                return Err(if std::io::Error::last_os_error().kind() == std::io::ErrorKind::AlreadyExists {
                    "A note with that filename already exists"
                } else { "Could not commit the bookmark" });
            }
            Ok(())
        })();
        unsafe { libc::unlinkat(fd,temporary.as_ptr(),0) };
        result.map_err(str::to_owned)
    }
}

struct VaultLock<'a>(&'a File);

impl Drop for VaultLock<'_> {
    fn drop(&mut self) {
        unsafe { libc::flock(self.0.as_raw_fd(),libc::LOCK_UN) };
    }
}

fn frontmatter(content: &str) -> Option<(&str,&str)> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let (opening,body) = content.split_once('\n')?;
    if opening.trim_end_matches('\r') != "---" { return None; }
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        if line.trim_end_matches(['\r','\n']) == "---" {
            return Some((&body[..offset],&body[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

fn comparable(input: &str) -> String {
    let Some(mut url) = web_url(input) else { return input.to_owned(); };
    url.set_fragment(None);
    url.to_string()
}
