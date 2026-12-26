//! The slides folder: its files, their front matter and their slides. Nothing outside it is touched.
use crate::kit::{self, Fault};
use serde_json::{json, Value};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

/// Largest file that is read.
const LARGEST: u64 = 2 * 1024 * 1024;
/// Presentations a folder may show.
const MOST: usize = 500;

pub const REVEAL: &str = if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" };
pub const TRASH: &str = if cfg!(windows) { "Move to Recycle Bin" } else { "Move to Trash" };

#[derive(Clone)]
pub struct Folder {
    pub dir: PathBuf,
    /// Slides are separated by empty lines instead of rulers.
    pub newline: bool,
}

/// A plain file name, without any way out of the folder.
pub fn is_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(part)), None) if part == name) && !name.contains(['/', '\\', ':', '\0'])
}

fn trouble(what: &str, error: &std::io::Error) -> Fault {
    let reason = match error.kind() {
        ErrorKind::NotFound => "It does not exist any more.".into(),
        ErrorKind::PermissionDenied => "Tezbar has no permission for it.".into(),
        ErrorKind::InvalidData => "It is no text, or it is too large.".into(),
        _ => format!("{error}."),
    };
    Fault::titled(what, reason)
}

async fn blocking<T: Send + 'static>(what: &'static str, work: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> Result<T, Fault> {
    let result = tokio::task::spawn_blocking(work).await.map_err(|_| Fault::titled(what, "The work was interrupted."))?;
    result.map_err(|error| trouble(what, &error))
}

fn read(path: &Path) -> std::io::Result<String> {
    let mut content = String::new();
    // One byte more than allowed shows that a file is too large, also while it grows.
    let size = fs::File::open(path)?.take(LARGEST + 1).read_to_string(&mut content)?;
    if u64::try_from(size).is_ok_and(|size| size > LARGEST) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(content)
}

fn deck(path: &Path, newline: bool) -> Option<Value> {
    let name = path.file_name()?.to_str()?;
    if !is_name(name) || !path.extension()?.eq_ignore_ascii_case("md") {
        return None;
    }
    let about = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    let created = about.created().or_else(|_| about.modified()).ok()?.duration_since(UNIX_EPOCH).ok();
    let created = created.and_then(|since| i64::try_from(since.as_millis()).ok());
    let Ok(content) = read(path) else {
        return Some(json!({"name": name, "headline": "", "content": "*This file cannot be read as text.*", "created": created}));
    };
    let deck = parse(&content, newline);
    Some(json!({
        "name": name, "headline": deck.headline, "content": tezbar_port_kit::ui::bounded(&deck.body, 60_000), "pages": deck.slides.len(),
        "paginate": deck.style.paginate, "icon": deck.style.icon, "created": created,
    }))
}

impl Folder {
    pub fn from(setting: &str, separator: &str) -> Result<Self, Fault> {
        let home = || kit::home().ok_or_else(|| Fault::from("The home folder of this user was not found"));
        let dir = match setting.strip_prefix('~') {
            Some("") => home()?,
            Some(rest) if rest.starts_with(['/', '\\']) => home()?.join(rest.trim_start_matches(['/', '\\'])),
            _ => PathBuf::from(setting),
        };
        if !dir.is_absolute() {
            return Err(Fault::setup("Slides Folder Not Usable", "Choose the slides folder in the extension settings."));
        }
        Ok(Self { dir, newline: separator == "newline" })
    }

    pub fn path(&self, name: &str) -> Result<PathBuf, Fault> {
        if is_name(name) { Ok(self.dir.join(name)) } else { Err("This is not the name of a file in the slides folder".into()) }
    }

    pub async fn has(&self, name: &str) -> bool {
        match self.path(name) {
            Ok(path) => tokio::fs::symlink_metadata(path).await.is_ok(),
            Err(_) => false,
        }
    }

    pub async fn read(&self, name: &str) -> Result<String, Fault> {
        let path = self.path(name)?;
        blocking("The File Cannot Be Read", move || read(&path)).await
    }

    /// Writes the whole file or leaves the old one as it is.
    pub async fn write(&self, name: &str, content: String) -> Result<(), Fault> {
        let (dir, path) = (self.dir.clone(), self.path(name)?);
        blocking("The File Cannot Be Written", move || {
            fs::create_dir_all(&dir)?;
            let mut file = tempfile::Builder::new().prefix(".tezbar-").tempfile_in(&dir)?;
            file.write_all(content.as_bytes())?;
            file.as_file().sync_all()?;
            #[cfg(unix)]
            {
                // Like any new document, and not only for this program.
                use std::os::unix::fs::PermissionsExt;
                file.as_file().set_permissions(fs::Permissions::from_mode(0o644))?;
            }
            file.persist(&path).map(|_| ()).map_err(|error| error.error)
        })
        .await
    }

    pub async fn create(&self) -> Result<(), Fault> {
        let dir = self.dir.clone();
        blocking("The Folder Cannot Be Created", move || fs::create_dir_all(dir)).await
    }

