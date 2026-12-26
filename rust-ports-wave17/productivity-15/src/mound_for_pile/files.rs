//! The files of Pile: `~/Piles/piles.json` names the journals, each journal has an `index.json` and
//! its posts in folders by year and month. New things are added; what is there keeps its bytes.
use crate::html;
use crate::kit::{self, text, Fault};
use chrono::{DateTime, Local, TimeDelta, Utc};
use serde_json::{json, Value};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

const LARGEST: u64 = 32 * 1024 * 1024;
const LARGEST_POST: u64 = 2 * 1024 * 1024;
/// More posts than this are not listed.
pub const MOST: usize = 3000;

pub struct Highlight {
    pub name: &'static str,
    pub color: &'static str,
    pub sign: &'static str,
}

pub static HIGHLIGHTS: [Highlight; 3] = [
    Highlight { name: "Highlight", color: "#FF703A", sign: "🟠" },
    Highlight { name: "Do later", color: "#4de64d", sign: "🟢" },
    Highlight { name: "New idea", color: "#017AFF", sign: "🔵" },
];

fn failed(what: &str, error: &std::io::Error) -> Fault {
    let why = match error.kind() {
        ErrorKind::PermissionDenied => "Tezbar may not use this folder. Check its permissions.".to_owned(),
        ErrorKind::StorageFull => "The disk is full.".into(),
        ErrorKind::NotFound => "The file or folder is not there any more.".into(),
        _ => kit::line(&error.to_string()),
    };
    Fault::titled(what, why)
}

fn read(path: &Path, most: u64) -> std::io::Result<String> {
    let mut raw = String::new();
    fs::File::open(path)?.take(most + 1).read_to_string(&mut raw)?;
    if raw.len() as u64 > most {
        return Err(std::io::Error::other("The file is too large"));
    }
    Ok(raw)
}

/// The list that a file of Pile holds, together with its text. `None` when there is no file.
fn list(path: &Path) -> Result<Option<(String, Vec<Value>)>, Fault> {
    let raw = match read(path, LARGEST) {
        Ok(raw) => raw,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed("Pile Cannot Be Read", &error)),
    };
    let entries = serde_json::from_str::<Vec<Value>>(raw.trim_start_matches('\u{feff}'));
    let entries = entries.map_err(|_| Fault::titled("Pile Cannot Be Read", format!("{} does not hold a list. It was left as it is.", path.display())))?;
    Ok(Some((raw, entries)))
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    First,
    Last,
}

/// The text of a list with one more entry. Everything else stays as it was written.
fn grown(raw: &str, entry: &Value, end: End) -> Option<String> {
    let empty = serde_json::from_str::<Vec<Value>>(raw.trim_start_matches('\u{feff}')).ok()?.is_empty();
    let comma = if empty { "" } else { "," };
    Some(match end {
        End::First => {
            let (before, after) = raw.split_once('[')?;
            format!("{before}[{entry}{comma}{after}")
        }
        End::Last => {
            let (before, after) = raw.rsplit_once(']')?;
            format!("{}{comma}{entry}]{after}", before.trim_end())
        }
    })
}

/// Adds an entry to a list on disk. The file is replaced in one step, and only if nobody else has
/// written to it in the meantime.
fn add(path: &Path, entry: &Value, end: End) -> Result<(), Fault> {
    const WHAT: &str = "Pile's List Was Not Changed";
    // The file may be a link, for example to a folder that is synchronised.
    let path = &fs::canonicalize(path).map_err(|error| failed(WHAT, &error))?;
    let folder = path.parent().ok_or_else(Fault::unknown)?;
    for _ in 0..5 {
        let gone = || Fault::titled(WHAT, "The list is not there any more.");
        let (raw, _) = list(path)?.ok_or_else(gone)?;
        let text = grown(&raw, entry, end).ok_or_else(|| Fault::titled(WHAT, "The list could not be extended."))?;
        let write = || -> std::io::Result<Option<tempfile::NamedTempFile>> {
            let mut file = tempfile::Builder::new().prefix(".mound-").tempfile_in(folder)?;
            file.write_all(text.as_bytes())?;
            fs::set_permissions(file.path(), fs::metadata(path)?.permissions())?;
            file.as_file().sync_all()?;
            Ok((read(path, LARGEST)? == raw).then_some(file))
        };
        if let Some(file) = write().map_err(|error| failed(WHAT, &error))? {
            return file.persist(path).map(drop).map_err(|error| failed(WHAT, &error.error));
        }
    }
    Err(Fault::titled(WHAT, "Another program keeps changing it. Try again."))
}

