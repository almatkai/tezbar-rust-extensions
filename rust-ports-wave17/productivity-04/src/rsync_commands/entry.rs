//! A saved rsync command: what it consists of, what is wrong with it, and what is run.
use super::options::KNOWN;
use crate::{kit, programs};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MOST_FILES: usize = 2000;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: String,
    pub destination: String,
    /// The side on another computer: "source", "destination" or "none".
    pub ssh: String,
    pub user: String,
    pub host: String,
    pub port: String,
    pub identity: String,
    /// Long options without the dashes: `archive`, `exclude=*.log`.
    pub options: Vec<String>,
    pub before: String,
    pub after: String,
    pub pinned: bool,
    /// Whether the user has agreed to run it as it is now.
    pub confirmed: bool,
    pub runs: u64,
    pub created: i64,
}

/// One option per line, with or without the dashes.
pub fn read_options(text: &str) -> Vec<String> {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    lines.map(|line| line.strip_prefix("--").unwrap_or(line).to_owned()).collect()
}

fn option_problem(option: &str) -> Option<String> {
    let (name, value) = option.split_once('=').map_or((option, None), |(name, value)| (name, Some(value)));
    let shape = name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let known = KNOWN.iter().find(|(known, ..)| *known == name);
    if !shape {
        Some(format!("\"{}\" is not a long option. Write it like archive or exclude=*.log.", kit::clip(option, 60)))
    } else if value.is_none_or(str::is_empty) && known.is_some_and(|(_, value, _)| !value.is_empty()) {
        Some(format!("Option \"{name}\" needs a value."))
    } else {
        None
    }
}

/// How one argument is written in a terminal. Wildcards in a path stay active.
fn quote(text: &str, path: bool) -> String {
    let plain = |c: char| c.is_alphanumeric() || "_@%+=:,./-".contains(c) || (path && "*?".contains(c));
    let (start, rest) = match text.strip_prefix("~/").filter(|_| path) {
        Some(rest) => ("~/", rest),
        None => ("", text),
    };
    if !text.is_empty() && rest.chars().all(plain) { text.to_owned() } else { format!("{start}'{}'", rest.replace('\'', r"'\''")) }
}

/// `C:\Photos` as the Windows builds of rsync know it: they take `C:` for another computer.
fn unix_path(path: &str, cygwin: bool) -> String {
    let mut chars = path.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some(drive), Some(':'), Some('/' | '\\')) if drive.is_ascii_alphabetic() => {
            format!("{}/{}{}", if cygwin { "/cygdrive" } else { "" }, drive.to_ascii_lowercase(), path[2..].replace('\\', "/"))
        }
        _ => path.to_owned(),
    }
}

/// A path on this computer for rsync.
fn local(path: &str, program: &Path) -> String {
    let path = programs::expand_home(path);
    let path = if cfg!(windows) { unix_path(&path, program.to_string_lossy().to_lowercase().contains("cygwin")) } else { path };
    // rsync must not read a file name as an option.
    if path.starts_with('-') { format!("./{path}") } else { path }
}

/// Whether a name fits a pattern with `*` and `?`.
fn fits(pattern: &[char], name: &[char]) -> bool {
    match (pattern.split_first(), name.split_first()) {
        (None, None) => true,
        (Some(('*', rest)), _) => fits(rest, name) || (!name.is_empty() && fits(pattern, &name[1..])),
        (Some(('?', rest)), Some((_, after))) => fits(rest, after),
        (Some((expected, rest)), Some((found, after))) => expected == found && fits(rest, after),
        _ => false,
    }
}

/// The files behind a path with wildcards, which a terminal would fill in.
fn expand(path: &str) -> Result<Vec<String>, String> {
    let wild = |text: &str| text.contains(['*', '?']);
    if cfg!(windows) || !wild(path) || Path::new(path).exists() {
        return Ok(vec![path.to_owned()]);
    }
    if path.matches('*').count() > 8 {
        return Err("The source path has too many wildcards.".into());
    }
    let mut found = vec![PathBuf::from(if path.starts_with('/') { "/" } else { "." })];
    for part in path.split('/').filter(|part| !part.is_empty()) {
        if !wild(part) {
            found.iter_mut().for_each(|folder| folder.push(part));
            continue;
        }
        let pattern: Vec<char> = part.chars().collect();
        let mut next = vec![];
        for entry in found.iter().filter_map(|folder| std::fs::read_dir(folder).ok()).flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // Hidden files have to be asked for, as in a terminal.
            if (!name.starts_with('.') || part.starts_with('.')) && fits(&pattern, &name.chars().collect::<Vec<_>>()) {
                next.push(entry.path());
            }
            if next.len() > MOST_FILES {
                return Err(format!("More than {MOST_FILES} files match the source path. Copy their folder instead."));
            }
        }
        next.sort();
        found = next;
    }
    found.retain(|path| path.exists());
    let end = if path.ends_with('/') { "/" } else { "" };
    let found: Vec<String> = found.iter().map(|path| format!("{}{end}", path.to_string_lossy())).collect();
    if found.is_empty() { Err("No files match the source path.".into()) } else { Ok(found) }
}

