//! Git Worktrees: the extra working folders of the repositories in one directory.
//!
//! Git is always started with a list of arguments. Before a worktree is removed, the folder is
//! read again, the question names what would be lost, and changes that were never committed need a
//! second answer. The branch of a removed worktree stays.
use crate::{
    kit::{self, After, App, Fault, Row, View},
    places, process,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "repositories";
/// Folders looked at in the directory of the repositories.
const FOLDERS: usize = 5000;
const BRANCHES: usize = 1000;
const LOCAL: u64 = 60;
/// Checking out a large repository takes a while.
const CHECKOUT: u64 = 280;

struct Repo {
    git: PathBuf,
    folder: PathBuf,
}

/// A working folder beside the main one.
#[derive(Debug, Clone, Default, PartialEq)]
struct Worktree {
    path: String,
    commit: String,
    branch: String,
    /// Git's reason, when somebody locked it.
    locked: Option<String>,
}

impl Repo {
    fn at(folder: &str) -> Result<Self, Fault> {
        let git = places::program("git").ok_or_else(|| {
            Fault::titled("Git Is Not Installed", "Install Git, then try again. If it is installed, make sure it is in the PATH.").link("Get Git", "https://git-scm.com/downloads")
        })?;
        let folder = PathBuf::from(folder);
        if !folder.is_absolute() || !folder.join(".git").is_dir() {
            return Err(Fault::titled("Repository Not Found", format!("There is no Git repository at {}.", places::short(&folder))));
        }
        Ok(Self { git, folder })
    }

    async fn run(&self, folder: &Path, args: &[&str], seconds: u64) -> Result<process::Output, Fault> {
        let settings = ["--no-pager", "-c", "core.quotePath=false", "-c", "color.ui=false"];
        let all: Vec<&str> = settings.iter().chain(args).copied().collect();
        // Nobody could answer a question in a terminal that is not there.
        let job = process::Job::new(&self.git, &all, folder).set("GIT_TERMINAL_PROMPT", "0").set("LC_MESSAGES", "C");
        Ok(job.seconds(seconds).run().await?)
    }

    /// The output of a command that has to succeed.
    async fn say(&self, folder: &Path, args: &[&str], seconds: u64, trouble: &str) -> Result<String, Fault> {
        let done = self.run(folder, args, seconds).await?;
        if done.success { Ok(done.stdout) } else { Err(Fault::titled(trouble, done.reason())) }
    }

    async fn worktrees(&self) -> Result<Vec<Worktree>, Fault> {
        Ok(worktrees(&self.say(&self.folder, &["worktree", "list", "--porcelain"], LOCAL, "Could Not List the Worktrees").await?))
    }

    /// Changed and new files of a worktree that no commit holds.
    async fn changes(&self, path: &str) -> Result<Vec<String>, Fault> {
        let args = ["--no-optional-locks", "status", "--porcelain", "--no-renames", "-z"];
        let said = self.say(Path::new(path), &args, LOCAL, "Could Not Read the Status").await?;
        Ok(said.split('\0').filter_map(|record| record.get(3..)).filter(|name| !name.is_empty()).map(str::to_owned).collect())
    }

    async fn branches(&self) -> Result<Vec<String>, Fault> {
        let said = self.say(&self.folder, &["for-each-ref", "--format=%(refname)", "refs/heads"], LOCAL, "Could Not Read the Branches").await?;
        Ok(said.lines().filter_map(|line| line.trim().strip_prefix("refs/heads/")).take(BRANCHES).map(str::to_owned).collect())
    }
}

/// Reads `git worktree list --porcelain`. The first entry is the repository itself.
fn worktrees(raw: &str) -> Vec<Worktree> {
    let read = |entry: &str| {
        let mut found = Worktree::default();
        for line in entry.lines() {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "worktree" => found.path = Path::new(rest).components().collect::<PathBuf>().to_string_lossy().into_owned(),
                "HEAD" => found.commit = rest.to_owned(),
                "branch" => found.branch = rest.strip_prefix("refs/heads/").unwrap_or(rest).to_owned(),
                "locked" => found.locked = Some(rest.to_owned()),
                _ => {}
            }
        }
        (!found.path.is_empty()).then_some(found)
    };
    raw.split("\n\n").skip(1).filter_map(read).collect()
}

