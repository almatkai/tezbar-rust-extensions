//! Runs git in one repository and reads what it prints.
use crate::kit::{self, Fault};
use crate::{places, process};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// For commands that talk to a server.
pub const NETWORK: u64 = 200;
const LOCAL: u64 = 60;

pub struct Repo {
    git: PathBuf,
    pub folder: PathBuf,
}

impl Repo {
    pub fn at(folder: PathBuf) -> Result<Self, Fault> {
        let git = places::program("git").ok_or_else(|| {
            Fault::titled("Git Is Not Installed", "Install Git, then try again. If it is installed, make sure it is in the PATH.").with("Get Git", "open", "https://git-scm.com/downloads")
        })?;
        Ok(Self { git, folder })
    }

    /// The working copy that `folder` is part of.
    pub async fn around(folder: &Path) -> Result<Self, Fault> {
        if !folder.is_absolute() || !folder.is_dir() {
            return Err(Fault::titled("Folder Not Found", format!("There is no folder {}.", folder.display())));
        }
        let repo = Self::at(folder.into())?;
        let found = repo.run(&["rev-parse", "--show-toplevel"], LOCAL).await?;
        let top = found.stdout.trim_end_matches('\n');
        if !found.success || top.is_empty() {
            // Git also refuses folders that belong to somebody else, and says so.
            return Err(Fault::titled("Not a Git Repository", format!("{}: {}", folder.display(), found.reason())));
        }
        let top: PathBuf = Path::new(top).components().collect();
        // The path the user knows stays, also if a part of it is a link.
        let same = matches!((top.canonicalize(), folder.canonicalize()), (Ok(a), Ok(b)) if a == b);
        Ok(if same { repo } else { Self { folder: top, ..repo } })
    }

    pub fn name(&self) -> String {
        self.folder.file_name().map_or_else(|| self.folder.display().to_string(), |name| name.to_string_lossy().into_owned())
    }

    pub async fn run(&self, args: &[&str], seconds: u64) -> Result<process::Output, Fault> {
        // File names are only names, never patterns.
        let settings = ["--no-pager", "--literal-pathspecs", "-c", "core.quotePath=false", "-c", "color.ui=false"];
        let all: Vec<&str> = settings.iter().chain(args).copied().collect();
        // Nobody could answer a question in a terminal, or save a file in an editor, that is not there.
        let mut job = process::Job::new(&self.git, &all, &self.folder).set("GIT_TERMINAL_PROMPT", "0").set("GIT_MERGE_AUTOEDIT", "no").set("GIT_EDITOR", "true").set("LC_MESSAGES", "C");
        if seconds == NETWORK {
            if let Some(socket) = agent(&self.folder).await {
                job = job.set("SSH_AUTH_SOCK", socket);
            }
        }
        Ok(job.seconds(seconds).run().await?)
    }

    /// The output of a command that has to succeed.
    pub async fn say(&self, args: &[&str], trouble: &str) -> Result<String, Fault> {
        let done = self.run(args, LOCAL).await?;
        if done.success { Ok(done.stdout) } else { Err(Fault::titled(trouble, done.reason())) }
    }

    pub async fn status(&self) -> Result<(Value, Vec<Value>), Fault> {
        Ok(status(&self.say(&["--no-optional-locks", "status", "--porcelain=2", "--branch", "-z"], "Could Not Read the Status").await?))
    }

    /// The branches, the one with the newest commit first.
    pub async fn branches(&self) -> Result<Vec<Value>, Fault> {
        let format = "--format=%(HEAD)%09%(refname)%09%(worktreepath)";
        Ok(branches(&self.say(&["for-each-ref", "--sort=-committerdate", format, "refs/heads"], "Could Not Read the Branches").await?))
    }

    /// Where a push of this branch goes: the name of the remote and the full name of the branch there.
    pub async fn destination(&self, branch: &str) -> Result<(String, String), Fault> {
        let format = "--format=%(refname)%09%(push:remotename)%09%(push:remoteref)%09%(upstream:remotename)%09%(upstream:remoteref)";
        let full = format!("refs/heads/{branch}");
        let said = self.say(&["for-each-ref", format, &full], "Could Not Read the Branch").await?;
        destination(&said, &full).ok_or_else(|| Fault::titled("No Branch to Push To", format!("The branch “{branch}” does not follow a branch on a server.")))
    }

    pub fn has_submodules(&self) -> bool {
        self.folder.join(".gitmodules").is_file()
    }

    pub async fn submodules(&self) -> Result<Vec<Value>, Fault> {
        if !self.has_submodules() {
            return Ok(vec![]);
        }
        let found = self.run(&["config", "--file", ".gitmodules", "-z", "--get-regexp", r"^submodule\..*\.(path|url)$"], LOCAL).await?;
        Ok(submodules(&found.stdout))
    }
}

/// The SSH agent of the login session, which a program started by an app does not know.
#[cfg(target_os = "macos")]
async fn agent(folder: &Path) -> Option<String> {
    if places::TEST_BUILD {
        return None;
    }
    let found = process::Job::new(Path::new("/bin/launchctl"), &["getenv", "SSH_AUTH_SOCK"], folder).seconds(5).run().await.ok()?;
    Some(found.stdout.trim().to_owned()).filter(|socket| !socket.is_empty())
}