fn create(path: &Path, content: &str) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(content.as_bytes()).and_then(|()| file.sync_all()).inspect_err(|_| {
        // Half a file is of no use, and this one was made just now.
        let _ = fs::remove_file(path);
    })
}

pub fn register(home: &Path) -> PathBuf {
    home.join("Piles").join("piles.json")
}

/// The journals that Pile knows.
pub fn piles(home: &Path) -> Result<Vec<Value>, Fault> {
    let entries = list(&register(home))?.map(|(_, entries)| entries).unwrap_or_default();
    let good = entries.iter().filter(|pile| Path::new(text(pile, "path")).is_absolute());
    Ok(good.take(500).map(|pile| json!({"name": kit::line(text(pile, "name")), "path": text(pile, "path")})).collect())
}

/// Why a name cannot be the name of a folder.
pub fn problem(name: &str, windows: bool) -> Option<&'static str> {
    let banned: &[char] = if windows { &['/', '\\', ':', '*', '?', '"', '<', '>', '|'] } else { &['/', ':'] };
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|port| stem.strip_prefix(port).is_some_and(|n| n.len() == 1 && n != "0" && n.bytes().all(|b| b.is_ascii_digit())));
    if name.is_empty() {
        return Some("Enter a name");
    }
    if name.contains(banned) || name.contains(char::is_control) {
        return Some(if windows { "A name cannot contain / \\ : * ? \" < > |" } else { "A name cannot contain / or :" });
    }
    if name.starts_with('.') || (windows && (name.ends_with('.') || numbered || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL"))) {
        return Some("This name cannot be used for a folder");
    }
    (name.len() > 200).then_some("This name is too long")
}

/// Makes a new journal and returns its path. A folder that is a journal already is refused.
pub fn create_pile(home: &Path, name: &str, theme: &str, place: &Path) -> Result<String, Fault> {
    const WHAT: &str = "The Pile Was Not Created";
    let known = list(&register(home))?;
    if !place.is_absolute() || !place.is_dir() {
        return Err(Fault::titled(WHAT, "The location is not a folder. Choose another one."));
    }
    let folder = place.join(name);
    let path = folder.to_string_lossy().into_owned();
    let taken = known.iter().flat_map(|(_, entries)| entries).any(|pile| Path::new(text(pile, "path")) == folder || text(pile, "name") == name);
    if taken {
        return Err(Fault::titled(WHAT, "Pile has a journal with this name already."));
    }
    match fs::create_dir(&folder) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        other => other.map_err(|error| failed(WHAT, &error))?,
    }
    // A link with this name could lead somewhere else.
    let real = |path: &Path| fs::canonicalize(path).map_err(|error| failed(WHAT, &error));
    if real(&folder)?.parent() != Some(real(place)?.as_path()) {
        return Err(Fault::titled(WHAT, "Something with this name leads to another place. Choose another name."));
    }
    let index = folder.join("index.json");
    create(&index, "[]").map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => Fault::titled(WHAT, "This folder holds a journal already. It was not changed."),
        _ => failed(WHAT, &error),
    })?;
    let entry = json!({"name": name, "path": path, "theme": theme});
    let added = match known {
        Some(_) => add(&register(home), &entry, End::Last),
        None => fs::create_dir_all(home.join("Piles")).and_then(|()| create(&register(home), &format!("[{entry}]"))).map_err(|error| failed(WHAT, &error)),
    };
    if added.is_err() {
        // Only what was made just now; a folder with other files in it stays.
        let _ = fs::remove_file(&index).and_then(|()| fs::remove_dir(&folder));
    }
    added.map(|()| path)
}