/// The repositories in the directory, and the directory itself when it is one.
fn repositories(root: &Path) -> Result<Vec<PathBuf>, Fault> {
    let entries = std::fs::read_dir(root).map_err(|error| Fault::setup("Directory Not Found", format!("Tezbar cannot read {}: {error}. Check the Git repo directory in the extension settings.", places::short(root))))?;
    let mut found: Vec<PathBuf> = entries.take(FOLDERS).flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path()).collect();
    found.push(root.to_path_buf());
    found.retain(|folder| folder.join(".git").is_dir());
    found.sort();
    Ok(found)
}

fn root(payload: &Value) -> Result<PathBuf, Fault> {
    let root = places::expand(kit::setting(payload, "rootDir").unwrap_or_default());
    if root.is_absolute() { Ok(root) } else { Err(Fault::setup("Directory Missing", "Enter the full path of the directory with your Git repositories in the extension settings.")) }
}

fn short(path: &str) -> String {
    places::short(Path::new(path))
}

/// Why a name cannot be one of a branch.
fn odd_name(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("is required")
    } else if name.chars().any(|c| "~^:?*[\\\"<>|".contains(c) || c.is_whitespace() || c.is_control()) {
        Some("cannot have spaces or any of ~ ^ : ? * [ \\ \" < > |")
    } else if name.starts_with('-') {
        Some("cannot start with a dash")
    } else if name.split('/').any(|part| part.is_empty() || part.starts_with('.') || part.ends_with('.') || part.ends_with(".lock")) || name.contains("..") || name.contains("@{") || name == "@" {
        Some("has a part that Git does not allow")
    } else {
        None
    }
}

/// Where a new worktree goes: beside the repository.
fn place(repo: &str, prefix: &str, branch: &str) -> Option<PathBuf> {
    let name = if prefix.is_empty() { branch.to_owned() } else { format!("{prefix}-{branch}") };
    Some(Path::new(repo).parent()?.join(name).components().collect())
}

/// Some of the names, for a question.
fn some(names: &[String]) -> String {
    let mut out: Vec<String> = names.iter().take(8).map(|name| ui::clean_line(name, 120)).collect();
    if names.len() > out.len() {
        out.push(format!("and {} more", names.len() - out.len()));
    }
    out.join("\n")
}

async fn overview(folder: PathBuf) -> Value {
    let name = folder.to_string_lossy().into_owned();
    let read = async {
        let repo = Repo::at(&name)?;
        let mut rows = vec![];
        for one in repo.worktrees().await? {
            let missing = !Path::new(&one.path).is_dir();
            // One damaged worktree must not hide the others.
            let dirty = if missing { Ok(false) } else { repo.changes(&one.path).await.map(|files| !files.is_empty()) };
            rows.push(json!({"path": one.path, "commit": one.commit, "branch": one.branch, "locked": one.locked.is_some(), "missing": missing, "dirty": dirty.as_ref().ok(), "trouble": dirty.err().map(|fault| fault.message)}));
        }
        Ok::<_, Fault>(rows)
    };
    match read.await {
        Ok(rows) => json!({"repo": name, "worktrees": rows}),
        Err(fault) => json!({"repo": name, "worktrees": [], "trouble": fault.message}),
    }
}

struct Worktrees;