#[cfg(not(target_os = "macos"))]
async fn agent(_folder: &Path) -> Option<String> {
    // Elsewhere ssh finds its agent by itself.
    None
}

/// Reads `git status --porcelain=2 --branch -z`: the branch and the changed files.
fn status(raw: &str) -> (Value, Vec<Value>) {
    let mut branch = json!({"name": "", "upstream": "", "ahead": 0, "behind": 0});
    let mut files = vec![];
    let mut records = raw.split('\0');
    while let Some(record) = records.next() {
        let Some((kind, rest)) = record.split_once(' ') else { continue };
        // The path is the last field and may itself hold spaces.
        let field = |count: usize| rest.splitn(count, ' ').collect::<Vec<_>>();
        let changes = |code: &str| (code.chars().next().unwrap_or('.'), code.chars().nth(1).unwrap_or('.'));
        match kind {
            "#" => match rest.split_once(' ') {
                Some(("branch.head", name)) => branch["name"] = json!(name),
                Some(("branch.upstream", name)) => branch["upstream"] = json!(name),
                Some(("branch.ab", counts)) => {
                    for count in counts.split(' ') {
                        let field = if count.starts_with('+') { "ahead" } else { "behind" };
                        branch[field] = json!(count.get(1..).and_then(|n| n.parse::<u64>().ok()).unwrap_or_default());
                    }
                }
                _ => {}
            },
            "1" => {
                if let [code, module, .., path] = field(8)[..] {
                    files.push(file(path, changes(code), module, true));
                }
            }
            "2" => {
                let from = records.next().unwrap_or_default();
                if let [code, module, _, _, _, _, _, score, path] = field(9)[..] {
                    let mut entry = file(path, changes(code), module, true);
                    entry["from"] = json!(from);
                    entry["score"] = json!(score.get(1..).and_then(|n| n.parse::<u64>().ok()));
                    files.push(entry);
                }
            }
            "u" => {
                if let [code, module, .., path] = field(10)[..] {
                    files.push(file(path, changes(code), module, true));
                }
            }
            "?" | "!" => files.push(file(rest, ('.', if kind == "?" { '?' } else { '!' }), "", false)),
            _ => {}
        }
    }
    (branch, files)
}

fn file(path: &str, (staged, unstaged): (char, char), module: &str, tracked: bool) -> Value {
    json!({"path": path, "staged": staged.to_string(), "unstaged": unstaged.to_string(), "module": module.starts_with('S'), "tracked": tracked})
}

/// What a letter of the status means, and its color.
pub fn meaning(code: &str) -> (&'static str, &'static str) {
    match code {
        "M" => ("Modified", "blue"),
        "T" => ("Type changed", "blue"),
        "A" => ("Added", "green"),
        "D" => ("Deleted", "red"),
        "R" => ("Renamed", "magenta"),
        "C" => ("Copied", "magenta"),
        "U" => ("Unmerged", "orange"),
        "?" => ("Untracked", "green"),
        "!" => ("Ignored", "secondarytext"),
        _ => ("", ""),
    }
}

/// Lines of a star for the current branch, the full name, and the folder it is checked out in.
fn branches(listing: &str) -> Vec<Value> {
    let read = |line: &str| {
        let mut fields = line.splitn(3, '\t');
        let (star, name) = (fields.next()?, fields.next()?.strip_prefix("refs/heads/")?);
        let current = star.trim() == "*";
        let folder = fields.next().filter(|folder| !folder.is_empty() && !current);
        Some(json!({"name": name, "current": current, "folder": folder}))
    };
    listing.lines().filter_map(read).collect()
}

fn destination(said: &str, branch: &str) -> Option<(String, String)> {
    let fields: Vec<&str> = said.lines().find_map(|line| line.strip_prefix(branch)?.strip_prefix('\t'))?.split('\t').collect();
    fields.chunks(2).find_map(|pair| match pair {
        // A dot stands for this repository itself, and a dash in front would be an option.
        [remote, name] if !remote.is_empty() && !remote.starts_with(['-', '.']) && name.starts_with("refs/heads/") => Some(((*remote).into(), (*name).into())),
        _ => None,
    })
}

/// Reads `git config -z --get-regexp`: a key, a line break and a value for each record.
fn submodules(raw: &str) -> Vec<Value> {
    let mut found: Vec<Value> = vec![];
    for (key, value) in raw.split('\0').filter_map(|record| record.split_once('\n')) {
        let Some((name, field)) = key.strip_prefix("submodule.").and_then(|key| key.rsplit_once('.')) else { continue };
        if !matches!(field, "path" | "url") {
            continue;
        }
        let place = found.iter().position(|module| module["name"] == name).unwrap_or_else(|| {
            found.push(json!({"name": name, "path": "", "url": ""}));
            found.len() - 1
        });
        if let Some(module) = found.get_mut(place) {
            module[field] = json!(value);
        }
    }
    found.retain(|module| !kit::text(module, "path").is_empty());
    found
}