impl Entry {
    /// What has to be fixed before the command can run.
    pub fn problems(&self, name_too: bool) -> Vec<String> {
        let mut out = vec![];
        if name_too && self.name.is_empty() {
            out.push("Name is missing.".into());
        }
        out.extend(self.options.iter().filter_map(|option| option_problem(option)));
        for (path, side) in [(&self.source, "source"), (&self.destination, "destination")] {
            if path.is_empty() {
                out.push(format!("Path is missing for the {side}."));
            }
        }
        if self.remote() {
            if self.host.is_empty() {
                out.push("Hostname is missing for SSH.".into());
            }
            let odd = |text: &str| text.starts_with('-') || text.contains([' ', '/', '\'', '"', '\\']);
            if odd(&self.host) || odd(&self.user) || self.host.contains('@') {
                out.push("The SSH username or hostname has characters it cannot have.".into());
            }
            if !self.port.is_empty() && !self.port.parse::<u16>().is_ok_and(|port| port > 0) {
                out.push("The SSH port is not a number.".into());
            }
            if self.identity.contains(['\'', '"']) {
                out.push("The path of the identity file cannot contain quotation marks.".into());
            }
        }
        out
    }

    fn remote(&self) -> bool {
        matches!(self.ssh.as_str(), "source" | "destination")
    }

    /// The path of one side, with the other computer in front of it.
    fn place(&self, side: &str) -> String {
        let path = if side == "source" { &self.source } else { &self.destination };
        if self.ssh != side {
            return path.clone();
        }
        let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
        format!("{user}{}:{path}", self.host)
    }

    fn connection(&self, identity: &str) -> String {
        let mut out = "ssh".to_owned();
        if !self.port.is_empty() && self.port != "22" {
            out += &format!(" -p {}", self.port);
        }
        if !identity.is_empty() {
            let quoted = if identity.contains(' ') { format!("'{identity}'") } else { identity.to_owned() };
            out += &format!(" -i {quoted}");
        }
        out
    }

    /// The command as it would be typed in a terminal.
    pub fn line(&self) -> String {
        let mut parts = vec!["rsync".to_owned()];
        parts.extend(self.options.iter().map(|option| format!("--{}", quote(option, false))));
        if self.remote() {
            parts.extend(["-e".to_owned(), quote(&self.connection(&self.identity), false)]);
        }
        parts.extend(["source", "destination"].map(|side| quote(&self.place(side), true)));
        parts.join(" ")
    }

    /// Everything that is run, one command below the other.
    pub fn script(&self) -> String {
        let line = self.line();
        [self.before.as_str(), &line, &self.after].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n")
    }

    /// The arguments for rsync. Reads folders when the source has wildcards.
    pub fn arguments(&self, program: &Path) -> Result<Vec<String>, String> {
        let mut out: Vec<String> = vec![];
        for option in &self.options {
            out.push(match option.split_once('=') {
                Some((name, value)) if value.starts_with("~/") => format!("--{name}={}", local(value, program)),
                _ => format!("--{option}"),
            });
        }
        if self.remote() {
            let identity = if self.identity.is_empty() { String::new() } else { local(&self.identity, program) };
            out.extend(["-e".to_owned(), self.connection(&identity)]);
        }
        if self.ssh == "source" {
            out.push(self.place("source"));
        } else {
            out.extend(expand(&local(&self.source, program))?);
        }
        out.push(if self.ssh == "destination" { self.place("destination") } else { local(&self.destination, program) });
        Ok(out)
    }

