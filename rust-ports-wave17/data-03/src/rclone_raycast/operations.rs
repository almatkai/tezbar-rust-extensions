//! What each operation needs, does and is called in rclone.
use crate::kit::{clean, given, text, Fault};
use serde_json::{json, Map, Value};
use url::Url;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Two folders.
    Folders,
    /// Two files.
    Files,
    /// An address and a file.
    Address,
    /// The files in a folder.
    Folder,
    File,
    /// A folder with everything in it.
    Whole,
    Mount,
}

pub struct Operation {
    pub id: &'static str,
    pub kind: Kind,
    pub about: &'static str,
    /// What the question before the start says will happen.
    effect: &'static str,
    pub button: &'static str,
    /// Groups of main flags besides those every operation takes.
    groups: &'static [&'static str],
    pub blocks: &'static [&'static str],
}

pub const ALL: [Operation; 10] = [
    Operation {
        id: "mount",
        kind: Kind::Mount,
        about: "Shows a remote as a folder of this computer, so that every program can open its files. The folder stays as long as your rclone daemon runs.",
        effect: "The remote appears as a folder. Changes made there are changes of the remote.",
        button: "Mount",
        groups: &[],
        blocks: &["mount", "vfs", "filter"],
    },
    Operation {
        id: "copy",
        kind: Kind::Folders,
        about: "Copies new and changed files from one folder to another. Files that are only in the target stay there.",
        effect: "New and changed files are copied. A changed file REPLACES the one of the same name in the target. Nothing is deleted.",
        button: "Copy",
        groups: &["Copy"],
        blocks: &["filter"],
    },
    Operation {
        id: "copyfile",
        kind: Kind::Files,
        about: "Copies one file, also under a new name.",
        effect: "The file is copied. A file of the same name in the target is REPLACED.",
        button: "Copy File",
        groups: &["Copy"],
        blocks: &[],
    },
    Operation {
        id: "copyurl",
        kind: Kind::Address,
        about: "Downloads a web address straight into a remote, without a copy on this computer.",
        effect: "The address is downloaded. A file of the same name in the target is REPLACED.",
        button: "Download",
        groups: &[],
        blocks: &[],
    },
    Operation {
        id: "sync",
        kind: Kind::Folders,
        about: "Makes the target a mirror of the source. **Files that are only in the target are deleted.**",
        effect: "The target becomes a mirror of the source. Files in the target that are not in the source are DELETED, and changed ones are replaced. This cannot be undone.",
        button: "Sync and Delete",
        groups: &["Copy", "Sync"],
        blocks: &["filter"],
    },
    Operation {
        id: "move",
        kind: Kind::Folders,
        about: "Moves the files of a folder to another one. **They are deleted from the source** after they have arrived.",
        effect: "The files are copied to the target and then DELETED from the source. Files of the same name in the target are replaced. This cannot be undone.",
        button: "Move and Delete Source",
        groups: &["Copy"],
        blocks: &["filter"],
    },
    Operation {
        id: "movefile",
        kind: Kind::Files,
        about: "Moves or renames one file. **It is deleted from the source** after it has arrived.",
        effect: "The file is copied to the target and then DELETED from the source. A file of the same name in the target is replaced. This cannot be undone.",
        button: "Move and Delete Source",
        groups: &["Copy"],
        blocks: &[],
    },
    Operation {
        id: "delete",
        kind: Kind::Folder,
        about: "Deletes the files in a folder and in the folders below it. Filters choose which ones. The folders themselves stay.",
        effect: "The files in this folder and in all folders below it are DELETED. The empty folders stay. This cannot be undone.",
        button: "Delete Files",
        groups: &[],
        blocks: &["filter"],
    },
    Operation {
        id: "deletefile",
        kind: Kind::File,
        about: "Deletes one file. Filters do not apply.",
        effect: "The file is DELETED. This cannot be undone.",
        button: "Delete File",
        groups: &[],
        blocks: &[],
    },
    Operation {
        id: "purge",
        kind: Kind::Whole,
        about: "Deletes a folder or bucket with everything in it. Filters do not apply.",
        effect: "The folder and EVERYTHING in it are DELETED. Filters do not protect anything. This cannot be undone.",
        button: "Delete Everything",
        groups: &[],
        blocks: &[],
    },
];