/// The web page of a remote repository, if its address tells.
pub fn web_page(url: &str) -> Option<String> {
    if let Some((host, path)) = url.strip_prefix("git@").and_then(|rest| rest.split_once(':')) {
        return Some(format!("https://{host}/{}", path.strip_suffix(".git").unwrap_or(path)));
    }
    url.starts_with("https://").then(|| url.to_owned())
}

/// Why a name cannot be one of a branch or a worktree.
pub fn odd_name(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("is required")
    } else if name.chars().any(|c| "~^:?*[\\".contains(c) || c.is_whitespace() || c.is_control()) {
        Some("cannot have spaces or any of ~ ^ : ? * [ \\")
    } else if name.starts_with('-') {
        Some("cannot start with a dash")
    } else if name.split('/').any(|part| matches!(part, "" | "." | "..")) {
        Some("cannot have an empty part, “.” or “..” between slashes")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_is_read() {
        let hash = "1111111111111111111111111111111111111111";
        let raw = [
            "# branch.oid abc".to_owned(),
            "# branch.head новая/ветка".into(),
            "# branch.upstream origin/main".into(),
            "# branch.ab +2 -13".into(),
            format!("1 .M N... 100644 100644 100644 {hash} {hash} src/a file 🚀.rs"),
            format!("1 M. SCMU 160000 160000 160000 {hash} {hash} libs/sub"),
            format!("2 RM N... 100644 100644 100644 {hash} {hash} R097 new name.txt"),
            "1 old name.txt".into(),
            format!("u UU N... 100644 100644 100644 100644 {hash} {hash} {hash} both.txt"),
            "? notes/".into(),
            "1 broken".into(),
            String::new(),
        ]
        .join("\0");
        let (branch, files) = status(&raw);
        assert_eq!(branch, json!({"name": "новая/ветка", "upstream": "origin/main", "ahead": 2, "behind": 13}));
        let paths: Vec<&str> = files.iter().map(|f| kit::text(f, "path")).collect();
        assert_eq!(paths, ["src/a file 🚀.rs", "libs/sub", "new name.txt", "both.txt", "notes/"]);
        assert_eq!((&files[0]["staged"], &files[0]["unstaged"], &files[0]["module"]), (&json!("."), &json!("M"), &json!(false)));
        assert_eq!((&files[1]["staged"], &files[1]["module"]), (&json!("M"), &json!(true)));
        assert_eq!((&files[2]["from"], &files[2]["score"]), (&json!("1 old name.txt"), &json!(97)));
        assert_eq!((&files[4]["unstaged"], &files[4]["tracked"]), (&json!("?"), &json!(false)));
        assert_eq!(status("").1.len(), 0);
    }

    #[test]
    fn branches_and_their_folders_are_read() {
        let rows = branches("*\trefs/heads/main\t/work/app\n \trefs/heads/fix\t/work/fix it\n \trefs/heads/ж/🚀\t\n");
        assert_eq!(
            rows,
            [
                json!({"name": "main", "current": true, "folder": null}),
                json!({"name": "fix", "current": false, "folder": "/work/fix it"}),
                json!({"name": "ж/🚀", "current": false, "folder": null})
            ]
        );
    }

    #[test]
    fn a_push_has_one_named_target() {
        let target = |line: &str| destination(line, "refs/heads/a");
        let pair = |remote: &str, name: &str| Some((remote.to_owned(), name.to_owned()));
        assert_eq!(target("refs/heads/a\tfork\trefs/heads/a\torigin\trefs/heads/main\n"), pair("fork", "refs/heads/a"));
        assert_eq!(target("refs/heads/a\torigin\t\torigin\trefs/heads/main\n"), pair("origin", "refs/heads/main"));
        for none in ["", "refs/heads/a\t\t\t\t\n", "refs/heads/ab\to\trefs/heads/ab\t\t\n", "refs/heads/a\t-x\trefs/heads/a\t.\trefs/heads/main\n"] {
            assert_eq!(target(none), None, "{none}");
        }
    }

    #[test]
    fn submodules_are_read() {
        let found = submodules("submodule.lib.one.path\nlibs/one\0submodule.lib.one.url\ngit@example.com:a/one.git\0submodule.x.url\n../x\0");
        assert_eq!(found, [json!({"name": "lib.one", "path": "libs/one", "url": "git@example.com:a/one.git"})]);
        assert_eq!(web_page("git@example.com:a/one.git").as_deref(), Some("https://example.com/a/one"));
        assert_eq!([web_page("https://example.com/x"), web_page("../x"), web_page("ssh://git@x/y")], [Some("https://example.com/x".into()), None, None]);
    }

    #[test]
    fn names_are_checked() {
        for good in ["feature/ж-🚀", "v1.2", "a@b"] {
            assert_eq!(odd_name(good), None, "{good}");
        }
        for bad in ["", "-D", "a b", "a~1", "a:b", "..", "../x", "a//b", "/a", "a\\b", "a\u{7}"] {
            assert!(odd_name(bad).is_some(), "{bad}");
        }
    }
}