    /// A copy that was never run.
    pub fn duplicate(&self) -> Self {
        let name = format!("{} Duplicate", self.name);
        Self { id: String::new(), name, pinned: false, confirmed: false, runs: 0, created: 0, ..self.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Entry {
        Entry {
            name: "Фото 📷".into(),
            source: "/a b/".into(),
            destination: "/srv/it's".into(),
            ssh: "destination".into(),
            user: "me".into(),
            host: "site.dev".into(),
            port: "2222".into(),
            identity: "~/.ssh/my key".into(),
            options: read_options("archive\n --exclude=*.log \n\ndelete"),
            before: "echo 1".into(),
            ..Entry::default()
        }
    }

    #[test]
    fn a_command_is_written_and_run_the_same_way() {
        let entry = entry();
        assert!(entry.problems(true).is_empty(), "{:?}", entry.problems(true));
        let expected = r#"echo 1
rsync --archive --'exclude=*.log' --delete -e 'ssh -p 2222 -i '\''~/.ssh/my key'\''' '/a b/' 'me@site.dev:/srv/it'\''s'"#;
        assert_eq!(entry.script(), expected);
        let args = entry.arguments(Path::new("rsync")).unwrap();
        assert_eq!((args[1].as_str(), args[3].as_str()), ("--exclude=*.log", "-e"));
        assert!(args[4].starts_with("ssh -p 2222 -i '") && args[4].ends_with(".ssh/my key'") && !args[4].contains('~'));
        assert_eq!(args[5..], ["/a b/".to_owned(), "me@site.dev:/srv/it's".to_owned()]);
    }

    #[test]
    fn problems_are_named() {
        let mut bad = entry();
        (bad.name, bad.source, bad.host, bad.port) = (String::new(), String::new(), "-oProxyCommand=x".into(), "abc".into());
        bad.options = read_options("exclude\n-avz\nbwlimit=\nmade-up\na;b");
        let said = bad.problems(true).join("\n");
        for part in ["Name is missing", "\"exclude\" needs", "\"-avz\" is not", "\"bwlimit\" needs", "\"a;b\" is not", "for the source", "characters it cannot have", "port is not"] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(!said.contains("made-up"));
        bad.ssh = "none".into();
        assert!(!bad.problems(false).join("\n").contains("SSH"));
        for port in ["0", "70000", "-1", "22 "] {
            assert!(!Entry { port: port.into(), ..entry() }.problems(true).is_empty(), "{port}");
        }
    }

    #[test]
    fn windows_paths_are_not_other_computers() {
        assert_eq!(unix_path(r"C:\My Photos\x", false), "/c/My Photos/x");
        assert_eq!(unix_path("d:/x", true), "/cygdrive/d/x");
        for same in ["/c/x", "host:/x", "C:", "", "é:\\x"] {
            assert_eq!(unix_path(same, false), same);
        }
        assert_eq!(local("-rf", Path::new("rsync")), "./-rf");
    }

    #[test]
    fn wildcards_are_filled_in() {
        let fits = |pattern: &str, name: &str| fits(&pattern.chars().collect::<Vec<_>>(), &name.chars().collect::<Vec<_>>());
        assert!(fits("*.jp?g", "фото.jpeg") && fits("*", "") && fits("a*b*c", "a1b2b3c") && !fits("?", "") && !fits("*.png", "a.jpg"));
        let folder = tempfile::tempdir().unwrap();
        for name in ["a.txt", "б.txt", ".c.txt", "d.log"] {
            std::fs::write(folder.path().join(name), "").unwrap();
        }
        let path = folder.path().to_string_lossy().into_owned();
        if cfg!(windows) {
            assert_eq!(expand("/c/x/*.txt").unwrap(), ["/c/x/*.txt"]);
        } else {
            assert_eq!(expand(&format!("{path}/*.txt")).unwrap(), [format!("{path}/a.txt"), format!("{path}/б.txt")]);
            assert!(expand(&format!("{path}/*.gif")).is_err());
        }
    }

    #[test]
    fn a_copy_starts_fresh() {
        let copy = Entry { id: "1".into(), pinned: true, confirmed: true, runs: 7, created: 5, ..entry() }.duplicate();
        assert_eq!((copy.name.as_str(), copy.id.as_str(), copy.pinned, copy.confirmed, copy.runs), ("Фото 📷 Duplicate", "", false, false, 0));
        let old: Entry = serde_json::from_str(r#"{"name": "x", "unknown": 1}"#).unwrap();
        assert_eq!((old.name.as_str(), old.runs), ("x", 0));
    }
}