/// Where a post is. A path from the index that leads out of the journal is not used.
fn place(pile: &Path, relative: &str) -> Option<PathBuf> {
    // Pile writes the separator of the system it runs on.
    let relative = relative.replace('\\', "/");
    let inside = !relative.is_empty() && Path::new(&relative).components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    let path = inside.then(|| pile.join(&relative))?;
    let (real, root) = (fs::canonicalize(path).ok()?, fs::canonicalize(pile).ok()?);
    real.starts_with(root).then_some(real)
}

/// The text of a post after the block with its data.
fn body(raw: &str) -> &str {
    let raw = raw.trim_start_matches('\u{feff}');
    let Some(rest) = raw.strip_prefix("---").filter(|rest| rest.starts_with(['\n', '\r'])) else { return raw };
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        at += line.len();
        if at > 2 && line.trim_end() == "---" {
            return rest.get(at..).unwrap_or_default();
        }
    }
    raw
}

/// The posts of a journal in the order of its index, newest first, and whether there are more.
pub fn posts(pile: &Path) -> Result<(Vec<Value>, bool), Fault> {
    let missing = || Fault::titled("No Journal in This Folder", format!("There is no index.json in {}. Open the journal in Pile once.", pile.display()));
    let (_, entries) = list(&pile.join("index.json"))?.ok_or_else(missing)?;
    let mut rows = vec![];
    for entry in &entries {
        if rows.len() == MOST {
            return Ok((rows, true));
        }
        let Some(raw) = entry[0].as_str().and_then(|path| place(pile, path)).and_then(|path| read(&path, LARGEST_POST).ok()) else { continue };
        let title = html::first_line(body(&raw));
        rows.push(json!({"path": entry[0], "title": title, "highlight": text(&entry[1], "highlight"), "created": text(&entry[1], "createdAt")}));
    }
    Ok((rows, false))
}

/// A post as Markdown.
pub fn post(pile: &Path, relative: &str) -> Result<String, Fault> {
    let path = place(pile, relative).ok_or_else(|| Fault::titled("Post Not Found", "The post is not in the folder of the journal any more. Refresh and try again."))?;
    let raw = read(&path, LARGEST_POST).map_err(|error| failed("The Post Cannot Be Read", &error))?;
    Ok(html::markdown(body(&raw)))
}

/// The HTML that Pile keeps for typed Markdown. Typed HTML stays visible as text.
fn rendered(typed: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser};
    let events = Parser::new_ext(typed, Options::ENABLE_STRIKETHROUGH).map(|event| match event {
        Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
        // A single line break was typed on purpose.
        Event::SoftBreak => Event::HardBreak,
        other => other,
    });
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, events);
    out
}