    /// The Markdown files by name, or `None` when there is no such folder.
    pub async fn decks(&self) -> Result<Option<Vec<Value>>, Fault> {
        let folder = self.clone();
        blocking("The Slides Folder Cannot Be Read", move || {
            let entries = match fs::read_dir(&folder.dir) {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                entries => entries?,
            };
            let mut paths: Vec<PathBuf> = entries.filter_map(|entry| Some(entry.ok()?.path())).collect();
            paths.sort();
            Ok(Some(paths.iter().filter_map(|path| deck(path, folder.newline)).take(MOST).collect()))
        })
        .await
    }
}

/// What the front matter of a file says.
#[derive(Debug, Default, PartialEq)]
pub struct Style {
    pub theme_name: String,
    pub paginate: bool,
    pub icon: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Deck {
    pub style: Style,
    /// The text without the front matter.
    pub body: String,
    pub headline: String,
    pub slides: Vec<String>,
    pub paginate: bool,
}

/// A line of three or more dashes.
fn is_ruler(line: &str) -> bool {
    let line = line.trim();
    line.len() >= 3 && line.bytes().all(|b| b == b'-')
}

/// Splits off the block between two rulers at the start of the text.
fn front_matter(content: &str) -> (Style, &str) {
    let mut style = Style::default();
    let Some((first, rest)) = content.split_once('\n').filter(|(first, _)| is_ruler(first)) else { return (style, content) };
    let mut at = first.len() + 1;
    for line in rest.split_inclusive('\n') {
        at += line.len();
        if is_ruler(line) {
            return (style, &content[at..]);
        }
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim().trim_matches(['"', '\'']);
        match name.trim() {
            "theme" => style.theme_name = value.into(),
            "paginate" => style.paginate = value == "true",
            "icon" => style.icon = tezbar_port_kit::ui::clean_line(value, 60),
            _ => {}
        }
    }
    // The block never ends, so it is no front matter.
    (Style::default(), content)
}

/// Notes for the presenter and instructions for Marp are not part of a slide.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        let Some(length) = rest[start..].find("-->") else { break };
        out.push_str(&rest[..start]);
        rest = &rest[start + length + 3..];
    }
    out + rest
}

fn split(body: &str, newline: bool) -> Vec<String> {
    if newline {
        return body.split("\n\n\n").map(|slide| without_comments(slide).trim().to_owned()).collect();
    }
    let mut slides = vec![String::new()];
    let mut code = false;
    for line in body.split_inclusive('\n') {
        code ^= line.trim_start().starts_with("```");
        match slides.last_mut() {
            Some(slide) if code || !is_ruler(line) => slide.push_str(line),
            _ => slides.push(String::new()),
        }
    }
    slides.iter().map(|slide| without_comments(slide).trim().to_owned()).collect()
}

pub fn parse(content: &str, newline: bool) -> Deck {
    let content = content.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (style, body) = front_matter(&content);
    let body = body.trim();
    let headline = body.lines().find(|line| line.starts_with('#')).map(|line| tezbar_port_kit::ui::clean_line(&line.replace('#', ""), 300)).unwrap_or_default();
    Deck { paginate: style.paginate, slides: split(body, newline), body: body.to_owned(), headline, style }
}

pub fn with_front_matter(content: &str, title: &str, theme: &str, paginate: bool) -> String {
    let content = content.trim_start();
    if content.starts_with("---") {
        // The text brings its own.
        return content.to_owned();
    }
    let body = if content.is_empty() { format!("# {title}\n") } else { content.to_owned() };
    format!("---\nmarp: true\ntheme: {theme}\npaginate: {paginate}\n---\n\n{body}")
}

/// What a new file starts with.
pub fn starter(newline: bool) -> String {
    let separator = if newline { "\n\n\n" } else { "\n\n---\n\n" };
    format!("# Untitled Presentation\n\nYour first slide.{separator}# Second Slide\n")
}

/// The file name for a title: small letters, digits and underscores.
pub fn name_for(title: &str) -> String {
    let name: String = title.trim().to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).take(80).collect();
    // Windows keeps some short names, such as "con", for devices.
    let device = ["con", "prn", "aux", "nul"].contains(&name.as_str()) || (name.len() == 4 && (name.starts_with("com") || name.starts_with("lpt")));
    format!("{}{name}.md", if device || name.is_empty() { "slides_" } else { "" })
}

/// The web page of a presentation lies beside it.
pub fn page_name(name: &str) -> String {
    format!("{}.html", name.rsplit_once('.').map_or(name, |(stem, _)| stem))
}

#[cfg(all(windows, not(feature = "fixture-network")))]
pub async fn trash(path: PathBuf) -> Result<(), Fault> {
    let result = tokio::task::spawn_blocking(move || recycle(&path)).await;
    result.map_err(|_| Fault::from("Moving the file was interrupted"))?.map_err(|error| Fault::titled("File Not Moved", error))
}