impl Worktrees {
    async fn load_view(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let root = root(payload)?;
        screen["root"] = json!(root.to_string_lossy());
        for (name, setting) in [("editor", "editorApp"), ("terminal", "terminalApp")] {
            screen[name] = json!(kit::chosen(payload, setting).map(|app| app.name));
        }
        let mut found = kit::blocking(move || repositories(&root)).await?;
        found.retain(|repo| repo.join(".git").join("worktrees").is_dir());
        if let Some(first) = found.first() {
            // Without Git every repository would report the same problem.
            Repo::at(&first.to_string_lossy())?;
        }
        let mut repos = kit::fan_out(found, 6, overview).await;
        repos.retain(|repo| !repo["trouble"].is_null() || !kit::array(&repo["worktrees"]).is_empty());
        screen["repos"] = json!(repos);
        Ok(())
    }

    async fn load_form(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let root = root(payload)?;
        let shown = places::short(&root);
        let repos: Vec<String> = kit::blocking(move || repositories(&root)).await?.iter().map(|repo| repo.to_string_lossy().into_owned()).collect();
        if repos.is_empty() {
            return Err(Fault::setup("No Git Repositories", format!("There is no Git repository in {shown}. Check the Git repo directory in the extension settings.")));
        }
        let store = sdk::read_store(ctx, STORE).await?;
        let wanted = [kit::text(screen, "repo"), kit::text(&store, "last")].into_iter().find(|wanted| repos.iter().any(|repo| repo == wanted));
        let repo = wanted.unwrap_or(&repos[0]).to_owned();
        let branches = Repo::at(&repo)?.branches().await?;
        let saved = &store["settings"][repo.as_str()];
        let known = |name: &str| branches.iter().any(|branch| branch == name);
        let start = [kit::text(saved, "start"), "main", "master"].into_iter().find(|name| known(name)).map(str::to_owned).or_else(|| branches.first().cloned());
        screen["prefix"] = json!(kit::text(saved, "prefix"));
        screen["start"] = json!(start);
        screen["repo"] = json!(repo);
        screen["repos"] = json!(repos);
        screen["branches"] = json!(branches);
        // The app keeps what was typed into a field, so other defaults need other fields.
        screen["round"] = json!(screen["round"].as_u64().unwrap_or(0).saturating_add(1));
        Ok(())
    }

    fn draw_view(screen: &Value, view: &mut View) -> Value {
        let mut children = vec![];
        for repo in kit::array(&screen["repos"]) {
            let mut rows = vec![];
            let name = kit::text(repo, "repo");
            let trouble = kit::text(repo, "trouble");
            if !trouble.is_empty() {
                let again = kit::refresh(view);
                rows.push(Row { id: name, title: "Could not list the worktrees", subtitle: trouble, icon: kit::icon("warning", "red"), actions: vec![again], ..Row::default() }.build());
            }
            for one in kit::array(&repo["worktrees"]) {
                let path = kit::text(one, "path");
                let title = Path::new(path).strip_prefix(kit::text(screen, "root")).map_or_else(|_| short(path), |rest| rest.display().to_string());
                let mut actions = vec![];
                if one["missing"] != true {
                    for app in ["editor", "terminal"] {
                        let label = kit::text(screen, app);
                        if !label.is_empty() {
                            actions.push(view.action(&format!("Open in {label}"), app, path));
                        }
                    }
                }
                actions.push(kit::danger(view, "Remove Worktree", "remove", json!({"repo": name, "path": path})));
                actions.push(view.action("Add Worktree", "push", json!({"kind": "add", "repo": name})));
                actions.push(kit::copy(view, "Copy Path", path, "Path copied"));
                actions.push(kit::refresh(view));
                let branch = if kit::text(one, "branch").is_empty() { "detached" } else { kit::text(one, "branch") };
                let commit = kit::text(one, "commit").get(..7).unwrap_or("none");
                let mark = |on: bool, text: &str| if on { text.to_owned() } else { String::new() };
                let extras = vec![mark(one["locked"] == true, "Locked"), mark(one["missing"] == true, "Folder is missing"), mark(one["trouble"].is_string(), "Status unknown"), mark(one["dirty"] == true, "Dirty")];
                rows.push(Row { id: path, title: &title, subtitle: &format!("{branch} @ {commit}"), icon: kit::icon("folder", "blue"), extras, actions }.build());
            }
            children.push(ui::section(&short(name), rows));
        }
        if children.is_empty() {
            let actions = [view.action("Add Worktree", "push", json!({"kind": "add"})), view.action("Open Settings", "settings", Value::Null), kit::refresh(view)];
            let title = format!("No Worktrees in {}", short(kit::text(screen, "root")));
            children.push(kit::nothing(&title, "Add a worktree, or choose another directory in the settings.", &actions));
        }
        kit::list(children, json!({"searchBarPlaceholder": "Search worktrees"}))
    }