/// The data of a new post, as Pile keeps it in the index.
fn data(at: DateTime<Local>, highlight: Option<&Highlight>) -> Value {
    let now = at.with_timezone(&Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    json!({
        "title": "", "createdAt": now, "updatedAt": now, "highlight": highlight.map(|one| one.name), "highlightColor": highlight.map(|one| one.color),
        "tags": [], "replies": [], "attachments": [], "isReply": false, "isAI": false,
    })
}

/// The same data at the top of the file. Every value is one of ours, so quoting is simple.
fn written(data: &Value, typed: &str) -> String {
    let order = ["title", "createdAt", "updatedAt", "highlight", "highlightColor", "tags", "replies", "attachments", "isReply", "isAI"];
    let lines: Vec<String> = order.iter().map(|name| match &data[*name] {
        Value::String(value) => format!("{name}: '{value}'"),
        other => format!("{name}: {other}"),
    }).collect();
    format!("---\n{}\n---\n{}\n", lines.join("\n"), rendered(typed).trim_end())
}

/// Writes a new post and puts it at the top of the index.
pub fn create_post(pile: &Path, typed: &str, highlight: Option<&Highlight>, now: DateTime<Local>) -> Result<(), Fault> {
    const WHAT: &str = "The Post Was Not Created";
    let index = pile.join("index.json");
    if list(&index)?.is_none() {
        return Err(Fault::titled(WHAT, "This folder has no journal of Pile."));
    }
    let root = fs::canonicalize(pile).map_err(|error| failed(WHAT, &error))?;
    // The name is the time in seconds. If it is taken, the next second is.
    for ahead in 0..60 {
        let at = now.checked_add_signed(TimeDelta::seconds(ahead)).ok_or_else(Fault::unknown)?;
        let relative = at.format("%Y/%b/%y%m%d-%H%M%S.md").to_string();
        let path = pile.join(&relative);
        let folder = path.parent().ok_or_else(Fault::unknown)?;
        fs::create_dir_all(folder).map_err(|error| failed(WHAT, &error))?;
        if !fs::canonicalize(folder).is_ok_and(|real| real.starts_with(&root)) {
            return Err(Fault::titled(WHAT, "The folder for this month leads out of the journal."));
        }
        let data = data(now, highlight);
        match create(&path, &written(&data, typed)) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            other => other.map_err(|error| failed(WHAT, &error))?,
        }
        return add(&index, &json!([relative, data]), End::First).inspect_err(|_| {
            // Without its entry Pile would never show the post, and the text is still in the form.
            let _ = fs::remove_file(&path);
        });
    }
    Err(Fault::titled(WHAT, "There are too many posts from this minute. Try again."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(second: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 3, 5, 14, 7, second).unwrap()
    }

    #[test]
    fn an_entry_is_added_without_touching_the_others() {
        let entry = json!({"a": 1});
        assert_eq!(grown("[]", &entry, End::First).unwrap(), "[{\"a\":1}]");
        assert_eq!(grown(" [ ]\n", &entry, End::Last).unwrap(), " [{\"a\":1}]\n");
        let old = "[ [\"x]\", {\"t\" : 1.50, \"новое\":\"\\u0416\"}],\n 2 ]\n";
        assert_eq!(grown(old, &entry, End::First).unwrap(), format!("[{{\"a\":1}},{}", &old[1..]));
        assert_eq!(grown(old, &entry, End::Last).unwrap(), format!("{},{{\"a\":1}}]\n", &old[..old.len() - 3]));
        for bad in ["", "{}", "[1", "[1]]"] {
            assert_eq!(grown(bad, &entry, End::First), None, "{bad}");
        }
    }

    #[test]
    fn a_post_is_written_once_and_never_over_another() {
        let temp = tempfile::tempdir().unwrap();
        let index = temp.path().join("index.json");
        fs::write(&index, "[[\"2020/Jan/old.md\",{\"own\":  1}]]").unwrap();
        create_post(temp.path(), "Привет **мир**\nдва <script>", Some(&HIGHLIGHTS[1]), at(9)).unwrap();
        create_post(temp.path(), "second", None, at(9)).unwrap();
        let first = fs::read_to_string(temp.path().join("2026/Mar/260305-140709.md")).unwrap();
        assert!(first.starts_with("---\ntitle: ''\ncreatedAt: '20") && first.contains("highlight: 'Do later'\nhighlightColor: '#4de64d'\ntags: []\n"), "{first}");
        assert!(first.ends_with("isAI: false\n---\n<p>Привет <strong>мир</strong><br />\nдва &lt;script&gt;</p>\n"), "{first}");
        let raw = fs::read_to_string(&index).unwrap();
        assert!(raw.starts_with("[[\"2026/Mar/260305-140710.md\",") && raw.ends_with(",[\"2020/Jan/old.md\",{\"own\":  1}]]"), "{raw}");
        let (posts, more) = posts(temp.path()).unwrap();
        assert_eq!((posts.len(), more, text(&posts[1], "title"), text(&posts[1], "highlight")), (2, false, "Привет мир", "Do later"));
        assert!(post(temp.path(), "2026/Mar/260305-140709.md").unwrap().starts_with("Привет **мир**"));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2, "no temporary file is left");
    }

    #[test]
    fn a_damaged_index_stops_everything() {
        let temp = tempfile::tempdir().unwrap();
        assert!(create_post(temp.path(), "x", None, at(1)).is_err());
        for bad in ["", "{}", "[1", "nonsense"] {
            fs::write(temp.path().join("index.json"), bad).unwrap();
            assert!(create_post(temp.path(), "x", None, at(1)).is_err() && posts(temp.path()).is_err());
            assert_eq!(fs::read_to_string(temp.path().join("index.json")).unwrap(), bad);
        }
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_path_in_the_index_stays_inside_the_journal() {
        let temp = tempfile::tempdir().unwrap();
        let pile = temp.path().join("pile");
        fs::create_dir_all(pile.join("a")).unwrap();
        fs::write(pile.join("a/b.md"), "in").unwrap();
        fs::write(temp.path().join("out.md"), "out").unwrap();
        assert!(place(&pile, "a/b.md").is_some() && place(&pile, "a\\b.md").is_some());
        let absolute = temp.path().join("out.md");
        for bad in ["../out.md", "a/../../out.md", "", "gone.md", &absolute.to_string_lossy()] {
            assert_eq!(place(&pile, bad), None, "{bad}");
        }
    }

    #[test]
    fn a_new_pile_never_replaces_one() {
        let (home, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert!(piles(home.path()).unwrap().is_empty());
        let path = create_pile(home.path(), "Дневник", "light", other.path()).unwrap();
        assert_eq!(Path::new(&path), other.path().join("Дневник"));
        fs::write(Path::new(&path).join("index.json"), "[1]").unwrap();
        assert!(create_pile(home.path(), "Дневник", "dark", other.path()).unwrap_err().message.contains("already"));
        fs::create_dir(other.path().join("mine")).unwrap();
        fs::write(other.path().join("mine/index.json"), "[2]").unwrap();
        assert!(create_pile(home.path(), "mine", "dark", other.path()).unwrap_err().message.contains("already"));
        assert_eq!(fs::read_to_string(other.path().join("mine/index.json")).unwrap(), "[2]");
        assert_eq!(fs::read_to_string(Path::new(&path).join("index.json")).unwrap(), "[1]");
        create_pile(home.path(), "two", "dark", other.path()).unwrap();
        let names: Vec<String> = piles(home.path()).unwrap().iter().map(|pile| text(pile, "name").to_owned()).collect();
        assert_eq!(names, ["Дневник", "two"]);
        fs::write(register(home.path()), "broken").unwrap();
        assert!(create_pile(home.path(), "three", "dark", other.path()).is_err() && !other.path().join("three").exists());
    }

    #[test]
    fn names_stay_names() {
        for good in ["Journal", "Мой день 📚", "v1.2", "COM10"] {
            assert_eq!((problem(good, true), problem(good, false)), (None, None), "{good}");
        }
        for bad in ["", "..", ".", ".x", "a/b", "../x", "a:b", "a\nb", &"ж".repeat(101)] {
            assert!(problem(bad, true).is_some() && problem(bad, false).is_some(), "{bad}");
        }
        for bad in ["a\\b", "What?", "con", "NUL.txt", "lpt1", "end."] {
            assert!(problem(bad, true).is_some(), "{bad}");
        }
    }

    #[test]
    fn the_block_at_the_top_is_not_part_of_the_text() {
        assert_eq!(body("---\ntitle: ''\n---\n<p>a</p>\n"), "<p>a</p>\n");
        assert_eq!(body("---\r\ntitle: ''\r\n---\r\nx"), "x");
        for whole in ["<p>a</p>", "--- a", "---\nopen", ""] {
            assert_eq!(body(whole), whole);
        }
    }
}