pub fn find(id: &str) -> Option<&'static Operation> {
    ALL.iter().find(|one| one.id == id)
}

/// The form fields: id, title and hint.
pub fn inputs(kind: Kind) -> &'static [(&'static str, &'static str, &'static str)] {
    const SOURCE: (&str, &str, &str) = ("source", "Source", "remote:/path or /local/path");
    const POINT: &str = if cfg!(windows) { "X: or * for a free letter" } else { "/local/path of an empty folder" };
    match kind {
        Kind::Folders => &[SOURCE, ("destination", "Destination", "remote:/path or /local/path")],
        Kind::Files => &[("source", "Source", "remote:/path/file.txt"), ("destination", "Destination", "remote:/path/file.txt, with the file name")],
        Kind::Address => &[("url", "URL", "https://example.com/file.txt"), ("destination", "Destination", "remote:/path/file.txt, with the file name")],
        Kind::File => &[("source", "File", "remote:/path/file.txt")],
        Kind::Folder | Kind::Whole => &[("source", "Folder", "remote:/path")],
        Kind::Mount => &[SOURCE, ("mountpoint", "Mountpoint", POINT)],
    }
}

/// A call that is ready to be sent once the user agrees.
#[derive(Debug)]
pub struct Plan {
    pub path: String,
    pub body: Map<String, Value>,
    /// Source and target as they are shown.
    pub places: Vec<(&'static str, String)>,
    pub question: String,
    /// What must not appear in a message.
    pub secrets: Vec<String>,
}

fn drive(path: &str) -> bool {
    let mut chars = path.chars();
    cfg!(windows) && chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':')
}

/// Where the path inside a remote begins; nothing for a local path.
fn colon(path: &str) -> Option<usize> {
    if drive(path) {
        return None;
    }
    // The second colon ends a remote that is described on the spot, as in ":sftp,host=x:path".
    let start = usize::from(path.starts_with(':'));
    let at = path.get(start..)?.find([':', '/'])? + start;
    path.get(at..)?.starts_with(':').then_some(at)
}

/// Settings written into the name of a remote can be passwords, so they are left out.
pub fn visible(path: &str) -> String {
    match (path.split_once(','), colon(path)) {
        (Some((name, _)), Some(at)) if name.len() < at => clean(&format!("{name},…{}", path.get(at..).unwrap_or_default()), 500),
        _ => clean(path, 500),
    }
}

fn place<'a>(payload: &'a Value, id: &str, what: &str) -> Result<&'a str, Fault> {
    let path = given(payload, id);
    let wrong = |message: String| Err(Fault::new("Check the Paths", message));
    if path.is_empty() {
        return wrong(format!("The {what} is missing."));
    }
    if path.len() > 4096 || path.chars().any(char::is_control) {
        return wrong(format!("The {what} is not a path."));
    }
    // rclone runs in a folder nobody chose, so a relative path would mean something unexpected.
    let whole = colon(path).is_some() || path.starts_with('/') || drive(path) || (cfg!(windows) && path.starts_with("\\\\"));
    if !whole {
        return wrong(format!("The {what} must be a remote such as remote:/path, or a full local path."));
    }
    Ok(path)
}