    fn draw_form(screen: &Value, view: &mut View) -> Value {
        let word = |name: &str| kit::text(screen, name);
        let repos = kit::array(&screen["repos"]).iter().filter_map(Value::as_str).map(|repo| (repo.to_owned(), short(repo))).collect();
        let mut repo = kit::choice("repo", "Repo", word("repo"), repos);
        kit::live(view, &mut repo, "repo");
        let mut prefix = kit::field("TextField", &round(screen, "prefix"), "Directory Prefix", json!(word("prefix")), json!({"placeholder": "Shared by the folders of this repo's worktrees"}));
        kit::live(view, &mut prefix, "prefix");
        let mut branch = kit::field("TextField", "branch", "New Branch Name", json!(""), json!({"placeholder": "Branch of the new worktree", "required": true}));
        kit::live(view, &mut branch, "branch");
        let mut children = vec![repo, prefix, branch];
        let branches = kit::array(&screen["branches"]);
        if branches.is_empty() {
            children.push(kit::describe("Starting Branch", "This repository has no branch with a commit yet, so there is nothing to start from."));
        } else {
            let options = branches.iter().filter_map(Value::as_str).map(|name| (name.to_owned(), name.to_owned())).collect();
            let mut start = kit::choice(&round(screen, "start"), "Starting Branch", word("start"), options);
            kit::live(view, &mut start, "start");
            children.push(start);
        }
        let summary = match place(word("repo"), word("prefix"), word("branch")).filter(|_| odd_name(word("branch")).is_none()) {
            Some(path) => format!("The worktree goes to {} with the new branch {}, starting from {}.", places::short(&path), word("branch"), word("start")),
            None => "Enter the name of the new branch. The worktree goes into a folder beside the repository.".into(),
        };
        children.push(kit::describe("Summary", &summary));
        let submit = view.submit("Add Worktree", "add", Value::Null);
        kit::form(children, vec![submit])
    }

    async fn remove(ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let (repo, path) = (Repo::at(kit::text(data, "repo"))?, kit::text(data, "path"));
        let gone = || Fault::titled("Worktree Not Found", "Git does not list this worktree any more. Refresh the list.");
        let one = repo.worktrees().await?.into_iter().find(|one| one.path == path).ok_or_else(gone)?;
        let name = short(path);
        if let Some(reason) = &one.locked {
            let reason = if reason.is_empty() { String::new() } else { format!(" The reason is: {reason}") };
            return Err(Fault::titled("The Worktree Is Locked", format!("Unlock it with “git worktree unlock” first.{reason}")));
        }
        let present = Path::new(path).is_dir();
        let changes = if present { repo.changes(path).await? } else { vec![] };
        let branch = if one.branch.is_empty() { "It has no branch, so commits made only here become hard to find.".to_owned() } else { format!("The branch {} and its commits stay.", one.branch) };
        let mut message = format!("{name}\n\n{branch}");
        if !changes.is_empty() {
            message.push_str(&format!("\n\nIt has {} that no commit holds:\n{}", counted(changes.len()), some(&changes)));
        } else if present {
            message.push_str("\n\nThe folder is deleted, together with files that Git ignores, such as builds.");
        }
        if !kit::confirm(ctx, "Remove this worktree?", &message, "Remove Worktree").await? {
            return Ok(After::Stay);
        }
        let mut args = vec!["worktree", "remove"];
        if !changes.is_empty() {
            let title = format!("Delete {} for good?", counted(changes.len()));
            let message = format!("These changes were never committed and cannot be brought back:\n{}\n\nTo keep them, choose Cancel and commit them first.", some(&changes));
            if !kit::confirm(ctx, &title, &message, "Delete Changes and Remove").await? {
                return Ok(After::Stay);
            }
            if repo.changes(path).await? != changes {
                return Err(Fault::titled("The Files Have Changed", "Something changed in the worktree while Tezbar was asking. Nothing was removed; try again."));
            }
            args.push("--force");
        }
        args.extend(["--", path]);
        repo.say(&repo.folder, &args, CHECKOUT, "Could Not Remove the Worktree").await?;
        Ok(After::Done(format!("Removed {name}")))
    }