#[cfg(all(windows, not(feature = "fixture-network")))]
fn recycle(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW};
    if !path.is_absolute() || !path.is_file() {
        return Err("The file does not exist any more.".into());
    }
    // The list of files ends with a second zero.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING;
    // SAFETY: the structure is plain data; the list of files outlives the call and ends with two zeros.
    let (code, aborted) = unsafe {
        let mut order: SHFILEOPSTRUCTW = std::mem::zeroed();
        order.wFunc = FO_DELETE;
        order.pFrom = from.as_ptr();
        order.fFlags = flags as u16;
        (SHFileOperationW(&mut order), order.fAnyOperationsAborted)
    };
    match code {
        0 if aborted == 0 => Ok(()),
        0 => Err("Windows left the file where it is.".into()),
        code => Err(format!("Windows could not move it (error {code}). Another program may be using it.")),
    }
}

/// Test builds have a trash of their own.
#[cfg(all(windows, feature = "fixture-network"))]
pub async fn trash(path: PathBuf) -> Result<(), Fault> {
    let folder = kit::home().ok_or("no test folder")?.join("Trash");
    blocking("File Not Moved", move || {
        fs::create_dir_all(&folder)?;
        fs::rename(&path, folder.join(path.file_name().unwrap_or_default()))
    })
    .await
}

#[cfg(not(windows))]
pub async fn trash(path: PathBuf) -> Result<(), Fault> {
    if !path.is_file() {
        return Err(Fault::titled("File Not Moved", "The file does not exist any more."));
    }
    let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/osascript"));
    for line in ["on run argv", "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)", "end run"] {
        command.arg("-e").arg(line);
    }
    command.arg(path).kill_on_drop(true).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let status = tokio::time::timeout(std::time::Duration::from_secs(60), command.status()).await;
    if matches!(status, Ok(Ok(status)) if status.success()) {
        return Ok(());
    }
    Err(Fault::titled("File Not Moved", "Finder did not move it. Allow Tezbar to control Finder in System Settings, Privacy & Security, Automation, if macOS asks."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slides_and_front_matter_are_read() {
        let deck = parse("---\r\nmarp: true\r\ntheme: \"gaia\"\r\npaginate: true\r\nicon: Star\r\n---\r\n\r\n# Привет 👋\r\n\r\n| a | b |\r\n|---|---|\r\n| 1 | 2 |\r\n\r\n---\r\n\r\n```\r\n---\r\n```\r\n<!-- note -->\r\n-----\r\n", false);
        assert_eq!((deck.style.theme_name.as_str(), deck.paginate, deck.style.icon.as_str(), deck.headline.as_str()), ("gaia", true, "Star", "Привет 👋"));
        assert_eq!(deck.slides, ["# Привет 👋\n\n| a | b |\n|---|---|\n| 1 | 2 |", "```\n---\n```", ""]);
    }

    #[test]
    fn odd_files_do_no_harm() {
        assert_eq!(parse("", false).slides, [""]);
        assert_eq!(parse("---", false).slides, ["", ""]);
        assert_eq!(parse("---\nnever closed", false).slides, ["", "never closed"]);
        assert_eq!(parse("a <!-- open", false).slides, ["a <!-- open"]);
        assert_eq!(parse("a\n\n\nb\n---\nc", true).slides, ["a", "b\n---\nc"]);
        assert_eq!(parse("\u{feff}# Т", false).headline, "Т");
    }

    #[test]
    fn names_stay_in_the_folder() {
        assert_eq!(name_for("My Talk: 2026!"), "my_talk__2026_.md");
        assert_eq!(name_for("Доклад 😀"), "доклад__.md");
        assert_eq!((name_for("CON"), name_for("com1"), name_for("")), ("slides_con.md".into(), "slides_com1.md".into(), "slides_.md".into()));
        assert_eq!(name_for("../../etc/passwd"), "______etc_passwd.md");
        assert!(name_for(&"я".repeat(500)).len() < 200);
        for bad in ["", ".", "..", "../a.md", "a/b.md", "a\\b.md", "/etc/passwd", "C:\\a.md", "a.md:x"] {
            assert!(!is_name(bad), "{bad}");
        }
        assert!(is_name("доклад 1.md"));
        assert_eq!((page_name("a.b.md"), page_name("x")), ("a.b.html".into(), "x.html".into()));
    }

    #[test]
    fn a_new_file_can_be_read_again() {
        let text = with_front_matter("", "Мой доклад", "uncover", true);
        let deck = parse(&text, false);
        assert_eq!((deck.style.theme_name.as_str(), deck.paginate, deck.headline.as_str()), ("uncover", true, "Мой доклад"));
        assert_eq!(with_front_matter("---\ntheme: x\n---\nA", "T", "gaia", true), "---\ntheme: x\n---\nA");
        assert_eq!(parse(&starter(false), false).slides.len(), 2);
        assert_eq!(parse(&starter(true), true).slides.len(), 2);
    }

    #[test]
    fn large_and_binary_files_are_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        fs::write(&path, vec![b'a'; 2 * 1024 * 1024 + 1]).unwrap();
        assert_eq!(read(&path).unwrap_err().kind(), ErrorKind::InvalidData);
        fs::write(&path, [0xff, 0xfe, 0]).unwrap();
        assert_eq!(read(&path).unwrap_err().kind(), ErrorKind::InvalidData);
        assert!(deck(&path, false).unwrap()["content"].as_str().unwrap().contains("cannot be read"));
    }
}