/// Splits a path into the folder and the last name.
fn split<'a>(path: &'a str, what: &str) -> Result<(&'a str, &'a str), Fault> {
    let local = colon(path).is_none() && cfg!(windows);
    let slash = path.rfind(|c| c == '/' || (local && c == '\\'));
    let at = slash.max(colon(path)).ok_or_else(|| Fault::new("Check the Paths", format!("The {what} is not complete.")))?;
    let (folder, name) = path.split_at(at + 1);
    if name.is_empty() || name == "." || name == ".." {
        return Err(Fault::new("Check the Paths", format!("The {what} must end with the name of a file or folder.")));
    }
    // "/" and "remote:/" stay as they are; elsewhere the slash is not part of the folder.
    let short = folder.trim_end_matches(['/', '\\']);
    let root = short.is_empty() || short.ends_with(':');
    Ok((if root { folder } else { short }, name))
}

fn same(one: &str, other: &str) -> bool {
    let bare = |path: &str| path.trim_end_matches(['/', '\\']).replace(":/", ":");
    bare(one) == bare(other)
}

/// An address without what may be secret in it.
fn address(raw: &str) -> Result<(Url, String), Fault> {
    let wrong = || Fault::new("Check the URL", "It must be a web address that begins with https:// or http://.");
    let url = Url::parse(raw).map_err(|_| wrong())?;
    if raw.len() > 8192 || !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(wrong());
    }
    let more = if url.query().is_some() { "?…" } else { "" };
    let shown = format!("{}://{}{}{more}", url.scheme(), url.host_str().unwrap_or_default(), url.path());
    Ok((url, clean(&shown, 500)))
}

impl Operation {
    pub fn main_groups(&self) -> Vec<&'static str> {
        let common: &[&str] = &["Performance", "Listing", "Networking", "Check"];
        [self.groups, common].concat()
    }

    /// Reads the form. `flags` are the changed flags and their names.
    pub fn plan(&self, payload: &Value, flags: (Map<String, Value>, Vec<String>)) -> Result<Plan, Fault> {
        let (mut body, names) = flags;
        let (mut places, mut secrets) = (vec![], vec![]);
        let mut put = |all: &[(&str, &str)]| body.extend(all.iter().map(|(name, value)| ((*name).to_owned(), json!(value))));
        let path = match self.kind {
            Kind::Folders | Kind::Files => {
                let (from, to) = (place(payload, "source", "source")?, place(payload, "destination", "destination")?);
                if same(from, to) {
                    return Err(Fault::new("Check the Paths", "Source and destination are the same."));
                }
                places.extend([("From", visible(from)), ("To", visible(to))]);
                if self.kind == Kind::Folders {
                    put(&[("srcFs", from), ("dstFs", to)]);
                    format!("sync/{}", self.id)
                } else {
                    let ((from, file), (to, name)) = (split(from, "source")?, split(to, "destination")?);
                    put(&[("srcFs", from), ("srcRemote", file), ("dstFs", to), ("dstRemote", name)]);
                    format!("operations/{}", self.id)
                }
            }
            Kind::Address => {
                let (url, shown) = address(given(payload, "url"))?;
                let to = place(payload, "destination", "destination")?;
                let (folder, name) = split(to, "destination")?;
                places.extend([("From", shown), ("To", visible(to))]);
                put(&[("url", url.as_str()), ("fs", folder), ("remote", name)]);
                secrets.extend([given(payload, "url").to_owned(), url.to_string()]);
                secrets.extend(url.query().map(str::to_owned));
                "operations/copyurl".into()
            }
            Kind::Folder => {
                let folder = place(payload, "source", "folder")?;
                places.push(("In", visible(folder)));
                put(&[("fs", folder)]);
                "operations/delete".into()
            }
            Kind::File | Kind::Whole => {
                let whole = place(payload, "source", if self.kind == Kind::File { "file" } else { "folder" })?;
                let path = if self.kind == Kind::Whole { whole.trim_end_matches('/') } else { whole };
                let (folder, name) = split(path, "path")?;
                places.push((if self.kind == Kind::File { "File" } else { "Folder" }, visible(whole)));
                put(&[("fs", folder), ("remote", name)]);
                format!("operations/{}", self.id)
            }
            Kind::Mount => {
                let (from, to) = (place(payload, "source", "source")?, given(payload, "mountpoint"));
                let free = cfg!(windows) && to == "*";
                if !free && (colon(to).is_some() || !(to.starts_with('/') || drive(to))) {
                    return Err(Fault::new("Check the Paths", "The mountpoint must be a full local path."));
                }
                places.extend([("Remote", visible(from)), ("Folder", clean(to, 500))]);
                put(&[("fs", from), ("mountPoint", to)]);
                if cfg!(target_os = "macos") {
                    // Works without a system extension.
                    put(&[("mountType", "nfsmount")]);
                }
                "mount/mount".into()
            }
        };
        let mut question: String = places.iter().map(|(title, place)| format!("{title}: {place}\n")).collect();
        question.push_str(&format!("\n{}", self.effect));
        if self.kind == Kind::Folder && !body.contains_key("_filter") {
            question.push_str("\nNo filter is set, so this means ALL files.");
        }
        if !names.is_empty() {
            question.push_str(&format!("\nChanged flags: {}", clean(&names.join(", "), 400)));
        }
        Ok(Plan { path, body, places, question, secrets })
    }
}