    async fn add(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let typed = |name: &str| kit::text(&payload["formValues"], name).trim().to_owned();
        let (prefix, branch, start) = (typed(&round(screen, "prefix")), typed("branch"), typed(&round(screen, "start")));
        // The choices on screen belong to this repository, even when a change is still on its way.
        let repo = kit::text(screen, "repo").to_owned();
        if !typed("repo").is_empty() && typed("repo") != repo {
            return Err(Fault::titled("The Repo Was Just Changed", "Check the prefix and the starting branch, then add the worktree."));
        }
        if let Some(why) = odd_name(&branch) {
            return Err(Fault::titled("Check the Branch Name", format!("The name of the new branch {why}.")));
        }
        if prefix.chars().any(|c| "/\\:*?\"<>|".contains(c) || c.is_control()) || prefix.starts_with('.') {
            return Err(Fault::titled("Check the Prefix", "The prefix is part of a folder name. It cannot start with a dot or have any of / \\ : * ? \" < > |"));
        }
        if !kit::array(&screen["branches"]).iter().any(|name| *name == start) {
            return Err(Fault::titled("Choose a Starting Branch", "The new branch needs an existing one to start from."));
        }
        let path = place(&repo, &prefix, &branch).ok_or("The repository has no folder around it")?;
        if path.exists() {
            return Err(Fault::titled("The Folder Exists", format!("There already is something at {}.", places::short(&path))));
        }
        let git = Repo::at(&repo)?;
        let (target, from) = (path.to_string_lossy().into_owned(), format!("refs/heads/{start}"));
        git.say(&git.folder, &["worktree", "add", "--no-track", "-b", &branch, "--", &target, &from], CHECKOUT, "Could Not Add the Worktree").await?;
        let remember = move |store: &mut Value| {
            let store = store.as_object_mut().ok_or("The saved file is damaged")?;
            store.insert("last".into(), json!(repo));
            let settings = store.entry("settings").or_insert_with(|| json!({}));
            if let Some(settings) = settings.as_object_mut() {
                settings.insert(repo, json!({"prefix": prefix, "start": start}));
            }
            Ok(())
        };
        // The worktree exists from here on: what fails now is said, but is no failure to add it.
        let mut trouble = sdk::update_store(ctx, STORE, remember).await.err();
        if let Some(editor) = kit::chosen(payload, "editorApp") {
            trouble = kit::open_with(ctx, &editor, &target).await.err().map(|fault| fault.message).or(trouble);
        }
        let name = places::short(&path);
        Ok(After::Left(match trouble {
            Some(trouble) => format!("Added {name}. {trouble}"),
            None => format!("Added {name}"),
        }))
    }
}

fn counted(count: usize) -> String {
    if count == 1 { "1 changed file".into() } else { format!("{count} changed files") }
}

fn round(screen: &Value, name: &str) -> String {
    format!("{name}{}", screen["round"].as_u64().unwrap_or(0))
}

impl App for Worktrees {
    fn home(&self, command: &str, _: &Value) -> Value {
        json!({"kind": if command == "add" { "add" } else { "view" }})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "add" { Self::load_form(ctx, payload, screen).await } else { Self::load_view(payload, screen).await }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "add" { ("Add Worktree".into(), Self::draw_form(screen, view)) } else { ("Worktrees".into(), Self::draw_view(screen, view)) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "editor" | "terminal" => {
                let setting = if verb == "editor" { "editorApp" } else { "terminalApp" };
                let app = kit::chosen(payload, setting).ok_or_else(|| Fault::setup("No Application Chosen", "Choose one in the extension settings."))?;
                kit::open_with(ctx, &app, data.as_str().unwrap_or_default()).await?;
                Ok(After::Stay)
            }
            "remove" => Self::remove(ctx, &data).await,
            "add" => Self::add(ctx, payload, screen).await,
            "repo" | "prefix" | "branch" | "start" => {
                let value = ui::clean_line(kit::text(&payload["formValues"], "value"), 1000);
                let same = screen[verb] == value;
                screen[verb] = json!(value);
                Ok(if verb == "repo" && !same { After::Reload } else { After::Redraw })
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Worktrees, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_git_is_read() {
        let raw = "worktree /work/app\nHEAD 1111111111\nbranch refs/heads/main\n\nworktree /work/ж 🚀\nHEAD 2222222222\nbranch refs/heads/feature/x\nlocked on a stick\n\nworktree /work/loose\nHEAD 3333333333\ndetached\nprunable gone\n\n";
        let found = worktrees(raw);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].path, Path::new("/work/ж 🚀").to_string_lossy().replace('/', std::path::MAIN_SEPARATOR_STR));
        assert_eq!((found[0].branch.as_str(), found[0].locked.as_deref()), ("feature/x", Some("on a stick")));
        assert_eq!((found[1].branch.as_str(), found[1].commit.as_str(), &found[1].locked), ("", "3333333333", &None));
        assert!(worktrees("").is_empty() && worktrees("worktree /a\nbare\n").is_empty());
    }

    #[test]
    fn names_are_checked() {
        for good in ["feature/ж-🚀", "v1.2", "a@b"] {
            assert_eq!(odd_name(good), None, "{good}");
        }
        for bad in ["", "-D", "--force", "a b", "a~1", "a:b", "..", "../x", "a//b", "/a", "a\\b", "a\u{7}", ".git", "a/.hidden", "x.lock", "a@{1}", "@"] {
            assert!(odd_name(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn a_new_worktree_goes_beside_the_repository() {
        let repo = std::env::temp_dir().join("app");
        let at = |prefix: &str, branch: &str| place(&repo.to_string_lossy(), prefix, branch).unwrap();
        assert_eq!(at("app", "fix"), std::env::temp_dir().join("app-fix").components().collect::<PathBuf>());
        assert_eq!(at("", "a/b"), std::env::temp_dir().join("a").join("b").components().collect::<PathBuf>());
    }

    #[test]
    fn questions_name_some_files() {
        let names: Vec<String> = (0..10).map(|n| format!("f{n}\n")).collect();
        assert_eq!(some(&names).lines().last(), Some("and 2 more"));
        assert_eq!(some(&names[..1]), "f0");
    }

    #[test]
    fn repositories_are_found_one_level_deep() {
        let temp = tempfile::tempdir().unwrap();
        for folder in ["b/.git/worktrees", "a/.git", "plain", "deep/er/.git"] {
            std::fs::create_dir_all(temp.path().join(folder)).unwrap();
        }
        // The `.git` of a worktree is a file.
        std::fs::create_dir_all(temp.path().join("tree")).unwrap();
        std::fs::write(temp.path().join("tree/.git"), "gitdir: x").unwrap();
        assert_eq!(repositories(temp.path()).unwrap(), [temp.path().join("a"), temp.path().join("b")]);
        assert!(repositories(&temp.path().join("none")).unwrap_err().settings);
    }
}