// ---- Progress ----

pub fn bytes(value: &Value) -> String {
    let mut number = value.as_f64().filter(|n| n.is_finite() && *n > 0.0).unwrap_or(0.0);
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if number < 1024.0 {
            return if unit == "B" { format!("{number:.0} B") } else { format!("{number:.1} {unit}") };
        }
        number /= 1024.0;
    }
    format!("{number:.1} TiB")
}

/// What the progress page shows about a job.
pub fn facts(stats: &Value) -> Vec<(String, String)> {
    let count = |name: &str| stats[name].as_u64().unwrap_or(0);
    let mut out = vec![("Transferred".to_owned(), format!("{} of {}", bytes(&stats["bytes"]), bytes(&stats["totalBytes"])))];
    out.push(("Files".into(), format!("{} of {}", count("transfers"), count("totalTransfers"))));
    out.push(("Speed".into(), format!("{}/s", bytes(&stats["speed"]))));
    for (name, title) in [("checks", "Compared"), ("renames", "Renamed"), ("deletes", "Deleted Files"), ("deletedDirs", "Deleted Folders"), ("errors", "Errors")] {
        if count(name) > 0 {
            out.push((title.into(), count(name).to_string()));
        }
    }
    if let Some(eta) = stats["eta"].as_u64().filter(|eta| *eta > 0) {
        out.push(("Time Left".into(), format!("{}:{:02}:{:02}", eta / 3600, eta / 60 % 60, eta % 60)));
    }
    let now: Vec<String> = crate::kit::array(&stats["transferring"]).iter().take(4).map(|one| clean(text(one, "name"), 200)).filter(|name| !name.is_empty()).collect();
    out.extend(now.into_iter().map(|name| ("Now".to_owned(), name)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(id: &str, values: Value) -> Result<Plan, Fault> {
        find(id).unwrap().plan(&json!({"formValues": values}), Default::default())
    }

    fn halves(path: &str) -> Option<(&str, &str)> {
        split(path, "path").ok()
    }

    #[test]
    fn paths_are_split_at_the_last_name() {
        assert_eq!(halves("drive:/a/б.txt"), Some(("drive:/a", "б.txt")));
        assert_eq!(halves("drive:b.txt"), Some(("drive:", "b.txt")));
        assert_eq!(halves("drive:/b.txt"), Some(("drive:/", "b.txt")));
        assert_eq!(halves("/b.txt"), Some(("/", "b.txt")));
        assert_eq!(halves("/a/b:c.txt"), Some(("/a", "b:c.txt")));
        assert_eq!(halves(":sftp,host=x:dir/f"), Some((":sftp,host=x:dir", "f")));
        for bad in ["drive:", "drive:/", "/", "drive:/a/", "drive:/a/..", "drive:."] {
            assert_eq!(halves(bad), None, "{bad}");
        }
    }

    #[test]
    fn plans_name_source_target_and_effect() {
        // One letter would be a drive on Windows, for rclone too.
        let sync = plan("sync", json!({"source": " one:/x ", "destination": "/t/ц"})).unwrap();
        assert_eq!((sync.path.as_str(), json!(sync.body)), ("sync/sync", json!({"srcFs": "one:/x", "dstFs": "/t/ц"})));
        assert!(["From: one:/x", "To: /t/ц", "not in the source are DELETED", "cannot be undone"].iter().all(|part| sync.question.contains(part)));
        let moved = plan("movefile", json!({"source": "one:/x/f", "destination": "two:g"})).unwrap();
        assert_eq!(json!(moved.body), json!({"srcFs": "one:/x", "srcRemote": "f", "dstFs": "two:", "dstRemote": "g"}));
        assert!(moved.question.contains("DELETED from the source"));
        let purge = plan("purge", json!({"source": "s3:bucket/"})).unwrap();
        assert_eq!((purge.path.as_str(), json!(purge.body)), ("operations/purge", json!({"fs": "s3:", "remote": "bucket"})));
        assert!(plan("delete", json!({"source": "one:/x"})).unwrap().question.contains("ALL files"));
        let flags = (json!({"_filter": {"MaxSize": "1M"}}).as_object().cloned().unwrap(), vec!["max_size".to_owned()]);
        let delete = find("delete").unwrap().plan(&json!({"formValues": {"source": "one:/x"}}), flags).unwrap();
        assert!(!delete.question.contains("ALL files") && delete.question.contains("Changed flags: max_size"));
        for (id, values) in [
            ("copy", json!({"source": "one:/x", "destination": "one:x/"})),
            ("copy", json!({"source": "one:/x"})),
            ("copy", json!({"source": "folder", "destination": "one:"})),
            ("copy", json!({"source": "~/x", "destination": "one:"})),
            ("purge", json!({"source": "one:/"})),
            ("deletefile", json!({"source": "one:/x/"})),
            ("copyfile", json!({"source": "one:/x", "destination": "two:/folder/"})),
            ("copyurl", json!({"url": "file:///etc/passwd", "destination": "one:/x"})),
            ("mount", json!({"source": "one:", "mountpoint": "two:/x"})),
            ("sync", Value::Null),
        ] {
            assert!(plan(id, values.clone()).is_err(), "{id} {values}");
        }
    }

    #[test]
    fn secrets_in_names_and_addresses_are_not_shown() {
        assert_eq!(visible(":sftp,host=x,pass=geheim:/dir"), ":sftp,…:/dir");
        assert_eq!((visible("drive:/a, b"), visible("/a,b:c")), ("drive:/a, b".into(), "/a,b:c".into()));
        let made = plan("copyurl", json!({"url": "https://me:pw@files.example/a?sig=geheim", "destination": "one:/f"})).unwrap();
        assert_eq!(made.places[0].1, "https://files.example/a?…");
        assert!(!made.question.contains("geheim") && !made.question.contains("pw") && made.secrets.iter().any(|one| one == "sig=geheim"));
    }

    #[test]
    fn sizes() {
        assert_eq!([bytes(&json!(0)), bytes(&json!(1536)), bytes(&json!(5e15)), bytes(&json!("x"))], ["0 B", "1.5 KiB", "4547.5 TiB", "0 B"]);
        assert_eq!(facts(&Value::Null).len(), 3);
    }

    #[cfg(windows)]
    #[test]
    fn drives_are_local() {
        assert_eq!(halves("C:\\a\\b.txt"), Some(("C:\\a", "b.txt")));
        assert_eq!(halves("C:\\b.txt"), Some(("C:\\", "b.txt")));
        assert_eq!(halves("C:/a/b.txt"), Some(("C:/a", "b.txt")));
        assert!(plan("mount", json!({"source": "a:", "mountpoint": "*"})).is_ok());
    }
}
